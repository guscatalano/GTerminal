//! History: the transcripts the daemon keeps of every session (for
//! history_days), listed, searched line by line, read back and exported -
//! the app's history_list and history_read (src-tauri/src/lib.rs),
//! histsearch.ts and export.ts, ported with every case of their tests.

use gterminal_core::mux;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// "{created_ms}-{id}": names the transcript's .log and .json.
    pub stem: String,
    pub id: u32,
    pub created_ms: u64,
    pub ended_ms: Option<u64>,
    pub cwd: String,
    pub shell: String,
    pub bytes: u64,
}

/// Every transcript, newest first.
pub fn list() -> Vec<Entry> {
    list_in(&mux::history_dir())
}

pub fn list_in(dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(meta) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<mux::HistoryMeta>(&t).ok()) else { continue };
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let bytes = std::fs::metadata(dir.join(format!("{stem}.log"))).map(|m| m.len()).unwrap_or(0);
        out.push(Entry { stem, id: meta.id, created_ms: meta.created_ms, ended_ms: meta.ended_ms, cwd: meta.cwd, shell: meta.shell, bytes });
    }
    out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms));
    out
}

/// Digits and dashes only: the stem is joined onto the history folder, so
/// nothing in it may lead out of it.
pub fn valid_stem(stem: &str) -> bool {
    !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit() || c == '-')
}

pub fn read(stem: &str) -> Option<String> {
    read_in(&mux::history_dir(), stem)
}

pub fn read_in(dir: &Path, stem: &str) -> Option<String> {
    if !valid_stem(stem) {
        return None;
    }
    std::fs::read(dir.join(format!("{stem}.log"))).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// Zero-based line, after the escapes are gone.
    pub line: usize,
    pub text: String,
    /// Where the match starts in `text`, in characters.
    pub at: usize,
}

/// How many hits one transcript may give: past this it is one result
/// with a lot of noise, and the transcript's own find takes over.
pub const MAX_HITS_PER_SESSION: usize = 8;

/// Every line holding `needle`, any case. A bare carriage return is a
/// repaint of the line so far, so only what follows the last one counts.
pub fn find_hits(text: &str, needle: &str) -> Vec<Hit> {
    let n = needle.trim().to_lowercase();
    if n.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, raw) in text.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let l = match raw.rfind('\r') {
            Some(cr) => &raw[cr + 1..],
            None => raw,
        };
        let line = l.trim_end();
        let lower = line.to_lowercase();
        if let Some(byte) = lower.find(&n) {
            let at = lower[..byte].chars().count();
            out.push(Hit { line: i, text: line.to_string(), at });
            if out.len() >= MAX_HITS_PER_SESSION {
                break;
            }
        }
    }
    out
}

/// The part of a long line around its match, with an ellipsis at each
/// end that was cut.
pub fn excerpt(hit: &Hit, needle_len: usize, width: usize) -> String {
    let chars: Vec<char> = hit.text.chars().collect();
    if chars.len() <= width {
        return hit.text.clone();
    }
    let half = width.saturating_sub(needle_len) / 2;
    let mut start = hit.at.saturating_sub(half);
    let end = (start + width).min(chars.len());
    if end - start < width {
        start = end.saturating_sub(width);
    }
    let head = if start > 0 { "…" } else { "" };
    let tail = if end < chars.len() { "…" } else { "" };
    format!("{head}{}{tail}", chars[start..end].iter().collect::<String>())
}

/// Text with every escape sequence gone: for a bug report.
pub fn to_text(raw: &str) -> String {
    strip(raw, false).replace("\r\n", "\n").replace('\r', "\n")
}

/// The escapes export.ts removes: OSC, DCS/APC/PM/SOS, and two-byte ones;
/// CSI too unless `keep_csi`, for the HTML renderer that reads colours.
fn strip(raw: &str, keep_csi: bool) -> String {
    let b: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != '\x1b' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let k = b[i + 1];
        match k {
            ']' => {
                // OSC, to BEL or ST.
                let mut j = i + 2;
                while j < b.len() && b[j] != '\x07' && b[j] != '\x1b' {
                    j += 1;
                }
                if j < b.len() && b[j] == '\x07' {
                    i = j + 1;
                } else if j + 1 < b.len() && b[j] == '\x1b' && b[j + 1] == '\\' {
                    i = j + 2;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            'P' | '_' | '^' | 'X' => {
                let mut j = i + 2;
                while j < b.len() && b[j] != '\x1b' {
                    j += 1;
                }
                if j + 1 < b.len() && b[j + 1] == '\\' {
                    i = j + 2;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            '[' => {
                // CSI: parameters 0x30-0x3f, intermediates 0x20-0x2f, a final 0x40-0x7e.
                let mut j = i + 2;
                while j < b.len() && ('0'..='?').contains(&b[j]) {
                    j += 1;
                }
                while j < b.len() && (' '..='/').contains(&b[j]) {
                    j += 1;
                }
                if j < b.len() && ('@'..='~').contains(&b[j]) {
                    if keep_csi {
                        out.extend(&b[i..=j]);
                    }
                    i = j + 1;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            '@'..='Z' | '\\'..='_' => i += 2,
            _ => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    out
}

const PALETTE: [&str; 16] = [
    "#3b3b3b", "#c62828", "#2e7d32", "#a66d00", "#1565c0", "#7b1fa2", "#00838f", "#9e9e9e", "#6b6b6b", "#e53935", "#43a047", "#c9a100", "#1e88e5", "#8e24aa", "#00acc1", "#212121",
];

#[derive(Clone, Default, PartialEq)]
struct Style {
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn style_attr(st: &Style) -> String {
    let mut parts = Vec::new();
    if let Some(c) = &st.fg {
        parts.push(format!("color:{c}"));
    }
    if let Some(c) = &st.bg {
        parts.push(format!("background:{c}"));
    }
    if st.bold {
        parts.push("font-weight:600".into());
    }
    if st.dim {
        parts.push("opacity:.6".into());
    }
    if st.italic {
        parts.push("font-style:italic".into());
    }
    if st.underline {
        parts.push("text-decoration:underline".into());
    }
    parts.join(";")
}

fn xterm256(i: u32) -> String {
    if i >= 232 {
        let v = 8 + (i - 232) * 10;
        return format!("rgb({v},{v},{v})");
    }
    let c = i - 16;
    let step = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
    format!("rgb({},{},{})", step(c / 36), step(c % 36 / 6), step(c % 6))
}

fn apply_sgr(st: &Style, params: &str) -> Style {
    let mut out = st.clone();
    let nums: Vec<u32> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
    let mut i = 0;
    while i < nums.len() {
        let n = nums[i];
        match n {
            0 => out = Style::default(),
            1 => out.bold = true,
            2 => out.dim = true,
            3 => out.italic = true,
            4 => out.underline = true,
            22 => {
                out.bold = false;
                out.dim = false;
            }
            23 => out.italic = false,
            24 => out.underline = false,
            39 => out.fg = None,
            49 => out.bg = None,
            30..=37 => out.fg = Some(PALETTE[(n - 30) as usize].into()),
            90..=97 => out.fg = Some(PALETTE[(n - 90 + 8) as usize].into()),
            40..=47 => out.bg = Some(PALETTE[(n - 40) as usize].into()),
            100..=107 => out.bg = Some(PALETTE[(n - 100 + 8) as usize].into()),
            38 | 48 if nums.get(i + 1) == Some(&5) => {
                let idx = nums.get(i + 2).copied().unwrap_or(0);
                let c = if idx < 16 { PALETTE[idx as usize].to_string() } else { xterm256(idx.min(255)) };
                if n == 38 { out.fg = Some(c) } else { out.bg = Some(c) }
                i += 2;
            }
            38 | 48 if nums.get(i + 1) == Some(&2) => {
                let g = |k: usize| nums.get(i + k).copied().unwrap_or(0);
                let c = format!("rgb({},{},{})", g(2), g(3), g(4));
                if n == 38 { out.fg = Some(c) } else { out.bg = Some(c) }
                i += 4;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Colours and weight kept, everything else stepped over; a carriage
/// return replaces the line so far, as a progress bar means it.
pub fn to_html(raw: &str, title: &str) -> String {
    let cleaned = strip(raw, true);
    let mut st = Style::default();
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut span = String::new();
    let flush = |line: &mut String, span: &mut String, st: &Style| {
        if span.is_empty() {
            return;
        }
        let attr = style_attr(st);
        if attr.is_empty() {
            line.push_str(&escape_html(span));
        } else {
            line.push_str(&format!("<span style=\"{attr}\">{}</span>", escape_html(span)));
        }
        span.clear();
    };
    let c: Vec<char> = cleaned.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\x1b' && c.get(i + 1) == Some(&'[') {
            let mut j = i + 2;
            while j < c.len() && ('0'..='?').contains(&c[j]) {
                j += 1;
            }
            let params: String = c[i + 2..j].iter().collect();
            while j < c.len() && (' '..='/').contains(&c[j]) {
                j += 1;
            }
            if j < c.len() {
                if c[j] == 'm' {
                    flush(&mut line, &mut span, &st);
                    st = apply_sgr(&st, &params);
                }
                i = j + 1;
                continue;
            }
        }
        match ch {
            '\n' => {
                flush(&mut line, &mut span, &st);
                lines.push(std::mem::take(&mut line));
            }
            // A line end. The app's transcriptToHtml reads the \r of a \r\n
            // as a repaint and so drops every line ConPTY writes - its
            // HTML export of a real session is an empty page. Here a \r\n
            // ends the line, and only a lone \r repaints it.
            '\r' if c.get(i + 1) == Some(&'\n') => {}
            '\r' => {
                flush(&mut line, &mut span, &st);
                line.clear();
            }
            _ if ch >= ' ' || ch == '\t' => span.push(ch),
            _ => {}
        }
        i += 1;
    }
    flush(&mut line, &mut span, &st);
    if !line.is_empty() {
        lines.push(line);
    }
    format!(
        "<!doctype html>\n<meta charset=\"utf-8\">\n<title>{t}</title>\n<style>\n  body {{ margin: 0; background: #fbfbfa; color: #1a1a1a; }}\n  @media (prefers-color-scheme: dark) {{ body {{ background: #111; color: #e6e6e6; }} }}\n  pre {{ margin: 0; padding: 20px 24px; font: 13px/1.45 ui-monospace, Consolas, \"Cascadia Mono\", monospace; white-space: pre-wrap; word-break: break-word; }}\n  h1 {{ font: 500 14px system-ui, sans-serif; margin: 0; padding: 14px 24px 0; opacity: .7; }}\n</style>\n<h1>{t}</h1>\n<pre>{body}</pre>\n",
        t = escape_html(title),
        body = lines.join("\n")
    )
}

/// The local date and time of a moment, from Windows (year, month, day,
/// hour, minute).
pub fn local(ms: u64) -> (u16, u16, u16, u16, u16) {
    let st = local_systemtime(ms);
    (st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
}

fn local_systemtime(ms: u64) -> windows_sys::Win32::Foundation::SYSTEMTIME {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // 100 ns ticks since 1601.
    let ticks = ms * 10_000 + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut here: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc);
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here) == 0 {
            here = utc;
        }
    }
    here
}

/// "Dec 28, 3:04 PM", in the user's own format (the app's fmtStamp).
pub fn stamp(ms: u64) -> String {
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    let st = local_systemtime(ms);
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let fmt = wide("MMM d");
    let mut d = [0u16; 64];
    let mut t = [0u16; 64];
    let dn = unsafe { GetDateFormatEx(std::ptr::null(), 0, &st, fmt.as_ptr(), d.as_mut_ptr(), 64, std::ptr::null()) };
    let tn = unsafe { GetTimeFormatEx(std::ptr::null(), TIME_NOSECONDS, &st, std::ptr::null(), t.as_mut_ptr(), 64) };
    let s = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize]);
    format!("{}, {}", s(&d, dn), s(&t, tn))
}

/// "gterminal 2026-09-15 0905 pwsh.txt": when and what, no collisions.
pub fn export_filename(created_ms: u64, shell: &str, ext: &str) -> String {
    let (y, mo, d, h, mi) = local(created_ms);
    let sh = if shell.is_empty() { "shell" } else { shell };
    let mut safe = String::new();
    let mut dash = false;
    for ch in sh.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash {
            safe.push('-');
            dash = true;
        }
    }
    format!("gterminal {y}-{mo:02}-{d:02} {h:02}{mi:02} {safe}.{ext}")
}

/// Where an export goes: the user's Downloads folder (GTPROTO_EXPORT_DIR
/// overrides it), never the app's own state folder, as write_export.
pub fn export_dir() -> PathBuf {
    std::env::var_os("GTPROTO_EXPORT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

pub fn write_export(path: &Path, contents: &str) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("the export path has to be absolute".into());
    }
    if path.starts_with(mux::state_dir()) {
        return Err("not into the app's own state directory".into());
    }
    std::fs::write(path, contents).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Written after a transcript in the viewer, so whatever modes the session
/// left on (the alternate screen, a hidden cursor) do not hide what it
/// printed. A copy of mux.rs's MODE_RESET, which is private to the core;
/// a test keeps the two the same, as the app's tests/modereset.mjs does.
pub const MODE_RESET: &str = "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?1049l\x1b[?47l\x1b[?1004l\x1b[?9001l\x1b[?25h\x1b[?7h\x1b[?6l\x1b7\x1b[r\x1b8\x1b[0m\r\n";

/// "1.5 MB" or "12 KB": a transcript's size (format.ts's fmtSize).
pub fn size(b: u64) -> String {
    if b >= 1_048_576 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else {
        format!("{} KB", ((b as f64 / 1024.0).round() as u64).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const E: &str = "\x1b";

    #[test]
    fn hits_are_found_as_the_app_finds_them() {
        let transcript = "PS C:\\repo> cargo build\n   Compiling gterminal v0.1.0\nerror[E0308]: mismatched types\nPS C:\\repo> ";
        assert_eq!(find_hits("hit here   \nmiss", "hit")[0].text, "hit here", "the line comes back whole, trailing space gone");
        assert_eq!(find_hits(transcript, "COMPILING").len(), 1, "matching ignores case");
        assert_eq!(find_hits(transcript, "  cargo  ").len(), 1, "and so does the needle's own whitespace");
        assert!(find_hits(transcript, "   ").is_empty());
        assert!(find_hits(transcript, "zebra").is_empty());
        assert_eq!(find_hits("a\r\nb\nc", "c")[0].line, 2, "CRLF and LF split the same");
        assert_eq!(find_hits("Oecho NEEDLE-IN\recho NEEDLE-IN-OP", "needle")[0].text, "echo NEEDLE-IN-OP", "a repaint keeps the last frame");
        let noisy = (0..50).map(|_| "word").collect::<Vec<_>>().join("\n");
        assert_eq!(find_hits(&noisy, "word").len(), MAX_HITS_PER_SESSION);
        assert_eq!(find_hits(&noisy, "word")[0].line, 0, "the cap keeps the earliest");
    }

    #[test]
    fn excerpts_are_cut_as_the_app_cuts_them() {
        let long = format!("{}NEEDLE{}", "x".repeat(200), "y".repeat(200));
        let shown = excerpt(&find_hits(&long, "needle")[0], 6, 60);
        assert!(shown.chars().count() <= 62);
        assert!(shown.contains("NEEDLE"));
        assert!(shown.starts_with('…') && shown.ends_with('…'));
        assert_eq!(excerpt(&Hit { line: 0, text: "short".into(), at: 0 }, 5, 96), "short");
        let early = format!("NEEDLE{}", "z".repeat(200));
        assert!(excerpt(&find_hits(&early, "needle")[0], 6, 40).starts_with("NEEDLE"));
    }

    #[test]
    fn text_export_matches_the_app() {
        assert_eq!(to_text(&format!("{E}[31mred{E}[0m plain")), "red plain");
        assert_eq!(to_text(&format!("{E}]133;A\x07PS> {E}]133;B\x07dir")), "PS> dir");
        assert_eq!(to_text(&format!("{E}]0;title\x07text")), "text");
        assert_eq!(to_text(&format!("{E}[?1049hhidden{E}[?1049l")), "hidden");
        assert_eq!(to_text("a\r\nb"), "a\nb");
        assert_eq!(to_text(&format!("before{E}Pq#0~~~~{E}\\after")), "beforeafter");
    }

    #[test]
    fn html_export_matches_the_app() {
        let red = to_html(&format!("{E}[31mfailed{E}[0m ok"), "t");
        assert!(red.contains("<span style=\"color:#c62828\">failed</span> ok"));
        assert!(to_html(&format!("{E}[1mb{E}[0m"), "t").contains("font-weight:600"));
        assert!(to_html(&format!("{E}[38;5;196mx{E}[0m"), "t").contains("rgb("));
        assert!(to_html(&format!("{E}[38;2;10;20;30mx{E}[0m"), "t").contains("rgb(10,20,30)"));
        assert!(to_html("<script>alert(1)</script>", "t").contains("&lt;script&gt;"));
        assert!(to_html("x", "<b>").contains("&lt;b&gt;"));
        assert!(to_html("10%\r50%\rdone", "t").contains("<pre>done</pre>"));
        let moved = to_html(&format!("{E}[2J{E}[Hclean"), "t");
        assert!(!moved.contains("[2J") && !moved.contains("[H"));
        assert_eq!(to_html(&format!("{E}[32ma\nb{E}[0m"), "t").matches("color:#2e7d32").count(), 2);
        // Not the app's behaviour, which loses these: see to_html.
        assert!(to_html("first line\r\nsecond line\r\n", "t").contains("<pre>first line\nsecond line</pre>"), "a CRLF line is kept");
        assert!(to_html("10%\r\n50%\rdone\r\n", "t").contains("<pre>10%\ndone</pre>"), "and a lone CR still repaints");
    }

    #[test]
    fn names_and_sizes() {
        let (y, mo, d, h, mi) = local(0);
        let name = export_filename(0, "Windows PowerShell", "html");
        assert_eq!(name, format!("gterminal {y}-{mo:02}-{d:02} {h:02}{mi:02} windows-powershell.html"));
        assert!(export_filename(0, "pwsh", "txt").ends_with(" pwsh.txt"));
        assert_eq!(size(512), "1 KB");
        assert_eq!(size(1536 * 1024), "1.5 MB");
        assert!(valid_stem("1700000000000-3"));
        for bad in ["", "..\\x", "1-2/3", "C:1", "1.log"] {
            assert!(!valid_stem(bad), "{bad}");
        }
    }

    #[test]
    fn the_mode_reset_is_the_daemons() {
        let mux = include_str!("../../../src-tauri/core/src/mux.rs");
        let at = mux.find("const MODE_RESET: &str =").expect("mux.rs still has MODE_RESET");
        let rest = &mux[at..];
        let literal = &rest[rest.find('"').unwrap() + 1..];
        let literal = &literal[..literal.find("\";").unwrap()];
        let unescaped = literal.replace("\\x1b", "\x1b").replace("\\r", "\r").replace("\\n", "\n");
        assert_eq!(MODE_RESET, unescaped);
    }

    #[test]
    fn transcripts_are_listed_and_read() {
        let dir = std::env::temp_dir().join(format!("gtproto-hist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100-1.json"), r#"{"id":1,"created_ms":100,"cwd":"C:\\a","shell":"pwsh"}"#).unwrap();
        std::fs::write(dir.join("100-1.log"), "hello").unwrap();
        std::fs::write(dir.join("200-2.json"), r#"{"id":2,"created_ms":200,"ended_ms":300,"cwd":"C:\\b","shell":"cmd"}"#).unwrap();
        std::fs::write(dir.join("junk.json"), "not json").unwrap();
        let all = list_in(&dir);
        assert_eq!(all.iter().map(|e| e.stem.as_str()).collect::<Vec<_>>(), ["200-2", "100-1"], "newest first, junk skipped");
        assert_eq!((all[1].bytes, all[0].ended_ms), (5, Some(300)));
        assert_eq!(read_in(&dir, "100-1").as_deref(), Some("hello"));
        assert_eq!(read_in(&dir, "..\\100-1"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
