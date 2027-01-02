//! The game's mods folder, and mods from Nexus Mods (a stand-in for its API).

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request as AxumRequest, State};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use coffer_server::config::{Config, NexusConfig};
use coffer_server::state::AppState;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "a very long test password";
const MD5: &str = "0123456789abcdef0123456789abcdef";

struct Server {
    app: Router,
    cookie: String,
    state: AppState,
    game: i64,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn server(nexus: Option<&FakeNexus>) -> Server {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("X4 Foundations (W_S).zip"), b"zip").unwrap();
    let vars: HashMap<&str, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD", PASSWORD.to_string()),
        ("COFFER_LIBRARY_PATH", library.path().display().to_string()),
        ("COFFER_DATA_PATH", data.path().display().to_string()),
        ("COFFER_LUDUSAVI_MANIFEST_URL", "off".to_string()),
    ]);
    let mut config = Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
    config.nexus = nexus.map(|n| NexusConfig { api_key: "secret-key".into(), api_url: n.url.clone() });
    let db = coffer_server::db::connect(&config.data_path).await.unwrap();
    coffer_server::auth::local::sync_local_admin(&db, config.local_admin.as_ref()).await.unwrap();
    let state = AppState::new(config, db).unwrap();
    state.library.scan().await.unwrap();
    let game = sqlx::query_scalar("SELECT id FROM games").fetch_one(&state.db).await.unwrap();
    let app = coffer_server::routes::router(state.clone());
    let login = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-coffer-csrf", "1")
        .body(Body::from(json!({"username": "admin", "password": PASSWORD}).to_string()))
        .unwrap();
    let res = app.clone().oneshot(login).await.unwrap();
    let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    Server { app, cookie, state, game, _dirs: (library, data) }
}

impl Server {
    async fn send(&self, method: &str, path: &str, body: impl Into<Body>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::COOKIE, &self.cookie)
            .header("x-coffer-csrf", "1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// An admin request about the game that must succeed.
    async fn admin(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.send(method, &format!("/admin/games/{}{path}", self.game), body.to_string()).await;
        assert!(status.is_success(), "{method} {path}: {status} {answer}");
        answer
    }

    async fn refused(&self, method: &str, path: &str, body: Value) -> String {
        let (status, answer) = self.send(method, &format!("/admin/games/{}{path}", self.game), body.to_string()).await;
        assert!(status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE, "{status} {answer}");
        answer["message"].as_str().unwrap().to_string()
    }

    async fn add_mod(&self, fields: Value) -> i64 {
        self.admin("POST", "/mods", fields).await["id"].as_i64().unwrap()
    }

    async fn upload(&self, mod_id: i64) {
        let path = format!("/admin/games/{}/mods/{mod_id}/file?file_name=mod.zip", self.game);
        assert_eq!(self.send("PUT", &path, zip()).await.0, StatusCode::OK);
    }

    async fn mods(&self) -> Value {
        self.send("GET", &format!("/games/{}/mods", self.game), Body::empty()).await.1
    }

    /// Waits for a download to end; its error, if it failed.
    async fn imported(&self) -> Option<String> {
        for _ in 0..200 {
            let imports = self.admin("GET", "/mod-imports", Value::Null).await;
            match imports.as_array().unwrap().first() {
                None => return None,
                Some(i) if i["error"].is_string() => return i["error"].as_str().map(str::to_string),
                Some(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
        panic!("the download never ended");
    }
}

fn zip() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    zip.start_file("vro/content.xml", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"<content/>").unwrap();
    zip.finish().unwrap();
    buf.into_inner()
}

/// Paths asked for, with the API key that came along.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

#[derive(Clone, Default)]
struct Behaviour {
    premium: bool,
    broken_archive: bool,
}

struct FakeNexus {
    url: String,
    behaviour: Arc<Mutex<Behaviour>>,
    seen: Seen,
}

#[derive(Clone)]
struct Fake {
    base: String,
    behaviour: Arc<Mutex<Behaviour>>,
    seen: Seen,
}

async fn fake_answer(State(fake): State<Fake>, req: AxumRequest) -> Response {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let key = req.headers().get("apikey").map(|v| v.to_str().unwrap().to_string());
    fake.seen.lock().unwrap().push((path.clone(), key.clone()));
    let behaviour = fake.behaviour.lock().unwrap().clone();
    if path == "/cdn/vro.zip" {
        return if behaviour.broken_archive { "<html>busy</html>".into_response() } else { zip().into_response() };
    }
    if key.as_deref() != Some("secret-key") || req.headers().get("application-name").is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let info = json!({"mod_id": 305, "name": "VRO &amp; more", "summary": "Rebalances<br />ships", "version": "4",
                      "author": "Shuulo", "available": true});
    let file = json!({"file_id": 77, "name": "VRO", "version": "4.2", "category_name": "MAIN", "size_in_bytes": 1234,
                      "file_name": "VRO-305-4-2-1612345678.zip", "uploaded_timestamp": 1612345678});
    match path.as_str() {
        "/users/validate.json" => Json(json!({"is_premium": behaviour.premium})).into_response(),
        "/games/x4foundations/mods/305.json" => Json(info).into_response(),
        "/games/x4foundations/mods/305/files.json" => Json(json!({"files": [
            {"file_id": 70, "name": "VRO", "version": "4.1", "category_name": "OLD_VERSION", "size_kb": 1,
             "file_name": "VRO-305-4-1-1600000000.zip", "uploaded_timestamp": 1600000000},
            {"file_id": 60, "name": "Gone", "category_name": null, "file_name": "x.zip"},
            file,
        ]}))
        .into_response(),
        "/games/x4foundations/mods/305/files/77/download_link.json" => {
            if behaviour.premium || query == "key=k&expires=9" {
                Json(json!([{"name": "CDN", "short_name": "CDN", "URI": format!("{}/cdn/vro.zip", fake.base)}]))
                    .into_response()
            } else {
                StatusCode::FORBIDDEN.into_response()
            }
        }
        p if p == format!("/games/x4foundations/mods/md5_search/{MD5}.json") => {
            Json(json!([{"mod": info, "file_details": file}])).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn fake_nexus(premium: bool) -> FakeNexus {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake = Fake {
        base: base.clone(),
        behaviour: Arc::new(Mutex::new(Behaviour { premium, broken_archive: false })),
        seen: Arc::default(),
    };
    let (behaviour, seen) = (fake.behaviour.clone(), fake.seen.clone());
    tokio::spawn(async move { axum::serve(listener, Router::new().fallback(fake_answer).with_state(fake)).await });
    FakeNexus { url: base, behaviour, seen }
}

#[tokio::test]
async fn mods_follow_the_games_mods_folder() {
    let s = server(None).await;
    let common = s.add_mod(json!({"name": "VRO: Overhaul", "use_game_folder": true, "strip_top_folder": true})).await;
    let special = s.add_mod(json!({"name": "Loader", "target_dir": "bin"})).await;
    s.upload(common).await;
    s.upload(special).await;

    let refused = s.refused("PUT", "/mod-settings", json!({"folder": "../x"})).await;
    assert!(refused.contains("inside the game's folder"), "{refused}");

    let settings = json!({"folder": "\\extensions\\", "own_folder": true, "nexus_domain": "X4Foundations"});
    let detail = s.admin("PUT", "/mod-settings", settings.clone()).await;
    let saved = json!({"folder": "extensions", "own_folder": true, "nexus_domain": "x4foundations"});
    assert_eq!(detail["mod_settings"], saved);

    // Only the mod that follows the setting moved, and clients are told.
    let place = |m: &Value| {
        (m["target_dir"].clone(), m["own_folder"].clone(), m["strip_top_folder"].clone(), m["revision"].clone())
    };
    let mods = s.mods().await;
    assert_eq!(place(&mods[1]), (json!("extensions"), json!("VRO Overhaul"), json!(false), json!(2)));
    assert_eq!(place(&mods[0]), (json!("bin"), json!(null), json!(false), json!(1)));

    // Saving the same settings again, or renaming a mod, is no update.
    s.admin("PUT", "/mod-settings", settings).await;
    let renamed = s
        .admin(
            "PUT",
            &format!("/mods/{common}"),
            json!({"name": "VRO", "use_game_folder": true, "strip_top_folder": true}),
        )
        .await;
    assert_eq!(place(&renamed), (json!("extensions"), json!("VRO"), json!(false), json!(2)));
    // Going somewhere else is.
    let moved = s.admin("PUT", &format!("/mods/{common}"), json!({"name": "VRO", "target_dir": "other"})).await;
    assert_eq!(place(&moved), (json!("other"), json!(null), json!(false), json!(3)));
}

#[tokio::test]
async fn ids_of_deleted_mods_are_not_used_again() {
    let s = server(None).await;
    let first = s.add_mod(json!({"name": "A"})).await;
    s.admin("DELETE", &format!("/mods/{first}"), Value::Null).await;
    assert!(s.add_mod(json!({"name": "B"})).await > first);
}

#[tokio::test]
async fn looks_up_links_and_archives() {
    let off = server(None).await;
    assert!(off.refused("POST", "/mod-lookup", json!({"link": "x"})).await.contains("COFFER_NEXUS_API_KEY"));

    let nexus = fake_nexus(false).await;
    let s = server(Some(&nexus)).await;
    let (_, status) = s.send("GET", "/status", Body::empty()).await;
    assert_eq!(status["nexus_enabled"], true);

    assert!(s.refused("POST", "/mod-lookup", json!({"link": "https://example.com"})).await.contains("address"));
    let found =
        s.admin("POST", "/mod-lookup", json!({"link": "https://www.nexusmods.com/x4foundations/mods/305"})).await;
    assert_eq!(found["name"], "VRO & more");
    assert_eq!(found["summary"], "Rebalances ships");
    assert_eq!(found["author"], "Shuulo");
    assert_eq!((found["file_id"].as_i64(), found["version"].as_str()), (Some(77), Some("4.2")));
    assert_eq!(found["can_download"], false);
    let files: Vec<_> = found["files"].as_array().unwrap().iter().map(|f| f["file_id"].as_i64().unwrap()).collect();
    assert_eq!(files, [77, 70], "deleted files are left out");

    // Archives need to know which game; the first linked mod tells.
    let by_name = |name: &str| json!({"file_name": name});
    assert!(s.refused("POST", "/mod-lookup", by_name("x-305.zip")).await.contains("mod settings"));
    s.add_mod(json!({"name": "VRO", "nexus": {"domain": "x4foundations", "mod_id": 305}})).await;

    let found = s.admin("POST", "/mod-lookup", by_name("VRO-305-4-1-1600000000 (1).zip")).await;
    assert_eq!((found["file_id"].as_i64(), found["version"].as_str()), (Some(70), Some("4.1")));
    // The right number in another file's name is not enough.
    assert_eq!(s.admin("POST", "/mod-lookup", by_name("Other-305-9.zip")).await, Value::Null);
    let found = s.admin("POST", "/mod-lookup", json!({"md5": MD5.to_uppercase()})).await;
    assert_eq!(found["file_id"], 77);
    assert_eq!(s.admin("POST", "/mod-lookup", json!({"md5": "f".repeat(32)})).await, Value::Null);
    assert!(s.refused("POST", "/mod-lookup", json!({"md5": "../../users"})).await.contains("MD5"));
}

#[tokio::test]
async fn downloads_archives_from_nexus() {
    let nexus = fake_nexus(true).await;
    let s = server(Some(&nexus)).await;
    let unlinked = s.add_mod(json!({"name": "Unlinked"})).await;
    let refused = s.refused("POST", &format!("/mods/{unlinked}/nexus"), json!({"file_id": 77})).await;
    assert!(refused.contains("not linked"), "{refused}");

    let id = s.add_mod(json!({"name": "VRO", "nexus": {"domain": "x4foundations", "mod_id": 305}})).await;
    let import = format!("/mods/{id}/nexus");
    s.admin("POST", &import, json!({"file_id": 77})).await;
    assert_eq!(s.imported().await, None);
    let mods = s.mods().await;
    let vro = mods.as_array().unwrap().iter().find(|m| m["id"] == id).unwrap();
    assert_eq!((vro["file_name"].as_str(), vro["revision"].as_i64()), (Some("VRO-305-4-2-1612345678.zip"), Some(1)));
    assert_eq!(vro["nexus_url"], "https://www.nexusmods.com/x4foundations/mods/305");
    let stored = s.state.config.data_path.join("mods").join(format!("{id}.zip"));
    assert_eq!(std::fs::read(&stored).unwrap(), zip());
    let cdn: Vec<_> = nexus.seen.lock().unwrap().iter().filter(|(p, _)| p.starts_with("/cdn")).cloned().collect();
    assert_eq!(cdn, [("/cdn/vro.zip".to_string(), None)], "the key only goes to the API");

    // A broken download keeps the archive there was, and says why.
    nexus.behaviour.lock().unwrap().broken_archive = true;
    s.admin("POST", &import, json!({"file_id": 77})).await;
    let error = s.imported().await.unwrap();
    assert!(error.contains("not a valid zip"), "{error}");
    assert_eq!(std::fs::read(&stored).unwrap(), zip());
    assert!(!s.state.config.data_path.join("mods").join(format!("{id}.nexus")).exists());

    // Without Premium only the nxm:// link of that very file allows it.
    *nexus.behaviour.lock().unwrap() = Behaviour::default();
    let refused = s.refused("POST", &import, json!({"file_id": 77})).await;
    assert!(refused.contains("Premium"), "{refused}");
    let other = "nxm://x4foundations/mods/306/files/77?key=k&expires=9";
    s.refused("POST", &import, json!({"file_id": 77, "link": other})).await;
    let link = "nxm://x4foundations/mods/305/files/77?key=k&expires=9";
    s.admin("POST", &import, json!({"file_id": 77, "link": link})).await;
    assert_eq!(s.imported().await, None, "and the earlier error is gone");
}
