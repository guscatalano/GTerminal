//! Session daemon ("mux") and its client.
//!
//! The daemon is this same executable launched with `--daemon`. It owns every
//! PTY session and outlives the UI window, so shells keep running when the
//! window (or a tab) closes. The UI attaches over a localhost TCP socket and
//! replays each session's scrollback ring buffer on attach.
//!
//! Sessions are also checkpointed to disk (scrollback ring + working
//! directory) every few seconds. After a reboot the daemon loads them as
//! "cold" sessions: attaching resurrects one with a fresh shell in the saved
//! directory and the old scrollback replayed behind a divider.
//!
//! Protocol: newline-delimited JSON. Control requests (list/create/kill) get
//! one reply line. An `attach` request turns the connection into a stream:
//! the server pushes `{"ev":"data"}` / `{"ev":"exit"}` lines while the client
//! sends write/resize/detach requests, which get no reply.

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RING_MAX: usize = 512 * 1024;
/// How far the ring is allowed to run past the cap before it is trimmed.
///
/// The ring is a Vec drained from the front, so trimming to the cap on
/// every append memmoves the whole buffer once a session has produced
/// enough output to fill it: half a megabyte moved for every 8KB chunk
/// that arrives. That is per-chunk work proportional to the cap rather
/// than to the chunk, and it happens under the lock a keystroke needs -
/// which is what turns typing a long line in a session that has been
/// running a while into something you can feel. PSReadLine repaints the
/// whole input line on every keypress, so a long line is a large chunk
/// per keystroke, which is exactly the case that hurts.
///
/// Trimming a slack's worth at once makes the cost amortized: one memmove
/// of RING_MAX per RING_SLACK bytes written, so a byte of output costs
/// about a byte of copying instead of sixty-four. Nothing observable
/// changes - every reader takes ring_tail, which is still the last
/// RING_MAX bytes.
const RING_SLACK: usize = RING_MAX;

/// Append output to a session's scrollback ring. Returns whether this
/// append trimmed, which is what tests/ring counts to prove the cost is
/// amortized rather than per-chunk.
fn ring_append(ring: &mut Vec<u8>, data: &[u8]) -> bool {
    ring.extend_from_slice(data);
    if ring.len() <= RING_MAX + RING_SLACK {
        return false;
    }
    let excess = ring.len() - RING_MAX;
    ring.drain(..excess);
    true
}

/// The part of a ring anyone else may see: its last RING_MAX bytes. The
/// buffer itself is allowed to sit above the cap between trims, and no
/// reader should ever learn that.
fn ring_tail(ring: &[u8]) -> &[u8] {
    &ring[ring.len().saturating_sub(RING_MAX)..]
}

#[cfg(test)]
mod ring_tests {
    use super::{ring_append, ring_tail, RING_MAX, RING_SLACK};

    /// What regressed: the ring trimmed to the cap on every append, so
    /// once a session had filled it every chunk memmoved half a megabyte,
    /// under the lock a keystroke needs. A timing test would only be able
    /// to say "slower"; counting trims says which shape the cost has, and
    /// cannot flake on a busy machine.
    #[test]
    fn trimming_is_amortized_rather_than_per_chunk() {
        const CHUNK: usize = 8 * 1024;
        const TOTAL: usize = 16 * 1024 * 1024;
        let chunk = vec![b'x'; CHUNK];
        let mut ring = Vec::new();
        let mut trims = 0usize;
        for _ in 0..(TOTAL / CHUNK) {
            if ring_append(&mut ring, &chunk) {
                trims += 1;
            }
        }
        let ceiling = TOTAL / RING_SLACK + 2;
        assert!(
            trims <= ceiling,
            "{trims} trims for {TOTAL} bytes; amortized would be at most {ceiling}"
        );
        // And the shape, not just the number: per-chunk trimming would be
        // one for nearly every one of these appends.
        assert!(
            trims * 8 < TOTAL / CHUNK,
            "{trims} trims over {} appends is per-chunk, not amortized",
            TOTAL / CHUNK
        );
    }

    #[test]
    fn the_buffer_never_runs_further_past_the_cap_than_the_slack() {
        let chunk = vec![b'x'; 8 * 1024];
        let mut ring = Vec::new();
        for _ in 0..4000 {
            ring_append(&mut ring, &chunk);
            assert!(
                ring.len() <= RING_MAX + RING_SLACK,
                "ring grew to {} bytes, past cap plus slack",
                ring.len()
            );
        }
        assert!(ring.len() >= RING_MAX, "a ring fed 32MB should be full");
    }

    /// The slack is an implementation detail of the append. Everything
    /// that reads a ring must still see the last RING_MAX bytes and
    /// nothing else, or scrollback and replay quietly change length.
    #[test]
    fn a_reader_still_sees_exactly_the_last_cap_bytes() {
        let mut ring = Vec::new();
        let mut written: Vec<u8> = Vec::new();
        let mut next: u8 = 0;
        for _ in 0..300 {
            let chunk: Vec<u8> = (0..4096)
                .map(|_| {
                    let b = next;
                    next = next.wrapping_add(1);
                    b
                })
                .collect();
            ring_append(&mut ring, &chunk);
            written.extend_from_slice(&chunk);
        }
        assert!(written.len() > RING_MAX + RING_SLACK, "test must overflow the ring");
        assert_eq!(ring_tail(&ring), &written[written.len() - RING_MAX..]);
    }

    #[test]
    fn a_ring_under_the_cap_is_all_tail() {
        let mut ring = Vec::new();
        assert!(!ring_append(&mut ring, b"hello"), "nothing to trim yet");
        assert_eq!(ring_tail(&ring), b"hello");
    }
}
const FLUSH_INTERVAL: Duration = Duration::from_secs(3);
/// Per-session transcript size cap; recording stops (with a notice) beyond it.
const HISTORY_MAX: u64 = 10 * 1024 * 1024;

/// Undo terminal modes a dead TUI may have left enabled in the replayed
/// scrollback: mouse tracking (1000/1002/1003/1005/1006 — the "mouse types
/// garbage" bug), bracketed paste, application cursor keys, alt screen, and
/// hidden cursor. Only for resurrection — on live reattach the replayed
/// modes match what the still-running app expects.
/// Remove the questions from recorded output before replaying it.
///
/// A terminal answers questions. Ask it what it is and it writes an
/// answer back up the pipe, as though someone had typed it. That is
/// correct when a running program asks - the answer is for that program -
/// and wrong when the question is a recording of one asked minutes ago,
/// because the answer arrives at a shell sitting at its prompt, which
/// shows it as typed text.
///
/// Reported as "random characters in every new window", and the
/// characters name the cause exactly: ?1;2c is a terminal's reply to
/// "what are you", twice, because the scrollback being replayed had been
/// asked twice.
///
/// Only replays are filtered. Live output keeps its questions, because a
/// program that asks one is waiting for the answer.
/// What a client gets when it attaches.
///
/// `undelivered` means nobody has ever been handed this session's output:
/// the ring is live output waiting for a reader, not a recording of a
/// conversation that already happened. The difference decides whether the
/// questions in it are still owed an answer - see the call site in
/// `Request::Attach`.
fn replay_for(ring: &[u8], undelivered: bool) -> String {
    let text = String::from_utf8_lossy(ring);
    let stripped = strip_queries(&text);
    // Deliver the questions only while the shell has said NOTHING else.
    //
    // A shell waiting on its opening handshake has drawn nothing at all -
    // that is the whole symptom - so a ring that is nothing but questions
    // is a shell still waiting to be answered, and the answer is owed.
    // The moment there is any real output in it, the shell got past its
    // handshake and anything still in there is a recording.
    //
    // "Never attached" on its own was too broad: a session created and
    // left unattached accumulates a full scrollback, and handing that over
    // unstripped replays every question in it - which is the "random
    // characters in every new window" bug, put back. The restore scene
    // caught that, because it seeds sessions without ever attaching them.
    if undelivered && stripped.trim().is_empty() {
        text.into_owned()
    } else {
        stripped
    }
}

/// Everything a reattaching window is handed at once: the scrollback
/// replay, a reset to a known state, and — when a full-screen program is
/// running right now — its screen rebuilt from `alt`.
///
/// That last part is the whole reason this is a function. `alt` is every
/// byte the program has drawn since it took over, which carries the modes
/// it turned on (mouse reporting, the alternate screen) as much as the
/// picture. Without replaying it, a reattach onto a live TUI runs the
/// reset — mouse reporting off, alternate screen off — and never puts them
/// back, because a program enables mouse reporting once at startup and a
/// redraw never repeats it. The window comes back looking right and the
/// wheel silently stops scrolling it: reported after reattaching to a
/// full-screen `gh` view. Replaying `alt` after the reset re-runs the
/// program's own `?1049h`/`?1000h`, so the mode comes back with the frame.
///
/// A session at a shell prompt has no `alt` (it is cleared the moment the
/// alternate screen is left), so the reset stands — which is what keeps a
/// program that left mouse reporting on from making the prompt unclickable.
fn build_attach_replay(ring: &[u8], alt: &[u8], in_alt: bool, undelivered: bool) -> String {
    let mut replay = replay_for(ring_tail(ring), undelivered);
    // Whatever the last program left switched on, the window attaching now
    // did not ask for — clear to a known state first.
    replay.push_str(MODE_RESET_INLINE);
    // A live full-screen program's screen, and the modes it set, are
    // reconstructed from the bytes it has drawn since it took over.
    if in_alt {
        replay.push_str(&String::from_utf8_lossy(alt));
    }
    replay
}

/// The scrollback a resurrected (cold → live) session is preloaded with:
/// the saved ring, a reset to a known mode state, a clear of the stale
/// lower frame, then the "session restored" divider.
///
/// The clear (ESC[J) is the point, and it is why this is a function rather
/// than three pushes inline. A saved ring is a raw byte stream that ends
/// wherever the pre-reboot shell left the cursor — a prompt with no
/// trailing newline, a half-drawn frame, a progress bar — which is almost
/// never the bottom row. Replaying it reconstructs that frame with the
/// cursor parked mid-screen and painted cells still below it. MODE_RESET
/// only puts the modes back and adds a newline; it does not clear. So
/// without the erase the divider and the fresh prompt are inserted into the
/// middle of that frame, and every cell the new prompt never repaints stays
/// on screen as a ghost that typing does not clear — reported after a
/// reboot. ESC[J erases from the insertion point to the end of the screen:
/// the history scrolled above stays, the stale lower frame goes, and the
/// fresh shell draws onto a clean slate. It must sit *after* the replayed
/// ring (clearing before it would only wipe the reset) and *before* the
/// divider (so the divider itself is not what a ghost overwrites).
fn build_restore_preload(disk_ring: &[u8], divider: &str) -> Vec<u8> {
    let mut ring = disk_ring.to_vec();
    ring.extend_from_slice(MODE_RESET.as_bytes());
    ring.extend_from_slice(b"\x1b[J");
    ring.extend_from_slice(divider.as_bytes());
    ring
}

fn strip_queries(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != 0x1b {
            // Copy up to the next escape as a slice rather than byte by
            // byte. A byte is not a character: pushing them individually
            // turns every accent, box-drawing line and emoji in the
            // scrollback into mojibake, and box-drawing is what
            // full-screen programs are made of. Escape is ASCII, so this
            // always lands on a character boundary.
            let next = b[i..].iter().position(|&c| c == 0x1b).map_or(b.len(), |n| i + n);
            out.push_str(&s[i..next]);
            i = next;
            continue;
        }
        if i + 1 >= b.len() {
            out.push_str(&s[i..]);
            break;
        }
        match b[i + 1] {
            // CSI: parameters, then a final byte saying what it was.
            b'[' => {
                let mut j = i + 2;
                while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                    j += 1;
                }
                if j >= b.len() {
                    out.push_str(&s[i..]);
                    break;
                }
                let params = &b[i + 2..j];
                let private = params.first() == Some(&b'>');
                let dollar = params.last() == Some(&b'$');
                let drop = match b[j] {
                    // Device attributes. There is no CSI ... c that is
                    // output rather than a question.
                    b'c' => true,
                    // Device status and cursor position reports.
                    b'n' => true,
                    // DECRQM is CSI ... $ p; plain CSI ... p is not a
                    // question and is left alone.
                    b'p' => dollar,
                    // XTVERSION is CSI > q. CSI <n> q is the cursor
                    // shape, which is ordinary output and must survive.
                    b'q' => private,
                    _ => false,
                };
                if !drop {
                    out.push_str(&s[i..=j]);
                }
                i = j + 1;
            }
            // OSC: a colour query is OSC <n> ; ? and gets an answer.
            b']' => {
                let mut j = i + 2;
                while j < b.len() && b[j] != 0x07 && !(b[j] == 0x1b && j + 1 < b.len() && b[j + 1] == 0x5c) {
                    j += 1;
                }
                let end = if j < b.len() && b[j] == 0x07 { j } else { j.min(b.len().saturating_sub(1)) };
                let asks = s.get(i + 2..j).map(|body| body.ends_with('?')).unwrap_or(false);
                if !asks {
                    out.push_str(&s[i..=end]);
                }
                i = end + 1;
            }
            _ => {
                out.push_str(&s[i..i + 2]);
                i += 2;
            }
        }
    }
    out
}

/// Keeps full-screen output out of the scrollback.
///
/// A terminal never puts alternate-screen output into scrollback. That is
/// what the alternate screen is for: vim switches to a scratch buffer,
/// draws there, and on exit switches back, leaving what was on screen
/// before it untouched.
///
/// Recording it anyway means a restored session replays a stream that is
/// mostly absolute cursor moves and screen clears - go to row 12 column
/// 40, draw, clear to end of screen, home - into a terminal that is not
/// on an alternate screen, at a different size, at a different scroll
/// position. Every one of those lands in the normal buffer over whatever
/// was there, which is why a restored vim session looks like shredded
/// pieces of itself.
///
/// So the ring gets what a terminal's scrollback would have: everything
/// outside the alternate screen, and nothing from inside it. The
/// transcript on disk still gets every byte - it is a record of what
/// happened, not a picture of a screen.
#[derive(Default)]
struct RingFilter {
    in_alt: bool,
    /// Held mid-picture. A DCS string can be longer than PENDING_MAX by
    /// three orders of magnitude, so the usual "give up and keep it"
    /// rule would emit half of one into the scrollback.
    in_dcs: bool,
    /// An escape sequence split across two reads. Held until it can be
    /// judged, because deciding on half of one is how a filter starts
    /// eating output it meant to keep.
    pending: Vec<u8>,
}

/// Where a device control string ends, counted from its first byte
/// after `ESC P`.
///
/// Either `ESC \` (the proper string terminator) or a bare BEL, which
/// some programs use and every terminal accepts. Returns the index just
/// past the terminator.
fn find_st(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x07 {
            return Some(i + 1);
        }
        if buf[i] == 0x1b {
            // A lone ESC at the very end is undecidable until more
            // arrives; anything else beginning with ESC is the end.
            if i + 1 >= buf.len() {
                return None;
            }
            if buf[i + 1] == b'\\' {
                return Some(i + 2);
            }
        }
        i += 1;
    }
    None
}

/// Longest sequence worth waiting for. Past this, whatever is being held
/// was not a mode change, and holding more of it would be a slow leak.
const PENDING_MAX: usize = 64;

/// How much of a full-screen program's drawing is held so that somebody
/// joining mid-program can be shown the screen. Two hundred kilobytes is
/// a few dozen repaints of a large terminal - enough to have caught a
/// whole frame, small enough that a session holding one costs nothing
/// worth measuring.
const ALT_SCREEN_MAX: usize = 200 * 1024;

impl RingFilter {
    /// The part of this chunk that belongs in the scrollback.
    fn keep(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(chunk);
        // Still inside a picture from a previous read: swallow up to its
        // terminator before anything else is looked at.
        if self.in_dcs {
            match find_st(&input) {
                Some(end) => {
                    input.drain(..end);
                    self.in_dcs = false;
                }
                None => {
                    // Keep only enough to recognise a terminator split
                    // across the boundary. Holding the whole picture
                    // would be storing the thing we are refusing to
                    // store.
                    let tail = input.len().saturating_sub(2);
                    self.pending = input[tail..].to_vec();
                    return Vec::new();
                }
            }
        }
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        while i < input.len() {
            if input[i] != 0x1b {
                let next = input[i..]
                    .iter()
                    .position(|&c| c == 0x1b)
                    .map_or(input.len(), |n| i + n);
                if !self.in_alt {
                    out.extend_from_slice(&input[i..next]);
                }
                i = next;
                continue;
            }
            // An escape with nothing after it yet.
            if i + 1 >= input.len() {
                if input.len() - i <= PENDING_MAX {
                    self.pending = input[i..].to_vec();
                    return out;
                }
                if !self.in_alt {
                    out.extend_from_slice(&input[i..]);
                }
                return out;
            }
            // DCS - a device control string, which on a terminal that
            // draws pictures means a picture. Dropped from the ring
            // entirely, for the same reason the alternate screen is: a
            // sixel is tens or hundreds of kilobytes of pixel data
            // against a ring capped at 512KB, so one chart would evict
            // every line of text in the session and a replay would hand
            // a fresh terminal a picture with no conversation around it.
            //
            // The window still draws it live - see the image addon in
            // main.ts. What is refused here is keeping it, which is the
            // same bargain full-screen programs get.
            if input[i + 1] == b'P' {
                match find_st(&input[i + 2..]) {
                    Some(end) => {
                        i = i + 2 + end;
                        continue;
                    }
                    None => {
                        // Not finished yet. A picture arrives over many
                        // reads and the terminator may be thousands of
                        // bytes away, so this is the one case that holds
                        // more than PENDING_MAX - the alternative is
                        // emitting half a sixel into the scrollback and
                        // deciding about the other half later.
                        self.pending = input[i..].to_vec();
                        self.in_dcs = true;
                        return out;
                    }
                }
            }
            if input[i + 1] != b'[' {
                // Two-byte escapes: not a mode change, and short enough
                // that waiting for more is never needed.
                if !self.in_alt {
                    out.extend_from_slice(&input[i..i + 2]);
                }
                i += 2;
                continue;
            }
            // CSI: parameters, then a final byte.
            let mut j = i + 2;
            while j < input.len() && !(0x40..=0x7e).contains(&input[j]) {
                j += 1;
            }
            if j >= input.len() {
                if input.len() - i <= PENDING_MAX {
                    self.pending = input[i..].to_vec();
                    return out;
                }
                if !self.in_alt {
                    out.extend_from_slice(&input[i..]);
                }
                return out;
            }
            let params = &input[i + 2..j];
            let toggles_alt = (input[j] == b'h' || input[j] == b'l')
                && params.first() == Some(&b'?')
                && params[1..]
                    .split(|&c| c == b';')
                    .filter_map(|p| std::str::from_utf8(p).ok())
                    .filter_map(|p| p.parse::<u32>().ok())
                    .any(|n| n == 47 || n == 1047 || n == 1049);
            if toggles_alt {
                // The switch itself is dropped as well: a replay that
                // carries it would put the terminal on an alternate
                // screen it never left.
                self.in_alt = input[j] == b'h';
            } else if !self.in_alt {
                out.extend_from_slice(&input[i..=j]);
            }
            i = j + 1;
        }
        out
    }
}

/// The same reset without the newline, for replays that are handed to a
/// terminal someone is about to use rather than to a viewer.
///
/// Every replay needs it, not just the resurrected ones. A program that
/// turned mouse reporting on leaves that in the scrollback, and a window
/// attaching afterwards replays it and turns mouse reporting on in a
/// terminal nobody asked to. Dragging then sends mouse events to the
/// shell instead of selecting, so text cannot be selected or copied -
/// in a brand new window, which is the confusing part, because the
/// window is new and the mode it inherited is not.
/// Three of these are not modes at all, and they are the ones a reboot
/// needs most.
///
/// A program that exits normally puts back what it set. A program that is
/// killed - which is what a reboot is, to everything running in it - puts
/// back nothing, and whatever it had set is sitting in the scrollback
/// ring, to be replayed into a fresh terminal when the session is
/// restored. The replay faithfully re-sets every mode and never reaches
/// the sequence that would have cleared them, because that sequence was
/// never written.
///
/// So the scrolling region (DECSTBM), autowrap (DECAWM) and origin mode
/// (DECOM) are reset here too. A leftover region is the worst of them: it
/// is not a visual glitch but a terminal that scrolls a band of itself and
/// leaves the rest still, long after the program that asked for it is
/// gone - and nothing about a restored session suggests why.
///
/// The region's reset is wrapped in a cursor save and restore (DECSC,
/// DECRC) because DECSTBM homes the cursor. Bare, it parked the cursor at
/// the top left after every replay: the restore preload's ESC[J then
/// erased the replayed output it was meant to sit under, and ConPTY, asked
/// where the cursor was, painted its fresh screen from row 1 over the
/// rest - "Start a shell here" on an ended session showed an empty screen
/// with nothing above it to scroll back to. Origin mode and the alternate
/// screen are reset before the save, so what is restored is a position on
/// the main screen.
const MODE_RESET_INLINE: &str =
    "[?1000l[?1002l[?1003l[?1005l[?1006l[?2004l[?1l[?1049l[?47l[?1004l[?9001l[?25h[?7h[?6l7[r8[0m";

const MODE_RESET: &str =
    "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?1049l\x1b[?47l\x1b[?1004l\x1b[?9001l\x1b[?25h\x1b[?7h\x1b[?6l\x1b7\x1b[r\x1b8\x1b[0m\r\n";

/// Wraps the user's prompt (after their profile has set it up) so every
/// prompt also emits OSC 9;9 with the current directory — the same
/// convention Windows Terminal uses for cwd tracking. Also mirrors $pwd
/// into $global:__gtpwd for the predictor (class methods can't see $pwd).
const PROMPT_CMD: &str = r#"$global:__gtp = $function:prompt; $global:__gtbid = -1; $global:__gta = $false; $function:prompt = { $__ok = $?; $__x = $LASTEXITCODE; $global:__gtpwd = "$pwd"; $__e = [char]27; $__b = [char]7; $__pre = ''; $__h = Get-History -Count 1; if ($__h -and $__h.Id -ne $global:__gtbid) { $global:__gtbid = $__h.Id; if ($global:__gta) { $__c = if ($__ok) { 0 } elseif ($__x -is [int] -and $__x -ne 0) { $__x } else { 1 }; $__pre = "$__e]133;D;$__c$__b" } }; $global:__gta = $true; $__pre + "$__e]133;A$__b" + "$(& $global:__gtp)" + "$__e]9;9;$pwd$__b" + "$__e]133;B$__b" }"#;

/// PROMPT_CMD plus command logging: each prompt appends the command that
/// just ran (cwd TAB commandline) to commands.log — the data source for
/// the per-directory predictor. Used when history recording is enabled.
const PROMPT_CMD_LOG: &str = r#"$global:__gtp = $function:prompt; $global:__gtlog = Join-Path $env:LOCALAPPDATA 'GTerminal\commands.log'; $global:__gtbid = -1; $global:__gta = $false; $function:prompt = { $__ok = $?; $__x = $LASTEXITCODE; $global:__gtpwd = "$pwd"; $__e = [char]27; $__b = [char]7; $__pre = ''; $__h = Get-History -Count 1; if ($__h -and $__h.Id -ne $global:__gtbid -and $global:__gta) { $global:__gtbid = $__h.Id; $__c = if ($__ok) { 0 } elseif ($__x -is [int] -and $__x -ne 0) { $__x } else { 1 }; $__pre = "$__e]133;D;$__c$__b"; try { Add-Content -LiteralPath $global:__gtlog -Value ("$pwd" + [char]9 + ($__h.CommandLine -replace "[`r`n]+", ' ')) -ErrorAction SilentlyContinue } catch {} }; $global:__gta = $true; $__pre + "$__e]133;A$__b" + "$(& $global:__gtp)" + "$__e]9;9;$pwd$__b" + "$__e]133;B$__b" }"#;

/// OSC 133 shell integration, appended to whichever prompt hook is in
/// use. Emitted from the prompt because that is the only place PowerShell
/// gives us that runs between commands:
///
///   D;<code>  closes the command that just ran — it arrives at the *top
///             of the next prompt*, which is the first moment the shell
///             can know how it went
///   A         this prompt starts here
///   B         the prompt has finished printing; typing starts here
///
/// C (output starts) is deliberately absent: PowerShell has no
/// about-to-execute hook, and a mark we cannot place honestly is worse
/// than no mark.
///
/// The exit code is not simply $LASTEXITCODE, which only native
/// executables set — a failing cmdlet leaves it stale from whatever ran
/// before, so reading it alone reports failures as successes, or blames
/// an innocent command for an old failure. $? decides first;
/// $LASTEXITCODE is only trusted to supply the number.
///
/// The history id check distinguishes "a command finished" from "the
/// prompt was redrawn" — pressing Enter on an empty line runs nothing and
/// must not close a block.
/// A real PSReadLine predictor plugin (ICommandPredictor) fed by
/// commands.log: suggests full commands you've run before, ranked by
/// frequency and recency with a strong boost for the current directory.
/// Written to state_dir()\predictor.ps1 at daemon startup and dot-sourced
/// by session init inside try/catch — on PowerShell < 7.2 (no subsystem
/// API) the dot-source fails quietly and PSReadLine's own history
/// prediction still applies.
const PREDICTOR_PS: &str = r#"# GTerminal command predictor. Regenerated by the daemon at startup.
class GTermPredictor : System.Management.Automation.Subsystem.Prediction.ICommandPredictor {
  [guid]$Id = [guid]::NewGuid()
  [string]$Name = 'gterm'
  [string]$Description = 'GTerminal cross-session, per-directory command suggestions'
  hidden [string[]]$_db = @()
  hidden [datetime]$_loaded = [datetime]::MinValue
  hidden [string]$_log = (Join-Path $env:LOCALAPPDATA 'GTerminal\commands.log')

  [System.Management.Automation.Subsystem.Prediction.SuggestionPackage] GetSuggestion(
      [System.Management.Automation.Subsystem.Prediction.PredictionClient]$client,
      [System.Management.Automation.Subsystem.Prediction.PredictionContext]$context,
      [System.Threading.CancellationToken]$cancellationToken) {
    $empty = [System.Management.Automation.Subsystem.Prediction.SuggestionPackage][System.Activator]::CreateInstance([System.Management.Automation.Subsystem.Prediction.SuggestionPackage])
    $text = $context.InputAst.Extent.Text
    if ([string]::IsNullOrWhiteSpace($text) -or $text.Length -lt 2) { return $empty }
    $now = [datetime]::UtcNow
    if (($now - $this._loaded).TotalSeconds -gt 5) {
      $this._loaded = $now
      try { $this._db = [string[]](Get-Content -LiteralPath $this._log -Tail 1500 -ErrorAction Stop) } catch { $this._db = [string[]]@() }
    }
    $here = [string]$global:__gtpwd
    $scores = @{}
    $n = $this._db.Count
    for ($i = 0; $i -lt $n; $i++) {
      $line = $this._db[$i]
      $tab = $line.IndexOf([char]9)
      if ($tab -lt 1) { continue }
      $cmd = $line.Substring($tab + 1).Trim()
      if ($cmd.Length -le $text.Length) { continue }
      if (-not $cmd.StartsWith($text, [System.StringComparison]::OrdinalIgnoreCase)) { continue }
      $pts = 1 + [int](10 * $i / [math]::Max(1, $n))
      if ($here -and $line.Substring(0, $tab) -eq $here) { $pts += 40 }
      if ($scores.ContainsKey($cmd)) { $scores[$cmd] += $pts } else { $scores[$cmd] = $pts }
    }
    if ($scores.Count -eq 0) { return $empty }
    $list = [System.Collections.Generic.List[System.Management.Automation.Subsystem.Prediction.PredictiveSuggestion]]::new()
    foreach ($kv in ($scores.GetEnumerator() | Sort-Object -Property Value -Descending | Select-Object -First 5)) {
      $list.Add([System.Management.Automation.Subsystem.Prediction.PredictiveSuggestion]::new([string]$kv.Key))
    }
    return [System.Management.Automation.Subsystem.Prediction.SuggestionPackage]::new($list)
  }
}
[System.Management.Automation.Subsystem.SubsystemManager]::RegisterSubsystem(
  [System.Management.Automation.Subsystem.SubsystemKind]::CommandPredictor, [GTermPredictor]::new())
"#;

/// Bumped whenever a request is added, so a window can tell whether the
/// daemon it found is old enough to lack something it needs.
///
/// The daemon deliberately outlives the app that started it — sessions
/// live in it, and closing every window leaves it running — so an update
/// replaces the binary while the old daemon keeps serving. A window then
/// talks to a daemon from the previous release. See
/// docs/daemon-protocol.md.
///
/// 1: `peek` (read a session's scrollback without resurrecting it), and
///    the first version to report this number at all. A daemon that
///    reports nothing is older than this.
/// 2: `{"ev":"taken"}` to a client whose session another window has just
///    attached to.
/// 3: every connection presents the token from `daemon.token` as its
///    first line. A daemon that does not ask for one is a daemon from
///    before that rule, and the window retires it rather than talking
///    to something anything on the machine could also talk to.
pub const PROTOCOL: u32 = 3;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    List,
    Create {
        cols: u16,
        rows: u16,
        #[serde(default)]
        shell: Option<String>,
        /// Explicit start directory (session templates); overrides
        /// config.default_cwd. Falls back to home if not a directory.
        #[serde(default)]
        cwd: Option<String>,
        /// A command to run once the shell has drawn its first prompt.
        ///
        /// Delivered through pending_input, which is what makes it land:
        /// bytes written into a shell that is still starting are
        /// dropped while ConPTY initialises, so "type it immediately"
        /// is "type it into nothing" about half the time. The prompt
        /// hook's cwd report is the signal the shell is ready - the
        /// same one the Claude Code resume already waits for.
        ///
        /// Executed, not pre-typed: a template that says `npm run dev`
        /// means run it, and a command sitting typed-but-not-run at a
        /// prompt is one keystroke from either running or being erased,
        /// which is worse than either.
        #[serde(default)]
        command: Option<String>,
        /// Started with no window to show it (`gterminal-cli new`): the
        /// daemon answers the shell's opening cursor question itself,
        /// which is otherwise the window's to answer on attach. Without
        /// it a shell under ConPTY draws nothing and runs nothing - the
        /// command included - until somebody opens it.
        #[serde(default)]
        headless: bool,
    },
    Kill { id: u32 },
    Attach { id: u32 },
    /// Read a session's scrollback without attaching to it.
    ///
    /// Attaching to a session whose shell has ended *resurrects* it — a
    /// new process, started for you because you looked. Peek is how the
    /// window can show you what was in a session and let you decide
    /// afterwards whether you want a shell in it.
    Peek { id: u32 },
    /// Name a session, or clear its name with null. The daemon keeps it,
    /// so a window, the phone and the command line all call it the same.
    Name {
        id: u32,
        #[serde(default)]
        name: Option<String>,
    },
    /// Keep this connection open and push every session's agent changes
    /// on it (`{ev:"agent",id,agent}`), its renames (`{ev:"name",id,name}`)
    /// and its end (`{ev:"gone",id}`): what `gterminal-cli wait` waits on,
    /// without polling.
    Subscribe,
    Write { data: String },
    /// Type into a session addressed by id, without attaching to it.
    ///
    /// `write` goes to whatever *this connection* attached to, and
    /// attaching takes the session away from the window that has it open
    /// - "one attacher at a time, and the newest wins". That rule is
    /// right for two windows and exactly wrong for the remote page: a
    /// phone sending one Ctrl-C must not pull the tab out from under the
    /// person at the keyboard, which is what reusing attach would do.
    ///
    /// Deliberately NOT behind a protocol bump, for the reason spelled
    /// out on `Shutdown`: a bump marks every daemon now running as stale
    /// and shows its user a restart notice. Advertised in `can` instead,
    /// and a daemon too old to know the verb answers "bad request",
    /// which the remote server reports as what it is rather than
    /// swallowing.
    Send { id: u32, data: String },
    /// Receive a session's output without taking it.
    ///
    /// Attach *moves* a session: the newest attacher wins and whoever
    /// had it is told it was taken. That is right for windows, which is
    /// what it was written for, and wrong for anything that only wants
    /// to watch - looking at a session from a phone must not take it out
    /// of the window on the desk.
    ///
    /// Everything the pty produces goes to an observer, including what
    /// the ring refuses to keep: a full-screen program's repaints are
    /// not scrollback, but they are exactly what somebody watching wants
    /// to see. Advertised in `can`, like `send`.
    Observe { id: u32 },
    Resize { cols: u16, rows: u16 },
    Detach,
    /// Stand down: checkpoint everything and exit.
    ///
    /// A Store update replaces the package while the daemon keeps running
    /// from its own copy, so a new window meets the previous release's
    /// daemon. Until now the only way to replace it was `taskkill /F`,
    /// which ends every shell it was holding - the app says so before
    /// doing it, but "lose your shells" is a poor only-option.
    ///
    /// `when_idle` is the graceful half: the daemon stops taking on
    /// anything new and exits once its last live session has gone, so the
    /// next request starts the new build's daemon and nobody loses a
    /// shell. Cold sessions do not hold it open - those are on disk and
    /// the new daemon finds them there.
    ///
    /// Deliberately NOT behind a protocol bump. A bump would mark every
    /// daemon now running as stale and show its user the restart notice
    /// for a feature that only helps the update after this one. The client
    /// asks, and falls back to killing when the answer is "unknown
    /// request" - which is what a daemon too old to know this verb says.
    Shutdown {
        #[serde(default)]
        when_idle: bool,
    },
    /// What a coding agent in this session says it is doing
    /// (docs/agent-status.md). Sent by its hooks, through the reporter
    /// program; `pid` is the reporter's own, from which the daemon finds
    /// the agent's process and clears the state when it ends.
    Report {
        id: u32,
        agent: String,
        state: crate::agent::AgentState,
        #[serde(default)]
        conversation: Option<String>,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// The person has looked at this session: a finished agent's `done`
    /// becomes `idle`. Sent by a window, which is the only thing that
    /// knows what is on screen.
    Seen { id: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: u32,
    pub created_ms: u64,
    pub attached: bool,
    pub alive: bool,
    /// Set when the session is in its "oops" grace window: it will be
    /// purged for real at this timestamp unless restored first.
    pub expires_ms: Option<u64>,
    /// Programs currently running inside the session (exe names), for
    /// tab icons and restore hints.
    pub running: Vec<String>,
    /// Current working directory (from the OSC 9;9 prompt hook), used
    /// for distinctive tab labels.
    pub cwd: String,
    /// Shell profile this session runs ("auto"/"pwsh"/"powershell"/"cmd").
    pub shell: String,
    /// The pty's size. Anything rendering this session's output without
    /// owning it needs the width it was written at; zero means a cold
    /// session, whose pty is gone.
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    /// The shell process's PID. A tab maps to a process tree through this:
    /// whatever is running inside the session (a `claude`, say) is a
    /// descendant of this pid, so surfacing it is how a person tells which
    /// of several identical processes belongs to which tab. None for a cold
    /// session, whose process is gone.
    #[serde(default)]
    pub pid: Option<u32>,
    /// The session's name, as a person or `gterminal-cli new --name`
    /// gave it. Absent when it has none, and from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The agent running in it, if one has reported. Absent from older
    /// daemons, and for a session with no agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::agent::AgentInfo>,
}

/// The "oops I screwed up" window: killed sessions keep their process
/// running (hidden) and exited sessions keep their checkpoint, for this
/// long, so a restore can undo the mistake. Configurable via
/// config.json {"grace_minutes": N}; 0 disables the grace entirely.
/// User config from %LOCALAPPDATA%\GTerminal\config.json ({} if absent).
pub fn read_config() -> serde_json::Value {
    std::fs::read_to_string(state_dir().join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

pub fn write_config(value: &serde_json::Value) -> Result<(), String> {
    std::fs::create_dir_all(state_dir()).map_err(|e| e.to_string())?;
    std::fs::write(
        state_dir().join("config.json"),
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn grace_ms() -> Option<u64> {
    // Fractions are allowed - 0.05 is three seconds - which is what lets a
    // test watch a grace window run out without waiting minutes for it.
    let minutes = read_config()
        .get("grace_minutes")
        .and_then(|g| g.as_f64())
        .unwrap_or(5.0);
    if minutes <= 0.0 || !minutes.is_finite() {
        None
    } else {
        Some((minutes * 60_000.0).round() as u64)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Meta {
    id: u32,
    created_ms: u64,
    cwd: String,
    #[serde(default)]
    running: Vec<String>,
    /// Shell profile ("auto" | "pwsh" | "powershell" | "cmd") so the same
    /// shell comes back after a reboot resurrection.
    #[serde(default)]
    shell: String,
    /// Whether anyone ever typed into this session. See `worth_keeping`.
    ///
    /// Defaults to true so that records written before this existed are
    /// kept: the flag is missing, not false, and deleting someone's
    /// scrollback on the strength of a field we never wrote would be the
    /// worst possible reading of "we are not sure".
    #[serde(default = "yes")]
    saw_input: bool,
    /// The agent last reporting in the session and its conversation, so a
    /// session brought back after a reboot resumes exactly that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation: Option<String>,
    /// The session's name (Request::Name), so it outlives a reboot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod ring_filter_tests {
    use super::RingFilter;

    const ESC: u8 = 27;

    fn keep_all(chunks: &[&str]) -> String {
        let mut f = RingFilter::default();
        let mut out = Vec::new();
        for c in chunks {
            out.extend_from_slice(&f.keep(c.as_bytes()));
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn esc(rest: &str) -> String {
        format!("{}{}", ESC as char, rest)
    }

    /// The point of the whole thing: what vim drew is not scrollback, and
    /// replaying it into a normal buffer is what makes a restored session
    /// look like shredded pieces of itself.
    #[test]
    fn what_a_full_screen_program_drew_is_not_kept() {
        let session = format!(
            "{}{}{}{}",
            "before vim",
            esc("[?1049h"),
            esc("[2J") + &esc("[H") + "~ ~ ~ a whole editor",
            esc("[?1049l") + "after vim"
        );
        assert_eq!(keep_all(&[&session]), "before vimafter vim");
    }

    /// A picture is not scrollback either.
    ///
    /// Sixel data is tens or hundreds of kilobytes against a ring capped
    /// at half a megabyte, so one chart would evict every line of text
    /// in the session - and a replay would hand a fresh terminal a
    /// picture with no conversation around it. The window still draws
    /// it live; what is refused is keeping it.
    #[test]
    fn a_picture_is_not_kept() {
        let drawn = format!("{}{}{}", "before ", esc("Pq#0;2;0;0;0#0~~~~") + &esc("\\"), "after");
        assert_eq!(keep_all(&[&drawn]), "before after");
    }

    /// The other terminator. Some programs end a DCS with a bare BEL and
    /// every terminal accepts it, so a filter that only knows ESC \
    /// swallows the rest of the session waiting for one.
    #[test]
    fn a_picture_ended_with_bel_is_also_recognised() {
        let drawn = format!("a{}\u{7}b", esc("Pq#0~~~~"));
        assert_eq!(keep_all(&[&drawn]), "ab");
    }

    /// The case that makes this more than a one-line match: a picture
    /// arrives over many reads, and its terminator can be a hundred
    /// kilobytes from its start - far past the point where the filter
    /// gives up on an ordinary sequence and keeps it.
    #[test]
    fn a_picture_split_across_many_reads_is_still_dropped() {
        let mut f = RingFilter::default();
        let mut out = Vec::new();
        out.extend_from_slice(&f.keep(b"start"));
        out.extend_from_slice(&f.keep(format!("{}Pq#0", ESC as char).as_bytes()));
        for _ in 0..200 {
            out.extend_from_slice(&f.keep(&vec![b'~'; 1024]));
        }
        out.extend_from_slice(&f.keep(format!("{}\\end", ESC as char).as_bytes()));
        assert_eq!(String::from_utf8_lossy(&out), "startend");
    }

    /// And the terminator split down the middle, which is where a
    /// "keep the last two bytes" rule earns its place.
    #[test]
    fn a_terminator_split_across_reads_is_still_found() {
        let mut f = RingFilter::default();
        let mut out = Vec::new();
        out.extend_from_slice(&f.keep(format!("A{}Pq~~~~", ESC as char).as_bytes()));
        out.extend_from_slice(&f.keep(&[ESC]));
        out.extend_from_slice(&f.keep(b"\\B"));
        assert_eq!(String::from_utf8_lossy(&out), "AB");
    }

    /// Text around a picture survives it. The failure this guards is a
    /// filter that, having found a DCS, eats everything after it.
    #[test]
    fn what_comes_after_a_picture_is_still_scrollback() {
        let s = format!(
            "one{}two{}three",
            esc("Pqpicture") + &esc("\\"),
            esc("Pqanother") + &esc("\\")
        );
        assert_eq!(keep_all(&[&s]), "onetwothree");
    }

    /// The older spellings do the same thing and have to be recognised,
    /// or a program using one fills the scrollback with its own drawing.
    #[test]
    fn the_older_spellings_count_too() {
        for (on, off) in [("[?47h", "[?47l"), ("[?1047h", "[?1047l")] {
            let s = format!("a{}drawn{}b", esc(on), esc(off));
            assert_eq!(keep_all(&[&s]), "ab", "for {on}");
        }
    }

    /// Reads land where the operating system decides, not on sequence
    /// boundaries. Judging half a sequence is how a filter starts eating
    /// output it meant to keep.
    #[test]
    fn a_switch_split_across_reads_is_still_seen() {
        assert_eq!(keep_all(&["keep", &esc("[?10"), "49h", "hidden", &esc("[?1049l"), "kept"]), "keepkept");
        // And byte at a time, which is the worst case.
        let whole = format!("A{}X{}B", esc("[?1049h"), esc("[?1049l"));
        let mut f = RingFilter::default();
        let mut out = Vec::new();
        for b in whole.as_bytes() {
            out.extend_from_slice(&f.keep(&[*b]));
        }
        assert_eq!(String::from_utf8_lossy(&out), "AB");
    }

    /// Ordinary output has to survive untouched - colours, cursor moves,
    /// text - because that is what scrollback is made of.
    #[test]
    fn ordinary_output_is_kept() {
        let normal = format!("{}red{} plain {}", esc("[31m"), esc("[0m"), esc("[2K"));
        assert_eq!(keep_all(&[&normal]), normal);
        assert_eq!(keep_all(&["no escapes at all"]), "no escapes at all");
    }

    /// A session detached while still inside a full-screen program keeps
    /// everything before it and nothing after, rather than everything.
    #[test]
    fn output_after_an_unclosed_switch_is_dropped() {
        assert_eq!(keep_all(&["shell output", &esc("[?1049h"), "editor drawing"]), "shell output");
    }

    /// Not every escape is a mode change, and a long run after one must
    /// not be held forever waiting to find out.
    #[test]
    fn a_long_unterminated_sequence_is_released() {
        let long = format!("{}[{}", ESC as char, "0".repeat(200));
        let kept = keep_all(&[&long]);
        assert!(kept.len() > 100, "held on to {} bytes", kept.len());
    }

    /// Two-byte escapes are ordinary output and are not mode changes.
    #[test]
    fn two_byte_escapes_pass_through() {
        assert_eq!(keep_all(&[&esc("=")]), esc("="));
        assert_eq!(keep_all(&[&esc(">")]), esc(">"));
    }
}

#[cfg(test)]
mod replay_query_tests {
    use super::strip_queries;

    // Written as numbers rather than escapes: this file has been rewritten
    // through enough layers today that a backslash is not a safe thing to
    // rely on.
    const ESC: char = 27 as char;
    const BEL: char = 7 as char;

    /// The report: "?1;2c?1;2c" in every new window. That is a terminal
    /// answering "what are you" twice, because the scrollback being
    /// replayed carried the question twice, and the answer arrived at a
    /// shell sitting at its prompt, which showed it as typed text.
    #[test]
    fn a_device_attributes_question_is_not_replayed() {
        assert_eq!(strip_queries(&format!("hello{ESC}[cworld")), "helloworld");
        assert_eq!(strip_queries(&format!("{ESC}[0c")), "");
        assert_eq!(strip_queries(&format!("{ESC}[>c")), "");
        assert_eq!(strip_queries(&format!("{ESC}[>0c")), "");
    }

    /// Same class: ask where the cursor is and the answer is typed at
    /// whatever is reading.
    #[test]
    fn status_questions_are_not_replayed() {
        assert_eq!(strip_queries(&format!("a{ESC}[6nb")), "ab");
        assert_eq!(strip_queries(&format!("a{ESC}[5nb")), "ab");
        assert_eq!(strip_queries(&format!("a{ESC}[?6nb")), "ab");
    }

    #[test]
    fn mode_questions_are_not_replayed() {
        assert_eq!(strip_queries(&format!("x{ESC}[?2026$py")), "xy");
        assert_eq!(strip_queries(&format!("x{ESC}[4$py")), "xy");
    }

    /// Most of a transcript is not a question, and has to come through
    /// exactly as recorded.
    #[test]
    fn ordinary_output_is_untouched() {
        let drawing = format!("{ESC}[31mred{ESC}[0m {ESC}[2J{ESC}[H{ESC}[10;20Hhere");
        assert_eq!(strip_queries(&drawing), drawing);
        assert_eq!(strip_queries("plain text"), "plain text");
        assert_eq!(strip_queries(""), "");
    }

    /// CSI <n> q sets the cursor shape and is ordinary output. Only the
    /// private form, CSI > q, asks anything. Dropping the first would
    /// change how every replayed session looks.
    #[test]
    fn the_cursor_shape_is_not_a_question() {
        assert_eq!(strip_queries(&format!("{ESC}[1 q")), format!("{ESC}[1 q"));
        assert_eq!(strip_queries(&format!("{ESC}[5q")), format!("{ESC}[5q"));
        assert_eq!(strip_queries(&format!("{ESC}[>q")), "");
    }

    /// A title is not a question; a colour query is.
    #[test]
    fn titles_survive_and_colour_questions_do_not() {
        let title = format!("{ESC}]0;a title{BEL}");
        assert_eq!(strip_queries(&title), title);
        assert_eq!(strip_queries(&format!("{ESC}]11;?{BEL}")), "");
    }

    /// Text is not bytes. An earlier version rebuilt the output byte by
    /// byte, which turns every accent, box-drawing line and emoji into
    /// mojibake - and box-drawing is what full-screen programs are made
    /// of, so it would have corrupted exactly the replays people care
    /// most about seeing intact.
    #[test]
    fn characters_outside_ascii_survive() {
        let drawn = format!("{ESC}[32m┌──────┐ café 🎉 ✓{ESC}[0m");
        assert_eq!(strip_queries(&drawn), drawn);
        // And still strips, with the text either side kept whole.
        assert_eq!(
            strip_queries(&format!("┌─┐{ESC}[6n└─┘")),
            "┌─┐└─┘"
        );
    }

    /// A ring buffer is a window onto a stream and can begin or end
    /// mid-sequence. Half a question is not worth losing the rest over.
    #[test]
    fn a_truncated_sequence_does_not_eat_the_transcript() {
        assert_eq!(strip_queries(&format!("done{ESC}[")), format!("done{ESC}["));
    }
}

#[cfg(test)]
mod second_daemon_tests {
    use super::another_daemon_is_serving;

    /// A live daemon must keep its port file. The alternative is what was
    /// observed: the newcomer writes its own port, and every session in
    /// the running daemon becomes unfindable while still running.
    #[test]
    fn a_daemon_that_answers_keeps_its_port_file() {
        assert!(another_daemon_is_serving(Some("54409"), |p| p == 54409));
    }

    /// A port file left behind by a daemon that died must not stop the
    /// next one starting - that would turn a crash into a terminal that
    /// never comes back.
    #[test]
    fn a_stale_port_file_is_not_an_obstacle() {
        assert!(!another_daemon_is_serving(Some("54409"), |_| false));
    }

    #[test]
    fn no_port_file_at_all_is_the_ordinary_first_start() {
        assert!(!another_daemon_is_serving(None, |_| panic!("must not probe")));
    }

    /// Junk in the file is treated as no file rather than as a reason to
    /// refuse to start, and must not be probed as though it were a port.
    #[test]
    fn junk_is_not_a_port() {
        assert!(!another_daemon_is_serving(Some(""), |_| panic!("must not probe")));
        assert!(!another_daemon_is_serving(Some("not-a-port"), |_| panic!("must not probe")));
        assert!(!another_daemon_is_serving(Some("0"), |_| panic!("must not probe")));
        assert!(!another_daemon_is_serving(Some("99999999"), |_| panic!("must not probe")));
    }

    /// Written with a trailing newline by some hands, and by none here.
    #[test]
    fn surrounding_whitespace_still_names_a_port() {
        assert!(another_daemon_is_serving(Some(" 54409
"), |p| p == 54409));
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::{replay_for, strip_queries};

    /// A shell under ConPTY opens by asking where the cursor is and draws
    /// nothing until something answers. Create and attach are two separate
    /// requests, so that question is usually already sitting in the ring by
    /// the time a client attaches - and stripping it there means nobody
    /// ever answers it and the shell waits for the rest of its life.
    ///
    /// Caught by the closeall scene as a replacement tab whose entire
    /// transcript was four bytes: ESC [ 6 n, and nothing after it.
    const DSR: &str = "\x1b[6n";

    #[test]
    fn a_question_nobody_has_heard_yet_is_delivered() {
        let out = replay_for(DSR.as_bytes(), true);
        assert!(out.contains(DSR), "the shell's opening question must reach the client: {out:?}");
    }

    #[test]
    fn a_question_already_answered_once_is_not_asked_again() {
        // Second attach: whatever was in the ring has been delivered, and
        // its questions answered. Replaying them makes the terminal answer
        // into a shell sitting at its prompt - "random characters in every
        // new window".
        let out = replay_for(DSR.as_bytes(), false);
        assert!(!out.contains(DSR), "a replayed question must be stripped: {out:?}");
    }

    #[test]
    fn a_ring_of_nothing_but_questions_is_delivered_whole() {
        // Two questions and no output: the shell is still waiting, and both
        // are owed an answer.
        let ring = format!("{DSR}[c");
        assert_eq!(replay_for(ring.as_bytes(), true), ring);
    }

    #[test]
    fn a_shell_that_has_already_spoken_keeps_its_questions_stripped() {
        // The hole in the first version of this rule. "Never attached" on
        // its own was too broad: a session created and left unattached goes
        // on collecting output, and handing all of that over unstripped
        // replays every question in it - the "random characters in every new
        // window" bug, put back. The restore scene caught it, because it
        // seeds sessions without ever attaching them.
        let ring = format!("PS C:> {DSR}");
        let out = replay_for(ring.as_bytes(), true);
        assert!(!out.contains(DSR), "a shell that has drawn a prompt is not waiting: {out:?}");
        assert!(out.contains("PS C:"), "its output must still come through: {out:?}");
    }

    #[test]
    fn ordinary_output_survives_either_way() {
        // Colour and text are not questions and must come through both
        // paths, or a restored session loses its scrollback formatting.
        let ring = "\x1b[32mgreen\x1b[0m";
        assert_eq!(replay_for(ring.as_bytes(), false), strip_queries(ring));
        assert!(replay_for(ring.as_bytes(), false).contains("green"));
    }

    #[test]
    fn a_preloaded_ring_still_has_its_questions_stripped() {
        // The resurrect path hands start_session an old scrollback, so that
        // session is a recording from its first moment - undelivered is
        // false for it, and this is the case that made the queries have to
        // go in the first place.
        let ring = format!("old scrollback\r\n{DSR}");
        assert!(!replay_for(ring.as_bytes(), false).contains(DSR));
        assert!(replay_for(ring.as_bytes(), false).contains("old scrollback"));
    }
}

#[cfg(test)]
mod utf8_boundary_tests {
    use super::take_valid_utf8;

    /// A PTY read stops wherever the buffer ended, which is routinely in
    /// the middle of a character. Decoding the tail anyway is how box
    /// drawing and accented output turn into mojibake - the same failure a
    /// replay filter caused earlier in this project's life, and the reason
    /// this function exists at all.
    #[test]
    fn a_character_split_across_two_reads_is_not_decoded_early() {
        // "caf" plus an acute e: the last character is two bytes.
        let full = "caf\u{e9}".as_bytes().to_vec();
        let (head, tail) = full.split_at(full.len() - 1);

        let mut carry = head.to_vec();
        // The complete part comes out; the half character is kept back.
        assert_eq!(take_valid_utf8(&mut carry).as_deref(), Some("caf"));
        assert_eq!(carry, vec![0xC3]);

        carry.extend_from_slice(tail);
        assert_eq!(take_valid_utf8(&mut carry).as_deref(), Some("\u{e9}"));
        assert!(carry.is_empty());
    }

    /// Nothing usable yet is None, not an empty string: an empty string
    /// would be written out as a real chunk and the bytes held back would
    /// arrive detached from their first half.
    #[test]
    fn a_lone_leading_byte_waits_for_the_rest() {
        let mut carry = vec![0xF0]; // start of a 4-byte emoji
        assert_eq!(take_valid_utf8(&mut carry), None);
        assert_eq!(carry, vec![0xF0], "the byte must be kept, not dropped");

        // The whole emoji, arriving one byte at a time.
        let emoji = "\u{1f600}".as_bytes().to_vec();
        let mut carry = Vec::new();
        for (i, b) in emoji.iter().enumerate() {
            carry.push(*b);
            let got = take_valid_utf8(&mut carry);
            if i < emoji.len() - 1 {
                assert_eq!(got, None, "incomplete at byte {i}");
            } else {
                assert_eq!(got.as_deref(), Some("\u{1f600}"));
            }
        }
    }

    #[test]
    fn complete_input_comes_straight_back_out() {
        let mut carry = "plain ascii".as_bytes().to_vec();
        assert_eq!(take_valid_utf8(&mut carry).as_deref(), Some("plain ascii"));
        assert!(carry.is_empty());

        let mut carry = "\u{250c}\u{2500}\u{2510} caf\u{e9}".as_bytes().to_vec();
        assert_eq!(
            take_valid_utf8(&mut carry).as_deref(),
            Some("\u{250c}\u{2500}\u{2510} caf\u{e9}")
        );
        assert!(carry.is_empty());
    }

    /// Bytes that will never become valid must not stall the stream. A
    /// program emitting a stray high byte would otherwise hold everything
    /// after it hostage for ever, which looks like the terminal hanging.
    #[test]
    fn junk_that_can_never_be_valid_is_eventually_let_through() {
        let mut carry = vec![0xFF; 4];
        assert_eq!(take_valid_utf8(&mut carry), None, "still waiting under 8");
        carry.extend(vec![0xFF; 4]);
        let out = take_valid_utf8(&mut carry).expect("let through at 8 bytes");
        assert!(!out.is_empty());
        assert!(carry.is_empty(), "and not left to accumulate for ever");
    }
}

#[cfg(test)]
mod channel_tests {
    use super::{shell_init_for, state_dir_name, with_state_dir, PREDICTOR_PS, PROMPT_CMD_LOG};

    /// The shipping build must keep the folder it has always used. Renaming
    /// it would strand every existing session, history transcript and
    /// setting on an installed machine - the update would look like the app
    /// forgot everything.
    #[test]
    fn the_shipping_build_keeps_the_folder_it_always_had() {
        assert_eq!(state_dir_name(""), "GTerminal");
        assert_eq!(state_dir_name("   "), "GTerminal");
    }

    /// And a channel must not land on it by accident, because sharing this
    /// folder means sharing the daemon holding somebody's live shells.
    #[test]
    fn a_channel_gets_a_folder_of_its_own() {
        assert_eq!(state_dir_name("dev"), "GTerminal-dev");
        assert_ne!(state_dir_name("dev"), state_dir_name(""));
    }

    /// The shell snippets name the folder literally, and there are three of
    /// them. Left alone, a channel build's shells would write their command
    /// log into the release build's folder and dot-source the release
    /// build's predictor - the crossing over the channel exists to stop,
    /// happening inside the shell rather than in the daemon.
    #[test]
    fn the_injected_shell_paths_follow_the_build() {
        // On the shipping build nothing moves: this must be a no-op there,
        // or every installed machine's command log changes address.
        assert_eq!(with_state_dir(PROMPT_CMD_LOG), PROMPT_CMD_LOG);
        assert_eq!(with_state_dir(PREDICTOR_PS), PREDICTOR_PS);

        // And the whole thing a channel build injects, composed the way the
        // daemon composes it, must not name the release folder anywhere.
        // Against the composition rather than the constants: the constants
        // being redirectable proves nothing if a call site forgets to do it,
        // which is exactly what this test failed to catch the first time it
        // was written.
        let dir = state_dir_name("dev");
        for prediction in ["shell", "inline", "list", "plugin-inline", "plugin-list", "off"] {
            for history in [true, false] {
                let init = shell_init_for(prediction, history, &dir);
                assert!(
                    !init.contains("$env:LOCALAPPDATA 'GTerminal\\"),
                    "{prediction}/history={history} still sends the shell at the release folder"
                );
            }
        }
        // And it really is redirecting rather than dropping the paths.
        let dev = shell_init_for("plugin-list", true, &dir);
        assert!(dev.contains("GTerminal-dev\\commands.log"));
        assert!(dev.contains("GTerminal-dev\\predictor.ps1"));

        // The shipping build still writes exactly where it always did.
        let ship = shell_init_for("plugin-list", true, &state_dir_name(""));
        assert!(ship.contains("$env:LOCALAPPDATA 'GTerminal\\commands.log"));
        assert!(ship.contains("$env:LOCALAPPDATA 'GTerminal\\predictor.ps1"));
    }
}

#[cfg(test)]
mod daemon_binary_tests {
    /// A Store update replaces the package, and a running process holds
    /// its own file open. The daemon outlives the app by design, so if it
    /// runs from the package it is the thing blocking the update - the
    /// symptom being a launch that says another program is using this
    /// file.
    #[test]
    fn the_daemon_runs_from_a_copy_beside_the_sessions() {
        let tmp = std::env::temp_dir().join(format!("gterm-binary-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("temp dir");
        let previous = std::env::var("LOCALAPPDATA").ok();
        std::env::set_var("LOCALAPPDATA", &tmp);

        let chosen = super::client::daemon_binary().expect("a path");

        if let Some(p) = previous {
            std::env::set_var("LOCALAPPDATA", p);
        }

        assert!(
            chosen.starts_with(&tmp),
            "the daemon binary must live beside the sessions, not in the package: {chosen:?}"
        );
        assert!(chosen.exists(), "the copy was never made: {chosen:?}");
        let name = chosen.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.contains(env!("GTERMINAL_VERSION")),
            "named for its version, so an update does not reuse the old copy: {name}"
        );
        // Same bytes, or the daemon and the window disagree about the
        // protocol they speak.
        let here = std::env::current_exe().unwrap();
        assert_eq!(
            std::fs::metadata(&here).unwrap().len(),
            std::fs::metadata(&chosen).unwrap().len(),
            "the copy must be this binary, not some other one"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod mode_reset_tests {
    use super::{build_attach_replay, build_restore_preload, MODE_RESET, MODE_RESET_INLINE};

    /// What a restored session has to be handed back clean.
    ///
    /// Each of these is something a program switches on and switches off
    /// again when it exits - and a program killed by a reboot never gets
    /// to the second half. The ring then holds the half that turns it on,
    /// and replaying it into a fresh terminal turns it on there.
    #[test]
    fn every_mode_a_killed_program_can_leave_behind_is_reset() {
        for (seq, what) in [
            ("[?1049l", "the alternate screen, or the restored shell draws onto a screen nobody can scroll"),
            ("[?47l", "the older alternate screen"),
            ("[?1000l", "mouse reporting, which turns selecting text into clicks the shell eats"),
            ("[?1002l", "button-event mouse reporting"),
            ("[?1003l", "any-event mouse reporting"),
            ("[?1006l", "SGR mouse encoding"),
            ("[?2004l", "bracketed paste, which otherwise wraps every paste in markers the shell prints"),
            ("[?25h", "the cursor, which a TUI hides while it draws"),
            ("[?7h", "autowrap, which a program turns off to draw in the last column"),
            ("[?6l", "origin mode, which makes every cursor address relative to a region"),
            ("[r", "the scrolling region - a terminal that scrolls a band of itself and leaves the rest"),
            ("[0m", "colours, so the restored prompt is not painted in whatever was last set"),
        ] {
            assert!(
                MODE_RESET.contains(seq),
                "MODE_RESET does not reset {what} ({seq})"
            );
            assert!(
                MODE_RESET_INLINE.contains(seq),
                "MODE_RESET_INLINE does not reset {what} ({seq})"
            );
        }
    }

    /// DECSTBM homes the cursor, so the region's reset keeps it: without
    /// that, the preload's ESC[J erased the replayed output from row 2 and
    /// ConPTY painted its new screen from the top, and "Start a shell
    /// here" showed nothing of the session it was restarting. The save
    /// comes after origin mode and the alternate screen are off, so it is
    /// a position on the main screen that comes back.
    #[test]
    fn the_region_reset_keeps_the_cursor_where_the_replay_left_it() {
        for (name, reset) in [("MODE_RESET", MODE_RESET), ("MODE_RESET_INLINE", MODE_RESET_INLINE)] {
            assert!(reset.contains("\x1b7\x1b[r\x1b8"), "{name} lets DECSTBM home the cursor");
            let save = reset.find("\x1b7").unwrap();
            assert!(reset.find("\x1b[?6l").unwrap() < save, "{name} saves the cursor before origin mode is off");
            assert!(reset.find("\x1b[?1049l").unwrap() < save, "{name} saves the alternate screen's cursor");
        }
    }

    /// The inline form goes into a replay stream that is already being
    /// read as text; the other ends a line so the divider after it starts
    /// on its own row.
    #[test]
    fn only_the_line_form_ends_a_line() {
        assert!(MODE_RESET.ends_with("\r\n"));
        assert!(!MODE_RESET_INLINE.contains('\n'));
    }

    /// Where in a string a byte-sequence last appears, or -1 for never, so
    /// two of them can be ordered. `None` for "absent" would sort *before*
    /// any present one, which is exactly the ordering wanted here — a mode
    /// never turned on is as good as turned off — but spelling it as a
    /// number makes the assertions read the way the terminal behaves: the
    /// switch that comes last is the one in effect.
    fn last(hay: &str, needle: &str) -> isize {
        hay.rfind(needle).map(|i| i as isize).unwrap_or(-1)
    }

    /// The bug this whole thing exists for. Reattaching to a live
    /// full-screen program — a `gh` view, mouse reporting on, on the
    /// alternate screen — must hand the window back a stream that leaves
    /// mouse reporting *on*. The window is fresh and defaults to off; the
    /// reset turns it off again; only replaying the program's own screen
    /// turns it back on. Get this wrong and the program is still there but
    /// the wheel no longer scrolls it, because the program enabled the mode
    /// once at startup and a redraw never repeats it.
    #[test]
    fn a_live_tui_keeps_its_mouse_mode_across_a_reattach() {
        // Scrollback from before it took over, then the program's own bytes
        // as `alt` holds them: enter the alternate screen, turn mouse
        // reporting on, draw.
        let ring = b"$ gh dash\r\n";
        let alt = b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[2J\x1b[Hdashboard";
        let replay = build_attach_replay(ring, alt, true, false);
        assert!(
            last(&replay, "\x1b[?1000h") > last(&replay, "\x1b[?1000l"),
            "mouse reporting is left off after a reattach to a live TUI: {replay:?}"
        );
        assert!(
            last(&replay, "\x1b[?1049h") > last(&replay, "\x1b[?1049l"),
            "the alternate screen is left off after a reattach to a live TUI"
        );
        assert!(replay.contains("dashboard"), "the program's screen was not rebuilt");
    }

    /// The other side, and the reason the reset is there at all: a program
    /// that turned mouse reporting on and *exited* leaves it on at the
    /// shell prompt, where it turns selecting text into clicks the shell
    /// eats. Not on the alternate screen any more (so no `alt`), the reset
    /// stands and the prompt is clickable again.
    #[test]
    fn a_shell_prompt_still_clears_a_stale_mouse_mode() {
        let ring = b"\x1b[?1000h$ ";
        let replay = build_attach_replay(ring, b"", false, false);
        assert!(
            last(&replay, "\x1b[?1000l") > last(&replay, "\x1b[?1000h"),
            "a mouse mode left on at the prompt was not cleared: {replay:?}"
        );
    }

    /// The ghost-after-reboot bug. A saved ring ends wherever the shell
    /// left the cursor, which is almost never the bottom row: here it moves
    /// the cursor up two lines over content that is still painted below it,
    /// with no trailing newline — the shape a real reboot leaves. When the
    /// session is resurrected, the divider and the fresh prompt draw from
    /// that mid-screen point, and anything the new prompt does not repaint
    /// stays on screen as a ghost that typing never clears. The preload has
    /// to erase to the end of the screen first, and the erase only works if
    /// it lands after the replayed scrollback and before the divider.
    #[test]
    fn a_resurrected_session_clears_the_stale_frame_before_the_divider() {
        let disk = b"kept history line\r\nstale ghost line\r\n\x1b[2A\x1b[?25h";
        let out = build_restore_preload(disk, "\r\n-- restored --\r\n");
        let s = String::from_utf8(out).unwrap();
        let scrollback = last(&s, "stale ghost line");
        let clear = last(&s, "\x1b[J");
        let divider = last(&s, "-- restored --");
        assert!(clear >= 0, "the restore preload must erase to end of screen: {s:?}");
        assert!(
            scrollback < clear,
            "the erase must follow the replayed scrollback, or it clears nothing: {s:?}"
        );
        assert!(
            clear < divider,
            "the erase must precede the divider, or the divider is what a ghost overwrites: {s:?}"
        );
    }

    /// The erase must not cost the history: the saved scrollback still has
    /// to be handed over in full (it becomes the scrollback the user can
    /// page back through), and the modes still have to be reset.
    #[test]
    fn a_resurrected_session_still_keeps_its_history_and_reset() {
        let disk = b"line one\r\nline two\r\n";
        let out = build_restore_preload(disk, "\r\n-- restored --\r\n");
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("line one") && s.contains("line two"), "history was dropped");
        assert!(s.contains(MODE_RESET), "the mode reset was dropped");
    }
}

#[cfg(test)]
mod keep_tests {
    use super::{is_typing, worth_keeping};

    /// The reply xterm sends to the `ESC[6n` every session opens with. If
    /// this counted as input, every session ever opened would look used
    /// and nothing would ever be tidied away.
    #[test]
    fn the_terminals_own_replies_are_not_typing() {
        assert!(!is_typing("\x1b[1;1R"), "cursor position report");
        assert!(!is_typing("\x1b[?1;2c"), "device attributes");
        assert!(!is_typing("\x1b]11;rgb:0d/11/17\x07"), "OSC colour reply");
        assert!(!is_typing("\x1b]11;rgb:0d/11/17\x1b\\"), "OSC ended with ST");
        assert!(!is_typing(""), "nothing at all");
        assert!(!is_typing("\x1b[A"), "an arrow key leaves nothing behind");
    }

    #[test]
    fn a_person_at_the_keyboard_counts() {
        assert!(is_typing("l"), "one letter is someone using it");
        assert!(is_typing("\r"), "so is a bare Enter");
        assert!(is_typing("\t"), "and a Tab completion");
        assert!(is_typing("échò"), "non-ASCII is still typing");
        // Mixed: the reply arrives glued to the keystroke that followed.
        assert!(is_typing("\x1b[1;1Rls\r"), "a reply followed by a command");
        assert!(is_typing("\x1b[Ax"), "an arrow then a letter");
    }

    /// An unterminated sequence must not run off the end of the buffer or
    /// swallow the rest of a chunk that does contain typing.
    #[test]
    fn a_truncated_escape_does_not_panic() {
        assert!(!is_typing("\x1b"), "a lone ESC");
        assert!(!is_typing("\x1b["), "CSI with nothing after it");
        assert!(!is_typing("\x1b]0;title"), "OSC with no terminator");
    }

    #[test]
    fn only_used_sessions_are_kept() {
        assert!(worth_keeping(true), "typed into: keep it");
        assert!(!worth_keeping(false), "never touched: nothing to come back for");
    }
}

/// Whether a session whose shell has ended is worth keeping.
///
/// A shell that was opened and never typed into leaves a ring holding its
/// own prompt and a screenful of erase sequences — nothing anyone would
/// reopen to read, and reopening it just makes a new shell in a folder,
/// which is what a new tab already does. Keeping those fills the list you
/// go to when you actually lost something with things you never used.
///
/// Input is the signal, not the size of the ring: a bare cmd.exe prompt
/// is 765 bytes of escape sequences, and the ring cannot tell a prompt
/// the shell printed from output worth reading. Whether a key was ever
/// pressed is unambiguous, and it is the same answer for every shell.
fn worth_keeping(saw_input: bool) -> bool {
    saw_input
}

/// Does this write look like a person typing, rather than the terminal
/// answering the shell?
///
/// It cannot simply be "was anything written": xterm replies to the
/// `ESC[6n` that every ConPTY session opens with, and sends more of the
/// same on resize and focus. Those arrive as writes on the same path as
/// keystrokes, so counting them would make every session that ever had a
/// window open on it look used.
///
/// Escape sequences are skipped and what remains is judged: printable
/// text, Enter, or Tab is a person. Bare control bytes are not — Ctrl+C
/// into an idle shell leaves nothing behind worth reopening.
fn is_typing(data: &str) -> bool {
    let b = data.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            i += 1;
            match b.get(i) {
                // CSI: parameters, then a final byte in @..~
                Some(b'[') => {
                    i += 1;
                    while i < b.len() && !(0x40..=0x7e).contains(&b[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                // OSC: runs to BEL or ST
                Some(b']') => {
                    while i < b.len() {
                        if b[i] == 0x07 {
                            break;
                        }
                        if b[i] == 0x1b && b.get(i + 1) == Some(&b'\\') {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    i += 1;
                }
                // ESC O P and friends: one more byte belongs to it
                Some(_) => i += 1,
                None => {}
            }
            continue;
        }
        let c = b[i];
        if c == b'\r' || c == b'\n' || c == b'\t' || (0x20..0x7f).contains(&c) || c >= 0x80 {
            return true;
        }
        i += 1;
    }
    false
}

struct Session {
    /// Its name (Request::Name), or None.
    name: Option<String>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    child_pid: Option<u32>,
    ring: Vec<u8>,
    attached: Option<(u64, TcpStream)>,
    /// Connections that receive this session's output without owning it.
    ///
    /// Attaching *moves* a session - the newest attacher wins and the
    /// old one is told it was taken - which is right for windows and
    /// wrong for anything that only wants to watch. The phone view is
    /// the first such thing: looking at a session from a phone must not
    /// take it out of the window on the desk.
    observers: Vec<(u64, TcpStream)>,
    /// What has been drawn on the alternate screen since it was entered.
    ///
    /// The ring deliberately holds none of it: a full-screen program
    /// repaints thousands of times and none of those frames is
    /// scrollback anybody wants. But a watcher that joins while such a
    /// program is running would otherwise see nothing at all until the
    /// next repaint, which is how "I launched Claude Code and it didn't
    /// render" happens. Replaying this reconstructs the screen, because
    /// it is every byte the program has drawn since it took over.
    alt: Vec<u8>,
    created_ms: u64,
    cwd: String,
    shell: String,
    /// The size the pty is at. The pty knows it and will not say, and a
    /// second reader of this session's output - the phone view - has to
    /// render at the width the output was written for. A repaint that
    /// positions the cursor at column 100 means something different in a
    /// terminal 40 columns wide.
    cols: u16,
    rows: u16,
    dirty: bool,
    /// Typed into the shell once its first prompt renders (writing earlier
    /// gets dropped while ConPTY is still initializing).
    pending_input: Option<Vec<u8>>,
    /// Set the first time anything is typed into this session. Decides
    /// whether it is worth keeping once its shell ends — see
    /// `worth_keeping`.
    saw_input: bool,
    /// True until this session's output has been handed to a client once.
    ///
    /// Until then its ring is not a recording of a conversation somebody
    /// already had - it is live output that has not been delivered yet,
    /// and the questions in it are still waiting for answers. See the
    /// replay in `Request::Attach`.
    undelivered: bool,
    /// Soft-killed: the process is still running but will be killed for
    /// real at this time unless an attach cancels the doom.
    doomed_until: Option<u64>,
    /// Decides what of this session's output belongs in the ring.
    ring_filter: RingFilter,
    /// What its agent last reported, and the agent's process, waited on so
    /// the state clears when the agent ends however it ends.
    agent: Option<crate::agent::AgentInfo>,
    agent_watch: Option<crate::agent::ProcessWatch>,
}

/// A persisted session whose process is gone (reboot, daemon crash, or a
/// shell that exited within its grace window). The ring stays on disk until
/// the session is resurrected, killed, or its grace expires.
struct ColdSession {
    created_ms: u64,
    cwd: String,
    running: Vec<String>,
    expires: Option<u64>,
    shell: String,
    /// From the checkpoint: see `Meta::agent`.
    agent: Option<String>,
    conversation: Option<String>,
    name: Option<String>,
}

#[derive(Default)]
struct DaemonState {
    live: HashMap<u32, Session>,
    cold: HashMap<u32, ColdSession>,
    /// Asked to stand down once the last live session ends.
    retiring: bool,
}

type Sessions = Arc<Mutex<DaemonState>>;

static NEXT_SESSION: AtomicU32 = AtomicU32::new(1);
static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

/// The folder this build keeps its state in, under %LOCALAPPDATA%.
///
/// A channel gets its own: the daemon, the sessions, the config and the
/// history all live here, so two builds sharing this folder share the
/// daemon holding somebody's live shells. A side-by-side test package did
/// exactly that here - it attached to the running daemon and took a
/// session out of a window that was in use - which is why the installer
/// built for trying things out is a separate channel rather than the same
/// app from a different file.
pub fn state_dir_name(channel: &str) -> String {
    let channel = channel.trim();
    if channel.is_empty() {
        "GTerminal".to_string()
    } else {
        format!("GTerminal-{channel}")
    }
}

/// Point injected PowerShell at THIS build's state directory.
///
/// Three snippets injected into the user's shell name the folder
/// literally: the command log twice, and the predictor script once. A
/// channel build keeps its state in GTerminal-dev, so left alone its
/// shells would write their command log into the release build's folder
/// and dot-source the release build's predictor - exactly the crossing
/// over that having a separate channel is meant to prevent.
pub fn with_state_dir(script: &str) -> String {
    with_state_dir_in(script, &state_dir_name(channel()))
}

/// The same, for a named directory. The channel is baked in at compile
/// time, so this is the only way a test can ask what a channel build would
/// put in front of a shell.
pub fn with_state_dir_in(script: &str, dir: &str) -> String {
    script.replace(
        "$env:LOCALAPPDATA 'GTerminal",
        &format!("$env:LOCALAPPDATA '{dir}"),
    )
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(state_dir_name(runtime_channel()))
}

/// The channel this *process* is running as.
///
/// The build's channel is fixed at compile time, which is right for a
/// side-by-side install. It is not enough for an elevated window: that is
/// the same binary, launched again through UAC, and it must not land on
/// the state directory the unelevated one is already using - two daemons
/// sharing a port file means the second overwrites it and the first is
/// unreachable, taking somebody's running shells with it.
///
/// So `--channel <name>` overrides it for the life of the process. Absent
/// or empty, nothing changes and the compiled-in channel stands, which is
/// what every existing install does.
pub fn runtime_channel() -> &'static str {
    static CHANNEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CHANNEL
        .get_or_init(|| {
            let mut args = std::env::args();
            while let Some(a) = args.next() {
                if a == "--channel" {
                    if let Some(v) = args.next() {
                        if !v.trim().is_empty() {
                            return v.trim().to_string();
                        }
                    }
                }
            }
            env!("GTERMINAL_CHANNEL").to_string()
        })
        .as_str()
}

/// Which build this is: "" for the one that ships to the Store, "dev" for
/// the installer built to try things out without waiting on certification.
pub fn channel() -> &'static str {
    runtime_channel()
}

/// The state directory, for callers outside this module (the window
/// offers to open it when someone is chasing a bug).
pub fn state_dir_path() -> PathBuf {
    state_dir()
}

/// Where a *different* channel keeps its state. Needed to set one up
/// before launching into it - the elevated window gets this build's
/// settings copied across, so it does not come up looking like a fresh
/// install of a terminal you have already made your own.
pub fn state_dir_for(channel: &str) -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(state_dir_name(channel))
}

/// The channel an elevated window runs as.
///
/// Not a nicety: two processes on one state directory means two daemons
/// on one port file, and the second to write it makes the first
/// unreachable - with somebody's shells still inside it.
pub const ELEVATED_CHANNEL: &str = "elevated";

fn port_file() -> PathBuf {
    state_dir().join("daemon.port")
}

pub fn token_file() -> PathBuf {
    state_dir().join("daemon.token")
}

/// The secret every connection to the daemon must present.
///
/// The socket is loopback TCP, which anything running on this machine
/// can reach - including a sandboxed process that cannot read a single
/// file in %LOCALAPPDATA%. That was defensible while the daemon was an
/// implementation detail of one window. It is not now: the daemon holds
/// live shells, `send` types into them without attaching, and remote
/// control put a network-facing server in front of it.
///
/// So the check is "can you read this file", which is the same question
/// NTFS already answers for everything else in the state directory -
/// and the answer is no for another user, and no for a process that
/// cannot see the user's profile.
///
/// A named pipe with a user ACL would say the same thing more
/// idiomatically and is still the better end state; this is the part of
/// it that does not require rewriting every socket in the file.
fn read_token() -> String {
    std::fs::read_to_string(token_file())
        .map(|t| t.trim().to_string())
        .unwrap_or_default()
}

fn write_token() -> String {
    let token = new_secret();
    std::fs::create_dir_all(state_dir()).ok();
    // Written before the port file, so a client that finds a port
    // always finds a token to go with it.
    std::fs::write(token_file(), &token).expect("write daemon token");
    token
}

/// 160 bits from the operating system's generator, hex encoded.
fn new_secret() -> String {
    let mut bytes = [0u8; 20];
    fill_secret(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(windows)]
fn fill_secret(out: &mut [u8]) {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let status = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    // A token that is quietly all zeroes would be no token at all.
    assert!(status == 0, "the system random generator refused");
}

#[cfg(not(windows))]
fn fill_secret(out: &mut [u8]) {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .expect("no system random generator")
        .read_exact(out)
        .expect("the system random generator refused");
}

/// Compare without letting the clock say how much was right.
pub fn secret_matches(expected: &str, presented: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    let e = expected.as_bytes();
    let p = presented.as_bytes();
    let mut diff: u32 = (e.len() ^ p.len()) as u32;
    for (i, eb) in e.iter().enumerate() {
        let pb = if i < p.len() { p[i] } else { 0 };
        diff |= (eb ^ pb) as u32;
    }
    diff == 0
}

pub fn sessions_dir() -> PathBuf {
    state_dir().join("sessions")
}

fn meta_path(id: u32) -> PathBuf {
    sessions_dir().join(format!("{id}.json"))
}

fn ring_path(id: u32) -> PathBuf {
    sessions_dir().join(format!("{id}.ring"))
}

/// Durable transcripts: every session's raw output is appended to
/// history/{created_ms}-{id}.log with a {stem}.json meta beside it, kept
/// for config.history_days after the session ends (default 14, 0 = off).
pub fn history_dir() -> PathBuf {
    state_dir().join("history")
}

fn history_days() -> u64 {
    read_config()
        .get("history_days")
        .and_then(|v| v.as_u64())
        .unwrap_or(14)
}

/// Meta sidecar for a transcript. ended_ms is stamped when the session
/// ends (or at daemon startup for sessions lost to a crash/reboot).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryMeta {
    pub id: u32,
    pub created_ms: u64,
    #[serde(default)]
    pub ended_ms: Option<u64>,
    pub cwd: String,
    pub shell: String,
}

fn history_stem(created_ms: u64, id: u32) -> String {
    format!("{created_ms}-{id}")
}

fn write_history_meta(meta: &HistoryMeta) {
    let stem = history_stem(meta.created_ms, meta.id);
    let _ = std::fs::write(
        history_dir().join(format!("{stem}.json")),
        serde_json::to_string(meta).expect("serialize"),
    );
}

fn finish_history(s: &Session, id: u32) {
    if history_days() == 0 {
        return;
    }
    let stem = history_stem(s.created_ms, id);
    if history_dir().join(format!("{stem}.json")).exists() {
        write_history_meta(&HistoryMeta {
            id,
            created_ms: s.created_ms,
            ended_ms: Some(now_ms()),
            cwd: s.cwd.clone(),
            shell: s.shell.clone(),
        });
    }
}

/// Stamp ended_ms on any transcript left open by a daemon that died with
/// live sessions (crash or reboot); nothing is live at startup.
fn finalize_stale_history() {
    let Ok(rd) = std::fs::read_dir(history_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(mut meta) = std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str::<HistoryMeta>(&t).ok())
        else {
            continue;
        };
        if meta.ended_ms.is_none() {
            meta.ended_ms = Some(now_ms());
            write_history_meta(&meta);
        }
    }
}

fn delete_persist(id: u32) {
    let _ = std::fs::remove_file(meta_path(id));
    let _ = std::fs::remove_file(ring_path(id));
}

pub fn write_line<W: Write>(w: &mut W, value: &serde_json::Value) -> std::io::Result<()> {
    let mut s = serde_json::to_string(value).expect("serialize");
    s.push('\n');
    w.write_all(s.as_bytes())
}

/// Extract the longest valid UTF-8 prefix from `carry`, leaving any
/// incomplete trailing sequence for the next PTY read.
fn take_valid_utf8(carry: &mut Vec<u8>) -> Option<String> {
    match std::str::from_utf8(carry) {
        Ok(s) => {
            let out = s.to_string();
            carry.clear();
            Some(out)
        }
        Err(e) => {
            let valid = e.valid_up_to();
            if valid > 0 {
                let out = String::from_utf8_lossy(&carry[..valid]).into_owned();
                carry.drain(..valid);
                Some(out)
            } else if carry.len() >= 8 {
                let out = String::from_utf8_lossy(carry).into_owned();
                carry.clear();
                Some(out)
            } else {
                None
            }
        }
    }
}

/// Last OSC 9;9 (current directory) sequence in a chunk of output, if any.
fn parse_cwd(text: &str) -> Option<String> {
    let start = text.rfind("\x1b]9;9;")? + 6;
    let rest = &text[start..];
    let end = rest.find(['\x07', '\x1b'])?;
    let path = rest[..end].trim_matches('"');
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// Nudge this thread a step above normal.
///
/// Called on the threads a keystroke actually travels through: the one
/// carrying input to a pty, and the one carrying the echo back. With
/// every core busy - a compile, most often - those threads otherwise
/// queue behind whatever else is runnable, and that wait is visible as
/// lag while typing. They are I/O bound and asleep almost all the time,
/// so the boost costs the machine nothing; it only decides who runs
/// first when a byte arrives.
///
/// Thread priority, not process priority, and the distinction is the
/// whole point: a priority class is inherited by every child a process
/// creates, so raising the daemon's would raise every shell it starts
/// and every compiler those shells start - which is exactly the traffic
/// being outrun here.
#[cfg(windows)]
fn raise_thread_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(windows))]
fn raise_thread_priority() {}

/// Exe names (without .exe) of every descendant of `root`, e.g. what the
/// user is running inside a shell. ConPTY plumbing is filtered out.
#[cfg(windows)]
fn descendant_programs(root: u32) -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut procs: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return vec![];
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                procs.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    let mut out: Vec<String> = Vec::new();
    let mut frontier = vec![root];
    while let Some(pid) = frontier.pop() {
        for (cpid, ppid, name) in &procs {
            if *ppid == pid {
                frontier.push(*cpid);
                let name = name.trim_end_matches(".exe").trim_end_matches(".EXE");
                if !name.eq_ignore_ascii_case("conhost")
                    && !name.eq_ignore_ascii_case("OpenConsole")
                    && !out.iter().any(|n| n.eq_ignore_ascii_case(name))
                {
                    out.push(name.to_string());
                }
            }
        }
    }
    out.truncate(4);
    out
}

#[cfg(not(windows))]
fn descendant_programs(_root: u32) -> Vec<String> {
    vec![]
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether the port file already points at a daemon that is answering.
///
/// Two daemons on one state directory is not a survivable arrangement:
/// the second one writes its own port into the file, and every client
/// that looks the daemon up afterwards reaches the newcomer instead of
/// the one holding the sessions. Nothing crashes. The sessions are simply
/// gone as far as anyone can tell, while the daemon that owns them keeps
/// running with no way for anyone to find it.
///
/// Split out from the connecting so it can be tested: the probe answers
/// "is something serving this port", and the decision is the same either
/// way it is answered.
fn another_daemon_is_serving(recorded: Option<&str>, probe: impl Fn(u16) -> bool) -> bool {
    match recorded.map(str::trim).and_then(|p| p.parse::<u16>().ok()) {
        Some(port) if port != 0 => probe(port),
        _ => false,
    }
}

/// Connect to a port and see whether a daemon answers. A short timeout,
/// because this runs on the way to starting up and a wrong answer here
/// costs a startup rather than a session.
fn daemon_answers(port: u16) -> bool {
    use std::io::{BufRead, BufReader, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut sock) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(400))
    else {
        return false;
    };
    sock.set_read_timeout(Some(std::time::Duration::from_millis(600))).ok();
    // With the token on it, because an unauthenticated probe now gets
    // "unauthorized" - which contains no "ok" and would read as "no
    // daemon here", and a second daemon would start on top of the first.
    let probe = format!("{{\"cmd\":\"list\",\"token\":\"{}\"}}\n", read_token());
    if sock.write_all(probe.as_bytes()).is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(sock).read_line(&mut line).is_ok() && line.contains("\"ok\"")
}

pub fn run_daemon() {
    // Refuse to become the second daemon on this state directory. Hit
    // during testing by starting a daemon by hand while a real one was
    // running: the port file moved to the new one, and every session in
    // the old one became unreachable while still running.
    let recorded = std::fs::read_to_string(port_file()).ok();
    if another_daemon_is_serving(recorded.as_deref(), daemon_answers) {
        eprintln!("gterminal: a daemon is already serving {}", state_dir().display());
        return;
    }

    let sessions: Sessions = Arc::new(Mutex::new(DaemonState::default()));
    load_cold(&mut sessions.lock().unwrap());

    // Cold sessions must be loaded before the port file exists, so a client
    // that connects immediately after spawn already sees them.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind daemon socket");
    let port = listener.local_addr().expect("local addr").port();
    std::fs::create_dir_all(state_dir()).ok();
    // The token first: a client that can see a port must be able to see
    // the secret that goes with it, or the first thing a new daemon does
    // is refuse the window that started it.
    write_token();
    std::fs::write(port_file(), port.to_string()).expect("write port file");

    finalize_stale_history();
    let _ = std::fs::write(
        state_dir().join("predictor.ps1"),
        with_state_dir(PREDICTOR_PS),
    );
    spawn_flush_thread(sessions.clone());
    spawn_purge_thread(sessions.clone());
    spawn_child_monitor(sessions.clone());

    for conn in listener.incoming() {
        if let Ok(stream) = conn {
            stream.set_nodelay(true).ok();
            let sessions = sessions.clone();
            std::thread::spawn(move || {
                handle_conn(stream, sessions);
            });
        }
    }
}

fn load_cold(state: &mut DaemonState) {
    let Ok(entries) = std::fs::read_dir(sessions_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(txt) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<Meta>(&txt) else {
            continue;
        };
        NEXT_SESSION.fetch_max(meta.id + 1, Ordering::Relaxed);
        // The daemon does not always get to tidy up on its way out — a
        // reboot or a kill leaves whatever was on disk, including shells
        // nobody ever typed into. Their id is still claimed above, so
        // nothing is reused; only the husk goes.
        if !worth_keeping(meta.saw_input) {
            delete_persist(meta.id);
            continue;
        }
        state.cold.insert(
            meta.id,
            ColdSession {
                created_ms: meta.created_ms,
                cwd: meta.cwd,
                running: meta.running,
                expires: None,
                shell: meta.shell,
                agent: meta.agent,
                conversation: meta.conversation,
                name: meta.name,
            },
        );
    }
}

/// Write this process's coverage counters out mid-run.
///
/// Only exists under instrumentation (cargo-llvm-cov passes --cfg=coverage).
/// An instrumented binary writes its .profraw from an exit handler, and the
/// daemon is never allowed to reach one: every suite stops it with
/// `taskkill /F`, and the app's own restart path does the same. So the
/// daemon's counters were being collected all along and thrown away at the
/// end of every run - which is why the E2E suites appeared to measure
/// nothing and mux.rs sat at 32% while lifecycle.ps1 hammered it.
///
/// Called from the flush thread, so a daemon killed at any moment has
/// already written everything up to its last flush.
#[cfg(coverage)]
pub fn flush_coverage() {
    extern "C" {
        fn __llvm_profile_write_file() -> std::ffi::c_int;
        fn __llvm_profile_reset_counters();
    }
    // Write, then RESET. LLVM_PROFILE_FILE carries %m, which puts the
    // runtime in merge-on-write mode: without the reset every flush merges
    // this process's cumulative counters into the same file again, and
    // three hundred flushes over a fifteen minute run add them three
    // hundred times. That does not read as a big number, it reads as
    // "excessively large counter value suggests corrupted profile data"
    // and llvm-profdata refuses to merge anything at all - so the whole
    // report comes back empty, which is exactly what it did.
    //
    // Resetting makes each flush contribute only what happened since the
    // last one, which is what summing across files expects.
    unsafe {
        __llvm_profile_write_file();
        __llvm_profile_reset_counters();
    }
}

#[cfg(not(coverage))]
pub fn flush_coverage() {}

/// Write every live session to disk right now.
///
/// The flush thread does this every few seconds for sessions that have
/// changed. This does it for all of them on demand, which is what a
/// shutdown needs: checkpoints up to three seconds stale are fine when
/// the daemon is killed without warning, and not fine when it is being
/// asked to stand down politely.
fn checkpoint_now(sessions: &Sessions, only_dirty: bool) {
        let mut snapshots = Vec::new();
        {
            let mut state = sessions.lock().unwrap();
            for (id, s) in state.live.iter_mut() {
                if s.dirty || !only_dirty {
                    s.dirty = false;
                    snapshots.push((
                        Meta {
                            id: *id,
                            created_ms: s.created_ms,
                            cwd: s.cwd.clone(),
                            running: Vec::new(),
                            shell: s.shell.clone(),
                            saw_input: s.saw_input,
                            agent: s.agent.as_ref().map(|a| a.agent.clone()),
                            conversation: s.agent.as_ref().and_then(|a| a.conversation.clone()),
                            name: s.name.clone(),
                        },
                        ring_tail(&s.ring).to_vec(),
                        s.child_pid,
                    ));
                }
            }
        }
        if !snapshots.is_empty() {
            let _ = std::fs::create_dir_all(sessions_dir());
            for (mut meta, ring, child_pid) in snapshots {
                // Process enumeration happens outside the sessions lock.
                if let Some(pid) = child_pid {
                    meta.running = descendant_programs(pid);
                }
                let _ = std::fs::write(
                    meta_path(meta.id),
                    serde_json::to_string(&meta).expect("serialize"),
                );
                let _ = std::fs::write(ring_path(meta.id), &ring);
            }
        }
}

fn spawn_flush_thread(sessions: Sessions) {
    std::thread::spawn(move || loop {
        std::thread::sleep(FLUSH_INTERVAL);
        flush_coverage();
        checkpoint_now(&sessions, true);
    });
}

/// Tell the window that has this session what its agent is doing now.
///
/// Pushed, not left for the window's next poll: that is every five seconds,
/// and "blocked" is the one state worth knowing at once. The line goes out
/// in one write, as `exit` and `taken` do, so it cannot split a data line
/// the output thread is sending on its own clone of the socket.
fn push_agent(id: u32, s: &mut Session) {
    if let Some((_, w)) = s.attached.as_mut() {
        let _ = write_line(w, &json!({"ev": "agent", "agent": s.agent}));
    }
    publish(&json!({"ev": "agent", "id": id, "agent": s.agent}));
}

/// Answer a headless session's opening "where is the cursor?" as a window
/// would (top left), once it is asked and only while no window has the
/// session: a window that attaches first answers it itself. The output
/// then counts as delivered, so a window opening it later replays the
/// question as a recording rather than answering it a second time, which
/// would type the answer at the prompt.
fn answer_opening_question(sessions: Sessions, id: u32) {
    std::thread::spawn(move || {
        for _ in 0..400 {
            std::thread::sleep(Duration::from_millis(25));
            let mut state = sessions.lock().unwrap();
            let Some(s) = state.live.get_mut(&id) else { return };
            if s.attached.is_some() || !s.undelivered {
                return;
            }
            if s.ring.windows(4).any(|w| w == b"\x1b[6n") {
                let _ = s.writer.write_all(b"\x1b[1;1R");
                let _ = s.writer.flush();
                s.undelivered = false;
                return;
            }
        }
    });
}

/// Connections that asked to hear about every session (Request::Subscribe).
fn subscribers() -> &'static Mutex<Vec<(u64, TcpStream)>> {
    static S: std::sync::OnceLock<Mutex<Vec<(u64, TcpStream)>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// Tell every subscriber; one that cannot be written to has gone.
fn publish(ev: &serde_json::Value) {
    if let Ok(mut subs) = subscribers().lock() {
        subs.retain_mut(|(_, w)| write_line(w, ev).is_ok());
    }
}

/// Tear down a live session whose shell has ended (typed `exit`, crash,
/// or kill): notify any attached client, and within the grace window park
/// it as restorable trash instead of deleting the checkpoint.
fn end_session(sessions: &Sessions, id: u32) {
    let mut state = sessions.lock().unwrap();
    let mut deleted = false;
    if let Some(mut s) = state.live.remove(&id) {
        if let Some((_, mut w)) = s.attached.take() {
            let _ = write_line(&mut w, &json!({"ev": "exit"}));
        }
        let _ = s.child.kill();
        finish_history(&s, id);
        // A session nobody ever typed into has nothing to come back for.
        if let Some(grace) = grace_ms().filter(|_| worth_keeping(s.saw_input)) {
            let meta = Meta {
                id,
                created_ms: s.created_ms,
                cwd: s.cwd.clone(),
                running: Vec::new(),
                shell: s.shell.clone(),
                saw_input: s.saw_input,
                agent: s.agent.as_ref().map(|a| a.agent.clone()),
                conversation: s.agent.as_ref().and_then(|a| a.conversation.clone()),
                name: s.name.clone(),
            };
            let _ = std::fs::create_dir_all(sessions_dir());
            let _ = std::fs::write(
                meta_path(id),
                serde_json::to_string(&meta).expect("serialize"),
            );
            let _ = std::fs::write(ring_path(id), ring_tail(&s.ring));
            state.cold.insert(
                id,
                ColdSession {
                    created_ms: s.created_ms,
                    cwd: s.cwd,
                    running: Vec::new(),
                    expires: Some(now_ms() + grace),
                    shell: s.shell,
                    agent: s.agent.as_ref().map(|a| a.agent.clone()),
                    conversation: s.agent.as_ref().and_then(|a| a.conversation.clone()),
                    name: s.name.clone(),
                },
            );
        } else {
            deleted = true;
        }
    }
    drop(state);
    publish(&json!({"ev": "gone", "id": id}));
    if deleted {
        delete_persist(id);
    }
    exit_if_idle(sessions);
}

/// ConPTY's output pipe does NOT EOF when the shell exits (conhost keeps
/// it open), so a typed `exit` is invisible to the reader thread. Poll the
/// child processes directly to notice ended shells.
fn spawn_child_monitor(sessions: Sessions) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let ended: Vec<u32> = {
            let mut state = sessions.lock().unwrap();
            state
                .live
                .iter_mut()
                .filter_map(|(id, s)| match s.child.try_wait() {
                    Ok(Some(_)) => Some(*id),
                    _ => None,
                })
                .collect()
        };
        // An agent that ended without saying so - killed, crashed, closed
        // with its window - is not still working.
        {
            let mut state = sessions.lock().unwrap();
            for (id, s) in state.live.iter_mut() {
                if s.agent_watch.as_ref().is_some_and(|w| w.ended()) {
                    s.agent_watch = None;
                    s.agent = None;
                    push_agent(*id, s);
                }
            }
        }
        for id in ended {
            end_session(&sessions, id);
        }
    });
}

/// Enforce the "oops" grace windows: hard-kill soft-killed sessions and
/// delete trashed checkpoints once their time is up.
///
/// Deadlines are checked every second. They were checked every 15, and a
/// closed tab sat in "Closing soon" at 0:00 for up to that long after its
/// countdown said it was gone - reported as "it doesn't actually close".
/// The check is a lock and a walk over a handful of sessions; the
/// transcript sweep, which touches the disk, keeps the slower beat.
fn spawn_purge_thread(sessions: Sessions) {
    let mut tick: u64 = 0;
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        tick += 1;
        let now = now_ms();
        let mut purged: Vec<u32> = Vec::new();
        {
            let mut state = sessions.lock().unwrap();
            let doomed: Vec<u32> = state
                .live
                .iter()
                .filter(|(_, s)| s.doomed_until.is_some_and(|t| t <= now))
                .map(|(id, _)| *id)
                .collect();
            for id in doomed {
                if let Some(mut s) = state.live.remove(&id) {
                    let _ = s.child.kill();
                    finish_history(&s, id);
                    purged.push(id);
                }
            }
            let expired: Vec<u32> = state
                .cold
                .iter()
                .filter(|(_, c)| c.expires.is_some_and(|t| t <= now))
                .map(|(id, _)| *id)
                .collect();
            for id in expired {
                state.cold.remove(&id);
                purged.push(id);
            }
        }
        if tick % 15 == 0 {
            purge_history(&sessions, now);
        }
        if !purged.is_empty() {
            for id in &purged {
                delete_persist(*id);
            }
            exit_if_idle(&sessions);
        }
    });
}

/// Delete transcript pairs older than the retention window. Sessions that
/// are still live or restorable keep their transcripts regardless of age.
fn purge_history(sessions: &Sessions, now: u64) {
    let days = history_days();
    if days == 0 {
        return;
    }
    let cutoff = now.saturating_sub(days * 24 * 3600 * 1000);
    let keep: std::collections::HashSet<String> = {
        let state = sessions.lock().unwrap();
        state
            .live
            .iter()
            .map(|(id, s)| history_stem(s.created_ms, *id))
            .chain(
                state
                    .cold
                    .iter()
                    .map(|(id, c)| history_stem(c.created_ms, *id)),
            )
            .collect()
    };
    let Ok(rd) = std::fs::read_dir(history_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let stem = name
            .trim_end_matches(".log")
            .trim_end_matches(".json")
            .to_string();
        let created: Option<u64> = stem.split('-').next().and_then(|t| t.parse().ok());
        if created.is_some_and(|t| t < cutoff) && !keep.contains(&stem) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // Keep the predictor's command log bounded: trim to its newest half
    // (newline-aligned) once it outgrows 512KB.
    let clog = state_dir().join("commands.log");
    if std::fs::metadata(&clog).is_ok_and(|m| m.len() > 512 * 1024) {
        if let Ok(bytes) = std::fs::read(&clog) {
            let tail = &bytes[bytes.len().saturating_sub(256 * 1024)..];
            let start = tail
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            let _ = std::fs::write(&clog, &tail[start..]);
        }
    }
}

fn exit_if_idle(sessions: &Sessions) {
    let state = sessions.lock().unwrap();
    // Retiring only waits on LIVE sessions. Cold ones are checkpoints on
    // disk that the next daemon picks up, so holding the old build open
    // for them would mean never retiring at all.
    let done = if state.retiring {
        state.live.is_empty()
    } else {
        state.live.is_empty() && state.cold.is_empty()
    };
    if done {
        let _ = std::fs::remove_file(port_file());
        // Give in-flight replies (e.g. the final kill's ok) time to reach
        // their sockets: process::exit tears connections down with an RST
        // that can discard just-written data.
        std::thread::sleep(Duration::from_millis(200));
        std::process::exit(0);
    }
}

fn handle_conn(stream: TcpStream, sessions: Sessions) {
    // The thread a keystroke arrives on - see raise_thread_priority.
    raise_thread_priority();
    let conn_id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    let mut attached_id: Option<u32> = None;
    // The loop must not early-return: an abrupt client death surfaces as a
    // read/write error, and the detach cleanup below has to run regardless.
    let _ = conn_loop(stream, &sessions, conn_id, &mut attached_id);
    {
        let mut state = sessions.lock().unwrap();
        if let Some(id) = attached_id {
            if let Some(s) = state.live.get_mut(&id) {
                if matches!(s.attached, Some((cid, _)) if cid == conn_id) {
                    s.attached = None;
                }
            }
        }
        // Watchers are not tracked per connection the way an attachment
        // is - a connection could be watching any session - so every
        // session is swept. There are tens of these, not thousands.
        for s in state.live.values_mut() {
            s.observers.retain(|(c, _)| *c != conn_id);
        }
    }
}

fn conn_loop(
    stream: TcpStream,
    sessions: &Sessions,
    conn_id: u64,
    attached_id: &mut Option<u32>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut out = stream;
    let mut line = String::new();

    // Whether this connection has shown the token yet. It rides on the
    // first request as an extra field rather than on a line of its own:
    // a hello line would be answered "bad request" by any daemon from
    // before this rule, and the caller would read that answer in place
    // of the one it asked for - so a freshly updated window would fail
    // to retire the old daemon holding all the sessions. An unknown
    // field is ignored by serde, so an old daemon behaves exactly as it
    // did and a new one has what it needs.
    //
    // Checked once rather than per line: a connection that has attached
    // carries a keystroke per line after this, and putting forty bytes
    // of hex in front of every one of them would be paying for the
    // check on the path this app measures in milliseconds.
    let mut authorised = false;

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if !authorised {
            let presented = serde_json::from_str::<serde_json::Value>(line.trim())
                .ok()
                .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(str::to_string))
                .unwrap_or_default();
            if !secret_matches(&read_token(), &presented) {
                // Answered and then dropped. Silence would be
                // indistinguishable from a daemon that had died, and a
                // caller that cannot tell those apart retries forever.
                write_line(&mut out, &json!({"ok": false, "error": "unauthorized"}))?;
                return Ok(());
            }
            authorised = true;
            // A line that is only a token is a greeting, not a request:
            // it authorises the connection and is answered with nothing
            // at all. Callers that write their own first line - the
            // window attaching, the remote server observing, a test
            // driving the wire by hand - can send this and then carry on
            // exactly as they did before, rather than threading the
            // field into a command they built as text.
            //
            // Silent on purpose. An acknowledgement would be one reply
            // more than every existing caller expects, and they read
            // replies positionally.
            if serde_json::from_str::<serde_json::Value>(line.trim())
                .ok()
                .map(|v| v.get("cmd").is_none())
                .unwrap_or(false)
            {
                line.clear();
                continue;
            }
        }
        let req: Request = match serde_json::from_str(line.trim()) {
            Ok(r) => r,
            Err(_) => {
                write_line(&mut out, &json!({"ok": false, "error": "bad request"}))?;
                continue;
            }
        };
        match req {
            Request::List => {
                let state = sessions.lock().unwrap();
                let mut list: Vec<(SessionInfo, Option<u32>)> = state
                    .live
                    .iter()
                    .map(|(id, s)| {
                        (
                            SessionInfo {
                                id: *id,
                                created_ms: s.created_ms,
                                attached: s.attached.is_some(),
                                alive: true,
                                expires_ms: s.doomed_until,
                                running: Vec::new(),
                                cwd: s.cwd.clone(),
                                shell: s.shell.clone(),
                                cols: s.cols,
                                rows: s.rows,
                                pid: s.child_pid,
                                name: s.name.clone(),
                                agent: s.agent.clone(),
                            },
                            s.child_pid,
                        )
                    })
                    .chain(state.cold.iter().map(|(id, s)| {
                        (
                            SessionInfo {
                                id: *id,
                                created_ms: s.created_ms,
                                attached: false,
                                alive: false,
                                expires_ms: s.expires,
                                running: s.running.clone(),
                                cwd: s.cwd.clone(),
                                shell: s.shell.clone(),
                                cols: 0,
                                rows: 0,
                                pid: None,
                                name: s.name.clone(),
                                agent: None,
                            },
                            None,
                        )
                    }))
                    .collect();
                drop(state);
                // Process enumeration happens outside the sessions lock.
                for (info, pid) in list.iter_mut() {
                    if let Some(pid) = pid {
                        info.running = descendant_programs(*pid);
                    }
                }
                let mut list: Vec<SessionInfo> = list.into_iter().map(|(i, _)| i).collect();
                list.sort_by_key(|s| s.created_ms);
                write_line(
                    &mut out,
                    &json!({
                        "ok": true,
                        "sessions": list,
                        "protocol": PROTOCOL,
                        "version": env!("GTERMINAL_VERSION"),
                        "pid": std::process::id(),
                        // What this daemon can be asked to do, beyond the
                        // protocol number.
                        //
                        // The protocol says what a client may send; this
                        // says what is worth offering a person. Shutdown
                        // deliberately did not bump PROTOCOL - doing so
                        // would mark every running daemon stale and show
                        // its user a restart notice - so without this the
                        // window has no way to know whether "hand over
                        // when my shells end" will work, and would offer a
                        // button that fails on exactly the daemons the
                        // notice exists for.
                        //
                        // Additive: a daemon older than this omits it, and
                        // an absent list means "assume nothing".
                        // report/seen: agent status (docs/agent-status.md).
                        // name/subscribe: the command line (gterminal-cli).
                        "can": ["shutdown", "send", "observe", "report", "seen", "name", "subscribe"],
                    }),
                )?;
            }
            Request::Create { cols, rows, shell, cwd, command, headless } => {
                let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
                // Start directory precedence: request cwd (templates), then
                // config.default_cwd, then home. start_session additionally
                // falls back to home if the path isn't a directory.
                let start_dir = cwd
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        read_config()
                            .get("default_cwd")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_else(|| {
                        std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
                    });
                let shell = shell.unwrap_or_else(|| "auto".into());
                match start_session(sessions, id, &start_dir, cols, rows, Vec::new(), now_ms(), &shell) {
                    Ok(()) => {
                        if let Some(cmd) = command.filter(|c| !c.trim().is_empty()) {
                            if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                                let mut bytes = cmd.trim_end().as_bytes().to_vec();
                                bytes.push(b'\r');
                                s.pending_input = Some(bytes);
                            }
                        }
                        if headless {
                            answer_opening_question(sessions.clone(), id);
                        }
                        write_line(&mut out, &json!({"ok": true, "id": id}))?
                    }
                    Err(e) => write_line(&mut out, &json!({"ok": false, "error": e}))?,
                }
            }
            Request::Kill { id } => {
                let mut state = sessions.lock().unwrap();
                let mut hard = true;
                if let Some(s) = state.live.get_mut(&id) {
                    if s.doomed_until.is_none() {
                        if let Some(grace) = grace_ms() {
                            // Soft kill: the tab closes, but the process
                            // keeps running until the grace expires so a
                            // restore can undo the mistake. Killing a
                            // doomed session again is a hard kill.
                            s.doomed_until = Some(now_ms() + grace);
                            if let Some((_, mut w)) = s.attached.take() {
                                let _ = write_line(&mut w, &json!({"ev": "exit"}));
                            }
                            hard = false;
                        }
                    }
                }
                if hard {
                    if let Some(mut s) = state.live.remove(&id) {
                        if let Some((_, mut w)) = s.attached.take() {
                            let _ = write_line(&mut w, &json!({"ev": "exit"}));
                        }
                        let _ = s.child.kill();
                    }
                    state.cold.remove(&id);
                }
                drop(state);
                if hard {
                    publish(&json!({"ev": "gone", "id": id}));
                    delete_persist(id);
                } else {
                    // Closed into its undo window: still running, and it
                    // can come back, but nothing is to be waited for in it.
                    publish(&json!({"ev": "closing", "id": id}));
                }
                write_line(&mut out, &json!({"ok": true}))?;
                exit_if_idle(sessions);
            }
            Request::Attach { id } => {
                // Resurrect first if this is a cold session: spawn a fresh
                // shell in the saved cwd with the old scrollback preloaded.
                let cold = sessions.lock().unwrap().cold.remove(&id);
                if let Some(cold) = cold {
                    let mut divider =
                        String::from("\r\n\x1b[90m── session restored — previous shell ended (reboot?)");
                    if !cold.running.is_empty() {
                        divider += &format!(" · was running: {}", cold.running.join(", "));
                    }
                    divider += " ──\x1b[0m\r\n";
                    let disk_ring = std::fs::read(ring_path(id)).unwrap_or_default();
                    let ring = build_restore_preload(&disk_ring, &divider);
                    if let Err(e) = start_session(
                        sessions,
                        id,
                        &cold.cwd,
                        120,
                        30,
                        ring,
                        cold.created_ms,
                        &cold.shell.clone(),
                    ) {
                        sessions.lock().unwrap().cold.insert(id, cold);
                        write_line(&mut out, &json!({"ok": false, "error": e}))?;
                        continue;
                    }
                    // The agent that was running, resumed: pre-typed, not run,
                    // so one Enter brings it back. Exactly its conversation
                    // when it reported one - `--continue` picks the newest in
                    // the folder, which is the wrong one when two agents
                    // shared it.
                    let resume = crate::agent::resume_command(
                        cold.agent.as_deref(),
                        cold.conversation.as_deref(),
                        &cold.running,
                    );
                    if let Some(cmd) = resume {
                        if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                            s.pending_input = Some(cmd.into_bytes());
                        }
                    }
                    // Its name comes back with it.
                    if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                        s.name = cold.name.clone();
                        s.dirty = true;
                    }
                }
                let mut state = sessions.lock().unwrap();
                match state.live.get_mut(&id) {
                    Some(s) => {
                        // Attaching cancels any pending soft-kill.
                        s.doomed_until = None;
                        // Send the reply and full scrollback replay while
                        // holding the lock, so the PTY reader thread cannot
                        // interleave live output mid-replay; only then does
                        // this connection start receiving live data.
                        write_line(&mut out, &json!({"ok": true}))?;
                        // Strip the questions out of a REPLAY, never out of
                        // output nobody has seen yet.
                        //
                        // A shell under ConPTY opens by asking where the
                        // cursor is, and draws nothing - no prompt, ever -
                        // until something answers. Create and attach are two
                        // requests, so that question is usually asked in the
                        // gap between them and is sitting in the ring by the
                        // time anyone attaches. Stripping it there means the
                        // client never sees it, never answers, and the shell
                        // waits for the rest of its life.
                        //
                        // Reported as a new tab that "never ran anything",
                        // and caught by the closeall scene as a session whose
                        // whole transcript was four bytes: ESC [ 6 n, and
                        // nothing after it. Racy by nature - a shell that
                        // gets its question in after the attach is answered
                        // normally - which is why it read as flakiness in the
                        // suite for so long.
                        //
                        // The queries still have to go once this ring really
                        // is a recording: replaying an old one makes the
                        // terminal answer into a shell sitting at its prompt,
                        // which shows up as "random characters in every new
                        // window". See strip_queries.
                        // The scrollback, a reset, and — if a full-screen
                        // program is running right now — its screen and the
                        // modes it set, rebuilt from `alt`. Without that last
                        // part a reattach onto a live TUI turns its mouse
                        // reporting off and never restores it, so the wheel
                        // stops scrolling it. See build_attach_replay.
                        let replay = build_attach_replay(
                            &s.ring,
                            &s.alt,
                            s.ring_filter.in_alt,
                            s.undelivered,
                        );
                        s.undelivered = false;
                        write_line(&mut out, &json!({"ev": "data", "data": replay}))?;
                        // One attacher at a time, and the newest wins - a
                        // session moves between windows rather than being
                        // shared. Whoever had it is told, instead of
                        // simply never hearing from it again: silence
                        // looks identical to a session that has hung, and
                        // the window would keep a dead tab for it.
                        if let Some((_, mut old)) = s.attached.take() {
                            let _ = write_line(&mut old, &json!({"ev": "taken"}));
                        }
                        s.attached = Some((conn_id, out.try_clone()?));
                        *attached_id = Some(id);
                        // And what its agent is doing, so a window that reopens
                        // on a blocked agent shows it at once, not at the next
                        // change.
                        // Only to this window: nothing changed for anyone else.
                        if s.agent.is_some() {
                            let _ = write_line(&mut out, &json!({"ev": "agent", "agent": s.agent}));
                        }
                    }
                    None => {
                        drop(state);
                        write_line(&mut out, &json!({"ok": false, "error": "no such session"}))?;
                    }
                }
            }
            Request::Peek { id } => {
                // A live session keeps its ring in memory; an ended one
                // left it on disk, which is the case this exists for.
                let live = sessions
                    .lock()
                    .unwrap()
                    .live
                    .get(&id)
                    .map(|s| String::from_utf8_lossy(ring_tail(&s.ring)).into_owned());
                let data = match live {
                    Some(text) => Some(text),
                    None => std::fs::read(ring_path(id))
                        .ok()
                        .map(|b| String::from_utf8_lossy(&b).into_owned()),
                };
                match data {
                    // Peeked scrollback goes into a terminal too, so the
                    // questions in it would be answered on the way past -
                    // into whichever session happens to be listening.
                    Some(text) => {
                        write_line(&mut out, &json!({"ok": true, "data": strip_queries(&text)}))?
                    }
                    None => write_line(
                        &mut out,
                        &json!({"ok": false, "error": "no scrollback for that session"}),
                    )?,
                }
            }
            Request::Write { data } => {
                if let Some(id) = *attached_id {
                    if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                        if is_typing(&data) {
                            s.saw_input = true;
                        }
                        let _ = s.writer.write_all(data.as_bytes());
                    }
                }
            }
            Request::Send { id, data } => {
                // Unlike `write`, this answers: the remote page is over a
                // network and has to be able to tell "typed into a shell"
                // from "went nowhere". A silent write would show up there
                // as a keystroke that simply did not happen.
                let mut sent = false;
                if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                    if is_typing(&data) {
                        s.saw_input = true;
                    }
                    sent = s.writer.write_all(data.as_bytes()).is_ok();
                }
                if sent {
                    write_line(&mut out, &json!({"ok": true}))?;
                } else {
                    write_line(
                        &mut out,
                        &json!({"ok": false, "error": "no live shell in that session"}),
                    )?;
                }
            }
            Request::Report { id, agent, state, conversation, message, pid } => {
                // Which process is the agent is worked out before taking the
                // lock: a process snapshot takes milliseconds, and every
                // session's output waits on this lock.
                let shell = sessions.lock().unwrap().live.get(&id).map(|s| s.child_pid);
                let Some(shell) = shell else {
                    write_line(&mut out, &json!({"ok": false, "error": "no live shell in that session"}))?;
                    continue;
                };
                let agent_pid = match (pid, shell) {
                    (Some(p), Some(sh)) => crate::agent::agent_ancestor(&crate::agent::process_table(), p, sh),
                    _ => None,
                };
                let mut state_lock = sessions.lock().unwrap();
                let reply = match state_lock.live.get_mut(&id) {
                    Some(s) => {
                        s.agent = crate::agent::apply_report(
                            s.agent.as_ref(),
                            &agent,
                            state,
                            conversation.as_deref(),
                            message.as_deref(),
                            now_ms(),
                        );
                        if s.agent.is_none() {
                            s.agent_watch = None;
                        } else if let Some(p) = agent_pid {
                            if s.agent_watch.as_ref().map(|w| w.pid) != Some(p) {
                                s.agent_watch = crate::agent::ProcessWatch::open(p);
                            }
                        }
                        push_agent(id, s);
                        // The conversation id goes into the checkpoint.
                        s.dirty = true;
                        json!({"ok": true, "agent": s.agent, "watching": s.agent_watch.as_ref().map(|w| w.pid)})
                    }
                    None => json!({"ok": false, "error": "no live shell in that session"}),
                };
                drop(state_lock);
                write_line(&mut out, &reply)?;
            }
            Request::Seen { id } => {
                let mut state_lock = sessions.lock().unwrap();
                let reply = match state_lock.live.get_mut(&id) {
                    Some(s) => {
                        let changed = s.agent.as_mut().is_some_and(|a| crate::agent::apply_seen(a, now_ms()));
                        if changed {
                            push_agent(id, s);
                        }
                        json!({"ok": true, "agent": s.agent})
                    }
                    None => json!({"ok": false, "error": "no live shell in that session"}),
                };
                drop(state_lock);
                write_line(&mut out, &reply)?;
            }
            Request::Name { id, name } => {
                // Cut as an agent's message is: a name ends up in titles,
                // toasts and a terminal's `ls`, where an escape sequence
                // has no business.
                let name = name.map(|n| crate::agent::clean(&n, 64)).filter(|n| !n.is_empty());
                let mut state = sessions.lock().unwrap();
                let found = if let Some(s) = state.live.get_mut(&id) {
                    s.name = name.clone();
                    s.dirty = true;
                    true
                } else if let Some(c) = state.cold.get_mut(&id) {
                    c.name = name.clone();
                    // A cold session's record is only on disk: rewrite it.
                    if let Ok(text) = std::fs::read_to_string(meta_path(id)) {
                        if let Ok(mut meta) = serde_json::from_str::<Meta>(&text) {
                            meta.name = name.clone();
                            let _ = std::fs::write(meta_path(id), serde_json::to_string(&meta).expect("serialize"));
                        }
                    }
                    true
                } else {
                    false
                };
                drop(state);
                if found {
                    publish(&json!({"ev": "name", "id": id, "name": name}));
                    write_line(&mut out, &json!({"ok": true, "name": name}))?;
                } else {
                    write_line(&mut out, &json!({"ok": false, "error": "no such session"}))?;
                }
            }
            Request::Subscribe => {
                let dup = out.try_clone()?;
                // The reply first, under the list's lock, so no event can
                // reach this connection before it.
                let mut subs = subscribers().lock().unwrap();
                write_line(&mut out, &json!({"ok": true}))?;
                subs.retain(|(c, _)| *c != conn_id);
                subs.push((conn_id, dup));
            }
            Request::Observe { id } => {
                // The scrollback first, then everything after it, on one
                // connection - so nothing that arrives between the two can
                // fall down the gap between a peek and a subscribe.
                let mut state = sessions.lock().unwrap();
                match state.live.get_mut(&id) {
                    Some(s) => {
                        let mut history = String::from_utf8_lossy(ring_tail(&s.ring)).into_owned();
                        // And the screen a full-screen program is holding
                        // right now, which the ring is not keeping.
                        history.push_str(&String::from_utf8_lossy(&s.alt));
                        let dup = out.try_clone()?;
                        s.observers.retain(|(c, _)| *c != conn_id);
                        s.observers.push((conn_id, dup));
                        drop(state);
                        write_line(&mut out, &json!({"ok": true}))?;
                        write_line(&mut out, &json!({"ev": "data", "data": history}))?;
                    }
                    None => {
                        drop(state);
                        write_line(&mut out, &json!({"ok": false, "error": "no such session"}))?;
                    }
                }
            }
            Request::Resize { cols, rows } => {
                // A zero dimension is passed through on purpose. Do not
                // "fix" it by clamping to 1x1 - that is worse, measured:
                //
                //   resize(0,0) with a 1x1 clamp -> the shell stops
                //   answering until something resizes it back, 3 runs of 3
                //   resize(0,0) passed through   -> no-op, the shell stays
                //   80x24 and responsive,        3 runs of 3
                //
                // Windows refuses a zero-dimension ResizePseudoConsole and
                // the error is discarded just below, so zero costs nothing.
                // One column is a real size, and a pty one column wide is a
                // shell you cannot use.
                //
                // A clamp lived here briefly on the theory that "a pty with
                // no rows is not a small terminal, it is an invalid one".
                // True, and beside the point: the invalid size is ignored
                // while the valid one wedges the shell. It went in chasing
                // "a window left minimized ends up with sessions in Closing
                // soon" - a report that turned out to be a program exiting
                // after fourteen hours plus a misleading label - and a
                // minimized window fitting to zero is exactly the case it
                // made worse.
                if let Some(id) = *attached_id {
                    if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                        let _ = s.master.resize(PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                        // Recorded only when it was a size worth having,
                        // for the same reason the resize itself is passed
                        // through unclamped: a minimized window reporting
                        // zero must not tell a phone to render nothing.
                        if cols > 0 && rows > 0 {
                            s.cols = cols;
                            s.rows = rows;
                        }
                    }
                }
            }
            Request::Detach => break,
            Request::Shutdown { when_idle } => {
                if when_idle {
                    let live = {
                        let mut state = sessions.lock().unwrap();
                        state.retiring = true;
                        state.live.len()
                    };
                    write_line(&mut out, &json!({"ok": true, "retiring": true, "live": live}))?;
                    // Already idle: retire immediately rather than waiting
                    // for an event that is not coming.
                    exit_if_idle(sessions);
                } else {
                    checkpoint_now(sessions, false);
                    write_line(&mut out, &json!({"ok": true, "exiting": true}))?;
                    let _ = std::fs::remove_file(port_file());
                    // The same 200ms the idle path takes, and for the same
                    // reason: process::exit resets live sockets, and the
                    // reply above is on one of them.
                    std::thread::sleep(Duration::from_millis(200));
                    std::process::exit(0);
                }
            }
        }
    }
    Ok(())
}

/// Spawn a shell in `cwd` and register it as live session `id`, with `ring`
/// as pre-existing scrollback (used when resurrecting a cold session).
/// `shell` is a profile name: "pwsh", "powershell", "cmd", or "auto"
/// (PowerShell 7 with Windows PowerShell fallback).
/// Argument order flipped so the multi-line call site above reads the
/// same as it did before it took a directory.
fn with_state_dir_in2(dir: &str, script: &str) -> String {
    with_state_dir_in(script, dir)
}

/// The PowerShell this build puts in front of a shell.
///
/// Takes the state directory rather than reading it, because the channel
/// is baked in at compile time: parameterised, a test can ask what a
/// channel build would inject without having to be one. Every path in
/// here names the folder literally, and one that is missed sends a
/// channel build's shell at the release build's files.
fn shell_init_for(prediction: &str, history: bool, dir: &str) -> String {
    let base = if history {
        PROMPT_CMD_LOG
    } else {
        PROMPT_CMD
    };
    let mut ps_init = with_state_dir_in(base, dir);
    match prediction {
        // "plugin-*" = GTerminal-only suggestions (no cross-app PSReadLine
        // history); plain "inline"/"list" merge both sources.
        "inline" | "list" | "plugin-inline" | "plugin-list" => {
            let view = if prediction.ends_with("list") { "ListView" } else { "InlineView" };
            let source = if prediction.starts_with("plugin") { "Plugin" } else { "HistoryAndPlugin" };
            ps_init.push_str("; try { Set-PSReadLineOption -PredictionSource ");
            ps_init.push_str(source);
            ps_init.push_str(" -PredictionViewStyle ");
            ps_init.push_str(view);
            ps_init.push_str(" -ErrorAction Stop } catch { try { Set-PSReadLineOption -PredictionSource History -PredictionViewStyle ");
            ps_init.push_str(view);
            // Dot-sourcing defers the predictor's parse: on PSReadLine/PS
            // versions without the subsystem API it fails into the catch.
            ps_init.push_str(&with_state_dir_in2(dir, 
                " } catch {} }; try { . (Join-Path $env:LOCALAPPDATA 'GTerminal\\predictor.ps1') } catch {}",
            ));
        }
        "off" => {
            ps_init.push_str("; try { Set-PSReadLineOption -PredictionSource None -ErrorAction Stop } catch {}");
        }
        _ => {}
    }
    ps_init
}

// Standard base64 with padding. Ships the WSL rcfile through wsl.exe and
// bash -c by value, where only [A-Za-z0-9+/=] appear so no quoting or
// path translation can bite. Also the album-art encoder for nowplaying,
// which needs the same bytes-to-ASCII with no new dependency.
pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

// The rcfile GTerminal hands an interactive WSL bash: source the user's
// own ~/.bashrc untouched, then append the prompt marks the window reads.
// bash --rcfile does NOT also read ~/.bashrc, so sourcing it explicitly is
// what keeps the user's shell. BASH_ENV is read only by non-interactive
// bash - which is exactly why an earlier BASH_ENV attempt emitted nothing
// and the marks must ride here instead (proven on a real WSL2 Ubuntu).
fn wsl_rc() -> &'static str {
    "[ -f ~/.bashrc ] && source ~/.bashrc\n\
__gt_prompt() { printf '\\033]133;D;%s\\007\\033]133;A\\007\\033]9;9;%s\\007' \"$?\" \"$PWD\"; }\n\
PROMPT_COMMAND=\"__gt_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}\"\n\
PS1=\"${PS1}\\[\\033]133;B\\007\\]\"\n"
}

// The command wsl.exe runs: decode the rcfile (by value, base64) into the
// Linux home, then exec interactive bash against it. See tests/wsl-rcfile.md.
fn wsl_boot() -> String {
    format!(
        "printf %s '{}' | base64 -d > \"$HOME/.gterminal-rc\" && \
         exec bash --rcfile \"$HOME/.gterminal-rc\" -i",
        b64(wsl_rc().as_bytes())
    )
}

#[cfg(test)]
mod wsl_boot_tests {
    use super::{b64, wsl_boot, wsl_rc};

    #[test]
    fn base64_matches_the_rfc_vectors() {
        // A broken encoder must not ship a garbage rcfile silently.
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"foob"), "Zm9vYg==");
        assert_eq!(b64(b"fooba"), "Zm9vYmE=");
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
    }

    /// The bug this guards: BASH_ENV is ignored by interactive bash, so the
    /// hook must load via --rcfile and BASH_ENV must not come back.
    #[test]
    fn boot_loads_the_hook_via_rcfile_not_bash_env() {
        let boot = wsl_boot();
        assert!(boot.contains("--rcfile"), "hook must load via --rcfile: {boot}");
        assert!(!boot.contains("BASH_ENV"), "BASH_ENV does not reach interactive bash");
        assert!(boot.contains("exec bash"), "should exec, not nest, the real shell");
    }

    /// Decode the embedded base64 the way the Linux side will, and check the
    /// rcfile arrives intact: it sources the user's rc first, then adds every
    /// mark the window reads, wrapping rather than replacing PS1.
    #[test]
    fn boot_carries_the_whole_rcfile() {
        let boot = wsl_boot();
        let start = boot.find('\'').unwrap() + 1;
        let end = boot[start..].find('\'').unwrap() + start;
        let rc = String::from_utf8(b64_decode(&boot[start..end])).unwrap();
        assert_eq!(rc, wsl_rc());
        assert!(rc.contains("source ~/.bashrc"));
        assert!(rc.contains("]133;A"));
        assert!(rc.contains("]133;B"));
        assert!(rc.contains("]133;D"));
        assert!(rc.contains("]9;9;"));
        assert!(rc.contains("${PS1}"), "must wrap, not replace, the user PS1");
    }

    // A minimal decoder, only for the round-trip test above.
    fn b64_decode(s: &str) -> Vec<u8> {
        fn val(c: u8) -> i32 {
            match c {
                b'A'..=b'Z' => (c - b'A') as i32,
                b'a'..=b'z' => (c - b'a' + 26) as i32,
                b'0'..=b'9' => (c - b'0' + 52) as i32,
                b'+' => 62,
                b'/' => 63,
                _ => -1,
            }
        }
        let mut out = Vec::new();
        let mut acc = 0i32;
        let mut bits = 0;
        for &c in s.as_bytes() {
            let v = val(c);
            if v < 0 {
                continue;
            }
            acc = (acc << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        out
    }
}
/// WSLENV with `name` added, once. It is a colon-separated list the person
/// may have set already, and theirs stays as it was.
fn wslenv_with(existing: &str, name: &str) -> String {
    let has = existing.split(':').any(|v| v.split('/').next() == Some(name));
    match (existing.is_empty(), has) {
        (_, true) => existing.to_string(),
        (true, false) => name.to_string(),
        (false, false) => format!("{existing}:{name}"),
    }
}

#[cfg(test)]
mod wslenv_tests {
    use super::wslenv_with;

    #[test]
    fn adds_to_nothing() {
        assert_eq!(wslenv_with("", "GTERMINAL_SESSION"), "GTERMINAL_SESSION");
    }

    #[test]
    fn keeps_what_was_there() {
        assert_eq!(wslenv_with("USERPROFILE/p:FOO", "GTERMINAL_SESSION"), "USERPROFILE/p:FOO:GTERMINAL_SESSION");
    }

    #[test]
    fn does_not_add_it_twice() {
        assert_eq!(wslenv_with("GTERMINAL_SESSION/u:FOO", "GTERMINAL_SESSION"), "GTERMINAL_SESSION/u:FOO");
        // A longer name that starts the same is somebody else's.
        assert_eq!(wslenv_with("GTERMINAL_SESSIONX", "GTERMINAL_SESSION"), "GTERMINAL_SESSIONX:GTERMINAL_SESSION");
    }
}

fn start_session(
    sessions: &Sessions,
    id: u32,
    cwd: &str,
    cols: u16,
    rows: u16,
    ring: Vec<u8>,
    created_ms: u64,
    shell: &str,
) -> Result<(), String> {
    let ring_seed_was_empty = ring.is_empty();
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    let cwd = if std::path::Path::new(cwd).is_dir() {
        cwd.to_string()
    } else {
        std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
    };
    // PSReadLine prediction ("autocomplete ghost text") per config: smarter
    // sources / list view / off. try/catch keeps old PSReadLine versions
    // (Windows PowerShell 5.1) from erroring at startup.
    let prediction = read_config()
        .get("prediction")
        .and_then(|v| v.as_str())
        .unwrap_or("shell")
        .to_string();
    // Command logging rides on the same switch as history recording.
    let mut ps_init = shell_init_for(
        prediction.as_str(),
        history_days() > 0,
        &state_dir_name(channel()),
    );
    // PSReadLine's bell is the beeping people actually hear: it dings on a
    // tab-completion with no match, an unbound key, backspace at the start
    // of a line. It calls Beep() directly, so the sound never passes
    // through this pty and the terminal cannot intercept it — the only
    // place to turn it off is in the shell, here, per session. The user's
    // own profile is left alone either way.
    // Silent by default: the bell fires on ordinary mistypes, so out of the
    // box it is noise rather than signal.
    let bell = read_config()
        .get("bell")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();
    if bell == "none" || bell == "visual" {
        let style = if bell == "visual" { "Visual" } else { "None" };
        ps_init.push_str("; try { Set-PSReadLineOption -BellStyle ");
        ps_init.push_str(style);
        ps_init.push_str(" -ErrorAction Stop } catch {}");
    }
    let state_dir_for_shells = state_dir();
    let build_ps = |exe: &str| {
        let mut cmd = CommandBuilder::new(exe);
        cmd.args(["-NoLogo", "-NoExit", "-Command", &ps_init]);
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        // Which session this is, for anything run inside it that reports
        // back - an agent's hooks (docs/agent-status.md).
        cmd.env("GTERMINAL_SESSION", id.to_string());
        // And which daemon: the state folder differs by channel and for an
        // elevated window, and a reporter must not guess.
        cmd.env("GTERMINAL_DIR", &state_dir_for_shells);
        // A terminal emulator must not inherit color suppression from
        // whatever launched it: NO_COLOR flips PowerShell 7.2+ into
        // PlainText output rendering, which strips ANSI from everything.
        cmd.env_remove("NO_COLOR");
        cmd
    };
    let build_cmd_exe = || {
        let mut cmd = CommandBuilder::new("cmd.exe");
        // Everything cmd's prompt can carry, which is nearly everything
        // PowerShell's hook does. $E is ESC, so a prompt string can emit
        // the same OSC marks: 133;A before the prompt, 9;9 with the
        // folder, 133;B where typing starts. Until now cmd got the cwd
        // and nothing else - so no command blocks, no jump-to-failure and
        // no finish notification in a cmd tab, and every one of those
        // looked like a feature that only worked in one shell.
        //
        // What it cannot carry is the exit code. There is no prompt
        // escape for ERRORLEVEL, so 133;D goes out bare: the block
        // closes, the notification fires, and the code is unknown - which
        // blocks.ts already treats as "not a failure" rather than as
        // success, so the scrollbar stays honest.
        //
        // The D is emitted at the start of every prompt, which puts one
        // above the first command; feed() ignores a D with no open block,
        // so the phantom costs nothing.
        //
        // `prompt` and its value are separate arguments on purpose. As one
        // ("prompt $E]...") the space got it quoted, and Windows quoting
        // doubles a backslash before the closing quote - this one ends in
        // ESC \ - while cmd /K reads its command line as written. So cmd
        // printed the second backslash after every prompt: `C:\Users\you>\`.
        // The value has no spaces, so it goes unquoted and arrives intact.
        cmd.args(["/K", "prompt", "$E]133;D$E\\$E]133;A$E\\$E]9;9;$P$E\\$P$G$E]133;B$E\\"]);
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        // Which session this is, for anything run inside it that reports
        // back - an agent's hooks (docs/agent-status.md).
        cmd.env("GTERMINAL_SESSION", id.to_string());
        // And which daemon: the state folder differs by channel and for an
        // elevated window, and a reporter must not guess.
        cmd.env("GTERMINAL_DIR", &state_dir_for_shells);
        cmd.env_remove("NO_COLOR");
        cmd
    };
    // WSL: interactive bash in the default distro, carrying the same prompt
    // marks via a --rcfile bootstrap. See wsl_boot()/wsl_rc() above for why
    // --rcfile and not BASH_ENV, and tests/wsl-rcfile.md for the sandbox
    // proof. The folder is reported as the Linux path, which is where the
    // shell actually is; a Windows-side reader that wants \\wsl$\... can
    // translate, and the daemon does not guess.
    let build_wsl = || {
        let boot = wsl_boot();
        let mut cmd = CommandBuilder::new("wsl.exe");
        cmd.args(["--", "bash", "-c", &boot]);
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        // Which session this is, for anything run inside it that reports
        // back - an agent's hooks (docs/agent-status.md).
        cmd.env("GTERMINAL_SESSION", id.to_string());
        // And which daemon: the state folder differs by channel and for an
        // elevated window, and a reporter must not guess.
        cmd.env("GTERMINAL_DIR", &state_dir_for_shells);
        // Windows variables stop at the WSL boundary unless WSLENV names them.
        cmd.env("WSLENV", wslenv_with(&wslenv_with(&std::env::var("WSLENV").unwrap_or_default(), "GTERMINAL_SESSION"), "GTERMINAL_DIR"));
        cmd.env_remove("NO_COLOR");
        cmd
    };
    let child = match shell {
        "cmd" => pair
            .slave
            .spawn_command(build_cmd_exe())
            .map_err(|e| e.to_string())?,
        "wsl" => pair
            .slave
            .spawn_command(build_wsl())
            .map_err(|e| e.to_string())?,
        "powershell" => pair
            .slave
            .spawn_command(build_ps("powershell.exe"))
            .map_err(|e| e.to_string())?,
        "pwsh" => pair
            .slave
            .spawn_command(build_ps("pwsh.exe"))
            .map_err(|e| e.to_string())?,
        _ => match pair.slave.spawn_command(build_ps("pwsh.exe")) {
            Ok(c) => c,
            Err(_) => pair
                .slave
                .spawn_command(build_ps("powershell.exe"))
                .map_err(|e| e.to_string())?,
        },
    };
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    // Transcript opens in append mode: a resurrected session (same
    // created_ms + id) continues the transcript of its past life.
    let (transcript, transcript_len) = if history_days() > 0 {
        let _ = std::fs::create_dir_all(history_dir());
        let stem = history_stem(created_ms, id);
        write_history_meta(&HistoryMeta {
            id,
            created_ms,
            ended_ms: None,
            cwd: cwd.clone(),
            shell: shell.to_string(),
        });
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(history_dir().join(format!("{stem}.log")))
        {
            Ok(f) => {
                let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                (Some(f), len)
            }
            Err(_) => (None, 0),
        }
    } else {
        (None, 0)
    };

    // The transcript is written on its own thread, and the pump only hands
    // it chunks.
    //
    // It used to be written by the pump itself. Moving that write after
    // the client write stopped it delaying the echo of the keystroke it
    // belonged to - but the pump is one loop, so a write_all that blocks
    // still delays the *next* one, which is the same stall one keystroke
    // later. The soak found it on a cmd session while a neighbour was
    // flooding: 115ms, of which 0.5ms was this process being off-CPU, so
    // the machine was running and something here was not.
    //
    // A disk has no business on that path at all. The channel is bounded
    // rather than unbounded so a disk that is persistently slower than the
    // pty still applies backpressure instead of growing memory without
    // limit - it just no longer turns a hiccup into somebody's typing.
    let transcript_tx = transcript.map(|file| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4096);
        let mut len = transcript_len;
        std::thread::spawn(move || {
            let mut f = file;
            for chunk in rx {
                if f.write_all(&chunk).is_err() {
                    break;
                }
                len += chunk.len() as u64;
                if len >= HISTORY_MAX {
                    let _ = f.write_all(
                        b"\r\n\x1b[90m[transcript size cap reached - recording stopped]\x1b[0m\r\n",
                    );
                    break;
                }
            }
        });
        tx
    });

    let child_pid = child.process_id();
    sessions.lock().unwrap().live.insert(
        id,
        Session {
            name: None,
            master: pair.master,
            writer,
            child,
            child_pid,
            ring,
            attached: None,
            created_ms,
            cwd,
            shell: shell.to_string(),
            cols,
            rows,
            observers: Vec::new(),
            alt: Vec::new(),
            dirty: true,
            pending_input: None,
            doomed_until: None,
            // A non-empty ring here means this is a resurrection, and a
            // session only survives to be resurrected if it was used —
            // so it keeps that standing rather than having to earn it
            // again with a keystroke it may never receive.
            saw_input: !ring_seed_was_empty,
            // A preloaded ring is somebody else's old scrollback, so it is
            // a recording from the start. One that began empty holds only
            // what this shell has said since it started.
            undelivered: ring_seed_was_empty,
            ring_filter: RingFilter::default(),
            agent: None,
            agent_watch: None,
        },
    );

    let sessions = sessions.clone();
    std::thread::spawn(move || {
        // The thread carrying the echo back - see raise_thread_priority.
        raise_thread_priority();
        let mut buf = [0u8; 8192];
        let mut carry: Vec<u8> = Vec::new();
        // The attached client's socket, cloned so a chunk can be written
        // to it with the lock already released.
        let mut client: Option<(u64, TcpStream)> = None;
        // And the sockets of anything watching without owning it. Kept
        // in step with the session's list rather than re-cloned per
        // chunk: try_clone is a handle dup, and this loop runs for every
        // 8KB a busy build produces.
        let mut watchers: Vec<(u64, TcpStream)> = Vec::new();
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            // Everything that does not need the session happens before the
            // lock is taken. Decoding, cwd parsing and building the client's
            // line are all work on this thread's own buffers, and every
            // microsecond of them used to be a microsecond a keystroke bound
            // for *any other session* spent waiting: there is one sessions
            // lock for the whole daemon, and Request::Write needs it too.
            carry.extend_from_slice(&buf[..n]);
            let text = take_valid_utf8(&mut carry);
            let cwd = text.as_deref().and_then(parse_cwd);
            let line = text.map(|t| json!({"ev": "data", "data": t}));
            let observed = line.clone();
            {
                let mut state = sessions.lock().unwrap();
                let Some(s) = state.live.get_mut(&id) else {
                    break;
                };
                let was_alt = s.ring_filter.in_alt;
                let keep = s.ring_filter.keep(&buf[..n]);
                ring_append(&mut s.ring, &keep);
                // What the alternate screen is showing, for whoever joins
                // in the middle of a full-screen program. Cleared on the
                // way in and on the way out, so it is never a stale screen
                // from an hour ago - and cleared rather than trimmed when
                // it grows past the cap, because dropping the front of a
                // repaint stream leaves a screen half drawn from two
                // different moments. The next repaint fills it again.
                if s.ring_filter.in_alt {
                    if !was_alt || s.alt.len() + n > ALT_SCREEN_MAX {
                        s.alt.clear();
                    }
                    s.alt.extend_from_slice(&buf[..n]);
                } else if was_alt {
                    s.alt.clear();
                }
                s.dirty = true;
                if let Some(cwd) = cwd {
                    s.cwd = cwd;
                    // First prompt has rendered — the shell is ready for input.
                    if let Some(input) = s.pending_input.take() {
                        let _ = s.writer.write_all(&input);
                    }
                }
                // Refresh the cached socket only when the client changes:
                // try_clone is a handle dup, not something to do per chunk.
                let generation = s.attached.as_ref().map(|(c, _)| *c);
                if client.as_ref().map(|(c, _)| *c) != generation {
                    client = match s.attached.as_ref() {
                        Some((c, sock)) => sock.try_clone().ok().map(|dup| (*c, dup)),
                        None => None,
                    };
                }
                let want: Vec<u64> = s.observers.iter().map(|(c, _)| *c).collect();
                let have: Vec<u64> = watchers.iter().map(|(c, _)| *c).collect();
                if want != have {
                    watchers = s
                        .observers
                        .iter()
                        .filter_map(|(c, sock)| sock.try_clone().ok().map(|dup| (*c, dup)))
                        .collect();
                }
            }
            // The client write, with the lock released: it can block on a
            // reader that is behind, and holding the daemon's one lock
            // across that is how a busy session makes an idle one
            // impossible to type in.
            //
            // The transcript is not here at all any more - it goes to its
            // own thread below, so no disk is on this loop.
            if let (Some((generation, sock)), Some(line)) = (client.as_mut(), line) {
                if write_line(sock, &line).is_err() {
                    let dead = *generation;
                    client = None;
                    // Only drop the attachment if it is still that one: a
                    // client may have reattached while this was writing.
                    if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                        if matches!(s.attached, Some((c, _)) if c == dead) {
                            s.attached = None;
                        }
                    }
                }
            }
            // Hand the chunk to the transcript thread and move on. A send
            // is a memcpy and a wakeup; the write happens somewhere this
            // loop never waits for.
            if let Some(tx) = transcript_tx.as_ref() {
                let _ = tx.send(buf[..n].to_vec());
            }
            // And anything watching. Same line, written after the
            // attached client and outside the lock for the same reason:
            // a phone on a slow tunnel must not be able to stall the
            // window on the desk. One that cannot be written to has gone
            // away and is dropped.
            if let Some(line) = observed.as_ref() {
                let mut dead: Vec<u64> = Vec::new();
                for (c, sock) in watchers.iter_mut() {
                    if write_line(sock, line).is_err() {
                        dead.push(*c);
                    }
                }
                if !dead.is_empty() {
                    if let Some(s) = sessions.lock().unwrap().live.get_mut(&id) {
                        s.observers.retain(|(c, _)| !dead.contains(c));
                    }
                    watchers.retain(|(c, _)| !dead.contains(c));
                }
            }
        }
        // PTY stream ended (master dropped or conhost died): tear down the
        // session if the child monitor hasn't already.
        end_session(&sessions, id);
    });

    Ok(())
}

/// A request with the daemon's token on it.
///
/// Every connection has to present it once, on its first line, and this
/// is the only place that knows how. Callers that write their own first
/// line - attaching, observing - go through here rather than adding the
/// field by hand, because a first line without it is a connection the
/// daemon closes and a bug that only shows up on the path nobody tests
/// twice.
pub fn with_token(req: &Request) -> serde_json::Value {
    let mut v = serde_json::to_value(req).expect("serialize");
    if let Some(map) = v.as_object_mut() {
        map.insert("token".into(), serde_json::Value::String(read_token()));
    }
    v
}

pub mod client {
    use super::*;
    use std::process::{Command, Stdio};

    pub fn connect() -> std::io::Result<TcpStream> {
        let port: u16 = std::fs::read_to_string(port_file())?
            .trim()
            .parse()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad port file"))?;
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_nodelay(true).ok();
        Ok(stream)
    }

    /// Whether checkpointed sessions exist on disk (e.g. from before a
    /// reboot) that a daemon could offer for resurrection.
    pub fn has_persisted_sessions() -> bool {
        std::fs::read_dir(sessions_dir())
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
    }

    pub fn ensure() -> Result<TcpStream, String> {
        if let Ok(s) = connect() {
            return Ok(s);
        }
        // Stale port file from a dead daemon must not shadow the new one.
        let _ = std::fs::remove_file(port_file());
        spawn_daemon()?;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(50));
            if let Ok(s) = connect() {
                return Ok(s);
            }
        }
        Err("session daemon did not start".into())
    }

    /// The binary the daemon runs from: a copy of this one, kept beside
    /// the sessions rather than inside the installed package.
    ///
    /// The daemon outlives the app - that is the point of it - and a
    /// running process holds its own file open. Run straight from the
    /// package and a Store update cannot replace that file: the update
    /// half-applies and the next launch says another program is using
    /// this file. The app itself may hold the package open while it runs,
    /// which is ordinary and expected; the daemon lingering afterwards is
    /// not, and it is the one that blocks the update.
    ///
    /// Named for the version, so an update spawns its own daemon rather
    /// than reusing a stale copy, and older copies are removed when no
    /// longer running.
    pub(super) fn daemon_binary() -> Result<PathBuf, String> {
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let dir = state_dir().join("bin");
        if std::fs::create_dir_all(&dir).is_err() {
            return Ok(current);
        }
        let want = dir.join(format!("gterminal-daemon-{}.exe", env!("GTERMINAL_VERSION")));
        if !want.exists() {
            // A copy that fails - antivirus, a full disk - is not worth
            // failing to start over: the package binary still works, it
            // just holds the file.
            if std::fs::copy(&current, &want).is_err() {
                return Ok(current);
            }
            // Older versions' copies, once nothing is running them.
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    if e.path() != want {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        Ok(want)
    }

    #[cfg(windows)]
    fn spawn_daemon() -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let exe = daemon_binary()?;
        // Breakaway lets the daemon survive `tauri dev` job cleanup; fall
        // back for environments whose job object forbids breakaway.
        // The channel goes with it. A window running as one channel and a
        // daemon running as another would each be correct on their own and
        // could not find each other.
        let chan = super::runtime_channel().to_string();
        let spawn = |flags: u32| {
            let mut cmd = Command::new(&exe);
            cmd.arg("--daemon");
            if !chan.is_empty() {
                cmd.arg("--channel").arg(&chan);
            }
            cmd.creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        spawn(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| spawn(DETACHED_PROCESS))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(not(windows))]
    fn spawn_daemon() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Command::new(&exe)
            .arg("--daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// One-shot request/reply on a fresh connection (list/create/kill).
    pub fn control(req: &Request) -> Result<serde_json::Value, String> {
        let stream = ensure()?;
        request(stream, req)
    }

    pub fn request(mut stream: TcpStream, req: &Request) -> Result<serde_json::Value, String> {
        write_line(&mut stream, &with_token(req)).map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let v: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
        if v.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
            Ok(v)
        } else {
            Err(v
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("daemon error")
                .to_string())
        }
    }
}
