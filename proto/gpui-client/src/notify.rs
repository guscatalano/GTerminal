//! Saying a command finished while you were somewhere else: the app's
//! notify.ts, ported with its tests (tests/notify.mjs). Almost all of it is
//! restraint - off unless asked for, only for commands that ran long, and
//! not while you are looking at the window.

use serde_json::Value;

pub const DEFAULT_AFTER_SECONDS: u64 = 30;

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub enabled: bool,
    pub after_ms: u64,
    pub when_focused: bool,
}

impl Settings {
    pub fn from_config(c: &Value) -> Self {
        let s = c["notify_after_seconds"].as_f64();
        // A floor and a ceiling: zero would notify for every command.
        let after = s.filter(|s| (5.0..=3600.0).contains(s)).map_or(DEFAULT_AFTER_SECONDS * 1000, |s| (s * 1000.0) as u64);
        Self { enabled: c["notify_done"] == Value::Bool(true), after_ms: after, when_focused: c["notify_when_focused"] == Value::Bool(true) }
    }
}

#[derive(Clone, Debug)]
pub struct Finished {
    pub ran_ms: u64,
    /// None when the shell did not say; unknown is not failure.
    pub exit: Option<i32>,
    pub visible: bool,
    pub focused: bool,
}

pub fn should_notify(s: &Settings, f: &Finished) -> bool {
    s.enabled && f.ran_ms >= s.after_ms && !(f.visible && f.focused && !s.when_focused)
}

pub fn title(f: &Finished) -> String {
    match f.exit {
        Some(code) if code != 0 => format!("Command failed (exit {code})"),
        _ => "Command finished".into(),
    }
}

pub fn body(command: &str, ran_ms: u64) -> String {
    let line = command.split('\n').next().unwrap_or_default().trim_end_matches('\r').trim();
    let shown = if line.chars().count() > 60 { format!("{}…", line.chars().take(60).collect::<String>()) } else { line.to_string() };
    let took = describe_duration(ran_ms);
    if shown.is_empty() {
        format!("Took {took}")
    } else {
        format!("{shown} — {took}")
    }
}

pub fn describe_duration(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    if s < 60 {
        return format!("{s}s");
    }
    let (m, rest) = (s / 60, s % 60);
    if m < 60 {
        return if rest > 0 { format!("{m}m {rest}s") } else { format!("{m}m") };
    }
    let (h, mrest) = (m / 60, m % 60);
    if mrest > 0 {
        format!("{h}h {mrest}m")
    } else {
        format!("{h}h")
    }
}

/// Raise the toast. Inside the Store package the app's own identity is
/// used; run loose, as the prototype is, Windows only shows toasts for an
/// app it knows, so PowerShell's is borrowed - what Tauri does in
/// development too. With GTPROTO_NO_TOAST set it is only logged.
pub fn send(title: &str, body: &str) {
    if std::env::var_os("GTPROTO_NO_TOAST").is_some() {
        crate::trace(&format!("notify: sent {title} / {body} (not, GTPROTO_NO_TOAST)"));
        return;
    }
    let app = package_app_id().unwrap_or_else(|| tauri_winrt_notification::Toast::POWERSHELL_APP_ID.to_string());
    let r = tauri_winrt_notification::Toast::new(&app).title(title).text1(body).show();
    crate::trace(&format!("notify: sent {title} / {body} as {app}: {r:?}"));
}

/// This process's package app id, when it runs from an MSIX package.
fn package_app_id() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentApplicationUserModelId(len: *mut u32, id: *mut u16) -> i32;
    }
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // Zero is success; an unpackaged process gets APPMODEL_ERROR_NO_APPLICATION.
    (unsafe { GetCurrentApplicationUserModelId(&mut len, buf.as_mut_ptr()) } == 0)
        .then(|| String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn on() -> Settings {
        Settings::from_config(&json!({"notify_done": true}))
    }
    fn away() -> Finished {
        Finished { ran_ms: 60_000, exit: Some(0), visible: false, focused: false }
    }

    #[test]
    fn off_unless_asked() {
        assert!(!Settings::from_config(&json!({})).enabled, "absent means off");
        assert!(!Settings::from_config(&json!({"notify_done": "yes"})).enabled, "only a real true");
        assert!(on().enabled);
    }

    #[test]
    fn when_it_is_worth_saying() {
        assert!(should_notify(&on(), &away()));
        assert!(!should_notify(&Settings::default(), &away()), "not when off");
        assert!(should_notify(&on(), &Finished { visible: true, ..away() }), "visible but behind another window");
        assert!(!should_notify(&on(), &Finished { visible: true, focused: true, ..away() }), "not while you look at it");
        let focused_too = Settings::from_config(&json!({"notify_done": true, "notify_when_focused": true}));
        assert!(should_notify(&focused_too, &Finished { visible: true, focused: true, ..away() }), "unless asked to");
        assert!(!should_notify(&on(), &Finished { ran_ms: 2_000, ..away() }), "a short command says nothing");
        assert!(should_notify(&on(), &Finished { ran_ms: 30_000, ..away() }), "exactly at the threshold counts");
        assert!(!should_notify(&on(), &Finished { ran_ms: 29_999, ..away() }));
    }

    #[test]
    fn the_wait() {
        assert_eq!(on().after_ms, 30_000);
        let with = |v: Value| Settings::from_config(&json!({"notify_done": true, "notify_after_seconds": v})).after_ms;
        assert_eq!(with(json!(120)), 120_000);
        assert_eq!(with(json!(0)), 30_000, "zero falls back");
        assert_eq!(with(json!(-30)), 30_000);
        assert_eq!(with(json!(99999)), 30_000);
    }

    #[test]
    fn what_it_says() {
        assert_eq!(title(&Finished { exit: Some(0), ..away() }), "Command finished");
        assert_eq!(title(&Finished { exit: Some(2), ..away() }), "Command failed (exit 2)");
        assert_eq!(title(&Finished { exit: None, ..away() }), "Command finished", "unknown is not failure");
        assert_eq!(body("cargo build --release", 95_000), "cargo build --release — 1m 35s");
        assert_eq!(body("git commit -m \"one\ntwo\"", 40_000), "git commit -m \"one — 40s");
        assert_eq!(body(&"x".repeat(80), 40_000), format!("{}… — 40s", "x".repeat(60)));
        assert_eq!(body("", 40_000), "Took 40s");
    }

    #[test]
    fn durations() {
        assert_eq!(describe_duration(42_000), "42s");
        assert_eq!(describe_duration(60_000), "1m");
        assert_eq!(describe_duration(95_000), "1m 35s");
        assert_eq!(describe_duration(3_600_000), "1h");
        assert_eq!(describe_duration(5_400_000), "1h 30m");
    }
}
