//! Every theme the app has, read from the app itself: src/main.ts defines
//! each with mkTheme(label, tint, [font, lineHeight, cursor], bgArt, bg,
//! fg, ansi), and this reads those calls - and the table of per-theme
//! transparency defaults - at build time, so both clients show the same 93
//! themes and a new one needs adding once. Custom themes are built from
//! config.json's custom_themes as the app's registerCustomThemes builds
//! them.

use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

const SOURCE: &str = include_str!("../../../src/main.ts");

#[derive(Clone, Debug, PartialEq)]
pub struct Def {
    pub key: String,
    pub label: String,
    /// "white" or "black": the chrome's text over this theme.
    pub tint: String,
    /// The CSS font stack, as the app has it.
    pub font: String,
    pub line_height: f32,
    /// "bar", "block" or "underline".
    pub cursor: String,
    /// The CSS background: art under a veil, or a flat colour.
    pub bg_art: String,
    pub bg: u32,
    pub fg: u32,
    pub ansi: [u32; 16],
    /// How see-through the terminal is over the art, 0-100; None is 100.
    pub transparency: Option<u32>,
    /// The selection, 0xRRGGBBAA: mkTheme's `${ansi[4]}55` unless the theme
    /// sets xterm.selectionBackground of its own after it.
    pub selection: u32,
}

/// mkTheme's selection: the theme's blue at 0x55.
pub fn default_selection(blue: u32) -> u32 {
    blue << 8 | 0x55
}

/// The art a theme paints behind the window, from its CSS background.
#[derive(Clone, Debug, PartialEq)]
pub struct ArtRef {
    /// As the app serves it: "/backgrounds/x.png".
    pub url: String,
    /// The veil over it: the theme background at these opacities, top to
    /// bottom.
    pub veil_top: f32,
    pub veil_bottom: f32,
}

impl Def {
    pub fn art(&self) -> Option<ArtRef> {
        // The picture: the first url() that is a file. A theme may layer an
        // inline texture over it first (hermes' SVG noise), drawn by CSS.
        let url = Regex::new(r#"url\("([^"]+)"\)"#).unwrap().captures_iter(&self.bg_art).map(|c| c[1].to_string()).find(|u| !u.starts_with("data:"))?;
        let veil = Regex::new(r"linear-gradient\(rgba\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*,\s*([\d.]+)\s*\)\s*,\s*rgba\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*,\s*([\d.]+)\s*\)\s*\)").unwrap();
        let (veil_top, veil_bottom) = veil.captures(&self.bg_art).map(|c| (c[1].parse().unwrap_or(0.5), c[2].parse().unwrap_or(0.6))).unwrap_or((0.0, 0.0));
        Some(ArtRef { url, veil_top, veil_bottom })
    }

    /// The family the font stack comes to here: its first installed one,
    /// as CSS falls back along it.
    pub fn font_family(&self) -> String {
        first_installed(&self.font)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Lit {
    Str(String),
    Num(f64),
    Arr(Vec<Lit>),
}

/// Just enough of JavaScript to read literal arguments: strings in any of
/// the three quotes (no interpolation), numbers, arrays, comments.
struct Reader<'a> {
    s: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn ws(&mut self) {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.s[self.i..].starts_with(b"/*") {
                self.i += 2;
                while self.i + 1 < self.s.len() && !self.s[self.i..].starts_with(b"*/") {
                    self.i += 1;
                }
                self.i += 2;
            } else {
                return;
            }
        }
    }

    fn lit(&mut self) -> Option<Lit> {
        self.ws();
        let c = *self.s.get(self.i)?;
        match c {
            b'"' | b'\'' | b'`' => {
                self.i += 1;
                let mut out = Vec::new();
                while let Some(&b) = self.s.get(self.i) {
                    self.i += 1;
                    match b {
                        b'\\' => {
                            let e = *self.s.get(self.i)?;
                            self.i += 1;
                            out.push(match e {
                                b'n' => b'\n',
                                b't' => b'\t',
                                other => other,
                            });
                        }
                        b'$' if c == b'`' && self.s.get(self.i) == Some(&b'{') => return None,
                        _ if b == c => return Some(Lit::Str(String::from_utf8(out).ok()?)),
                        _ => out.push(b),
                    }
                }
                None
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Some(Lit::Arr(items));
                    }
                    items.push(self.lit()?);
                    self.ws();
                    match self.s.get(self.i)? {
                        b',' => self.i += 1,
                        b']' => {}
                        _ => return None,
                    }
                }
            }
            b'0'..=b'9' | b'-' | b'.' => {
                let start = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || b"-.eE".contains(&self.s[self.i])) {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok().map(Lit::Num)
            }
            _ => None,
        }
    }

    /// The arguments of a call whose `(` has been read; None if any is not
    /// a literal.
    fn args(&mut self) -> Option<Vec<Lit>> {
        let mut out = Vec::new();
        loop {
            self.ws();
            if self.s.get(self.i) == Some(&b')') {
                return Some(out);
            }
            out.push(self.lit()?);
            self.ws();
            match self.s.get(self.i)? {
                b',' => self.i += 1,
                b')' => {}
                _ => return None,
            }
        }
    }
}

/// The machine's font families, as gpui's text system lists them; set once
/// the window's app is up. Until then (and in tests) a stack's first family
/// is taken.
static INSTALLED: OnceLock<Vec<String>> = OnceLock::new();

pub fn set_installed(names: Vec<String>) {
    let _ = INSTALLED.set(names.into_iter().map(|n| n.to_lowercase()).collect());
}

/// A CSS font stack's family as a browser picks it: the first one this
/// machine has, the generic names as Windows' browsers map them, and the
/// first named if none is here (gpui then falls back itself).
pub fn first_installed(stack: &str) -> String {
    pick_family(stack, INSTALLED.get().map(Vec::as_slice))
}

pub fn pick_family(stack: &str, installed: Option<&[String]>) -> String {
    let families: Vec<String> = stack.split(',').map(|f| f.trim().trim_matches(['"', '\'']).trim().to_string()).filter(|f| !f.is_empty()).collect();
    let generic = |f: &str| match f.to_ascii_lowercase().as_str() {
        "monospace" | "ui-monospace" => Some("Consolas"),
        "sans-serif" | "system-ui" | "ui-sans-serif" => Some("Segoe UI"),
        "serif" | "ui-serif" => Some("Times New Roman"),
        "cursive" => Some("Comic Sans MS"),
        _ => None,
    };
    let Some(installed) = installed else {
        return families.first().map(|f| generic(f).map(str::to_string).unwrap_or(f.clone())).unwrap_or_else(|| "Cascadia Mono".into());
    };
    for f in &families {
        if let Some(g) = generic(f) {
            return g.to_string();
        }
        if installed.iter().any(|i| i.eq_ignore_ascii_case(f)) {
            return f.clone();
        }
    }
    families.first().cloned().unwrap_or_else(|| "Cascadia Mono".into())
}

pub fn hex(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#')?;
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok(),
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

fn def_from(key: &str, args: &[Lit]) -> Option<Def> {
    let s = |i: usize| match args.get(i) {
        Some(Lit::Str(v)) => Some(v.clone()),
        _ => None,
    };
    let Some(Lit::Arr(look)) = args.get(2) else { return None };
    let (Some(Lit::Str(font)), Some(Lit::Num(lh)), Some(Lit::Str(cursor))) = (look.first(), look.get(1), look.get(2)) else { return None };
    let Some(Lit::Arr(ansi)) = args.get(6) else { return None };
    let ansi: Vec<u32> = ansi.iter().filter_map(|a| if let Lit::Str(v) = a { hex(v) } else { None }).collect();
    let ansi: [u32; 16] = ansi.try_into().ok()?;
    Some(Def {
        key: key.to_string(),
        label: s(0)?,
        tint: s(1)?,
        font: font.clone(),
        line_height: *lh as f32,
        cursor: cursor.clone(),
        bg_art: s(3)?,
        bg: hex(&s(4)?)?,
        fg: hex(&s(5)?)?,
        ansi,
        transparency: None,
        selection: default_selection(ansi[4]),
    })
}

fn parse(src: &str) -> Vec<Def> {
    let calls = Regex::new(r#"(?m)(?:^[ \t]*"?([\w-]+)"?:\s*|THEMES\.([\w-]+)\s*=\s*|THEMES\["([^"]+)"\]\s*=\s*)mkTheme\("#).unwrap();
    let mut out: Vec<Def> = Vec::new();
    for c in calls.captures_iter(src) {
        let key = c.get(1).or(c.get(2)).or(c.get(3)).unwrap().as_str();
        let mut r = Reader { s: src.as_bytes(), i: c.get(0).unwrap().end() };
        if let Some(d) = r.args().and_then(|a| def_from(key, &a)) {
            out.retain(|o| o.key != d.key);
            out.push(d);
        }
    }
    // Selections a theme sets after mkTheme: `THEMES.x.xterm.selectionBackground
    // = "#rrggbbaa";`, the alpha 0xff when it has none.
    let sel = Regex::new(r##"THEMES(?:\.([\w-]+)|\["([^"]+)"\])\.xterm\.selectionBackground\s*=\s*"#([0-9a-fA-F]{6})([0-9a-fA-F]{2})?";"##).unwrap();
    for c in sel.captures_iter(src) {
        let key = c.get(1).or(c.get(2)).unwrap().as_str();
        let rgb = u32::from_str_radix(&c[3], 16).unwrap();
        let a = c.get(4).map_or(0xff, |a| u32::from_str_radix(a.as_str(), 16).unwrap());
        if let Some(d) = out.iter_mut().find(|d| d.key == key) {
            d.selection = rgb << 8 | a;
        }
    }
    // The per-theme transparency table: `for (const [k, v] of
    // Object.entries({ ... })) { if (THEMES[k]) THEMES[k].transparency = v; }`.
    if let Some(end) = src.find("THEMES[k].transparency = v") {
        if let Some(start) = src[..end].rfind("Object.entries({") {
            let table = &src[start..end];
            let pairs = Regex::new(r#""?([\w-]+)"?:\s*(\d+)"#).unwrap();
            let t: HashMap<&str, u32> = pairs.captures_iter(table).filter_map(|c| Some((c.get(1)?.as_str(), c[2].parse().ok()?))).collect();
            for d in &mut out {
                d.transparency = t.get(d.key.as_str()).copied();
            }
        }
    }
    out
}

/// All the app's built-in themes, in the order it defines them.
pub fn builtin() -> &'static [Def] {
    static ALL: OnceLock<Vec<Def>> = OnceLock::new();
    ALL.get_or_init(|| parse(SOURCE))
}

/// custom_themes, as "custom-<index>": a built-in base with the user's
/// background, text, accent and font over it. A changed background drops
/// the base's art, which was matched to other colours.
pub fn custom(config: &Value) -> Vec<Def> {
    let all = builtin();
    let fallback = all.iter().find(|d| d.key == "one-dark").or(all.first());
    config["custom_themes"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, ct)| {
            let base = ct["base"].as_str().and_then(|b| all.iter().find(|d| d.key == b)).or(fallback)?;
            let mut d = base.clone();
            d.key = format!("custom-{i}");
            d.label = ct["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| format!("Custom {}", i + 1));
            if let Some(bg) = ct["bg"].as_str().and_then(hex) {
                d.bg = bg;
                d.bg_art = format!("linear-gradient(0deg, #{bg:06x}, #{bg:06x})");
            }
            if let Some(fg) = ct["fg"].as_str().and_then(hex) {
                d.fg = fg;
            }
            // registerCustomThemes makes it with mkTheme from the base's
            // colours, so the base's own selection override is not carried;
            // an accent then sets both the blue and the selection.
            d.selection = default_selection(d.ansi[4]);
            if let Some(a) = ct["accent"].as_str().and_then(hex) {
                d.ansi[4] = a;
                d.selection = default_selection(a);
            }
            if let Some(f) = ct["font"].as_str().filter(|f| !f.is_empty()) {
                d.font = f.to_string();
            }
            Some(d)
        })
        .collect()
}

/// The theme config.json names, as the app's applyTheme picks it: the
/// named one, "plain" when none is named, "one-dark" for a name it does
/// not have.
pub fn chosen(config: &Value) -> Def {
    let key = config["theme"].as_str().unwrap_or("plain");
    let customs = custom(config);
    let all = builtin();
    customs
        .iter()
        .chain(all.iter())
        .find(|d| d.key == key)
        .or_else(|| all.iter().find(|d| d.key == "one-dark"))
        .or(all.first())
        .cloned()
        .expect("main.ts defines themes")
}

/// The theme picker's groups, as the app's THEME_GROUPS (read from its
/// source): each label with its themes, then "Custom", then "Other" for any
/// the taxonomy missed, so nothing silently vanishes. `all` is (key, label).
pub fn grouped(all: &[(String, String)]) -> Vec<(String, Vec<(String, String)>)> {
    static TAXONOMY: OnceLock<Vec<(String, Vec<String>)>> = OnceLock::new();
    let taxonomy = TAXONOMY.get_or_init(|| {
        let start = SOURCE.find("const THEME_GROUPS").unwrap_or(0);
        let end = SOURCE[start..].find("];").map(|e| start + e).unwrap_or(SOURCE.len());
        Regex::new(r#"\["([^"]+)",\s*\[([^\]]*)\]\]"#)
            .unwrap()
            .captures_iter(&SOURCE[start..end])
            .map(|c| (c[1].to_string(), Regex::new(r#""([^"]+)""#).unwrap().captures_iter(&c[2]).map(|k| k[1].to_string()).collect()))
            .collect()
    });
    let find = |k: &str| all.iter().find(|(key, _)| key == k).cloned();
    let mut listed: Vec<String> = Vec::new();
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (label, keys) in taxonomy {
        let valid: Vec<(String, String)> = keys.iter().filter_map(|k| find(k)).collect();
        listed.extend(valid.iter().map(|(k, _)| k.clone()));
        if !valid.is_empty() {
            out.push((label.clone(), valid));
        }
    }
    let custom: Vec<(String, String)> = all.iter().filter(|(k, _)| k.starts_with("custom-")).cloned().collect();
    let other: Vec<(String, String)> = all.iter().filter(|(k, _)| !k.starts_with("custom-") && !listed.contains(k)).cloned().collect();
    for (label, list) in [("Custom", custom), ("Other", other)] {
        if !list.is_empty() {
            out.push((label.to_string(), list));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_follows_the_apps_taxonomy() {
        let all: Vec<(String, String)> = builtin().iter().map(|d| (d.key.clone(), d.label.clone())).chain([("custom-0".to_string(), "Mine".to_string())]).collect();
        let g = grouped(&all);
        assert_eq!(g[0].0, "Start here");
        assert_eq!(g[0].1[0].0, "plain");
        assert_eq!(g[1].0, "Accessibility");
        assert!(g.iter().any(|(l, ks)| l == "Classics" && ks.iter().any(|(k, _)| k == "dracula")));
        assert!(g.iter().any(|(l, ks)| l == "Custom" && ks[0].0 == "custom-0"));
        let n: usize = g.iter().map(|(_, ks)| ks.len()).sum();
        assert_eq!(n, all.len(), "every theme is in exactly one group");
    }
    use serde_json::json;

    fn get(key: &str) -> &'static Def {
        builtin().iter().find(|d| d.key == key).unwrap_or_else(|| panic!("no theme {key}"))
    }

    #[test]
    fn every_theme_of_the_app_is_read() {
        let all = builtin();
        assert!(all.len() >= 90, "only {} themes read", all.len());
        let calls = Regex::new(r"mkTheme\(").unwrap().find_iter(SOURCE).count();
        // The definition, and the custom-theme builder, are calls too.
        assert_eq!(all.len(), calls - 2, "a theme whose arguments are not all literals was skipped");
        assert_eq!(all[0].key, "plain", "the picker's first");
    }

    #[test]
    fn a_theme_reads_as_the_app_wrote_it() {
        let c = get("catppuccin");
        assert_eq!((c.label.as_str(), c.bg, c.fg, c.line_height, c.cursor.as_str()), ("Catppuccin Mocha", 0x1e1e2e, 0xcdd6f4, 1.2, "bar"));
        assert_eq!(c.ansi[0], 0x45475a);
        assert_eq!(c.ansi[15], 0xa6adc8);
        assert_eq!(c.font_family(), "Cascadia Mono");
        assert_eq!(c.art(), Some(ArtRef { url: "/backgrounds/catppuccin.png".into(), veil_top: 0.52, veil_bottom: 0.66 }));
        assert_eq!(get("plain").art(), None, "plain is flat");
        assert_eq!(get("plain").bg, 0x18191c);
        assert_eq!(get("solarized-light").tint, "black");
    }

    #[test]
    fn the_transparency_table_is_read() {
        assert_eq!(get("matrix").transparency, Some(80));
        assert_eq!(get("solarized-light").transparency, Some(75));
        assert_eq!(get("plain").transparency, None);
    }

    #[test]
    fn the_app_picks_as_the_app_does() {
        assert_eq!(chosen(&json!({})).key, "plain");
        assert_eq!(chosen(&json!({"theme": "dracula"})).key, "dracula");
        assert_eq!(chosen(&json!({"theme": "nope"})).key, "one-dark", "an unknown theme is One Dark, as applyTheme");
    }

    #[test]
    fn a_font_stack_falls_back_as_a_browsers_does() {
        let here = vec!["consolas".to_string(), "segoe ui".to_string()];
        assert_eq!(pick_family("'JetBrains Mono', Consolas, monospace", Some(&here)), "Consolas");
        assert_eq!(pick_family("\"Fira Code\", monospace", Some(&here)), "Consolas");
        assert_eq!(pick_family("Nope, Other", Some(&here)), "Nope");
        assert_eq!(pick_family("'JetBrains Mono', Consolas", None), "JetBrains Mono");
        assert_eq!(pick_family("system-ui, sans-serif", Some(&here)), "Segoe UI");
    }

    #[test]
    fn custom_themes_build_on_a_base() {
        let config = json!({"theme": "custom-1", "custom_themes": [
            {"name": "Mine", "base": "nord"},
            {"name": "", "base": "dracula", "bg": "#101010", "fg": "#eee", "accent": "#ff8800", "font": "Fira Code, monospace"}
        ]});
        let all = custom(&config);
        assert_eq!(all[0].label, "Mine");
        assert_eq!(all[0].art(), get("nord").art(), "an unchanged background keeps the base's art");
        let t = chosen(&config);
        assert_eq!((t.key.as_str(), t.label.as_str()), ("custom-1", "Custom 2"));
        assert_eq!((t.bg, t.fg, t.ansi[4]), (0x101010, 0xeeeeee, 0xff8800));
        assert_eq!(t.art(), None, "a changed background drops the art");
        assert_eq!(t.font_family(), "Fira Code");
        assert_eq!(t.line_height, get("dracula").line_height);
    }

    #[test]
    fn selections_are_the_apps() {
        // mkTheme's default, and the ones themes set after it.
        assert_eq!(get("bladerunner").selection, 0x45b8d855);
        assert_eq!(get("matrix").selection, 0x00ff6633);
        assert_eq!(get("nous").selection, 0x0471a935);
        // Every override in the app's source lands on its theme.
        let overrides = SOURCE.matches(".xterm.selectionBackground = \"").count();
        let set = builtin().iter().filter(|d| d.selection != default_selection(d.ansi[4])).count();
        assert!(overrides >= 15 && set == overrides, "{set} themes of {overrides} overrides");
        // A custom theme starts from the base's blue, not its override,
        // and an accent takes over both.
        let cfg = serde_json::json!({"custom_themes": [{"base": "matrix"}, {"base": "matrix", "accent": "#ff8800"}]});
        let c = custom(&cfg);
        assert_eq!(c[0].selection, default_selection(get("matrix").ansi[4]));
        assert_eq!(c[1].selection, 0xff880055);
    }
}
