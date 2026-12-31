//! Command blocks: which rows belong to which command, and how it went. Fed
//! by the OSC 133 marks the daemon's shell hooks emit (PowerShell and bash;
//! cmd's prompt sends them too, with a bare D: it cannot say the exit code). A port of the app's src/blocks.ts and its cases in
//! tests/blocks.mjs.
//!
//! Rows are absolute: counted from the first line the terminal ever had, so
//! a row keeps its number while it scrolls into history. TermView keeps that
//! count exact (see `Rows` in term.rs); rows trimmed off the top of the
//! history take their blocks with them through `forget_before`.

/// Pulls OSC 133 payloads out of the output, as they arrive.
///
/// A mark can be split across two reads, so an unfinished one is held back
/// until the rest comes. Only the marks are taken out: every byte still goes
/// to the terminal, which ignores OSC 133 itself.
#[derive(Default)]
pub struct Scanner {
    /// Bytes of a mark begun in an earlier read.
    pending: Vec<u8>,
}

/// A mark, and where in the read it ended: the terminal has to have taken
/// everything before `end` for the cursor to be on the mark's row.
#[derive(Debug, PartialEq, Eq)]
pub struct Mark {
    pub end: usize,
    pub payload: String,
}

const START: &[u8] = b"\x1b]133;";
/// A mark that never ends is not a mark; stop holding it back past this.
const MAX_PENDING: usize = 256;

impl Scanner {
    pub fn scan(&mut self, data: &[u8]) -> Vec<Mark> {
        let mut marks = Vec::new();
        let mut i = 0;
        // Finish a mark begun in the last read.
        if !self.pending.is_empty() {
            while i < data.len() {
                let b = data[i];
                i += 1;
                if let Some(payload) = self.push(b) {
                    marks.push(Mark { end: i, payload });
                    break;
                }
                if self.pending.is_empty() {
                    // Not a mark after all. The byte that said so may begin one.
                    if b == 0x1b {
                        i -= 1;
                    }
                    break;
                }
            }
            if i == data.len() && !self.pending.is_empty() {
                return marks;
            }
        }
        while i < data.len() {
            if data[i] != 0x1b {
                i += 1;
                continue;
            }
            let start = i;
            self.pending.clear();
            let mut done = false;
            while i < data.len() {
                let b = data[i];
                i += 1;
                if let Some(payload) = self.push(b) {
                    marks.push(Mark { end: i, payload });
                    done = true;
                    break;
                }
                if self.pending.is_empty() {
                    // Not ours: resume just after the ESC, so an ESC inside
                    // what was looked at is not skipped.
                    i = start + 1;
                    done = true;
                    break;
                }
            }
            if !done {
                return marks; // the rest of it comes in the next read
            }
        }
        marks
    }

    /// One byte of a possible mark. Some(payload) when it completes; an
    /// empty `pending` when these bytes turned out not to be a mark.
    fn push(&mut self, b: u8) -> Option<String> {
        self.pending.push(b);
        let n = self.pending.len();
        if n <= START.len() {
            if self.pending[n - 1] != START[n - 1] {
                self.pending.clear();
            }
            return None;
        }
        let body = &self.pending[START.len()..];
        // BEL, or ST (ESC \).
        let end = if b == 0x07 {
            Some(body.len() - 1)
        } else if b == b'\\' && body.len() >= 2 && body[body.len() - 2] == 0x1b {
            Some(body.len() - 2)
        } else {
            None
        };
        if let Some(len) = end {
            let payload = String::from_utf8_lossy(&body[..len]).into_owned();
            self.pending.clear();
            return Some(payload);
        }
        if n > MAX_PENDING || (b < 0x20 && b != 0x1b) {
            self.pending.clear();
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Row where the prompt began (133;A).
    pub prompt: u64,
    /// Row where typing began (133;B), when the shell reported it.
    pub input: Option<u64>,
    /// Exit code. None is unknown - still running, or a bare 133;D - and is
    /// deliberately not read as success.
    pub exit: Option<i32>,
    pub closed: bool,
}

/// `D;3` gives 3. A bare D, or anything that is not a plain number, is
/// unknown.
pub fn parse_exit(fields: &[&str]) -> Option<i32> {
    let raw = fields.first()?;
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

#[derive(Default)]
pub struct Tracker {
    blocks: Vec<Block>,
    /// Index of the block still waiting for its D.
    open: Option<usize>,
}

impl Tracker {
    /// One payload (the text after "133;"), arriving on `row`.
    pub fn feed(&mut self, payload: &str, row: u64) {
        let mut parts = payload.split(';');
        let kind = parts.next().unwrap_or("");
        let fields: Vec<&str> = parts.collect();
        match kind {
            "A" => {
                // A new prompt ends whatever was still open; a block that
                // never got its D stays unknown rather than absorbing this.
                if let Some(i) = self.open.take() {
                    self.blocks[i].closed = true;
                }
                self.blocks.push(Block { prompt: row, input: None, exit: None, closed: false });
                self.open = Some(self.blocks.len() - 1);
            }
            "B" => {
                if let Some(i) = self.open {
                    self.blocks[i].input = Some(row);
                }
            }
            "D" => {
                // The first prompt of a session closes nothing.
                if let Some(i) = self.open.take() {
                    self.blocks[i].exit = parse_exit(&fields);
                    self.blocks[i].closed = true;
                }
            }
            _ => {}
        }
    }

    /// Rows above `row` are gone from the history; so are their blocks.
    pub fn forget_before(&mut self, row: u64) {
        let gone = self.blocks.iter().take_while(|b| b.prompt < row).count();
        if gone == 0 {
            return;
        }
        self.blocks.drain(..gone);
        self.open = self.open.and_then(|i| i.checked_sub(gone));
    }

    #[cfg_attr(not(test), allow(dead_code))] // for the tests, and the scrollbar marks to come
    pub fn all(&self) -> &[Block] {
        &self.blocks
    }

    /// Nearest prompt strictly above `row`: from inside a block that is its
    /// own prompt, and from the prompt row the one before. No wrapping.
    pub fn prev_prompt(&self, row: u64) -> Option<u64> {
        self.blocks.iter().map(|b| b.prompt).take_while(|&p| p < row).last()
    }

    /// Nearest prompt strictly below `row`.
    pub fn next_prompt(&self, row: u64) -> Option<u64> {
        self.blocks.iter().map(|b| b.prompt).find(|&p| p > row)
    }

    /// Commands that failed. Unknown exits are not failures.
    pub fn failures(&self) -> impl Iterator<Item = &Block> {
        self.blocks.iter().filter(|b| b.closed && b.exit.is_some_and(|e| e != 0))
    }

    /// The newest failure strictly above `row`.
    pub fn prev_failure(&self, row: u64) -> Option<&Block> {
        self.failures().take_while(|b| b.prompt < row).last()
    }

    /// The newest failure anywhere: what the walk back wraps to, because
    /// "show me what went wrong" should not dead-end with the answer below.
    pub fn last_failure(&self) -> Option<&Block> {
        self.failures().last()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payloads(marks: Vec<Mark>) -> Vec<String> {
        marks.into_iter().map(|m| m.payload).collect()
    }

    // ── scanning ────────────────────────────────────────────────────────

    #[test]
    fn finds_marks_ended_by_bel_or_st() {
        let mut s = Scanner::default();
        let data = b"out\x1b]133;D;0\x07\x1b]133;A\x1b\\PS> \x1b]133;B\x07";
        let m = s.scan(data);
        assert_eq!(payloads(m), ["D;0", "A", "B"]);
    }

    #[test]
    fn a_mark_ends_where_the_terminal_must_have_read_to() {
        let mut s = Scanner::default();
        let data = b"ab\x1b]133;A\x07cd";
        let m = s.scan(data);
        assert_eq!(m, [Mark { end: 10, payload: "A".into() }]);
        assert_eq!(&data[m[0].end..], b"cd");
    }

    #[test]
    fn a_mark_split_across_reads_is_found_once() {
        let mut s = Scanner::default();
        assert!(s.scan(b"x\x1b]13").is_empty());
        assert!(s.scan(b"3;D;").is_empty());
        let m = s.scan(b"42\x07rest");
        assert_eq!(m, [Mark { end: 3, payload: "D;42".into() }]);
    }

    #[test]
    fn a_split_st_is_found() {
        let mut s = Scanner::default();
        assert!(s.scan(b"\x1b]133;A\x1b").is_empty());
        assert_eq!(payloads(s.scan(b"\\")), ["A"]);
    }

    #[test]
    fn other_sequences_are_not_marks() {
        let mut s = Scanner::default();
        let m = s.scan(b"\x1b[31mred\x1b]0;title\x07\x1b]9;9;C:\\\x07\x1b]1337;x\x07");
        assert!(m.is_empty());
    }

    #[test]
    fn an_escape_right_after_a_false_start_is_still_seen() {
        let mut s = Scanner::default();
        assert_eq!(payloads(s.scan(b"\x1b]13\x1b]133;A\x07")), ["A"]);
    }

    #[test]
    fn a_false_start_held_from_the_last_read_does_not_hide_a_mark() {
        let mut s = Scanner::default();
        assert!(s.scan(b"\x1b]1").is_empty());
        assert_eq!(payloads(s.scan(b"x\x1b]133;B\x07")), ["B"]);
    }

    #[test]
    fn a_false_start_ended_by_a_real_mark_still_finds_it() {
        let mut s = Scanner::default();
        assert!(s.scan(b"\x1b]1").is_empty());
        assert_eq!(payloads(s.scan(b"\x1b]133;A\x07")), ["A"]);
    }

    #[test]
    fn a_mark_that_never_ends_is_dropped() {
        let mut s = Scanner::default();
        let mut long = b"\x1b]133;".to_vec();
        long.extend(std::iter::repeat(b'x').take(MAX_PENDING));
        assert!(s.scan(&long).is_empty());
        assert_eq!(payloads(s.scan(b"\x1b]133;A\x07")), ["A"]);
    }

    // ── parsing ─────────────────────────────────────────────────────────

    #[test]
    fn exit_codes() {
        assert_eq!(parse_exit(&["3"]), Some(3));
        assert_eq!(parse_exit(&["0"]), Some(0));
        // A bare D is finished-but-unsaid, not success.
        assert_eq!(parse_exit(&[]), None);
        assert_eq!(parse_exit(&["abc"]), None);
        assert_eq!(parse_exit(&["-1"]), None);
    }

    // ── one command ─────────────────────────────────────────────────────

    #[test]
    fn one_command() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("B", 10);
        t.feed("D;0", 12);
        let b = t.all();
        assert_eq!(b.len(), 1);
        assert!(b[0].closed);
        assert_eq!(b[0].exit, Some(0));
        assert_eq!(b[0].input, Some(10));
        assert_eq!(t.failures().count(), 0);
    }

    #[test]
    fn a_failure_is_recorded() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("D;3", 12);
        assert_eq!(t.all()[0].exit, Some(3));
        assert_eq!(t.failures().count(), 1);
    }

    // ── the awkward ones ────────────────────────────────────────────────

    #[test]
    fn a_d_before_any_a_is_ignored() {
        let mut t = Tracker::default();
        t.feed("D;0", 1);
        assert!(t.all().is_empty());
    }

    #[test]
    fn an_unfinished_command_is_open_and_unknown() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        assert!(!t.all()[0].closed);
        assert_eq!(t.all()[0].exit, None);
        assert_eq!(t.failures().count(), 0);
    }

    #[test]
    fn a_bare_d_closes_with_an_unknown_exit() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("D", 12);
        assert!(t.all()[0].closed);
        assert_eq!(t.all()[0].exit, None);
        assert_eq!(t.failures().count(), 0);
    }

    #[test]
    fn a_prompt_without_a_d_is_abandoned_not_absorbed() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("A", 20);
        t.feed("D;0", 22);
        let b = t.all();
        assert_eq!(b.len(), 2);
        assert!(b[0].closed);
        assert_eq!(b[0].exit, None);
        assert_eq!(b[1].exit, Some(0));
    }

    // ── queries ─────────────────────────────────────────────────────────

    /// Prompts at 10, 20 and 30; the one at 20 failed.
    fn three() -> Tracker {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("D;0", 20);
        t.feed("A", 20);
        t.feed("D;1", 30);
        t.feed("A", 30);
        t.feed("D;0", 40);
        t
    }

    #[test]
    fn prompt_walking() {
        let t = three();
        assert_eq!(t.prev_prompt(15), Some(10));
        assert_eq!(t.prev_prompt(30), Some(20));
        assert_eq!(t.prev_prompt(10), None);
        assert_eq!(t.next_prompt(15), Some(20));
        assert_eq!(t.next_prompt(20), Some(30));
        assert_eq!(t.next_prompt(30), None);
    }

    #[test]
    fn failure_walking() {
        let t = three();
        assert_eq!(t.failures().count(), 1);
        assert_eq!(t.prev_failure(35).map(|b| b.prompt), Some(20));
        // From the failure itself the walk keeps going, not standing still.
        assert_eq!(t.prev_failure(20), None);
        assert_eq!(t.prev_failure(5), None);
        assert_eq!(t.last_failure().map(|b| b.prompt), Some(20));
    }

    #[test]
    fn no_failure_means_none_not_the_newest_command() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("D;0", 20);
        assert!(t.last_failure().is_none());
        assert!(t.prev_failure(100).is_none());
    }

    #[test]
    fn trimmed_rows_take_their_blocks() {
        let mut t = three();
        t.forget_before(15);
        assert_eq!(t.all().iter().map(|b| b.prompt).collect::<Vec<_>>(), [20, 30]);
        assert_eq!(t.prev_prompt(25), Some(20));
    }

    #[test]
    fn trimming_keeps_the_open_block_open() {
        let mut t = Tracker::default();
        t.feed("A", 10);
        t.feed("D;0", 20);
        t.feed("A", 20);
        t.forget_before(15);
        t.feed("D;2", 25);
        assert_eq!(t.all()[0].exit, Some(2));
        assert_eq!(t.failures().count(), 1);
    }
}
