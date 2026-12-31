//! Which sessions come back at start-up, and in what order: the app's
//! rules (src/restore.ts, adoptable and inSavedOrder), ported with their
//! cases from tests/restore.mjs.
//!
//! The tab order is kept in the prototype's own file. The app keeps its
//! order in WebView storage, which nothing else can read; moving that
//! state somewhere both windows can see is part of the switch.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Restorable {
    pub id: u32,
    pub created_ms: u64,
    /// Set while a killed session, or one whose shell quit, is in its grace
    /// window. Zero is no window.
    pub expires_ms: Option<u64>,
    /// Another window has it open.
    pub attached: bool,
}

impl Restorable {
    /// From an entry of the daemon's `list`.
    pub fn from_list(v: &Value) -> Option<Self> {
        Some(Self {
            id: v["id"].as_u64()? as u32,
            created_ms: v["created_ms"].as_u64().unwrap_or(0),
            expires_ms: v["expires_ms"].as_u64(),
            attached: v["attached"] == json!(true),
        })
    }
}

/// Sessions worth reopening as tabs. Not one in its grace window: either
/// it was closed (and attaching would cancel the close, bringing back every
/// tab just closed, every restart) or its shell quit on its own. Not a
/// parked one. And not one another window has open: the daemon lets the
/// newest attacher win, so taking it would empty the other window.
///
/// A session whose shell is gone - a reboot - does come back: attaching
/// starts a new shell in its folder with its old output above it.
pub fn adoptable(sessions: &[Restorable], hidden: &[u32]) -> Vec<Restorable> {
    sessions
        .iter()
        .filter(|s| !s.expires_ms.is_some_and(|e| e != 0) && !hidden.contains(&s.id) && !s.attached)
        .cloned()
        .collect()
}

/// The last tab order, with anything new at the end, oldest first.
pub fn in_saved_order(sessions: &[Restorable], saved: &[u32]) -> Vec<Restorable> {
    let rank = |id: u32| saved.iter().position(|&s| s == id).unwrap_or(usize::MAX);
    let mut out = sessions.to_vec();
    out.sort_by_key(|s| (rank(s.id), s.created_ms));
    out
}

/// Where the order is kept.
pub fn order_path(state_dir: &Path) -> PathBuf {
    state_dir.join("gpui-ui.json")
}

pub fn load_order(path: &Path) -> Vec<u32> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["order"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|i| i as u32)).collect()))
        .unwrap_or_default()
}

/// This window's tabs first, in its order, then the rest of the saved
/// order: another window's tabs are kept, as each rewrites only its own.
pub fn merged_order(saved: &[u32], window: &[u32]) -> Vec<u32> {
    let mut out: Vec<u32> = window.to_vec();
    out.extend(saved.iter().filter(|id| !window.contains(id)));
    out
}

/// The split tabs' layouts, as the app keeps them: one tree per tab.
pub fn load_layouts(path: &Path) -> Vec<crate::layout::Node> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| serde_json::from_value(v["layouts"].clone()).ok())
        .unwrap_or_default()
}

/// The saved layouts with this window's in place of any it had: a saved
/// tree sharing a pane with this window's is this window's to replace.
pub fn merged_layouts(saved: &[crate::layout::Node], window: &[crate::layout::Node]) -> Vec<crate::layout::Node> {
    let mine: Vec<u32> = window.iter().flat_map(crate::layout::leaves).collect();
    let mut out: Vec<_> = window.iter().filter(|n| crate::layout::leaves(n).len() > 1).cloned().collect();
    out.extend(saved.iter().filter(|n| !crate::layout::leaves(n).iter().any(|id| mine.contains(id))).cloned());
    out
}

/// The whole file: each writer changes its own keys and keeps the rest.
fn read_state(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn write_state(path: &Path, v: &Value) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn save_state(path: &Path, order: &[u32], layouts: &[crate::layout::Node]) {
    let mut v = read_state(path);
    v["order"] = json!(order);
    v["layouts"] = json!(layouts);
    write_state(path, &v);
}

/// Parked sessions (Ctrl+Shift+H): detached, shown as pills, and not
/// reopened as tabs at start-up, as the app's gterm-hidden.
pub fn load_parked(path: &Path) -> Vec<u32> {
    read_state(path)["parked"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|i| i as u32)).collect()).unwrap_or_default()
}

pub fn set_parked(path: &Path, ids: &[u32], parked: bool) {
    let mut now = load_parked(path);
    now.retain(|id| !ids.contains(id));
    if parked {
        now.extend(ids);
    }
    let mut v = read_state(path);
    v["parked"] = json!(now);
    write_state(path, &v);
}

/// What each session's shell last called it, for the restore menu and the
/// pills of sessions no window has open.
pub fn load_titles(path: &Path) -> HashMap<u32, String> {
    load_strings(path, "titles")
}

fn load_strings(path: &Path, key: &str) -> HashMap<u32, String> {
    read_state(path)[key].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?.to_string()))).collect()).unwrap_or_default()
}

/// A switch kept in the state file (the sidebar, as the app's
/// gterm-sidebar).
pub fn load_flag(path: &Path, key: &str) -> bool {
    read_state(path)[key].as_bool().unwrap_or(false)
}

pub fn set_flag(path: &Path, key: &str, on: bool) {
    let mut v = read_state(path);
    v[key] = json!(on);
    write_state(path, &v);
}

/// Names the user gave tabs (Rename tab), by the tab's session, as the
/// app's gterm-names. They win over any automatic title.
pub fn load_names(path: &Path) -> HashMap<u32, String> {
    load_strings(path, "names")
}

/// One name set, or cleared with an empty one.
pub fn set_name(path: &Path, id: u32, name: &str) {
    let mut all = load_names(path);
    if name.trim().is_empty() {
        all.remove(&id);
    } else {
        all.insert(id, name.trim().to_string());
    }
    let mut v = read_state(path);
    v["names"] = json!(all.iter().map(|(k, t)| (k.to_string(), json!(t))).collect::<serde_json::Map<_, _>>());
    write_state(path, &v);
}

/// These titles over the saved ones; only sessions the daemon still has
/// are kept, as ids are reused once it restarts.
pub fn save_titles(path: &Path, mine: &HashMap<u32, String>, live: Option<&[u32]>) {
    let mut all = load_titles(path);
    all.extend(mine.iter().map(|(k, v)| (*k, v.clone())));
    if let Some(live) = live {
        all.retain(|id, _| live.contains(id));
    }
    let mut v = read_state(path);
    v["titles"] = json!(all.iter().map(|(k, t)| (k.to_string(), json!(t))).collect::<serde_json::Map<_, _>>());
    write_state(path, &v);
}

/// A row of the restore menu (Ctrl+Shift+Z).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: u32,
    pub label: String,
}

/// Sessions no window has open, oldest first, each named by its title or
/// else its folder, with the app's countdown words (expirySuffix).
pub fn menu_entries(list: &[Value], titles: &HashMap<u32, String>, now_ms: u64) -> Vec<Entry> {
    let mut rows: Vec<(u64, Entry)> = list
        .iter()
        .filter(|v| v["attached"] != json!(true))
        .filter_map(|v| {
            let id = v["id"].as_u64()? as u32;
            let folder = v["cwd"].as_str().unwrap_or_default().trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or_default().to_string();
            let name = titles.get(&id).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| if folder.is_empty() { format!("session {id}") } else { folder });
            let alive = v["alive"] != json!(false);
            let label = format!("{name}{}", expiry_suffix(alive, v["expires_ms"].as_u64(), now_ms));
            Some((v["created_ms"].as_u64().unwrap_or(0), Entry { id, label }))
        })
        .collect();
    rows.sort_by_key(|(c, _)| *c);
    rows.into_iter().map(|(_, e)| e).collect()
}

/// Past a handful, restoring everything is a wait nobody asked for: ask
/// (the app's shouldAsk, restore_prompt and restore_prompt_at).
pub fn should_ask(count: usize, enabled: bool, threshold: usize) -> bool {
    enabled && count > threshold
}

/// A session's name before any title is known (the app's sessionLabel):
/// what runs in it beats where, then its folder, then its shell.
pub fn session_label(v: &Value) -> String {
    let shells = regex::Regex::new(r"(?i)^(pwsh|powershell|cmd|conhost)(\.exe)?$").unwrap();
    let running: Vec<&str> = v["running"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|n| !shells.is_match(n)).collect();
    if !running.is_empty() {
        return running.join(", ");
    }
    let leaf = v["cwd"].as_str().unwrap_or_default().trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or_default();
    if !leaf.is_empty() {
        return leaf.to_string();
    }
    match v["shell"].as_str().filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => format!("session {}", v["id"].as_u64().unwrap_or(0)),
    }
}

/// A row of the start-up prompt.
#[derive(Clone, Debug, PartialEq)]
pub struct PromptRow {
    pub id: u32,
    pub name: String,
    pub sub: String,
    /// The folder in full, for the tooltip, as the app's sub.title.
    pub cwd: String,
}

/// The prompt's rows, as the app's chooseRestore writes them: repeats of
/// one name numbered (idle shells in one folder really are alike), and
/// under each its age, shell, folder, what runs, and whether it ended.
pub fn prompt_rows(list: &[Value], now_ms: u64) -> Vec<PromptRow> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    list.iter()
        .filter_map(|v| {
            let id = v["id"].as_u64()? as u32;
            let base = session_label(v);
            let n = seen.entry(base.clone()).and_modify(|n| *n += 1).or_insert(1);
            let name = if *n > 1 { format!("{base} ({n})") } else { base };
            let mins = (now_ms.saturating_sub(v["created_ms"].as_u64().unwrap_or(now_ms)) as f64 / 60_000.0).round() as u64;
            let age = if mins < 1 { "just now".to_string() } else if mins < 60 { format!("{mins}m ago") } else { format!("{}h ago", (mins as f64 / 60.0).round() as u64) };
            let running: Vec<&str> = v["running"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let running = if running.is_empty() { String::new() } else { format!(" — {}", running.join(", ")) };
            let gone = if v["alive"] == json!(false) { " · ended, reopens as a new shell" } else { "" };
            let shell = v["shell"].as_str().filter(|s| !s.is_empty()).unwrap_or("shell");
            let sub = format!("{age} · {shell} · {}{running}{gone}", v["cwd"].as_str().unwrap_or_default());
            Some(PromptRow { id, name, sub, cwd: v["cwd"].as_str().unwrap_or_default().to_string() })
        })
        .collect()
}

/// The app's expirySuffix: a countdown on a live shell is a close waiting
/// to be undone; on one that has ended it is how long its output is kept.
pub fn expiry_suffix(alive: bool, expires_ms: Option<u64>, now_ms: u64) -> String {
    match expires_ms.filter(|e| *e != 0) {
        None if alive => String::new(),
        None => " · ended".into(),
        Some(e) => {
            let mins = (e.saturating_sub(now_ms)).div_ceil(60_000).max(1);
            if alive { format!(" · closes in {mins}m") } else { format!(" · ended · kept {mins}m") }
        }
    }
}

/// The tabs to open for these sessions, in their order: a session that was
/// in a split tab brings that tab back, with only the panes still here.
pub fn group(ids: &[u32], layouts: &[crate::layout::Node]) -> Vec<crate::layout::Node> {
    let mut placed: Vec<u32> = Vec::new();
    let mut tabs = Vec::new();
    for &id in ids {
        if placed.contains(&id) {
            continue;
        }
        let tree = layouts
            .iter()
            .find(|n| crate::layout::leaves(n).contains(&id))
            .and_then(|n| crate::layout::prune(n, &|l| ids.contains(&l) && !placed.contains(&l)))
            .unwrap_or_else(|| crate::layout::leaf(id));
        placed.extend(crate::layout::leaves(&tree));
        tabs.push(tree);
    }
    tabs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: u32) -> Restorable {
        Restorable { id, created_ms: id as u64 * 1000, expires_ms: None, attached: false }
    }
    fn ids(v: &[Restorable]) -> Vec<u32> {
        v.iter().map(|s| s.id).collect()
    }

    #[test]
    fn adoptable_follows_the_app() {
        assert_eq!(ids(&adoptable(&[s(1)], &[])), [1], "an ordinary session is adopted");
        assert_eq!(ids(&adoptable(&[s(1), Restorable { expires_ms: Some(9), ..s(2) }], &[])), [1], "a closing one is not");
        assert_eq!(ids(&adoptable(&[s(1), s(2)], &[2])), [1], "a hidden session stays parked");
        assert_eq!(ids(&adoptable(&[s(1), Restorable { attached: true, ..s(2) }], &[])), [1], "another window's is not taken");
        assert_eq!(ids(&adoptable(&[s(1)], &[1])), Vec::<u32>::new(), "everything excluded is empty");
        assert_eq!(ids(&adoptable(&[], &[])), Vec::<u32>::new());
        assert_eq!(ids(&adoptable(&[Restorable { expires_ms: Some(0), ..s(1) }], &[])), [1], "a zero expiry is no grace window");
    }

    #[test]
    fn a_session_lost_to_a_reboot_comes_back() {
        // What `list` says about one: no shell, no countdown.
        let v = json!({"id": 4, "alive": false, "created_ms": 5});
        let r = Restorable::from_list(&v).unwrap();
        assert_eq!(ids(&adoptable(&[r], &[])), [4]);
    }

    #[test]
    fn order_follows_the_app() {
        assert_eq!(ids(&in_saved_order(&[s(1), s(2), s(3)], &[3, 1, 2])), [3, 1, 2], "the saved order wins");
        assert_eq!(ids(&in_saved_order(&[s(1), s(2), s(9)], &[2, 1])), [2, 1, 9], "unknown sessions go last");
        assert_eq!(ids(&in_saved_order(&[s(3), s(1), s(2)], &[])), [1, 2, 3], "no saved order falls back to age");
        assert_eq!(ids(&in_saved_order(&[s(1), s(2)], &[7, 2])), [2, 1], "a saved id that is gone is skipped");
    }

    #[test]
    fn each_window_rewrites_only_its_own_tabs() {
        assert_eq!(merged_order(&[1, 2, 3, 4], &[4, 1]), [4, 1, 2, 3]);
        assert_eq!(merged_order(&[], &[5]), [5]);
        assert_eq!(merged_order(&[1, 2], &[]), [1, 2]);
    }

    #[test]
    fn split_tabs_come_back_split_with_what_is_left() {
        use crate::layout::{leaf, leaves, split, Dir};
        let saved = vec![split(Dir::Row, leaf(2), split(Dir::Col, leaf(3), leaf(4), 0.5), 0.6)];
        let tabs = group(&[1, 3, 2, 4], &saved);
        assert_eq!(tabs.len(), 2, "1 alone, and the split tab");
        assert_eq!(tabs[0], leaf(1));
        assert_eq!(leaves(&tabs[1]), [2, 3, 4], "in the tree's order, where its first pane came");
        let gone = group(&[1, 2, 4], &saved);
        assert_eq!(gone[1], split(Dir::Row, leaf(2), leaf(4), 0.6), "a pane that is gone collapses its split");
        assert_eq!(group(&[5], &saved), [leaf(5)]);
    }

    #[test]
    fn each_window_replaces_only_its_own_layouts() {
        use crate::layout::{leaf, split, Dir};
        let other = split(Dir::Row, leaf(8), leaf(9), 0.5);
        let old_mine = split(Dir::Row, leaf(1), leaf(2), 0.5);
        let new_mine = split(Dir::Col, leaf(1), leaf(2), 0.5);
        let out = merged_layouts(&[other.clone(), old_mine], &[new_mine.clone(), leaf(3)]);
        assert_eq!(out, [new_mine, other], "a lone pane is not a layout");
    }

    #[test]
    fn the_prompt_follows_the_app() {
        assert!(!should_ask(3, true, 3), "three is not past three");
        assert!(should_ask(4, true, 3));
        assert!(!should_ask(9, false, 3), "off is off");
        let now = 10 * 3_600_000;
        let list = vec![
            json!({"id": 1, "created_ms": now, "cwd": "C:\\repo\\app", "shell": "pwsh", "running": ["pwsh"], "alive": true}),
            json!({"id": 2, "created_ms": now - 5 * 60_000, "cwd": "C:\\repo\\app", "shell": "pwsh", "alive": true}),
            json!({"id": 3, "created_ms": now - 3 * 3_600_000, "cwd": "C:\\x", "shell": "cmd", "running": ["cmd", "npm"], "alive": false}),
            json!({"id": 4, "created_ms": now, "cwd": "", "shell": ""}),
        ];
        let rows = prompt_rows(&list, now);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["app", "app (2)", "npm", "session 4"], "repeats numbered, a program beats its folder");
        assert_eq!(rows[0].sub, "just now · pwsh · C:\\repo\\app — pwsh");
        assert_eq!(rows[1].sub, "5m ago · pwsh · C:\\repo\\app");
        assert_eq!(rows[2].sub, "3h ago · cmd · C:\\x — cmd, npm · ended, reopens as a new shell");
    }

    #[test]
    fn countdown_words_follow_the_app() {
        assert_eq!(expiry_suffix(true, None, 0), "");
        assert_eq!(expiry_suffix(true, Some(0), 0), "", "zero is no window");
        assert_eq!(expiry_suffix(false, None, 0), " · ended");
        assert_eq!(expiry_suffix(true, Some(90_000), 0), " · closes in 2m", "a part minute counts");
        assert_eq!(expiry_suffix(false, Some(60_000), 0), " · ended · kept 1m");
        assert_eq!(expiry_suffix(true, Some(5), 10), " · closes in 1m", "never less than a minute");
    }

    #[test]
    fn the_menu_lists_what_no_window_has() {
        let list = vec![
            json!({"id": 3, "created_ms": 30, "attached": false, "alive": true, "cwd": "C:\\work\\proj\\"}),
            json!({"id": 1, "created_ms": 10, "attached": true, "alive": true, "cwd": "C:\\x"}),
            json!({"id": 2, "created_ms": 20, "attached": false, "alive": true, "expires_ms": 120_000, "cwd": ""}),
        ];
        let titles = HashMap::from([(2, "build".to_string())]);
        let rows = menu_entries(&list, &titles, 0);
        assert_eq!(rows, [Entry { id: 2, label: "build · closes in 2m".into() }, Entry { id: 3, label: "proj".into() }]);
    }

    #[test]
    fn each_key_of_the_file_keeps_the_others() {
        let dir = std::env::temp_dir().join(format!("gtproto-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = order_path(&dir);
        save_state(&p, &[1, 2], &[]);
        set_parked(&p, &[5, 6], true);
        save_titles(&p, &HashMap::from([(1, "a".to_string()), (9, "gone".to_string())]), Some(&[1, 2, 5]));
        save_state(&p, &[2, 1], &[]);
        set_parked(&p, &[5], false);
        assert_eq!(load_order(&p), [2, 1]);
        assert_eq!(load_parked(&p), [6]);
        assert_eq!(load_titles(&p), HashMap::from([(1, "a".to_string())]), "a session the daemon no longer has drops out");
        set_name(&p, 2, "  build  ");
        set_name(&p, 6, "x");
        set_name(&p, 6, " ");
        assert_eq!(load_names(&p), HashMap::from([(2, "build".to_string())]), "trimmed, and an empty name clears it");
        assert_eq!(load_order(&p), [2, 1], "and nothing else moved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_order_file_round_trips_and_a_bad_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("gtproto-order-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = order_path(&dir);
        save_state(&p, &[3, 1, 2], &[]);
        assert_eq!(load_order(&p), [3, 1, 2]);
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(load_order(&p), Vec::<u32>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
