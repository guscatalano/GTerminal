//! Hermes Agent's hooks for agent status, installed as a plugin of
//! GTerminal's own (docs/agent-status.md).
//!
//! Hermes takes shell hooks only from its config.yaml, which is the user's.
//! A directory plugin is its own folder: GTerminal writes one under Hermes's
//! plugins folder, and `hermes plugins enable` (Hermes's own command) lists
//! it in plugins.enabled. Removing is `hermes plugins disable` and
//! `hermes plugins remove`, Hermes's commands again. GTerminal never edits
//! config.yaml itself, and the user's own hooks are left alone.
//!
//! Interactive Hermes runs every session in one shared gateway process,
//! whose environment is whichever terminal started it, so the plugin cannot
//! read the tab from its own environment. A session's client sends the
//! gateway an allowlisted copy of its terminal's environment; install adds
//! GTERMINAL_SESSION and GTERMINAL_DIR to that allowlist
//! (terminal.client_env_passthrough) with `hermes config set`, and removal
//! takes out just those two (measured with Hermes Agent v1.1.2).
//!
//! The plugin is a few lines of Python that run in Hermes. For each event
//! that says something it hands gterminal-report the JSON a Hermes shell
//! hook would get, cut down to the fields the state needs, so the prompt and
//! the conversation never leave Hermes. Reports go one at a time, in order,
//! on a thread of their own, so a slow report never holds the agent up.
//! Outside GTerminal (no GTERMINAL_SESSION) the plugin does nothing.

use std::path::{Path, PathBuf};

pub const PLUGIN: &str = "gterminal-agent-status";

/// Hermes's home: HERMES_HOME when set, else %LOCALAPPDATA%\hermes
/// (hermes-agent hermes_constants.py).
pub fn hermes_home() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HERMES_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(h));
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("hermes"))
}

pub fn plugin_dir(hermes_home: &Path) -> PathBuf {
    hermes_home.join("plugins").join(PLUGIN)
}

/// Hermes's events that say something about the state; the table that reads
/// them is hooks::hermes.
pub const EVENTS: &[&str] = &[
    "pre_llm_call",
    "on_tool_start",
    "on_human_input_request",
    "on_human_input_resolved",
    "pre_approval_request",
    "post_approval_response",
    "on_session_end",
    "on_session_finalize",
    "on_session_reset",
];

/// The fields of an event's arguments the table reads. Nothing else is
/// passed on: not the prompt, not the history.
pub const FIELDS: &[&str] = &["kind", "completed", "failed", "interrupted"];

/// The names the plugin reads the tab from. Interactive Hermes runs its
/// sessions in a shared gateway, so they reach the plugin only through
/// the session's client environment, which carries just the names
/// terminal.client_env_passthrough lists. GTERMINAL_REPORT_LOG is
/// optional: a debugging aid, listed only by hand.
pub const PASSTHROUGH: &[&str] = &["GTERMINAL_SESSION", "GTERMINAL_DIR", "GTERMINAL_REPORT_LOG"];

const INIT_PY: &str = r#""""GTerminal agent status: tells the GTerminal tab Hermes runs in what it is doing.

Written by GTerminal's Settings; removing it there takes it out. Outside GTerminal it does nothing.
"""
import json
import os
import queue
import subprocess
import threading

REPORTER = __REPORTER__
EVENTS = __EVENTS__
FIELDS = __FIELDS__
NAMES = __NAMES__

_q = queue.Queue()
_worker = None
_lock = threading.Lock()


def _where():
    """The GTerminal tab of the session this event is for. Interactive Hermes runs every session in one
    shared gateway, whose own environment is whichever terminal started it: a session's tab is in the
    environment its client sent (terminal.client_env_passthrough lets these names through). Outside a
    gateway session, this process's own environment is the client's."""
    try:
        from agent.session_client_env import bound_client_env
        bound = bound_client_env()
    except Exception:
        bound = None
    source = bound if bound is not None else os.environ
    return {k: source[k] for k in NAMES if source.get(k)}


def _run():
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    base = {k: v for k, v in os.environ.items() if k not in NAMES}
    while True:
        payload, where = _q.get()
        try:
            subprocess.run([REPORTER, "--agent", "hermes"], input=payload.encode("utf-8"), env={**base, **where},
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, creationflags=flags)
        except Exception:
            pass


def _send(event, kwargs):
    where = _where()
    if not where.get("GTERMINAL_SESSION"):
        return
    payload = {
        "hook_event_name": event,
        "session_id": str(kwargs.get("session_id") or ""),
        "parent_session_id": str(kwargs.get("parent_session_id") or ""),
        "extra": {k: kwargs[k] for k in FIELDS if k in kwargs and isinstance(kwargs[k], (str, bool, int))},
    }
    global _worker
    with _lock:
        if _worker is None:
            _worker = threading.Thread(target=_run, name="gterminal-agent-status", daemon=True)
            _worker.start()
    _q.put((json.dumps(payload), where))


def _hook(event):
    def on_event(**kwargs):
        try:
            _send(event, kwargs)
        except Exception:
            pass
        return None
    return on_event


def register(ctx):
    for event in EVENTS:
        ctx.register_hook(event, _hook(event))
"#;

/// The plugin's files, relative to its folder, with their contents.
pub fn files(reporter: &Path, version: &str) -> Vec<(PathBuf, String)> {
    let list = |xs: &[&str]| serde_json::to_string(xs).unwrap_or_default();
    // A JSON string is a Python string literal for any path.
    let reporter = serde_json::to_string(&reporter.to_string_lossy()).unwrap_or_default();
    let init = INIT_PY.replace("__REPORTER__", &reporter).replace("__EVENTS__", &list(EVENTS)).replace("__FIELDS__", &list(FIELDS)).replace("__NAMES__", &list(PASSTHROUGH));
    let mut manifest = format!(
        "name: {PLUGIN}\nversion: {version}\ndescription: \"GTerminal agent status: shows on GTerminal's tab what Hermes is doing. Outside GTerminal it does nothing.\"\nauthor: GTerminal\nprovides_hooks:\n"
    );
    for e in EVENTS {
        manifest.push_str(&format!("  - {e}\n"));
    }
    vec![(PathBuf::from("plugin.yaml"), manifest), (PathBuf::from("__init__.py"), init)]
}

/// The names install adds to terminal.client_env_passthrough, and removal
/// takes out again, leaving the rest of the list as it was.
pub const LISTED: &[&str] = &["GTERMINAL_SESSION", "GTERMINAL_DIR"];
pub const PASSTHROUGH_KEY: &str = "terminal.client_env_passthrough";

/// The list after adding (or taking out) ours, from `hermes config get
/// <key> --json`; None when it would not change.
pub fn passthrough_after(get_json: &str, add: bool) -> Result<Option<Vec<String>>, String> {
    let last = get_json.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("[]");
    let v: serde_json::Value = serde_json::from_str(last.trim()).map_err(|e| format!("{PASSTHROUGH_KEY}: {e}: {last}"))?;
    let mut list: Vec<String> = match v {
        serde_json::Value::Null => Vec::new(),
        serde_json::Value::Array(a) => a.into_iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        other => return Err(format!("{PASSTHROUGH_KEY} is not a list: {other}")),
    };
    let before = list.clone();
    if add {
        for n in LISTED {
            if !list.iter().any(|x| x == n) {
                list.push((*n).to_string());
            }
        }
    } else {
        list.retain(|x| !LISTED.contains(&x.as_str()));
    }
    Ok((list != before).then_some(list))
}

/// The list as `hermes config set` takes it: a YAML flow sequence.
pub fn flow_list(list: &[String]) -> String {
    format!("[{}]", list.iter().map(|n| serde_json::to_string(n).unwrap_or_default()).collect::<Vec<_>>().join(", "))
}

fn get_passthrough_args() -> Vec<String> {
    vec!["config".into(), "get".into(), PASSTHROUGH_KEY.into(), "--json".into()]
}

/// Add ours to the passthrough list (or take them out), through Hermes's
/// own config commands.
fn update_passthrough(hermes: &Path, add: bool) -> Result<(), String> {
    let now = run(hermes, &get_passthrough_args())?;
    if let Some(list) = passthrough_after(&now, add)? {
        run(hermes, &["config".into(), "set".into(), PASSTHROUGH_KEY.into(), flow_list(&list)])?;
    }
    Ok(())
}

pub fn install_args() -> Vec<Vec<String>> {
    vec![vec!["plugins".into(), "enable".into(), PLUGIN.into(), "--no-allow-tool-override".into()]]
}

/// Disable first, so plugins.enabled does not keep naming a plugin that is
/// gone; then Hermes removes the folder.
pub fn remove_args() -> Vec<Vec<String>> {
    vec![vec!["plugins".into(), "disable".into(), PLUGIN.into()], vec!["plugins".into(), "remove".into(), PLUGIN.into()]]
}

/// The exact change, said before it is made.
pub fn preview(gterminal_home: &Path, hermes_home: &Path, version: &str) -> String {
    let dir = plugin_dir(hermes_home);
    let mut out = String::new();
    out.push_str(&format!("Copies gterminal-report.exe to {}\n", crate::claude_plugin::reporter_path(gterminal_home).display()));
    out.push_str(&format!("Writes a plugin of GTerminal's own to {}:\n", dir.display()));
    for (rel, _) in files(&crate::claude_plugin::reporter_path(gterminal_home), version) {
        out.push_str(&format!("  {}\n", rel.display()));
    }
    out.push_str("Then runs:\n");
    for a in install_args() {
        out.push_str(&format!("  hermes {}\n", a.join(" ")));
    }
    out.push_str(&format!("  hermes config set {PASSTHROUGH_KEY} (adding {} to the list)\n", LISTED.join(" and ")));
    out.push_str("GTerminal does not edit your config.yaml itself. Hermes's own commands record the plugin there (plugins.enabled) and let a session's terminal tell it which tab it is in (the two names, added to whatever the list already holds); your own hooks and settings stay as they are. The plugin passes on only what state Hermes is in, never your prompts.\n");
    out.push_str("Hermes sessions started after this report; a Hermes already running picks it up when it restarts.\n");
    out.push_str(&format!("Removing runs: hermes {}, hermes {}, and takes the two names out of the list again\n", remove_args()[0].join(" "), remove_args()[1].join(" ")));
    out
}

/// Whether `hermes plugins list --enabled --plain` lists the plugin.
pub fn listed(list: &str) -> bool {
    list.lines().any(|l| l.split(|c: char| c.is_whitespace() || c == '|' || c == ',').any(|w| w == PLUGIN))
}

/// Hermes's answer when there is nothing to disable or remove.
fn already_gone(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("not found") || e.contains("not installed") || e.contains("no plugin") || e.contains("not enabled") || e.contains("already disabled")
}

// ── doing it ────────────────────────────────────────────────────────────

/// Hermes's launcher: on PATH, or where its Windows installer puts it.
pub fn find_hermes() -> Option<PathBuf> {
    let names = ["hermes.exe", "hermes.cmd", "hermes.bat"];
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let bin = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("hermes").join("bin");
    names.iter().map(|n| bin.join(n)).find(|p| p.is_file())
}

pub fn run(hermes: &Path, args: &[String]) -> Result<String, String> {
    crate::claude_plugin::run(hermes, args).map_err(|e| e.replacen("claude ", "hermes ", 1))
}

pub fn write(gterminal_home: &Path, hermes_home: &Path, version: &str) -> Result<(), String> {
    let dir = plugin_dir(hermes_home);
    for (rel, text) in files(&crate::claude_plugin::reporter_path(gterminal_home), version) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

pub fn install(version: &str) -> Result<(), String> {
    let home = crate::claude_plugin::home().ok_or("no USERPROFILE")?;
    let hh = hermes_home().ok_or("no LOCALAPPDATA")?;
    let hermes = find_hermes().ok_or("Hermes Agent was not found on PATH")?;
    crate::claude_plugin::refresh_reporter(&home)?;
    write(&home, &hh, version)?;
    for a in install_args() {
        run(&hermes, &a)?;
    }
    update_passthrough(&hermes, true)
}

pub fn remove() -> Result<(), String> {
    let hermes = find_hermes().ok_or("Hermes Agent was not found on PATH")?;
    for a in remove_args() {
        if let Err(e) = run(&hermes, &a) {
            if !already_gone(&e) {
                return Err(e);
            }
        }
    }
    update_passthrough(&hermes, false)?;
    if let Some(hh) = hermes_home() {
        let _ = std::fs::remove_dir_all(plugin_dir(&hh));
    }
    Ok(())
}

/// Whether it is installed, asked of Hermes. None when Hermes is not here.
pub fn installed() -> Option<Result<bool, String>> {
    let hermes = find_hermes()?;
    Some(run(&hermes, &["plugins".into(), "list".into(), "--enabled".into(), "--plain".into()]).map(|t| listed(&t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(fs: &[(PathBuf, String)], name: &str) -> String {
        fs.iter().find(|(p, _)| p == Path::new(name)).map(|(_, t)| t.clone()).unwrap()
    }

    #[test]
    fn every_event_the_table_reads_is_hooked() {
        let fs = files(Path::new(r"C:\Users\x\.gterminal\bin\gterminal-report.exe"), "0.13.0");
        let manifest = file(&fs, "plugin.yaml");
        assert!(manifest.starts_with(&format!("name: {PLUGIN}\n")), "the folder and the manifest agree");
        for e in EVENTS {
            assert!(manifest.contains(&format!("  - {e}\n")), "{e} declared");
            let v = serde_json::json!({"hook_event_name": e, "session_id": "s", "extra": {"kind": "approval"}});
            assert!(crate::hooks::hermes(&v).is_some(), "{e}: hooked but the table ignores it");
        }
        for must in ["on_human_input_request", "on_session_end", "pre_llm_call", "on_session_finalize"] {
            assert!(EVENTS.contains(&must), "{must}");
        }
    }

    #[test]
    fn the_plugin_runs_the_stable_reporter_and_passes_no_prompt() {
        let r = r"C:\Users\x\.gterminal\bin\gterminal-report.exe";
        let init = file(&files(Path::new(r), "0.13.0"), "__init__.py");
        assert!(init.contains(r#"REPORTER = "C:\\Users\\x\\.gterminal\\bin\\gterminal-report.exe""#), "a Python string of the path: {init}");
        assert!(init.contains(r#""--agent", "hermes""#));
        assert!(init.contains("GTERMINAL_SESSION"), "does nothing outside GTerminal");
        assert!(init.contains("daemon=True") && init.contains("queue.Queue"), "in order, off the agent's thread");
        assert!(!init.contains("__REPORTER__") && !init.contains("__EVENTS__") && !init.contains("__FIELDS__") && !init.contains("__NAMES__"));
        assert!(init.contains("bound_client_env"), "a gateway session's tab comes from its client, not the gateway");
        for leak in ["user_message", "conversation_history", "prompt", "command"] {
            assert!(!FIELDS.contains(&leak), "{leak} must not leave Hermes");
        }
    }

    #[test]
    fn installing_and_removing_are_hermess_own_commands() {
        assert_eq!(install_args()[0], ["plugins", "enable", PLUGIN, "--no-allow-tool-override"]);
        assert_eq!(remove_args()[0], ["plugins", "disable", PLUGIN]);
        assert_eq!(remove_args()[1], ["plugins", "remove", PLUGIN]);
        let p = preview(Path::new(r"C:\Users\x\.gterminal"), Path::new(r"C:\Users\x\AppData\Local\hermes"), "0.13.0");
        assert!(p.contains(r"C:\Users\x\AppData\Local\hermes\plugins\gterminal-agent-status"));
        assert!(p.contains("hermes plugins enable gterminal-agent-status") && p.contains("hermes plugins remove gterminal-agent-status"));
        assert!(p.contains("does not edit your config.yaml itself") && p.contains("plugins.enabled"));
        assert!(p.contains("hermes config set terminal.client_env_passthrough") && p.contains("GTERMINAL_SESSION and GTERMINAL_DIR"));
    }

    #[test]
    fn the_passthrough_list_gains_and_loses_only_ours() {
        let add = |j: &str| passthrough_after(j, true).unwrap();
        let take = |j: &str| passthrough_after(j, false).unwrap();
        assert_eq!(add("[]"), Some(vec!["GTERMINAL_SESSION".into(), "GTERMINAL_DIR".into()]));
        assert_eq!(add("null"), Some(vec!["GTERMINAL_SESSION".into(), "GTERMINAL_DIR".into()]));
        assert_eq!(add("warning: something\n[\"MY_TOOL\"]\n"), Some(vec!["MY_TOOL".into(), "GTERMINAL_SESSION".into(), "GTERMINAL_DIR".into()]), "theirs kept, first");
        assert_eq!(add(r#"["GTERMINAL_SESSION","GTERMINAL_DIR"]"#), None, "already there: nothing to set");
        assert_eq!(take(r#"["MY_TOOL","GTERMINAL_SESSION","GTERMINAL_DIR","GTERMINAL_REPORT_LOG"]"#), Some(vec!["MY_TOOL".into(), "GTERMINAL_REPORT_LOG".into()]), "only the two install added");
        assert_eq!(take(r#"["MY_TOOL"]"#), None);
        assert!(passthrough_after(r#"{"a":1}"#, true).is_err(), "not a list: say so, change nothing");
        assert_eq!(flow_list(&["A".into(), "B_C".into()]), r#"["A", "B_C"]"#);
        assert_eq!(flow_list(&[]), "[]");
    }

    #[test]
    fn the_list_names_it_or_not() {
        assert!(listed("gterminal-agent-status  0.13.0  user  enabled\n"));
        assert!(listed("| gterminal-agent-status | 0.13.0 |"));
        assert!(!listed("gterminal-agent-status-old 1.0\nother 1.0"));
        assert!(!listed(""));
        assert!(already_gone("hermes plugins remove gterminal-agent-status failed: Plugin 'gterminal-agent-status' not found"));
        assert!(!already_gone("hermes plugins remove x failed: permission denied"));
    }
}
