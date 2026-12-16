//! Mods over HTTP: admin upload, player download, revisions, validation.

use std::collections::HashMap;
use std::io::Write;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use coffer_server::config::Config;
use coffer_server::state::AppState;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "a very long test password";

struct Server {
    app: Router,
    cookie: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn server() -> (Server, AppState) {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("Skyrim (W_S).zip"), b"zip").unwrap();
    std::fs::write(library.path().join("Other (W_S).zip"), b"zip").unwrap();
    let vars: HashMap<&str, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD", PASSWORD.to_string()),
        ("COFFER_LIBRARY_PATH", library.path().display().to_string()),
        ("COFFER_DATA_PATH", data.path().display().to_string()),
        ("COFFER_LUDUSAVI_MANIFEST_URL", "off".to_string()),
    ]);
    let config = Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
    let db = coffer_server::db::connect(&config.data_path).await.unwrap();
    coffer_server::auth::local::sync_local_admin(&db, config.local_admin.as_ref()).await.unwrap();
    let state = AppState::new(config, db).unwrap();
    state.library.scan().await.unwrap();
    // A player who may only see "Other" (id 1 after sorting by path), plus a device.
    sqlx::query("INSERT INTO users (id, username, auth_source, oidc_issuer, oidc_subject, library_access, created_at) VALUES (10, 'p', 'oidc', 'i', 's', 'selected', 0)")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_game_access (user_id, game_id) SELECT 10, id FROM games WHERE title = 'Other'")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO devices (user_id, name, token_hash, created_at) VALUES (10, 'PC', ?, 0)")
        .bind(coffer_server::util::hash_token("player"))
        .execute(&state.db)
        .await
        .unwrap();
    let app = coffer_server::routes::router(state.clone());
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-coffer-csrf", "1")
                .body(Body::from(json!({"username": "admin", "password": PASSWORD}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    (Server { app, cookie, _dirs: (library, data) }, state)
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), bytes)
}

fn admin(s: &Server, method: &str, uri: &str, body: Body, content_type: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, &s.cookie)
        .header("x-coffer-csrf", "1")
        .header(header::CONTENT_TYPE, content_type)
        .body(body)
        .unwrap()
}

fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    for (name, data) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    buf.into_inner()
}

async fn game_id(state: &AppState, title: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM games WHERE title = ?").bind(title).fetch_one(&state.db).await.unwrap()
}

#[tokio::test]
async fn admin_uploads_and_players_download() {
    let (s, state) = server().await;
    let other = game_id(&state, "Other").await;
    let skyrim = game_id(&state, "Skyrim").await;

    // Create: unsafe folders are refused.
    for bad in ["../Windows", "C:/x", "Data\\..\\.."] {
        let req = admin(
            &s,
            "POST",
            &format!("/api/v1/admin/games/{other}/mods"),
            Body::from(json!({"name": "M", "target_dir": bad}).to_string()),
            "application/json",
        );
        assert_eq!(send(&s.app, req).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let req = admin(
        &s,
        "POST",
        &format!("/api/v1/admin/games/{other}/mods"),
        Body::from(
            json!({"name": " HD Textures ", "version": "1.0", "target_dir": "\\Data\\", "strip_top_folder": true})
                .to_string(),
        ),
        "application/json",
    );
    let (status, created, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "HD Textures");
    assert_eq!(created["target_dir"], "Data");
    assert_eq!(created["revision"], 0);
    let mod_id = created["id"].as_i64().unwrap();

    // Not listed for players until the archive is there.
    let player =
        |uri: String| Request::get(uri).header(header::AUTHORIZATION, "Bearer player").body(Body::empty()).unwrap();
    let (_, list, _) = send(&s.app, player(format!("/api/v1/games/{other}/mods"))).await;
    assert!(list.as_array().unwrap().is_empty());

    // Upload: wrong type and broken zip are refused.
    let file_uri = |name: &str| format!("/api/v1/admin/games/{other}/mods/{mod_id}/file?file_name={name}");
    assert_eq!(
        send(&s.app, admin(&s, "PUT", &file_uri("x.exe"), Body::from("MZ"), "application/octet-stream")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&s.app, admin(&s, "PUT", &file_uri("x.zip"), Body::from("not a zip"), "application/zip")).await.0,
        StatusCode::BAD_REQUEST
    );
    let v1 = zip_with(&[("HD Textures/textures/rock.dds", b"rock v1")]);
    let (status, uploaded, _) =
        send(&s.app, admin(&s, "PUT", &file_uri("HD%20Textures%201.0.zip"), Body::from(v1.clone()), "application/zip"))
            .await;
    assert_eq!(status, StatusCode::OK, "{uploaded}");
    assert_eq!(uploaded["revision"], 1);
    assert_eq!(uploaded["format"], "zip");
    assert_eq!(uploaded["file_name"], "HD Textures 1.0.zip");
    assert_eq!(uploaded["size_bytes"], v1.len());

    // The player sees and downloads it.
    let (_, list, _) = send(&s.app, player(format!("/api/v1/games/{other}/mods"))).await;
    assert_eq!(list[0]["id"].as_i64(), Some(mod_id));
    let (status, _, bytes) = send(&s.app, player(format!("/api/v1/games/{other}/mods/{mod_id}/download"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, v1);
    // ...but not mods of a game they can't see.
    assert_eq!(send(&s.app, player(format!("/api/v1/games/{skyrim}/mods"))).await.0, StatusCode::NOT_FOUND);
    // ...and can't manage mods.
    let req = Request::post(format!("/api/v1/admin/games/{other}/mods"))
        .header(header::AUTHORIZATION, "Bearer player")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"name": "x"}).to_string()))
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::FORBIDDEN);

    // A new archive bumps the revision; a 7z replaces the zip on disk.
    let (_, uploaded, _) =
        send(&s.app, admin(&s, "PUT", &file_uri("v2.7z"), Body::from(vec![7u8; 10]), "application/octet-stream")).await;
    assert_eq!(uploaded["revision"], 2);
    assert_eq!(uploaded["format"], "7z");
    let mods_dir = state.config.data_path.join("mods");
    assert!(mods_dir.join(format!("{mod_id}.7z")).exists());
    assert!(!mods_dir.join(format!("{mod_id}.zip")).exists());

    // Edit and delete.
    let req = admin(
        &s,
        "PUT",
        &format!("/api/v1/admin/games/{other}/mods/{mod_id}"),
        Body::from(json!({"name": "HD", "version": "2.0", "target_dir": ""}).to_string()),
        "application/json",
    );
    let (_, edited, _) = send(&s.app, req).await;
    assert_eq!(
        (edited["name"].as_str(), edited["version"].as_str(), edited["revision"].as_i64()),
        (Some("HD"), Some("2.0"), Some(2))
    );
    let req =
        admin(&s, "DELETE", &format!("/api/v1/admin/games/{other}/mods/{mod_id}"), Body::empty(), "application/json");
    assert_eq!(send(&s.app, req).await.0, StatusCode::NO_CONTENT);
    assert!(!mods_dir.join(format!("{mod_id}.7z")).exists());
    let (_, list, _) = send(&s.app, player(format!("/api/v1/games/{other}/mods"))).await;
    assert!(list.as_array().unwrap().is_empty());
}
