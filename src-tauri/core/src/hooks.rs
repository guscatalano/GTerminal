//! Each agent's hook events, as agent states (docs/agent-status.md).
//!
//! One table per agent, as plain functions over the JSON the agent hands its
//! hook, so they can be checked against recorded payloads without the agent.
//! None means "say nothing": an event that changes nothing must not be
//! reported, or it would overwrite something true with something vaguer.

use crate::agent::AgentState;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub state: AgentState,
    pub conversation: Option<String>,
    pub message: Option<String>,
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn report(state: AgentState, v: &Value, id_key: &str, message: Option<String>) -> Option<Report> {
    Some(Report { state, conversation: s(v, id_key).map(str::to_string), message })
}

/// Claude Code, from its hooks' stdin (code.claude.com/docs/en/hooks).
pub fn claude(v: &Value) -> Option<Report> {
    let event = s(v, "hook_event_name")?;
    match event {
        "SessionStart" => report(AgentState::Idle, v, "session_id", None),
        // A question Claude asks is its AskUserQuestion tool: no
        // Notification fires for it, so the tool starting is the moment it
        // waits on you (and the tool finishing, below, is the answer).
        "PreToolUse" if s(v, "tool_name") == Some("AskUserQuestion") => {
            report(AgentState::Blocked, v, "session_id", Some("has a question".into()))
        }
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PostToolBatch"
        | "PreCompact" => report(AgentState::Working, v, "session_id", None),
        // Fires the moment a tool call needs a decision - the notification
        // for the same prompt only comes about six seconds later.
        "PermissionRequest" => {
            let tool = s(v, "tool_name").unwrap_or("a tool");
            report(AgentState::Blocked, v, "session_id", Some(format!("needs permission for {tool}")))
        }
        // Not one thing. `idle_prompt` comes a minute after a finished turn
        // and is not a request for anything; only these mean "waiting on
        // you". Anything else (auth, quota, plugins) says nothing new.
        "Notification" => match s(v, "notification_type")? {
            "permission_prompt" => report(AgentState::Blocked, v, "session_id", Some(msg(v, "needs permission"))),
            "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input" => {
                report(AgentState::Blocked, v, "session_id", Some(msg(v, "has a question")))
            }
            _ => None,
        },
        "Elicitation" => report(AgentState::Blocked, v, "session_id", Some("has a question".into())),
        "ElicitationResult" => report(AgentState::Working, v, "session_id", None),
        "Stop" => report(AgentState::Done, v, "session_id", None),
        "StopFailure" => report(AgentState::Done, v, "session_id", Some("stopped on an error".into())),
        // Esc: the turn is over and nothing is owed - not "done", which asks
        // to be looked at.
        "Interrupt" => report(AgentState::Idle, v, "session_id", None),
        "SessionEnd" => report(AgentState::None, v, "session_id", None),
        _ => None,
    }
}

/// The agent's own words, when it gave any, else ours.
fn msg(v: &Value, fallback: &str) -> String {
    s(v, "message").unwrap_or(fallback).to_string()
}

/// The input with a leading UTF-8 byte-order mark dropped. Windows hosts add
/// one - PowerShell 5.1 piping to a program does - and JSON does not allow it.
pub fn without_bom<R: std::io::Read>(mut r: R) -> std::io::Result<impl std::io::Read> {
    let mut head = [0u8; 3];
    let mut got = 0;
    while got < 3 {
        match r.read(&mut head[got..])? {
            0 => break,
            k => got += k,
        }
    }
    let keep = if got == 3 && head == [0xef, 0xbb, 0xbf] { 0 } else { got };
    Ok(std::io::Read::chain(std::io::Cursor::new(head[..keep].to_vec()), r))
}

/// The table for an agent named on the reporter's command line.
pub fn for_agent(agent: &str) -> Option<fn(&Value) -> Option<Report>> {
    match agent {
        "claude" => Some(claude),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude_says(v: Value) -> Option<(AgentState, Option<String>)> {
        claude(&v).map(|r| (r.state, r.message))
    }

    #[test]
    fn a_session_starting_is_idle_and_names_its_conversation() {
        let r = claude(&json!({"hook_event_name":"SessionStart","session_id":"abc","source":"startup"})).unwrap();
        assert_eq!(r.state, AgentState::Idle);
        assert_eq!(r.conversation.as_deref(), Some("abc"));
        // /clear starts a new one; its id replaces the old.
        let r = claude(&json!({"hook_event_name":"SessionStart","session_id":"def","source":"clear"})).unwrap();
        assert_eq!(r.conversation.as_deref(), Some("def"));
    }

    #[test]
    fn work_is_working() {
        for e in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PostToolBatch", "PreCompact"] {
            assert_eq!(claude_says(json!({"hook_event_name": e, "session_id":"a"})), Some((AgentState::Working, None)), "{e}");
        }
    }

    #[test]
    fn a_permission_request_blocks_at_once_and_says_for_what() {
        let q = claude_says(json!({"hook_event_name":"PreToolUse","session_id":"a","tool_name":"AskUserQuestion","tool_input":{}}));
        assert_eq!(q, Some((AgentState::Blocked, Some("has a question".into()))), "a question waits on you");
        let a = claude_says(json!({"hook_event_name":"PostToolUse","session_id":"a","tool_name":"AskUserQuestion","tool_input":{},"tool_response":{}}));
        assert_eq!(a.map(|x| x.0), Some(AgentState::Working), "answered: back to work");
        let r = claude_says(json!({"hook_event_name":"PermissionRequest","session_id":"a","tool_name":"Bash","tool_input":{}}));
        assert_eq!(r, Some((AgentState::Blocked, Some("needs permission for Bash".into()))));
    }

    #[test]
    fn notifications_that_want_you_block() {
        let r = claude_says(json!({"hook_event_name":"Notification","session_id":"a","notification_type":"permission_prompt","message":"Claude needs your permission to use Bash"}));
        assert_eq!(r, Some((AgentState::Blocked, Some("Claude needs your permission to use Bash".into()))));
        for t in ["elicitation_dialog", "elicitation_url_dialog", "agent_needs_input"] {
            let r = claude_says(json!({"hook_event_name":"Notification","session_id":"a","notification_type":t}));
            assert_eq!(r, Some((AgentState::Blocked, Some("has a question".into()))), "{t}");
        }
    }

    #[test]
    fn the_idle_reminder_is_not_blocked() {
        // A minute after a finished turn. Reporting it as blocked would make
        // every finished agent look stuck.
        assert_eq!(claude_says(json!({"hook_event_name":"Notification","session_id":"a","notification_type":"idle_prompt","message":"Claude is waiting for your input"})), None);
        assert_eq!(claude_says(json!({"hook_event_name":"Notification","session_id":"a","notification_type":"auth_success"})), None);
        assert_eq!(claude_says(json!({"hook_event_name":"Notification","session_id":"a"})), None);
    }

    #[test]
    fn finishing_is_done_and_esc_is_idle() {
        assert_eq!(claude_says(json!({"hook_event_name":"Stop","session_id":"a","stop_hook_active":false})), Some((AgentState::Done, None)));
        assert_eq!(claude_says(json!({"hook_event_name":"StopFailure","session_id":"a"})), Some((AgentState::Done, Some("stopped on an error".into()))));
        assert_eq!(claude_says(json!({"hook_event_name":"Interrupt","session_id":"a"})), Some((AgentState::Idle, None)));
    }

    #[test]
    fn ending_clears() {
        assert_eq!(claude_says(json!({"hook_event_name":"SessionEnd","session_id":"a","reason":"prompt_input_exit"})), Some((AgentState::None, None)));
    }

    #[test]
    fn a_subagent_finishing_is_not_the_agent_finishing() {
        assert_eq!(claude_says(json!({"hook_event_name":"SubagentStop","session_id":"a"})), None);
        assert_eq!(claude_says(json!({"hook_event_name":"SubagentStart","session_id":"a"})), None);
    }

    #[test]
    fn unknown_or_missing_events_say_nothing() {
        assert_eq!(claude_says(json!({"hook_event_name":"SomethingNew","session_id":"a"})), None);
        assert_eq!(claude_says(json!({"session_id":"a"})), None);
        assert_eq!(claude_says(json!("not an object")), None);
    }

    fn unbom(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut without_bom(bytes).unwrap(), &mut out).unwrap();
        out
    }

    #[test]
    fn a_byte_order_mark_is_dropped_and_nothing_else() {
        assert_eq!(unbom(b"\xef\xbb\xbf{\"a\":1}"), b"{\"a\":1}");
        assert_eq!(unbom(b"{\"a\":1}"), b"{\"a\":1}");
        assert_eq!(unbom(b"{}"), b"{}");
        assert_eq!(unbom(b""), b"");
        assert_eq!(unbom(b"\xef\xbb"), b"\xef\xbb");
    }

    #[test]
    fn agents_by_name() {
        assert!(for_agent("claude").is_some());
        assert!(for_agent("nobody").is_none());
    }
}
