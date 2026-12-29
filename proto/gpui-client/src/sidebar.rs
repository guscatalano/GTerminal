//! The session sidebar (Ctrl+Shift+B): every session, by what state it is
//! in, as the app's renderSidebar lists them - open tabs, parked ones,
//! detached ones, then "Ended" and "Closing soon" each under a header. The
//! state is the app's sessionState (src/restore.ts), ported with every case
//! of tests/restore.mjs.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    /// Closed by the user, its shell running out its grace window.
    Closing,
    /// Its shell quit on its own; the output is kept for a while.
    Exited,
    Hidden,
    /// Its shell is gone (a reboot); it reopens as a new shell.
    Ended,
    Detached,
}

pub fn state(expires_ms: Option<u64>, alive: Option<bool>, has_tab: bool, hidden: bool) -> State {
    if has_tab {
        return State::Open;
    }
    if expires_ms.is_some_and(|e| e != 0) {
        return if alive == Some(false) { State::Exited } else { State::Closing };
    }
    if hidden {
        return State::Hidden;
    }
    if alive == Some(false) { State::Ended } else { State::Detached }
}

/// "4:05": what is left of a grace window (the app's remainingLabel).
pub fn remaining(expires_ms: u64, now_ms: u64) -> String {
    let total = ((expires_ms as i64 - now_ms as i64) as f64 / 1000.0).round().max(0.0) as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: u32,
    pub state: State,
    pub dot: &'static str,
    pub label: String,
    /// What the dot means, for its tooltip and a screen reader.
    pub why: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub header: Option<&'static str>,
    pub rows: Vec<Row>,
}

fn why(s: State) -> &'static str {
    match s {
        State::Open => "Open in a tab",
        State::Hidden => "Hidden (parked) — click to restore",
        State::Detached => "Detached and still running — click to open it in a tab",
        State::Ended => "Its shell is gone (reboot, or the daemon stopped). Click to reopen it in its old folder with its output replayed — as a new shell.",
        State::Exited => "The program in this session exited on its own — nothing closed it. Its output was kept; click to reopen it in its old folder as a new shell, before the timer runs out.",
        State::Closing => "You closed this — click to restore before the timer runs out. Its shell is still running, so you get it back exactly as you left it.",
    }
}

/// The sidebar's rows: `open` is this window's tabs' sessions in tab order,
/// `parked` the pills'. Sessions another window has open are its, not
/// listed here.
pub fn sections(list: &[Value], open: &[u32], parked: &[u32], names: &dyn Fn(u32, &Value) -> String, now_ms: u64) -> Vec<Section> {
    let info: HashMap<u32, &Value> = list.iter().filter_map(|v| Some((v["id"].as_u64()? as u32, v))).collect();
    let st = |id: u32| {
        let v = info.get(&id);
        state(v.and_then(|v| v["expires_ms"].as_u64()), v.and_then(|v| v["alive"].as_bool()), open.contains(&id), parked.contains(&id))
    };
    let row = |id: u32, s: State, dot: &'static str, suffix: String| {
        let v = info.get(&id).copied().unwrap_or(&Value::Null);
        Row { id, state: s, dot, label: format!("{}{suffix}", names(id, v)), why: why(s) }
    };
    let mut main = Vec::new();
    for &id in open {
        main.push(row(id, State::Open, "●", String::new()));
    }
    // A parked id the daemon has forgotten keeps its row rather than
    // vanishing silently.
    for &id in parked {
        if !info.contains_key(&id) || st(id) == State::Hidden {
            main.push(row(id, State::Hidden, "◌", String::new()));
        }
    }
    let mut ended = Vec::new();
    let mut closing = Vec::new();
    for v in list {
        let Some(id) = v["id"].as_u64().map(|i| i as u32) else { continue };
        if open.contains(&id) || (v["attached"] == json!(true) && !parked.contains(&id)) {
            continue;
        }
        let exp = v["expires_ms"].as_u64().unwrap_or(0);
        match st(id) {
            State::Detached => main.push(row(id, State::Detached, "○", String::new())),
            State::Ended => ended.push(row(id, State::Ended, "◍", String::new())),
            State::Exited => ended.push(row(id, State::Exited, "◍", format!(" · kept {}", remaining(exp, now_ms)))),
            State::Closing => closing.push(row(id, State::Closing, "⌛", format!(" · {}", remaining(exp, now_ms)))),
            _ => {}
        }
    }
    let mut out = vec![Section { header: None, rows: main }];
    if !ended.is_empty() {
        out.push(Section { header: Some("Ended — reopen to keep the output"), rows: ended });
    }
    if !closing.is_empty() {
        out.push(Section { header: Some("Closing soon — you closed these"), rows: closing });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_follow_the_app() {
        use State::*;
        let cases = [
            (None, Some(true), true, false, Open, "a session with a tab is open"),
            (None, Some(true), false, false, Detached, "no tab, still running, is detached"),
            (None, Some(false), false, false, Ended, "no tab, shell gone, is ended"),
            (None, Some(true), false, true, Hidden, "parked is hidden"),
            (Some(9), Some(true), false, false, Closing, "killed and counting down is closing"),
            (Some(9), Some(false), false, false, Exited, "a shell that quit on its own is exited, not closing"),
            (Some(9), Some(true), true, false, Open, "an open tab in its grace window still reads as open"),
            (Some(9), Some(true), false, true, Closing, "hidden and closing is closing"),
            (None, Some(false), false, true, Hidden, "hidden and ended is hidden"),
            (Some(9), Some(false), false, true, Exited, "hidden and exited is exited"),
            (Some(9), None, false, false, Closing, "an unknown liveness in a countdown reads as closing"),
            (None, None, false, false, Detached, "an unknown liveness is treated as running"),
            (Some(0), Some(true), false, false, Detached, "a zero expiry is not a countdown"),
        ];
        for (exp, alive, tab, hidden, want, why) in cases {
            assert_eq!(state(exp, alive, tab, hidden), want, "{why}");
        }
    }

    #[test]
    fn countdowns_read_as_the_app_writes_them() {
        assert_eq!(remaining(65_000, 0), "1:05");
        assert_eq!(remaining(0, 5_000), "0:00", "never negative");
        assert_eq!(remaining(600_400, 0), "10:00");
    }

    #[test]
    fn sections_in_the_apps_order() {
        let list = vec![
            json!({"id": 1, "alive": true, "attached": true}),
            json!({"id": 2, "alive": true, "attached": false}),
            json!({"id": 3, "alive": true, "attached": false, "expires_ms": 120_000}),
            json!({"id": 4, "alive": false, "attached": false}),
            json!({"id": 5, "alive": false, "attached": false, "expires_ms": 61_000}),
            json!({"id": 6, "alive": true, "attached": false}),
            json!({"id": 7, "alive": true, "attached": true}),
        ];
        let name = |id: u32, _: &Value| format!("s{id}");
        let out = sections(&list, &[1], &[6, 9], &name, 0);
        let rows = |i: usize| out[i].rows.iter().map(|r| (r.dot, r.label.as_str())).collect::<Vec<_>>();
        assert_eq!(out[0].header, None);
        assert_eq!(rows(0), [("●", "s1"), ("◌", "s6"), ("◌", "s9"), ("○", "s2")], "open, parked (a forgotten one too), detached; not another window's 7");
        assert_eq!(out[1].header, Some("Ended — reopen to keep the output"));
        assert_eq!(rows(1), [("◍", "s4"), ("◍", "s5 · kept 1:01")]);
        assert_eq!(out[2].header, Some("Closing soon — you closed these"));
        assert_eq!(rows(2), [("⌛", "s3 · 2:00")]);
        assert_eq!(sections(&list[..2], &[1], &[], &name, 0).len(), 1, "no empty headers");
    }
}
