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

mod aititles;
mod blocks;
mod chrome;
mod contrast;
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
mod hints;
mod summon;
mod tabs;
mod term;
mod theme;
mod themes;
mod titles;
mod updates;
mod vendor;

use anyhow::{anyhow, Context as _, Result};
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
use std::time::Instant;

const COLS: u16 = 120;
const ROWS: u16 = 32;

static T0: OnceLock<Instant> = OnceLock::new();

/// Timestamps relative to process start, appended to the file GTPROTO_TRACE
/// names. A file, because a windows-subsystem exe has no stderr.
pub(crate) fn trace(what: &str) {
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
fn state_dir() -> PathBuf {
    mux::state_dir()
}

fn connect() -> Result<TcpStream> {
    mux::client::connect().context("no daemon running: start the app or `gterminal --daemon` first")
}

/// One request, one reply, on its own connection.
fn control(req: Request) -> Result<Value> {
    mux::client::request(connect()?, &req).map_err(|e| anyhow!("daemon: {e}"))
}
/// A new session; in `cwd` when given (a split starts where its pane is).
fn create_session(cwd: Option<String>) -> Result<u32> {
    create_session_with(cwd, None)
}

/// A new session in a shell of its own ("pwsh", "cmd"...; None is the
/// default shell), as the new-tab menu and a split ask for.
fn create_session_with(cwd: Option<String>, shell: Option<String>) -> Result<u32> {
    let made = control(Request::Create { cols: COLS, rows: ROWS, shell, cwd, command: None })?;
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
                        trace(&format!("session {id}: first output"));
                        first = false;
                    }
                    let data = v["data"].as_str().unwrap_or_default();
                    if tx.send(data.as_bytes().to_vec()).is_err() {
                        break;
                    }
                }
                Some("exit") | Some("taken") => break,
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
        _ => (theme.art.is_some(), theme.cell_veil, theme.chrome),
    }
}

fn term_style(theme: &Theme) -> term::Style {
    let config = mux::read_config();
    // The app's Font, Font size, Line height and Cursor style settings,
    // over the theme's own.
    let family = config["font_family"].as_str().filter(|f| !f.is_empty()).map(|f| f.split(',').next().unwrap_or(f).trim().trim_matches(['"', '\'']).to_string());
    term::Style {
        font_family: family.map(SharedString::from).unwrap_or_else(|| theme.font_family.clone()),
        font_size: px(config["font_size"].as_f64().filter(|s| *s > 0.0).unwrap_or(14.0) as f32),
        line_height: config["line_height"].as_f64().filter(|h| *h > 0.0).map(|h| h as f32).unwrap_or(theme.line_height),
        palette: theme.palette.clone(),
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
        cols: COLS as usize,
        rows: ROWS as usize,
    }
}

/// A theme colour at an opacity.
fn alpha(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

/// One terminal: a session's view and what its tab says about it.
struct Pane {
    view: Entity<TermView>,
    /// What the tab shows: titles.rs's verdict on the two below.
    title: SharedString,
    /// The title the shell set for itself, if any.
    raw: String,
    /// The daemon's last word on the session: folder, programs, shell.
    info: Option<Info>,
    _events: Subscription,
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
    editing: Option<&(&'static str, String)>,
    choosing: Option<&'static str>,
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
                            .children(options.into_iter().map(|(v, l)| {
                                let on = v == current;
                                pill(format!("set-{}-{v}", row.key), l.clone(), on)
                                    .aria_label(SharedString::from(format!("{}: {l}{}", row.title, if on { " (chosen)" } else { "" })))
                                    .on_click(cx.listener(move |ws, _e, _w, cx| {
                                        if let Some(p) = ws.settings.as_mut() {
                                            p.choosing = None;
                                        }
                                        ws.set_setting(row, &v, cx);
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
            let typing = editing.filter(|(k, _)| *k == row.key).map(|(_, t)| t.clone());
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
                    pill(format!("set-{}-value", row.key), typing.as_ref().map(|t| format!("{t}▏")).unwrap_or(n.to_string()), typing.is_some())
                        .min_w(px(56.0))
                        .aria_label(SharedString::from(format!("{}: {}", row.title, typing.clone().unwrap_or(n.to_string()))))
                        .on_click(cx.listener(move |ws, _e, _w, cx| {
                            if let Some(p) = ws.settings.as_mut() {
                                p.editing = Some((row.key, String::new()));
                            }
                            cx.notify();
                        })),
                )
                .child(
                    pill(format!("set-{}-more", row.key), "+".into(), false)
                        .aria_label(SharedString::from(format!("{}: more", row.title)))
                        .on_click(cx.listener(move |ws, _e, _w, cx| ws.set_setting(row, &(n + step).min(max).to_string(), cx))),
                )
                .into_any_element()
        }
        settings::Kind::Text { placeholder } => {
            let typing = editing.filter(|(k, _)| *k == row.key).map(|(_, t)| t.clone());
            // A key is shown as dots, as the app's password field shows it.
            let secret = row.key == "ai_api_key";
            let hide = |s: &str| if secret { "•".repeat(s.chars().count()) } else { s.to_string() };
            let shown = match &typing {
                Some(t) => format!("{}▏", hide(t)),
                None if current.is_empty() => placeholder.to_string(),
                None => hide(&current),
            };
            let start = current.clone();
            pill(format!("set-{}-text", row.key), shown, typing.is_some())
                .min_w(px(260.0))
                .text_color(if current.is_empty() && typing.is_none() { alpha(fg, 0.4) } else { rgb(fg).into() })
                .aria_label(SharedString::from(format!("{}: {}", row.title, hide(&typing.clone().unwrap_or(current.clone())))))
                .on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_mut() {
                        p.editing = Some((row.key, start.clone()));
                    }
                    cx.notify();
                }))
                .into_any_element()
        }
    };
    let desc = settings::description(row.title);
    div()
        .id(SharedString::from(format!("set-row-{}", row.key)))
        .role(Role::Group)
        .aria_label(SharedString::from(row.title))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(16.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(alpha(fg, 0.06))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().child(row.title))
                .when(!desc.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(alpha(fg, 0.55)).child(desc))),
        )
        .child(control)
        .into_any_element()
}

/// The history page: every transcript, what was searched for and where it
/// was found, and the transcript being read.
struct HistoryPage {
    query: String,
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

/// The settings page: what the search box holds, the field being typed
/// into, the list open under a long choice, and the page's scroll, which
/// the group tabs move.
struct SettingsPage {
    query: String,
    editing: Option<(&'static str, String)>,
    choosing: Option<&'static str>,
    scroll: gpui::ScrollHandle,
    /// The child of the scrolled list that each group's heading is.
    group_at: Vec<(&'static str, usize)>,
    /// A group to bring into view once the page has been laid out: the
    /// gear with its update dot opens at Updates.
    jump: Option<&'static str>,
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
    renaming: Option<(u32, String)>,
    /// Start-up's "Restore N terminals?", while it waits for an answer.
    prompt: Option<Prompt>,
    /// Ctrl+Shift+B: the session sidebar is showing.
    sidebar_on: bool,
    /// The daemon's last list, for the sidebar.
    sessions: Vec<Value>,
    /// The status bar: shown (config status_bar, on unless turned off),
    /// the last sample, and the item whose detail panel is open.
    status_on: bool,
    stats: status::SystemStats,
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
    /// A note over a pane for a few seconds (hints.rs): which pane, what it
    /// says, and its number, so an older one's timer leaves a newer alone.
    pane_hint: Option<(u32, SharedString, u64)>,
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
    /// The rename has the whole name selected: the first key replaces it.
    rename_fresh: bool,
    /// Whether a WSL distro is there to offer, found once off the UI thread.
    wsl: bool,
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
}

#[derive(Clone)]
enum MenuAction {
    Copy(String),
    Paste,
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
    /// "Suggest title…": the guesses for a tab, a guess picked, the model asked.
    SuggestTitles(u32),
    PickTitle(u32, String),
    AskAi(u32),
    /// The "+" menu: a tab in this shell, or the default one.
    NewTab(Option<String>),
    /// The split button's menu.
    SplitRow,
    SplitCol,
    /// A line between groups of rows; not a row.
    Sep,
}

/// The app's terminal menu, in its order: Copy then Paste on top (hands,
/// and the visual scenes, find them by position), then Select all, the
/// line clicked on, the folder, the command clicked on, and the pane's own
/// rows when the tab is split.
fn menu_items(ask: &MenuAsk, split: bool) -> Vec<(String, MenuAction)> {
    let mut items = Vec::new();
    if let Some(s) = &ask.selection {
        items.push(("Copy".to_string(), MenuAction::Copy(s.clone())));
    }
    items.push(("Paste".into(), MenuAction::Paste));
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
        items.push((format!("Copy output{status}"), MenuAction::Copy(output.clone())));
        items.push(("Copy command and output".into(), MenuAction::Copy(both.clone())));
    }
    if split {
        items.push(("Arrange panes… (Ctrl+Shift+A)".into(), MenuAction::Arrange));
        items.push(("Zoom pane (Ctrl+Shift+M)".into(), MenuAction::Zoom));
        items.push(("Move pane to its own tab".into(), MenuAction::OwnTab));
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
    fn tab_of(&self, pane: u32) -> Option<usize> {
        self.tabs.iter().position(|t| layout::leaves(&t.layout).contains(&pane) || t.zoomed.as_ref().is_some_and(|z| layout::leaves(z).contains(&pane)))
    }

    /// A tab's name is its focused pane's.
    fn title_of(&self, t: &Tab) -> SharedString {
        if let Some(n) = self.names.get(&t.id) {
            return n.clone().into();
        }
        self.panes.get(&t.focused).map(|p| p.title.clone()).unwrap_or_else(|| format!("session {}", t.id).into())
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
        let mut items = vec![("Rename tab".to_string(), MenuAction::Rename(id)), ("Suggest title…".to_string(), MenuAction::SuggestTitles(id))];
        if let Some(pid) = self.panes.get(&focused).and_then(|p| p.info.as_ref()).and_then(|i| i.pid) {
            items.push((format!("Shell PID {pid} — copy"), MenuAction::Copy(pid.to_string())));
        }
        for (n, _) in self.other_windows(cx) {
            items.push((format!("Move to {}", window_name(n)), MenuAction::MoveTo(id, n)));
        }
        if panes > 1 {
            items.push(("Arrange panes… (Ctrl+Shift+A)".into(), MenuAction::Arrange));
            items.push((format!("Unsplit — {panes} separate tabs"), MenuAction::Unsplit(id)));
        }
        items.push(("Park as a pill (Ctrl+Shift+H)".into(), MenuAction::Park(id)));
        items.push(("Close tab (Ctrl+Shift+W)".into(), MenuAction::CloseTab(id)));
        trace(&format!("tabmenu: {:?}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>()));
        self.activate(i, cx);
        self.menu = Some(Menu { pane: focused, at, items, sel: 0, note: None });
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
            self.menu = Some(Menu { pane, at, items, sel: 0, note: None });
        }
        cx.notify();
    }

    /// A picked title is a name given by hand, as a rename is.
    fn pick_title(&mut self, id: u32, title: &str, cx: &mut Context<Self>) {
        restore::set_name(&restore::order_path(&state_dir()), id, title);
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
                            ws.menu = Some(Menu { pane, at, items, sel: 0, note: None });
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
        let Some((id, text)) = self.renaming.take() else { return };
        self.rename_fresh = false;
        if text.trim().is_empty() {
            trace(&format!("rename: tab {id} kept its name"));
            self.refocus = true;
            cx.notify();
            return;
        }
        restore::set_name(&restore::order_path(&state_dir()), id, text.trim());
        self.names.insert(id, text.trim().to_string());
        trace(&format!("rename: tab {id} {:?}", text.trim()));
        self.refocus = true;
        cx.notify();
    }

    fn attach_pane(&mut self, id: u32, cx: &mut Context<Self>) -> Result<()> {
        let (conn, output) = attach(id)?;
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
                let items = menu_items(ask, split);
                // No Copy because a program has the mouse: the menu says so,
                // every time, for as long as it is true.
                let note = hints::menu_explains_missing_copy(ask.selection.is_some(), ask.tracking).then_some(hints::MOUSE_SELECTION_NOTE);
                trace(&format!("menu: {:?}{}", items.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), note.map(|n| format!(", note: {n}")).unwrap_or_default()));
                ws.menu = Some(Menu { pane: id, at: ask.at, items, sel: 0, note });
                cx.notify();
            }
            TermEvent::Drag(g) => ws.drag_ended(*g, cx),
            TermEvent::Note(text) => ws.show_hint(id, text.clone(), cx),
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
        self.panes.insert(id, Pane { view, title: format!("session {id}").into(), raw: String::new(), info: None, _events: events });
        self.relabel(id, &mux::read_config(), cx);
        Ok(())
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
        let config = mux::read_config();
        let now: Vec<Value> = list["sessions"].as_array().cloned().unwrap_or_default();
        if self.sidebar_on && now != self.sessions {
            cx.notify();
        }
        self.sessions = now;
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

    fn restore_pick(&mut self, id: u32, cx: &mut Context<Self>) {
        self.restore_menu = None;
        // Brought back from the menu, a parked session is no longer parked.
        if let Some(i) = self.parked.iter().position(|p| layout::leaves(&p.tree).contains(&id)) {
            self.unpark(i, cx);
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
        if self.tabs.is_empty() && by_hand {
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
        tabs::reorder(&mut self.tabs, from, spot);
        self.active = self.tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0);
        self.save_state();
        trace(&format!("tabs: moved {from} to {spot:?}, now {:?}", self.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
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
        let Some(m) = self.menu.take() else { return };
        let Some((label, action)) = m.items.get(i).cloned() else { return };
        trace(&format!("menu: chose {label}"));
        let view = self.panes.get(&m.pane).map(|p| p.view.clone());
        match action {
            MenuAction::Copy(text) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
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
            MenuAction::ClosePane => {
                let _ = control(Request::Kill { id: m.pane });
            }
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
            MenuAction::NewTab(shell) => self.new_tab_with(shell, cx),
            MenuAction::SplitRow => self.split(layout::Dir::Row, cx),
            MenuAction::SplitCol => self.split(layout::Dir::Col, cx),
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
        self.menu = Some(Menu { pane, at, items, sel: 0, note: None });
        cx.notify();
    }

    /// The "+" button's menu (both clicks), as the app's newShellMenu:
    /// the default shell, then each shell this machine has.
    fn new_shell_menu(&mut self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let mut items = vec![("New tab — default shell".to_string(), MenuAction::NewTab(None)), (String::new(), MenuAction::Sep)];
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
    fn close_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let leaves = self.tabs.iter().find(|t| t.id == id).map(|t| layout::leaves(&t.layout)).unwrap_or_default();
        self.successor_if_last(&leaves, cx);
        for l in leaves {
            self.user_closed.insert(l);
            let _ = control(Request::Kill { id: l });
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
        let now = self.tabs.iter().find(|t| t.id == id).map(|t| self.title_of(t).to_string()).unwrap_or_default();
        trace(&format!("rename: start {id} {now:?}"));
        self.renaming = Some((id, now));
        self.rename_fresh = true;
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
        let marker = alpha(theme.fg, 0.8);
        let hide_button = mux::read_config()["tab_hide_button"].as_bool() != Some(false);
        let maximized = window.is_maximized();
        struct T {
            id: u32,
            title: SharedString,
            label: SharedString,
            icon: &'static str,
            badge: Option<(&'static str, u32, &'static str)>,
            armed: bool,
            editing: bool,
        }
        let tabs: Vec<T> = self
            .tabs
            .iter()
            .map(|t| {
                let title = self.title_of(t);
                let editing = self.renaming.as_ref().is_some_and(|(id, _)| *id == t.id);
                let label: SharedString = match &self.renaming {
                    Some((id, text)) if *id == t.id => text.clone().into(),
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
                    armed: armed == Some(t.focused) || x_armed == Some(t.id),
                    editing,
                }
            })
            .collect();
        let fresh = self.rename_fresh;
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
        let tab_row = div().id("tabs").role(Role::TabList).aria_label("Tabs").flex().flex_row().items_end().gap(px(4.0)).flex_1().min_w_0().overflow_hidden().h_full().on_drop(cx.listener(|ws, d: &DraggedTab, _w, cx| ws.move_tab(d.from, cx))).children(tabs.into_iter().enumerate().map(|(i, t)| {
            let active = i == self.active;
            let id = t.id;
            let title = t.title.clone();
            let label_el = if t.editing {
                // The name being typed, selected until the first key
                // replaces it, as an input's select() on open.
                div()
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
                    .child(div().when(fresh, |d| d.bg(alpha(ui.accent, 0.45))).child(if t.label.is_empty() { SharedString::from(" ") } else { t.label.clone() }))
            } else {
                div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(t.label.clone())
            };
            div()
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
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(165.0))
                .min_w(px(90.0))
                .max_w(px(220.0))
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
                .children(t.badge.map(|(text, color, why)| {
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
                .child(label_el)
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
                    if e.click_count() >= 2 {
                        ws.start_rename(id, cx);
                    } else if !ws.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                        ws.activate(i, cx);
                    }
                }))
                .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |ws, e: &gpui::MouseDownEvent, _w, cx| ws.open_tab_menu(i, e.position, cx)))
                // The tab occludes the row behind it (so the title bar's drag
                // area does not take its clicks), which hides the row's drop
                // from a release over a tab: the tab takes the drop itself.
                .on_drop(cx.listener(|ws, d: &DraggedTab, _w, cx| ws.move_tab(d.from, cx)))
                .on_drag(DraggedTab { from: i, title }, |d, _at, _w, cx| {
                    trace(&format!("tabs: drag {}", d.from));
                    cx.new(|_| TabGhost(d.title.clone()))
                })
                .on_drag_move(cx.listener(move |ws, e: &DragMoveEvent<DraggedTab>, _w, cx| {
                    // Every tab hears every move, with its own bounds: the
                    // one under the pointer sets the spot, and the one it
                    // has just left clears it.
                    let (b, at) = (e.bounds, e.event.position);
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
                }))
        }));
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
        let pills: Vec<SharedString> = self.parked.iter().map(|p| p.title.clone()).collect();
        let pill_row = pills.into_iter().enumerate().map(|(i, title)| {
            div()
                .id(("pill", i))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("Parked: {title}")))
                .occlude()
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.0))
                .px(px(10.0))
                .max_w(px(160.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .rounded_full()
                .border_1()
                .border_color(rgb(ui.border2))
                .text_color(rgb(ui.muted))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(ui.panel)).text_color(rgb(ui.text)))
                .tooltip(move |_w, cx| tip(cx, "Restore hidden session"))
                .child(title)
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
        div()
            .id("title-bar")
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
            .child(div().h_full().flex().items_center().child(b(chrome::Icon::Sidebar, "sidebar-button").on_click(cx.listener(|ws, _e, _w, cx| ws.toggle_sidebar(cx)))))
            .child(tab_row)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(4.0))
                    .h_full()
                    .children(pill_row)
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
            self.user_closed.insert(id);
            let _ = control(Request::Kill { id });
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
        if let Some(page) = self.history.as_ref() {
            // Reading a transcript, everything but Esc is the viewer's.
            let reading = page.viewer.is_some() && k.key != "escape";
            if !reading {
                self.history_key(k, ctrl, alt, cx);
                cx.stop_propagation();
                return;
            }
        }
        if let Some((_, text)) = self.renaming.as_mut() {
            // The name starts selected, as an input's select(): the first
            // key typed replaces it, Backspace clears it, an arrow keeps it.
            let fresh = std::mem::replace(&mut self.rename_fresh, false);
            match k.key.as_str() {
                "escape" => {
                    self.renaming = None;
                    self.refocus = true;
                    cx.notify();
                }
                "enter" => self.commit_rename(cx),
                "backspace" => {
                    if fresh {
                        text.clear();
                    } else {
                        text.pop();
                    }
                    cx.notify();
                }
                "v" if ctrl => {
                    if let Some(p) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        if fresh {
                            text.clear();
                        }
                        text.push_str(p.lines().next().unwrap_or(""));
                        cx.notify();
                    }
                }
                _ if !ctrl && !alt => {
                    if let Some(ch) = k.key_char.as_deref() {
                        if fresh {
                            text.clear();
                        }
                        text.push_str(ch);
                    }
                    cx.notify();
                }
                _ => {}
            }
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
            "z" if ctrl && shift && !alt && !e.is_held => {
                self.open_restore_menu(cx);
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
        let fg = self.theme.fg;
        let button = |id: SharedString, label: SharedString| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .px(px(10.0))
                .py(px(3.0))
                .rounded_md()
                .border_1()
                .border_color(alpha(fg, 0.25))
                .cursor_pointer()
                .child(label)
        };
        div()
            .id("arrange-bar")
            .role(Role::Toolbar)
            .aria_label("Arrange panes")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .h(px(34.0))
            .bg(alpha(self.theme.bg, 1.0))
            .border_b_1()
            .border_color(alpha(fg, 0.2))
            .text_color(alpha(fg, 0.9))
            .text_size(px(12.0))
            .child("Arrange")
            .children(layout::PRESETS.iter().enumerate().map(|(i, (kind, glyph, label))| {
                let kind = *kind;
                button(format!("preset-{i}").into(), format!("{} {glyph} {label}", i + 1).into()).on_click(cx.listener(move |ws, _e, _w, cx| ws.apply_preset(kind, cx)))
            }))
            .child(div().flex_1())
            .child(button("arrange-done".into(), "Done (Esc)".into()).on_click(cx.listener(|ws, _e, _w, cx| ws.close_overlays(cx))))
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
        let line = |id: SharedString, i: usize, on: bool, name: SharedString, sub: Option<SharedString>, cx: &mut Context<Self>| {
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
                .child(div().flex_1().child(name).children(sub.map(|s| div().text_color(alpha(fg, 0.55)).child(s))))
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
        let rows: Vec<_> = p.rows.iter().enumerate().map(|(i, r)| line(format!("prompt-row-{i}").into(), i, p.ticked[i], r.name.clone().into(), Some(r.sub.clone().into()), cx)).collect();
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
        self.history = Some(HistoryPage { query: String::new(), searched: String::new(), entries, shown: None, hits: HashMap::new(), open_hits: Vec::new(), searching: false, viewer: None, said: None });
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

    fn history_key(&mut self, k: &gpui::Keystroke, ctrl: bool, alt: bool, cx: &mut Context<Self>) {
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
            "backspace" => {
                page.query.pop();
            }
            _ if !ctrl && !alt => {
                if let Some(ch) = k.key_char.as_deref() {
                    page.query.push_str(ch);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// The search, as the app's: the open tabs' scrollback first, from what
    /// the window holds, then every transcript (read off the UI thread),
    /// by its folder and shell or by a line in it.
    fn history_search(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.history.as_mut() else { return };
        let needle = page.query.trim().to_lowercase();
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
            let _ = this.update(cx, |ws, cx| {
                if let Some(p) = ws.history.as_mut() {
                    p.said = Some(said);
                }
                cx.notify();
            });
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
                .child(div().w(px(44.0)).text_color(alpha(fg, 0.4)).child((h.line + 1).to_string()))
                .child(div().flex_1().overflow_hidden().text_color(alpha(fg, 0.85)).child(shown))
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
                    .child(div().flex_1().min_w_0().overflow_hidden().child(en.cwd.clone()))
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
        let query = page.query.clone();
        div()
            .id("history-page")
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
                    .text_color(if query.is_empty() { alpha(fg, 0.4) } else { rgb(fg).into() })
                    .child(if query.is_empty() { "Search transcripts… (Enter)".to_string() } else { format!("{query}▏") }),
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
        self.settings = Some(SettingsPage { query: String::new(), editing: None, choosing: None, scroll: gpui::ScrollHandle::new(), group_at: Vec::new(), jump: None });
        trace("settings: open");
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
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
        let theme = Rc::new(theme::from_config(&state_dir()));
        if theme.name != self.theme.name || theme.art.is_some() != self.theme.art.is_some() || theme.cell_veil != self.theme.cell_veil {
            trace(&format!("theme {} ({}), font {}, art {}, veil {:.2}, chrome {:.2}", theme.name, theme.label, theme.font_family, if theme.art.is_some() { "yes" } else { "no" }, theme.cell_veil, theme.chrome));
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

    fn settings_key(&mut self, k: &gpui::Keystroke, ctrl: bool, alt: bool, cx: &mut Context<Self>) {
        let Some(page) = self.settings.as_mut() else { return };
        if let Some((key, text)) = page.editing.as_mut() {
            match k.key.as_str() {
                "escape" => page.editing = None,
                "enter" => {
                    let (key, text) = (*key, text.clone());
                    page.editing = None;
                    if let Some(row) = settings::ROWS.iter().find(|r| r.key == key) {
                        self.set_setting(row, &text, cx);
                    }
                }
                "backspace" => {
                    text.pop();
                }
                _ if !ctrl && !alt => {
                    if let Some(ch) = k.key_char.as_deref() {
                        text.push_str(ch);
                    }
                }
                _ => {}
            }
            cx.notify();
            return;
        }
        match k.key.as_str() {
            "escape" if page.choosing.is_some() => page.choosing = None,
            "escape" => return self.close_settings(cx),
            "backspace" => {
                page.query.pop();
                trace(&format!("settings: search {:?}", page.query));
            }
            _ if !ctrl && !alt => {
                if let Some(ch) = k.key_char.as_deref() {
                    page.query.push_str(ch);
                    trace(&format!("settings: search {:?}", page.query));
                }
            }
            _ => {}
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
            .child(div().id("remote-port").role(Role::Label).aria_label(SharedString::from(format!("Port: {port}"))).child(port.to_string()))
            .child(button("remote-port-more".into(), "+".into(), false).aria_label("Port: more").on_click(cx.listener(move |ws, _e, _w, cx| ws.remote_set("remote_port", (port.saturating_add(1) as u64).into(), cx))));
        out.push(("Port", row("Port", remotectl::PORT_DESCRIPTION.into(), c.into_any_element())));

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
                .children(addresses.iter().map(|a| div().text_size(px(11.5)).font_family(self.theme.font_family.clone()).child(a.clone())))
                .child(button("remote-copy-address".into(), "Copy address".into(), false).on_click(cx.listener(move |_ws, _e, _w, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(first.clone()));
                    trace("remote: address copied");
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
                        .child(button("remote-copy-token".into(), "Copy".into(), false).on_click(cx.listener(move |_ws, _e, _w, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(t.clone()));
                            trace("remote: token copied");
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
        let mut updating = div().flex().flex_col().gap(px(4.0)).child(status(self.update_note.clone())).child(div().max_w(px(320.0)).text_size(px(11.5)).text_color(alpha(fg, 0.55)).child("Installing is the app's for now: its Settings → Updates installs any version, and closing keeps your shells."));
        if let Some(v) = self.update.clone() {
            updating = updating.child(button("update-page", format!("See what is new in {}", v.version).into()).on_click(cx.listener(move |_ws, _e, _w, cx| {
                let url = updates::release_page(&v);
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
        let query = page.query.clone();
        let editing = page.editing.clone();
        let choosing = page.choosing;
        let scroll = page.scroll.clone();

        // The rows the search leaves, in the app's group and section order.
        let mut children: Vec<gpui::AnyElement> = Vec::new();
        let mut group_at = Vec::new();
        let mut shown_titles = Vec::new();
        for (group, sections) in settings::GROUPS {
            let mut group_rows: Vec<gpui::AnyElement> = Vec::new();
            for section in *sections {
                let rows: Vec<&'static settings::Row> = settings::ROWS
                    .iter()
                    .filter(|r| r.section == *section && settings::shown(r, &config) && settings::matches(r, &query, &settings::labels(r, &themes)))
                    .collect();
                let drawn = match *section {
                    "Updates" => self.update_rows(&query, fg, cx),
                    "Remote control" => self.remote_rows(&query, fg, accent, cx),
                    _ => Vec::new(),
                };
                if rows.is_empty() && drawn.is_empty() {
                    continue;
                }
                if section != group {
                    group_rows.push(div().pt(px(14.0)).pb(px(4.0)).text_size(px(13.0)).text_color(alpha(fg, 0.75)).child(*section).into_any_element());
                }
                for row in rows {
                    shown_titles.push(row.title);
                    group_rows.push(self_row(row, &config, &theme_default, &themes, editing.as_ref(), choosing, fg, bg, accent, cx));
                }
                for (title, el) in drawn {
                    shown_titles.push(title);
                    group_rows.push(el);
                }
            }
            if group_rows.is_empty() {
                continue;
            }
            group_at.push((*group, children.len()));
            children.push(
                div()
                    .id(SharedString::from(format!("settings-group-{group}")))
                    .role(Role::Heading)
                    .aria_label(SharedString::from(*group))
                    .pt(px(18.0))
                    .pb(px(6.0))
                    .text_size(px(17.0))
                    .text_color(rgb(fg))
                    .child(*group)
                    .into_any_element(),
            );
            children.extend(group_rows);
        }
        if let Some(page) = self.settings.as_mut() {
            page.group_at = group_at.clone();
            // A section: its group is what the list is indexed by.
            if let Some(section) = page.jump.take() {
                let g = settings::group_of(section);
                if let Some((_, ix)) = group_at.iter().find(|(x, _)| *x == g) {
                    page.scroll.scroll_to_top_of_item(*ix);
                    trace(&format!("settings: jump {section} ({g})"));
                }
            }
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

        let tabs = div().flex().flex_row().gap(px(4.0)).children(settings::GROUPS.iter().map(|(g, _)| {
            let g = *g;
            let present = group_at.iter().any(|(x, _)| *x == g);
            div()
                .id(SharedString::from(format!("settings-tab-{g}")))
                .role(Role::Tab)
                .aria_label(SharedString::from(g))
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(4.0))
                .text_color(alpha(fg, if present { 0.9 } else { 0.35 }))
                .bg(alpha(fg, 0.06))
                .hover(move |s| s.bg(alpha(fg, 0.14)))
                .cursor_pointer()
                .child(g)
                .on_click(cx.listener(move |ws, _e, _w, cx| {
                    if let Some(p) = ws.settings.as_ref() {
                        if let Some((_, ix)) = p.group_at.iter().find(|(x, _)| *x == g) {
                            p.scroll.scroll_to_top_of_item(*ix);
                            trace(&format!("settings: jump {g}"));
                        }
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
            .rounded(px(5.0))
            .border_1()
            .border_color(alpha(accent, 0.6))
            .bg(alpha(fg, 0.04))
            .text_color(if query.is_empty() { alpha(fg, 0.4) } else { rgb(fg).into() })
            .child(if query.is_empty() { "Search settings — type to filter".to_string() } else { format!("{query}▏") });
        div()
            .id("settings-page")
            .role(Role::Dialog)
            .aria_label("Settings")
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
                    .child(div().flex_1().text_size(px(20.0)).child("Settings"))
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
            .child(tabs)
            .child(
                div()
                    .id("settings-list")
                    .role(Role::List)
                    .aria_label("Settings list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .children(children)
                    .when(empty, |d| d.child(div().pt(px(20.0)).text_color(alpha(fg, 0.5)).child("Nothing here matches."))),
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
            .role(Role::Toolbar)
            .aria_label("Status bar")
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
                panel = Some(
                    div()
                        .id("status-detail")
                        .role(Role::Dialog)
                        .aria_label(SharedString::from(item.label))
                        .absolute()
                        .bottom(px(28.0))
                        .when(i >= half, |d| d.right(px(8.0)))
                        .when(i < half, |d| d.left(px(8.0)))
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
                        .child(div().pb(px(4.0)).child(item.label))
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
                        })
                        .into_any_element(),
                );
            }
            let id = id.clone();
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

    fn sidebar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let open: Vec<u32> = self.tabs.iter().flat_map(|t| layout::leaves(&t.layout)).collect();
        let parked: Vec<u32> = self.parked.iter().flat_map(|p| layout::leaves(&p.tree)).collect();
        let active: Vec<u32> = self.tabs.get(self.active).map(|t| layout::leaves(&t.layout)).unwrap_or_default();
        let sections = sidebar::sections(&self.sessions, &open, &parked, &|id, v| self.session_name(id, v), now_ms());
        let ui = self.ui();
        // Each row's program icon and shell badge, from the daemon's list.
        let looks = |id: u32| {
            let v = self.sessions.iter().find(|v| v["id"].as_u64() == Some(id as u64));
            let running: Vec<String> = v.and_then(|v| v["running"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let shell = v.and_then(|v| v["shell"].as_str()).unwrap_or("").to_string();
            (chrome::icon_for(&running), chrome::shell_badge(&shell))
        };
        let mut n: usize = 0;
        div()
            .id("sidebar")
            .role(Role::List)
            .aria_label("Sessions")
            .w(px(230.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .py(px(6.0))
            .bg(alpha(self.theme.bg, see_through(&self.theme, self.cover.is_some()).2))
            .border_r_1()
            .border_color(alpha(fg, 0.12))
            .text_size(px(12.0))
            .text_color(alpha(fg, 0.9))
            .children(sections.into_iter().map(|s| {
                div()
                    .children(s.header.map(|h| div().px(px(10.0)).pt(px(10.0)).pb(px(4.0)).text_color(alpha(fg, 0.5)).child(h)))
                    .children(s.rows.into_iter().map(|r| {
                        n += 1;
                        let (id, state) = (r.id, r.state);
                        let lit = active.contains(&id);
                        let (icon, (badge, badge_bg, badge_why)) = looks(id);
                        let why = r.why;
                        div()
                            .id(("side-row", n))
                            .role(Role::ListItem)
                            .aria_label(SharedString::from(format!("{} — {}", r.label, r.why)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .py(px(3.0))
                            .when(lit, |d| d.bg(rgb(ui.hover)))
                            .hover(move |s| s.bg(rgb(ui.hover)))
                            .cursor_pointer()
                            .child(div().id(("side-dot", n)).text_color(rgb(ui.muted)).tooltip(move |_w, cx| tip(cx, why)).child(r.dot))
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(3.0))
                                    .rounded(px(3.0))
                                    .bg(rgb(badge_bg))
                                    .text_color(rgb(0xffffff))
                                    .text_size(px(8.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(badge),
                            )
                            .when(!icon.is_empty(), |d| d.child(div().flex_none().w(px(16.0)).child(icon)))
                            .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_ellipsis().child(r.label))
                            .tooltip(move |_w, cx| tip(cx, badge_why))
                            .on_click(cx.listener(move |ws, _e, _w, cx| ws.sidebar_pick(id, state, cx)))
                    }))
            }))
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
            let danger = matches!(action, MenuAction::ClosePane);
            // "Split right (Ctrl+Shift+D)": the name on the left and the
            // keys in their own column on the right, as the app's menus.
            let (name, keys) = menu_keys(label);
            div()
                .id(("menu-row", i))
                .role(Role::MenuItem)
                .aria_label(SharedString::from(label.clone()))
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
                .when(danger, |d| d.text_color(rgb(ui.danger)))
                .cursor_pointer()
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
    fn shortcut_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let fg = self.theme.fg;
        let pending: Vec<&str> = shortcuts::PENDING.iter().map(|(k, _)| *k).collect();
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
            .child(
                div()
                    .id("shortcuts")
                    .role(Role::Dialog)
                    .aria_label("Keyboard shortcuts")
                    .w(px(560.0))
                    .max_h(gpui::relative(0.85))
                    .overflow_y_scroll()
                    .p(px(18.0))
                    .rounded_lg()
                    .bg(alpha(self.theme.bg, 1.0))
                    .border_1()
                    .border_color(alpha(fg, 0.25))
                    .text_color(alpha(fg, 0.95))
                    .text_size(px(12.0))
                    .on_click(cx.listener(|_ws, _e, _w, cx| cx.stop_propagation()))
                    .child(div().flex().flex_row().child(div().flex_1().text_size(px(15.0)).child("Keyboard shortcuts")).child(div().text_color(alpha(fg, 0.5)).child("Esc to close")))
                    .children(shortcuts::groups().iter().map(|g| {
                        div()
                            .mt(px(14.0))
                            .child(div().mb(px(4.0)).text_color(alpha(fg, 0.55)).child(g.title.clone()))
                            .children(g.items.iter().map(|s| {
                                let soon = pending.contains(&s.keys.as_str());
                                div()
                                    .flex()
                                    .flex_row()
                                    .py(px(3.0))
                                    .when(soon, |d| d.opacity(0.45))
                                    .child(div().w(px(170.0)).flex_shrink_0().child(s.keys.clone()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .child(s.what.clone())
                                            .children(s.only.clone().map(|o| div().text_color(alpha(fg, 0.5)).child(o)))
                                            .when(soon, |d| d.child(div().text_color(alpha(fg, 0.5)).child("not in the prototype yet"))),
                                    )
                            }))
                    })),
            )
            .on_click(cx.listener(|ws, _e, _w, cx| ws.close_overlays(cx)))
            .into_any_element()
    }

    /// A tab's panes as elements: splits as flex rows and columns, sized by
    /// their ratio, with a divider between that a drag moves.
    fn pane_tree(&self, tab: u32, focused: u32, many: bool, node: &layout::Node, path: Vec<bool>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let line = alpha(self.theme.fg, 0.14);
        match node {
            layout::Node::Leaf { id } => {
                let lit = many && *id == focused;
                let number = if self.numbers { self.numbered().iter().position(|p| p == id).filter(|i| *i < 9) } else { None };
                div()
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .border_1()
                    .border_color(if lit { alpha(self.theme.fg, 0.45) } else { alpha(self.theme.fg, 0.0) })
                    .children(self.panes.get(id).map(|p| p.view.clone()))
                    .children(self.pane_hint.as_ref().filter(|h| h.0 == *id).map(|(_, text, _)| {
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
                (None, Some(p)) if self.prompt.is_none() && self.settings.is_none() && self.history.is_none() => p.view.read(cx).focus_handle().clone().focus(window, cx),
                _ => self.focus.clone().focus(window, cx),
            }
        }
        self.viewport = window.viewport_size();
        let theme = self.theme.clone();
        let strip = self.title_strip(window, cx);
        let content = self.tabs.get(self.active).map(|t| (t.id, t.focused, t.layout.clone()));
        let side = (self.sidebar_on && !self.zen && self.settings.is_none() && self.history.is_none()).then(|| self.sidebar(cx));
        let page = if self.settings.is_some() {
            Some(self.settings_page(cx))
        } else if self.history.is_some() {
            Some(self.history_page(cx))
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
        let mut root = div().size_full().relative().flex().flex_col();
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
            }
            _ => root = root.bg(rgb(theme.bg)),
        }
        let arrange = self.arranging.then(|| self.arrange_bar(cx));
        let overlay = if self.prompt.is_some() {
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
        let own_focus = self.prompt.is_some() || self.tabs.is_empty() || self.settings.is_some() || self.history.as_ref().is_some_and(|h| h.viewer.is_none());
        root.when(own_focus, |r| r.track_focus(&self.focus))
            .capture_key_down(cx.listener(Self::on_key))
            // A click anywhere else ends a rename, keeping what was typed.
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|ws, _e, _w, cx| {
                if ws.renaming.is_some() {
                    ws.commit_rename(cx);
                }
            }))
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
            .when(!self.zen, |r| r.child(strip))
            .children(arrange)
            .child(match page {
                Some(page) => div().flex_1().min_h_0().flex().flex_row().child(page),
                None => div().flex_1().min_h_0().flex().flex_row().children(side).child(body),
            })
            .children(status_bar)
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
            .children(overlay)
            .on_mouse_move(cx.listener(|ws, e: &gpui::MouseMoveEvent, _w, cx| {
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
            // A release away from the pill (it lags a fast drag) ends the press too.
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|ws, _e: &gpui::MouseUpEvent, window, cx| ws.zen_pill_release(window, cx)))
    }
}

/// How long the zen pill rings to announce itself, as the app's sonar.
const ZEN_RING: std::time::Duration = std::time::Duration::from_secs(10);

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
            if cx.windows().len() <= 1 && close_hides() {
                if let Some(h) = hwnd_of(window) {
                    summon::hide(h);
                    trace("close: hidden to the tray");
                    // No window, no warning on screen: the server pauses.
                    remotectl::server::set_windows(0);
                    return false;
                }
            }
            true
        });
        cx.new(|cx| {
            let theme = Rc::new(theme::from_config(&state_dir()));
            trace(&format!("theme {} ({}), bar #{:06x}, font {}, art {}, veil {:.2}, chrome {:.2}{}", theme.name, theme.label, chrome::colors(theme.bg, theme.fg, theme.tint_white, theme.accent, theme.danger).bar, theme.font_family, if theme.art.is_some() { "yes" } else { "no" }, theme.cell_veil, theme.chrome, match &theme.live { Some(l) => format!(", live: dim {:.2}, veil {:.2} under a cover", l.dim, l.cell_veil), None => String::new() }));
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
                closing: false,
                drop_spot: None,
                numbers: false,
                arranging: false,
                shortcuts_open: false,
                restore_menu: None,
                parked: Vec::new(),
                titles: HashMap::new(),
                titles_saved: Instant::now(),
                menu: None,
                number,
                names: restore::load_names(&restore::order_path(&state_dir())),
                renaming: None,
                prompt: ask.map(|rows| Prompt { ticked: vec![true; rows.len()], rows, sel: 0, close_rest: true, never: false }),
                focus: cx.focus_handle(),
                sidebar_on: restore::load_flag(&restore::order_path(&state_dir()), "sidebar"),
                sessions: Vec::new(),
                status_on: mux::read_config()["status_bar"].as_bool().unwrap_or(true),
                stats: Default::default(),
                status_open: None,
                settings: None,
                history: None,
                pane_hint: None,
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
                tab_armed: None,
                rename_fresh: false,
                wsl: false,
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
            // Is there a WSL distro to offer: wsl.exe, off the UI thread.
            cx.spawn(async move |this, cx| {
                let found = cx.background_executor().spawn(async { chrome::wsl_available() }).await;
                let _ = this.update(cx, |ws, _| ws.wsl = found);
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
                            ws.update = updates::choose(&config, &list, mux::channel());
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
            // What each session runs, asked of the daemon off the UI thread,
            // until the window goes.
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(POLL).await;
                let list = cx.background_executor().spawn(async { control(Request::List) }).await;
                let Ok(list) = list else { continue };
                if this.update(cx, |ws, cx| ws.apply_list(&list, cx)).is_err() {
                    break;
                }
            })
            .detach();
            // The status bar's counters, sampled off the UI thread every
            // status_interval_ms (2 s, never under 250 ms) while it shows.
            cx.spawn(async move |this, cx| loop {
                let config = mux::read_config();
                let every = config["status_interval_ms"].as_u64().unwrap_or(2000).max(250);
                let on = this.update(cx, |ws, _| ws.status_on);
                let Ok(on) = on else { break };
                if on {
                    let ids = status::item_ids(&config);
                    let s = cx.background_executor().spawn(async move { status::sample(&ids) }).await;
                    let first = this.update(cx, |ws, cx| {
                        let first = ws.stats.mem_total == 0;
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
    std::env::var_os("GTPROTO_NO_TRAY").is_none() && mux::read_config()["close_action"].as_str().unwrap_or("hide") == "hide"
}

fn main() -> Result<()> {
    T0.set(Instant::now()).ok();
    let Startup { ids, ask } = startup_sessions()?;
    trace(&format!("sessions {ids:?}"));

    gpui_platform::application().with_assets(chrome::Assets).run(move |cx: &mut App| {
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
