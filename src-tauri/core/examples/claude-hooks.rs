//! Drives claude_plugin as Settings does, for testing on a machine with
//! Claude Code: `claude-hooks status | preview | install | remove`. Put
//! gterminal-report.exe beside it first: install copies it from there.
use gterminal_core::claude_plugin as cp;

fn main() {
    let what = std::env::args().nth(1).unwrap_or_default();
    let version = "0.0.0-example";
    let out = match what.as_str() {
        "status" => format!("{:?}", cp::installed()),
        "preview" => cp::home().map(|h| cp::preview(&h, version)).unwrap_or_default(),
        "install" => format!("{:?}", cp::install(version)),
        "remove" => format!("{:?}", cp::remove()),
        _ => "usage: claude-hooks status|preview|install|remove".into(),
    };
    println!("{out}");
}
