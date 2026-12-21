//! Throwaway prototype: one GPUI window attached to one session of the
//! GTerminal daemon, so it can be measured against the WebView2 window on
//! the same daemon, the same shell and the same output.
//!
//! Not a product. No tabs, no themes, no restore. It speaks the daemon's
//! NDJSON protocol directly (token greeting, attach, write, resize) and
//! hands the bytes to gpui-terminal, which parses them with
//! alacritty_terminal and draws them with GPUI.
//!
//!   gterminal-gpui-proto            attach to the first session, or create one
//!   gterminal-gpui-proto --id N     attach to session N
//!
//! The state directory is %LOCALAPPDATA%\GTerminal, as the app's is, so a
//! benchmark that points LOCALAPPDATA somewhere else isolates both alike.
#![windows_subsystem = "windows"]

use anyhow::{anyhow, Context as _, Result};
use gpui::{px, AppContext, Edges, Window, WindowOptions};
use gpui_terminal::{ColorPalette, TerminalConfig, TerminalView};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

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

fn pick_session(cols: u16, rows: u16) -> Result<u32> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--id" {
            return Ok(args.next().ok_or(anyhow!("--id needs a number"))?.parse()?);
        }
    }
    let list = control(json!({ "cmd": "list" }))?;
    if let Some(id) = list["sessions"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["alive"] == json!(true)))
        .and_then(|s| s["id"].as_u64())
    {
        return Ok(id as u32);
    }
    let made = control(json!({ "cmd": "create", "cols": cols, "rows": rows }))?;
    made["id"].as_u64().map(|i| i as u32).ok_or(anyhow!("create gave no id"))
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

/// Timestamps relative to process start, appended to the file GTPROTO_TRACE
/// names. A file, because a windows-subsystem exe has no stderr.
fn trace(t0: Instant, what: &str) {
    if let Some(path) = std::env::var_os("GTPROTO_TRACE") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{:>8.1}ms {what}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

fn main() -> Result<()> {
    let t0 = Instant::now();
    let (cols, rows) = (120u16, 32u16);
    let id = pick_session(cols, rows)?;

    let mut conn = connect()?;
    writeln!(conn, "{}", json!({ "cmd": "attach", "id": id }))?;
    let reader_conn = conn.try_clone()?;
    let conn = Arc::new(Mutex::new(conn));
    trace(t0, &format!("attached session {id}"));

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
                        trace(t0, "first output");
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

    let app = gpui::Application::new();
    app.run(move |cx| {
        let writer = DaemonWriter { conn: conn.clone(), pending: Vec::new() };
        let reader = DaemonReader { rx, buf: Vec::new(), at: 0 };
        let resize_conn = conn.clone();
        cx.spawn(async move |cx| {
            let colors = ColorPalette::builder()
                .background(0x0c, 0x0c, 0x0c)
                .foreground(0xcc, 0xcc, 0xcc)
                .cursor(0xcc, 0xcc, 0xcc)
                .build();
            let config = TerminalConfig {
                font_family: "Cascadia Mono".into(),
                font_size: px(14.0),
                cols: cols as usize,
                rows: rows as usize,
                scrollback: 10000,
                line_height_multiplier: 1.2,
                padding: Edges::all(px(6.0)),
                colors,
            };
            cx.open_window(
                WindowOptions {
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some(format!("GTerminal GPUI proto - session {id}").into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window: &mut Window, cx| {
                    let view = cx.new(|cx| {
                        TerminalView::new(writer, reader, config, cx)
                            .with_resize_callback(move |c, r| {
                                let mut s = resize_conn.lock().unwrap();
                                let _ = writeln!(s, "{}", json!({ "cmd": "resize", "cols": c, "rows": r }));
                            })
                            .with_exit_callback(|_w, cx| cx.quit())
                    });
                    view.read(cx).focus_handle().focus(window);
                    trace(t0, "window open");
                    view
                },
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .detach();
    });
    Ok(())
}
