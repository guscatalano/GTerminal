//! Box-drawing and block characters drawn as shapes, not glyphs, as the
//! app's xterm.js draws them (customGlyphs, on by default).
//!
//! A font's own box glyphs are drawn for the font's line height. The
//! themes set 1.1 to 1.2, so a column of │ from the font leaves a gap
//! between every row and a TUI's borders come out dotted (htop, lazygit,
//! Claude Code's boxes). Drawn here, every line meets the next cell's at
//! the edge, whatever the cell's height.

use gpui::{fill, point, px, size, Bounds, Hsla, PathBuilder, Pixels, Point, Window};

/// Whether `c` is drawn here rather than by the font.
pub fn is_drawn(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F)
}

/// Each line character's four arms, left, up, right, down: 0 none, 1 light,
/// 2 heavy, 3 double. U+2500 to U+257F in order; the rounded corners and
/// diagonals (U+256D to U+2573) are drawn as paths and have none here.
const ARMS: [&str; 128] = [
    "1010", "2020", "0101", "0202", "1010", "2020", "0101", "0202", // 2500
    "1010", "2020", "0101", "0202", "0011", "0021", "0012", "0022", // 2508
    "1001", "2001", "1002", "2002", "0110", "0120", "0210", "0220", // 2510
    "1100", "2100", "1200", "2200", "0111", "0121", "0211", "0112", // 2518
    "0212", "0221", "0122", "0222", "1101", "2101", "1201", "1102", // 2520
    "1202", "2201", "2102", "2202", "1011", "2011", "1021", "2021", // 2528
    "1012", "2012", "1022", "2022", "1110", "2110", "1120", "2120", // 2530
    "1210", "2210", "1220", "2220", "1111", "2111", "1121", "2121", // 2538
    "1211", "1112", "1212", "2211", "1221", "2112", "1122", "2221", // 2540
    "2122", "2212", "1222", "2222", "1010", "2020", "0101", "0202", // 2548
    "3030", "0303", "0031", "0013", "0033", "3001", "1003", "3003", // 2550
    "0130", "0310", "0330", "3100", "1300", "3300", "0131", "0313", // 2558
    "0333", "3101", "1303", "3303", "3031", "1013", "3033", "3130", // 2560
    "1310", "3330", "3131", "1313", "3333", "0000", "0000", "0000", // 2568
    "0000", "0000", "0000", "0000", "1000", "0100", "0010", "0001", // 2570
    "2000", "0200", "0020", "0002", "1020", "0102", "2010", "0201", // 2578
];

/// The arms of a line character, or None for one that is not a line.
pub fn arms(c: char) -> Option<[u8; 4]> {
    let i = (c as u32).checked_sub(0x2500)? as usize;
    let a = ARMS.get(i)?.as_bytes();
    let arms = [a[0] - b'0', a[1] - b'0', a[2] - b'0', a[3] - b'0'];
    (arms != [0; 4]).then_some(arms)
}

/// The shades' dot patterns, as xterm.js's webgl renderer draws them
/// (rows of device pixels, repeated across the cell).
fn shade_pattern(c: char) -> &'static [&'static [u8]] {
    match c {
        '░' => &[&[1, 0, 0, 0], &[0, 0, 0, 0], &[0, 0, 1, 0], &[0, 0, 0, 0]],
        '▒' => &[&[1, 0], &[0, 0], &[0, 1], &[0, 0]],
        _ => &[&[0, 1], &[1, 1], &[1, 0], &[1, 1]],
    }
}

/// Draws `c` filling the cell at `b`, in `fg`. `scale` is the window's, so
/// lines are whole device pixels.
pub fn paint(window: &mut Window, c: char, b: Bounds<Pixels>, fg: Hsla, scale: f32) {
    let snap = |v: f32| (v * scale).round() / scale;
    let (x, y, w, h) = (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
    let rect = |window: &mut Window, x0: f32, y0: f32, x1: f32, y1: f32, colour: Hsla| {
        let (x0, y0, x1, y1) = (snap(x0), snap(y0), snap(x1), snap(y1));
        if x1 > x0 && y1 > y0 {
            window.paint_quad(fill(Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0))), colour));
        }
    };
    let code = c as u32;
    // Blocks and shades.
    if (0x2580..=0x259F).contains(&code) {
        let e = |n: f32| n / 8.0;
        let q = |window: &mut Window, l: bool, t: bool| {
            let (x0, y0) = (if l { x } else { x + w / 2.0 }, if t { y } else { y + h / 2.0 });
            rect(window, x0, y0, x0 + w / 2.0, y0 + h / 2.0, fg);
        };
        match code {
            0x2580 => rect(window, x, y, x + w, y + h / 2.0, fg),
            0x2581..=0x2588 => {
                let n = (code - 0x2580) as f32;
                rect(window, x, y + h * (1.0 - e(n)), x + w, y + h, fg)
            }
            0x2589..=0x258F => {
                let n = (0x2590 - code) as f32;
                rect(window, x, y, x + w * e(n), y + h, fg)
            }
            0x2590 => rect(window, x + w / 2.0, y, x + w, y + h, fg),
            0x2591..=0x2593 => {
                // Dots, one device pixel each, in xterm.js's patterns
                // (CustomGlyphs.ts), not a flat tint.
                let pattern = shade_pattern(c);
                let (dx, dy) = ((x * scale).round(), (y * scale).round());
                let (cols, rows) = (((x + w) * scale).round() - dx, ((y + h) * scale).round() - dy);
                for r in 0..rows as usize {
                    let line = &pattern[r % pattern.len()];
                    for k in 0..cols as usize {
                        if line[k % line.len()] == 1 {
                            let (px0, py0) = ((dx + k as f32) / scale, (dy + r as f32) / scale);
                            window.paint_quad(fill(Bounds::new(point(px(px0), px(py0)), size(px(1.0 / scale), px(1.0 / scale))), fg));
                        }
                    }
                }
            }
            0x2594 => rect(window, x, y, x + w, y + h / 8.0, fg),
            0x2595 => rect(window, x + w * 7.0 / 8.0, y, x + w, y + h, fg),
            _ => {
                // Quadrants: upper left, upper right, lower left, lower right.
                let [ul, ur, ll, lr] = match code {
                    0x2596 => [0, 0, 1, 0],
                    0x2597 => [0, 0, 0, 1],
                    0x2598 => [1, 0, 0, 0],
                    0x2599 => [1, 0, 1, 1],
                    0x259A => [1, 0, 0, 1],
                    0x259B => [1, 1, 1, 0],
                    0x259C => [1, 1, 0, 1],
                    0x259D => [0, 1, 0, 0],
                    0x259E => [0, 1, 1, 0],
                    _ => [0, 1, 1, 1],
                };
                for (on, l, t) in [(ul, true, true), (ur, false, true), (ll, true, false), (lr, false, false)] {
                    if on == 1 {
                        q(window, l, t);
                    }
                }
            }
        }
        return;
    }
    let light = (scale.round().max(1.0)) / scale;
    let (cx, cy) = (snap(x + w / 2.0 - light / 2.0) + light / 2.0, snap(y + h / 2.0 - light / 2.0) + light / 2.0);
    // Rounded corners and diagonals, as paths.
    if (0x256D..=0x2573).contains(&code) {
        let mut p = PathBuilder::stroke(px(light));
        let pt = |a: f32, b: f32| point(px(a), px(b));
        let r = (w.min(h) / 2.0).max(1.0);
        let radii = Point::new(px(r), px(r));
        match code {
            0x256D => { p.move_to(pt(cx, y + h)); p.line_to(pt(cx, cy + r)); p.arc_to(radii, px(0.0), false, true, pt(cx + r, cy)); p.line_to(pt(x + w, cy)); }
            0x256E => { p.move_to(pt(cx, y + h)); p.line_to(pt(cx, cy + r)); p.arc_to(radii, px(0.0), false, false, pt(cx - r, cy)); p.line_to(pt(x, cy)); }
            0x256F => { p.move_to(pt(cx, y)); p.line_to(pt(cx, cy - r)); p.arc_to(radii, px(0.0), false, true, pt(cx - r, cy)); p.line_to(pt(x, cy)); }
            0x2570 => { p.move_to(pt(cx, y)); p.line_to(pt(cx, cy - r)); p.arc_to(radii, px(0.0), false, false, pt(cx + r, cy)); p.line_to(pt(x + w, cy)); }
            0x2571 => { p.move_to(pt(x + w, y)); p.line_to(pt(x, y + h)); }
            0x2572 => { p.move_to(pt(x, y)); p.line_to(pt(x + w, y + h)); }
            _ => { p.move_to(pt(x + w, y)); p.line_to(pt(x, y + h)); p.move_to(pt(x, y)); p.line_to(pt(x + w, y + h)); }
        }
        if let Ok(path) = p.build() {
            window.paint_path(path, fg);
        }
        return;
    }
    let Some([l, u, r, d]) = arms(c) else { return };
    let half = |weight: u8| if weight == 2 { light } else { light / 2.0 };
    let g = light; // a double line's two strokes, each this far from the middle
    let horizontal_double = l == 3 || r == 3;
    let vertical_double = u == 3 || d == 3;
    // Single arms: from the edge to just past the middle, or to the near
    // stroke of a double crossing them.
    let reach_x = |weight_across: u8| if vertical_double { g + light / 2.0 } else { half(weight_across) };
    let reach_y = |weight_across: u8| if horizontal_double { g + light / 2.0 } else { half(weight_across) };
    let across_v = u.max(d).min(2);
    let across_h = l.max(r).min(2);
    if matches!(l, 1 | 2) {
        rect(window, x, cy - half(l), cx + reach_x(across_v), cy + half(l), fg);
    }
    if matches!(r, 1 | 2) {
        rect(window, cx - reach_x(across_v), cy - half(r), x + w, cy + half(r), fg);
    }
    if matches!(u, 1 | 2) {
        rect(window, cx - half(u), y, cx + half(u), cy + reach_y(across_h), fg);
    }
    if matches!(d, 1 | 2) {
        rect(window, cx - half(d), cy - reach_y(across_h), cx + half(d), y + h, fg);
    }
    // Double arms: two strokes. A stroke stops at the near side of the
    // middle when an arm leaves on its side, and runs on to the far side
    // when none does, so corners and tees close as the font's do.
    let t = light / 2.0;
    if l == 3 {
        let top_to = if u > 0 { cx - g } else { cx + g };
        let bottom_to = if d > 0 { cx - g } else { cx + g };
        rect(window, x, cy - g - t, top_to + t, cy - g + t, fg);
        rect(window, x, cy + g - t, bottom_to + t, cy + g + t, fg);
    }
    if r == 3 {
        let top_from = if u > 0 { cx + g } else { cx - g };
        let bottom_from = if d > 0 { cx + g } else { cx - g };
        rect(window, top_from - t, cy - g - t, x + w, cy - g + t, fg);
        rect(window, bottom_from - t, cy + g - t, x + w, cy + g + t, fg);
    }
    if u == 3 {
        let left_to = if l > 0 { cy - g } else { cy + g };
        let right_to = if r > 0 { cy - g } else { cy + g };
        rect(window, cx - g - t, y, cx - g + t, left_to + t, fg);
        rect(window, cx + g - t, y, cx + g + t, right_to + t, fg);
    }
    if d == 3 {
        let left_from = if l > 0 { cy + g } else { cy - g };
        let right_from = if r > 0 { cy + g } else { cy - g };
        rect(window, cx - g - t, left_from - t, cx - g + t, y + h, fg);
        rect(window, cx + g - t, right_from - t, cx + g + t, y + h, fg);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shades_cover_a_quarter_a_half_and_three_quarters() {
        for (c, want) in [('░', 0.125), ('▒', 0.25), ('▓', 0.75)] {
            let p = super::shade_pattern(c);
            let on: usize = p.iter().map(|r| r.iter().filter(|&&v| v == 1).count()).sum();
            let all: usize = p.iter().map(|r| r.len()).sum();
            assert_eq!(on as f32 / all as f32, want, "{c}");
        }
    }
    use super::*;

    #[test]
    fn the_table_matches_the_characters_names() {
        assert_eq!(arms('─'), Some([1, 0, 1, 0]));
        assert_eq!(arms('│'), Some([0, 1, 0, 1]));
        assert_eq!(arms('┌'), Some([0, 0, 1, 1]));
        assert_eq!(arms('┘'), Some([1, 1, 0, 0]));
        assert_eq!(arms('├'), Some([0, 1, 1, 1]));
        assert_eq!(arms('┼'), Some([1, 1, 1, 1]));
        assert_eq!(arms('┏'), Some([0, 0, 2, 2]));
        assert_eq!(arms('╋'), Some([2, 2, 2, 2]));
        assert_eq!(arms('╔'), Some([0, 0, 3, 3]));
        assert_eq!(arms('╝'), Some([3, 3, 0, 0]));
        assert_eq!(arms('╠'), Some([0, 3, 3, 3]));
        assert_eq!(arms('╬'), Some([3, 3, 3, 3]));
        assert_eq!(arms('╒'), Some([0, 0, 3, 1]));
        assert_eq!(arms('╓'), Some([0, 0, 1, 3]));
        assert_eq!(arms('╴'), Some([1, 0, 0, 0]));
        assert_eq!(arms('╿'), Some([0, 2, 0, 1]));
        assert_eq!(arms('╭'), None);
        assert!(is_drawn('█') && is_drawn('╭') && !is_drawn('a'));
    }

    #[test]
    fn every_heavy_and_light_mix_has_the_arms_its_name_says() {
        // ┞ "up heavy and right down light", ╃ "left up heavy and right down light".
        assert_eq!(arms('┞'), Some([0, 2, 1, 1]));
        assert_eq!(arms('╃'), Some([2, 2, 1, 1]));
        assert_eq!(arms('╆'), Some([1, 1, 2, 2]));
        assert_eq!(arms('┭'), Some([2, 0, 1, 1]));
    }
}
