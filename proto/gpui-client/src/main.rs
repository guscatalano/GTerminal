//! Prototype: a GPUI window on the GTerminal daemon, to measure against the
//! WebView2 one on the same daemon, the same shell and the same output.
//!
//! Not a product yet. Tabs, and nothing else of the app's: no sidebar,
//! themes or restore. It speaks the daemon's NDJSON protocol directly
//! (token greeting, attach, write, resize, create, kill) and hands each
//! session's bytes to its own terminal view (src/term.rs): an
//! alacritty_terminal grid drawn with GPUI.
//!
//!   gterminal-gpui-proto              adopt every free session, or create one
//!   gterminal-gpui-proto --id N ...   only these sessions
//!
//! Keys: Ctrl+Shift+T new tab, Ctrl+Shift+W close tab (a soft kill, so the
//! daemon's grace window applies), Ctrl+Tab / Ctrl+Shift+Tab cycle,
//! Ctrl+1..9 jump. In a terminal: drag to select, double-click a word,
//! triple-click a line; Ctrl+C copies a selection (^C otherwise),
//! Ctrl+Shift+C copies, Ctrl+V pastes, right-click copies or pastes;
//! wheel and Shift+PageUp/PageDown scroll back. Shift overrides a program's
//! mouse reporting.
//!
//! The state directory is %LOCALAPPDATA%\GTerminal, as the app's is, so a
//! benchmark that points LOCALAPPDATA somewhere else isolates both alike.
#![windows_subsystem = "windows"]

mod agents;
mod taskpage;
mod tasks;
mod aititles;
mod blocks;
mod chrome;
mod contrast;
mod daemon;
mod field;
mod paste;
mod filelinks;
mod find;
mod keys;
mod layout;
mod links;
mod notify;
mod restore;
mod shortcuts;
mod sidebar;
mod status;
mod playing;
mod remotectl;
mod settings;
mod history;
mod badges;
mod groups;
mod presets;
mod statusedit;
mod themeedit;
mod backdrops;
mod boxdraw;
mod uilog;
mod hints;
mod summon;
mod tabs;
mod term;
mod theme;
mod themes;
mod titles;
mod updates;
mod vendor;

use anyhow::{anyhow, Result};
use gterminal_core::mux::{self, Request};
use gpui::{
    div, img, linear_color_stop, DragMoveEvent, linear_gradient, prelude::*, px, rgb, App, Context, Entity, Hsla, KeyDownEvent, ModifiersChangedEvent,
    ObjectFit, Role, SharedString, Subscription, Window, WindowOptions, svg, AnyView,
};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use term::{MenuAsk, TermEvent, TermView};
use std::rc::Rc;
use theme::Theme;
use alacritty_terminal::vte::ansi::CursorShape;
use std::time::{Duration, Instant};

const COLS: u16 = 120;
const ROWS: u16 = 32;

static T0: OnceLock<Instant> = OnceLock::new();

/// Timestamps relative to process start, appended to the file GTPROTO_TRACE
/// names. A file, because a windows-subsystem exe has no stderr.
pub(crate) fn trace(what: &str) {
    uilog::note(what);
    if let Some(path) = std::env::var_os("GTPROTO_TRACE") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let ms = T0.get().map(|t| t.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
            let _ = writeln!(f, "{ms:>8.1}ms {what}");
        }
    }
}

// ── the daemon ──────────────────────────────────────────────────────────

// The daemon's own client code (src-tauri/core), so this finds the same
// daemon the app does: the state folder for a Store install (where Windows
// redirects LOCALAPPDATA) and for the build's channel, the port and token
// files, the request format. Not client::ensure or client::control: those
// start a missing daemon by running *this* executable with --daemon, which
// only the app can do.
pub(crate) fn state_dir() -> PathBuf {
    mux::state_dir()
}

/// The daemon, started (from this program, as `--daemon`) when none is
/// running, as the app's own client does.
fn connect() -> Result<TcpStream> {
    mux::client::ensure().map_err(|e| anyhow!("no daemon, and none could be started: {e}"))
}

/// The "Default directory" setting, when it names a folder that exists.
fn default_cwd(config: &Value) -> Option<String> {
    let dir = config["default_cwd"].as_str().map(str::trim).filter(|d| !d.is_empty())?;
    let ok = std::path::Path::new(dir).is_dir();
    trace(&format!("cwd: default directory {dir:?}{}", if ok { "" } else { " is not there, so home" }));
    ok.then(|| dir.to_string())
}

/// One request, one reply, on its own connection.
fn control(req: Request) -> Result<Value> {
    // A call to the daemon is made on whichever thread asks, the window's
    // included: one that takes long holds every key and click behind it,
    // so it says so.
    let kind = format!("{req:?}").split([' ', '{', '(']).next().unwrap_or("").to_string();
    let t = Instant::now();
    let got = connect().and_then(|c| mux::client::request(c, &req).map_err(|e| anyhow!("daemon: {e}")));
    let ms = t.elapsed().as_millis();
    if ms >= 300 {
        trace(&format!("slow: daemon {kind} took {ms} ms"));
    }
    got
}
/// A new session; in `cwd` when given (a split starts where its pane is).
fn create_session(cwd: Option<String>) -> Result<u32> {
    create_session_with(cwd, None)
}

/// A new session in a shell of its own ("pwsh", "cmd"...; None is the
/// default shell), as the new-tab menu and a split ask for.
/// "Default shell": the one named, or none for "auto" (the daemon's own
/// choice, PowerShell 7 then Windows PowerShell).
fn default_shell(config: &Value) -> Option<String> {
    config["default_shell"].as_str().map(str::trim).filter(|s| !s.is_empty() && *s != "auto").map(str::to_string)
}

fn create_session_with(cwd: Option<String>, shell: Option<String>) -> Result<u32> {
    // A new tab with no folder of its own starts in "Default directory",
    // when that folder is there; else the shell's home, as the app's.
    let config = mux::read_config();
    let cwd = cwd.or_else(|| default_cwd(&config));
    // No shell of its own: "Default shell", as the app's createSession.
    let preferred = shell.is_none().then(|| default_shell(&config)).flatten();
    let made = match control(Request::Create { cols: COLS, rows: ROWS, shell: shell.or(preferred.clone()), cwd: cwd.clone(), command: None, headless: false }) {
        // A default that will not start (a shell since uninstalled) falls
        // back to the daemon's own choice: otherwise the window could not
        // open at all, and Settings, where it is changed, with it.
        Err(e) if preferred.is_some() => {
            trace(&format!("default shell: {:?} could not start ({e}); the daemon's own instead", preferred.unwrap_or_default()));
            control(Request::Create { cols: COLS, rows: ROWS, shell: None, cwd, command: None, headless: false })?
        }
        other => other?,
    };
    made["id"].as_u64().map(|i| i as u32).ok_or(anyhow!("create gave no id"))
}

/// The sessions to open: those named with --id, else what the app would
/// restore (restore.rs) in the last tab order, else a new one.
/// What start-up opens: these sessions as tabs, or first the prompt asking
/// which of them to bring back.
struct Startup {
    ids: Vec<u32>,
    ask: Option<Vec<restore::PromptRow>>,
}

/// What the window that opened this one carried over (an elevated window:
/// summon::open_elevated), shown in its new tab once that is drawn.
static HANDOFF: std::sync::Mutex<Option<(u32, String)>> = std::sync::Mutex::new(None);

/// The app's take_handoff: read once and removed, and only if it is fresh,
/// five minutes being longer than a UAC prompt and shorter than a habit.
fn take_handoff() -> Option<Value> {
    let path = state_dir().join("handoff.json");
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let v: Value = serde_json::from_str(&text).ok()?;
    let at = v["at_ms"].as_u64().unwrap_or(0);
    (now_ms().saturating_sub(at) <= 5 * 60 * 1000).then_some(v)
}

/// `--workspace <name>`: every template the named workspace lists, as the
/// app's openWorkspaceFromArgs.
fn open_workspace_from_args(config: &Value) -> Vec<u32> {
    let args: Vec<String> = std::env::args().collect();
    let Some(name) = args.iter().position(|a| a == "--workspace").and_then(|i| args.get(i + 1)).map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()) else { return Vec::new() };
    let Some(ws) = config["workspaces"].as_array().into_iter().flatten().find(|w| w["name"].as_str().is_some_and(|n| n.trim().to_lowercase() == name)) else {
        trace(&format!("workspace: no {name:?}"));
        return Vec::new();
    };
    let mut ids = Vec::new();
    for tpl in ws["templates"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
        let Some(t) = config["templates"].as_array().into_iter().flatten().find(|x| x["name"].as_str().is_some_and(|n| n.trim().to_lowercase() == tpl.trim().to_lowercase())) else { continue };
        let made = control(Request::Create {
            cols: COLS,
            rows: ROWS,
            shell: t["shell"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| default_shell(config)),
            cwd: t["cwd"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| default_cwd(config)),
            command: t["command"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
            headless: false,
        });
        if let Some(id) = made.ok().and_then(|m| m["id"].as_u64()).map(|i| i as u32) {
            if let Some(title) = t["title"].as_str().filter(|s| !s.is_empty()) {
                restore::set_name(&restore::order_path(&state_dir()), id, title);
                name_to_daemon(id, title);
            }
            ids.push(id);
        }
    }
    trace(&format!("workspace: opened {name:?}, {} templates", ids.len()));
    ids
}

fn startup_sessions() -> Result<Startup> {
    let mut named = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--id" {
            named.push(args.next().ok_or(anyhow!("--id needs a number"))?.parse()?);
        }
    }
    if !named.is_empty() {
        return Ok(Startup { ids: named, ask: None });
    }
    let list = control(Request::List)?;
    let sessions: Vec<restore::Restorable> =
        list["sessions"].as_array().into_iter().flatten().filter_map(restore::Restorable::from_list).collect();
    let saved = restore::load_order(&restore::order_path(&state_dir()));
    let parked = restore::load_parked(&restore::order_path(&state_dir()));
    let ordered = restore::in_saved_order(&restore::adoptable(&sessions, &parked), &saved);
    let mut free: Vec<u32> = ordered.iter().map(|s| s.id).collect();
    trace(&format!("restore: {} of {} sessions, saved order {:?}", free.len(), sessions.len(), saved));
    let config = mux::read_config();
    let enabled = config["restore_prompt"].as_bool() != Some(false);
    let threshold = config["restore_prompt_at"].as_u64().unwrap_or(3) as usize;
    if restore::should_ask(free.len(), enabled, threshold) {
        let list: Vec<Value> = list["sessions"].as_array().cloned().unwrap_or_default();
        let ordered_values: Vec<Value> = free.iter().filter_map(|id| list.iter().find(|v| v["id"].as_u64() == Some(*id as u64)).cloned()).collect();
        let rows = restore::prompt_rows(&ordered_values, now_ms());
        trace(&format!("restore prompt: {:?}", rows.iter().map(|r| r.id).collect::<Vec<_>>()));
        return Ok(Startup { ids: Vec::new(), ask: Some(rows) });
    }
    // "Close but remember" left folders to reopen, as fresh shells: once,
    // so a later plain close does not bring an old workspace back.
    if let Some(list) = config["workspace_restore"].as_array().filter(|l| !l.is_empty()).cloned() {
        let mut c = config.clone();
        if let Some(o) = c.as_object_mut() {
            o.remove("workspace_restore");
        }
        let _ = mux::write_config(&c);
        for t in &list {
            let id = create_session_with(t["cwd"].as_str().map(str::to_string), t["shell"].as_str().map(str::to_string))?;
            if let Some(title) = t["title"].as_str().filter(|s| !s.is_empty()) {
                restore::set_name(&restore::order_path(&state_dir()), id, title);
                name_to_daemon(id, title);
            }
            free.push(id);
        }
        trace(&format!("workspace: reopened {} folders", list.len()));
    }
    free.extend(open_workspace_from_args(&config));
    // An elevated window's handoff: a tab in the folder it came from, its
    // output shown above the new prompt.
    if let Some(h) = take_handoff() {
        let cwd = h["cwd"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let id = create_session_with(cwd.clone(), None)?;
        free.push(id);
        if let Some(replay) = h["replay"].as_str().filter(|s| !s.is_empty()) {
            let where_ = cwd.map(|c| format!(" · {c}")).unwrap_or_default();
            let shown = format!("{replay}{}\x1b[90m── carried over from the window that opened this one{where_} ──\x1b[0m\r\n", history::MODE_RESET);
            if let Ok(mut slot) = HANDOFF.lock() {
                *slot = Some((id, shown));
            }
        }
        trace(&format!("handoff: took it, tab {id}"));
    }
    if free.is_empty() {
        free.push(create_session(None)?);
    }
    Ok(Startup { ids: free, ask: None })
}

/// The start-up prompt, while it is up.
struct Prompt {
    rows: Vec<restore::PromptRow>,
    ticked: Vec<bool>,
    /// The rows, then "Close the ones I don't restore", then "Don't ask again".
    sel: usize,
    close_rest: bool,
    never: bool,
}

/// The ids the daemon has now.
fn live_sessions() -> Vec<u32> {
    control(Request::List).ok().and_then(|l| l["sessions"].as_array().map(|a| a.iter().filter_map(|v| v["id"].as_u64().map(|i| i as u32)).collect())).unwrap_or_default()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Attach to a session: its own connection, and a thread turning its `data`
/// events into bytes. The channel closing is the session ending (exited,
/// closed, or taken by another window).
fn attach(id: u32) -> Result<(term::Link, flume::Receiver<Vec<u8>>)> {
    let mut conn = connect()?;
    // The token rides on the first line, as the daemon requires.
    writeln!(conn, "{}", mux::with_token(&Request::Attach { id }))?;
    let reader_conn = conn.try_clone()?;
    let (tx, rx) = flume::unbounded::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut first = true;
        for line in BufReader::new(reader_conn).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            match v["ev"].as_str() {
                Some("data") => {
                    if first {
                        // For checks: a slow restore, to see its progress.
                        if let Some(ms) = std::env::var("GTPROTO_SLOW_ATTACH_MS").ok().and_then(|v| v.parse().ok()) {
                            std::thread::sleep(std::time::Duration::from_millis(ms));
                        }
                        trace(&format!("session {id}: first output"));
                        first = false;
                    }
                    let data = v["data"].as_str().unwrap_or_default();
                    if std::env::var_os("GTPROTO_TRACE_PTY").is_some() {
                        trace(&format!("session {id}: output {:?}", data.chars().take(4000).collect::<String>()));
                    }
                    // Carried-over output (an elevated window's handoff) goes
                    // in with the daemon's first message, which is ConPTY's
                    // "where is the cursor?" (ESC[6n) and then a mode reset
                    // that homes the cursor (ESC[r). ConPTY paints the screen
                    // from the row it is told, clearing as it goes. So: the
                    // reset, then the text, then the question, which is
                    // answered with the row under the text and the paint
                    // starts there. Answered first, it says 1;1 and the
                    // paint wipes the text.
                    let carried = HANDOFF.lock().ok().and_then(|mut s| s.take_if(|(h, _)| *h == id));
                    let sent = match carried {
                        Some((_, shown)) => {
                            trace(&format!("handoff: {} bytes shown in {id}", shown.len()));
                            let (ask, rest) = match data.strip_prefix("\x1b[6n") {
                                Some(rest) => ("\x1b[6n", rest),
                                None => ("", data),
                            };
                            tx.send(rest.as_bytes().to_vec()).is_ok() && tx.send(shown.into_bytes()).is_ok() && (ask.is_empty() || tx.send(ask.as_bytes().to_vec()).is_ok())
                        }
                        None => tx.send(data.as_bytes().to_vec()).is_ok(),
                    };
                    if !sent {
                        break;
                    }
                }
                // What the session's agent is doing (docs/agent-status.md),
                // pushed when it changes and straight after an attach.
                Some("agent") => {
                    let info = agents::parse(&v["agent"]);
                    trace(&format!("agent: {id} {}", info.as_ref().map(|i| format!("{:?}", i.state).to_lowercase()).unwrap_or_else(|| "none".into())));
                    agents::set(id, info);
                }
                Some("exit") | Some("taken") => {
                    agents::set(id, None);
                    break;
                }
                _ => {}
            }
        }
    });
    Ok((Arc::new(Mutex::new(Some(conn))), rx))
}

// ── the window ──────────────────────────────────────────────────────────

/// What is behind the window now - the theme's art, or a cover under Now
/// Playing - and so the cells' and chrome's opacity over it.
fn see_through(theme: &Theme, cover: bool) -> (bool, f32, f32) {
    match &theme.live {
        Some(l) if cover => (true, l.cell_veil, l.chrome),
        _ => (theme.backdrop_on(), theme.cell_veil, theme.chrome),
    }
}

/// The app's --ui-font (effFont): the Font setting, else the theme's, which
/// the settings and history pages, the badge and clipboard panels and the
/// status bar wear, so a theme's personality carries past the terminal.
fn ui_font(theme: &Theme) -> SharedString {
    mux::read_config()["font_family"].as_str().filter(|f| !f.trim().is_empty()).map(|f| SharedString::from(themes::first_installed(f))).unwrap_or_else(|| theme.font_family.clone())
}

/// The logs folder in Explorer, as the app's open_logs_folder (not under
/// the checks, GTPROTO_NO_OPEN).
fn open_logs_folder() {
    let dir = state_dir();
    if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
        trace(&format!("about: logs folder {} (not, GTPROTO_NO_OPEN)", dir.display()));
    } else {
        trace(&format!("about: logs folder {}", dir.display()));
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
}

fn term_style(theme: &Theme) -> term::Style {
    let config = mux::read_config();
    // The app's Font, Font size, Line height and Cursor style settings,
    // over the theme's own.
    let family = config["font_family"].as_str().filter(|f| !f.is_empty()).map(themes::first_installed);
    term::Style {
        font_family: family.map(SharedString::from).unwrap_or_else(|| theme.font_family.clone()),
        font_size: px(config["font_size"].as_f64().filter(|s| *s > 0.0).unwrap_or(14.0) as f32),
        line_height: config["line_height"].as_f64().filter(|h| *h > 0.0).map(|h| h as f32).unwrap_or(theme.line_height),
        palette: theme.palette.clone(),
        selection: theme.selection,
        cursor: match config["cursor_style"].as_str() {
            Some("bar") => CursorShape::Beam,
            Some("block") => CursorShape::Block,
            Some("underline") => CursorShape::Underline,
            _ => theme.cursor,
        },
        cell_veil: theme.cell_veil,
        // The app's setting, read where the app keeps it.
        ctrl_v_paste: mux::read_config()["ctrl_v_paste"].as_bool().unwrap_or(true),
        ctrl_f_find: mux::read_config()["ctrl_f_find"].as_bool().unwrap_or(true),
        right_click_paste: mux::read_config()["right_click"].as_str() == Some("paste"),
        clickable_links: mux::read_config()["clickable_links"].as_bool().unwrap_or(true),
        file_links: mux::read_config()["file_links"].as_bool().unwrap_or(true),
        editor_command: mux::read_config()["editor_command"].as_str().unwrap_or_default().to_string(),
        notify: notify::Settings::from_config(&mux::read_config()),
        visual_bell: mux::read_config()["bell"].as_str() == Some("visual"),
        copy_on_select: mux::read_config()["copy_on_select"].as_bool() == Some(true),
        cursor_blink: mux::read_config()["cursor_blink"].as_bool().unwrap_or(true),
        paste: paste::Limits::from_config(&mux::read_config()),
        overview_ruler: mux::read_config()["overview_ruler"].as_bool() != Some(false),
        ui: chrome::colors(theme.bg, theme.fg, theme.tint_white, theme.accent, theme.danger),
        cols: COLS as usize,
        rows: ROWS as usize,
    }
}

/// A theme colour at an opacity.
/// A field's colours, from the text and accent colours it sits among.
fn field_look(fg: u32, accent: u32) -> field::Look {
    field::Look { placeholder: alpha(fg, 0.4), selection: alpha(accent, 0.45), caret: rgb(fg).into() }
}

/// How long a "— sure?" row waits for its second click, as the app's.
const MENU_ARM: std::time::Duration = std::time::Duration::from_secs(2);

/// How long the caret is on, then off, as Windows' default blink.
const BLINK_MS: u128 = 530;

fn alpha(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

/// One terminal: a session's view and what its tab says about it.
/// An ended session shown with no shell behind it.
struct Preview {
    /// The view's input: held so its stream never ends, which would be
    /// the session ending again.
    _feed: flume::Sender<Vec<u8>>,
    note: &'static str,
}

/// The app's three wordings: could not read is not the same as nothing.
fn preview_note(text: Option<&str>) -> &'static str {
    match text {
        None => "This shell ended. Its saved output could not be read. Nothing is running here.",
        Some("") => "This shell ended and left no output. Nothing is running here.",
        Some(_) => "This shell ended — its output is kept. Nothing is running here.",
    }
}

struct Pane {
    view: Entity<TermView>,
    /// What the tab shows: titles.rs's verdict on the two below.
    title: SharedString,
    /// The title the shell set for itself, if any.
    raw: String,
    /// The title came from the folder, and the folder above it: what
    /// tells two tabs of the same name apart.
    from_cwd: bool,
    parent: String,
    /// The daemon's last word on the session: folder, programs, shell.
    info: Option<Info>,
    _events: Subscription,
}

/// An agent whose hooks Settings installs, as core's claude_plugin and
/// hermes_plugin do it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HookAgent {
    Claude,
    Hermes,
}

impl HookAgent {
    fn index(self) -> usize {
        self as usize
    }
    fn title(self) -> &'static str {
        match self {
            HookAgent::Claude => "Claude Code hooks",
            HookAgent::Hermes => "Hermes Agent hooks",
        }
    }
    fn who(self) -> &'static str {
        match self {
            HookAgent::Claude => "Claude Code",
            HookAgent::Hermes => "Hermes Agent",
        }
    }
    fn installed(self) -> Option<Result<bool, String>> {
        match self {
            HookAgent::Claude => gterminal_core::claude_plugin::installed(),
            HookAgent::Hermes => gterminal_core::hermes_plugin::installed(),
        }
    }
    fn act(self, install: bool) -> Result<(), String> {
        use gterminal_core::{claude_plugin as cp, hermes_plugin as hp};
        match (self, install) {
            (HookAgent::Claude, true) => cp::install(updates::CURRENT),
            (HookAgent::Claude, false) => cp::remove(),
            (HookAgent::Hermes, true) => hp::install(updates::CURRENT),
            (HookAgent::Hermes, false) => hp::remove(),
        }
    }
    fn preview(self) -> String {
        use gterminal_core::{claude_plugin as cp, hermes_plugin as hp};
        match self {
            HookAgent::Claude => cp::home().map(|h| cp::preview(&h, updates::CURRENT)),
            HookAgent::Hermes => cp::home().zip(hp::hermes_home()).map(|(h, hh)| hp::preview(&h, &hh, updates::CURRENT)),
        }
        .unwrap_or_default()
    }
}

/// Settings' hooks row for one agent: what is known, and what is under way.
#[derive(Default)]
struct ClaudeHooks {
    /// Asked of Claude yet, this run.
    asked: bool,
    /// None: not known yet; Some(None): Claude is not here.
    status: Option<Option<Result<bool, String>>>,
    preview_open: bool,
    busy: bool,
    /// Said instead of the status: an install or removal under way or failed.
    note: Option<String>,
}

/// A tab: a tree of panes (layout.rs), one of them focused. Its id is the
/// session it started with, as the app keys a tab by.
struct Tab {
    id: u32,
    layout: layout::Node,
    focused: u32,
    /// Ctrl+Shift+M: the layout under a pane blown up to fill the tab.
    zoomed: Option<layout::Node>,
}

/// One settings row: its title and the app's description of it, and its
/// control - pills for a short choice, a list that opens for a long one,
/// a stepper for a number, a field for text.
#[allow(clippy::too_many_arguments)]
fn self_row(
    row: &'static settings::Row,
    config: &Value,
    theme_default: &str,
    themes: &[(String, String)],
    editing: Option<&(&'static str, field::Field)>,
    choosing: Option<&'static str>,
    hotkey: (bool, Option<&str>),
    caret: bool,
    fg: u32,
    bg: u32,
    accent: u32,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let current = settings::value(row, config, theme_default);
    let pill = |id: String, label: String, on: bool| {
        div()
            .id(SharedString::from(id))
            .role(Role::Button)
            .px(px(9.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(if on { alpha(accent, 0.9) } else { alpha(fg, 0.15) })
            .bg(if on { alpha(accent, 0.25) } else { alpha(fg, 0.04) })
            .cursor_pointer()
            .child(label)
    };
    let options: Vec<(String, String)> = match row.kind {
        settings::Kind::Choice(opts, _) => opts.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect(),
        settings::Kind::Theme => themes.to_vec(),
        _ => Vec::new(),
    };
    let control: gpui::AnyElement = match row.kind {
        // On and off as a switch, as the app's asSwitch.
        settings::Kind::Choice(..) if settings::is_on_off(row) => {
            let on = current == "on";
            let to = if on { "off" } else { "on" };
            div()
                .id(SharedString::from(format!("set-{}-switch", row.key)))
                .role(Role::Switch)
                .aria_label(SharedString::from(row.title))
                .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                .relative()
                .flex_none()
                .w(px(40.0))
                .h(px(22.0))
                .rounded(px(11.0))
                .bg(if on { alpha(accent, 1.0) } else { alpha(fg, 0.22) })
                .cursor_pointer()
                .child(div().absolute().top(px(3.0)).left(px(if on { 21.0 } else { 3.0 })).size(px(16.0)).rounded(px(8.0)).bg(if on { alpha(bg, 1.0) } else { alpha(fg, 1.0) }))
                .on_click(cx.listener(move |ws, _e, _w, cx| ws.set_setting(row, to, cx)))
                .into_any_element()
        }
        settings::Kind::Choice(..) | settings::Kind::Theme if options.len() <= 4 => div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(4.0))
            .children(options.into_iter().map(|(v, l)| {
                let on = v == current;
                pill(format!("set-{}-{v}", row.key), l.clone(), on)
                    .aria_label(SharedString::from(format!("{}: {l}{}", row.title, if on { " (chosen)" } else { "" })))
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.set_setting(row, &v, cx)))
            }))
            .into_any_element(),
        settings::Kind::Choice(..) | settings::Kind::Theme => {
            let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| l.clone()).unwrap_or(current.clone());
            let open = choosing == Some(row.key);
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.0))
                .child(
                    pill(format!("set-{}-open", row.key), format!("{label}  ▾"), open)
                        .aria_label(SharedString::from(format!("{}: {label}", row.title)))
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.choosing = if p.choosing == Some(row.key) { None } else { Some(row.key) };
                            }
                            cx.notify();
                        })),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("set-{}-list", row.key)))
                            .role(Role::List)
                            .aria_label(SharedString::from(format!("{} choices", row.title)))
                            .max_w(px(560.0))
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(4.0))
                            .p(px(6.0))
                            .rounded(px(5.0))
                            .bg(rgb(bg))
                            .border_1()
                            .border_color(alpha(fg, 0.2))
                            // The theme's in the app's groups, each under its
                            // label; Up and Down step through them, applied
                            // as they go.
                            .children({
                                let groups: Vec<(String, Vec<(String, String)>)> = if matches!(row.kind, settings::Kind::Theme) { themes::grouped(&options) } else { vec![(String::new(), options)] };
                                groups.into_iter().flat_map(|(label, opts)| {
                                    let head = (!label.is_empty()).then(|| {
                                        div()
                                            .id(SharedString::from(format!("theme-group-{label}")))
                                            .role(Role::Heading)
                                            .aria_label(SharedString::from(label.clone()))
                                            .w_full()
                                            .flex()
                                            .justify_end()
                                            .pt(px(4.0))
                                            .text_size(px(11.0))
                                            .text_color(alpha(fg, 0.5))
                                            .child(label)
                                            .into_any_element()
                                    });
                                    head.into_iter().chain(opts.into_iter().map(|(v, l)| {
                                        let on = v == current;
                                        pill(format!("set-{}-{v}", row.key), l.clone(), on)
                                            .aria_label(SharedString::from(format!("{}: {l}{}", row.title, if on { " (chosen)" } else { "" })))
                                            .on_click(cx.listener(move |ws, _e, _w, cx| {
                                                if let Some(p) = ws.settings.as_mut() {
                                                    p.choosing = None;
                                                }
                                                ws.set_setting(row, &v, cx);
                                            }))
                                            .into_any_element()
                                    }))
                                    .collect::<Vec<_>>()
                                })
                            }),
                    )
                })
                .into_any_element()
        }
        settings::Kind::Hotkey => {
            // The app's mkHotkeyPicker: the key, Set (press it), Choose…
            // (the ones Windows keeps from the page) and Clear.
            let (capturing, bad) = hotkey;
            let shown = match bad {
                Some(b) => b.to_string(),
                None if current.is_empty() => "None".to_string(),
                None => current.clone(),
            };
            let open = choosing == Some(row.key);
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("set-summon_hotkey-value")
                                .role(Role::Note)
                                .aria_label(SharedString::from(format!("Summon hotkey: {shown}")))
                                .font_family("Cascadia Mono")
                                .text_color(if bad.is_some() { rgb(0xe06c75).into() } else if current.is_empty() { alpha(fg, 0.45) } else { rgb(fg).into() })
                                .child(shown),
                        )
                        .child(
                            pill("set-summon_hotkey-set".into(), if capturing { "Press keys…" } else { "Set" }.into(), capturing).aria_label(if capturing { "Press keys…" } else { "Set" }).on_click(cx.listener(|ws, _e, _w, cx| {
                                if let Some(p) = ws.settings.as_mut() {
                                    p.hotkey_capture = !p.hotkey_capture;
                                    p.choosing = None;
                                    trace(&format!("settings: hotkey {}", if p.hotkey_capture { "capturing" } else { "not capturing" }));
                                }
                                cx.notify();
                            })),
                        )
                        .child(pill("set-summon_hotkey-open".into(), "Choose…  ▾".into(), open).aria_label("Summon hotkey: Choose…").on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.choosing = if p.choosing == Some(row.key) { None } else { Some(row.key) };
                                p.hotkey_capture = false;
                            }
                            cx.notify();
                        })))
                        .when(!current.is_empty(), |d| d.child(pill("set-summon_hotkey-clear".into(), "Clear".into(), false).aria_label("Clear").on_click(cx.listener(|ws, _e, _w, cx| ws.set_hotkey(None, cx))))),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .id("set-summon_hotkey-list")
                            .role(Role::List)
                            .aria_label("Summon hotkey choices")
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(4.0))
                            .p(px(6.0))
                            .rounded(px(5.0))
                            .bg(rgb(bg))
                            .border_1()
                            .border_color(alpha(fg, 0.2))
                            .children(settings::HOTKEY_PRESETS.iter().map(|(v, l)| {
                                pill(format!("set-summon_hotkey-{v}"), l.to_string(), *v == current)
                                    .aria_label(SharedString::from(format!("Summon hotkey: {l}")))
                                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                                        if let Some(p) = ws.settings.as_mut() {
                                            p.choosing = None;
                                        }
                                        ws.set_hotkey(Some(v.to_string()), cx);
                                    }))
                            })),
                    )
                })
                .into_any_element()
        }
        settings::Kind::Number { min, max, .. } => {
            let n: i64 = current.parse().unwrap_or(min);
            let step = match row.key {
                "status_interval_ms" => 250,
                "notify_after_seconds" => 5,
                _ => 1,
            };
            let typing = editing.filter(|(k, _)| *k == row.key).map(|(_, f)| f.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    pill(format!("set-{}-less", row.key), "−".into(), false)
                        .aria_label(SharedString::from(format!("{}: less", row.title)))
                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.set_setting(row, &(n - step).max(min).to_string(), cx))),
                )
                .child(
                    match &typing {
                        Some(f) => pill(format!("set-{}-value", row.key), String::new(), true)
                            .min_w(px(56.0))
                            .cursor(gpui::CursorStyle::IBeam)
                            .aria_label(SharedString::from(format!("{}: {}", row.title, f.text())))
                            .child(f.element("", caret, field_look(fg, accent)))
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                ws.setting_field_press(e, cx);
                            })),
                        None => pill(format!("set-{}-value", row.key), n.to_string(), false)
                            .min_w(px(56.0))
                            .aria_label(SharedString::from(format!("{}: {}", row.title, n)))
                            .on_click(cx.listener(move |ws, _e, _w, cx| ws.start_setting_edit(row.key, field::Field::selected(n.to_string()), cx))),
                    },
                )
                .child(
                    pill(format!("set-{}-more", row.key), "+".into(), false)
                        .aria_label(SharedString::from(format!("{}: more", row.title)))
                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.set_setting(row, &(n + step).min(max).to_string(), cx))),
                )
                .into_any_element()
        }
        settings::Kind::Text { placeholder } => {
            // "Browse…" beside the two that name a file or a folder, as the
            // app's withBrowse.
            let browse = match row.key {
                "bg_image" => Some(false),
                "default_cwd" => Some(true),
                _ => None,
            };
            let typing = editing.filter(|(k, _)| *k == row.key).map(|(_, f)| f.clone());
            // A key is shown as dots, as the app's password field shows it.
            let secret = row.key == "ai_api_key";
            let hide = |s: &str| if secret { "•".repeat(s.chars().count()) } else { s.to_string() };
            let text = match typing {
                Some(f) => pill(format!("set-{}-text", row.key), String::new(), true)
                    .min_w(px(260.0))
                    .cursor(gpui::CursorStyle::IBeam)
                    .aria_label(SharedString::from(format!("{}: {}", row.title, hide(f.text()))))
                    .child(f.element(placeholder, caret, field_look(fg, accent)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        ws.setting_field_press(e, cx);
                    }))
                    .into_any_element(),
                None => {
                    let shown = if current.is_empty() { placeholder.to_string() } else { hide(&current) };
                    let start = current.clone();
                    pill(format!("set-{}-text", row.key), shown, false)
                        .min_w(px(260.0))
                        .cursor(gpui::CursorStyle::IBeam)
                        .text_color(if current.is_empty() { alpha(fg, 0.4) } else { rgb(fg).into() })
                        .aria_label(SharedString::from(format!("{}: {}", row.title, hide(&current))))
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            let f = field::Field::new(start.clone());
                            ws.start_setting_edit(row.key, if secret { f.masked() } else { f }, cx);
                        }))
                        .into_any_element()
                }
            };
            match browse {
                Some(dirs) => div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(text)
                    .child(
                        pill(format!("set-{}-browse", row.key), "Browse…".into(), false)
                            .aria_label("Browse…")
                            .on_click(cx.listener(move |ws, _e, _w, cx| ws.browse(row, dirs, cx))),
                    )
                    .into_any_element(),
                None if row.key == "weather_zip" => {
                    // One value for what shows and what is read out, so
                    // the two cannot say different things.
                    let state = settings::postcode_state(&current);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(text)
                        .child(
                            div()
                                .id("set-weather_zip-state")
                                .role(Role::Note)
                                .aria_label(state)
                                .max_w(px(320.0))
                                .text_size(px(11.5))
                                .text_color(alpha(fg, 0.6))
                                .child(state),
                        )
                        .into_any_element()
                }
                None => text,
            }
        }
    };
    div()
        .id(SharedString::from(format!("set-row-{}", row.key)))
        .role(Role::Group)
        .aria_label(SharedString::from(row.title))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(20.0))
        .py(px(12.0))
        .border_b_1()
        .border_color(alpha(fg, 0.06))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(14.0)).child(row.title))
                .child(desc_el(row.title, fg, accent)),
        )
        .child(control)
        .into_any_element()
}

/// Descriptions opened with More, by row title. Page state rather than a
/// setting, and wanted by rows drawn in many places, so kept here.
static OPEN_DESC: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// A row's description as the app's settingRow shows it: the first
/// sentence, and More for the rest (Less to fold it again).
fn desc_el(title: &'static str, fg: u32, accent: u32) -> gpui::AnyElement {
    let desc = settings::description(title);
    if desc.is_empty() {
        return div().into_any_element();
    }
    let (lead, rest) = settings::split_desc(desc);
    let open = OPEN_DESC.lock().map(|o| o.contains(&title)).unwrap_or(false);
    let text = div().max_w(px(460.0)).text_size(px(12.0)).text_color(alpha(fg, 0.6)).child(if open { desc } else { lead });
    if rest.is_empty() {
        return text.into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(text)
        .child(
            div()
                .id(SharedString::from(format!("set-more-{title}")))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{title}: {}", if open { "less" } else { "more" })))
                .aria_expanded(open)
                .text_size(px(12.0))
                .text_color(rgb(accent))
                .cursor_pointer()
                .child(if open { "Less" } else { "More" })
                .on_click(move |_e, window, _cx| {
                    if let Ok(mut o) = OPEN_DESC.lock() {
                        if let Some(i) = o.iter().position(|t| *t == title) {
                            o.remove(i);
                        } else {
                            o.push(title);
                        }
                    }
                    window.refresh();
                }),
        )
        .into_any_element()
}

/// The history page: every transcript, what was searched for and where it
/// was found, and the transcript being read.
struct HistoryPage {
    query: field::Field,
    searched: String,
    entries: Vec<history::Entry>,
    /// Stems the search left, and the lines it landed on in each.
    shown: Option<Vec<String>>,
    hits: HashMap<String, Vec<history::Hit>>,
    /// Open tabs' panes whose scrollback has it, and where.
    open_hits: Vec<(u32, Vec<history::Hit>)>,
    searching: bool,
    viewer: Option<HistoryViewer>,
    /// "Saved to ..." or why not, in the viewer's bar for a while.
    said: Option<String>,
}

struct HistoryViewer {
    entry: history::Entry,
    raw: String,
    view: Entity<TermView>,
    _events: Subscription,
}

/// A settings row whose control is a list (templates, the bar's items):
/// the title and its description above, the list under them.
fn list_row(title: &'static str, fg: u32, control: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .id(SharedString::from(format!("set-row-{title}")))
        .role(Role::Group)
        .aria_label(title)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(alpha(fg, 0.06))
        .child(div().flex().flex_col().gap(px(2.0)).child(div().text_size(px(14.0)).child(title)).child(desc_el(title, fg, fg)))
        .child(control)
        .into_any_element()
}

/// A button in such a list, named for UI Automation.
fn list_pill(id: SharedString, label: String, aria: String, lit: bool, fg: u32, accent: u32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(aria))
        .px(px(9.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(if lit { alpha(accent, 0.9) } else { alpha(fg, 0.15) })
        .bg(if lit { alpha(accent, 0.25) } else { alpha(fg, 0.04) })
        .cursor_pointer()
        .child(label)
}

/// The app's counter browser: every performance object, then the one
/// picked's instances and counters, and the path they make.
#[derive(Default)]
struct PerfBrowser {
    note: String,
    objects: Vec<String>,
    object: String,
    instances: Vec<String>,
    instance: String,
    counters: Vec<String>,
    counter: String,
}

/// The settings page: what the search box holds, the field being typed
/// into, the list open under a long choice, and the page's scroll, which
/// the group tabs move.
struct SettingsPage {
    query: field::Field,
    editing: Option<(&'static str, field::Field)>,
    choosing: Option<&'static str>,
    scroll: gpui::ScrollHandle,
    /// The page on show in the sidebar while nothing is searched for, as
    /// the app's settingsPane.
    pane: &'static str,
    /// A section to open the page of once the page is drawn: the gear with
    /// its update dot opens at Updates.
    jump: Option<&'static str>,
    /// The summon hotkey's Set: the next combination pressed is the key.
    hotkey_capture: bool,
    /// A hotkey that could not be registered, said for a moment.
    hotkey_bad: Option<(String, Instant)>,
}

/// From the daemon's `list`, polled, as the app's lastInfo.
#[derive(Clone, Default, PartialEq)]
struct Info {
    cwd: String,
    running: Vec<String>,
    shell: String,
    pid: Option<u64>,
}

// Every window, numbered as opened (the app's windowName: "Window 1" is
// the first), for "Move to Window N". gpui runs windows on one thread.
thread_local! {
    static WINDOW_LIST: std::cell::RefCell<Vec<(usize, gpui::WindowHandle<Workspace>)>> = const { std::cell::RefCell::new(Vec::new()) };
}
static NEXT_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

pub fn window_name(n: usize) -> String {
    format!("Window {n}")
}

/// The windows a tab here could move to, in their order, never this one
/// (the app's moveTargets).
fn move_targets(open: &[usize], here: usize) -> Vec<usize> {
    let mut v: Vec<usize> = open.iter().copied().filter(|n| *n != here).collect();
    v.sort();
    v.dedup();
    v
}

/// How often the daemon is asked what each session is running.
const POLL: std::time::Duration = std::time::Duration::from_millis(1500);

struct Workspace {
    tabs: Vec<Tab>,
    panes: HashMap<u32, Pane>,
    active: usize,
    /// Focus moves in render, where there is a window to move it in: tab
    /// changes come from callbacks that do not have one.
    refocus: bool,
    theme: Rc<Theme>,
    close_keys: keys::CloseTwice,
    /// F11: full screen, and nothing but the terminal - the tab strip goes.
    zen: bool,
    /// When zen came on: the exit pill rings for its first ten seconds.
    zen_since: Option<Instant>,
    /// The exit pill's top-left, once dragged; at the bottom right until then.
    zen_pill_at: Option<gpui::Point<gpui::Pixels>>,
    /// A press on the pill: where the pointer and the pill were, and
    /// whether it has moved far enough to be a drag rather than a click.
    zen_pill_press: Option<(gpui::Point<gpui::Pixels>, gpui::Point<gpui::Pixels>, bool)>,
    /// When the caret last moved: it shows steady for a beat after, then
    /// blinks.
    blink_at: Instant,
    /// A big paste being shown before it goes in: the pane, the text.
    paste_ask: Option<(u32, String)>,
    /// The close dialog, and the close it lets through.
    close_ask: Option<CloseAsk>,
    closing_for_real: bool,
    /// Restarting the daemon: its shells end on the way, and the window
    /// must outlive them to open the next one.
    daemon_restarting: bool,
    boot: Option<Boot>,
    /// The clipboard history viewer, for this pane's pastes.
    clip_view: Option<u32>,
    /// Its last tab has gone; the window removes itself at the next frame.
    closing: bool,
    /// While a tab is dragged: where it would land.
    drop_spot: Option<tabs::Spot>,
    /// Alt alone is held over a split tab: each pane wears its number.
    numbers: bool,
    /// Ctrl+Shift+A: the Arrange bar is up, and keys are its.
    arranging: bool,
    /// Ctrl+Shift+/ or F1: the shortcut list is up.
    shortcuts_open: bool,
    /// Ctrl+Shift+Z: sessions no window has open, to bring one back.
    restore_menu: Option<RestoreMenu>,
    /// Ctrl+Shift+H: tabs let go of but kept, as pills on the strip.
    parked: Vec<Parked>,
    /// The tab row's width, measured as it is drawn: past what fits, tabs
    /// go under the "+N ⌄" chip, as the app's updateTabOverflow.
    strip_w: std::rc::Rc<std::cell::Cell<f32>>,
    /// A hidden pill's × pressed once: "?" until the second press, 2 s.
    pill_armed: Option<(usize, Instant)>,
    /// Tabs sized by their edge, by session id.
    tab_widths: HashMap<u32, f32>,
    /// The user's badges by session id, in place of the shell's.
    badges: HashMap<u32, Vec<String>>,
    /// Tab groups, and a group's name being typed.
    groups: groups::Groups,
    group_renaming: Option<(String, field::Field)>,
    /// A copy button just pressed, saying "Copied" for a moment.
    copied: Option<(&'static str, Instant)>,
    /// A workspace's "Save shortcut…" just done: Saved! or Failed.
    saved: Option<(&'static str, bool, Instant)>,
    /// "Browse counters…", while open.
    perf_browser: Option<PerfBrowser>,
    /// The badge picker: its session and its search field.
    badge_pick: Option<(u32, field::Field)>,
    /// An edge dragged since the last save: written when it is let go.
    widths_dirty: bool,
    /// The "Tab width" setting, read when it changes.
    tab_w: f32,
    /// The overflow count last traced, so it is traced as it changes.
    strip_overflow_traced: std::cell::Cell<usize>,
    /// What each pane's shell calls it, kept for the menu and the pills.
    titles: HashMap<u32, String>,
    titles_saved: Instant,
    /// The terminal's right-click menu.
    menu: Option<Menu>,
    /// This window's number: "Window 2".
    number: usize,
    /// Names given to tabs, by tab id.
    names: HashMap<u32, String>,
    /// A tab being renamed, and the text so far.
    renaming: Option<(u32, field::Field)>,
    /// Start-up's "Restore N terminals?", while it waits for an answer.
    prompt: Option<Prompt>,
    /// Ctrl+Shift+B: the session sidebar is showing.
    sidebar_on: bool,
    /// The sidebar's width (150 to 520, the app's 220 to start), a drag of
    /// its edge under way, and a row's × waiting for its second click.
    sidebar_w: f32,
    side_resizing: bool,
    side_armed: Option<(u32, Instant)>,
    /// The daemon's last list, for the sidebar.
    sessions: Vec<Value>,
    /// The status bar: shown (config status_bar, on unless turned off),
    /// the last sample, and the item whose detail panel is open.
    status_on: bool,
    stats: status::SystemStats,
    /// The slower items' data, and the window's last 90 frame times
    /// (while the frame-rate item shows).
    status_extra: status::Extra,
    frames: std::collections::VecDeque<f64>,
    last_frame: Option<Instant>,
    /// Where each status item was drawn, and how big its panel came out:
    /// the panel is centred over its item, clamped inside the window.
    status_spots: Rc<std::cell::RefCell<(HashMap<String, gpui::Bounds<gpui::Pixels>>, gpui::Size<gpui::Pixels>)>>,
    status_open: Option<String>,
    /// What is playing, once asked (only under the Now Playing theme or
    /// with its status item on), and its cover under that theme.
    track: Option<playing::Track>,
    track_fetched: bool,
    cover: Option<Arc<gpui::Image>>,
    /// The settings page, while it is open.
    settings: Option<SettingsPage>,
    /// The history page, while it is open.
    history: Option<HistoryPage>,
    /// "New agent task" or a review, while one is open (taskpage.rs).
    task: Option<taskpage::TaskPage>,
    /// Each open session's repo (core git.rs): its folder when asked, when,
    /// and what git said; asked again every tasks::GIT_INFO_SECS.
    git_infos: HashMap<u32, (String, Instant, Option<gterminal_core::git::RepoInfo>)>,
    git_asking: bool,
    /// A note over a pane for a few seconds (hints.rs): which pane, what it
    /// says, and its number, so an older one's timer leaves a newer alone.
    pane_hint: Option<(u32, SharedString, u64)>,
    /// Ended sessions open read-only: their saved output and the offer of
    /// a shell, as the app's showEndedPreview. Reading is not reviving.
    previews: HashMap<u32, Preview>,
    /// Splits' names and colours, by tab; where a dragged pane would land
    /// (a pane and a side, or the strip); the tab a dragged tab would fold
    /// into.
    split_meta: std::cell::RefCell<HashMap<u32, SplitMeta>>,
    daemon_notice: Option<DaemonNotice>,
    pane_drop: Option<(u32, layout::Side)>,
    /// A pane dragged over the strip: let go, it gets a tab of its own.
    pane_to_strip: Option<u32>,
    /// The pane being dragged, for the window's mouse-up: a drop over a
    /// pane covered by its arrange box is taken there, not by the pane.
    dragged_pane: Option<u32>,
    merge_into: Option<usize>,
    hint_count: u64,
    /// First run: the themes offer, up until it is answered, and the
    /// bubble under the shortcuts button, until clicked or it times out.
    themes_offer: bool,
    shortcuts_bubble: bool,
    /// What the update check found (a newer version), and what to say in
    /// Updates about it.
    update: Option<updates::Version>,
    update_note: SharedString,
    /// AI titles: the tabs being asked about, and when each was last
    /// looked at by auto-titles and what it showed then.
    /// Remote control's last status, as the server reports it.
    remote_status: Value,
    ai_in_flight: std::collections::HashSet<u32>,
    ai_last: HashMap<u32, (Instant, String)>,
    /// The window's own focus, for when no terminal can have it - the
    /// prompt, before any tab exists - or keys would go nowhere.
    focus: gpui::FocusHandle,
    /// Panes closed by hand (a tab's ×, Ctrl+Shift+W, the menu): when the
    /// last of them goes, a new tab opens. A shell that exits on its own
    /// still takes the window, as the app's removeTab.
    user_closed: std::collections::HashSet<u32>,
    /// A tab's × clicked once: it closes on a second click in time.
    tab_armed: Option<(u32, Instant)>,
    /// Whether a WSL distro is there to offer, found once off the UI thread.
    wsl: bool,
    /// Settings' "Claude Code hooks": what Claude said, and what is shown.
    /// Per HookAgent, by its index.
    hooks: [ClaudeHooks; 2],
    /// The window's size, so a menu is kept inside it.
    viewport: gpui::Size<gpui::Pixels>,
}

struct Menu {
    pane: u32,
    at: gpui::Point<gpui::Pixels>,
    items: Vec<(String, MenuAction)>,
    sel: usize,
    /// A line above the items that answers why one is missing.
    note: Option<&'static str>,
    /// A destructive row clicked once: it runs on a second click within
    /// two seconds, and says "— sure?" until then.
    armed: Option<(usize, Instant)>,
}

/// Rows that ask "— sure?" first, as the app's `confirm` items.
/// How long a pill's × waits for its second press, as requireConfirm.
const PILL_ARM: std::time::Duration = std::time::Duration::from_secs(2);

fn menu_confirms(a: &MenuAction) -> bool {
    matches!(a, MenuAction::CloseTab(_) | MenuAction::KillTab(_) | MenuAction::KillSession(_))
}

/// A row's coloured dot, as the app's item `color`.
fn menu_dot(a: &MenuAction, ui: &chrome::Colors) -> Option<u32> {
    match a {
        MenuAction::ClosePane => Some(ui.danger),
        // A group's rows wear its colour, as the app's menu dots.
        MenuAction::GroupAdd(_, _, c) | MenuAction::GroupColor(_, c) => Some(*c),
        _ => None,
    }
}

#[derive(Clone)]
enum MenuAction {
    /// A sidebar row's own: rename it there, bring it back, end it.
    SideRename(u32),
    SideRestore(u32, sidebar::State),
    KillSession(u32),
    Copy(String),
    Paste,
    /// "Paste: <preview>": that text, the one the row shows.
    PasteText(String),
    /// The clipboard history viewer.
    ClipHistory,
    SelectAll,
    OpenFolder(String),
    Arrange,
    Zoom,
    OwnTab,
    ClosePane,
    Rename(u32),
    MoveTo(u32, usize),
    Unsplit(u32),
    Park(u32),
    CloseTab(u32),
    /// Ended now, not detached: the session is gone.
    KillTab(u32),
    /// Another tab like this one: its shell, folder and name.
    Duplicate(u32),
    /// This tab's folder and output, in a window running as administrator.
    Elevate(u32),
    /// The + menu's: a window as administrator, with nothing carried over.
    NewElevated,
    /// The + menu's: a new tab from the template at this index.
    NewTemplate(usize),
    /// "Suggest title…": the guesses for a tab, a guess picked, the model asked.
    SuggestTitles(u32),
    PickTitle(u32, String),
    AskAi(u32),
    /// The "+" menu: a tab in this shell, or the default one.
    NewTab(Option<String>),
    /// "New agent task…": from the focused pane's repo, or this pane's.
    NewTask(Option<u32>),
    /// "Review changes…" / "Review and finish task…" for a pane.
    ReviewTask(u32),
    /// The split button's menu.
    SplitRow,
    SplitCol,
    /// The overflow chip's rows: a tab that did not fit.
    ShowTab(u32),
    /// "Set badge…" and "Reset badge to shell".
    SetBadge(u32),
    ClearBadge(u32),
    /// Tab groups: "Add to \"name\"" (with the group's colour), "New group
    /// with tab", "Remove from group"; and a group's own menu.
    GroupAdd(u32, String, u32),
    GroupNew(u32),
    GroupLeave(u32),
    GroupRename(String),
    GroupColor(String, u32),
    Ungroup(String),
    /// A line between groups of rows; not a row.
    Sep,
}

/// The remote address's QR code, drawn module by module on white with a
/// quiet zone, as the app's createDataURL(6, 8) draws it.
fn qr_code(text: &str) -> Option<gpui::AnyElement> {
    const CELL: f32 = 4.0;
    const QUIET: f32 = 8.0;
    let (n, dark) = remotectl::qr(text)?;
    let side = n as f32 * CELL + 2.0 * QUIET;
    let paint = gpui::canvas(
        |_, _, _| (),
        move |b, (), window, _cx| {
            for (i, on) in dark.iter().enumerate() {
                if *on {
                    let (x, y) = ((i % n) as f32, (i / n) as f32);
                    let at = gpui::point(b.origin.x + px(QUIET + x * CELL), b.origin.y + px(QUIET + y * CELL));
                    window.paint_quad(gpui::fill(gpui::Bounds::new(at, gpui::size(px(CELL), px(CELL))), rgb(0x000000)));
                }
            }
        },
    )
    .size_full();
    Some(
        div()
            .id("remote-qr")
            .role(Role::Image)
            .aria_label("QR code that opens the remote address")
            .flex_none()
            .size(px(side))
            .rounded(px(4.0))
            .bg(rgb(0xffffff))
            .child(paint)
            .into_any_element(),
    )
}

/// The app's terminal menu, in its order: Copy then Paste on top (hands,
/// and the visual scenes, find them by position), then Select all, the
/// line clicked on, the folder, the command clicked on, and the pane's own
/// rows when the tab is split.
fn menu_items(ask: &MenuAsk, split: bool, current: Option<&str>, ring: &[String]) -> Vec<(String, MenuAction)> {
    let mut items = Vec::new();
    if let Some(s) = &ask.selection {
        items.push(("Copy (Ctrl+Shift+C)".to_string(), MenuAction::Copy(s.clone())));
    }
    // What is on the clipboard now, shown, and that text pasted: the
    // label and the payload are the same text.
    match current.filter(|c| !c.is_empty()) {
        Some(c) => items.push((format!("Paste: {}", paste::preview(c)), MenuAction::PasteText(c.to_string()))),
        None => items.push(("Paste (Ctrl+Shift+V)".into(), MenuAction::Paste)),
    }
    // Older clipboard entries: anything recently copied.
    let rest: Vec<&String> = ring.iter().filter(|t| Some(t.as_str()) != current).take(3).collect();
    if !rest.is_empty() {
        items.push((String::new(), MenuAction::Sep));
        for t in rest {
            items.push((format!("Paste: {}", paste::preview(t)), MenuAction::PasteText(t.clone())));
        }
    }
    items.push((String::new(), MenuAction::Sep));
    items.push(("Clipboard history…".into(), MenuAction::ClipHistory));
    items.push(("Select all".into(), MenuAction::SelectAll));
    if let Some(l) = &ask.line {
        items.push(("Copy this line".into(), MenuAction::Copy(l.clone())));
    }
    if !ask.cwd.is_empty() {
        items.push(("Open folder in Explorer".into(), MenuAction::OpenFolder(ask.cwd.clone())));
    }
    if let Some((exit, output, both)) = &ask.block {
        let status = match exit {
            None => String::new(),
            Some(0) => " (succeeded)".into(),
            Some(n) => format!(" (exit {n})"),
        };
        items.push((String::new(), MenuAction::Sep));
        items.push((format!("Copy output{status}"), MenuAction::Copy(output.clone())));
        items.push(("Copy command and output".into(), MenuAction::Copy(both.clone())));
    }
    if split {
        items.push((String::new(), MenuAction::Sep));
        items.push(("Arrange panes… (Ctrl+Shift+A)".into(), MenuAction::Arrange));
        items.push(("Zoom pane (Ctrl+Shift+M)".into(), MenuAction::Zoom));
        items.push(("Move pane to its own tab".into(), MenuAction::OwnTab));
        items.push((String::new(), MenuAction::Sep));
        items.push(("Close pane".into(), MenuAction::ClosePane));
    }
    items
}

struct RestoreMenu {
    entries: Vec<restore::Entry>,
    sel: usize,
    /// Delete pressed once on this row: a second press kills it.
    armed: Option<u32>,
}

/// A parked tab: its sessions, laid out as they were.
struct Parked {
    tree: layout::Node,
    title: SharedString,
}

/// A split's own name and colour, as the app's SplitMeta: "Split N" until
/// renamed, kept however its panes are shuffled.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SplitMeta {
    name: String,
    color: u32,
    auto: bool,
}

/// The app's GROUP_COLORS, which splits take in turn.
const GROUP_COLORS: [u32; 6] = [0x61afef, 0x98c379, 0xe5c07b, 0xe06c75, 0xc678dd, 0x56b6c2];

fn split_meta_path() -> std::path::PathBuf {
    state_dir().join("proto-split-meta.json")
}

fn read_split_meta() -> HashMap<u32, SplitMeta> {
    std::fs::read_to_string(split_meta_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The bar saying the daemon is an older build's, while it is up.
struct DaemonNotice {
    text: String,
    /// "When my shells end" is offered: there is something to lose.
    offer_idle: bool,
    busy: bool,
}

/// Once per run of the program: a second window asks nothing.
static DAEMON_CHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the daemon says about itself, and its sessions. GTPROTO_DAEMON_INFO
/// stands in for what it reports, for the checks, which have no old build.
fn daemon_info() -> Option<(daemon::Info, Vec<Value>)> {
    let mut list = control(Request::List).ok()?;
    if let Some(fake) = std::env::var("GTPROTO_DAEMON_INFO").ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        for k in ["protocol", "version", "pid", "can"] {
            list[k] = fake.get(k).cloned().unwrap_or(Value::Null);
        }
    }
    let sessions = list["sessions"].as_array().cloned().unwrap_or_default();
    Some((daemon::Info::from_list(&list, updates::CURRENT), sessions))
}

/// The app's restart_daemon: asked to go, then made to, then a new one.
fn restart_daemon() {
    let pid = control(Request::List).ok().and_then(|v| v["pid"].as_u64());
    trace(&format!("daemon: restart: pid {pid:?}"));
    let Some(pid) = pid else {
        let r = mux::client::ensure();
        trace(&format!("daemon: restart: none running; started {}", r.is_ok()));
        return;
    };
    let asked = control(Request::Shutdown { when_idle: false }).ok().and_then(|v| v["ok"].as_bool()) == Some(true);
    trace(&format!("daemon: restart: asked to stop {asked}"));
    if asked {
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if mux::client::connect().is_err() {
                break;
            }
        }
    }
    if mux::client::connect().is_ok() {
        trace("daemon: restart: still answering, ending it");
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).creation_flags(0x0800_0000).output();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if mux::client::connect().is_err() {
                break;
            }
        }
    }
    let r = mux::client::ensure();
    trace(&format!("daemon: restart: started again {}", r.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.clone())));
}

/// What a pane drag carries: the pane, from its name bar or its box.
struct DraggedPane {
    src: u32,
    title: SharedString,
}

/// What a tab drag carries.
struct DraggedTab {
    from: usize,
    title: SharedString,
}

/// What a divider drag carries: which split, by its path from the root.
struct DraggedDivider {
    tab: u32,
    path: Vec<bool>,
}

/// The tab under the pointer while it is dragged.
struct TabGhost(SharedString);

/// A tab's right edge, dragged to size that tab alone (the app's
/// .tab-resize). Drawn as nothing: the tab itself follows the pointer.
struct DraggedEdge(u32);

struct EdgeGhost;

impl Render for EdgeGhost {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The app's bounds: one tab from 90 to 400 px; the global width (the
/// "Tab width" setting, Ctrl+wheel) from 110 to 400, 220 when unset.
const TAB_W_MIN: f32 = 90.0;
const TAB_W_MAX: f32 = 400.0;

fn global_tab_width(config: &Value) -> f32 {
    (config["tab_width"].as_f64().unwrap_or(220.0) as f32).clamp(110.0, 400.0)
}

/// A session's own badges, as the app's .shell-badge.custom chips.
fn custom_badges(list: &[String], accent: u32, id: (&'static str, usize)) -> gpui::AnyElement {
    let why = "Custom badges — right-click the tab to change them";
    div()
        .id(id)
        .role(Role::Group)
        .aria_label(SharedString::from(format!("Badges: {}", list.join(" "))))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.0))
        .tooltip(move |_w, cx| tip(cx, why))
        .children(list.iter().map(|b| {
            div()
                .px(px(3.0))
                .py(px(1.5))
                .rounded(px(3.0))
                .bg(rgb(chrome::mix(accent, 0.7, 0x000000)))
                .text_color(rgb(0xffffff))
                .text_size(px(10.0))
                .child(b.clone())
        }))
        .into_any_element()
}

fn badges_path() -> std::path::PathBuf {
    state_dir().join("proto-badges.json")
}

fn groups_path() -> std::path::PathBuf {
    state_dir().join("proto-groups.json")
}

fn tab_widths_path() -> std::path::PathBuf {
    state_dir().join("proto-tab-widths.json")
}

/// Widths by session id, as the app keys them, so they outlive restarts.
fn load_tab_widths() -> HashMap<u32, f32> {
    std::fs::read_to_string(tab_widths_path()).ok().and_then(|t| serde_json::from_str::<HashMap<String, f32>>(&t).ok()).map(|m| m.into_iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).collect()).unwrap_or_default()
}

fn save_tab_widths(w: &HashMap<u32, f32>) {
    let m: HashMap<String, f32> = w.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let _ = std::fs::write(tab_widths_path(), serde_json::to_string(&m).unwrap_or_default());
}

impl Render for TabGhost {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.0))
            .py(px(6.0))
            .rounded_md()
            .bg(rgb(0x2a2a2a))
            .border_1()
            .border_color(rgb(0x5a5a5a))
            .text_color(rgb(0xe8e8e8))
            .text_size(px(12.0))
            .opacity(0.9)
            .child(self.0.clone())
    }
}

/// A tooltip, as the app's title attribute shows one.
/// A menu label's name and its shortcut: "Split right (Ctrl+Shift+D)"
/// is ("Split right", Some("Ctrl+Shift+D")). Only a trailing bracket that
/// names keys counts, so "New tab (2)" stays whole.
fn menu_keys(label: &str) -> (&str, Option<&str>) {
    if let Some(open) = label.rfind(" (") {
        if let Some(inner) = label[open + 2..].strip_suffix(')') {
            let keys = ["Ctrl+", "Alt+", "Shift+", "F1", "Esc", "Del", "Enter"];
            if keys.iter().any(|k| inner.starts_with(k)) {
                return (&label[..open], Some(inner));
            }
        }
    }
    (label, None)
}

/// A menu's size, reckoned before layout: rows of 24 px, rules of 9, a
/// note's line, at about 7 px a character at 12 px type.
fn menu_size(widest: usize, items: &[(String, MenuAction)], note: bool) -> (f32, f32) {
    let seps = items.iter().filter(|(_, a)| matches!(a, MenuAction::Sep)).count();
    let w = (widest as f32 * 7.0 + 60.0).max(220.0);
    let h = (items.len() - seps) as f32 * 24.0 + seps as f32 * 9.0 + if note { 24.0 } else { 0.0 } + 10.0;
    (w, h)
}

/// Where a menu asked for at `at` goes, as the app's placeFloating: below
/// the point if it fits, flipped above it if it does not and there is
/// more room above, and 8 px inside the window either way.
fn clamp_menu(at: gpui::Point<gpui::Pixels>, (w, h): (f32, f32), view: gpui::Size<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    const MARGIN: f32 = 8.0;
    let (vw, vh) = (f32::from(view.width), f32::from(view.height));
    if vw <= 0.0 || vh <= 0.0 {
        return at;
    }
    let (x, y) = (f32::from(at.x), f32::from(at.y));
    let below = vh - y;
    let top = if h + MARGIN > below && y > below { (y - h).max(MARGIN) } else { y.min(vh - h - MARGIN) };
    gpui::point(px(x.min(vw - w - MARGIN).max(MARGIN)), px(top.max(MARGIN)))
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(rgb(0x2b2b2b))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .text_color(rgb(0xf0f0f0))
            .text_size(px(12.0))
            .child(self.0.clone())
    }
}

fn tip(cx: &mut App, text: impl Into<SharedString>) -> AnyView {
    let text = text.into();
    // Built when it shows, so this is the tooltip coming up.
    trace(&format!("tip: {text}"));
    cx.new(|_| Tip(text)).into()
}

/// A divider drag draws nothing under the pointer: the divider moves.
struct NoGhost;

impl Render for NoGhost {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Width of the line between panes, and of the strip that grabs it.
const DIVIDER: f32 = 4.0;

impl Workspace {
    /// The agent that most needs you in tab `i`, and the pane it is in.
    fn tab_agent(&self, i: usize) -> Option<(u32, agents::Info)> {
        let t = self.tabs.get(i)?;
        let infos: Vec<(u32, agents::Info)> = layout::leaves(&t.layout).into_iter().filter_map(|id| agents::get(id).map(|a| (id, a))).collect();
        let best = agents::most_urgent(infos.iter().map(|(_, a)| Some(a)))?.clone();
        infos.into_iter().find(|(_, a)| *a == best)
    }

    /// Every tab with an agent, by its tab id: (tab id, its agent).
    fn agent_tabs(&self) -> Vec<(u32, agents::Info)> {
        (0..self.tabs.len()).filter_map(|i| self.tab_agent(i).map(|(_, a)| (self.tabs[i].id, a))).collect()
    }

    /// Go to tab id `tid` and the pane of its agent.
    fn go_to_agent(&mut self, tid: u32, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.id == tid) else { return };
        let pane = self.tab_agent(i).map(|(p, _)| p);
        self.activate(i, cx);
        if let Some(p) = pane {
            self.focus_pane(p, cx);
        }
    }

    /// Ctrl+Shift+J: the next tab whose agent needs you, waiting ones
    /// first (agents::next_needing_you), as the app's jumpToAgent.
    fn jump_to_agent(&mut self, cx: &mut Context<Self>) {
        if !agents::enabled(&mux::read_config()) {
            return;
        }
        let from = self.tabs.get(self.active).map(|t| t.id);
        let to = agents::next_needing_you(&self.agent_tabs(), from);
        trace(&format!("agent: jump from {from:?} to {to:?}"));
        if let Some(tid) = to {
            self.go_to_agent(tid, cx);
        }
    }

    /// The agents' changes since last asked: a toast for each that is
    /// worth one (agents::toast), and the tray brought up to date.
    fn agent_changes(&mut self, hwnd: Option<isize>) {
        let config = mux::read_config();
        let on = agents::notify_enabled(&config);
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn IsWindowVisible(h: isize) -> i32;
        }
        let (visible, focused) = match hwnd {
            Some(h) => unsafe { (IsWindowVisible(h) != 0, GetForegroundWindow() == h) },
            None => (true, true),
        };
        for (id, prev, next) in agents::take_changes(|id| self.tab_of(id).is_some()) {
            let Some(i) = self.tab_of(id) else { continue };
            let title = self.title_of(&self.tabs[i]).to_string();
            let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            match agents::toast(prev.as_ref(), next.as_ref(), on, i == self.active, visible, focused, &title, now_ms) {
                Some((t, b)) => notify::send(&t, &b),
                None if next.as_ref().is_some_and(|n| matches!(n.state, agents::State::Blocked | agents::State::Done)) => {
                    trace(&format!("agent: {id} no toast, active {}, visible {visible}, focused {focused}, on {on}", i == self.active));
                }
                None => {}
            }
        }
        let all = agents::all();
        summon::set_agents(if agents::enabled(&config) { agents::attention(all.iter().map(|(_, a)| a)) } else { None });
    }

    /// Tell the daemon which finished agents have now been seen (done →
    /// idle): every pane of the tab in front of the person, while this
    /// window is the active one (a minimized or tray-hidden window is not).
    fn mark_agents_seen(&mut self, window: &Window) {
        let on = agents::enabled(&mux::read_config());
        let front = window.is_window_active();
        let Some(t) = self.tabs.get(self.active) else { return };
        for id in layout::leaves(&t.layout) {
            let info = agents::get(id);
            if agents::should_mark_seen(info.as_ref(), on, true, front, front) {
                trace(&format!("agent: {id} seen"));
                // Idle here at once, so the next frame does not ask again;
                // the daemon's own word follows.
                agents::set(id, info.map(|i| agents::Info { state: agents::State::Idle, ..i }));
                std::thread::spawn(move || {
                    let _ = control(Request::Seen { id });
                });
            }
        }
    }

    fn tab_of(&self, pane: u32) -> Option<usize> {
        self.tabs.iter().position(|t| layout::leaves(&t.layout).contains(&pane) || t.zoomed.as_ref().is_some_and(|z| layout::leaves(z).contains(&pane)))
    }

    /// A tab's name is its focused pane's.
    fn title_of(&self, t: &Tab) -> SharedString {
        self.labels().remove(&t.id).map(SharedString::from).unwrap_or_else(|| self.base_title(t))
    }

    /// A split's name and colour, made the first time the tab holds more
    /// than one pane: "Split N", numbered past those in use, as the app's
    /// ensureSplitMeta. Found by any of its panes if the tab's key moved.
    fn split_of(&self, t: &Tab) -> Option<SplitMeta> {
        let leaves = layout::leaves(t.zoomed.as_ref().unwrap_or(&t.layout));
        if leaves.len() < 2 {
            return None;
        }
        let mut all = self.split_meta.borrow_mut();
        if let Some(m) = all.get(&t.id) {
            return Some(m.clone());
        }
        if let Some(k) = leaves.iter().copied().find(|l| all.contains_key(l)) {
            let m = all.remove(&k).unwrap();
            all.insert(t.id, m.clone());
            let _ = std::fs::write(split_meta_path(), serde_json::to_string(&*all).unwrap_or_default());
            return Some(m);
        }
        let n = all.values().filter_map(|m| m.name.strip_prefix("Split ").and_then(|d| d.parse::<usize>().ok())).max().unwrap_or(0) + 1;
        let m = SplitMeta { name: format!("Split {n}"), color: GROUP_COLORS[(n - 1) % GROUP_COLORS.len()], auto: true };
        all.insert(t.id, m.clone());
        let _ = std::fs::write(split_meta_path(), serde_json::to_string(&*all).unwrap_or_default());
        trace(&format!("panes: tab {} is {}", t.id, m.name));
        Some(m)
    }

    /// A pane's own name, for its name bar and its arrange box.
    fn pane_title(&self, id: u32) -> SharedString {
        if let Some(n) = self.names.get(&id) {
            return n.clone().into();
        }
        self.panes.get(&id).map(|p| p.title.clone()).unwrap_or_else(|| format!("session {id}").into())
    }

    /// A tab's own name: a split's, given by hand (or picked), or its pane's.
    fn base_title(&self, t: &Tab) -> SharedString {
        if let Some(m) = self.split_of(t) {
            return m.name.into();
        }
        if let Some(n) = self.names.get(&t.id) {
            return n.clone().into();
        }
        // Named where this window did not see it: the command line, or the
        // app's window (the daemon keeps names now).
        if let Some(n) = self.daemon_name(t.id) {
            return n.into();
        }
        self.panes.get(&t.focused).map(|p| p.title.clone()).unwrap_or_else(|| format!("session {}", t.id).into())
    }

    /// A session's name as the daemon keeps it, from its last list.
    fn daemon_name(&self, id: u32) -> Option<String> {
        self.sessions.iter().find(|v| v["id"].as_u64() == Some(id as u64)).and_then(|v| v["name"].as_str()).filter(|n| !n.is_empty()).map(str::to_string)
    }

    /// Every tab's name, identical ones told apart, as the app's labels.
    fn labels(&self) -> HashMap<u32, String> {
        let bases: Vec<(u32, SharedString, bool, &str, usize)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let pane = self.panes.get(&t.focused);
                let from_cwd = !self.names.contains_key(&t.id) && layout::leaves(&t.layout).len() < 2 && pane.is_some_and(|p| p.from_cwd);
                (t.id, self.base_title(t), from_cwd, pane.map(|p| p.parent.as_str()).unwrap_or(""), i)
            })
            .collect();
        let all: Vec<titles::Label> = bases.iter().map(|(id, text, from_cwd, parent, order)| titles::Label { id: *id, text, from_cwd: *from_cwd, parent, order: *order }).collect();
        titles::disambiguate(&all)
    }

    /// The other windows still open, by number.
    fn other_windows(&self, cx: &App) -> Vec<(usize, gpui::WindowHandle<Workspace>)> {
        let open: Vec<gpui::WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
        let all = WINDOW_LIST.with(|l| l.borrow().iter().filter(|(_, h)| open.contains(&h.window_id())).cloned().collect::<Vec<_>>());
        let numbers: Vec<usize> = all.iter().map(|(n, _)| *n).collect();
        move_targets(&numbers, self.number).into_iter().filter_map(|n| all.iter().find(|(m, _)| *m == n).cloned()).collect()
    }

    /// The tab's own menu, on a right-click on it.
    fn open_tab_menu(&mut self, i: usize, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(i) else { return };
        let (id, focused, panes) = (t.id, t.focused, layout::leaves(&t.layout).len());
        // The app's order: what the tab is (its shell's PID, and what
        // runs in it), its name, where it goes, its panes, and last what
        // ends it, the consequence growing down the menu.
        let mut items = Vec::new();
        if let Some(info) = self.panes.get(&focused).and_then(|p| p.info.as_ref()) {
            if let Some(pid) = info.pid {
                let progs: Vec<&str> = info.running.iter().map(String::as_str).filter(|n| !titles::is_shell(n)).collect();
                let what = if progs.is_empty() { String::new() } else { format!(" · {}", progs.join(", ")) };
                items.push((format!("Shell PID {pid}{what} — copy"), MenuAction::Copy(pid.to_string())));
                items.push((String::new(), MenuAction::Sep));
            }
        }
        items.push(("Rename tab".to_string(), MenuAction::Rename(id)));
        items.push(("Suggest title…".to_string(), MenuAction::SuggestTitles(id)));
        // Its repo: what it changed, and for a task, finishing it (on the
        // review page, where what would be lost is shown first).
        if let Some(repo) = self.git_on().then(|| self.git_infos.get(&focused).and_then(|g| g.2.clone())).flatten() {
            items.push((String::new(), MenuAction::Sep));
            items.push((if tasks::is_task(&repo) { "Review and finish task…" } else { "Review changes…" }.to_string(), MenuAction::ReviewTask(focused)));
            items.push(("New agent task from here…".to_string(), MenuAction::NewTask(Some(focused))));
            items.push((String::new(), MenuAction::Sep));
        }
        for (n, _) in self.other_windows(cx) {
            items.push((format!("Move to {}", window_name(n)), MenuAction::MoveTo(id, n)));
        }
        items.push(("Set badge…".into(), MenuAction::SetBadge(id)));
        if self.badges.contains_key(&id) {
            items.push(("Reset badge to shell".into(), MenuAction::ClearBadge(id)));
        }
        if panes > 1 {
            items.push((String::new(), MenuAction::Sep));
            items.push(("Arrange panes… (Ctrl+Shift+A)".into(), MenuAction::Arrange));
            items.push((format!("Unsplit — {panes} separate tabs"), MenuAction::Unsplit(id)));
        }
        // Its group, as the app's: into another, a new one, or out.
        items.push((String::new(), MenuAction::Sep));
        let current = self.groups.assign.get(&id).cloned();
        for g in self.groups.groups.iter().filter(|g| Some(&g.id) != current.as_ref()) {
            items.push((format!("Add to \"{}\"", g.name), MenuAction::GroupAdd(id, g.id.clone(), g.color)));
        }
        items.push(("New group with tab".into(), MenuAction::GroupNew(id)));
        if current.is_some() {
            items.push(("Remove from group".into(), MenuAction::GroupLeave(id)));
        }
        items.push((String::new(), MenuAction::Sep));
        items.push(("Duplicate tab".into(), MenuAction::Duplicate(id)));
        items.push(("Reopen elevated…".into(), MenuAction::Elevate(id)));
        items.push(("Hide tab".into(), MenuAction::Park(id)));
        items.push(("Close tab".into(), MenuAction::CloseTab(id)));
        items.push(("Kill session".into(), MenuAction::KillTab(id)));
        trace(&format!("tabmenu: {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
        self.activate(i, cx);
        self.menu = Some(Menu { pane: focused, at, items, sel: 0, note: None, armed: None });
        cx.notify();
    }

    /// Hand a tab to another window: its sessions are let go here and
    /// taken up there, with their layout.
    fn move_tab_to(&mut self, id: u32, n: usize, cx: &mut Context<Self>) {
        let Some(target) = self.other_windows(cx).into_iter().find(|(m, _)| *m == n).map(|(_, h)| h) else { return };
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        let t = self.tabs.remove(i);
        let tree = t.zoomed.unwrap_or(t.layout);
        for leaf in layout::leaves(&tree) {
            if let Some(p) = self.panes.remove(&leaf) {
                p.view.read(cx).detach();
            }
        }
        let from = self.number;
        trace(&format!("tabs: moved {id} to {}", window_name(n)));
        cx.defer(move |cx| {
            let _ = target.update(cx, |ws, _w, cx| match ws.open_tab(tree, cx) {
                Ok(()) => {
                    trace(&format!("tabs: took {id} from {}, now {:?}", window_name(from), ws.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
                    ws.activate(ws.tabs.len() - 1, cx);
                }
                Err(e) => trace(&format!("tabs: taking {id} failed: {e}")),
            });
        });
        if self.tabs.is_empty() {
            self.closing = true;
        } else {
            self.active = self.active.min(self.tabs.len() - 1);
            self.save_state();
        }
        self.refocus = true;
        cx.notify();
    }

    /// The prompt answered. Enter brings back the ticked ones and, with its
    /// box on, ends the rest; Esc brings back none and ends nothing - the
    /// quiet way to wave it off, as the app's. Either way a window with no
    /// tab gets a new one.
    fn finish_prompt(&mut self, restore_ticked: bool, cx: &mut Context<Self>) {
        let Some(p) = self.prompt.take() else { return };
        let picked: Vec<u32> = if restore_ticked { p.rows.iter().zip(&p.ticked).filter(|(_, t)| **t).map(|(r, _)| r.id).collect() } else { Vec::new() };
        let mut closed = Vec::new();
        if restore_ticked && p.close_rest {
            for r in p.rows.iter().filter(|r| !picked.contains(&r.id)) {
                let _ = control(Request::Kill { id: r.id });
                closed.push(r.id);
            }
        }
        if p.never {
            let mut config = mux::read_config();
            if config.is_object() {
                config["restore_prompt"] = Value::Bool(false);
                let _ = mux::write_config(&config);
            }
        }
        trace(&format!("restore prompt: picked {picked:?}, closed {closed:?}, never {}", p.never));
        for tree in restore::group(&picked, &restore::load_layouts(&restore::order_path(&state_dir()))) {
            if let Err(e) = self.open_tab(tree, cx) {
                trace(&format!("tab failed: {e}"));
            }
        }
        if self.tabs.is_empty() {
            self.new_tab(cx);
        }
        self.active = 0;
        self.refocus = true;
        cx.notify();
    }

    /// What a tab's focused pane is doing, for titles: its folder, its
    /// programs, the last of its output, and the title its shell set.
    fn title_inputs(&self, id: u32, lines: usize, cx: &App) -> Option<(String, Vec<String>, String, String)> {
        let t = self.tabs.iter().find(|t| t.id == id)?;
        let p = self.panes.get(&t.focused)?;
        let (cwd, running) = p.info.as_ref().map(|i| (i.cwd.clone(), i.running.clone())).unwrap_or_default();
        Some((cwd, running, aititles::tail(&p.view.read(cx).all_text(), lines), p.raw.clone()))
    }

    /// The app's picker: guesses at once, and "Ask AI" when an endpoint is set.
    fn suggest_titles(&mut self, id: u32, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let Some((cwd, running, tail, raw)) = self.title_inputs(id, 30, cx) else { return };
        let mut items: Vec<(String, MenuAction)> = aititles::heuristic(&cwd, &running, &tail, &raw).into_iter().map(|t| (t.clone(), MenuAction::PickTitle(id, t))).collect();
        if aititles::endpoint(&mux::read_config()).is_some() {
            items.push(("✨ Ask AI for titles…".into(), MenuAction::AskAi(id)));
        }
        trace(&format!("titles: suggested {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
        if !items.is_empty() {
            let pane = self.tabs.iter().find(|t| t.id == id).map(|t| t.focused).unwrap_or(id);
            self.menu = Some(Menu { pane, at, items, sel: 0, note: None, armed: None });
        }
        cx.notify();
    }

    /// A picked title is a name given by hand, as a rename is.
    fn pick_title(&mut self, id: u32, title: &str, cx: &mut Context<Self>) {
        restore::set_name(&restore::order_path(&state_dir()), id, title);
        name_to_daemon(id, title);
        self.names.insert(id, title.to_string());
        trace(&format!("titles: tab {id} named {title:?}"));
        cx.notify();
    }

    /// Ask the model, off the UI thread. Asked from the menu, its five come
    /// back as a menu; asked by auto-titles, the first is taken.
    fn ask_ai(&mut self, id: u32, at: gpui::Point<gpui::Pixels>, auto: bool, cx: &mut Context<Self>) {
        let Some(e) = aititles::endpoint(&mux::read_config()) else { return };
        if !self.ai_in_flight.insert(id) {
            return;
        }
        let Some((cwd, running, tail, _)) = self.title_inputs(id, 30, cx) else {
            self.ai_in_flight.remove(&id);
            return;
        };
        let context = aititles::context(&cwd, &running, &tail);
        cx.spawn(async move |this, cx| {
            let got = cx.background_executor().spawn(async move { aititles::fetch(&e, &context) }).await;
            let _ = this.update(cx, |ws, cx| {
                ws.ai_in_flight.remove(&id);
                match got {
                    Ok(titles) if titles.is_empty() => trace("titles: the model gave none"),
                    Ok(titles) => {
                        trace(&format!("titles: the model gave {titles:?}"));
                        if auto {
                            ws.pick_title(id, &titles[0], cx);
                        } else {
                            let pane = ws.tabs.iter().find(|t| t.id == id).map(|t| t.focused).unwrap_or(id);
                            let items = titles.into_iter().map(|t| (t.clone(), MenuAction::PickTitle(id, t))).collect();
                            ws.menu = Some(Menu { pane, at, items, sel: 0, note: None, armed: None });
                            cx.notify();
                        }
                    }
                    Err(err) => trace(&format!("titles: AI titles failed: {err}")),
                }
            });
        })
        .detach();
    }

    /// Auto-titles: at most one tab a tick, never one named by hand, and
    /// only one whose output changed since it was last looked at.
    fn auto_title_tick(&mut self, cx: &mut Context<Self>) {
        if !aititles::auto_on(&mux::read_config()) {
            return;
        }
        let now = Instant::now();
        let ids: Vec<u32> = self.tabs.iter().map(|t| t.id).collect();
        for id in ids {
            let Some((_, _, tail, _)) = self.title_inputs(id, 10, cx) else { continue };
            let last = self.ai_last.get(&id).map(|(at, t)| (*at, t.as_str()));
            if !aititles::auto_due(self.names.contains_key(&id), &tail, last, now) {
                continue;
            }
            self.ai_last.insert(id, (now, tail));
            trace(&format!("titles: auto, tab {id}"));
            self.ask_ai(id, gpui::point(px(0.0), px(0.0)), true, cx);
            return;
        }
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some((id, f)) = self.renaming.take() else { return };
        let text = f.text().to_string();
        if text.trim().is_empty() {
            trace(&format!("rename: tab {id} kept its name"));
            self.refocus = true;
            cx.notify();
            return;
        }
        if let Some(t) = self.tabs.iter().find(|t| t.id == id && layout::leaves(&t.layout).len() > 1) {
            let _ = self.split_of(t);
            let mut all = self.split_meta.borrow_mut();
            if let Some(m) = all.get_mut(&id) {
                m.name = text.trim().to_string();
                m.auto = false;
            }
            let _ = std::fs::write(split_meta_path(), serde_json::to_string(&*all).unwrap_or_default());
            drop(all);
            trace(&format!("rename: split {id} {:?}", text.trim()));
            self.refocus = !self.arranging;
            cx.notify();
            return;
        }
        restore::set_name(&restore::order_path(&state_dir()), id, text.trim());
        name_to_daemon(id, text.trim());
        self.names.insert(id, text.trim().to_string());
        trace(&format!("rename: tab {id} {:?}", text.trim()));
        self.refocus = true;
        cx.notify();
    }

    fn attach_pane(&mut self, id: u32, cx: &mut Context<Self>) -> Result<()> {
        let (conn, output) = attach(id)?;
        self.add_pane(id, conn, output, cx);
        Ok(())
    }

    /// An ended session's tab, read-only: its saved output, a note, and
    /// the offer of a shell. Nothing is started and nothing is attached.
    fn preview_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let text = control(Request::Peek { id }).ok().map(|v| v["data"].as_str().unwrap_or("").to_string());
        let note = preview_note(text.as_deref());
        let (feed, output) = flume::unbounded::<Vec<u8>>();
        if let Some(t) = text.as_deref().filter(|t| !t.is_empty()) {
            // With the mode cleanup: a shell that ended with the machine
            // never put its modes back (history.rs's MODE_RESET).
            let _ = feed.send(format!("{t}{}", history::MODE_RESET).into_bytes());
        }
        self.add_pane(id, std::sync::Arc::new(std::sync::Mutex::new(None)), output, cx);
        self.previews.insert(id, Preview { _feed: feed, note });
        self.tabs.push(Tab { id, layout: layout::leaf(id), focused: id, zoomed: None });
        trace(&format!("preview: {id}, {} bytes, {note:?}", text.as_deref().map_or(0, str::len)));
        self.activate(self.tabs.len() - 1, cx);
        self.save_state();
    }

    /// "Start a shell here": the preview's pane swapped for the session
    /// attached. The daemon replays the output, so the preview's own copy
    /// goes with its view rather than being shown twice.
    fn preview_start(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.previews.remove(&id).is_none() {
            return;
        }
        self.panes.remove(&id);
        match self.attach_pane(id, cx) {
            Ok(()) => trace(&format!("preview: {id} started")),
            Err(e) => {
                trace(&format!("preview: {id} could not start: {e}"));
                if let Some(i) = self.tab_of(id) {
                    self.tabs.remove(i);
                    self.active = self.active.min(self.tabs.len().saturating_sub(1));
                }
                self.preview_tab(id, cx);
            }
        }
        self.refocus = true;
        cx.notify();
    }

    /// Close on a pane: the daemon's soft kill, except for a preview, which
    /// never started anything: closing it leaves the session as it was,
    /// output and all.
    fn shut_pane(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.previews.remove(&id).is_some() {
            trace(&format!("preview: {id} closed, the session kept"));
            self.pane_gone(id, cx);
        } else {
            self.user_closed.insert(id);
            let _ = control(Request::Kill { id });
        }
    }

    fn add_pane(&mut self, id: u32, conn: term::Link, output: flume::Receiver<Vec<u8>>, cx: &mut Context<Self>) {
        let mut style = term_style(&self.theme);
        style.cell_veil = see_through(&self.theme, self.cover.is_some()).1;
        let view = cx.new(|cx| TermView::new(conn, output, style, cx));
        let events = cx.subscribe(&view, move |ws, _view, ev: &TermEvent, cx| match ev {
            TermEvent::Title(t) => {
                if let Some(p) = ws.panes.get_mut(&id) {
                    p.raw = t.clone();
                }
                ws.relabel(id, &mux::read_config(), cx);
            }
            TermEvent::Exited => ws.pane_gone(id, cx),
            TermEvent::Menu(ask) => {
                let split = ws.tab_of(id).is_some_and(|i| layout::leaves(&ws.tabs[i].layout).len() > 1);
                // The clipboard as the menu opens: its text is the
                // first Paste row's, and it joins the history.
                let current = cx.read_from_clipboard().and_then(|c| c.text());
                if let Some(c) = &current {
                    paste::push(c);
                }
                let items = menu_items(ask, split, current.as_deref(), &paste::ring());
                // No Copy because a program has the mouse: the menu says so,
                // every time, for as long as it is true.
                let note = hints::menu_explains_missing_copy(ask.selection.is_some(), ask.tracking).then_some(hints::MOUSE_SELECTION_NOTE);
                trace(&format!("menu: {:?}{}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), note.map(|n| format!(", note: {n}")).unwrap_or_default()));
                ws.menu = Some(Menu { pane: id, at: ask.at, items, sel: 0, note, armed: None });
                cx.notify();
            }
            TermEvent::Drag(g) => ws.drag_ended(*g, cx),
            TermEvent::Note(text) => ws.show_hint(id, text.clone(), cx),
            TermEvent::Ready => {
                if let Some(b) = ws.boot.as_mut() {
                    b.ready.insert(id);
                    if b.ready.len() >= b.total {
                        trace(&format!("boot: {} restored in {} ms{}", b.total, b.at.elapsed().as_millis(), if b.at.elapsed() > BOOT_SHOW { ", the progress shown" } else { "" }));
                        ws.boot = None;
                        cx.notify();
                    } else if b.at.elapsed() > BOOT_SHOW {
                        cx.notify();
                    }
                }
            }
            TermEvent::ConfirmPaste(text) => {
                trace(&format!("paste: dialog, {}", paste::title(text)));
                ws.paste_ask = Some((id, text.clone()));
                cx.notify();
            }
            TermEvent::Focused => {
                if let Some(i) = ws.tab_of(id) {
                    if ws.tabs[i].focused != id {
                        ws.tabs[i].focused = id;
                        trace(&format!("panes: focused {id}"));
                        cx.notify();
                    }
                }
            }
        });
        self.panes.insert(id, Pane { view, title: format!("session {id}").into(), raw: String::new(), from_cwd: false, parent: String::new(), info: None, _events: events });
        self.relabel(id, &mux::read_config(), cx);
    }

    /// Name a pane as the app names a tab (titles.rs, the "Title style"
    /// setting), and keep the name for the restore menu and pills.
    fn relabel(&mut self, id: u32, config: &Value, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&id) else { return };
        let info = p.info.clone().unwrap_or_default();
        // The shell's own OSC 9;9 is fresher than the last poll.
        let here = p.view.read(cx).cwd().to_string();
        let cwd = if here.is_empty() { info.cwd.clone() } else { here };
        let t = titles::auto_title(&titles::Inputs {
            cwd: &cwd,
            running: &info.running,
            shell_title: &p.raw,
            shell_name: titles::shell_name(&info.shell),
            mode: config["title_mode"].as_str().unwrap_or("smart"),
            template: config["title_template"].as_str(),
        });
        p.from_cwd = t.from_cwd;
        p.parent = titles::parent_folder(&cwd).to_string();
        if p.title.as_ref() == t.text {
            return;
        }
        trace(&format!("title: {id} {:?}", t.text));
        p.title = t.text.clone().into();
        self.titles.insert(id, t.text);
        // A shell retitles itself every command: written down at most every
        // two seconds, and whenever tabs change.
        if self.titles_saved.elapsed() > std::time::Duration::from_secs(2) {
            self.titles_saved = Instant::now();
            restore::save_titles(&restore::order_path(&state_dir()), &self.titles, None);
        }
        cx.notify();
    }

    /// The daemon's list, applied: what each pane runs, and so its name.
    fn apply_list(&mut self, list: &Value, cx: &mut Context<Self>) {
        self.refresh_git(cx);
        let config = mux::read_config();
        let now: Vec<Value> = list["sessions"].as_array().cloned().unwrap_or_default();
        if self.sidebar_on && now != self.sessions {
            cx.notify();
        }
        self.sessions = now;
        // Names given before the daemon kept them, handed over once: only
        // where it has none, so a rename on the command line stands.
        if list["can"].as_array().is_some_and(|c| c.iter().any(|x| x == "name")) {
            for v in &self.sessions {
                let Some(id) = v["id"].as_u64().map(|i| i as u32) else { continue };
                if v["alive"].as_bool() == Some(true) && v["name"].is_null() {
                    if let Some(n) = self.names.get(&id) {
                        name_to_daemon(id, n);
                    }
                }
            }
        }
        for v in list["sessions"].as_array().into_iter().flatten() {
            let Some(id) = v["id"].as_u64().map(|i| i as u32) else { continue };
            let Some(p) = self.panes.get_mut(&id) else { continue };
            let info = Info {
                cwd: v["cwd"].as_str().unwrap_or_default().to_string(),
                running: v["running"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect(),
                shell: v["shell"].as_str().unwrap_or_default().to_string(),
                pid: v["pid"].as_u64(),
            };
            if p.info.as_ref() != Some(&info) {
                p.info = Some(info);
                self.relabel(id, &config, cx);
            }
        }
    }

    /// A tab of these panes. A pane that cannot be attached is left out,
    /// its split collapsed, as a restored layout does with a lost session.
    fn open_tab(&mut self, tree: layout::Node, cx: &mut Context<Self>) -> Result<()> {
        let mut failed = Vec::new();
        for id in layout::leaves(&tree) {
            if let Err(e) = self.attach_pane(id, cx) {
                trace(&format!("attach {id} failed: {e}"));
                failed.push(id);
            }
        }
        let tree = layout::prune(&tree, &|id| !failed.contains(&id)).ok_or(anyhow!("no pane of the tab could be attached"))?;
        let first = layout::leaves(&tree)[0];
        self.tabs.push(Tab { id: first, layout: tree, focused: first, zoomed: None });
        self.save_state();
        Ok(())
    }

    /// The tab order and the split tabs' layouts, for the next start. Saved
    /// when tabs and panes come and go, not when the window closes: closing
    /// the window is not closing its tabs.
    fn save_state(&self) {
        let path = restore::order_path(&state_dir());
        let ids: Vec<u32> = self.tabs.iter().flat_map(|t| layout::leaves(t.zoomed.as_ref().unwrap_or(&t.layout))).collect();
        let trees: Vec<layout::Node> = self.tabs.iter().map(|t| t.zoomed.clone().unwrap_or_else(|| t.layout.clone())).collect();
        let order = restore::merged_order(&restore::load_order(&path), &ids);
        let layouts = restore::merged_layouts(&restore::load_layouts(&path), &trees);
        restore::save_state(&path, &order, &layouts);
        restore::save_titles(&path, &self.titles, None);
    }

    /// Ctrl+Shift+H: let the active tab go and keep it as a pill. Its
    /// sessions are detached, not ended, and stay parked across restarts.
    fn park_active(&mut self, cx: &mut Context<Self>) {
        if self.active >= self.tabs.len() {
            return;
        }
        let title = self.title_of(&self.tabs[self.active]);
        let t = self.tabs.remove(self.active);
        let tree = t.zoomed.unwrap_or(t.layout);
        let ids = layout::leaves(&tree);
        // The layout is saved while the tab is still known, so a pill that
        // outlives a restart comes back split.
        let path = restore::order_path(&state_dir());
        if ids.len() > 1 {
            let layouts = restore::merged_layouts(&restore::load_layouts(&path), std::slice::from_ref(&tree));
            restore::save_state(&path, &restore::load_order(&path), &layouts);
        }
        for id in &ids {
            if let Some(p) = self.panes.remove(id) {
                p.view.read(cx).detach();
            }
        }
        restore::set_parked(&path, &ids, true);
        trace(&format!("parked: {ids:?}"));
        self.parked.push(Parked { tree, title });
        if self.tabs.is_empty() {
            self.new_tab(cx);
        } else {
            self.active = self.active.min(self.tabs.len() - 1);
        }
        self.save_state();
        self.refocus = true;
        cx.notify();
    }

    /// A pill clicked: its tab back, with the panes still alive.
    fn unpark(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.parked.len() {
            return;
        }
        let p = self.parked.remove(i);
        let ids = layout::leaves(&p.tree);
        restore::set_parked(&restore::order_path(&state_dir()), &ids, false);
        let alive = live_sessions();
        match layout::prune(&p.tree, &|id| alive.contains(&id)) {
            Some(tree) => match self.open_tab(tree, cx) {
                Ok(()) => {
                    trace(&format!("unparked: {ids:?}"));
                    self.activate(self.tabs.len() - 1, cx);
                }
                Err(e) => trace(&format!("unpark failed: {e}")),
            },
            // Its sessions ended while it was parked: the pill just goes.
            None => trace(&format!("unparked: {ids:?} were gone")),
        }
        cx.notify();
    }

    fn open_restore_menu(&mut self, cx: &mut Context<Self>) {
        let list = control(Request::List).ok().and_then(|l| l["sessions"].as_array().cloned()).unwrap_or_default();
        let live: Vec<u32> = list.iter().filter_map(|v| v["id"].as_u64().map(|i| i as u32)).collect();
        let path = restore::order_path(&state_dir());
        restore::save_titles(&path, &self.titles, Some(&live));
        let entries = restore::menu_entries(&list, &restore::load_titles(&path), now_ms());
        trace(&format!("restore menu: {:?}", entries.iter().map(|e| format!("{}:{}", e.id, e.label)).collect::<Vec<_>>()));
        self.restore_menu = Some(RestoreMenu { sel: entries.len().saturating_sub(1), entries, armed: None });
        cx.notify();
    }

    /// Ctrl+Shift+Z: the newest detached session back at once, as the
    /// app's restoreLast; the list stays on ↺.
    fn restore_last(&mut self, cx: &mut Context<Self>) {
        let list = control(Request::List).ok().and_then(|l| l["sessions"].as_array().cloned()).unwrap_or_default();
        let entries = restore::menu_entries(&list, &HashMap::new(), now_ms());
        match entries.last() {
            Some(e) => {
                trace(&format!("restore: last is {}", e.id));
                self.restore_pick(e.id, cx);
            }
            None => trace("restore: nothing detached"),
        }
    }

    fn restore_pick(&mut self, id: u32, cx: &mut Context<Self>) {
        self.restore_menu = None;
        // Brought back from the menu, a parked session is no longer parked.
        if let Some(i) = self.parked.iter().position(|p| layout::leaves(&p.tree).contains(&id)) {
            self.unpark(i, cx);
            return;
        }
        let ended = self.sessions.iter().any(|v| v["id"].as_u64() == Some(id as u64) && v["alive"].as_bool() == Some(false));
        if ended || control(Request::List).ok().is_some_and(|l| l["sessions"].as_array().into_iter().flatten().any(|v| v["id"].as_u64() == Some(id as u64) && v["alive"].as_bool() == Some(false))) {
            self.preview_tab(id, cx);
            self.refocus = true;
            cx.notify();
            return;
        }
        match self.open_tab(layout::leaf(id), cx) {
            Ok(()) => {
                trace(&format!("restore: opened {id}"));
                self.activate(self.tabs.len() - 1, cx);
            }
            Err(e) => trace(&format!("restore: {id} failed: {e}")),
        }
        self.refocus = true;
        cx.notify();
    }

    /// Delete twice on a row: ended now, as the app's two-step kill, which
    /// sends the second kill too and skips the grace window.
    fn restore_kill(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.restore_menu.as_mut() else { return };
        let Some(id) = m.entries.get(m.sel).map(|e| e.id) else { return };
        if m.armed != Some(id) {
            m.armed = Some(id);
            cx.notify();
            return;
        }
        let _ = control(Request::Kill { id });
        let _ = control(Request::Kill { id });
        restore::set_parked(&restore::order_path(&state_dir()), &[id], false);
        self.parked.retain(|p| !layout::leaves(&p.tree).contains(&id));
        trace(&format!("restore: killed {id}"));
        m.entries.retain(|e| e.id != id);
        m.sel = m.sel.min(m.entries.len().saturating_sub(1));
        m.armed = None;
        cx.notify();
    }

    /// A pane's session ended: its split collapses; the tab goes with its
    /// last pane, and the window with its last tab.
    fn pane_gone(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.daemon_restarting {
            // Its shell ended with the old daemon; the window that follows
            // restores it.
            trace(&format!("panes: {id} ended with the daemon; kept for the restart"));
            return;
        }
        self.panes.remove(&id);
        let Some(i) = self.tab_of(id) else { return };
        let t = &mut self.tabs[i];
        if let Some(full) = t.zoomed.take() {
            t.layout = full;
        }
        match layout::drop_leaf(&t.layout, id) {
            Some(rest) => {
                t.layout = rest;
                if t.focused == id {
                    t.focused = layout::leaves(&t.layout)[0];
                }
                trace(&format!("panes: {id} gone, tab {} now {:?}", t.id, layout::leaves(&t.layout)));
                self.save_state();
                self.refocus = true;
                cx.notify();
            }
            None => self.drop_tab(i, cx),
        }
    }

    fn drop_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        let gone = self.tabs.remove(i);
        let by_hand = layout::leaves(&gone.layout).iter().any(|l| self.user_closed.remove(l));
        self.save_state();
        if self.tabs.is_empty() && by_hand && !self.closing_for_real {
            // successor_if_last opens one before the kill; this is for a
            // close it could not see coming (the window's last panes going
            // together from more than one tab).
            trace("tabs: none left after a close, a new one opens");
            self.new_tab(cx);
            if !self.tabs.is_empty() {
                return;
            }
        }
        if self.tabs.is_empty() {
            // The window goes with its last tab. The app goes with its last
            // window, which on_window_closed sees to.
            self.closing = true;
            cx.notify();
            return;
        }
        if self.active >= self.tabs.len() || self.active > i {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.refocus = true;
        cx.notify();
    }

    /// A dragged tab dropped on the strip: next to the tab it was over, or
    /// at the end. The tab in front stays in front, wherever it went.
    fn move_tab(&mut self, from: usize, cx: &mut Context<Self>) {
        let spot = self.drop_spot.take().unwrap_or(tabs::Spot { target: None, before: false });
        let active = self.tabs.get(self.active).map(|t| t.id);
        // Its group after the move, as the app's: beside a member is in
        // that group, except just after the last one; anywhere else, out.
        let dragged = self.tabs.get(from).map(|t| t.id);
        let beside = spot.target.and_then(|i| self.tabs.get(i)).map(|t| t.id).filter(|r| Some(*r) != dragged);
        let join = match beside {
            Some(r) => self.groups.assign.get(&r).cloned().filter(|gid| {
                let last = self.tabs.iter().rev().find(|t| self.groups.assign.get(&t.id) == Some(gid)).map(|t| t.id);
                spot.before || last != Some(r)
            }),
            None => None,
        };
        let regroup = dragged.filter(|d| (beside.is_some() || spot.target.is_none()) && self.groups.assign.get(d) != join.as_ref());
        tabs::reorder(&mut self.tabs, from, spot);
        self.active = self.tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0);
        self.save_state();
        trace(&format!("tabs: moved {from} to {spot:?}, now {:?}", self.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
        if let Some(d) = regroup {
            self.edit_groups(&format!("{d} moved {}", if join.is_some() { "into a group" } else { "out of its group" }), cx, |g| match &join {
                Some(gid) => g.assign(d, gid),
                None => g.remove(d),
            });
        }
        cx.notify();
    }

    fn activate(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.tabs.len() {
            if self.settings.is_some() {
                self.close_settings(cx);
            }
            if self.history.is_some() {
                self.close_history(cx);
            }
            if self.task.is_some() {
                self.close_task(cx);
            }
            if self.active != i {
                trace(&format!("tabs: active {i} ({})", self.tabs[i].id));
            }
            self.active = i;
            self.refocus = true;
            cx.notify();
        }
    }

    fn new_tab(&mut self, cx: &mut Context<Self>) {
        self.new_tab_with(None, cx)
    }

    /// A tab from a template, as the app's createTab with its shell,
    /// folder, title and command: the command is run once the shell is up.
    fn new_from_template(&mut self, i: usize, cx: &mut Context<Self>) {
        let config = mux::read_config();
        let Some(t) = config["templates"].get(i).cloned() else { return };
        let some = |k: &str| t[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        trace(&format!("new tab: template {:?}", t["name"].as_str().unwrap_or_default()));
        let made = control(Request::Create { cols: COLS, rows: ROWS, shell: some("shell").or_else(|| default_shell(&config)), cwd: some("cwd").or_else(|| default_cwd(&config)), command: some("command"), headless: false });
        let Some(id) = made.ok().and_then(|m| m["id"].as_u64()).map(|i| i as u32) else {
            trace("new tab failed: the daemon made no session");
            return;
        };
        if let Some(title) = some("title") {
            restore::set_name(&restore::order_path(&state_dir()), id, &title);
            name_to_daemon(id, &title);
            self.names.insert(id, title);
        }
        match self.open_tab(layout::leaf(id), cx) {
            Ok(()) => self.activate(self.tabs.len() - 1, cx),
            Err(e) => trace(&format!("new tab failed: {e}")),
        }
    }

    fn new_tab_with(&mut self, shell: Option<String>, cx: &mut Context<Self>) {
        trace(&format!("new tab: {}", shell.as_deref().unwrap_or("default shell")));
        match create_session_with(None, shell).and_then(|id| self.open_tab(layout::leaf(id), cx)) {
            Ok(()) => self.activate(self.tabs.len() - 1, cx),
            Err(e) => trace(&format!("new tab failed: {e}")),
        }
    }

    /// Split the focused pane: the new one beside it (Row) or below (Col),
    /// started in its folder, as the app's splitPane.
    fn split(&mut self, dir: layout::Dir, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.zoomed.is_some() {
            return;
        }
        let from = t.focused;
        let cwd = self.panes.get(&from).map(|p| p.view.read(cx).cwd().to_string()).filter(|c| !c.is_empty());
        // The new pane runs the shell its neighbour does, as the app's.
        let shell = self.panes.get(&from).and_then(|p| p.info.as_ref()).map(|i| i.shell.clone()).filter(|s| !s.is_empty());
        let made = create_session_with(cwd, shell).and_then(|id| self.attach_pane(id, cx).map(|_| id));
        match made {
            Ok(id) => {
                let t = &mut self.tabs[self.active];
                t.layout = layout::split_leaf(&t.layout, from, id, dir, false);
                t.focused = id;
                trace(&format!("panes: split {from} {dir:?}, tab {} now {}", t.id, serde_json::to_string(&t.layout).unwrap_or_default()));
                self.save_state();
                self.refocus = true;
                cx.notify();
            }
            Err(e) => trace(&format!("split failed: {e}")),
        }
    }

    fn focus_towards(&mut self, towards: layout::Towards, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        if let Some(id) = layout::neighbour(&t.layout, t.focused, towards) {
            t.focused = id;
            trace(&format!("panes: focused {id}"));
            self.refocus = true;
            cx.notify();
        }
    }

    /// Blow the focused pane up to fill the tab, and back.
    fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        match t.zoomed.take() {
            Some(full) => t.layout = full,
            None if layout::leaves(&t.layout).len() > 1 => {
                t.zoomed = Some(std::mem::replace(&mut t.layout, layout::leaf(t.focused)));
            }
            None => return,
        }
        trace(&format!("panes: zoomed {}", t.zoomed.is_some()));
        self.refocus = true;
        cx.notify();
    }

    /// The active tab's panes, numbered as the Alt overlay shows them.
    fn numbered(&self) -> Vec<u32> {
        self.tabs.get(self.active).map(|t| layout::in_reading_order(&t.layout)).unwrap_or_default()
    }

    fn focus_pane(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.focused = id;
            trace(&format!("panes: focused {id}"));
            self.refocus = true;
            cx.notify();
        }
    }

    /// A pane dropped on another: the edges put it on that side, the middle
    /// swaps them, as the app's movePaneWithin.
    fn move_pane(&mut self, src: u32, target: u32, side: layout::Side, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        if src == target {
            return;
        }
        if let Some(full) = t.zoomed.take() {
            t.layout = full;
        }
        if let Some(moved) = layout::move_within(&t.layout, src, target, side) {
            t.layout = moved;
            t.focused = src;
            trace(&format!("panes: dropped {src} {side:?} of {target}, tab {} now {}", t.id, serde_json::to_string(&t.layout).unwrap_or_default()));
            self.save_state();
            self.refocus = !self.arranging;
            cx.notify();
        }
    }

    /// A tab dropped on another's middle: folded into it as a split, its
    /// whole tree beside the focused pane, cut along that pane's longer
    /// side, as the app's mergeTabInto.
    fn merge_tab(&mut self, from: usize, into: usize, cx: &mut Context<Self>) {
        if from == into || from >= self.tabs.len() || into >= self.tabs.len() {
            return;
        }
        for t in self.tabs.iter_mut() {
            if let Some(full) = t.zoomed.take() {
                t.layout = full;
            }
        }
        let src = self.tabs[from].layout.clone();
        let dst = &self.tabs[into];
        let anchor = dst.focused;
        let area = layout::Rect { left: 0.0, top: 0.0, width: f32::from(self.viewport.width), height: f32::from(self.viewport.height) };
        let r = layout::rects(&dst.layout, area).into_iter().find(|(id, _)| *id == anchor).map(|(_, r)| r).unwrap_or(area);
        let dir = if r.width >= r.height { layout::Dir::Row } else { layout::Dir::Col };
        let merged = layout::replace_leaf(&dst.layout, anchor, &layout::split(dir, layout::leaf(anchor), src.clone(), 0.5));
        let (src_id, dst_id) = (self.tabs[from].id, dst.id);
        self.tabs[into].layout = merged;
        self.tabs[into].focused = layout::leaves(&src)[0];
        self.tabs.remove(from);
        self.active = self.tabs.iter().position(|t| t.id == dst_id).unwrap_or(0);
        trace(&format!("tabs: merged {src_id} into {dst_id}, now {}", serde_json::to_string(&self.tabs[self.active].layout).unwrap_or_default()));
        self.save_state();
        self.refocus = true;
        cx.notify();
    }

    /// A tab let go on the strip: folded into the tab under its middle, or
    /// moved.
    /// Ctrl+wheel over the tab strip, a tab or the row between them: every
    /// tab 12 px wider (up) or narrower (down), within 110 to 400 - the
    /// "Tab width" setting itself, as the app's.
    fn wheel_tab_width(&mut self, e: &gpui::ScrollEvent, cx: &mut Context<Self>) {
        if !e.modifiers.control {
            return;
        }
        let dy = f32::from(e.delta.pixel_delta(px(16.0)).y);
        if dy == 0.0 {
            return;
        }
        let next = (self.tab_w + if dy > 0.0 { 12.0 } else { -12.0 }).clamp(110.0, 400.0);
        if next != self.tab_w {
            self.tab_w = next;
            let mut config = mux::read_config();
            config["tab_width"] = serde_json::json!(next as u32);
            let _ = mux::write_config(&config);
            trace(&format!("tabs: width {next:.0}"));
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn tab_dropped(&mut self, from: usize, cx: &mut Context<Self>) {
        if let Some(into) = self.merge_into.take() {
            self.drop_spot = None;
            return self.merge_tab(from, into, cx);
        }
        self.move_tab(from, cx);
    }

    /// "When my shells end": the daemon stands down once its last shell
    /// does, losing nothing.
    fn daemon_when_idle(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.daemon_notice.as_mut() else { return };
        n.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async { control(Request::Shutdown { when_idle: true }) }).await;
            let _ = this.update(cx, |ws, cx| {
                let Some(n) = ws.daemon_notice.as_mut() else { return };
                match r.ok().filter(|v| v["ok"].as_bool() == Some(true)) {
                    Some(v) => {
                        let live = v["live"].as_u64().unwrap_or(0) as usize;
                        n.text = daemon::handing_over(live);
                        n.offer_idle = false;
                        trace(&format!("daemon: handing over, {live} live"));
                    }
                    None => {
                        n.text = daemon::TOO_OLD_TO_RETIRE.to_string();
                        n.offer_idle = false;
                        n.busy = false;
                        trace("daemon: too old to hand over");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Restart it": the shells end, a new daemon starts, and the window
    /// starts again against it, as the app's reload.
    fn daemon_restart(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.daemon_notice.as_mut() else { return };
        n.busy = true;
        n.text = "Restarting the background service…".to_string();
        trace("daemon: restarting");
        self.daemon_restarting = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().spawn(async { restart_daemon() }).await;
            let again = std::env::current_exe().ok().and_then(|exe| std::process::Command::new(exe).args(std::env::args().skip(1)).spawn().ok());
            trace(&format!("daemon: restarted; the window again as {}", again.as_ref().map(|c| c.id()).unwrap_or(0)));
            let _ = this.update(cx, |ws, _cx| ws.closing_for_real = true);
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// The bar, as the app's .daemon-notice, above the terminals.
    fn daemon_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let n = self.daemon_notice.as_ref()?;
        let ui = self.ui();
        let busy = n.busy;
        Some(
            div()
                .id("daemon-notice")
                .role(Role::Alert)
                .aria_label(SharedString::from(n.text.clone()))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(6.0))
                .bg(rgb(ui.panel))
                .border_b_1()
                .border_color(rgb(ui.border2))
                .text_size(px(12.0))
                .text_color(rgb(ui.text))
                .child(div().flex_1().min_w_0().child(n.text.clone()))
                .when(n.offer_idle, |d| {
                    d.child(
                        self.set_control("daemon-idle", "When my shells end", false)
                            .tooltip(|_w, cx| tip(cx, "Keeps everything running. The old service stops on its own once the last shell is gone, and the new one takes over then."))
                            .when(!busy, |d| d.on_click(cx.listener(|ws, _e, _w, cx| ws.daemon_when_idle(cx)))),
                    )
                })
                .child(self.set_control("daemon-restart", "Restart it", false).when(!busy, |d| d.on_click(cx.listener(|ws, _e, _w, cx| ws.daemon_restart(cx)))))
                .child(self.set_control("daemon-later", "Not now", false).when(!busy, |d| {
                    d.on_click(cx.listener(|ws, _e, _w, cx| {
                        ws.daemon_notice = None;
                        trace("daemon: notice put away");
                        cx.notify();
                    }))
                }))
                .into_any_element(),
        )
    }

    /// Ctrl+Shift+Alt+arrow: the focused pane trades places with the one
    /// that way, and stays focused, as the app's movePaneDir.
    fn move_towards(&mut self, towards: layout::Towards, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(other) = layout::neighbour(&t.layout, t.focused, towards) else { return };
        if let Some(moved) = layout::move_within(&t.layout, t.focused, other, layout::Side::Swap) {
            t.layout = moved;
            trace(&format!("panes: moved {} {towards:?}, tab {} now {}", t.focused, t.id, serde_json::to_string(&t.layout).unwrap_or_default()));
            self.save_state();
            self.refocus = true;
            cx.notify();
        }
    }

    fn apply_preset(&mut self, kind: layout::Preset, cx: &mut Context<Self>) {
        let ids = self.numbered();
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        if let Some(tree) = layout::preset(kind, &ids) {
            t.zoomed = None;
            t.layout = tree;
            trace(&format!("panes: arranged {kind:?}, tab {} now {}", t.id, serde_json::to_string(&t.layout).unwrap_or_default()));
            self.save_state();
            cx.notify();
        }
    }

    fn menu_choose(&mut self, i: usize, cx: &mut Context<Self>) {
        if matches!(self.menu.as_ref().and_then(|m| m.items.get(i)), Some((_, MenuAction::Sep))) {
            return;
        }
        if let Some(m) = self.menu.as_mut() {
            let confirm = m.items.get(i).is_some_and(|(_, a)| menu_confirms(a));
            let armed = m.armed.is_some_and(|(at, when)| at == i && when.elapsed() < MENU_ARM);
            if confirm && !armed {
                m.armed = Some((i, Instant::now()));
                trace(&format!("menu: armed {}", m.items[i].0));
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(MENU_ARM).await;
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(m) = ws.menu.as_mut() {
                            if m.armed.is_some_and(|(_, when)| when.elapsed() >= MENU_ARM) {
                                m.armed = None;
                                cx.notify();
                            }
                        }
                    });
                })
                .detach();
                cx.notify();
                return;
            }
        }
        let Some(m) = self.menu.take() else { return };
        let Some((label, action)) = m.items.get(i).cloned() else { return };
        trace(&format!("menu: chose {label}"));
        let view = self.panes.get(&m.pane).map(|p| p.view.clone());
        match action {
            MenuAction::Copy(text) => {
                paste::push(&text);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
            MenuAction::PasteText(text) => {
                if let Some(v) = view {
                    v.update(cx, |v, cx| v.paste_text(text, cx));
                }
            }
            MenuAction::ClipHistory => {
                trace(&format!("clip: history, {} entries", paste::ring().len()));
                self.clip_view = Some(m.pane);
            }
            MenuAction::Paste => {
                if let Some(v) = view {
                    v.update(cx, |v, cx| v.paste_clipboard(cx));
                }
            }
            MenuAction::SelectAll => {
                if let Some(v) = view {
                    v.update(cx, |v, cx| v.select_all(cx));
                }
            }
            MenuAction::OpenFolder(path) => {
                if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
                    trace(&format!("folder: open {path} (not, GTPROTO_NO_OPEN)"));
                } else {
                    let _ = std::process::Command::new("explorer.exe").arg(&path).spawn();
                }
            }
            MenuAction::Arrange => {
                self.arranging = true;
                trace("overlay: arrange");
            }
            MenuAction::Zoom => self.toggle_zoom(cx),
            MenuAction::OwnTab => self.promote(m.pane, cx),
            MenuAction::ClosePane => self.shut_pane(m.pane, cx),
            MenuAction::Rename(id) => self.start_rename(id, cx),
            MenuAction::MoveTo(id, n) => self.move_tab_to(id, n, cx),
            MenuAction::SuggestTitles(id) => self.suggest_titles(id, m.at, cx),
            MenuAction::PickTitle(id, title) => self.pick_title(id, &title, cx),
            MenuAction::AskAi(id) => self.ask_ai(id, m.at, false, cx),
            MenuAction::Unsplit(id) => {
                let others: Vec<u32> = self.tabs.iter().find(|t| t.id == id).map(|t| layout::leaves(&t.layout).into_iter().filter(|l| *l != id).collect()).unwrap_or_default();
                for o in others {
                    self.promote(o, cx);
                }
            }
            MenuAction::Park(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.active = i;
                    self.park_active(cx);
                }
            }
            // Closing a tab is the daemon's soft kill of each of its panes:
            // restorable through its grace window.
            MenuAction::CloseTab(id) => self.close_tab(id, cx),
            MenuAction::KillTab(id) => self.kill_tab(id, cx),
            MenuAction::SideRename(id) => self.start_side_rename(id, cx),
            MenuAction::SideRestore(id, state) => self.sidebar_pick(id, state, cx),
            MenuAction::KillSession(id) => self.kill_session(id, cx),
            MenuAction::Duplicate(id) => self.duplicate_tab(id, cx),
            MenuAction::Elevate(id) => self.reopen_elevated(id, cx),
            MenuAction::NewElevated => {
                trace("elevate: a new window");
                match summon::open_elevated(None, None) {
                    Ok(()) => trace("elevate: asked"),
                    Err(e) => trace(&format!("elevate: {e}")),
                }
            }
            MenuAction::NewTemplate(i) => self.new_from_template(i, cx),
            MenuAction::NewTab(shell) => self.new_tab_with(shell, cx),
            MenuAction::NewTask(from) => self.open_new_task(from, cx),
            MenuAction::ReviewTask(id) => self.open_review(id, cx),
            MenuAction::SplitRow => self.split(layout::Dir::Row, cx),
            MenuAction::SplitCol => self.split(layout::Dir::Col, cx),
            MenuAction::SetBadge(id) => {
                trace(&format!("badges: picker for {id}"));
                self.badge_pick = Some((id, field::Field::new("")));
                self.blink_reset();
            }
            MenuAction::ClearBadge(id) => self.clear_badges(id, cx),
            MenuAction::GroupAdd(id, gid, _) => self.edit_groups(&format!("{id} into {gid}"), cx, |g| g.assign(id, &gid)),
            MenuAction::GroupNew(id) => self.edit_groups(&format!("a new group with {id}"), cx, |g| {
                let gid = g.create();
                g.assign(id, &gid);
            }),
            MenuAction::GroupLeave(id) => self.edit_groups(&format!("{id} out of its group"), cx, |g| g.remove(id)),
            MenuAction::GroupRename(gid) => {
                let now = self.groups.by_id(&gid).map(|g| g.name.clone()).unwrap_or_default();
                trace(&format!("groups: renaming {gid} {now:?}"));
                self.group_renaming = Some((gid, field::Field::selected(now)));
                self.blink_reset();
            }
            MenuAction::GroupColor(gid, _) => self.edit_groups(&format!("{gid} a new colour"), cx, |g| g.cycle_color(&gid)),
            MenuAction::Ungroup(gid) => self.edit_groups(&format!("{gid} ungrouped"), cx, |g| g.ungroup(&gid)),
            MenuAction::ShowTab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.activate(i, cx);
                }
            }
            MenuAction::Sep => {}
        }
        self.refocus = true;
        cx.notify();
    }

    /// Take a pane out of its split into a tab of its own, as the app's
    /// promotePane.
    fn promote(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(i) = self.tab_of(id) else { return };
        let t = &mut self.tabs[i];
        if let Some(full) = t.zoomed.take() {
            t.layout = full;
        }
        let Some(rest) = layout::drop_leaf(&t.layout, id) else { return };
        t.layout = rest;
        let first = layout::leaves(&t.layout)[0];
        if t.focused == id {
            t.focused = first;
        }
        // The tab keeps its identity unless the pane leaving carried it.
        if t.id == id {
            t.id = first;
        }
        self.tabs.insert(i + 1, Tab { id, layout: layout::leaf(id), focused: id, zoomed: None });
        trace(&format!("panes: {id} to its own tab"));
        self.save_state();
        self.activate(i + 1, cx);
    }

    /// A press let go over a pane: the Shift hint, if it earned one, at most
    /// twice ever and never once Shift has been seen to work (hints.rs).
    fn drag_ended(&mut self, g: hints::Gesture, cx: &mut Context<Self>) {
        trace(&format!("drag: {g:?}"));
        let mut config = mux::read_config();
        if hints::shift_hint_learned(g) {
            if config["shift_select_learned"] != true {
                config["shift_select_learned"] = true.into();
                let _ = mux::write_config(&config);
                trace("hint: shift learned");
            }
            return;
        }
        let memory = hints::Memory { shown: config["shift_hint_shown"].as_u64().unwrap_or(0), learned: config["shift_select_learned"] == true };
        if !hints::should_offer_shift_hint(g, memory) {
            return;
        }
        config["shift_hint_shown"] = (memory.shown + 1).into();
        let _ = mux::write_config(&config);
        trace(&format!("hint: shift, shown {}", memory.shown + 1));
        let Some(pane) = self.tabs.get(self.active).map(|t| t.focused) else { return };
        self.show_hint(pane, hints::SHIFT_HINT_TEXT.into(), cx);
    }

    /// A note over a pane, gone after seven seconds or on a click.
    fn show_hint(&mut self, pane: u32, text: String, cx: &mut Context<Self>) {
        self.hint_count += 1;
        let n = self.hint_count;
        trace(&format!("hint: {text}"));
        self.pane_hint = Some((pane, text.into(), n));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(7)).await;
            let _ = this.update(cx, |ws, cx| {
                if ws.pane_hint.as_ref().is_some_and(|h| h.2 == n) {
                    ws.pane_hint = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Once per run of the program, for its first window: the themes offer
    /// to a brand new install, and the shortcuts bubble to anyone who has
    /// not had it. Both flags are set either way, as the app sets them, so
    /// neither can surface later; the app and this share them.
    fn first_run(&mut self, cx: &mut Context<Self>) {
        static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if DONE.swap(true, std::sync::atomic::Ordering::SeqCst) || std::env::var_os("GTPROTO_NO_FIRSTRUN").is_some() {
            return;
        }
        let mut config = mux::read_config();
        let fresh = config.as_object().is_none_or(|o| o.is_empty());
        let themes = hints::should_suggest_themes(config["themes_hint_shown"] == true, fresh);
        let shortcuts = config["shortcuts_hint_shown"] != true;
        if !config.is_object() {
            config = serde_json::json!({});
        }
        if config["themes_hint_shown"] != true || shortcuts {
            config["themes_hint_shown"] = true.into();
            config["shortcuts_hint_shown"] = true.into();
            let _ = mux::write_config(&config);
        }
        trace(&format!("firstrun: fresh {fresh}, themes {themes}, shortcuts {shortcuts}"));
        self.themes_offer = themes;
        self.shortcuts_bubble = shortcuts;
        if shortcuts {
            // Long enough to read and act on, gone on its own if ignored.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(14)).await;
                let _ = this.update(cx, |ws, cx| {
                    ws.shortcuts_bubble = false;
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn answer_themes(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.themes_offer = false;
        trace(&format!("firstrun: themes {}", if show { "shown" } else { "not now" }));
        if show {
            // Straight to the picker: "it is in settings somewhere" is how a
            // suggestion becomes a chore.
            self.open_settings(window, cx);
            if let Some(p) = self.settings.as_mut() {
                p.choosing = Some("theme");
            }
        } else {
            self.refocus = true;
        }
        cx.notify();
    }

    fn themes_panel(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let button = |id: &'static str, label: &'static str, go: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px(px(12.0))
                .py(px(5.0))
                .rounded_md()
                .border_1()
                .border_color(alpha(fg, 0.3))
                .when(go, |d| d.bg(alpha(self.theme.accent, 0.35)))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |ws, _e, window, cx| ws.answer_themes(go, window, cx)))
        };
        div()
            .id("firstrun-veil")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .child(
                div()
                    .id("firstrun-themes")
                    .role(Role::Dialog)
                    .aria_label(hints::THEMES_TITLE)
                    .w(px(440.0))
                    .p(px(18.0))
                    .rounded_lg()
                    .bg(alpha(self.theme.bg, 1.0))
                    .border_1()
                    .border_color(alpha(fg, 0.25))
                    .text_color(alpha(fg, 0.95))
                    .text_size(px(13.0))
                    .child(div().text_size(px(15.0)).mb(px(8.0)).child(hints::THEMES_TITLE))
                    .child(div().text_color(alpha(fg, 0.75)).child(hints::THEMES_NOTE))
                    .child(div().mt(px(14.0)).flex().flex_row().justify_end().gap(px(8.0)).child(button("themes-later", "Not now", false)).child(button("themes-go", "Show me the themes", true))),
            )
            .into_any_element()
    }

    /// What the close dialog chose: nothing (Cancel, Esc, a click
    /// outside), or a mode, kept as the default when the box was ticked.
    fn answer_close(&mut self, choice: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.close_ask.take() else { return };
        let Some(mode) = choice else {
            trace("close: cancelled");
            self.refocus = true;
            cx.notify();
            return;
        };
        if ask.remember {
            let mut config = mux::read_config();
            if !config.is_object() {
                config = serde_json::json!({});
            }
            config["close_action"] = mode.into();
            let _ = mux::write_config(&config);
            trace(&format!("close: {mode} from now on"));
        }
        self.closing_for_real = true;
        self.apply_close(mode, cx);
        window.remove_window();
    }

    /// The app's applyClose: "remember" leaves the open folders to reopen
    /// as fresh shells; "remember" and "close" end this window's shells;
    /// "keep" leaves them running, detached, to be taken up next launch.
    fn apply_close(&mut self, mode: &str, cx: &mut Context<Self>) {
        let panes: Vec<u32> = self.tabs.iter().flat_map(|t| layout::leaves(&t.layout)).collect();
        let mut config = mux::read_config();
        if !config.is_object() {
            config = serde_json::json!({});
        }
        if mode == "remember" {
            let list: Vec<Value> = panes
                .iter()
                .filter_map(|id| self.panes.get(id).map(|p| (id, p)))
                .map(|(id, p)| {
                    let info = p.info.clone().unwrap_or_default();
                    let cwd = Some(p.view.read(cx).cwd().to_string()).filter(|c| !c.is_empty()).or(Some(info.cwd).filter(|c| !c.is_empty()));
                    let title = self.tabs.iter().find(|t| t.id == *id).map(|t| self.title_of(t).to_string()).unwrap_or_else(|| p.title.to_string());
                    serde_json::json!({ "cwd": cwd, "shell": Some(info.shell).filter(|s| !s.is_empty()), "title": title })
                })
                .collect();
            config["workspace_restore"] = Value::Array(list);
            let _ = mux::write_config(&config);
        } else if config.get("workspace_restore").is_some() {
            if let Some(o) = config.as_object_mut() {
                o.remove("workspace_restore");
            }
            let _ = mux::write_config(&config);
        }
        if mode == "remember" || mode == "close" {
            // A preview started nothing: closing the window leaves it ended.
            for id in panes.iter().filter(|id| !self.previews.contains_key(id)) {
                self.user_closed.insert(*id);
                let _ = control(Request::Kill { id: *id });
            }
        }
        trace(&format!("close: {mode}, {} terminals", panes.len()));
    }

    /// The app's restore progress: "Restoring 2 of 5 — name", a bar, and
    /// the spinner turning.
    fn boot_progress(&self) -> gpui::AnyElement {
        use gpui::{Animation, AnimationExt as _, Transformation};
        let ui = self.ui();
        let Some(b) = self.boot.as_ref() else { return div().into_any_element() };
        let done = b.ready.len();
        let next = self.tabs.iter().flat_map(|t| layout::leaves(&t.layout)).find(|id| !b.ready.contains(id));
        let label = next.and_then(|id| self.panes.get(&id)).map(|p| p.title.to_string()).unwrap_or_default();
        let text = if b.total > 1 { format!("Restoring {} of {} — {label}", (done + 1).min(b.total), b.total) } else { format!("Restoring {label}") };
        let frac = done as f32 / b.total.max(1) as f32;
        div()
            .id("restore-progress")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .child(
                div()
                    .id("restore-prog-box")
                    .role(Role::ProgressIndicator)
                    .aria_label(SharedString::from(text.clone()))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.0))
                    .px(px(34.0))
                    .py(px(26.0))
                    .rounded(px(10.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .font_family("Segoe UI")
                    .child(
                        div()
                            .relative()
                            .size(px(30.0))
                            .child(gpui::svg().path(chrome::Icon::Ring.path()).absolute().size(px(30.0)).text_color(alpha(ui.muted, 0.35)))
                            .child(
                                gpui::svg()
                                    .path(chrome::Icon::Arc.path())
                                    .absolute()
                                    .size(px(30.0))
                                    .text_color(rgb(ui.accent))
                                    .with_animation("restore-spin", Animation::new(std::time::Duration::from_millis(800)).repeat(), |s, d| s.with_transformation(Transformation::rotate(gpui::percentage(d)))),
                            ),
                    )
                    .child(div().max_w(px(380.0)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.0)).text_color(rgb(ui.text)).child(text))
                    .child(div().w(px(300.0)).h(px(4.0)).rounded(px(2.0)).bg(alpha(ui.muted, 0.3)).overflow_hidden().child(div().h_full().w(px(300.0 * frac)).bg(rgb(ui.accent)))),
            )
            .into_any_element()
    }

    /// The app's close dialog: what becomes of the running terminals.
    fn close_dialog(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let Some(ask) = self.close_ask.as_ref() else { return div().into_any_element() };
        let title = if ask.count == 1 { "1 terminal is still running.".to_string() } else { format!("{} terminals are still running.", ask.count) };
        let remember = ask.remember;
        div()
            .id("close-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, window, cx| ws.answer_close(None, window, cx)))
            .child(
                div()
                    .id("close-panel")
                    .role(Role::Dialog)
                    .aria_label(SharedString::from(title.clone()))
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .w(px(560.0))
                    .max_w(gpui::relative(0.9))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pt(px(22.0))
                    .px(px(22.0))
                    .pb(px(18.0))
                    .rounded(px(11.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .font_family("Segoe UI")
                    .text_color(rgb(ui.text))
                    .child(div().text_size(px(16.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .child(div().flex().flex_col().gap(px(9.0)).children(CLOSE_CHOICES.iter().map(|(mode, label, desc)| {
                        let mode: &'static str = mode;
                        let default = mode == ask.def;
                        div()
                            .id(SharedString::from(format!("close-{mode}")))
                            .role(Role::Button)
                            .aria_label(SharedString::from(if default { format!("{label} (default)") } else { label.to_string() }))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .px(px(14.0))
                            .py(px(11.0))
                            .rounded(px(9.0))
                            .bg(rgb(self.theme.bg))
                            .border_1()
                            .border_color(rgb(if default { ui.accent } else { ui.border }))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(ui.panel2)).border_color(rgb(if default { ui.accent } else { ui.border2 })))
                            .child(div().text_size(px(13.5)).font_weight(gpui::FontWeight::SEMIBOLD).child(*label))
                            .child(div().text_size(px(12.0)).text_color(rgb(ui.muted)).child(*desc))
                            .on_click(cx.listener(move |ws, _e, window, cx| ws.answer_close(Some(mode), window, cx)))
                    })))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(14.0))
                            .child(
                                div()
                                    // Not "close-remember": that is the "Close but
                                    // remember" choice's id, and two elements of
                                    // one id share gpui's element state, so the
                                    // box's press went to the choice and no click
                                    // ever came.
                                    .id("close-from-now-on")
                                    .role(Role::CheckBox)
                                    .aria_label("Do this from now on")
                                    .aria_toggled(if remember { gpui::Toggled::True } else { gpui::Toggled::False })
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(12.0))
                                    .text_color(rgb(ui.muted))
                                    .cursor_pointer()
                                    .child(
                                        div()
                                            .size(px(13.0))
                                            .rounded(px(3.0))
                                            .border_1()
                                            .border_color(rgb(if remember { ui.accent } else { ui.border2 }))
                                            .when(remember, |d| d.bg(rgb(ui.accent)).flex().items_center().justify_center().text_size(px(10.0)).text_color(rgb(0xffffff)).child("✓")),
                                    )
                                    .child("Do this from now on — change it any time in Settings → Window.")
                                    .on_click(cx.listener(|ws, _e, _w, cx| {
                                        if let Some(a) = ws.close_ask.as_mut() {
                                            a.remember = !a.remember;
                                            trace(&format!("close: from now on {}", a.remember));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(self.set_control("close-cancel", "Cancel", false).on_click(cx.listener(|ws, _e, window, cx| ws.answer_close(None, window, cx)))),
                    ),
            )
            .into_any_element()
    }

    fn answer_paste(&mut self, go: bool, cx: &mut Context<Self>) {
        let Some((pane, text)) = self.paste_ask.take() else { return };
        trace(if go { "paste: confirmed" } else { "paste: cancelled" });
        if go {
            if let Some(v) = self.panes.get(&pane).map(|p| p.view.clone()) {
                v.update(cx, |v, cx| v.deliver_paste(&text, cx));
            }
        }
        self.refocus = true;
        cx.notify();
    }

    /// A button as the app's .set-control.
    fn add_badge(&mut self, id: u32, v: &str) {
        let list = self.badges.entry(id).or_default();
        if badges::add(list, v) {
            trace(&format!("badges: {id} now {}", list.join(" ")));
            badges::save(&badges_path(), &self.badges);
        }
        if self.badges.get(&id).is_some_and(|l| l.is_empty()) {
            self.badges.remove(&id);
        }
    }

    fn remove_badge(&mut self, id: u32, v: &str) {
        if let Some(list) = self.badges.get_mut(&id) {
            list.retain(|b| b != v);
            trace(&format!("badges: {id} now {}", list.join(" ")));
            if list.is_empty() {
                self.badges.remove(&id);
            }
            badges::save(&badges_path(), &self.badges);
        }
    }

    fn clear_badges(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.badges.remove(&id).is_some() {
            trace(&format!("badges: {id} back to the shell's"));
            badges::save(&badges_path(), &self.badges);
            cx.notify();
        }
    }

    /// The app's badge picker: the badges set, each with its ×; a search
    /// that is also where your own text is typed; the choices; then "Add
    /// text", "Clear all" and Done.
    fn badge_picker(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let Some((id, f)) = self.badge_pick.as_ref() else { return div().into_any_element() };
        let id = *id;
        let list = self.badges.get(&id).cloned().unwrap_or_default();
        let full = list.len() >= badges::MAX;
        let q = f.text().trim().to_string();
        let caret = self.blink_on();
        let opt = |key: SharedString, label: SharedString| {
            div()
                .id(key)
                .role(Role::Button)
                .aria_label(label.clone())
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb(ui.border2))
                .bg(rgb(ui.panel2))
                .text_size(px(12.0))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(ui.accent)))
                .child(label)
        };
        let current = if list.is_empty() {
            div().text_size(px(12.0)).text_color(rgb(ui.muted)).child("No custom badges — pick up to 3 below.").into_any_element()
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(list.iter().enumerate().map(|(i, b)| {
                    let b2 = b.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .px(px(3.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(rgb(ui.border2))
                        .bg(rgb(ui.panel2))
                        .child(div().px(px(3.0)).rounded(px(3.0)).bg(rgb(chrome::mix(ui.accent, 0.7, 0x000000))).text_color(rgb(0xffffff)).text_size(px(10.0)).child(b.clone()))
                        .child(
                            div()
                                .id(("badge-x", i))
                                .role(Role::Button)
                                .aria_label(SharedString::from(format!("Remove this badge: {b}")))
                                .px(px(3.0))
                                .rounded(px(3.0))
                                .text_size(px(12.0))
                                .text_color(rgb(ui.muted))
                                .cursor_pointer()
                                .tooltip(|_w, cx| tip(cx, "Remove this badge"))
                                .child("×")
                                .on_click(cx.listener(move |ws, _e, _w, cx| {
                                    ws.remove_badge(id, &b2);
                                    cx.notify();
                                })),
                        )
                }))
                .into_any_element()
        };
        let choices = badges::matching(&q);
        div()
            .id("badge-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                ws.badge_pick = None;
                ws.refocus = true;
                trace("badges: picker closed by the backdrop");
                cx.notify();
            }))
            .child(
                div()
                    .id("badge-panel")
                    .font_family(ui_font(&self.theme))
                    .role(Role::Dialog)
                    .aria_label("Badges")
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .w(px(420.0))
                    .max_w(gpui::relative(0.8))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .text_color(rgb(ui.text))
                    .child(current)
                    .child(
                        div()
                            .id("badge-search")
                            .role(Role::TextInput)
                            .aria_label(SharedString::from(format!("Search… or type your own badge text: {}", f.text())))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(rgb(ui.border2))
                            .bg(rgb(ui.panel2))
                            .text_size(px(13.0))
                            .cursor(gpui::CursorStyle::IBeam)
                            .child(f.element("Search… or type your own badge text", caret, field_look(ui.text, ui.accent)))
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                if let Some((_, f)) = ws.badge_pick.as_mut() {
                                    f.press(e.position, e.modifiers.shift, e.click_count);
                                    ws.blink_reset();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .id("badge-grid")
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .max_h(gpui::relative(0.4))
                            .overflow_y_scroll()
                            .children(choices.iter().enumerate().map(|(i, (emoji, keys))| {
                                let emoji: &'static str = emoji;
                                let keys: &'static str = keys;
                                let why: &'static str = if full { "Already at 3 badges — remove one first" } else { keys };
                                div()
                                    .id(("badge-opt", i))
                                    .role(Role::Button)
                                    .aria_label(SharedString::from(format!("{emoji} {keys}")))
                                    .w(px(42.0))
                                    .h(px(38.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(rgb(ui.border2))
                                    .bg(rgb(ui.panel2))
                                    .text_size(px(20.0))
                                    .when(full, |d| d.opacity(0.35))
                                    .when(!full, |d| d.cursor_pointer().hover(move |s| s.border_color(rgb(ui.accent))))
                                    .tooltip(move |_w, cx| tip(cx, why))
                                    .child(emoji)
                                    .when(!full, |d| {
                                        d.on_click(cx.listener(move |ws, _e, _w, cx| {
                                            ws.add_badge(id, emoji);
                                            cx.notify();
                                        }))
                                    })
                            }))
                            .when(!q.is_empty() && !full, |d| {
                                let text = badges::clip(&q);
                                d.child(opt("badge-add".into(), format!("Add text \"{text}\"").into()).on_click(cx.listener(move |ws, _e, _w, cx| {
                                    ws.add_badge(id, &text);
                                    if let Some((_, f)) = ws.badge_pick.as_mut() {
                                        f.set("");
                                    }
                                    cx.notify();
                                })))
                            })
                            .when(!list.is_empty(), |d| {
                                d.child(opt("badge-clear".into(), "Clear all — back to shell badge".into()).on_click(cx.listener(move |ws, _e, _w, cx| ws.clear_badges(id, cx))))
                            })
                            .child(opt("badge-done".into(), "Done".into()).on_click(cx.listener(|ws, _e, _w, cx| {
                                ws.badge_pick = None;
                                ws.refocus = true;
                                trace("badges: picker closed");
                                cx.notify();
                            }))),
                    ),
            )
            .into_any_element()
    }

    /// The app's .preview-bar: what this is, and the two ways out.
    fn preview_bar(&self, id: u32, note: &'static str, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .id("preview-bar")
            .role(Role::Status)
            .aria_label(note)
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(8.0))
            .bg(alpha(self.theme.bg, 0.96))
            .border_t_1()
            .border_color(alpha(self.theme.fg, 0.2))
            .text_size(px(12.0))
            .text_color(alpha(self.theme.fg, 0.85))
            .child(div().flex_1().child(note))
            .child(
                self.set_control("preview-go", "Start a shell here", true)
                    .tooltip(|_w, cx| tip(cx, "Open a new shell in this session's folder, keeping the output above"))
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.preview_start(id, cx))),
            )
            .child(
                self.set_control("preview-close", "Close", false)
                    .tooltip(|_w, cx| tip(cx, "Close this view — the session stays where it was"))
                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                        let leaves = [id];
                        ws.successor_if_last(&leaves, cx);
                        ws.shut_pane(id, cx);
                    })),
            )
            .into_any_element()
    }

    fn set_control(&self, id: &'static str, label: &'static str, go: bool) -> gpui::Stateful<gpui::Div> {
        let ui = self.ui();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .px(px(12.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(rgb(if go { ui.accent } else { ui.border2 }))
            .bg(rgb(ui.panel2))
            .text_color(rgb(if go { ui.accent } else { ui.text }))
            .text_size(px(12.0))
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(ui.accent)))
            .child(label)
    }

    /// The app's paste dialog: what is about to go in, before it does.
    fn paste_dialog(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let Some((_, text)) = self.paste_ask.as_ref() else { return div().into_any_element() };
        let (lines, more) = paste::shown(text);
        div()
            .id("paste-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| ws.answer_paste(false, cx)))
            .child(
                div()
                    .id("paste-panel")
                    .role(Role::Dialog)
                    .aria_label(SharedString::from(paste::title(text)))
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .w(px(680.0))
                    .max_w(gpui::relative(0.86))
                    .max_h(gpui::relative(0.78))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .px(px(20.0))
                    .py(px(18.0))
                    .rounded(px(10.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .font_family("Segoe UI")
                    .child(div().text_size(px(15.0)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(ui.text)).child(paste::title(text)))
                    .child(div().text_size(px(12.0)).text_color(rgb(ui.muted)).child(paste::note(text)))
                    .child(
                        div()
                            .id("paste-preview")
                            .role(Role::Document)
                            .aria_label(SharedString::from(lines.join("\n")))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(6.0))
                            .bg(rgb(self.theme.bg))
                            .border_1()
                            .border_color(rgb(ui.border2))
                            .text_color(rgb(ui.text))
                            .font_family("Cascadia Mono")
                            .text_size(px(12.0))
                            .children(lines.iter().map(|l| div().whitespace_nowrap().child(if l.is_empty() { SharedString::from(" ") } else { SharedString::from(l.replace('\t', "    ")) })))
                            .when(more > 0, |d| d.child(div().mt(px(6.0)).text_color(rgb(ui.muted)).italic().child(paste::more_label(more)))),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(self.set_control("paste-cancel", "Cancel", false).on_click(cx.listener(|ws, _e, _w, cx| ws.answer_paste(false, cx))))
                            .child(self.set_control("paste-go", "Paste", true).on_click(cx.listener(|ws, _e, _w, cx| ws.answer_paste(true, cx)))),
                    ),
            )
            .into_any_element()
    }

    /// The app's clipboard history: each text kept, with Paste, Copy and
    /// a remove.
    fn clip_viewer(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let ring = paste::ring();
        let btn = move |id: (&'static str, usize), label: &'static str, tip: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(tip)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(rgb(ui.border2))
                .bg(rgb(ui.panel2))
                .text_color(rgb(ui.text))
                .text_size(px(11.0))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(ui.accent)))
                .child(label)
        };
        let rows: Vec<gpui::AnyElement> = ring
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let shown: String = if text.chars().count() > 2000 { text.chars().take(2000).collect::<String>() + "…" } else { text.clone() };
                let (t1, t2, t3) = (text.clone(), text.clone(), text.clone());
                div()
                    .id(("clip-row", i))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("Clipboard {}: {}", i + 1, paste::preview(text))))
                    .flex()
                    .gap(px(10.0))
                    .items_start()
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(alpha(ui.border, 0.55))
                    .child(
                        div()
                            .id(("clip-text", i))
                            .flex_1()
                            .min_w_0()
                            .max_h(px(108.0))
                            .overflow_y_scroll()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(4.0))
                            .bg(alpha(self.theme.bg, 0.6))
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .text_color(rgb(ui.text))
                            .child(shown),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(btn(("clip-paste", i), "Paste", "Paste").on_click(cx.listener(move |ws, _e, _w, cx| {
                                let pane = ws.clip_view.take();
                                trace("clip: paste from the history");
                                if let Some(v) = pane.and_then(|p| ws.panes.get(&p)).map(|p| p.view.clone()) {
                                    let t = t1.clone();
                                    v.update(cx, |v, cx| v.paste_text(t, cx));
                                }
                                ws.refocus = true;
                                cx.notify();
                            })))
                            .child(btn(("clip-copy", i), "Copy", "Copy").on_click(cx.listener(move |_ws, _e, _w, cx| {
                                paste::push(&t2);
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(t2.clone()));
                                trace("clip: copied from the history");
                            })))
                            .child(btn(("clip-remove", i), "✕", "Remove").on_click(cx.listener(move |_ws, _e, _w, cx| {
                                paste::remove(&t3);
                                trace("clip: removed from the history");
                                cx.notify();
                            }))),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .id("clip-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                ws.clip_view = None;
                ws.refocus = true;
                cx.notify();
            }))
            .child(
                div()
                    .id("clip-panel")
                    .font_family(ui_font(&self.theme))
                    .role(Role::Dialog)
                    .aria_label("Clipboard history")
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .w(px(560.0))
                    .max_w(gpui::relative(0.86))
                    .max_h(gpui::relative(0.7))
                    .overflow_y_scroll()
                    .px(px(14.0))
                    .py(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .mb(px(8.0))
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(ui.text))
                            .child("Clipboard history")
                            .child(
                                div()
                                    .id("clip-x")
                                    .role(Role::Button)
                                    .aria_label("Close clipboard history")
                                    .px(px(6.0))
                                    .rounded(px(4.0))
                                    .text_size(px(16.0))
                                    .text_color(rgb(ui.muted))
                                    .cursor_pointer()
                                    .hover(move |s| s.text_color(rgb(ui.text)).bg(rgb(ui.hover)))
                                    .child("×")
                                    .on_click(cx.listener(|ws, _e, _w, cx| {
                                        ws.clip_view = None;
                                        ws.refocus = true;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(rows.is_empty(), |d| d.child(div().py(px(8.0)).text_size(px(12.0)).text_color(rgb(ui.muted2)).child("Nothing here yet — copy something first.")))
                    .children(rows),
            )
            .into_any_element()
    }

    /// The app's chrome colours for the current theme.
    fn ui(&self) -> chrome::Colors {
        chrome::colors(self.theme.bg, self.theme.fg, self.theme.tint_white, self.theme.accent, self.theme.danger)
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_on = !self.sidebar_on;
        restore::set_flag(&restore::order_path(&state_dir()), "sidebar", self.sidebar_on);
        trace(&format!("sidebar: {}", if self.sidebar_on { "on" } else { "off" }));
        cx.notify();
    }

    fn toggle_zen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zen = !self.zen;
        self.zen_since = self.zen.then(Instant::now);
        self.zen_pill_press = None;
        if self.zen {
            // The ring stops on its own: one more frame once it is due.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ZEN_RING).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        if window.is_fullscreen() != self.zen {
            window.toggle_fullscreen();
        }
        trace(&format!("zen: {}", if self.zen { "on" } else { "off" }));
        self.refocus = true;
        cx.notify();
    }

    /// The way out of zen, as the app's #zen-pill: a round button at the
    /// bottom right (or where it was dragged), ringed in the accent for its
    /// first ten seconds; a click exits, a drag moves it.
    fn zen_pill(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let ringing = self.zen_since.is_some_and(|t| t.elapsed() < ZEN_RING);
        let size = px(42.0);
        let pill = div()
            .id("zen-pill")
            .role(Role::Button)
            .aria_label("Exit full screen")
            .occlude()
            .absolute()
            .size(size)
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(chrome::mix(ui.panel, 0.92, ui.accent)))
            .border_2()
            .border_color(if ringing { rgb(ui.accent).into() } else { alpha(ui.accent, 0.7) })
            .shadow_lg()
            .text_color(rgb(ui.text))
            .opacity(0.85)
            .cursor_pointer()
            .hover(move |s| s.opacity(1.0).border_color(rgb(ui.accent)))
            .tooltip(|_w, cx| tip(cx, chrome::Icon::ZenExit.tooltip()))
            .child(svg().path(chrome::Icon::ZenExit.path()).size(px(18.0)).text_color(rgb(ui.text)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                cx.stop_propagation();
                let start = ws.zen_pill_at.unwrap_or_else(|| zen_pill_home(ws.viewport));
                ws.zen_pill_press = Some((e.position, start, false));
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|ws, _e: &gpui::MouseUpEvent, window, cx| {
                cx.stop_propagation();
                ws.zen_pill_release(window, cx);
            }));
        let at = self.zen_pill_at.map(|a| zen_pill_clamp(a, self.viewport)).unwrap_or_else(|| zen_pill_home(self.viewport));
        let pill = pill.left(at.x).top(at.y);
        if ringing {
            // The sonar's ring, held still: an accent halo round the pill.
            let ring = div()
                .absolute()
                .left(at.x - px(5.0))
                .top(at.y - px(5.0))
                .size(size + px(10.0))
                .rounded_full()
                .border_2()
                .border_color(alpha(ui.accent, 0.55))
                .into_any_element();
            div().absolute().top_0().left_0().size_full().child(ring).child(pill).into_any_element()
        } else {
            pill.into_any_element()
        }
    }

    /// The press on the pill ends: a drag leaves it where it was dropped, a
    /// plain click exits, as the app's pill.
    fn zen_pill_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, _, moved)) = self.zen_pill_press.take() else { return };
        if moved {
            let at = self.zen_pill_at.unwrap_or_default();
            trace(&format!("zen: pill moved to {:.0},{:.0}", f32::from(at.x), f32::from(at.y)));
            // Remembered, as the app's gterm-zen-pos.
            let _ = std::fs::write(state_dir().join("proto-zen-pill.json"), format!("[{:.0},{:.0}]", f32::from(at.x), f32::from(at.y)));
            cx.notify();
        } else {
            trace("zen: pill clicked");
            self.toggle_zen(window, cx);
        }
    }

    /// A menu from the strip's buttons, at the pointer: it acts on the
    /// active tab's focused pane, as the keys do.
    fn open_strip_menu(&mut self, what: &str, items: Vec<(String, MenuAction)>, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let pane = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
        trace(&format!("{what}: {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
        self.menu = Some(Menu { pane, at, items, sel: 0, note: None, armed: None });
        cx.notify();
    }

    /// The "+" button's menu (both clicks), as the app's newShellMenu:
    /// the default shell, then each shell this machine has.
    fn new_shell_menu(&mut self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let mut items = vec![
            ("New tab — default shell".to_string(), MenuAction::NewTab(None)),
            // A branch and worktree of its own, with an agent started in it.
            ("New agent task…".to_string(), MenuAction::NewTask(None)),
        ];
        // The templates with a name, then a window as administrator, then
        // each shell, as the app's.
        let config = mux::read_config();
        let named: Vec<(usize, String)> = config["templates"].as_array().into_iter().flatten().enumerate().filter_map(|(i, t)| t["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(|n| (i, n.to_string()))).collect();
        if !named.is_empty() {
            items.push((String::new(), MenuAction::Sep));
            items.extend(named.into_iter().map(|(i, n)| (n, MenuAction::NewTemplate(i))));
        }
        items.push((String::new(), MenuAction::Sep));
        items.push(("New elevated window…".to_string(), MenuAction::NewElevated));
        items.push((String::new(), MenuAction::Sep));
        for (v, label) in chrome::shell_choices(self.wsl) {
            items.push((format!("New {label} tab"), MenuAction::NewTab(Some(v.to_string()))));
        }
        self.open_strip_menu("newtab menu", items, at, cx);
    }

    /// The split button's right-click menu, as the app's.
    fn split_menu(&mut self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let items = vec![
            ("Split right (Ctrl+Shift+D)".to_string(), MenuAction::SplitRow),
            ("Split down (Alt+Shift+-)".to_string(), MenuAction::SplitCol),
            (String::new(), MenuAction::Sep),
            ("Arrange panes… (Ctrl+Shift+A)".to_string(), MenuAction::Arrange),
            ("Zoom pane (Ctrl+Shift+M)".to_string(), MenuAction::Zoom),
        ];
        self.open_strip_menu("split menu", items, at, cx);
    }

    /// A tab's × clicked: the first click arms it (red "?", two seconds),
    /// the second closes the tab, as the app's requireConfirm.
    fn tab_close_click(&mut self, id: u32, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.tab_armed.is_some_and(|(t, at)| t == id && now.duration_since(at) < keys::CLOSE_WINDOW) {
            self.tab_armed = None;
            trace(&format!("tabs: close {id} by its ×"));
            self.close_tab(id, cx);
        } else {
            self.tab_armed = Some((id, now));
            trace(&format!("tabs: × armed on {id}"));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(keys::CLOSE_WINDOW).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
    }

    /// Close a tab by hand: the daemon's soft kill of each of its panes.
    /// Its going is the user's doing, so the last tab leaves a new one.
    /// "Kill session": the tab goes and its sessions end now, past the
    /// grace window (a second kill), as the app's killAndClose.
    fn kill_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let leaves = self.tabs.iter().find(|t| t.id == id).map(|t| layout::leaves(&t.layout)).unwrap_or_default();
        self.successor_if_last(&leaves, cx);
        for l in leaves {
            self.user_closed.insert(l);
            let _ = control(Request::Kill { id: l });
            let _ = control(Request::Kill { id: l });
            trace(&format!("tabs: killed {l}"));
        }
        cx.notify();
    }

    /// "Duplicate tab": a new shell like the focused pane's, in its
    /// folder, with its name if it was given one, as the app's.
    fn duplicate_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return };
        let from = t.focused;
        let cwd = self.panes.get(&from).map(|p| p.view.read(cx).cwd().to_string()).filter(|c| !c.is_empty());
        let shell = self.panes.get(&from).and_then(|p| p.info.as_ref()).map(|i| i.shell.clone()).filter(|s| !s.is_empty());
        let name = self.names.get(&id).cloned();
        trace(&format!("tabs: duplicate {id}, {} in {}", shell.as_deref().unwrap_or("default shell"), cwd.as_deref().unwrap_or("its own folder")));
        match create_session_with(cwd, shell).and_then(|new| self.open_tab(layout::leaf(new), cx).map(|_| new)) {
            Ok(new) => {
                if let Some(n) = name {
                    restore::set_name(&restore::order_path(&state_dir()), new, &n);
                    name_to_daemon(new, &n);
                    self.names.insert(new, n);
                }
                self.activate(self.tabs.len() - 1, cx);
            }
            Err(e) => trace(&format!("tabs: duplicate failed: {e}")),
        }
    }

    /// "Reopen elevated…": what can cross over to an administrator's
    /// window (the folder and the output, never a command), left where
    /// that window looks, and the window started through UAC, as the
    /// app's open_elevated_window.
    fn reopen_elevated(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return };
        let from = t.focused;
        let cwd = self.panes.get(&from).map(|p| p.view.read(cx).cwd().to_string()).filter(|c| !c.is_empty());
        let replay = control(Request::Peek { id: from }).ok().and_then(|v| v["data"].as_str().map(str::to_string));
        trace(&format!("elevate: tab {id}, cwd {}, replay {} chars", cwd.as_deref().unwrap_or("-"), replay.as_ref().map_or(0, |r| r.len())));
        match summon::open_elevated(cwd, replay) {
            Ok(()) => trace("elevate: asked"),
            Err(e) => trace(&format!("elevate: {e}")),
        }
    }

    fn close_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let leaves = self.tabs.iter().find(|t| t.id == id).map(|t| layout::leaves(&t.layout)).unwrap_or_default();
        self.successor_if_last(&leaves, cx);
        for l in leaves {
            self.shut_pane(l, cx);
        }
    }

    /// Closing the window's last pane by hand opens a fresh tab, as the
    /// app: nobody closing a tab is asking to quit. It opens first, before
    /// the kill, because the daemon exits once it has no sessions and only
    /// the app can start it again.
    fn successor_if_last(&mut self, closing: &[u32], cx: &mut Context<Self>) {
        if self.tabs.len() == 1 && layout::leaves(&self.tabs[0].layout).iter().all(|l| closing.contains(l)) {
            trace("tabs: the last one closed, a new one opens");
            self.new_tab(cx);
        }
    }

    fn start_rename(&mut self, id: u32, cx: &mut Context<Self>) {
        // The base name, not the "(2)" that tells it from another, as the app's.
        let now = self.tabs.iter().find(|t| t.id == id).map(|t| self.base_title(t).to_string()).unwrap_or_default();
        trace(&format!("rename: start {id} {now:?}"));
        // Selected, as the app's input.select(): the first key replaces it.
        self.renaming = Some((id, field::Field::selected(now)));
        self.blink_reset();
        cx.notify();
    }

    /// A change to the tab groups: read afresh (another window may have
    /// changed them), changed, kept, and the tabs put in their order.
    fn edit_groups(&mut self, what: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut groups::Groups)) {
        let path = groups_path();
        let mut g = groups::load(&path);
        f(&mut g);
        groups::save(&path, &g);
        self.groups = g;
        self.regroup_tabs();
        let now: Vec<String> = self
            .groups
            .groups
            .iter()
            .map(|g| {
                let ids: Vec<u32> = self.groups.assign.iter().filter(|(_, x)| **x == g.id).map(|(id, _)| *id).collect();
                format!("{}#{:06x}{ids:?}{}", g.name, g.color, if g.collapsed { " folded" } else { "" })
            })
            .collect();
        trace(&format!("groups: {what}; now {now:?}, tabs {:?}", self.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
        cx.notify();
    }

    /// The tabs in the strip's order: a group's members together where its
    /// first member is, as the app's layoutTabbar.
    fn regroup_tabs(&mut self) {
        let order: Vec<u32> = self.tabs.iter().map(|t| t.id).collect();
        let want = self.groups.layout(&order);
        if want == order {
            return;
        }
        let active = self.tabs.get(self.active).map(|t| t.id);
        self.tabs.sort_by_key(|t| want.iter().position(|w| *w == t.id));
        self.active = self.tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0);
        self.save_state();
    }

    /// A group's chip clicked: folded or opened. Folding the active tab's
    /// group moves to a tab outside it first, as the app's.
    fn toggle_group(&mut self, gid: String, cx: &mut Context<Self>) {
        let folding = self.groups.by_id(&gid).is_some_and(|g| !g.collapsed);
        let active_in = self.tabs.get(self.active).is_some_and(|t| self.groups.assign.get(&t.id) == Some(&gid));
        if folding && active_in {
            if let Some(i) = self.tabs.iter().position(|t| self.groups.assign.get(&t.id) != Some(&gid)) {
                self.activate(i, cx);
            }
        }
        self.edit_groups(&format!("{gid} {}", if folding { "folded" } else { "opened" }), cx, |g| {
            g.toggle(&gid);
        });
    }

    /// A tab let go on a group's chip: into the group, before its first
    /// member, as the app's.
    fn drop_on_group(&mut self, from: usize, gid: String, cx: &mut Context<Self>) {
        self.drop_spot = None;
        self.merge_into = None;
        let Some(id) = self.tabs.get(from).map(|t| t.id) else { return };
        let active = self.tabs.get(self.active).map(|t| t.id);
        if let Some(first) = self.tabs.iter().position(|t| t.id != id && self.groups.assign.get(&t.id) == Some(&gid)) {
            let t = self.tabs.remove(from);
            let at = if first > from { first - 1 } else { first };
            self.tabs.insert(at, t);
        }
        self.active = self.tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0);
        self.save_state();
        self.edit_groups(&format!("{id} dropped into {gid}"), cx, |g| g.assign(id, &gid));
    }

    /// A group's name typed: kept on Enter or a click elsewhere, an empty
    /// one keeps the old.
    fn commit_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some((gid, f)) = self.group_renaming.take() else { return };
        let name = f.text().to_string();
        self.refocus = true;
        self.edit_groups(&format!("{gid} renamed {:?}", name.trim()), cx, |g| g.rename(&gid, &name));
    }

    /// A group's own menu, from its chip or its sidebar header.
    fn open_group_menu(&mut self, gid: &str, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let Some(g) = self.groups.by_id(gid) else { return };
        let items = vec![
            ("Rename group".to_string(), MenuAction::GroupRename(g.id.clone())),
            ("Change color".to_string(), MenuAction::GroupColor(g.id.clone(), g.color)),
            ("Ungroup (delete group)".to_string(), MenuAction::Ungroup(g.id.clone())),
        ];
        trace(&format!("groupmenu: {gid} {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
        let pane = self.tabs.get(self.active).map(|t| t.focused).unwrap_or(0);
        self.menu = Some(Menu { pane, at, items, sel: 0, note: None, armed: None });
        cx.notify();
    }

    /// The tab strip, which is the window's title bar, as the app's
    /// #tabbar-row: the sidebar button, the tabs, the parked pills and the
    /// remote badge, the buttons, the grip, and the window's own controls.
    /// The row's empty space moves the window.
    fn title_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let ui = self.ui();
        let (art, _, chrome_a) = see_through(&theme, self.cover.is_some());
        // Over art the strip is the app's chrome wash; the active tab is
        // see-through like the terminal it belongs to.
        let strip_bg = alpha(ui.bar, if art { chrome_a } else { 1.0 });
        let active_bg = alpha(theme.bg, if art { 0.0 } else { 1.0 });
        let count = self.tabs.len();
        let now = Instant::now();
        let armed = self.close_keys.armed(now);
        let x_armed = self.tab_armed.filter(|(_, at)| now.duration_since(*at) < keys::CLOSE_WINDOW).map(|(t, _)| t);
        let spot = if cx.has_active_drag() { self.drop_spot } else { None };
        let merge = if cx.has_active_drag() { self.merge_into } else { None };
        let marker = alpha(theme.fg, 0.8);
        let hide_button = mux::read_config()["tab_hide_button"].as_bool() != Some(false);
        let maximized = window.is_maximized();
        struct T {
            id: u32,
            title: SharedString,
            label: SharedString,
            icon: &'static str,
            badge: Option<(&'static str, u32, &'static str)>,
            /// The user's own badges, shown in the shell's place.
            customs: Vec<String>,
            armed: bool,
            editing: bool,
            /// A split's colour and how many panes it holds.
            split: Option<(u32, usize)>,
            /// What an agent in it is doing: the most urgent of its panes.
            agent: Option<agents::Badge>,
            /// A task's tab: how many files it changed, and its repo in words.
            git: Option<(String, SharedString)>,
        }
        let agents_on = agents::enabled(&mux::read_config());
        let git_on = self.git_on();
        let tabs: Vec<T> = self
            .tabs
            .iter()
            .map(|t| {
                let title = self.title_of(t);
                let editing = self.renaming.as_ref().is_some_and(|(id, _)| *id == t.id);
                let label: SharedString = match &self.renaming {
                    Some((id, f)) if *id == t.id => f.text().to_string().into(),
                    _ if armed == Some(t.focused) => format!("{title} · Ctrl+Shift+W again to close").into(),
                    _ => title.clone(),
                };
                let info = self.panes.get(&t.focused).and_then(|p| p.info.clone()).unwrap_or_default();
                let split = layout::leaves(&t.layout).len() > 1;
                T {
                    id: t.id,
                    title,
                    label,
                    icon: chrome::icon_for(&info.running),
                    // The app hides the shell badge while a tab is split.
                    badge: (!split).then(|| chrome::shell_badge(&info.shell)),
                    customs: if split { Vec::new() } else { self.badges.get(&t.id).cloned().unwrap_or_default() },
                    armed: armed == Some(t.focused) || x_armed == Some(t.id),
                    editing,
                    split: self.split_of(t).map(|m| (m.color, layout::leaves(&t.layout).len())),
                    agent: {
                        let infos: Vec<Option<agents::Info>> = layout::leaves(&t.layout).into_iter().map(agents::get).collect();
                        agents::badge(agents::most_urgent(infos.iter().map(|i| i.as_ref())), agents_on)
                    },
                    git: git_on.then(|| tasks::git_look(self.git_infos.get(&t.focused).and_then(|g| g.2.as_ref()))).flatten().filter(|g| g.task && !g.count.is_empty()).map(|g| (g.count, g.tip.into())),
                }
            })
            .collect();
        let small = |id: SharedString, text: &'static str, tip_text: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(tip_text)
                // No occlude: the tab round it already keeps the title bar's
                // drag area off, and an occluding button would hide the tab
                // from a tab dropped on its right end.
                .flex_none()
                .px(px(4.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(ui.border2)).text_color(rgb(ui.text)))
                .tooltip(move |_w, cx| tip(cx, tip_text))
                .child(text)
        };
        // Browser-style overflow, as the app's: the tabs that fit at their
        // floor, the active one always among them, the rest under a chip.
        const MIN_TAB_PX: f32 = 94.0; // a tab's min-width and the gap
        const CHIP_PX: f32 = 60.0;
        const GROUP_CHIP_PX: f32 = 90.0; // a group's chip and the gap
        // A folded group's members are not in the strip, but for the
        // active tab, as the app's layoutTabbar.
        let folded: Vec<usize> = (0..tabs.len())
            .filter(|&i| i != self.active && self.groups.of(self.tabs[i].id).is_some_and(|g| g.collapsed))
            .collect();
        let group_chips = self.groups.groups.iter().filter(|g| self.groups.assign.values().any(|x| *x == g.id)).count();
        let avail = self.strip_w.get() - group_chips as f32 * GROUP_CHIP_PX;
        let visible: Vec<usize> = (0..tabs.len()).filter(|i| !folded.contains(i)).collect();
        let n_tabs = visible.len();
        let mut overflowed: Vec<usize> = Vec::new();
        if avail > 0.0 && !self.sidebar_on && n_tabs > ((avail / MIN_TAB_PX).floor() as usize).max(1) {
            let fit = (((avail - CHIP_PX) / MIN_TAB_PX).floor() as usize).max(1);
            let mut shown: Vec<usize> = visible.iter().copied().take(fit).collect();
            if !shown.contains(&self.active) {
                if let Some(last) = shown.last_mut() {
                    *last = self.active;
                }
            }
            overflowed = visible.iter().copied().filter(|i| !shown.contains(i)).collect();
        }
        // Each group's chip, before its first member: its name (and how
        // many when folded); a click folds or opens it, a right-click is its
        // menu, a tab let go on it joins it.
        let mut chips: HashMap<usize, gpui::AnyElement> = HashMap::new();
        for (gi, g) in self.groups.groups.iter().enumerate() {
            let member = |t: &Tab| self.groups.assign.get(&t.id) == Some(&g.id);
            let Some(first) = self.tabs.iter().position(member) else { continue };
            let count = self.tabs.iter().filter(|t| member(t)).count();
            let text: SharedString = if g.collapsed { format!("{} ({count})", g.name) } else { g.name.clone() }.into();
            let tip_text: SharedString = if g.collapsed { "Expand group" } else { "Collapse group" }.into();
            let (gid, gc) = (g.id.clone(), g.color);
            let editing = self.group_renaming.as_ref().filter(|(r, _)| *r == g.id).map(|(_, f)| f);
            let body = match editing {
                Some(f) => div()
                    .id("group-rename")
                    .role(Role::TextInput)
                    .aria_label(SharedString::from(format!("Rename group: {}", g.name)))
                    .min_w(px(70.0))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(f.element("", self.blink_on(), field_look(gc, gc)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if let Some((_, f)) = ws.group_renaming.as_mut() {
                            f.press(e.position, e.modifiers.shift, e.click_count);
                            ws.blink_reset();
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
                None => div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text.clone()).into_any_element(),
            };
            let (g_click, g_menu, g_drop) = (gid.clone(), gid.clone(), gid);
            chips.insert(
                first,
                div()
                    .id(("group-chip", gi))
                    .role(Role::Button)
                    .aria_label(text)
                    .occlude()
                    .flex()
                    .items_center()
                    .flex_none()
                    .self_center()
                    .max_w(px(140.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(rgb(chrome::mix(gc, 0.18, ui.bar)))
                    .border_1()
                    .border_color(alpha(gc, 0.55))
                    .text_color(rgb(gc))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |st| st.bg(rgb(chrome::mix(gc, 0.30, ui.bar))))
                    .drag_over::<DraggedTab>(move |st, _, _, _| st.border_2().border_color(rgb(gc)))
                    .tooltip(move |_w, cx| tip(cx, tip_text.clone()))
                    .child(body)
                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                        if ws.group_renaming.as_ref().is_some_and(|(r, _)| *r == g_click) {
                            return;
                        }
                        ws.toggle_group(g_click.clone(), cx);
                    }))
                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        ws.open_group_menu(&g_menu, e.position, cx);
                    }))
                    .on_drop(cx.listener(move |ws, d: &DraggedTab, _w, cx| ws.drop_on_group(d.from, g_drop.clone(), cx)))
                    .into_any_element(),
            );
        }
        if self.strip_overflow_traced.replace(overflowed.len()) != overflowed.len() {
            trace(&format!("tabs: {} over, under the chip, at {avail:.0} px", overflowed.len()));
        }
        let over_ids: Vec<(u32, SharedString)> = overflowed.iter().map(|&i| (self.tabs[i].id, self.title_of(&self.tabs[i]))).collect();
        let overflow_chip = (!over_ids.is_empty()).then(|| {
            let label: SharedString = format!("+{} ⌄", over_ids.len()).into();
            div()
                .id("tab-overflow")
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{} more tabs", over_ids.len())))
                .flex_none()
                .self_center()
                .px(px(8.0))
                .py(px(4.0))
                .rounded_full()
                .border_1()
                .border_color(rgb(ui.border2))
                .bg(alpha(ui.text, 0.06))
                .text_color(rgb(ui.muted))
                .text_size(px(11.0))
                .cursor_pointer()
                .child(label)
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    let items: Vec<(String, MenuAction)> = over_ids.iter().map(|(id, t)| (t.to_string(), MenuAction::ShowTab(*id))).collect();
                    trace(&format!("overflow: menu {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
                    let pane = ws.tabs.get(ws.active).map(|t| t.focused).unwrap_or(0);
                    ws.menu = Some(Menu { pane, at: e.position, items, sel: 0, note: None, armed: None });
                    cx.notify();
                }))
        });
        let strip_w = self.strip_w.clone();
        let measure = gpui::canvas(
            move |b, window, _cx| {
                let w = f32::from(b.size.width);
                if (strip_w.get() - w).abs() > 0.5 {
                    strip_w.set(w);
                    window.on_next_frame(|w, _| w.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let tab_w = self.tab_w;
        let widths = self.tab_widths.clone();
        let tab_w_of = move |id: u32| widths.get(&id).copied();
        let tab_row = div().id("tabs").role(Role::TabList).aria_label("Tabs").flex().flex_row().items_end().gap(px(4.0)).flex_1().min_w_0().overflow_hidden().h_full()
            // Ctrl+wheel over the strip: every tab wider or narrower, the
            // "Tab width" setting itself, as the app's. Each tab takes it
            // too: a tab occludes the row behind it.
            .on_scroll(cx.listener(|ws, e: &gpui::ScrollEvent, _w, cx| ws.wheel_tab_width(e, cx)))
            .on_drop(cx.listener(|ws, d: &DraggedTab, _w, cx| ws.tab_dropped(d.from, cx))).relative().child(measure).children(tabs.into_iter().enumerate().flat_map(|(i, t)| {
            let chip = chips.remove(&i);
            if overflowed.contains(&i) || folded.contains(&i) {
                return chip.into_iter().collect::<Vec<_>>();
            }
            let active = i == self.active;
            let group_color = self.groups.of(t.id).map(|g| g.color);
            let id = t.id;
            let title = t.title.clone();
            let label_el = if t.editing {
                // The name being typed, selected until the first key
                // replaces it, as an input's select() on open.
                div()
                    .id("tab-rename")
                    .role(Role::TextInput)
                    .aria_label(SharedString::from(format!("Rename tab: {}", t.label)))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .px(px(2.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(rgb(ui.accent))
                    .bg(rgb(ui.panel))
                    .text_color(rgb(ui.text))
                    .cursor(gpui::CursorStyle::IBeam)
                    .children(self.renaming.as_ref().map(|(_, f)| f.element("", self.blink_on(), field_look(ui.text, ui.accent))))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if let Some((_, f)) = ws.renaming.as_mut() {
                            f.press(e.position, e.modifiers.shift, e.click_count);
                            ws.blink_reset();
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            } else {
                div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(t.label.clone()).into_any_element()
            };
            let tab_el = div()
                .id(("tab", i))
                .role(Role::Tab)
                .aria_label(t.label.clone())
                .aria_selected(active)
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .occlude()
                .flex()
                .items_center()
                .gap(px(4.0))
                // The app's flex: 1 1 calc(var(--tab-w) * .75), at most
                // --tab-w; a tab sized by its edge is 0 1 its width.
                .map(|d| match tab_w_of(id) {
                    Some(w) => d.flex_grow(0.0).flex_shrink(1.0).flex_basis(px(w)).max_w(px(w)),
                    None => d.flex_grow(1.0).flex_shrink(1.0).flex_basis(px(tab_w * 0.75)).max_w(px(tab_w)),
                })
                .min_w(px(TAB_W_MIN))
                .relative()
                // A group's member: its colour along the top, as the app's
                // inset 0 2px 0 var(--gc).
                .children(group_color.map(|c| div().absolute().top_0().left_0().right_0().h(px(2.0)).bg(rgb(c))))
                .h(px(28.0))
                .pl(px(12.0))
                .pr(px(6.0))
                .rounded_t(px(8.0))
                .overflow_hidden()
                .cursor_pointer()
                .bg(if active { active_bg } else { alpha(ui.bar, 0.0) })
                .text_color(rgb(if active { ui.text } else { ui.muted }))
                .when(!active, |d| d.hover(move |s| s.bg(rgb(ui.panel))))
                .when(spot == Some(tabs::Spot { target: Some(i), before: true }), |d| d.border_l_2().border_color(marker))
                .when(spot == Some(tabs::Spot { target: Some(i), before: false }), |d| d.border_r_2().border_color(marker))
                .when(!t.customs.is_empty(), |d| d.child(custom_badges(&t.customs, ui.accent, ("tab-badges", i))))
                .children(t.badge.filter(|_| t.customs.is_empty()).map(|(text, color, why)| {
                    div()
                        .id(("tab-badge", i))
                        .role(Role::Group)
                        .aria_label(why)
                        .flex_none()
                        .px(px(3.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(rgb(color))
                        .text_color(rgb(0xffffff))
                        .text_size(px(8.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .tooltip(move |_w, cx| tip(cx, why))
                        .child(text)
                }))
                .when(!t.icon.is_empty(), |d| d.child(div().flex_none().w(px(16.0)).text_size(px(12.0)).child(t.icon)))
                // The agent's mark: a glyph as well as a colour; blocked in
                // the waiting orange, as the app's .tab-agent.
                .children(t.agent.clone().map(|b| {
                    let label: SharedString = b.label.clone().into();
                    let color = match b.state {
                        agents::State::Blocked => alpha(chrome::WAIT, 1.0),
                        agents::State::Done => alpha(ui.accent, 1.0),
                        agents::State::Working => alpha(ui.muted, 0.85),
                        _ => alpha(ui.muted, 0.6),
                    };
                    div()
                        .id(("tab-agent", i))
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .flex_none()
                        .mr(px(2.0))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(color)
                        .tooltip(move |_w, cx| tip(cx, label.clone()))
                        .child(b.glyph)
                }))
                .children(t.split.map(|(color, _)| div().flex_none().size(px(8.0)).mr(px(1.0)).rounded(px(2.0)).bg(rgb(color))))
                .child(label_el)
                // A task's changed files, as the app's .tab-git.
                .children(t.git.clone().map(|(count, why)| {
                    div()
                        .id(("tab-git", i))
                        .role(Role::Status)
                        .aria_label(why.clone())
                        .flex_none()
                        .ml(px(5.0))
                        .px(px(4.0))
                        .rounded(px(6.0))
                        .bg(alpha(tasks::ADD, 0.18))
                        .text_color(rgb(tasks::ADD))
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .tooltip(move |_w, cx| tip(cx, why.clone()))
                        .child(count)
                }))
                .children(t.split.map(|(_, n)| {
                    let why: SharedString = format!("{n} panes — Ctrl+Shift+A to arrange").into();
                    div()
                        .id(("tab-split", i))
                        .role(Role::Status)
                        .aria_label(why.clone())
                        .flex_none()
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(if active { ui.text } else { ui.muted }))
                        .bg(alpha(ui.muted, 0.2))
                        .tooltip(move |_w, cx| tip(cx, why.clone()))
                        .child(format!("{n}"))
                }))
                .when(hide_button, |d| {
                    d.child(small(format!("tab-hide-{id}").into(), "–", "Hide tab — park it aside, still running (Ctrl+Shift+H)").on_click(cx.listener(move |ws, _e, _w, cx| {
                        cx.stop_propagation();
                        if let Some(i) = ws.tabs.iter().position(|t| t.id == id) {
                            ws.active = i;
                            trace(&format!("tabs: hide {id} by its –"));
                            ws.park_active(cx);
                        }
                    })))
                })
                .child({
                    let x = small(format!("tab-close-{id}").into(), if t.armed { "?" } else { "×" }, "Close tab — restorable from Closing soon until its timer runs out (Ctrl+Shift+W ×2)");
                    x.when(t.armed, |d| d.bg(rgb(ui.danger)).text_color(rgb(0xffffff))).on_click(cx.listener(move |ws, _e, _w, cx| {
                        cx.stop_propagation();
                        ws.tab_close_click(id, cx);
                    }))
                })
                .on_click(cx.listener(move |ws, e: &gpui::ClickEvent, _w, cx| {
                    if ws.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                        // Clicks in the field are the field's.
                    } else if e.click_count() >= 2 {
                        ws.start_rename(id, cx);
                    } else {
                        ws.activate(i, cx);
                    }
                }))
                .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| ws.open_tab_menu(i, e.position, cx)))
                // The tab occludes the row behind it (so the title bar's drag
                // area does not take its clicks), which hides the row's drop
                // from a release over a tab, and its Ctrl+wheel: the tab
                // takes both itself.
                .on_drop(cx.listener(|ws, d: &DraggedTab, _w, cx| ws.tab_dropped(d.from, cx)))
                .on_scroll(cx.listener(|ws, e: &gpui::ScrollEvent, _w, cx| ws.wheel_tab_width(e, cx)))
                .on_drag_move(cx.listener(|ws, e: &DragMoveEvent<DraggedPane>, _w, cx| {
                    let over = e.bounds.contains(&e.event.position);
                    if over && ws.pane_to_strip.is_none() {
                        ws.pane_to_strip = Some(e.drag(cx).src);
                        ws.pane_drop = None;
                        cx.notify();
                    }
                }))
                // The right edge: drag to size this tab alone, double-click
                // to give it back to the setting (the app's .tab-resize).
                .child(
                    div()
                        .id(("tab-resize", i))
                        .role(Role::Splitter)
                        .aria_label("Drag to resize this tab — double-click to reset")
                        .flex_none()
                        .self_stretch()
                        .w(px(7.0))
                        .ml(px(-2.0))
                        .mr(px(-6.0))
                        .cursor_col_resize()
                        .hover(move |s| s.bg(alpha(ui.accent, 0.6)))
                        .tooltip(|_w, cx| tip(cx, "Drag to resize this tab — double-click to reset"))
                        .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |ws, e: &gpui::ClickEvent, _w, cx| {
                            cx.stop_propagation();
                            if e.click_count() >= 2 && ws.tab_widths.remove(&id).is_some() {
                                save_tab_widths(&ws.tab_widths);
                                trace(&format!("tabs: {id} back to the setting"));
                                cx.notify();
                            }
                        }))
                        .on_drag(DraggedEdge(id), |_d, _at, _w, cx| cx.new(|_| EdgeGhost)),
                )
                .on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedEdge>, _w, cx| {
                    if e.drag(cx).0 != id {
                        return;
                    }
                    let w = (f32::from(e.event.position.x - e.bounds.left())).round().clamp(TAB_W_MIN, TAB_W_MAX);
                    if ws.tab_widths.get(&id) != Some(&w) {
                        ws.tab_widths.insert(id, w);
                        ws.widths_dirty = true;
                        cx.notify();
                    }
                }))
                .when(merge == Some(i), |d| d.bg(alpha(theme.accent, 0.22)).border_2().border_color(rgb(theme.accent)))
                .on_drag(DraggedTab { from: i, title }, |d, _at, _w, cx| {
                    trace(&format!("tabs: drag {}", d.from));
                    cx.new(|_| TabGhost(d.title.clone()))
                })
                .on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedTab>, _w, cx| {
                    // Every tab hears every move, with its own bounds: the
                    // one under the pointer sets the spot, and the one it
                    // has just left clears it.
                    let (b, at) = (e.bounds, e.event.position);
                    // The middle of another tab means "combine", its ends
                    // "insert here", as the app's beginPointerDrag.
                    let from = e.drag(cx).from;
                    let middle = b.contains(&at) && from != i && {
                        let f = (f32::from(at.x) - f32::from(b.left())) / f32::from(b.size.width);
                        (f - 0.5).abs() < 0.2
                    };
                    if middle {
                        if ws.merge_into != Some(i) {
                            trace(&format!("tabs: drag over {i} to merge"));
                            ws.merge_into = Some(i);
                            ws.drop_spot = None;
                            cx.notify();
                        }
                        return;
                    }
                    if ws.merge_into == Some(i) {
                        ws.merge_into = None;
                        cx.notify();
                    }
                    let over = b.contains(&at).then(|| tabs::spot_over(i, f32::from(at.x), f32::from(b.left()), f32::from(b.right())));
                    let next = match over {
                        Some(s) => Some(s),
                        None if ws.drop_spot.is_some_and(|s| s.target == Some(i)) => None,
                        None => return,
                    };
                    if ws.drop_spot != next {
                        trace(&format!("tabs: drag over {next:?}"));
                        ws.drop_spot = next;
                        cx.notify();
                    }
                }));
            chip.into_iter().chain(std::iter::once(tab_el.into_any_element())).collect::<Vec<_>>()
        })).children(overflow_chip);
        // A title-bar button: the app's icon, its title as the tooltip.
        let button = |icon: chrome::Icon, id: &'static str, label: SharedString, tip_text: SharedString| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .occlude()
                .flex_none()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.0))
                .rounded(px(6.0))
                .text_color(rgb(ui.muted))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(ui.panel)).text_color(rgb(ui.text)))
                .tooltip(move |_w, cx| tip(cx, tip_text.clone()))
                .child(svg().path(icon.path()).size(px(16.0)).text_color(rgb(ui.muted)))
        };
        let b = |icon: chrome::Icon, id: &'static str| button(icon, id, icon.tooltip().into(), icon.tooltip().into());
        // The window's own: Windows answers them (snap layouts on Max).
        let control = |icon: chrome::Icon, id: &'static str, area: gpui::WindowControlArea| {
            let close = icon == chrome::Icon::Close;
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(icon.tooltip())
                .occlude()
                .window_control_area(area)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(40.0))
                .h_full()
                .text_color(rgb(ui.muted))
                .hover(move |s| if close { s.bg(rgb(0xe81123)).text_color(rgb(0xffffff)) } else { s.bg(alpha(ui.text, 0.12)).text_color(rgb(ui.text)) })
                .tooltip(move |_w, cx| tip(cx, icon.tooltip()))
                .child(svg().path(icon.path()).size(px(16.0)).text_color(rgb(ui.muted)))
        };
        let pills: Vec<(SharedString, u32)> = self.parked.iter().map(|p| (p.title.clone(), layout::leaves(&p.tree)[0])).collect();
        let pill_armed = self.pill_armed.filter(|(_, at)| at.elapsed() < PILL_ARM).map(|(i, _)| i);
        // Past two, the pills would crowd the strip: one chip lists them,
        // as the app's "◌ N hidden ⌄".
        let hidden_chip = (pills.len() > 2).then(|| {
            let rows = pills.clone();
            div()
                .id("hidden-chip")
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{} hidden sessions", pills.len())))
                .occlude()
                .flex_none()
                .px(px(8.0))
                .py(px(4.0))
                .rounded_full()
                .border_1()
                .border_color(rgb(ui.border2))
                .bg(alpha(ui.text, 0.06))
                .text_color(rgb(ui.muted))
                .text_size(px(11.0))
                .cursor_pointer()
                .child(format!("◌ {} hidden ⌄", pills.len()))
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    let mut items = Vec::new();
                    for (title, id) in &rows {
                        items.push((title.to_string(), MenuAction::SideRestore(*id, sidebar::State::Hidden)));
                    }
                    items.push((String::new(), MenuAction::Sep));
                    for (title, id) in &rows {
                        items.push((format!("Kill {title}"), MenuAction::KillSession(*id)));
                    }
                    trace(&format!("hidden: menu {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
                    let pane = ws.tabs.get(ws.active).map(|t| t.focused).unwrap_or(0);
                    ws.menu = Some(Menu { pane, at: e.position, items, sel: 0, note: None, armed: None });
                    cx.notify();
                }))
        });
        let pill_row = if pills.len() > 2 { Vec::new() } else { pills };
        let pill_row = pill_row.into_iter().enumerate().map(|(i, (title, sid))| {
            let armed = pill_armed == Some(i);
            div()
                .id(("pill", i))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("Parked: {title}")))
                .occlude()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .h(px(22.0))
                .pl(px(10.0))
                .pr(px(4.0))
                .whitespace_nowrap()
                .rounded_full()
                .border_1()
                .border_dashed()
                .border_color(rgb(ui.border2))
                .text_color(rgb(ui.muted))
                .text_size(px(11.0))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(ui.panel)).text_color(rgb(ui.text)))
                .tooltip(move |_w, cx| tip(cx, "Restore hidden session"))
                .child(div().max_w(px(120.0)).overflow_hidden().text_ellipsis().child(title))
                .child(
                    div()
                        .id(("pill-kill", i))
                        .role(Role::Button)
                        .aria_label(if armed { "Kill session — click again" } else { "Kill session (click twice)" })
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_full()
                        .when(armed, |d| d.bg(rgb(ui.border2)).text_color(rgb(ui.text)))
                        .hover(move |s| s.bg(rgb(ui.border2)).text_color(rgb(ui.text)))
                        .tooltip(|_w, cx| tip(cx, "Kill session (click twice)"))
                        .child(if armed { "?" } else { "×" })
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            cx.stop_propagation();
                            if ws.pill_armed.is_some_and(|(at, when)| at == i && when.elapsed() < PILL_ARM) {
                                ws.pill_armed = None;
                                trace(&format!("pill: killed {sid}"));
                                ws.kill_session(sid, cx);
                            } else {
                                ws.pill_armed = Some((i, Instant::now()));
                                trace(&format!("pill: armed {sid}"));
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(PILL_ARM).await;
                                    let _ = this.update(cx, |_ws, cx| cx.notify());
                                })
                                .detach();
                                cx.notify();
                            }
                        })),
                )
                .on_click(cx.listener(move |ws, _e, _w, cx| ws.unpark(i, cx)))
        });
        // While remote control is on, the strip says so: the badge is the
        // warning that a port onto these shells is open. A click opens its
        // setting.
        let badge = remotectl::badge(&mux::read_config(), &self.remote_status).map(|(text, level, title)| {
            let color = match level {
                "watched" => rgb(0xe06c75),
                "wide" => rgb(0xd19a66),
                _ => rgb(theme.accent),
            };
            div()
                .id("remote-badge")
                .role(Role::Button)
                .aria_label(SharedString::from(text.clone()))
                .occlude()
                .tooltip(move |_w, cx| tip(cx, title.clone()))
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.0))
                .px(px(8.0))
                .rounded_full()
                .border_1()
                .border_color(color)
                .text_color(color)
                .text_size(px(11.0))
                .cursor_pointer()
                .child(text)
                .on_click(cx.listener(|ws, _e, window, cx| {
                    ws.open_settings(window, cx);
                    if let Some(p) = ws.settings.as_mut() {
                        p.jump = Some("Remote control");
                    }
                }))
        });
        // The gear's dot: absolutely placed, so it moves nothing.
        let dot = updates::reminds(self.update.as_ref(), &mux::read_config());
        let gear_label: SharedString = match (&self.update, dot) {
            (Some(v), true) => format!("Settings — version {} is available", v.version).into(),
            _ => "Settings".into(),
        };
        let gear_tip: SharedString = match (&self.update, dot) {
            (Some(v), true) => format!("Version {} is available — click to see it, or to clear this dot", v.version).into(),
            _ => "Settings".into(),
        };
        let to_strip = self.pane_to_strip.is_some() && cx.has_active_drag();
        let elevated = mux::channel() == mux::ELEVATED_CHANNEL;
        div()
            .id("title-bar")
            .relative()
            // A pane let go over the strip is taken in the window's own
            // mouse-up (render's strip_drop): the strip's empty stretch is
            // the window's drag area, which gpui leaves to Windows, so no
            // element there counts as under the pointer to take a drop.
            .on_drag_move(cx.listener(|ws, e: &DragMoveEvent<DraggedPane>, _w, cx| {
                let over = e.bounds.contains(&e.event.position);
                if over != ws.pane_to_strip.is_some() {
                    ws.pane_to_strip = over.then(|| e.drag(cx).src);
                    if over {
                        ws.pane_drop = None;
                    }
                    trace(&format!("panes: drag over the strip {over}"));
                    cx.notify();
                }
            }))
            .when(to_strip, |d| {
                d.child(div().absolute().top_0().left_0().size_full().rounded(px(4.0)).bg(alpha(theme.accent, 0.22)).border_2().border_color(rgb(theme.accent)))
            })
            .window_control_area(gpui::WindowControlArea::Drag)
            .flex()
            .flex_row()
            .flex_none()
            .items_end()
            .gap(px(4.0))
            .h(px(if maximized { 30.0 } else { 36.0 }))
            .pl(px(8.0))
            .bg(strip_bg)
            .text_size(px(12.0))
            // An elevated window says so in the one strip always shown: a
            // word and an accent, as the app's .admin-badge, since a colour
            // alone is no use to somebody who cannot see it.
            .when(elevated, |d| {
                d.child(div().absolute().top_0().left_0().right_0().h(px(2.0)).bg(rgb(theme.danger))).child(
                    div()
                        .id("admin-badge")
                        .role(Role::Status)
                        .aria_label("ADMIN — This window is running as administrator. Everything opened here is too.")
                        .flex_none()
                        .ml(px(2.0))
                        .mr(px(6.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(rgb(theme.danger))
                        .text_color(rgb(0xffffff))
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .tooltip(|_w, cx| tip(cx, "This window is running as administrator. Everything opened here is too."))
                        .child("ADMIN"),
                )
            })
            .child(div().h_full().flex().items_center().child(b(chrome::Icon::Sidebar, "sidebar-button").on_click(cx.listener(|ws, _e, _w, cx| ws.toggle_sidebar(cx)))))
            // The sidebar lists the tabs and the parked ones: the strip
            // keeps neither while it shows, as the app's.
            .when(self.sidebar_on, |d| d.child(div().flex_1().h_full()))
            .when(!self.sidebar_on, |d| d.child(tab_row))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(4.0))
                    .h_full()
                    .when(!self.sidebar_on, |d| d.children(pill_row).children(hidden_chip))
                    .children(badge)
                    .child(
                        b(chrome::Icon::NewTab, "newtab-button")
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| ws.new_shell_menu(e.position, cx)))
                            .on_mouse_down(gpui::MouseButton::Right, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| ws.new_shell_menu(e.position, cx))),
                    )
                    .child(
                        b(chrome::Icon::Split, "split-button")
                            .on_click(cx.listener(|ws, _e, _w, cx| ws.split(layout::Dir::Row, cx)))
                            .on_mouse_down(gpui::MouseButton::Right, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| ws.split_menu(e.position, cx))),
                    )
                    .child(b(chrome::Icon::Restore, "restore-button").on_click(cx.listener(|ws, _e, _w, cx| ws.open_restore_menu(cx))))
                    .child(button(chrome::Icon::History, "history-button", "History".into(), chrome::Icon::History.tooltip().into()).on_click(cx.listener(|ws, _e, window, cx| {
                        if ws.history.is_some() {
                            ws.close_history(cx);
                        } else {
                            ws.open_history(window, cx);
                        }
                    })))
                    .child(button(chrome::Icon::Shortcuts, "shortcuts-button", "Keyboard shortcuts".into(), chrome::Icon::Shortcuts.tooltip().into()).on_click(cx.listener(|ws, _e, _w, cx| {
                        ws.shortcuts_bubble = false;
                        if ws.shortcuts_open {
                            ws.close_overlays(cx);
                        } else {
                            ws.shortcuts_open = true;
                            trace("overlay: shortcuts");
                            cx.notify();
                        }
                    })))
                    .child(
                        button(chrome::Icon::Settings, "settings-gear", gear_label, gear_tip)
                            .when(dot, |d| d.child(div().absolute().top(px(3.0)).right(px(3.0)).size(px(7.0)).rounded_full().bg(rgb(theme.accent))))
                            .on_click(cx.listener(|ws, _e, window, cx| {
                                if ws.settings.is_some() {
                                    ws.close_settings(cx);
                                } else {
                                    ws.open_settings(window, cx);
                                    // With the dot, straight to what it is about.
                                    let target = settings::gear_target(updates::reminds(ws.update.as_ref(), &mux::read_config()));
                                    if let Some(p) = ws.settings.as_mut() {
                                        p.jump = target;
                                    }
                                }
                            })),
                    )
                    .child(b(chrome::Icon::Zen, "zen-button").on_click(cx.listener(|ws, _e, window, cx| ws.toggle_zen(window, cx)))),
            )
            // The grip: a handle on the window that is always there, however
            // full the strip gets.
            .child(
                div()
                    .id("win-grip")
                    .role(Role::Button)
                    .aria_label("Drag to move the window")
                    .occlude()
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .flex_none()
                    .w(px(22.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .gap(px(3.0))
                    .tooltip(move |_w, cx| tip(cx, "Drag to move the window"))
                    .children((0..3).map(|_| div().flex().flex_row().gap(px(3.0)).children((0..2).map(|_| div().size(px(2.0)).rounded_full().bg(alpha(ui.muted, 0.6)))))),
            )
            .child(control(chrome::Icon::Min, "win-min", gpui::WindowControlArea::Min))
            .child(control(chrome::Icon::Max, "win-max", gpui::WindowControlArea::Max))
            .child(control(chrome::Icon::Close, "win-close", gpui::WindowControlArea::Close))
            .into_any_element()
    }

    fn close_overlays(&mut self, cx: &mut Context<Self>) {
        if self.arranging || self.shortcuts_open {
            trace(&format!("overlay: closed{}", if self.arranging { " arrange" } else { " shortcuts" }));
        }
        self.arranging = false;
        self.shortcuts_open = false;
        self.refocus = true;
        cx.notify();
    }

    fn resize_split(&mut self, tab: u32, path: &[bool], ratio: f32, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.layout = layout::set_ratio(&t.layout, path, ratio);
            cx.notify();
        }
    }

    /// Close = the daemon's soft kill, of the focused pane: it goes, the
    /// shell lives out its grace window and can be restored. The daemon
    /// tells the attached connection "exit", which ends its stream.
    fn close_active(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.tabs.get(self.active).map(|t| t.focused) else { return };
        if self.close_keys.press(id, Instant::now()) {
            self.successor_if_last(&[id], cx);
            self.shut_pane(id, cx);
        } else {
            // Show the tab waiting for its second press, and stop showing it
            // once the window for that has passed.
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(keys::CLOSE_WINDOW).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let (ctrl, shift, alt) = (k.modifiers.control, k.modifiers.shift, k.modifiers.alt);
        let n = self.tabs.len();
        let split_tab = self.tabs.get(self.active).is_some_and(|t| layout::leaves(&t.layout).len() > 1);
        let arrow = |key: &str| match key {
            "left" => Some(layout::Towards::Left),
            "right" => Some(layout::Towards::Right),
            "up" => Some(layout::Towards::Up),
            "down" => Some(layout::Towards::Down),
            _ => None,
        };
        // The summon hotkey's Set: the next combination is the key, whatever
        // else it would do (as the app's capture listener, which takes the
        // key before anything else sees it). Esc stops without one.
        if self.settings.as_ref().is_some_and(|p| p.hotkey_capture) {
            if k.key == "escape" {
                if let Some(p) = self.settings.as_mut() {
                    p.hotkey_capture = false;
                }
                trace("settings: hotkey not capturing");
            } else if let Some(combo) = summon::accelerator(ctrl, alt, shift, k.modifiers.platform, &k.key) {
                if let Some(p) = self.settings.as_mut() {
                    p.hotkey_capture = false;
                }
                self.set_hotkey(Some(combo), cx);
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // The close dialog: Enter takes the highlighted choice, Esc stays.
        if let Some(ask) = self.close_ask.as_ref() {
            match k.key.as_str() {
                "enter" => {
                    let def = ask.def;
                    self.answer_close(Some(def), window, cx);
                }
                "escape" => self.answer_close(None, window, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        // The badge picker: its search takes the keys; Enter takes the
        // first choice left (or the typed text), Esc closes it.
        if let Some((id, f)) = self.badge_pick.as_mut() {
            let id = *id;
            match k.key.as_str() {
                "escape" => {
                    self.badge_pick = None;
                    self.refocus = true;
                    trace("badges: picker closed");
                }
                "enter" => {
                    let q = f.text().trim().to_string();
                    let full = self.badges.get(&id).is_some_and(|l| l.len() >= badges::MAX);
                    if !full {
                        match badges::matching(&q).first() {
                            Some((e, _)) => self.add_badge(id, e),
                            None if !q.is_empty() => {
                                self.add_badge(id, &q);
                                if let Some((_, f)) = self.badge_pick.as_mut() {
                                    f.set("");
                                }
                            }
                            None => {}
                        }
                    }
                }
                _ => {
                    f.key(k, field::clip(cx));
                    self.blink_reset();
                }
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // A paste being shown: Enter pastes it, Esc leaves it, and
        // nothing else gets through, as the app's dialog.
        if self.paste_ask.is_some() {
            match k.key.as_str() {
                "enter" => self.answer_paste(true, cx),
                "escape" => self.answer_paste(false, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        // The status panel: Esc puts it away, as the app's.
        if self.status_open.is_some() && k.key == "escape" {
            self.status_open = None;
            trace("status: detail None (Esc)");
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.clip_view.is_some() && k.key == "escape" {
            self.clip_view = None;
            self.refocus = true;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // The themes offer: Enter or Esc is "Not now", as the app's.
        if self.themes_offer && self.prompt.is_none() {
            if matches!(k.key.as_str(), "escape" | "enter") {
                self.answer_themes(false, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(p) = self.prompt.as_mut() {
            let count = p.rows.len() + 2;
            match k.key.as_str() {
                "escape" => self.finish_prompt(false, cx),
                "enter" => self.finish_prompt(true, cx),
                "up" => {
                    p.sel = (p.sel + count - 1) % count;
                    cx.notify();
                }
                "down" => {
                    p.sel = (p.sel + 1) % count;
                    cx.notify();
                }
                "space" => {
                    let n = p.rows.len();
                    match p.sel {
                        s if s < n => p.ticked[s] = !p.ticked[s],
                        s if s == n => p.close_rest = !p.close_rest,
                        _ => p.never = !p.never,
                    }
                    cx.notify();
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        if self.settings.is_some() {
            self.settings_key(k, ctrl, alt, cx);
            cx.stop_propagation();
            return;
        }
        if self.task.is_some() {
            self.task_key(k, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(page) = self.history.as_ref() {
            // Reading a transcript, everything but Esc is the viewer's.
            let reading = page.viewer.is_some() && k.key != "escape";
            if !reading {
                self.history_key(k, ctrl, alt, cx);
                cx.stop_propagation();
                return;
            }
        }
        if let Some((_, f)) = self.group_renaming.as_mut() {
            match k.key.as_str() {
                "escape" => {
                    trace("groups: rename left");
                    self.group_renaming = None;
                    self.refocus = true;
                }
                "enter" => self.commit_group_rename(cx),
                _ => {
                    f.key(k, field::clip(cx));
                    self.blink_reset();
                }
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if let Some((_, f)) = self.renaming.as_mut() {
            // The name is an input: its own keys edit it; Enter keeps it,
            // Esc leaves it as it was.
            match k.key.as_str() {
                "escape" => {
                    self.renaming = None;
                    self.refocus = true;
                }
                "enter" => self.commit_rename(cx),
                _ => {
                    f.key(k, field::clip(cx));
                    self.blink_reset();
                }
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if let Some(m) = self.menu.as_mut() {
            let count = m.items.len();
            match k.key.as_str() {
                "escape" => {
                    self.menu = None;
                    self.refocus = true;
                    cx.notify();
                }
                "up" | "down" if count > 0 => {
                    let step = if k.key == "up" { count - 1 } else { 1 };
                    for _ in 0..count {
                        m.sel = (m.sel + step) % count;
                        if !matches!(m.items[m.sel].1, MenuAction::Sep) {
                            break;
                        }
                    }
                    cx.notify();
                }
                "enter" => {
                    let i = m.sel;
                    self.menu_choose(i, cx);
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        if let Some(m) = self.restore_menu.as_mut() {
            let count = m.entries.len();
            match k.key.as_str() {
                "escape" => {
                    self.restore_menu = None;
                    trace("overlay: closed restore");
                    self.refocus = true;
                    cx.notify();
                }
                "z" if ctrl && shift => {
                    self.restore_menu = None;
                    self.refocus = true;
                    cx.notify();
                }
                "up" if count > 0 => {
                    m.sel = (m.sel + count - 1) % count;
                    m.armed = None;
                    cx.notify();
                }
                "down" if count > 0 => {
                    m.sel = (m.sel + 1) % count;
                    m.armed = None;
                    cx.notify();
                }
                "enter" => {
                    if let Some(id) = m.entries.get(m.sel).map(|e| e.id) {
                        self.restore_pick(id, cx);
                    }
                }
                "delete" => self.restore_kill(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        // An open overlay has the keyboard: nothing reaches the shell.
        if self.shortcuts_open || self.arranging {
            match k.key.as_str() {
                "escape" | "enter" => self.close_overlays(cx),
                // The key that opened the sheet closes it, as the app's toggle.
                q if self.shortcuts_open && ((ctrl && ((q == "/" && shift) || q == "?")) || (q == "f1" && !ctrl && !alt && !shift)) => {
                    trace("shortcuts: closed by its key");
                    self.close_overlays(cx);
                }
                d if self.arranging && !ctrl && !alt && d.len() == 1 && ("1"..="4").contains(&d) => {
                    self.apply_preset(layout::PRESETS[d.parse::<usize>().unwrap() - 1].0, cx);
                }
                "a" if self.arranging && ctrl && shift => self.close_overlays(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        let alternate = self.tabs.get(self.active).and_then(|t| self.panes.get(&t.focused)).is_some_and(|p| p.view.read(cx).alternate());
        if std::env::var_os("GTPROTO_TRACE_KEYS").is_some() {
            trace(&format!("key {:?} ctrl {ctrl} shift {shift} alt {alt} char {:?}", k.key, k.key_char));
        }
        let handled = match k.key.as_str() {
            "t" if ctrl && shift && !e.is_held => {
                self.new_tab(cx);
                true
            }
            "n" if ctrl && shift && !e.is_held => {
                // Another window, on a session of its own.
                match create_session(None) {
                    Ok(id) => {
                        if let Err(e) = open_workspace(vec![id], None, cx) {
                            trace(&format!("new window failed: {e}"));
                        }
                    }
                    Err(e) => trace(&format!("new window: no session: {e}")),
                }
                true
            }
            "f11" if !ctrl && !shift && !alt => {
                self.toggle_zen(window, cx);
                true
            }
            "escape" if self.zen && !ctrl && !shift && !alt => {
                self.toggle_zen(window, cx);
                true
            }
            "w" if ctrl && shift && !e.is_held => {
                self.close_active(cx);
                true
            }
            // The app's Ctrl+Shift+D: side by side. Below is Alt+Shift+-
            // for now (Windows Terminal's), since the app's Ctrl+Shift+E
            // is also the failure jump here.
            "d" if ctrl && shift && !alt && !e.is_held => {
                self.split(layout::Dir::Row, cx);
                true
            }
            // With Shift held gpui names the key by what it types, _, and
            // reports Shift as not held: it went into the character.
            k_ if !ctrl && alt && !e.is_held && (k_ == "_" || (k_ == "-" && shift)) => {
                self.split(layout::Dir::Col, cx);
                true
            }
            "m" if ctrl && shift && !alt => {
                self.toggle_zoom(cx);
                true
            }
            a if alt && !ctrl && !shift && split_tab && arrow(a).is_some() => {
                self.focus_towards(arrow(a).unwrap(), cx);
                true
            }
            a if alt && ctrl && shift && split_tab && arrow(a).is_some() => {
                self.move_towards(arrow(a).unwrap(), cx);
                true
            }
            d if alt && !ctrl && !shift && split_tab && d.len() == 1 && ("1"..="9").contains(&d) => {
                match self.numbered().get(d.parse::<usize>().unwrap() - 1).copied() {
                    Some(id) => {
                        self.focus_pane(id, cx);
                        true
                    }
                    None => false,
                }
            }
            "h" if ctrl && shift && !alt && !e.is_held => {
                self.park_active(cx);
                true
            }
            // The app's Ctrl+Shift+J: the next agent that needs you.
            "j" if ctrl && shift && !alt && !e.is_held => {
                self.jump_to_agent(cx);
                true
            }
            "z" if ctrl && shift && !alt && !e.is_held => {
                self.restore_last(cx);
                true
            }
            "s" if ctrl && shift && !alt && !e.is_held => {
                self.status_on = !self.status_on;
                let mut config = mux::read_config();
                if !config.is_object() {
                    config = serde_json::json!({});
                }
                config["status_bar"] = Value::Bool(self.status_on);
                let _ = mux::write_config(&config);
                if !self.status_on {
                    self.status_open = None;
                }
                trace(&format!("status bar: {}", if self.status_on { "on" } else { "off" }));
                cx.notify();
                true
            }
            "b" if ctrl && shift && !alt && !e.is_held => {
                self.toggle_sidebar(cx);
                true
            }
            "a" if ctrl && shift && !alt && split_tab => {
                self.arranging = true;
                self.numbers = false;
                trace("overlay: arrange");
                cx.notify();
                true
            }
            // On a tab that is not split the app's toggleArrange takes the
            // chord and does nothing; the shell does not get a ^A.
            "a" if ctrl && shift && !alt => {
                trace("keys: Ctrl+Shift+A with no split, taken");
                true
            }
            // Ctrl+Shift+/ always; gpui may name it by its character, ?.
            // F1 too, unless a full-screen program might want it.
            s if (ctrl && ((s == "/" && shift) || s == "?")) || (s == "f1" && !ctrl && !alt && !shift && !alternate) => {
                self.shortcuts_open = true;
                trace("overlay: shortcuts");
                cx.notify();
                true
            }
            "tab" if ctrl => {
                let next = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                self.activate(next, cx);
                true
            }
            d if ctrl && !shift && !alt && d.len() == 1 && ("1"..="9").contains(&d) => match tabs::for_number(n, d.parse().unwrap()) {
                Some(i) => {
                    self.activate(i, cx);
                    true
                }
                None => false,
            },
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    /// The Arrange bar: a button per preset, numbered for the keyboard.
    fn arrange_bar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let Some(t) = self.tabs.get(self.active) else { return div().into_any_element() };
        let meta = self.split_of(t);
        let tab = t.id;
        let name: SharedString = meta.as_ref().map(|m| m.name.clone()).unwrap_or_default().into();
        let color = meta.as_ref().map(|m| m.color).unwrap_or(ui.muted);
        let editing = self.renaming.as_ref().filter(|(id, _)| *id == tab).map(|(_, f)| f);
        let caret = self.blink_on();
        let button = move |id: SharedString, glyph: &'static str, label: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(5.0))
                .text_size(px(13.0))
                .text_color(rgb(ui.muted))
                .hover(move |s| s.bg(rgb(ui.hover)).text_color(rgb(ui.text)))
                .cursor_pointer()
                .tooltip(move |_w, cx| tip(cx, label))
                .child(glyph)
        };
        div()
            .absolute()
            .bottom(px(22.0))
            .left_0()
            .right_0()
            .flex()
            .flex_row()
            .justify_center()
            .child(
                div()
                    .id("arrange-bar")
                    .role(Role::Toolbar)
                    .aria_label("Arrange panes")
                    .occlude()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .max_w(self.viewport.width - px(24.0))
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .font_family("Segoe UI")
                    .child(
                        div()
                            .flex_none()
                            .px(px(4.0))
                            .py(px(2.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(rgb(ui.border2))
                            .text_size(px(9.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(color))
                            .child("SPLIT"),
                    )
                    .child(match editing {
                        Some(f) => div()
                            .id("arrange-rename")
                            .role(Role::TextInput)
                            .aria_label(SharedString::from(format!("Rename split: {}", f.text())))
                            .w(px(160.0))
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(rgb(ui.accent))
                            .text_size(px(12.0))
                            .cursor(gpui::CursorStyle::IBeam)
                            .child(f.element("", caret, field_look(ui.text, ui.accent)))
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                if let Some((_, f)) = ws.renaming.as_mut() {
                                    f.press(e.position, e.modifiers.shift, e.click_count);
                                    ws.blink_reset();
                                    cx.notify();
                                }
                            }))
                            .into_any_element(),
                        None => div()
                            .id("arrange-tab")
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("{name} — click to rename this split")))
                            .min_w(px(40.0))
                            .max_w(px(180.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .px(px(6.0))
                            .py(px(3.0))
                            .mr(px(4.0))
                            .rounded(px(4.0))
                            .border_r_1()
                            .border_color(rgb(ui.border2))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(ui.text))
                            .hover(move |s| s.bg(rgb(ui.hover)))
                            .cursor(gpui::CursorStyle::IBeam)
                            .tooltip(|_w, cx| tip(cx, "Click to rename this split"))
                            .child(name.clone())
                            .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |ws, _e, _w, cx| ws.start_rename(tab, cx)))
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex_shrink(1.0)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .mr(px(6.0))
                            .text_size(px(11.0))
                            .text_color(rgb(ui.muted))
                            .child("Drag a pane onto another — edges place it, middle swaps"),
                    )
                    .children(layout::PRESETS.iter().enumerate().map(|(i, (kind, glyph, label))| {
                        let kind = *kind;
                        button(format!("preset-{i}").into(), glyph, label).on_click(cx.listener(move |ws, _e, _w, cx| ws.apply_preset(kind, cx)))
                    }))
                    .child(
                        button("arrange-done".into(), "Done", "Finish arranging (Esc)")
                            .ml(px(4.0))
                            .border_1()
                            .border_color(rgb(ui.border2))
                            .text_color(rgb(ui.text))
                            .on_click(cx.listener(|ws, _e, _w, cx| ws.close_overlays(cx))),
                    ),
            )
            .into_any_element()
    }

    /// "Restore N terminals?": a tick box per session, the two choices
    /// about the rest, and the buttons, as the app's chooseRestore.
    fn restore_prompt(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let Some(p) = self.prompt.as_ref() else { return div().into_any_element() };
        let n = p.rows.len();
        let picked = p.ticked.iter().filter(|t| **t).count();
        let tick = |on: bool| if on { "☑" } else { "☐" };
        let line = |id: SharedString, i: usize, on: bool, name: SharedString, sub: Option<(SharedString, SharedString)>, cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::CheckBox)
                .aria_label(name.clone())
                .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                .flex()
                .flex_row()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded_md()
                .when(p.sel == i, |d| d.bg(alpha(fg, 0.12)))
                .cursor_pointer()
                .child(tick(on))
                .child(div().flex_1().child(name).children(sub.map(|(s, cwd)| {
                    // The folder in full on hover, as the app's sub.title.
                    let el = div().id(SharedString::from(format!("prompt-sub-{i}"))).text_color(alpha(fg, 0.55)).child(s);
                    if cwd.is_empty() { el } else { el.tooltip(move |_w, cx| tip(cx, cwd.clone())) }
                })))
                .on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.prompt.as_mut() {
                        let n = p.rows.len();
                        match i {
                            i if i < n => p.ticked[i] = !p.ticked[i],
                            i if i == n => p.close_rest = !p.close_rest,
                            _ => p.never = !p.never,
                        }
                        p.sel = i;
                        cx.notify();
                    }
                }))
        };
        let rows: Vec<_> = p.rows.iter().enumerate().map(|(i, r)| line(format!("prompt-row-{i}").into(), i, p.ticked[i], r.name.clone().into(), Some((r.sub.clone().into(), r.cwd.clone().into())), cx)).collect();
        let close_rest = line("prompt-close-rest".into(), n, p.close_rest, "Close the ones I don't restore".into(), None, cx);
        let never = line("prompt-never".into(), n + 1, p.never, "Don't ask again".into(), None, cx);
        let button = |id: &'static str, label: SharedString| div().id(id).role(Role::Button).aria_label(label.clone()).px(px(12.0)).py(px(4.0)).rounded_md().border_1().border_color(alpha(fg, 0.3)).cursor_pointer().child(label);
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(50.0))
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .child(
                div()
                    .id("restore-prompt")
                    .role(Role::Dialog)
                    .aria_label(SharedString::from(format!("Restore {n} terminals?")))
                    .w(px(560.0))
                    .max_h(gpui::relative(0.85))
                    .overflow_y_scroll()
                    .p(px(16.0))
                    .rounded_lg()
                    .bg(alpha(self.theme.bg, 1.0))
                    .border_1()
                    .border_color(alpha(fg, 0.25))
                    .text_color(alpha(fg, 0.95))
                    .text_size(px(12.0))
                    .child(div().text_size(px(15.0)).child(format!("Restore {n} terminals?")))
                    .child(div().mt(px(4.0)).mb(px(10.0)).text_color(alpha(fg, 0.6)).child(
                        "They are all still running. Enter restores the ticked ones; with the box below ticked, the rest are closed — untick it to leave them running in the background. Esc leaves everything and starts with none.",
                    ))
                    .children(rows)
                    .child(div().mt(px(10.0)).child(close_rest).child(never))
                    .child(
                        div()
                            .mt(px(10.0))
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .justify_end()
                            .child(button("prompt-none", "None".into()).on_click(cx.listener(|ws, _e, _w, cx| {
                                if let Some(p) = ws.prompt.as_mut() {
                                    p.ticked.iter_mut().for_each(|t| *t = false);
                                    cx.notify();
                                }
                            })))
                            .child(button("prompt-all", "All".into()).on_click(cx.listener(|ws, _e, _w, cx| {
                                if let Some(p) = ws.prompt.as_mut() {
                                    p.ticked.iter_mut().for_each(|t| *t = true);
                                    cx.notify();
                                }
                            })))
                            .child(button("prompt-go", format!("Restore {picked}").into()).on_click(cx.listener(|ws, _e, _w, cx| ws.finish_prompt(true, cx)))),
                    ),
            )
            .into_any_element()
    }

    /// What a session is called in the sidebar: its pane's name here, its
    /// kept title, or what the daemon says it is.
    fn session_name(&self, id: u32, v: &Value) -> String {
        if let Some(n) = self.names.get(&id) {
            return n.clone();
        }
        if let Some(n) = v["name"].as_str().filter(|n| !n.is_empty()) {
            return n.to_string();
        }
        if let Some(p) = self.panes.get(&id) {
            return p.title.to_string();
        }
        if let Some(t) = self.titles.get(&id) {
            return t.clone();
        }
        if v.is_null() { format!("session {id}") } else { restore::session_label(v) }
    }

    fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.settings = None;
        self.focus.clone().focus(window, cx);
        let entries = history::list();
        trace(&format!("history: open, {} transcripts", entries.len()));
        self.history = Some(HistoryPage { query: field::Field::default(), searched: String::new(), entries, shown: None, hits: HashMap::new(), open_hits: Vec::new(), searching: false, viewer: None, said: None });
        cx.notify();
    }

    fn close_history(&mut self, cx: &mut Context<Self>) {
        if self.history.take().is_some_and(|h| h.viewer.is_some()) {
            trace("history: the viewer closed with the page");
        }
        self.refocus = true;
        trace("history: closed");
        cx.notify();
    }

    fn history_key(&mut self, k: &gpui::Keystroke, _ctrl: bool, _alt: bool, cx: &mut Context<Self>) {
        let Some(page) = self.history.as_mut() else { return };
        // Reading a transcript: Esc goes back to the list; the rest is the
        // viewer's (its find, Ctrl+Shift+F).
        if page.viewer.is_some() {
            if k.key == "escape" {
                page.viewer = None;
                trace("history: back to the list");
                cx.notify();
            }
            return;
        }
        match k.key.as_str() {
            "escape" => return self.close_history(cx),
            "enter" => return self.history_search(cx),
            _ => {
                page.query.key(k, field::clip(cx));
                self.blink_at = Instant::now();
            }
        }
        cx.notify();
    }

    /// The search, as the app's: the open tabs' scrollback first, from what
    /// the window holds, then every transcript (read off the UI thread),
    /// by its folder and shell or by a line in it.
    fn history_search(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.history.as_mut() else { return };
        let needle = page.query.text().trim().to_lowercase();
        page.searched = needle.clone();
        if needle.is_empty() {
            page.shown = None;
            page.hits.clear();
            page.open_hits.clear();
            cx.notify();
            return;
        }
        let mut open_hits = Vec::new();
        for t in &self.tabs {
            for id in layout::leaves(&t.layout) {
                if let Some(p) = self.panes.get(&id) {
                    let found = history::find_hits(&p.view.read(cx).all_text(), &needle);
                    if !found.is_empty() {
                        open_hits.push((id, found));
                    }
                }
            }
        }
        let Some(page) = self.history.as_mut() else { return };
        page.open_hits = open_hits;
        page.searching = true;
        let entries = page.entries.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let n = needle.clone();
            let (shown, hits) = cx
                .background_executor()
                .spawn(async move {
                    let mut shown = Vec::new();
                    let mut hits = HashMap::new();
                    for en in &entries {
                        let mut matched = format!("{} {}", en.cwd, en.shell).to_lowercase().contains(&n);
                        if let Some(raw) = history::read(&en.stem) {
                            let found = history::find_hits(&history::to_text(&raw), &n);
                            if !found.is_empty() {
                                hits.insert(en.stem.clone(), found);
                                matched = true;
                            }
                        }
                        if matched {
                            shown.push(en.stem.clone());
                        }
                    }
                    (shown, hits)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(page) = ws.history.as_mut() {
                    if page.searched != needle {
                        return;
                    }
                    // Counts only: the query is whatever somebody typed.
                    trace(&format!("history: search found open {:?}, ended {}", page.open_hits.iter().map(|(id, _)| *id).collect::<Vec<_>>(), hits.len()));
                    page.shown = Some(shown);
                    page.hits = hits;
                    page.searching = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A transcript, in a terminal of its own that answers to nothing:
    /// what was recorded, with its colours, and a find that lands on the
    /// search's word when it was opened from a hit.
    fn open_transcript(&mut self, entry: history::Entry, primed: Option<String>, cx: &mut Context<Self>) {
        let Some(raw) = history::read(&entry.stem) else {
            trace(&format!("history: could not read {}", entry.stem));
            return;
        };
        let (tx, rx) = flume::unbounded();
        let _ = tx.send(format!("{raw}{}", history::MODE_RESET).into_bytes());
        drop(tx);
        let mut style = term_style(&self.theme);
        style.cell_veil = 1.0;
        let view = cx.new(|cx| TermView::new(Arc::new(Mutex::new(None)), rx, style, cx));
        let events = cx.subscribe(&view, move |_ws, view, e: &TermEvent, cx| {
            // The whole transcript is in once its stream ends.
            if matches!(e, TermEvent::Exited) {
                if let Some(p) = primed.as_deref() {
                    view.update(cx, |v, cx| v.find_first(p, cx));
                }
            }
        });
        trace(&format!("history: reading {} ({} bytes)", entry.stem, raw.len()));
        if let Some(page) = self.history.as_mut() {
            page.viewer = Some(HistoryViewer { entry, raw, view, _events: events });
            page.said = None;
        }
        self.refocus = true;
        cx.notify();
    }

    /// The transcript on screen saved as a file: text, every escape gone,
    /// or HTML with its colours. Where, Windows' save dialog asks.
    fn export_transcript(&mut self, html: bool, cx: &mut Context<Self>) {
        let Some(v) = self.history.as_ref().and_then(|p| p.viewer.as_ref()) else { return };
        let ext = if html { "html" } else { "txt" };
        let name = history::export_filename(v.entry.created_ms, &v.entry.shell, ext);
        let title = format!("{} · {} · {}", history::stamp(v.entry.created_ms), v.entry.shell, v.entry.cwd);
        let contents = if html { history::to_html(&v.raw, &title) } else { history::to_text(&v.raw) };
        let fixed = std::env::var_os("GTPROTO_EXPORT_DIR").map(|d| PathBuf::from(d).join(&name));
        let ask = fixed.is_none().then(|| cx.prompt_for_new_path(&history::export_dir(), Some(&name)));
        cx.spawn(async move |this, cx| {
            let path = match (fixed, ask) {
                (Some(p), _) => Some(p),
                (None, Some(rx)) => rx.await.ok().and_then(|r| r.ok()).flatten(),
                _ => None,
            };
            let Some(path) = path else { return };
            let said = match history::write_export(&path, &contents) {
                Ok(()) => format!("Saved to {}", path.display()),
                Err(e) => format!("Could not save: {e}"),
            };
            trace(&format!("history: export {ext}, {} bytes: {said}", contents.len()));
            let shown = said.clone();
            let _ = this.update(cx, |ws, cx| {
                if let Some(p) = ws.history.as_mut() {
                    p.said = Some(said);
                }
                cx.notify();
            });
            // A save says so for three seconds, then the bar is the
            // transcript's again, as the app's; a failure stays.
            if shown.starts_with("Saved to ") {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                let _ = this.update(cx, |ws, cx| {
                    if let Some(p) = ws.history.as_mut().filter(|p| p.said.as_deref() == Some(shown.as_str())) {
                        p.said = None;
                        trace("history: Saved to gone");
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn history_page(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let bg = self.theme.bg;
        let accent = self.theme.accent;
        let titles: HashMap<u32, String> = self.panes.iter().map(|(id, p)| (*id, p.title.to_string())).collect();
        let Some(page) = self.history.as_ref() else { return div().into_any_element() };
        let button = |id: &'static str, label: &'static str| {
            div().id(id).role(Role::Button).aria_label(label).px(px(9.0)).py(px(3.0)).rounded(px(4.0)).bg(alpha(fg, 0.08)).cursor_pointer().child(label)
        };
        if let Some(v) = &page.viewer {
            let title = format!("{} · {} · {}", history::stamp(v.entry.created_ms), v.entry.shell, v.entry.cwd);
            return div()
                .id("history-viewer")
                .role(Role::Dialog)
                .aria_label("Transcript")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(bg))
                .text_color(rgb(fg))
                .text_size(px(13.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(alpha(fg, 0.12))
                        .child(button("history-back", "← history").on_click(cx.listener(|ws, _e, _w, cx| {
                            if let Some(p) = ws.history.as_mut() {
                                p.viewer = None;
                            }
                            cx.notify();
                        })))
                        .child(div().flex_1().overflow_hidden().text_color(alpha(fg, 0.75)).child(page.said.clone().unwrap_or(title)))
                        .child(button("history-export-txt", "Save as text").on_click(cx.listener(|ws, _e, _w, cx| ws.export_transcript(false, cx))))
                        .child(button("history-export-html", "Save as HTML").on_click(cx.listener(|ws, _e, _w, cx| ws.export_transcript(true, cx)))),
                )
                .child(div().flex_1().min_h_0().child(v.view.clone()))
                .into_any_element();
        }

        let needle = page.searched.clone();
        // One line a search landed on, under the row it belongs to.
        let hit_row = |key: &str, j: usize, h: &history::Hit| {
            let shown = history::excerpt(h, needle.chars().count(), 96);
            div()
                .id(SharedString::from(format!("hit-{key}-{j}")))
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("Line {}: {shown}", h.line + 1)))
                .flex()
                .flex_row()
                .gap(px(10.0))
                .pl(px(18.0))
                .text_size(px(12.0))
                .cursor_pointer()
                .child(div().w(px(44.0)).flex().justify_end().text_color(alpha(fg, 0.4)).child((h.line + 1).to_string()))
                // The match marked, as the app's <mark>: from the text,
                // never from markup, since a transcript is what a program
                // printed.
                .child({
                    let lower = shown.to_lowercase();
                    let at = (!needle.is_empty()).then(|| lower.find(&needle.to_lowercase())).flatten().filter(|i| shown.is_char_boundary(*i) && shown.is_char_boundary(*i + needle.len()));
                    let line = div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().flex().flex_row().text_color(alpha(fg, 0.85));
                    match at {
                        Some(i) => {
                            let (a, rest) = shown.split_at(i);
                            let (m, b) = rest.split_at(needle.len());
                            line.child(div().flex_none().child(a.to_string()))
                                .child(div().id(SharedString::from(format!("mark-{key}-{j}"))).role(Role::Mark).aria_label(SharedString::from(m.to_string())).flex_none().rounded(px(2.0)).bg(gpui::rgba(0xffd54f55)).child(m.to_string()))
                                .child(div().min_w_0().overflow_hidden().child(b.to_string()))
                        }
                        None => line.child(shown),
                    }
                })
        };
        let more = |text: &'static str| div().pl(px(18.0)).pb(px(4.0)).text_size(px(12.0)).text_color(alpha(fg, 0.45)).child(text);
        let mut list: Vec<gpui::AnyElement> = Vec::new();
        if !needle.is_empty() && !page.open_hits.is_empty() {
            list.push(div().pt(px(10.0)).text_color(alpha(fg, 0.6)).child("Open now").into_any_element());
            for (id, found) in &page.open_hits {
                let id = *id;
                let first = found.first().map(|h| h.line).unwrap_or(0);
                list.push(
                    div()
                        .id(SharedString::from(format!("hist-open-{id}")))
                        .role(Role::ListItem)
                        .aria_label(SharedString::from(format!("Open: {}", titles.get(&id).cloned().unwrap_or_default())))
                        .flex()
                        .flex_row()
                        .gap(px(10.0))
                        .py(px(4.0))
                        .px(px(4.0))
                        .rounded(px(4.0))
                        .hover(move |s| s.bg(alpha(fg, 0.08)))
                        .cursor_pointer()
                        .child(div().flex_1().child(titles.get(&id).cloned().unwrap_or_else(|| format!("session {id}"))))
                        .child(div().text_color(rgb(accent)).child("● open"))
                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.history_go_to(id, first, cx)))
                        .into_any_element(),
                );
                for (j, h) in found.iter().enumerate() {
                    let row = h.line;
                    list.push(hit_row(&format!("open-{id}"), j, h).on_click(cx.listener(move |ws, _e, _w, cx| ws.history_go_to(id, row, cx))).into_any_element());
                }
                if found.len() >= history::MAX_HITS_PER_SESSION {
                    list.push(more("and more — switch to it and use Ctrl+Shift+F").into_any_element());
                }
            }
            list.push(div().pt(px(10.0)).text_color(alpha(fg, 0.6)).child("Ended").into_any_element());
        }
        let shown: Vec<&history::Entry> = match &page.shown {
            Some(stems) => page.entries.iter().filter(|e| stems.contains(&e.stem)).collect(),
            None => page.entries.iter().collect(),
        };
        if shown.is_empty() {
            let why = if !needle.is_empty() {
                if page.searching { "Searching…" } else { "No transcripts match that search." }
            } else if mux::read_config()["history_days"].as_u64() == Some(0) {
                "History recording is disabled (Settings → Sessions → Keep history)."
            } else {
                "No transcripts yet — history builds up as sessions run."
            };
            list.push(div().pt(px(16.0)).text_color(alpha(fg, 0.5)).child(why).into_any_element());
        }
        for en in shown {
            let when = match en.ended_ms {
                Some(end) => format!("{} → {}", history::stamp(en.created_ms), history::stamp(end)),
                None => history::stamp(en.created_ms),
            };
            let entry = en.clone();
            list.push(
                div()
                    .id(SharedString::from(format!("hist-{}", en.stem)))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("Transcript {} {} {}", when, en.shell, en.cwd)))
                    .flex()
                    .flex_row()
                    .gap(px(12.0))
                    .py(px(5.0))
                    .px(px(4.0))
                    .border_b_1()
                    .border_color(alpha(fg, 0.06))
                    .hover(move |s| s.bg(alpha(fg, 0.08)))
                    .cursor_pointer()
                    .child(div().w(px(230.0)).text_color(alpha(fg, 0.6)).child(when))
                    .child({
                        let full: SharedString = en.cwd.clone().into();
                        div().id(SharedString::from(format!("hist-cwd-{}", en.stem))).flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().tooltip(move |_w, cx| tip(cx, full.clone())).child(en.cwd.clone())
                    })
                    .child(div().w(px(90.0)).text_color(alpha(fg, 0.6)).child(en.shell.clone()))
                    .child(div().w(px(70.0)).text_color(alpha(fg, 0.5)).child(history::size(en.bytes)))
                    .when(en.ended_ms.is_none(), |d| d.child(div().text_color(rgb(accent)).child("● live")))
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.open_transcript(entry.clone(), None, cx)))
                    .into_any_element(),
            );
            if let Some(found) = page.hits.get(&en.stem).filter(|_| !needle.is_empty()) {
                // A hit opens the transcript with the search primed, so the
                // viewer lands on it rather than at the top.
                for (j, h) in found.iter().enumerate() {
                    let entry = en.clone();
                    let n = needle.clone();
                    list.push(hit_row(&en.stem, j, h).on_click(cx.listener(move |ws, _e, _w, cx| ws.open_transcript(entry.clone(), Some(n.clone()), cx))).into_any_element());
                }
                if found.len() >= history::MAX_HITS_PER_SESSION {
                    list.push(more("and more — open it and use find").into_any_element());
                }
            }
        }
        let query_field = page.query.clone();
        let query = query_field.text().to_string();
        div()
            .id("history-page")
            .font_family(ui_font(&self.theme))
            .role(Role::Dialog)
            .aria_label("History")
            .size_full()
            .flex()
            .flex_col()
            .bg(alpha(bg, 0.97))
            .text_color(rgb(fg))
            .text_size(px(13.0))
            .px(px(28.0))
            .py(px(16.0))
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_size(px(20.0)).child("History"))
                    .child(div().id("history-close").role(Role::Button).aria_label("Close (Esc)").px(px(8.0)).cursor_pointer().child("×").on_click(cx.listener(|ws, _e, _w, cx| ws.close_history(cx)))),
            )
            .child(
                div()
                    .id("history-search")
                    .role(Role::SearchInput)
                    .aria_label(SharedString::from(format!("Search transcripts: {query}")))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(alpha(accent, 0.6))
                    .bg(alpha(fg, 0.04))
                    .text_color(rgb(fg))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(query_field.element("Search transcripts… (Enter)", self.blink_on(), field_look(fg, accent)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        if let Some(p) = ws.history.as_mut() {
                            p.query.press(e.position, e.modifiers.shift, e.click_count);
                        }
                        ws.blink_at = Instant::now();
                        cx.notify();
                    })),
            )
            .child(div().id("history-list").role(Role::List).aria_label("Transcripts").flex_1().min_h_0().overflow_y_scroll().children(list))
            .into_any_element()
    }

    /// A hit in an open tab: that tab, scrolled to the line.
    fn history_go_to(&mut self, pane: u32, row: usize, cx: &mut Context<Self>) {
        self.close_history(cx);
        if let Some(i) = self.tab_of(pane) {
            self.activate(i, cx);
            if let Some(t) = self.tabs.get_mut(i) {
                t.focused = pane;
            }
        }
        if let Some(p) = self.panes.get(&pane) {
            p.view.update(cx, |v, cx| v.scroll_to_row(row, cx));
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.history = None;
        self.focus.clone().focus(window, cx);
        self.settings = Some(SettingsPage { query: field::Field::default(), editing: None, choosing: None, scroll: gpui::ScrollHandle::new(), pane: settings::GROUPS[0].0, jump: None, hotkey_capture: false, hotkey_bad: None });
        trace("settings: open");
        cx.notify();
    }

    /// A row's field takes the keyboard (from the search, or another row,
    /// which is saved first).
    fn start_setting_edit(&mut self, key: &'static str, f: field::Field, cx: &mut Context<Self>) {
        self.commit_setting_edit(cx);
        if let Some(p) = self.settings.as_mut() {
            trace(&format!("settings: editing {key}"));
            p.editing = Some((key, f));
        }
        self.blink_at = Instant::now();
        cx.notify();
    }

    fn setting_field_press(&mut self, e: &gpui::MouseDownEvent, cx: &mut Context<Self>) {
        if let Some((_, f)) = self.settings.as_mut().and_then(|p| p.editing.as_mut()) {
            f.press(e.position, e.modifiers.shift, e.click_count);
        }
        self.blink_at = Instant::now();
        cx.notify();
    }

    /// A row's field loses the keyboard: what it holds is saved, as the
    /// app's input saves on change (blur), unless nothing was changed.
    /// "Browse…": the system's picker, a file or a folder, and the choice
    /// set as if typed. GTPROTO_BROWSE answers in its place, for the checks.
    fn browse(&mut self, row: &'static settings::Row, dirs: bool, cx: &mut Context<Self>) {
        self.commit_setting_edit(cx);
        trace(&format!("settings: browse for {}", row.key));
        if let Ok(path) = std::env::var("GTPROTO_BROWSE") {
            trace(&format!("settings: browsed {} {path:?}", row.key));
            return self.set_setting(row, &path, cx);
        }
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions { files: !dirs, directories: dirs, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else { return };
            let _ = this.update(cx, |ws, cx| {
                trace(&format!("settings: browsed {} {path:?}", row.key));
                ws.set_setting(row, &path, cx);
            });
        })
        .detach();
    }

    /// A change to the templates or workspaces, written at once, as the
    /// app's saveConfig after each field.
    fn edit_presets(&mut self, change: impl FnOnce(&Value) -> Value, cx: &mut Context<Self>) {
        let config = change(&mux::read_config());
        if let Err(e) = mux::write_config(&config) {
            trace(&format!("settings: could not save: {e}"));
            return;
        }
        trace(&format!("settings: templates = {}; workspaces = {}", config.get("templates").unwrap_or(&Value::Null), config.get("workspaces").unwrap_or(&Value::Null)));
        trace(&format!("settings: status_items = {}; status_perf = {}; status_custom = {}", config.get("status_items").unwrap_or(&Value::Null), config.get("status_perf").unwrap_or(&Value::Null), config.get("status_custom").unwrap_or(&Value::Null)));
        trace(&format!("settings: theme = {}; custom_themes = {}", config.get("theme").unwrap_or(&Value::Null), config.get("custom_themes").unwrap_or(&Value::Null)));
        // A theme's colours, the bar's items: applied at once, as the app's
        // saveConfig then registerCustomThemes and applyStatusBar.
        self.apply_config(cx);
    }

    /// A template's folder, from the picker ("…"), as the app's browseInto.
    fn browse_template(&mut self, i: usize, cx: &mut Context<Self>) {
        self.commit_setting_edit(cx);
        trace(&format!("settings: browse for template {i}"));
        if let Ok(path) = std::env::var("GTPROTO_BROWSE") {
            trace(&format!("settings: browsed template {i} {path:?}"));
            return self.edit_presets(|c| presets::set_template(c, i, "cwd", &path), cx);
        }
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else { return };
            let _ = this.update(cx, |ws, cx| {
                trace(&format!("settings: browsed template {i} {path:?}"));
                ws.edit_presets(|c| presets::set_template(c, i, "cwd", &path), cx);
            });
        })
        .detach();
    }

    /// "Save shortcut…": where, from the save dialog (GTPROTO_SAVE answers
    /// in its place, for the checks), then the .lnk, as the app's.
    fn save_workspace_shortcut(&mut self, i: usize, name: String, cx: &mut Context<Self>) {
        let key = presets::key(format!("ws:{i}:save"));
        let write = move |ws: &mut Self, path: String, cx: &mut Context<Self>| {
            let r = presets::create_shortcut(&path, &name);
            trace(&format!("settings: shortcut {path:?}: {}", r.as_ref().map(|_| "saved".to_string()).unwrap_or_else(|e| e.trim().to_string())));
            ws.saved = Some((key, r.is_ok(), Instant::now()));
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1550)).await;
                let _ = this.update(cx, |_ws, cx| cx.notify());
            })
            .detach();
        };
        if let Ok(path) = std::env::var("GTPROTO_SAVE") {
            return write(self, path, cx);
        }
        let dir = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Desktop");
        let named = self.workspace_name(i);
        let suggest = format!("{}.lnk", if named.trim().is_empty() { "workspace" } else { named.trim() });
        let asked = cx.prompt_for_new_path(&dir, Some(&suggest));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let _ = this.update(cx, |ws, cx| write(ws, path.display().to_string(), cx));
        })
        .detach();
    }

    fn workspace_name(&self, i: usize) -> String {
        mux::read_config()["workspaces"][i]["name"].as_str().unwrap_or_default().to_string()
    }

    /// "Browse counters…": the objects, off the window's thread (PDH can
    /// take a moment), with Processor picked when there is one.
    fn open_perf_browser(&mut self, cx: &mut Context<Self>) {
        self.commit_setting_edit(cx);
        self.perf_browser = Some(PerfBrowser { note: "Loading objects…".into(), ..Default::default() });
        trace("settings: counter browser open");
        cx.notify();
        let task = cx.background_executor().spawn(async { status::perf_objects() });
        cx.spawn(async move |this, cx| {
            let objects = task.await;
            let _ = this.update(cx, |ws, cx| {
                let Some(b) = ws.perf_browser.as_mut() else { return };
                match objects {
                    Ok(o) if !o.is_empty() => {
                        b.note = format!("{} objects. Pick an object, then an instance and counter.", o.len());
                        let first = if o.iter().any(|x| x == "Processor") { "Processor".to_string() } else { o[0].clone() };
                        trace(&format!("settings: counter browser: {} objects", o.len()));
                        b.objects = o;
                        ws.perf_pick_object(first, cx);
                    }
                    Ok(_) => b.note = "Could not enumerate counters: none found".into(),
                    Err(e) => b.note = format!("Could not enumerate counters: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// An object picked: its counters and instances, _Total when it has one.
    fn perf_pick_object(&mut self, object: String, cx: &mut Context<Self>) {
        let Some(b) = self.perf_browser.as_mut() else { return };
        b.object = object.clone();
        b.counters.clear();
        b.instances.clear();
        b.counter.clear();
        b.instance.clear();
        cx.notify();
        let task = cx.background_executor().spawn(async move { status::perf_items(&object) });
        cx.spawn(async move |this, cx| {
            let items = task.await;
            let _ = this.update(cx, |ws, cx| {
                let Some(b) = ws.perf_browser.as_mut() else { return };
                let (counters, instances) = items.unwrap_or_default();
                b.instance = if instances.iter().any(|i| i == "_Total") { "_Total".into() } else { String::new() };
                b.counter = counters.first().cloned().unwrap_or_default();
                b.counters = counters;
                b.instances = instances;
                trace(&format!("settings: counter browser: {} has {} counters, {} instances; path {:?}", b.object, b.counters.len(), b.instances.len(), statusedit::compose_path(&b.object, &b.instance, &b.counter)));
                cx.notify();
            });
        })
        .detach();
    }

    /// Custom themes, as the app's row under Theme.
    #[allow(clippy::too_many_arguments)]
    fn custom_theme_rows(&self, query: &str, fg: u32, bg: u32, accent: u32, editing: Option<&(&'static str, field::Field)>, choosing: Option<&'static str>, caret: bool, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let q = query.trim().to_lowercase();
        let title = "Custom themes";
        if !(q.is_empty() || title.to_lowercase().contains(&q) || settings::description(title).to_lowercase().contains(&q)) {
            return Vec::new();
        }
        let config = mux::read_config();
        let in_use = config["theme"].as_str().unwrap_or("plain").to_string();
        let mut block = div().flex().flex_col().gap(px(6.0));
        for (i, ct) in config["custom_themes"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
            let who = format!("Custom theme {}", i + 1);
            let (cbg, cfg, cac) = themeedit::colours(&config, i);
            let base = ct["base"].as_str().unwrap_or("one-dark").to_string();
            let base_label = themes::builtin().iter().find(|d| d.key == base).map(|d| d.label.clone()).unwrap_or(base.clone());
            let bkey = presets::key(format!("ct:{i}:base"));
            let open = choosing == Some(bkey);
            let mut line = div().flex().flex_row().flex_wrap().items_center().gap(px(4.0));
            line = line.child(self.list_field(presets::key(format!("ct:{i}:name")), &who, "Name", ct["name"].as_str().unwrap_or_default().to_string(), 140.0, editing, caret, fg, accent, cx));
            line = line.child(list_pill(SharedString::from(format!("set-ct-{i}-base")), format!("{base_label}  ▾"), format!("{who}: base: {base_label}"), open, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                if let Some(p) = ws.settings.as_mut() {
                    p.choosing = if p.choosing == Some(bkey) { None } else { Some(bkey) };
                }
                cx.notify();
            })));
            for (field, label, value) in [("bg", "Background color", cbg), ("fg", "Text color", cfg), ("accent", "Accent color", cac)] {
                let swatch = themes::hex(&value).unwrap_or(0);
                line = line.child(div().w(px(14.0)).h(px(14.0)).rounded(px(3.0)).border_1().border_color(alpha(fg, 0.4)).bg(rgb(swatch)));
                line = line.child(self.list_field(presets::key(format!("ct:{i}:{field}")), &who, label, value, 80.0, editing, caret, fg, accent, cx));
            }
            let key = format!("custom-{i}");
            let active = in_use == key;
            line = line.child(list_pill(SharedString::from(format!("set-ct-{i}-use")), if active { "Active" } else { "Use" }.into(), format!("{who}: {}", if active { "Active" } else { "Use" }), active, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                ws.commit_setting_edit(cx);
                ws.edit_presets(|c| themeedit::use_theme(c, i), cx);
            })));
            line = line.child(list_pill(SharedString::from(format!("set-ct-{i}-del")), "✕".into(), format!("Remove custom theme {}", i + 1), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                ws.commit_setting_edit(cx);
                ws.edit_presets(|c| themeedit::remove(c, i), cx);
            })));
            block = block.child(line);
            if open {
                block = block.child(div().flex().flex_row().flex_wrap().gap(px(4.0)).p(px(6.0)).rounded(px(5.0)).bg(rgb(bg)).border_1().border_color(alpha(fg, 0.2)).children(themes::builtin().iter().map(|d| {
                    let on = d.key == base;
                    let v = d.key.clone();
                    list_pill(SharedString::from(format!("set-ct-{i}-base-{}", d.key)), d.label.clone(), format!("{who}: base: {}{}", d.label, if on { " (chosen)" } else { "" }), on, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                        if let Some(p) = ws.settings.as_mut() {
                            p.choosing = None;
                        }
                        let v = v.clone();
                        ws.edit_presets(|c| themeedit::set(c, i, "base", &v), cx);
                    }))
                })));
            }
        }
        block = block.child(div().flex().child(list_pill("set-ct-add".into(), "+ New theme from current".into(), "+ New theme from current".into(), false, fg, accent).on_click(cx.listener(|ws, _e, _w, cx| {
            ws.commit_setting_edit(cx);
            ws.edit_presets(themeedit::add_from_current, cx);
        }))));
        vec![(title, list_row(title, fg, block.into_any_element()))]
    }

    /// The status bar's Items, Performance counters and Command items, as
    /// the app's rows under Status bar.
    #[allow(clippy::too_many_arguments)]
    fn status_list_rows(&self, query: &str, fg: u32, bg: u32, accent: u32, editing: Option<&(&'static str, field::Field)>, choosing: Option<&'static str>, caret: bool, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let config = mux::read_config();
        let q = query.trim().to_lowercase();
        let wants = |title: &str| q.is_empty() || title.to_lowercase().contains(&q) || settings::description(title).to_lowercase().contains(&q);
        let mut out = Vec::new();
        let choices = statusedit::choices(&config);

        if wants("Items") {
            let ids = status::item_ids(&config);
            let mut block = div().flex().flex_col().gap(px(6.0));
            for (i, id) in ids.iter().enumerate() {
                let who = format!("Item {}", i + 1);
                let label = choices.iter().find(|(c, _)| c == id).map(|(_, l)| l.clone()).unwrap_or(id.clone());
                let key = presets::key(format!("sitem:{i}"));
                let open = choosing == Some(key);
                let mut line = div().flex().flex_row().items_center().gap(px(4.0));
                line = line.child(list_pill(SharedString::from(format!("set-sitem-{i}")), format!("{label}  ▾"), format!("{who}: {label}"), open, fg, accent).min_w(px(200.0)).on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_mut() {
                        p.choosing = if p.choosing == Some(key) { None } else { Some(key) };
                    }
                    cx.notify();
                })));
                let last = ids.len() - 1;
                line = line.child(list_pill(SharedString::from(format!("set-sitem-{i}-up")), "↑".into(), format!("{who}: Move left along the bar"), false, fg, accent).when(i == 0, |d| d.opacity(0.35)).on_click(cx.listener(move |ws, _e, _w, cx| ws.edit_presets(|c| statusedit::move_item(c, i, i as isize - 1), cx))));
                line = line.child(list_pill(SharedString::from(format!("set-sitem-{i}-down")), "↓".into(), format!("{who}: Move right along the bar"), false, fg, accent).when(i == last, |d| d.opacity(0.35)).on_click(cx.listener(move |ws, _e, _w, cx| ws.edit_presets(|c| statusedit::move_item(c, i, i as isize + 1), cx))));
                line = line.child(list_pill(SharedString::from(format!("set-sitem-{i}-del")), "✕".into(), format!("{who}: Remove from the bar"), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| ws.edit_presets(|c| statusedit::remove_item(c, i), cx))));
                block = block.child(line);
                if open {
                    block = block.child(div().flex().flex_row().flex_wrap().gap(px(4.0)).p(px(6.0)).rounded(px(5.0)).bg(rgb(bg)).border_1().border_color(alpha(fg, 0.2)).children(choices.iter().cloned().map(|(v, l)| {
                        let on = v == *id;
                        list_pill(SharedString::from(format!("set-sitem-{i}-{v}")), l.clone(), format!("{who}: {l}{}", if on { " (chosen)" } else { "" }), on, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.choosing = None;
                            }
                            let v = v.clone();
                            ws.edit_presets(|c| statusedit::set_item(c, i, &v), cx);
                        }))
                    })));
                }
            }
            block = block.child(div().flex().child(list_pill("set-sitem-add".into(), "+ Add item".into(), "+ Add item".into(), false, fg, accent).on_click(cx.listener(|ws, _e, _w, cx| ws.edit_presets(statusedit::add_item, cx)))));
            out.push(("Items", list_row("Items", fg, block.into_any_element())));
        }

        if wants("Performance counters") {
            let mut block = div().flex().flex_col().gap(px(6.0));
            for (i, p) in config["status_perf"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                let who = format!("Counter {}", i + 1);
                let get = |k: &str| p[k].as_str().unwrap_or_default().to_string();
                let format = p["format"].as_str().unwrap_or("raw").to_string();
                let format_label = statusedit::FORMATS.iter().find(|(v, _)| *v == format).map(|(_, l)| *l).unwrap_or("Number");
                let fkey = presets::key(format!("perf:{i}:format"));
                let open = choosing == Some(fkey);
                let mut line = div().flex().flex_row().flex_wrap().items_center().gap(px(4.0));
                line = line.child(self.list_field(presets::key(format!("perf:{i}:label")), &who, "Label", get("label"), 130.0, editing, caret, fg, accent, cx));
                line = line.child(self.list_field(presets::key(format!("perf:{i}:path")), &who, "\\Object(Instance)\\Counter", get("path"), 280.0, editing, caret, fg, accent, cx));
                line = line.child(list_pill(SharedString::from(format!("set-perf-{i}-format")), format!("{format_label}  ▾"), format!("{who}: format: {format_label}"), open, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_mut() {
                        p.choosing = if p.choosing == Some(fkey) { None } else { Some(fkey) };
                    }
                    cx.notify();
                })));
                line = line.child(list_pill(SharedString::from(format!("set-perf-{i}-del")), "✕".into(), format!("Remove counter {}", i + 1), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                    ws.commit_setting_edit(cx);
                    ws.edit_presets(|c| statusedit::remove_entry(c, "status_perf", i), cx);
                })));
                block = block.child(line);
                if open {
                    block = block.child(div().flex().flex_row().gap(px(4.0)).children(statusedit::FORMATS.iter().map(|(v, l)| {
                        let on = *v == format;
                        list_pill(SharedString::from(format!("set-perf-{i}-format-{v}")), l.to_string(), format!("{who}: format: {l}{}", if on { " (chosen)" } else { "" }), on, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.choosing = None;
                            }
                            ws.edit_presets(|c| statusedit::set_field(c, "status_perf", i, "format", v), cx);
                        }))
                    })));
                }
            }
            block = block.child(div().flex().child(list_pill("set-perf-browse".into(), "Browse counters…".into(), "Browse counters…".into(), self.perf_browser.is_some(), fg, accent).on_click(cx.listener(|ws, _e, _w, cx| ws.open_perf_browser(cx)))));
            if let Some(b) = self.perf_browser.as_ref() {
                block = block.child(self.perf_browser_panel(b, fg, bg, accent, cx));
            }
            out.push(("Performance counters", list_row("Performance counters", fg, block.into_any_element())));
        }

        if wants("Command items") {
            let mut block = div().flex().flex_col().gap(px(6.0));
            for (i, c) in config["status_custom"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                let who = format!("Command {}", i + 1);
                let get = |k: &str| c[k].as_str().unwrap_or_default().to_string();
                let every = c["interval_s"].as_i64().unwrap_or(10).to_string();
                let mut line = div().flex().flex_row().flex_wrap().items_center().gap(px(4.0));
                line = line.child(self.list_field(presets::key(format!("cmd:{i}:label")), &who, "Label", get("label"), 110.0, editing, caret, fg, accent, cx));
                line = line.child(self.list_field(presets::key(format!("cmd:{i}:command")), &who, "PowerShell command", get("command"), 260.0, editing, caret, fg, accent, cx));
                line = line.child(div().text_color(alpha(fg, 0.6)).child("every"));
                line = line.child(self.list_field(presets::key(format!("cmd:{i}:interval_s")), &who, "seconds", every, 50.0, editing, caret, fg, accent, cx));
                line = line.child(div().text_color(alpha(fg, 0.6)).child("s"));
                line = line.child(list_pill(SharedString::from(format!("set-cmd-{i}-del")), "✕".into(), format!("Remove command {}", i + 1), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                    ws.commit_setting_edit(cx);
                    ws.edit_presets(|c| statusedit::remove_entry(c, "status_custom", i), cx);
                })));
                block = block.child(line);
            }
            block = block.child(div().flex().child(list_pill("set-cmd-add".into(), "+ Add command".into(), "+ Add command".into(), false, fg, accent).on_click(cx.listener(|ws, _e, _w, cx| {
                ws.commit_setting_edit(cx);
                ws.edit_presets(statusedit::add_command, cx);
            }))));
            out.push(("Command items", list_row("Command items", fg, block.into_any_element())));
        }
        out
    }

    /// The browser's three lists (objects, instances, counters), the path
    /// they make, and "Add to status bar".
    fn perf_browser_panel(&self, b: &PerfBrowser, fg: u32, bg: u32, accent: u32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let column = |id: &'static str, name: &'static str, values: Vec<(String, String)>, chosen: &str, pick: fn(&mut Self, String, &mut Context<Self>), cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::List)
                .aria_label(name)
                .flex()
                .flex_col()
                .w(px(220.0))
                .h(px(12.0 * 20.0))
                .overflow_y_scroll()
                .border_1()
                .border_color(alpha(fg, 0.2))
                .rounded(px(4.0))
                .children(values.into_iter().enumerate().map(|(n, (v, shown))| {
                    let on = v == chosen;
                    div()
                        .id(SharedString::from(format!("{id}-{n}")))
                        .role(Role::ListItem)
                        .aria_label(SharedString::from(format!("{name}: {shown}{}", if on { " (chosen)" } else { "" })))
                        .px(px(6.0))
                        .h(px(20.0))
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(on, |d| d.bg(alpha(accent, 0.3)))
                        .hover(|d| d.bg(alpha(fg, 0.08)))
                        .cursor_pointer()
                        .child(shown)
                        .on_click(cx.listener(move |ws, _e, _w, cx| pick(ws, v.clone(), cx)))
                }))
        };
        let path = statusedit::compose_path(&b.object, &b.instance, &b.counter);
        let objects: Vec<(String, String)> = b.objects.iter().map(|o| (o.clone(), o.clone())).collect();
        let instances: Vec<(String, String)> = std::iter::once((String::new(), if b.instances.is_empty() { "(no instances)".to_string() } else { "(pick instance)".to_string() })).chain(b.instances.iter().map(|o| (o.clone(), o.clone()))).collect();
        let counters: Vec<(String, String)> = b.counters.iter().map(|o| (o.clone(), o.clone())).collect();
        let add_path = path.clone();
        let counter = b.counter.clone();
        div()
            .id("perf-browser")
            .role(Role::Dialog)
            .aria_label("Performance counters")
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(6.0))
            .bg(rgb(bg))
            .border_1()
            .border_color(alpha(fg, 0.25))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .child(div().id("perf-note").role(Role::Note).aria_label(SharedString::from(b.note.clone())).text_color(alpha(fg, 0.7)).child(b.note.clone()))
                    .child(list_pill("perf-browser-close".into(), "×".into(), "Close the counter browser".into(), false, fg, accent).on_click(cx.listener(|ws, _e, _w, cx| {
                        ws.perf_browser = None;
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(column("perf-objects", "Object", objects, &b.object, |ws, v, cx| ws.perf_pick_object(v, cx), cx))
                    .child(column("perf-instances", "Instance", instances, &b.instance, |ws, v, cx| {
                        if let Some(b) = ws.perf_browser.as_mut() {
                            b.instance = v;
                            trace(&format!("settings: counter browser: path {:?}", statusedit::compose_path(&b.object, &b.instance, &b.counter)));
                        }
                        cx.notify();
                    }, cx))
                    .child(column("perf-counters", "Counter", counters, &b.counter, |ws, v, cx| {
                        if let Some(b) = ws.perf_browser.as_mut() {
                            b.counter = v;
                            trace(&format!("settings: counter browser: path {:?}", statusedit::compose_path(&b.object, &b.instance, &b.counter)));
                        }
                        cx.notify();
                    }, cx)),
            )
            .child(div().id("perf-path").role(Role::Note).aria_label(SharedString::from(format!("Counter path: {path}"))).px(px(6.0)).py(px(3.0)).rounded(px(4.0)).border_1().border_color(alpha(fg, 0.15)).child(path.clone()))
            .child(div().flex().child(list_pill("perf-add".into(), "Add to status bar".into(), "Add to status bar".into(), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                if add_path.is_empty() {
                    return;
                }
                ws.perf_browser = None;
                let (p, c) = (add_path.clone(), counter.clone());
                ws.edit_presets(|cfg| statusedit::add_counter(cfg, &p, &c), cx);
            }))))
            .into_any_element()
    }

    /// One text field of a list's entry (a template's folder, a counter's
    /// path): the value (or what it is for, dimmed), and a field in its
    /// place once clicked.
    #[allow(clippy::too_many_arguments)]
    fn list_field(&self, key: &'static str, who: &str, label: &'static str, value: String, width: f32, editing: Option<&(&'static str, field::Field)>, caret: bool, fg: u32, accent: u32, cx: &mut Context<Self>) -> gpui::AnyElement {
        match editing.filter(|(k, _)| *k == key).map(|(_, f)| f.clone()) {
            Some(f) => list_pill(SharedString::from(format!("set-{key}")), String::new(), format!("{who}: {label}: {}", f.text()), true, fg, accent)
                .role(Role::TextInput)
                .w(px(width))
                .cursor(gpui::CursorStyle::IBeam)
                .child(f.element(label, caret, field_look(fg, accent)))
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    ws.setting_field_press(e, cx);
                }))
                .into_any_element(),
            None => {
                let start = value.clone();
                list_pill(SharedString::from(format!("set-{key}")), if value.is_empty() { label.to_string() } else { value.clone() }, format!("{who}: {label}: {value}"), false, fg, accent)
                    .w(px(width))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if value.is_empty() { alpha(fg, 0.4) } else { rgb(fg).into() })
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.start_setting_edit(key, field::Field::new(start.clone()), cx)))
                    .into_any_element()
            }
        }
    }

    /// Templates and Workspaces, as the app's rows under Sessions.
    #[allow(clippy::too_many_arguments)]
    fn preset_rows(&self, query: &str, fg: u32, bg: u32, accent: u32, editing: Option<&(&'static str, field::Field)>, choosing: Option<&'static str>, caret: bool, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let config = mux::read_config();
        let q = query.trim().to_lowercase();
        let copied = self.copied.filter(|(_, at)| at.elapsed() < Duration::from_millis(1200)).map(|(w, _)| w);
        let saved = self.saved.filter(|(_, _, at)| at.elapsed() < Duration::from_millis(1500));
        let row = |title: &'static str, control: gpui::AnyElement| {
            div()
                .id(SharedString::from(format!("set-row-{title}")))
                .role(Role::Group)
                .aria_label(title)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(alpha(fg, 0.06))
                .child(div().flex().flex_col().gap(px(2.0)).child(div().text_size(px(14.0)).child(title)).child(desc_el(title, fg, fg)))
                .child(control)
                .into_any_element()
        };
        let pill = move |id: SharedString, label: String, aria: String, lit: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(SharedString::from(aria))
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if lit { alpha(accent, 0.9) } else { alpha(fg, 0.15) })
                .bg(if lit { alpha(accent, 0.25) } else { alpha(fg, 0.04) })
                .cursor_pointer()
                .child(label)
        };
        // A field of one template or workspace: the value (or what it is
        // for, dimmed), and a field in its place once clicked.
        let text_field = |key: &'static str, who: String, label: &'static str, value: String, width: f32, cx: &mut Context<Self>| -> gpui::AnyElement {
            match editing.filter(|(k, _)| *k == key).map(|(_, f)| f.clone()) {
                Some(f) => pill(SharedString::from(format!("set-{key}")), String::new(), format!("{who}: {label}: {}", f.text()), true)
                    .role(Role::TextInput)
                    .w(px(width))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(f.element(label, caret, field_look(fg, accent)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        ws.setting_field_press(e, cx);
                    }))
                    .into_any_element(),
                None => {
                    let start = value.clone();
                    pill(SharedString::from(format!("set-{key}")), if value.is_empty() { label.to_string() } else { value.clone() }, format!("{who}: {label}: {value}"), false)
                        .w(px(width))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(if value.is_empty() { alpha(fg, 0.4) } else { rgb(fg).into() })
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.start_setting_edit(key, field::Field::new(start.clone()), cx)))
                        .into_any_element()
                }
            }
        };
        let wants = |title: &str| q.is_empty() || title.to_lowercase().contains(&q) || settings::description(title).to_lowercase().contains(&q);
        let mut out = Vec::new();

        if wants("Templates") {
            let mut block = div().flex().flex_col().gap(px(6.0));
            for (i, t) in config["templates"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                let who = format!("Template {}", i + 1);
                let get = |k: &str| t[k].as_str().unwrap_or_default().to_string();
                let shell = t["shell"].as_str().unwrap_or("auto").to_string();
                let shells: Vec<(String, String)> = std::iter::once(("auto".to_string(), "Default shell".to_string())).chain(chrome::shell_choices(self.wsl).into_iter().map(|(v, l)| (v.to_string(), l.to_string()))).collect();
                let shell_label = shells.iter().find(|(v, _)| *v == shell).map(|(_, l)| l.clone()).unwrap_or(shell.clone());
                let shell_key = presets::key(format!("tpl:{i}:shell"));
                let open = choosing == Some(shell_key);
                let mut line = div().flex().flex_row().flex_wrap().items_center().gap(px(4.0));
                line = line.child(text_field(presets::key(format!("tpl:{i}:name")), who.clone(), "Name", get("name"), 120.0, cx));
                line = line.child(pill(SharedString::from(format!("set-tpl-{i}-shell")), format!("{shell_label}  ▾"), format!("{who}: shell: {shell_label}"), open).on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_mut() {
                        p.choosing = if p.choosing == Some(shell_key) { None } else { Some(shell_key) };
                    }
                    cx.notify();
                })));
                line = line.child(text_field(presets::key(format!("tpl:{i}:cwd")), who.clone(), "Start folder (blank = default)", get("cwd"), 170.0, cx));
                line = line.child(pill(SharedString::from(format!("set-tpl-{i}-browse")), "…".into(), format!("{who}: Browse for a folder"), false).on_click(cx.listener(move |ws, _e, _w, cx| ws.browse_template(i, cx))));
                line = line.child(text_field(presets::key(format!("tpl:{i}:title")), who.clone(), "Tab title (blank = automatic)", get("title"), 150.0, cx));
                line = line.child(text_field(presets::key(format!("tpl:{i}:command")), who.clone(), "Run on open (blank = nothing)", get("command"), 170.0, cx));
                line = line.child(pill(SharedString::from(format!("set-tpl-{i}-del")), "✕".into(), format!("Remove template {}", i + 1), false).on_click(cx.listener(move |ws, _e, _w, cx| {
                    ws.commit_setting_edit(cx);
                    ws.edit_presets(|c| presets::remove_template(c, i), cx);
                })));
                block = block.child(line);
                if open {
                    block = block.child(div().flex().flex_row().flex_wrap().gap(px(4.0)).p(px(6.0)).rounded(px(5.0)).bg(rgb(bg)).border_1().border_color(alpha(fg, 0.2)).children(shells.into_iter().map(|(v, l)| {
                        let on = v == shell;
                        pill(SharedString::from(format!("set-tpl-{i}-shell-{v}")), l.clone(), format!("{who}: shell: {l}{}", if on { " (chosen)" } else { "" }), on).on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.choosing = None;
                            }
                            let v = v.clone();
                            ws.edit_presets(|c| presets::set_template(c, i, "shell", &v), cx);
                        }))
                    })));
                }
            }
            block = block.child(div().flex().child(pill("set-tpl-add".into(), "+ Add template".into(), "+ Add template".into(), false).on_click(cx.listener(|ws, _e, _w, cx| {
                ws.commit_setting_edit(cx);
                ws.edit_presets(presets::add_template, cx);
            }))));
            out.push(("Templates", row("Templates", block.into_any_element())));
        }

        if wants("Workspaces") {
            let mut block = div().flex().flex_col().gap(px(6.0));
            for (i, w) in config["workspaces"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                let who = format!("Workspace {}", i + 1);
                let name = w["name"].as_str().unwrap_or_default().to_string();
                let copy_key = presets::key(format!("ws:{i}:copy"));
                let save_key = presets::key(format!("ws:{i}:save"));
                let save_said = match saved {
                    Some((k, ok, _)) if k == save_key => if ok { "Saved!" } else { "Failed" },
                    _ => "Save shortcut…",
                };
                let mut line = div().flex().flex_row().flex_wrap().items_center().gap(px(4.0));
                line = line.child(text_field(presets::key(format!("ws:{i}:name")), who.clone(), "Workspace name", name.clone(), 150.0, cx));
                line = line.child(text_field(presets::key(format!("ws:{i}:templates")), who.clone(), "Templates, comma-separated", presets::templates_text(&w), 230.0, cx));
                let n = name.clone();
                line = line.child(pill(SharedString::from(format!("set-ws-{i}-copy")), if copied == Some(copy_key) { "Copied!" } else { "Copy cmd" }.into(), format!("{who}: {}", if copied == Some(copy_key) { "Copied!" } else { "Copy cmd" }), false).on_click(cx.listener(move |ws, _e, _w, cx| {
                    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "gterminal.exe".into());
                    let line = presets::shortcut_command(&exe, &n);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(line.clone()));
                    trace(&format!("settings: copied {line}"));
                    ws.copied = Some((copy_key, Instant::now()));
                    cx.notify();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(1250)).await;
                        let _ = this.update(cx, |_ws, cx| cx.notify());
                    })
                    .detach();
                })));
                let n = name.clone();
                line = line.child(pill(SharedString::from(format!("set-ws-{i}-save")), save_said.into(), format!("{who}: {save_said}"), false).on_click(cx.listener(move |ws, _e, _w, cx| ws.save_workspace_shortcut(i, n.clone(), cx))));
                line = line.child(pill(SharedString::from(format!("set-ws-{i}-del")), "✕".into(), format!("Remove workspace {}", i + 1), false).on_click(cx.listener(move |ws, _e, _w, cx| {
                    ws.commit_setting_edit(cx);
                    ws.edit_presets(|c| presets::remove_workspace(c, i), cx);
                })));
                block = block.child(line);
            }
            block = block.child(div().flex().child(pill("set-ws-add".into(), "+ Add workspace".into(), "+ Add workspace".into(), false).on_click(cx.listener(|ws, _e, _w, cx| {
                ws.commit_setting_edit(cx);
                ws.edit_presets(presets::add_workspace, cx);
            }))));
            out.push(("Workspaces", row("Workspaces", block.into_any_element())));
        }
        out
    }

    fn commit_setting_edit(&mut self, cx: &mut Context<Self>) {
        let Some((key, f)) = self.settings.as_mut().and_then(|p| p.editing.take()) else { return };
        // The remote port, typed: kept inside the app's 1024 to 65535.
        if key == "remote_port" {
            if let Ok(n) = f.text().trim().parse::<u64>() {
                let n = n.clamp(1024, 65535);
                if n != remotectl::port(&mux::read_config()) as u64 {
                    self.remote_set("remote_port", n.into(), cx);
                }
            }
            return;
        }
        // A template's or a workspace's field ("tpl:0:cwd", "ws:1:name").
        let text = f.text().to_string();
        let mut parts = key.splitn(3, ':');
        if let (Some(kind @ ("tpl" | "ws" | "perf" | "cmd" | "ct")), Some(i), Some(field)) = (parts.next(), parts.next().and_then(|i| i.parse::<usize>().ok()), parts.next()) {
            let config = mux::read_config();
            if kind == "ct" {
                let (bg, fg, accent) = themeedit::colours(&config, i);
                let now = match field { "bg" => bg, "fg" => fg, "accent" => accent, _ => config["custom_themes"][i][field].as_str().unwrap_or_default().to_string() };
                if text.trim() != now {
                    let field = field.to_string();
                    self.edit_presets(|c| themeedit::set(c, i, &field, &text), cx);
                }
                return;
            }
            if let Some(list) = match kind { "perf" => Some("status_perf"), "cmd" => Some("status_custom"), _ => None } {
                let now = match &config[list][i][field] { Value::String(t) => t.clone(), Value::Null => String::new(), v => v.to_string() };
                if text != now {
                    let field = field.to_string();
                    self.edit_presets(|c| statusedit::set_field(c, list, i, &field, &text), cx);
                }
                return;
            }
            let now = if kind == "tpl" { config["templates"][i][field].as_str().unwrap_or_default().to_string() } else if field == "templates" { presets::templates_text(&config["workspaces"][i]) } else { config["workspaces"][i][field].as_str().unwrap_or_default().to_string() };
            if text != now {
                let field = field.to_string();
                if kind == "tpl" {
                    self.edit_presets(|c| presets::set_template(c, i, &field, &text), cx);
                } else {
                    self.edit_presets(|c| presets::set_workspace(c, i, &field, &text), cx);
                }
            }
            return;
        }
        let Some(row) = settings::ROWS.iter().find(|r| r.key == key) else { return };
        if text == settings::value(row, &mux::read_config(), "") {
            return;
        }
        self.set_setting(row, &text, cx);
    }

    fn blink_reset(&mut self) {
        self.blink_at = Instant::now();
    }

    /// The caret's half of the blink: on for a beat after it moves.
    fn blink_on(&self) -> bool {
        (self.blink_at.elapsed().as_millis() / BLINK_MS) % 2 == 0
    }

    /// Every field on show, for the mouse.
    fn fields(&mut self) -> Vec<&mut field::Field> {
        let mut all = Vec::new();
        if let Some((_, f)) = self.renaming.as_mut() {
            all.push(f);
        }
        if let Some((_, f)) = self.group_renaming.as_mut() {
            all.push(f);
        }
        if let Some((_, f)) = self.badge_pick.as_mut() {
            all.push(f);
        }
        if let Some(p) = self.settings.as_mut() {
            all.push(&mut p.query);
            if let Some((_, f)) = p.editing.as_mut() {
                all.push(f);
            }
        }
        if let Some(p) = self.history.as_mut() {
            all.push(&mut p.query);
        }
        if let Some(taskpage::TaskPage::New(t)) = self.task.as_mut() {
            all.extend(t.fields.iter_mut());
        }
        all
    }

    /// Something has a caret that should blink.
    fn caret_showing(&self) -> bool {
        self.renaming.is_some() || self.group_renaming.is_some() || self.badge_pick.is_some() || self.settings.is_some() || self.history.as_ref().is_some_and(|h| h.viewer.is_none()) || matches!(self.task, Some(taskpage::TaskPage::New(_)))
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.commit_setting_edit(cx);
        self.settings = None;
        self.refocus = true;
        trace("settings: closed");
        cx.notify();
    }

    /// A setting changed: written where both clients read it, then applied
    /// to this window at once - its theme, its panes, its bars.
    fn set_setting(&mut self, row: &'static settings::Row, choice: &str, cx: &mut Context<Self>) {
        let config = settings::set(row, &mux::read_config(), choice);
        if let Err(e) = mux::write_config(&config) {
            trace(&format!("settings: could not save: {e}"));
            return;
        }
        trace(&format!("settings: {} = {}", row.key, config.get(row.key).map(|v| v.to_string()).unwrap_or_else(|| "(default)".into())));
        self.apply_config(cx);
    }

    fn apply_config(&mut self, cx: &mut Context<Self>) {
        let config = mux::read_config();
        uilog::set_level(&config);
        self.tab_w = global_tab_width(&config);
        let theme = Rc::new(theme::from_config(&state_dir()));
        if theme.name != self.theme.name || theme.label != self.theme.label || theme.bg != self.theme.bg || theme.fg != self.theme.fg || theme.accent != self.theme.accent || theme.backdrop_on() != self.theme.backdrop_on() || theme.preset != self.theme.preset || theme.cell_veil != self.theme.cell_veil {
            trace(&format!("theme {} ({}), font {}, art {}, veil {:.2}, chrome {:.2}, colours #{:06x} #{:06x} #{:06x}{}{}", theme.name, theme.label, theme.font_family, if theme.backdrop_on() { "yes" } else { "no" }, theme.cell_veil, theme.chrome, theme.bg, theme.fg, theme.accent, theme.preset.as_ref().map(|(n, d)| format!(", preset {n} under {d:.2}")).unwrap_or_default(), if theme.grain.is_some() { ", grain" } else { "" }));
        }
        if theme.live.is_none() {
            self.cover = None;
        }
        self.theme = theme;
        let mut style = term_style(&self.theme);
        style.cell_veil = see_through(&self.theme, self.cover.is_some()).1;
        for p in self.panes.values() {
            let s = style.clone();
            p.view.update(cx, |v, cx| v.restyle(s, cx));
        }
        self.status_on = config["status_bar"].as_bool().unwrap_or(true);
        let ids: Vec<u32> = self.panes.keys().copied().collect();
        for id in ids {
            self.relabel(id, &config, cx);
        }
        cx.notify();
    }

    fn settings_key(&mut self, k: &gpui::Keystroke, _ctrl: bool, _alt: bool, cx: &mut Context<Self>) {
        self.blink_at = Instant::now();
        let Some(page) = self.settings.as_mut() else { return };
        if let Some((_, f)) = page.editing.as_mut() {
            match k.key.as_str() {
                // Esc in a row's field closes the page as anywhere else,
                // and leaving it saves it, as the app's input does.
                "escape" => return self.close_settings(cx),
                "enter" => self.commit_setting_edit(cx),
                _ => {
                    f.key(k, field::clip(cx));
                }
            }
            cx.notify();
            return;
        }
        // The theme list open: Up and Down preview the one before or after,
        // as the app's focused select does.
        if page.choosing == Some("theme") && matches!(k.key.as_str(), "up" | "down") {
            let config = mux::read_config();
            let all: Vec<(String, String)> = themes::custom(&config).into_iter().chain(themes::builtin().iter().cloned()).map(|d| (d.key, d.label)).collect();
            let order: Vec<String> = themes::grouped(&all).into_iter().flat_map(|(_, ks)| ks.into_iter().map(|(k, _)| k)).collect();
            let now = config["theme"].as_str().unwrap_or("plain").to_string();
            let at = order.iter().position(|k| *k == now).unwrap_or(0);
            let next = if k.key == "down" { (at + 1).min(order.len().saturating_sub(1)) } else { at.saturating_sub(1) };
            if let (Some(key), Some(row)) = (order.get(next).cloned(), settings::ROWS.iter().find(|r| r.key == "theme")) {
                trace(&format!("settings: theme preview {key}"));
                self.set_setting(row, &key, cx);
            }
            cx.notify();
            return;
        }
        match k.key.as_str() {
            "escape" if page.choosing.is_some() => page.choosing = None,
            // Esc clears the search first; only an empty box closes, as
            // the app's.
            "escape" if !page.query.is_empty() => {
                page.query.clear();
                trace("settings: search \"\" (Esc)");
            }
            "escape" => return self.close_settings(cx),
            _ => {
                if page.query.key(k, field::clip(cx)) == field::Key::Edited {
                    trace(&format!("settings: search {:?}", page.query.text()));
                }
            }
        }
        cx.notify();
    }

    /// Change a remote setting: written, then the server put in step with
    /// it at once, as the app's apply() does.
    fn remote_set(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let mut config = mux::read_config();
        if !config.is_object() {
            config = serde_json::json!({});
        }
        config[key] = value;
        // Turned on with no token: one is made on the way in, rather than
        // a switch that turns nothing on until another button is found.
        if remotectl::on(&config) && remotectl::token(&config).is_empty() {
            config["remote_token"] = remotectl::server::new_token().into();
        }
        if let Err(e) = mux::write_config(&config) {
            trace(&format!("remote: could not save: {e}"));
            return;
        }
        self.remote_status = remotectl::server::sync(&config);
        trace(&format!("remote: {key} = {}; {}", config[key], remotectl::status_line(&config, &self.remote_status)));
        cx.notify();
    }

    /// The Remote control section, the app's rows in its order.
    /// The summon hotkey, saved and registered at once, as the app's
    /// commit: one that cannot be registered says so for 2.5 s (it stays
    /// in config, as the app's does).
    fn set_hotkey(&mut self, combo: Option<String>, cx: &mut Context<Self>) {
        let mut config = mux::read_config();
        match &combo {
            Some(c) => config["summon_hotkey"] = serde_json::json!(c),
            None => {
                if let Some(o) = config.as_object_mut() {
                    o.remove("summon_hotkey");
                }
            }
        }
        if let Err(e) = mux::write_config(&config) {
            trace(&format!("settings: could not save: {e}"));
        }
        let ok = summon::set_hotkey(combo.clone());
        trace(&format!("settings: summon_hotkey = {}; {}", combo.as_deref().unwrap_or("(none)"), if ok { "registered" } else { "could not register" }));
        if let Some(p) = self.settings.as_mut() {
            p.hotkey_bad = (!ok).then(|| (format!("{} — could not register", combo.clone().unwrap_or_default()), Instant::now()));
        }
        if !ok {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(2550)).await;
                let _ = this.update(cx, |_ws, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
    }

    /// "Copied" on the button for 1.4 s, as the app's.
    fn say_copied(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.copied = Some((what, Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1450)).await;
            let _ = this.update(cx, |_ws, cx| cx.notify());
        })
        .detach();
    }

    fn remote_rows(&self, query: &str, fg: u32, accent: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let config = mux::read_config();
        let st = self.remote_status.clone();
        let q = query.trim().to_lowercase();
        let on = remotectl::on(&config);
        let row = |title: &'static str, desc: String, control: gpui::AnyElement| {
            div()
                .id(SharedString::from(format!("set-row-{title}")))
                .role(Role::Group)
                .aria_label(title)
                .flex()
                .flex_row()
                .items_start()
                .gap(px(16.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(alpha(fg, 0.06))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().child(title)).when(!desc.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(alpha(fg, 0.55)).child(desc))))
                .child(div().w(px(330.0)).flex_shrink_0().flex().flex_col().gap(px(4.0)).child(control))
                .into_any_element()
        };
        let button = move |id: SharedString, label: SharedString, lit: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if lit { alpha(accent, 0.9) } else { alpha(fg, 0.15) })
                .bg(if lit { alpha(accent, 0.25) } else { alpha(fg, 0.04) })
                .cursor_pointer()
                .child(label)
        };
        let note = |text: String| div().text_size(px(11.5)).text_color(alpha(fg, 0.6)).child(text).into_any_element();
        let choice = |key: &'static str, opts: &'static [(&'static str, &'static str, bool)], now: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(4.0))
                .children(opts.iter().map(|(label, _, value)| {
                    let value = *value;
                    button(SharedString::from(format!("remote-{key}-{label}")), SharedString::from(*label), now == value).on_click(cx.listener(move |ws, _e, _w, cx| ws.remote_set(key, value.into(), cx)))
                }))
                .into_any_element()
        };
        let mut out: Vec<(&'static str, gpui::AnyElement)> = Vec::new();

        let c = div().flex().flex_col().gap(px(4.0)).child(choice("remote_enabled", &[("Off", "", false), ("On", "", true)], on, cx)).child(note(remotectl::status_line(&config, &st)));
        out.push(("Remote control", row("Remote control", remotectl::remote_description(), c.into_any_element())));

        let lan = remotectl::bind(&config) == "lan";
        let c = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(button("remote-bind-local".into(), "This machine only (127.0.0.1)".into(), !lan).on_click(cx.listener(|ws, _e, _w, cx| ws.remote_set("remote_bind", "local".into(), cx))))
                    .child(button("remote-bind-lan".into(), "Every address on this machine (0.0.0.0)".into(), lan).on_click(cx.listener(|ws, _e, _w, cx| ws.remote_set("remote_bind", "lan".into(), cx)))),
            )
            .child(note(remotectl::bind_consequence(remotectl::bind(&config)).into()));
        out.push(("Reachable from", row("Reachable from", remotectl::BIND_DESCRIPTION.into(), c.into_any_element())));

        let port = remotectl::port(&config);
        let c = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(button("remote-port-less".into(), "−".into(), false).aria_label("Port: less").on_click(cx.listener(move |ws, _e, _w, cx| ws.remote_set("remote_port", (port.saturating_sub(1).max(1024) as u64).into(), cx))))
            // Typed as well, as the app's number input: a click edits it.
            .child(match self.settings.as_ref().and_then(|p| p.editing.as_ref()).filter(|(k, _)| *k == "remote_port").map(|(_, f)| f.clone()) {
                Some(f) => div()
                    .id("remote-port")
                    .role(Role::TextInput)
                    .aria_label(SharedString::from(format!("Port: {}", f.text())))
                    .min_w(px(70.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(alpha(accent, 0.7))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(f.element("", self.blink_on(), field_look(fg, accent)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        ws.setting_field_press(e, cx);
                    }))
                    .into_any_element(),
                None => div()
                    .id("remote-port")
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("Port: {port}")))
                    .px(px(6.0))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(port.to_string())
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.start_setting_edit("remote_port", field::Field::selected(port.to_string()), cx)))
                    .into_any_element(),
            })
            .child(button("remote-port-more".into(), "+".into(), false).aria_label("Port: more").on_click(cx.listener(move |ws, _e, _w, cx| ws.remote_set("remote_port", (port.saturating_add(1) as u64).into(), cx))));
        out.push(("Port", row("Port", remotectl::PORT_DESCRIPTION.into(), c.into_any_element())));

        let copied = self.copied.filter(|(_, at)| at.elapsed() < Duration::from_millis(1400)).map(|(w, _)| w);
        let token = remotectl::token(&config).to_string();
        let addresses = if on && st["running"] == true { remotectl::addresses(&st, &token) } else { Vec::new() };
        let c = if addresses.is_empty() {
            div().child(note("Nothing is being served.".into()))
        } else {
            let first = addresses[0].clone();
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(qr_code(&first))
                .children(addresses.iter().map(|a| div().text_size(px(11.5)).font_family(self.theme.font_family.clone()).child(a.clone())))
                .child(button("remote-copy-address".into(), if copied == Some("address") { "Copied" } else { "Copy address" }.into(), false).on_click(cx.listener(move |ws, _e, _w, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(first.clone()));
                    trace("remote: address copied");
                    ws.say_copied("address", cx);
                })))
        };
        out.push(("Address to open", row("Address to open", settings::description("Address to open").to_string(), c.into_any_element())));

        let c = if token.is_empty() {
            div().child(note("None yet - turning this on generates one.".into()))
        } else {
            let t = token.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().font_family(self.theme.font_family.clone()).child(remotectl::mask(&token)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(button("remote-copy-token".into(), if copied == Some("token") { "Copied" } else { "Copy" }.into(), false).on_click(cx.listener(move |ws, _e, _w, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(t.clone()));
                            trace("remote: token copied");
                            ws.say_copied("token", cx);
                        })))
                        // Every page open on the old token loses its access at once.
                        .child(button("remote-regenerate".into(), "Regenerate".into(), false).on_click(cx.listener(|ws, _e, _w, cx| ws.remote_set("remote_token", remotectl::server::new_token().into(), cx)))),
                )
        };
        out.push(("Access token", row("Access token", settings::description("Access token").to_string(), c.into_any_element())));

        let c = choice("remote_input", &[("Read-only", "", false), ("Allow typing", "", true)], remotectl::input(&config), cx);
        out.push(("Typing from the page", row("Typing from the page", settings::description("Typing from the page").to_string(), c)));
        let c = choice("remote_tls", &[("Encrypt with HTTPS", "", true), ("Serve in the clear (HTTP)", "", false)], remotectl::tls(&config), cx);
        out.push(("Encryption", row("Encryption", settings::description("Encryption").to_string(), c)));
        let pairing = remotectl::pairing(&config);
        let c = div().flex().flex_col().gap(px(4.0)).child(choice("remote_pairing", &[("Off", "", false), ("Allow devices to ask", "", true)], pairing, cx)).child(note(remotectl::pairing_consequence(pairing).into()));
        out.push(("Pairing from a device", row("Pairing from a device", settings::description("Pairing from a device").to_string(), c.into_any_element())));

        let pending = if on && pairing { remotectl::server::pending_pairs() } else { Vec::new() };
        let c = if !on {
            div().child(note("Remote control is off, so nothing can ask to connect.".into()))
        } else if !pairing {
            div().child(note("Pairing is off, so no device can ask to connect.".into()))
        } else if pending.is_empty() {
            div().child(note("No device is waiting.".into()))
        } else {
            div().flex().flex_col().gap(px(6.0)).children(pending.iter().enumerate().map(|(i, p)| {
                let (a, d) = (p["id"].as_str().unwrap_or("").to_string(), p["id"].as_str().unwrap_or("").to_string());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(div().id(("remote-pending", i)).role(Role::Group).aria_label(SharedString::from(remotectl::describe_pending(p))).child(remotectl::describe_pending(p)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.0))
                            .child(button(SharedString::from(format!("remote-allow-{i}")), "Allow".into(), true).on_click(cx.listener(move |_ws, _e, _w, cx| {
                                let ok = remotectl::server::approve_pair(&a);
                                trace(&format!("remote: allowed a device ({ok})"));
                                cx.notify();
                            })))
                            .child(button(SharedString::from(format!("remote-deny-{i}")), "Deny".into(), false).on_click(cx.listener(move |_ws, _e, _w, cx| {
                                let ok = remotectl::server::reject_pair(&d);
                                trace(&format!("remote: denied a device ({ok})"));
                                cx.notify();
                            }))),
                    )
            }))
        };
        out.push(("Devices waiting to connect", row("Devices waiting to connect", settings::description("Devices waiting to connect").to_string(), c.into_any_element())));

        let now = remotectl::now_ms();
        let who: Vec<String> = st["who"].as_array().map(|w| w.iter().map(|v| remotectl::describe_viewer(v, now)).collect()).unwrap_or_default();
        let refused = remotectl::describe_refused(&st["refused"], now);
        let c = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .when(!on, |d| d.child(note("Nothing can connect while this is off.".into())))
            .when(on && who.is_empty(), |d| d.child(note("Nobody is connected.".into())))
            .children(who.into_iter().map(|w| div().text_size(px(11.5)).child(w)))
            .when(!refused.is_empty(), |d| d.child(note(refused)));
        out.push(("Connected now", row("Connected now", settings::description("Connected now").to_string(), c.into_any_element())));

        out.retain(|(t, _)| q.is_empty() || t.to_lowercase().contains(&q) || "remote control".contains(&q));
        out
    }

    /// The Updates section: what this is, the reminder's off switch while
    /// the dot shows, and what the check found, with its release page.
    /// Settings → Keyboard shortcuts, as the app's: each shortcut a row,
    /// its group (and where it applies) under it, its keys as caps.
    fn shortcut_rows(&self, query: &str, fg: u32) -> Vec<(&'static str, gpui::AnyElement)> {
        let q = query.trim().to_lowercase();
        let mut out: Vec<(&'static str, gpui::AnyElement)> = Vec::new();
        for (gi, g) in shortcuts::groups().iter().enumerate() {
            for (si, sc) in g.items.iter().enumerate() {
                let desc = match &sc.only {
                    Some(o) => format!("{} — {o}", g.title),
                    None => g.title.clone(),
                };
                let hay = format!("{} {desc} {} keyboard shortcuts", sc.what, sc.keys).to_lowercase();
                if !q.is_empty() && !hay.contains(&q) {
                    continue;
                }
                let caps = div().flex_none().flex().flex_row().gap(px(3.0)).children(sc.keys.split('+').map(|k| {
                    div().px(px(6.0)).py(px(1.0)).rounded(px(4.0)).border_1().border_color(alpha(fg, 0.25)).bg(alpha(fg, 0.06)).text_size(px(11.5)).child(k.to_string())
                }));
                let what: &'static str = sc.what.as_str();
                out.push((
                    what,
                    div()
                        .id(("set-kbd", gi * 1000 + si))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!("{what} — {}", sc.keys)))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(16.0))
                        .py(px(8.0))
                        .border_b_1()
                        .border_color(alpha(fg, 0.06))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().child(what)).child(div().text_size(px(11.5)).text_color(alpha(fg, 0.55)).child(desc)))
                        .child(caps)
                        .into_any_element(),
                ));
            }
        }
        out
    }

    /// Settings' "Claude Code hooks", as the app's: whether Claude is here
    /// and ours installed (asked of Claude, off the UI thread, once a page
    /// opening); "Set up…" shows the exact change and only "Install" makes
    /// it; "Remove" takes it out.
    fn claude_hooks_rows(&mut self, query: &str, fg: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let mut rows = self.agent_hooks_rows(HookAgent::Claude, query, fg, cx);
        rows.extend(self.agent_hooks_rows(HookAgent::Hermes, query, fg, cx));
        rows
    }

    fn agent_hooks_rows(&mut self, which: HookAgent, query: &str, fg: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let (title, who, i) = (which.title(), which.who(), which.index());
        let q = query.trim().to_lowercase();
        if !(q.is_empty() || title.to_lowercase().contains(&q) || settings::description(title).to_lowercase().contains(&q)) {
            return Vec::new();
        }
        if !self.hooks[i].asked {
            self.hooks[i].asked = true;
            self.claude_hooks_refresh(which, cx);
        }
        let accent = self.theme.accent;
        let h = &self.hooks[i];
        let note = h.note.clone().unwrap_or_else(|| match &h.status {
            None => format!("Looking for {who}…"),
            Some(None) => format!("{who} was not found on PATH."),
            Some(Some(Err(e))) => format!("{who} could not say: {e}"),
            Some(Some(Ok(true))) => "Installed.".into(),
            Some(Some(Ok(false))) if h.preview_open => "This is what installing does:".into(),
            Some(Some(Ok(false))) => "Not installed.".into(),
        });
        let installed = matches!(h.status, Some(Some(Ok(true))));
        let claude_here = matches!(h.status, Some(Some(_)));
        let mut control = div().flex().flex_col().gap(px(6.0)).child(
            div().id(("hooks-note", i)).role(Role::Status).aria_label(SharedString::from(note.clone())).text_size(px(12.0)).text_color(alpha(fg, 0.7)).child(note),
        );
        if h.preview_open && !installed {
            let preview = which.preview();
            control = control.child(
                div()
                    .id(("hooks-preview", i))
                    .role(Role::Note)
                    .aria_label(SharedString::from(preview.clone()))
                    .p(px(8.0))
                    .rounded(px(4.0))
                    .bg(alpha(fg, 0.08))
                    .text_size(px(11.0))
                    .font_family(self.theme.font_family.clone())
                    .children(preview.lines().map(|l| div().child(SharedString::from(l.to_string()))).collect::<Vec<_>>()),
            );
        }
        if claude_here && !h.busy {
            let mut buttons = div().flex().gap(px(6.0));
            if installed {
                buttons = buttons.child(list_pill(format!("{}-{i}", "hooks-remove").into(), "Remove".into(), format!("{title}: Remove").into(), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| ws.claude_hooks_act(which, false, cx))));
            } else {
                buttons = buttons.child(list_pill(format!("{}-{i}", "hooks-setup").into(), "Set up…".into(), format!("{title}: Set up").into(), h.preview_open, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| {
                    ws.hooks[i].preview_open = !ws.hooks[i].preview_open;
                    ws.hooks[i].note = None;
                    cx.notify();
                })));
                if h.preview_open {
                    buttons = buttons.child(list_pill(format!("{}-{i}", "hooks-install").into(), "Install".into(), format!("{title}: Install").into(), false, fg, accent).on_click(cx.listener(move |ws, _e, _w, cx| ws.claude_hooks_act(which, true, cx))));
                }
            }
            control = control.child(buttons);
        }
        vec![(title, list_row(title, fg, control.into_any_element()))]
    }

    fn claude_hooks_refresh(&mut self, which: HookAgent, cx: &mut Context<Self>) {
        let i = which.index();
        cx.spawn(async move |this, cx| {
            let status = cx.background_executor().spawn(async move { which.installed() }).await;
            trace(&format!("{}: {}", which.title(), match &status { None => "not found".into(), Some(Ok(i)) => format!("installed {i}"), Some(Err(e)) => format!("error {e}") }));
            let _ = this.update(cx, |ws, cx| {
                ws.hooks[i].status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    fn claude_hooks_act(&mut self, which: HookAgent, install: bool, cx: &mut Context<Self>) {
        let i = which.index();
        self.hooks[i].busy = true;
        self.hooks[i].note = Some(if install { "Installing…" } else { "Removing…" }.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = cx
                .background_executor()
                .spawn(async move { which.act(install) })
                .await;
            trace(&format!("{}: {} {}", which.title(), if install { "install" } else { "remove" }, match &done { Ok(()) => "ok".into(), Err(e) => format!("failed: {e}") }));
            let _ = this.update(cx, |ws, cx| {
                ws.hooks[i].busy = false;
                ws.hooks[i].preview_open = false;
                ws.hooks[i].note = done.err();
                ws.claude_hooks_refresh(which, cx);
            });
        })
        .detach();
    }

    /// Settings → Diagnostics' "Where the logs are", as the app's: the
    /// folder, and a button that opens it.
    fn diagnostics_rows(&self, query: &str, fg: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let title = "Where the logs are";
        let q = query.trim().to_lowercase();
        if !(q.is_empty() || title.to_lowercase().contains(&q) || settings::description(title).to_lowercase().contains(&q)) {
            return Vec::new();
        }
        let dir = state_dir().display().to_string();
        let control = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().id("logs-where").role(Role::Note).aria_label(SharedString::from(format!("Logs: {dir}"))).text_size(px(12.0)).text_color(alpha(fg, 0.7)).child(dir))
            .child(
                div().flex().child(
                    list_pill("logs-open".into(), "Open logs folder".into(), "Diagnostics: Open logs folder".into(), false, fg, self.theme.accent).on_click(cx.listener(|_ws, _e, _w, _cx| open_logs_folder())),
                ),
            );
        vec![(title, list_row(title, fg, control.into_any_element()))]
    }

    /// Settings → About, as the app's: the version with the logs folder
    /// beside it, who made it, and its links.
    fn about_rows(&self, query: &str, fg: u32, accent: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let q = query.trim().to_lowercase();
        if !q.is_empty() && !"about gterminal version made by gus catalano guscatalano.dev source on github logs".contains(&q) {
            return Vec::new();
        }
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            div()
                .id(id)
                .role(Role::Link)
                .aria_label(label)
                .text_color(rgb(accent))
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(label)
                .on_click(cx.listener(move |_ws, _e, _w, cx| {
                    if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
                        trace(&format!("about: open {url} (not, GTPROTO_NO_OPEN)"));
                    } else {
                        trace(&format!("about: open {url}"));
                        cx.open_url(url);
                    }
                }))
        };
        let app = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .text_size(px(15.0))
            .child(SharedString::from(format!("GTerminal {}", updates::CURRENT)))
            .child(
                div()
                    .id("about-logs")
                    .role(Role::Button)
                    .aria_label("Open logs folder")
                    .px(px(9.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(alpha(fg, 0.2))
                    .bg(alpha(fg, 0.04))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .tooltip(|_w, cx| tip(cx, "ui.log (what this window did), history (session transcripts), sessions (checkpoints)"))
                    .child("Open logs folder")
                    .on_click(cx.listener(|_ws, _e, _w, _cx| open_logs_folder())),
            );
        vec![(
            "About",
            div()
                .id("about-block")
                .role(Role::Group)
                .aria_label("About")
                .flex()
                .flex_col()
                .gap(px(6.0))
                .py(px(10.0))
                .child(app)
                .child(div().text_color(alpha(fg, 0.75)).child("Made by Gus Catalano"))
                .child(div().flex().flex_row().gap(px(14.0)).child(link("about-site", "guscatalano.dev", "https://guscatalano.dev")).child(link("about-source", "Source on GitHub", "https://github.com/guscatalano/GTerminal")))
                .into_any_element(),
        )]
    }

    fn update_rows(&self, query: &str, fg: u32, cx: &mut Context<Self>) -> Vec<(&'static str, gpui::AnyElement)> {
        let config = mux::read_config();
        let q = query.trim().to_lowercase();
        let row = |title: &'static str, desc: &'static str, control: gpui::AnyElement| {
            div()
                .id(SharedString::from(format!("set-row-{title}")))
                .role(Role::Group)
                .aria_label(title)
                .flex()
                .flex_row()
                .items_start()
                .gap(px(16.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(alpha(fg, 0.06))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().child(title)).when(!desc.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(alpha(fg, 0.55)).child(desc))))
                .child(control)
                .into_any_element()
        };
        let button = |id: &'static str, label: SharedString| {
            div().id(id).role(Role::Button).aria_label(label.clone()).px(px(9.0)).py(px(3.0)).rounded(px(4.0)).border_1().border_color(alpha(fg, 0.2)).bg(alpha(fg, 0.04)).cursor_pointer().child(label)
        };
        let status = |text: SharedString| div().max_w(px(320.0)).text_color(alpha(fg, 0.8)).child(text);
        let channel = match mux::channel() {
            "" => String::new(),
            c => format!(" ({c} channel)"),
        };
        let mut out: Vec<(&'static str, gpui::AnyElement)> = Vec::new();
        out.push(("This build", row("This build", "", status(format!("Running {}{channel}.", updates::CURRENT).into()).into_any_element())));
        if let Some(v) = self.update.clone().filter(|v| updates::reminds(Some(v), &config)) {
            let control = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(button("update-clear", "Clear the reminder".into()).on_click(cx.listener(move |_ws, _e, _w, cx| {
                    let mut config = mux::read_config();
                    config["update_dismissed"] = v.version.clone().into();
                    let _ = mux::write_config(&config);
                    trace(&format!("update: reminder cleared for {}", v.version));
                    cx.notify();
                })))
                .child(div().text_size(px(11.5)).text_color(alpha(fg, 0.55)).child("Removes the dot until a version newer than this one is out."));
            out.push(("Update reminder", row("Update reminder", "The dot on the gear when a newer version is out.", control.into_any_element())));
        }
        let mut updating = div().flex().flex_col().gap(px(4.0)).child(status(self.update_note.clone())).child(div().max_w(px(320.0)).text_size(px(11.5)).text_color(alpha(fg, 0.55)).child(if updates::package_family().is_some() {
            "Installed from the Microsoft Store, so the Store applies updates. Closing keeps your shells."
        } else {
            "Installing is the app's for now: its Settings → Updates installs any version, and closing keeps your shells."
        }));
        if let Some(v) = self.update.clone() {
            updating = updating.child(button("update-page", if updates::package_family().is_some() { format!("Update to {} in the Store", v.version) } else { format!("See what is new in {}", v.version) }.into()).on_click(cx.listener(move |_ws, _e, _w, cx| {
                let url = updates::update_page(&v, updates::package_family().as_deref());
                if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
                    trace(&format!("update: open {url} (not, GTPROTO_NO_OPEN)"));
                } else {
                    trace(&format!("update: open {url}"));
                    cx.open_url(&url);
                }
            })));
        }
        out.push(("Updating", row("Updating", "", updating.into_any_element())));
        out.retain(|(t, _)| q.is_empty() || t.to_lowercase().contains(&q) || "updates".contains(&q));
        out
    }

    fn settings_page(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let bg = self.theme.bg;
        let accent = self.theme.accent;
        let config = mux::read_config();
        let themes: Vec<(String, String)> = themes::custom(&config).into_iter().chain(themes::builtin().iter().cloned()).map(|d| (d.key, d.label)).collect();
        let theme_default = themes::chosen(&config).transparency.unwrap_or(100).to_string();
        let Some(page) = self.settings.as_mut() else { return div().into_any_element() };
        let query_field = page.query.clone();
        let query = query_field.text().to_string();
        let editing = page.editing.clone();
        let caret = (self.blink_at.elapsed().as_millis() / BLINK_MS) % 2 == 0;
        let choosing = page.choosing;
        let hotkey_bad: Option<String> = page.hotkey_bad.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_millis(2500)).map(|(t, _)| t.clone());
        let hotkey = (page.hotkey_capture, hotkey_bad.as_deref());
        let scroll = page.scroll.clone();
        // A jump opens the page that holds its section.
        if let Some(section) = page.jump.take() {
            page.pane = settings::group_of(section);
            page.scroll.scroll_to_top_of_item(0);
            trace(&format!("settings: jump {section} ({})", page.pane));
        }
        let pane = page.pane;
        let searching = !query.trim().is_empty();

        // The rows the search leaves, in the app's page and section order:
        // every page's while searching, else the one on show.
        let mut children: Vec<gpui::AnyElement> = Vec::new();
        let mut shown_titles = Vec::new();
        let mut counts: HashMap<&'static str, usize> = HashMap::new();
        for (group, sub, sections) in settings::GROUPS {
            if !searching && *group != pane {
                continue;
            }
            let before = shown_titles.len();
            let mut group_rows: Vec<gpui::AnyElement> = Vec::new();
            for section in *sections {
                let mut rows: Vec<&'static settings::Row> = settings::ROWS
                    .iter()
                    .filter(|r| r.section == *section && settings::shown(r, &config) && settings::matches(r, &query, &settings::labels(r, &themes)))
                    .collect();
                settings::in_app_order(&mut rows);
                let drawn = match *section {
                    "Updates" => self.update_rows(&query, fg, cx),
                    "Remote control" => self.remote_rows(&query, fg, accent, cx),
                    "Keyboard shortcuts" => self.shortcut_rows(&query, fg),
                    "About" => self.about_rows(&query, fg, accent, cx),
                    "Diagnostics" => self.diagnostics_rows(&query, fg, cx),
                    _ => Vec::new(),
                };
                // Rows drawn here, after one of the section's: custom themes
                // after Theme, Templates and Workspaces after Default
                // directory, the bar's three lists after Refresh (ms), as the
                // app's.
                let (after, mut presets_here) = match *section {
                    "Theme" => ("theme", Some(self.custom_theme_rows(&query, fg, bg, accent, editing.as_ref(), choosing, caret, cx))),
                    "Sessions" => ("default_cwd", Some(self.preset_rows(&query, fg, bg, accent, editing.as_ref(), choosing, caret, cx))),
                    "Agents" => ("agent_status", Some(self.claude_hooks_rows(&query, fg, cx))),
                    "Status bar" if config["status_bar"].as_bool().unwrap_or(true) => ("status_interval_ms", Some(self.status_list_rows(&query, fg, bg, accent, editing.as_ref(), choosing, caret, cx))),
                    _ => ("", None),
                };
                if rows.is_empty() && drawn.is_empty() && presets_here.as_ref().is_none_or(|p| p.is_empty()) {
                    continue;
                }
                let mut card: Vec<gpui::AnyElement> = Vec::new();
                for row in rows {
                    shown_titles.push(row.title);
                    card.push(self_row(row, &config, &theme_default, &themes, editing.as_ref(), choosing, hotkey, caret, fg, bg, accent, cx));
                    if row.key == after {
                        for (title, el) in presets_here.take().into_iter().flatten() {
                            shown_titles.push(title);
                            card.push(el);
                        }
                    }
                }
                for (title, el) in presets_here.take().into_iter().flatten() {
                    shown_titles.push(title);
                    card.push(el);
                }
                for (title, el) in drawn {
                    shown_titles.push(title);
                    card.push(el);
                }
                // A page's only section, named as the page, has no heading:
                // the page title already says it.
                if !(sections.len() == 1 && section == group) {
                    group_rows.push(div().pt(px(14.0)).pb(px(6.0)).px(px(4.0)).text_size(px(12.0)).text_color(alpha(fg, 0.6)).child(*section).into_any_element());
                }
                group_rows.push(
                    div()
                        .id(SharedString::from(format!("settings-card-{section}")))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(alpha(fg, 0.1))
                        .bg(alpha(fg, 0.025))
                        .px(px(18.0))
                        .children(card)
                        .into_any_element(),
                );
            }
            counts.insert(*group, shown_titles.len() - before);
            if group_rows.is_empty() {
                continue;
            }
            children.push(
                div()
                    .id(SharedString::from(format!("settings-group-{group}")))
                    .role(Role::Heading)
                    .aria_label(SharedString::from(*group))
                    .when(!children.is_empty(), |d| d.pt(px(30.0)))
                    .text_size(px(22.0))
                    .text_color(rgb(fg))
                    .child(*group)
                    .into_any_element(),
            );
            children.push(div().pb(px(6.0)).text_size(px(13.0)).text_color(alpha(fg, 0.6)).child(*sub).into_any_element());
            children.extend(group_rows);
        }
        static LAST: Mutex<String> = Mutex::new(String::new());
        let summary = format!("{query:?} shows {shown_titles:?}");
        if let Ok(mut last) = LAST.lock() {
            if *last != summary {
                trace(&format!("settings: search {summary}"));
                *last = summary;
            }
        }
        let empty = shown_titles.is_empty();

        // The sidebar: one entry per page, the one on show marked, and while
        // searching how many matches each page has, dimmed where none.
        let nav = div().flex().flex_col().gap(px(2.0)).children(settings::GROUPS.iter().map(|(g, _, _)| {
            let g = *g;
            let n = counts.get(g).copied().unwrap_or(0);
            let active = !searching && g == pane;
            let dim = searching && n == 0;
            div()
                .id(SharedString::from(format!("settings-tab-{g}")))
                .role(Role::Tab)
                .aria_label(SharedString::from(g))
                .aria_selected(active)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(34.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .text_color(alpha(fg, if dim { 0.35 } else if active { 1.0 } else { 0.72 }))
                .when(active, |d| d.bg(alpha(fg, 0.08)))
                .hover(move |s| s.bg(alpha(fg, 0.08)))
                .cursor_pointer()
                .child(div().w(px(3.0)).h(px(14.0)).rounded(px(2.0)).when(active, |d| d.bg(rgb(accent))))
                .child(div().flex_1().child(g))
                .when(searching && n > 0, |d| d.child(div().text_size(px(11.0)).text_color(alpha(fg, 0.5)).child(n.to_string())))
                .on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_mut() {
                        p.pane = g;
                        p.query = field::Field::default();
                        p.scroll.scroll_to_top_of_item(0);
                        trace(&format!("settings: page {g}"));
                    }
                    cx.notify();
                }))
        }));
        let search = div()
            .id("settings-search")
            .role(Role::SearchInput)
            .aria_label(SharedString::from(format!("Search settings: {query}")))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(alpha(fg, 0.15))
            .bg(alpha(fg, 0.04))
            .text_color(rgb(fg))
            .cursor(gpui::CursorStyle::IBeam)
            // The search has the keys unless a row's field is being typed in.
            .child(query_field.element("Search settings", editing.is_none() && self.blink_on(), field_look(fg, accent)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                ws.commit_setting_edit(cx);
                if let Some(p) = ws.settings.as_mut() {
                    p.query.press(e.position, e.modifiers.shift, e.click_count);
                }
                ws.blink_at = Instant::now();
                cx.notify();
            }));
        let side = div()
            .id("settings-side")
            .role(Role::Navigation)
            .aria_label("Settings pages")
            .w(px(232.0))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(18.0))
            .border_r_1()
            .border_color(alpha(fg, 0.1))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .pl(px(10.0))
                    .child(div().flex_1().text_size(px(17.0)).child("Settings"))
                    .child(
                        div()
                            .id("settings-close")
                            .role(Role::Button)
                            .aria_label("Close (Esc)")
                            .px(px(8.0))
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(|ws, _e, _w, cx| ws.close_settings(cx))),
                    ),
            )
            .child(search)
            .child(nav);
        div()
            .id("settings-page")
            .font_family(ui_font(&self.theme))
            .role(Role::Dialog)
            .aria_label("Settings")
            .size_full()
            .flex()
            .flex_row()
            .bg(alpha(bg, 0.97))
            .text_color(rgb(fg))
            .text_size(px(13.0))
            .child(side)
            .child(
                div()
                    .id("settings-list")
                    .role(Role::List)
                    .aria_label("Settings list")
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div().w_full().flex().flex_row().justify_center().child(
                            div()
                                .w_full()
                                .max_w(px(780.0))
                                .px(px(36.0))
                                .pt(px(26.0))
                                .pb(px(56.0))
                                .flex()
                                .flex_col()
                                .children(children)
                                .when(empty, |d| d.child(div().pt(px(20.0)).text_color(alpha(fg, 0.5)).child("Nothing here matches."))),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// What the window itself puts in the status bar.
    fn status_here(&self) -> status::Here {
        let (clock, clock_rows) = status::clock();
        let pane = self.tabs.get(self.active).map(|t| t.focused);
        let info = pane.and_then(|p| self.panes.get(&p)).and_then(|p| p.info.clone()).unwrap_or_default();
        let count = |want: sidebar::State| {
            self.sessions.iter().filter(|v| sidebar::state(v["expires_ms"].as_u64(), v["alive"].as_bool(), false, false) == want).count()
        };
        status::Here {
            clock,
            clock_rows,
            pid: info.pid.map(|p| p as u32),
            running: info.running,
            cwd: info.cwd,
            tabs: self.tabs.len(),
            panes: self.tabs.iter().map(|t| layout::leaves(&t.layout).len()).sum(),
            hidden: self.parked.iter().map(|p| layout::leaves(&p.tree).len()).sum(),
            detached: self.sessions.iter().filter(|v| v["attached"] != Value::Bool(true) && v["expires_ms"].as_u64().unwrap_or(0) == 0 && v["alive"] != Value::Bool(false)).count(),
            ended: self.sessions.iter().filter(|v| v["alive"] == Value::Bool(false)).count(),
            closing: count(sidebar::State::Closing),
            known: self.sessions.len(),
            playing: if self.track_fetched || self.track.is_some() { playing::status_text(self.track.as_ref(), self.track_fetched) } else { String::new() },
            track: self.track.clone(),
            frames: self.frames.iter().copied().collect(),
            extra: self.status_extra.clone(),
            config: mux::read_config(),
        }
    }

    fn status_button(&mut self, b: &status::Button, cx: &mut Context<Self>) {
        trace(&format!("status: button {b:?}"));
        if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
            return;
        }
        match b {
            status::Button::Run(_, cmd) => {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", cmd]).creation_flags(0x0800_0000).spawn();
            }
            status::Button::Link(_, url) => cx.open_url(url),
        }
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> (gpui::AnyElement, Option<gpui::AnyElement>) {
        let fg = self.theme.fg;
        let here = self.status_here();
        let ids = status::item_ids(&mux::read_config());
        let half = ids.len() / 2;
        let mut panel = None;
        let mut bar = div()
            .id("status-bar")
            .font_family(ui_font(&self.theme))
            .role(Role::Toolbar)
            .aria_label("Status bar")
            .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
            .flex()
            .flex_row()
            .items_center()
            .h(px(22.0))
            .px(px(6.0))
            .gap(px(2.0))
            .bg(alpha(self.theme.bg, see_through(&self.theme, self.cover.is_some()).2))
            .border_t_1()
            .border_color(alpha(fg, 0.12))
            .text_size(px(11.5))
            .text_color(alpha(fg, 0.8));
        for (i, id) in ids.iter().enumerate() {
            let Some(item) = status::item(id, &self.stats, &here) else { continue };
            if i == half {
                bar = bar.child(div().flex_1());
            }
            let open = self.status_open.as_deref() == Some(id.as_str());
            if open {
                let buttons = item.buttons.clone();
                // Centred on the item, just above the bar, kept in the
                // window, as the app's placeStatusDetail; from what the
                // last frame measured.
                let (spot, size) = {
                    let s = self.status_spots.borrow();
                    (s.0.get(id.as_str()).copied(), s.1)
                };
                // Centred by layout in a band symmetric about the item, so
                // no measuring is needed; only a panel wider than that band
                // (an item near an edge) is placed from its measured width,
                // clamped inside the window.
                let win = self.viewport.width;
                let place = spot.map(|b| {
                    let c = b.center().x;
                    let half = (c - px(4.0)).min(win - c - px(4.0)).max(px(0.0));
                    if size.width > px(0.0) && size.width > half * 2.0 {
                        Err((c - size.width / 2.0).max(px(4.0)).min((win - size.width - px(4.0)).max(px(4.0))))
                    } else {
                        Ok((c - half, half * 2.0))
                    }
                });
                let spots = self.status_spots.clone();
                let centre = spot.map(|b| f32::from(b.center().x).round() as i32);
                let said = Rc::new(std::cell::Cell::new(None::<(i32, i32)>));
                let detail = div()
                        .id("status-detail")
                        .role(Role::Dialog)
                        .aria_label(SharedString::from(item.label.clone()))
                        .flex_none()
                        .occlude()
                        .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                        .child(
                            gpui::canvas(
                                move |b, window, _cx| {
                                    let mut s = spots.borrow_mut();
                                    if s.1 != b.size {
                                        s.1 = b.size;
                                        // A refresh asked for while painting
                                        // is dropped; ask for the next frame.
                                        window.on_next_frame(|w, _| w.refresh());
                                    }
                                    // Where it was drawn, for the checks.
                                    let span = (f32::from(b.left()).round() as i32, f32::from(b.right()).round() as i32);
                                    if said.get() != Some(span) {
                                        said.set(Some(span));
                                        if let Some(c) = centre {
                                            trace(&format!("status: panel {}..{} over {c}", span.0, span.1));
                                        }
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .min_w(px(240.0))
                        .p(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgb(self.theme.bg))
                        .border_1()
                        .border_color(alpha(fg, 0.2))
                        .text_size(px(12.0))
                        .text_color(rgb(fg))
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(div().pb(px(4.0)).child(item.label.clone()))
                        .children(item.rows.into_iter().enumerate().map(move |(j, (k, v))| {
                            div()
                                .id(("status-row", j))
                                .flex()
                                .flex_row()
                                .gap(px(12.0))
                                .role(Role::Row)
                                .aria_label(SharedString::from(format!("{k}: {v}")))
                                .child(div().w(px(110.0)).text_color(alpha(fg, 0.55)).child(k))
                                .child(div().flex_1().child(v))
                        }))
                        .when(!buttons.is_empty(), |d| {
                            d.child(div().flex().flex_row().gap(px(6.0)).pt(px(6.0)).children(buttons.into_iter().enumerate().map(|(j, b)| {
                                let name = match &b {
                                    status::Button::Run(n, _) | status::Button::Link(n, _) => *n,
                                };
                                div()
                                    .id(("status-btn", j))
                                    .role(Role::Button)
                                    .aria_label(SharedString::from(name))
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(alpha(fg, 0.1))
                                    .hover(move |s| s.bg(alpha(fg, 0.2)))
                                    .cursor_pointer()
                                    .child(name)
                                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.status_button(&b, cx)))
                            })))
                        });
                let band = div().absolute().bottom(px(28.0));
                panel = Some(match place {
                    Some(Ok((left, width))) => band.left(left).w(width).flex().flex_row().justify_center().child(detail).into_any_element(),
                    Some(Err(left)) => band.left(left).child(detail).into_any_element(),
                    None => band.left(px(8.0)).child(detail).into_any_element(),
                });
            }
            let id = id.clone();
            let spots = self.status_spots.clone();
            let spot_id = id.clone();
            let tip_text: SharedString = format!("{} — click for details", item.label).into();
            bar = bar.child(
                div()
                    .id(SharedString::from(format!("status-{id}")))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("{}: {}", item.label, item.text)))
                    .px(px(6.0))
                    .rounded(px(3.0))
                    .when(open, |d| d.bg(alpha(fg, 0.12)))
                    .hover(move |s| s.bg(alpha(fg, 0.12)))
                    .tooltip(move |_w, cx| tip(cx, tip_text.clone()))
                    .cursor_pointer()
                    .relative()
                    .child(
                        gpui::canvas(
                            move |b, window, _cx| {
                                let mut s = spots.borrow_mut();
                                if s.0.get(&spot_id) != Some(&b) {
                                    s.0.insert(spot_id.clone(), b);
                                    window.on_next_frame(|w, _| w.refresh());
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(item.text)
                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                        ws.status_open = if ws.status_open.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                        trace(&format!("status: detail {:?}", ws.status_open));
                        cx.notify();
                    })),
            );
        }
        (bar.into_any_element(), panel)
    }

    /// "Kill session" on a session no tab holds: ended now, past its grace
    /// window, as the app's killSession; a parked one loses its pill.
    fn kill_session(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(i) = self.tab_of(id) {
            let tab = self.tabs[i].id;
            return self.kill_tab(tab, cx);
        }
        let _ = control(Request::Kill { id });
        let _ = control(Request::Kill { id });
        restore::set_parked(&restore::order_path(&state_dir()), &[id], false);
        self.parked.retain(|p| !layout::leaves(&p.tree).contains(&id));
        trace(&format!("sidebar: killed {id}"));
        cx.notify();
    }

    /// Renaming from the sidebar: the label there becomes the field.
    fn start_side_rename(&mut self, id: u32, cx: &mut Context<Self>) {
        let v = self.sessions.iter().find(|v| v["id"].as_u64() == Some(id as u64)).cloned().unwrap_or(Value::Null);
        let now = match self.tabs.iter().find(|t| t.id == id) {
            Some(t) => self.base_title(t).to_string(),
            None => self.session_name(id, &v),
        };
        self.renaming = Some((id, field::Field::selected(now)));
        self.blink_reset();
        trace(&format!("sidebar: renaming {id}"));
        cx.notify();
    }

    /// A row's ×: the first click arms it ("?" on red), the second within
    /// two seconds does it, as the app's requireConfirm.
    fn side_x(&mut self, id: u32, state: sidebar::State, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.side_armed.is_some_and(|(a, at)| a == id && now.duration_since(at) < keys::CLOSE_WINDOW) {
            self.side_armed = None;
            match state {
                sidebar::State::Open => {
                    if let Some(i) = self.tab_of(id) {
                        let tab = self.tabs[i].id;
                        trace(&format!("sidebar: closed {id}"));
                        self.close_tab(tab, cx);
                    }
                }
                _ => self.kill_session(id, cx),
            }
        } else {
            self.side_armed = Some((id, now));
            trace(&format!("sidebar: × armed on {id}"));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(keys::CLOSE_WINDOW).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
    }

    /// A row right-clicked: an open one's tab menu, or the app's Rename,
    /// Restore and Kill session for the rest.
    fn side_menu(&mut self, id: u32, state: sidebar::State, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        if state == sidebar::State::Open {
            if let Some(i) = self.tab_of(id) {
                return self.open_tab_menu(i, at, cx);
            }
        }
        let items = vec![
            ("Rename".to_string(), MenuAction::SideRename(id)),
            ("Restore".to_string(), MenuAction::SideRestore(id, state)),
            (String::new(), MenuAction::Sep),
            ("Kill session".to_string(), MenuAction::KillSession(id)),
        ];
        self.open_strip_menu("sidebar menu", items, at, cx);
    }

    /// A sidebar row clicked: its tab, its pill, or a tab for it.
    fn sidebar_pick(&mut self, id: u32, state: sidebar::State, cx: &mut Context<Self>) {
        trace(&format!("sidebar: picked {id} {state:?}"));
        match state {
            sidebar::State::Open => {
                if let Some(i) = self.tab_of(id) {
                    self.activate(i, cx);
                }
            }
            _ => self.restore_pick(id, cx),
        }
    }

    fn sidebar(&self, caret: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let open: Vec<u32> = self.tabs.iter().flat_map(|t| layout::leaves(&t.layout)).collect();
        let parked: Vec<u32> = self.parked.iter().flat_map(|p| layout::leaves(&p.tree)).collect();
        let active: Vec<u32> = self.tabs.get(self.active).map(|t| layout::leaves(&t.layout)).unwrap_or_default();
        let mut sections = sidebar::grouped(sidebar::sections(&self.sessions, &open, &parked, &|id, v| self.session_name(id, v), now_ms()), &self.groups);
        let ui = self.ui();
        let dim = chrome::mix(ui.text, 0.5, self.theme.bg);
        let accent = self.theme.accent;
        // Each row's program icon and shell badge, from the daemon's list.
        let looks = |id: u32| {
            let v = self.sessions.iter().find(|v| v["id"].as_u64() == Some(id as u64));
            let running: Vec<String> = v.and_then(|v| v["running"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let shell = v.and_then(|v| v["shell"].as_str()).unwrap_or("").to_string();
            (chrome::icon_for(&running), chrome::shell_badge(&shell))
        };
        // The app's dot colours: open in the accent, hidden and ended dim
        // (ended dimmer still), detached muted, a session you closed red.
        let dot_look = |s: sidebar::State| match s {
            sidebar::State::Open => (accent, 1.0),
            sidebar::State::Hidden | sidebar::State::Exited => (dim, 1.0),
            sidebar::State::Ended => (dim, 0.85),
            sidebar::State::Detached => (ui.muted2, 1.0),
            sidebar::State::Closing => (ui.danger, 1.0),
        };
        let armed = self.side_armed.filter(|(_, at)| at.elapsed() < keys::CLOSE_WINDOW).map(|(id, _)| id);
        let renaming = self.renaming.as_ref().map(|(id, f)| (*id, f));
        let mut n: usize = 0;
        let act = move |id: SharedString, text: &'static str, tip_text: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(SharedString::from(if on { format!("{tip_text} — sure?") } else { tip_text.to_string() }))
                .px(px(5.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .text_size(px(13.0))
                .text_color(rgb(ui.muted))
                .hover(move |s| s.bg(rgb(ui.border2)).text_color(rgb(ui.text)))
                .when(on, |d| d.bg(rgb(ui.danger)).text_color(rgb(0xffffff)).hover(move |s| s.bg(rgb(ui.danger)).text_color(rgb(0xffffff))))
                .cursor_pointer()
                .tooltip(move |_w, cx| tip(cx, tip_text))
                .child(if on { "?" } else { text })
        };
        let agents_on = agents::enabled(&mux::read_config());
        let git_on = self.git_on();

        // Agents that wait for you come first, under their own header, and
        // are not listed again below (agents::side_needs_you), as the app's.
        let agent_tabs = if agents_on { self.agent_tabs() } else { Vec::new() };
        let needs = agents::side_needs_you(&agent_tabs);
        if !needs.is_empty() {
            let tab_key = |id: u32| self.tab_of(id).map(|i| self.tabs[i].id);
            let mut pulled: Vec<sidebar::Row> = Vec::new();
            for s in sections.iter_mut() {
                s.rows.retain(|r| {
                    let hit = r.state == sidebar::State::Open && tab_key(r.id).is_some_and(|t| needs.contains(&t));
                    if hit {
                        pulled.push(r.clone());
                    }
                    !hit
                });
            }
            pulled.sort_by_key(|r| tab_key(r.id).and_then(|t| needs.iter().position(|n| *n == t)));
            // Without groups the rows below would have no header of their
            // own, and would read as more of the ones that need you.
            // A section the pull emptied goes, header and all: with every
            // tab waiting, an empty one was left below them.
            sections.retain(|s| !s.rows.is_empty() || s.group.is_some());
            if let Some(first) = sections.iter_mut().find(|s| s.header.is_none() && s.group.is_none()) {
                first.header = Some("Other sessions".to_string());
            }
            sections.insert(0, sidebar::Section { header: Some("Needs you".to_string()), group: None, rows: pulled });
        }
        let pip_ring = ui.sidebar;
        let list = div()
            .id("sidebar-list")
            .role(Role::List)
            .aria_label("Sessions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(6.0))
            .children(sections.into_iter().enumerate().map(|(si, s)| {
                let group = s.group.clone();
                div()
                    .children(s.header.map(|h| {
                        div()
                            .id(("side-header", si))
                            .role(Role::Heading)
                            .aria_label(SharedString::from(h.clone()))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            // A group's: its colour's dot, and its menu on a
                            // right-click, as the app's.
                            .children(group.as_ref().map(|(_, c)| div().flex_none().size(px(8.0)).rounded_full().bg(rgb(*c))))
                            .when_some(group.clone(), |d, (gid, _)| {
                                d.tooltip(|_w, cx| tip(cx, "Right-click for group actions (rename, color, ungroup)"))
                                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        ws.open_group_menu(&gid, e.position, cx);
                                    }))
                            })
                            .px(px(10.0))
                            .pt(px(10.0))
                            .pb(px(4.0))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(if h == "Needs you" { chrome::mix(chrome::WAIT, 0.85, ui.text) } else { ui.muted2 }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(h.to_uppercase())
                    }))
                    .children(s.rows.into_iter().map(|r| {
                        n += 1;
                        let (id, state) = (r.id, r.state);
                        let lit = active.contains(&id);
                        let (icon, (badge, badge_bg, badge_why)) = looks(id);
                        let why = r.why;
                        let (dot_c, dot_a) = dot_look(state);
                        let tab_i = if state == sidebar::State::Open { self.tab_of(id) } else { None };
                        let x_tip = match state {
                            sidebar::State::Open => "Close — click twice",
                            sidebar::State::Ended | sidebar::State::Exited => "Forget this session and its output — click twice",
                            sidebar::State::Closing => "Kill now — click twice",
                            _ => "Kill session — click twice",
                        };
                        let editing = renaming.filter(|(r, _)| *r == id).map(|(_, f)| f);
                        let label: gpui::AnyElement = match editing {
                            Some(f) => div()
                                .id(("side-rename", n))
                                .role(Role::TextInput)
                                .aria_label(SharedString::from(format!("Rename: {}", f.text())))
                                .flex_1()
                                .min_w_0()
                                .cursor(gpui::CursorStyle::IBeam)
                                .child(f.element("", caret, field_look(fg, accent)))
                                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                                    cx.stop_propagation();
                                    if let Some((_, f)) = ws.renaming.as_mut() {
                                        f.press(e.position, e.modifiers.shift, e.click_count);
                                        ws.blink_reset();
                                        cx.notify();
                                    }
                                }))
                                .into_any_element(),
                            None => div().flex_1().overflow_hidden().whitespace_nowrap().text_ellipsis().child(r.label.clone()).into_any_element(),
                        };
                        let title: SharedString = r.label.clone().into();
                        // What its agent is doing: a dot on the badge's
                        // corner, and a second line only when it has
                        // something to say (agents::side_look).
                        let look = tab_i.and_then(|i| self.tab_agent(i)).and_then(|(_, a)| agents::side_look(Some(&a), agents_on, agents::clock));
                        let waiting = look.as_ref().is_some_and(|(b, _)| b.state == agents::State::Blocked);
                        let line = look.as_ref().and_then(|(b, l)| l.clone().map(|l| (b.state, l)));
                        let two_line = line.is_some();
                        let pip = look.map(|(b, _)| {
                            let label: SharedString = b.label.clone().into();
                            let d = div()
                                .id(("side-pip", n))
                                .role(Role::Status)
                                .aria_label(label.clone())
                                .absolute()
                                // The app's is 10 px with a ring drawn
                                // outside it; a GPUI border is drawn
                                // inside, so the box is the ring wider.
                                .right(px(-7.5))
                                .bottom(px(-7.5))
                                .size(px(13.0))
                                .rounded_full()
                                .border_2()
                                .border_color(rgb(pip_ring))
                                .flex()
                                .items_center()
                                .justify_center()
                                // Larger than the app's 7 px: GPUI draws
                                // text that small too soft to read.
                                .text_size(px(9.0))
                                .font_weight(gpui::FontWeight::BLACK)
                                .text_color(rgb(self.theme.bg))
                                .tooltip(move |_w, cx| tip(cx, label.clone()))
                                .child(b.glyph);
                            match b.state {
                                agents::State::Blocked => d.bg(rgb(chrome::WAIT)),
                                agents::State::Done => d.bg(rgb(ui.accent)),
                                // A ring while it works: the accent round a
                                // hollow middle.
                                agents::State::Working => d.bg(rgb(pip_ring)).border_color(rgb(ui.accent)),
                                _ => d.bg(rgb(ui.muted2)),
                            }
                        });
                        let label: gpui::AnyElement = match line {
                            Some((st, text)) => div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(label)
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(match st {
                                            agents::State::Blocked => chrome::mix(chrome::WAIT, 0.8, ui.text),
                                            agents::State::Done => chrome::mix(ui.accent, 0.7, ui.text),
                                            _ => ui.muted,
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(text),
                                )
                                .into_any_element(),
                            None => label,
                        };
                        div()
                            .id(("side-row", n))
                            .role(Role::ListItem)
                            .aria_label(SharedString::from(format!("{} — {}", r.label, r.why)))
                            .group(SharedString::from(format!("side-row-{n}")))
                            .relative()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .text_color(rgb(ui.muted))
                            .when(lit, |d| d.bg(rgb(ui.panel)).text_color(rgb(ui.text)))
                            .hover(move |s| if lit { s } else { s.bg(rgb(ui.hover)) })
                            // A second line: the dot and badge stay on the
                            // first, as the app's .two-line.
                            .when(two_line, |d| d.items_start())
                            .when(waiting, |d| {
                                let tint = |p: f32| rgb(chrome::mix(chrome::WAIT, p, ui.sidebar));
                                d.bg(tint(if lit { 0.2 } else { 0.12 })).hover(move |s| s.bg(tint(0.2)))
                            })
                            .when(tab_i.is_some_and(|i| self.drop_spot.is_some_and(|sp| sp.target == Some(i))), |d| {
                                let before = self.drop_spot.is_some_and(|sp| sp.before);
                                d.when(before, |d| d.border_t_2()).when(!before, |d| d.border_b_2()).border_color(rgb(accent))
                            })
                            .cursor_pointer()
                            .child(div().id(("side-dot", n)).flex_none().when(two_line, |d| d.mt(px(2.0))).text_size(px(10.0)).text_color(gpui::Rgba::from(rgb(dot_c))).opacity(dot_a).tooltip(move |_w, cx| tip(cx, why)).child(r.dot))
                            .child(div().relative().flex_none().when(two_line, |d| d.mt(px(2.0))).children(pip).child(match self.badges.get(&id) {
                                Some(list) => custom_badges(list, ui.accent, ("side-badges", n)),
                                None => div()
                                    .flex_none()
                                    .px(px(3.0))
                                    .rounded(px(3.0))
                                    .bg(rgb(badge_bg))
                                    .text_color(rgb(0xffffff))
                                    .text_size(px(8.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(badge)
                                    .into_any_element(),
                            }))
                            .when(!icon.is_empty(), |d| d.child(div().flex_none().w(px(16.0)).child(icon)))
                            .child(label)
                            // Its repo: the branch (a task's marked as one)
                            // and how many files it changed, as the app's
                            // .side-git; gives way to the buttons on hover.
                            .children(git_on.then(|| tab_i.and_then(|i| self.tabs.get(i)).and_then(|t| tasks::git_look(self.git_infos.get(&t.focused).and_then(|g| g.2.as_ref())))).flatten().map(|g| {
                                let tip_text: SharedString = g.tip.clone().into();
                                div()
                                    .id(("side-git", n))
                                    .role(Role::Status)
                                    .aria_label(tip_text.clone())
                                    .flex_none()
                                    .max_w(px(120.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .text_color(rgb(ui.muted2))
                                    .group_hover(SharedString::from(format!("side-row-{n}")), |s| s.invisible())
                                    .when(armed == Some(id), |d| d.invisible())
                                    .tooltip(move |_w, cx| tip(cx, tip_text.clone()))
                                    // A task's branch is its own name over
                                    // again: "task", as the app's.
                                    .when(g.task, |d| d.child(div().flex_none().px(px(4.0)).rounded(px(6.0)).border_1().border_color(alpha(ui.accent, 0.55)).text_size(px(10.0)).text_color(rgb(ui.accent)).child("task")))
                                    .when(!g.task, |d| d.child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(g.text)))
                                    .when(!g.count.is_empty(), |d| d.child(div().flex_none().px(px(4.0)).rounded(px(6.0)).bg(alpha(tasks::ADD, 0.18)).text_color(rgb(tasks::ADD)).font_weight(gpui::FontWeight::SEMIBOLD).child(g.count)))
                            }))
                            // The row's buttons, on hover (or while one waits
                            // for its second click), as the app's side-actions.
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(2.0))
                                    // Over the row's end, taking no room, so
                                    // its repo chip sits at the edge (the
                                    // app's display:none). Shown by
                                    // visibility: a display that changes on
                                    // hover is painted unprepainted, a panic.
                                    .absolute()
                                    .right(px(6.0))
                                    .top_0()
                                    .bottom_0()
                                    .items_center()
                                    .pl(px(6.0))
                                    .bg(rgb(if lit { ui.panel } else { ui.hover }))
                                    .invisible()
                                    .group_hover(SharedString::from(format!("side-row-{n}")), |s| s.visible())
                                    .when(armed == Some(id), |d| d.visible())
                                    .when(state == sidebar::State::Open, |d| {
                                        d.child(act(format!("side-hide-{id}").into(), "–", "Hide (Ctrl+Shift+H)", false).on_click(cx.listener(move |ws, _e, _w, cx| {
                                            cx.stop_propagation();
                                            if let Some(i) = ws.tab_of(id) {
                                                ws.active = i;
                                                trace(&format!("sidebar: hide {id}"));
                                                ws.park_active(cx);
                                            }
                                        })))
                                    })
                                    .child(act(format!("side-x-{id}").into(), "×", x_tip, armed == Some(id)).on_click(cx.listener(move |ws, _e, _w, cx| {
                                        cx.stop_propagation();
                                        ws.side_x(id, state, cx);
                                    }))),
                            )
                            .tooltip(move |_w, cx| tip(cx, badge_why))
                            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| {
                                cx.stop_propagation();
                                ws.side_menu(id, state, e.position, cx);
                            }))
                            .on_click(cx.listener(move |ws, e: &gpui::ClickEvent, _w, cx| {
                                if ws.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                                    return;
                                }
                                // A double click on an open one's name renames it.
                                if e.click_count() >= 2 && state == sidebar::State::Open {
                                    ws.start_side_rename(id, cx);
                                    return;
                                }
                                ws.sidebar_pick(id, state, cx)
                            }))
                            // Open ones reorder by dragging, as the app's.
                            .when_some(tab_i, |d, i| {
                                d.on_drop(cx.listener(|ws, dr: &DraggedTab, _w, cx| ws.move_tab(dr.from, cx)))
                                    .on_drag(DraggedTab { from: i, title: title.clone() }, |d, _at, _w, cx| {
                                        trace(&format!("sidebar: drag {}", d.from));
                                        cx.new(|_| TabGhost(d.title.clone()))
                                    })
                                    .on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedTab>, _w, cx| {
                                        let (b, at) = (e.bounds, e.event.position);
                                        let over = b.contains(&at).then(|| tabs::spot_over(i, f32::from(at.y), f32::from(b.top()), f32::from(b.bottom())));
                                        let next = match over {
                                            Some(s) => Some(s),
                                            None if ws.drop_spot.is_some_and(|s| s.target == Some(i)) => None,
                                            None => return,
                                        };
                                        if ws.drop_spot != next {
                                            trace(&format!("sidebar: drag over {next:?}"));
                                            ws.drop_spot = next;
                                            cx.notify();
                                        }
                                    }))
                            })
                    }))
            }));
        div()
            .id("sidebar")
            .relative()
            .flex()
            .flex_col()
            .w(px(self.sidebar_w))
            .flex_shrink_0()
            .h_full()
            .bg(alpha(ui.sidebar, see_through(&self.theme, self.cover.is_some()).2))
            .border_r_1()
            .border_color(rgb(ui.border))
            .text_size(px(12.0))
            .child(
                div()
                    .id("sidebar-title")
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pt(px(10.0))
                    .px(px(12.0))
                    .pb(px(6.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(ui.muted2))
                    .child("SESSIONS")
                    .child(
                        div()
                            .id("sidebar-collapse")
                            .role(Role::Button)
                            .aria_label("Collapse sidebar (Ctrl+Shift+B)")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .text_size(px(12.0))
                            .text_color(rgb(ui.muted))
                            .hover(move |s| s.bg(rgb(ui.panel)).text_color(rgb(ui.text)))
                            .cursor_pointer()
                            .tooltip(|_w, cx| tip(cx, "Collapse sidebar (Ctrl+Shift+B)"))
                            .child("⟨")
                            .on_click(cx.listener(|ws, _e, _w, cx| ws.toggle_sidebar(cx))),
                    ),
            )
            .child(list)
            .child(
                div()
                    .id("sidebar-legend")
                    .px(px(12.0))
                    .py(px(6.0))
                    .text_size(px(10.5))
                    .text_color(rgb(ui.muted2))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(rgb(ui.border))
                    .child("● open\u{2002}◌ hidden\u{2002}○ detached\u{2002}◍ ended\u{2002}⌛ closing"),
            )
            .child(
                div()
                    .id("sidebar-new")
                    .role(Role::Button)
                    .aria_label("+ new session")
                    .m(px(6.0))
                    .p(px(7.0))
                    .flex()
                    .justify_center()
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(ui.border2))
                    .rounded(px(6.0))
                    .text_color(rgb(ui.muted))
                    .hover(move |s| s.bg(rgb(ui.hover)).text_color(rgb(ui.text)))
                    .cursor_pointer()
                    .child("+ new session")
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        ws.new_shell_menu(e.position, cx)
                    }))
                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| ws.new_shell_menu(e.position, cx))),
            )
            // The edge: drag to resize, double-click to collapse.
            .child(
                div()
                    .id("sidebar-resize")
                    .role(Role::Splitter)
                    .aria_label("Drag to resize — double-click to collapse")
                    .absolute()
                    .top_0()
                    .right(px(-3.0))
                    .w(px(7.0))
                    .h_full()
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .when(self.side_resizing, |d| d.bg(alpha(accent, 0.35)))
                    .hover(move |s| s.bg(alpha(accent, 0.35)))
                    .tooltip(|_w, cx| tip(cx, "Drag to resize — double-click to collapse"))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, e: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if e.click_count >= 2 {
                            ws.side_resizing = false;
                            ws.toggle_sidebar(cx);
                            return;
                        }
                        ws.side_resizing = true;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The right-click menu, at the pointer.
    fn context_menu(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let ui = self.ui();
        let Some(m) = self.menu.as_ref() else { return div().into_any_element() };
        let count = m.items.iter().filter(|(_, a)| !matches!(a, MenuAction::Sep)).count();
        let mut pos = 0;
        let rows: Vec<gpui::AnyElement> = m.items.iter().enumerate().map(|(i, (label, action))| {
            if matches!(action, MenuAction::Sep) {
                // A rule between groups, as the app's menu separators.
                return div().id(("menu-sep", i)).my(px(4.0)).mx(px(6.0)).h(px(1.0)).bg(rgb(ui.border2)).into_any_element();
            }
            pos += 1;
            let dot = menu_dot(action, &ui);
            let armed = m.armed.is_some_and(|(at, when)| at == i && when.elapsed() < MENU_ARM);
            // "Split right (Ctrl+Shift+D)": the name on the left and the
            // keys in their own column on the right, as the app's menus.
            let (name, keys) = menu_keys(label);
            let name = if armed { format!("{name} — sure?") } else { name.to_string() };
            div()
                .id(("menu-row", i))
                .role(Role::MenuItem)
                .aria_label(SharedString::from(if armed { format!("{label} — sure?") } else { label.clone() }))
                .aria_position_in_set(pos)
                .aria_size_of_set(count)
                .flex()
                .items_center()
                .gap(px(24.0))
                .px(px(10.0))
                .py(px(4.0))
                .rounded_sm()
                .when(i == m.sel, |d| d.bg(rgb(ui.hover)))
                .hover(move |s| s.bg(rgb(ui.hover)))
                .when(armed, |d| d.bg(rgb(ui.danger)).text_color(rgb(0xffffff)).hover(move |s| s.bg(rgb(ui.danger))))
                .cursor_pointer()
                .children(dot.map(|c| div().flex_none().size(px(8.0)).mr(px(-16.0)).rounded_full().bg(rgb(c))))
                .child(div().flex_1().whitespace_nowrap().child(SharedString::from(name)))
                .children(keys.map(|k| div().flex_none().text_color(rgb(ui.muted)).child(SharedString::from(k))))
                .on_click(cx.listener(move |ws, _e, _w, cx| ws.menu_choose(i, cx)))
                .into_any_element()
        }).collect();
        // Kept inside the window, as the app's clampMenu: the size is
        // reckoned from the rows, since the menu is laid out after this.
        let widest = m.items.iter().map(|(l, _)| l.chars().count()).max().unwrap_or(0);
        let (w, h) = menu_size(widest, &m.items, m.note.is_some());
        let at = clamp_menu(m.at, (w, h), self.viewport);
        div()
            .id("menu-veil")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                ws.menu = None;
                ws.refocus = true;
                cx.notify();
            }))
            .child(
                div()
                    .id("context-menu")
                    .role(Role::Menu)
                    .aria_label("Terminal menu")
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .min_w(px(220.0))
                    .p(px(4.0))
                    .rounded_md()
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .text_color(rgb(ui.text))
                    .text_size(px(12.0))
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .children(m.note.map(|n| {
                        div()
                            .id("menu-note")
                            .role(Role::Note)
                            .aria_label(n)
                            .px(px(10.0))
                            .py(px(4.0))
                            .max_w(px(260.0))
                            .text_color(alpha(fg, 0.6))
                            .child(n)
                    }))
                    .children(rows),
            )
            .into_any_element()
    }

    /// The restore menu: a row per session no window has open.
    fn restore_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let ui = self.ui();
        let Some(m) = self.restore_menu.as_ref() else { return div().into_any_element() };
        let count = m.entries.len();
        let rows = m.entries.iter().enumerate().map(|(i, e)| {
            let id = e.id;
            let armed = m.armed == Some(id);
            let label: SharedString = if armed { format!("{} · Delete again to end it", e.label).into() } else { e.label.clone().into() };
            div()
                .id(("restore-row", i))
                .role(Role::ListItem)
                .aria_label(label.clone())
                .aria_selected(i == m.sel)
                .aria_position_in_set(i + 1)
                .aria_size_of_set(count)
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(5.0))
                .rounded_md()
                .when(i == m.sel, |d| d.bg(rgb(ui.hover)))
                .hover(move |s| s.bg(rgb(ui.hover)))
                .cursor_pointer()
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
                .child(
                    // The app's menu-kill: × on the row, twice to end it.
                    div()
                        .id(("restore-kill", i))
                        .role(Role::Button)
                        .aria_label(if armed { "Kill session — click again" } else { "Kill session (click twice)" })
                        .flex_none()
                        .px(px(5.0))
                        .rounded(px(4.0))
                        .text_color(rgb(if armed { 0xffffff } else { ui.muted }))
                        .when(armed, |d| d.bg(rgb(ui.danger)))
                        .hover(move |s| s.bg(rgb(ui.danger)).text_color(rgb(0xffffff)))
                        .tooltip(|_w, cx| tip(cx, "Kill session (click twice)"))
                        .child(if armed { "?" } else { "×" })
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            cx.stop_propagation();
                            if let Some(m) = ws.restore_menu.as_mut() {
                                m.sel = i;
                                if m.armed.is_some_and(|a| a != id) {
                                    m.armed = None;
                                }
                            }
                            trace(&format!("restore: × on {id}"));
                            ws.restore_kill(cx);
                        })),
                )
                .on_click(cx.listener(move |ws, _e, _w, cx| ws.restore_pick(id, cx)))
        });
        div()
            .id("restore-veil")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(60.0))
            .on_click(cx.listener(|ws, _e, _w, cx| {
                ws.restore_menu = None;
                ws.refocus = true;
                cx.notify();
            }))
            .child(
                div()
                    .id("restore-menu")
                    .role(Role::List)
                    .aria_label("Restore a detached session")
                    .w(px(420.0))
                    .max_h(gpui::relative(0.7))
                    .overflow_y_scroll()
                    .p(px(8.0))
                    .rounded_lg()
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .text_color(rgb(ui.text))
                    .text_size(px(12.0))
                    .on_click(cx.listener(|_ws, _e, _w, cx| cx.stop_propagation()))
                    .child(div().px(px(10.0)).pb(px(6.0)).text_color(alpha(fg, 0.55)).child("Restore · Enter opens · Delete twice ends · Esc"))
                    .when(count == 0, |d| d.child(div().px(px(10.0)).py(px(5.0)).child("No detached sessions")))
                    .children(rows),
            )
            .into_any_element()
    }

    /// The app's shortcut table, over the terminal.
    /// The shortcuts sheet, as the app's openShortcutsOverlay: a head with
    /// its ×, the groups in two columns of keycaps, and the footer. The
    /// key that opened it, Esc, the × or the backdrop close it.
    fn shortcut_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ui = self.ui();
        let pending: Vec<&str> = shortcuts::PENDING.iter().map(|(k, _)| *k).collect();
        let all = shortcuts::groups();
        // The app's CSS columns: groups flow down the first column, then the
        // second, whole, splitting the rows as evenly as they allow.
        let total: usize = all.iter().map(|g| g.items.len() + 2).sum();
        let mut acc = 0;
        let cut = all
            .iter()
            .position(|g| {
                acc += g.items.len() + 2;
                acc * 2 >= total
            })
            .map(|i| i + 1)
            .unwrap_or(all.len());
        let group = |g: &shortcuts::Group| {
            div()
                .mb(px(14.0))
                .child(div().mt(px(6.0)).mb(px(6.0)).text_size(px(11.0)).text_color(rgb(ui.accent)).child(g.title.to_uppercase()))
                .children(g.items.iter().map(|s| {
                    let soon = pending.contains(&s.keys.as_str());
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .py(px(3.0))
                        .when(soon, |d| d.opacity(0.45))
                        .child(div().flex().flex_row().items_center().gap(px(3.0)).flex_none().children(s.keys.split('+').map(|k| {
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .border_1()
                                .border_b_2()
                                .border_color(rgb(ui.border2))
                                .rounded(px(5.0))
                                .bg(rgb(ui.hover))
                                .text_color(rgb(ui.text))
                                .text_size(px(11.0))
                                .font_family("Cascadia Mono")
                                .child(k.to_string())
                        })))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(rgb(ui.text))
                                .child(s.what.clone())
                                .children(s.only.clone().map(|o| div().text_size(px(11.5)).text_color(rgb(ui.muted)).child(format!("— {o}"))))
                                .when(soon, |d| d.child(div().text_size(px(11.5)).text_color(rgb(ui.muted)).child("not in the prototype yet"))),
                        )
                }))
        };
        let column = |gs: &[shortcuts::Group]| div().flex_1().min_w_0().flex().flex_col().children(gs.iter().map(|g| group(g)));
        let wide = self.viewport.width > px(560.0);
        div()
            .id("shortcuts-veil")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.45))
            .font_family("Segoe UI")
            .child(
                div()
                    .id("shortcuts")
                    .role(Role::Dialog)
                    .aria_label("Keyboard shortcuts")
                    .w((self.viewport.width * 0.92).min(px(760.0)))
                    .max_h(self.viewport.height * 0.84)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(12.0))
                    .bg(rgb(ui.panel))
                    .border_1()
                    .border_color(rgb(ui.border2))
                    .shadow_lg()
                    .text_color(rgb(ui.text))
                    .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(18.0))
                            .py(px(14.0))
                            .border_b_1()
                            .border_color(rgb(ui.border))
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Keyboard shortcuts")
                            .child(
                                div()
                                    .id("shortcuts-close")
                                    .role(Role::Button)
                                    .aria_label("Close (Esc)")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .text_size(px(20.0))
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_color(rgb(ui.muted))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(ui.hover)).text_color(rgb(ui.text)))
                                    .tooltip(|_w, cx| tip(cx, "Close (Esc)"))
                                    .child("×")
                                    .on_click(cx.listener(|ws, _e, _w, cx| {
                                        trace("shortcuts: ×");
                                        ws.close_overlays(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("shortcuts-groups")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(18.0))
                            .pt(px(8.0))
                            .pb(px(4.0))
                            .flex()
                            .when(wide, |d| d.flex_row().gap(px(28.0)).child(column(&all[..cut])).child(column(&all[cut..])))
                            .when(!wide, |d| d.flex_col().child(column(all))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(18.0))
                            .py(px(10.0))
                            .border_t_1()
                            .border_color(rgb(ui.border))
                            .text_size(px(11.5))
                            .text_color(rgb(ui.muted))
                            .child("Press Ctrl+Shift+/ or F1 any time. Also in Settings → Keyboard shortcuts."),
                    ),
            )
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                trace("shortcuts: backdrop");
                ws.close_overlays(cx);
            }))
            .into_any_element()
    }

    /// A tab's panes as elements: splits as flex rows and columns, sized by
    /// their ratio, with a divider between that a drag moves.
    fn pane_tree(&self, tab: u32, focused: u32, many: bool, node: &layout::Node, path: Vec<bool>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let line = alpha(self.theme.fg, 0.14);
        match node {
            layout::Node::Leaf { id } => {
                let id = *id;
                let lit = many && id == focused;
                let number = if self.numbers { self.numbered().iter().position(|p| *p == id).filter(|i| *i < 9) } else { None };
                let ui = self.ui();
                let accent = self.theme.accent;
                let order = self.numbered().iter().position(|p| *p == id).map(|i| i + 1).unwrap_or(0);
                let name = self.pane_title(id);
                let dragging = cx.has_active_drag();
                let hint = self.pane_drop.filter(|(t, _)| *t == id && dragging).map(|(_, side)| side);
                let group: SharedString = format!("pane-{id}").into();
                // A split pane's name bar along its bottom, as the app's
                // .pane-bar: its number, its name, ⧉ to take it out, and
                // the handle that drags it.
                let bar = (many && !self.arranging).then(|| {
                    let title = name.clone();
                    div()
                        .id(("pane-bar", id as usize))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!("Pane {order}: {name}")))
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .pt(px(3.0))
                        .pb(px(3.0))
                        .pl(px(9.0))
                        .pr(px(5.0))
                        .cursor(gpui::CursorStyle::OpenHand)
                        .text_size(px(11.0))
                        .text_color(rgb(if lit { ui.text } else { ui.muted }))
                        .bg(alpha(ui.panel, if lit { 0.92 } else { 0.55 }))
                        .border_t_1()
                        .border_color(rgb(if lit { accent } else { ui.border2 }))
                        .tooltip(|_w, cx| tip(cx, "Drag to move this pane — drop on the tab bar for its own tab"))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(13.0))
                                .px(px(4.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .flex()
                                .justify_center()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(if lit { self.theme.bg } else { ui.text }))
                                .bg(if lit { rgb(accent).into() } else { alpha(ui.muted, 0.28) })
                                .child(format!("{order}")),
                        )
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(name.clone()))
                        .child(
                            div()
                                .id(("pane-out", id as usize))
                                .role(Role::Button)
                                .aria_label("Take this pane out of the split, back to its own tab")
                                .flex_none()
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(3.0))
                                .text_size(px(12.0))
                                .text_color(rgb(ui.muted))
                                .when(!lit, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                                .hover(move |s| s.bg(rgb(ui.hover)).text_color(rgb(ui.text)))
                                .cursor_pointer()
                                .tooltip(|_w, cx| tip(cx, "Take this pane out of the split, back to its own tab"))
                                .child("⧉")
                                .on_mouse_down(gpui::MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |ws, _e, _w, cx| {
                                    trace(&format!("panes: ⧉ on {id}"));
                                    ws.promote(id, cx);
                                })),
                        )
                        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |ws, _e, _w, cx| {
                            if ws.tabs.get(ws.active).is_some_and(|t| t.focused != id) {
                                ws.focus_pane(id, cx);
                            }
                        }))
                        .on_drag(DraggedPane { src: id, title: title.clone() }, |d, _at, _w, cx| {
                            trace(&format!("panes: drag {}", d.src));
                            cx.new(|_| TabGhost(d.title.clone()))
                        })
                });
                // Arranging: a box over the pane, the size of the pane, to
                // drag, as the app's .arrange-box.
                let arrange_box = (many && self.arranging).then(|| {
                    let title = name.clone();
                    div()
                        .id(("arrange-box", id as usize))
                        .role(Role::Group)
                        .aria_label(SharedString::from(format!("Arrange pane {order}: {name}")))
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .border_2()
                        .border_color(rgb(ui.border2))
                        .rounded(px(8.0))
                        .bg(alpha(ui.panel, 0.62))
                        .hover(move |s| s.border_color(rgb(accent)).bg(alpha(ui.panel, 0.78)))
                        .cursor(gpui::CursorStyle::OpenHand)
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(7.0))
                                .px(px(9.0))
                                .py(px(5.0))
                                .bg(rgb(ui.panel))
                                .border_b_1()
                                .border_color(rgb(ui.border2))
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .flex_none()
                                        .min_w(px(16.0))
                                        .px(px(4.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .flex()
                                        .justify_center()
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(self.theme.bg))
                                        .bg(rgb(accent))
                                        .child(format!("{order}")),
                                )
                                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(rgb(ui.text)).child(name.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .overflow_hidden()
                                .text_size(px(40.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(alpha(ui.text, 0.22))
                                .child(format!("{order}")),
                        )
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            trace(&format!("arrange: picked {id}"));
                            ws.focus_pane(id, cx);
                        }))
                        .on_drag(DraggedPane { src: id, title }, |d, _at, _w, cx| {
                            trace(&format!("arrange: drag {}", d.src));
                            cx.new(|_| TabGhost(d.title.clone()))
                        })
                });
                // Where the dragged pane would go: the half it would take,
                // or the whole pane, dashed, for a swap.
                let hint_el = hint.map(|side| {
                    let (l, t, w, h) = match side {
                        layout::Side::Left => (0.0, 0.0, 0.5, 1.0),
                        layout::Side::Right => (0.5, 0.0, 0.5, 1.0),
                        layout::Side::Top => (0.0, 0.0, 1.0, 0.5),
                        layout::Side::Bottom => (0.0, 0.5, 1.0, 0.5),
                        layout::Side::Swap => (0.0, 0.0, 1.0, 1.0),
                    };
                    let swap = side == layout::Side::Swap;
                    div()
                        .id(("drop-hint", id as usize))
                        .absolute()
                        .left(gpui::relative(l))
                        .top(gpui::relative(t))
                        .w(gpui::relative(w))
                        .h(gpui::relative(h))
                        .rounded(px(4.0))
                        .bg(alpha(accent, if swap { 0.10 } else { 0.22 }))
                        .border_2()
                        .when(swap, |d| d.border_dashed())
                        .border_color(rgb(accent))
                });
                let terminal = div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .children(self.panes.get(&id).map(|p| p.view.clone()));
                div()
                    .id(("pane", id as usize))
                    .group(group.clone())
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(terminal)
                    .children(bar)
                    // The focused pane of a split, outlined inside its edge,
                    // as the app's .pane.focused::after.
                    .when(lit, |d| {
                        d.child(div().absolute().top(px(2.0)).left(px(2.0)).right(px(2.0)).bottom(px(2.0)).rounded(px(4.0)).border_1().border_color(alpha(accent, 0.55)))
                    })
                    .children(arrange_box)
                    .children(hint_el)
                    .when(many, |d| {
                        d.on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedPane>, _w, cx| {
                            let (b, at) = (e.bounds, e.event.position);
                            let src = e.drag(cx).src;
                            if b.contains(&at) && src != id {
                                let r = layout::Rect { left: f32::from(b.left()), top: f32::from(b.top()), width: f32::from(b.size.width), height: f32::from(b.size.height) };
                                let side = layout::drop_side_at(r, f32::from(at.x), f32::from(at.y));
                                ws.dragged_pane = Some(src);
                                if ws.pane_drop != Some((id, side)) {
                                    trace(&format!("panes: drag over {id} {side:?}"));
                                    ws.pane_drop = Some((id, side));
                                    ws.pane_to_strip = None;
                                    cx.notify();
                                }
                            } else if ws.pane_drop.is_some_and(|(t, _)| t == id) && !b.contains(&at) {
                                ws.pane_drop = None;
                                cx.notify();
                            }
                        }))
                        .on_drop(cx.listener(move |ws, d: &DraggedPane, _w, cx| {
                            let side = ws.pane_drop.take().filter(|(t, _)| *t == id).map(|(_, s)| s);
                            if let Some(side) = side {
                                ws.move_pane(d.src, id, side, cx);
                            }
                        }))
                    })
                    .children(self.previews.get(&id).map(|pv| self.preview_bar(id, pv.note, cx)))
                    .children(self.pane_hint.as_ref().filter(|h| h.0 == id).map(|(_, text, _)| {
                        div()
                            .id("pane-hint")
                            .role(Role::Status)
                            .aria_label(text.clone())
                            .absolute()
                            .bottom(px(14.0))
                            .left(px(14.0))
                            .right(px(14.0))
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded_md()
                            .bg(alpha(self.theme.bg, 0.96))
                            .border_1()
                            .border_color(alpha(self.theme.fg, 0.3))
                            .text_color(alpha(self.theme.fg, 0.95))
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .child(text.clone())
                            .on_click(cx.listener(|ws, _e, _w, cx| {
                                ws.pane_hint = None;
                                cx.notify();
                            }))
                    }))
                    .children(number.map(|i| {
                        div()
                            .absolute()
                            .top(px(8.0))
                            .left(px(8.0))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded_md()
                            .bg(alpha(self.theme.bg, 0.9))
                            .border_1()
                            .border_color(alpha(self.theme.fg, 0.5))
                            .text_color(alpha(self.theme.fg, 1.0))
                            .text_size(px(20.0))
                            .child(format!("{}", i + 1))
                    }))
                    .into_any_element()
            }
            layout::Node::Split { dir, ratio, a, b } => {
                let row = *dir == layout::Dir::Row;
                let (pa, pb) = ([path.clone(), vec![false]].concat(), [path.clone(), vec![true]].concat());
                let first = self.pane_tree(tab, focused, many, a, pa, cx);
                let second = self.pane_tree(tab, focused, many, b, pb, cx);
                let here = path.clone();
                let divider = div()
                    .id(SharedString::from(format!("divider-{tab}-{path:?}")))
                    .role(Role::Splitter)
                    .aria_label("Divider")
                    .flex_shrink_0()
                    .bg(line)
                    .when(row, |d| d.w(px(DIVIDER)).h_full().cursor_col_resize())
                    .when(!row, |d| d.h(px(DIVIDER)).w_full().cursor_row_resize())
                    .tooltip(|_w, cx| tip(cx, "Drag to resize — double-click to even out"))
                    .on_click({
                        let at = path.clone();
                        cx.listener(move |ws, e: &gpui::ClickEvent, _w, cx| {
                            // A double-click evens the split out, as the app's.
                            if e.click_count() >= 2 {
                                ws.resize_split(tab, &at, 0.5, cx);
                                trace(&format!("panes: evened out {at:?}"));
                                ws.save_state();
                            }
                        })
                    })
                    .on_drag(DraggedDivider { tab, path: path.clone() }, |_, _, _, cx| cx.new(|_| NoGhost));
                div()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .when(row, |d| d.flex_row())
                    .when(!row, |d| d.flex_col())
                    .on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedDivider>, _w, cx| {
                        // Only the split whose divider it is; every split
                        // hears every move.
                        let d = e.drag(cx);
                        if d.tab != tab || d.path != here {
                            return;
                        }
                        let (b, at) = (e.bounds, e.event.position);
                        let r = if row { (at.x - b.left()) / b.size.width } else { (at.y - b.top()) / b.size.height };
                        ws.resize_split(tab, &here, r, cx);
                    }))
                    .on_drop(cx.listener(|ws, _d: &DraggedDivider, _w, _cx| {
                        trace("panes: resized");
                        ws.save_state();
                    }))
                    .child(div().flex_basis(gpui::relative(*ratio)).flex_shrink_0().min_w_0().min_h_0().child(first))
                    .child(divider)
                    .child(div().flex_1().min_w_0().min_h_0().child(second))
                    .into_any_element()
            }
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The frame-rate item measures the real render loop, as the app's
        // requestAnimationFrame meter: every frame while it shows.
        if self.status_on && status::item_ids(&mux::read_config()).iter().any(|i| i == "fps") {
            let now = Instant::now();
            if let Some(t) = self.last_frame {
                let dt = now.duration_since(t).as_secs_f64() * 1000.0;
                if dt > 0.0 && dt < 1000.0 {
                    self.frames.push_back(dt);
                    if self.frames.len() > 90 {
                        self.frames.pop_front();
                    }
                }
            }
            self.last_frame = Some(now);
            window.request_animation_frame();
        } else {
            self.last_frame = None;
        }
        if self.closing {
            window.remove_window();
        }
        if window.is_window_active() {
            if let Some(h) = hwnd_of(window) {
                LAST_FRONT.store(h, std::sync::atomic::Ordering::SeqCst);
            }
        }
        if self.refocus {
            self.refocus = false;
            let viewer = self.history.as_ref().and_then(|h| h.viewer.as_ref()).map(|v| v.view.read(cx).focus_handle().clone());
            match (viewer, self.tabs.get(self.active).and_then(|t| self.panes.get(&t.focused))) {
                (Some(v), _) => v.focus(window, cx),
                (None, Some(p)) if self.prompt.is_none() && self.settings.is_none() && self.history.is_none() && self.task.is_none() => p.view.read(cx).focus_handle().clone().focus(window, cx),
                _ => self.focus.clone().focus(window, cx),
            }
        }
        self.viewport = window.viewport_size();
        self.mark_agents_seen(window);
        let theme = self.theme.clone();
        let strip = self.title_strip(window, cx);
        let content = self.tabs.get(self.active).map(|t| (t.id, t.focused, t.layout.clone()));
        let side_caret = self.caret_showing();
        let side = (self.sidebar_on && !self.zen).then(|| self.sidebar(side_caret, cx));
        let page = if self.settings.is_some() {
            Some(self.settings_page(cx))
        } else if self.history.is_some() {
            Some(self.history_page(cx))
        } else if self.task.is_some() {
            Some(self.task_page(cx))
        } else {
            None
        };
        // Zen keeps the status bar, as the app: it is the one piece of
        // chrome worth keeping there.
        let (status_bar, status_panel) = match self.status_on.then(|| self.status_bar(cx)) {
            Some((b, p)) => (Some(b), p),
            None => (None, None),
        };
        let body = div().flex_1().min_h_0().min_w_0().children(content.map(|(id, focused, tree)| {
            let many = layout::leaves(&tree).len() > 1;
            self.pane_tree(id, focused, many, &tree, Vec::new(), cx)
        }));
        // The art theme, as the app paints it on the whole window: the
        // picture, cover-fitted, under a veil of the theme background - two
        // layers behind everything, which the terminal's unpainted cells and
        // the see-through active tab let show.
        let mut root = div().size_full().relative().flex().flex_row();
        let veil = |a: &theme::Art| {
            div().absolute().top_0().left_0().size_full().bg(linear_gradient(
                180.0,
                linear_color_stop(alpha(theme.bg, a.veil_top), 0.0),
                linear_color_stop(alpha(theme.bg, a.veil_bottom), 1.0),
            ))
        };
        match (&theme.art, &theme.live, &self.cover) {
            // Now Playing with a cover: Spotify's art around it, the cover
            // whole in the middle, the dim over both.
            (_, Some(live), Some(cover)) => {
                root = root.bg(rgb(theme.bg));
                if let Some(u) = &live.under {
                    root = root.child(img(u.image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover)).child(veil(u));
                }
                root = root
                    .child(img(cover.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Contain))
                    .child(div().absolute().top_0().left_0().size_full().bg(alpha(theme.bg, live.dim)));
            }
            (Some(a), _, _) => {
                root = root
                    .bg(rgb(theme.bg))
                    .child(img(a.image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover))
                    .child(veil(a));
                // The theme's grain over its art, tiled at its own size, as
                // the CSS repeats it.
                if let Some((tile, size)) = &theme.grain {
                    let (w, h) = (f32::from(self.viewport.width), f32::from(self.viewport.height));
                    let (cols, rows) = ((w / size).ceil() as usize, (h / size).ceil() as usize);
                    let mut grain = div().absolute().top_0().left_0().size_full().overflow_hidden();
                    for r in 0..rows {
                        for c in 0..cols {
                            grain = grain.child(img(tile.clone()).absolute().left(px(c as f32 * size)).top(px(r as f32 * size)).w(px(*size)).h(px(*size)));
                        }
                    }
                    root = root.child(grain);
                }
            }
            // A preset: its gradients drawn to the window's shape and
            // stretched over it (they are sized in fractions of it), the
            // grid's lines at their own pixels, then the dim, as the app's
            // linear-gradient(overlay) over BG_PRESETS.
            _ if theme.preset.is_some() => {
                let (name, dim) = theme.preset.clone().unwrap_or_default();
                let (w, h) = (f32::from(self.viewport.width), f32::from(self.viewport.height));
                root = root.bg(rgb(theme.bg));
                if let Some(image) = backdrops::preset_image(&name, w / h.max(1.0)) {
                    root = root.child(img(image).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Fill));
                }
                if name == "grid" {
                    root = root.child(
                        gpui::canvas(|_, _, _| (), |bounds, _, window, _| {
                            let (c, thick, _) = backdrops::GRID;
                            let colour = gpui::Rgba { r: c.0, g: c.1, b: c.2, a: c.3 };
                            let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                            let (xs, ys) = backdrops::grid_lines(bw, bh);
                            for x in xs {
                                window.paint_quad(gpui::fill(gpui::Bounds::new(gpui::point(bounds.origin.x + px(x), bounds.origin.y), gpui::size(px(thick), bounds.size.height)), colour));
                            }
                            for y in ys {
                                window.paint_quad(gpui::fill(gpui::Bounds::new(gpui::point(bounds.origin.x, bounds.origin.y + px(y)), gpui::size(bounds.size.width, px(thick))), colour));
                            }
                        })
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    );
                }
                root = root.child(div().absolute().top_0().left_0().size_full().bg(alpha(theme.bg, dim)));
            }
            _ => root = root.bg(rgb(theme.bg)),
        }
        let arrange = self.arranging.then(|| self.arrange_bar(cx));
        let daemon_bar = self.daemon_bar(cx);
        let booting = self.boot.as_ref().is_some_and(|b| b.at.elapsed() > BOOT_SHOW);
        let overlay = if self.close_ask.is_some() {
            Some(self.close_dialog(cx))
        } else if self.badge_pick.is_some() {
            Some(self.badge_picker(cx))
        } else if booting {
            Some(self.boot_progress())
        } else if self.paste_ask.is_some() {
            Some(self.paste_dialog(cx))
        } else if self.clip_view.is_some() {
            Some(self.clip_viewer(cx))
        } else if self.prompt.is_some() {
            Some(self.restore_prompt(cx))
        } else if self.themes_offer {
            Some(self.themes_panel(cx))
        } else if self.menu.is_some() {
            Some(self.context_menu(cx))
        } else if self.restore_menu.is_some() {
            Some(self.restore_list(cx))
        } else {
            self.shortcuts_open.then(|| self.shortcut_list(cx))
        };
        // Only while no terminal can have the keys: tracked always, a click
        // on the tab strip would take them from the terminal.
        let own_focus = self.prompt.is_some() || self.badge_pick.is_some() || self.tabs.is_empty() || self.settings.is_some() || self.task.is_some() || self.history.as_ref().is_some_and(|h| h.viewer.is_none());
        root.when(own_focus, |r| r.track_focus(&self.focus))
            .capture_key_down(cx.listener(Self::on_key))
            // A click anywhere else ends a rename, keeping what was typed.
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                if ws.renaming.is_some() {
                    ws.commit_rename(cx);
                }
                if ws.group_renaming.is_some() {
                    ws.commit_group_rename(cx);
                }
            }))
            // A pane let go over the strip or over another pane: taken here,
            // in the window's own mouse-up, before any element. gpui gives a
            // drop only to an element under the pointer, and neither the
            // strip's drag area nor a pane under its arrange box is one.
            .child({
                let me = cx.entity().downgrade();
                gpui::canvas(|_, _, _| {}, move |_, _, window, _| {
                    let me = me.clone();
                    window.on_mouse_event(move |_e: &gpui::MouseUpEvent, phase, _w, cx| {
                        if phase != gpui::DispatchPhase::Capture || !cx.has_active_drag() {
                            return;
                        }
                        if let Some(ws) = me.upgrade() {
                            ws.update(cx, |ws, cx| {
                                if std::mem::take(&mut ws.widths_dirty) {
                                    save_tab_widths(&ws.tab_widths);
                                    let w: Vec<String> = ws.tab_widths.iter().map(|(k, v)| format!("{k}={v:.0}")).collect();
                                    trace(&format!("tabs: widths {}", w.join(" ")));
                                }
                                let dragged = ws.dragged_pane.take();
                                if let Some(src) = ws.pane_to_strip.take() {
                                    trace(&format!("panes: {src} let go over the strip"));
                                    ws.promote(src, cx);
                                } else if let (Some((target, side)), Some(src)) = (ws.pane_drop.take(), dragged) {
                                    trace(&format!("panes: {src} let go over {target}"));
                                    ws.move_pane(src, target, side, cx);
                                }
                            });
                        }
                    });
                })
                .absolute()
                .size_0()
            })
            // With GTPROTO_TRACE_MOVES, every press and every move with a
            // button held, as the window got them: a drag that never starts
            // shows here which half never came.
            .when(std::env::var_os("GTPROTO_TRACE_MOVES").is_some(), |r| {
                // Registered with the window, not an element, so a press is
                // logged whatever is over the point.
                r.child(gpui::canvas(|_, _, _| {}, |_, _, window, _| {
                    window.on_mouse_event(|e: &gpui::MouseDownEvent, phase, _w, _cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            trace(&format!("mouse: down {:?} at {:.0},{:.0}", e.button, f32::from(e.position.x), f32::from(e.position.y)));
                        }
                    });
                    window.on_mouse_event(|e: &gpui::MouseUpEvent, phase, _w, _cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            trace(&format!("mouse: up {:?} at {:.0},{:.0}", e.button, f32::from(e.position.x), f32::from(e.position.y)));
                        }
                    });
                    window.on_mouse_event(|e: &gpui::ScrollEvent, phase, _w, _cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            trace(&format!("mouse: wheel {:?} at {:.0},{:.0}", e.delta, f32::from(e.position.x), f32::from(e.position.y)));
                        }
                    });
                }).absolute().size_0())
                    .on_mouse_move(|e: &gpui::MouseMoveEvent, _w, cx| {
                        if e.pressed_button.is_some() {
                            trace(&format!("mouse: held move to {:.0},{:.0}, dragging {}", f32::from(e.position.x), f32::from(e.position.y), cx.has_active_drag()));
                        }
                    })
            })
            .on_modifiers_changed(cx.listener(|ws, e: &ModifiersChangedEvent, _w, cx| {
                // Alt alone, over a split tab: number the panes.
                let m = e.modifiers;
                let split = ws.tabs.get(ws.active).is_some_and(|t| layout::leaves(&t.layout).len() > 1);
                let on = m.alt && !m.control && !m.shift && !m.platform && split && !ws.arranging;
                if ws.numbers != on {
                    ws.numbers = on;
                    trace(&format!("panes: numbers {on}"));
                    cx.notify();
                }
            }))
            // The sidebar runs the window's height beside the rest, as the
            // app's #sidebar beside #main.
            .children(side)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(!self.zen, |r| r.child(strip))
                    .children(daemon_bar)
                    .child(match page {
                        Some(page) => div().flex_1().min_h_0().flex().flex_row().child(page),
                        None => div().flex_1().min_h_0().flex().flex_row().child(body),
                    })
                    .children(status_bar),
            )
            .children(status_panel)
            .children(self.shortcuts_bubble.then(|| {
                // Under the strip, at its right, where the button is.
                div()
                    .id("shortcuts-hint")
                    .role(Role::Button)
                    .aria_label(hints::SHORTCUTS_HINT)
                    .absolute()
                    .top(px(38.0))
                    .right(px(40.0))
                    .max_w(px(300.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded_md()
                    .bg(alpha(theme.accent, 0.92))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .child(hints::SHORTCUTS_HINT)
                    .on_click(cx.listener(|ws, _e, _w, cx| {
                        ws.shortcuts_bubble = false;
                        ws.shortcuts_open = true;
                        trace("overlay: shortcuts, from the hint");
                        cx.notify();
                    }))
            }))
            .children(self.zen.then(|| self.zen_pill(cx)))
            .children(arrange)
            .children(overlay)
            .on_mouse_move(cx.listener(|ws, e: &gpui::MouseMoveEvent, _w, cx| {
                // A field's selection follows a held button.
                if e.dragging() {
                    let mut moved = false;
                    for f in ws.fields() {
                        moved |= f.drag(e.position);
                    }
                    if moved {
                        ws.blink_reset();
                        cx.notify();
                    }
                }
                let Some((from, start, moved)) = ws.zen_pill_press else { return };
                if !e.dragging() {
                    return;
                }
                let (dx, dy) = (f32::from(e.position.x - from.x), f32::from(e.position.y - from.y));
                if !moved && dx.abs() < 5.0 && dy.abs() < 5.0 {
                    return;
                }
                let at = zen_pill_clamp(gpui::point(start.x + px(dx), start.y + px(dy)), ws.viewport);
                ws.zen_pill_press = Some((from, start, true));
                ws.zen_pill_at = Some(at);
                cx.notify();
            }))
            // The sidebar's edge, dragged: 150 to 520 px, kept on release.
            .on_mouse_move(cx.listener(|ws, e: &gpui::MouseMoveEvent, _w, cx| {
                if !ws.side_resizing {
                    return;
                }
                if e.pressed_button != Some(gpui::MouseButton::Left) {
                    ws.side_resizing = false;
                    cx.notify();
                    return;
                }
                let w = f32::from(e.position.x).round().clamp(150.0, 520.0);
                if w != ws.sidebar_w {
                    ws.sidebar_w = w;
                    cx.notify();
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|ws, _e: &gpui::MouseUpEvent, _w, cx| {
                if ws.side_resizing {
                    ws.side_resizing = false;
                    let _ = std::fs::write(state_dir().join("proto-sidebar-w.json"), format!("{}", ws.sidebar_w));
                    trace(&format!("sidebar: width {}", ws.sidebar_w));
                    cx.notify();
                }
            }))
            // A click anywhere but the bar or its panel puts the panel away.
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e: &gpui::MouseDownEvent, _w, cx| {
                if ws.status_open.take().is_some() {
                    trace("status: detail None (outside)");
                    cx.notify();
                }
            }))
            // A release away from the pill (it lags a fast drag) ends the press too.
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|ws, _e: &gpui::MouseUpEvent, window, cx| {
                for f in ws.fields() {
                    f.release();
                }
                ws.zen_pill_release(window, cx)
            }))
    }
}

/// How long the zen pill rings to announce itself, as the app's sonar.
const ZEN_RING: std::time::Duration = std::time::Duration::from_secs(10);

/// The sidebar's width as it was last dragged, as the app's gterm-sidebar-w.
fn read_sidebar_w() -> f32 {
    std::fs::read_to_string(state_dir().join("proto-sidebar-w.json")).ok().and_then(|s| s.trim().parse::<f32>().ok()).filter(|w| (150.0..=520.0).contains(w)).unwrap_or(220.0)
}

/// Where the pill was last dragged to, if it was.
fn read_zen_pill() -> Option<gpui::Point<gpui::Pixels>> {
    let raw = std::fs::read_to_string(state_dir().join("proto-zen-pill.json")).ok()?;
    let v: Vec<f32> = serde_json::from_str(&raw).ok()?;
    (v.len() == 2).then(|| gpui::point(px(v[0]), px(v[1])))
}

/// Where the pill sits until dragged: 18 px in from the bottom right.
fn zen_pill_home(view: gpui::Size<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    gpui::point(view.width - px(60.0), view.height - px(60.0))
}

/// The pill kept in the window, 4 px from the left and top and its own
/// width (and a little) from the right and bottom, as the app's.
fn zen_pill_clamp(at: gpui::Point<gpui::Pixels>, view: gpui::Size<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    let x = f32::from(at.x).min(f32::from(view.width) - 46.0).max(4.0);
    let y = f32::from(at.y).min(f32::from(view.height) - 46.0).max(4.0);
    gpui::point(px(x), px(y))
}

/// A window holding these sessions as its tabs: those that were in a split
/// tab together come back as that tab.
fn open_workspace(ids: Vec<u32>, ask: Option<Vec<restore::PromptRow>>, cx: &mut App) -> Result<()> {
    let number = NEXT_WINDOW.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let options = WindowOptions {
        // The tab strip is the title bar, as the app's frameless window:
        // Windows keeps the frame (resize, snap, the shadow), gpui hit-tests
        // the strip's empty space as the caption and its own buttons as
        // minimize, maximize and close.
        titlebar: Some(gpui::TitlebarOptions { title: Some(format!("GTerminal GPUI proto — {}", window_name(number)).into()), appears_transparent: true, ..Default::default() }),
        // The app's 1100 x 720 (tauri.conf.json), centred: gpui's own default
        // is the whole of a small screen, under the taskbar.
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(None, gpui::size(px(1100.0), px(720.0)), cx))),
        ..Default::default()
    };
    let trees = restore::group(&ids, &restore::load_layouts(&restore::order_path(&state_dir())));
    let opening = cx.open_window(options, move |window: &mut Window, cx| {
        if let Some(h) = hwnd_of(window) {
            if let Ok(mut all) = WINDOWS.lock() {
                all.push(h);
            }
            LAST_FRONT.store(h, std::sync::atomic::Ordering::SeqCst);
        }
        window.on_window_should_close(cx, |window, cx| {
            let ws = window.root::<Workspace>().flatten();
            if ws.as_ref().is_some_and(|w| w.read(cx).closing_for_real) {
                return true;
            }
            if cx.windows().len() <= 1 && close_hides() {
                if let Some(h) = hwnd_of(window) {
                    summon::hide(h);
                    trace("close: hidden to the tray");
                    // No window, no warning on screen: the server pauses.
                    remotectl::server::set_windows(0);
                    return false;
                }
            }
            // A window among others, or one with nothing running, just
            // closes: its sessions detach, which loses nothing.
            let Some(ws) = ws else { return true };
            let live = ws.read(cx).panes.len();
            if cx.windows().len() > 1 || live == 0 {
                return true;
            }
            let config = mux::read_config();
            let mode = close_mode(&config);
            if config["close_confirm"].as_bool() != Some(false) {
                ws.update(cx, |ws, cx| {
                    trace(&format!("close: asked, {live} running, default {mode}"));
                    ws.close_ask = Some(CloseAsk { count: live, def: if mode == "hide" { "remember" } else { mode }, remember: false });
                    cx.notify();
                });
                return false;
            }
            ws.update(cx, |ws, cx| {
                ws.closing_for_real = true;
                ws.apply_close(mode, cx);
            });
            true
        });
        cx.new(|cx| {
            let theme = Rc::new(theme::from_config(&state_dir()));
            trace(&(format!("theme {} ({}), bar #{:06x}, font {}, art {}, veil {:.2}, chrome {:.2}{}", theme.name, theme.label, chrome::colors(theme.bg, theme.fg, theme.tint_white, theme.accent, theme.danger).bar, theme.font_family, if theme.backdrop_on() { "yes" } else { "no" }, theme.cell_veil, theme.chrome, match &theme.live { Some(l) => format!(", live: dim {:.2}, veil {:.2} under a cover", l.dim, l.cell_veil), None => String::new() }) + &format!("{}{}, term font {}", theme.preset.as_ref().map(|(n, d)| format!(", preset {n} under {d:.2}")).unwrap_or_default(), if theme.grain.is_some() { ", grain" } else { "" }, term_style(&theme).font_family)));
            let mut ws = Workspace {
                tabs: Vec::new(),
                panes: HashMap::new(),
                active: 0,
                refocus: true,
                theme,
                close_keys: Default::default(),
                zen: false,
                zen_since: None,
                zen_pill_at: read_zen_pill(),
                zen_pill_press: None,
                blink_at: Instant::now(),
                paste_ask: None,
                close_ask: None,
                closing_for_real: false,
                daemon_restarting: false,
                boot: None,
                clip_view: None,
                closing: false,
                drop_spot: None,
                numbers: false,
                arranging: false,
                shortcuts_open: false,
                restore_menu: None,
                parked: Vec::new(),
                strip_w: Default::default(),
                pill_armed: None,
                tab_widths: load_tab_widths(),
                badges: badges::load(&badges_path()),
                badge_pick: None,
                groups: groups::load(&groups_path()),
                group_renaming: None,
                copied: None,
                saved: None,
                perf_browser: None,
                widths_dirty: false,
                tab_w: global_tab_width(&mux::read_config()),
                strip_overflow_traced: std::cell::Cell::new(0),
                titles: HashMap::new(),
                titles_saved: Instant::now(),
                menu: None,
                number,
                names: restore::load_names(&restore::order_path(&state_dir())),
                renaming: None,
                prompt: ask.map(|rows| Prompt { ticked: vec![true; rows.len()], rows, sel: 0, close_rest: true, never: false }),
                focus: cx.focus_handle(),
                sidebar_on: restore::load_flag(&restore::order_path(&state_dir()), "sidebar"),
                sidebar_w: read_sidebar_w(),
                side_resizing: false,
                side_armed: None,
                sessions: Vec::new(),
                status_on: mux::read_config()["status_bar"].as_bool().unwrap_or(true),
                stats: Default::default(),
                status_extra: Default::default(),
                frames: Default::default(),
                last_frame: None,
                status_spots: Default::default(),
                status_open: None,
                settings: None,
                history: None,
                pane_hint: None,
                previews: HashMap::new(),
                split_meta: std::cell::RefCell::new(read_split_meta()),
                daemon_notice: None,
                pane_drop: None,
                pane_to_strip: None,
                dragged_pane: None,
                merge_into: None,
                hint_count: 0,
                themes_offer: false,
                shortcuts_bubble: false,
                update: None,
                update_note: "Checking for a newer version…".into(),
                remote_status: Value::Null,
                ai_in_flight: Default::default(),
                ai_last: HashMap::new(),
                track: None,
                track_fetched: false,
                cover: None,
                user_closed: Default::default(),
                task: None,
                git_infos: HashMap::new(),
                git_asking: false,
                tab_armed: None,
                wsl: false,
                hooks: Default::default(),
                viewport: gpui::size(px(1100.0), px(720.0)),
            };
            trace(&format!("window number {number}"));
            ws.first_run(cx);
            // Remote control, if it is on: the server runs while a window
            // shows, as the app's does. While settings is open its rows
            // are kept current (a device asking, someone connecting).
            remotectl::server::set_windows(1);
            ws.remote_status = remotectl::server::status();
            if remotectl::on(&mux::read_config()) {
                trace(&format!("remote: {}", remotectl::status_line(&mux::read_config(), &ws.remote_status)));
            }
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(std::time::Duration::from_millis(1000)).await;
                let ok = this.update(cx, |ws, cx| {
                    if remotectl::on(&mux::read_config()) {
                        ws.remote_status = remotectl::server::status();
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            })
            .detach();
            // The caret's blink: drawn again at each half while a field
            // is on show, and not otherwise.
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(std::time::Duration::from_millis(BLINK_MS as u64)).await;
                let ok = this.update(cx, |ws, cx| {
                    if ws.caret_showing() {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            })
            .detach();
            // Is the daemon this build's? An older one that can stand down
            // is retired without a word; one too old to is said, with the
            // remedy and its price, as the app's checkDaemonVersion.
            if !DAEMON_CHECKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                cx.spawn(async move |this, cx| {
                    let Some((info, sessions)) = cx.background_executor().spawn(async { daemon_info() }).await else { return };
                    match daemon::action(&info, mux::PROTOCOL as u64) {
                        daemon::Action::None => trace(&format!("daemon: {} is this build's", info.version.as_deref().unwrap_or("?"))),
                        daemon::Action::Retire => {
                            let r = cx.background_executor().spawn(async { control(Request::Shutdown { when_idle: true }) }).await;
                            trace(&format!("daemon: retired {} for {}, {} live", info.version.as_deref().unwrap_or("?"), updates::CURRENT, r.ok().and_then(|v| v["live"].as_u64()).unwrap_or(0)));
                        }
                        daemon::Action::Ask => {
                            let risk = daemon::at_risk(&sessions);
                            let text = daemon::notice(&info, risk);
                            trace(&format!("daemon: notice: {text}"));
                            let _ = this.update(cx, |ws, cx| {
                                ws.daemon_notice = Some(DaemonNotice { text, offer_idle: risk > 0, busy: false });
                                cx.notify();
                            });
                        }
                    }
                })
                .detach();
            }
            // Is there a WSL distro to offer: wsl.exe, off the UI thread.
            cx.spawn(async move |this, cx| {
                let found = cx.background_executor().spawn(async { chrome::wsl_available() }).await;
                let _ = this.update(cx, |ws, _| ws.wsl = found);
            })
            .detach();
            // The window coming to the front is when a finished agent in its
            // tab counts as seen: redraw, which marks it.
            cx.observe_window_activation(window, |_, _w, cx| cx.notify()).detach();
            // An agent's state changed: redraw the badges, and a finish in
            // front of the person is seen as it happens.
            let hwnd = hwnd_of(window);
            cx.spawn(async move |this, cx| {
                let changes = agents::changes();
                while changes.recv_async().await.is_ok() {
                    if this.update(cx, |ws, cx| {
                        ws.agent_changes(hwnd);
                        cx.notify()
                    })
                    .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            // Auto-titles, every two minutes (GTPROTO_AI_TICK_MS for checks).
            cx.spawn(async move |this, cx| loop {
                let every = std::env::var("GTPROTO_AI_TICK_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(aititles::AUTO_TICK_SECS * 1000);
                cx.background_executor().timer(std::time::Duration::from_millis(every)).await;
                if this.update(cx, |ws, cx| ws.auto_title_tick(cx)).is_err() {
                    break;
                }
            })
            .detach();
            // Is a newer one out? After the window has settled (restoring
            // sessions matters more), off the UI thread, and never
            // installing anything: the dot on the gear says it.
            cx.spawn(async move |this, cx| {
                let wait = std::env::var("GTPROTO_UPDATE_DELAY_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(5000);
                cx.background_executor().timer(std::time::Duration::from_millis(wait)).await;
                let got = cx.background_executor().spawn(async { updates::fetch() }).await;
                let _ = this.update(cx, |ws, cx| {
                    let config = mux::read_config();
                    match got {
                        Ok(list) => {
                            ws.update = updates::choose(&config, &list, mux::channel(), updates::package_family().is_some());
                            ws.update_note = match &ws.update {
                                Some(v) => format!("Version {} is available — you are on {}.", v.version, updates::CURRENT).into(),
                                None => format!("You are on the latest version ({}).", updates::CURRENT).into(),
                            };
                            match &ws.update {
                                Some(v) => trace(&format!("update: {} available, dot {}", v.version, updates::reminds(Some(v), &config))),
                                None => trace(&format!("update: none newer than {}", updates::CURRENT)),
                            }
                        }
                        Err(e) => {
                            ws.update_note = "Could not check for a newer version just now.".into();
                            trace(&format!("update: could not check: {e}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            // Parked sessions the daemon still has come back as pills.
            let path = restore::order_path(&state_dir());
            let alive = live_sessions();
            let parked: Vec<u32> = restore::load_parked(&path).into_iter().filter(|id| alive.contains(id)).collect();
            let titles = restore::load_titles(&path);
            for tree in restore::group(&parked, &restore::load_layouts(&path)) {
                let first = layout::leaves(&tree)[0];
                let title = titles.get(&first).cloned().unwrap_or_else(|| format!("session {first}"));
                ws.parked.push(Parked { tree, title: title.into() });
            }
            if !ws.parked.is_empty() {
                trace(&format!("parked pills: {:?}", ws.parked.iter().map(|p| layout::leaves(&p.tree)).collect::<Vec<_>>()));
            }
            for tree in trees {
                if let Err(e) = ws.open_tab(tree, cx) {
                    trace(&format!("tab failed: {e}"));
                }
            }
            // The restore's progress, as the app's, should it be slow; a
            // pane that never speaks does not hold it up past 8 s.
            if !ws.panes.is_empty() {
                ws.boot = Some(Boot { total: ws.panes.len(), ready: Default::default(), at: Instant::now() });
                cx.spawn(async move |this, cx| {
                    for wait in [BOOT_SHOW + std::time::Duration::from_millis(30), std::time::Duration::from_secs(8)] {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |ws, cx| {
                            if wait > BOOT_SHOW * 2 && ws.boot.take().is_some() {
                                trace("boot: gave up waiting for every pane");
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            // What each session runs, asked of the daemon off the UI thread,
            // until the window goes.
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(POLL).await;
                let list = cx.background_executor().spawn(async { control(Request::List) }).await;
                let Ok(list) = list else { continue };
                if this
                    .update(cx, |ws, cx| {
                        ws.apply_list(&list, cx);
                        // An https background that has come: drawn now.
                        if backdrops::take_fetched() {
                            ws.apply_config(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            })
            .detach();
            // The status bar's counters, sampled off the UI thread every
            // status_interval_ms (2 s, never under 250 ms) while it shows.
            let mut clocks = status::Clocks::default();
            cx.spawn(async move |this, cx| loop {
                let config = mux::read_config();
                let every = config["status_interval_ms"].as_u64().unwrap_or(2000).max(250);
                let on = this.update(cx, |ws, _| ws.status_on);
                let Ok(on) = on else { break };
                if on {
                    let ids = status::item_ids(&config);
                    let fetch = this.update(cx, |ws, cx| {
                        let cwd = ws.tabs.get(ws.active).and_then(|t| ws.panes.get(&t.focused)).map(|p| p.view.read(cx).cwd().to_string()).filter(|c| !c.is_empty());
                        (cwd, ws.status_extra.clone())
                    });
                    let Ok((cwd, extra)) = fetch else { break };
                    let mut c = std::mem::take(&mut clocks);
                    let (s, extra, c) = cx
                        .background_executor()
                        .spawn(async move {
                            let s = status::sample(&ids);
                            let x = status::sample_extra(&ids, &config, cwd, &mut c, extra);
                            (s, x, c)
                        })
                        .await;
                    clocks = c;
                    let first = this.update(cx, |ws, cx| {
                        let first = ws.stats.mem_total == 0;
                        ws.status_extra = extra;
                        ws.stats = s;
                        cx.notify();
                        first
                    });
                    match first {
                        Ok(true) => trace("status: sampled"),
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
                cx.background_executor().timer(std::time::Duration::from_millis(every)).await;
            })
            .detach();
            // What is playing, every 4 s while the Now Playing theme or the
            // status item wants it: the text each time, the cover only when
            // the song changes (the app's sameTrack), off the UI thread.
            cx.spawn(async move |this, cx| loop {
                let wanted = this.update(cx, |ws, _| (ws.theme.live.is_some(), status::item_ids(&mux::read_config()).iter().any(|i| i == "nowplaying")));
                let Ok((live, item)) = wanted else { break };
                if live || item {
                    let now = cx.background_executor().spawn(async { playing::current() }).await;
                    let known = this.update(cx, |ws, _| (ws.track.clone(), ws.track_fetched, ws.cover.is_some()));
                    let Ok((before, fetched, had_cover)) = known else { break };
                    let changed = !fetched || match (&before, &now) {
                        (Some(a), Some(b)) => !a.same(b),
                        (None, None) => false,
                        _ => true,
                    };
                    let mut cover = None;
                    if live && now.is_some() && (changed || !had_cover) {
                        cover = cx.background_executor().spawn(async { playing::with_art() }).await.and_then(|(_, art)| art);
                    }
                    let done = this.update(cx, |ws, cx| {
                        if changed {
                            trace(&format!("now playing: {}", playing::status_text(now.as_ref(), true)));
                        }
                        ws.track = now.clone();
                        ws.track_fetched = true;
                        if live && (changed || cover.is_some()) {
                            let had = ws.cover.is_some();
                            ws.cover = if now.is_some() { cover.or(ws.cover.take().filter(|_| !changed)) } else { None };
                            if had != ws.cover.is_some() {
                                trace(&format!("now playing: cover {}", if ws.cover.is_some() { "shown" } else { "gone" }));
                                let veil = see_through(&ws.theme, ws.cover.is_some()).1;
                                for p in ws.panes.values() {
                                    p.view.update(cx, |v, cx| v.set_cell_veil(veil, cx));
                                }
                            }
                        }
                        cx.notify();
                    });
                    if done.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
            })
            .detach();
            trace(&format!("window open, tabs {:?}", ws.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
            for t in ws.tabs.iter().filter(|t| layout::leaves(&t.layout).len() > 1) {
                trace(&format!("panes: restored tab {} as {}", t.id, serde_json::to_string(&t.layout).unwrap_or_default()));
            }
            ws
        })
    });
    // Dropping the task would cancel the window, so it is awaited.
    cx.spawn(async move |_| match opening.await {
        Ok(handle) => WINDOW_LIST.with(|l| l.borrow_mut().push((number, handle))),
        Err(e) => trace(&format!("window failed: {e}")),
    })
    .detach();
    Ok(())
}

/// Every window's handle, and the one last in front: what the summon
/// hotkey and the tray mean (the app's focused_window).
static WINDOWS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static LAST_FRONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn hwnd_of(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Tell the daemon a session's name, so the command line, the phone and
/// the app's window call it what this one does (Request::Name). Off the UI
/// thread, and best effort: an older daemon keeps none.
fn name_to_daemon(id: u32, name: &str) {
    let name = (!name.trim().is_empty()).then(|| name.trim().to_string());
    std::thread::spawn(move || {
        if let Err(e) = control(Request::Name { id, name }) {
            trace(&format!("name: daemon {id}: {e}"));
        }
    });
}

/// The window the hotkey and tray act on: the last one in front, or else
/// any still open.
fn summon_target() -> Option<isize> {
    let mut all = WINDOWS.lock().ok()?;
    all.retain(|h| summon::exists(*h));
    let last = LAST_FRONT.load(std::sync::atomic::Ordering::SeqCst);
    if all.contains(&last) { Some(last) } else { all.first().copied() }
}

fn on_summon(ask: summon::Ask, cx: &mut App) {
    match ask {
        summon::Ask::Quit => {
            summon::remove_tray();
            cx.quit();
        }
        _ => {
            let Some(h) = summon_target() else { return };
            // One key, both directions, keyed on being in front: a window
            // you can see behind three others comes forward, as the app's.
            if ask == summon::Ask::Toggle && summon::visible(h) && summon::in_front(h) {
                summon::hide(h);
                trace("summon: hid the window");
                remotectl::server::set_windows(0);
            } else {
                summon::show(h);
                trace("summon: showed the window");
                remotectl::server::set_windows(1);
            }
        }
    }
}

/// Closing the last window hides it to the tray (close_action "hide", the
/// app's default), which keeps the summon hotkey worth having.
fn close_hides() -> bool {
    std::env::var_os("GTPROTO_NO_TRAY").is_none() && close_mode(&mux::read_config()) == "hide"
}

/// The stored close behaviour, as the app's normalizeCloseMode: unset is
/// "remember", and an old "quit" is "close".
fn close_mode(config: &Value) -> &'static str {
    match config["close_action"].as_str() {
        Some("hide") => "hide",
        Some("keep") => "keep",
        Some("close") | Some("quit") => "close",
        _ => "remember",
    }
}

/// The close dialog's three choices, as the app's CLOSE_CHOICES.
const CLOSE_CHOICES: [(&str, &str, &str); 3] = [
    ("keep", "Keep them running", "Your terminals and anything running in them stay alive in the background. Reopen GTerminal any time and they're back, exactly where you left them."),
    ("remember", "Close but remember", "Ends the terminals and anything running in them, but reopens the same ones — in the same folders — next time."),
    ("close", "Close them", "Ends everything and forgets it. A clean slate next launch."),
];

/// The start: how many panes are being restored, which have their
/// history in, and since when. Shown only past BOOT_SHOW, as a quick
/// start should not flash a box.
struct Boot {
    total: usize,
    ready: std::collections::HashSet<u32>,
    at: Instant,
}

const BOOT_SHOW: std::time::Duration = std::time::Duration::from_millis(400);

/// The close dialog, while it is up.
struct CloseAsk {
    count: usize,
    /// The highlighted choice: the stored mode ("hide" shows as remember).
    def: &'static str,
    remember: bool,
}

fn main() -> Result<()> {
    // The daemon, when this program is started as one (by `connect`, when
    // none is running), as the app's binary is.
    if std::env::args().any(|a| a == "--daemon") {
        mux::run_daemon();
        return Ok(());
    }
    T0.set(Instant::now()).ok();
    let Startup { ids, ask } = startup_sessions()?;
    trace(&format!("sessions {ids:?}"));

    gpui_platform::application().with_assets(chrome::Assets).run(move |cx: &mut App| {
        // ui.log at the level the settings say, and a panic written there.
        uilog::set_level(&mux::read_config());
        uilog::catch_panics();
        // The window's thread, watched: a tick every 100 ms, and a gap of a
        // second or more said, so a stall that holds input up shows when
        // it happened and for how long.
        cx.spawn(async move |cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let gap = last.elapsed().as_millis();
                if gap >= 1000 {
                    trace(&format!("slow: the window's thread was held {gap} ms"));
                }
                last = Instant::now();
            }
        })
        .detach();
        // The fonts here, so a theme's font stack falls back as a browser's.
        themes::set_installed(cx.text_system().all_font_names());
        // Every chord the window is handed, before anything handles it: a
        // key that never reaches on_key shows here or not at all (traced
        // only with GTPROTO_TRACE, and never plain typing).
        cx.intercept_keystrokes(|e, w, _cx| {
            let m = e.keystroke.modifiers;
            if m.control || m.alt {
                trace(&format!("keystroke: {} (window focused {})", e.keystroke.unparse(gpui::OperatingSystem::Windows), w.focused(_cx).is_some()));
            }
        })
        .detach();
        // Closing a window detaches its sessions; the app ends with its last
        // window, not its first.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let hotkey = mux::read_config()["summon_hotkey"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let asks = summon::start(hotkey, concat!("GPUI proto ", env!("CARGO_PKG_VERSION")));
        cx.spawn(async move |cx| {
            while let Ok(ask) = asks.recv_async().await {
                cx.update(|cx| on_summon(ask, cx));
            }
        })
        .detach();
        if let Err(e) = open_workspace(ids, ask, cx) {
            trace(&format!("window failed: {e}"));
            cx.quit();
        }
    });
    Ok(())
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn a_shortcut_gets_its_own_column() {
        assert_eq!(menu_keys("Split right (Ctrl+Shift+D)"), ("Split right", Some("Ctrl+Shift+D")));
        assert_eq!(menu_keys("Split down (Alt+Shift+-)"), ("Split down", Some("Alt+Shift+-")));
        assert_eq!(menu_keys("New tab (2)"), ("New tab (2)", None), "a bracket that names no keys stays");
        assert_eq!(menu_keys("Copy"), ("Copy", None));
    }

    #[test]
    fn a_menu_is_kept_inside_the_window() {
        let view = gpui::size(px(800.0), px(600.0));
        let at = |x: f32, y: f32| gpui::point(px(x), px(y));
        assert_eq!(clamp_menu(at(100.0, 100.0), (220.0, 200.0), view), at(100.0, 100.0), "room: where asked");
        assert_eq!(clamp_menu(at(700.0, 500.0), (220.0, 200.0), view), at(572.0, 300.0), "flipped above the point, and in from the right");
        assert_eq!(clamp_menu(at(100.0, 250.0), (220.0, 400.0), view), at(100.0, 192.0), "more room below: pushed up, not flipped");
        assert_eq!(clamp_menu(at(10.0, 10.0), (900.0, 700.0), view), at(8.0, 8.0), "never past the margin at the top-left");
        assert_eq!(clamp_menu(at(700.0, 500.0), (220.0, 200.0), gpui::size(px(0.0), px(0.0))), at(700.0, 500.0), "no size yet: as asked");
    }

    #[test]
    fn a_menu_size_counts_rules_and_rows() {
        let items = vec![("a".to_string(), MenuAction::Paste), (String::new(), MenuAction::Sep), ("b".to_string(), MenuAction::Paste)];
        assert_eq!(menu_size(1, &items, false), (220.0, 2.0 * 24.0 + 9.0 + 10.0));
        assert_eq!(menu_size(40, &items, true).0, 40.0 * 7.0 + 60.0);
    }
}
