//! Minimum contrast between a cell's text and its background, as the app's
//! xterm.js does it (`minimumContrastRatio: 4.5`, xterm's
//! `ensureContrastRatio`): text that falls short is darkened or lightened in
//! 10% steps until it reaches the ratio, trying the other direction if the
//! first cannot get there, and keeping whichever got closer.
//!
//! Without it the prototype drew Catppuccin's light background colours with
//! the light foreground on top - `bg1`..`bg7` all but unreadable - where the
//! app draws dark text on them, and left colour 0 (#45475a) dim on the dark
//! ground where the app lifts it.

use gpui::{Hsla, Rgba};
use std::cell::RefCell;
use std::collections::HashMap;

pub const MIN_RATIO: f32 = 4.5;

type Rgb = (u8, u8, u8);

fn channel(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

pub fn luminance((r, g, b): Rgb) -> f32 {
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

pub fn ratio(a: f32, b: f32) -> f32 {
    if a < b { (b + 0.05) / (a + 0.05) } else { (a + 0.05) / (b + 0.05) }
}

fn darken(bg: f32, (mut r, mut g, mut b): Rgb, want: f32) -> Rgb {
    while ratio(luminance((r, g, b)), bg) < want && (r > 0 || g > 0 || b > 0) {
        r -= ((r as f32 * 0.1).ceil() as u8).min(r);
        g -= ((g as f32 * 0.1).ceil() as u8).min(g);
        b -= ((b as f32 * 0.1).ceil() as u8).min(b);
    }
    (r, g, b)
}

fn lighten(bg: f32, (mut r, mut g, mut b): Rgb, want: f32) -> Rgb {
    let up = |c: u8| c.saturating_add(((255 - c) as f32 * 0.1).ceil() as u8);
    while ratio(luminance((r, g, b)), bg) < want && (r < 255 || g < 255 || b < 255) {
        (r, g, b) = (up(r), up(g), up(b));
    }
    (r, g, b)
}

/// The text colour to draw `fg` in over `bg`: `fg` itself when it already
/// reaches `want`, otherwise the nearest darker or lighter colour that does.
pub fn ensure(bg: Rgb, fg: Rgb, want: f32) -> Rgb {
    let bl = luminance(bg);
    let fl = luminance(fg);
    if ratio(bl, fl) >= want {
        return fg;
    }
    let (first, second): (fn(f32, Rgb, f32) -> Rgb, fn(f32, Rgb, f32) -> Rgb) =
        if fl < bl { (darken, lighten) } else { (lighten, darken) };
    let a = first(bl, fg, want);
    let ra = ratio(bl, luminance(a));
    if ra >= want {
        return a;
    }
    let b = second(bl, fg, want);
    if ra > ratio(bl, luminance(b)) { a } else { b }
}

fn to_rgb(h: Hsla) -> Rgb {
    let c = h.to_rgb();
    ((c.r * 255.0).round() as u8, (c.g * 255.0).round() as u8, (c.b * 255.0).round() as u8)
}

thread_local! {
    // A screen uses a handful of colour pairs; working one out takes up to a
    // few dozen steps, so each is worked out once.
    static CACHE: RefCell<HashMap<(Rgb, Rgb), Rgb>> = RefCell::new(HashMap::new());
}

/// `ensure` for paint: GPUI colours in and out, alpha kept, results cached.
pub fn for_paint(fg: Hsla, bg: Hsla) -> Hsla {
    let (f, b) = (to_rgb(fg), to_rgb(bg));
    let out = CACHE.with(|c| *c.borrow_mut().entry((b, f)).or_insert_with(|| ensure(b, f, MIN_RATIO)));
    if out == f {
        return fg;
    }
    Rgba { r: out.0 as f32 / 255.0, g: out.1 as f32 / 255.0, b: out.2 as f32 / 255.0, a: fg.a }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: u32) -> Rgb {
        ((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
    fn r(bg: u32, fg: Rgb) -> f32 {
        ratio(luminance(hex(bg)), luminance(fg))
    }

    #[test]
    fn readable_text_is_left_alone() {
        // Catppuccin's foreground on its background: 11:1 or so.
        assert_eq!(ensure(hex(0x1e1e2e), hex(0xcdd6f4), MIN_RATIO), hex(0xcdd6f4));
        assert_eq!(ensure(hex(0x000000), hex(0xffffff), MIN_RATIO), hex(0xffffff));
    }

    #[test]
    fn dim_text_on_a_dark_ground_is_lifted() {
        // Colour 0, #45475a, on #1e1e2e: about 1.8:1 as given.
        assert!(r(0x1e1e2e, hex(0x45475a)) < MIN_RATIO);
        let out = ensure(hex(0x1e1e2e), hex(0x45475a), MIN_RATIO);
        assert!(r(0x1e1e2e, out) >= MIN_RATIO, "{out:?}");
        assert!(luminance(out) > luminance(hex(0x45475a)), "lifted, not darkened: {out:?}");
    }

    #[test]
    fn light_text_on_a_light_cell_is_darkened() {
        // The foreground on colour 3's background (#f9e2af): what made
        // `bg3` unreadable.
        assert!(r(0xf9e2af, hex(0xcdd6f4)) < MIN_RATIO);
        let out = ensure(hex(0xf9e2af), hex(0xcdd6f4), MIN_RATIO);
        assert!(r(0xf9e2af, out) >= MIN_RATIO, "{out:?}");
        assert!(luminance(out) < luminance(hex(0xcdd6f4)), "darkened: {out:?}");
    }

    #[test]
    fn when_one_way_cannot_reach_it_the_other_way_is_tried() {
        // Mid grey on mid grey: darkening from here cannot get to 4.5,
        // lightening can.
        let out = ensure(hex(0x777777), hex(0x707070), MIN_RATIO);
        assert!(r(0x777777, out) >= MIN_RATIO, "{out:?}");
    }

    #[test]
    fn paint_keeps_alpha() {
        let fg: Hsla = Rgba { r: 0.27, g: 0.28, b: 0.35, a: 0.66 }.into();
        let bg: Hsla = Rgba { r: 0.118, g: 0.118, b: 0.18, a: 1.0 }.into();
        let out = for_paint(fg, bg);
        assert!((out.a - 0.66).abs() < 1e-4);
        assert_ne!(to_rgb(out), to_rgb(fg));
    }
}
