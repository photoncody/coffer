//! End-to-end tests of the HTTP API against a temporary library.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use coffer_server::config::Config;
use coffer_server::state::AppState;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "a very long test password";

struct TestServer {
    app: Router,
    state: AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn server(base_url: &str) -> TestServer {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("Alpha (W_S) (v1.0).zip"), b"0123456789").unwrap();
    std::fs::create_dir(library.path().join("sub")).unwrap();
    std::fs::write(library.path().join("sub/Beta (W_P).7z"), b"beta").unwrap();

    let vars: HashMap<&str, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD", PASSWORD.to_string()),
        ("COFFER_BASE_URL", base_url.to_string()),
        ("COFFER_LIBRARY_PATH", library.path().display().to_string()),
        ("COFFER_DATA_PATH", data.path().display().to_string()),
    ]);
    let config = Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
    let db = coffer_server::db::connect(&config.data_path).await.unwrap();
    coffer_server::auth::local::sync_local_admin(&db, config.local_admin.as_ref()).await.unwrap();
    let state = AppState::new(config, db).unwrap();
    assert!(state.library.scan().await.unwrap());
    TestServer { app: coffer_server::routes::router(state.clone()), state, _dirs: (library, data) }
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

fn json_body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

async fn login(app: &Router, prefix: &str) -> String {
    let req = Request::post(format!("{prefix}/api/v1/auth/login"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-coffer-csrf", "1")
        .body(Body::from(json!({"username": "admin", "password": PASSWORD}).to_string()))
        .unwrap();
    let (status, headers, _) = send(app, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(cookie.contains("HttpOnly"));
    cookie.split(';').next().unwrap().to_string()
}

fn get(uri: &str, cookie: &str) -> Request<Body> {
    Request::get(uri).header(header::COOKIE, cookie).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn status_is_public_and_games_are_not() {
    let s = server("http://localhost:8080").await;
    let (status, _, body) = send(&s.app, Request::get("/api/v1/status").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&body);
    assert_eq!(body["local_login_enabled"], true);
    assert_eq!(body["oidc_enabled"], false);

    let (status, _, _) = send(&s.app, Request::get("/api/v1/games").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrong_password_and_missing_csrf_are_refused() {
    let s = server("http://localhost:8080").await;
    let req = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-coffer-csrf", "1")
        .body(Body::from(json!({"username": "admin", "password": "nope"}).to_string()))
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::BAD_REQUEST);

    let cookie = login(&s.app, "").await;
    // A state-changing request with the cookie but without the CSRF header.
    let req = Request::post("/api/v1/admin/library/scan").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn list_detail_and_ranged_download() {
    let s = server("http://localhost:8080").await;
    let cookie = login(&s.app, "").await;

    let (status, _, body) = send(&s.app, get("/api/v1/games", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let games = json_body(&body);
    let titles: Vec<&str> = games.as_array().unwrap().iter().map(|g| g["title"].as_str().unwrap()).collect();
    assert_eq!(titles, vec!["Alpha", "Beta"]);
    let alpha = games[0]["id"].as_i64().unwrap();
    assert_eq!(games[0]["kind"], "windows_setup");
    assert_eq!(games[1]["format"], "7z");

    let (status, _, body) = send(&s.app, get(&format!("/api/v1/games/{alpha}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["file_name"], "Alpha (W_S) (v1.0).zip");

    let (status, headers, body) = send(&s.app, get(&format!("/api/v1/games/{alpha}/download"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"0123456789");
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().contains("Alpha (W_S) (v1.0).zip"));
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");

    let req = Request::get(format!("/api/v1/games/{alpha}/download"))
        .header(header::COOKIE, &cookie)
        .header(header::RANGE, "bytes=4-")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"456789");

    let (status, _, _) = send(&s.app, get("/api/v1/games/9999/download", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // SHA-256 endpoint computes and caches the checksum on demand, and exposes it on game detail.
    let (status, _, body) = send(&s.app, get(&format!("/api/v1/games/{alpha}/sha256"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let checksum = json_body(&body);
    let expected: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(b"0123456789").iter().map(|b| format!("{b:02x}")).collect()
    };
    assert_eq!(checksum["sha256"], expected);
    assert_eq!(checksum["size_bytes"], 10);

    let (status, _, body) = send(&s.app, get(&format!("/api/v1/games/{alpha}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["sha256"], checksum["sha256"]);

    let (status, _, _) = send(&s.app, get("/api/v1/games/9999/sha256", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pairing_gives_a_device_token_with_restricted_visibility() {
    let s = server("http://localhost:8080").await;
    let cookie = login(&s.app, "").await;

    // A regular single sign-on user who may only see Beta.
    sqlx::query("INSERT INTO users (id, username, auth_source, oidc_issuer, oidc_subject, library_access, created_at) VALUES (50, 'player', 'oidc', 'i', 's', 'selected', 0)")
        .execute(&s.state.db)
        .await
        .unwrap();
    let beta: i64 =
        sqlx::query_scalar("SELECT id FROM games WHERE title = 'Beta'").fetch_one(&s.state.db).await.unwrap();
    let req = Request::put("/api/v1/admin/users/50/games")
        .header(header::COOKIE, &cookie)
        .header("x-coffer-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"game_ids": [beta]}).to_string()))
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::NO_CONTENT);

    // The device asks to pair.
    let req = Request::post("/api/v1/devices/pair/start")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"device_name": "Desk PC", "platform": "windows"}).to_string()))
        .unwrap();
    let (status, _, body) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::OK);
    let start = json_body(&body);
    let device_code = start["device_code"].as_str().unwrap().to_string();
    let user_code = start["user_code"].as_str().unwrap().to_string();
    assert!(start["verification_url"].as_str().unwrap().starts_with("http://localhost:8080/pair?code="));

    // The player approves it (stand-in for a browser session).
    s.state.pairing.decide(&user_code, 50, true);
    let req = Request::post("/api/v1/devices/pair/poll")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"device_code": device_code}).to_string()))
        .unwrap();
    let poll = json_body(&send(&s.app, req).await.2);
    assert_eq!(poll["status"], "approved");
    let token = poll["token"].as_str().unwrap().to_string();

    let bearer = |uri: &str| {
        Request::get(uri).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()
    };
    let (status, _, body) = send(&s.app, bearer("/api/v1/games")).await;
    assert_eq!(status, StatusCode::OK);
    let games = json_body(&body);
    assert_eq!(games.as_array().unwrap().len(), 1);
    assert_eq!(games[0]["title"], "Beta");

    let alpha: i64 =
        sqlx::query_scalar("SELECT id FROM games WHERE title = 'Alpha'").fetch_one(&s.state.db).await.unwrap();
    assert_eq!(send(&s.app, bearer(&format!("/api/v1/games/{alpha}/download"))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&s.app, bearer("/api/v1/admin/users")).await.0, StatusCode::FORBIDDEN);

    let (_, _, body) = send(&s.app, bearer("/api/v1/devices")).await;
    let devices = json_body(&body);
    assert_eq!(devices[0]["name"], "Desk PC");
    assert_eq!(devices[0]["current"], true);

    // Revoking the device locks it out.
    let id = devices[0]["id"].as_i64().unwrap();
    let req = Request::delete(format!("/api/v1/devices/{id}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&s.app, req).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&s.app, bearer("/api/v1/games")).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn works_under_a_sub_path() {
    let s = server("https://example.com/coffer").await;
    let cookie = login(&s.app, "/coffer").await;
    let (status, _, _) = send(&s.app, get("/coffer/api/v1/games", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, headers, _) = send(&s.app, Request::get("/").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/coffer/");
    let (status, _, _) = send(&s.app, Request::get("/coffer/api/v1/nope").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Unknown non-API paths are pages of the web app.
    let (status, headers, _) = send(&s.app, Request::get("/coffer/games/1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert_eq!(send(&s.app, Request::get("/healthz").body(Body::empty()).unwrap()).await.0, StatusCode::OK);
}

#[tokio::test]
async fn docs_are_public() {
    let s = server("http://localhost:8080").await;
    let (status, _, body) = send(&s.app, Request::get("/api/v1/docs").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!json_body(&body).as_array().unwrap().is_empty());
}
