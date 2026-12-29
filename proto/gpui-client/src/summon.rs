//! The summon hotkey and the tray, as the app has them (src-tauri/src/lib.rs:
//! summon_toggle, tray_strings, pretty_hotkey; src/keys.ts: accelerator).
//!
//! Both live on one thread of their own with a message-only window: the
//! hotkey is registered on it, and the tray icon reports to it. What they
//! ask for comes to the UI as an `Ask` over a channel. A message-only
//! window is also something a check can post to - WM_HOTKEY, the tray's
//! callback, the menu's commands - without touching the real keyboard.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, RegisterHotKey, MAPVK_VSC_TO_VK, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// The hotkey: in front, put it away; anywhere else, bring it here.
    Toggle,
    /// The tray's left click, or its Show item.
    Show,
    /// The tray's Quit item.
    Quit,
}

/// The window class a check looks for.
pub const CLASS: &str = "GTProtoSummon";
const WM_TRAY: u32 = WM_APP + 1;
const HOTKEY_ID: i32 = 1;
pub const CMD_SHOW: usize = 1;
pub const CMD_QUIT: usize = 2;

/// A Tauri accelerator ("Control+Shift+Backquote", "F12") as RegisterHotKey
/// takes it: modifiers, and the virtual key. Keys named by position (the
/// app's `accelerator` reads `code`) go through their scan code, so the key
/// left of 1 is the summon key whatever the layout calls it.
pub fn parse(accel: &str) -> Option<(u32, u32)> {
    let mut mods = 0;
    let mut key = None;
    for part in accel.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "commandorcontrol" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "super" | "win" | "meta" => mods |= MOD_WIN,
            _ if key.is_none() => key = Some(part),
            _ => return None,
        }
    }
    let k = key?;
    let vk = if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() {
        k.to_ascii_uppercase().as_bytes()[0] as u32
    } else if let Some(n) = k.strip_prefix(['F', 'f']).and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        0x70 + n - 1
    } else if let Some(n) = k.strip_prefix("Numpad").and_then(|n| n.parse::<u32>().ok()).filter(|n| *n <= 9) {
        0x60 + n
    } else {
        match k {
            "Space" => 0x20,
            "Enter" => 0x0D,
            "Tab" => 0x09,
            "Escape" => 0x1B,
            "Insert" => 0x2D,
            "Delete" => 0x2E,
            "Home" => 0x24,
            "End" => 0x23,
            "PageUp" => 0x21,
            "PageDown" => 0x22,
            "Up" => 0x26,
            "Down" => 0x28,
            "Left" => 0x25,
            "Right" => 0x27,
            _ => return scan_code(k).map(|sc| (mods, sc)),
        }
    };
    Some((mods, vk))
}

/// The punctuation keys, by where they are: a scan code, turned into the
/// layout's virtual key at registration (`to_vk`).
fn scan_code(k: &str) -> Option<u32> {
    // Marked so registration knows to map it; no real VK is this high.
    const SCAN: u32 = 0x1_0000;
    let sc = match k {
        "Backquote" => 0x29,
        "Minus" => 0x0C,
        "Equal" => 0x0D,
        "BracketLeft" => 0x1A,
        "BracketRight" => 0x1B,
        "Backslash" => 0x2B,
        "Semicolon" => 0x27,
        "Quote" => 0x28,
        "Comma" => 0x33,
        "Period" => 0x34,
        "Slash" => 0x35,
        _ => return None,
    };
    Some(SCAN | sc)
}

fn to_vk(key: u32) -> u32 {
    if key & 0x1_0000 != 0 { unsafe { MapVirtualKeyW(key & 0xFFFF, MAPVK_VSC_TO_VK) } } else { key }
}

/// An accelerator the way a person reads it (the app's pretty_hotkey).
pub fn pretty(accel: &str) -> String {
    [
        ("Control", "Ctrl"),
        ("Super", "Win"),
        ("Backquote", "`"),
        ("BracketLeft", "["),
        ("BracketRight", "]"),
        ("Backslash", "\\"),
        ("Semicolon", ";"),
        ("Quote", "'"),
        ("Comma", ","),
        ("Period", "."),
        ("Slash", "/"),
        ("Minus", "-"),
        ("Equal", "="),
    ]
    .iter()
    .fold(accel.to_string(), |s, (from, to)| s.replace(from, to))
}

/// The tray's tooltip and Show item: how to get the window back, which is
/// the question the tray is there for (the app's tray_strings_base).
pub fn tray_strings(key: Option<&str>, version: &str) -> (String, String) {
    match key {
        Some(k) => (format!("GTerminal {version} — press {k} to show"), format!("Show GTerminal\t{k}")),
        None => (format!("GTerminal {version} — no summon hotkey set"), "Show GTerminal".into()),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

static SENDER: OnceLock<flume::Sender<Ask>> = OnceLock::new();
static SHOW_LABEL: OnceLock<String> = OnceLock::new();

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let send = |a: Ask| {
        crate::trace(&format!("summon: {a:?}"));
        if let Some(s) = SENDER.get() {
            let _ = s.send(a);
        }
    };
    match msg {
        WM_HOTKEY if wp as i32 == HOTKEY_ID => send(Ask::Toggle),
        WM_TRAY => match (lp & 0xFFFF) as u32 {
            WM_LBUTTONUP => send(Ask::Show),
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe {
                let menu = CreatePopupMenu();
                let show = wide(SHOW_LABEL.get().map(String::as_str).unwrap_or("Show GTerminal"));
                let quit = wide("Quit GTerminal");
                AppendMenuW(menu, MF_STRING, CMD_SHOW, show.as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, CMD_QUIT, quit.as_ptr());
                let mut at = POINT { x: 0, y: 0 };
                GetCursorPos(&mut at);
                // Without this the menu does not close when clicked away from.
                SetForegroundWindow(hwnd);
                TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, std::ptr::null());
                DestroyMenu(menu);
            },
            _ => {}
        },
        WM_COMMAND => match wp & 0xFFFF {
            CMD_SHOW => send(Ask::Show),
            CMD_QUIT => send(Ask::Quit),
            _ => {}
        },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    0
}

/// Start the thread: the hotkey (if one is set, and free), and the tray
/// (unless GTPROTO_NO_TRAY, which the checks set for every window but the
/// one that tests it). Asks come out of the receiver.
pub fn start(accel: Option<String>, version: &'static str) -> flume::Receiver<Ask> {
    let (tx, rx) = flume::unbounded();
    let _ = SENDER.set(tx);
    let tray = std::env::var_os("GTPROTO_NO_TRAY").is_none();
    std::thread::spawn(move || unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), module, std::ptr::null());
        if hwnd.is_null() {
            crate::trace("summon: no message window");
            return;
        }
        let shown = accel.as_deref().map(pretty);
        match accel.as_deref().and_then(|a| parse(a).map(|p| (a, p))) {
            Some((a, (mods, key))) => {
                if RegisterHotKey(hwnd, HOTKEY_ID, mods | MOD_NOREPEAT, to_vk(key)) != 0 {
                    crate::trace(&format!("summon: registered {}", pretty(a)));
                } else {
                    // Taken by another program - the app, running alongside.
                    crate::trace(&format!("summon: {} is taken", pretty(a)));
                }
            }
            None if accel.is_some() => crate::trace(&format!("summon: cannot read {:?}", accel.unwrap_or_default())),
            None => {}
        }
        let (tip, show) = tray_strings(shown.as_deref(), version);
        let _ = SHOW_LABEL.set(show);
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        for (d, s) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *d = s;
        }
        if tray && Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
            crate::trace(&format!("tray: {tip}"));
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    rx
}


/// Take the tray icon away before quitting, or it lingers until hovered.
pub fn remove_tray() {
    unsafe {
        let class = wide(CLASS);
        let hwnd = FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class.as_ptr(), std::ptr::null());
        if !hwnd.is_null() {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

/// Is this window the one in front? Asked of the OS, as the app does.
pub fn in_front(hwnd: isize) -> bool {
    unsafe { GetForegroundWindow() as isize == hwnd }
}

pub fn exists(hwnd: isize) -> bool {
    unsafe { IsWindow(hwnd as HWND) != 0 }
}

pub fn visible(hwnd: isize) -> bool {
    unsafe { IsWindowVisible(hwnd as HWND) != 0 && IsIconic(hwnd as HWND) == 0 }
}

pub fn hide(hwnd: isize) {
    unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
}

/// Bring it here. The checks run beside the user's own work, so under
/// GTPROTO_NO_FOREGROUND it is shown without taking the keyboard.
pub fn show(hwnd: isize) {
    unsafe {
        let quiet = std::env::var_os("GTPROTO_NO_FOREGROUND").is_some();
        let how = if IsIconic(hwnd as HWND) != 0 { SW_RESTORE } else if quiet { SW_SHOWNOACTIVATE } else { SW_SHOW };
        ShowWindow(hwnd as HWND, how);
        if !quiet {
            SetForegroundWindow(hwnd as HWND);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_accelerators_parse() {
        assert_eq!(parse("Alt+Space"), Some((MOD_ALT, 0x20)));
        assert_eq!(parse("F12"), Some((0, 0x7B)));
        assert_eq!(parse("Control+Alt+T"), Some((MOD_CONTROL | MOD_ALT, b'T' as u32)));
        assert_eq!(parse("Control+Shift+Backquote"), Some((MOD_CONTROL | MOD_SHIFT, 0x1_0029)), "by position");
        assert_eq!(parse("Super+Backquote").map(|p| p.0), Some(MOD_WIN));
        assert_eq!(parse("Control+Alt+Shift+F23"), Some((MOD_CONTROL | MOD_ALT | MOD_SHIFT, 0x86)));
        assert_eq!(parse("Control+5"), Some((MOD_CONTROL, b'5' as u32)));
        assert_eq!(parse("Control+Numpad5"), Some((MOD_CONTROL, 0x65)));
        assert_eq!(parse("Control+Nope"), None);
        assert_eq!(parse("Control"), None, "a modifier alone is no key");
        assert_eq!(parse("Control+A+B"), None);
        assert_eq!(parse("F25"), None);
    }

    #[test]
    fn spelled_as_people_say_it() {
        assert_eq!(pretty("Control+Backquote"), "Ctrl+`");
        assert_eq!(pretty("Super+Shift+Slash"), "Win+Shift+/");
        assert_eq!(pretty("Alt+Space"), "Alt+Space");
    }

    #[test]
    fn the_tray_says_how_to_get_back() {
        assert_eq!(tray_strings(Some("Ctrl+`"), "1.2"), ("GTerminal 1.2 — press Ctrl+` to show".into(), "Show GTerminal\tCtrl+`".into()));
        assert_eq!(tray_strings(None, "1.2").0, "GTerminal 1.2 — no summon hotkey set");
    }
}
