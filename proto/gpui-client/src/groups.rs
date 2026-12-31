//! Tab groups, as the app's (Chrome-style: coloured, collapsible).
//!
//! A group is a name, a colour and whether it is folded; `assign` says
//! which group a session is in. A group nobody is in is dropped, so
//! "Ungroup" and taking the last tab out both delete it, and its tabs stay
//! open. Kept in proto-groups.json, as the app keeps "gterm-groups".

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// The app's GROUP_COLORS, in its order.
pub const COLORS: [u32; 6] = [0x61afef, 0x98c379, 0xe5c07b, 0xe06c75, 0xc678dd, 0x56b6c2];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub color: u32,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Groups {
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Session id to group id.
    #[serde(default)]
    pub assign: BTreeMap<u32, String>,
}

impl Groups {
    pub fn by_id(&self, gid: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == gid)
    }

    /// The group a session is in.
    pub fn of(&self, id: u32) -> Option<&Group> {
        self.assign.get(&id).and_then(|g| self.by_id(g))
    }

    /// A new, empty group: "Group N", the next colour round, as the app's
    /// createGroup. Its id is new even when an older one was deleted.
    pub fn create(&mut self) -> String {
        let n = self.groups.len();
        let mut k = n + 1;
        while self.groups.iter().any(|g| g.id == format!("g{k}")) {
            k += 1;
        }
        let id = format!("g{k}");
        self.groups.push(Group { id: id.clone(), name: format!("Group {}", n + 1), color: COLORS[n % COLORS.len()], collapsed: false });
        id
    }

    pub fn assign(&mut self, id: u32, gid: &str) {
        self.assign.insert(id, gid.to_string());
        self.prune();
    }

    /// Out of its group; the group goes when it was the last one in it.
    pub fn remove(&mut self, id: u32) {
        self.assign.remove(&id);
        self.prune();
    }

    /// A group nobody is in is dropped, as the app's pruneGroups.
    pub fn prune(&mut self) {
        let used: Vec<&String> = self.assign.values().collect();
        self.groups.retain(|g| used.contains(&&g.id));
    }

    /// "Ungroup (delete group)": the group goes, its tabs stay open.
    pub fn ungroup(&mut self, gid: &str) {
        self.assign.retain(|_, g| g != gid);
        self.prune();
    }

    /// "Change color": the next one round.
    pub fn cycle_color(&mut self, gid: &str) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == gid) {
            let at = COLORS.iter().position(|c| *c == g.color).map(|i| i + 1).unwrap_or(0);
            g.color = COLORS[at % COLORS.len()];
        }
    }

    /// An empty name keeps the old one, as the app's rename.
    pub fn rename(&mut self, gid: &str, name: &str) {
        let name = name.trim();
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == gid).filter(|_| !name.is_empty()) {
            g.name = name.to_string();
        }
    }

    /// Folded or not, after the click.
    pub fn toggle(&mut self, gid: &str) -> bool {
        match self.groups.iter_mut().find(|g| g.id == gid) {
            Some(g) => {
                g.collapsed = !g.collapsed;
                g.collapsed
            }
            None => false,
        }
    }

    /// The tab bar's order, as the app's layoutTabbar: an ungrouped tab
    /// stays where it is, and a group's members sit together where its
    /// first member is.
    pub fn layout(&self, order: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(order.len());
        for &id in order {
            if out.contains(&id) {
                continue;
            }
            match self.of(id) {
                Some(g) => out.extend(order.iter().copied().filter(|m| self.assign.get(m) == Some(&g.id))),
                None => out.push(id),
            }
        }
        out
    }
}

pub fn load(path: &Path) -> Groups {
    let mut g: Groups = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    // An assignment to a group that is not there is no assignment.
    let known: Vec<String> = g.groups.iter().map(|x| x.id.clone()).collect();
    g.assign.retain(|_, gid| known.contains(gid));
    g.prune();
    g
}

pub fn save(path: &Path, g: &Groups) {
    if let Ok(s) = serde_json::to_string_pretty(g) {
        let _ = std::fs::write(path, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_names_and_colours_like_the_app() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(1, &a);
        let b = g.create();
        g.assign(2, &b);
        assert_eq!(g.by_id(&a).unwrap().name, "Group 1");
        assert_eq!(g.by_id(&b).unwrap().name, "Group 2");
        assert_eq!(g.by_id(&a).unwrap().color, COLORS[0]);
        assert_eq!(g.by_id(&b).unwrap().color, COLORS[1]);
        assert_ne!(a, b);
    }

    #[test]
    fn the_last_one_out_deletes_the_group() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(1, &a);
        g.assign(2, &a);
        g.remove(1);
        assert!(g.by_id(&a).is_some(), "one still in it");
        g.remove(2);
        assert!(g.by_id(&a).is_none(), "empty, so gone");
    }

    #[test]
    fn ungroup_keeps_the_tabs_and_drops_the_group() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(1, &a);
        g.assign(2, &a);
        let b = g.create();
        g.assign(3, &b);
        g.ungroup(&a);
        assert!(g.of(1).is_none() && g.of(2).is_none());
        assert_eq!(g.of(3).map(|x| x.id.clone()), Some(b));
        assert_eq!(g.groups.len(), 1);
    }

    #[test]
    fn colour_cycles_and_rename_ignores_blank() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(1, &a);
        for want in COLORS.iter().skip(1).chain(COLORS.iter().take(1)) {
            g.cycle_color(&a);
            assert_eq!(g.by_id(&a).unwrap().color, *want);
        }
        g.rename(&a, "  build  ");
        assert_eq!(g.by_id(&a).unwrap().name, "build");
        g.rename(&a, "   ");
        assert_eq!(g.by_id(&a).unwrap().name, "build");
    }

    #[test]
    fn layout_gathers_members_at_the_first() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(2, &a);
        g.assign(5, &a);
        assert_eq!(g.layout(&[1, 2, 3, 4, 5, 6]), vec![1, 2, 5, 3, 4, 6]);
        assert_eq!(g.layout(&[5, 1, 2]), vec![5, 2, 1], "the first member, wherever it is");
        assert_eq!(Groups::default().layout(&[3, 1, 2]), vec![3, 1, 2], "no groups, no change");
    }

    #[test]
    fn a_new_id_after_a_delete_is_new() {
        let mut g = Groups::default();
        let a = g.create();
        g.assign(1, &a);
        let b = g.create();
        g.assign(2, &b);
        g.ungroup(&a);
        let c = g.create();
        assert_ne!(c, b, "a deleted group's slot must not hand out a live id");
    }

    #[test]
    fn load_drops_assignments_to_missing_groups() {
        let dir = std::env::temp_dir().join(format!("gt-groups-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("g.json");
        std::fs::write(&p, r#"{"groups":[{"id":"g1","name":"x","color":6402031}],"assign":{"1":"g1","2":"gone"}}"#).unwrap();
        let g = load(&p);
        assert_eq!(g.assign.len(), 1);
        assert_eq!(g.of(1).unwrap().name, "x");
        assert!(!g.by_id("g1").unwrap().collapsed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
