//! The shortcut list, read from the app's own src/shortcuts.ts so the two
//! cannot drift: the overlay (Ctrl+Shift+/, F1) shows that table, and a
//! test fails when it gains a row the prototype neither binds nor lists as
//! still to come.

use regex::Regex;
use std::sync::OnceLock;

const SOURCE: &str = include_str!("../../../src/shortcuts.ts");

pub struct Shortcut {
    pub keys: String,
    pub what: String,
    pub only: Option<String>,
}

pub struct Group {
    pub title: String,
    pub items: Vec<Shortcut>,
}

/// The table, parsed once. Items are the brace-delimited objects with a
/// `keys:`, none of which nests another; a group is the `title:` before them.
pub fn groups() -> &'static [Group] {
    static GROUPS: OnceLock<Vec<Group>> = OnceLock::new();
    GROUPS.get_or_init(|| parse(SOURCE))
}

fn field(item: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"{name}:\s*"((?:[^"\\]|\\.)*)""#)).unwrap();
    re.captures(item).map(|c| c[1].replace("\\\"", "\""))
}

fn parse(src: &str) -> Vec<Group> {
    let start = src.find("SHORTCUTS").unwrap_or(0);
    let src = &src[start..];
    let titles: Vec<(usize, String)> = Regex::new(r#"title:\s*"([^"]*)""#).unwrap().captures_iter(src).map(|c| (c.get(0).unwrap().start(), c[1].to_string())).collect();
    let mut out: Vec<Group> = titles.iter().map(|(_, t)| Group { title: t.clone(), items: Vec::new() }).collect();
    for m in Regex::new(r"\{[^{}]*keys:[^{}]*\}").unwrap().find_iter(src) {
        let Some(g) = titles.iter().rposition(|(at, _)| *at < m.start()) else { continue };
        let item = m.as_str();
        if let (Some(keys), Some(what)) = (field(item, "keys"), field(item, "what")) {
            out[g].items.push(Shortcut { keys, what, only: field(item, "only") });
        }
    }
    out
}

/// What the prototype binds, by the table's own spelling of the keys.
#[cfg_attr(not(test), allow(dead_code))]
pub const BOUND: &[&str] = &[
    "Ctrl+Shift+T",
    "Ctrl+Tab",
    "Ctrl+Shift+Tab",
    "Ctrl+1 … Ctrl+8",
    "Ctrl+9",
    "Ctrl+Shift+W",
    "Ctrl+Shift+D",
    "Alt+← ↑ → ↓",
    "Alt+1 … Alt+9",
    "Ctrl+Shift+Alt+← ↑ → ↓",
    "Ctrl+Shift+A",
    "Ctrl+Shift+C",
    "Ctrl+Shift+E",
    "Ctrl+Shift+V",
    "Ctrl+V",
    "Ctrl+F",
    "Ctrl+Shift+↑ / ↓",
    "F11",
    "Ctrl+Shift+N",
    "Ctrl+Shift+/",
];

/// Rows the prototype does not bind yet, and why.
pub const PENDING: &[(&str, &str)] = &[
    ("Ctrl+Shift+H", "parked tabs come with the restore menu"),
    ("Ctrl+Shift+Z", "the restore menu"),
    ("Ctrl+Shift+B", "the sidebar is Phase 2"),
    ("Ctrl+Shift+S", "the status bar is Phase 2"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_table_is_read_whole() {
        let g = groups();
        let titles: Vec<&str> = g.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Tabs", "Panes", "Text", "Window"]);
        let all: Vec<&Shortcut> = g.iter().flat_map(|g| &g.items).collect();
        assert!(all.len() >= 24, "{} rows", all.len());
        let v = all.iter().find(|s| s.keys == "Ctrl+V").unwrap();
        assert_eq!(v.what, "Paste");
        assert!(v.only.as_deref().unwrap().contains("full-screen"));
        assert!(all.iter().find(|s| s.keys == "Ctrl+Shift+T").unwrap().only.is_none());
    }

    #[test]
    fn every_row_is_bound_or_said_to_be_pending() {
        let rows: Vec<&str> = groups().iter().flat_map(|g| &g.items).map(|s| s.keys.as_str()).collect();
        for r in &rows {
            assert!(BOUND.contains(r) || PENDING.iter().any(|(k, _)| k == r), "the app's {r} is neither bound nor pending here");
        }
        for k in BOUND.iter().chain(PENDING.iter().map(|(k, _)| k)) {
            assert!(rows.contains(k), "{k} is not a row of the app's table any more");
        }
        for (k, _) in PENDING {
            assert!(!BOUND.contains(k), "{k} is both bound and pending");
        }
    }
}
