// The same two values src-tauri/build.rs hands its code, computed the same
// way, so the daemon reports the version that ships and finds the state
// directory of the channel it was built for. See that file for why each
// exists; if one changes, change both.
fn main() {
    println!("cargo:rerun-if-changed=../tauri.conf.json");
    let conf = std::fs::read_to_string("../tauri.conf.json").expect("read src-tauri/tauri.conf.json");
    let version = conf
        .split(r#""version""#)
        .nth(1)
        .and_then(|rest| rest.split('"').nth(1))
        .expect("tauri.conf.json has a version");
    println!("cargo:rustc-env=GTERMINAL_VERSION={version}");

    println!("cargo:rerun-if-env-changed=GTERMINAL_CHANNEL");
    let channel = std::env::var("GTERMINAL_CHANNEL").unwrap_or_default();
    let channel = channel.trim().to_lowercase();
    if !channel.is_empty() && !channel.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        panic!("GTERMINAL_CHANNEL must be alphanumeric or '-', got {channel:?}");
    }
    println!("cargo:rustc-env=GTERMINAL_CHANNEL={channel}");

    // cargo-llvm-cov compiles with --cfg=coverage (the daemon's mid-run
    // profile flush).
    println!("cargo:rustc-check-cfg=cfg(coverage)");

    static_vcruntime_for(&["bins", "examples"]);
}

// In a file of its own so the CLI's build.rs (src-tauri/cli) shares it.
include!("vcrt.rs");
