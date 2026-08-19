//! Build script for `audiobridge-server`.
//!
//! The server embeds the Next.js static export (`web/out`) into the binary via
//! `rust-embed`, so the files must exist before this crate compiles. `web/out`
//! is gitignored (generated), so on a fresh clone this script builds the UI
//! first: `npm ci && npm run build` in `../web`. When `web/out` already exists
//! (the common case) it does nothing.
//!
//! `cargo:rerun-if-changed=../web/out` makes cargo re-run this script (and
//! recompile the crate, re-running the `rust-embed` derive) whenever the UI
//! output changes.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // crates/server -> workspace root -> web
    let web_dir = manifest_dir.join("../../web");
    let out_index = web_dir.join("out").join("index.html");

    // Rebuild the crate whenever the UI output changes so rust-embed picks up
    // the new files.
    println!("cargo:rerun-if-changed=../web/out");

    // Embed Windows version info and the app icon into the .exe. No-op on
    // macOS/Linux, where there is no .exe resource section to embed.
    embed_windows_resources();

    println!("cargo:rerun-if-changed=assets/icon.ico");

    // Fast path: the UI is already built.
    if out_index.exists() {
        return;
    }

    println!("cargo:warning=web/out not found; building the Next.js UI (npm ci && npm run build)");
    run_npm(&web_dir, &["ci"], "npm ci");
    run_npm(&web_dir, &["run", "build"], "npm run build");

    if !out_index.exists() {
        fail(&format!(
            "`npm run build` finished but {} was not produced",
            out_index.display()
        ));
    }
}

/// Run an npm command in `web_dir`, failing the build with a helpful message
/// if node/npm is missing or the command fails.
fn run_npm(web_dir: &Path, args: &[&str], what: &str) {
    // On Windows npm is `npm.cmd`; `Command::new("npm")` would not resolve it.
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    match Command::new(npm).args(args).current_dir(web_dir).status() {
        Err(e) => fail(&format!(
            "could not run `{what}` in {}: {e}",
            web_dir.display()
        )),
        Ok(status) if !status.success() => fail(&format!(
            "`{what}` failed in {} with {status}",
            web_dir.display()
        )),
        Ok(_) => {}
    }
}

/// Print a clear error and fail the build.
fn fail(message: &str) -> ! {
    eprintln!(
        "{message}\n\
         The AudioBridge UI (web/) must be built before the server can compile.\n\
         Prerequisite: Node.js >= 20.9 (with npm) installed and on PATH.\n\
         Install Node.js from https://nodejs.org/ and re-run the build."
    );
    std::process::exit(1);
}

/// Embed Windows version info and the app icon into the .exe.
///
/// `winres` is a Windows-only build dependency (see
/// `[target.'cfg(windows)'.build-dependencies]` in Cargo.toml), so this
/// function is only compiled when the build script itself runs on Windows.
#[cfg(windows)]
fn embed_windows_resources() {
    let mut res = winres::WindowsResource::new();
    res.set_version_info(winres::VersionInfo::FILEVERSION, 0x0000_0001_0000_0000) // 0.1.0.0
        .set_version_info(winres::VersionInfo::PRODUCTVERSION, 0x0000_0001_0000_0000) // 0.1.0.0
        .set("ProductName", "AudioBridge")
        .set(
            "FileDescription",
            "Stream PC audio to your phone on your LAN",
        )
        .set("OriginalFilename", "audiobridge-server.exe")
        .set(
            "LegalCopyright",
            "Copyright (c) 2026 AudioBridge contributors",
        )
        .set_icon("assets/icon.ico");
    res.compile().expect("failed to embed Windows resources");
}

/// No-op on macOS/Linux: there is no .exe resource section to embed.
#[cfg(not(windows))]
fn embed_windows_resources() {}
