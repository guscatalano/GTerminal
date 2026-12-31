//! Telling an old daemon from a new one, and saying so in a sentence: a
//! port of the app's daemon.ts, its cases kept as tests (tests/daemon.mjs).
//!
//! The daemon outlives the app that started it, so an update can leave a
//! window talking to the previous release's daemon, which refuses the
//! requests added since. See docs/daemon-protocol.md.

use serde_json::Value;

/// What the daemon says about itself (from its List answer), and the
/// version of the window asking.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub protocol: Option<u64>,
    pub version: Option<String>,
    pub can: Option<Vec<String>>,
    pub app: Option<String>,
}

impl Info {
    pub fn from_list(v: &Value, app: &str) -> Info {
        Info {
            protocol: v["protocol"].as_u64(),
            version: v["version"].as_str().map(str::to_string),
            can: v["can"].as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()),
            app: Some(app.to_string()),
        }
    }
}

/// How the window should replace a daemon that is not this build's:
/// leave it, have it stand down by itself, or ask a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Retire,
    Ask,
}

/// Versions compared as numbers: as text "0.12.9" sorts above "0.12.10".
fn older_than(a: &str, b: &str) -> bool {
    let pa: Vec<u64> = a.split('.').map(|n| n.parse().unwrap_or(0)).collect();
    let pb: Vec<u64> = b.split('.').map(|n| n.parse().unwrap_or(0)).collect();
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y {
            return x < y;
        }
    }
    false
}

/// Too old for what the window wants? A daemon newer than the window is
/// not: that happens mid-update and nobody can act on it.
pub fn stale(info: &Info, required: u64) -> bool {
    info.protocol.unwrap_or(0) < required
}

/// Version, not just protocol: a daemon several releases old can speak
/// the same protocol and still lack every daemon-side fix since.
pub fn action(info: &Info, required: u64) -> Action {
    let behind = stale(info, required) || matches!((&info.app, &info.version), (Some(app), Some(v)) if older_than(v, app));
    if !behind {
        return Action::None;
    }
    if info.can.as_ref().is_some_and(|c| c.iter().any(|x| x == "shutdown")) {
        Action::Retire
    } else {
        Action::Ask
    }
}

/// What restarting would cost, in shells: only live ones, and a session
/// that does not say counts as live.
pub fn at_risk(sessions: &[Value]) -> usize {
    sessions.iter().filter(|s| s["alive"] != Value::Bool(false)).count()
}

/// The notice: what is wrong, then what the remedy costs.
pub fn notice(info: &Info, at_risk: usize) -> String {
    let who = match &info.version {
        Some(v) => format!("The background service is still running version {v}"),
        None => "The background service is still running an older version".to_string(),
    };
    let cost = match at_risk {
        0 => "Nothing is running in it, so restarting it costs nothing.".to_string(),
        1 => "Restarting it ends 1 shell — its output and folder are kept.".to_string(),
        n => format!("Restarting it ends {n} shells — their output and folders are kept."),
    };
    format!("{who}, so some things this window can do are unavailable. {cost}")
}

/// After "When my shells end".
pub fn handing_over(live: usize) -> String {
    match live {
        0 => "Handing over now.".to_string(),
        1 => "The background service will hand over when your last shell ends. Nothing to do.".to_string(),
        n => format!("The background service will hand over when your last {n} shells end. Nothing to do."),
    }
}

pub const TOO_OLD_TO_RETIRE: &str = "This background service is too old to hand over on its own. Restarting is the only way, and it ends your shells.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn info(protocol: Option<u64>, version: Option<&str>, app: Option<&str>, can: Option<&[&str]>) -> Info {
        Info { protocol, version: version.map(str::to_string), can: can.map(|c| c.iter().map(|s| s.to_string()).collect()), app: app.map(str::to_string) }
    }

    #[test]
    fn which_daemons_are_too_old() {
        assert!(stale(&Info::default(), 1));
        assert!(stale(&Info::default(), 7));
        assert!(stale(&info(Some(1), None, None, None), 2));
        assert!(!stale(&info(Some(2), None, None, None), 2));
        assert!(!stale(&info(Some(5), None, None, None), 2));
        assert!(!stale(&Info::default(), 0));
    }

    #[test]
    fn what_a_restart_costs() {
        assert_eq!(at_risk(&[json!({"alive": true}), json!({"alive": true})]), 2);
        assert_eq!(at_risk(&[json!({"alive": false}), json!({"alive": false})]), 0);
        assert_eq!(at_risk(&[json!({"alive": true}), json!({"alive": false}), json!({"alive": true})]), 2);
        assert_eq!(at_risk(&[]), 0);
        assert_eq!(at_risk(&[json!({}), json!({})]), 2);
    }

    #[test]
    fn the_sentence() {
        let said = notice(&info(Some(0), Some("0.6.0"), None, None), 4);
        assert!(said.contains("version 0.6.0") && said.contains("ends 4 shells"));
        let said = notice(&Info::default(), 2);
        assert!(said.contains("an older version") && !said.contains("undefined") && !said.contains("None"));
        let said = notice(&info(None, Some("0.6.0"), None, None), 0);
        assert!(said.contains("costs nothing") && !said.contains("ends"));
        assert!(notice(&info(None, Some("0.6.0"), None, None), 1).contains("ends 1 shell —"));
    }

    #[test]
    fn which_daemon_belongs_to_this_build() {
        assert_eq!(action(&info(Some(2), Some("0.12.3"), Some("0.12.9"), None), 2), Action::Ask);
        assert_eq!(action(&info(Some(2), Some("0.12.3"), Some("0.12.9"), Some(&[])), 2), Action::Ask);
        assert_eq!(action(&info(Some(2), Some("0.12.3"), Some("0.12.9"), Some(&["shutdown"])), 2), Action::Retire);
        assert_eq!(action(&info(Some(2), Some("0.12.9"), Some("0.12.9"), Some(&["shutdown"])), 2), Action::None);
        assert_eq!(action(&info(Some(2), Some("0.13.0"), Some("0.12.9"), Some(&["shutdown"])), 2), Action::None);
        assert_eq!(action(&info(Some(2), Some("0.12.9"), Some("0.12.10"), Some(&["shutdown"])), 2), Action::Retire);
        assert_eq!(action(&info(Some(2), Some("0.12.10"), Some("0.12.9"), Some(&["shutdown"])), 2), Action::None);
        assert_eq!(action(&info(Some(1), None, None, None), 2), Action::Ask);
    }
}
