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
    library_dir: std::path::PathBuf,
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
    let library_dir = library.path().to_path_buf();
    Server { url, token, archive_bytes, library_dir, _dirs: (library, data) }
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

/// GOG's installers crash as they close. That is fine when their log says that
/// they finished, and a failure when it doesn't.
#[cfg(windows)]
#[tokio::test]
async fn an_inno_installer_may_crash_once_it_has_finished() {
    for (logged, installs) in [("Installation process succeeded.", true), ("Rolling back changes.", false)] {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            w.start_file("Game/setup.cmd", zip::write::SimpleFileOptions::default()).unwrap();
            // Taken for Inno Setup by its name in the file. Batch files split
            // arguments at "=", so the log's path is the third.
            let script = format!(
                "@echo off\r\nrem Inno Setup\r\nmkdir %1\r\necho MZ> \"%~1\\TinyGame.exe\"\r\n\
                 echo 2027-01-02 01:00:00.000   {logged}> \"%~3\"\r\nexit -1073740771\r\n"
            );
            w.write_all(script.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        let server = server_with("Tiny Game (W_S).zip", buf.into_inner()).await;
        let mut game = game(&server).await;
        game.installer = InstallerOverride {
            mode: InstallerMode::File,
            path: Some("setup.cmd".into()),
            args: Some("\"{dir}\"".into()),
            ..Default::default()
        };
        let root = tempfile::tempdir().unwrap();
        let result = job(&server, game, root.path()).run().await;
        if installs {
            assert_eq!(result.unwrap().launch.unwrap().exe, "TinyGame.exe");
        } else {
            let err = result.unwrap_err().to_string();
            assert!(err.contains("3221226525 (0xC000041D)"), "{err}");
        }
    }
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
    let bytes = portable_zip();
    let app = axum::Router::new()
        .route(
            "/api/v1/games/1/download",
            axum::routing::get(move || {
                let body = bytes.clone();
                async move { body }
            }),
        )
        .route(
            "/api/v1/games/1/sha256",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({ "sha256": "0".repeat(64), "size_bytes": 1 }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let err = InstallJob {
        http: reqwest::Client::new(),
        server_url: url,
        token: "t".into(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(|_, _, _, _| {}),
    }
    .run()
    .await
    .unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"), "unexpected error: {err}");
    assert!(!root.path().join(".coffer-temp").exists(), "corrupted archive must not be kept");
}

#[tokio::test]
async fn replaced_archive_on_disk_installs_without_waiting_for_scan() {
    let server = server().await;
    // Populate the initial sha256 in the server database.
    let status = reqwest::Client::new()
        .get(format!("{}/api/v1/games/1/sha256", server.url))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::OK);

    // Replace the archive on disk with new contents without running a library scan.
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("Tiny Game/TinyGame.exe", opts).unwrap();
        w.write_all(b"MZ-updated").unwrap();
        w.start_file("Tiny Game/data/level.pak", opts).unwrap();
        w.write_all(b"updated level data v2").unwrap();
        w.finish().unwrap();
    }
    std::fs::write(server.library_dir.join("Tiny Game (W_P) (v1.0).zip"), buf.into_inner()).unwrap();

    // GameDetail still carries the old cached sha256 from before the replacement,
    // but the client asks /sha256 (which validates disk stats) and installs cleanly.
    let game = game(&server).await;
    assert!(game.sha256.is_some());
    let root = tempfile::tempdir().unwrap();
    let record = job(&server, game, root.path()).run().await.unwrap();
    assert_eq!(std::fs::read(record.install_dir.join("data/level.pak")).unwrap(), b"updated level data v2");
}

#[tokio::test]
async fn transient_checksum_error_and_cancelled_verify_keep_archive() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let bytes = portable_zip();
    let expected_sha: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };
    let size = bytes.len() as i64;
    let fail_sha = Arc::new(AtomicBool::new(true));
    let downloads = Arc::new(AtomicUsize::new(0));

    let dl_bytes = bytes.clone();
    let dl_count = downloads.clone();
    let sha_flag = fail_sha.clone();
    let sha_val = expected_sha.clone();
    let app = axum::Router::new()
        .route(
            "/api/v1/games/1/download",
            axum::routing::get(move || {
                let body = dl_bytes.clone();
                let count = dl_count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    body
                }
            }),
        )
        .route(
            "/api/v1/games/1/sha256",
            axum::routing::get(move || {
                let fail = sha_flag.load(Ordering::SeqCst);
                let sha = sha_val.clone();
                async move {
                    if fail {
                        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, axum::Json(serde_json::json!({})))
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(serde_json::json!({ "sha256": sha, "size_bytes": size })),
                        )
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let temp_archive = coffer_client_lib::install::temp_archive_path(root.path(), game.summary.id, "zip");

    // 1. Download completes, then /sha256 returns 500: archive must NOT be deleted.
    let err = InstallJob {
        http: reqwest::Client::new(),
        server_url: url.clone(),
        token: "t".into(),
        game: game.clone(),
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(|_, _, _, _| {}),
    }
    .run()
    .await
    .unwrap_err();
    assert!(err.to_string().contains("500"), "unexpected error: {err}");
    assert!(temp_archive.is_file(), "complete archive should be kept on transient checksum error");
    assert_eq!(downloads.load(Ordering::SeqCst), 1);

    // 2. Cancelling while re-checking the cached archive must NOT delete it either.
    fail_sha.store(false, Ordering::SeqCst);
    let err = InstallJob {
        http: reqwest::Client::new(),
        server_url: url.clone(),
        token: "t".into(),
        game: game.clone(),
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(true)),
        report: Arc::new(|_, _, _, _| {}),
    }
    .run()
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "cancelled");
    assert!(temp_archive.is_file(), "cached archive should stay when verify is cancelled");

    // 3. Retry succeeds without downloading again.
    let record = InstallJob {
        http: reqwest::Client::new(),
        server_url: url,
        token: "t".into(),
        game,
        install_root: root.path().to_path_buf(),
        keep_archives: false,
        cancel: Arc::new(AtomicBool::new(false)),
        report: Arc::new(|_, _, _, _| {}),
    }
    .run()
    .await
    .unwrap();
    assert!(record.install_dir.join("TinyGame.exe").is_file());
    assert_eq!(downloads.load(Ordering::SeqCst), 1, "should not re-download after transient verify error");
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
    let mut record = first.run().await.unwrap();
    let kept = coffer_client_lib::install::kept_archive_path(root.path(), game.summary.id, &game.file_name);
    assert!(kept.is_file(), "expected kept archive at {}", kept.display());
    assert!(!root.path().join(".coffer-temp").exists());

    // Clear the dummy `b"MZ"` unins000.exe so Windows doesn't try to execute it during uninstall.
    record.uninstaller = None;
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

    // When mods were installed on an external game, uninstall refuses until
    // mods are removed, and remove_external_mods restores the original files
    // so re-linking and re-modding never overwrites backups.
    std::fs::write(existing.path().join("data.txt"), b"original").unwrap();
    let mod_src = tempfile::tempdir().unwrap();
    std::fs::write(mod_src.path().join("data.txt"), b"modded").unwrap();
    let mod_files = coffer_client_lib::mods::apply(existing.path(), "", mod_src.path(), 42, &HashMap::new()).unwrap();
    assert_eq!(std::fs::read(existing.path().join("data.txt")).unwrap(), b"modded");

    let mut modded_record = record.clone();
    modded_record.mods.push(coffer_client_lib::mods::InstalledMod {
        mod_id: 42,
        revision: 1,
        name: "Texture Mod".into(),
        version: None,
        installed_at: 1,
        files: mod_files,
        launch: None,
    });
    assert!(coffer_client_lib::install::uninstall(&modded_record).await.is_err());

    let store_dir = tempfile::tempdir().unwrap();
    let store = coffer_client_lib::installed::InstalledStore::open(store_dir.path().join("installed.json"));
    store.update(|all| all.insert(modded_record)).await.unwrap();
    coffer_client_lib::install::remove_external_mods(&store, &server.url, game.summary.id).await.unwrap();
    let cleaned = store.get(&server.url, game.summary.id).await.unwrap();
    assert!(cleaned.mods.is_empty());
    coffer_client_lib::install::uninstall(&cleaned).await.unwrap();
    assert_eq!(std::fs::read(existing.path().join("data.txt")).unwrap(), b"original");
    assert!(!existing.path().join(coffer_client_lib::mods::BACKUP_FOLDER).exists());

    // Re-applying and removing the mod after re-linking still restores the original.
    let mod_files2 = coffer_client_lib::mods::apply(existing.path(), "", mod_src.path(), 42, &HashMap::new()).unwrap();
    coffer_client_lib::mods::remove(existing.path(), 42, &mod_files2).unwrap();
    assert_eq!(std::fs::read(existing.path().join("data.txt")).unwrap(), b"original");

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

#[tokio::test]
async fn partial_external_mod_removal_retry_preserves_originals() {
    let server = server().await;
    let game = game(&server).await;
    let root = tempfile::tempdir().unwrap();
    let existing = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(existing.path().join("sub")).unwrap();
    std::fs::write(existing.path().join("TinyGame.exe"), b"MZ").unwrap();
    std::fs::write(existing.path().join("a.txt"), b"orig-a").unwrap();
    std::fs::write(existing.path().join("sub/b.dll"), b"orig-b").unwrap();

    let mut record = coffer_client_lib::install::build_external_record(
        server.url.clone(),
        &game,
        existing.path().to_path_buf(),
        root.path(),
    )
    .unwrap();

    let mod_src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(mod_src.path().join("sub")).unwrap();
    std::fs::write(mod_src.path().join("a.txt"), b"mod-a").unwrap();
    std::fs::write(mod_src.path().join("sub/b.dll"), b"mod-b").unwrap();

    let files = coffer_client_lib::mods::apply(existing.path(), "", mod_src.path(), 99, &HashMap::new()).unwrap();
    record.mods.push(coffer_client_lib::mods::InstalledMod {
        mod_id: 99,
        revision: 1,
        name: "Two-File Mod".into(),
        version: None,
        installed_at: 2,
        files,
        launch: None,
    });

    let store_dir = tempfile::tempdir().unwrap();
    let store = coffer_client_lib::installed::InstalledStore::open(store_dir.path().join("installed.json"));
    store.update(|all| all.insert(record)).await.unwrap();

    // Block restoring `sub/b.dll` with a non-empty directory so attempt 1 fails
    // deterministically on every OS (even as root), while `a.txt` succeeds.
    std::fs::remove_file(existing.path().join("sub/b.dll")).unwrap();
    std::fs::create_dir_all(existing.path().join("sub/b.dll/lock")).unwrap();
    let first = coffer_client_lib::install::remove_external_mods(&store, &server.url, game.summary.id).await;
    assert!(first.is_err(), "partial failure should return an error");

    // `a.txt` was restored and dropped from pending files; `sub/b.dll` and its backup remain.
    assert_eq!(std::fs::read(existing.path().join("a.txt")).unwrap(), b"orig-a");
    let pending = store.get(&server.url, game.summary.id).await.unwrap();
    assert_eq!(pending.mods.len(), 1);
    assert_eq!(pending.mods[0].files.len(), 1);
    assert_eq!(pending.mods[0].files[0].path, "sub/b.dll");

    // Clear the blocker and retry: both originals must survive intact and backups must be gone.
    std::fs::remove_dir_all(existing.path().join("sub/b.dll")).unwrap();
    coffer_client_lib::install::remove_external_mods(&store, &server.url, game.summary.id).await.unwrap();
    assert!(store.get(&server.url, game.summary.id).await.unwrap().mods.is_empty());
    assert_eq!(std::fs::read(existing.path().join("a.txt")).unwrap(), b"orig-a");
    assert_eq!(std::fs::read(existing.path().join("sub/b.dll")).unwrap(), b"orig-b");
    assert!(!existing.path().join(coffer_client_lib::mods::BACKUP_FOLDER).exists());
}
