//! Prototype: a GPUI window on the GTerminal daemon, to measure against the
//! WebView2 one on the same daemon, the same shell and the same output.
//!
//! Not a product yet. Tabs, and nothing else of the app's: no sidebar,
//! themes or restore. It speaks the daemon's NDJSON protocol directly
//! (token greeting, attach, write, resize, create, kill) and hands each
//! session's bytes to gpui-terminal, which parses them with
//! alacritty_terminal and draws them with GPUI.
//!
//!   gterminal-gpui-proto              adopt every free session, or create one
//!   gterminal-gpui-proto --id N ...   only these sessions
//!
//! Keys: Ctrl+Shift+T new tab, Ctrl+Shift+W close tab (a soft kill, so the
//! daemon's grace window applies), Ctrl+Tab / Ctrl+Shift+Tab cycle,
//! Ctrl+1..9 jump.
//!
//! The state directory is %LOCALAPPDATA%\GTerminal, as the app's is, so a
//! benchmark that points LOCALAPPDATA somewhere else isolates both alike.
#![windows_subsystem = "windows"]

use anyhow::{anyhow, Context as _, Result};
use gpui::{
    div, prelude::*, px, rgb, App, Context, Edges, Entity, KeyDownEvent, SharedString, Window,
    WindowOptions,
};
use gpui_terminal::{ColorPalette, TerminalConfig, TerminalView};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

const COLS: u16 = 120;
const ROWS: u16 = 32;

static T0: OnceLock<Instant> = OnceLock::new();

/// Timestamps relative to process start, appended to the file GTPROTO_TRACE
/// names. A file, because a windows-subsystem exe has no stderr.
fn trace(what: &str) {
    if let Some(path) = std::env::var_os("GTPROTO_TRACE") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let ms = T0.get().map(|t| t.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
            let _ = writeln!(f, "{ms:>8.1}ms {what}");
        }
    }
}

// ── the daemon ──────────────────────────────────────────────────────────

fn state_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("GTerminal")
}

fn connect() -> Result<TcpStream> {
    let dir = state_dir();
    let port: u16 = std::fs::read_to_string(dir.join("daemon.port"))
        .context("no daemon.port: start the daemon first")?
        .trim()
        .parse()?;
    let token = std::fs::read_to_string(dir.join("daemon.token")).unwrap_or_default();
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    s.set_nodelay(true).ok();
    // A line that is only a token is a greeting, not a request.
    writeln!(s, "{}", json!({ "token": token.trim() }))?;
    Ok(s)
}

/// One request, one reply, on its own connection.
fn control(req: Value) -> Result<Value> {
    let mut s = connect()?;
    writeln!(s, "{req}")?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    let v: Value = serde_json::from_str(line.trim())?;
    if v["ok"] == json!(false) {
        return Err(anyhow!("daemon: {}", v["error"]));
    }
    Ok(v)
}

fn create_session() -> Result<u32> {
    let made = control(json!({ "cmd": "create", "cols": COLS, "rows": ROWS }))?;
    made["id"].as_u64().map(|i| i as u32).ok_or(anyhow!("create gave no id"))
}

/// The sessions to open: those named with --id, else every live session no
/// other window holds (what the app adopts), else a new one.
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
    let list = control(json!({ "cmd": "list" }))?;
    let mut free: Vec<u32> = list["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["alive"] == json!(true) && s["attached"] != json!(true) && s["expires_ms"].is_null())
        .filter_map(|s| s["id"].as_u64().map(|i| i as u32))
        .collect();
    free.sort_unstable();
    if free.is_empty() {
        free.push(create_session()?);
    }
    Ok(free)
}

/// Keystrokes out: each write becomes one `write` request on the attached
/// connection. UTF-8 that arrives split across writes is held until whole,
/// because the protocol carries text, not bytes.
struct DaemonWriter {
    conn: Arc<Mutex<TcpStream>>,
    pending: Vec<u8>,
}

impl Write for DaemonWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buf);
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            Err(e) => e.valid_up_to(),
        };
        if valid > 0 {
            let text = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
            self.pending.drain(..valid);
            let mut c = self.conn.lock().unwrap();
            writeln!(c, "{}", json!({ "cmd": "write", "data": text }))?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Output in: the `data` events, as bytes, for gpui-terminal's reader thread.
/// End of stream (the session exited, was closed, or was taken by another
/// window) reads as EOF, which gpui-terminal reports as Exit.
struct DaemonReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    at: usize,
}

impl Read for DaemonReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.buf = b;
                    self.at = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Attach to a session: its own connection, a thread reading it.
fn attach(id: u32) -> Result<(DaemonWriter, DaemonReader, Arc<Mutex<TcpStream>>)> {
    let mut conn = connect()?;
    writeln!(conn, "{}", json!({ "cmd": "attach", "id": id }))?;
    let reader_conn = conn.try_clone()?;
    let conn = Arc::new(Mutex::new(conn));
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let answer = conn.clone();
    std::thread::spawn(move || {
        let mut first = true;
        for line in BufReader::new(reader_conn).lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            match v["ev"].as_str() {
                Some("data") => {
                    let data = v["data"].as_str().unwrap_or_default();
                    // gpui-terminal drops alacritty's replies (PtyWrite), and
                    // a ConPTY shell draws nothing until its cursor-position
                    // question is answered. Answer the one that matters.
                    if data.contains("\x1b[6n") {
                        let mut c = answer.lock().unwrap();
                        let _ = writeln!(c, "{}", json!({ "cmd": "write", "data": "\x1b[1;1R" }));
                    }
                    if first {
                        trace(&format!("session {id}: first output"));
                        first = false;
                    }
                    if tx.send(data.as_bytes().to_vec()).is_err() {
                        break;
                    }
                }
                Some("exit") | Some("taken") => break,
                _ => {}
            }
        }
    });
    Ok((DaemonWriter { conn: conn.clone(), pending: Vec::new() }, DaemonReader { rx, buf: Vec::new(), at: 0 }, conn))
}

// ── the window ──────────────────────────────────────────────────────────

fn terminal_config() -> TerminalConfig {
    TerminalConfig {
        font_family: "Cascadia Mono".into(),
        font_size: px(14.0),
        cols: COLS as usize,
        rows: ROWS as usize,
        scrollback: 10000,
        line_height_multiplier: 1.2,
        padding: Edges::all(px(6.0)),
        colors: ColorPalette::builder()
            .background(0x0c, 0x0c, 0x0c)
            .foreground(0xcc, 0xcc, 0xcc)
            .cursor(0xcc, 0xcc, 0xcc)
            .build(),
    }
}

struct Tab {
    id: u32,
    title: SharedString,
    view: Entity<TerminalView>,
}

struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    /// Focus moves in render, where there is a window to move it in: tab
    /// changes come from callbacks that do not have one.
    refocus: bool,
}

impl Workspace {
    fn open_tab(&mut self, id: u32, cx: &mut Context<Self>) -> Result<()> {
        let (writer, reader, conn) = attach(id)?;
        let me = cx.entity().downgrade();
        let me_title = me.clone();
        let view = cx.new(|cx| {
            TerminalView::new(writer, reader, terminal_config(), cx)
                .with_resize_callback(move |c, r| {
                    let mut s = conn.lock().unwrap();
                    let _ = writeln!(s, "{}", json!({ "cmd": "resize", "cols": c, "rows": r }));
                })
                .with_title_callback(move |_w, cx, title| {
                    let title: SharedString = title.to_string().into();
                    let me = me_title.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |ws, cx| {
                            if let Some(t) = ws.tabs.iter_mut().find(|t| t.id == id) {
                                t.title = title;
                                cx.notify();
                            }
                        });
                    });
                })
                .with_exit_callback(move |_w, cx| {
                    let me = me.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |ws, cx| ws.drop_tab(id, cx));
                    });
                })
        });
        self.tabs.push(Tab { id, title: format!("session {id}").into(), view });
        Ok(())
    }

    fn drop_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            cx.quit();
            return;
        }
        if self.active >= self.tabs.len() || self.active > i {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.refocus = true;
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
    fn close_active(&mut self) {
        if let Some(t) = self.tabs.get(self.active) {
            let _ = control(json!({ "cmd": "kill", "id": t.id }));
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let (ctrl, shift) = (k.modifiers.control, k.modifiers.shift);
        let n = self.tabs.len();
        let handled = match k.key.as_str() {
            "t" if ctrl && shift => {
                self.new_tab(cx);
                true
            }
            "w" if ctrl && shift => {
                self.close_active();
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
        if self.refocus {
            self.refocus = false;
            if let Some(t) = self.tabs.get(self.active) {
                t.view.read(cx).focus_handle().focus(window);
            }
        }
        let strip = div()
            .flex()
            .flex_row()
            .h(px(30.0))
            .bg(rgb(0x1b1b1b))
            .text_size(px(12.0))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let active = i == self.active;
                div()
                    .id(("tab", i))
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .h_full()
                    .max_w(px(220.0))
                    .overflow_hidden()
                    .bg(rgb(if active { 0x0c0c0c } else { 0x1b1b1b }))
                    .text_color(rgb(if active { 0xffffff } else { 0x8a8a8a }))
                    .border_r_1()
                    .border_color(rgb(0x2a2a2a))
                    .child(t.title.clone())
                    .on_click(cx.listener(move |ws, _e, _w, cx| ws.activate(i, cx)))
            }));
        let body = div().flex_1().min_h_0().children(self.tabs.get(self.active).map(|t| t.view.clone()));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x0c0c0c))
            .capture_key_down(cx.listener(Self::on_key))
            .child(strip)
            .child(body)
    }
}

fn main() -> Result<()> {
    T0.set(Instant::now()).ok();
    let ids = startup_sessions()?;
    trace(&format!("sessions {ids:?}"));

    gpui::Application::new().run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            cx.open_window(
                WindowOptions {
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("GTerminal GPUI proto".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_window: &mut Window, cx| {
                    cx.new(|cx| {
                        let mut ws = Workspace { tabs: Vec::new(), active: 0, refocus: true };
                        for id in &ids {
                            if let Err(e) = ws.open_tab(*id, cx) {
                                trace(&format!("attach {id} failed: {e}"));
                            }
                        }
                        trace(&format!("window open, {} tabs", ws.tabs.len()));
                        ws
                    })
                },
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .detach();
    });
    Ok(())
}
