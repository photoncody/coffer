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

## Database changes

Migrations live in `crates/coffer-server/migrations` and run at startup. Never edit a migration that has been released; add a new one.
