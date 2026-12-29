//! Which sessions come back at start-up, and in what order: the app's
//! rules (src/restore.ts, adoptable and inSavedOrder), ported with their
//! cases from tests/restore.mjs.
//!
//! The tab order is kept in the prototype's own file. The app keeps its
//! order in WebView storage, which nothing else can read; moving that
//! state somewhere both windows can see is part of the switch.

use serde_json::{json, Value};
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

pub fn save_state(path: &Path, order: &[u32], layouts: &[crate::layout::Node]) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, json!({ "order": order, "layouts": layouts }).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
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
