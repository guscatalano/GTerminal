//! Telling someone a thing exists at the moment they need it, and never
//! nagging: the app's hints.ts and firstrun.ts, ported with every case of
//! tests/hints.mjs and tests/firstrun.mjs. Where each is shown is the
//! window's business (term.rs, main.rs); whether, and what it says, is here.

/// A drag over a pane, as it ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gesture {
    /// A program is reading the mouse, so the drag was its.
    pub tracking: bool,
    /// A drag rather than a click.
    pub dragged: bool,
    pub shift: bool,
    /// Anything ended up selected.
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub shown: u64,
    /// A shift-drag has worked: never again.
    pub learned: bool,
}

/// Twice: the first lands mid-task; a third would be nagging.
pub const SHIFT_HINT_LIMIT: u64 = 2;

pub fn should_offer_shift_hint(g: Gesture, m: Memory) -> bool {
    g.tracking && g.dragged && !g.shift && !g.selected && !m.learned && m.shown < SHIFT_HINT_LIMIT
}

pub fn shift_hint_learned(g: Gesture) -> bool {
    g.tracking && g.shift && g.selected
}

pub const SHIFT_HINT_TEXT: &str = "This program is using the mouse, so the drag went to it. Try holding Shift to select — then Ctrl+Shift+C to copy.";

pub const RIGHT_CLICK_MENU_NOTE: &str = "Shift+right-click for the menu";

/// What the console's right button just copied: a count and the first
/// line, so it can be recognised without reprinting it.
pub fn copied_note(text: &str) -> String {
    let lines: Vec<&str> = text.split("\r\n").flat_map(|l| l.split(['\r', '\n'])).collect();
    let n = text.encode_utf16().count();
    let chars = format!("{n} character{}", if n == 1 { "" } else { "s" });
    let what = if lines.len() > 1 {
        format!("Copied {} lines, {chars}", lines.len())
    } else {
        let one = lines[0].trim();
        let shown = if one.chars().count() > 40 { format!("{}…", one.chars().take(40).collect::<String>()) } else { one.to_string() };
        format!("Copied {chars}: {shown}")
    };
    format!("{what} · {RIGHT_CLICK_MENU_NOTE}")
}

pub const MOUSE_SELECTION_NOTE: &str = "Nothing selected — this program is using the mouse. Shift+drag to select.";

pub fn menu_explains_missing_copy(has_selection: bool, tracking: bool) -> bool {
    !has_selection && tracking
}

pub const NO_FAILURES_NOTE: &str = "No failed commands in this scrollback — nothing marked as having exited non-zero.";

/// The themes suggestion: once, and only to a brand new install.
pub fn should_suggest_themes(shown: bool, fresh: bool) -> bool {
    !shown && fresh
}

pub const THEMES_TITLE: &str = "This one is deliberately plain";
pub const THEMES_NOTE: &str = "GTerminal starts with a flat background and nothing in the way. There are eighty other themes in settings if you want one — several of them paint the window behind your text. You will not be asked again.";
pub const SHORTCUTS_HINT: &str = "New: every keyboard shortcut lives here — click, or press Ctrl+Shift+/ or F1.";

#[cfg(test)]
mod tests {
    use super::*;

    const EATEN: Gesture = Gesture { tracking: true, dragged: true, shift: false, selected: false };
    const FRESH: Memory = Memory { shown: 0, learned: false };

    #[test]
    fn the_shift_hint_is_offered_as_the_apps() {
        assert!(should_offer_shift_hint(EATEN, FRESH), "a drag eaten by the program earns the hint");
        assert!(!should_offer_shift_hint(Gesture { tracking: false, ..EATEN }, FRESH), "no program holding the mouse, nothing to explain");
        assert!(!should_offer_shift_hint(Gesture { dragged: false, ..EATEN }, FRESH), "a click is a click");
        assert!(!should_offer_shift_hint(Gesture { shift: true, ..EATEN }, FRESH), "shift held: they know");
        assert!(!should_offer_shift_hint(Gesture { selected: true, ..EATEN }, FRESH), "something was selected");
        assert!(!should_offer_shift_hint(EATEN, Memory { shown: 0, learned: true }), "learned");
        assert!(should_offer_shift_hint(EATEN, Memory { shown: SHIFT_HINT_LIMIT - 1, learned: false }), "still offered on the last allowed showing");
        assert!(!should_offer_shift_hint(EATEN, Memory { shown: SHIFT_HINT_LIMIT, learned: false }));
        assert!(!should_offer_shift_hint(EATEN, Memory { shown: 99, learned: false }));
        assert!(shift_hint_learned(Gesture { shift: true, selected: true, ..EATEN }));
        assert!(!shift_hint_learned(Gesture { shift: true, selected: false, ..EATEN }));
        assert!(!shift_hint_learned(Gesture { tracking: false, shift: true, selected: true, ..EATEN }));
    }

    #[test]
    fn the_words_are_the_apps() {
        assert!(SHIFT_HINT_TEXT.contains("using the mouse"));
        assert!(SHIFT_HINT_TEXT.contains("Shift"));
        assert!(SHIFT_HINT_TEXT.contains("Ctrl+Shift+C"));
        assert!(SHIFT_HINT_TEXT.contains(" Try "));
        assert!(!SHIFT_HINT_TEXT.starts_with("Hold Shift"));
        assert!(MOUSE_SELECTION_NOTE.starts_with("Nothing selected"));
        assert!(MOUSE_SELECTION_NOTE.contains("using the mouse"));
        assert!(MOUSE_SELECTION_NOTE.contains("Shift+drag"));
        assert_ne!(MOUSE_SELECTION_NOTE, SHIFT_HINT_TEXT);
        assert!(RIGHT_CLICK_MENU_NOTE.contains("Shift"));
    }

    #[test]
    fn the_copied_note_reads_as_the_apps() {
        let tail = |s: &str| format!("{s} · {RIGHT_CLICK_MENU_NOTE}");
        assert_eq!(copied_note("hello world"), tail("Copied 11 characters: hello world"));
        assert_eq!(copied_note("x"), tail("Copied 1 character: x"));
        assert_eq!(copied_note("a\nb\nc"), tail("Copied 3 lines, 5 characters"));
        assert_eq!(copied_note("a\r\nb"), tail("Copied 2 lines, 4 characters"));
        let long = "y".repeat(60);
        assert_eq!(copied_note(&long), tail(&format!("Copied 60 characters: {}…", "y".repeat(40))));
        assert!(copied_note("x").ends_with(RIGHT_CLICK_MENU_NOTE));
    }

    #[test]
    fn the_menu_explains_only_when_both_are_true() {
        assert!(menu_explains_missing_copy(false, true));
        assert!(!menu_explains_missing_copy(false, false));
        assert!(!menu_explains_missing_copy(true, true));
        assert!(!menu_explains_missing_copy(true, false));
    }

    #[test]
    fn themes_are_suggested_once_to_a_new_install() {
        assert!(should_suggest_themes(false, true), "a brand new install is told once");
        assert!(!should_suggest_themes(true, true), "and never again after that");
        assert!(!should_suggest_themes(false, false), "an existing install is not told");
        assert!(!should_suggest_themes(true, false));
    }
}
