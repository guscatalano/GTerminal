//! Find in the terminal: the query, its options, and where the matches are.
//! The app's find bar (src/main.ts, openFind/runFind) is the model: typing
//! searches as you go, Enter goes to the next match and Shift+Enter to the
//! previous, Esc closes, and a one-line selection is what it starts with.
//!
//! Searching is alacritty's own regex search over the whole history; this
//! module turns the bar's options into a pattern and keeps the place.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::Term;

#[derive(Default, Clone)]
pub struct Find {
    pub query: String,
    /// Match case exactly. Off, case is ignored whatever is typed, as in the
    /// app's bar - not alacritty's smart case, where a capital turns it on.
    pub case: bool,
    /// The query is a regular expression rather than text.
    pub regex: bool,
    /// Only whole words.
    pub word: bool,
    pub current: Option<Match>,
    /// Matches in the whole history, and which of them is current (1-based).
    pub count: usize,
    pub index: usize,
    /// The pattern does not compile - an unfinished regex, usually.
    pub bad: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum From {
    /// Where a search settles while you type, as the app's xterm search
    /// does (findNext, incremental): from the current match's start, so it
    /// stays put while it still matches, else forward; with none yet, from
    /// the top of the history - the oldest match.
    Settle,
    /// The one after the current match, wrapping.
    Next,
    /// The one before it, wrapping.
    Prev,
    /// The oldest match: a transcript opened from a search lands on the
    /// first place it says the word, as the app's viewer does.
    Oldest,
}

/// Most matches counted. Past this the count says "1000+": counting a
/// history full of a one-letter query is work nobody is waiting for.
pub const COUNT_LIMIT: usize = 1000;

/// The bar's query and options as a pattern for alacritty's search.
pub fn pattern(query: &str, case: bool, regex: bool, word: bool) -> String {
    let body = if regex { ascii_boundaries(query) } else { escape(query) };
    // ASCII word boundaries: alacritty's lazy DFA refuses Unicode ones.
    let body = if word { format!(r"(?-u:\b)(?:{body})(?-u:\b)") } else { body };
    // alacritty decides case from the query (insensitive unless it has a
    // capital); an inline flag overrides that either way.
    if case {
        format!("(?-i:{body})")
    } else {
        format!("(?i:{body})")
    }
}

/// A typed `\b` or `\B` as its ASCII form, for the same reason; an escaped
/// backslash (`\\b`) is left as it is.
fn ascii_boundaries(re: &str) -> String {
    let mut out = String::with_capacity(re.len());
    let mut chars = re.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(b @ ('b' | 'B')) => {
                out.push_str("(?-u:\\");
                out.push(b);
                out.push(')');
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Find {
    /// Search again from `from`, and recount. Moves `current`; the caller
    /// scrolls to it.
    pub fn run<T>(&mut self, term: &Term<T>, from: From) {
        if self.query.is_empty() {
            self.current = None;
            self.count = 0;
            self.index = 0;
            self.bad = false;
            return;
        }
        let Ok(mut re) = RegexSearch::new(&pattern(&self.query, self.case, self.regex, self.word)) else {
            // Leave the place alone: the next keystroke usually finishes it.
            self.bad = true;
            return;
        };
        self.bad = false;
        let found = match (from, self.current.clone()) {
            (From::Next, Some(m)) => term.search_next(&mut re, after(term, *m.end()), Direction::Right, Side::Left, None),
            (From::Prev, Some(m)) => term.search_next(&mut re, before(term, *m.start()), Direction::Left, Side::Right, None),
            (From::Oldest, _) => term.search_next(&mut re, Point::new(term.topmost_line(), Column(0)), Direction::Right, Side::Left, None),
            (From::Settle, Some(m)) => term.search_next(&mut re, *m.start(), Direction::Right, Side::Left, None),
            _ => term.search_next(&mut re, Point::new(term.topmost_line(), Column(0)), Direction::Right, Side::Left, None),
        };
        self.current = found;
        self.count_with(term, &mut re);
    }

    /// Bring the count up to date with new output, leaving the place alone.
    pub fn recount<T>(&mut self, term: &Term<T>) {
        if self.query.is_empty() || self.bad {
            return;
        }
        if let Ok(mut re) = RegexSearch::new(&pattern(&self.query, self.case, self.regex, self.word)) {
            self.count_with(term, &mut re);
        }
    }

    fn count_with<T>(&mut self, term: &Term<T>, re: &mut RegexSearch) {
        let all = all_matches(term, re);
        self.count = all.len();
        self.index = match &self.current {
            Some(m) => all.iter().position(|a| a.start() == m.start()).map_or(0, |i| i + 1),
            None => 0,
        };
    }

    /// The pattern to draw with, when there is one that compiles.
    pub fn regex(&self) -> Option<RegexSearch> {
        if self.query.is_empty() {
            return None;
        }
        RegexSearch::new(&pattern(&self.query, self.case, self.regex, self.word)).ok()
    }

    /// "3/12", "no results", "1000+", "bad pattern": what the bar says, in
    /// the app's words (its search addon's count).
    pub fn status(&self) -> String {
        if self.bad {
            return "bad pattern".into();
        }
        if self.query.is_empty() {
            return String::new();
        }
        match (self.count, self.index) {
            (0, _) => "no results".into(),
            (n, _) if n >= COUNT_LIMIT => format!("{}+", COUNT_LIMIT),
            // The one being looked at has scrolled out of the history.
            (n, 0) => format!("{n} matches"),
            (n, i) => format!("{i}/{n}"),
        }
    }
}

/// Every match in the history, oldest first, up to COUNT_LIMIT.
pub fn all_matches<T>(term: &Term<T>, re: &mut RegexSearch) -> Vec<Match> {
    let start = Point::new(term.topmost_line(), Column(0));
    let end = bottom_right(term);
    RegexIter::new(start, end, Direction::Right, term, re).take(COUNT_LIMIT).collect()
}

/// The matches touching the screen as it is scrolled now, for drawing.
pub fn visible_matches<T>(term: &Term<T>, re: &mut RegexSearch) -> Vec<Match> {
    let offset = term.grid().display_offset() as i32;
    let top = Point::new(Line(-offset), Column(0));
    let bottom = Point::new(Line(term.screen_lines() as i32 - 1 - offset), term.last_column());
    RegexIter::new(top, bottom, Direction::Right, term, re).take(COUNT_LIMIT).collect()
}

fn bottom_right<T>(term: &Term<T>) -> Point {
    Point::new(term.bottommost_line(), term.last_column())
}

fn after<T>(term: &Term<T>, p: Point) -> Point {
    p.add(term, Boundary::Grid, 1)
}

fn before<T>(term: &Term<T>, p: Point) -> Point {
    p.sub(term, Boundary::Grid, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn term_with(lines: &[&str]) -> Term<VoidListener> {
        let mut t = Term::new(Config { scrolling_history: 1000, ..Config::default() }, &TermSize::new(40, 5), VoidListener);
        let mut p: Processor = Processor::new();
        let text = lines.join("\r\n");
        p.advance(&mut t, text.as_bytes());
        t
    }

    fn text_of<T>(term: &Term<T>, m: &Match) -> String {
        term.bounds_to_string(*m.start(), *m.end())
    }

    fn find(q: &str) -> Find {
        Find { query: q.into(), ..Default::default() }
    }

    /// Ten lines, so some are in the history of a five-line screen.
    const LINES: &[&str] = &["one alpha", "two", "three Alpha", "four", "five alphabet", "six", "seven alpha", "eight", "nine", "ten"];

    #[test]
    fn typing_finds_the_first_match_from_the_top_and_stays_on_it() {
        let t = term_with(LINES);
        let mut f = find("alph");
        f.run(&t, From::Settle);
        let m = f.current.clone().unwrap();
        assert_eq!(text_of(&t, &m), "alph");
        assert_eq!(m.start().line, Line(-5), "one alpha is the oldest: the top of the history");
        // one, three (smart case: lowercase matches Alpha), five, seven.
        assert_eq!((f.index, f.count), (1, 4));
        assert_eq!(f.status(), "1/4");
        // Another letter: the same match still fits, so it stays.
        f.query = "alpha".into();
        f.run(&t, From::Settle);
        assert_eq!((f.index, f.current.clone().unwrap().start().line), (1, Line(-5)));
        // One that no longer fits there moves on to the next that does.
        f.query = "alphab".into();
        f.run(&t, From::Settle);
        assert_eq!(text_of(&t, &f.current.clone().unwrap()), "alphab");
        assert_eq!((f.index, f.count), (1, 1));
    }

    #[test]
    fn next_and_previous_walk_and_wrap() {
        let t = term_with(LINES);
        let mut f = find("alpha");
        f.run(&t, From::Settle);
        assert_eq!(f.index, 1);
        f.run(&t, From::Next);
        assert_eq!(f.index, 2);
        f.run(&t, From::Next);
        f.run(&t, From::Next);
        assert_eq!(f.index, 4);
        f.run(&t, From::Next);
        assert_eq!(f.index, 1, "on past the newest wraps to the oldest");
        f.run(&t, From::Prev);
        assert_eq!(f.index, 4, "back past the oldest wraps to the newest");
    }

    #[test]
    fn case_whole_words_and_regex() {
        let t = term_with(LINES);
        let mut f = Find { case: true, ..find("alpha") };
        f.run(&t, From::Settle);
        assert_eq!(f.count, 3, "Alpha is not alpha with match-case on");
        let mut f = find("ALPHA");
        f.run(&t, From::Settle);
        assert_eq!(f.count, 4, "match-case off ignores case even with capitals typed");
        let mut f = Find { case: true, ..find("Alpha") };
        f.run(&t, From::Settle);
        assert_eq!(f.count, 1);
        let mut f = Find { word: true, ..find("alpha") };
        f.run(&t, From::Settle);
        assert_eq!(f.count, 3, "alphabet is not the word alpha");
        let mut f = Find { regex: true, ..find("t[wh]") };
        f.run(&t, From::Settle);
        assert_eq!(f.count, 2, "two and three");
        let mut f = Find { regex: true, ..find(r"\balpha\b") };
        f.run(&t, From::Settle);
        assert_eq!((f.bad, f.count), (false, 3), "a typed \\b works too");
    }

    #[test]
    fn text_is_text_unless_asked() {
        let t = term_with(&["cost is $5.00 (approx)", "costXis"]);
        let mut f = find("$5.00 (approx)");
        f.run(&t, From::Settle);
        assert_eq!(f.count, 1);
        let mut f = find("cost.is");
        f.run(&t, From::Settle);
        assert_eq!(f.count, 0, "a dot is a dot");
    }

    #[test]
    fn a_bad_pattern_says_so_and_keeps_the_place() {
        let t = term_with(LINES);
        let mut f = Find { regex: true, ..find("alpha") };
        f.run(&t, From::Settle);
        let before = f.current.clone();
        f.query = "alpha[".into();
        f.run(&t, From::Settle);
        assert!(f.bad);
        assert_eq!(f.status(), "bad pattern");
        assert_eq!(f.current, before);
    }

    #[test]
    fn nothing_found_and_nothing_asked() {
        let t = term_with(LINES);
        let mut f = find("zebra");
        f.run(&t, From::Settle);
        assert_eq!((f.current.is_none(), f.status()), (true, "no results".to_string()));
        let mut f = find("");
        f.run(&t, From::Settle);
        assert_eq!(f.status(), "");
    }

    #[test]
    fn only_what_is_on_screen_is_drawn() {
        let t = term_with(LINES);
        let mut re = RegexSearch::new("alpha").unwrap();
        // Screen is six..ten (five rows); only seven alpha is on it.
        assert_eq!(visible_matches(&t, &mut re).len(), 1);
    }

    #[test]
    fn the_pattern() {
        assert_eq!(pattern("a.b", false, false, false), r"(?i:a\.b)");
        assert_eq!(pattern("a.b", false, true, false), "(?i:a.b)");
        assert_eq!(pattern("ab", true, false, true), r"(?-i:(?-u:\b)(?:ab)(?-u:\b))");
        assert_eq!(pattern(r"\bx\\b\B", false, true, false), r"(?i:(?-u:\b)x\\b(?-u:\B))");
    }
}
