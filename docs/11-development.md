# Development

## Layout

| Path | What |
|---|---|
| `crates/coffer-core` | Types and logic shared by server and client: file name parsing, save-path resolution, API types. No I/O. |
| `crates/coffer-server` | The server (axum, SQLite via sqlx). Embeds the web UI and these docs. |
| `crates/coffer-client` | The desktop client (Tauri 2). Uses the same web UI. |
| `web` | The web UI (Svelte 5, TypeScript, Vite). |
| `docs` | This documentation, shown on GitHub and inside the app. |

## Build and run

You need Rust (stable) and Node.js 22 or newer.

```sh
cd web && npm ci && npm run build && cd ..
COFFER_ADMIN_PASSWORD="local dev password" \
COFFER_LIBRARY_PATH=/path/to/games COFFER_DATA_PATH=./dev-data \
cargo run -p coffer-server
```

For UI work, keep the server running and start Vite, which proxies API calls to port 8080:

```sh
cd web && npm run dev
```

The client's installers are built on Windows (CI does this):

```sh
cd crates/coffer-client
npx @tauri-apps/cli@2 build
```

The client also builds and its tests run on Linux, which is how most of its logic is tested. It needs a C++ compiler (for the RAR library) and the WebKitGTK development packages; on Debian or Ubuntu:

```sh
sudo apt install build-essential libwebkit2gtk-4.1-dev libsoup-3.0-dev librsvg2-dev libxdo-dev
cargo test -p coffer-client
```

Cross-compiling the client from Linux to Windows type-checks (`cargo clippy -p coffer-client --target x86_64-pc-windows-gnu`) but does not link, because the RAR library picks its sources by the build machine; build Windows binaries on Windows.

## Checks

CI runs these; run them before pushing:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cd web && npm run check
```

## Releasing

The version on `main` is a placeholder; a release takes its version from its tag.

1. Make sure CI on `main` is green.
2. Tag and push: `git tag v0.2.0` then `git push origin v0.2.0`. Only plain `vX.Y.Z` tags are accepted (the Windows installer can't carry suffixes like `-beta`).
3. The **Release** workflow stamps 0.2.0 into the workspace (`scripts/set_version.py`), publishes the Docker image as `:0.2.0` and `:0.2`, and builds the Windows client.
4. It opens a **draft** release with the installer, the `.msi` and the standalone `.exe` attached, and generated release notes. Check it and publish it.

To test the release build without publishing anything, run the **Release** workflow by hand (Actions → Release → Run workflow) on any branch and enter a version. The Windows files are then kept as a workflow artifact.

## Database changes

Migrations live in `crates/coffer-server/migrations` and run at startup. Never edit a migration that has been released; add a new one.
