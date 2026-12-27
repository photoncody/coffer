//! Install and launch overrides: an admin's per-game installer and program,
//! each user's own program, and programs that mods bring.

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

struct Server {
    app: Router,
    cookie: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

/// An admin (signed in by cookie) and two players with device tokens
/// "p1" and "p2", who both see every game.
async fn server() -> (Server, AppState) {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("Skyrim (W_S).zip"), b"zip").unwrap();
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
    for (id, token) in [(10, "p1"), (11, "p2")] {
        sqlx::query(
            "INSERT INTO users (id, username, auth_source, oidc_issuer, oidc_subject, library_access, created_at) \
             VALUES (?, ?, 'oidc', 'i', ?, 'all', 0)",
        )
        .bind(id)
        .bind(token)
        .bind(token)
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO devices (user_id, name, token_hash, created_at) VALUES (?, 'PC', ?, 0)")
            .bind(id)
            .bind(coffer_server::util::hash_token(token))
            .execute(&state.db)
            .await
            .unwrap();
    }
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

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn admin(s: &Server, method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, &s.cookie)
        .header("x-coffer-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn player(token: &str, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map(|b| Body::from(b.to_string())).unwrap_or_default())
        .unwrap()
}

async fn game_id(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT id FROM games").fetch_one(&state.db).await.unwrap()
}

#[tokio::test]
async fn admin_sets_installer_and_launcher() {
    let (s, state) = server().await;
    let id = game_id(&state).await;
    let uri = format!("/api/v1/admin/games/{id}/install-options");

    // Defaults: detect everything.
    let (_, detail) = send(&s.app, player("p1", "GET", &format!("/api/v1/games/{id}"), None)).await;
    assert_eq!(
        detail["installer"],
        json!({"mode": "auto", "path": null, "type": "auto", "args": null, "ok_codes": [], "then": []})
    );
    assert_eq!(detail["launch_override"], Value::Null);
    assert_eq!(detail["my_launch"], Value::Null);

    // Players can't change them.
    let req = player("p1", "PUT", &uri, Some(json!({"installer": {"mode": "portable"}})));
    assert_eq!(send(&s.app, req).await.0, StatusCode::FORBIDDEN);

    // Bad paths are refused.
    for body in [
        json!({"installer": {"mode": "file"}}),
        json!({"installer": {"mode": "file", "path": "../setup.exe"}}),
        json!({"installer": {"ok_codes": (1..=21).collect::<Vec<u32>>()}}),
        json!({"launch": {"exe": "C:/Windows/notepad.exe"}}),
        json!({"launch": {"exe": "game.exe", "working_dir": "../.."}}),
        json!({"launch": {"exe": "game.exe", "args": "a\nb"}}),
    ] {
        assert_eq!(send(&s.app, admin(&s, "PUT", &uri, body.clone())).await.0, StatusCode::BAD_REQUEST, "{body}");
    }

    let body = json!({
        "installer": {"mode": "file", "path": "Skyrim\\install_skyrim.exe", "type": "nsis", "args": "/S /D={dir}",
                      "ok_codes": [3221226525u32, 0]},
        "launch": {"exe": ".\\bin\\SkyrimLauncher.exe", "args": " -windowed ", "working_dir": "bin"},
    });
    let (status, detail) = send(&s.app, admin(&s, "PUT", &uri, body)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["installer"],
        json!({"mode": "file", "path": "Skyrim/install_skyrim.exe", "type": "nsis", "args": "/S /D={dir}",
               "ok_codes": [3221226525u32], "then": []})
    );
    assert_eq!(
        detail["launch_override"],
        json!({"exe": "bin/SkyrimLauncher.exe", "args": "-windowed", "working_dir": "bin"})
    );

    // Every player sees them.
    let (_, detail) = send(&s.app, player("p2", "GET", &format!("/api/v1/games/{id}"), None)).await;
    assert_eq!(detail["installer"]["mode"], "file");
    assert_eq!(detail["launch_override"]["exe"], "bin/SkyrimLauncher.exe");

    // Portable drops the installer's file, type and arguments; an empty
    // program clears the launcher.
    let body = json!({
        "installer": {"mode": "portable", "path": "x.exe", "type": "msi", "args": "/x", "ok_codes": [5]},
        "launch": {"exe": "  "},
    });
    let (_, detail) = send(&s.app, admin(&s, "PUT", &uri, body)).await;
    assert_eq!(
        detail["installer"],
        json!({"mode": "portable", "path": null, "type": "auto", "args": null, "ok_codes": [], "then": []})
    );
    assert_eq!(detail["launch_override"], Value::Null);
}

#[tokio::test]
async fn admin_sets_several_installers() {
    let (s, state) = server().await;
    let id = game_id(&state).await;
    let uri = format!("/api/v1/admin/games/{id}/install-options");
    let body = json!({"installer": {"mode": "file", "path": "setup.exe", "then": [
        {"path": "Patches\\patch_1.1.exe"},
        {"path": "Mod/setup.exe", "type": "interactive", "args": " /lang=en ", "ok_codes": [5]},
    ]}});
    let (status, detail) = send(&s.app, admin(&s, "PUT", &uri, body)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let then = json!([
        {"path": "Patches/patch_1.1.exe", "type": "auto", "args": null, "ok_codes": []},
        {"path": "Mod/setup.exe", "type": "interactive", "args": "/lang=en", "ok_codes": [5]},
    ]);
    assert_eq!(detail["installer"]["then"], then);
    // Players get them in the same order.
    let (_, detail) = send(&s.app, player("p1", "GET", &format!("/api/v1/games/{id}"), None)).await;
    assert_eq!(detail["installer"]["then"], then);

    let bad = json!({"installer": {"mode": "file", "path": "setup.exe", "then": [{"path": "../x.exe"}]}});
    assert_eq!(send(&s.app, admin(&s, "PUT", &uri, bad)).await.0, StatusCode::BAD_REQUEST);

    // Back to automatic drops them.
    let auto = json!({"installer": {"mode": "auto", "then": [{"path": "x.exe"}]}});
    let (_, detail) = send(&s.app, admin(&s, "PUT", &uri, auto)).await;
    assert_eq!(detail["installer"]["then"], json!([]));
}

#[tokio::test]
async fn each_user_has_their_own_launcher() {
    let (s, state) = server().await;
    let id = game_id(&state).await;
    let uri = format!("/api/v1/games/{id}/launch");
    let detail_uri = format!("/api/v1/games/{id}");

    assert_eq!(
        send(&s.app, player("p1", "PUT", &uri, Some(json!({"exe": "../evil.exe"})))).await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, detail) =
        send(&s.app, player("p1", "PUT", &uri, Some(json!({"exe": "skse64_loader.exe", "args": "-forcesteamloader"}))))
            .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["my_launch"],
        json!({"exe": "skse64_loader.exe", "args": "-forcesteamloader", "working_dir": ""})
    );

    // Saving again replaces it.
    let (_, detail) = send(&s.app, player("p1", "PUT", &uri, Some(json!({"exe": "loader2.exe"})))).await;
    assert_eq!(detail["my_launch"]["exe"], "loader2.exe");

    // Another user doesn't see it, nor does the admin.
    let (_, other) = send(&s.app, player("p2", "GET", &detail_uri, None)).await;
    assert_eq!(other["my_launch"], Value::Null);
    let (_, admin_view) = send(&s.app, admin(&s, "GET", &detail_uri, Value::Null)).await;
    assert_eq!(admin_view["my_launch"], Value::Null);

    // Reset.
    assert_eq!(send(&s.app, player("p1", "DELETE", &uri, None)).await.0, StatusCode::NO_CONTENT);
    let (_, detail) = send(&s.app, player("p1", "GET", &detail_uri, None)).await;
    assert_eq!(detail["my_launch"], Value::Null);

    // Unknown games are 404.
    assert_eq!(
        send(&s.app, player("p1", "PUT", "/api/v1/games/999/launch", Some(json!({"exe": "a.exe"})))).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn mods_can_bring_a_launcher() {
    let (s, state) = server().await;
    let id = game_id(&state).await;
    let body = json!({"name": "SKSE", "launch": {"exe": "skse64_loader.exe", "args": "-x"}});
    let (status, created) = send(&s.app, admin(&s, "POST", &format!("/api/v1/admin/games/{id}/mods"), body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["launch"], json!({"exe": "skse64_loader.exe", "args": "-x", "working_dir": ""}));
    let mod_id = created["id"].as_i64().unwrap();

    let uri = format!("/api/v1/admin/games/{id}/mods/{mod_id}");
    let bad = json!({"name": "SKSE", "launch": {"exe": "../x.exe"}});
    assert_eq!(send(&s.app, admin(&s, "PUT", &uri, bad)).await.0, StatusCode::BAD_REQUEST);
    // Leaving it out (or empty) removes it.
    let (_, edited) = send(&s.app, admin(&s, "PUT", &uri, json!({"name": "SKSE", "launch": {"exe": ""}}))).await;
    assert_eq!(edited["launch"], Value::Null);
}
