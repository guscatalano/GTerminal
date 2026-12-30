//! ui.log, as the app's "Log what this window does": what the window did,
//! in the state folder beside history and sessions, bounded at 2 MiB and
//! trimmed to its newest half. "Errors only" (the default) writes what
//! went wrong; "Everything" adds the rest of the window's trace; "Nothing"
//! writes nothing.
//!
//! The app's promise holds here too: nothing about what was typed or
//! copied. Key and text lines and searches are left out, and any quoted
//! text in a line is written as its length only.

use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

const OFF: u8 = 0;
const ERRORS: u8 = 1;
const FULL: u8 = 2;

static LEVEL: AtomicU8 = AtomicU8::new(ERRORS);

/// The level config.json's ui_log names (the app's logLevel: errors when
/// unset or unknown).
pub fn level_of(config: &serde_json::Value) -> u8 {
    match config["ui_log"].as_str() {
        Some("off") => OFF,
        Some("full") => FULL,
        _ => ERRORS,
    }
}

/// Follow the setting: at start and on every change.
pub fn set_level(config: &serde_json::Value) {
    LEVEL.store(level_of(config), Ordering::Relaxed);
}

/// Trace lines that carry what was typed: never written.
fn typed(what: &str) -> bool {
    const TYPED: &[&str] = &["key ", "text ", "keystroke", "probe ", "ime", "find", "settings: search", "history: search", "badges: search", "field"];
    TYPED.iter().any(|p| what.starts_with(p))
}

fn failed(what: &str) -> bool {
    let w = what.to_lowercase();
    // "x failed: why", as the window says a failure, not "0 failed", a count.
    w.starts_with("error") || w.starts_with("panic") || w.contains("failed:") || w.contains("could not") || w.contains("couldn't")
}

/// A line as ui.log keeps it: quoted text as its length only.
pub fn redact(what: &str) -> String {
    let mut out = String::with_capacity(what.len());
    let mut rest = what;
    while let Some(open) = rest.find('"') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        // The closing quote, past any escaped one.
        let mut close = None;
        let mut escaped = false;
        for (i, c) in after.char_indices() {
            match c {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    close = Some(i);
                    break;
                }
                _ => escaped = false,
            }
        }
        match close {
            Some(c) => {
                out.push_str(&format!("\"({} chars)\"", after[..c].chars().count()));
                rest = &after[c + 1..];
            }
            None => {
                out.push_str("\"(…)");
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a trace line goes to ui.log at this level, and as what.
pub fn line_for(level: u8, what: &str) -> Option<String> {
    let keep = match level {
        FULL => !typed(what),
        ERRORS => !typed(what) && failed(what),
        _ => false,
    };
    keep.then(|| redact(what))
}

/// A trace line, to ui.log if the setting keeps it.
pub fn note(what: &str) {
    if let Some(line) = line_for(LEVEL.load(Ordering::Relaxed), what) {
        write(&line);
    }
}

const MAX: u64 = 2 * 1024 * 1024;

pub fn path() -> std::path::PathBuf {
    crate::state_dir().join("ui.log")
}

/// One line, stamped, as the app's log_ui writes it: bounded, and trimmed
/// to the newest half rather than deleted.
pub fn write(line: &str) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX) {
        if let Ok(bytes) = std::fs::read(&path) {
            let tail = &bytes[bytes.len() - (MAX as usize) / 2..];
            let start = tail.iter().position(|&b| b == b'\n').map(|p| p + 1).unwrap_or(0);
            let _ = std::fs::write(&path, &tail[start..]);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {line}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f"));
    }
}

/// A panic is an error: written at "Errors only" and "Everything", then the
/// default report.
pub fn catch_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if LEVEL.load(Ordering::Relaxed) != OFF {
            write(&format!("panic: {}", redact(&info.to_string())));
        }
        before(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn levels_as_the_apps() {
        assert_eq!(level_of(&json!({})), ERRORS);
        assert_eq!(level_of(&json!({"ui_log": "full"})), FULL);
        assert_eq!(level_of(&json!({"ui_log": "off"})), OFF);
        assert_eq!(level_of(&json!({"ui_log": "bogus"})), ERRORS);
    }

    #[test]
    fn nothing_typed_or_copied_is_written() {
        assert_eq!(line_for(FULL, "key \"a\" ctrl false"), None);
        assert_eq!(line_for(FULL, "text \"secret\""), None);
        assert_eq!(line_for(FULL, "settings: search \"pass\" shows [\"A\"]"), None);
        assert_eq!(line_for(FULL, "menu: \"Paste\" chosen").as_deref(), Some("menu: \"(5 chars)\" chosen"));
        assert_eq!(redact(r#"a "x\"y" b"#), "a \"(4 chars)\" b");
        // Errors only: failures, not the rest.
        assert_eq!(line_for(ERRORS, "menu: opened"), None);
        assert!(line_for(ERRORS, "new tab failed: no daemon").is_some());
        assert_eq!(line_for(ERRORS, "ruler: 0 failed, 0 found"), None, "a count, not a failure");
        assert_eq!(line_for(OFF, "new tab failed: no daemon"), None);
    }
}
