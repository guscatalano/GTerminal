//! The pane layout tree: the app's layout.ts, ported with its tests
//! (tests/layout.mjs). A binary tree, the tmux/i3 model; every function
//! takes a tree and returns a new one. Plus what the window needs that the
//! app gets from the DOM: each pane's rectangle, and the neighbour in a
//! direction, picked by geometry as the app's neighbourOf does.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    /// Side by side.
    Row,
    /// One above the other.
    Col,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Node {
    Leaf { id: u32 },
    Split { dir: Dir, ratio: f32, a: Box<Node>, b: Box<Node> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// The four edges are for dragging a pane by its grip, not here yet.
#[allow(dead_code)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Swap,
}

pub fn leaf(id: u32) -> Node {
    Node::Leaf { id }
}

pub fn split(dir: Dir, a: Node, b: Node, ratio: f32) -> Node {
    Node::Split { dir, ratio, a: Box::new(a), b: Box::new(b) }
}

pub fn leaves(n: &Node) -> Vec<u32> {
    match n {
        Node::Leaf { id } => vec![*id],
        Node::Split { a, b, .. } => [leaves(a), leaves(b)].concat(),
    }
}

pub fn replace_leaf(n: &Node, id: u32, repl: &Node) -> Node {
    match n {
        Node::Leaf { id: l } if *l == id => repl.clone(),
        Node::Leaf { .. } => n.clone(),
        Node::Split { dir, ratio, a, b } => split(*dir, replace_leaf(a, id, repl), replace_leaf(b, id, repl), *ratio),
    }
}

/// Remove a leaf and collapse the split that held it; None when it was
/// the whole tree. A split with one arm would be a divider against nothing.
pub fn drop_leaf(n: &Node, id: u32) -> Option<Node> {
    prune(n, &|l| l != id)
}

/// Drop every leaf `keep` refuses, collapsing as `drop_leaf` does: a
/// restored layout is checked against the sessions really there.
pub fn prune(n: &Node, keep: &dyn Fn(u32) -> bool) -> Option<Node> {
    match n {
        Node::Leaf { id } => keep(*id).then(|| n.clone()),
        Node::Split { dir, ratio, a, b } => match (prune(a, keep), prune(b, keep)) {
            (Some(a), Some(b)) => Some(split(*dir, a, b, *ratio)),
            (a, b) => a.or(b),
        },
    }
}

/// Split one leaf in two; `first` puts the new pane before the old one.
pub fn split_leaf(tree: &Node, target: u32, new_id: u32, dir: Dir, first: bool) -> Node {
    let (a, b) = if first { (new_id, target) } else { (target, new_id) };
    replace_leaf(tree, target, &split(dir, leaf(a), leaf(b), 0.5))
}

/// Every pane the same size along one direction.
pub fn even_chain(ids: &[u32], dir: Dir) -> Node {
    match ids {
        [one] => leaf(*one),
        _ => split(dir, leaf(ids[0]), even_chain(&ids[1..], dir), 1.0 / ids.len() as f32),
    }
}

/// Balanced, alternating direction: roughly square panes.
pub fn tiled(ids: &[u32], dir: Dir) -> Node {
    if ids.len() == 1 {
        return leaf(ids[0]);
    }
    let half = ids.len().div_ceil(2);
    let next = if dir == Dir::Row { Dir::Col } else { Dir::Row };
    split(dir, tiled(&ids[..half], next), tiled(&ids[half..], next), half as f32 / ids.len() as f32)
}

/// Move a pane next to another, or exchange the two. None when it cannot
/// be made, so nothing half-applied is drawn.
pub fn move_within(tree: &Node, src: u32, target: u32, side: Side) -> Option<Node> {
    let here = leaves(tree);
    if src == target || !here.contains(&src) || !here.contains(&target) {
        return None;
    }
    if side == Side::Swap {
        fn swap(n: &Node, s: u32, t: u32) -> Node {
            match n {
                Node::Leaf { id } => leaf(if *id == s { t } else if *id == t { s } else { *id }),
                Node::Split { dir, ratio, a, b } => split(*dir, swap(a, s, t), swap(b, s, t), *ratio),
            }
        }
        return Some(swap(tree, src, target));
    }
    let without = drop_leaf(tree, src)?;
    let dir = if matches!(side, Side::Left | Side::Right) { Dir::Row } else { Dir::Col };
    let first = matches!(side, Side::Left | Side::Top);
    let (a, b) = if first { (src, target) } else { (target, src) };
    Some(replace_leaf(&without, target, &split(dir, leaf(a), leaf(b), 0.5)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Which part of a pane a point is over: the middle swaps, the outer
/// bands put it on that side. Fractions, so tall and wide panes agree.
#[allow(dead_code)]
pub fn drop_side_at(r: Rect, x: f32, y: f32) -> Side {
    let fx = (x - r.left) / r.width;
    let fy = (y - r.top) / r.height;
    if fx > 0.3 && fx < 0.7 && fy > 0.3 && fy < 0.7 {
        return Side::Swap;
    }
    let mut d = [(Side::Left, fx), (Side::Right, 1.0 - fx), (Side::Top, fy), (Side::Bottom, 1.0 - fy)];
    d.sort_by(|a, b| a.1.total_cmp(&b.1));
    d[0].0
}

/// Every pane's rectangle within `r`.
pub fn rects(n: &Node, r: Rect) -> Vec<(u32, Rect)> {
    match n {
        Node::Leaf { id } => vec![(*id, r)],
        Node::Split { dir, ratio, a, b } => {
            let (ra, rb) = match dir {
                Dir::Row => {
                    let w = r.width * ratio;
                    (Rect { width: w, ..r }, Rect { left: r.left + w, width: r.width - w, ..r })
                }
                Dir::Col => {
                    let h = r.height * ratio;
                    (Rect { height: h, ..r }, Rect { top: r.top + h, height: r.height - h, ..r })
                }
            };
            [rects(a, ra), rects(b, rb)].concat()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Towards {
    Left,
    Right,
    Up,
    Down,
}

/// The pane next to `from` in a direction, by how the layout looks: the
/// nearest on that side, counting how far off-centre it is. As the app's
/// neighbourOf.
pub fn neighbour(n: &Node, from: u32, towards: Towards) -> Option<u32> {
    let all = rects(n, Rect { left: 0.0, top: 0.0, width: 1000.0, height: 1000.0 });
    let here = all.iter().find(|(id, _)| *id == from)?.1;
    let mut best: Option<(u32, f32)> = None;
    for (id, r) in &all {
        if *id == from {
            continue;
        }
        let along = match towards {
            Towards::Left => here.left - (r.left + r.width),
            Towards::Right => r.left - (here.left + here.width),
            Towards::Up => here.top - (r.top + r.height),
            Towards::Down => r.top - (here.top + here.height),
        };
        if along < -1.0 {
            continue;
        }
        let across = match towards {
            Towards::Left | Towards::Right => ((r.top + r.height / 2.0) - (here.top + here.height / 2.0)).abs(),
            _ => ((r.left + r.width / 2.0) - (here.left + here.width / 2.0)).abs(),
        };
        let score = along + across;
        if best.is_none_or(|(_, s)| score < s) {
            best = Some((*id, score));
        }
    }
    best.map(|(id, _)| id)
}

/// Panes in reading order - top to bottom, left to right - which the
/// number overlay and the presets both use, as the app's panesInOrder.
pub fn in_reading_order(n: &Node) -> Vec<u32> {
    let mut all = rects(n, Rect { left: 0.0, top: 0.0, width: 1000.0, height: 1000.0 });
    all.sort_by(|(_, a), (_, b)| a.top.total_cmp(&b.top).then(a.left.total_cmp(&b.left)));
    all.into_iter().map(|(id, _)| id).collect()
}

/// The Arrange bar's layouts, as the app's applyPreset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    EvenCols,
    EvenRows,
    MainStack,
    Quad,
}

pub const PRESETS: [(Preset, &str, &str); 4] = [
    (Preset::EvenCols, "▯▯", "Even columns"),
    (Preset::EvenRows, "▤", "Even rows"),
    (Preset::MainStack, "▙", "Main + stack"),
    (Preset::Quad, "▦", "Tiled"),
];

pub fn preset(kind: Preset, ids: &[u32]) -> Option<Node> {
    if ids.len() < 2 {
        return None;
    }
    Some(match kind {
        Preset::EvenCols => even_chain(ids, Dir::Row),
        Preset::EvenRows => even_chain(ids, Dir::Col),
        Preset::MainStack => split(Dir::Row, leaf(ids[0]), even_chain(&ids[1..], Dir::Col), 0.6),
        Preset::Quad => tiled(ids, Dir::Row),
    })
}

/// A split, found by the path to it: false for a, true for b at each step.
pub fn set_ratio(n: &Node, path: &[bool], to: f32) -> Node {
    match (n, path.split_first()) {
        (Node::Split { dir, a, b, .. }, None) => split(*dir, (**a).clone(), (**b).clone(), to.clamp(0.1, 0.9)),
        (Node::Split { dir, ratio, a, b }, Some((&right, rest))) => {
            if right {
                split(*dir, (**a).clone(), set_ratio(b, rest, to), *ratio)
            } else {
                split(*dir, set_ratio(a, rest, to), (**b).clone(), *ratio)
            }
        }
        _ => n.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> Node {
        split(Dir::Row, leaf(1), split(Dir::Col, leaf(2), leaf(3), 0.5), 0.5)
    }
    fn ratio(n: &Node) -> f32 {
        match n {
            Node::Split { ratio, .. } => *ratio,
            _ => panic!("a leaf"),
        }
    }
    fn dir(n: &Node) -> Dir {
        match n {
            Node::Split { dir, .. } => *dir,
            _ => panic!("a leaf"),
        }
    }
    fn b(n: &Node) -> &Node {
        match n {
            Node::Split { b, .. } => b,
            _ => panic!("a leaf"),
        }
    }
    fn a(n: &Node) -> &Node {
        match n {
            Node::Split { a, .. } => a,
            _ => panic!("a leaf"),
        }
    }

    #[test]
    fn leaves_and_replacing() {
        assert_eq!(leaves(&leaf(7)), [7]);
        assert_eq!(leaves(&three()), [1, 2, 3], "visual order");
        assert_eq!(leaves(&replace_leaf(&three(), 2, &leaf(9))), [1, 9, 3]);
        assert_eq!(leaves(&replace_leaf(&three(), 42, &leaf(9))), [1, 2, 3]);
        assert_eq!(replace_leaf(&leaf(1), 1, &leaf(2)), leaf(2));
    }

    #[test]
    fn dropping_collapses() {
        assert_eq!(drop_leaf(&three(), 3), Some(split(Dir::Row, leaf(1), leaf(2), 0.5)));
        assert_eq!(drop_leaf(&three(), 2), Some(split(Dir::Row, leaf(1), leaf(3), 0.5)));
        assert_eq!(leaves(&drop_leaf(&three(), 1).unwrap()), [2, 3]);
        assert_eq!(drop_leaf(&leaf(1), 1), None);
        assert_eq!(drop_leaf(&three(), 99), Some(three()));
    }

    #[test]
    fn pruning() {
        assert_eq!(prune(&three(), &|_| true), Some(three()));
        assert_eq!(prune(&three(), &|id| id != 2), Some(split(Dir::Row, leaf(1), leaf(3), 0.5)));
        assert_eq!(prune(&three(), &|_| false), None);
        assert_eq!(prune(&three(), &|id| id == 2), Some(leaf(2)));
    }

    #[test]
    fn splitting() {
        assert_eq!(leaves(&split_leaf(&leaf(1), 1, 2, Dir::Row, false)), [1, 2]);
        assert_eq!(leaves(&split_leaf(&leaf(1), 1, 2, Dir::Row, true)), [2, 1]);
        assert_eq!(ratio(&split_leaf(&leaf(1), 1, 2, Dir::Row, false)), 0.5);
        assert_eq!(leaves(&split_leaf(&three(), 3, 4, Dir::Col, false)), [1, 2, 3, 4]);
    }

    #[test]
    fn presets() {
        assert_eq!(even_chain(&[1], Dir::Row), leaf(1));
        assert_eq!(ratio(&even_chain(&[1, 2], Dir::Row)), 0.5);
        let t = even_chain(&[1, 2, 3], Dir::Row);
        assert_eq!((ratio(&t), ratio(b(&t)), leaves(&t)), (1.0 / 3.0, 0.5, vec![1, 2, 3]));
        let t = even_chain(&[1, 2, 3, 4], Dir::Col);
        assert_eq!((ratio(&t), dir(b(&t))), (0.25, Dir::Col));
        let t = tiled(&[1, 2, 3, 4], Dir::Row);
        assert_eq!(leaves(&t), [1, 2, 3, 4]);
        assert_eq!([dir(&t), dir(a(&t)), dir(b(&t))], [Dir::Row, Dir::Col, Dir::Col]);
        assert_eq!(ratio(&t), 0.5);
        assert_eq!(leaves(&tiled(&[1, 2, 3], Dir::Row)), [1, 2, 3]);
        assert_eq!(tiled(&[5], Dir::Row), leaf(5));
    }

    #[test]
    fn moving() {
        assert_eq!(move_within(&three(), 2, 2, Side::Left), None);
        let t = move_within(&three(), 1, 3, Side::Swap).unwrap();
        assert_eq!((leaves(&t), dir(&t), dir(b(&t))), (vec![3, 2, 1], Dir::Row, Dir::Col));
        let t = move_within(&three(), 3, 1, Side::Right).unwrap();
        assert_eq!((leaves(&t), b(&t)), (vec![1, 3, 2], &leaf(2)));
        assert_eq!(leaves(&move_within(&three(), 3, 1, Side::Left).unwrap()), [3, 1, 2]);
        let t = move_within(&three(), 1, 2, Side::Bottom).unwrap();
        assert_eq!(leaves(&t), [2, 1, 3]);
        assert_eq!(dir(a(&t)), Dir::Col);
        let two = split(Dir::Row, leaf(1), leaf(2), 0.5);
        assert_eq!(move_within(&two, 1, 5, Side::Left), None, "a target not there");
        assert_eq!(move_within(&two, 9, 2, Side::Left), None, "a source not there");
        assert_eq!(move_within(&two, 1, 9, Side::Swap), None);
    }

    #[test]
    fn drop_sides() {
        let r = Rect { left: 0.0, top: 0.0, width: 100.0, height: 100.0 };
        assert_eq!(drop_side_at(r, 50.0, 50.0), Side::Swap);
        assert_eq!(drop_side_at(r, 5.0, 50.0), Side::Left);
        assert_eq!(drop_side_at(r, 95.0, 50.0), Side::Right);
        assert_eq!(drop_side_at(r, 50.0, 5.0), Side::Top);
        assert_eq!(drop_side_at(r, 50.0, 95.0), Side::Bottom);
        assert_eq!(drop_side_at(r, 10.0, 40.0), Side::Left);
        assert_eq!(drop_side_at(r, 40.0, 10.0), Side::Top);
        assert_eq!(drop_side_at(r, 50.0, 29.0), Side::Top);
        let wide = Rect { width: 1000.0, ..r };
        assert_eq!(drop_side_at(wide, 500.0, 50.0), Side::Swap);
        assert_eq!(drop_side_at(wide, 50.0, 50.0), Side::Left);
        let off = Rect { left: 500.0, top: 300.0, ..r };
        assert_eq!(drop_side_at(off, 550.0, 350.0), Side::Swap);
        assert_eq!(drop_side_at(off, 505.0, 350.0), Side::Left);
    }

    #[test]
    fn neighbours_by_how_it_looks() {
        // 1 on the left; 2 over 3 on the right.
        let t = three();
        assert_eq!(neighbour(&t, 1, Towards::Right), Some(2), "the upper one is as near as the lower: first wins");
        assert_eq!(neighbour(&t, 3, Towards::Left), Some(1));
        assert_eq!(neighbour(&t, 2, Towards::Down), Some(3));
        assert_eq!(neighbour(&t, 3, Towards::Up), Some(2));
        assert_eq!(neighbour(&t, 1, Towards::Left), None, "nothing there");
        assert_eq!(neighbour(&t, 2, Towards::Up), None);
    }

    #[test]
    fn reading_order_and_presets() {
        // 1 left; 2 over 3 right: reading order is 1, 2, then 3.
        assert_eq!(in_reading_order(&three()), [1, 2, 3]);
        // 3 above, 1 and 2 below.
        let t = split(Dir::Col, leaf(3), split(Dir::Row, leaf(1), leaf(2), 0.5), 0.5);
        assert_eq!(in_reading_order(&t), [3, 1, 2]);
        let m = preset(Preset::MainStack, &[1, 2, 3]).unwrap();
        assert_eq!((ratio(&m), dir(&m), leaves(&m)), (0.6, Dir::Row, vec![1, 2, 3]));
        assert_eq!(dir(b(&m)), Dir::Col);
        assert_eq!(preset(Preset::EvenRows, &[1, 2]).map(|n| dir(&n)), Some(Dir::Col));
        assert_eq!(preset(Preset::Quad, &[1, 2, 3, 4]), Some(tiled(&[1, 2, 3, 4], Dir::Row)));
        assert_eq!(preset(Preset::EvenCols, &[1]), None, "one pane has nothing to arrange");
    }

    #[test]
    fn resizing_a_split() {
        let t = set_ratio(&three(), &[true], 0.7);
        assert_eq!((ratio(&t), ratio(b(&t))), (0.5, 0.7));
        assert_eq!(ratio(&set_ratio(&three(), &[], 0.99)), 0.9, "never so far a pane vanishes");
    }

    #[test]
    fn saved_as_the_app_writes_it() {
        let json = serde_json::to_string(&split(Dir::Row, leaf(1), leaf(2), 0.5)).unwrap();
        assert_eq!(json, r#"{"kind":"split","dir":"row","ratio":0.5,"a":{"kind":"leaf","id":1},"b":{"kind":"leaf","id":2}}"#);
        assert_eq!(serde_json::from_str::<Node>(&json).unwrap(), split(Dir::Row, leaf(1), leaf(2), 0.5));
    }
}
