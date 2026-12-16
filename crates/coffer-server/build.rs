//! The web UI and the docs are embedded into the binary. `rust-embed` needs
//! the web build folder to exist, so create it (empty) when the UI has not
//! been built; the server then shows a "web UI not built" page.

fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    if !dist.exists() {
        std::fs::create_dir_all(&dist).expect("create web/dist");
    }
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=../../docs");
    println!("cargo:rerun-if-changed=migrations");
}
