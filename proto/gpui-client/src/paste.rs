//! Pasting, as the app does it (src/main.ts pasteText, confirmPaste,
//! pushClip; src/keys.ts pasteNeedsWarning; src/format.ts clipPreview):
//! a big paste is shown before it goes in, and the last few texts copied
//! or pasted are kept for the terminal menu and its clipboard history.

use std::sync::Mutex;

use serde_json::Value;

/// When a paste asks first: the three settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub enabled: bool,
    pub lines: usize,
    pub chars: usize,
}

impl Limits {
    /// `paste_warn` (on unless false), `paste_warn_lines` (3) and
    /// `paste_warn_chars` (2000), as the app's pasteLimits.
    pub fn from_config(c: &Value) -> Self {
        Limits {
            enabled: c["paste_warn"].as_bool() != Some(false),
            lines: c["paste_warn_lines"].as_u64().map(|n| n as usize).unwrap_or(3),
            chars: c["paste_warn_chars"].as_u64().map(|n| n as usize).unwrap_or(2000),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits::from_config(&Value::Null)
    }
}

/// Lines in a paste, a final line end not counting as one more.
pub fn line_count(text: &str) -> usize {
    let body = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\r')).or_else(|| text.strip_suffix('\n')).unwrap_or(text);
    if body.is_empty() {
        return 0;
    }
    lines(body).count()
}

/// Split on CRLF, CR or LF, as the app's /\r\n|\r|\n/.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let s = rest?;
        match s.find(['\r', '\n']) {
            Some(i) => {
                let skip = if s[i..].starts_with("\r\n") { 2 } else { 1 };
                rest = Some(&s[i + skip..]);
                Some(&s[..i])
            }
            None => {
                rest = None;
                Some(s)
            }
        }
    })
}

/// JavaScript's length: UTF-16 units, which is what the app counts.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn needs_warning(text: &str, limits: &Limits) -> bool {
    limits.enabled && !text.is_empty() && (line_count(text) >= limits.lines || js_len(text) >= limits.chars)
}

/// The dialog's title: "Paste 5 lines? (1.2 KB)", "Paste 2400 characters?".
pub fn title(text: &str) -> String {
    let n = js_len(text);
    let size = if n >= 1024 { format!("{:.1} KB", n as f64 / 1024.0) } else { format!("{n} characters") };
    let lines = line_count(text);
    if lines > 1 {
        format!("Paste {lines} lines? ({size})")
    } else {
        format!("Paste {size}?")
    }
}

pub fn note(text: &str) -> &'static str {
    if line_count(text) > 1 {
        "Multiple lines can run as multiple commands. Check what is here before pasting."
    } else {
        "Check what is here before pasting."
    }
}

/// The preview: the first 12 lines, and how many more there are.
pub fn shown(text: &str) -> (Vec<&str>, usize) {
    let all: Vec<&str> = lines(text).collect();
    let shown: Vec<&str> = all.iter().take(12).copied().collect();
    let more = line_count(text).saturating_sub(shown.len());
    (shown, more)
}

pub fn more_label(more: usize) -> String {
    format!("… {more} more line{}", if more == 1 { "" } else { "s" })
}

/// A clipboard text on one line for a menu row, as the app's clipPreview.
pub fn preview(text: &str) -> String {
    let t = text.replace("\r\n", " ⏎ ").replace('\n', " ⏎ ").replace('\t', " ");
    let t = t.trim();
    if t.encode_utf16().count() > 46 {
        let mut out = String::new();
        let mut n = 0;
        for c in t.chars() {
            n += c.len_utf16();
            if n > 45 {
                break;
            }
            out.push(c);
        }
        out + "…"
    } else {
        t.to_string()
    }
}

// ── the clipboard ring ───────────────────────────────────────────────

/// How many texts are kept, as the app's CLIP_MAX.
pub const CLIP_MAX: usize = 3;

static RING: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn ring_path() -> std::path::PathBuf {
    crate::state_dir().join("proto-cliphist.json")
}

fn with_ring<T>(f: impl FnOnce(&mut Vec<String>) -> T) -> T {
    let mut g = RING.lock().unwrap_or_else(|e| e.into_inner());
    let ring = g.get_or_insert_with(|| std::fs::read_to_string(ring_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default());
    f(ring)
}

fn save(ring: &[String]) {
    let _ = std::fs::write(ring_path(), serde_json::to_string(ring).unwrap_or_default());
}

/// Newest first, deduped, capped: the app's pushClip.
pub fn push_into(ring: &mut Vec<String>, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    match ring.iter().position(|t| t == text) {
        Some(0) => return false,
        Some(i) => {
            ring.remove(i);
        }
        None => {}
    }
    ring.insert(0, text.to_string());
    ring.truncate(CLIP_MAX);
    true
}

pub fn push(text: &str) {
    with_ring(|r| {
        if push_into(r, text) {
            save(r);
        }
    });
}

pub fn ring() -> Vec<String> {
    with_ring(|r| r.clone())
}

pub fn remove(text: &str) {
    with_ring(|r| {
        r.retain(|t| t != text);
        save(r);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_are_counted_as_the_app_counts_them() {
        assert_eq!(line_count(""), 0);
        assert_eq!(line_count("a"), 1);
        assert_eq!(line_count("a\n"), 1);
        assert_eq!(line_count("a\r\nb\rc\n"), 3);
        assert_eq!(line_count("\n"), 0);
    }

    #[test]
    fn a_paste_warns_at_the_limits() {
        let l = Limits::default();
        assert_eq!(l, Limits { enabled: true, lines: 3, chars: 2000 });
        assert!(!needs_warning("a\nb", &l));
        assert!(needs_warning("a\nb\nc", &l));
        assert!(needs_warning(&"x".repeat(2000), &l));
        assert!(!needs_warning(&"x".repeat(1999), &l));
        let off = Limits::from_config(&json!({"paste_warn": false}));
        assert!(!needs_warning("a\nb\nc\nd", &off));
        let tight = Limits::from_config(&json!({"paste_warn_lines": 2, "paste_warn_chars": 100}));
        assert!(needs_warning("a\nb", &tight));
    }

    #[test]
    fn the_dialog_says_what_the_app_says() {
        assert_eq!(title("a\nb\nc"), "Paste 3 lines? (5 characters)");
        assert_eq!(title(&"x".repeat(2048)), "Paste 2.0 KB?");
        assert_eq!(note("one"), "Check what is here before pasting.");
        let text: String = (1..=15).map(|i| format!("line {i}\n")).collect();
        let (shown, more) = shown(&text);
        assert_eq!(shown.len(), 12);
        assert_eq!(more, 3);
        assert_eq!(more_label(1), "… 1 more line");
    }

    #[test]
    fn a_preview_is_one_short_line() {
        assert_eq!(preview("git status\r\ngit log"), "git status ⏎ git log");
        let long = "x".repeat(60);
        assert_eq!(preview(&long), format!("{}…", "x".repeat(45)));
    }

    #[test]
    fn the_ring_keeps_three_newest_first() {
        let mut r = Vec::new();
        for t in ["a", "b", "c", "d"] {
            push_into(&mut r, t);
        }
        assert_eq!(r, ["d", "c", "b"]);
        push_into(&mut r, "b");
        assert_eq!(r, ["b", "d", "c"]);
        assert!(!push_into(&mut r, "b"));
        assert!(!push_into(&mut r, ""));
    }
}
