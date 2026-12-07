mod common;

use axum::Router;
use cabinet_api::{infra::db::create_db_pool, modules};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn validation_and_existing_tag_counts_match_read_responses() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = Router::new()
        .nest("/v1/auth", modules::auth::handlers::router())
        .nest("/v1/bookmarks", modules::bookmarks::handlers::router())
        .nest("/v1/folders", modules::folders::handlers::router())
        .nest("/v1/tags", modules::tags::handlers::router())
        .with_state(pool);
    let token = common::register(&app, "QARegression").await;
    let auth = Some(token.as_str());

    let (status, folder) = common::call(
        &app,
        "POST",
        "/v1/folders",
        auth,
        Some(json!({"name":"  QA folder  "})),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(folder["name"], "QA folder");
    let folder_path = format!("/v1/folders/{}", folder["id"].as_str().unwrap());
    let (status, _) =
        common::call(&app, "PUT", &folder_path, auth, Some(json!({"name":"   "}))).await;
    assert_eq!(status, 400);
    let (_, folders) = common::call(&app, "GET", "/v1/folders", auth, None).await;
    assert_eq!(folders[0]["name"], "QA folder");
    let (status, renamed) = common::call(
        &app,
        "PUT",
        &folder_path,
        auth,
        Some(json!({"name":"  Renamed  "})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(renamed["name"], "Renamed");

    let (status, note) = common::call(
        &app,
        "POST",
        "/v1/bookmarks",
        auth,
        Some(json!({"type":"NOTE","title":"Original","tags":["attached"]})),
    )
    .await;
    assert_eq!(status, 201);
    let path = format!("/v1/bookmarks/{}", note["id"].as_str().unwrap());
    let long = "x".repeat(2001);
    assert_eq!(
        common::call(&app, "PATCH", &path, auth, Some(json!({"title":long})))
            .await
            .0,
        400
    );
    assert_eq!(
        common::call(&app, "GET", &path, auth, None).await.1["title"],
        "Original"
    );
    assert_eq!(
        common::call(
            &app,
            "PATCH",
            &path,
            auth,
            Some(json!({"title":"猫".repeat(2000)}))
        )
        .await
        .0,
        200
    );
    let (_, tags) = common::call(&app, "GET", "/v1/tags", auth, None).await;
    let (status, existing) = common::call(
        &app,
        "POST",
        "/v1/tags",
        auth,
        Some(json!({"name":"attached"})),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(existing["id"], tags[0]["id"]);
    assert_eq!(existing["bookmarkCount"], 1);
    let (_, unused) = common::call(
        &app,
        "POST",
        "/v1/tags",
        auth,
        Some(json!({"name":"unused"})),
    )
    .await;
    assert_eq!(unused["bookmarkCount"], 0);
    assert_eq!(common::call(&app, "DELETE", &path, auth, None).await.0, 204);
    let (_, trashed) = common::call(
        &app,
        "POST",
        "/v1/tags",
        auth,
        Some(json!({"name":"attached"})),
    )
    .await;
    assert_eq!(trashed["bookmarkCount"], 0);

    let fresh_note = format!("/v1/bookmarks/{}/note", Uuid::now_v7());
    let save = json!({"baseRevision":0,"title":long,"plainText":"Not committed"});
    assert_eq!(
        common::call(&app, "PUT", &fresh_note, auth, Some(save))
            .await
            .0,
        400
    );
    assert_eq!(
        common::call(&app, "GET", &fresh_note, auth, None).await.0,
        404
    );
    assert_eq!(
        common::call(
            &app,
            "PUT",
            &fresh_note,
            auth,
            Some(json!({"baseRevision":0,"title":"Valid","plainText":"Saved"}))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        common::call(
            &app,
            "PUT",
            &fresh_note,
            auth,
            Some(json!({"baseRevision":1,"title":long}))
        )
        .await
        .0,
        400
    );
    let (_, unchanged) = common::call(&app, "GET", &fresh_note, auth, None).await;
    assert_eq!(unchanged["revision"], 1);
    assert_eq!(unchanged["plainText"], "Saved");

    let drawing = format!("/v1/bookmarks/{}/drawing", Uuid::now_v7());
    assert_eq!(
        common::call(
            &app,
            "PUT",
            &drawing,
            auth,
            Some(json!({"title":long,"scene":{}}))
        )
        .await
        .0,
        400
    );
}
