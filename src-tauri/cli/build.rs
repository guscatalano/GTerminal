// gterminal-cli ships beside the app (the MSIX puts it on PATH), so it
// must start on a fresh Windows with no VC++ runtime installed: it links
// the runtime in, the same way gterminal-report does.
include!("../core/vcrt.rs");

fn main() {
    println!("cargo:rerun-if-changed=../core/vcrt.rs");
    static_vcruntime_for(&["bins"]);
}
