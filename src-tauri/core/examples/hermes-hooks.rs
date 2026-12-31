//! Drives hermes_plugin as Settings does, for testing on a machine with
//! Hermes Agent: `hermes-hooks status | preview | install | remove`. Put
//! gterminal-report.exe beside it first: install copies it from there.
use gterminal_core::{claude_plugin as cp, hermes_plugin as hp};

fn main() {
    let what = std::env::args().nth(1).unwrap_or_default();
    let version = "0.0.0-example";
    let out = match what.as_str() {
        "status" => format!("{:?}", hp::installed()),
        "preview" => cp::home().zip(hp::hermes_home()).map(|(h, hh)| hp::preview(&h, &hh, version)).unwrap_or_default(),
        "install" => format!("{:?}", hp::install(version)),
        "remove" => format!("{:?}", hp::remove()),
        _ => "usage: hermes-hooks status|preview|install|remove".into(),
    };
    println!("{out}");
}
