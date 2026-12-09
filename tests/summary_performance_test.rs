mod common;

use axum::Router;
use cabinet_api::{
    infra::db::create_db_pool,
    modules,
    modules::bookmarks::{dto::ListBookmarksQuery, service::BookmarksService},
};
use serde_json::json;
use std::time::Instant;
use uuid::Uuid;

#[tokio::test]
async fn summaries_preserve_metadata_normalization_shared_access_and_cursor_pagination() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = Router::new()
        .nest("/v1/auth", modules::auth::handlers::router())
        .nest("/v1/folders", modules::folders::handlers::router())
        .with_state(pool.clone());
    let owner_token = common::register(&app, "SummaryOwner").await;
    let viewer_token = common::register(&app, "SummaryViewer").await;
    let (_, owner) = common::call(&app, "GET", "/v1/auth/me", Some(&owner_token), None).await;
    let (_, viewer) = common::call(&app, "GET", "/v1/auth/me", Some(&viewer_token), None).await;
    let owner_id = Uuid::parse_str(owner["id"].as_str().unwrap()).unwrap();
    let viewer_id = Uuid::parse_str(viewer["id"].as_str().unwrap()).unwrap();
    let (status, folder) = common::call(
        &app,
        "POST",
        "/v1/folders",
        Some(&owner_token),
        Some(json!({"name":"Summary collection"})),
    )
    .await;
    assert_eq!(status, 201);
    let folder_id = Uuid::parse_str(folder["id"].as_str().unwrap()).unwrap();
    let member_path = format!("/v1/folders/{folder_id}/members");
    assert_eq!(
        common::call(
            &app,
            "POST",
            &member_path,
            Some(&owner_token),
            Some(json!({"email":viewer["email"],"role":"VIEWER"}))
        )
        .await
        .0,
        200
    );
    let service = BookmarksService::new(pool.clone(), None);
    let mut ids = Vec::new();
    for (kind, title) in [
        ("LINK", "Automatic &amp; title"),
        ("LINK", "Edited &amp; title"),
        ("NOTE", "Notes"),
        ("DRAWING", "Sketch"),
        ("FILE", "Uploaded file"),
    ] {
        let req = serde_json::from_value(json!({
            "type":kind,"title":title,"url":if kind=="NOTE" || kind=="DRAWING" {None}else{Some("https://example.com/file")},
            "description":"Description &amp; literal","folderId":folder_id,"tags":["private-tag"],
            "thumbnailUrl":"https://example.com/image?a=1&amp;b=2","faviconUrl":"https://example.com/favicon.png",
            "contentType":"application/x-qa","notes":"猫".repeat(1100),
            "noteDocument":{"root_key":"Preserve full document"},"drawing":{"appState":{"gridSize":20},"elements":[]}
        })).unwrap();
        let item = service.create_bookmark(owner_id, req).await.unwrap();
        if title.starts_with("Automatic") {
            sqlx::query(
                "UPDATE bookmarks SET user_edited_title=false,user_edited_desc=false WHERE id=$1",
            )
            .bind(item.id)
            .execute(&pool)
            .await
            .unwrap();
        }
        if kind == "NOTE" {
            sqlx::query("UPDATE bookmarks SET note_revision=7,metadata_error='Synthetic error',position=42,is_favorite=true WHERE id=$1").bind(item.id).execute(&pool).await.unwrap();
        }
        ids.push(item.id);
    }
    let mut cursor = None;
    let mut seen = Vec::new();
    loop {
        let page = service
            .list_bookmarks(
                owner_id,
                ListBookmarksQuery {
                    summary: Some(true),
                    sort: Some("title".into()),
                    limit: Some(2),
                    cursor,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(page.total_count, 5);
        for item in &page.items {
            let mut expected = service.get_bookmark(owner_id, item.id).await.unwrap();
            expected.note_document = None;
            expected.drawing = None;
            expected.notes_plain = expected.notes_plain.map(|s| s.chars().take(1000).collect());
            assert_eq!(
                serde_json::to_value(item).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
            seen.push(item.id);
        }
        if !page.has_more {
            break;
        }
        cursor = page.next_cursor;
        assert!(cursor.is_some());
    }
    seen.sort();
    ids.sort();
    assert_eq!(seen, ids);
    let shared = service
        .list_bookmarks(
            viewer_id,
            ListBookmarksQuery {
                summary: Some(true),
                folder_id: Some(folder_id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(shared.items.len(), 5);
    for item in shared.items {
        assert_eq!(item.access, "viewer");
        assert!(item.tags.is_empty());
        assert!(item.note_document.is_none() && item.drawing.is_none());
    }
}

#[tokio::test]
async fn summaries_match_full_list_cursors_for_ties_pins_archive_and_trash() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = Router::new()
        .nest("/v1/auth", modules::auth::handlers::router())
        .with_state(pool.clone());
    let token = common::register(&app, "SummaryCursors").await;
    let (_, me) = common::call(&app, "GET", "/v1/auth/me", Some(&token), None).await;
    let user = Uuid::parse_str(me["id"].as_str().unwrap()).unwrap();
    // Equal titles/timestamps/positions exercise the id tie-breaker. Two pinned
    // rows fill the first page, so the next cursor crosses the pinned boundary.
    sqlx::query(
        r#"
        INSERT INTO bookmarks (
            id,user_id,item_type,title,is_pinned,is_archived,deleted_at,
            position,created_at,updated_at,note_document,notes_plain
        )
        SELECT gen_random_uuid(), $1, 'NOTE', 'Summary tie', n <= 2, n = 6,
            CASE WHEN n = 7 THEN now() END, -1,
            '2026-01-01T00:00:00Z'::timestamptz, '2026-01-01T00:00:00Z'::timestamptz,
            CASE WHEN n % 2 = 0 THEN '{"type":"doc"}'::jsonb END,
            CASE WHEN n % 2 = 0 THEN repeat('猫', 1100) END
        FROM generate_series(1,7) n
    "#,
    )
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    let service = BookmarksService::new(pool, None);
    for (archived, trash, count) in [(false, false, 5), (true, false, 1), (false, true, 1)] {
        for sort in [
            "custom",
            "title",
            "title-asc",
            "domain",
            "oldest",
            "created-asc",
            "updated",
            "updated-desc",
            "newest",
            "created-desc",
            "relevance",
        ] {
            let mut cursor = None;
            let mut seen = Vec::new();
            loop {
                let query = |summary| ListBookmarksQuery {
                    summary: Some(summary),
                    sort: Some(sort.into()),
                    search: Some("Summary".into()),
                    is_archived: Some(archived),
                    trash: Some(trash),
                    limit: Some(2),
                    cursor: cursor.clone(),
                    ..Default::default()
                };
                let mut expected = service.list_bookmarks(user, query(false)).await.unwrap();
                let actual = service.list_bookmarks(user, query(true)).await.unwrap();
                for item in &mut expected.items {
                    item.note_document = None;
                    item.drawing = None;
                    item.notes_plain = item
                        .notes_plain
                        .take()
                        .map(|s| s.chars().take(1000).collect());
                }
                // Includes the opaque cursor, total, hasMore and every item field.
                assert_eq!(
                    serde_json::to_value(&actual).unwrap(),
                    serde_json::to_value(expected).unwrap(),
                    "sort={sort}, archived={archived}, trash={trash}"
                );
                assert_eq!(actual.total_count, count);
                for item in actual.items {
                    assert!(!seen.contains(&item.id), "cursor repeated an item");
                    seen.push(item.id);
                }
                assert!(seen.len() <= count as usize);
                if !actual.has_more {
                    break;
                }
                cursor = Some(actual.next_cursor.expect("non-final page needs a cursor"));
            }
            assert_eq!(seen.len(), count as usize);
        }
    }
}

/// Opt-in measurement, not a timing assertion: run with an isolated test database.
#[tokio::test]
#[ignore = "benchmark: seeds large synthetic documents; run explicitly with --ignored --nocapture"]
async fn benchmark_large_document_summaries() {
    let pool = create_db_pool(&common::config()).await.unwrap();
    let app = Router::new()
        .nest("/v1/auth", modules::auth::handlers::router())
        .with_state(pool.clone());
    let service = BookmarksService::new(pool.clone(), None);
    // Large documents plus small-note and link controls (8 bytes per repetition).
    for (kind, repetitions) in [
        ("NOTE", 32768),
        ("DRAWING", 32768),
        ("NOTE", 128),
        ("LINK", 0),
    ] {
        let payload = "payload ".repeat(repetitions);
        let token = common::register(&app, "SummaryBenchmark").await;
        let (_, me) = common::call(&app, "GET", "/v1/auth/me", Some(&token), None).await;
        let user = Uuid::parse_str(me["id"].as_str().unwrap()).unwrap();
        sqlx::query(r#"
            INSERT INTO bookmarks (id,user_id,item_type,title,metadata_status,note_document,notes_plain,drawing)
            SELECT gen_random_uuid(), $1, $2, 'Benchmark ' || n, 'COMPLETED',
                CASE WHEN $2 = 'NOTE' THEN jsonb_build_object('type','doc','payload',$3::text) END,
                CASE WHEN $2 = 'NOTE' THEN $3 END,
                CASE WHEN $2 = 'DRAWING' THEN jsonb_build_object('elements',jsonb_build_array(),'payload',$3::text) END
            FROM generate_series(1,64) n
            "#).bind(user).bind(kind).bind(&payload).execute(&pool).await.unwrap();
        let mut elapsed = Vec::new();
        let mut response_bytes = 0;
        for iteration in 0..35 {
            let start = Instant::now();
            let result = service
                .list_bookmarks(
                    user,
                    ListBookmarksQuery {
                        summary: Some(true),
                        limit: Some(20),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let micros = start.elapsed().as_micros() as u64;
            assert_eq!(result.total_count, 64);
            assert_eq!(result.items.len(), 20);
            assert!(result.has_more);
            for item in &result.items {
                assert!(item.note_document.is_none() && item.drawing.is_none());
                assert!(item
                    .notes_plain
                    .as_ref()
                    .is_none_or(|s| s.chars().count() <= 1000));
            }
            response_bytes = serde_json::to_vec(&result).unwrap().len();
            if iteration >= 5 {
                elapsed.push(micros);
            }
        }
        elapsed.sort_unstable();
        println!(
            "BENCHMARK {}",
            json!({"kind":kind,"seededItems":64,"documentBytes":payload.len(),"pageSize":20,"warmups":5,"samples":elapsed.len(),"medianMicros":elapsed[elapsed.len()/2],"p95Micros":elapsed[(elapsed.len()*95/100).min(elapsed.len()-1)],"responseBytes":response_bytes})
        );
    }
}
