//! The status bar's counters are the app's own code, src-tauri/src/stats.rs,
//! so both clients read the machine the same way. That file marks its entry
//! points as Tauri commands; this copies it with those attribute lines
//! dropped, for status.rs to include, and leaves the app's file as it is.

use std::path::Path;

fn main() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/src/stats.rs");
    println!("cargo:rerun-if-changed={}", src.display());
    let text = std::fs::read_to_string(&src).expect("src-tauri/src/stats.rs");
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
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("stats.rs");
    std::fs::write(out, kept.join("\n")).unwrap();
}
