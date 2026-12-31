//! A one-line text field, as an HTML `<input type="text">` behaves in the
//! app: a caret, a selection, the keyboard's editing keys (arrows, Home and
//! End, with Shift to select and Ctrl a word at a time; Backspace and
//! Delete, Ctrl for a word; Ctrl+A, C, X, V, Z), and the mouse (click to
//! place the caret, drag or Shift+click to select, double-click a word,
//! triple-click everything).
//!
//! Keys still come through the window's own handler, as everything else in
//! the prototype does: it hands a field the keys while the field is being
//! typed in, and keeps Enter, Esc, Tab and Up and Down for itself (`Key::Not`).
//! The field is drawn by [`Field::element`], which remembers where it put
//! the text so that a click can be turned back into a place in it.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    fill, point, px, relative, size, App, Bounds, ContentMask, Element, ElementId, GlobalElementId, Hsla,
    Keystroke, LayoutId, Pixels, Point, ShapedLine, SharedString, Style, TextRun, Window,
};
use unicode_segmentation::UnicodeSegmentation;

/// What a key did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// The text changed.
    Edited,
    /// Only the caret or the selection moved (or a copy was made).
    Moved,
    /// Not a field's key: Enter, Esc, Tab, Up and Down, a shortcut. The
    /// caller decides.
    Not,
}

/// Where a field reads and writes the clipboard: the app's, or a test's.
pub trait Clip {
    fn read(&mut self) -> Option<String>;
    fn write(&mut self, text: String);
}

impl Clip for App {
    fn read(&mut self) -> Option<String> {
        self.read_from_clipboard().and_then(|c| c.text())
    }
    fn write(&mut self, text: String) {
        self.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }
}

/// The app's clipboard, as a field wants it.
pub fn clip(cx: &mut App) -> &mut dyn Clip {
    cx
}

/// Where the text was last drawn, for the mouse.
#[derive(Default)]
struct Painted {
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// How far the text is scrolled left, to keep the caret in view.
    scroll: Pixels,
}

#[derive(Clone)]
pub struct Field {
    text: String,
    /// Where a selection started; the caret is its other end. Equal when
    /// nothing is selected. Byte offsets, on grapheme boundaries.
    anchor: usize,
    caret: usize,
    painted: Rc<RefCell<Painted>>,
    /// A mouse button is down on the field: moving selects.
    held: bool,
    /// Undo, as an input's: the text and caret before each edit.
    undo: Vec<(String, usize, usize)>,
    redo: Vec<(String, usize, usize)>,
    /// Shown as dots, as a password input is.
    mask: bool,
}

impl Default for Field {
    fn default() -> Self {
        Field::new("")
    }
}

impl std::fmt::Debug for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Field({:?}, {}..{})", self.text, self.anchor, self.caret)
    }
}

/// An input's value has no line breaks: pasted ones are dropped, as the
/// browser's value sanitising does.
fn one_line(text: &str) -> String {
    text.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Field {
    /// A field holding `text`, the caret at its end.
    pub fn new(text: impl Into<String>) -> Self {
        let text = one_line(&text.into());
        let end = text.len();
        Field { text, anchor: end, caret: end, painted: Rc::default(), held: false, undo: Vec::new(), redo: Vec::new(), mask: false }
    }

    /// A field holding `text`, all of it selected, as `input.select()`:
    /// the first key typed replaces it.
    pub fn selected(text: impl Into<String>) -> Self {
        let mut f = Field::new(text);
        f.anchor = 0;
        f
    }

    /// Shown as dots, as a password input.
    pub fn masked(mut self) -> Self {
        self.mask = true;
        self
    }

    const DOT: char = '\u{2022}';

    /// What is drawn: the text, or a dot for each character of it.
    fn shown(&self) -> String {
        if self.mask {
            std::iter::repeat_n(Self::DOT, self.text.chars().count()).collect()
        } else {
            self.text.clone()
        }
    }

    /// A place in the text as a place in what is drawn, and back.
    fn to_shown(&self, i: usize) -> usize {
        if self.mask {
            self.text[..i].chars().count() * Self::DOT.len_utf8()
        } else {
            i
        }
    }

    fn from_shown(&self, i: usize) -> usize {
        if self.mask {
            self.text.char_indices().nth(i / Self::DOT.len_utf8()).map(|(b, _)| b).unwrap_or(self.text.len())
        } else {
            i
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[cfg(test)]
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selection, start to end (empty when there is none).
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    #[cfg(test)]
    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Replace everything, the caret at the end.
    pub fn set(&mut self, text: impl Into<String>) {
        self.remember();
        self.text = one_line(&text.into());
        self.anchor = self.text.len();
        self.caret = self.anchor;
    }

    pub fn clear(&mut self) {
        self.set("");
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    fn remember(&mut self) {
        if self.undo.last().is_none_or(|(t, _, _)| *t != self.text) {
            self.undo.push((self.text.clone(), self.anchor, self.caret));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
    }

    /// Put `s` in place of the selection (typing, pasting).
    pub fn insert(&mut self, s: &str) {
        let s = one_line(s);
        let r = self.selection();
        if s.is_empty() && r.is_empty() {
            return;
        }
        self.remember();
        self.text.replace_range(r.clone(), &s);
        self.caret = r.start + s.len();
        self.anchor = self.caret;
    }

    fn prev(&self, at: usize) -> usize {
        self.text.grapheme_indices(true).rev().find_map(|(i, _)| (i < at).then_some(i)).unwrap_or(0)
    }

    fn next(&self, at: usize) -> usize {
        self.text.grapheme_indices(true).find_map(|(i, _)| (i > at).then_some(i)).unwrap_or(self.text.len())
    }

    /// Ctrl+Left: back over spaces, then to the start of the word, as a
    /// Windows input moves.
    fn prev_word(&self, at: usize) -> usize {
        let before: Vec<(usize, char)> = self.text[..at].char_indices().collect();
        let mut i = before.len();
        while i > 0 && before[i - 1].1.is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let kind = word_char(before[i - 1].1);
            while i > 0 && !before[i - 1].1.is_whitespace() && word_char(before[i - 1].1) == kind {
                i -= 1;
            }
        }
        before.get(i).map(|(b, _)| *b).unwrap_or(at)
    }

    /// Ctrl+Right: past the word, then past the spaces after it, to the
    /// next word's start, as a Windows input moves.
    fn next_word(&self, at: usize) -> usize {
        let after: Vec<(usize, char)> = self.text[at..].char_indices().map(|(i, c)| (at + i, c)).collect();
        let mut i = 0;
        if let Some((_, c)) = after.first() {
            if !c.is_whitespace() {
                let kind = word_char(*c);
                while i < after.len() && !after[i].1.is_whitespace() && word_char(after[i].1) == kind {
                    i += 1;
                }
            }
        }
        while i < after.len() && after[i].1.is_whitespace() {
            i += 1;
        }
        after.get(i).map(|(b, _)| *b).unwrap_or(self.text.len())
    }

    /// The word around `at`, for a double-click.
    fn word_at(&self, at: usize) -> Range<usize> {
        let mut start = at;
        let mut end = at;
        let ch = self.text[at..].chars().next().or_else(|| self.text[..at].chars().next_back());
        let Some(ch) = ch else { return at..at };
        let same = |c: char| if word_char(ch) { word_char(c) } else if ch.is_whitespace() { c.is_whitespace() } else { !word_char(c) && !c.is_whitespace() };
        for (i, c) in self.text[..at].char_indices().rev() {
            if !same(c) {
                break;
            }
            start = i;
        }
        for (i, c) in self.text[at..].char_indices() {
            if !same(c) {
                break;
            }
            end = at + i + c.len_utf8();
        }
        start..end
    }

    fn go(&mut self, to: usize, extend: bool) {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
    }

    /// A key, while this field is being typed in.
    pub fn key(&mut self, k: &Keystroke, clip: &mut dyn Clip) -> Key {
        let m = k.modifiers;
        let (ctrl, shift, alt) = (m.control, m.shift, m.alt);
        // Ctrl+Alt is AltGr on Windows: it types.
        let altgr = ctrl && alt;
        let sel = self.selection();
        match k.key.as_str() {
            "left" if !alt => {
                let to = if ctrl { self.prev_word(self.caret) } else if !shift && !sel.is_empty() { sel.start } else { self.prev(self.caret) };
                self.go(to, shift);
                Key::Moved
            }
            "right" if !alt => {
                let to = if ctrl { self.next_word(self.caret) } else if !shift && !sel.is_empty() { sel.end } else { self.next(self.caret) };
                self.go(to, shift);
                Key::Moved
            }
            "home" if !alt => {
                self.go(0, shift);
                Key::Moved
            }
            "end" if !alt => {
                self.go(self.text.len(), shift);
                Key::Moved
            }
            "backspace" if !alt => {
                if sel.is_empty() {
                    if self.caret == 0 {
                        return Key::Moved;
                    }
                    self.anchor = if ctrl { self.prev_word(self.caret) } else { self.prev(self.caret) };
                }
                self.insert("");
                Key::Edited
            }
            "delete" if !alt => {
                if sel.is_empty() {
                    if self.caret == self.text.len() {
                        return Key::Moved;
                    }
                    self.anchor = if ctrl { self.next_word(self.caret) } else { self.next(self.caret) };
                }
                self.insert("");
                Key::Edited
            }
            "a" if ctrl && !alt && !shift => {
                self.select_all();
                Key::Moved
            }
            "c" | "insert" if ctrl && !alt && !shift => {
                if !sel.is_empty() {
                    clip.write(self.text[sel].to_string());
                }
                Key::Moved
            }
            "x" if ctrl && !alt && !shift => {
                if sel.is_empty() {
                    return Key::Moved;
                }
                clip.write(self.text[sel].to_string());
                self.insert("");
                Key::Edited
            }
            "v" if ctrl && !alt && !shift => self.paste(clip),
            "insert" if shift && !ctrl && !alt => self.paste(clip),
            "z" if ctrl && !alt && !shift => self.undo(),
            "y" if ctrl && !alt && !shift => self.redo(),
            "z" if ctrl && !alt && shift => self.redo(),
            "enter" | "escape" | "tab" | "up" | "down" | "pageup" | "pagedown" => Key::Not,
            _ if (!ctrl && !alt) || altgr => match k.key_char.as_deref() {
                Some(c) if !c.is_empty() && !c.chars().any(char::is_control) => {
                    self.insert(c);
                    Key::Edited
                }
                _ => Key::Not,
            },
            _ => Key::Not,
        }
    }

    fn paste(&mut self, clip: &mut dyn Clip) -> Key {
        match clip.read() {
            Some(t) if !one_line(&t).is_empty() || !self.selection().is_empty() => {
                self.insert(&t);
                Key::Edited
            }
            _ => Key::Moved,
        }
    }

    fn undo(&mut self) -> Key {
        let Some((t, a, c)) = self.undo.pop() else { return Key::Moved };
        self.redo.push((std::mem::replace(&mut self.text, t), self.anchor, self.caret));
        (self.anchor, self.caret) = (a, c);
        Key::Edited
    }

    fn redo(&mut self) -> Key {
        let Some((t, a, c)) = self.redo.pop() else { return Key::Moved };
        self.undo.push((std::mem::replace(&mut self.text, t), self.anchor, self.caret));
        (self.anchor, self.caret) = (a, c);
        Key::Edited
    }

    // ── the mouse ─────────────────────────────────────────────────────

    /// The place in the text nearest a point in the window, from where it
    /// was last drawn.
    pub fn index_at(&self, at: Point<Pixels>) -> usize {
        let p = self.painted.borrow();
        let (Some(line), Some(b)) = (p.line.as_ref(), p.bounds) else { return self.caret };
        let shown = self.shown();
        if line.text.as_ref() != shown {
            return self.caret;
        }
        self.from_shown(line.closest_index_for_x(at.x - b.left() + p.scroll).min(shown.len()))
    }

    /// A press: place the caret (Shift: extend the selection), a second
    /// press in a row selects a word, a third everything.
    pub fn press(&mut self, at: Point<Pixels>, shift: bool, clicks: usize) {
        let i = self.index_at(at);
        self.held = true;
        match clicks {
            2 => {
                let w = self.word_at(i);
                (self.anchor, self.caret) = (w.start, w.end);
            }
            n if n >= 3 => self.select_all(),
            _ => self.go(i, shift),
        }
    }

    /// The pointer moving while pressed: the selection follows it.
    pub fn drag(&mut self, at: Point<Pixels>) -> bool {
        if !self.held {
            return false;
        }
        let i = self.index_at(at);
        let moved = i != self.caret;
        self.caret = i;
        moved
    }

    pub fn release(&mut self) {
        self.held = false;
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// The text as an element: the selection behind it, the caret when
    /// `caret` (the field has the keyboard and the blink is on), and the
    /// placeholder, dimmed, while it is empty. Text style (font, size,
    /// colour) comes from the element it sits in.
    pub fn element(&self, placeholder: impl Into<SharedString>, caret: bool, look: Look) -> FieldText {
        let sel = self.selection();
        FieldText {
            text: self.shown().into(),
            placeholder: placeholder.into(),
            caret: caret.then_some(self.to_shown(self.caret)),
            selection: self.to_shown(sel.start)..self.to_shown(sel.end),
            look,
            painted: self.painted.clone(),
        }
    }
}

/// The field's colours.
#[derive(Clone, Copy)]
pub struct Look {
    pub placeholder: Hsla,
    pub selection: Hsla,
    pub caret: Hsla,
}

pub struct FieldText {
    text: SharedString,
    placeholder: SharedString,
    caret: Option<usize>,
    selection: Range<usize>,
    look: Look,
    painted: Rc<RefCell<Painted>>,
}

pub struct Prepaint {
    line: ShapedLine,
    scroll: Pixels,
}

impl Element for FieldText {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        style.min_size.width = px(8.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, _cx: &mut App) -> Prepaint {
        let style = window.text_style();
        let empty = self.text.is_empty();
        let shown = if empty { self.placeholder.clone() } else { self.text.clone() };
        let color = if empty { self.look.placeholder } else { style.color };
        let run = TextRun { len: shown.len(), font: style.font(), color, background_color: None, underline: None, strikethrough: None };
        let size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(shown, size, &[run], None);
        // Keep the caret in view, as an input scrolls its text.
        let mut scroll = self.painted.borrow().scroll;
        if empty {
            scroll = px(0.0);
        } else if let Some(c) = self.caret {
            let x = line.x_for_index(c);
            let w = bounds.size.width - px(2.0);
            if x - scroll > w {
                scroll = x - w;
            }
            if x < scroll {
                scroll = x;
            }
            scroll = scroll.min((line.width - w).max(px(0.0))).max(px(0.0));
        }
        Prepaint { line, scroll }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), pre: &mut Prepaint, window: &mut Window, cx: &mut App) {
        let line_height = window.line_height();
        let origin = point(bounds.left() - pre.scroll, bounds.top());
        let empty = self.text.is_empty();
        window.with_content_mask(Some(ContentMask { bounds: Bounds::new(bounds.origin, size(bounds.size.width + px(2.0), bounds.size.height)) }), |window| {
            if !empty && !self.selection.is_empty() {
                let a = pre.line.x_for_index(self.selection.start);
                let b = pre.line.x_for_index(self.selection.end);
                window.paint_quad(fill(Bounds::from_corners(point(origin.x + a, bounds.top()), point(origin.x + b, bounds.bottom())), self.look.selection));
            }
            let _ = pre.line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
            if let Some(c) = self.caret {
                let x = if empty { px(0.0) } else { pre.line.x_for_index(c) };
                window.paint_quad(fill(Bounds::new(point(origin.x + x, bounds.top() + px(1.0)), size(px(1.0), bounds.size.height - px(2.0))), self.look.caret));
            }
        });
        let mut p = self.painted.borrow_mut();
        p.scroll = pre.scroll;
        p.bounds = Some(bounds);
        p.line = (!empty).then(|| pre.line.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Board(Option<String>);
    impl Clip for Board {
        fn read(&mut self) -> Option<String> {
            self.0.clone()
        }
        fn write(&mut self, text: String) {
            self.0 = Some(text);
        }
    }

    fn k(s: &str) -> Keystroke {
        let mut ks = Keystroke::parse(Box::leak(s.to_string().into_boxed_str())).unwrap();
        if ks.key_char.is_none() && ks.key.chars().count() == 1 && !ks.modifiers.control && !ks.modifiers.alt {
            ks.key_char = Some(if ks.modifiers.shift { ks.key.to_uppercase() } else { ks.key.clone() });
        }
        if ks.key == "space" && !ks.modifiers.control {
            ks.key_char = Some(" ".into());
        }
        ks
    }

    fn typed(f: &mut Field, keys: &str) {
        let mut b = Board::default();
        for key in keys.split_whitespace() {
            f.key(&k(key), &mut b);
        }
    }

    #[test]
    fn selected_text_is_replaced_by_the_first_key() {
        let mut f = Field::selected("Build server");
        typed(&mut f, "w e b");
        assert_eq!(f.text(), "web");
        assert_eq!(f.caret(), 3);
    }

    #[test]
    fn an_arrow_keeps_a_selected_name_and_goes_to_its_end() {
        let mut f = Field::selected("Build server");
        typed(&mut f, "right x");
        assert_eq!(f.text(), "Build serverx");
        let mut f = Field::selected("Build server");
        typed(&mut f, "left x");
        assert_eq!(f.text(), "xBuild server");
    }

    #[test]
    fn typing_goes_in_at_the_caret() {
        let mut f = Field::new("ac");
        typed(&mut f, "left b");
        assert_eq!(f.text(), "abc");
        typed(&mut f, "home space");
        assert_eq!(f.text(), " abc");
        typed(&mut f, "end delete backspace");
        assert_eq!(f.text(), " ab");
    }

    #[test]
    fn shift_selects_and_typing_replaces_it() {
        let mut f = Field::new("hello world");
        typed(&mut f, "shift-left shift-left shift-left");
        assert_eq!(f.selected_text(), "rld");
        typed(&mut f, "X");
        assert_eq!(f.text(), "hello woX");
    }

    #[test]
    fn ctrl_moves_and_deletes_by_words() {
        let mut f = Field::new("git log --oneline");
        typed(&mut f, "ctrl-left");
        assert_eq!(f.caret(), "git log --".len());
        typed(&mut f, "ctrl-left");
        assert_eq!(f.caret(), "git log ".len());
        typed(&mut f, "ctrl-left ctrl-left");
        assert_eq!(f.caret(), 0);
        typed(&mut f, "ctrl-right");
        assert_eq!(f.caret(), "git ".len());
        let mut f = Field::new("git log --oneline");
        typed(&mut f, "ctrl-backspace");
        assert_eq!(f.text(), "git log --");
        typed(&mut f, "ctrl-backspace ctrl-backspace");
        assert_eq!(f.text(), "git ");
        typed(&mut f, "home ctrl-delete");
        assert_eq!(f.text(), "");
    }

    #[test]
    fn copy_cut_and_paste_use_the_clipboard() {
        let mut b = Board::default();
        let mut f = Field::new("one two");
        f.key(&k("ctrl-a"), &mut b);
        f.key(&k("ctrl-c"), &mut b);
        assert_eq!(b.0.as_deref(), Some("one two"));
        assert_eq!(f.text(), "one two");
        f.key(&k("ctrl-left"), &mut b);
        f.key(&k("shift-end"), &mut b);
        assert_eq!(f.key(&k("ctrl-x"), &mut b), Key::Edited);
        assert_eq!(f.text(), "one ");
        assert_eq!(b.0.as_deref(), Some("two"));
        b.0 = Some("a\r\nb".into());
        f.key(&k("home"), &mut b);
        f.key(&k("ctrl-v"), &mut b);
        assert_eq!(f.text(), "abone ");
    }

    #[test]
    fn undo_and_redo() {
        let mut f = Field::new("");
        typed(&mut f, "a b");
        typed(&mut f, "ctrl-z");
        assert_eq!(f.text(), "a");
        typed(&mut f, "ctrl-y");
        assert_eq!(f.text(), "ab");
    }

    #[test]
    fn keys_a_field_does_not_take_go_back() {
        let mut b = Board::default();
        let mut f = Field::new("x");
        for key in ["enter", "escape", "tab", "up", "down", "ctrl-shift-t", "f11"] {
            assert_eq!(f.key(&k(key), &mut b), Key::Not, "{key}");
        }
        assert_eq!(f.text(), "x");
    }

    #[test]
    fn altgr_types() {
        let mut b = Board::default();
        let mut f = Field::new("");
        let mut ks = k("ctrl-alt-q");
        ks.key_char = Some("@".into());
        assert_eq!(f.key(&ks, &mut b), Key::Edited);
        assert_eq!(f.text(), "@");
    }

    #[test]
    fn a_double_click_takes_the_word() {
        let f = Field::new("cd C:\\src\\app");
        assert_eq!(&f.text[f.word_at(3)], "C");
        assert_eq!(&f.text[f.word_at(4)], ":\\");
        assert_eq!(&f.text[f.word_at(0)], "cd");
        assert_eq!(&f.text[f.word_at(11)], "app");
    }

    #[test]
    fn a_masked_field_maps_dots_to_its_text() {
        let mut f = Field::new("sk-é1").masked();
        assert_eq!(f.shown(), "\u{2022}".repeat(5));
        assert_eq!(f.to_shown(f.text.len()), 15);
        assert_eq!(f.from_shown(9), "sk-".len());
        typed(&mut f, "backspace");
        assert_eq!(f.text(), "sk-é");
    }

    #[test]
    fn graphemes_move_whole() {
        let mut f = Field::new("e\u{301}x");
        typed(&mut f, "left left");
        assert_eq!(f.caret(), 0);
        typed(&mut f, "delete");
        assert_eq!(f.text(), "x");
    }
}
