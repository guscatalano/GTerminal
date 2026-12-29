//! The status bar (Ctrl+Shift+S), as the app's: config.json's status_items
//! in order (clock, CPU, memory and disk I/O when unset), half of them
//! pushed right, each a button that opens a panel of detail above it. The
//! counters are the app's own stats.rs (build.rs copies it in), sampled off
//! the UI thread every status_interval_ms; the formatting is format.ts's,
//! ported with every case of tests/format.mjs.

#[allow(dead_code)]
pub mod stats {
    include!(concat!(env!("OUT_DIR"), "/stats.rs"));
}

use serde_json::Value;
pub use stats::SystemStats;

/// "1.5K", "29.4G": one decimal until three digits, then none.
pub fn fmt_bytes(n: f64) -> String {
    if !n.is_finite() || n <= 0.0 {
        return "0B".into();
    }
    let units = ["B", "K", "M", "G", "T"];
    let (mut n, mut i) = (n, 0);
    while n >= 1024.0 && i < units.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if n >= 100.0 || i == 0 { format!("{}{}", n.round(), units[i]) } else { format!("{n:.1}{}", units[i]) }
}

pub fn fmt_rate(n: f64) -> String {
    format!("{}/s", fmt_bytes(n))
}

pub fn fmt_duration(s: u64) -> String {
    let (d, h, m) = (s / 86400, s % 86400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

pub fn pct(n: f64) -> String {
    // JavaScript's Math.round: halves go up.
    format!("{}%", (n + 0.5).floor())
}

/// Which items, in order: the user's, or the app's four.
pub fn item_ids(config: &Value) -> Vec<String> {
    match config["status_items"].as_array() {
        Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        None => ["clock", "cpu", "mem", "diskio"].map(String::from).to_vec(),
    }
}

/// The costlier counter families the chosen items need (the app's
/// STATUS_GROUPS).
pub fn groups(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let g = match id.as_str() {
            "gpu" | "fps" => "gfx",
            "net" => "net",
            "remote" => "remote",
            "input" => "input",
            _ => continue,
        };
        if !out.iter().any(|o| o == g) {
            out.push(g.into());
        }
    }
    out
}

/// What the window adds to the machine's counters.
#[derive(Default, Clone)]
pub struct Here {
    pub clock: String,
    pub clock_rows: Vec<(String, String)>,
    pub pid: Option<u32>,
    pub running: Vec<String>,
    pub cwd: String,
    pub tabs: usize,
    pub panes: usize,
    pub hidden: usize,
    pub detached: usize,
    pub ended: usize,
    pub closing: usize,
    pub known: usize,
    /// The now-playing item's text, once the window has asked.
    pub playing: String,
    pub track: Option<crate::playing::Track>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Button {
    /// A PowerShell command, fire and forget.
    Run(&'static str, &'static str),
    Link(&'static str, &'static str),
}

pub struct Item {
    pub label: &'static str,
    pub text: String,
    pub rows: Vec<(String, String)>,
    pub buttons: Vec<Button>,
}

fn r(k: &str, v: impl Into<String>) -> (String, String) {
    (k.to_string(), v.into())
}

/// One item as the bar shows it and as its panel details it; None for an
/// id the prototype does not draw yet (the app's weather, air quality,
/// Claude Code, frame rate, remote session, input delay, and
/// counter and command items), which it skips as the app skips an id it
/// does not know.
pub fn item(id: &str, s: &SystemStats, h: &Here) -> Option<Item> {
    use Button::*;
    let b = |n: u64| fmt_bytes(n as f64);
    let it = |label, text: String, rows, buttons| Some(Item { label, text, rows, buttons });
    match id {
        "clock" => it("Clock", h.clock.clone(), h.clock_rows.clone(), vec![]),
        "cpu" => it(
            "CPU",
            format!("CPU {}", pct(s.cpu_pct)),
            vec![
                r("Usage", pct(s.cpu_pct)),
                r("Logical cores", std::thread::available_parallelism().map(|n| n.to_string()).unwrap_or("?".into())),
                r("Uptime", fmt_duration(s.uptime_s)),
            ],
            vec![Run("Task Manager", "Start-Process taskmgr")],
        ),
        "mem" => it(
            "Memory",
            format!("MEM {}/{}", b(s.mem_used), b(s.mem_total)),
            vec![
                r("Used", b(s.mem_used)),
                r("Free", b(s.mem_total.saturating_sub(s.mem_used))),
                r("Total", b(s.mem_total)),
                r("In use", if s.mem_total > 0 { pct(s.mem_used as f64 / s.mem_total as f64 * 100.0) } else { "—".into() }),
                r("Commit", format!("{} / {}", b(s.page_used), b(s.page_total))),
                r("Free commit", b(s.page_total.saturating_sub(s.page_used))),
            ],
            vec![],
        ),
        "diskio" => it(
            "Disk I/O",
            format!("D ↓{} ↑{}", fmt_rate(s.disk_read_bps), fmt_rate(s.disk_write_bps)),
            vec![
                r("Read", fmt_rate(s.disk_read_bps)),
                r("Write", fmt_rate(s.disk_write_bps)),
                r("Total", fmt_rate(s.disk_read_bps + s.disk_write_bps)),
                r("Source", "PDH \\PhysicalDisk(_Total)"),
            ],
            vec![Run("Resource Monitor", "Start-Process resmon")],
        ),
        "disk" => {
            let used = s.disk_total.saturating_sub(s.disk_free);
            it(
                "Disk free",
                format!("C: {}", b(s.disk_free)),
                vec![
                    r("Free", b(s.disk_free)),
                    r("Used", b(used)),
                    r("Total", b(s.disk_total)),
                    r("In use", if s.disk_total > 0 { pct(used as f64 / s.disk_total as f64 * 100.0) } else { "—".into() }),
                ],
                vec![Run("Disk Cleanup", "Start-Process cleanmgr"), Run("Open C:\\", "Start-Process explorer C:\\")],
            )
        }
        "battery" => it(
            "Battery",
            match s.battery_pct {
                None if s.battery_charging => "AC".into(),
                None => "BAT —".into(),
                Some(p) => format!("BAT {p}%{}", if s.battery_charging { "⚡" } else { "" }),
            },
            vec![
                r("Charge", s.battery_pct.map(|p| format!("{p}%")).unwrap_or("no battery".into())),
                r("Power", if s.battery_charging { "AC connected" } else { "on battery" }),
                r("Remaining", s.battery_minutes.map(|m| fmt_duration(m as u64 * 60)).unwrap_or("—".into())),
            ],
            vec![Run("Power settings", "Start-Process ms-settings:powersleep")],
        ),
        "uptime" => it("Uptime", format!("UP {}", fmt_duration(s.uptime_s)), vec![r("Uptime", fmt_duration(s.uptime_s))], vec![]),
        "gpu" => {
            let Some(g) = &s.gpu else { return it("GPU", "GPU …".into(), vec![r("GPU", "sampling…")], vec![]) };
            let mut rows = vec![r("Busiest engine", pct(g.busy_pct)), r("Dedicated memory", b(g.vram_used)), r("Shared memory", b(g.shared_used))];
            rows.extend(g.engines.iter().take(6).map(|e| r(&format!("Engine {}", e.kind), pct(e.pct))));
            for a in &g.adapters {
                rows.push(r(&a.name, if a.memory > 0 { b(a.memory) } else { "—".into() }));
                if !a.driver.is_empty() {
                    rows.push(r("  driver", a.driver.clone()));
                }
            }
            it("GPU", format!("GPU {}", pct(g.busy_pct)), rows, vec![Run("Display settings", "Start-Process ms-settings:display")])
        }
        "net" => {
            let Some(n) = &s.net else { return it("Network", "NET …".into(), vec![r("Network", "sampling…")], vec![]) };
            it(
                "Network",
                format!("NET ↓{} ↑{}", fmt_rate(n.rx_bps), fmt_rate(n.tx_bps)),
                vec![
                    r("Received", fmt_rate(n.rx_bps)),
                    r("Sent", fmt_rate(n.tx_bps)),
                    r("Busiest adapter", if n.iface.is_empty() { "—".into() } else { n.iface.clone() }),
                    r("Adapters counted", n.iface_count.to_string()),
                ],
                vec![Run("Network settings", "Start-Process ms-settings:network")],
            )
        }
        "procs" => it(
            "Processes",
            format!("P {}", s.processes.round()),
            vec![
                r("Processes", s.processes.round().to_string()),
                r("Threads", s.threads.round().to_string()),
                r("Threads per process", if s.processes > 0.0 { format!("{:.1}", s.threads / s.processes) } else { "—".into() }),
            ],
            vec![],
        ),
        "nowplaying" => {
            let rows = match &h.track {
                Some(t) => vec![
                    r("Title", if t.title.is_empty() { "—".into() } else { t.title.clone() }),
                    r("Artist", if t.artist.is_empty() { "—".into() } else { t.artist.clone() }),
                    r("Album", if t.album.is_empty() { "—".into() } else { t.album.clone() }),
                    r("State", if t.playing { "Playing" } else { "Paused" }),
                ],
                None => vec![
                    r("Status", if h.playing.contains("nothing") { "Nothing is playing" } else { "Reading…" }),
                    r("Source", "Windows media controls — Spotify, a browser, any player"),
                    r("Privacy", "Read on this machine only. Nothing is sent anywhere."),
                ],
            };
            it("Now playing", if h.playing.is_empty() { "♪ …".into() } else { h.playing.clone() }, rows, vec![])
        }
        "shellpid" => {
            let progs: Vec<&String> = h.running.iter().filter(|n| !crate::titles::is_shell(n)).collect();
            it(
                "Shell PID",
                h.pid.map(|p| format!("PID {p}")).unwrap_or("PID —".into()),
                vec![
                    r("Shell PID", h.pid.map(|p| p.to_string()).unwrap_or("—".into())),
                    r("Running inside", if progs.is_empty() { "just the shell".into() } else { progs.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ") }),
                    r("Working dir", if h.cwd.is_empty() { "—".into() } else { h.cwd.clone() }),
                    r("", "Anything running here is a child of this PID — match it in Task Manager by its parent."),
                ],
                vec![],
            )
        }
        "sessions" => it(
            "Sessions",
            format!("S {}{}", h.tabs, if h.panes > h.tabs { format!("/{}", h.panes) } else { String::new() }),
            vec![
                r("Open tabs", h.tabs.to_string()),
                r("Panes", h.panes.to_string()),
                r("Hidden", h.hidden.to_string()),
                r("Detached", h.detached.to_string()),
                r("Ended", h.ended.to_string()),
                r("Closing soon", h.closing.to_string()),
                r("Known to daemon", h.known.to_string()),
            ],
            vec![Link("GTerminal on GitHub", "https://github.com/guscatalano/GTerminal")],
        ),
        _ => None,
    }
}

/// The machine's counters now. Slow (PDH sleeps between samples on its
/// first call), so never on the UI thread.
pub fn sample(ids: &[String]) -> SystemStats {
    stats::system_stats(Some(groups(ids)))
}

/// The time as Windows formats it for this user, as the app's
/// toLocaleTimeString, and the panel's rows.
pub fn clock() -> (String, Vec<(String, String)>) {
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_LONGDATE};
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let fmt_time = |t: *const windows_sys::Win32::Foundation::SYSTEMTIME| {
        let mut buf = [0u16; 64];
        let n = unsafe { GetTimeFormatEx(std::ptr::null(), 0, t, std::ptr::null(), buf.as_mut_ptr(), 64) };
        String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
    };
    let fmt_date = |t: *const windows_sys::Win32::Foundation::SYSTEMTIME| {
        let mut buf = [0u16; 128];
        let n = unsafe { GetDateFormatEx(std::ptr::null(), DATE_LONGDATE, t, std::ptr::null(), buf.as_mut_ptr(), 128, std::ptr::null()) };
        String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
    };
    let (mut local, mut utc) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        GetLocalTime(&mut local);
        GetSystemTime(&mut utc);
    }
    let now = fmt_time(&local);
    let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let rows = vec![
        r("Local", format!("{}, {now}", fmt_date(&local))),
        r("UTC", format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond)),
        r("ISO 8601", format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond, utc.wMilliseconds)),
        r("Epoch (s)", epoch.to_string()),
    ];
    (now, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_read_as_the_app_writes_them() {
        let cases: [(f64, &str); 14] = [
            (0.0, "0B"),
            (512.0, "512B"),
            (999.0, "999B"),
            (1024.0, "1.0K"),
            (1023.0, "1023B"),
            (1536.0, "1.5K"),
            (102400.0, "100K"),
            (1048576.0, "1.0M"),
            (1073741824.0, "1.0G"),
            (1099511627776.0, "1.0T"),
            (1125899906842624.0, "1024T"),
            (-5.0, "0B"),
            (f64::NAN, "0B"),
            (f64::INFINITY, "0B"),
        ];
        for (n, want) in cases {
            assert_eq!(fmt_bytes(n), want, "{n}");
        }
        assert_eq!(fmt_rate(2048.0), "2.0K/s");
        assert_eq!(fmt_rate(0.0), "0B/s");
        for (s, want) in [(300, "5m"), (0, "0m"), (59, "0m"), (3661, "1h 1m"), (90061, "1d 1h"), (86400, "1d 0h"), (864000, "10d 0h")] {
            assert_eq!(fmt_duration(s), want, "{s}");
        }
        for (n, want) in [(12.4, "12%"), (12.5, "13%"), (0.0, "0%"), (100.0, "100%")] {
            assert_eq!(pct(n), want, "{n}");
        }
    }

    #[test]
    fn the_items_are_the_users_or_the_apps_four() {
        assert_eq!(item_ids(&json!({})), ["clock", "cpu", "mem", "diskio"]);
        assert_eq!(item_ids(&json!({"status_items": ["sessions", "gpu"]})), ["sessions", "gpu"]);
        assert_eq!(item_ids(&json!({"status_items": []})), Vec::<String>::new(), "an empty list is an empty bar");
        assert_eq!(groups(&["gpu".into(), "fps".into(), "net".into(), "cpu".into()]), ["gfx", "net"]);
    }

    #[test]
    fn items_render_as_the_apps() {
        let s = SystemStats { cpu_pct: 12.5, mem_used: 1536, mem_total: 1073741824, battery_pct: None, battery_charging: true, processes: 301.4, threads: 4000.0, ..Default::default() };
        let h = Here { tabs: 2, panes: 3, pid: Some(42), running: vec!["pwsh".into(), "vim".into()], ..Default::default() };
        let text = |id| item(id, &s, &h).unwrap().text;
        assert_eq!(text("cpu"), "CPU 13%");
        assert_eq!(text("mem"), "MEM 1.5K/1.0G");
        assert_eq!(text("battery"), "AC");
        assert_eq!(text("procs"), "P 301");
        assert_eq!(text("sessions"), "S 2/3");
        assert_eq!(text("shellpid"), "PID 42");
        assert_eq!(text("net"), "NET …", "before the first sample");
        let pid = item("shellpid", &s, &h).unwrap();
        assert_eq!(pid.rows[1], r("Running inside", "vim"), "the shell itself is not listed");
        assert!(item("weather", &s, &h).is_none(), "not drawn yet");
        assert_eq!(item("procs", &s, &h).unwrap().rows[2], r("Threads per process", "13.3"));
    }
}
