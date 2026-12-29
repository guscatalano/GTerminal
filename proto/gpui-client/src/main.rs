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

mod blocks;
mod contrast;
mod filelinks;
mod find;
mod keys;
mod links;
mod notify;
mod restore;
mod tabs;
mod term;
mod theme;
mod vendor;

use anyhow::{anyhow, Context as _, Result};
use gterminal_core::mux::{self, Request};
use gpui::{
    div, img, linear_color_stop, DragMoveEvent, linear_gradient, prelude::*, px, rgb, App, Context, Entity, Hsla, KeyDownEvent,
    ObjectFit, Role, SharedString, Subscription, Window, WindowOptions,
};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use term::{TermEvent, TermView};
use std::rc::Rc;
use theme::Theme;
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
fn create_session() -> Result<u32> {
    let made = control(Request::Create { cols: COLS, rows: ROWS, shell: None, cwd: None, command: None })?;
    made["id"].as_u64().map(|i| i as u32).ok_or(anyhow!("create gave no id"))
}

/// The sessions to open: those named with --id, else what the app would
/// restore (restore.rs) in the last tab order, else a new one.
fn startup_sessions() -> Result<Vec<u32>> {
    let mut named = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--id" {
            named.push(args.next().ok_or(anyhow!("--id needs a number"))?.parse()?);
        }
    }
    if !named.is_empty() {
        return Ok(named);
    }
    let list = control(Request::List)?;
    let sessions: Vec<restore::Restorable> =
        list["sessions"].as_array().into_iter().flatten().filter_map(restore::Restorable::from_list).collect();
    let saved = restore::load_order(&restore::order_path(&state_dir()));
    // No parking in the prototype yet, so nothing is hidden.
    let ordered = restore::in_saved_order(&restore::adoptable(&sessions, &[]), &saved);
    let mut free: Vec<u32> = ordered.iter().map(|s| s.id).collect();
    trace(&format!("restore: {} of {} sessions, saved order {:?}", free.len(), sessions.len(), saved));
    if free.is_empty() {
        free.push(create_session()?);
    }
    Ok(free)
}

/// Attach to a session: its own connection, and a thread turning its `data`
/// events into bytes. The channel closing is the session ending (exited,
/// closed, or taken by another window).
fn attach(id: u32) -> Result<(Arc<Mutex<TcpStream>>, flume::Receiver<Vec<u8>>)> {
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
    Ok((Arc::new(Mutex::new(conn)), rx))
}

// ── the window ──────────────────────────────────────────────────────────

fn term_style(theme: &Theme) -> term::Style {
    term::Style {
        font_family: theme.font_family.clone(),
        font_size: px(14.0),
        line_height: theme.line_height,
        palette: theme.palette.clone(),
        cursor: theme.cursor,
        transparent: theme.art.is_some(),
        // The app's setting, read where the app keeps it.
        ctrl_v_paste: mux::read_config()["ctrl_v_paste"].as_bool().unwrap_or(true),
        ctrl_f_find: mux::read_config()["ctrl_f_find"].as_bool().unwrap_or(true),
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

struct Tab {
    id: u32,
    title: SharedString,
    view: Entity<TermView>,
    _events: Subscription,
}

struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    /// Focus moves in render, where there is a window to move it in: tab
    /// changes come from callbacks that do not have one.
    refocus: bool,
    theme: Rc<Theme>,
    close_keys: keys::CloseTwice,
    /// F11: full screen, and nothing but the terminal - the tab strip goes.
    zen: bool,
    /// Its last tab has gone; the window removes itself at the next frame.
    closing: bool,
    /// While a tab is dragged: where it would land.
    drop_spot: Option<tabs::Spot>,
}

/// What a tab drag carries.
struct DraggedTab {
    from: usize,
    title: SharedString,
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

impl Workspace {
    fn open_tab(&mut self, id: u32, cx: &mut Context<Self>) -> Result<()> {
        let (conn, output) = attach(id)?;
        let view = cx.new(|cx| TermView::new(conn, output, term_style(&self.theme), cx));
        let events = cx.subscribe(&view, move |ws, _view, ev: &TermEvent, cx| match ev {
            TermEvent::Title(t) => {
                if let Some(tab) = ws.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.title = if t.is_empty() { format!("session {id}").into() } else { t.clone().into() };
                    cx.notify();
                }
            }
            TermEvent::Exited => ws.drop_tab(id, cx),
        });
        self.tabs.push(Tab { id, title: format!("session {id}").into(), view, _events: events });
        self.save_order();
        Ok(())
    }

    /// The tab order, for the next start. Saved when tabs come and go, not
    /// when the window closes: closing the window is not closing its tabs.
    fn save_order(&self) {
        let path = restore::order_path(&state_dir());
        let ids: Vec<u32> = self.tabs.iter().map(|t| t.id).collect();
        restore::save_order(&path, &restore::merged_order(&restore::load_order(&path), &ids));
    }

    fn drop_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        self.tabs.remove(i);
        self.save_order();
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
        self.save_order();
        trace(&format!("tabs: moved {from} to {spot:?}, now {:?}", self.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
        cx.notify();
    }

    fn activate(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.tabs.len() {
            self.active = i;
            self.refocus = true;
            cx.notify();
        }
    }

    fn new_tab(&mut self, cx: &mut Context<Self>) {
        match create_session().and_then(|id| self.open_tab(id, cx)) {
            Ok(()) => self.activate(self.tabs.len() - 1, cx),
            Err(e) => trace(&format!("new tab failed: {e}")),
        }
    }

    /// Close = the daemon's soft kill: the tab goes, the shell lives out its
    /// grace window and can be restored. The daemon tells the attached
    /// connection "exit", which ends the stream and drops the tab.
    fn close_active(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if self.close_keys.press(id, Instant::now()) {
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
        let (ctrl, shift) = (k.modifiers.control, k.modifiers.shift);
        let n = self.tabs.len();
        let handled = match k.key.as_str() {
            "t" if ctrl && shift => {
                self.new_tab(cx);
                true
            }
"n" if ctrl && shift => {
                // Another window, on a session of its own.
                match create_session() {
                    Ok(id) => {
                        if let Err(e) = open_workspace(vec![id], cx) {
                            trace(&format!("new window failed: {e}"));
                        }
                    }
                    Err(e) => trace(&format!("new window: no session: {e}")),
                }
                true
            }
            "f11" if !ctrl && !shift && !k.modifiers.alt => {
                self.zen = !self.zen;
                if window.is_fullscreen() != self.zen {
                    window.toggle_fullscreen();
                }
                cx.notify();
                true
            }
            "w" if ctrl && shift => {
                self.close_active(cx);
                true
            }
            "tab" if ctrl => {
                let next = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                self.activate(next, cx);
                true
            }
            d if ctrl && !shift && d.len() == 1 && ("1"..="9").contains(&d) => {
                self.activate(d.parse::<usize>().unwrap() - 1, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.closing {
            window.remove_window();
        }
        if self.refocus {
            self.refocus = false;
            if let Some(t) = self.tabs.get(self.active) {
                t.view.read(cx).focus_handle().clone().focus(window, cx);
            }
        }
        let theme = self.theme.clone();
        let art = theme.art.is_some();
        // Over art the strip is the app's chrome wash: the theme background
        // at 80%, so its small text stays legible over any picture. The
        // active tab is see-through like the terminal it belongs to.
        let (strip_bg, tab_bg, active_bg) = if art {
            (alpha(theme.bg, 0.8), alpha(theme.bg, 0.0), alpha(theme.bg, 0.0))
        } else {
            (rgb(0x1b1b1b).into(), rgb(0x1b1b1b).into(), alpha(theme.bg, 1.0))
        };
        let count = self.tabs.len();
        // The tab one Ctrl+Shift+W has armed says so, in words a screen reader
        // reads too: the second press is what closes it.
        let armed = self.close_keys.armed(Instant::now());
        let spot = if cx.has_active_drag() { self.drop_spot } else { None };
        let marker = alpha(theme.fg, 0.8);
        let strip = div()
            .id("tabs")
            .role(Role::TabList)
            .aria_label("Tabs")
            .flex()
            .flex_row()
            .h(px(30.0))
            .bg(strip_bg)
            .text_size(px(12.0))
            .on_drop(cx.listener(|ws, d: &DraggedTab, _w, cx| ws.move_tab(d.from, cx)))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let active = i == self.active;
                let label: SharedString = if armed == Some(t.id) {
                    format!("{} · Ctrl+Shift+W again to close", t.title).into()
                } else {
                    t.title.clone().into()
                };
                div()
                    .id(("tab", i))
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(count)
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .h_full()
                    .max_w(px(220.0))
                    .overflow_hidden()
                    .bg(if active { active_bg } else { tab_bg })
                    .text_color(if active { alpha(theme.fg, 1.0) } else { alpha(theme.fg, 0.55) })
                    .border_r_1()
                    .border_color(alpha(theme.fg, 0.12))
                    .when(spot == Some(tabs::Spot { target: Some(i), before: true }), |d| d.border_l_2().border_color(marker))
                    .when(spot == Some(tabs::Spot { target: Some(i), before: false }), |d| d.border_r_2().border_color(marker))
                    .child(label)
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.activate(i, cx)))
                    .on_drag(DraggedTab { from: i, title: t.title.clone() }, |d, _at, _w, cx| cx.new(|_| TabGhost(d.title.clone())))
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
                            ws.drop_spot = next;
                            cx.notify();
                        }
                    }))
            }));
        let body = div().flex_1().min_h_0().children(self.tabs.get(self.active).map(|t| t.view.clone()));
        // The art theme, as the app paints it on the whole window: the
        // picture, cover-fitted, under a veil of the theme background - two
        // layers behind everything, which the terminal's unpainted cells and
        // the see-through active tab let show.
        let mut root = div().size_full().relative().flex().flex_col();
        match &theme.art {
            Some(a) => {
                root = root
                    .bg(rgb(theme.bg))
                    .child(img(a.image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover))
                    .child(div().absolute().top_0().left_0().size_full().bg(linear_gradient(
                        180.0,
                        linear_color_stop(alpha(theme.bg, a.veil_top), 0.0),
                        linear_color_stop(alpha(theme.bg, a.veil_bottom), 1.0),
                    )));
            }
            None => root = root.bg(rgb(theme.bg)),
        }
        root.capture_key_down(cx.listener(Self::on_key)).when(!self.zen, |r| r.child(strip)).child(body)
    }
}

/// A window holding these sessions as its tabs.
fn open_workspace(ids: Vec<u32>, cx: &mut App) -> Result<()> {
    let options = WindowOptions {
        titlebar: Some(gpui::TitlebarOptions { title: Some("GTerminal GPUI proto".into()), ..Default::default() }),
        ..Default::default()
    };
    let opening = cx.open_window(options, move |_window: &mut Window, cx| {
        cx.new(|cx| {
            let theme = Rc::new(theme::from_config(&state_dir()));
            trace(&format!("theme {}", theme.name));
            let mut ws = Workspace {
                tabs: Vec::new(),
                active: 0,
                refocus: true,
                theme,
                close_keys: Default::default(),
                zen: false,
                closing: false,
                drop_spot: None,
            };
            for id in &ids {
                if let Err(e) = ws.open_tab(*id, cx) {
                    trace(&format!("attach {id} failed: {e}"));
                }
            }
            trace(&format!("window open, tabs {:?}", ws.tabs.iter().map(|t| t.id).collect::<Vec<_>>()));
            ws
        })
    });
    // Dropping the task would cancel the window, so it is awaited.
    cx.spawn(async move |_| {
        if let Err(e) = opening.await {
            trace(&format!("window failed: {e}"));
        }
    })
    .detach();
    Ok(())
}

fn main() -> Result<()> {
    T0.set(Instant::now()).ok();
    let ids = startup_sessions()?;
    trace(&format!("sessions {ids:?}"));

    gpui_platform::application().run(move |cx: &mut App| {
        // Closing a window detaches its sessions; the app ends with its last
        // window, not its first.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if let Err(e) = open_workspace(ids, cx) {
            trace(&format!("window failed: {e}"));
            cx.quit();
        }
    });    Ok(())
}
