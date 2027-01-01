//! The window's chrome as the app draws it: its colours (styles.css's
//! :root, every one a mix of the theme's background toward its tint), the
//! title-bar icons (index.html's SVGs, served to gpui as assets), what a
//! tab wears for the program in it and its shell (main.ts's iconFor and
//! setShellBadge), and which shells the new-tab menu offers.

use gpui::{AssetSource, Result as GpuiResult, SharedString};
use regex::Regex;
use std::borrow::Cow;
use std::sync::OnceLock;

/// `color-mix(in srgb, a p%, b)`: p of `a`, the rest `b`.
pub fn mix(a: u32, p: f32, b: u32) -> u32 {
    let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32;
    let one = |s: u32| ((ch(a, s) * p + ch(b, s) * (1.0 - p)).round() as u32).min(255) << s;
    one(16) | one(8) | one(0)
}

/// An agent waiting for you, the app's --wait: orange, told from the
/// accent's blue by lightness as well as hue.
pub const WAIT: u32 = 0xe5a03e;

/// The app's chrome colours for a theme (styles.css :root).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub bar: u32,
    pub sidebar: u32,
    pub hover: u32,
    pub panel: u32,
    pub panel2: u32,
    pub border: u32,
    pub border2: u32,
    pub text: u32,
    pub muted: u32,
    pub muted2: u32,
    pub accent: u32,
    pub danger: u32,
}

pub fn colors(bg: u32, fg: u32, tint_white: bool, accent: u32, danger: u32) -> Colors {
    let tint = if tint_white { 0xffffff } else { 0x000000 };
    Colors {
        bar: mix(bg, 0.94, tint),
        sidebar: mix(bg, 0.97, tint),
        hover: mix(bg, 0.89, tint),
        panel: mix(bg, 0.85, tint),
        panel2: mix(bg, 0.78, tint),
        border: mix(bg, 0.82, tint),
        border2: mix(bg, 0.72, tint),
        text: fg,
        muted: mix(fg, 0.62, bg),
        muted2: mix(fg, 0.42, bg),
        accent,
        danger,
    }
}

/// The title-bar icons, index.html's own SVGs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    NewTab,
    Split,
    Restore,
    History,
    Shortcuts,
    Settings,
    Zen,
    ZenExit,
    Min,
    Max,
    Close,
    /// The restore spinner: its track, and the arc that turns on it.
    Ring,
    Arc,
}

impl Icon {
    pub const ALL: [Icon; 14] = [Icon::Sidebar, Icon::NewTab, Icon::Split, Icon::Restore, Icon::History, Icon::Shortcuts, Icon::Settings, Icon::Zen, Icon::ZenExit, Icon::Min, Icon::Max, Icon::Close, Icon::Ring, Icon::Arc];

    pub fn path(self) -> &'static str {
        match self {
            Icon::Sidebar => "icons/sidebar.svg",
            Icon::NewTab => "icons/newtab.svg",
            Icon::Split => "icons/split.svg",
            Icon::Restore => "icons/restore.svg",
            Icon::History => "icons/history.svg",
            Icon::Shortcuts => "icons/shortcuts.svg",
            Icon::Settings => "icons/settings.svg",
            Icon::Zen => "icons/zen.svg",
            Icon::ZenExit => "icons/zen-exit.svg",
            Icon::Min => "icons/min.svg",
            Icon::Max => "icons/max.svg",
            Icon::Close => "icons/close.svg",
            Icon::Ring => "icons/ring.svg",
            Icon::Arc => "icons/arc.svg",
        }
    }

    /// The SVG, with currentColor made black: gpui draws an svg as a mask
    /// in the element's text colour, so only its shape counts.
    pub fn svg(self) -> &'static str {
        match self {
            Icon::Sidebar => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5"/><line x1="6" y1="2.75" x2="6" y2="13.25"/></svg>"##,
            Icon::NewTab => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round"><line x1="8" y1="3" x2="8" y2="13"/><line x1="3" y1="8" x2="13" y2="8"/></svg>"##,
            Icon::Split => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linejoin="round"><rect x="2" y="2.75" width="12" height="10.5" rx="1.5"/><line x1="8" y1="2.75" x2="8" y2="13.25"/></svg>"##,
            Icon::Restore => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.75 6.5 A 5.6 5.6 0 1 1 2.4 9.6"/><polyline points="2.75 3.2 2.75 6.5 6.05 6.5"/></svg>"##,
            Icon::History => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.75"/><polyline points="8 4.75 8 8 10.5 9.5"/></svg>"##,
            Icon::Shortcuts => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="1.5" y="4" width="13" height="8" rx="1.5"/><line x1="4" y1="6.6" x2="4.01" y2="6.6"/><line x1="6.4" y1="6.6" x2="6.41" y2="6.6"/><line x1="8.8" y1="6.6" x2="8.81" y2="6.6"/><line x1="11.2" y1="6.6" x2="11.21" y2="6.6"/><line x1="5.2" y1="9.4" x2="10.8" y2="9.4"/></svg>"##,
            Icon::Settings => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round"><line x1="2.5" y1="4.5" x2="13.5" y2="4.5"/><line x1="2.5" y1="8" x2="13.5" y2="8"/><line x1="2.5" y1="11.5" x2="13.5" y2="11.5"/><circle cx="10.2" cy="4.5" r="1.9" fill="#000" stroke="none"/><circle cx="5.6" cy="8" r="1.9" fill="#000" stroke="none"/><circle cx="9.2" cy="11.5" r="1.9" fill="#000" stroke="none"/></svg>"##,
            Icon::Zen => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polyline points="2.5 5.5 2.5 2.5 5.5 2.5"/><polyline points="10.5 2.5 13.5 2.5 13.5 5.5"/><polyline points="13.5 10.5 13.5 13.5 10.5 13.5"/><polyline points="5.5 13.5 2.5 13.5 2.5 10.5"/></svg>"##,
            Icon::ZenExit => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polyline points="5.5 2.5 5.5 5.5 2.5 5.5"/><polyline points="13.5 5.5 10.5 5.5 10.5 2.5"/><polyline points="10.5 13.5 10.5 10.5 13.5 10.5"/><polyline points="2.5 10.5 5.5 10.5 5.5 13.5"/></svg>"##,
            Icon::Min => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round"><line x1="3.5" y1="8" x2="12.5" y2="8"/></svg>"##,
            Icon::Max => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.3" stroke-linejoin="round"><rect x="3.75" y="3.75" width="8.5" height="8.5" rx="1"/></svg>"##,
            Icon::Close => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round"><line x1="4" y1="4" x2="12" y2="12"/><line x1="12" y1="4" x2="4" y2="12"/></svg>"##,
            // A 30 px circle with a 3 px border, as .restore-spinner; the
            // arc is its border-top, a quarter of it.
            Icon::Ring => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 30" fill="none" stroke="#000" stroke-width="3"><circle cx="15" cy="15" r="13.5"/></svg>"##,
            Icon::Arc => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 30" fill="none" stroke="#000" stroke-width="3"><path d="M5.45 5.45 A 13.5 13.5 0 0 1 24.55 5.45"/></svg>"##,
        }
    }

    /// index.html's title for its button.
    pub fn tooltip(self) -> &'static str {
        match self {
            Icon::Sidebar => "Toggle session sidebar (Ctrl+Shift+B)",
            Icon::NewTab => "New tab (Ctrl+Shift+T) — right-click for templates and shells",
            Icon::Split => "Split the terminal (Ctrl+Shift+D) — right-click to split downwards",
            Icon::Restore => "Restore a detached session (Ctrl+Shift+Z)",
            Icon::History => "Session history — transcripts of past sessions",
            Icon::Shortcuts => "Keyboard shortcuts (Ctrl+Shift+/ or F1)",
            Icon::Settings => "Settings",
            Icon::Zen => "Full screen (F11) — terminal only, everything else hidden",
            Icon::ZenExit => "Exit full screen — drag to reposition",
            Icon::Min => "Minimize",
            Icon::Max => "Maximize / restore",
            Icon::Close => "Close window — sessions keep running",
            Icon::Ring | Icon::Arc => "",
        }
    }
}

/// The icons, to gpui.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> GpuiResult<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL.iter().find(|i| i.path() == path).map(|i| Cow::Borrowed(i.svg().as_bytes())))
    }

    fn list(&self, path: &str) -> GpuiResult<Vec<SharedString>> {
        Ok(Icon::ALL.iter().map(|i| i.path()).filter(|p| p.starts_with(path)).map(SharedString::from).collect())
    }
}

/// The emoji for what runs in a session (main.ts ICON_RULES / iconFor):
/// the first rule any program matches, ⚙️ for a program none does, and
/// nothing at a bare shell.
pub fn icon_for(running: &[String]) -> &'static str {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    static SHELLS: OnceLock<Regex> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        [
            (r"(?i)^claude", "✳️"),
            (r"(?i)^(vim|nvim|nano|emacs|hx)$", "📝"),
            (r"(?i)^python", "🐍"),
            (r"(?i)^(node|bun|deno)$", "🟩"),
            (r"(?i)^(cargo|rustc)$", "🦀"),
            (r"(?i)^docker", "🐳"),
            (r"(?i)^(ssh|curl|wget|ping)$", "🌐"),
            (r"(?i)^git", "🌿"),
            (r"(?i)^(npm|pnpm|yarn|vite)$", "📦"),
            (r"(?i)^(dotnet|msbuild)$", "🟪"),
            (r"(?i)^(cl|gcc|clang|cmake|make|ninja|link)$", "🔨"),
        ]
        .into_iter()
        .map(|(r, i)| (Regex::new(r).unwrap(), i))
        .collect()
    });
    let shells = SHELLS.get_or_init(|| Regex::new(r"(?i)^(pwsh|powershell|cmd|conhost|wsl|bash)$").unwrap());
    let progs: Vec<&String> = running.iter().filter(|n| !shells.is_match(n)).collect();
    for (re, icon) in rules {
        if progs.iter().any(|n| re.is_match(n)) {
            return icon;
        }
    }
    if progs.is_empty() { "" } else { "⚙️" }
}

/// The badge for a session's shell (setShellBadge): ">_" for cmd, "PS"
/// for anything else, with its colour and its tooltip.
pub fn shell_badge(shell: &str) -> (&'static str, u32, &'static str) {
    if shell.eq_ignore_ascii_case("cmd") {
        (">_", 0x4a4a52, "Command Prompt")
    } else {
        ("PS", 0x2671be, "PowerShell")
    }
}

/// The new-tab menu's shells (SHELL_CHOICES without "auto"), WSL only
/// where a distro is there to start.
pub fn shell_choices(wsl: bool) -> Vec<(&'static str, &'static str)> {
    [("pwsh", "PowerShell 7"), ("powershell", "Windows PowerShell"), ("cmd", "Command Prompt"), ("wsl", "WSL (default distro)")]
        .into_iter()
        .filter(|(v, _)| wsl || *v != "wsl")
        .collect()
}

/// The app's wsl_list_has_distro: `wsl --list --quiet` answers in UTF-16,
/// and any name at all is a distro.
pub fn wsl_list_has_distro(ok: bool, stdout: &[u8]) -> bool {
    if !ok {
        return false;
    }
    let units: Vec<u16> = stdout.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).chars().any(|c| c.is_alphanumeric())
}

/// Asked once, off the UI thread: is there a WSL distro.
pub fn wsl_available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        use std::os::windows::process::CommandExt;
        match std::process::Command::new("wsl.exe").args(["--list", "--quiet"]).creation_flags(0x0800_0000).output() {
            Ok(o) => wsl_list_has_distro(o.status.success(), &o.stdout),
            Err(_) => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_as_css_color_mix() {
        assert_eq!(mix(0x000000, 0.94, 0xffffff), 0x0f0f0f);
        assert_eq!(mix(0xffffff, 0.5, 0x000000), 0x808080);
        assert_eq!(mix(0x102030, 1.0, 0xffffff), 0x102030);
    }

    #[test]
    fn a_light_theme_darkens_its_chrome_and_a_dark_one_lightens_it() {
        let light = colors(0xfdf6e3, 0x657b83, false, 0x268bd2, 0xdc322f);
        assert!(light.bar < 0xfdf6e3 && light.panel < light.bar, "{light:?}");
        let dark = colors(0x0f1115, 0xd7dae0, true, 0x61afef, 0xe06c75);
        assert!(dark.bar > 0x0f1115 && dark.panel > dark.bar, "{dark:?}");
        // Text on the bar is the theme's own: legible on a light theme.
        assert_eq!(light.text, 0x657b83);
    }

    #[test]
    fn icons_by_program_as_the_app() {
        let r = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(icon_for(&r(&["pwsh"])), "");
        assert_eq!(icon_for(&r(&["pwsh", "claude"])), "✳️");
        assert_eq!(icon_for(&r(&["cmd", "nvim"])), "📝");
        assert_eq!(icon_for(&r(&["pwsh", "python3.12"])), "🐍");
        assert_eq!(icon_for(&r(&["pwsh", "cargo"])), "🦀");
        assert_eq!(icon_for(&r(&["pwsh", "foo"])), "⚙️");
        // The first rule wins, whatever order the programs are in.
        assert_eq!(icon_for(&r(&["git", "claude"])), "✳️");
    }

    #[test]
    fn badges_by_shell() {
        assert_eq!(shell_badge("cmd").0, ">_");
        assert_eq!(shell_badge("CMD").2, "Command Prompt");
        assert_eq!(shell_badge("pwsh").0, "PS");
        assert_eq!(shell_badge("").0, "PS");
    }

    #[test]
    fn wsl_only_with_a_distro() {
        assert!(!shell_choices(false).iter().any(|(v, _)| *v == "wsl"));
        assert_eq!(shell_choices(true).last().unwrap().1, "WSL (default distro)");
        let u = |s: &str| s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>();
        assert!(wsl_list_has_distro(true, &u("Ubuntu\r\n")));
        assert!(!wsl_list_has_distro(true, &u("\r\n")));
        assert!(!wsl_list_has_distro(false, &u("Ubuntu")));
    }

    #[test]
    fn every_icon_is_served() {
        for i in Icon::ALL {
            let got = Assets.load(i.path()).unwrap().unwrap();
            assert!(got.starts_with(b"<svg"), "{i:?}");
            // Every button's icon has the app's title; the spinner is no button.
            assert!(!i.tooltip().is_empty() || matches!(i, Icon::Ring | Icon::Arc), "{i:?}");
        }
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
    }
}
