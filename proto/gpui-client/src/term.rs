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
    /// A big paste, to be shown before it goes in.
    ConfirmPaste(String),
    /// The session's first output: its history is in, the pane is ready.
    Ready,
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
            AlacEvent::PtyWrite(text) => {
                if std::env::var_os("GTPROTO_TRACE_PTY").is_some() {
                    crate::trace(&format!("reply {text:?}"));
                }
                send_input(&self.daemon, &text)
            }
            // A colour query (OSC 4/10/11/12 with "?") is answered from
            // the view, which knows the palette.
            AlacEvent::Title(_) | AlacEvent::ResetTitle | AlacEvent::Bell | AlacEvent::ColorRequest(..) => {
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
    selection: Hsla,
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
    /// The find bar, while it is open, and its query's field.
    find: Option<find::Find>,
    find_field: crate::field::Field,
    cursor_blink: bool,
    /// When the cursor last moved or was typed at: it shows steady, then
    /// blinks, as xterm's does.
    blink_at: std::time::Instant,
    /// Focused at the last paint: only then is the blink drawn.
    was_focused: bool,
    ui: crate::chrome::Colors,
    paste_limits: crate::paste::Limits,
    /// The overview ruler is on; a drag of the scrollbar's thumb (where it
    /// began, and the scroll then); the gutter's place, for the mouse.
    ruler: bool,
    bar_drag: Option<(Pixels, i32)>,
    bar_bounds: Rc<StdCell<Option<Bounds<Pixels>>>>,
    /// Output batches so far, and the find matches' rows for the ruler
    /// with what they were counted for: counted again when either moves.
    feeds: u64,
    found: Option<(String, u64, Vec<f32>, Option<f32>)>,
    ruler_said: String,
    /// Output has arrived (Ready was said).
    fed: bool,
    _blinker: gpui::Task<()>,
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
    /// The `copy_on_select` setting.
    copy_on_select: bool,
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
    /// The focus handle's in and out, subscribed on the first frame.
    focus_subs: Vec<gpui::Subscription>,
    /// The last cell a report named, so a motion report goes once per cell
    /// crossed, as xterm's.
    last_report: Option<(usize, usize)>,
    /// A press with Alt: a block selection if it drags, the cursor moved to
    /// it if it does not (xterm's altClickMovesCursor).
    alt_press: bool,
    /// A selection dragged past the top or bottom: scrolling while it is,
    /// and where the pointer is.
    autoscroll: bool,
    drag_pos: Option<Point<Pixels>>,
    _reader: Task<()>,
}

/// xterm's cursor blink: 600 ms on, 600 off.
const BLINK_MS: u128 = 600;

impl EventEmitter<TermEvent> for TermView {}

#[derive(Clone)]
pub struct Style {
    pub font_family: SharedString,
    pub font_size: Pixels,
    pub line_height: f32,
    pub palette: ColorPalette,
    /// The theme's selection colour, translucent over the cells.
    pub selection: Hsla,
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
    /// The `copy_on_select` setting: a selection is copied as it is made.
    pub copy_on_select: bool,
    /// The `cursor_blink` setting (on unless turned off, as the app's).
    pub cursor_blink: bool,
    /// The chrome's colours, for the find bar.
    pub ui: crate::chrome::Colors,
    /// When a paste asks first.
    pub paste: crate::paste::Limits,
    /// The `overview_ruler` setting: the scrollbar's gutter of marks.
    pub overview_ruler: bool,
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
            semantic_escape_chars: WORD_SEPARATORS.to_string(),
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
        // xterm's blink: 600 ms on, 600 off, drawn only where it shows.
        let blinker = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(BLINK_MS as u64)).await;
            let ok = this.update(cx, |v, cx| {
                if v.was_focused && (v.cursor_blink || v.find.is_some()) {
                    cx.notify();
                }
            });
            if ok.is_err() {
                break;
            }
        });

        Self {
            term: Arc::new(Mutex::new(term)),
            parser: Processor::new(),
            daemon,
            ui_rx,
            focus: cx.focus_handle(),
            palette: style.palette,
            selection: style.selection,
            cell_veil: style.cell_veil,
            ctrl_v_paste: style.ctrl_v_paste,
            ctrl_f_find: style.ctrl_f_find,
            right_click_paste: style.right_click_paste,
            find: None,
            find_field: Default::default(),
            cursor_blink: style.cursor_blink,
            blink_at: std::time::Instant::now(),
            was_focused: false,
            ui: style.ui,
            paste_limits: style.paste,
            ruler: style.overview_ruler,
            bar_drag: None,
            bar_bounds: Rc::new(StdCell::new(None)),
            feeds: 0,
            found: None,
            ruler_said: String::new(),
            fed: false,
            _blinker: blinker,
            clickable_links: style.clickable_links,
            file_links: style.file_links,
            editor_command: style.editor_command,
            cwd: String::new(),
            cwd_tail: Vec::new(),
            typed: String::new(),
            running: None,
            notify: style.notify,
            visual_bell: style.visual_bell,
            copy_on_select: style.copy_on_select,
            belled_until: None,
            hwnd: 0,
            exists: Default::default(),
            hover_link: None,
            clicks: 0,
            press_at: None,
            focus_subs: Vec::new(),
            last_report: None,
            alt_press: false,
            autoscroll: false,
            drag_pos: None,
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
        self.blink_at = std::time::Instant::now();
        self.feeds += 1;
        if !self.fed {
            self.fed = true;
            cx.emit(TermEvent::Ready);
        }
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
                // As xterm.js answers them: a program asking for the
                // background (to choose light or dark) gets this theme's.
                AlacEvent::ColorRequest(index, reply) => {
                    let set = self.term.lock().colors()[index];
                    let colour = set.map(|c| (c.r, c.g, c.b)).unwrap_or_else(|| {
                        let asked = match index {
                            0..=255 => Color::Indexed(index as u8),
                            257 => Color::Named(NamedColor::Background),
                            258 => Color::Named(NamedColor::Cursor),
                            _ => Color::Named(NamedColor::Foreground),
                        };
                        let c = self.palette.resolve(asked, self.term.lock().colors()).to_rgb();
                        ((c.r * 255.0).round() as u8, (c.g * 255.0).round() as u8, (c.b * 255.0).round() as u8)
                    });
                    let (r, g, b) = colour;
                    let text = reply(alacritty_terminal::vte::ansi::Rgb { r, g, b });
                    crate::trace(&format!("term: colour {index} asked, answered #{r:02x}{g:02x}{b:02x}"));
                    send_input(&self.daemon, &text);
                }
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
        self.blink_at = std::time::Instant::now();
        if self.find.is_some() {
            self.find_key(e, cx);
            return;
        }
        let press = keys::Press { key: k.key.as_str(), ctrl: m.control, shift: m.shift, alt: m.alt, held: e.is_held };
        let ctx = keys::Context {
            alternate: self.mode().contains(TermMode::ALT_SCREEN),
            ctrl_v_paste: self.ctrl_v_paste,
            ctrl_f_find: self.ctrl_f_find,
        };
        let action = keys::route(press, ctx);
        match action {
            keys::Action::Copy => {
                if self.copy(false, cx).is_some() {
                    crate::trace("copy: kept the selection");
                }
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
        let f = self.find.take().unwrap_or_default();
        // The query is kept for next time and selected, as the app's
        // findInput.select(): typing replaces it.
        self.find_field = crate::field::Field::selected(selected.unwrap_or_else(|| self.find_field.text().to_string()));
        self.find = Some(f);
        self.sync_find();
        crate::trace("find: open");
        self.search(find::From::Settle, cx);
    }

    fn close_find(&mut self, cx: &mut Context<Self>) {
        // The query is kept for next time, as the app's bar keeps its text,
        // and so is the place: the view stays on the match, as the app's
        // closeFind leaves it.
        self.find = None;
        crate::trace("find: closed");
        cx.notify();
    }

    /// The find bar, as the app's: bottom right, over the output, the
    /// query's field, the count, the three options lit when on, and
    /// previous, next and close.
    fn find_bar(&self, f: &find::Find, caret: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::chrome::mix;
        let ui = self.ui;
        let hex = |c: u32| -> Hsla { gpui::rgb(c).into() };
        let button = |id: &'static str, label: &'static str, tip: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(tip)
                .when(on, |d| d.aria_toggled(gpui::Toggled::True))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if on { hex(ui.accent) } else { gpui::transparent_black() })
                .when(on, |d| d.bg(hex(mix(ui.accent, 0.18, ui.panel))))
                .text_color(hex(if on { ui.text } else { ui.muted }))
                .text_size(px(11.0))
                .line_height(px(11.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hex(ui.hover)).text_color(hex(ui.text)))
                .tooltip(move |_w, cx| crate::tip(cx, tip))
                .child(label)
        };
        let toggle = |id, label, tip, on, which: u8, cx: &mut Context<Self>| {
            button(id, label, tip, on).on_click(cx.listener(move |v, _e, _w, cx| {
                if let Some(f) = v.find.as_mut() {
                    match which {
                        0 => f.case = !f.case,
                        1 => f.regex = !f.regex,
                        _ => f.word = !f.word,
                    }
                }
                v.search(find::From::Settle, cx);
            }))
        };
        div()
            .id("findbar")
            .role(Role::Search)
            .aria_label("Find")
            .occlude()
            .absolute()
            .bottom(px(12.0))
            .right(px(16.0))
            .flex()
            .items_center()
            .gap(px(3.0))
            .px(px(6.0))
            .py(px(5.0))
            .rounded(px(8.0))
            .bg(hex(ui.panel))
            .border_1()
            .border_color(hex(ui.border2))
            .shadow_lg()
            .font_family("Segoe UI")
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _w, cx| {
                if v.find_field.drag(e.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _e: &MouseUpEvent, _w, _cx| v.find_field.release()))
            .child(
                div()
                    .id("find-input")
                    .role(Role::SearchInput)
                    .aria_label(SharedString::from(format!("Find: {}", self.find_field.text())))
                    .w(px(190.0))
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(hex(if self.was_focused { ui.accent } else { ui.border2 }))
                    .bg(hex(ui.panel2))
                    .text_color(hex(ui.text))
                    .text_size(px(12.0))
                    .cursor(gpui::CursorStyle::IBeam)
                    .child(self.find_field.element("Find", caret, crate::field::Look { placeholder: hex(ui.muted2), selection: Hsla { a: 0.45, ..hex(ui.accent) }, caret: hex(ui.text) }))
                    .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        v.focus.focus(w, cx);
                        v.find_field.press(e.position, e.modifiers.shift, e.click_count);
                        v.blink_at = std::time::Instant::now();
                        cx.notify();
                    })),
            )
            .child(div().id("find-count").role(Role::Status).aria_label(SharedString::from(f.status())).min_w(px(58.0)).px(px(4.0)).flex().justify_center().text_size(px(11.0)).text_color(hex(ui.muted)).whitespace_nowrap().child(f.status()))
            .child(toggle("find-case", "Aa", "Match case", f.case, 0, cx))
            .child(toggle("find-regex", ".*", "Regular expression", f.regex, 1, cx))
            .child(toggle("find-word", "ab", "Whole word", f.word, 2, cx))
            .child(button("find-prev", "↑", "Previous match (Shift+Enter)", false).on_click(cx.listener(|v, _e, _w, cx| v.search(find::From::Prev, cx))))
            .child(button("find-next", "↓", "Next match (Enter)", false).on_click(cx.listener(|v, _e, _w, cx| v.search(find::From::Next, cx))))
            .child(button("find-close", "×", "Close (Esc)", false).on_click(cx.listener(|v, _e, _w, cx| v.close_find(cx))))
            .into_any_element()
    }

    /// The bar's query from its field.
    fn sync_find(&mut self) {
        if let Some(f) = self.find.as_mut() {
            if f.query != self.find_field.text() {
                f.query = self.find_field.text().to_string();
            }
        }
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
        self.blink_at = std::time::Instant::now();
        match k.key.as_str() {
            "escape" => self.close_find(cx),
            // Enter goes on to the next match, Shift+Enter back, as the app's.
            "enter" => self.search(if m.shift { find::From::Prev } else { find::From::Next }, cx),
            "c" | "r" | "w" if only_alt => {
                if let Some(f) = self.find.as_mut() {
                    match k.key.as_str() {
                        "c" => f.case = !f.case,
                        "r" => f.regex = !f.regex,
                        _ => f.word = !f.word,
                    }
                }
                self.search(find::From::Settle, cx);
            }
            // Find again while the bar is up: the query selected again, as
            // a browser does.
            "f" if m.control && !m.alt => {
                self.find_field.select_all();
                cx.notify();
            }
            _ => {
                // Plain characters come as text, so they are not stopped
                // here; nothing else reaches the shell while the bar is up.
                let plain_char = k.key_char.as_deref().is_some_and(|c| !c.is_empty() && !c.chars().any(char::is_control));
                let altgr = m.control && m.alt;
                if plain_char && (altgr || (!m.control && !m.alt && !m.platform)) {
                    return;
                }
                // The field's own keys: the caret, the selection, the
                // clipboard, undo.
                match self.find_field.key(k, crate::field::clip(cx)) {
                    crate::field::Key::Edited => {
                        self.sync_find();
                        self.search(find::From::Settle, cx);
                    }
                    crate::field::Key::Moved => cx.notify(),
                    crate::field::Key::Not => {}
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

    /// Copy the selection. It stays lit, as xterm's does after Ctrl+C,
    /// unless `clear` (the console's right-click copy, which clears it).
    pub fn copy(&mut self, clear: bool, cx: &mut Context<Self>) -> Option<String> {
        let text = {
            let mut t = self.term.lock();
            let s = t.selection_to_string();
            if clear {
                t.selection = None;
            }
            s
        };
        let text = text.filter(|s| !s.is_empty());
        if let Some(text) = &text {
            crate::paste::push(text);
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
        self.paste_text(text, cx);
    }

    /// Every paste comes here: a big one is shown first (the window asks,
    /// and calls `deliver_paste` on yes), as the app's pasteText.
    pub fn paste_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        if crate::paste::needs_warning(&text, &self.paste_limits) {
            crate::trace(&format!("paste: asks first, {} lines, {} chars", crate::paste::line_count(&text), text.chars().count()));
            cx.emit(TermEvent::ConfirmPaste(text));
            return;
        }
        self.deliver_paste(&text, cx);
    }

    pub fn deliver_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        crate::paste::push(text);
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
        crate::trace(&format!("term: report {}", seq.replace('\x1b', "ESC")));
        send_input(&self.daemon, &seq);
        cx.notify();
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.focus, cx);
        cx.emit(TermEvent::Focused);
        self.press_at = Some(e.position);
        let Some((point, side, col, row)) = self.point_at(e.position) else { return };
        if self.reporting(e.modifiers.shift) {
            self.last_report = Some((col, row));
            self.report(mods_bits(&e.modifiers), col, row, true, cx);
            return;
        }
        self.clicks = e.click_count;
        self.alt_press = e.modifiers.alt && e.click_count == 1;
        // Shift+click carries the selection there, as xterm's.
        if e.modifiers.shift && e.click_count == 1 {
            let mut t = self.term.lock();
            if let Some(sel) = t.selection.as_mut().filter(|s| !s.is_empty()) {
                sel.update(point, side);
                drop(t);
                self.selecting = true;
                cx.notify();
                return;
            }
        }
        let ty = match e.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            // Alt+drag: a column block, as xterm's on Windows.
            _ if e.modifiers.alt => SelectionType::Block,
            _ => SelectionType::Simple,
        };
        self.term.lock().selection = Some(Selection::new(ty, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.bar_drag.is_some() {
            if e.pressed_button == Some(MouseButton::Left) {
                self.bar_drag_to(e.position.y, cx);
            } else {
                self.bar_drag = None;
            }
            return;
        }
        // A selection in the find field, dragged out past the bar.
        if self.find_field.held() {
            if self.find_field.drag(e.position) {
                cx.notify();
            }
            return;
        }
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
        // The program's mouse: a drag with any button (1002, 1003), and a
        // bare move too when it asked for all motion (1003), once per cell,
        // with the modifiers, as xterm reports them.
        if self.reporting(e.modifiers.shift) {
            let Some((_, _, col, row)) = self.point_at(e.position) else { return };
            if self.last_report == Some((col, row)) {
                return;
            }
            let mode = self.mode();
            let code = match e.pressed_button {
                Some(MouseButton::Left) => Some(32),
                Some(MouseButton::Middle) => Some(33),
                Some(MouseButton::Right) => Some(34),
                _ => None,
            };
            let send = match code {
                Some(_) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
                None => mode.contains(TermMode::MOUSE_MOTION),
            };
            if send {
                self.last_report = Some((col, row));
                self.report(code.unwrap_or(35) | mods_bits(&e.modifiers), col, row, true, cx);
            }
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some((point, side, ..)) = self.point_at(e.position) else { return };
        if self.selecting {
            if let Some(sel) = self.term.lock().selection.as_mut() {
                sel.update(point, side);
            }
            self.drag_pos = Some(e.position);
            if self.edge(e.position) != 0 && !self.autoscroll {
                self.start_autoscroll(cx);
            }
            cx.notify();
        }
    }

    /// A selection drag let go somewhere the terminal's own release did not
    /// see: it settles, and is copied if Copy on select is on.
    fn end_selection(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.selecting) {
            return;
        }
        self.drag_pos = None;
        self.press_at = None;
        let text = self.term.lock().selection_to_string().filter(|s| !s.is_empty());
        if let Some(text) = text.filter(|_| self.copy_on_select) {
            crate::trace(&format!("copy: on select, {} chars", text.chars().count()));
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        cx.notify();
    }

    /// Focus in or out, to a program that asked (DECSET 1004), as xterm.js
    /// reports them; ConPTY asks for it itself when a shell starts.
    fn report_focus(&mut self, focused: bool) {
        let asked = self.mode().contains(TermMode::FOCUS_IN_OUT);
        if asked {
            send_input(&self.daemon, if focused { "\x1b[I" } else { "\x1b[O" });
        }
        crate::trace(&format!("term: focus {}{}", if focused { "in" } else { "out" }, if asked { " reported" } else { ", not asked for" }));
    }

    /// Whether a point is over the grid, where the element's own handlers
    /// have it.
    fn inside(&self, pos: Point<Pixels>) -> bool {
        let Some(g) = self.geometry.get() else { return true };
        self.edge(pos) == 0 && pos.x >= g.origin.x && pos.x < g.origin.x + g.cell_w * g.cols as f32
    }

    /// Where a point is against the rows: above (-1), on them (0), below (1).
    fn edge(&self, pos: Point<Pixels>) -> i32 {
        let Some(g) = self.geometry.get() else { return 0 };
        if pos.y < g.origin.y {
            -1
        } else if pos.y >= g.origin.y + g.cell_h * g.rows as f32 {
            1
        } else {
            0
        }
    }

    /// A selection held past the top or bottom scrolls the view a line at
    /// a time and carries the selection with it, as xterm's, until it comes
    /// back or lets go.
    fn start_autoscroll(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = true;
        crate::trace("term: selection scrolls past the edge");
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
            let more = this
                .update(cx, |v, cx| {
                    let edge = v.drag_pos.map(|p| v.edge(p)).unwrap_or(0);
                    if !v.selecting || edge == 0 {
                        v.autoscroll = false;
                        return false;
                    }
                    v.term.lock().scroll_display(Scroll::Delta(-edge));
                    if let Some((point, side, ..)) = v.drag_pos.and_then(|p| v.point_at(p)) {
                        if let Some(sel) = v.term.lock().selection.as_mut() {
                            sel.update(point, side);
                        }
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !more {
                break;
            }
        })
        .detach();
    }

    /// The middle button: the program's, when it has the mouse.
    fn on_middle(&mut self, pos: Point<Pixels>, mods: &gpui::Modifiers, pressed: bool, cx: &mut Context<Self>) {
        if !self.reporting(mods.shift) {
            return;
        }
        if let Some((_, _, col, row)) = self.point_at(pos) {
            self.last_report = Some((col, row));
            self.report(1 | mods_bits(mods), col, row, pressed, cx);
        }
    }

    /// Alt+click at the prompt: the cursor taken there by arrow keys, as
    /// xterm's altClickMovesCursor - not on the alternate screen, where the
    /// program places it.
    fn alt_click(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let Some((point, ..)) = self.point_at(pos) else { return };
        let (cur, cols) = {
            let t = self.term.lock();
            (t.grid().cursor.point, t.columns() as i64)
        };
        let delta = (point.line.0 as i64 - cur.line.0 as i64) * cols + (point.column.0 as i64 - cur.column.0 as i64);
        if delta == 0 {
            return;
        }
        let app = self.mode().contains(TermMode::APP_CURSOR);
        let key = match (delta > 0, app) {
            (true, false) => "\x1b[C",
            (true, true) => "\x1bOC",
            (false, false) => "\x1b[D",
            (false, true) => "\x1bOD",
        };
        crate::trace(&format!("term: alt+click moves the cursor {delta} cells"));
        send_input(&self.daemon, &key.repeat(delta.unsigned_abs() as usize));
        cx.notify();
    }

    fn on_mouse_up(&mut self, e: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, start)) = self.bar_drag.take() {
            let now = self.term.lock().grid().display_offset();
            crate::trace(&format!("scrollbar: dragged from {start} to {now}"));
            return;
        }
        if self.find_field.held() {
            self.find_field.release();
            return;
        }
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
                self.report(mods_bits(&e.modifiers), col, row, false, cx);
            }
            self.last_report = None;
            return;
        }
        // Whether this release ends a press made here: a menu that closes
        // on its press lets its release fall through to the terminal, which
        // is no selection settling.
        let pressed_here = std::mem::take(&mut self.selecting);
        self.drag_pos = None;
        // A click - one press, no drag - on a link opens it. The press
        // started an empty selection, which goes.
        let dragged = self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        // Copy on select, as the app's: when the selection settles, and
        // not into the clipboard history, which would fill with the
        // half-selections a hand makes on the way to the one it wanted.
        if pressed_here && dragged && self.copy_on_select {
            if let Some(text) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
                crate::trace(&format!("copy: on select, {} chars", text.chars().count()));
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
        if self.alt_press && self.clicks == 1 && !dragged {
            self.alt_press = false;
            self.term.lock().selection = None;
            self.alt_click(e.position, cx);
            return;
        }
        if self.clicks == 1 && !dragged {
            if let Some(link) = self.link_under(e.position, e.modifiers.shift) {
                self.term.lock().selection = None;
                match link.file {
                    // Said over the pane when it fails, as the app's
                    // openAtLine, not only traced.
                    Some((line, col)) => {
                        if let Err(why) = open_file(&self.editor_command, &link.url, line, col) {
                            cx.emit(TermEvent::Note(format!("Could not open it: {why}")));
                        }
                    }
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
                if let Some(text) = self.copy(true, cx) {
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
        let f = self.find.take().unwrap_or_default();
        self.find_field = crate::field::Field::new(needle);
        self.find = Some(f);
        self.sync_find();
        self.search(find::From::Oldest, cx);
    }

    /// A changed setting or theme, applied to a pane that is already open:
    /// colours, font, cursor and the behaviour switches. The cell size is
    /// measured again at the next paint, and the pane resized to fit.
    pub fn restyle(&mut self, style: Style, cx: &mut Context<Self>) {
        let font_changed = self.font.family != style.font_family || self.font_size != style.font_size || self.line_mult != style.line_height;
        self.palette = style.palette;
        self.selection = style.selection;
        self.cell_veil = style.cell_veil;
        self.ctrl_v_paste = style.ctrl_v_paste;
        self.ctrl_f_find = style.ctrl_f_find;
        self.right_click_paste = style.right_click_paste;
        self.clickable_links = style.clickable_links;
        self.file_links = style.file_links;
        self.editor_command = style.editor_command;
        self.notify = style.notify;
        self.visual_bell = style.visual_bell;
        self.copy_on_select = style.copy_on_select;
        self.cursor_blink = style.cursor_blink;
        self.ui = style.ui;
        self.paste_limits = style.paste;
        self.ruler = style.overview_ruler;
        self.font.family = style.font_family;
        self.font_size = style.font_size;
        self.line_mult = style.line_height;
        if font_changed {
            self.cell = None;
        }
        self.term.lock().set_options(Config {
            scrolling_history: HISTORY + SLACK,
            default_cursor_style: alacritty_terminal::vte::ansi::CursorStyle { shape: style.cursor, blinking: false },
            semantic_escape_chars: WORD_SEPARATORS.to_string(),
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
        // A settled selection is copied when Copy on select is on, as the
        // app's onSelectionChange: Select all is one.
        let text = self.copy_on_select.then(|| t.selection_to_string()).flatten().filter(|s| !s.is_empty());
        drop(t);
        if let Some(text) = text {
            crate::trace(&format!("copy: on select, {} chars", text.chars().count()));
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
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
        if self.find.is_some() {
            self.find_field.insert(&text.chars().filter(|c| !c.is_control()).collect::<String>());
            self.blink_at = std::time::Instant::now();
            self.sync_find();
            self.search(find::From::Settle, cx);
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
    cursor: bool,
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
        // Whether the cursor was drawn this frame: off for half of a blink.
        "cursor": cursor,
        "cursor_at": [term.grid().cursor.point.column.0, term.grid().cursor.point.line.0],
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
    /// A box-drawing or block character, drawn as shapes (boxdraw.rs).
    drawn: bool,
    /// A symbol that is text by default (✔ ⚠ ☺), in the symbol font.
    symbol: bool,
}

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell_w, cell_h) = self.measure(window);
        let term = self.term.clone();
        let daemon = self.daemon.clone();
        let palette = self.palette.clone();
        let sel_bg = self.selection;
        let cell_veil = self.cell_veil;
        let font = self.font.clone();
        let font_size = self.font_size;
        let geometry = self.geometry.clone();
        let focused = self.focus.is_focused(window);
        // Focus in and out to a program that asked (DECSET 1004), as
        // xterm.js reports them; ConPTY asks for it itself.
        // Focus in and out, as the handle's own events say - a tab that is
        // no longer drawn still loses it - from the first frame on.
        if self.focus_subs.is_empty() {
            self.focus_subs = vec![
                cx.on_focus(&self.focus, window, |v, _w, _cx| v.report_focus(true)),
                cx.on_blur(&self.focus, window, |v, _w, _cx| v.report_focus(false)),
            ];
        }
        self.was_focused = focused;
        let blink_off = (self.blink_at.elapsed().as_millis() / BLINK_MS) % 2 == 1;
        let cursor_off = self.cursor_blink && blink_off;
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
        let bar = self.find.as_ref().map(|f| self.find_bar(f, focused && !blink_off, cx));
        let gutter = if self.ruler { RULER_W } else { SCROLLBAR_W };
        let scrollbar = self.scrollbar(gutter, cx);
        // Only built while a screen reader (or other assistive technology)
        // is connected: walking the grid every frame for nobody is waste.
        let spoken = window.is_a11y_active().then(|| screen_text(&self.term.lock()));
        // A selection held past the terminal: gpui gives an element its
        // moves and its release only while the pointer is over it, so the
        // window's own are watched while one is being made. Nothing is
        // stopped: the release still reaches what it was over (a button
        // pressed with a drag stuck would otherwise never get its click).
        let held = self.selecting.then(|| {
            let me = cx.entity().downgrade();
            canvas(|_, _, _| {}, move |_, _, window, _| {
                let moved = me.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase != gpui::DispatchPhase::Capture || e.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    if let Some(v) = moved.upgrade() {
                        v.update(cx, |v, cx| {
                            if v.selecting && !v.inside(e.position) {
                                v.on_mouse_move(e, w, cx);
                            }
                        });
                    }
                });
                let up = me.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _w, cx| {
                    if phase != gpui::DispatchPhase::Capture || e.button != MouseButton::Left {
                        return;
                    }
                    // After the release has gone wherever it goes: if the
                    // terminal's own handler did not end the drag (it was
                    // let go off the grid, or over something on top), it
                    // ends here, once.
                    let up = up.clone();
                    cx.defer(move |cx| {
                        if let Some(v) = up.upgrade() {
                            v.update(cx, |v, cx| v.end_selection(cx));
                        }
                    });
                });
            })
        });

        div()
            .id("terminal")
            .when_some(held, |d, c| d.child(c))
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
            .on_mouse_down(MouseButton::Middle, cx.listener(|v, e: &MouseDownEvent, _w, cx| v.on_middle(e.position, &e.modifiers, true, cx)))
            .on_mouse_up(MouseButton::Middle, cx.listener(|v, e: &MouseUpEvent, _w, cx| v.on_middle(e.position, &e.modifiers, false, cx)))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                canvas(
                    // Size the grid to the space it was given, and tell the
                    // daemon, which resizes the pty.
                    move |bounds, _w, _cx| {
                        let cols = (((bounds.size.width - px(2.0 * PAD) - px(gutter)) / cell_w) as usize).max(2);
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
                        paint_grid(bounds, &term.lock(), &palette, sel_bg, cell_veil, &font, font_size, cell_w, cell_h, focused, cursor_off, finding.as_ref(), link.as_ref(), belled, window, cx);
                        if let Some(m) = marked.as_deref() {
                            paint_marked(m, &term.lock(), bounds, &palette, &font, font_size, cell_w, cell_h, window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .child(scrollbar)
            .when_some(bar, |d, bar| d.child(bar))
    }
}

/// The scrollbar's width (styles.css's 12 px), and the overview ruler's,
/// which xterm draws over it when on (the app's width: 14).
const SCROLLBAR_W: f32 = 12.0;
const RULER_W: f32 = 14.0;

impl TermView {
    /// Where the view is in the scrollback, as fractions of all of it:
    /// the thumb's top and height; None with no scrollback.
    fn thumb(&self) -> Option<(f32, f32, usize, usize)> {
        let t = self.term.lock();
        let (history, offset, rows) = (t.grid().history_size(), t.grid().display_offset(), t.screen_lines());
        if history == 0 {
            return None;
        }
        let total = (history + rows) as f32;
        Some(((history - offset) as f32 / total, rows as f32 / total, history, offset))
    }

    /// The find matches' rows as fractions of the scrollback, and the
    /// current one's: counted again when the search or the output moves.
    fn found_marks(&mut self) -> (Vec<f32>, Option<f32>) {
        let Some(f) = self.find.as_ref().filter(|f| !f.query.is_empty()) else {
            self.found = None;
            return (Vec::new(), None);
        };
        let key = format!("{}|{}{}{}|{:?}", f.query, f.case, f.regex, f.word, f.current.as_ref().map(|m| (m.start().line.0, m.start().column.0)));
        if let Some((k, at, rows, cur)) = &self.found {
            if *k == key && *at == self.feeds {
                return (rows.clone(), *cur);
            }
        }
        let (rows, cur) = {
            let t = self.term.lock();
            let history = t.grid().history_size() as i32;
            let total = (history as usize + t.screen_lines()) as f32;
            let frac = |line: i32| (line + history) as f32 / total;
            let mut rows: Vec<f32> = match f.regex() {
                Some(mut re) => find::all_matches(&t, &mut re).iter().map(|m| frac(m.start().line.0)).collect(),
                None => Vec::new(),
            };
            rows.dedup();
            (rows, f.current.as_ref().map(|m| frac(m.start().line.0)))
        };
        self.found = Some((key, self.feeds, rows.clone(), cur));
        (rows, cur)
    }

    /// The scrollbar (styles.css's: a thumb in the text colour at 38%, 60%
    /// under the mouse, 3 px in from its edges) and, when on, the overview
    /// ruler over it (xterm's): failed commands in red on its left third,
    /// find matches in yellow down its middle, the current one orange.
    fn scrollbar(&mut self, gutter: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let text = self.ui.text;
        let thumb = self.thumb();
        let (failed, found, current) = if self.ruler {
            let t = self.term.lock();
            let (history, rows) = (t.grid().history_size() as u64, t.screen_lines() as u64);
            drop(t);
            let total = (history + rows) as f32;
            let failed: Vec<f32> = self
                .blocks
                .all()
                .iter()
                .filter(|b| b.closed && b.exit.is_some_and(|e| e != 0) && b.prompt >= self.dropped)
                .map(|b| (b.prompt - self.dropped) as f32 / total)
                .collect();
            let (found, current) = self.found_marks();
            (failed, found, current)
        } else {
            (Vec::new(), Vec::new(), None)
        };
        let said = format!("{} failed, {} found", failed.len(), found.len());
        if said != self.ruler_said && self.ruler {
            crate::trace(&format!("ruler: {said}"));
            self.ruler_said = said.clone();
        }
        let label = match thumb {
            Some((_, _, history, offset)) => format!("Scrollback, {offset} of {history} lines up: {said}"),
            None => format!("Scrollback, none yet: {said}"),
        };
        let spot = self.bar_bounds.clone();
        let mark = |at: f32, color: u32, left: f32, width: f32| {
            div().absolute().top(gpui::relative(at.clamp(0.0, 0.995))).left(gpui::relative(left)).w(gpui::relative(width)).h(px(2.0)).bg(gpui::rgb(color))
        };
        div()
            .id("scrollbar")
            .role(Role::ScrollBar)
            .aria_label(SharedString::from(label))
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(gutter))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_bar_down))
            .child(
                canvas(move |b, _w, _cx| spot.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .when_some(thumb, |d, (top, h, _, _)| {
                d.child(
                    div()
                        .id("scrollbar-thumb")
                        .absolute()
                        .top(gpui::relative(top))
                        .h(gpui::relative(h.max(0.03)))
                        .left(px(3.0))
                        .right(px(3.0))
                        .rounded(px(3.0))
                        .bg(crate::alpha(text, 0.38))
                        .hover(move |s| s.bg(crate::alpha(text, 0.6))),
                )
            })
            .children(found.iter().map(|&at| mark(at, 0xffd54f, 1.0 / 3.0, 1.0 / 3.0)))
            .when_some(current, |d, at| d.child(mark(at, 0xff9800, 1.0 / 3.0, 1.0 / 3.0)))
            .children(failed.iter().map(|&at| mark(at, 0xe06c75, 0.0, 1.0 / 3.0)))
            .into_any_element()
    }

    /// A press on the scrollbar: on the thumb it starts a drag; elsewhere
    /// it centres the view there, as a click on a scrollbar's track does.
    fn on_bar_down(&mut self, e: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let (Some(b), Some((top, h, history, offset))) = (self.bar_bounds.get(), self.thumb()) else { return };
        let at = ((e.position.y - b.origin.y) / b.size.height).clamp(0.0, 1.0);
        if at >= top && at <= top + h.max(0.03) {
            self.bar_drag = Some((e.position.y, offset as i32));
            return;
        }
        let total = history as f32 / (1.0 - h);
        let want_top = (at - h / 2.0).clamp(0.0, 1.0 - h) * total;
        let want = (history as f32 - want_top).round().clamp(0.0, history as f32) as i32;
        self.term.lock().scroll_display(Scroll::Delta(want - offset as i32));
        crate::trace(&format!("scrollbar: to {want} of {history}"));
        cx.notify();
    }

    /// The thumb dragged: the view follows it, line for line.
    fn bar_drag_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let (Some((from, start)), Some(b), Some((_, h, history, offset))) = (self.bar_drag, self.bar_bounds.get(), self.thumb()) else { return };
        let total = history as f32 / (1.0 - h);
        let lines = ((y - from) / b.size.height * total).round() as i32;
        let want = (start - lines).clamp(0, history as i32);
        if want != offset as i32 {
            self.term.lock().scroll_display(Scroll::Delta(want - offset as i32));
            cx.notify();
        }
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
pub(crate) fn open_file(template: &str, file: &str, line: u32, col: Option<u32>) -> Result<(), String> {
    let Some((program, args)) = crate::filelinks::editor_argv(template, file, line, col) else { return Ok(()) };
    if std::env::var_os("GTPROTO_NO_OPEN").is_some() {
        crate::trace(&format!("file: open {program} {args:?} (not, GTPROTO_NO_OPEN)"));
        return Ok(());
    }
    // The app's open_at_line, its words too.
    let result = if !std::path::Path::new(file).is_file() {
        Err(format!("{file} is not a file"))
    } else {
        use std::os::windows::process::CommandExt;
        std::process::Command::new(&program).args(&args).creation_flags(0x0800_0000).spawn().map(|_| ()).map_err(|e| format!("could not run {program}: {e}"))
    };
    match &result {
        Ok(()) => crate::trace(&format!("file: opened {file}:{line}")),
        Err(why) => crate::trace(&format!("file: {why}")),
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn paint_grid(
    bounds: Bounds<Pixels>,
    term: &Term<Listener>,
    palette: &ColorPalette,
    sel_bg: Hsla,
    cell_veil: f32,
    font: &Font,
    font_size: Pixels,
    cell_w: Pixels,
    cell_h: Pixels,
    focused: bool,
    // The blink's off half: a focused cursor is not drawn.
    cursor_off: bool,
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
    if cell_veil > 0.0 {
        window.paint_quad(fill(bounds, Hsla { a: default_bg.a * cell_veil, ..default_bg }));
    }

    let origin = bounds.origin + Point::new(px(PAD), px(PAD));
    let offset = content.display_offset as i32;
    let rows = term.screen_lines();
    let cursor = content.cursor;
    let cursor_row = cursor.point.line.0 + offset;
    let show_cursor = cursor.shape != CursorShape::Hidden && cursor_row >= 0 && (cursor_row as usize) < rows && !(focused && cursor_off);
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
        // Bold in one of the first eight colours is drawn in its bright
        // twin, as xterm.js's drawBoldTextInBrightColors (on by default).
        let fg_colour = match cell.fg {
            Color::Named(n) if cell.flags.contains(Flags::BOLD) && (n as usize) < 8 => Color::Indexed(n as u8 + 8),
            Color::Indexed(i) if cell.flags.contains(Flags::BOLD) && i < 8 => Color::Indexed(i + 8),
            c => c,
        };
        let mut fg = palette.resolve(fg_colour, colors);
        let mut bg = palette.resolve(cell.bg, colors);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        // Readable against what is actually behind it, as the app's xterm
        // makes it (minimumContrastRatio 4.5). The cursor cell is left as it
        // is: it is the inverse of the theme by design. So are box, block
        // and Powerline glyphs, which xterm.js treats as background colour
        // (treatGlyphAsBackgroundColor): a black █ is a black square.
        let is_cursor_cell = show_cursor && focused && cursor.shape == CursorShape::Block && indexed.point == cursor.point;
        if !is_cursor_cell && !shape_glyph(cell.c) {
            fg = crate::contrast::for_paint(fg, bg);
        }
        if cell.flags.contains(Flags::DIM) {
            fg.a *= 0.5; // xterm.js's dim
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
        let drawn = crate::boxdraw::is_drawn(ch);
        let symbol = text_symbol(ch, cell.zerowidth().is_some_and(|z| z.contains(&'\u{FE0F}')));
        let joins = width == 1
            && !drawn
            && !symbol
            && line.last().is_some_and(|r| {
                !r.drawn && !r.symbol && r.col + r.cells == col && r.fg == fg && r.bold == bold && r.italic == italic
                    && r.underline == underline && r.strike == strike && r.cells == r.text.chars().count()
            });
        if joins {
            let r = line.last_mut().unwrap();
            r.text.push(ch);
            r.cells += 1;
        } else {
            line.push(Run { col, text: ch.to_string(), cells: width, fg, bold, italic, underline, strike, drawn, symbol });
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
        dump_screen(&runs, term, origin, cell_w, cell_h, window.scale_factor(), find_dump, link.map(|l| l.url.as_str()), belled, show_cursor);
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
            if r.drawn {
                let at = origin + Point::new(cell_w * r.col as f32, cell_h * row as f32);
                if let Some(c) = r.text.chars().next() {
                    crate::boxdraw::paint(window, c, Bounds::new(at, gpui::size(cell_w * r.cells as f32, cell_h)), r.fg, window.scale_factor());
                }
                continue;
            }
            let run = TextRun {
                len: r.text.len(),
                font: Font {
                    weight: if r.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                    style: if r.italic { FontStyle::Italic } else { FontStyle::Normal },
                    family: if r.symbol { "Segoe UI Symbol".into() } else { font.family.clone() },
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
    #[test]
    fn text_symbols_are_those_a_browser_draws_as_text() {
        for c in ['✔', '⚠', '☺', '✈', '❤', '☝'] {
            assert!(super::text_symbol(c, false), "{c:?}");
            assert!(!super::text_symbol(c, true), "{c:?} with U+FE0F is an emoji");
        }
        for c in ['😀', '✅', '⭐', '⚡', 'a', '©', '✗', '→', 'λ'] {
            assert!(!super::text_symbol(c, false), "{c:?}");
        }
    }

    #[test]
    fn shapes_are_left_out_of_the_contrast_rule_as_in_xterm() {
        for c in ['█', '─', '╬', '░', '\u{E0B0}'] {
            assert!(super::shape_glyph(c), "{c:?}");
        }
        for c in ['a', '✔', '⚠', ' '] {
            assert!(!super::shape_glyph(c), "{c:?}");
        }
    }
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
/// What ends a word for a double-click: xterm.js's default, which the app
/// keeps, so C:\\path\\file.txt:12 and a URL are one word, where
/// alacritty's own stops at the colon.
/// A symbol a browser draws as text, in the text's colour, not as a colour
/// emoji: Emoji, but not Emoji_Presentation (✔ ⚠ ☺ ✈), unless U+FE0F asks
/// for the emoji. The terminal font has none of these, and the system's
/// fallback would take the colour emoji font; the app's webview takes Segoe
/// UI Symbol. Below U+2000 (© ®) the terminal font has its own.
fn text_symbol(c: char, emoji_selector: bool) -> bool {
    use unicode_properties::emoji::{EmojiStatus, UnicodeEmoji};
    !emoji_selector && c as u32 >= 0x2000 && matches!(c.emoji_status(), EmojiStatus::EmojiOther | EmojiStatus::EmojiModifierBase)
}

/// Glyphs xterm.js paints as shapes and leaves out of its contrast rule:
/// box drawing and blocks (U+2500-259F) and Powerline's (U+E0A4-E0D6).
fn shape_glyph(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F | 0xE0A4..=0xE0D6)
}

const WORD_SEPARATORS: &str = " ()[]{}',\"`";

/// The modifier bits a mouse report carries, as xterm's: Shift 4, Alt 8,
/// Ctrl 16.
fn mods_bits(m: &gpui::Modifiers) -> u8 {
    (if m.shift { 4 } else { 0 }) | (if m.alt { 8 } else { 0 }) | (if m.control { 16 } else { 0 })
}
