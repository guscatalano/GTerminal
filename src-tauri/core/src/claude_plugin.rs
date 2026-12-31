//! Claude Code's hooks for agent status, installed as a plugin of
//! GTerminal's own (docs/agent-status.md, "Installing, removable, never
//! touching theirs").
//!
//! GTerminal writes a local marketplace folder holding one plugin whose
//! hooks run gterminal-report, then asks Claude to add the marketplace and
//! install the plugin. GTerminal never edits the user's settings.json; Claude's
//! own commands record the plugin there (enabledPlugins and
//! extraKnownMarketplaces, which removal leaves empty - measured with Claude
//! Code 2.1.358, which also rewrote the file's layout). Their own hooks and
//! settings stay as they were. Removal is one command (`claude plugin
//! marketplace remove gterminal`), which takes out the plugin with it. A local-directory marketplace is
//! read in place, not copied, so rewriting its files takes effect at
//! Claude's next session start (code.claude.com/docs/en/plugins/loading).
//!
//! Everything lives under %USERPROFILE%\.gterminal, not %LOCALAPPDATA%: a
//! Store install's AppData writes can be redirected into its package, where
//! Claude, which is not in the package, would not find them. The reporter
//! is copied there too, because a Store install's own folder changes with
//! every update and a hook pointing into it would break on the next one.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const MARKETPLACE: &str = "gterminal";
pub const PLUGIN: &str = "gterminal-agent-status";

/// The id Claude knows the plugin by.
pub fn plugin_id() -> String {
    format!("{PLUGIN}@{MARKETPLACE}")
}

/// %USERPROFILE%\.gterminal
pub fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".gterminal"))
}

pub fn marketplace_dir(home: &Path) -> PathBuf {
    home.join("claude-plugin")
}

pub fn reporter_path(home: &Path) -> PathBuf {
    home.join("bin").join("gterminal-report.exe")
}

/// Claude's events that say something about the state. Run in order, not
/// async: a PreToolUse and the PermissionRequest after it must not arrive
/// the other way round, and each report takes about 25 ms.
pub const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PostToolBatch",
    "PermissionRequest",
    "Notification",
    "Elicitation",
    "ElicitationResult",
    "PreCompact",
    "Stop",
    "StopFailure",
    "Interrupt",
    "SessionEnd",
];

/// The marketplace's files, relative to its folder, with their contents.
/// Exec form (command + args, no shell): a real .exe, so Windows runs it
/// directly whatever shell Claude would otherwise pick.
pub fn files(reporter: &Path, version: &str) -> Vec<(PathBuf, String)> {
    let plugin_dir = PathBuf::from("plugins").join(PLUGIN);
    let marketplace = json!({
        "name": MARKETPLACE,
        "owner": { "name": "GTerminal" },
        "description": "GTerminal's own plugins, written by GTerminal's Settings.",
        "plugins": [{
            "name": PLUGIN,
            "source": format!("./plugins/{PLUGIN}"),
            "description": "Shows on GTerminal's tab what Claude is doing: working, waiting for you, or finished."
        }]
    });
    let manifest = json!({
        "name": PLUGIN,
        "version": version,
        "author": { "name": "GTerminal" },
        "description": "GTerminal agent status: Claude's hooks report to the terminal it runs in. Outside GTerminal they do nothing."
    });
    let handler = json!({ "type": "command", "command": reporter.to_string_lossy(), "args": ["--agent", "claude"], "timeout": 5 });
    let mut events = serde_json::Map::new();
    for e in EVENTS {
        events.insert((*e).to_string(), json!([{ "hooks": [handler.clone()] }]));
    }
    let hooks = json!({ "hooks": Value::Object(events) });
    let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default() + "\n";
    vec![
        (PathBuf::from(".claude-plugin").join("marketplace.json"), pretty(&marketplace)),
        (plugin_dir.join(".claude-plugin").join("plugin.json"), pretty(&manifest)),
        (plugin_dir.join("hooks").join("hooks.json"), pretty(&hooks)),
    ]
}

/// Claude's commands to install it, as arguments to `claude`.
pub fn install_args(marketplace: &Path) -> Vec<Vec<String>> {
    vec![
        vec!["plugin".into(), "marketplace".into(), "add".into(), marketplace.to_string_lossy().into_owned()],
        vec!["plugin".into(), "install".into(), plugin_id(), "--scope".into(), "user".into()],
    ]
}

/// And to remove it: removing the marketplace from its last scope
/// uninstalls every plugin installed from it.
pub fn remove_args() -> Vec<Vec<String>> {
    vec![vec!["plugin".into(), "marketplace".into(), "remove".into(), MARKETPLACE.into()]]
}

/// The exact change, said before it is made: the files written, and the
/// commands run.
pub fn preview(home: &Path, version: &str) -> String {
    let dir = marketplace_dir(home);
    let mut out = String::new();
    out.push_str(&format!("Copies gterminal-report.exe to {}\n", reporter_path(home).display()));
    out.push_str(&format!("Writes a plugin of GTerminal's own to {}:\n", dir.display()));
    for (rel, _) in files(&reporter_path(home), version) {
        out.push_str(&format!("  {}\n", rel.display()));
    }
    out.push_str("Then runs:\n");
    for a in install_args(&dir) {
        out.push_str(&format!("  claude {}\n", quote_all(&a)));
    }
    out.push_str("GTerminal does not edit your settings. Claude records the plugin in ~/.claude/settings.json (enabledPlugins, extraKnownMarketplaces); your own hooks and settings stay as they are.\n");
    out.push_str(&format!("Removing runs: claude {}\n", quote_all(&remove_args()[0])));
    out
}

fn quote_all(args: &[String]) -> String {
    args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ")
}

/// Whether `claude plugin list --json` lists the plugin.
pub fn listed(list_json: &str) -> bool {
    // With --json the result is the last line of stdout.
    let last = list_json.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    let v: Value = serde_json::from_str(last).or_else(|_| serde_json::from_str(list_json)).unwrap_or(Value::Null);
    let id = plugin_id();
    v.as_array().is_some_and(|a| a.iter().any(|p| p.get("id").and_then(|i| i.as_str()) == Some(id.as_str())))
}

/// Claude's answer when the marketplace is not there to remove.
fn already_gone(error: &str) -> bool {
    error.contains("Marketplace '") && error.contains("not found")
}

// ── doing it ────────────────────────────────────────────────────────────

/// The reporter beside this program, copied to its stable place when it
/// differs. Through a temporary file and a rename, so a hook running the
/// old copy at that moment is not left with half a file.
pub fn refresh_reporter(home: &Path) -> Result<PathBuf, String> {
    let src = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("gterminal-report.exe");
    if !src.is_file() {
        return Err(format!("gterminal-report.exe is not beside {}", src.parent().map(|p| p.display().to_string()).unwrap_or_default()));
    }
    let dst = reporter_path(home);
    let same = std::fs::read(&src).ok().zip(std::fs::read(&dst).ok()).is_some_and(|(a, b)| a == b);
    if !same {
        std::fs::create_dir_all(dst.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = dst.with_extension("exe.new");
        std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    Ok(dst)
}

/// Write the marketplace folder.
pub fn write(home: &Path, version: &str) -> Result<(), String> {
    let dir = marketplace_dir(home);
    for (rel, text) in files(&reporter_path(home), version) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

/// Claude Code's own program: on PATH (claude.exe from the native
/// installer, claude.cmd from npm), or where the native installer puts it.
pub fn find_claude() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        for name in ["claude.exe", "claude.cmd"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let local = PathBuf::from(std::env::var_os("USERPROFILE")?).join(".local").join("bin").join("claude.exe");
    local.is_file().then_some(local)
}

/// Run `claude <args>`, with no console window, and its output.
pub fn run(claude: &Path, args: &[String]) -> Result<String, String> {
    let mut cmd = if claude.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")) {
        let mut c = std::process::Command::new("cmd.exe");
        c.arg("/d").arg("/c").arg(claude);
        c
    } else {
        std::process::Command::new(claude)
    };
    cmd.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("claude did not start: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(text)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("claude {} failed: {}", quote_all(args), if err.trim().is_empty() { text.trim().to_string() } else { err.trim().to_string() }))
    }
}

/// Install: the reporter in place, the folder written, Claude told.
pub fn install(version: &str) -> Result<(), String> {
    let home = home().ok_or("no USERPROFILE")?;
    let claude = find_claude().ok_or("Claude Code was not found on PATH")?;
    refresh_reporter(&home)?;
    write(&home, version)?;
    for a in install_args(&marketplace_dir(&home)) {
        run(&claude, &a)?;
    }
    Ok(())
}

/// Remove: Claude's records first; our folder after.
pub fn remove() -> Result<(), String> {
    let claude = find_claude().ok_or("Claude Code was not found on PATH")?;
    for a in remove_args() {
        // Already gone (removed twice, or by hand in Claude) is removed.
        if let Err(e) = run(&claude, &a) {
            if !already_gone(&e) {
                return Err(e);
            }
        }
    }
    if let Some(home) = home() {
        let _ = std::fs::remove_dir_all(marketplace_dir(&home));
    }
    Ok(())
}

/// Whether it is installed, asked of Claude. None when Claude is not here.
pub fn installed() -> Option<Result<bool, String>> {
    let claude = find_claude()?;
    Some(run(&claude, &["plugin".into(), "list".into(), "--json".into()]).map(|t| listed(&t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file<'a>(fs: &'a [(PathBuf, String)], end: &str) -> Value {
        let (_, t) = fs.iter().find(|(p, _)| p.to_string_lossy().replace('\\', "/").ends_with(end)).unwrap();
        serde_json::from_str(t).unwrap()
    }

    #[test]
    fn the_marketplace_names_its_one_plugin_by_a_relative_source() {
        let fs = files(Path::new(r"C:\Users\x\.gterminal\bin\gterminal-report.exe"), "0.13.0");
        let m = file(&fs, ".claude-plugin/marketplace.json");
        assert_eq!(m["name"], MARKETPLACE);
        assert!(m["owner"]["name"].is_string(), "owner is required");
        assert_eq!(m["plugins"][0]["name"], PLUGIN);
        assert_eq!(m["plugins"][0]["source"], format!("./plugins/{PLUGIN}"), "relative, from the marketplace root");
        let p = file(&fs, &format!("plugins/{PLUGIN}/.claude-plugin/plugin.json"));
        assert_eq!(p["name"], PLUGIN, "the entry and the manifest must agree, or install fails");
    }

    #[test]
    fn every_event_runs_the_reporter_directly_and_in_order() {
        let r = r"C:\Users\x\.gterminal\bin\gterminal-report.exe";
        let fs = files(Path::new(r), "0.13.0");
        let h = file(&fs, "hooks/hooks.json");
        let events = h["hooks"].as_object().expect("wrapped in a top-level hooks key, or it does not load");
        assert_eq!(events.len(), EVENTS.len());
        for e in EVENTS {
            let handler = &events[*e][0]["hooks"][0];
            assert_eq!(handler["type"], "command");
            assert_eq!(handler["command"], r, "{e}: the stable copy, not the install folder");
            assert_eq!(handler["args"], json!(["--agent", "claude"]), "{e}: exec form");
            assert!(handler.get("async").is_none(), "{e}: in order, not async");
        }
        for must in ["PermissionRequest", "Stop", "SessionEnd", "PreToolUse", "Notification"] {
            assert!(events.contains_key(must), "{must}");
        }
    }

    #[test]
    fn installing_and_removing_are_claudes_own_commands() {
        let i = install_args(Path::new(r"C:\Users\x\.gterminal\claude-plugin"));
        assert_eq!(i[0], ["plugin", "marketplace", "add", r"C:\Users\x\.gterminal\claude-plugin"]);
        assert_eq!(i[1], ["plugin", "install", "gterminal-agent-status@gterminal", "--scope", "user"]);
        assert_eq!(remove_args()[0], ["plugin", "marketplace", "remove", "gterminal"]);
    }

    #[test]
    fn the_preview_says_every_file_and_command() {
        let p = preview(Path::new(r"C:\Users\x\.gterminal"), "0.13.0");
        assert!(p.contains(r"C:\Users\x\.gterminal\bin\gterminal-report.exe"));
        assert!(p.contains("hooks.json") && p.contains("marketplace.json") && p.contains("plugin.json"));
        assert!(p.contains("claude plugin install gterminal-agent-status@gterminal --scope user"));
        assert!(p.contains("claude plugin marketplace remove gterminal"));
        assert!(p.contains("does not edit your settings") && p.contains("enabledPlugins"), "says what Claude itself records");
    }

    #[test]
    fn removing_what_is_gone_is_done() {
        assert!(already_gone("claude plugin marketplace remove gterminal failed: × Failed to remove marketplace: Marketplace 'gterminal' not found"));
        assert!(!already_gone("claude plugin marketplace remove gterminal failed: permission denied"));
    }

    #[test]
    fn the_list_is_read_from_its_last_line() {
        assert!(listed("Loading...\n[{\"id\":\"gterminal-agent-status@gterminal\",\"enabled\":true}]\n"));
        assert!(!listed("[{\"id\":\"other@else\"}]"));
        assert!(!listed("No plugins installed"));
        assert!(!listed(""));
    }
}
