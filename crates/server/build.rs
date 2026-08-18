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
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // crates/server -> workspace root -> web
    let web_dir = manifest_dir.join("../../web");
    let out_index = web_dir.join("out").join("index.html");

    // Rebuild the crate whenever the UI output changes so rust-embed picks up
    // the new files.
    println!("cargo:rerun-if-changed=../web/out");

    // Fast path: the UI is already built.
    if out_index.exists() {
        return;
    }

    println!(
        "cargo:warning=web/out not found; building the Next.js UI (npm ci && npm run build)"
    );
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