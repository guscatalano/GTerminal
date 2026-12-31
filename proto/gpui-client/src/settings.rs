//! The settings page: the app's rows that the prototype honours, in the
//! app's groups and sections, with the app's own words - each row's title
//! is the app's, and its description is read out of src/main.ts by that
//! title, so the two pages cannot drift apart in what they say. A test
//! fails if the app has a row that is neither here nor listed as pending,
//! which makes this the feature checklist the plan asks for.
//!
//! Both clients keep their settings in the same config.json, so a change
//! here is a change in the app too. Choosing a default removes the key, as
//! the app's `config.x = undefined` does.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

const SOURCE: &str = include_str!("../../../src/main.ts");

/// How a choice is stored.
#[derive(Clone, Copy, Debug)]
pub enum Store {
    /// The value as a string; `unset` (the default) removes the key.
    Str { unset: &'static str },
    /// true when the value is `on`; `default` when the key is missing.
    Bool { on: &'static str, default: bool },
    /// The value as a number; "" removes the key.
    Num,
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Choice(&'static [(&'static str, &'static str)], Store),
    Number { min: i64, max: i64, default: i64 },
    /// Free text; empty removes the key.
    Text { placeholder: &'static str },
    /// Every theme, built-in and custom.
    Theme,
    /// A key combination, pressed or picked (the app's mkHotkeyPicker).
    Hotkey,
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub section: &'static str,
    pub title: &'static str,
    pub key: &'static str,
    pub kind: Kind,
}

const ON_OFF: &[(&str, &str)] = &[("on", "On"), ("off", "Off")];
const OFF_ON: &[(&str, &str)] = &[("off", "Off"), ("on", "On")];

/// The app's groups (SETTINGS_GROUPS): each a tab across the top.
pub const GROUPS: &[(&str, &[&str])] = &[
    ("Appearance", &["Appearance", "Tab titles", "AI titles", "Status bar", "Weather"]),
    ("Terminal", &["Keyboard and input", "Sessions"]),
    ("Window", &["Window"]),
    ("Remote control", &["Remote control"]),
    ("System", &["Updates", "Keyboard shortcuts", "Diagnostics", "About"]),
];

pub const ROWS: &[Row] = &[
    Row { section: "Appearance", title: "Theme", key: "theme", kind: Kind::Theme },
    Row {
        section: "Appearance",
        title: "Font",
        key: "font_family",
        kind: Kind::Choice(
            &[
                ("", "Theme default"),
                ("\"Cascadia Mono\", Consolas, monospace", "Cascadia Mono"),
                ("\"Cascadia Code\", \"Cascadia Mono\", monospace", "Cascadia Code"),
                ("Consolas, monospace", "Consolas"),
                ("\"Lucida Console\", monospace", "Lucida Console"),
                ("\"Courier New\", monospace", "Courier New"),
            ],
            Store::Str { unset: "" },
        ),
    },
    Row { section: "Appearance", title: "Font size", key: "font_size", kind: Kind::Number { min: 9, max: 24, default: 14 } },
    Row {
        section: "Appearance",
        title: "Line height",
        key: "line_height",
        kind: Kind::Choice(&[("", "Theme default"), ("1", "1.0"), ("1.1", "1.1"), ("1.2", "1.2"), ("1.3", "1.3"), ("1.4", "1.4")], Store::Num),
    },
    Row {
        section: "Appearance",
        title: "Cursor style",
        key: "cursor_style",
        kind: Kind::Choice(&[("", "Theme default"), ("bar", "Bar"), ("block", "Block"), ("underline", "Underline")], Store::Str { unset: "" }),
    },
    Row { section: "Appearance", title: "Tab width (px)", key: "tab_width", kind: Kind::Number { min: 110, max: 400, default: 220 } },
    Row { section: "Appearance", title: "Cursor blink", key: "cursor_blink", kind: Kind::Choice(&[("on", "On"), ("off", "Off")], Store::Bool { on: "on", default: true }) },
    Row {
        section: "Appearance",
        title: "Background",
        key: "bg_style",
        kind: Kind::Choice(
            &[("theme", "Theme default"), ("none", "Plain color"), ("aurora", "Aurora"), ("nebula", "Nebula"), ("grid", "Synth grid"), ("custom", "Custom image")],
            Store::Str { unset: "theme" },
        ),
    },
    Row { section: "Appearance", title: "Background image", key: "bg_image", kind: Kind::Text { placeholder: "C:\\path\\to\\image.jpg or https://…" } },
    Row { section: "Appearance", title: "Background dim (%)", key: "bg_dim", kind: Kind::Number { min: 0, max: 95, default: 50 } },
    Row { section: "Appearance", title: "Background transparency (%)", key: "bg_transparency", kind: Kind::Number { min: 0, max: 100, default: 100 } },
    Row { section: "Appearance", title: "Decoration gutter", key: "overview_ruler", kind: Kind::Choice(&[("on", "Show"), ("off", "Hide")], Store::Bool { on: "on", default: true }) },
    Row { section: "Appearance", title: "Hide button on tabs", key: "tab_hide_button", kind: Kind::Choice(&[("on", "Show"), ("off", "Hide")], Store::Bool { on: "on", default: true }) },
    Row {
        section: "Window",
        title: "Window engine",
        key: "window_engine",
        kind: Kind::Choice(&[("classic", "Classic"), ("gpui", "New (GPU)")], Store::Str { unset: "classic" }),
    },
    Row {
        section: "Window",
        title: "When you close",
        key: "close_action",
        kind: Kind::Choice(
            &[("hide", "Hide to tray"), ("keep", "Keep them running"), ("remember", "Close but remember"), ("close", "Close them")],
            Store::Str { unset: "\u{0}" },
        ),
    },
    Row { section: "Window", title: "Confirm before closing", key: "close_confirm", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Window", title: "Ask which terminals to restore", key: "restore_prompt", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Window", title: "Ask when more than", key: "restore_prompt_at", kind: Kind::Number { min: 1, max: 50, default: 3 } },
    Row { section: "Window", title: "Summon animation", key: "summon_animation", kind: Kind::Choice(&[("fade", "Fade"), ("none", "Instant")], Store::Str { unset: "fade" }) },
    Row { section: "Window", title: "Summon hotkey", key: "summon_hotkey", kind: Kind::Hotkey },
    Row { section: "Keyboard and input", title: "Ctrl+F finds", key: "ctrl_f_find", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Keyboard and input", title: "Agent status", key: "agent_status", kind: Kind::Choice(OFF_ON, Store::Bool { on: "on", default: false }) },
    Row { section: "Keyboard and input", title: "Say when a long command finishes", key: "notify_done", kind: Kind::Choice(OFF_ON, Store::Bool { on: "on", default: false }) },
    Row { section: "Keyboard and input", title: "…after this long", key: "notify_after_seconds", kind: Kind::Number { min: 5, max: 3600, default: 30 } },
    Row {
        section: "Keyboard and input",
        title: "…even when you are looking at it",
        key: "notify_when_focused",
        kind: Kind::Choice(&[("off", "Only when away"), ("on", "Always")], Store::Bool { on: "on", default: false }),
    },
    Row { section: "Keyboard and input", title: "Clickable file paths", key: "file_links", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Keyboard and input", title: "…opened with", key: "editor_command", kind: Kind::Text { placeholder: "code -g {file}:{line}:{col}" } },
    // Stored for the app's sake, as the app's own description says: Windows
    // drops pictures on the way to the window, so neither draws one.
    Row { section: "Keyboard and input", title: "Pictures in the terminal", key: "images", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: false }) },
    Row { section: "Keyboard and input", title: "…and how much to keep", key: "images_storage_mb", kind: Kind::Number { min: 1, max: 256, default: 32 } },
    Row { section: "Keyboard and input", title: "Copy on select", key: "copy_on_select", kind: Kind::Choice(OFF_ON, Store::Bool { on: "on", default: false }) },
    Row {
        section: "Keyboard and input",
        title: "Right-click",
        key: "right_click",
        kind: Kind::Choice(&[("menu", "Menu"), ("paste", "Copy / paste")], Store::Str { unset: "\u{0}" }),
    },
    Row { section: "Keyboard and input", title: "Ctrl+V pastes", key: "ctrl_v_paste", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Keyboard and input", title: "Warn before big pastes", key: "paste_warn", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Keyboard and input", title: "Warn at (lines)", key: "paste_warn_lines", kind: Kind::Number { min: 2, max: 200, default: 3 } },
    Row { section: "Keyboard and input", title: "Warn at (characters)", key: "paste_warn_chars", kind: Kind::Number { min: 100, max: 100000, default: 2000 } },
    Row { section: "Keyboard and input", title: "Clickable links", key: "clickable_links", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row {
        section: "Keyboard and input",
        title: "Terminal bell",
        key: "bell",
        kind: Kind::Choice(&[("audible", "Beep"), ("visual", "Flash"), ("none", "Silent")], Store::Str { unset: "\u{0}" }),
    },
    Row { section: "Weather", title: "Postcode", key: "weather_zip", kind: Kind::Text { placeholder: "none — nothing is requested" } },
    Row { section: "Weather", title: "Country", key: "weather_country", kind: Kind::Text { placeholder: "us" } },
    Row { section: "Weather", title: "Units", key: "weather_fahrenheit", kind: Kind::Choice(&[("f", "Fahrenheit, mph"), ("c", "Celsius, km/h")], Store::Bool { on: "f", default: true }) },
    Row { section: "Status bar", title: "Status bar", key: "status_bar", kind: Kind::Choice(ON_OFF, Store::Bool { on: "on", default: true }) },
    Row { section: "Status bar", title: "Refresh (ms)", key: "status_interval_ms", kind: Kind::Number { min: 250, max: 60000, default: 2000 } },
    Row {
        section: "Tab titles",
        title: "Title style",
        key: "title_mode",
        kind: Kind::Choice(
            &[
                ("smart", "Smart (program · folder, then directory)"),
                ("dir", "Directory name"),
                ("program", "Running program"),
                ("shelltitle", "Shell-reported title"),
                ("custom", "Custom template"),
            ],
            Store::Str { unset: "smart" },
        ),
    },
    Row { section: "Tab titles", title: "Custom template", key: "title_template", kind: Kind::Text { placeholder: "{program} · {folder}" } },
    Row { section: "AI titles", title: "API endpoint", key: "ai_base_url", kind: Kind::Text { placeholder: "blank = disabled" } },
    Row { section: "AI titles", title: "API flavor", key: "ai_flavor", kind: Kind::Choice(&[("anthropic", "Anthropic-compatible"), ("openai", "OpenAI-compatible")], Store::Str { unset: "anthropic" }) },
    Row { section: "AI titles", title: "API key", key: "ai_api_key", kind: Kind::Text { placeholder: "optional" } },
    Row { section: "AI titles", title: "Model", key: "ai_model", kind: Kind::Text { placeholder: "claude-opus-5" } },
    Row { section: "AI titles", title: "Auto-titles", key: "ai_auto_titles", kind: Kind::Choice(&[("off", "Off"), ("on", "On")], Store::Bool { on: "on", default: false }) },
    Row {
        section: "Sessions",
        title: "Default shell",
        key: "default_shell",
        kind: Kind::Choice(
            &[
                ("auto", "Auto (PowerShell 7, fallback Windows PowerShell)"),
                ("pwsh", "PowerShell 7"),
                ("powershell", "Windows PowerShell"),
                ("cmd", "Command Prompt"),
                ("wsl", "WSL (default distro)"),
            ],
            Store::Str { unset: "auto" },
        ),
    },
    // The predictor itself is the daemon's (gterminal-core): it reads this
    // when it starts a PowerShell, so a new tab takes the change.
    Row {
        section: "Sessions",
        title: "Autocomplete suggestions",
        key: "prediction",
        kind: Kind::Choice(
            &[
                ("shell", "Shell default"),
                ("inline", "Smart inline (history + GTerminal)"),
                ("list", "Smart dropdown (history + GTerminal)"),
                ("plugin-inline", "GTerminal only — inline"),
                ("plugin-list", "GTerminal only — dropdown"),
                ("off", "Off"),
            ],
            Store::Str { unset: "shell" },
        ),
    },
    Row { section: "Sessions", title: "Default directory", key: "default_cwd", kind: Kind::Text { placeholder: "blank = home directory" } },
    Row { section: "Sessions", title: "Keep history (days)", key: "history_days", kind: Kind::Number { min: 0, max: 365, default: 14 } },
    Row { section: "Sessions", title: "Undo window (minutes)", key: "grace_minutes", kind: Kind::Number { min: 0, max: 120, default: 5 } },
    Row {
        section: "Diagnostics",
        title: "Log what this window does",
        key: "ui_log",
        kind: Kind::Choice(&[("errors", "Errors only"), ("full", "Everything"), ("off", "Nothing")], Store::Str { unset: "errors" }),
    },
];

/// Rows the window draws itself, in the Updates section, being status
/// rather than a setting.
#[allow(dead_code)]
pub const DRAWN: &[&str] = &[
    "Custom themes",
    "Claude Code hooks",
    "Hermes Agent hooks",
    "Templates",
    "Where the logs are",
    "Items",
    "Performance counters",
    "Command items",
    "Workspaces",
    "This build",
    "Update reminder",
    "Updating",
    "Remote control",
    "Reachable from",
    "Port",
    "Address to open",
    "Access token",
    "Typing from the page",
    "Encryption",
    "Pairing from a device",
    "Devices waiting to connect",
    "Connected now",
];

/// The app's rows the prototype does not have yet, and why: the checklist.
#[allow(dead_code)]
pub const PENDING: &[(&str, &str)] = &[

    ("Update automatically", "installing stays the app's: the prototype only tells"),
    ("Versions", "installing stays the app's: the prototype only tells"),
    ("Renderer", "WebGL or DOM is the app's choice; the prototype has one renderer"),


    ("Rendering engine", "about the WebView2 engine, which the prototype does not use"),
    ("Warn about an old engine", "about the WebView2 engine, which the prototype does not use"),
];

/// A section's rows in the order the app's page has them (its source,
/// read at build time), whatever order ROWS lists them in.
pub fn in_app_order(rows: &mut [&Row]) {
    static AT: OnceLock<HashMap<String, usize>> = OnceLock::new();
    let at = AT.get_or_init(|| descriptions().iter().enumerate().map(|(i, (t, _))| (t.clone(), i)).collect());
    rows.sort_by_key(|r| at.get(r.title).copied().unwrap_or(usize::MAX));
}

/// Every settingRow title in the app, in page order.
#[allow(dead_code)]
pub fn app_titles() -> Vec<String> {
    descriptions().iter().map(|(t, _)| t.clone()).collect()
}

/// Each app row's title and description, read from main.ts: the first two
/// arguments of every settingRow call, when they are plain strings (joined
/// with +). A description built at run time reads as empty.
pub fn descriptions() -> &'static Vec<(String, String)> {
    static ALL: OnceLock<Vec<(String, String)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out = Vec::new();
        let s = SOURCE.as_bytes();
        let mut from = 0;
        while let Some(at) = SOURCE[from..].find("settingRow(") {
            let mut i = from + at + "settingRow(".len();
            from = i;
            let Some(title) = string_at(s, &mut i) else { continue };
            skip_ws(s, &mut i);
            if s.get(i) != Some(&b',') {
                continue;
            }
            i += 1;
            let mut desc = String::new();
            while let Some(part) = string_at(s, &mut i) {
                desc.push_str(&part);
                skip_ws(s, &mut i);
                if s.get(i) == Some(&b'+') {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push((title, desc));
        }
        out
    })
}

fn skip_ws(s: &[u8], i: &mut usize) {
    while *i < s.len() && s[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

/// A string literal at `i` (any quote, no interpolation), moving past it.
fn string_at(s: &[u8], i: &mut usize) -> Option<String> {
    skip_ws(s, i);
    let q = *s.get(*i)?;
    if !matches!(q, b'"' | b'\'' | b'`') {
        return None;
    }
    let mut j = *i + 1;
    let mut out = Vec::new();
    while let Some(&b) = s.get(j) {
        j += 1;
        match b {
            b'\\' => {
                let e = *s.get(j)?;
                j += 1;
                out.push(match e {
                    b'n' => b'\n',
                    other => other,
                });
            }
            b'$' if q == b'`' && s.get(j) == Some(&b'{') => return None,
            _ if b == q => {
                *i = j;
                return String::from_utf8(out).ok();
            }
            _ => out.push(b),
        }
    }
    None
}

pub fn description(title: &str) -> &'static str {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    let map = MAP.get_or_init(|| descriptions().iter().cloned().collect());
    map.get(title).map(String::as_str).unwrap_or("")
}

pub fn group_of(section: &str) -> &'static str {
    GROUPS.iter().find(|(_, s)| s.contains(&section)).map(|(g, _)| *g).unwrap_or("Other")
}

/// Rows the app shows only when another setting makes them mean
/// something: the picture's path with a custom background, the template
/// with a custom title style.
pub fn shown(row: &Row, config: &Value) -> bool {
    match row.key {
        "bg_image" => config["bg_style"].as_str() == Some("custom"),
        "title_template" => config["title_mode"].as_str() == Some("custom"),
        _ => true,
    }
}

/// The row's current value as its control's value.
pub fn value(row: &Row, config: &Value, theme_default: &str) -> String {
    let v = &config[row.key];
    match row.kind {
        Kind::Choice(opts, Store::Str { unset }) => match v.as_str() {
            Some(s) if opts.iter().any(|(o, _)| *o == s) => s.to_string(),
            _ if unset != "\u{0}" => unset.to_string(),
            // A setting with no unset value: the app's own default.
            _ => match row.key {
                "close_action" => "remember".into(),
                "right_click" => "menu".into(),
                "bell" => "none".into(),
                _ => opts[0].0.to_string(),
            },
        },
        Kind::Choice(opts, Store::Bool { on, default }) => {
            let b = v.as_bool().unwrap_or(default);
            let off = opts.iter().find(|(o, _)| *o != on).map(|(o, _)| *o).unwrap_or("off");
            if b { on.to_string() } else { off.to_string() }
        }
        Kind::Choice(_, Store::Num) => v.as_f64().map(|n| n.to_string()).unwrap_or_default(),
        Kind::Number { default, .. } => v.as_i64().unwrap_or(if row.key == "bg_transparency" { theme_default.parse().unwrap_or(default) } else { default }).to_string(),
        Kind::Text { .. } | Kind::Hotkey => v.as_str().unwrap_or_default().to_string(),
        Kind::Theme => v.as_str().unwrap_or("plain").to_string(),
    }
}

/// config.json with the row set to `choice`, as the app's onChange writes
/// it: a default removes the key.
pub fn set(row: &Row, config: &Value, choice: &str) -> Value {
    let mut c = if config.is_object() { config.clone() } else { json!({}) };
    let obj = c.as_object_mut().unwrap();
    let put = match row.kind {
        Kind::Choice(_, Store::Str { unset }) => (choice != unset).then(|| json!(choice)),
        Kind::Choice(_, Store::Bool { on, .. }) => Some(json!(choice == on)),
        Kind::Choice(_, Store::Num) => choice.parse::<f64>().ok().map(|n| json!(n)),
        Kind::Number { min, max, .. } => Some(json!(choice.trim().parse::<i64>().unwrap_or(min).clamp(min, max))),
        Kind::Text { .. } | Kind::Hotkey => Some(choice.trim()).filter(|s| !s.is_empty()).map(|s| json!(s)),
        Kind::Theme => Some(json!(choice)),
    };
    match put {
        Some(v) => {
            obj.insert(row.key.to_string(), v);
        }
        None => {
            obj.remove(row.key);
        }
    }
    c
}

/// Whether a search finds the row, as the app's filterSettings: the row's
/// own text (title, description and its control's labels) with its section
/// and group, any case.
pub fn matches(row: &Row, query: &str, labels: &[String]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let text = format!("{} {} {} {} {}", row.title, description(row.title), labels.join(" "), row.section, group_of(row.section)).to_lowercase();
    text.contains(&q)
}

/// The labels a row's control shows.
pub fn labels(row: &Row, themes: &[(String, String)]) -> Vec<String> {
    match row.kind {
        Kind::Choice(opts, _) => opts.iter().map(|(_, l)| l.to_string()).collect(),
        Kind::Theme => themes.iter().map(|(_, l)| l.clone()).collect(),
        _ => Vec::new(),
    }
}

#[allow(dead_code)]
/// Where a click on the gear goes: Updates when the gear carries the
/// update dot, the top otherwise (the app's gearTarget).
pub fn gear_target(has_update: bool) -> Option<&'static str> {
    has_update.then_some("Updates")
}

/// The combinations Windows keeps to itself and never lets the page see
/// (Alt+Space opens a window's system menu): chosen, not pressed, as the
/// app's list.
pub const HOTKEY_PRESETS: &[(&str, &str)] = &[
    ("Alt+Space", "Alt+Space"),
    ("Control+Backquote", "Ctrl+`"),
    ("Alt+Backquote", "Alt+`"),
    ("Control+Shift+Backquote", "Ctrl+Shift+`"),
    ("F12", "F12"),
    ("Control+Alt+T", "Ctrl+Alt+T"),
    ("Super+Backquote", "Win+`"),
];

/// The line under Postcode, as the app's: where a postcode goes, or that a
/// blank one asks nothing.
pub fn postcode_state(zip: &str) -> &'static str {
    if zip.trim().is_empty() {
        "Blank: nothing is requested, and the two items show a prompt instead of a reading."
    } else {
        "Looked up through Zippopotam, then Open-Meteo for the forecast and air quality. No account, no API key, and nothing goes to the developer."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_drawn_in_the_apps_order() {
        let app = app_titles();
        let mut rows: Vec<&Row> = ROWS.iter().filter(|r| r.section == "Keyboard and input").collect();
        in_app_order(&mut rows);
        let titles: Vec<&str> = rows.iter().map(|r| r.title).collect();
        let expect: Vec<&str> = app.iter().map(String::as_str).filter(|t| titles.contains(t)).collect();
        assert_eq!(titles, expect);
        let opened = titles.iter().position(|t| *t == "…opened with").unwrap();
        assert_eq!(titles[opened + 1], "Pictures in the terminal");
        assert_eq!(titles[opened + 3], "Copy on select");
    }

    #[test]
    fn postcode_says_where_it_goes() {
        assert!(postcode_state("  ").starts_with("Blank: nothing is requested"));
        assert!(postcode_state("10001").starts_with("Looked up through Zippopotam"));
    }

    fn row(title: &str) -> &'static Row {
        ROWS.iter().find(|r| r.title == title).unwrap()
    }

    #[test]
    fn every_app_row_is_here_or_pending() {
        let app = app_titles();
        assert!(app.len() >= 70, "only {} rows read from main.ts", app.len());
        let drawn = |t: &str| DRAWN.contains(&t);
        let missing: Vec<&String> = app.iter().filter(|t| !ROWS.iter().any(|r| r.title == *t) && !PENDING.iter().any(|(p, _)| p == t) && !drawn(t)).collect();
        assert!(missing.is_empty(), "the app's rows neither here nor pending: {missing:?}");
        for t in &app {
            let here = ROWS.iter().any(|r| r.title == t);
            let pending = PENDING.iter().any(|(p, _)| p == t);
            assert!(!(here && pending), "\"{t}\" is both");
        }
        for r in ROWS {
            assert!(app.iter().any(|t| t == r.title), "\"{}\" is not a row of the app's page any more", r.title);
            assert!(GROUPS.iter().any(|(_, s)| s.contains(&r.section)), "{} has no group", r.section);
        }
        for (p, _) in PENDING {
            assert!(app.iter().any(|t| t == p), "pending \"{p}\" is not a row of the app's page any more");
        }
    }

    #[test]
    fn the_words_are_the_apps() {
        assert_eq!(description("Font"), "Overrides the theme's font for all terminals.");
        assert!(description("When you close").starts_with("What the × does with your terminals."));
        assert!(description("Window engine").starts_with("Which window GTerminal opens."), "inside an if, still read");
        assert!(description("Terminal bell").ends_with("instead of making a sound."), "joined across + lines");
        assert_eq!(group_of("Keyboard and input"), "Terminal");
    }

    #[test]
    fn a_default_removes_the_key_as_the_app_does() {
        let c = json!({"bg_style": "custom", "title_mode": "dir", "x": 1});
        assert!(set(row("Background"), &c, "theme").get("bg_style").is_none());
        assert_eq!(set(row("Background"), &c, "none")["bg_style"], "none");
        assert!(set(row("Title style"), &c, "smart").get("title_mode").is_none());
        assert_eq!(set(row("Ctrl+V pastes"), &c, "off")["ctrl_v_paste"], false);
        assert_eq!(set(row("Line height"), &c, "1.2")["line_height"], 1.2);
        assert!(set(row("Line height"), &json!({"line_height": 1.2}), "").get("line_height").is_none());
        assert_eq!(set(row("Font size"), &c, "99")["font_size"], 24, "clamped as mkNumber clamps");
        assert_eq!(set(row("Font size"), &c, "x")["font_size"], 9, "nonsense is the minimum, as the app's");
        assert!(set(row("…opened with"), &json!({"editor_command": "vim"}), "  ").get("editor_command").is_none());
        assert_eq!(set(row("Theme"), &c, "dracula")["x"], 1, "the rest is kept");
    }

    #[test]
    fn values_read_with_the_apps_defaults() {
        assert_eq!(value(row("Ctrl+V pastes"), &json!({}), ""), "on");
        assert_eq!(value(row("Say when a long command finishes"), &json!({}), ""), "off");
        assert_eq!(value(row("When you close"), &json!({}), ""), "remember");
        assert_eq!(value(row("Window engine"), &json!({}), ""), "classic");
        assert_eq!(value(row("Window engine"), &json!({"window_engine": "gpui"}), ""), "gpui");
        assert_eq!(value(row("When you close"), &json!({"close_action": "hide"}), ""), "hide");
        assert_eq!(value(row("Font size"), &json!({}), ""), "14");
        assert_eq!(value(row("Background transparency (%)"), &json!({}), "80"), "80", "the theme's own");
        assert_eq!(value(row("Theme"), &json!({}), ""), "plain");
    }

    #[test]
    fn search_finds_as_the_app_does() {
        let none: Vec<String> = Vec::new();
        assert!(matches(row("Font size"), "", &none));
        assert!(matches(row("Font size"), "FONT", &none));
        assert!(matches(row("Ctrl+F finds"), "terminal", &none), "by its group");
        assert!(matches(row("Right-click"), "copy / paste", &labels(row("Right-click"), &[])), "by its control's labels");
        assert!(!matches(row("Font size"), "weather", &none));
    }

    #[test]
    fn the_gear_goes_to_updates_when_one_is_waiting() {
        assert_eq!(gear_target(true), Some("Updates"));
        assert_eq!(gear_target(false), None);
    }
}
