//! What a coding agent running in a session says it is doing.
//!
//! The daemon stores this and interprets none of it: which agent, what its
//! conversation is called, what its hooks fire - all of that is the
//! reporter's business (docs/agent-status.md). The daemon's part is to
//! keep the latest report per session, to turn `done` into `idle` when a
//! window says the person has looked, and to clear it when the agent's
//! process ends, so a killed agent does not stay "working" forever.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// No agent: what a report of `none` does is clear the session.
    None,
    Working,
    /// Waiting on the person: a permission prompt, or a question.
    Blocked,
    /// Finished its turn, and nobody has looked yet.
    Done,
    /// Finished, and seen.
    Idle,
    /// Running, state not known. Preferred to a guess.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    /// The agent's own short name, as the reporter gives it: "claude".
    pub agent: String,
    pub state: AgentState,
    /// The agent's id for the conversation, for resuming exactly it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// A few words on why: "needs permission for Bash".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// When the state last changed.
    pub since_ms: u64,
}

/// Longest agent name and message kept. Reports come from programs the
/// daemon did not write; a megabyte of message is not a status.
pub const MAX_NAME: usize = 32;
pub const MAX_MESSAGE: usize = 200;
pub const MAX_CONVERSATION: usize = 128;

/// Cut to `max` characters, without control characters - a status ends up
/// in a tab title and a toast, where an escape sequence has no business.
pub fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// The session's agent after a report, given what it was before.
///
/// `none` clears it. A report without a conversation id keeps the one
/// already known: not every event carries one. The time only moves when
/// the state does, so "blocked for 4 minutes" means four minutes.
pub fn apply_report(
    before: Option<&AgentInfo>,
    agent: &str,
    state: AgentState,
    conversation: Option<&str>,
    message: Option<&str>,
    now_ms: u64,
) -> Option<AgentInfo> {
    if state == AgentState::None {
        return None;
    }
    let agent = clean(agent, MAX_NAME);
    let agent = if agent.is_empty() { "agent".to_string() } else { agent };
    let same_agent = before.is_some_and(|b| b.agent == agent);
    let conversation = conversation
        .map(|c| clean(c, MAX_CONVERSATION))
        .filter(|c| !c.is_empty())
        .or_else(|| before.filter(|_| same_agent).and_then(|b| b.conversation.clone()));
    let since_ms = match before {
        Some(b) if same_agent && b.state == state => b.since_ms,
        _ => now_ms,
    };
    Some(AgentInfo {
        agent,
        state,
        conversation,
        message: message.map(|m| clean(m, MAX_MESSAGE)).filter(|m| !m.is_empty()),
        since_ms,
    })
}

/// After a window says the person has looked: `done` becomes `idle`, and
/// nothing else changes. Seeing a blocked agent does not unblock it.
pub fn apply_seen(info: &mut AgentInfo, now_ms: u64) -> bool {
    if info.state == AgentState::Done {
        info.state = AgentState::Idle;
        info.since_ms = now_ms;
        return true;
    }
    false
}

/// What to pre-type in a session brought back after its shell was lost, so
/// one Enter resumes the agent that was running: its exact conversation
/// when one was reported, else Claude's newest in the folder, as before.
///
/// Only when the agent was still running at the last checkpoint - a
/// conversation that had already ended is not something to bring back. And
/// only an id made of plain characters: this goes into a shell, and an id
/// is not a place for anything else.
pub fn resume_command(agent: Option<&str>, conversation: Option<&str>, running: &[String]) -> Option<String> {
    let was_running = |program: &str| running.iter().any(|n| n.to_lowercase().contains(program));
    let id = conversation.filter(|c| !c.is_empty() && c.len() <= MAX_CONVERSATION && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));
    if let (Some(agent), Some(id)) = (agent, id) {
        let exact = match agent {
            "claude" if was_running("claude") => Some(format!("claude --resume {id}")),
            "codex" if was_running("codex") => Some(format!("codex resume {id}")),
            "opencode" if was_running("opencode") => Some(format!("opencode -s {id}")),
            _ => None,
        };
        if exact.is_some() {
            return exact;
        }
    }
    was_running("claude").then(|| "claude --continue".to_string())
}

/// Which process is the agent, given the process that reported and the
/// session's shell: the reporter's ancestor whose parent is the shell.
///
/// Hooks run as the agent's children, often through a shell of their own
/// (`claude` → `bash` → the reporter), so the reporter's parent is not
/// reliably the agent. The shell's direct child on the way up is - it is
/// what the person typed at the prompt. None when the reporter is not in
/// the session at all (a report typed by hand, say), in which case there is
/// nothing to watch.
///
/// `table` is (pid, parent pid). Windows does not clear a parent pid when
/// the parent exits, and pids are reused, so the walk is bounded rather
/// than trusted to end.
pub fn agent_ancestor(table: &[(u32, u32)], reporter: u32, shell: u32) -> Option<u32> {
    let parent_of = |pid: u32| table.iter().find(|(p, _)| *p == pid).map(|(_, pp)| *pp);
    let mut pid = reporter;
    for _ in 0..64 {
        let parent = parent_of(pid)?;
        if parent == shell {
            return Some(pid);
        }
        if parent == 0 || parent == pid {
            return None;
        }
        pid = parent;
    }
    None
}

/// Every process's (pid, parent pid).
#[cfg(windows)]
pub fn process_table() -> Vec<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                out.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
pub fn process_table() -> Vec<(u32, u32)> {
    Vec::new()
}

/// A process being waited on to end.
///
/// Held as a handle, not a pid: a pid can be reused by an unrelated
/// process the moment the agent exits, and a handle cannot.
pub struct ProcessWatch {
    pub pid: u32,
    #[cfg(windows)]
    handle: isize,
}

// The handle is only waited on and closed; neither cares which thread.
unsafe impl Send for ProcessWatch {}
unsafe impl Sync for ProcessWatch {}

impl ProcessWatch {
    #[cfg(windows)]
    pub fn open(pid: u32) -> Option<Self> {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            return None;
        }
        Some(Self { pid, handle: h as isize })
    }

    #[cfg(not(windows))]
    pub fn open(_pid: u32) -> Option<Self> {
        None
    }

    #[cfg(windows)]
    pub fn ended(&self) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.handle as _, 0) == WAIT_OBJECT_0 }
    }

    #[cfg(not(windows))]
    pub fn ended(&self) -> bool {
        false
    }
}

#[cfg(windows)]
impl Drop for ProcessWatch {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle as _);
        }
    }
}

/// The tray's attention: whether any agent needs you, and how to say so.
/// Waiting outranks finished. Idle, working and unknown need nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attention {
    /// True when one is waiting for you (a permission, a question); false
    /// when the most there is is a finished turn nobody has looked at.
    pub blocked: bool,
    /// One line for the tray's tooltip and menu.
    pub line: String,
}

/// The display name the window uses for an agent ("claude" -> "Claude").
pub fn display_name(agent: &str) -> String {
    match agent {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "copilot" => "Copilot".into(),
        "agy" => "Antigravity".into(),
        "hermes" => "Hermes".into(),
        other => other.into(),
    }
}

/// What the tray says about the agents in its windows, or None when none
/// needs you. One agent is named, as its tab badge names it; several are
/// counted.
pub fn attention<'a>(agents: impl IntoIterator<Item = &'a AgentInfo>) -> Option<Attention> {
    let mut blocked: Vec<&AgentInfo> = Vec::new();
    let mut done: Vec<&AgentInfo> = Vec::new();
    for a in agents {
        match a.state {
            AgentState::Blocked => blocked.push(a),
            AgentState::Done => done.push(a),
            _ => {}
        }
    }
    let one = |a: &AgentInfo| {
        let who = display_name(&a.agent);
        match (a.state, a.message.as_deref().filter(|m| !m.is_empty())) {
            (AgentState::Blocked, Some(m)) if m.to_lowercase().starts_with(&who.to_lowercase()) => m.to_string(),
            (AgentState::Blocked, Some(m)) => format!("{who} {m}"),
            (AgentState::Blocked, None) => format!("{who} is waiting for you"),
            _ => format!("{who} finished"),
        }
    };
    let line = match (blocked.len(), done.len()) {
        (0, 0) => return None,
        (1, 0) => one(blocked[0]),
        (0, 1) => one(done[0]),
        (b, 0) => format!("{b} agents are waiting for you"),
        (0, d) => format!("{d} agents finished"),
        (b, d) => format!("{b} waiting for you, {d} finished"),
    };
    Some(Attention { blocked: !blocked.is_empty(), line })
}

/// The tray icon with a dot in its lower right corner: red while an agent
/// waits for you, blue when one has finished. `rgba` is the icon, `w` x
/// `h` pixels, four bytes each; the dot is a quarter of its width across,
/// ringed in dark so it reads on a light taskbar and a dark one.
pub fn badge_icon(rgba: &[u8], w: u32, h: u32, blocked: bool) -> Vec<u8> {
    let mut out = rgba.to_vec();
    let fill: [u8; 3] = if blocked { [0xe5, 0x48, 0x4d] } else { [0x3b, 0x82, 0xf6] };
    let r = (w.min(h) as f32) * 0.22;
    let ring = (r * 0.25).max(1.0);
    let (cx, cy) = (w as f32 - r - 0.5, h as f32 - r - 0.5);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d > r + 0.5 {
                continue;
            }
            let i = ((y * w + x) * 4) as usize;
            if i + 3 >= out.len() {
                continue;
            }
            let c = if d <= r - ring { fill } else { [0x10, 0x10, 0x14] };
            // Soft edge: the outermost half pixel is blended.
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            for k in 0..3 {
                out[i + k] = (out[i + k] as f32 * (1.0 - a) + c[k] as f32 * a).round() as u8;
            }
            out[i + 3] = (out[i + 3] as f32).max(255.0 * a).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_spelled_as_the_protocol_says() {
        let s: AgentState = serde_json::from_str("\"blocked\"").unwrap();
        assert_eq!(s, AgentState::Blocked);
        assert_eq!(serde_json::to_string(&AgentState::Done).unwrap(), "\"done\"");
        assert!(serde_json::from_str::<AgentState>("\"asleep\"").is_err());
    }

    #[test]
    fn a_report_sets_the_state() {
        let a = apply_report(None, "claude", AgentState::Working, Some("abc"), None, 10).unwrap();
        assert_eq!(a.agent, "claude");
        assert_eq!(a.state, AgentState::Working);
        assert_eq!(a.conversation.as_deref(), Some("abc"));
        assert_eq!(a.since_ms, 10);
    }

    #[test]
    fn none_clears_it() {
        let a = apply_report(None, "claude", AgentState::Working, None, None, 10).unwrap();
        assert_eq!(apply_report(Some(&a), "claude", AgentState::None, None, None, 20), None);
    }

    #[test]
    fn the_conversation_is_kept_when_a_report_lacks_it() {
        let a = apply_report(None, "claude", AgentState::Working, Some("abc"), None, 10).unwrap();
        let b = apply_report(Some(&a), "claude", AgentState::Blocked, None, None, 20).unwrap();
        assert_eq!(b.conversation.as_deref(), Some("abc"));
        // A new one replaces it: /clear starts a new conversation.
        let c = apply_report(Some(&b), "claude", AgentState::Idle, Some("def"), None, 30).unwrap();
        assert_eq!(c.conversation.as_deref(), Some("def"));
    }

    #[test]
    fn another_agent_does_not_inherit_the_conversation() {
        let a = apply_report(None, "claude", AgentState::Done, Some("abc"), None, 10).unwrap();
        let b = apply_report(Some(&a), "codex", AgentState::Working, None, None, 20).unwrap();
        assert_eq!(b.conversation, None);
    }

    #[test]
    fn time_moves_only_with_the_state() {
        let a = apply_report(None, "claude", AgentState::Working, None, None, 10).unwrap();
        let b = apply_report(Some(&a), "claude", AgentState::Working, None, None, 50).unwrap();
        assert_eq!(b.since_ms, 10);
        let c = apply_report(Some(&b), "claude", AgentState::Blocked, None, None, 60).unwrap();
        assert_eq!(c.since_ms, 60);
    }

    #[test]
    fn reports_are_cleaned() {
        let long = "x".repeat(1000);
        let a = apply_report(None, "cla\x1b[31mude", AgentState::Blocked, Some(&long), Some(&long), 1).unwrap();
        assert_eq!(a.agent, "cla[31mude");
        assert_eq!(a.message.as_ref().unwrap().len(), MAX_MESSAGE);
        assert_eq!(a.conversation.as_ref().unwrap().len(), MAX_CONVERSATION);
        let b = apply_report(None, "  ", AgentState::Working, Some(""), Some(""), 1).unwrap();
        assert_eq!(b.agent, "agent");
        assert_eq!(b.conversation, None);
        assert_eq!(b.message, None);
    }

    #[test]
    fn seen_turns_done_into_idle_only() {
        let mut a = apply_report(None, "claude", AgentState::Done, None, None, 10).unwrap();
        assert!(apply_seen(&mut a, 20));
        assert_eq!(a.state, AgentState::Idle);
        assert_eq!(a.since_ms, 20);
        let mut b = apply_report(None, "claude", AgentState::Blocked, None, None, 10).unwrap();
        assert!(!apply_seen(&mut b, 20));
        assert_eq!(b.state, AgentState::Blocked);
    }

    fn progs(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn resume_is_exact_when_the_conversation_is_known() {
        let id = "9937cb60-0543-43c7-9e26-491be3bebcd2";
        assert_eq!(resume_command(Some("claude"), Some(id), &progs(&["claude"])), Some(format!("claude --resume {id}")));
        assert_eq!(resume_command(Some("codex"), Some("abc"), &progs(&["codex"])), Some("codex resume abc".into()));
        assert_eq!(resume_command(Some("opencode"), Some("ses_1"), &progs(&["opencode"])), Some("opencode -s ses_1".into()));
    }

    #[test]
    fn without_a_conversation_claude_continues_as_before() {
        assert_eq!(resume_command(None, None, &progs(&["claude"])), Some("claude --continue".into()));
        assert_eq!(resume_command(Some("claude"), None, &progs(&["Claude.exe"])), Some("claude --continue".into()));
    }

    #[test]
    fn nothing_to_resume_when_the_agent_was_not_running() {
        assert_eq!(resume_command(Some("claude"), Some("abc"), &progs(&["vim"])), None);
        assert_eq!(resume_command(None, None, &[]), None);
        assert_eq!(resume_command(Some("codex"), Some("abc"), &[]), None);
    }

    #[test]
    fn an_id_that_is_not_plain_is_not_typed() {
        for bad in ["abc; rm -rf ~", "a b", "$(evil)", "x\u{1b}[2J"] {
            assert_eq!(resume_command(Some("claude"), Some(bad), &progs(&["claude"])), Some("claude --continue".into()), "{bad}");
        }
    }

    #[test]
    fn the_agent_is_the_shells_child_on_the_way_up() {
        // shell 10 → claude 20 → bash 30 → reporter 40
        let t = [(10, 1), (20, 10), (30, 20), (40, 30)];
        assert_eq!(agent_ancestor(&t, 40, 10), Some(20));
        // A hook run with no shell in between.
        assert_eq!(agent_ancestor(&t, 30, 10), Some(20));
        // The reporter run straight at the prompt is its own agent.
        assert_eq!(agent_ancestor(&t, 20, 10), Some(20));
    }

    #[test]
    fn a_reporter_outside_the_session_has_no_agent() {
        let t = [(10, 1), (20, 10), (99, 5), (5, 1)];
        assert_eq!(agent_ancestor(&t, 99, 10), None);
        assert_eq!(agent_ancestor(&t, 12345, 10), None);
    }

    #[test]
    fn a_parent_loop_ends() {
        // Reused pids can make a cycle out of stale parent links.
        let t = [(10, 1), (20, 30), (30, 20)];
        assert_eq!(agent_ancestor(&t, 20, 10), None);
        assert_eq!(agent_ancestor(&[(7, 7)], 7, 10), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_watched_process_is_seen_to_end() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping", "-n", "2", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let w = ProcessWatch::open(child.id()).expect("open");
        assert!(!w.ended());
        child.wait().unwrap();
        assert!(w.ended());
    }

    #[cfg(windows)]
    #[test]
    fn this_process_is_in_the_table_under_its_parent() {
        let me = std::process::id();
        assert!(process_table().iter().any(|(p, pp)| *p == me && *pp != 0));
    }

    fn a(agent: &str, state: AgentState, message: Option<&str>) -> AgentInfo {
        AgentInfo { agent: agent.into(), state, conversation: None, message: message.map(Into::into), since_ms: 1 }
    }

    #[test]
    fn the_tray_says_who_needs_you() {
        assert_eq!(attention(&[a("claude", AgentState::Working, None), a("codex", AgentState::Idle, None)]), None);
        assert_eq!(attention(&[a("claude", AgentState::Blocked, Some("needs permission"))]).unwrap().line, "Claude needs permission");
        assert_eq!(attention(&[a("claude", AgentState::Blocked, Some("Claude needs your permission to use Bash"))]).unwrap().line, "Claude needs your permission to use Bash");
        assert_eq!(attention(&[a("hermes", AgentState::Done, None)]).unwrap(), Attention { blocked: false, line: "Hermes finished".into() });
        let two = [a("claude", AgentState::Blocked, None), a("codex", AgentState::Blocked, None), a("hermes", AgentState::Done, None)];
        assert_eq!(attention(&two).unwrap(), Attention { blocked: true, line: "2 waiting for you, 1 finished".into() });
        assert_eq!(attention(&[a("claude", AgentState::Done, None), a("codex", AgentState::Done, None)]).unwrap().line, "2 agents finished");
        assert_eq!(attention(&[a("claude", AgentState::Blocked, None), a("codex", AgentState::Blocked, None)]).unwrap().line, "2 agents are waiting for you");
    }

    #[test]
    fn the_badge_is_drawn_in_the_corner_and_nowhere_else() {
        let (w, h) = (32u32, 32u32);
        let icon = vec![0u8; (w * h * 4) as usize];
        let red = badge_icon(&icon, w, h, true);
        let px = |v: &Vec<u8>, x: u32, y: u32| { let i = ((y * w + x) * 4) as usize; [v[i], v[i + 1], v[i + 2], v[i + 3]] };
        let c = (w as f32 - 0.22 * 32.0 - 0.5) as u32;
        assert_eq!(px(&red, c, c), [0xe5, 0x48, 0x4d, 255], "the dot's middle, red when waiting");
        assert_eq!(px(&badge_icon(&icon, w, h, false), c, c)[..3], [0x3b, 0x82, 0xf6], "blue when finished");
        assert_eq!(px(&red, 2, 2), [0, 0, 0, 0], "the rest of the icon is untouched");
        assert_eq!(px(&red, 2, h - 2), [0, 0, 0, 0]);
        // Just outside the dot's rim (its radius is 0.22 of the icon).
        assert_eq!(px(&red, c - 10, c), [0, 0, 0, 0], "the dot stays a corner dot");
        assert_ne!(px(&red, c - 6, c), [0, 0, 0, 0], "its rim reaches this far");
    }
}
