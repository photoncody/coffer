//! Save sync over HTTP: versions, conflicts, limits and separation by user.

use std::collections::HashMap;
use std::io::Write;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use coffer_core::api::{SAVE_METADATA_FILE, SaveFileEntry, SaveMetadata, save_fingerprint};
use coffer_server::config::Config;
use coffer_server::state::AppState;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

struct Server {
    app: Router,
    state: AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn server(extra: &[(&str, &str)]) -> Server {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("Celeste (W_P).zip"), b"zip").unwrap();
    let mut vars: HashMap<String, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD".into(), "a very long test password".into()),
        ("COFFER_LIBRARY_PATH".into(), library.path().display().to_string()),
        ("COFFER_DATA_PATH".into(), data.path().display().to_string()),
        ("COFFER_LUDUSAVI_MANIFEST_URL".into(), "off".into()),
    ]);
    for (k, v) in extra {
        vars.insert(k.to_string(), v.to_string());
    }
    let config = Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
    let db = coffer_server::db::connect(&config.data_path).await.unwrap();
    let state = AppState::new(config, db).unwrap();
    state.library.scan().await.unwrap();
    // Two users with one paired device each.
    for (user, device, token) in [(10, 100, "token-a"), (20, 200, "token-b")] {
        sqlx::query("INSERT INTO users (id, username, auth_source, oidc_issuer, oidc_subject, created_at) VALUES (?, ?, 'oidc', 'i', ?, 0)")
            .bind(user)
            .bind(format!("user{user}"))
            .bind(format!("s{user}"))
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO devices (id, user_id, name, token_hash, created_at) VALUES (?, ?, ?, ?, 0)")
            .bind(device)
            .bind(user)
            .bind(format!("PC {device}"))
            .bind(coffer_server::util::hash_token(token))
            .execute(&state.db)
            .await
            .unwrap();
    }
    Server { app: coffer_server::routes::router(state.clone()), state, _dirs: (library, data) }
}

fn archive(game_id: i64, files: &[(&str, &[u8])]) -> Vec<u8> {
    let entries: Vec<SaveFileEntry> = files
        .iter()
        .map(|(path, data)| SaveFileEntry {
            path: path.to_string(),
            size: data.len() as u64,
            sha256: Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect(),
            modified: 0,
        })
        .collect();
    let meta = SaveMetadata {
        game_id,
        created_at: 0,
        device_name: "test".into(),
        fingerprint: save_fingerprint(&entries),
        files: entries,
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file(SAVE_METADATA_FILE, opts).unwrap();
    zip.write_all(serde_json::to_string(&meta).unwrap().as_bytes()).unwrap();
    for (path, data) in files {
        zip.start_file(*path, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    buf.into_inner()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn upload(app: &Router, token: &str, query: &str, body: Vec<u8>) -> (StatusCode, Value) {
    let req = Request::post(format!("/api/v1/games/1/saves{query}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/zip")
        .body(Body::from(body))
        .unwrap();
    send(app, req).await
}

async fn get(app: &Router, token: &str, uri: &str) -> (StatusCode, Value) {
    let req = Request::get(uri).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap();
    send(app, req).await
}

#[tokio::test]
async fn versions_conflicts_and_users() {
    let s = server(&[("COFFER_SAVE_VERSIONS", "3")]).await;
    let v1 = archive(1, &[("<winAppData>/Celeste/0.celeste", b"chapter 1")]);

    // First upload: no base needed.
    let (status, first) = upload(&s.app, "token-a", "", v1.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let first_id = first["id"].as_i64().unwrap();
    assert_eq!(first["device_name"], "PC 100");
    assert_eq!(first["file_count"], 1);

    // Same saves again: no new version.
    let (status, same) = upload(&s.app, "token-a", &format!("?base={first_id}"), v1.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(same["id"].as_i64(), Some(first_id));

    // An upload based on an older (or no) version conflicts...
    let v2 = archive(1, &[("<winAppData>/Celeste/0.celeste", b"chapter 2")]);
    let (status, conflict) = upload(&s.app, "token-a", "", v2.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["head"]["id"].as_i64(), Some(first_id));
    // ...unless based on the newest version, or forced.
    let (status, second) = upload(&s.app, "token-a", &format!("?base={first_id}"), v2).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(second["base_id"].as_i64(), Some(first_id));
    let v3 = archive(1, &[("<winAppData>/Celeste/0.celeste", b"chapter 3")]);
    assert_eq!(upload(&s.app, "token-a", "?force=true", v3).await.0, StatusCode::CREATED);
    let v4 = archive(1, &[("<winAppData>/Celeste/0.celeste", b"chapter 4")]);
    assert_eq!(upload(&s.app, "token-a", "?force=true", v4).await.0, StatusCode::CREATED);

    // Only the newest 3 are kept.
    let (_, list) = get(&s.app, "token-a", "/api/v1/games/1/saves").await;
    let ids: Vec<i64> = list["snapshots"].as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&first_id));
    assert_eq!(list["head"]["id"].as_i64(), Some(ids[0]));
    assert!(!s.state.saves.file(10, 1, first_id).exists());

    // The other user sees none of it and cannot fetch it.
    let (_, other) = get(&s.app, "token-b", "/api/v1/games/1/saves").await;
    assert!(other["snapshots"].as_array().unwrap().is_empty());
    let (status, _) = get(&s.app, "token-b", &format!("/api/v1/games/1/saves/{}", ids[0])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The owner can download and delete a version.
    let req = Request::get(format!("/api/v1/games/1/saves/{}", ids[0]))
        .header(header::AUTHORIZATION, "Bearer token-a")
        .body(Body::empty())
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().contains("Celeste saves"));
    let req = Request::delete(format!("/api/v1/games/1/saves/{}", ids[0]))
        .header(header::AUTHORIZATION, "Bearer token-a")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::NO_CONTENT);
    let (_, list) = get(&s.app, "token-a", "/api/v1/games/1/saves").await;
    assert_eq!(list["head"]["id"].as_i64(), Some(ids[1]));
}

#[tokio::test]
async fn rejects_bad_and_oversized_uploads() {
    let s = server(&[("COFFER_SAVE_MAX_MB", "1")]).await;
    let (status, body) = upload(&s.app, "token-a", "", b"not a zip".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = upload(&s.app, "token-a", "", archive(2, &[("<base>/x", b"x")])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Data that does not compress, so the archive really is over 1 MB.
    let mut seed = 12345u32;
    let big: Vec<u8> = (0..2 * 1024 * 1024)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        })
        .collect();
    let (status, _) = upload(&s.app, "token-a", "", archive(1, &[("<base>/big.sav", &big)])).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // Nothing was left behind in the temp folder.
    let tmp = s.state.config.data_path.join("saves/tmp");
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
}

#[tokio::test]
async fn config_and_admin_settings() {
    let s = server(&[]).await;
    // No manifest loaded: nothing is known about Celeste yet.
    let (_, config) = get(&s.app, "token-a", "/api/v1/games/1/saves/config").await;
    assert_eq!(config["enabled"], false);

    // An admin adds a custom path (local admin session).
    let req = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-coffer-csrf", "1")
        .body(Body::from(json!({"username": "admin", "password": "a very long test password"}).to_string()))
        .unwrap();
    coffer_server::auth::local::sync_local_admin(&s.state.db, s.state.config.local_admin.as_ref()).await.unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let put = |body: Value| {
        Request::put("/api/v1/admin/games/1/saves")
            .header(header::COOKIE, &cookie)
            .header("x-coffer-csrf", "1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let (status, _) = send(&s.app, put(json!({"manifest_name": "", "custom_paths": ["C:/Saves"]}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, config) =
        send(&s.app, put(json!({"manifest_name": "", "custom_paths": ["<winAppData>\\Celeste"]}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(config["enabled"], true);
    assert!(config["files"]["<winAppData>/Celeste"].is_object());

    let (_, config) = get(&s.app, "token-a", "/api/v1/games/1/saves/config").await;
    assert_eq!(config["custom_paths"][0], "<winAppData>/Celeste");
    // Players cannot change it.
    let req = Request::put("/api/v1/admin/games/1/saves")
        .header(header::AUTHORIZATION, "Bearer token-a")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"manifest_name": null, "custom_paths": []}).to_string()))
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::FORBIDDEN);
}
