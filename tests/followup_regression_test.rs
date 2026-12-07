mod common;

use axum::Router;
use cabinet_api::{infra::db::create_db_pool, modules};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

fn app(pool: PgPool) -> Router {
    Router::new()
        .nest("/v1/auth", modules::auth::handlers::router())
        .nest("/v1/bookmarks", modules::bookmarks::handlers::router())
        .nest("/v1/folders", modules::folders::handlers::router())
        .nest("/v1/media", modules::media::handlers::router())
        .with_state(pool)
}

async fn account(app: &Router, name: &str) -> (String, Value) {
    let token = common::register(app, name).await;
    let (status, user) = common::call(app, "GET", "/v1/auth/me", Some(&token), None).await;
    assert_eq!(status, 200);
    (token, user)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    auth: &str,
    body: Option<Value>,
    expected: u16,
) -> Value {
    let (status, body) = common::call(app, method, path, Some(auth), body).await;
    assert_eq!(status.as_u16(), expected, "{method} {path}: {body}");
    body
}

#[tokio::test]
async fn folder_owners_save_shared_notes_and_drawings_without_expanding_member_roles() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = app(pool);
    let (owner, _) = account(&app, "FolderOwner").await;
    let (author, _) = account(&app, "ItemAuthor").await;
    let (editor, editor_user) = account(&app, "FolderEditor").await;
    let (viewer, viewer_user) = account(&app, "FolderViewer").await;
    let (_, author_user) = common::call(&app, "GET", "/v1/auth/me", Some(&author), None).await;
    let folder = call(
        &app,
        "POST",
        "/v1/folders",
        &owner,
        Some(json!({"name":"Shared"})),
        201,
    )
    .await;
    let fid = folder["id"].as_str().unwrap();
    for (user, role) in [
        (&author_user, "CONTRIBUTOR"),
        (&editor_user, "EDITOR"),
        (&viewer_user, "VIEWER"),
    ] {
        call(
            &app,
            "POST",
            &format!("/v1/folders/{fid}/members"),
            &owner,
            Some(json!({"email":user["email"],"role":role})),
            200,
        )
        .await;
    }
    let id = Uuid::now_v7();
    let path = format!("/v1/bookmarks/{id}/note");
    call(&app, "PUT", &path, &author, Some(json!({"baseRevision":0,"title":"Original","plainText":"First","folderId":fid,"setFolder":true})), 200).await;
    let read = call(
        &app,
        "GET",
        &format!("/v1/bookmarks/{id}"),
        &owner,
        None,
        200,
    )
    .await;
    assert_eq!(read["access"], "editor");
    let saved = call(
        &app,
        "PUT",
        &path,
        &owner,
        Some(json!({"baseRevision":1,"plainText":"Owner edit","title":"Edited"})),
        200,
    )
    .await;
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["plainText"], "Owner edit");
    call(
        &app,
        "PUT",
        &path,
        &owner,
        Some(json!({"baseRevision":1,"plainText":"Stale"})),
        409,
    )
    .await;
    call(
        &app,
        "PUT",
        &path,
        &viewer,
        Some(json!({"baseRevision":2,"plainText":"Forbidden"})),
        403,
    )
    .await;
    call(
        &app,
        "PUT",
        &path,
        &owner,
        Some(json!({"baseRevision":2,"setFolder":true,"folderId":null})),
        403,
    )
    .await;
    call(
        &app,
        "PUT",
        &path,
        &editor,
        Some(json!({"baseRevision":2,"plainText":"Editor edit"})),
        200,
    )
    .await;
    call(
        &app,
        "PUT",
        &path,
        &author,
        Some(json!({"baseRevision":3,"plainText":"Author edit"})),
        200,
    )
    .await;

    let drawing_id = Uuid::now_v7();
    let drawing_path = format!("/v1/bookmarks/{drawing_id}/drawing");
    let drawing =
        json!({"title":"Drawing","folderId":fid,"scene":{"elements":[],"appState":{},"files":{}}});
    call(
        &app,
        "PUT",
        &drawing_path,
        &author,
        Some(drawing.clone()),
        200,
    )
    .await;
    call(
        &app,
        "PUT",
        &drawing_path,
        &owner,
        Some(drawing.clone()),
        200,
    )
    .await;
    call(
        &app,
        "PUT",
        &drawing_path,
        &editor,
        Some(drawing.clone()),
        200,
    )
    .await;
    call(
        &app,
        "PUT",
        &drawing_path,
        &viewer,
        Some(drawing.clone()),
        403,
    )
    .await;
    let other = call(
        &app,
        "POST",
        "/v1/folders",
        &owner,
        Some(json!({"name":"Other"})),
        201,
    )
    .await;
    call(
        &app,
        "PUT",
        &drawing_path,
        &owner,
        Some(json!({"folderId":other["id"],"scene":{}})),
        403,
    )
    .await;

    call(
        &app,
        "PATCH",
        &format!(
            "/v1/folders/{fid}/members/{}",
            editor_user["id"].as_str().unwrap()
        ),
        &owner,
        Some(json!({"role":"CONTRIBUTOR"})),
        200,
    )
    .await;
    call(
        &app,
        "PUT",
        &path,
        &editor,
        Some(json!({"baseRevision":4,"plainText":"Forbidden"})),
        403,
    )
    .await;
    call(&app, "PUT", &drawing_path, &editor, Some(drawing), 403).await;
    let unchanged = call(&app, "GET", &path, &owner, None, 200).await;
    assert_eq!(unchanged["revision"], 4);
    assert_eq!(unchanged["plainText"], "Author edit");
}

#[tokio::test]
async fn bulk_counts_only_eligible_rows_and_rejects_foreign_ids_atomically() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = app(pool.clone());
    let (auth, _) = account(&app, "BulkOwner").await;
    let (other, _) = account(&app, "BulkOther").await;
    let folder = call(
        &app,
        "POST",
        "/v1/folders",
        &auth,
        Some(json!({"name":"Destination"})),
        201,
    )
    .await;
    let active = call(
        &app,
        "POST",
        "/v1/bookmarks",
        &auth,
        Some(json!({"type":"NOTE","title":"Active"})),
        201,
    )
    .await;
    let trashed = call(
        &app,
        "POST",
        "/v1/bookmarks",
        &auth,
        Some(json!({"type":"NOTE","title":"Trash"})),
        201,
    )
    .await;
    let tid = trashed["id"].as_str().unwrap();
    call(
        &app,
        "DELETE",
        &format!("/v1/bookmarks/{tid}"),
        &auth,
        None,
        204,
    )
    .await;
    for (action, fields) in [
        ("archive", json!({"isArchived":true})),
        ("move", json!({"folderId":folder["id"]})),
    ] {
        let mut mixed = fields.clone();
        mixed["ids"] = json!([active["id"], trashed["id"]]);
        assert_eq!(
            call(
                &app,
                "POST",
                &format!("/v1/bookmarks/bulk/{action}"),
                &auth,
                Some(mixed),
                200
            )
            .await["affected"],
            1
        );
        let mut only_trash = fields;
        only_trash["ids"] = json!([trashed["id"]]);
        assert_eq!(
            call(
                &app,
                "POST",
                &format!("/v1/bookmarks/bulk/{action}"),
                &auth,
                Some(only_trash),
                200
            )
            .await["affected"],
            0
        );
    }
    let stored: (bool, Option<Uuid>) =
        sqlx::query_as("SELECT is_archived,folder_id FROM bookmarks WHERE id=$1")
            .bind(Uuid::parse_str(tid).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, (false, None));
    let aid = active["id"].as_str().unwrap();
    let foreign = call(
        &app,
        "POST",
        "/v1/bookmarks",
        &other,
        Some(json!({"type":"NOTE","title":"Foreign"})),
        201,
    )
    .await;
    call(
        &app,
        "POST",
        "/v1/bookmarks/bulk/archive",
        &auth,
        Some(json!({"ids":[active["id"],foreign["id"]],"isArchived":false})),
        404,
    )
    .await;
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/v1/bookmarks/{aid}"),
            &auth,
            None,
            200
        )
        .await["isArchived"],
        true
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/bookmarks/bulk/archive",
            &auth,
            Some(json!({"ids":[aid,aid],"isArchived":false})),
            200
        )
        .await["affected"],
        1
    );
}

#[tokio::test]
async fn final_file_copy_deletion_releases_the_uploaders_quota_in_either_order() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = app(pool.clone());
    // Includes a final copy belonging to another account, which must credit the uploader.
    for (reverse, cross_account, concurrent) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, true, true),
    ] {
        let (uploader, user) = account(&app, "UploadOwner").await;
        let (other, other_user) = account(&app, "CopyOwner").await;
        let copy_owner = if cross_account { &other } else { &uploader };
        let presign = call(
            &app,
            "POST",
            "/v1/media/presign",
            &uploader,
            Some(json!({"filename":"qa.png","mimeType":"image/png","sizeBytes":16})),
            201,
        )
        .await;
        reqwest::Client::new()
            .put(presign["uploadUrl"].as_str().unwrap())
            .header("Content-Type", "image/png")
            .body(vec![0u8; 16])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let asset = call(
            &app,
            "POST",
            &format!("/v1/media/{}/confirm", presign["assetId"].as_str().unwrap()),
            &uploader,
            None,
            200,
        )
        .await;
        let url = asset["publicUrl"].as_str().unwrap();
        let original = call(
            &app,
            "POST",
            "/v1/bookmarks",
            &uploader,
            Some(json!({"type":"FILE","title":"Original","url":url})),
            201,
        )
        .await;
        let copy = call(
            &app,
            "POST",
            "/v1/bookmarks",
            copy_owner,
            Some(json!({"type":"FILE","title":"Copy","url":url})),
            201,
        )
        .await;
        let mut files = vec![
            (original["id"].as_str().unwrap(), uploader.as_str()),
            (copy["id"].as_str().unwrap(), copy_owner.as_str()),
        ];
        if reverse {
            files.reverse();
        }
        let uid = Uuid::parse_str(user["id"].as_str().unwrap()).unwrap();
        if concurrent {
            for (id, auth) in &files {
                call(
                    &app,
                    "DELETE",
                    &format!("/v1/bookmarks/{id}"),
                    auth,
                    None,
                    204,
                )
                .await;
            }
            let first_path = format!("/v1/bookmarks/{}/permanent", files[0].0);
            let second_path = format!("/v1/bookmarks/{}/permanent", files[1].0);
            tokio::join!(
                call(&app, "DELETE", &first_path, files[0].1, None, 200),
                call(&app, "DELETE", &second_path, files[1].1, None, 200)
            );
            let used: i64 = sqlx::query_scalar("SELECT storage_used_bytes FROM users WHERE id=$1")
                .bind(uid)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(used, 0);
            assert_eq!(reqwest::get(url).await.unwrap().status(), 404);
        } else {
            for (index, (id, auth)) in files.iter().enumerate() {
                call(
                    &app,
                    "DELETE",
                    &format!("/v1/bookmarks/{id}"),
                    auth,
                    None,
                    204,
                )
                .await;
                // Even a last copy in Trash remains recoverable until permanently removed.
                assert_eq!(reqwest::get(url).await.unwrap().status(), 200);
                call(
                    &app,
                    "DELETE",
                    &format!("/v1/bookmarks/{id}/permanent"),
                    auth,
                    None,
                    200,
                )
                .await;
                let used: i64 =
                    sqlx::query_scalar("SELECT storage_used_bytes FROM users WHERE id=$1")
                        .bind(uid)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                assert_eq!(used, if index == 0 { 16 } else { 0 });
                assert_eq!(
                    reqwest::get(url).await.unwrap().status().as_u16(),
                    if index == 0 { 200 } else { 404 }
                );
            }
        }
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM media_assets WHERE id=$1")
            .bind(Uuid::parse_str(presign["assetId"].as_str().unwrap()).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        let other_used: i64 =
            sqlx::query_scalar("SELECT storage_used_bytes FROM users WHERE id=$1")
                .bind(Uuid::parse_str(other_user["id"].as_str().unwrap()).unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(other_used, 0);
    }
}
