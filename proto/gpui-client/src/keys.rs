//! Which keys the window claims before the shell sees them: the app's rules
//! (src/keys.ts), kept as plain functions so they can be tested without a
//! window, and so the two clients cannot drift apart unnoticed.

use std::time::{Duration, Instant};

/// A key press, reduced to what the rules look at.
#[derive(Clone, Copy, Debug, Default)]
pub struct Press<'a> {
    /// gpui's key name, lower case: "v", "pageup", "w".
    pub key: &'a str,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// The key is being held and this is a repeat.
    pub held: bool,
}

/// The state the rules depend on.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// A full-screen program (vim, less, htop) owns the screen. Those have
    /// their own meanings for Ctrl+V and friends, so nothing is taken there.
    pub alternate: bool,
    /// The `ctrl_v_paste` setting: true unless turned off.
    pub ctrl_v_paste: bool,
    /// The `ctrl_f_find` setting: plain Ctrl+F opens find as well as
    /// Ctrl+Shift+F, outside full-screen programs (where it pages forward).
    pub ctrl_f_find: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Paste,
    /// Open the find bar.
    Find,
    ScrollUp,
    ScrollDown,
    /// Ctrl+Shift+Up / Down: the prompt above or below the top of the view.
    PromptUp,
    PromptDown,
    /// Ctrl+Shift+E: back through the commands that failed.
    FailureBack,
    /// Claimed, and nothing happens: the repeats of a held key whose first
    /// press already acted. The shell must not see them either.
    Swallow,
    /// The shell gets the key.
    Pass,
}

pub fn route(p: Press, cx: Context) -> Action {
    let only_ctrl = p.ctrl && !p.shift && !p.alt;
    let ctrl_shift = p.ctrl && p.shift && !p.alt;
    let claimed = match p.key {
        // The app's rule: Ctrl+Shift+C copies, and Ctrl+C is always ^C, a
        // selection or not - an interrupt is never taken for a copy.
        "c" if ctrl_shift => Action::Copy,
        "v" if ctrl_shift => Action::Paste,
        // The Windows console's own: Shift+Insert pastes, Ctrl+Insert
        // copies, as the app's (xterm.js leaves both to the window).
        "insert" if p.shift && !p.ctrl && !p.alt => Action::Paste,
        "insert" if only_ctrl => Action::Copy,
        // Plain Ctrl+V only when the setting is on, and never over a
        // full-screen program: vim's visual block, readline's quoted insert.
        "v" if only_ctrl && cx.ctrl_v_paste && !cx.alternate => Action::Paste,
        // Shift alone: Ctrl+Shift+PageUp and friends belong to programs.
        "pageup" if p.shift && !p.ctrl && !p.alt => Action::ScrollUp,
        "pagedown" if p.shift && !p.ctrl && !p.alt => Action::ScrollDown,
        // Prompts are a shell's, so over a full-screen program these are
        // its keys: there is no scrollback of commands to walk there.
        "up" if ctrl_shift && !cx.alternate => Action::PromptUp,
        "down" if ctrl_shift && !cx.alternate => Action::PromptDown,
        "e" if ctrl_shift && !cx.alternate => Action::FailureBack,
        "f" if ctrl_shift => Action::Find,
        "f" if only_ctrl && cx.ctrl_f_find && !cx.alternate => Action::Find,
        _ => Action::Pass,
    };
    // Windows repeats a held key every few tens of milliseconds. Pasting and
    // copying are one-shot, so a repeat would paste the clipboard again -
    // the double paste nobody can reproduce on purpose, because it depends
    // on how long the key was down. Scrolling is meant to repeat.
    match claimed {
        Action::Copy | Action::Paste | Action::Find if p.held => Action::Swallow,
        a => a,
    }
}

/// Closing a tab from the keyboard takes two presses of Ctrl+Shift+W within
/// two seconds, on the same tab: one press is too easy to make by accident,
/// and the button asks for two clicks for the same reason.
#[derive(Default)]
pub struct CloseTwice {
    armed: Option<(u32, Instant)>,
}

pub const CLOSE_WINDOW: Duration = Duration::from_secs(2);

impl CloseTwice {
    /// True when this press should close `id`; false when it only arms.
    pub fn press(&mut self, id: u32, now: Instant) -> bool {
        match self.armed {
            Some((armed, at)) if armed == id && now.duration_since(at) < CLOSE_WINDOW => {
                self.armed = None;
                true
            }
            _ => {
                self.armed = Some((id, now));
                false
            }
        }
    }

    /// The tab waiting for its second press, if the window has not passed.
    pub fn armed(&self, now: Instant) -> Option<u32> {
        self.armed.filter(|(_, at)| now.duration_since(*at) < CLOSE_WINDOW).map(|(id, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL: Context = Context { alternate: false, ctrl_v_paste: true, ctrl_f_find: true };

    fn ctrl(key: &str) -> Press<'_> {
        Press { key, ctrl: true, ..Default::default() }
    }
    fn ctrl_shift(key: &str) -> Press<'_> {
        Press { key, ctrl: true, shift: true, ..Default::default() }
    }

    #[test]
    fn ctrl_v_pastes_in_a_shell() {
        assert_eq!(route(ctrl("v"), SHELL), Action::Paste);
    }

    #[test]
    fn ctrl_v_is_left_to_full_screen_programs() {
        assert_eq!(route(ctrl("v"), Context { alternate: true, ..SHELL }), Action::Pass);
    }

    #[test]
    fn ctrl_v_obeys_the_setting() {
        assert_eq!(route(ctrl("v"), Context { ctrl_v_paste: false, ..SHELL }), Action::Pass);
    }

    #[test]
    fn ctrl_shift_v_always_pastes() {
        let vim_no_setting = Context { alternate: true, ctrl_v_paste: false, ..SHELL };
        assert_eq!(route(ctrl_shift("v"), vim_no_setting), Action::Paste);
    }

    #[test]
    fn ctrl_alt_v_is_not_a_paste() {
        // Ctrl+Alt is AltGr on many layouts.
        let p = Press { alt: true, ..ctrl("v") };
        assert_eq!(route(p, SHELL), Action::Pass);
    }

    #[test]
    fn held_paste_pastes_once() {
        assert_eq!(route(Press { held: true, ..ctrl("v") }, SHELL), Action::Swallow);
        assert_eq!(route(Press { held: true, ..ctrl_shift("v") }, SHELL), Action::Swallow);
    }

    #[test]
    fn a_held_key_the_window_does_not_claim_still_reaches_the_shell() {
        let vim = Context { alternate: true, ..SHELL };
        assert_eq!(route(Press { held: true, ..ctrl("v") }, vim), Action::Pass);
    }

    #[test]
    fn the_insert_keys_paste_and_copy() {
        let shift_insert = Press { key: "insert", shift: true, ..Default::default() };
        assert_eq!(route(shift_insert, SHELL), Action::Paste);
        assert_eq!(route(ctrl("insert"), SHELL), Action::Copy);
    }

    #[test]
    fn ctrl_c_interrupts_even_with_a_selection() {
        assert_eq!(route(ctrl("c"), SHELL), Action::Pass);
        assert_eq!(route(ctrl_shift("c"), SHELL), Action::Copy);
    }

    #[test]
    fn shift_page_keys_scroll_and_repeat() {
        let up = Press { key: "pageup", shift: true, ..Default::default() };
        assert_eq!(route(up, SHELL), Action::ScrollUp);
        assert_eq!(route(Press { held: true, ..up }, SHELL), Action::ScrollUp);
        // Even over a full-screen program: plain PageUp is the program's.
        assert_eq!(route(up, Context { alternate: true, ..SHELL }), Action::ScrollUp);
        let down = Press { key: "pagedown", shift: true, ..Default::default() };
        assert_eq!(route(down, SHELL), Action::ScrollDown);
    }

    #[test]
    fn page_keys_with_more_held_go_to_the_program() {
        assert_eq!(route(Press { key: "pageup", ..Default::default() }, SHELL), Action::Pass);
        assert_eq!(route(ctrl_shift("pageup"), SHELL), Action::Pass);
        let alt = Press { key: "pagedown", shift: true, alt: true, ..Default::default() };
        assert_eq!(route(alt, SHELL), Action::Pass);
    }

    #[test]
    fn prompt_and_failure_keys() {
        assert_eq!(route(ctrl_shift("up"), SHELL), Action::PromptUp);
        assert_eq!(route(ctrl_shift("down"), SHELL), Action::PromptDown);
        assert_eq!(route(ctrl_shift("e"), SHELL), Action::FailureBack);
        // Held, they keep walking.
        assert_eq!(route(Press { held: true, ..ctrl_shift("up") }, SHELL), Action::PromptUp);
        // Plain Ctrl+Up is word movement in a shell; Ctrl+E is end of line.
        assert_eq!(route(ctrl("up"), SHELL), Action::Pass);
        assert_eq!(route(ctrl("e"), SHELL), Action::Pass);
    }

    #[test]
    fn prompt_keys_belong_to_full_screen_programs() {
        let vim = Context { alternate: true, ..SHELL };
        for key in ["up", "down", "e"] {
            assert_eq!(route(ctrl_shift(key), vim), Action::Pass, "{key}");
        }
    }

    #[test]
    fn find_follows_the_apps_rule() {
        assert_eq!(route(ctrl("f"), SHELL), Action::Find);
        assert_eq!(route(ctrl_shift("f"), SHELL), Action::Find);
        // Off: only Ctrl+Shift+F. Ctrl+F is the shell's (forward a character).
        let off = Context { ctrl_f_find: false, ..SHELL };
        assert_eq!(route(ctrl("f"), off), Action::Pass);
        assert_eq!(route(ctrl_shift("f"), off), Action::Find);
        // Over vim and less Ctrl+F pages forward.
        let vim = Context { alternate: true, ..SHELL };
        assert_eq!(route(ctrl("f"), vim), Action::Pass);
        assert_eq!(route(ctrl_shift("f"), vim), Action::Find);
        assert_eq!(route(Press { held: true, ..ctrl("f") }, SHELL), Action::Swallow);
    }

    #[test]
    fn close_takes_two_presses() {
        let t = Instant::now();
        let mut c = CloseTwice::default();
        assert!(!c.press(7, t));
        assert_eq!(c.armed(t), Some(7));
        assert!(c.press(7, t + Duration::from_millis(500)));
        assert_eq!(c.armed(t), None);
        // And arms again from scratch afterwards.
        assert!(!c.press(7, t + Duration::from_millis(600)));
    }

    #[test]
    fn close_window_runs_out() {
        let t = Instant::now();
        let mut c = CloseTwice::default();
        assert!(!c.press(7, t));
        assert_eq!(c.armed(t + CLOSE_WINDOW), None);
        assert!(!c.press(7, t + CLOSE_WINDOW));
        assert!(c.press(7, t + CLOSE_WINDOW + Duration::from_millis(100)));
    }

    #[test]
    fn close_on_another_tab_starts_over() {
        let t = Instant::now();
        let mut c = CloseTwice::default();
        assert!(!c.press(7, t));
        assert!(!c.press(8, t + Duration::from_millis(100)));
        assert!(c.press(8, t + Duration::from_millis(200)));
    }
}
