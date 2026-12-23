# GPUI prototype vs the WebView2 window

Measured 2026-12-20 on the dev machine (Windows 11), both release builds,
same daemon build, same cmd session, isolated LOCALAPPDATA and WebView2
profile. `bench.ps1` reproduces it:

    pwsh proto/gpui-client/bench.ps1 -App <release gterminal.exe> -Proto proto/gpui-client/target/release/gterminal-gpui-proto.exe

| | WebView2 (Tauri) | GPUI proto |
|---|---|---|
| Launch to painted text, median of 5 | 1159 ms (995-1619) | 415 ms (395-428) |
| Processes in the client | 7 | 1 |
| Idle private memory (whole tree) | 438 MB | 122 MB |
| Idle working set | 405 MB | 57 MB |
| Idle CPU | 12.8 % of a core | 3.1 % |
| 200k coloured lines (14.4 MB): client CPU | 75.3 s | 11.3 s |
| same: wall time until quiet | 18.6 s | 13.3 s |
| same: peak working set | 727 MB | 91 MB |
| Private memory after the burst | 607 MB | 157 MB |
| Exe size | 39.8 MB (+ shared WebView2 runtime) | 11.6 MB |

Both final screens were checked by screenshot: line 199981 visible, same
colours, nothing dropped.

## 17 tabs

The load that set off the WebGL ring: 17 live cmd sessions, both clients
adopting all of them as tabs. `-Tabs 17 -NoBurst -Runs 3`, same machine,
same day. The prototype now has a tab strip (Ctrl+Shift+T / W, Ctrl+Tab,
Ctrl+1..9), one attach connection and one alacritty grid per tab.

| | WebView2 (Tauri) | GPUI proto |
|---|---|---|
| Launch to painted text, median of 3 | 2664 ms (2500-2697) | 709 ms (692-753) |
| Launch to all 17 sessions attached | 3184 ms | 1143 ms |
| Idle private memory (whole tree) | 620 MB | 155 MB |
| Idle working set | 598 MB | 114 MB |
| Idle CPU | 12.2 % of a core | 1.2 % |

Going from 1 to 17 tabs cost the WebView2 window +182 MB private, and the
prototype +33 MB - about 2 MB a tab, most of it the 10,000-line scrollback
grid alacritty allocates per terminal.

## With its own terminal view (src/term.rs)

Rerun after replacing gpui-terminal's view, same day, both clients back to
back. The machine was busier than for the runs above - both clients
started slower - so compare within this table, not across tables.

| | WebView2 (Tauri) | GPUI proto |
|---|---|---|
| 1 tab: launch to painted, median of 5 | 2027 ms | 742 ms |
| 1 tab: idle private / working set | 273 / 406 MB | 65 / 54 MB |
| 1 tab: idle CPU | 16.9 % | 1.2 % |
| 200k lines: client CPU | 91.3 s | 12.3 s |
| 200k lines: wall until quiet | 29.7 s | 26.1 s |
| 200k lines: peak working set | 721 MB | 72 MB |
| after the burst, private | 537 MB | 81 MB |
| 17 tabs: launch to painted, median of 3 | 4918 ms | 1233 ms |
| 17 tabs: all attached | 5828 ms | 2134 ms |
| 17 tabs: idle private | 622 MB | 150 MB |
| 17 tabs: idle CPU | 17.5 % | 1.9 % |

The new view roughly halved the prototype's own memory against the
gpui-terminal one (one tab: 122 -> 65 MB idle, 157 -> 81 MB after the
burst). Wall time under the burst is now close for both: it is bound by
ConPTY feeding `type` through the pty, not by either client.

`check.ps1` (9 checks: prompt via answered query, typing, resize reaching
the daemon, scrollback, drag selection, copy, back-to-bottom, paste,
Ctrl+C) passes against this build.

## Keypress to screen

`latency.ps1`: a key posted to the window (PostMessage, so it can only go
to that window), then the screen read back as the compositor shows it
until the character is there; erased, and again. 200 samples each, cmd,
120 Hz display. The read-back runs once a display frame, so figures are
good to a frame (8.3 ms) and no finer. Client CPU is the whole process
tree over the sampling.

| | WebView2 | Proto |
|---|---|---|
| idle: median / p95 / max | 17.4 / 18.2 / 26.7 ms | 16.8 / 18.4 / 19.7 ms |
| idle: client CPU while typing | 20 % of a core | 7 % |
| another tab printing: median / p95 / max | 18.1 / 19.1 / 25.8 ms | 17.0 / 18.0 / 18.5 ms |
| another tab printing: client CPU | **308 %** | 29 % |

Latency is a tie: both show the character two frames after the key, busy
or not. The difference is what it costs. With a tab printing out of sight
(a counting loop, the shape of a build log) the WebView2 window uses three
cores to stay as quick as the prototype does on under a third of one; on a
machine without cores to spare that is where the latency would go.
## A full art theme (Catppuccin Mocha)

Both clients on the app's Catppuccin theme, read from the same config.json:
the picture behind the whole window under its veil, see-through cells,
the theme's palette, font, line height and bar cursor. Side by side on the
same output they match; the prototype needed xterm's 4.5:1 minimum text
contrast ported (src/contrast.rs) to get there - without it, light text sat
on the theme's light background colours. The same sitting, plain then
themed, `bench.ps1 -Runs 3 [-Theme catppuccin]`, one tab:

| | WebView2 plain | WebView2 theme | Proto plain | Proto theme |
|---|---|---|---|---|
| start (text painted) | 818 ms | 827 ms | 351 ms | 360 ms |
| idle private | 291 MB | 327 MB | 63 MB | 95 MB |
| idle CPU | 10 % | 8.8 % | 0.9 % | 1.9 % |
| burst CPU | 56.1 s | 56.7 s | 5.9 s | 5.6 s |
| burst wall | 15.0 s | 16.1 s | 10.4 s | 10.4 s |
| burst peak working set | 727 MB | 736 MB | 72 MB | 90 MB |
| private after burst | 539 MB | 556 MB | 81 MB | 113 MB |

The theme costs both about the same in memory - +36 MB WebView2, +32 MB
the prototype, roughly the decoded picture - and neither anything
measurable in CPU, idle or under the burst. Start-up screenshots checked:
"started" is the seeded text over the art in both, not the art alone
passing the brightness test.

Seen along the way, in the WebView2 window and not copied: italic and
underlined text get a solid black box behind them over the art.
## Phase 0: the Windows risks, and the foundation

Each of these could have stopped the move; none does.

| Risk | Finding | Checked by |
|---|---|---|
| gpui 0.3.0 | Upgraded; five API changes. Needs Rust 1.100+, which CI's stable already is; the shipping app builds cleanly on 1.100.1 too. | build, all checks, latency unchanged (16.5 ms) |
| IME, dead keys, AltGr, emoji panel | Were all dropped: gpui hands translated text only to a registered text input handler. The view now has one; IME composition is drawn at the cursor and sent only when committed. | check 9 (`café 中文 😀` as WM_CHAR); not yet tried with a real IME |
| Screen readers | gpui 0.3 brings AccessKit. The terminal is a Terminal element whose value is the text on screen; tabs are a tab list. Built only while a screen reader is connected. | check 10 (UI Automation, as Narrator/NVDA read it); 3 unit tests |
| High contrast | Not followed by the prototype. The shipping app doesn't follow it for the terminal either (it has its own High Contrast theme), but WebView2 recolours its chrome for free. Phase 2: read SPI_GETHIGHCONTRAST, use system colours for the chrome, default to the High Contrast theme. | reading; not switched on here |
| Moving between monitors of different scale | gpui rescales on WM_DPICHANGED and the grid is measured in logical pixels, so it should keep its size. | reading only: this machine has one monitor |

Crate layout. Only `lib.rs` (the Tauri glue) and five command wrappers in
`stats.rs` touch Tauri; the daemon (`mux.rs`), update, remote, weather,
now-playing and usage are plain Rust already. So: a Cargo workspace at the
repo root with `crates/gterminal-core` (those modules), `src-tauri` (the
Tauri shell, on core) and `crates/gterminal-ui` (this client, on core). Two
executables in one package; `gterminal.exe` keeps the daemon and reads the
engine setting before starting Tauri, handing over to `gterminal-ui.exe`
when it says New. After deprecation the names swap.

Test harness. check.ps1 now drives the window only with posted messages
and reads it through the screen dump and UI Automation: it never touches
the foreground, so it cannot type into anything else.
## What this does not measure

- The prototype has tabs and its own terminal view (selection, copy and
  paste, scrollback, mouse reporting), and one art theme, but no sidebar, theme picker, search,
  links or restore - the WebView2 window carries all of those, plus its
  timers (stats, live info), which is part of its idle CPU. A full GPUI
  client would cost more than this one; how much more is the open question.
- Latency on a slower machine, or with the cores busy: on this one both
  had cores to spare.
- Wall time under a burst is partly ConPTY's (`type` through the pty), the
  same for both; the CPU column is the client's own.

## Known prototype gaps

- Output is parsed on the UI thread. Measured, it costs nothing visible
  (typing stays at two frames with another tab printing), so it stays
  there until something shows it should not.
- gpui 0.2.2; 0.3.0 is out.
