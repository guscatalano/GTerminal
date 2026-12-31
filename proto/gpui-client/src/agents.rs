//! Agent status on a tab: what a coding agent in the session says it is
//! doing (docs/agent-status.md), as the app's src/agents.ts makes of it.
//! The daemon keeps the state and pushes `{ev: "agent"}` on the session's
//! attach connection; this holds the latest per session and decides the
//! badge. The rules are the app's, rule for rule, and tested as its
//! tests/agents.mjs tests them.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    Blocked,
    Done,
    Idle,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub agent: String,
    pub state: State,
    pub message: Option<String>,
}

/// The daemon's AgentInfo, or None for "no agent" (null, or a state this
/// window does not know, which it does not guess at).
pub fn parse(v: &Value) -> Option<Info> {
    let state = match v.get("state")?.as_str()? {
        "working" => State::Working,
        "blocked" => State::Blocked,
        "done" => State::Done,
        "idle" => State::Idle,
        "unknown" => State::Unknown,
        _ => return None,
    };
    Some(Info { agent: v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string(), state, message: v.get("message").and_then(|m| m.as_str()).map(str::to_string) })
}

/// The Settings switch, off by default as the app's.
pub fn enabled(config: &Value) -> bool {
    config.get("agent_status").and_then(|v| v.as_bool()) == Some(true)
}

/// "claude" → "Claude"; one this list does not know keeps its own name.
pub fn name(agent: &str) -> String {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "copilot" => "Copilot",
        "agy" => "Antigravity",
        "hermes" => "Hermes",
        other => other,
    }
    .to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub state: State,
    /// A glyph, so the state does not rest on colour alone.
    pub glyph: &'static str,
    /// Said in full: the tooltip, and what a screen reader reads.
    pub label: String,
}

/// The tab's badge, or None. Idle shows nothing (finished and seen);
/// unknown does show - the agent is there and not saying.
pub fn badge(info: Option<&Info>, enabled: bool) -> Option<Badge> {
    let info = info.filter(|_| enabled)?;
    let who = name(&info.agent);
    let (glyph, label) = match info.state {
        State::Working => ("●", format!("{who} is working")),
        State::Blocked => ("!", blocked_label(&who, info.message.as_deref())),
        State::Done => ("✓", format!("{who} finished")),
        State::Unknown => ("?", format!("{who} is running; its state is not known")),
        State::Idle => return None,
    };
    Some(Badge { state: info.state, glyph, label })
}

/// "Claude needs permission for Bash", without saying the name twice when
/// the agent's own message already starts with it.
fn blocked_label(who: &str, message: Option<&str>) -> String {
    match message {
        None => format!("{who} is waiting for you"),
        Some(m) if m.to_lowercase().starts_with(&who.to_lowercase()) => m.to_string(),
        Some(m) => format!("{who} {m}"),
    }
}

/// Whether to tell the daemon this session has been seen (done → idle):
/// only the tab in front of the person, in a visible, focused window.
pub fn should_mark_seen(info: Option<&Info>, enabled: bool, active: bool, visible: bool, focused: bool) -> bool {
    enabled && info.is_some_and(|i| i.state == State::Done) && active && visible && focused
}

fn urgency(s: State) -> u8 {
    match s {
        State::Blocked => 4,
        State::Done => 3,
        State::Working => 2,
        State::Unknown => 1,
        State::Idle => 0,
    }
}

/// A tab of several panes shows the agent that most needs you: a blocked
/// one in a side pane must not hide behind a working one in focus.
pub fn most_urgent<'a>(infos: impl IntoIterator<Item = Option<&'a Info>>) -> Option<&'a Info> {
    let mut best: Option<&Info> = None;
    for i in infos.into_iter().flatten() {
        if best.is_none_or(|b| urgency(i.state) > urgency(b.state)) {
            best = Some(i);
        }
    }
    best
}

// ── the latest per session, and a wake for the window ──────────────────

fn table() -> &'static Mutex<HashMap<u32, Info>> {
    static T: OnceLock<Mutex<HashMap<u32, Info>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn wake() -> &'static (flume::Sender<()>, flume::Receiver<()>) {
    static W: OnceLock<(flume::Sender<()>, flume::Receiver<()>)> = OnceLock::new();
    W.get_or_init(flume::unbounded)
}

/// What the daemon pushed for a session (from its attach thread).
pub fn set(id: u32, info: Option<Info>) {
    if let Ok(mut t) = table().lock() {
        match info {
            Some(i) => t.insert(id, i),
            None => t.remove(&id),
        };
    }
    let _ = wake().0.send(());
}

pub fn get(id: u32) -> Option<Info> {
    table().lock().ok().and_then(|t| t.get(&id).cloned())
}

/// Ticks each time a session's state changes.
pub fn changes() -> flume::Receiver<()> {
    wake().1.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn info(state: State, message: Option<&str>) -> Info {
        Info { agent: "claude".into(), state, message: message.map(str::to_string) }
    }

    #[test]
    fn off_unless_turned_on() {
        assert!(!enabled(&json!({})));
        assert!(!enabled(&json!({"agent_status": false})));
        assert!(enabled(&json!({"agent_status": true})));
        assert_eq!(badge(Some(&info(State::Blocked, None)), false), None, "off shows nothing");
    }

    #[test]
    fn each_state_has_its_mark() {
        let b = |s| badge(Some(&info(s, None)), true);
        assert_eq!(b(State::Working).map(|b| (b.glyph, b.label)), Some(("●", "Claude is working".to_string())));
        assert_eq!(b(State::Done).map(|b| (b.glyph, b.label)), Some(("✓", "Claude finished".to_string())));
        assert_eq!(b(State::Unknown).map(|b| b.glyph), Some("?"));
        assert_eq!(b(State::Idle), None, "idle needs nothing");
        assert_eq!(badge(None, true), None);
    }

    #[test]
    fn blocked_says_why_without_a_stutter() {
        let l = |m| badge(Some(&info(State::Blocked, m)), true).unwrap().label;
        assert_eq!(l(Some("needs permission for Bash")), "Claude needs permission for Bash");
        assert_eq!(l(Some("Claude needs your permission to use Bash")), "Claude needs your permission to use Bash");
        assert_eq!(l(None), "Claude is waiting for you");
        assert_eq!(badge(Some(&info(State::Blocked, None)), true).unwrap().glyph, "!");
    }

    #[test]
    fn an_unknown_agent_keeps_its_name() {
        assert_eq!(name("codex"), "Codex");
        assert_eq!(name("hermes"), "Hermes");
        assert_eq!(name("newbot"), "newbot");
    }

    #[test]
    fn seen_only_in_front_of_you() {
        let d = info(State::Done, None);
        assert!(should_mark_seen(Some(&d), true, true, true, true));
        assert!(!should_mark_seen(Some(&d), true, false, true, true), "another tab");
        assert!(!should_mark_seen(Some(&d), true, true, false, true), "hidden window");
        assert!(!should_mark_seen(Some(&d), true, true, true, false), "window behind another");
        assert!(!should_mark_seen(Some(&d), false, true, true, true), "switched off");
        assert!(!should_mark_seen(Some(&info(State::Blocked, None)), true, true, true, true), "only finished");
    }

    #[test]
    fn a_split_tab_shows_who_needs_you() {
        let w = info(State::Working, None);
        let b = info(State::Blocked, None);
        let d = info(State::Done, None);
        assert_eq!(most_urgent([Some(&w), Some(&b), None]).map(|i| i.state), Some(State::Blocked));
        assert_eq!(most_urgent([Some(&w), Some(&d)]).map(|i| i.state), Some(State::Done));
        assert_eq!(most_urgent([None, None]), None);
    }

    #[test]
    fn the_daemons_words_are_read() {
        let i = parse(&json!({"agent":"claude","state":"blocked","message":"needs permission for Bash","since_ms":1})).unwrap();
        assert_eq!(i, info(State::Blocked, Some("needs permission for Bash")));
        assert_eq!(parse(&Value::Null), None);
        assert_eq!(parse(&json!({"agent":"claude","state":"sleeping"})), None, "a state not known is not guessed");
    }
}
