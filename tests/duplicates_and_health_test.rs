use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
mod common;
use cabinet_api::{
    infra::db::create_db_pool,
    modules::{
        auth::{
            dto::{RegisterRequest, SessionResponse},
            handlers::router as auth_router,
        },
        bookmarks::{
            dto::{
                CreateBookmarkRequest, DuplicateCleanupResponse, DuplicateReportResponse,
                LinkHealthCheckResponse,
            },
            handlers::router as bookmarks_router,
        },
    },
};
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn test_duplicates_detection_cleanup_and_health_check() {
    let config = common::config();
    let pool = create_db_pool(&config).await.expect("Isolated test database is required");

    let app = axum::Router::new()
        .nest("/v1/auth", auth_router())
        .nest("/v1/bookmarks", bookmarks_router())
        .with_state(pool.clone());

    // 1. Register test user
    let email = format!("dups_{}@example.com", Uuid::now_v7());
    let reg_req = Request::builder()
        .method("POST")
        .uri("/v1/auth/register")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&RegisterRequest {
                email,
                password: "Password123!".to_string(),
                name: "Dups Tester".to_string(),
            })
            .unwrap(),
        ))
        .unwrap();

    let reg_resp = app.clone().oneshot(reg_req).await.unwrap();
    let body_bytes = axum::body::to_bytes(reg_resp.into_body(), 1024 * 64).await.unwrap();
    let session: SessionResponse = serde_json::from_slice(&body_bytes).unwrap();
    let auth_header = format!("Bearer {}", session.token);

    // 2. Insert 3 duplicate links with different tracking parameters
    let urls = [
        "https://example.com/target-article?utm_source=twitter",
        "https://example.com/target-article?ref=newsletter",
        "https://example.com/target-article/",
    ];

    let mut created_ids = Vec::new();
    for (i, u) in urls.iter().enumerate() {
        let bm_req = Request::builder()
            .method("POST")
            .uri("/v1/bookmarks")
            .header(header::AUTHORIZATION, &auth_header)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&CreateBookmarkRequest {
                    url: Some(u.to_string()),
                    title: Some(format!("Target Article Version {}", i + 1)),
                    description: None,
                    folder_id: None,
                    item_type: Some("LINK".to_string()),
                    client_request_id: Some(Uuid::now_v7()),
                    tags: None,
                    ..Default::default()
                })
                .unwrap(),
            ))
            .unwrap();

        let bm_resp = app.clone().oneshot(bm_req).await.unwrap();
        assert_eq!(bm_resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(bm_resp.into_body(), 1024 * 64).await.unwrap();
        let item: cabinet_api::modules::bookmarks::dto::BookmarkListItem =
            serde_json::from_slice(&bytes).unwrap();
        created_ids.push(item.id);
    }

    // 3. Query Duplicates via GET /v1/bookmarks/duplicates
    let dups_req = Request::builder()
        .method("GET")
        .uri("/v1/bookmarks/duplicates")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::empty())
        .unwrap();

    let dups_resp = app.clone().oneshot(dups_req).await.unwrap();
    assert_eq!(dups_resp.status(), StatusCode::OK);
    let dups_bytes = axum::body::to_bytes(dups_resp.into_body(), 1024 * 64).await.unwrap();
    let dups_report: DuplicateReportResponse = serde_json::from_slice(&dups_bytes).unwrap();

    assert_eq!(dups_report.total_duplicate_groups, 1);
    assert_eq!(dups_report.total_redundant_items, 2);
    assert_eq!(dups_report.groups[0].count, 3);

    // 4. Cleanup Duplicates via POST /v1/bookmarks/duplicates/cleanup
    let cleanup_req = Request::builder()
        .method("POST")
        .uri("/v1/bookmarks/duplicates/cleanup")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::empty())
        .unwrap();

    let cleanup_resp = app.clone().oneshot(cleanup_req).await.unwrap();
    assert_eq!(cleanup_resp.status(), StatusCode::OK);
    let cleanup_bytes = axum::body::to_bytes(cleanup_resp.into_body(), 1024 * 64).await.unwrap();
    let cleanup_data: DuplicateCleanupResponse = serde_json::from_slice(&cleanup_bytes).unwrap();

    assert_eq!(cleanup_data.cleaned_items, 2);

    // Verify earliest bookmark (created_ids[0]) is still active, but created_ids[1] & [2] are soft-deleted
    let active_first: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM bookmarks WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(created_ids[0])
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(active_first, Some(created_ids[0]));

    let deleted_second: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM bookmarks WHERE id = $1 AND deleted_at IS NOT NULL",
    )
    .bind(created_ids[1])
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(deleted_second, Some(created_ids[1]));

    // 5. Verify duplicates report is now 0
    let dups_req_after = Request::builder()
        .method("GET")
        .uri("/v1/bookmarks/duplicates")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::empty())
        .unwrap();

    let dups_resp_after = app.clone().oneshot(dups_req_after).await.unwrap();
    let dups_bytes_after = axum::body::to_bytes(dups_resp_after.into_body(), 1024 * 64).await.unwrap();
    let dups_report_after: DuplicateReportResponse = serde_json::from_slice(&dups_bytes_after).unwrap();
    assert_eq!(dups_report_after.total_duplicate_groups, 0);

    // 6. Use an address the SSRF guard rejects before connecting. An external
    // example.com request can be unavailable and legitimately return UNKNOWN.
    let blocked_url = "http://127.0.0.1:9/blocked-health-check";
    let (status, _) = common::call(
        &app, "PATCH", &format!("/v1/bookmarks/{}", created_ids[0]),
        Some(&auth_header), Some(serde_json::json!({"url": blocked_url})),
    ).await;
    assert_eq!(status, StatusCode::OK);
    // A failed recheck must clear a previously successful response code.
    sqlx::query("UPDATE bookmarks SET link_health = 'OK', http_status_code = 200 WHERE id = $1")
        .bind(created_ids[0]).execute(&pool).await.unwrap();
    let check_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/bookmarks/{}/check-link", created_ids[0]))
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::empty())
        .unwrap();

    let check_resp = app.clone().oneshot(check_req).await.unwrap();
    assert_eq!(check_resp.status(), StatusCode::OK);
    let check_bytes = axum::body::to_bytes(check_resp.into_body(), 1024 * 64).await.unwrap();
    let check_data: LinkHealthCheckResponse = serde_json::from_slice(&check_bytes).unwrap();

    assert_eq!(check_data.id, created_ids[0]);
    assert_eq!(check_data.url.as_deref(), Some(blocked_url));
    assert_eq!(check_data.link_health, "UNKNOWN");
    assert_eq!(check_data.http_status_code, None);

    // Verify DB columns link_health and last_checked_at were updated
    let health_db: (String, Option<chrono::DateTime<chrono::Utc>>, Option<i16>) = sqlx::query_as(
        "SELECT link_health, last_checked_at, http_status_code FROM bookmarks WHERE id = $1",
    )
    .bind(created_ids[0])
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(health_db.0, check_data.link_health);
    assert!(health_db.1.is_some());
    assert_eq!(health_db.2, None);

    // Items without a URL are OK and require no HTTP request.
    let (status, note) = common::call(&app, "POST", "/v1/bookmarks", Some(&auth_header),
        Some(serde_json::json!({"type":"NOTE", "title":"No URL health check"}))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, health) = common::call(&app, "POST",
        &format!("/v1/bookmarks/{}/check-link", note["id"].as_str().unwrap()),
        Some(&auth_header), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["linkHealth"], "OK");
    assert!(health["httpStatusCode"].is_null());
}
