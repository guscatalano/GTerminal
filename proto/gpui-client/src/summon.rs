//! The summon hotkey and the tray, as the app has them (src-tauri/src/lib.rs:
//! summon_toggle, tray_strings, pretty_hotkey; src/keys.ts: accelerator).
//!
//! Both live on one thread of their own with a message-only window: the
//! hotkey is registered on it, and the tray icon reports to it. What they
//! ask for comes to the UI as an `Ask` over a channel. A message-only
//! window is also something a check can post to - WM_HOTKEY, the tray's
//! callback, the menu's commands - without touching the real keyboard.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, RegisterHotKey, UnregisterHotKey, MAPVK_VSC_TO_VK, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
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
/// Settings changed the hotkey: register the new one on this thread, which
/// is the one RegisterHotKey must be called from.
const WM_SET_HOTKEY: u32 = WM_APP + 2;
/// Agent attention changed: redraw the tray's tooltip and icon.
const WM_SET_AGENTS: u32 = WM_APP + 3;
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
static SHOW_LABEL: Mutex<String> = Mutex::new(String::new());
static VERSION: OnceLock<&'static str> = OnceLock::new();
/// This process's message window: FindWindowEx would find another
/// window's (the app's, or a second prototype's) as readily as its own.
static OWN: AtomicIsize = AtomicIsize::new(0);
static TRAY_ON: AtomicBool = AtomicBool::new(false);
/// The hotkey now set, for redrawing the tray when something else changes.
static ACCEL: Mutex<Option<String>> = Mutex::new(None);
/// What the tray says about agents that need you (core agent::attention).
static AGENTS: Mutex<Option<gterminal_core::agent::Attention>> = Mutex::new(None);
/// A hotkey asked for, and where to say whether it took.
static HOTKEY_ASK: Mutex<Option<(Option<String>, flume::Sender<bool>)>> = Mutex::new(None);

/// Register `accel` (or nothing) on `hwnd`, as the app's applySummonHotkey:
/// false when it is taken or cannot be read.
unsafe fn register(hwnd: HWND, accel: Option<&str>) -> bool {
    let Some(a) = accel else { return true };
    match parse(a) {
        Some((mods, key)) => {
            if unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods | MOD_NOREPEAT, to_vk(key)) } != 0 {
                crate::trace(&format!("summon: registered {}", pretty(a)));
                true
            } else {
                // Taken by another program - the app, running alongside.
                crate::trace(&format!("summon: {} is taken", pretty(a)));
                false
            }
        }
        None => {
            crate::trace(&format!("summon: cannot read {a:?}"));
            false
        }
    }
}

/// The tray's tooltip and Show item, for the hotkey now set: the tray
/// names the key, so it is told when the key changes (the app's
/// refresh_tray).
unsafe fn set_tray_strings(hwnd: HWND, accel: Option<&str>, add: bool) {
    if let Ok(mut a) = ACCEL.lock() {
        *a = accel.map(str::to_string);
    }
    let shown = accel.map(pretty);
    let (tip, show) = tray_strings(shown.as_deref(), VERSION.get().copied().unwrap_or(""));
    // An agent that needs you: a line under the tooltip, and a dot on the
    // icon, red while one waits and blue when one has finished - the
    // app's tray (src-tauri/src/lib.rs apply_tray_agents).
    let agents = AGENTS.lock().ok().and_then(|a| a.clone());
    let tip = match &agents {
        Some(a) => format!("{tip}\n{}", a.line),
        None => tip,
    };
    if let Ok(mut l) = SHOW_LABEL.lock() {
        *l = show;
    }
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    let icon = unsafe { app_icon(agents.as_ref().map(|a| a.blocked)) };
    nid.hIcon = if icon.is_null() { unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) } } else { icon };
    for (d, s) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *d = s;
    }
    if add {
        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0 {
            TRAY_ON.store(true, Ordering::SeqCst);
            crate::trace(&format!("tray: {tip}"));
        }
    } else if TRAY_ON.load(Ordering::SeqCst) && unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) } != 0 {
        crate::trace(&format!("tray: {tip}"));
    }
}

/// The app's own icon (src-tauri/icons/32x32.png), with the attention dot
/// when `badge` says so (Some(true) red, Some(false) blue). Null if it
/// cannot be made; the caller falls back to the stock icon. The previous
/// one is destroyed once the tray holds the new one.
unsafe fn app_icon(badge: Option<bool>) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, ICONINFO};
    static LAST: AtomicIsize = AtomicIsize::new(0);
    let Some((rgba, w, h)) = icon_rgba() else { return std::ptr::null_mut() };
    let rgba = match badge {
        Some(blocked) => gterminal_core::agent::badge_icon(&rgba, w, h, blocked),
        None => rgba,
    };
    let bgra: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let mask = vec![0u8; ((w + 15) / 16 * 2 * h) as usize];
    let color = unsafe { CreateBitmap(w as i32, h as i32, 1, 32, bgra.as_ptr().cast()) };
    let masks = unsafe { CreateBitmap(w as i32, h as i32, 1, 1, mask.as_ptr().cast()) };
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: masks, hbmColor: color };
    let icon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        DeleteObject(color);
        DeleteObject(masks);
    }
    let old = LAST.swap(icon as isize, Ordering::SeqCst);
    if old != 0 {
        // The tray copies the icon it is given, so the last one can go.
        unsafe { DestroyIcon(old as _) };
    }
    icon
}

/// The app's 32-pixel icon, decoded once.
fn icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    static ICON: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();
    ICON.get_or_init(|| {
        let bytes: &[u8] = include_bytes!("../../../src-tauri/icons/32x32.png");
        let mut d = png::Decoder::new(std::io::Cursor::new(bytes));
        d.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
        let mut r = d.read_info().ok()?;
        let mut buf = vec![0; r.output_buffer_size()?];
        let f = r.next_frame(&mut buf).ok()?;
        (f.color_type == png::ColorType::Rgba && f.bit_depth == png::BitDepth::Eight).then(|| (buf[..f.buffer_size()].to_vec(), f.width, f.height))
    })
    .clone()
}

/// What the agents in this process's windows need from you, for the tray.
/// Redraws it only when that changed.
pub fn set_agents(now: Option<gterminal_core::agent::Attention>) {
    {
        let Ok(mut was) = AGENTS.lock() else { return };
        if *was == now {
            return;
        }
        crate::trace(&format!("tray: agents {}", now.as_ref().map(|a| a.line.as_str()).unwrap_or("none")));
        *was = now;
    }
    let hwnd = OWN.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_SET_AGENTS, 0, 0) };
    }
}

/// Change the summon hotkey now (None: none), as settings does: the old
/// one goes first, so it cannot linger. False when the new one could not
/// be registered.
pub fn set_hotkey(accel: Option<String>) -> bool {
    let hwnd = OWN.load(Ordering::SeqCst);
    if hwnd == 0 {
        return false;
    }
    let (tx, rx) = flume::bounded(1);
    if let Ok(mut a) = HOTKEY_ASK.lock() {
        *a = Some((accel, tx));
    }
    unsafe { PostMessageW(hwnd as HWND, WM_SET_HOTKEY, 0, 0) };
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false)
}

/// The app's `accelerator`: a key press as a hotkey, or None while only
/// modifiers are down, for a key it cannot name, or for a plain key (a
/// global shortcut with no modifier takes that key from every program;
/// function keys are the exception people want). `key` is gpui's name.
pub fn accelerator(ctrl: bool, alt: bool, shift: bool, win: bool, key: &str) -> Option<String> {
    let mut mods = Vec::new();
    if ctrl {
        mods.push("Control");
    }
    if alt {
        mods.push("Alt");
    }
    if shift {
        mods.push("Shift");
    }
    if win {
        mods.push("Super");
    }
    let base: String = if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
        key.to_ascii_uppercase()
    } else if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        format!("F{n}")
    } else {
        // By where the key is, as the app's `code`: shifted, gpui names
        // the character the key makes.
        let named = match key {
            "space" => "Space",
            "`" | "~" => "Backquote",
            "-" | "_" => "Minus",
            "=" | "+" => "Equal",
            "[" | "{" => "BracketLeft",
            "]" | "}" => "BracketRight",
            "\\" | "|" => "Backslash",
            ";" | ":" => "Semicolon",
            "'" | "\"" => "Quote",
            "," | "<" => "Comma",
            "." | ">" => "Period",
            "/" | "?" => "Slash",
            "escape" => "Escape",
            "enter" => "Enter",
            "tab" => "Tab",
            "insert" => "Insert",
            "delete" => "Delete",
            "home" => "Home",
            "end" => "End",
            "pageup" => "PageUp",
            "pagedown" => "PageDown",
            "up" => "Up",
            "down" => "Down",
            "left" => "Left",
            "right" => "Right",
            _ => return None,
        };
        named.into()
    };
    if mods.is_empty() && !(base.starts_with('F') && base.len() > 1 && base[1..].parse::<u32>().is_ok()) {
        return None;
    }
    mods.push(&base);
    Some(mods.join("+"))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let send = |a: Ask| {
        crate::trace(&format!("summon: {a:?}"));
        if let Some(s) = SENDER.get() {
            let _ = s.send(a);
        }
    };
    match msg {
        WM_HOTKEY if wp as i32 == HOTKEY_ID => send(Ask::Toggle),
        WM_SET_AGENTS => unsafe {
            let accel = ACCEL.lock().ok().and_then(|a| a.clone());
            set_tray_strings(hwnd, accel.as_deref(), false);
        },
        WM_SET_HOTKEY => unsafe {
            let ask = HOTKEY_ASK.lock().ok().and_then(|mut a| a.take());
            if let Some((accel, tell)) = ask {
                UnregisterHotKey(hwnd, HOTKEY_ID);
                let ok = register(hwnd, accel.as_deref());
                // Named whether or not it took, as the app's tray reads
                // the config.
                set_tray_strings(hwnd, accel.as_deref(), false);
                let _ = tell.send(ok);
            }
        },
        WM_TRAY => match (lp & 0xFFFF) as u32 {
            WM_LBUTTONUP => send(Ask::Show),
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe {
                let menu = CreatePopupMenu();
                let label = SHOW_LABEL.lock().map(|l| l.clone()).unwrap_or_default();
                let show = wide(if label.is_empty() { "Show GTerminal" } else { &label });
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
        OWN.store(hwnd as isize, Ordering::SeqCst);
        let _ = VERSION.set(version);
        register(hwnd, accel.as_deref());
        if tray {
            set_tray_strings(hwnd, accel.as_deref(), true);
        } else {
            let shown = accel.as_deref().map(pretty);
            if let Ok(mut l) = SHOW_LABEL.lock() {
                *l = tray_strings(shown.as_deref(), version).1;
            }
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
        let hwnd = OWN.load(Ordering::SeqCst) as HWND;
        if !hwnd.is_null() && TRAY_ON.load(Ordering::SeqCst) {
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

/// The app's fade (lib.rs: FADE_MS, FADE_STEPS, fade_alpha): the window
/// itself, chrome and all, by layered-window alpha, which DWM composites.
const FADE_MS: u64 = 140;
const FADE_STEPS: u32 = 16;

/// Alpha at step `i`, eased so most of the change happens early.
pub fn fade_alpha(i: u32, steps: u32, appearing: bool) -> u8 {
    let t = (i as f64 / steps as f64).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    let level = if appearing { eased } else { 1.0 - eased };
    (level * 255.0).round() as u8
}

/// Bumped at every summon: a fade-out that finds it changed was asked for
/// the window back mid-fade, and leaves it be.
static SUMMON_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The app's animate(): on unless summon_animation is "none".
fn animate() -> bool {
    gterminal_core::mux::read_config().get("summon_animation").and_then(|v| v.as_str()).unwrap_or("fade") != "none"
}

fn set_alpha(hwnd: isize, alpha: u8) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE);
        if ex & (WS_EX_LAYERED as isize) == 0 {
            SetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
        }
        SetLayeredWindowAttributes(hwnd as HWND, 0, alpha, LWA_ALPHA);
    }
}

/// Stop the window being layered once a fade is done: a layered window is
/// composited down a slower path, and nothing should pay for a fade that
/// finished long ago.
fn clear_layer(hwnd: isize) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE);
        if ex & (WS_EX_LAYERED as isize) == 0 {
            return;
        }
        SetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
        SetWindowPos(hwnd as HWND, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

fn fade(hwnd: isize, appearing: bool) {
    for i in 0..=FADE_STEPS {
        set_alpha(hwnd, fade_alpha(i, FADE_STEPS, appearing));
        std::thread::sleep(std::time::Duration::from_millis(FADE_MS / (FADE_STEPS as u64 + 1)));
    }
}

/// Put it away: faded out, then hidden, off the UI thread (the app's
/// leave), and opaque again while hidden, so whatever shows it next never
/// gets a window that is still transparent.
pub fn hide(hwnd: isize) {
    if !animate() {
        unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
        return;
    }
    let asked = SUMMON_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        fade(hwnd, false);
        if SUMMON_GEN.load(Ordering::SeqCst) != asked {
            // Summoned on its way out: undo the fade, not the summon.
            set_alpha(hwnd, 255);
            clear_layer(hwnd);
            crate::trace("summon: fade out undone, summoned again");
            return;
        }
        unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
        set_alpha(hwnd, 255);
        clear_layer(hwnd);
        crate::trace("summon: faded out");
    });
}

/// Bring it here, fading in from hidden (transparent before the show, so
/// it never flashes at full strength first). The checks run beside the
/// user's own work, so under GTPROTO_NO_FOREGROUND it is shown without
/// taking the keyboard.
pub fn show(hwnd: isize) {
    SUMMON_GEN.fetch_add(1, Ordering::SeqCst);
    unsafe {
        let hidden = IsWindowVisible(hwnd as HWND) == 0;
        let fading = hidden && animate();
        if fading {
            set_alpha(hwnd, 0);
        }
        let quiet = std::env::var_os("GTPROTO_NO_FOREGROUND").is_some();
        let how = if IsIconic(hwnd as HWND) != 0 { SW_RESTORE } else if quiet { SW_SHOWNOACTIVATE } else { SW_SHOW };
        ShowWindow(hwnd as HWND, how);
        if !quiet {
            SetForegroundWindow(hwnd as HWND);
        }
        if fading {
            std::thread::spawn(move || {
                fade(hwnd, true);
                set_alpha(hwnd, 255);
                clear_layer(hwnd);
                crate::trace("summon: faded in");
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_is_the_apps() {
        assert_eq!(fade_alpha(0, 16, true), 0);
        assert_eq!(fade_alpha(16, 16, true), 255);
        assert_eq!(fade_alpha(0, 16, false), 255);
        assert_eq!(fade_alpha(16, 16, false), 0);
        assert!(fade_alpha(4, 16, true) > 255 / 4, "eased: most of it early");
    }

    #[test]
    fn accelerator_is_the_apps() {
        assert_eq!(accelerator(true, false, false, false, "`").as_deref(), Some("Control+Backquote"));
        assert_eq!(accelerator(true, false, true, false, "~").as_deref(), Some("Control+Shift+Backquote"), "shifted, by where the key is");
        assert_eq!(accelerator(true, true, false, false, "t").as_deref(), Some("Control+Alt+T"));
        assert_eq!(accelerator(false, false, false, false, "f12").as_deref(), Some("F12"), "a function key alone is allowed");
        assert_eq!(accelerator(false, false, false, false, "a"), None, "a plain key is not taken from every program");
        assert_eq!(accelerator(true, false, false, false, "control"), None, "a modifier alone is not a key yet");
        assert_eq!(accelerator(false, false, false, true, "space").as_deref(), Some("Super+Space"));
        for a in ["Control+Backquote", "Control+Shift+Backquote", "Control+Alt+T", "F12", "Super+Space"] {
            assert!(parse(a).is_some(), "{a} registers");
        }
    }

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

/// The app's open_elevated_window: an administrator's window of this
/// program, on its own channel (its own state and daemon: two daemons on
/// one port file would lose each other's shells), with this build's
/// settings copied over the first time, and what can cross over - a
/// folder and a recording, never a command - left where it looks.
pub fn open_elevated(cwd: Option<String>, replay: Option<String>) -> Result<(), String> {
    use gterminal_core::mux;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = mux::state_dir_for(mux::ELEVATED_CHANNEL);
    let _ = std::fs::create_dir_all(&target);
    let config = target.join("config.json");
    if !config.exists() {
        let mine = mux::state_dir_path().join("config.json");
        if mine.exists() {
            let _ = std::fs::copy(&mine, &config);
        }
    }
    if cwd.is_some() || replay.is_some() {
        let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let handoff = serde_json::json!({ "cwd": cwd, "replay": replay, "at_ms": at_ms });
        let _ = std::fs::write(target.join("handoff.json"), serde_json::to_string(&handoff).unwrap_or_default());
    }
    // For checks: everything but the prompt, which would wait for a
    // person on the secure desktop.
    if std::env::var_os("GTPROTO_NO_ELEVATE").is_some() {
        crate::trace(&format!("elevate: would run {} --channel {} (not, GTPROTO_NO_ELEVATE)", exe.display(), mux::ELEVATED_CHANNEL));
        return Ok(());
    }
    elevate(&exe, &format!("--channel {}", mux::ELEVATED_CHANNEL))
}

/// "Run as administrator": the shell asks the elevation service, which
/// prompts and starts the process. Code 5 is the prompt declined.
fn elevate(exe: &std::path::Path, args: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(args));
    let rc = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), std::ptr::null(), SW_SHOWNORMAL) } as isize;
    match rc {
        c if c > 32 => Ok(()),
        5 => Err("elevation was declined".into()),
        c => Err(format!("could not start an elevated window (code {c})")),
    }
}
