//! Two "computers" syncing saves through a real Coffer server in-process.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;

use coffer_client_lib::saves::sync::{After, Before, Sync, SyncState};
use coffer_core::api::{PairPollResponse, PairStartResponse};
use coffer_core::saves::{Os, SaveEnvironment, Store};
use serde_json::json;

struct Server {
    url: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

const PASSWORD: &str = "a long test password";

async fn server() -> (Server, coffer_server::state::AppState) {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join("Tiny Game (W_P).zip"), b"zip").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let vars: HashMap<&str, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD", PASSWORD.to_string()),
        ("COFFER_BASE_URL", url.clone()),
        ("COFFER_LIBRARY_PATH", library.path().display().to_string()),
        ("COFFER_DATA_PATH", data.path().display().to_string()),
        ("COFFER_LUDUSAVI_MANIFEST_URL", "off".to_string()),
    ]);
    let config = coffer_server::config::Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
    let db = coffer_server::db::connect(&config.data_path).await.unwrap();
    coffer_server::auth::local::sync_local_admin(&db, config.local_admin.as_ref()).await.unwrap();
    let state = coffer_server::state::AppState::new(config, db).unwrap();
    state.library.scan().await.unwrap();
    let app = coffer_server::routes::router(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    (Server { url, _dirs: (library, data) }, state)
}

async fn pair(server: &Server, state: &coffer_server::state::AppState, name: &str) -> String {
    let http = reqwest::Client::new();
    let start: PairStartResponse = http
        .post(format!("{}/api/v1/devices/pair/start", server.url))
        .json(&json!({"device_name": name}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(state.pairing.decide(&start.user_code, 1, true));
    let poll: PairPollResponse = http
        .post(format!("{}/api/v1/devices/pair/poll", server.url))
        .json(&json!({"device_code": start.device_code}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let PairPollResponse::Approved { token, .. } = poll else { panic!("pairing failed") };
    token
}

/// Tells the server where the test game keeps its saves (admin API).
async fn configure_saves(server: &Server) {
    let http = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let login = http
        .post(format!("{}/api/v1/auth/login", server.url))
        .header("x-coffer-csrf", "1")
        .json(&json!({"username": "admin", "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert!(login.status().is_success());
    let set = http
        .put(format!("{}/api/v1/admin/games/1/saves", server.url))
        .header("x-coffer-csrf", "1")
        .json(&json!({"manifest_name": "", "custom_paths": ["<winAppData>/TinyStudio"]}))
        .send()
        .await
        .unwrap();
    assert!(set.status().is_success(), "{}", set.text().await.unwrap());
}

/// One simulated computer.
struct Pc {
    name: &'static str,
    token: String,
    home: tempfile::TempDir,
    games: tempfile::TempDir,
    work: tempfile::TempDir,
    state: SyncState,
}

impl Pc {
    fn new(name: &'static str, token: String) -> Self {
        let pc = Self {
            name,
            token,
            home: tempfile::tempdir().unwrap(),
            games: tempfile::tempdir().unwrap(),
            work: tempfile::tempdir().unwrap(),
            state: SyncState::default(),
        };
        std::fs::create_dir_all(pc.games.path().join("Tiny Game")).unwrap();
        pc
    }

    fn save_file(&self) -> std::path::PathBuf {
        self.home.path().join("AppData/Roaming/TinyStudio/slot1.sav")
    }

    fn write_save(&self, text: &str) {
        let file = self.save_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read_save(&self) -> Option<String> {
        std::fs::read_to_string(self.save_file()).ok()
    }

    fn sync<'a>(&'a self, http: &'a reqwest::Client, server: &'a str) -> Sync<'a> {
        Sync {
            http,
            server,
            token: &self.token,
            game_id: 1,
            device_name: self.name,
            env: env(self.games.path(), self.home.path()),
            work_dir: self.work.path().join("work"),
            backups_dir: self.work.path().join("backups"),
        }
    }
}

fn env(games: &Path, home: &Path) -> SaveEnvironment {
    SaveEnvironment {
        os: Os::Linux,
        stores: vec![Store::Gog],
        root: games.display().to_string(),
        game_dir: "Tiny Game".into(),
        home: home.display().to_string(),
        user_name: "me".into(),
        win_app_data: Some(home.join("AppData/Roaming").display().to_string()),
        win_local_app_data: None,
        win_local_app_data_low: None,
        win_documents: None,
        win_public: None,
        win_program_data: None,
        win_dir: None,
        xdg_data: None,
        xdg_config: None,
    }
}

#[tokio::test]
async fn two_computers_sync_and_resolve_a_conflict() {
    let (server, state) = server().await;
    let http = reqwest::Client::new();
    let mut a = Pc::new("PC A", pair(&server, &state, "PC A").await);
    let mut b = Pc::new("PC B", pair(&server, &state, "PC B").await);

    // Without known save locations nothing happens.
    let mut st = a.state.clone();
    assert_eq!(a.sync(&http, &server.url).before_play(&mut st).await.unwrap(), Before::NotConfigured);
    configure_saves(&server).await;

    // A plays first and uploads.
    let mut st = a.state.clone();
    assert_eq!(a.sync(&http, &server.url).before_play(&mut st).await.unwrap(), Before::UpToDate);
    a.write_save("A: chapter 1");
    let After::Uploaded(v1) = a.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    a.state = st;
    assert_eq!(v1.device_name.as_deref(), Some("PC A"));
    // Nothing changed: no second upload.
    let mut st = a.state.clone();
    assert_eq!(a.sync(&http, &server.url).upload(&mut st, false).await.unwrap(), After::Unchanged);

    // B gets A's saves before playing, then plays on.
    let mut st = b.state.clone();
    assert!(matches!(b.sync(&http, &server.url).before_play(&mut st).await.unwrap(), Before::Restored(_)));
    assert_eq!(b.read_save().as_deref(), Some("A: chapter 1"));
    b.write_save("B: chapter 2");
    let After::Uploaded(v2) = b.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    b.state = st;
    assert_eq!(v2.base_id, Some(v1.id));

    // Back on A: B's progress arrives.
    let mut st = a.state.clone();
    assert!(matches!(a.sync(&http, &server.url).before_play(&mut st).await.unwrap(), Before::Restored(_)));
    assert_eq!(a.read_save().as_deref(), Some("B: chapter 2"));
    a.state = st;

    // Both play without syncing in between (B was offline): a conflict.
    a.write_save("A: chapter 3a");
    let mut st = a.state.clone();
    let After::Uploaded(_) = a.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    a.state = st;
    b.write_save("B: chapter 3b");
    let mut st = b.state.clone();
    let Before::Conflict(head) = b.sync(&http, &server.url).before_play(&mut st).await.unwrap() else { panic!() };
    assert_eq!(head.device_name.as_deref(), Some("PC A"));
    // Uploading without deciding is refused...
    let After::Conflict(_) = b.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    // ...B keeps its own saves; A's stay on the server as an older version.
    let After::Uploaded(v4) = b.sync(&http, &server.url).upload(&mut st, true).await.unwrap() else { panic!() };
    b.state = st;
    let list = b.sync(&http, &server.url).list().await.unwrap();
    assert_eq!(list.head.unwrap().id, v4.id);
    assert_eq!(list.snapshots.len(), 4);

    // A takes B's version; its own was backed up first.
    let mut st = a.state.clone();
    assert!(matches!(a.sync(&http, &server.url).before_play(&mut st).await.unwrap(), Before::Restored(_)));
    assert_eq!(a.read_save().as_deref(), Some("B: chapter 3b"));
    let backups: Vec<_> = std::fs::read_dir(a.work.path().join("backups")).unwrap().collect();
    assert!(!backups.is_empty());
}

#[tokio::test]
async fn a_restored_older_version_survives_play_and_becomes_the_newest() {
    let (server, state) = server().await;
    configure_saves(&server).await;
    let http = reqwest::Client::new();
    let a = Pc::new("PC A", pair(&server, &state, "PC A").await);
    let mut st = a.state.clone();

    a.write_save("version one");
    let After::Uploaded(v1) = a.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    a.write_save("version two");
    let After::Uploaded(v2) = a.sync(&http, &server.url).upload(&mut st, false).await.unwrap() else { panic!() };
    assert_ne!(v1.id, v2.id);

    // Restore v1, as the "Restore" button does.
    let sync = a.sync(&http, &server.url);
    let config = sync.config().await.unwrap();
    let local = sync.local(&config).await.unwrap();
    sync.restore(&v1, &local, &mut st).await.unwrap();
    st.force_next_upload = true;
    assert_eq!(a.read_save().as_deref(), Some("version one"));

    // Play does not put v2 back...
    assert_eq!(sync.before_play(&mut st).await.unwrap(), Before::UpToDate);
    assert_eq!(a.read_save().as_deref(), Some("version one"));
    // ...and uploading (even without changes) makes it the newest version.
    let After::Uploaded(v3) = sync.upload(&mut st, false).await.unwrap() else { panic!() };
    assert_eq!(v3.fingerprint, v1.fingerprint);
    assert_eq!(sync.list().await.unwrap().head.unwrap().id, v3.id);
    assert!(!st.force_next_upload);
}

#[tokio::test]
async fn an_archive_of_another_game_is_refused_before_writing() {
    use coffer_client_lib::saves::archive;
    // A fake server that answers with saves of game 99 for game 1.
    let source = tempfile::tempdir().unwrap();
    let env_src = env(source.path(), source.path());
    let file = source.path().join("AppData/Roaming/TinyStudio/slot1.sav");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "intruder").unwrap();
    let local = archive::describe(&[file], &env_src).unwrap();
    let zip_path = source.path().join("wrong.zip");
    archive::pack(&local, 99, "elsewhere", &zip_path).unwrap();
    let bytes = std::fs::read(&zip_path).unwrap();
    let app = axum::Router::new().route(
        "/api/v1/games/1/saves/5",
        axum::routing::get(move || {
            let bytes = bytes.clone();
            async move { bytes }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let pc = Pc::new("PC", "t".into());
    pc.write_save("mine");
    let http = reqwest::Client::new();
    let sync = pc.sync(&http, &url);
    let snapshot = coffer_core::api::SaveSnapshot {
        id: 5,
        created_at: 0,
        device_id: None,
        device_name: None,
        size_bytes: 0,
        file_count: 1,
        fingerprint: String::new(),
        base_id: None,
    };
    let mine = archive::describe(&[pc.save_file()], &env(pc.games.path(), pc.home.path())).unwrap();
    let mut st = SyncState::default();
    let err = sync.restore(&snapshot, &mine, &mut st).await.unwrap_err();
    assert!(err.to_string().contains("another game"), "{err}");
    assert_eq!(pc.read_save().as_deref(), Some("mine"));
    assert!(!pc.work.path().join("backups").exists(), "no backup should be made for a refused archive");
}
