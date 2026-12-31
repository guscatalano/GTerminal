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

    static_vcruntime_for_bins();
}

/// gterminal-report, this crate's program, runs from Claude's hooks on any
/// Windows, and a fresh one has no VCRUNTIME140.dll: linked against it, the
/// reporter does not start and every badge stays blank. So it carries the
/// runtime, as tauri-build does for the app and proto/gpui-client's
/// build.rs for the GPUI window (and so do its examples). Bins only, and the library folder as a
/// link argument rather than a search path: a search path would reach this
/// crate's tests and everything that depends on it.
fn static_vcruntime_for_bins() {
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
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("vcrt");
    std::fs::create_dir_all(&out).unwrap();
    let lib = out.join("msvcrt.lib");
    if !lib.exists() {
        std::fs::write(&lib, [machine, bytes].concat()).unwrap();
    }
    for kind in ["bins", "examples"] {
        println!("cargo:rustc-link-arg-{kind}=/LIBPATH:{}", out.display());
        for l in ["libvcruntimed.lib", "vcruntime.lib", "vcruntimed.lib", "libcmtd.lib", "msvcrt.lib", "msvcrtd.lib", "libucrt.lib", "libucrtd.lib"] {
            println!("cargo:rustc-link-arg-{kind}=/NODEFAULTLIB:{l}");
        }
        for l in ["libcmt.lib", "libvcruntime.lib", "ucrt.lib"] {
            println!("cargo:rustc-link-arg-{kind}=/DEFAULTLIB:{l}");
        }
    }
}
