//! Some of the app's own code is used here as it is, so both clients read
//! the machine the same way: the status bar's counters (src-tauri/src/
//! stats.rs), what is playing (nowplaying.rs) and the update check
//! (update.rs). Those files are written
//! for the app's crate - Tauri command attributes, `crate::mux` - so this
//! copies them with those adjusted, for include!, and leaves the app's
//! files as they are.

use std::path::Path;

fn main() {
    static_vcruntime();
    copy("stats.rs");
    copy("nowplaying.rs");
    copy("update.rs");
    // The status bar's weather and Claude Code items.
    copy("weather.rs");
    copy("claude_usage.rs");
    // Remote control's server, with its page and the page's terminal
    // engine, as the app's build.rs puts them beside it.
    copy("remote.rs");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).to_path_buf();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (from, to) in [("src-tauri/src/remote.html", "remote.html"), ("node_modules/@xterm/xterm/lib/xterm.js", "xterm.js"), ("node_modules/@xterm/xterm/css/xterm.css", "xterm.css")] {
        let from = root.join(from);
        println!("cargo:rerun-if-changed={}", from.display());
        std::fs::copy(&from, out.join(to)).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
    }
    // The version the update check compares against: the app's, from
    // tauri.conf.json, as the app's own build.rs reads it.
    let conf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/tauri.conf.json");
    println!("cargo:rerun-if-changed={}", conf.display());
    let text = std::fs::read_to_string(&conf).expect("read tauri.conf.json");
    let version = text.split("\"version\"").nth(1).and_then(|rest| rest.split('"').nth(1)).expect("tauri.conf.json has a version");
    println!("cargo:rustc-env=GTERMINAL_VERSION={version}");
}

fn copy(name: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/src").join(name);
    println!("cargo:rerun-if-changed={}", src.display());
    let text = std::fs::read_to_string(&src).unwrap_or_else(|e| panic!("src-tauri/src/{name}: {e}"));
    let text = text.replace("crate::mux::", "gterminal_core::mux::").replace("use crate::mux;", "use gterminal_core::mux;").replace("include_str!(\"remote.html\")", "include_str!(concat!(env!(\"OUT_DIR\"), \"/remote.html\"))");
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

/// The VC++ runtime linked in, as tauri-build does for the app (its
/// static_vcruntime.rs, from github.com/ChrisDenton/static_vcruntime; MIT or
/// Apache-2.0). Without it this exe needs VCRUNTIME140.dll, which a fresh
/// Windows does not have: an installed copy showed "VCRUNTIME140.dll was not
/// found" and no window. The UCRT stays dynamic; it is part of Windows.
fn static_vcruntime() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    // Rust hard-codes msvcrt.lib: shadow it with an empty library.
    let machine: &[u8] = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => &[0x64, 0x86],
        Ok("x86") => &[0x4C, 0x01],
        _ => return,
    };
    let bytes: &[u8] = &[
        1, 0, 94, 3, 96, 98, 60, 0, 0, 0, 1, 0, 0, 0, 0, 0, 132, 1, 46, 100, 114, 101, 99, 116, 118,
        101, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        10, 16, 0, 46, 100, 114, 101, 99, 116, 118, 101, 0, 0, 0, 0, 1, 0, 0, 0, 3, 0, 4, 0, 0, 0,
    ];
    let out = std::env::var("OUT_DIR").unwrap();
    let lib = std::path::Path::new(&out).join("msvcrt.lib");
    if !lib.exists() {
        std::fs::write(&lib, [machine, bytes].concat()).unwrap();
    }
    println!("cargo:rustc-link-search=native={out}");
    for l in ["libvcruntimed.lib", "vcruntime.lib", "vcruntimed.lib", "libcmtd.lib", "msvcrt.lib", "msvcrtd.lib", "libucrt.lib", "libucrtd.lib"] {
        println!("cargo:rustc-link-arg=/NODEFAULTLIB:{l}");
    }
    for l in ["libcmt.lib", "libvcruntime.lib", "ucrt.lib"] {
        println!("cargo:rustc-link-arg=/DEFAULTLIB:{l}");
    }
}
