//! A terminal view: alacritty_terminal's grid, drawn by GPUI, fed by and
//! answering to one daemon session.
//!
//! Replaces gpui-terminal's view, which drew one shaped glyph per cell,
//! ignored the scroll position (so scrollback could never be seen), had
//! selection, scrolling and mouse reporting as TODOs, and dropped the
//! terminal's replies to the shell - a ConPTY shell waits forever for the
//! answer to its cursor-position question. Kept from it: the key encoding
//! and the colour palette (src/vendor).
//!
//! Drawing: per visible row, cells are grouped into runs of one style and
//! each run is shaped once with every glyph forced to the cell width, so a
//! row is a handful of shaping calls rather than one per character and the
//! grid cannot drift. Backgrounds, selection and cursor are quads.

use crate::blocks;
use crate::find;
use crate::links;
use crate::notify;
use crate::keys;
use crate::vendor::colors::ColorPalette;
use crate::vendor::input::keystroke_to_bytes;
use alacritty_terminal::event::{Event as AlacEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor};
use gpui::{
    canvas, div, fill, outline, prelude::*, px, BorderStyle, Bounds, ClipboardItem, Context,
    ElementInputHandler, EntityInputHandler, UTF16Selection,
    EventEmitter, FocusHandle, Font, FontFeatures, FontStyle, FontWeight, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent,
    Role, SharedString, Task, TextRun, UnderlineStyle, Window, rgba,
};
use parking_lot::Mutex;
use serde_json::json;
use std::cell::Cell as StdCell;
use std::io::Write;
use std::net::TcpStream;
use std::rc::Rc;
use std::sync::Arc;

/// What the view tells whoever holds it.
pub enum TermEvent {
    Title(String),
    /// The stream ended: the shell exited, the tab was closed, or another
    /// window took the session.
    Exited,
    /// Clicked into: the pane a split tab's keys now go to.
    Focused,
    /// The right button, for the menu: what was under it.
    Menu(MenuAsk),
    /// A left press let go: what it was, for the Shift hint (hints.rs).
    Drag(crate::hints::Gesture),
    /// Something to say over the pane for a moment.
    Note(String),
}

/// What a right-click found, for the window's menu to offer.
#[derive(Clone, Debug)]
pub struct MenuAsk {
    /// Where, in window coordinates.
    pub at: Point<Pixels>,
    pub selection: Option<String>,
    /// The whole line clicked on (copyline).
    pub line: Option<String>,
    /// The command clicked on: its exit, its output, and command with output.
    pub block: Option<(Option<i32>, String, String)>,
    pub cwd: String,
    /// A program is reading the mouse.
    pub tracking: bool,
}

/// Where the terminal's own output goes: replies (cursor position, device
/// attributes, ...) back to the daemon as typed input, everything else to
/// the view.
#[derive(Clone)]
pub struct Listener {
    daemon: Link,
    ui: flume::Sender<AlacEvent>,
}

impl EventListener for Listener {
    fn send_event(&self, event: AlacEvent) {
        match event {
            AlacEvent::PtyWrite(text) => send_input(&self.daemon, &text),
            AlacEvent::Title(_) | AlacEvent::ResetTitle | AlacEvent::Bell => {
                let _ = self.ui.send(event);
            }
            _ => {}
        }
    }
}

/// The session's connection to the daemon; None for a view of something
/// recorded (a history transcript), where input, replies and resizes go
/// nowhere.
pub type Link = Arc<std::sync::Mutex<Option<TcpStream>>>;

pub fn send_input(daemon: &Link, text: &str) {
    if let Ok(mut guard) = daemon.lock() {
        if let Some(c) = guard.as_mut() {
            let _ = writeln!(c, "{}", json!({ "cmd": "write", "data": text }));
        }
    }
}

/// Cell geometry from the last paint, for turning mouse positions into
/// grid points.
#[derive(Clone, Copy)]
struct Geometry {
    origin: Point<Pixels>,
    cell_w: Pixels,
    cell_h: Pixels,
    cols: usize,
    rows: usize,
}

pub struct TermView {
    term: Arc<Mutex<Term<Listener>>>,
    parser: Processor,
    daemon: Link,
    ui_rx: flume::Receiver<AlacEvent>,
    focus: FocusHandle,
    palette: ColorPalette,
    /// Leave the default background unpainted, for art behind the window.
    cell_veil: f32,
    ctrl_v_paste: bool,
    font: Font,
    font_size: Pixels,
    line_mult: f32,
    cell: Option<(Pixels, Pixels)>,
    geometry: Rc<StdCell<Option<Geometry>>>,
    selecting: bool,
    scroll_acc: f32,
    /// Text an input method is still composing (IME), drawn at the cursor
    /// and not yet sent: the shell gets it only once it is committed.
    marked: Option<String>,
    marks: blocks::Scanner,
    blocks: blocks::Tracker,
    /// Rows trimmed off the top of the history since the start, so a row's
    /// number (`Rows`) stays the same while it scrolls.
    dropped: u64,
    ctrl_f_find: bool,
    right_click_paste: bool,
    /// The find bar, while it is open.
    find: Option<find::Find>,
    /// When the match count was last brought up to date with new output:
    /// recounting a full history on every read of a flood is waste.
    find_counted: std::time::Instant,
    /// The `clickable_links` setting.
    clickable_links: bool,
    /// The `file_links` setting, and the editor that opens them.
    file_links: bool,
    editor_command: String,
    /// The shell's folder, from its prompt's OSC 9;9, for relative paths.
    cwd: String,
    /// The end of the last read, in case an OSC 9;9 was split across two.
    cwd_tail: Vec<u8>,
    /// Whether a path is a file, as asked while hovering: the pointer
    /// crossing a row asks again on every move otherwise.
    exists: std::collections::HashMap<String, bool>,
    /// What has been typed since the last Enter, and the command that
    /// Enter sent with when: a command's run is timed from its Enter, not
    /// from the prompt, which would count the minutes spent typing it.
    typed: String,
    running: Option<(String, std::time::Instant)>,
    notify: notify::Settings,
    /// The `bell` setting is "visual": a BEL flashes the terminal.
    visual_bell: bool,
    belled_until: Option<std::time::Instant>,
    /// The window's handle, from its first paint: a finish asks Windows
    /// whether it is on screen and in front.
    hwnd: isize,
    /// The link under the pointer, underlined, and opened by a click.
    hover_link: Option<links::Link>,
    /// Of the last press: only a single click opens a link, so a double
    /// click still selects the word it is on.
    clicks: usize,
    /// Where the left button went down, until it comes up.
    press_at: Option<Point<Pixels>>,
    _reader: Task<()>,
}

impl EventEmitter<TermEvent> for TermView {}

#[derive(Clone)]
pub struct Style {
    pub font_family: SharedString,
    pub font_size: Pixels,
    pub line_height: f32,
    pub palette: ColorPalette,
    pub cursor: CursorShape,
    /// Leave cells with the default background unpainted, so whatever is
    /// behind the view (a theme's art) shows through them.
    /// The theme background's opacity under the text: 1 solid, 0 lets
    /// the art behind the window through.
    pub cell_veil: f32,
    /// The `ctrl_v_paste` setting: plain Ctrl+V pastes (outside full-screen
    /// programs). Ctrl+Shift+V always does.
    pub ctrl_v_paste: bool,
    /// The `ctrl_f_find` setting: plain Ctrl+F opens find.
    pub ctrl_f_find: bool,
    /// The `right_click` setting is "paste": the console's right button.
    pub right_click_paste: bool,
    /// The `clickable_links` setting: a click opens a link.
    pub clickable_links: bool,
    /// The `file_links` setting, and `editor_command` (empty: VS Code).
    pub file_links: bool,
    pub editor_command: String,
    /// notify_done and friends, and the `bell` setting.
    pub notify: notify::Settings,
    pub visual_bell: bool,
    pub cols: usize,
    pub rows: usize,
}

impl TermView {
    /// `output` is the session's bytes as they arrive; its end is the end
    /// of the session.
    pub fn new(
        daemon: Link,
        output: flume::Receiver<Vec<u8>>,
        style: Style,
        cx: &mut Context<Self>,
    ) -> Self {
        let (ui_tx, ui_rx) = flume::unbounded();
        let listener = Listener { daemon: daemon.clone(), ui: ui_tx };
        let config = Config {
            scrolling_history: HISTORY + SLACK,
            default_cursor_style: alacritty_terminal::vte::ansi::CursorStyle { shape: style.cursor, blinking: false },
            ..Config::default()
        };
        let term = Term::new(config, &TermSize::new(style.cols, style.rows), listener);

        let reader = cx.spawn(async move |this, cx| {
            while let Ok(first) = output.recv_async().await {
                // Everything already waiting goes in one batch, so a flood of
                // output is one parse and one repaint, not thousands.
                let mut batch = first;
                while batch.len() < 1 << 20 {
                    match output.try_recv() {
                        Ok(more) => batch.extend_from_slice(&more),
                        Err(_) => break,
                    }
                }
                if this.update(cx, |v, cx| v.feed(&batch, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |_v, cx| cx.emit(TermEvent::Exited));
        });

        Self {
            term: Arc::new(Mutex::new(term)),
            parser: Processor::new(),
            daemon,
            ui_rx,
            focus: cx.focus_handle(),
            palette: style.palette,
            cell_veil: style.cell_veil,
            ctrl_v_paste: style.ctrl_v_paste,
            ctrl_f_find: style.ctrl_f_find,
            right_click_paste: style.right_click_paste,
            find: None,
            clickable_links: style.clickable_links,
            file_links: style.file_links,
            editor_command: style.editor_command,
            cwd: String::new(),
            cwd_tail: Vec::new(),
            typed: String::new(),
            running: None,
            notify: style.notify,
            visual_bell: style.visual_bell,
            belled_until: None,
            hwnd: 0,
            exists: Default::default(),
            hover_link: None,
            clicks: 0,
            press_at: None,
            find_counted: std::time::Instant::now(),
            font: Font {
                family: style.font_family,
                features: FontFeatures::default(),
                fallbacks: None,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            font_size: style.font_size,
            line_mult: style.line_height,
            cell: None,
            geometry: Rc::new(StdCell::new(None)),
            selecting: false,
            scroll_acc: 0.0,
            marked: None,
            marks: Default::default(),
            blocks: Default::default(),
            dropped: 0,
            _reader: reader,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The shell's folder, as its prompt last reported it: where a pane
    /// split from this one starts.
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        // Always: file links resolve against it, and a split starts in it.
        {
            let mut seen = std::mem::take(&mut self.cwd_tail);
            seen.extend_from_slice(bytes);
            if let Some(dir) = crate::filelinks::parse_cwd(&String::from_utf8_lossy(&seen)) {
                if dir != self.cwd {
                    crate::trace(&format!("cwd: {dir}"));
                    self.cwd = dir;
                    self.exists.clear();
                }
            }
            self.cwd_tail = seen[seen.len().saturating_sub(512)..].to_vec();
        }
        {
            // Command marks are read in step with the parsing: the terminal
            // takes everything up to a mark, and the mark belongs to the row
            // the cursor is on then. On the alternate screen there are no
            // prompts and no history to number, so marks there are ignored.
            let term = self.term.clone();
            let mut t = term.lock();
            let base = self.dropped + t.grid().history_size() as u64;
            let alternate = t.mode().contains(TermMode::ALT_SCREEN);
            let mouse_before = t.mode().intersects(TermMode::MOUSE_MODE);
            let mut at = 0;
            for mark in self.marks.scan(bytes) {
                advance(&mut self.parser, &mut t, &bytes[at..mark.end], &mut self.dropped);
                at = mark.end;
                if !t.mode().contains(TermMode::ALT_SCREEN) {
                    let row = cursor_row(&t, self.dropped);
                    self.blocks.feed(&mark.payload, row);
                }
                if mark.payload.starts_with('D') {
                    if let Some((command, at)) = self.running.take() {
                        let exit = mark.payload.strip_prefix("D;").and_then(|c| c.split(';').next()?.parse().ok());
                        finished(&self.notify, self.hwnd, &command, at.elapsed().as_millis() as u64, exit);
                    }
                }
            }
            advance(&mut self.parser, &mut t, &bytes[at..], &mut self.dropped);
            self.blocks.forget_before(self.dropped);
            if t.mode().intersects(TermMode::MOUSE_MODE) != mouse_before {
                crate::trace(&format!("term: mouse reporting {}", if mouse_before { "off" } else { "on" }));
            }
            if let Some(f) = self.find.as_mut() {
                // Output moves the text up: the match being looked at keeps
                // its text, not its place on the screen. Gone off the top,
                // or onto another screen, and there is no place to keep.
                let moved = (self.dropped + t.grid().history_size() as u64) as i64 - base as i64;
                let same_screen = alternate == t.mode().contains(TermMode::ALT_SCREEN);
                f.current = f.current.take().filter(|_| same_screen).and_then(|m| {
                    let (mut s, mut e) = (*m.start(), *m.end());
                    s.line -= moved as i32;
                    e.line -= moved as i32;
                    (s.line >= t.topmost_line()).then_some(s..=e)
                });
                if self.find_counted.elapsed() > std::time::Duration::from_millis(250) {
                    self.find_counted = std::time::Instant::now();
                    f.recount(&t);
                }
            }
        }
        while let Ok(ev) = self.ui_rx.try_recv() {
            match ev {
                AlacEvent::Title(t) => cx.emit(TermEvent::Title(t)),
                AlacEvent::Bell if self.visual_bell => {
                    // A flash, not a sound: restarted by a bell during one.
                    let until = std::time::Instant::now() + BELL_FLASH;
                    self.belled_until = Some(until);
                    crate::trace("bell: flash");
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(BELL_FLASH).await;
                        let _ = this.update(cx, |v, cx| {
                            if v.belled_until == Some(until) {
                                v.belled_until = None;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                AlacEvent::ResetTitle => cx.emit(TermEvent::Title(String::new())),
                _ => {}
            }
        }
        cx.notify();
    }

    fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        // Only what a person typed: a key sent as an escape sequence, or a
        // bracketed paste, is not part of a command line here, as in the app.
        if !text.starts_with('\x1b') {
            for ch in text.chars() {
                match ch {
                    '\r' | '\n' => self.running = Some((std::mem::take(&mut self.typed), std::time::Instant::now())),
                    '\x7f' | '\x08' => {
                        self.typed.pop();
                    }
                    c if !c.is_control() => self.typed.push(c),
                    _ => {}
                }
            }
        }
        {
            let mut t = self.term.lock();
            t.scroll_display(Scroll::Bottom);
            t.selection = None;
        }
        send_input(&self.daemon, text);
        cx.notify();
    }

    /// Let the session go without ending it, as closing a window does: the
    /// daemon keeps the shell, and the stream ends here.
    pub fn detach(&self) {
        if let Some(c) = self.daemon.lock().ok().as_mut().and_then(|g| g.as_mut()) {
            let _ = writeln!(c, "{}", serde_json::to_string(&gterminal_core::mux::Request::Detach).unwrap_or_default());
            let _ = c.flush();
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }

    /// A full-screen program is up: keys the shell's programs want stay theirs.
    pub fn alternate(&self) -> bool {
        self.mode().contains(TermMode::ALT_SCREEN)
    }

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    // ── keys ────────────────────────────────────────────────────────────

    fn on_key(&mut self, e: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        if self.find.is_some() {
            self.find_key(e, cx);
            return;
        }
        let has_selection = self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        let press = keys::Press { key: k.key.as_str(), ctrl: m.control, shift: m.shift, alt: m.alt, held: e.is_held };
        let ctx = keys::Context {
            alternate: self.mode().contains(TermMode::ALT_SCREEN),
            ctrl_v_paste: self.ctrl_v_paste,
            ctrl_f_find: self.ctrl_f_find,
            selection: has_selection,
        };
        let action = keys::route(press, ctx);
        match action {
            keys::Action::Copy => {
                self.copy(cx);
            }
            keys::Action::Paste => self.paste(cx),
            keys::Action::Find => self.open_find(cx),
            keys::Action::ScrollUp | keys::Action::ScrollDown => {
                let dir = if action == keys::Action::ScrollUp { Scroll::PageUp } else { Scroll::PageDown };
                self.term.lock().scroll_display(dir);
                cx.notify();
            }
            keys::Action::PromptUp | keys::Action::PromptDown | keys::Action::FailureBack => {
                // Said rather than swallowed: a key that does nothing looks
                // like a key that is not bound.
                if !self.jump(action) && action == keys::Action::FailureBack {
                    cx.emit(TermEvent::Note(crate::hints::NO_FAILURES_NOTE.into()));
                }
                cx.notify();
            }
            keys::Action::Swallow => {}
            keys::Action::Pass => {}
        }
        if action != keys::Action::Pass {
            cx.stop_propagation();
            return;
        }
        // Plain characters come in as text (EntityInputHandler below), the
        // way Windows delivers them after translation - which is what makes
        // dead keys, AltGr, the emoji panel and IMEs work. Sending them from
        // here as well would type everything twice. Ctrl and Alt combinations,
        // and keys with no character (Enter, arrows, F-keys), stay here.
        let altgr = m.control && m.alt;
        let plain_char = k.key_char.as_deref().is_some_and(|c| !c.is_empty() && !c.chars().any(char::is_control));
        if plain_char && (altgr || (!m.control && !m.alt && !m.platform)) {
            return;
        }
        if let Some(bytes) = keystroke_to_bytes(k, self.mode()) {
            self.type_text(&String::from_utf8_lossy(&bytes), cx);
            cx.stop_propagation();
        }
    }

    // ── find ────────────────────────────────────────────────────────────

    /// Open the bar, starting from a one-line selection when there is one:
    /// that is almost always what was meant.
    fn open_find(&mut self, cx: &mut Context<Self>) {
        let selected = {
            let mut t = self.term.lock();
            let s = t.selection_to_string().filter(|s| !s.is_empty() && !s.contains('\n'));
            t.selection = None;
            s
        };
        let mut f = self.find.take().unwrap_or_default();
        if let Some(s) = selected {
            f.query = s;
        }
        self.find = Some(f);
        crate::trace("find: open");
        self.search(find::From::Newest, cx);
    }

    fn close_find(&mut self, cx: &mut Context<Self>) {
        // The query is kept for next time, as the app's bar keeps its text;
        // the place is not.
        self.find = None;
        self.term.lock().scroll_display(Scroll::Bottom);
        crate::trace("find: closed");
        cx.notify();
    }

    /// Search again and bring the match into view.
    fn search(&mut self, from: find::From, cx: &mut Context<Self>) {
        let Some(f) = self.find.as_mut() else { return };
        let mut t = self.term.lock();
        f.run(&t, from);
        self.find_counted = std::time::Instant::now();
        if let Some(m) = f.current.clone() {
            t.scroll_to_point(*m.start());
        }
        crate::trace(&format!("find: {:?} {:?} -> {}", from, f.query, f.status()));
        drop(t);
        cx.notify();
    }

    /// The keyboard while the bar is open. Enter goes up the history to the
    /// next older match and Shift+Enter down to a newer one - a terminal is
    /// searched from the bottom - and both wrap. Esc closes. Alt+C, Alt+R
    /// and Alt+W turn match case, regex and whole word on and off, as in
    /// VS Code. Typed characters arrive as text (`replace_text_in_range`).
    fn find_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        let only_alt = m.alt && !m.control && !m.shift;
        match k.key.as_str() {
            "escape" => self.close_find(cx),
            "enter" => self.search(if m.shift { find::From::Next } else { find::From::Prev }, cx),
            "backspace" => {
                if let Some(f) = self.find.as_mut() {
                    if m.control {
                        f.query.clear();
                    } else {
                        f.query.pop();
                    }
                }
                self.search(find::From::Newest, cx);
            }
            "c" | "r" | "w" if only_alt => {
                if let Some(f) = self.find.as_mut() {
                    match k.key.as_str() {
                        "c" => f.case = !f.case,
                        "r" => f.regex = !f.regex,
                        _ => f.word = !f.word,
                    }
                }
                self.search(find::From::Newest, cx);
            }
            // Pasting into the query: its first line.
            "v" if m.control && !m.alt => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let line = text.lines().next().unwrap_or_default().to_string();
                    if let Some(f) = self.find.as_mut() {
                        f.query.push_str(&line);
                    }
                    self.search(find::From::Newest, cx);
                }
            }
            _ => {
                // Plain characters come as text, so they are not stopped
                // here; nothing else reaches the shell while the bar is up.
                let plain_char = k.key_char.as_deref().is_some_and(|c| !c.is_empty() && !c.chars().any(char::is_control));
                let altgr = m.control && m.alt;
                if plain_char && (altgr || (!m.control && !m.alt && !m.platform)) {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }

    /// Scroll so a prompt is at the top of the view: the one above or below
    /// the top of what is on screen, or the newest failed command above it
    /// (wrapping to the newest one of all). Measured from the view, not the
    /// cursor, so it walks the scrollback being looked at.
    fn jump(&mut self, action: keys::Action) -> bool {
        let mut t = self.term.lock();
        let (history, offset) = (t.grid().history_size() as u64, t.grid().display_offset() as u64);
        let bottom = self.dropped + history; // the row at the top when not scrolled back
        let top = bottom - offset;
        let target = match action {
            keys::Action::PromptUp => self.blocks.prev_prompt(top),
            keys::Action::PromptDown => self.blocks.next_prompt(top),
            _ => self.blocks.prev_failure(top).or_else(|| self.blocks.last_failure()).map(|b| b.prompt),
        };
        let Some(row) = target.filter(|&r| r >= self.dropped) else {
            crate::trace("jump: nothing there");
            return false;
        };
        let want = bottom.saturating_sub(row).min(history);
        t.scroll_display(Scroll::Delta(want as i32 - offset as i32));
        crate::trace(&format!("jump: row {row}, offset {want}"));
        true
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let text = {
            let mut t = self.term.lock();
            let s = t.selection_to_string();
            t.selection = None;
            s
        };
        let text = text.filter(|s| !s.is_empty());
        if let Some(text) = &text {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        }
        cx.notify();
        text
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        // Only one program can have the clipboard open at a time, and anything
        // watching it (a clipboard manager; the app's own clipboard history)
        // opens it for a moment after every change. A paste that loses that
        // race reads "no text", and the paste silently did nothing - one in
        // three checks here. So retry for a moment, as Windows apps do; the
        // first try is the only one when nothing else holds it.
        let mut text = None;
        for attempt in 0..10 {
            text = cx.read_from_clipboard().and_then(|c| c.text());
            if text.is_some() {
                if attempt > 0 {
                    crate::trace(&format!("paste: clipboard read on attempt {}", attempt + 1));
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let Some(text) = text else {
            crate::trace("paste: the clipboard had no text");
            return;
        };
        crate::trace(&format!("paste: {} chars", text.chars().count()));
        // A paste is not typing: line ends become CR, and a shell that asked
        // for bracketed paste gets it, so a multi-line paste is not run line
        // by line as it lands.
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.mode().contains(TermMode::BRACKETED_PASTE) {
            let clean = text.replace('\x1b', "");
            self.type_text(&format!("\x1b[200~{clean}\x1b[201~"), cx);
        } else {
            self.type_text(&text, cx);
        }
    }

    // ── mouse ───────────────────────────────────────────────────────────

    /// The grid point under a window position, and which half of the cell.
    fn point_at(&self, pos: Point<Pixels>) -> Option<(GridPoint, Side, usize, usize)> {
        let g = self.geometry.get()?;
        let x = ((pos.x - g.origin.x) / g.cell_w).max(0.0);
        let y = ((pos.y - g.origin.y) / g.cell_h).max(0.0);
        let col = (x as usize).min(g.cols.saturating_sub(1));
        let row = (y as usize).min(g.rows.saturating_sub(1));
        let side = if x.fract() > 0.5 { Side::Right } else { Side::Left };
        let offset = self.term.lock().grid().display_offset() as i32;
        Some((GridPoint::new(Line(row as i32 - offset), Column(col)), side, col, row))
    }

    /// Whether a click goes to the program (mouse reporting on, and Shift
    /// not held to override it - the same escape hatch every terminal has).
    fn reporting(&self, shift: bool) -> bool {
        !shift && self.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// One mouse report: SGR if the program asked for it, the old X10 form
    /// otherwise.
    fn report(&mut self, button: u8, col: usize, row: usize, pressed: bool, cx: &mut Context<Self>) {
        let seq = if self.mode().contains(TermMode::SGR_MOUSE) {
            format!("\x1b[<{};{};{}{}", button, col + 1, row + 1, if pressed { 'M' } else { 'm' })
        } else {
            let b = if pressed { button } else { 3 };
            if col > 222 || row > 222 {
                return;
            }
            let mut s = String::from("\x1b[M");
            s.push((32 + b) as char);
            s.push((33 + col as u8) as char);
            s.push((33 + row as u8) as char);
            s
        };
        send_input(&self.daemon, &seq);
        cx.notify();
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.focus, cx);
        cx.emit(TermEvent::Focused);
        self.press_at = Some(e.position);
        let Some((point, side, col, row)) = self.point_at(e.position) else { return };
        if self.reporting(e.modifiers.shift) {
            self.report(0, col, row, true, cx);
            return;
        }
        self.clicks = e.click_count;
        let ty = match e.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.term.lock().selection = Some(Selection::new(ty, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button.is_none() {
            let link = self.link_under(e.position, e.modifiers.shift);
            // For checks: what each move found, at the physical pixel it
            // was posted to. The dump cannot say: Windows follows every
            // posted move with one at the real cursor, which takes the
            // hover straight back if that is over the window.
            if std::env::var_os("GTPROTO_TRACE_MOVES").is_some() {
                let s = w.scale_factor();
                let (x, y) = ((f32::from(e.position.x) * s).round(), (f32::from(e.position.y) * s).round());
                crate::trace(&format!("move {x},{y} link {}", link.as_ref().map_or("none", |l| l.url.as_str())));
            }
            if link != self.hover_link {
                self.hover_link = link;
                cx.notify();
            }
        }
        if e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some((point, side, col, row)) = self.point_at(e.position) else { return };
        if self.reporting(e.modifiers.shift) {
            if self.mode().intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                self.report(32, col, row, true, cx);
            }
            return;
        }
        if self.selecting {
            if let Some(sel) = self.term.lock().selection.as_mut() {
                sel.update(point, side);
            }
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, e: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        // What the press was, for the Shift hint: a drag is 12 px of travel
        // (the app's measure), and whether it selected anything.
        if let Some(from) = self.press_at.take() {
            let moved = f32::from((e.position.x - from.x).abs()) + f32::from((e.position.y - from.y).abs());
            let selected = self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
            let tracking = self.mode().intersects(TermMode::MOUSE_MODE);
            cx.emit(TermEvent::Drag(crate::hints::Gesture { tracking, dragged: moved >= 12.0, shift: e.modifiers.shift, selected }));
        }
        if self.reporting(e.modifiers.shift) {
            if let Some((_, _, col, row)) = self.point_at(e.position) {
                self.report(0, col, row, false, cx);
            }
            return;
        }
        self.selecting = false;
        // A click - one press, no drag - on a link opens it. The press
        // started an empty selection, which goes.
        let dragged = self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        if self.clicks == 1 && !dragged {
            if let Some(link) = self.link_under(e.position, e.modifiers.shift) {
                self.term.lock().selection = None;
                match link.file {
                    Some((line, col)) => open_file(&self.editor_command, &link.url, line, col),
                    None => open_link(&link.url, cx),
                }
                cx.notify();
            }
        }
    }

    /// The link at a point of the view, when links are on and the mouse is
    /// not the program's.
    fn link_under(&mut self, pos: Point<Pixels>, shift: bool) -> Option<links::Link> {
        if self.reporting(shift) {
            return None;
        }
        let (point, ..) = self.point_at(pos)?;
        let term = self.term.lock();
        if self.clickable_links {
            if let Some(l) = links::link_at(&term, point) {
                return Some(l);
            }
        }
        if !self.file_links {
            return None;
        }
        if self.exists.len() > 256 {
            self.exists.clear();
        }
        let exists = &mut self.exists;
        links::file_link_at(&term, point, &self.cwd, |p| *exists.entry(p.to_string()).or_insert_with(|| std::path::Path::new(p).is_file()))
    }

    /// Right click: copy if something is selected, paste otherwise - the
    /// Windows console's habit, and what hands reach for.
    /// The app's right button: a menu, unless right_click is "paste" - the
    /// console's own, copy a selection or else paste - with Shift for the
    /// menu either way.
    fn on_right_down(&mut self, e: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let has_selection = self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        if self.right_click_paste && !e.modifiers.shift {
            if has_selection {
                // Its highlight goes as it copies: say what was taken.
                if let Some(text) = self.copy(cx) {
                    cx.emit(TermEvent::Note(crate::hints::copied_note(&text)));
                }
            } else {
                self.paste(cx);
            }
            return;
        }
        let Some((point, ..)) = self.point_at(e.position) else { return };
        let (selection, line, row) = {
            let t = self.term.lock();
            let sel = t.selection_to_string().filter(|s| !s.is_empty());
            let line = Some(links::line_text(&*t, point.line)).filter(|l| !l.is_empty());
            let row = (self.dropped + t.grid().history_size() as u64) as i64 + point.line.0 as i64;
            (sel, line, row.max(0) as u64)
        };
        let block = self.block_texts(row);
        let tracking = self.mode().intersects(TermMode::MOUSE_MODE);
        cx.emit(TermEvent::Menu(MenuAsk { at: e.position, selection, line, block, cwd: self.cwd.clone(), tracking }));
    }

    /// The command whose rows include `row`: its exit, output alone, and
    /// command with output, as the app's blockText.
    fn block_texts(&self, row: u64) -> Option<(Option<i32>, String, String)> {
        let all = self.blocks.all();
        let i = all.iter().rposition(|b| b.prompt <= row)?;
        let b = &all[i];
        let t = self.term.lock();
        let base = self.dropped + t.grid().history_size() as u64;
        let cursor = cursor_row(&t, self.dropped);
        let last = all.get(i + 1).map(|n| n.prompt.saturating_sub(1)).unwrap_or(cursor);
        let wraps = |r: u64| {
            r >= self.dropped && {
                let l = Line(r as i32 - base as i32);
                t.grid()[GridPoint::new(l, t.last_column())].flags.contains(Flags::WRAPLINE)
            }
        };
        // Rows as lines: a wrapped row runs on into the next, unbroken and
        // untrimmed (it is full to the edge); a line's last row loses its
        // padding and ends the line.
        let text = |from: u64| {
            let mut out = String::new();
            for r in (from..=last).filter(|r| *r >= self.dropped) {
                let l = Line(r as i32 - base as i32);
                let row: String = (0..t.columns())
                    .filter(|c| !t.grid()[GridPoint::new(l, Column(*c))].flags.contains(Flags::WIDE_CHAR_SPACER))
                    .map(|c| t.grid()[GridPoint::new(l, Column(c))].c)
                    .collect();
                if wraps(r) {
                    out.push_str(&row);
                } else {
                    out.push_str(row.trim_end());
                    out.push('\n');
                }
            }
            out.trim_end().to_string()
        };
        // Output starts after the command's whole line: a long command
        // wraps, and its second row is not output.
        let mut command_end = b.input.unwrap_or(b.prompt);
        while command_end < last && wraps(command_end) {
            command_end += 1;
        }
        let output_from = command_end + 1;
        if output_from > last + 1 {
            return None;
        }
        Some((b.exit, text(output_from), text(b.prompt)))
    }

    /// Every row the pane holds, scrollback first, one line each - what the
    /// history search looks through for a tab that is open.
    pub fn all_text(&self) -> String {
        let t = self.term.lock();
        let g = t.grid();
        let mut out = Vec::new();
        let mut line = t.topmost_line();
        while line <= t.bottommost_line() {
            let row = &g[line];
            let mut s = String::new();
            for c in 0..t.columns() {
                let cell = &row[Column(c)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                s.push(cell.c);
            }
            out.push(s.trim_end().to_string());
            line += 1;
        }
        out.join("\n")
    }

    /// Bring the `n`th row of all_text into view, at the top.
    pub fn scroll_to_row(&mut self, n: usize, cx: &mut Context<Self>) {
        let mut t = self.term.lock();
        let line = t.topmost_line() + n as i32;
        let target = line.min(t.bottommost_line());
        t.scroll_to_point(alacritty_terminal::index::Point::new(target, Column(0)));
        drop(t);
        crate::trace(&format!("term: scrolled to row {n}"));
        cx.notify();
    }

    /// Open find on `needle` and land on its first place, as a transcript
    /// opened from a search hit does in the app.
    pub fn find_first(&mut self, needle: &str, cx: &mut Context<Self>) {
        let mut f = self.find.take().unwrap_or_default();
        f.query = needle.to_string();
        self.find = Some(f);
        self.search(find::From::Oldest, cx);
    }

    /// A changed setting or theme, applied to a pane that is already open:
    /// colours, font, cursor and the behaviour switches. The cell size is
    /// measured again at the next paint, and the pane resized to fit.
    pub fn restyle(&mut self, style: Style, cx: &mut Context<Self>) {
        let font_changed = self.font.family != style.font_family || self.font_size != style.font_size || self.line_mult != style.line_height;
        self.palette = style.palette;
        self.cell_veil = style.cell_veil;
        self.ctrl_v_paste = style.ctrl_v_paste;
        self.ctrl_f_find = style.ctrl_f_find;
        self.right_click_paste = style.right_click_paste;
        self.clickable_links = style.clickable_links;
        self.file_links = style.file_links;
        self.editor_command = style.editor_command;
        self.notify = style.notify;
        self.visual_bell = style.visual_bell;
        self.font.family = style.font_family;
        self.font_size = style.font_size;
        self.line_mult = style.line_height;
        if font_changed {
            self.cell = None;
        }
        self.term.lock().set_options(Config {
            scrolling_history: HISTORY + SLACK,
            default_cursor_style: alacritty_terminal::vte::ansi::CursorStyle { shape: style.cursor, blinking: false },
            ..Config::default()
        });
        crate::trace(&format!("term: restyled, font {} {}px x{}", self.font.family, f32::from(self.font_size), self.line_mult));
        cx.notify();
    }

    /// The theme background's opacity under the text, when what is behind
    /// the window changes (a cover arriving under Now Playing).
    pub fn set_cell_veil(&mut self, veil: f32, cx: &mut Context<Self>) {
        if self.cell_veil != veil {
            self.cell_veil = veil;
            cx.notify();
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut t = self.term.lock();
        let top = t.topmost_line();
        let bottom = t.bottommost_line();
        let last = t.last_column();
        let mut s = Selection::new(SelectionType::Simple, GridPoint::new(top, Column(0)), Side::Left);
        s.update(GridPoint::new(bottom, last), Side::Right);
        t.selection = Some(s);
        drop(t);
        cx.notify();
    }

    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        self.paste(cx);
    }

    fn on_scroll(&mut self, e: &ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.geometry.get() else { return };
        self.scroll_acc += e.delta.pixel_delta(g.cell_h).y / g.cell_h;
        let lines = self.scroll_acc.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_acc -= lines as f32;
        let mode = self.mode();
        if self.reporting(e.modifiers.shift) {
            if let Some((_, _, col, row)) = self.point_at(e.position) {
                let button = if lines > 0 { 64 } else { 65 };
                for _ in 0..lines.unsigned_abs() {
                    self.report(button, col, row, true, cx);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // A full-screen program without mouse reporting (less, man)
            // scrolls on arrow keys.
            let arrow = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            send_input(&self.daemon, &arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    // ── drawing ─────────────────────────────────────────────────────────

    fn measure(&mut self, window: &mut Window) -> (Pixels, Pixels) {
        if let Some(c) = self.cell {
            return c;
        }
        let run = TextRun {
            len: 1,
            font: self.font.clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let m = window.text_system().shape_line("M".into(), self.font_size, &[run], None);
        let c = (m.width.max(px(1.0)), ((m.ascent + m.descent) * self.line_mult).max(px(1.0)));
        self.cell = Some(c);
        c
    }
}

const PAD: f32 = 6.0;

/// Where the cursor cell is on screen, for an IME's candidate window.
fn cursor_cell(term: &Term<Listener>, origin: Point<Pixels>, cell_w: Pixels, cell_h: Pixels) -> Bounds<Pixels> {
    let c = term.grid().cursor.point;
    let row = c.line.0 + term.grid().display_offset() as i32;
    Bounds::new(origin + Point::new(cell_w * c.column.0 as f32, cell_h * row.max(0) as f32), gpui::size(cell_w, cell_h))
}

/// An IME's text still being composed, drawn over the cursor and underlined,
/// on an opaque patch so the cells under it do not show through.
fn paint_marked(
    text: &str,
    term: &Term<Listener>,
    bounds: Bounds<Pixels>,
    palette: &ColorPalette,
    font: &Font,
    font_size: Pixels,
    cell_w: Pixels,
    cell_h: Pixels,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let origin = bounds.origin + Point::new(px(PAD), px(PAD));
    let at = cursor_cell(term, origin, cell_w, cell_h).origin;
    let fg = palette.foreground();
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: fg,
        background_color: None,
        underline: Some(UnderlineStyle { thickness: px(1.0), color: Some(fg), wavy: false }),
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(text.to_string().into(), font_size, &[run], None);
    window.paint_quad(fill(Bounds::new(at, gpui::size(shaped.width.max(cell_w), cell_h)), palette.background()));
    let _ = shaped.paint(at, cell_h, gpui::TextAlign::Left, None, window, cx);
}

/// Text from the system's text input: typed characters after translation,
/// dead keys, AltGr, the emoji panel, and IME composition. A terminal has
/// no editable text of its own to report, so the ranges are all about the
/// one thing in progress - what an IME is composing.
impl EntityInputHandler for TermView {
    fn text_for_range(&mut self, _r: std::ops::Range<usize>, _adj: &mut Option<std::ops::Range<usize>>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _ignore: bool, _w: &mut Window, _cx: &mut Context<Self>) -> Option<UTF16Selection> {
        let at = self.marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection { range: at..at, reversed: false })
    }

    fn marked_text_range(&self, _w: &mut Window, _cx: &mut Context<Self>) -> Option<std::ops::Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    /// Committed text: to the shell, as typing.
    fn replace_text_in_range(&mut self, _r: Option<std::ops::Range<usize>>, text: &str, _w: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("GTPROTO_TRACE_KEYS").is_some() {
            crate::trace(&format!("text {text:?}"));
        }
        self.marked = None;
        if let Some(f) = self.find.as_mut() {
            f.query.extend(text.chars().filter(|c| !c.is_control()));
            self.search(find::From::Newest, cx);
            return;
        }
        if !text.is_empty() {
            self.type_text(text, cx);
        }
        cx.notify();
    }

    /// Still composing: shown, not sent.
    fn replace_and_mark_text_in_range(&mut self, _r: Option<std::ops::Range<usize>>, text: &str, _sel: Option<std::ops::Range<usize>>, _w: &mut Window, cx: &mut Context<Self>) {
        self.marked = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(&mut self, _r: std::ops::Range<usize>, element_bounds: Bounds<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let g = self.geometry.get()?;
        let _ = element_bounds;
        Some(cursor_cell(&self.term.lock(), g.origin, g.cell_w, g.cell_h))
    }

    fn character_index_for_point(&mut self, _p: Point<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        None
    }
}

/// The text a screen reader gets: the rows on screen (scrolled back or not),
/// trailing blanks trimmed and trailing empty rows dropped. A wide
/// character's spacer cell is skipped, so CJK and emoji read as themselves.
pub fn screen_text<L: EventListener>(term: &Term<L>) -> String {
    let g = term.grid();
    let offset = g.display_offset() as i32;
    let mut lines: Vec<String> = (0..term.screen_lines() as i32)
        .map(|i| {
            let row = &g[Line(i - offset)];
            let mut s = String::new();
            for c in 0..term.columns() {
                let cell = &row[Column(c)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                s.push(cell.c);
                if let Some(z) = cell.zerowidth() {
                    s.extend(z);
                }
            }
            s.trim_end().to_string()
        })
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// For tests: with GTPROTO_DUMP naming a file, the focused terminal writes
/// what it just drew there on every paint - the text of each visible row,
/// the scroll position, the selection, and the cell geometry in physical
/// pixels so a test can aim the mouse at a cell. What the person sees,
/// rather than what the daemon holds: scrollback and selection only exist
/// here.
fn dump_screen(
    runs: &[Vec<Run>],
    term: &Term<Listener>,
    origin: Point<Pixels>,
    cell_w: Pixels,
    cell_h: Pixels,
    scale: f32,
    find: Option<serde_json::Value>,
    link: Option<&str>,
    belled: bool,
) {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var_os("GTPROTO_DUMP").map(Into::into)) else { return };
    let lines: Vec<String> = runs
        .iter()
        .map(|row| {
            // Padded by cells, not characters: a wide character (CJK, emoji)
            // is one character in two cells, and counting characters put a
            // space after each one.
            let mut s = String::new();
            let mut cells = 0;
            for r in row {
                while cells < r.col {
                    s.push(' ');
                    cells += 1;
                }
                s.push_str(&r.text);
                cells += r.cells;
            }
            s.trim_end().to_string()
        })
        .collect();
    let v = json!({
        "lines": lines,
        "display_offset": term.grid().display_offset(),
        "cols": term.columns(),
        "rows": term.screen_lines(),
        "selection": term.selection_to_string(),
        "alternate": term.mode().contains(TermMode::ALT_SCREEN),
        "origin_x": f32::from(origin.x) * scale,
        "origin_y": f32::from(origin.y) * scale,
        "cell_w": f32::from(cell_w) * scale,
        "cell_h": f32::from(cell_h) * scale,
        "find": find,
        "link": link,
        "belled": belled,
    });
    // Whole-file replace, so a reader never sees half of one.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// One style's worth of adjacent cells in a row.
struct Run {
    col: usize,
    text: String,
    cells: usize,
    fg: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell_w, cell_h) = self.measure(window);
        let term = self.term.clone();
        let daemon = self.daemon.clone();
        let palette = self.palette.clone();
        let cell_veil = self.cell_veil;
        let font = self.font.clone();
        let font_size = self.font_size;
        let geometry = self.geometry.clone();
        let focused = self.focus.is_focused(window);
        let entity = cx.entity();
        let focus = self.focus.clone();
        let marked = self.marked.clone();
        if self.hwnd == 0 {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(RawWindowHandle::Win32(h)) = window.window_handle().map(|h| h.as_raw()) {
                self.hwnd = h.hwnd.get();
            }
        }
        let belled = self.belled_until.is_some();
        let finding = self.find.clone();
        let link = self.hover_link.clone();
        let pointer = link.is_some();
        let bar = self.find.as_ref().map(|f| find_bar(f, &self.palette, &self.font));
        // Only built while a screen reader (or other assistive technology)
        // is connected: walking the grid every frame for nobody is waste.
        let spoken = window.is_a11y_active().then(|| screen_text(&self.term.lock()));

        div()
            .id("terminal")
            .role(Role::Terminal)
            .aria_label("Terminal")
            .when_some(spoken, |d, text| d.aria_value(text))
            .when(pointer, |d| d.cursor_pointer())
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                canvas(
                    // Size the grid to the space it was given, and tell the
                    // daemon, which resizes the pty.
                    move |bounds, _w, _cx| {
                        let cols = (((bounds.size.width - px(2.0 * PAD)) / cell_w) as usize).max(2);
                        let rows = (((bounds.size.height - px(2.0 * PAD)) / cell_h) as usize).max(1);
                        let mut t = term.lock();
                        if t.columns() != cols || t.screen_lines() != rows {
                            t.resize(TermSize::new(cols, rows));
                            if let Some(c) = daemon.lock().ok().as_mut().and_then(|g| g.as_mut()) {
                                let _ = writeln!(c, "{}", json!({ "cmd": "resize", "cols": cols, "rows": rows }));
                            }
                        }
                        drop(t);
                        geometry.set(Some(Geometry {
                            origin: bounds.origin + Point::new(px(PAD), px(PAD)),
                            cell_w,
                            cell_h,
                            cols,
                            rows,
                        }));
                        term
                    },
                    move |bounds, term, window, cx| {
                        // Text input (typed characters, IME, emoji panel) goes to
                        // this view while it has focus.
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                        paint_grid(bounds, &term.lock(), &palette, cell_veil, &font, font_size, cell_w, cell_h, focused, finding.as_ref(), link.as_ref(), belled, window, cx);
                        if let Some(m) = marked.as_deref() {
                            paint_marked(m, &term.lock(), bounds, &palette, &font, font_size, cell_w, cell_h, window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .when_some(bar, |d, bar| d.child(bar))
    }
}

/// Open a link the person clicked: in the browser, as the app does, and
/// only if it is a web or mail link (links.rs says why). With
/// GTPROTO_NO_OPEN set it is only logged, so checks open nothing.
fn open_link(url: &str, cx: &mut Context<TermView>) {
    if !links::openable(url) {
        crate::trace(&format!("link: not opened, not a web link: {url}"));
        return;
    }
    if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
        crate::trace(&format!("link: open {url} (not, GTPROTO_NO_OPEN)"));
        return;
    }
    crate::trace(&format!("link: open {url}"));
    cx.open_url(url);
}

/// How long the visual bell flashes: the app's 400 ms.
const BELL_FLASH: std::time::Duration = std::time::Duration::from_millis(400);

/// A command came back: say so if it is worth it (notify.rs), asking
/// Windows whether the window is on screen and the one in front.
fn finished(settings: &notify::Settings, hwnd: isize, command: &str, ran_ms: u64, exit: Option<i32>) {
    if !settings.enabled {
        return;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> isize;
        fn IsWindowVisible(h: isize) -> i32;
    }
    let (visible, focused) = if hwnd == 0 { (true, true) } else { unsafe { (IsWindowVisible(hwnd) != 0, GetForegroundWindow() == hwnd) } };
    let f = notify::Finished { ran_ms, exit, visible, focused };
    if notify::should_notify(settings, &f) {
        notify::send(&notify::title(&f), &notify::body(command, ran_ms));
    } else {
        // Why not, in the log: a toast that does not come is otherwise
        // indistinguishable from one never considered.
        crate::trace(&format!("notify: skip, ran {ran_ms}ms, visible {visible}, focused {focused}"));
    }
}

/// Open a file at a line in the editor: the program run directly, with no
/// shell between, so a path with spaces needs no quoting. With
/// GTPROTO_NO_OPEN it is only logged.
fn open_file(template: &str, file: &str, line: u32, col: Option<u32>) {
    let Some((program, args)) = crate::filelinks::editor_argv(template, file, line, col) else { return };
    if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
        crate::trace(&format!("file: open {program} {args:?} (not, GTPROTO_NO_OPEN)"));
        return;
    }
    if !std::path::Path::new(file).is_file() {
        crate::trace(&format!("file: {file} is not a file"));
        return;
    }
    use std::os::windows::process::CommandExt;
    match std::process::Command::new(&program).args(&args).creation_flags(0x0800_0000).spawn() {
        Ok(_) => crate::trace(&format!("file: opened {file}:{line}")),
        Err(e) => crate::trace(&format!("file: could not run {program}: {e}")),
    }
}

/// The find bar, over the top right of the terminal: the query with a
/// caret, how many matches, and the three options, lit when on.
fn find_bar(f: &find::Find, palette: &ColorPalette, font: &Font) -> impl IntoElement {
    let fg = palette.resolve(Color::Named(NamedColor::Foreground), &Default::default());
    let bg = palette.resolve(Color::Named(NamedColor::Background), &Default::default());
    let option = |label: &'static str, on: bool, key: &'static str| {
        div()
            .px_1()
            .rounded_sm()
            .text_color(if on { bg } else { Hsla { a: 0.55, ..fg } })
            .when(on, |d| d.bg(Hsla { a: 0.85, ..fg }))
            .child(label)
            .id(key)
    };
    div()
        .absolute()
        .top(px(6.0))
        .right(px(14.0))
        .flex()
        .gap_2()
        .items_center()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(Hsla { a: 0.96, ..bg })
        .border_1()
        .border_color(Hsla { a: 0.35, ..fg })
        .text_color(fg)
        .font_family(font.family.clone())
        .text_size(px(13.0))
        .child(div().min_w(px(140.0)).child(format!("{}\u{258f}", f.query)))
        .child(div().text_color(Hsla { a: 0.6, ..fg }).child(f.status()))
        .child(option("Aa", f.case, "find-case"))
        .child(option(".*", f.regex, "find-regex"))
        .child(option("ab", f.word, "find-word"))
}

#[allow(clippy::too_many_arguments)]
fn paint_grid(
    bounds: Bounds<Pixels>,
    term: &Term<Listener>,
    palette: &ColorPalette,
    cell_veil: f32,
    font: &Font,
    font_size: Pixels,
    cell_w: Pixels,
    cell_h: Pixels,
    focused: bool,
    finding: Option<&find::Find>,
    link: Option<&links::Link>,
    belled: bool,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    // Before the content is borrowed: the search reads the grid itself.
    let found = finding.and_then(|f| f.regex().map(|mut re| (find::visible_matches(term, &mut re), f.current.clone())));
    let content = term.renderable_content();
    let colors = content.colors;
    let default_bg = palette.resolve(Color::Named(NamedColor::Background), colors);
    let default_fg = palette.resolve(Color::Named(NamedColor::Foreground), colors);
    let cursor_color = palette.resolve(Color::Named(NamedColor::Cursor), colors);
    let sel_bg = Hsla { a: 0.35, ..default_fg };
    if cell_veil > 0.0 {
        window.paint_quad(fill(bounds, Hsla { a: default_bg.a * cell_veil, ..default_bg }));
    }

    let origin = bounds.origin + Point::new(px(PAD), px(PAD));
    let offset = content.display_offset as i32;
    let rows = term.screen_lines();
    let cursor = content.cursor;
    let cursor_row = cursor.point.line.0 + offset;
    let show_cursor = cursor.shape != CursorShape::Hidden && cursor_row >= 0 && (cursor_row as usize) < rows;
    let selection = content.selection;

    let mut runs: Vec<Vec<Run>> = (0..rows).map(|_| Vec::new()).collect();
    let mut bgs: Vec<(usize, usize, usize, Hsla)> = Vec::new(); // row, col, width, colour

    for indexed in content.display_iter {
        let row = indexed.point.line.0 + offset;
        if row < 0 || row as usize >= rows {
            continue;
        }
        let row = row as usize;
        let col = indexed.point.column.0;
        let cell = &indexed.cell;
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
        let mut fg = palette.resolve(cell.fg, colors);
        let mut bg = palette.resolve(cell.bg, colors);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        // Readable against what is actually behind it, as the app's xterm
        // makes it (minimumContrastRatio 4.5). The cursor cell is left as it
        // is: it is the inverse of the theme by design.
        let is_cursor_cell = show_cursor && focused && cursor.shape == CursorShape::Block && indexed.point == cursor.point;
        if !is_cursor_cell {
            fg = crate::contrast::for_paint(fg, bg);
        }
        if cell.flags.contains(Flags::DIM) {
            fg.a *= 0.66;
        }
        let selected = selection.is_some_and(|s| s.contains(indexed.point));
        let is_cursor = show_cursor && focused && cursor.shape == CursorShape::Block && indexed.point == cursor.point;
        if is_cursor {
            bg = cursor_color;
            fg = default_bg;
        }
        if bg != default_bg {
            match bgs.last_mut() {
                Some(last) if last.0 == row && last.1 + last.2 == col && last.3 == bg => last.2 += width,
                _ => bgs.push((row, col, width, bg)),
            }
        }
        if selected {
            bgs.push((row, col, width, sel_bg));
        }
        let hidden = cell.flags.contains(Flags::HIDDEN);
        let ch = if hidden || cell.c == '\0' { ' ' } else { cell.c };
        let bold = cell.flags.contains(Flags::BOLD);
        let italic = cell.flags.contains(Flags::ITALIC);
        let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
        let strike = cell.flags.contains(Flags::STRIKEOUT);
        let line = &mut runs[row];
        // A wide glyph gets a run of its own: forced widths are per glyph,
        // and it needs two cells.
        let joins = width == 1
            && line.last().is_some_and(|r| {
                r.col + r.cells == col && r.fg == fg && r.bold == bold && r.italic == italic
                    && r.underline == underline && r.strike == strike && r.cells == r.text.chars().count()
            });
        if joins {
            let r = line.last_mut().unwrap();
            r.text.push(ch);
            r.cells += 1;
        } else {
            line.push(Run { col, text: ch.to_string(), cells: width, fg, bold, italic, underline, strike });
        }
        if let Some(zw) = cell.zerowidth() {
            // Combining marks ride on their base character; they make the run
            // longer than its cell count, so nothing joins after them.
            let r = line.last_mut().unwrap();
            r.text.extend(zw.iter());
        }
    }

    // Matches, as spans of cells on the rows of the screen: the app's
    // colours, amber for every match and orange for the one looked at.
    let mut spans: Vec<(usize, usize, usize, bool)> = Vec::new(); // row, col, cells, current
    if let Some((matches, current)) = &found {
        let last = term.last_column().0;
        for m in matches {
            let is_current = current.as_ref().is_some_and(|c| c.start() == m.start());
            for line in m.start().line.0..=m.end().line.0 {
                let row = line + offset;
                if row < 0 || row as usize >= rows {
                    continue;
                }
                let from = if line == m.start().line.0 { m.start().column.0 } else { 0 };
                let to = if line == m.end().line.0 { m.end().column.0 } else { last };
                spans.push((row as usize, from, to + 1 - from, is_current));
            }
        }
    }

    if focused {
        let current = spans.iter().filter(|s| s.3).map(|s| json!([s.0, s.1, s.2])).collect::<Vec<_>>();
        let find_dump = finding.map(|f| {
            json!({
                "query": f.query,
                "status": f.status(),
                "case": f.case, "regex": f.regex, "word": f.word,
                "shown": spans.len(),
                "current": current,
            })
        });
        dump_screen(&runs, term, origin, cell_w, cell_h, window.scale_factor(), find_dump, link.map(|l| l.url.as_str()), belled);
    }

    for (row, col, width, color) in bgs {
        let b = Bounds::new(
            origin + Point::new(cell_w * col as f32, cell_h * row as f32),
            gpui::size(cell_w * width as f32, cell_h),
        );
        window.paint_quad(fill(b, color));
    }
    for (row, col, cells, current) in spans {
        let b = Bounds::new(
            origin + Point::new(cell_w * col as f32, cell_h * row as f32),
            gpui::size(cell_w * cells as f32, cell_h),
        );
        let color: Hsla = if current { rgba(0xff9800aa).into() } else { rgba(0xffd54f55).into() };
        window.paint_quad(fill(b, color));
        if current {
            window.paint_quad(outline(b, Hsla::from(rgba(0xff9800ff)), BorderStyle::default()));
        }
    }
    // The visual bell: the whole terminal washed in its foreground colour
    // for a moment, as the app's .belled pane flashes.
    if belled {
        window.paint_quad(fill(bounds, Hsla { a: 0.18, ..default_fg }));
    }
    // The hovered link, underlined across every row it covers.
    if let Some(l) = link {
        let last = term.last_column().0;
        for line in l.start.line.0..=l.end.line.0 {
            let row = line + offset;
            if row < 0 || row as usize >= rows {
                continue;
            }
            let from = if line == l.start.line.0 { l.start.column.0 } else { 0 };
            let to = if line == l.end.line.0 { l.end.column.0 } else { last };
            let b = Bounds::new(
                origin + Point::new(cell_w * from as f32, cell_h * (row as f32 + 1.0) - px(1.5)),
                gpui::size(cell_w * (to + 1 - from) as f32, px(1.0)),
            );
            window.paint_quad(fill(b, default_fg));
        }
    }

    for (row, line) in runs.into_iter().enumerate() {
        for r in line {
            if r.text.trim().is_empty() && !r.underline && !r.strike {
                continue;
            }
            let run = TextRun {
                len: r.text.len(),
                font: Font {
                    weight: if r.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                    style: if r.italic { FontStyle::Italic } else { FontStyle::Normal },
                    ..font.clone()
                },
                color: r.fg,
                background_color: None,
                underline: r.underline.then(|| UnderlineStyle { thickness: px(1.0), color: Some(r.fg), wavy: false }),
                strikethrough: r.strike.then(|| gpui::StrikethroughStyle { thickness: px(1.0), color: Some(r.fg) }),
            };
            let force = if r.cells == 2 && r.text.chars().count() == 1 { cell_w * 2.0 } else { cell_w };
            let shaped = window.text_system().shape_line(r.text.into(), font_size, &[run], Some(force));
            let at = origin + Point::new(cell_w * r.col as f32, cell_h * row as f32);
            let _ = shaped.paint(at, cell_h, gpui::TextAlign::Left, None, window, cx);
        }
    }

    // Unfocused, or a bar/underline shape: drawn over the text instead.
    if show_cursor && !(focused && cursor.shape == CursorShape::Block) {
        let at = origin + Point::new(cell_w * cursor.point.column.0 as f32, cell_h * cursor_row as f32);
        let b = match (focused, cursor.shape) {
            (true, CursorShape::Beam) => Bounds::new(at, gpui::size(px(2.0), cell_h)),
            (true, CursorShape::Underline) => Bounds::new(at + Point::new(px(0.0), cell_h - px(2.0)), gpui::size(cell_w, px(2.0))),
            _ => Bounds::new(at, gpui::size(cell_w, cell_h)),
        };
        if focused {
            window.paint_quad(fill(b, cursor_color));
        } else {
            window.paint_quad(outline(b, cursor_color, BorderStyle::default()));
        }
    }
}

/// The history the view keeps, and how far past it the grid may run before
/// it is trimmed back. Trimming is done here rather than left to the grid,
/// because the grid does not say how many lines it dropped - and that count
/// is what keeps a row's number fixed while it scrolls (see `cursor_row`).
const HISTORY: usize = 10_000;
const SLACK: usize = 2_000;

/// Feed output to the terminal, counting the history lines that go.
///
/// In pieces of at most SLACK bytes: a piece cannot push more than that many
/// lines into the history, so the grid never reaches its own limit and
/// drops lines uncounted.
fn advance<L: EventListener>(parser: &mut Processor, t: &mut Term<L>, bytes: &[u8], dropped: &mut u64) {
    for piece in bytes.chunks(SLACK) {
        // The alternate screen has a history of its own (none); what it
        // reports says nothing about the primary screen's rows.
        let alt_before = t.mode().contains(TermMode::ALT_SCREEN);
        let before = t.grid().history_size();
        parser.advance(t, piece);
        if alt_before || t.mode().contains(TermMode::ALT_SCREEN) {
            continue;
        }
        let after = t.grid().history_size();
        if after < before {
            // Cleared (ESC[3J): the rows that were history are gone.
            *dropped += (before - after) as u64;
        }
        if after > HISTORY {
            let g = t.grid_mut();
            g.update_history(HISTORY);
            g.update_history(HISTORY + SLACK);
            *dropped += (after - HISTORY) as u64;
        }
    }
}

/// The cursor's row, counted from the first row the terminal ever had.
fn cursor_row<L: EventListener>(t: &Term<L>, dropped: u64) -> u64 {
    let line = t.grid().cursor.point.line.0.max(0) as u64;
    dropped + t.grid().history_size() as u64 + line
}
#[cfg(test)]
mod tests {
    fn big_term() -> Term<VoidListener> {
        Term::new(Config { scrolling_history: HISTORY + SLACK, ..Config::default() }, &TermSize::new(20, 10), VoidListener)
    }

    #[test]
    fn row_numbers_stay_exact_past_the_history_limit() {
        let mut t = big_term();
        let mut p = Processor::new();
        let mut dropped = 0;
        let start = cursor_row(&t, dropped);
        // In one read and in many, well past HISTORY + SLACK.
        advance(&mut p, &mut t, "line\r\n".repeat(25_000).as_bytes(), &mut dropped);
        assert_eq!(cursor_row(&t, dropped), start + 25_000);
        for _ in 0..3_000 {
            advance(&mut p, &mut t, b"x\r\n", &mut dropped);
        }
        assert_eq!(cursor_row(&t, dropped), start + 28_000);
        assert!(t.grid().history_size() <= HISTORY + SLACK);
        assert!(dropped > 0);
    }

    #[test]
    fn row_numbers_survive_clearing_the_history() {
        let mut t = big_term();
        let mut p = Processor::new();
        let mut dropped = 0;
        advance(&mut p, &mut t, "line\r\n".repeat(500).as_bytes(), &mut dropped);
        let before = cursor_row(&t, dropped);
        advance(&mut p, &mut t, b"\x1b[3J", &mut dropped);
        assert_eq!(t.grid().history_size(), 0);
        assert_eq!(cursor_row(&t, dropped), before);
    }

    #[test]
    fn the_alternate_screen_does_not_renumber_rows() {
        let mut t = big_term();
        let mut p = Processor::new();
        let mut dropped = 0;
        advance(&mut p, &mut t, "line\r\n".repeat(500).as_bytes(), &mut dropped);
        let before = dropped;
        advance(&mut p, &mut t, b"\x1b[?1049h", &mut dropped);
        advance(&mut p, &mut t, "full\r\n".repeat(50).as_bytes(), &mut dropped);
        advance(&mut p, &mut t, b"\x1b[?1049l", &mut dropped);
        assert_eq!(dropped, before);
    }
    use super::*;
    use alacritty_terminal::event::VoidListener;

    fn term_with(bytes: &[u8], cols: usize, rows: usize) -> Term<VoidListener> {
        let mut t = Term::new(Config { scrolling_history: 100, ..Config::default() }, &TermSize::new(cols, rows), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes);
        t
    }

    #[test]
    fn wide_characters_read_as_themselves() {
        let t = term_with("a\u{4e2d}\u{6587}b \u{1f600}!".as_bytes(), 20, 3);
        assert_eq!(screen_text(&t), "a\u{4e2d}\u{6587}b \u{1f600}!");
    }

    #[test]
    fn trailing_blanks_and_empty_rows_dropped() {
        let t = term_with(b"one   \r\ntwo\r\n", 10, 5);
        assert_eq!(screen_text(&t), "one\ntwo");
    }

    #[test]
    fn reads_what_is_scrolled_into_view() {
        let mut t = term_with(b"l1\r\nl2\r\nl3\r\nl4\r\nl5", 10, 2);
        assert_eq!(screen_text(&t), "l4\nl5");
        t.scroll_display(Scroll::Delta(2));
        assert_eq!(screen_text(&t), "l2\nl3");
    }
}