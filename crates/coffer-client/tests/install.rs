//! Installs a portable game from a real Coffer server running in-process.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use coffer_client_lib::install::download::Download;
use coffer_client_lib::install::{InstallJob, Phase, Report};
use coffer_client_lib::installed::{LaunchSource, MARKER_FILE};
use coffer_core::api::{GameDetail, InstallerMode, InstallerOverride, LaunchSpec, PairPollResponse, PairStartResponse};

struct Server {
    url: String,
    token: String,
    archive_bytes: Vec<u8>,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

fn portable_zip() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("Tiny Game/TinyGame.exe", opts).unwrap();
        w.write_all(&vec![0x4d; 200_000]).unwrap();
        w.start_file("Tiny Game/unins000.exe", opts).unwrap();
        w.write_all(b"MZ").unwrap();
        w.start_file("Tiny Game/data/level.pak", opts).unwrap();
        w.write_all(b"level data").unwrap();
        w.finish().unwrap();
    }
    buf.into_inner()
}

async fn server() -> Server {
    server_with("Tiny Game (W_P) (v1.0).zip", portable_zip()).await
}

async fn server_with(file_name: &str, archive_bytes: Vec<u8>) -> Server {
    let library = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(library.path().join(file_name), &archive_bytes).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let vars: HashMap<&str, String> = HashMap::from([
        ("COFFER_ADMIN_PASSWORD", "a long test password".to_string()),
        ("COFFER_BASE_URL", url.clone()),
        ("COFFER_LIBRARY_PATH", library.path().display().to_string()),
        ("COFFER_DATA_PATH", data.path().display().to_string()),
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

    // Pair a device for the local admin (user 1).
    let http = reqwest::Client::new();
    let start: PairStartResponse = http
        .post(format!("{url}/api/v1/devices/pair/start"))
        .json(&serde_json::json!({"device_name": "test"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(state.pairing.decide(&start.user_code, 1, true));
    let poll: PairPollResponse = http
        .post(format!("{url}/api/v1/devices/pair/poll"))
        .json(&serde_json::json!({"device_code": start.device_code}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let PairPollResponse::Approved { token, .. } = poll else { panic!("pairing failed") };
    Server { url, token, archive_bytes, _dirs: (library, data) }
}

async fn game(server: &Server) -> GameDetail {
    reqwest::Client::new()
        .get(format!("{}/api/v1/games/1", server.url))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn download_resumes_a_partial_file() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("1.zip");
    let url = format!("{}/api/v1/games/1/download", server.url);

    // An earlier attempt got the first 1000 bytes.
    std::fs::write(dir.path().join("1.zip.part"), &server.archive_bytes[..1000]).unwrap();
    let meta = serde_json::json!({"url": url, "total": server.archive_bytes.len(), "last_modified": null});
    std::fs::write(dir.path().join("1.zip.part.json"), meta.to_string()).unwrap();

    let mut first_report = None;
    let http = reqwest::Client::new();
    Download { http: &http, url, token: &server.token, dest: dest.clone(), cancel: Arc::new(AtomicBool::new(false)) }
        .run(|done, total| {
            first_report.get_or_insert((done, total));
        })
        .await
        .unwrap();
    assert_eq!(first_report, Some((1000, server.archive_bytes.len() as u64)), "did not resume at byte 1000");
    assert_eq!(std::fs::read(&dest).unwrap(), server.archive_bytes);
    assert!(!dir.path().join("1.zip.part.json").exists());
}

#[tokio::test]
async fn installs_a_portable_game() {
    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = phases.clone();
    let report: Report = Arc::new(move |phase, _, _, _| {
        let mut p = seen.lock().unwrap();
        if p.last() != Some(&phase) {
            p.push(phase);
        }
    });

    let record = InstallJob {
        http: reqwest::Client::new(),
        server_url: server.url.clone(),
        token: server.token.clone(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report,
    }
    .run()
    .await
    .unwrap();

    let dir = root.path().join("Tiny Game");
    assert_eq!(record.install_dir, dir);
    assert!(dir.join("TinyGame.exe").is_file());
    assert_eq!(std::fs::read(dir.join("data/level.pak")).unwrap(), b"level data");
    assert!(dir.join(MARKER_FILE).is_file());
    assert_eq!(record.launch.unwrap().exe, "TinyGame.exe");
    assert_eq!(record.version.as_deref(), Some("1.0"));
    // Temporary files are gone.
    assert!(!root.path().join(".coffer-temp").exists());
    assert_eq!(
        *phases.lock().unwrap(),
        vec![Phase::Downloading, Phase::Verifying, Phase::Extracting, Phase::Installing, Phase::Finishing]
    );
}

fn job(server: &Server, game: GameDetail, root: &std::path::Path) -> InstallJob {
    InstallJob {
        http: reqwest::Client::new(),
        server_url: server.url.clone(),
        token: server.token.clone(),
        game,
        install_root: root.to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(|_, _, _, _| {}),
    }
}

#[tokio::test]
async fn keeps_the_admins_and_users_launch_choices() {
    let server = server().await;
    let mut game = game(&server).await;
    assert!(game.installer.is_default() && game.launch_override.is_none() && game.my_launch.is_none());
    let spec = |exe: &str| LaunchSpec { exe: exe.into(), args: String::new(), working_dir: String::new() };
    game.launch_override = Some(spec("data/level.pak"));
    game.my_launch = Some(spec("missing_loader.exe"));
    let root = tempfile::tempdir().unwrap();
    let record = job(&server, game, root.path()).run().await.unwrap();
    assert_eq!(record.launch.as_ref().unwrap().exe, "TinyGame.exe");
    assert_eq!(record.admin_launch, Some(spec("data/level.pak")));
    assert_eq!(record.user_launch, Some(spec("missing_loader.exe")));
    // The user's program isn't there, so the admin's is used.
    let effective = record.effective_launch().unwrap();
    assert_eq!((effective.source, effective.target.exe.as_str()), (LaunchSource::Admin, "data/level.pak"));
}

#[tokio::test]
async fn an_installer_the_archive_lacks_fails_clearly() {
    let server = server().await;
    let mut game = game(&server).await;
    game.installer =
        InstallerOverride { mode: InstallerMode::File, path: Some("Tiny Game/setup.exe".into()), ..Default::default() };
    let root = tempfile::tempdir().unwrap();
    let err = job(&server, game, root.path()).run().await.unwrap_err();
    assert!(err.to_string().contains("Tiny Game/setup.exe, is not in the archive"), "{err}");
    assert!(!root.path().join("Tiny Game").join("TinyGame.exe").exists());
}

/// Runs real programs, in the order an admin gave, through the same code as
/// installers. Batch files stand in for them.
#[cfg(windows)]
#[tokio::test]
async fn runs_the_installers_an_admin_listed_in_order() {
    use coffer_core::api::InstallerStep;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        for (path, script) in [
            ("Game/setup.cmd", "mkdir %1\r\necho MZ> \"%~1\\TinyGame.exe\"\r\necho setup>> \"%~1\\log.txt\""),
            ("Game/Patches/one.cmd", "echo one>> \"%~1\\log.txt\""),
            ("Game/Patches/broken.cmd", "exit 7"),
            ("Game/Mod/mod.cmd", "echo mod>> \"%~1\\log.txt\""),
        ] {
            w.start_file(path, opts).unwrap();
            w.write_all(format!("@echo off\r\n{script}\r\n").as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }
    let server = server_with("Tiny Game (W_S).zip", buf.into_inner()).await;
    let args = Some("\"{dir}\"".to_string());
    let step = |path: &str| InstallerStep { path: path.into(), args: args.clone(), ..Default::default() };
    let install = async |then: Vec<InstallerStep>| {
        let mut game = game(&server).await;
        game.installer = InstallerOverride {
            mode: InstallerMode::File,
            path: Some("setup.cmd".into()),
            args: args.clone(),
            then,
            ..Default::default()
        };
        let root = tempfile::tempdir().unwrap();
        let record = job(&server, game, root.path()).run().await.unwrap();
        let log = std::fs::read_to_string(record.install_dir.join("log.txt")).unwrap();
        let ran: Vec<String> = log.lines().map(|l| l.trim().to_string()).collect();
        (record, ran)
    };

    // Not in alphabetical order, to tell it from the archive's.
    let (record, ran) = install(vec![step("Mod/mod.cmd"), step("Patches/one.cmd")]).await;
    assert_eq!(ran, ["setup", "mod", "one"]);
    assert_eq!(record.setup.steps, ["setup.cmd", "Mod/mod.cmd", "Patches/one.cmd"]);
    assert_eq!(record.setup.problem, None);
    assert_eq!(record.launch.unwrap().exe, "TinyGame.exe");

    // A failing patch stops the rest but keeps the game, and says so.
    let (record, ran) = install(vec![step("Patches/broken.cmd"), step("Mod/mod.cmd")]).await;
    assert_eq!(ran, ["setup"]);
    let problem = record.setup.problem.unwrap();
    assert!(problem.contains("Patches/broken.cmd") && problem.contains("error code 7"), "{problem}");
    assert!(problem.contains("Not run after it: Mod/mod.cmd"), "{problem}");

    // Unless the admin accepts its exit code.
    let accepted = InstallerStep { ok_codes: vec![7], ..step("Patches/broken.cmd") };
    let (record, ran) = install(vec![accepted, step("Mod/mod.cmd")]).await;
    assert_eq!(ran, ["setup", "mod"]);
    assert_eq!(record.setup.steps, ["setup.cmd", "Patches/broken.cmd", "Mod/mod.cmd"]);
    assert_eq!(record.setup.problem, None);
}

#[tokio::test]
async fn cancelled_install_keeps_the_partial_download_only() {
    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let err = InstallJob {
        http: reqwest::Client::new(),
        server_url: server.url.clone(),
        token: server.token.clone(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(true)),
        report: Arc::new(|_, _, _, _| {}),
    }
    .run()
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "cancelled");
    assert!(!root.path().join("Tiny Game").exists());
}

#[tokio::test]
async fn unexpected_416_on_fresh_download_fails_instead_of_looping() {
    let app = axum::Router::new()
        .route("/file", axum::routing::get(|| async { axum::http::StatusCode::RANGE_NOT_SATISFIABLE }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    let err = Download {
        http: &http,
        url,
        token: "t",
        dest: dir.path().join("1.zip"),
        cancel: Arc::new(AtomicBool::new(false)),
    }
    .run(|_, _| {})
    .await
    .unwrap_err();
    assert!(err.to_string().contains("416"), "unexpected error: {err}");
}

#[tokio::test]
async fn bad_checksum_deletes_downloaded_archive() {
    let server = server().await;
    let mut game = game(&server).await;
    // Force a mismatch against what the server actually sends.
    game.sha256 = Some("0".repeat(64));
    let root = tempfile::tempdir().unwrap();
    let err = job(&server, game, root.path()).run().await.unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"), "unexpected error: {err}");
    assert!(!root.path().join(".coffer-temp").exists(), "corrupted archive must not be kept");
}

#[tokio::test]
async fn verified_archive_is_kept_after_failed_install_and_reused_on_retry() {
    let server = server().await;
    let mut game = game(&server).await;
    // First attempt fails during install planning (after download + SHA-256 verification).
    game.installer = InstallerOverride {
        mode: InstallerMode::File,
        path: Some("Tiny Game/missing.exe".into()),
        ..Default::default()
    };
    let root = tempfile::tempdir().unwrap();
    let err = job(&server, game.clone(), root.path()).run().await.unwrap_err();
    assert!(err.to_string().contains("missing.exe"), "unexpected error: {err}");

    // Extracted temp files are gone, but the verified archive is kept.
    let temp_dir = coffer_client_lib::install::temp_dir(root.path(), game.summary.id);
    assert!(!temp_dir.join("extracted").exists());
    assert!(coffer_client_lib::install::temp_archive_path(root.path(), game.summary.id, "zip").is_file());

    // Retry with a working install configuration and verify it skips Downloading.
    game.installer = InstallerOverride::default();
    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = phases.clone();
    let record = InstallJob {
        http: reqwest::Client::new(),
        server_url: server.url.clone(),
        token: server.token.clone(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(move |phase, _, _, _| {
            let mut p = seen.lock().unwrap();
            if p.last() != Some(&phase) {
                p.push(phase);
            }
        }),
    }
    .run()
    .await
    .unwrap();
    assert!(record.install_dir.join("TinyGame.exe").is_file());
    assert!(!phases.lock().unwrap().contains(&Phase::Downloading), "should reuse verified archive without downloading");
    assert!(phases.lock().unwrap().contains(&Phase::Verifying));
    // After successful install with keep_archives = false, temp archive is removed.
    assert!(!root.path().join(".coffer-temp").exists());
}

#[tokio::test]
async fn keep_archives_retains_and_reuses_verified_archive() {
    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();

    let mut first = job(&server, game.clone(), root.path());
    first.keep_archives = true;
    let record = first.run().await.unwrap();
    let kept = coffer_client_lib::install::kept_archive_path(root.path(), game.summary.id, &game.file_name);
    assert!(kept.is_file(), "expected kept archive at {}", kept.display());
    assert!(!root.path().join(".coffer-temp").exists());

    // Uninstall and reinstall: should reuse the kept archive without downloading.
    coffer_client_lib::install::uninstall(&record).await.unwrap();
    assert!(!record.install_dir.exists());

    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = phases.clone();
    let record2 = InstallJob {
        http: reqwest::Client::new(),
        server_url: server.url.clone(),
        token: server.token.clone(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: true,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(move |phase, _, _, _| {
            let mut p = seen.lock().unwrap();
            if p.last() != Some(&phase) {
                p.push(phase);
            }
        }),
    }
    .run()
    .await
    .unwrap();
    assert!(record2.install_dir.join("TinyGame.exe").is_file());
    assert!(!phases.lock().unwrap().contains(&Phase::Downloading));
    assert!(kept.is_file());
}

#[tokio::test]
async fn external_install_registers_and_uninstall_preserves_files() {
    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let existing = tempfile::tempdir().unwrap();
    std::fs::write(existing.path().join("TinyGame.exe"), b"MZ").unwrap();

    let record = coffer_client_lib::install::build_external_record(
        server.url.clone(),
        &game,
        existing.path().to_path_buf(),
        root.path(),
    )
    .unwrap();
    assert!(record.external);
    assert_eq!(record.version, None);
    assert_eq!(record.launch.as_ref().map(|l| l.exe.as_str()), Some("TinyGame.exe"));
    assert!(!existing.path().join(MARKER_FILE).exists());

    // Uninstalling/removing an external install never deletes files on disk.
    coffer_client_lib::install::uninstall(&record).await.unwrap();
    assert!(existing.path().join("TinyGame.exe").is_file());

    // Empty folders and the install root itself are refused.
    let empty = tempfile::tempdir().unwrap();
    assert!(
        coffer_client_lib::install::build_external_record(
            server.url.clone(),
            &game,
            empty.path().to_path_buf(),
            root.path(),
        )
        .is_err()
    );
    assert!(
        coffer_client_lib::install::build_external_record(
            server.url.clone(),
            &game,
            root.path().to_path_buf(),
            root.path(),
        )
        .is_err()
    );
}
