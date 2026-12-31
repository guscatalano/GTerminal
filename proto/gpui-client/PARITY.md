# UX parity: what the app has that the prototype doesn't

From an audit of every line of `src/main.ts`, `index.html`, `src/styles.css`
and the small modules, against `proto/gpui-client/src` (2026-12-29). Ranked by
how soon a user runs into it. Tick items off as they land, with the check that
proves them.

## Tier 1 — the first minute

- [x] **"+" new-tab button** in the strip; left and right click open the new-shell
      menu: "New tab — default shell", templates, "New elevated window…",
      "New PowerShell 7 / Windows PowerShell / Command Prompt / WSL tab"
      (WSL only when a distro exists). `create_session` needs a shell argument.
      (index.html:34; main.ts:12188–12248)
      Done: check #41.
- [x] **Toolbar buttons** with the app's line icons, not emoji: sidebar toggle,
      split (right-click: Split right / Split down / Arrange / Zoom), restore ↺
      (dropdown under it, × kill per row, "No detached sessions"), history,
      shortcuts, settings, full screen. (index.html:22–50)
      Done: check #41 (the restore menu's × arms, then ends).
- [x] **Tooltips** on every button, tab, pill, status item, divider, sidebar dot
      (today: one, on the remote badge).
      Done on the strip and its buttons, tabs, badges, pills, status items,
      dividers, sidebar rows and dots, restore rows.
- [x] **Hover states** everywhere: tabs, buttons, menu rows (mouse hover moves the
      highlight), pills, sidebar rows, settings tabs, history rows, status items.
      (zero `.hover(` today)
      Done on the strip, its buttons, tabs, menu rows, sidebar rows, settings
      tabs, history rows, status items and their buttons, restore rows.
- [x] **Frameless window**: tabs in the title-bar row, the strip drags the
      window, grip, own min / max / close ("Close window — sessions keep
      running"), maximized layout. (index.html:21–62; styles.css:301–380)
      Done: check #41 (no caption, the app's controls and grip).
- [x] **Tab × close** (two clicks, turns red "?" for 2 s) and **– hide** buttons.
      (main.ts:5688–5695)
      Done: check #41.
- [x] **Closing the last tab opens a fresh tab**; the window stays.
      (main.ts:6826–6840; prototype `drop_tab` closes the window)
      Done: check #41. The new tab opens before the kill: the daemon exits with no sessions and only the app can restart it.
- [x] **Clicking a tab closes Settings / History** (bug: `activate` leaves the
      page up). (main.ts:3907–3913)
      Done: check #41.
- [x] **Key repeat guard** on Ctrl+Shift+T / W / N (holding T opens a stream of
      tabs). (main.ts:5026)
      Done: check #41 (a held Ctrl+Shift+T).
- [x] **Light themes**: the strip is hard-coded #1b1b1b with theme text; chrome
      colours should come from the theme (--bg/--text/--tint/--accent).
      (main.ts:3011–3020)
      Done: check #41 (the chrome is mixed from the theme).
- [x] **Double-click a tab to rename**; inline rename is a real field: text
      pre-selected, typing replaces, mouse caret, click-away commits, empty keeps
      the old name. (main.ts:5857, 7696–7742)
      Done: checks #41 and #42 (field.rs: a click places the caret).
- [x] **Program icon and shell badge (PS / >_)** on tabs and sidebar rows.
      (main.ts:171–190, 724–757)
      Done: check #41 (tabs); sidebar rows have them too.
- [x] **Exit pill in full screen** (draggable, remembered, pulses 10 s); Esc
      exits; status bar stays visible. (main.ts:8610–8681)
      Done: check #41 (the status bar kept, the pill there, a drag moves it
      and it is saved, a click exits; Esc exits). The ring is held still,
      not animated.
- [x] **Context menus stay on screen** (flip above, clamp), have separators and a
      right-hand shortcut column. (main.ts:7482–7556)
      Done: placed as placeFloating (flips above, 8 px margin), rules, a
      shortcut column, hover (unit tests).

## Tier 2 — the first session

- [x] **Paste warning** dialog for big pastes (lines / chars, preview, Cancel /
      Paste) and its three settings. (main.ts:4724–4801)
      Done: paste.rs, check #43 (Esc leaves it out, the dialog's Paste puts it in).
- [x] **Terminal menu**: "Paste: <preview>", 3 recent clipboard entries,
      "Clipboard history…" viewer. (main.ts:5235–5332, 6069–6089)
      Done: the ring kept as the app's (3, saved); check #43.
- [x] **Copy keeps the selection** highlighted. (term.rs:633) Done: check #5.
- [x] **Find bar by mouse**: clickable Aa / .* / ab, ↑ ↓ × buttons, placeholder,
      real field, bottom-right. (index.html:72–81) Done: check #42.
- [x] **Real text fields** (caret, selection, Ctrl+V, mouse) for settings search,
      settings text rows (API key, URL…), history search, rename. Esc in settings
      search clears first. Done: field.rs (unit tests), check #42.
- [x] **Sidebar chrome**: "Sessions" header, ⟨ collapse, resize handle (drag,
      double-click collapses), legend, "+ new session", per-state dot colours,
      row × / – buttons, right-click menus, double-click rename, drag reorder.
      (index.html:10–18; main.ts:8326–8719)
      Done: full height beside the rest, the strip without tabs while it
      shows, as the app's; check #49. Group headers wait for tab groups.
- [x] **Tab context menu** items: Duplicate tab, Reopen elevated…, Kill session
      (two clicks); Close tab two clicks; "Shell PID · programs — copy" first.
      (main.ts:7574–7688) Done: check #44. Badge and group rows wait for those
      features (Tier 4).
- [x] **Identical tab labels told apart** ("repos/app" vs "fork/app", "app (2)").
      (main.ts:1044–1086) Done: titles::disambiguate (unit test), check #44.
- [x] **Close flow**: confirm dialog (Keep running / Close but remember / Close
      them, "Do this from now on"); honour every close_action; unset is
      "remember", not "hide". (main.ts:4835–4955)
      Done: check #45, including the folders reopened once.
- [x] **Startup overlay**: "Restoring N of M — name" + bar, past 400 ms.
      (main.ts:4511–4571) Done: check #46. The prototype's window opens once
      the daemon has answered, so there is no "Starting…" phase to show.
- [x] **Cursor blink** (the app's default is on). Done: check #42.
- [x] **Status detail panel** closes on outside click / Esc; tooltips; missing
      items (weather, aqi, claude usage, fps, remote session, input delay, perf
      counters, command items) instead of vanishing silently.
      Done: the app's weather.rs and claude_usage.rs built in as stats.rs is;
      the panel centred on its item; check #47.
- [x] **Scrollbar** and overview ruler (failed commands, find matches).
      Done: a thumb that drags and a track that jumps, the ruler's marks;
      check #48.
- [x] **Daemon autostart**: with no daemon the window starts one, as the
      app's. (Not in the first audit.) Done: check #44.

## Tier 3 — splits

- [x] **Pane name bar** (number + title) with ⧉ "own tab" button; drag the bar
      onto another pane (edges place, middle swaps) or the strip, with a drop
      hint. (main.ts:3175–3187, 3543–3607, 6210–6240) Done: check #50.
- [x] **Split tabs** have their own name "Split N", colour square, pane count.
      (main.ts:1088–1140, 3192–3207) Done: check #50.
- [x] **Drop a tab on another tab's middle to merge** into a split.
      (main.ts:3411–3466) Done: check #50.
- [x] **Arrange mode** boxes: per-pane boxes, drag, split name / rename, hint.
      (main.ts:3650–3821) Done: check #50.
- [x] Divider double-click evens out; tooltip. A split inherits the shell, not
      only the folder. Done: check #41 (the divider); the split takes the
      pane's shell.

## Tier 4 — the rest

- [x] Tab overflow chip "+N ⌄"; hidden pills × kill and "◌ N hidden ⌄" chip.
      Done: check #54.
- [x] Tab groups (chips, colours, collapse, menus, sidebar sections).
      Done: check #57.
- [x] Badges and the badge picker. Done: check #56.
- [x] Per-tab width (drag edge, double-click reset), Ctrl+wheel, global width.
      Done: check #55.
- [x] Ended session opens as a read-only preview ("Start a shell here" / "Close").
      Done: check #53.
- [x] Ctrl+Shift+Z reopens the last detached session at once (the list stays on ↺).
      Done: check #51.
- [x] Settings: grouped theme picker with arrow-key preview, scroll spy, section
      flash on jump, Browse… pickers, "Copied" feedback, QR code, typed port,
      "Keyboard shortcuts" and "About" sections, summon-hotkey picker.
      Done: checks #59 (groups, spy, flash, shortcuts, About), #60 (theme
      picker), #58 and #67 (Browse…), #61 (Copied, QR, port), #64 (hotkey).
- [x] Shortcuts overlay: × button, keycaps, footer, same key closes.
      Done: check #51.
- [x] Daemon-outdated banner; ADMIN badge and elevated windows; `--workspace`.
      Done: check #52; "New elevated window…" on the + menu, check #67.
- [x] Backgrounds: Aurora / Nebula / Synth grid, https images, Nous grain; font
      fallbacks; chrome font follows the theme. Done: check #70. The presets
      are drawn from their CSS by its rules, the grain by the SVG spec's own
      turbulence; the settings and history pages, badge and clipboard panels
      and the status bar wear the theme's font, as the app's --ui-font.
- [x] History: match highlighted in hits, cwd tooltip, "Saved to" reverts.
      Done: checks #35 (marks, Saved to) and #63 (the folder's tooltip).
- [x] Editor-link failure note shown, not only traced. Done: check #51.
- [x] Everything in `settings.rs` PENDING, but for what is the app's alone
      (below). Done: Templates and Workspaces (#67), the status bar's Items,
      Performance counters and Command items (#68), Custom themes (#69),
      Pictures in the terminal (stored, as the app says it has no effect
      yet), Log what this window does and Where the logs are (#71). Each
      settings section now lists its rows in the app's order, read from its
      source.

## A second audit, from the app's source

- [x] "Default shell" was stored and never used: new tabs and workspace
      templates without their own shell now open it, as the app's
      `shell ?? config.default_shell`. Done: check #72.
- [x] The terminal's mouse, as xterm's: the middle button, all motion
      (1003), and the Shift/Alt/Ctrl bits for a program that has the mouse;
      Alt+drag selects a block, Shift+click extends a selection, Alt+click
      moves the cursor along the prompt, a selection held past the top or
      bottom scrolls, and Select all copies when Copy on select is on.
      Done: check #72.
- [x] Ctrl+C is always ^C, as the app's: only Ctrl+Shift+C copies, so an
      interrupt is never taken for a copy. Done: check #8.
- [x] Keys with modifiers in xterm's forms, as xterm.js sends them:
      Ctrl/Shift/Alt with the arrows, Home/End, PgUp/PgDn, Delete and the
      F-keys (Ctrl+Left is a word back), Ctrl+Backspace and Alt+Backspace,
      Home/End in application mode, Ctrl+/, Alt+Enter; Shift+Insert pastes
      and Ctrl+Insert copies. Done: check #73.
- [x] A Default shell that will not start (uninstalled) falls back to the
      daemon's own choice and says so in the trace. The app does not: its
      tab fails, and in the prototype the window could not have opened.
      Done: check #73.
- [x] Drawn as xterm.js draws them: bold in the first eight colours is the
      bright colour; box-drawing and block characters are shapes that meet
      across rows at any line height (rounded corners and diagonals as
      paths); dim is half strength. A double-click takes a word by xterm's
      separators, so a path with its :line is one. Focus in and out is
      reported to a program that asked (1004). Done: check #74. Colour
      queries (OSC 4/10/11/12) are answered as xterm.js answers them, but
      ConPTY keeps them to itself (the PTY trace shows none arriving), so
      neither the app nor the prototype is ever asked on Windows; there is
      no check for what cannot happen.
- [x] Find keeps the view where the match was when it closes, as the app's
      closeFind. Done: check #15. Ctrl+Shift+A on a tab that is not split
      types nothing, as the app's. Done: check #74.
- [x] Fixed on the way, in the daemon the app shares: the region reset in
      every replay homed the cursor, so restarting an ended session erased
      the output it was restarted to keep. Done: check #53 (it failed on
      the old daemon three runs in three).
- [x] Fixed on the way: a release that ended no drag here (a menu closed
      on its press) copied the selection with Copy on select on.

## Not ported, on purpose

- The WebView2 engine warnings, renderer choice, WebGL budget.
- Ctrl+Shift+E. The app's Shortcuts page says it jumps back through
  failed commands, and the split button's menu says it splits down; the
  split handler runs first, so in the app it splits. The prototype does what
  the Shortcuts page says, and splits down with Alt+Shift+-, as both do.
  The app's double binding is its bug, to fix there.
- Ctrl+Shift+Up/Down/E over a full-screen program: the app takes them and
  does nothing (there are no prompts on the alternate screen); the prototype
  lets the program have them.
- What the app keeps in the WebView's localStorage (groups, badges, split
  names and widths, the clipboard history, the sidebar's width): the
  prototype keeps its own copies in its state folder and starts without the
  app's. Reading another program's WebView profile is not worth the
  coupling for state that is rebuilt in a minute.
- Update automatically and Versions: installing an update stays the app's
  until the prototype is the app it installs (Phase 4). The prototype says
  when there is one (Updates, the reminder).
