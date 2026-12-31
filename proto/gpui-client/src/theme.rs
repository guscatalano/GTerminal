//! The look, as the app's applyTheme and applyBackground make it, from the
//! same config.json and the same theme definitions (themes.rs reads them
//! out of src/main.ts):
//!
//! - the theme config names ("plain" when none, "one-dark" when unknown),
//!   built-in or custom;
//! - its art behind the whole window under its veil, or a picture of the
//!   user's (bg_style "custom", bg_image) under the bg_dim overlay, or none;
//! - how see-through the terminal is over it: bg_transparency, else the
//!   theme's own default, else fully - the cells carry the theme background
//!   at (100 - transparency)%, and the tab strip a firmer wash so its small
//!   text stays legible.

use crate::backdrops;
use crate::themes::{self, Def};
use crate::vendor::colors::ColorPalette;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{Hsla, Image, ImageFormat, SharedString};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Art {
    pub image: Arc<Image>,
    /// The veil over the picture: the theme background at this opacity at
    /// the top, and at `veil_bottom` at the bottom.
    pub veil_top: f32,
    pub veil_bottom: f32,
}

// The label, accent and danger colour are the chrome's, for the sidebar and
// status bar to come.
#[allow(dead_code)]
pub struct Theme {
    pub name: String,
    pub label: String,
    pub font_family: SharedString,
    pub line_height: f32,
    pub cursor: CursorShape,
    pub bg: u32,
    pub fg: u32,
    /// The theme's accent (its blue) and its danger colour (its red), as
    /// the app's --accent and --danger.
    pub accent: u32,
    pub danger: u32,
    /// The app's --tint: chrome lightens a dark theme toward white and
    /// darkens a light one toward black.
    pub tint_white: bool,
    pub palette: ColorPalette,
    /// The selection, as the app's xterm.selectionBackground.
    pub selection: Hsla,
    pub art: Option<Art>,
    /// The theme background's opacity over the art in the terminal: 1 is
    /// solid, 0 lets the art through whole.
    pub cell_veil: f32,
    /// The same for the tab strip and other chrome.
    pub chrome: f32,
    /// The Now Playing theme: the album art of whatever is playing goes
    /// behind the window when there is some, and this is how.
    pub live: Option<Live>,
    /// A Background preset (aurora, nebula, grid), drawn to the window's
    /// shape where it is painted, under the dim.
    pub preset: Option<(String, f32)>,
    /// The grain the theme's CSS lays over its art, and its tile's size.
    pub grain: Option<(Arc<Image>, f32)>,
}

impl Theme {
    /// Whether something is behind the cells: art, a picture or a preset.
    pub fn backdrop_on(&self) -> bool {
        self.art.is_some() || self.preset.is_some()
    }
}

/// How the Now Playing theme shows a cover, as the app's resolvedBgCss and
/// applyBackground: the cover fitted whole in the middle (album art is
/// square, a window is not), the Spotify theme's art filling around it,
/// and the dim over both - never under 0.6, since the text has to survive
/// any cover at all.
pub struct Live {
    pub under: Option<Art>,
    pub dim: f32,
    pub cell_veil: f32,
    pub chrome: f32,
}

/// 0xRRGGBBAA as a colour.
pub fn rgba_hsla(c: u32) -> Hsla {
    let f = |s: u32| ((c >> s) & 0xff) as f32 / 255.0;
    gpui::Rgba { r: f(24), g: f(16), b: f(8), a: f(0) }.into()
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

/// Where the app's public/ folder is: the art the app serves from
/// /backgrounds. GTPROTO_ASSETS overrides it; a packaged build will carry
/// its own copy.
pub fn assets_dir() -> PathBuf {
    std::env::var_os("GTPROTO_ASSETS").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../public"))
}

fn load_image(path: &Path) -> Option<Arc<Image>> {
    let format = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// What the Background setting says is behind the window.
pub enum Backdrop {
    /// The theme's own art, palette-matched and veiled by the theme.
    Theme { url: String, veil_top: f32, veil_bottom: f32 },
    /// A picture of the user's, under the bg_dim overlay.
    Picture { path: PathBuf, dim: f32 },
    /// An https picture: drawn once it has been fetched, as the browser's
    /// url() is.
    Remote { url: String, dim: f32 },
    /// One of the app's CSS presets, under the dim.
    Preset { name: String, dim: f32 },
    None,
}

/// The app's resolvedBgCss and its dim.
pub fn backdrop(def: &Def, config: &Value) -> Backdrop {
    let dim = (config["bg_dim"].as_f64().unwrap_or(50.0) / 100.0).clamp(0.0, 0.95) as f32;
    match config["bg_style"].as_str().unwrap_or("theme") {
        "theme" => match def.art() {
            Some(a) => Backdrop::Theme { url: a.url, veil_top: a.veil_top, veil_bottom: a.veil_bottom },
            None => Backdrop::None,
        },
        "custom" => match config["bg_image"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) if u.to_ascii_lowercase().starts_with("http://") || u.to_ascii_lowercase().starts_with("https://") => Backdrop::Remote { url: u.to_string(), dim },
            Some(p) => Backdrop::Picture { path: PathBuf::from(p), dim },
            None => Backdrop::None,
        },
        p if backdrops::preset(p).is_some() => Backdrop::Preset { name: p.to_string(), dim },
        _ => Backdrop::None,
    }
}

/// The see-through amount, 0-100: the user's, else the theme's, else all.
pub fn transparency(def: &Def, config: &Value) -> u32 {
    config["bg_transparency"].as_u64().map(|v| v as u32).or(def.transparency).unwrap_or(100).min(100)
}

pub fn build(def: &Def, config: &Value) -> Theme {
    let mut preset = None;
    let art = match backdrop(def, config) {
        Backdrop::Theme { url, veil_top, veil_bottom } => {
            load_image(&assets_dir().join(url.trim_start_matches('/'))).map(|image| Art { image, veil_top, veil_bottom })
        }
        Backdrop::Picture { path, dim } => load_image(&path).map(|image| Art { image, veil_top: dim, veil_bottom: dim }),
        Backdrop::Remote { url, dim } => backdrops::remote(&url).and_then(|p| load_image(&p)).map(|image| Art { image, veil_top: dim, veil_bottom: dim }),
        Backdrop::Preset { name, dim } => {
            preset = Some((name, dim));
            None
        }
        Backdrop::None => None,
    };
    // The theme's grain, over its own art only, as its CSS layers it.
    let grain = (art.is_some() && config["bg_style"].as_str().unwrap_or("theme") == "theme")
        .then(|| backdrops::grain(&def.bg_art))
        .flatten()
        .and_then(|g| backdrops::grain_image(&g).map(|i| (i, g.size as f32)));
    let t = transparency(def, config) as f32;
    let see_through = ((100.0 - t) / 100.0, (80.0 + (100.0 - t) * 0.2) / 100.0);
    let (cell_veil, chrome) = if art.is_some() || preset.is_some() { see_through } else { (1.0, 1.0) };
    let live = (def.key == "now-playing" && config["bg_style"].as_str().unwrap_or("theme") == "theme").then(|| {
        let spotify = themes::builtin().iter().find(|d| d.key == "spotify");
        let under = spotify.and_then(|s| s.art()).and_then(|a| {
            load_image(&assets_dir().join(a.url.trim_start_matches('/'))).map(|image| Art { image, veil_top: a.veil_top, veil_bottom: a.veil_bottom })
        });
        let dim = (config["bg_dim"].as_f64().unwrap_or(50.0) / 100.0).clamp(0.0, 0.95).max(0.6) as f32;
        Live { under, dim, cell_veil: see_through.0, chrome: see_through.1 }
    });
    Theme {
        name: def.key.clone(),
        label: def.label.clone(),
        font_family: def.font_family().into(),
        line_height: def.line_height,
        cursor: match def.cursor.as_str() {
            "block" => CursorShape::Block,
            "underline" => CursorShape::Underline,
            _ => CursorShape::Beam,
        },
        bg: def.bg,
        fg: def.fg,
        accent: def.ansi[4],
        danger: def.ansi[1],
        tint_white: def.tint != "black",
        palette: palette(def.bg, def.fg, def.ansi),
        selection: rgba_hsla(def.selection),
        art,
        cell_veil,
        chrome,
        live,
        preset,
        grain,
    }
}

/// The theme config.json names.
pub fn from_config(state_dir: &Path) -> Theme {
    let config = std::fs::read_to_string(state_dir.join("config.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    build(&themes::chosen(&config), &config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(key: &str) -> Def {
        themes::builtin().iter().find(|d| d.key == key).cloned().unwrap()
    }

    #[test]
    fn see_through_follows_the_app() {
        assert_eq!(transparency(&def("matrix"), &json!({})), 80, "the theme's own default");
        assert_eq!(transparency(&def("matrix"), &json!({"bg_transparency": 30})), 30, "the user's wins");
        assert_eq!(transparency(&def("dracula"), &json!({})), 100, "none is fully see-through");
        assert_eq!(transparency(&def("dracula"), &json!({"bg_transparency": 400})), 100);
    }

    #[test]
    fn the_background_setting_picks_the_art() {
        assert!(matches!(backdrop(&def("catppuccin"), &json!({})), Backdrop::Theme { .. }));
        assert!(matches!(backdrop(&def("plain"), &json!({})), Backdrop::None), "plain has no art");
        assert!(matches!(backdrop(&def("catppuccin"), &json!({"bg_style": "none"})), Backdrop::None));
        assert!(matches!(backdrop(&def("catppuccin"), &json!({"bg_style": "aurora", "bg_dim": 30})), Backdrop::Preset { ref name, dim } if name == "aurora" && (dim - 0.3).abs() < 1e-6));
        assert!(matches!(backdrop(&def("catppuccin"), &json!({"bg_style": "custom", "bg_image": "https://example.invalid/a.png"})), Backdrop::Remote { .. }));
        // A preset lets the cells through, as art does; the grain is the
        // theme's own and goes with its art.
        let t = build(&def("catppuccin"), &json!({"bg_style": "grid", "bg_transparency": 40}));
        assert!(t.backdrop_on() && t.art.is_none() && t.cell_veil < 1.0);
        assert!(build(&def("hermes"), &json!({})).grain.is_some());
        assert!(build(&def("hermes"), &json!({"bg_style": "none"})).grain.is_none());
        match backdrop(&def("plain"), &json!({"bg_style": "custom", "bg_image": "C:\\pics\\a.png", "bg_dim": 99})) {
            Backdrop::Picture { path, dim } => assert_eq!((path, dim), (PathBuf::from("C:\\pics\\a.png"), 0.95), "dim is capped as the app caps it"),
            _ => panic!("a custom picture"),
        }
        assert!(matches!(backdrop(&def("plain"), &json!({"bg_style": "custom", "bg_image": " "})), Backdrop::None));
    }

    #[test]
    fn now_playing_is_live_only_as_its_own_background() {
        let t = build(&def("now-playing"), &json!({}));
        let live = t.live.as_ref().expect("the live theme");
        assert!(t.art.is_none(), "nothing behind it until a cover comes");
        assert_eq!((t.cell_veil, t.chrome), (1.0, 1.0), "solid while nothing plays");
        assert!(live.under.is_some(), "Spotify's art fills around the cover");
        assert_eq!(live.dim, 0.6, "the floor over a default bg_dim of 50");
        assert!((live.cell_veil - 0.38).abs() < 1e-6, "its own 62% see-through");
        assert_eq!(build(&def("now-playing"), &json!({"bg_dim": 80})).live.unwrap().dim, 0.8);
        assert!(build(&def("now-playing"), &json!({"bg_style": "none"})).live.is_none());
        assert!(build(&def("spotify"), &json!({})).live.is_none());
    }

    #[test]
    fn every_theme_art_is_where_the_app_serves_it() {
        for d in themes::builtin() {
            if let Some(a) = d.art() {
                let p = assets_dir().join(a.url.trim_start_matches('/'));
                assert!(p.exists(), "{}: {} is missing", d.key, p.display());
            }
        }
    }
}
