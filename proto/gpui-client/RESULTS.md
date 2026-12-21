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
