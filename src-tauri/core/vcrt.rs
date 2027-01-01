/// gterminal-report (core's program) runs from Claude's hooks on any
/// Windows, and a fresh one has no VCRUNTIME140.dll: linked against it, the
/// reporter does not start and every badge stays blank. gterminal-cli
/// (src-tauri/cli, whose build.rs includes this file) has the same need.
/// So each carries the runtime, as tauri-build does for the app and proto/gpui-client's
/// build.rs for the GPUI window (and so do its examples). Bins only, and the library folder as a
/// link argument rather than a search path: a search path would reach this
/// crate's tests and everything that depends on it.
/// `kinds`: the targets to link it into (`bins`, `examples`); cargo refuses
/// a kind the crate has none of.
fn static_vcruntime_for(kinds: &[&str]) {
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
    for kind in kinds {
        println!("cargo:rustc-link-arg-{kind}=/LIBPATH:{}", out.display());
        for l in ["libvcruntimed.lib", "vcruntime.lib", "vcruntimed.lib", "libcmtd.lib", "msvcrt.lib", "msvcrtd.lib", "libucrt.lib", "libucrtd.lib"] {
            println!("cargo:rustc-link-arg-{kind}=/NODEFAULTLIB:{l}");
        }
        for l in ["libcmt.lib", "libvcruntime.lib", "ucrt.lib"] {
            println!("cargo:rustc-link-arg-{kind}=/DEFAULTLIB:{l}");
        }
    }
}
