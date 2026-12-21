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

## What this does not measure

- The prototype is one session in one window. No tabs, sidebar, themes,
  search, selection, links or restore - the WebView2 window carries all of
  those, plus its timers (stats, live info), which is part of its idle CPU.
  A full GPUI client would cost more than this one; how much more is the
  open question.
- Keystroke-to-screen latency was not measured.
- Wall time under a burst is partly ConPTY's (`type` through the pty), the
  same for both; the CPU column is the client's own.

## Known prototype gaps

- gpui-terminal 0.1.0 drops alacritty's replies to the shell (`PtyWrite`),
  so the adapter answers the startup cursor query (`ESC[6n`) itself with a
  fixed position. Anything else that queries the terminal gets no answer.
- Selection and mouse reporting are TODOs in gpui-terminal.
- gpui 0.2.2 (what gpui-terminal is on); 0.3.0 is out.
