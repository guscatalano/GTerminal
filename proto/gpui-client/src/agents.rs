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
    /// When the state last changed, by the daemon's clock.
    pub since_ms: u64,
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
    Some(Info { agent: v.get("agent").and_then(|a| a.as_str()).unwrap_or("").to_string(), state, message: v.get("message").and_then(|m| m.as_str()).map(str::to_string), since_ms: v.get("since_ms").and_then(|m| m.as_u64()).unwrap_or(0) })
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

// ── attention: toasts, the jump, the sidebar (the app's agents.ts) ──

/// The Settings switch for toasts: on unless turned off, under Agent status.
pub fn notify_enabled(config: &Value) -> bool {
    enabled(config) && config.get("agent_notify").and_then(|v| v.as_bool()) != Some(false)
}

/// A toast (title, body) when a session's agent goes from `prev` to
/// `next`, or None: only into waiting or finished, only on a change (a new
/// question while waiting is one), and never for the tab you are looking
/// at in a window in front - the app's agentToast. One first seen here is
/// news only while fresh (TOAST_FRESH_MS): what a window is handed as it
/// attaches was told by the window that was there.
pub const TOAST_FRESH_MS: u64 = 10_000;
#[allow(clippy::too_many_arguments)]
pub fn toast(prev: Option<&Info>, next: Option<&Info>, enabled: bool, active: bool, visible: bool, focused: bool, tab_title: &str, now_ms: u64) -> Option<(String, String)> {
    let next = next.filter(|_| enabled)?;
    if !matches!(next.state, State::Blocked | State::Done) {
        return None;
    }
    if prev.is_none() && now_ms.saturating_sub(next.since_ms) > TOAST_FRESH_MS {
        return None;
    }
    if prev.is_some_and(|p| p.state == next.state && p.message.as_deref().unwrap_or("") == next.message.as_deref().unwrap_or("")) {
        return None;
    }
    if active && visible && focused {
        return None;
    }
    let title = badge(Some(next), true).map(|b| b.label).unwrap_or_else(|| name(&next.agent));
    Some((title, tab_title.to_string()))
}

/// The sessions that need you, in the order to go to them: waiting first,
/// then finished, each oldest first.
pub fn needing_you<K: Copy>(entries: &[(K, Info)]) -> Vec<K> {
    let rank = |s: State| match s {
        State::Blocked => 0,
        State::Done => 1,
        _ => 2,
    };
    let mut v: Vec<&(K, Info)> = entries.iter().filter(|(_, i)| matches!(i.state, State::Blocked | State::Done)).collect();
    v.sort_by_key(|(_, i)| (rank(i.state), i.since_ms));
    v.into_iter().map(|(k, _)| *k).collect()
}

/// Where Ctrl+Shift+J goes from `current`: the first that needs you, or
/// the one after `current` when you are on one, round and round.
pub fn next_needing_you<K: Copy + PartialEq>(entries: &[(K, Info)], current: Option<K>) -> Option<K> {
    let order = needing_you(entries);
    let at = current.and_then(|c| order.iter().position(|k| *k == c));
    order.get(at.map_or(0, |a| (a + 1) % order.len())).copied()
}

/// The sidebar's "Needs you" group, as the app's sideNeedsYou: the tabs
/// whose agent waits for you, the one left longest first.
pub fn side_needs_you<K: Copy>(entries: &[(K, Info)]) -> Vec<K> {
    let waiting: Vec<(K, Info)> = entries.iter().filter(|(_, i)| i.state == State::Blocked).cloned().collect();
    needing_you(&waiting)
}

/// How a sidebar row shows its agent, as the app's sideAgentLook: the dot
/// on the badge's corner (working draws a ring, so no glyph) and a second
/// line only when there is something to say.
pub fn side_look(info: Option<&Info>, enabled: bool, clock: impl Fn(u64) -> String) -> Option<(Badge, Option<String>)> {
    let b = badge(info, enabled)?;
    let info = info?;
    Some(match info.state {
        State::Working => (Badge { glyph: "", ..b }, None),
        State::Blocked => {
            let line = b.label.clone();
            (b, Some(line))
        }
        State::Done => (b, Some(format!("Finished at {}", clock(info.since_ms)))),
        _ => (b, None),
    })
}

/// The wall-clock time of `ms`, as the sidebar says it ("4:47 PM").
pub fn clock(ms: u64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms as i64).single().map(|t| t.format("%-I:%M %p").to_string()).unwrap_or_default()
}

/// What the tray says about these agents (core's agent::attention).
pub fn attention<'a>(infos: impl IntoIterator<Item = &'a Info>) -> Option<gterminal_core::agent::Attention> {
    use gterminal_core::agent::{AgentInfo, AgentState};
    let all: Vec<AgentInfo> = infos
        .into_iter()
        .map(|i| AgentInfo {
            agent: i.agent.clone(),
            state: match i.state {
                State::Working => AgentState::Working,
                State::Blocked => AgentState::Blocked,
                State::Done => AgentState::Done,
                State::Idle => AgentState::Idle,
                State::Unknown => AgentState::Unknown,
            },
            conversation: None,
            message: i.message.clone(),
            since_ms: i.since_ms,
        })
        .collect();
    gterminal_core::agent::attention(&all)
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
        let prev = t.get(&id).cloned();
        if let Ok(mut c) = changed().lock() {
            c.push((id, prev, info.clone()));
        }
        match info {
            Some(i) => t.insert(id, i),
            None => t.remove(&id),
        };
    }
    let _ = wake().0.send(());
}

/// Changes not yet looked at, as (session, before, after): for toasts.
fn changed() -> &'static Mutex<Vec<(u32, Option<Info>, Option<Info>)>> {
    static C: OnceLock<Mutex<Vec<(u32, Option<Info>, Option<Info>)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Vec::new()))
}

/// Take the changes to sessions `mine` owns; the rest stay for the window
/// that has them.
pub fn take_changes(mine: impl Fn(u32) -> bool) -> Vec<(u32, Option<Info>, Option<Info>)> {
    let Ok(mut c) = changed().lock() else { return Vec::new() };
    let (take, keep): (Vec<_>, Vec<_>) = c.drain(..).partition(|(id, _, _)| mine(*id));
    // A session nobody owns any more is not waited for.
    *c = keep.into_iter().filter(|(id, _, _)| get(*id).is_some()).collect();
    take
}

/// Every session's agent this process knows, for the tray.
pub fn all() -> Vec<(u32, Info)> {
    table().lock().map(|t| t.iter().map(|(k, v)| (*k, v.clone())).collect()).unwrap_or_default()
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
        Info { agent: "claude".into(), state, message: message.map(str::to_string), since_ms: 1 }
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

    fn at(state: State, since_ms: u64) -> Info {
        Info { since_ms, ..info(state, None) }
    }

    #[test]
    fn toasts_are_the_apps() {
        let on = json!({"agent_status": true});
        assert!(notify_enabled(&on));
        assert!(!notify_enabled(&json!({"agent_status": true, "agent_notify": false})));
        assert!(!notify_enabled(&json!({"agent_notify": true})));
        let away = |p: Option<&Info>, n: &Info| toast(p, Some(n), true, false, true, true, "repo", 2);
        assert_eq!(away(Some(&info(State::Working, None)), &info(State::Blocked, Some("needs permission"))), Some(("Claude needs permission".into(), "repo".into())));
        assert_eq!(away(Some(&info(State::Working, None)), &info(State::Done, None)).unwrap().0, "Claude finished");
        assert_eq!(away(Some(&info(State::Blocked, None)), &info(State::Working, None)), None);
        assert_eq!(away(None, &info(State::Idle, None)), None);
        assert_eq!(away(None, &info(State::Unknown, None)), None);
        assert_eq!(away(Some(&info(State::Done, None)), &info(State::Done, None)), None);
        assert_eq!(away(Some(&info(State::Blocked, Some("needs permission for Bash"))), &info(State::Blocked, Some("has a question"))).unwrap().0, "Claude has a question");
        assert_eq!(toast(None, Some(&info(State::Done, None)), true, true, true, true, "t", 2), None, "the tab in front");
        assert!(toast(None, Some(&info(State::Done, None)), true, true, true, false, "t", 2).is_some(), "its window behind another");
        assert_eq!(toast(None, Some(&info(State::Done, None)), false, false, true, true, "t", 2), None);
        // First seen: news only while fresh; a change seen live always is.
        assert!(toast(None, Some(&at(State::Done, 50_000)), true, false, true, true, "t", 55_000).is_some(), "fresh");
        assert_eq!(toast(None, Some(&at(State::Blocked, 50_000)), true, false, true, true, "t", 50_000 + TOAST_FRESH_MS + 1), None, "stale: told before this window came");
        assert!(toast(Some(&info(State::Working, None)), Some(&at(State::Done, 1)), true, false, true, true, "t", 10_000_000).is_some(), "seen live");
    }

    #[test]
    fn who_needs_you_is_the_apps() {
        let crowd = [(1, at(State::Working, 1)), (2, at(State::Done, 5)), (3, at(State::Blocked, 9)), (4, at(State::Blocked, 3)), (5, at(State::Idle, 2))];
        assert_eq!(needing_you(&crowd), vec![4, 3, 2]);
        assert_eq!(next_needing_you(&crowd, None), Some(4));
        assert_eq!(next_needing_you(&crowd, Some(4)), Some(3));
        assert_eq!(next_needing_you(&crowd, Some(2)), Some(4));
        assert_eq!(next_needing_you(&crowd, Some(1)), Some(4));
        assert_eq!(next_needing_you(&[(1, at(State::Working, 1))], Some(1)), None);
        assert_eq!(side_needs_you(&crowd), vec![4, 3], "only the waiting ones, oldest first");
    }

    #[test]
    fn the_sidebar_says_only_what_helps() {
        let c = |_ms: u64| "4:47 PM".to_string();
        assert_eq!(side_look(Some(&info(State::Working, None)), true, c).map(|(b, l)| (b.glyph, l)), Some(("", None)), "a ring, no words");
        assert_eq!(side_look(Some(&info(State::Blocked, Some("needs permission for Write"))), true, c).and_then(|(_, l)| l).as_deref(), Some("Claude needs permission for Write"));
        assert_eq!(side_look(Some(&info(State::Done, None)), true, c).and_then(|(_, l)| l).as_deref(), Some("Finished at 4:47 PM"));
        assert_eq!(side_look(Some(&info(State::Unknown, None)), true, c).map(|(b, l)| (b.glyph, l)), Some(("?", None)));
        assert_eq!(side_look(Some(&at(State::Done, 123)), true, |ms| ms.to_string()).and_then(|(_, l)| l).as_deref(), Some("Finished at 123"), "at its own time");
        assert!(side_look(Some(&info(State::Idle, None)), true, c).is_none(), "idle shows nothing");
        assert!(side_look(Some(&info(State::Done, None)), false, c).is_none(), "off shows nothing");
    }
}
