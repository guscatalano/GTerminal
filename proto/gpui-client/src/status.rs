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

#[allow(dead_code)]
pub mod weather {
    include!(concat!(env!("OUT_DIR"), "/weather.rs"));
}

#[allow(dead_code)]
pub mod claude_usage {
    include!(concat!(env!("OUT_DIR"), "/claude_usage.rs"));
}

use serde_json::Value;
use std::collections::HashMap;
pub use stats::SystemStats;

/// Every performance object on this machine, for the counter browser.
pub fn perf_objects() -> Result<Vec<String>, String> {
    stats::perf_objects()
}

/// An object's counters and instances.
pub fn perf_items(object: &str) -> Result<(Vec<String>, Vec<String>), String> {
    stats::perf_items(object.to_string()).map(|i| (i.counters, i.instances))
}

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

/// Token counts, as format.ts's fmtTokens: thousands, not KiB.
pub fn fmt_tokens(n: f64) -> String {
    if !n.is_finite() || n <= 0.0 {
        return "0".into();
    }
    let units = ["", "K", "M", "B"];
    let (mut n, mut i) = (n, 0);
    while n >= 1000.0 && i < units.len() - 1 {
        n /= 1000.0;
        i += 1;
    }
    if n >= 100.0 || i == 0 { format!("{}{}", n.round(), units[i]) } else { format!("{n:.1}{}", units[i]) }
}

/// A counter item's value, as the app's formatPerf.
pub fn fmt_perf(v: f64, format: &str) -> String {
    match format {
        "bytes" => fmt_bytes(v),
        "rate" => fmt_rate(v),
        "pct" => pct(v),
        "int" => format!("{}", v.round()),
        _ if v >= 100.0 => format!("{}", v.round()),
        _ => format!("{v:.2}"),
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
    /// The window's frame rate, average and worst frame, in ms.
    pub frames: Vec<f64>,
    pub extra: Extra,
    pub config: Value,
}

/// What the slower items fetched: each on its own clock, off the UI thread.
#[derive(Default, Clone)]
pub struct Extra {
    pub weather: Option<weather::Report>,
    pub weather_error: String,
    pub claude: Option<claude_usage::Report>,
    pub claude_error: String,
    /// Performance counters by path, command items' output by id.
    pub perf: HashMap<String, f64>,
    pub custom: HashMap<String, String>,
}

/// The fetching clocks: when each slow thing was last asked for.
#[derive(Default)]
pub struct Clocks {
    weather: Option<std::time::Instant>,
    /// What the last weather was asked for: a new postcode, country or unit
    /// asks again at once, as the app's weatherLastRun = 0.
    weather_for: String,
    claude: Option<std::time::Instant>,
    custom: HashMap<String, std::time::Instant>,
}

/// One pass of the app's sampleStatus past the counters: perf counters
/// every tick; weather every 10 min (a minute after a failure) and only
/// with a postcode set; Claude Code usage every minute; each command item
/// on its own interval_s (never under 2 s), in the active tab's folder.
/// Slow, so never on the UI thread.
pub fn sample_extra(ids: &[String], config: &Value, cwd: Option<String>, clocks: &mut Clocks, mut x: Extra) -> Extra {
    use std::time::{Duration, Instant};
    let due = |at: &Option<Instant>, every: Duration| at.is_none_or(|t| t.elapsed() >= every);
    let paths: Vec<String> = config["status_perf"].as_array().into_iter().flatten().filter(|p| p["id"].as_str().is_some_and(|i| ids.iter().any(|x| x == i))).filter_map(|p| p["path"].as_str().map(str::to_string)).collect();
    if !paths.is_empty() {
        x.perf.extend(stats::perf_counters(paths));
    }
    if ids.iter().any(|i| i == "weather" || i == "aqi") {
        let zip = config["weather_zip"].as_str().unwrap_or("").trim().to_string();
        let country = config["weather_country"].as_str().map(str::trim).filter(|c| !c.is_empty()).unwrap_or("us").to_lowercase();
        let fahrenheit = config["weather_fahrenheit"].as_bool() != Some(false);
        let asked = format!("{zip}|{country}|{fahrenheit}");
        if clocks.weather_for != asked {
            clocks.weather_for = asked;
            clocks.weather = None;
            x.weather = None;
            x.weather_error.clear();
        }
        if !zip.is_empty() && due(&clocks.weather, Duration::from_secs(600)) {
            match weather::fetch(&zip, &country, fahrenheit) {
                Ok(w) => {
                    x.weather = Some(w);
                    x.weather_error.clear();
                    clocks.weather = Some(Instant::now());
                }
                Err(e) => {
                    x.weather_error = e;
                    clocks.weather = Instant::now().checked_sub(Duration::from_secs(540));
                }
            }
        }
    }
    if ids.iter().any(|i| i == "claude") && due(&clocks.claude, Duration::from_secs(60)) {
        clocks.claude = Some(Instant::now());
        x.claude = Some(match std::env::var("USERPROFILE") {
            Ok(home) => claude_usage::fetch_today(&std::path::Path::new(&home).join(".claude")),
            Err(_) => claude_usage::Report::default(),
        });
    }
    for c in config["status_custom"].as_array().into_iter().flatten() {
        let (Some(id), Some(command)) = (c["id"].as_str(), c["command"].as_str()) else { continue };
        if !ids.iter().any(|i| i == id) {
            continue;
        }
        let every = Duration::from_secs(c["interval_s"].as_u64().unwrap_or(10).max(2));
        if !due(&clocks.custom.get(id).copied(), every) {
            continue;
        }
        clocks.custom.insert(id.to_string(), Instant::now());
        if let Ok(out) = stats::status_command(command.to_string(), cwd.clone()) {
            x.custom.insert(id.to_string(), out);
        }
    }
    x
}

#[derive(Clone, Debug, PartialEq)]
pub enum Button {
    /// A PowerShell command, fire and forget.
    Run(&'static str, &'static str),
    Link(&'static str, &'static str),
}

pub struct Item {
    pub label: String,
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
    let it = |label: &str, text: String, rows, buttons| Some(Item { label: label.to_string(), text, rows, buttons });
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
        "weather" | "aqi" => {
            let zip = h.config["weather_zip"].as_str().unwrap_or("").trim().to_string();
            let x = &h.extra;
            let waiting = vec![r("Postcode", if zip.is_empty() { "not set".into() } else { zip.clone() }), r("Status", if !x.weather_error.is_empty() { x.weather_error.clone() } else if zip.is_empty() { "Set one in Settings → Weather".into() } else { "loading…".into() })];
            let when = |ms: u64| crate::status::local_time(ms);
            if id == "weather" {
                let text = match &x.weather {
                    Some(w) => format!("{}{} {}", w.temp.round(), w.unit, w.conditions),
                    None if !x.weather_error.is_empty() => "wx —".into(),
                    None if !zip.is_empty() => "wx …".into(),
                    None => "wx: set a postcode".into(),
                };
                let (rows, buttons) = match &x.weather {
                    Some(w) => (
                        vec![
                            r("Place", w.place.clone()),
                            r("Temperature", format!("{}{}", w.temp.round(), w.unit)),
                            r("Feels like", format!("{}{}", w.feels_like.round(), w.unit)),
                            r("Conditions", w.conditions.clone()),
                            r("Humidity", format!("{}%", w.humidity.round())),
                            r("Wind", format!("{} {}", w.wind.round(), w.wind_unit)),
                            r("Updated", when(w.fetched_ms)),
                        ],
                        vec![Link("Forecast", "https://open-meteo.com/")],
                    ),
                    None => (waiting, vec![]),
                };
                it("Weather", text, rows, buttons)
            } else {
                let text = match x.weather.as_ref().and_then(|w| w.aqi.map(|a| (a, w))) {
                    Some((a, w)) => format!("AQI {} {}", a.round(), w.aqi_label),
                    None if !zip.is_empty() => "AQI —".into(),
                    None => "AQI: set a postcode".into(),
                };
                let (rows, buttons) = match &x.weather {
                    Some(w) => (
                        vec![
                            r("Place", w.place.clone()),
                            r("US AQI", w.aqi.map(|a| format!("{}", a.round())).unwrap_or("—".into())),
                            r("Band", w.aqi_label.clone()),
                            r("PM2.5", w.pm2_5.map(|v| format!("{v:.1} µg/m³")).unwrap_or("—".into())),
                            r("PM10", w.pm10.map(|v| format!("{v:.1} µg/m³")).unwrap_or("—".into())),
                            r("Updated", when(w.fetched_ms)),
                        ],
                        vec![Link("About the AQI", "https://www.airnow.gov/aqi/aqi-basics/")],
                    ),
                    None => (waiting, vec![]),
                };
                it("Air quality", text, rows, buttons)
            }
        }
        "claude" => {
            let x = &h.extra;
            let scope = r("Scope", "Claude Code (CLI) only. Desktop app usage is not included; it is not stored on this machine.");
            let sum = |i: u64, o: u64, cw: u64, cr: u64| (i + o + cw + cr) as f64;
            match x.claude.as_ref().filter(|u| u.messages > 0) {
                None => it("Claude Code", "Claude Code —".into(), vec![scope, r("Status", if x.claude_error.is_empty() { "No Claude Code usage recorded for today".into() } else { x.claude_error.clone() })], vec![]),
                Some(u) => {
                    let mut rows = vec![
                        scope,
                        r("Input tokens", fmt_tokens(u.input_tokens as f64)),
                        r("Output tokens", fmt_tokens(u.output_tokens as f64)),
                        r("Cache writes", fmt_tokens(u.cache_creation_tokens as f64)),
                        r("Cache reads", fmt_tokens(u.cache_read_tokens as f64)),
                        r("Sessions today", u.sessions.to_string()),
                        r("Messages today", u.messages.to_string()),
                    ];
                    for m in &u.by_model {
                        rows.push(r(&m.model, format!("{} tok, {} msg", fmt_tokens(sum(m.input_tokens, m.output_tokens, m.cache_creation_tokens, m.cache_read_tokens)), m.messages)));
                    }
                    if let Some(c) = u.all_time_cost_usd {
                        let label = if u.cost_as_of.is_empty() { "All-time API-equivalent value".to_string() } else { format!("All-time API-equivalent value (as of {})", u.cost_as_of) };
                        rows.push(r(&label, format!("${c:.2}")));
                    }
                    it("Claude Code", format!("Claude Code {} tok", fmt_tokens(sum(u.input_tokens, u.output_tokens, u.cache_creation_tokens, u.cache_read_tokens))), rows, vec![])
                }
            }
        }
        "fps" => {
            let n = h.frames.len() as f64;
            let avg = if n > 0.0 { h.frames.iter().sum::<f64>() / n } else { 0.0 };
            let worst = h.frames.iter().cloned().fold(0.0, f64::max);
            let fps = if avg > 0.0 { (1000.0 / avg).round() } else { 0.0 };
            let mut rows = vec![r("Frame rate", format!("{fps} fps")), r("Frame time", format!("{avg:.1} ms")), r("Worst frame", format!("{worst:.1} ms")), r("Renderer", "GPU (gpui)")];
            if let Some(g) = &s.gpu {
                rows.push(r("GPU busy", pct(g.busy_pct)));
                if let Some(a) = g.adapters.first() {
                    rows.push(r("Adapter", a.name.clone()));
                }
            }
            it("Frame rate", format!("{fps} fps"), rows, vec![])
        }
        "remote" => {
            let Some(rm) = &s.remote else { return it("Remote session", "RDP …".into(), vec![r("Session", "sampling…")], vec![]) };
            let text = if !rm.is_remote { "local".to_string() } else if rm.rtt_ms > 0.0 { format!("RDP {:.0}ms", rm.rtt_ms) } else { "RDP".into() };
            let mut rows = vec![
                r("This session", if rm.is_remote { "remote (RDP)" } else { "local console" }),
                r("Active sessions", format!("{}", rm.active_sessions.round())),
                r("Total sessions", format!("{}", rm.total_sessions.round())),
            ];
            if rm.is_remote {
                let or_dash = |v: f64, f: String| if v > 0.0 { f } else { "—".into() };
                rows.extend([
                    r("Round trip", or_dash(rm.rtt_ms, format!("{:.1} ms", rm.rtt_ms))),
                    r("Bandwidth", or_dash(rm.bandwidth_kbps, format!("{} kbps", rm.bandwidth_kbps.round()))),
                    r("Packet loss", if rm.loss_pct > 0.0 { pct(rm.loss_pct) } else { "0%".into() }),
                    r("Output frames", or_dash(rm.fps, format!("{:.0} fps", rm.fps))),
                    r("Encode time", or_dash(rm.encode_ms, format!("{:.1} ms", rm.encode_ms))),
                    r("Frames skipped", format!("{:.1}", rm.frames_skipped)),
                ]);
            } else {
                rows.push(r("RemoteFX", "not applicable on a local session"));
            }
            it("Remote session", text, rows, vec![])
        }
        "input" => {
            let Some(i) = &s.input else { return it("Input delay", "IN …".into(), vec![r("Input delay", "sampling…")], vec![]) };
            let ms = |v: f64| if i.available { format!("{} ms", v.round()) } else { "—".into() };
            it(
                "Input delay",
                if i.available { format!("IN {}ms", i.session_max_ms.round()) } else { "IN —".into() },
                vec![
                    r("Session worst", ms(i.session_max_ms)),
                    r("Process worst", ms(i.process_max_ms)),
                    r("Worst process", if i.worst_process.is_empty() { "—".into() } else { i.worst_process.clone() }),
                    r("Source", "User Input Delay per Session/Process"),
                ],
                vec![Run("Services", "Start-Process services.msc")],
            )
        }
        _ => {
            // The user's own: a performance counter, then a command item.
            let find = |key: &str| h.config[key].as_array().into_iter().flatten().find(|x| x["id"].as_str() == Some(id)).cloned();
            if let Some(p) = find("status_perf") {
                let path = p["path"].as_str().unwrap_or("").to_string();
                let label = p["label"].as_str().filter(|l| !l.is_empty()).unwrap_or(&path).to_string();
                let short = p["label"].as_str().unwrap_or("").to_string();
                let v = h.extra.perf.get(&path).copied();
                let f = p["format"].as_str().unwrap_or("");
                return it(
                    &label,
                    match v { Some(v) => format!("{short} {}", fmt_perf(v, f)), None => format!("{short} …") },
                    vec![r("Value", v.map(|v| fmt_perf(v, f)).unwrap_or("sampling…".into())), r("Raw", v.map(|v| v.to_string()).unwrap_or("—".into())), r("Counter", path.clone())],
                    vec![Run("Performance Monitor", "Start-Process perfmon")],
                );
            }
            let c = find("status_custom")?;
            let command = c["command"].as_str().unwrap_or("").to_string();
            let short = c["label"].as_str().unwrap_or("").to_string();
            let label = if short.is_empty() { command.clone() } else { short.clone() };
            let out = h.extra.custom.get(id).cloned();
            it(
                &label,
                match &out { Some(v) => format!("{short} {v}"), None => format!("{short} …") },
                vec![
                    r("Output", out.unwrap_or("—".into())),
                    r("Command", command),
                    r("Every", format!("{}s", c["interval_s"].as_u64().unwrap_or(10))),
                    r("Working folder", if h.cwd.is_empty() { "the active tab's folder".into() } else { h.cwd.clone() }),
                ],
                vec![],
            )
        }
    }
}

/// An epoch time as Windows says the time of day for this user (the
/// app's toLocaleTimeString).
pub fn local_time(ms: u64) -> String {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Globalization::GetTimeFormatEx;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = (ms as u128 * 10_000 + 116_444_736_000_000_000) as u64;
    let ft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return "—".into();
        }
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetTimeFormatEx(std::ptr::null(), 0, &local, std::ptr::null(), buf.as_mut_ptr(), 64) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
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
    fn tokens_and_counters_read_as_the_apps() {
        // format.mjs's cases.
        for (n, want) in [(0.0, "0"), (227.0, "227"), (6421.0, "6.4K"), (1000.0, "1.0K"), (102400.0, "102K"), (1234567.0, "1.2M"), (-5.0, "0"), (f64::NAN, "0")] {
            assert_eq!(fmt_tokens(n), want, "{n}");
        }
        assert_eq!(fmt_perf(12.345, ""), "12.35");
        assert_eq!(fmt_perf(123.4, ""), "123");
        assert_eq!(fmt_perf(50.0, "pct"), "50%");
        assert_eq!(fmt_perf(2048.0, "bytes"), "2.0K");
    }

    #[test]
    fn the_users_items_draw_from_config() {
        let s = SystemStats::default();
        let config = serde_json::json!({
            "weather_zip": "98052",
            "status_perf": [{"id": "p1", "label": "Q", "path": "\\X\\Y", "format": "int"}],
            "status_custom": [{"id": "c1", "label": "git", "command": "git branch --show-current", "interval_s": 5}],
        });
        let mut h = Here { config, cwd: "C:\\src".into(), ..Default::default() };
        assert_eq!(item("weather", &s, &h).unwrap().text, "wx …", "a postcode, nothing yet");
        assert_eq!(item("p1", &s, &h).unwrap().text, "Q …");
        assert_eq!(item("c1", &s, &h).unwrap().text, "git …");
        h.extra.perf.insert("\\X\\Y".into(), 41.6);
        h.extra.custom.insert("c1".into(), "main".into());
        h.extra.weather_error = "no such postcode: 98052".into();
        assert_eq!(item("p1", &s, &h).unwrap().text, "Q 42");
        assert_eq!(item("c1", &s, &h).unwrap().text, "git main");
        assert_eq!(item("c1", &s, &h).unwrap().rows[2], r("Every", "5s"));
        assert_eq!(item("weather", &s, &h).unwrap().text, "wx —");
        assert_eq!(item("weather", &s, &h).unwrap().rows[1], r("Status", "no such postcode: 98052"));
        assert_eq!(item("aqi", &s, &h).unwrap().text, "AQI —");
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
        assert_eq!(text("weather"), "wx: set a postcode");
        assert_eq!(text("aqi"), "AQI: set a postcode");
        assert_eq!(text("claude"), "Claude Code —");
        assert_eq!(text("remote"), "RDP …");
        assert!(item("nonsense", &s, &h).is_none(), "an id nobody knows is dropped, as the app's");
        assert_eq!(item("procs", &s, &h).unwrap().rows[2], r("Threads per process", "13.3"));
    }
}
