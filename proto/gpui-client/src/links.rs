//! Links in the output: URLs as text, and OSC 8 hyperlinks a program wrote
//! under its own text. The app opens both on a click (`clickable_links`,
//! on unless turned off), in the real browser.
//!
//! Only web and mail links open. A URL typed out is plainly what it says,
//! but an OSC 8 link is whatever the program put under the text, and a
//! `file:` link to a program is not something a click should run.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// A web link, or for a file link the resolved path.
    pub url: String,
    /// A file link's place: opened in the editor, not the browser.
    pub file: Option<(u32, Option<u32>)>,
    /// First and last cell, inclusive; across rows when it wraps.
    pub start: Point,
    pub end: Point,
}

const SCHEMES: [&str; 3] = ["https://", "http://", "mailto:"];

/// Whether a link may be opened by a click.
pub fn openable(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    SCHEMES.iter().any(|s| lower.starts_with(s)) && uri.len() > lower.find(':').unwrap_or(0) + 3
}

/// The URLs written out in `text`, as char ranges `start..end`.
pub fn urls(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let scheme = SCHEMES.iter().find(|s| lower[i..].iter().take(s.len()).copied().eq(s.chars()));
        // Inside a word is not the start of one: "xhttp://" is not a link.
        let at_boundary = i == 0 || !chars[i - 1].is_alphanumeric();
        let Some(scheme) = scheme.filter(|_| at_boundary) else {
            i += 1;
            continue;
        };
        let mut end = i + scheme.len();
        while end < chars.len() && !ends_url(chars[end]) {
            end += 1;
        }
        // Punctuation after a URL is the sentence's, not the URL's; a
        // closing bracket is the URL's only if it opened one.
        loop {
            let Some(&last) = chars[..end].last() else { break };
            let unbalanced = |open: char, close: char| {
                last == close && chars[i..end].iter().filter(|&&c| c == open).count() < chars[i..end].iter().filter(|&&c| c == close).count()
            };
            if ".,:;!?'\"".contains(last) || unbalanced('(', ')') || unbalanced('[', ']') {
                end -= 1;
            } else {
                break;
            }
        }
        if end > i + scheme.len() {
            found.push((i, end));
        }
        i = end.max(i + 1);
    }
    found
}

fn ends_url(c: char) -> bool {
    c.is_whitespace() || "\"<>`^{}|\\".contains(c) || c.is_control()
}

/// The link under `at`, if any: an OSC 8 one on that cell first, else a
/// URL in the text of its line - the whole line, across the rows it wraps
/// over, since a long URL usually does.
pub fn link_at<T>(term: &Term<T>, at: Point) -> Option<Link> {
    // The right half of a wide character is that character.
    let at = if term.grid()[at].flags.contains(Flags::WIDE_CHAR_SPACER) && at.column.0 > 0 {
        Point::new(at.line, at.column - 1)
    } else {
        at
    };
    let (text, points) = logical_line(term, at.line);
    let here = points.iter().position(|p| *p == at)?;

    let grid = term.grid();
    if let Some(h) = grid[at].hyperlink() {
        // The run of cells carrying the same link.
        let same = |p: &Point| grid[*p].hyperlink().is_some_and(|o| o.id() == h.id() && o.uri() == h.uri());
        let first = (0..=here).rev().take_while(|&k| same(&points[k])).last()?;
        let last = (here..points.len()).take_while(|&k| same(&points[k])).last()?;
        return Some(Link { url: h.uri().to_string(), file: None, start: points[first], end: points[last] });
    }

    urls(&text)
        .into_iter()
        .find(|&(s, e)| (s..e).contains(&here))
        .map(|(s, e)| Link { url: text.chars().skip(s).take(e - s).collect(), file: None, start: points[s], end: points[e - 1] })
}

/// A `path:line` under `at`, resolved against `cwd`, when `exists` says
/// the file is there: one that is not should not look clickable at all.
pub fn file_link_at<T>(term: &Term<T>, at: Point, cwd: &str, mut exists: impl FnMut(&str) -> bool) -> Option<Link> {
    let at = if term.grid()[at].flags.contains(Flags::WIDE_CHAR_SPACER) && at.column.0 > 0 {
        Point::new(at.line, at.column - 1)
    } else {
        at
    };
    let (text, points) = logical_line(term, at.line);
    let here = points.iter().position(|p| *p == at)?;
    let f = crate::filelinks::find_file_links(&text).into_iter().find(|f| (f.start..f.end).contains(&here))?;
    let full = crate::filelinks::resolve_link(cwd, &f.path);
    exists(&full).then(|| Link { url: full, file: Some((f.line, f.col)), start: points[f.start], end: points[f.end - 1] })
}

/// The line a click landed on, whole: its wrapped rows joined, only the
/// last row's padding dropped (the app's copyline.ts).
pub fn line_text<T>(term: &Term<T>, line: Line) -> String {
    logical_line(term, line).0.trim_end().to_string()
}

/// The text of the line `line` is part of, and the cell each char is in.
/// A wide character's spacer cell is not a char of its own.
fn logical_line<T>(term: &Term<T>, line: Line) -> (String, Vec<Point>) {
    let grid = term.grid();
    let last = term.last_column();
    let wraps = |l: Line| grid[Point::new(l, last)].flags.contains(Flags::WRAPLINE);
    let mut top = line;
    while top > term.topmost_line() && wraps(top - 1) {
        top -= 1;
    }
    let mut bottom = line;
    while bottom < term.bottommost_line() && wraps(bottom) {
        bottom += 1;
    }
    let mut text = String::new();
    let mut points = Vec::new();
    for l in top.0..=bottom.0 {
        for c in 0..term.columns() {
            let p = Point::new(Line(l), Column(c));
            let cell = &grid[p];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            points.push(p);
        }
    }
    (text, points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn found(text: &str) -> Vec<String> {
        urls(text).into_iter().map(|(s, e)| text.chars().skip(s).take(e - s).collect()).collect()
    }

    #[test]
    fn urls_and_where_they_end() {
        assert_eq!(found("see https://example.com/a?b=1#c now"), ["https://example.com/a?b=1#c"]);
        assert_eq!(found("(https://example.com/x)."), ["https://example.com/x"], "the sentence's brackets and full stop");
        assert_eq!(found("https://en.wikipedia.org/wiki/Rust_(language), then"), ["https://en.wikipedia.org/wiki/Rust_(language)"], "its own brackets stay");
        assert_eq!(found("\"http://a.b/c\""), ["http://a.b/c"]);
        assert_eq!(found("HTTPS://EXAMPLE.COM and mailto:me@example.com"), ["HTTPS://EXAMPLE.COM", "mailto:me@example.com"]);
        assert_eq!(found("two: https://a.io https://b.io"), ["https://a.io", "https://b.io"]);
        assert_eq!(found("<https://a.io/x>"), ["https://a.io/x"]);
    }

    #[test]
    fn not_urls() {
        assert!(found("https:// alone").is_empty());
        assert!(found("xhttps://inside.a.word").is_empty());
        assert!(found("ftp://old.example.com file:///c:/x").is_empty());
        assert!(found("no links here").is_empty());
    }

    #[test]
    fn only_web_and_mail_open() {
        assert!(openable("https://example.com"));
        assert!(openable("HTTP://example.com"));
        assert!(openable("mailto:me@example.com"));
        assert!(!openable("file:///C:/Windows/System32/calc.exe"));
        assert!(!openable("javascript:alert(1)"));
        assert!(!openable("ms-settings:"));
        assert!(!openable("https://"));
    }

    fn term_with(cols: usize, bytes: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, 6), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes.as_bytes());
        t
    }

    fn at(line: i32, col: usize) -> Point {
        Point::new(Line(line), Column(col))
    }

    #[test]
    fn a_url_under_the_pointer() {
        let t = term_with(40, "go to https://example.com/x now");
        let l = link_at(&t, at(0, 10)).unwrap();
        assert_eq!((l.url.as_str(), l.start, l.end), ("https://example.com/x", at(0, 6), at(0, 26)));
        assert_eq!(link_at(&t, at(0, 2)), None, "not on 'go'");
        assert_eq!(link_at(&t, at(0, 28)), None, "not on 'now'");
    }

    #[test]
    fn a_url_wrapped_over_two_rows() {
        // 20 columns: the URL starts at 4 and runs onto the next row.
        let t = term_with(20, "see https://example.com/long/path ok");
        let l = link_at(&t, at(1, 3)).unwrap();
        assert_eq!(l.url, "https://example.com/long/path");
        assert_eq!((l.start, l.end), (at(0, 4), at(1, 12)));
        assert_eq!(link_at(&t, at(0, 5)).unwrap().url, l.url, "from either row");
    }

    #[test]
    fn after_a_wide_character() {
        let t = term_with(40, "中文 https://example.com");
        // 中文 is four cells and a space: the URL starts at column 5.
        assert_eq!(link_at(&t, at(0, 6)).unwrap().start, at(0, 5));
    }

    #[test]
    fn an_osc8_link_is_the_text_it_is_under() {
        let t = term_with(40, "a \x1b]8;;https://example.com/docs\x1b\\the docs\x1b]8;;\x1b\\ b");
        let l = link_at(&t, at(0, 4)).unwrap();
        assert_eq!((l.url.as_str(), l.start, l.end), ("https://example.com/docs", at(0, 2), at(0, 9)));
        assert_eq!(link_at(&t, at(0, 0)), None);
        assert_eq!(link_at(&t, at(0, 11)), None);
    }

    #[test]
    fn a_file_link_only_when_the_file_is_there() {
        let t = term_with(60, "error at src/main.ts:12:5 here");
        let l = file_link_at(&t, at(0, 12), r"C:\repo", |p| p == r"C:\repo\src\main.ts").unwrap();
        assert_eq!((l.url.as_str(), l.file, l.start, l.end), (r"C:\repo\src\main.ts", Some((12, Some(5))), at(0, 9), at(0, 24)));
        assert_eq!(file_link_at(&t, at(0, 12), r"C:\other", |p| p == r"C:\repo\src\main.ts"), None, "not there, not a link");
        assert_eq!(file_link_at(&t, at(0, 2), r"C:\repo", |_| true), None, "not on 'error'");
    }
}
