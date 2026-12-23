//! Themes: what the prototype looks like, read from the app's own
//! config.json ("theme"), so one setting drives both clients and a
//! benchmark compares the same look.
//!
//! Two so far. "plain" is the prototype's original flat look. "catppuccin"
//! is a whole art theme, copied from the app's THEMES.catppuccin
//! (src/main.ts): its palette, font, line height and bar cursor, and its
//! picture behind the whole window under the same veil - the theme
//! background from 52% at the top to 66% at the bottom. Cells with the
//! default background are not painted at all, so the art shows through
//! them, as it does with the app's default see-through setting.

use crate::vendor::colors::ColorPalette;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{Image, ImageFormat, SharedString};
use std::path::Path;
use std::sync::Arc;

/// The same file the app ships in public/backgrounds.
static CATPPUCCIN_ART: &[u8] = include_bytes!("../../../public/backgrounds/catppuccin.png");

pub struct Art {
    pub image: Arc<Image>,
    /// The veil over the picture: the theme background at this opacity at
    /// the top, and at `veil_bottom` at the bottom.
    pub veil_top: f32,
    pub veil_bottom: f32,
}

pub struct Theme {
    pub name: &'static str,
    pub font_family: SharedString,
    pub line_height: f32,
    pub cursor: CursorShape,
    pub bg: u32,
    pub fg: u32,
    pub palette: ColorPalette,
    pub art: Option<Art>,
}

fn rgb3(c: u32) -> (u8, u8, u8) {
    ((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn palette(bg: u32, fg: u32, ansi: [u32; 16]) -> ColorPalette {
    let c = |i: usize| rgb3(ansi[i]);
    let (br, bgr, bb) = rgb3(bg);
    let (fr, fgr, fb) = rgb3(fg);
    let b = ColorPalette::builder().background(br, bgr, bb).foreground(fr, fgr, fb).cursor(fr, fgr, fb);
    let b = b.black(c(0).0, c(0).1, c(0).2).red(c(1).0, c(1).1, c(1).2).green(c(2).0, c(2).1, c(2).2);
    let b = b.yellow(c(3).0, c(3).1, c(3).2).blue(c(4).0, c(4).1, c(4).2).magenta(c(5).0, c(5).1, c(5).2);
    let b = b.cyan(c(6).0, c(6).1, c(6).2).white(c(7).0, c(7).1, c(7).2);
    let b = b.bright_black(c(8).0, c(8).1, c(8).2).bright_red(c(9).0, c(9).1, c(9).2);
    let b = b.bright_green(c(10).0, c(10).1, c(10).2).bright_yellow(c(11).0, c(11).1, c(11).2);
    let b = b.bright_blue(c(12).0, c(12).1, c(12).2).bright_magenta(c(13).0, c(13).1, c(13).2);
    let b = b.bright_cyan(c(14).0, c(14).1, c(14).2).bright_white(c(15).0, c(15).1, c(15).2);
    b.build()
}

pub fn plain() -> Theme {
    let (bg, fg) = (0x0c0c0c, 0xcccccc);
    Theme {
        name: "plain",
        font_family: "Cascadia Mono".into(),
        line_height: 1.2,
        cursor: CursorShape::Block,
        bg,
        fg,
        palette: ColorPalette::builder().background(0x0c, 0x0c, 0x0c).foreground(0xcc, 0xcc, 0xcc).cursor(0xcc, 0xcc, 0xcc).build(),
        art: None,
    }
}

pub fn catppuccin() -> Theme {
    let (bg, fg) = (0x1e1e2e, 0xcdd6f4);
    Theme {
        name: "catppuccin",
        font_family: "Cascadia Mono".into(),
        line_height: 1.2,
        cursor: CursorShape::Beam,
        bg,
        fg,
        palette: palette(bg, fg, [
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
            0x7f849c, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
        ]),
        art: Some(Art {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, CATPPUCCIN_ART.to_vec())),
            veil_top: 0.52,
            veil_bottom: 0.66,
        }),
    }
}

/// The theme config.json names, or plain for anything this does not have.
pub fn from_config(state_dir: &Path) -> Theme {
    let name = std::fs::read_to_string(state_dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["theme"].as_str().map(str::to_owned));
    match name.as_deref() {
        Some("catppuccin") => catppuccin(),
        _ => plain(),
    }
}
