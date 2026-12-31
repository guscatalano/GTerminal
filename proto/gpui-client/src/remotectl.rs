//! Remote control: the app's own server (src-tauri/src/remote.rs, copied
//! in by build.rs), and the words and rules of its settings section
//! (src/remote.ts, ported with the cases of tests/remote.mjs that are about
//! them). The server, its token, its pairing and its page are the app's;
//! this is the window that turns it on and approves a device.

use serde_json::Value;

#[allow(dead_code, unused_imports, deprecated)]
pub mod server {
    include!(concat!(env!("OUT_DIR"), "/remote.rs"));
}

pub const DEFAULT_PORT: u16 = 8722;

pub fn on(c: &Value) -> bool {
    c.get("remote_enabled").and_then(|v| v.as_bool()) == Some(true)
}

pub fn bind(c: &Value) -> &'static str {
    match c.get("remote_bind").and_then(|v| v.as_str()) {
        Some("lan") | Some("0.0.0.0") => "lan",
        _ => "local",
    }
}

pub fn port(c: &Value) -> u16 {
    c.get("remote_port").and_then(|v| v.as_u64()).filter(|p| (1024..=65535).contains(p)).map(|p| p as u16).unwrap_or(DEFAULT_PORT)
}

pub fn input(c: &Value) -> bool {
    c.get("remote_input").and_then(|v| v.as_bool()) == Some(true)
}

pub fn tls(c: &Value) -> bool {
    c.get("remote_tls").and_then(|v| v.as_bool()) != Some(false)
}

pub fn pairing(c: &Value) -> bool {
    c.get("remote_pairing").and_then(|v| v.as_bool()) == Some(true)
}

pub fn token(c: &Value) -> &str {
    c.get("remote_token").and_then(|v| v.as_str()).unwrap_or("")
}

pub const PUBLISHING_WARNING: &str = "The sessions listed here are your real shells. Anyone with this link and its token can read everything they print — and, if typing is on, run commands in them.";

pub fn remote_description() -> String {
    format!("{PUBLISHING_WARNING} It is off until you turn it on here, and turning it off again closes the port and every page open on it.")
}

pub const BIND_DESCRIPTION: &str = "Loopback is the default and is the safe one: a tunnel such as WireGuard already puts your phone on this machine, so nothing has to be opened to the network to reach it, and the tunnel is already encrypted. The second option is a separate, deliberate decision - the page is served over plain HTTP, so on a bare network anything on it can read the traffic, token included.";

pub const PORT_DESCRIPTION: &str = "The port the page is served on. Change it if something else on this machine already has this one - the address below always shows the port actually in use.";

pub fn pairing_consequence(on: bool) -> &'static str {
    if on {
        "A device opening the page without the token is shown a short code and waits. It gets in only when you approve it here, against that code — the token is handed over then, never typed."
    } else {
        "A device without the token cannot ask to connect. Opening the page then only says the link needs its token."
    }
}

pub fn bind_consequence(bind: &str) -> &'static str {
    if bind == "lan" {
        "Anything that can reach this machine — every device on the network you are on, and anything routed to it — can ask for the page. The token is the only thing between them and a shell."
    } else {
        "Only this machine can connect. Reach it from a phone by putting this machine on a VPN such as WireGuard and using the tunnel's address, or switch the setting below."
    }
}

pub fn describe_pending(p: &Value) -> String {
    let device = p["device"].as_str().filter(|d| !d.is_empty()).unwrap_or("A device");
    format!("{device} wants to connect. Code on it: {}", p["code"].as_str().unwrap_or(""))
}

pub fn url(host: &str, port: u16, token: &str, secure: bool) -> String {
    let h = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let scheme = if secure { "https" } else { "http" };
    format!("{scheme}://{h}:{port}/?t={}", encode(token))
}

/// encodeURIComponent, for the characters a token can hold and the rest.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn mask(token: &str) -> String {
    let n = token.chars().count();
    if n <= 8 {
        return token.to_string();
    }
    let c: Vec<char> = token.chars().collect();
    format!("{}{}{}", c[..4].iter().collect::<String>(), "•".repeat(n - 8), c[n - 4..].iter().collect::<String>())
}

pub fn status_line(c: &Value, st: &Value) -> String {
    if !on(c) {
        return "Off. Nothing is listening, and no port is open.".into();
    }
    if st["paused"] == true {
        return "Paused: nothing is listening while no window is open. Showing a window starts it again.".into();
    }
    if let Some(e) = st["error"].as_str().filter(|e| !e.is_empty()) {
        return e.into();
    }
    if st["running"] != true {
        return "Turned on, but not listening yet.".into();
    }
    let where_ = if st["bind"] == "0.0.0.0" { "every address on this machine" } else { "127.0.0.1 only" };
    format!("Listening on {where_}, port {}.", st["port"].as_u64().unwrap_or(0))
}

pub fn addresses(st: &Value, token: &str) -> Vec<String> {
    let port = st["port"].as_u64().map(|p| p as u16).unwrap_or(DEFAULT_PORT);
    let hosts: Vec<String> = st["hosts"].as_array().map(|h| h.iter().filter_map(|x| x.as_str().map(String::from)).collect()).filter(|h: &Vec<String>| !h.is_empty()).unwrap_or_else(|| vec!["127.0.0.1".into()]);
    let secure = st["tls"] != false;
    hosts.iter().map(|h| url(h, port, token, secure)).collect()
}

pub fn ago(ms: u64, now: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let d = now.saturating_sub(ms) as f64 / 1000.0;
    let r = |x: f64| (x + 0.5).floor() as u64;
    if d < 60.0 {
        format!("{}s ago", r(d))
    } else if d < 3600.0 {
        format!("{}m ago", r(d / 60.0))
    } else if d < 86400.0 {
        format!("{}h ago", r(d / 3600.0))
    } else {
        format!("{}d ago", r(d / 86400.0))
    }
}

pub fn describe_viewer(v: &Value, now: u64) -> String {
    let device = v["device"].as_str().filter(|d| !d.is_empty()).unwrap_or("a device");
    let addr = v["addr"].as_str().filter(|d| !d.is_empty()).unwrap_or("an unknown address");
    let mut parts = vec![format!("{device} at {addr}")];
    if let Some(s) = v["session"].as_u64() {
        parts.push(format!("watching session {s}"));
    }
    match v["typed"].as_u64().unwrap_or(0) {
        0 => {}
        1 => parts.push("typed once".into()),
        n => parts.push(format!("typed {n} times")),
    }
    let since = ago(v["since_ms"].as_u64().unwrap_or(0), now);
    if !since.is_empty() {
        parts.push(format!("connected {since}"));
    }
    parts.join(" · ")
}

pub fn describe_refused(r: &Value, now: u64) -> String {
    let count = r["count"].as_u64().unwrap_or(0);
    if count == 0 {
        return String::new();
    }
    let when = ago(r["last_ms"].as_u64().unwrap_or(0), now);
    let times = if count == 1 { "once".to_string() } else { format!("{count} times") };
    let addr = r["addr"].as_str().filter(|d| !d.is_empty()).unwrap_or("an unknown address");
    format!("Turned away {times} for the wrong token — last from {addr}{}.", if when.is_empty() { String::new() } else { format!(" {when}") })
}

/// The strip's badge while it is on: the warning that the port is open,
/// and who is on it. (text, level, what a hover or screen reader says.)
pub fn badge(c: &Value, st: &Value) -> Option<(String, &'static str, String)> {
    if !on(c) {
        return None;
    }
    let viewers = st["viewers"].as_u64().unwrap_or(0);
    let wide = bind(c) == "lan";
    let where_ = if wide { "reachable from every address on this machine" } else { "reachable from this machine only" };
    let drive = if input(c) { "Typing is on, so whoever is connected can run commands." } else { "Typing is off, so it can be read but not driven." };
    if viewers > 0 {
        let now = now_ms();
        let seen: Vec<String> = st["who"].as_array().map(|w| w.iter().map(|v| describe_viewer(v, now)).collect()).unwrap_or_default();
        let who = if seen.is_empty() { String::new() } else { format!(" {}.", seen.join("; ")) };
        let text = if viewers == 1 { "1 watching".to_string() } else { format!("{viewers} watching") };
        return Some((text, "watched", format!("Remote control is on and something is connected right now — {where_}.{who} {drive} Click to open the setting.")));
    }
    Some((if wide { "Remote · network" } else { "Remote on" }.into(), if wide { "wide" } else { "on" }, format!("Remote control is on, {where_}. {drive} {PUBLISHING_WARNING} Click to open the setting.")))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The QR code for a link, as the app's qrDataUrl: the size the link needs
/// and medium error correction, which survives a photo off a screen. The
/// side in modules and, row by row, which are dark.
pub fn qr(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = code.size();
    Some((n as usize, (0..n).flat_map(|y| (0..n).map(move |x| (x, y))).map(|(x, y)| code.get_module(x, y)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_has_its_finder_squares() {
        let (n, dark) = qr("https://127.0.0.1:47300/?t=abcdefghijklmnopqrstuvwxyz0123456789").unwrap();
        assert!(n >= 21 && (n - 17) % 4 == 0, "a QR side is 17 + 4k");
        let at = |x: usize, y: usize| dark[y * n + x];
        for (cx, cy) in [(0, 0), (n - 7, 0), (0, n - 7)] {
            assert!(at(cx, cy) && at(cx + 6, cy + 6) && at(cx + 3, cy + 3), "a finder's corners and middle are dark");
            assert!(!at(cx + 1, cy + 1), "and its inner ring light");
        }
    }
    use serde_json::json;

    #[test]
    fn settings_read_as_the_apps() {
        assert!(!on(&json!({})));
        assert!(on(&json!({"remote_enabled": true})));
        assert_eq!(bind(&json!({})), "local");
        assert_eq!(bind(&json!({"remote_bind": "0.0.0.0"})), "lan");
        assert_eq!(port(&json!({"remote_port": 80})), DEFAULT_PORT, "below 1024 is not taken");
        assert_eq!(port(&json!({"remote_port": 9000})), 9000);
        assert!(tls(&json!({})), "encrypted unless turned off");
        assert!(!tls(&json!({"remote_tls": false})));
        assert!(!input(&json!({})) && !pairing(&json!({})));
    }

    #[test]
    fn addresses_and_tokens() {
        assert_eq!(url("127.0.0.1", 8722, "ab c", true), "https://127.0.0.1:8722/?t=ab%20c");
        assert_eq!(url("fe80::1", 8722, "t", false), "http://[fe80::1]:8722/?t=t");
        assert_eq!(mask("0123456789abcdef"), "0123••••••••cdef");
        assert_eq!(mask("short"), "short");
        assert_eq!(mask(""), "");
        assert_eq!(addresses(&json!({}), "t"), vec!["https://127.0.0.1:8722/?t=t"]);
        assert_eq!(addresses(&json!({"port": 9000, "hosts": ["10.0.0.2"], "tls": false}), "t"), vec!["http://10.0.0.2:9000/?t=t"]);
    }

    #[test]
    fn the_status_line_says_what_is_true() {
        assert!(status_line(&json!({}), &json!({"running": true})).starts_with("Off."));
        let c = json!({"remote_enabled": true});
        assert!(status_line(&c, &json!({"paused": true})).starts_with("Paused"));
        assert_eq!(status_line(&c, &json!({"error": "port in use"})), "port in use");
        assert_eq!(status_line(&c, &json!({})), "Turned on, but not listening yet.");
        assert_eq!(status_line(&c, &json!({"running": true, "bind": "0.0.0.0", "port": 9})), "Listening on every address on this machine, port 9.");
        assert_eq!(status_line(&c, &json!({"running": true, "bind": "127.0.0.1", "port": 9})), "Listening on 127.0.0.1 only, port 9.");
    }

    #[test]
    fn devices_are_described_as_the_app_does() {
        assert_eq!(describe_pending(&json!({"device": "iPhone", "code": "123456"})), "iPhone wants to connect. Code on it: 123456");
        assert_eq!(describe_pending(&json!({"device": "", "code": "1"})), "A device wants to connect. Code on it: 1");
        let now = 10_000_000;
        assert_eq!(describe_viewer(&json!({"device": "Pixel", "addr": "10.0.0.5", "session": 3, "typed": 2, "since_ms": now - 90_000}), now), "Pixel at 10.0.0.5 · watching session 3 · typed 2 times · connected 2m ago");
        assert_eq!(describe_viewer(&json!({}), now), "a device at an unknown address");
        assert_eq!(describe_refused(&json!({"count": 1, "addr": "1.2.3.4", "last_ms": now - 5_000}), now), "Turned away once for the wrong token — last from 1.2.3.4 5s ago.");
        assert_eq!(describe_refused(&json!({"count": 0}), now), "");
        assert_eq!(ago(now - 7_200_000, now), "2h ago");
        assert_eq!(ago(0, now), "");
    }

    #[test]
    fn the_badge_is_the_warning() {
        assert!(badge(&json!({}), &json!({})).is_none());
        let (t, l, title) = badge(&json!({"remote_enabled": true}), &json!({})).unwrap();
        assert_eq!((t.as_str(), l), ("Remote on", "on"));
        assert!(title.contains("this machine only") && title.contains("Typing is off"));
        let (t, l, _) = badge(&json!({"remote_enabled": true, "remote_bind": "lan"}), &json!({})).unwrap();
        assert_eq!((t.as_str(), l), ("Remote · network", "wide"));
        let (t, l, title) = badge(&json!({"remote_enabled": true, "remote_input": true}), &json!({"viewers": 2, "who": [{"device": "Pixel", "addr": "1.1.1.1"}]})).unwrap();
        assert_eq!((t.as_str(), l), ("2 watching", "watched"));
        assert!(title.contains("Pixel at 1.1.1.1") && title.contains("Typing is on"));
    }

    #[test]
    fn the_explanations_are_the_apps() {
        assert!(pairing_consequence(true).contains("approve it here"));
        assert!(pairing_consequence(false).contains("cannot ask"));
        assert!(bind_consequence("lan").contains("token is the only thing"));
        assert!(bind_consequence("local").contains("Only this machine"));
    }
}
