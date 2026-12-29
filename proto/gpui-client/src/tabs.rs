//! Moving a tab, as the app's moveTab does: next to the tab it is dropped
//! on - before it over that tab's left half, after it over the right - or
//! to the end when dropped on the strip past the last tab.

/// Where a dragged tab would go: next to `target`, or the end when None.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub target: Option<usize>,
    pub before: bool,
}

/// Move `from` to `spot`. Returns the moved tab's new index.
pub fn reorder<T>(tabs: &mut Vec<T>, from: usize, spot: Spot) -> usize {
    if from >= tabs.len() {
        return from;
    }
    let item = tabs.remove(from);
    let at = match spot.target {
        None => tabs.len(),
        Some(t) if t == from => from,
        Some(t) => {
            // The target's index once the dragged tab is out of the way.
            let t = if t > from { t - 1 } else { t };
            (t + usize::from(!spot.before)).min(tabs.len())
        }
    };
    tabs.insert(at, item);
    at
}

/// The spot for a pointer at `x` over a tab spanning `left..right`.
pub fn spot_over(index: usize, x: f32, left: f32, right: f32) -> Spot {
    Spot { target: Some(index), before: x < (left + right) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(from: usize, target: Option<usize>, before: bool) -> (Vec<char>, usize) {
        let mut v = vec!['a', 'b', 'c', 'd'];
        let at = reorder(&mut v, from, Spot { target, before });
        (v, at)
    }

    #[test]
    fn right_and_left() {
        assert_eq!(moved(0, Some(2), false), (vec!['b', 'c', 'a', 'd'], 2), "a after c");
        assert_eq!(moved(0, Some(2), true), (vec!['b', 'a', 'c', 'd'], 1), "a before c");
        assert_eq!(moved(3, Some(1), true), (vec!['a', 'd', 'b', 'c'], 1), "d before b");
        assert_eq!(moved(3, Some(1), false), (vec!['a', 'b', 'd', 'c'], 2), "d after b");
    }

    #[test]
    fn the_ends() {
        assert_eq!(moved(1, None, false), (vec!['a', 'c', 'd', 'b'], 3), "dropped past the last tab");
        assert_eq!(moved(1, Some(0), true), (vec!['b', 'a', 'c', 'd'], 0), "before the first");
        assert_eq!(moved(1, Some(3), false), (vec!['a', 'c', 'd', 'b'], 3), "after the last");
    }

    #[test]
    fn onto_itself_or_a_neighbours_near_side_is_no_move() {
        assert_eq!(moved(1, Some(1), true).0, vec!['a', 'b', 'c', 'd']);
        assert_eq!(moved(1, Some(1), false).0, vec!['a', 'b', 'c', 'd']);
        assert_eq!(moved(1, Some(2), true).0, vec!['a', 'b', 'c', 'd'], "before the next one is where it is");
        assert_eq!(moved(1, Some(0), false).0, vec!['a', 'b', 'c', 'd'], "after the previous one too");
    }

    #[test]
    fn nothing_breaks_on_a_stale_index() {
        let mut v = vec![1, 2];
        assert_eq!(reorder(&mut v, 5, Spot { target: Some(0), before: true }), 5);
        assert_eq!(v, [1, 2]);
    }

    #[test]
    fn halves() {
        assert!(spot_over(2, 10.0, 0.0, 100.0).before);
        assert!(!spot_over(2, 60.0, 0.0, 100.0).before);
    }
}
