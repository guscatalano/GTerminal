//! Some of the app's own code is used here as it is, so both clients read
//! the machine the same way: the status bar's counters (src-tauri/src/
//! stats.rs) and what is playing (nowplaying.rs). Those files are written
//! for the app's crate - Tauri command attributes, `crate::mux` - so this
//! copies them with those adjusted, for include!, and leaves the app's
//! files as they are.

use std::path::Path;

fn main() {
    copy("stats.rs");
    copy("nowplaying.rs");
}

fn copy(name: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/src").join(name);
    println!("cargo:rerun-if-changed={}", src.display());
    let text = std::fs::read_to_string(&src).unwrap_or_else(|e| panic!("src-tauri/src/{name}: {e}"));
    let text = text.replace("crate::mux::", "gterminal_core::mux::");
    // include! takes items only: the module's own //! doc becomes a plain
    // comment.
    let kept: Vec<String> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("#[tauri::command"))
        .map(|l| match l.strip_prefix("//!") {
            Some(rest) => format!("//{rest}"),
            None => l.to_string(),
        })
        .collect();
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join(name);
    std::fs::write(out, kept.join("\n")).unwrap();
}
