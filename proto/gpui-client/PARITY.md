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
- [ ] **Double-click a tab to rename**; inline rename is a real field: text
      pre-selected, typing replaces, mouse caret, click-away commits, empty keeps
      the old name. (main.ts:5857, 7696–7742)
      Done but the mouse caret: check #41.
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

- [ ] **Paste warning** dialog for big pastes (lines / chars, preview, Cancel /
      Paste) and its three settings. (main.ts:4724–4801)
- [ ] **Terminal menu**: "Paste: <preview>", 3 recent clipboard entries,
      "Clipboard history…" viewer. (main.ts:5235–5332, 6069–6089)
- [ ] **Copy keeps the selection** highlighted. (term.rs:633)
- [ ] **Find bar by mouse**: clickable Aa / .* / ab, ↑ ↓ × buttons, placeholder,
      real field, bottom-right. (index.html:72–81)
- [ ] **Real text fields** (caret, selection, Ctrl+V, mouse) for settings search,
      settings text rows (API key, URL…), history search, rename. Esc in settings
      search clears first.
- [ ] **Sidebar chrome**: "Sessions" header, ⟨ collapse, resize handle (drag,
      double-click collapses), legend, "+ new session", per-state dot colours,
      row × / – buttons, right-click menus, double-click rename, drag reorder.
      (index.html:10–18; main.ts:8326–8719)
- [ ] **Tab context menu** items: Set badge… / Reset badge, Duplicate tab,
      Reopen elevated…, Kill session (two clicks), groups; Close tab two clicks;
      "Shell PID · programs — copy" first. (main.ts:7574–7688)
- [ ] **Identical tab labels told apart** ("repos/app" vs "fork/app", "app (2)").
      (main.ts:1044–1086)
- [ ] **Close flow**: confirm dialog (Keep running / Close but remember / Close
      them, "Do this from now on"); honour every close_action; unset is
      "remember", not "hide". (main.ts:4835–4955)
- [ ] **Startup overlay**: "Starting…", "Restoring N of M — name" + bar.
      (main.ts:4511–4571)
- [ ] **Cursor blink** (the app's default is on).
- [ ] **Status detail panel** closes on outside click / Esc; tooltips; missing
      items (weather, aqi, claude usage, fps, remote session, input delay, perf
      counters, command items) instead of vanishing silently.
- [ ] **Scrollbar** and overview ruler (failed commands, find matches).

## Tier 3 — splits

- [ ] **Pane name bar** (number + title) with ⧉ "own tab" button; drag the bar
      onto another pane (edges place, middle swaps) or the strip, with a drop
      hint. (main.ts:3175–3187, 3543–3607, 6210–6240)
- [ ] **Split tabs** have their own name "Split N", colour square, pane count.
      (main.ts:1088–1140, 3192–3207)
- [ ] **Drop a tab on another tab's middle to merge** into a split.
      (main.ts:3411–3466)
- [ ] **Arrange mode** boxes: per-pane boxes, drag, split name / rename, hint.
      (main.ts:3650–3821)
- [x] Divider double-click evens out; tooltip. A split inherits the shell, not
      only the folder. Done: check #41 (the divider); the split takes the
      pane's shell.

## Tier 4 — the rest

- [ ] Tab overflow chip "+N ⌄"; hidden pills × kill and "◌ N hidden ⌄" chip.
- [ ] Tab groups (chips, colours, collapse, menus, sidebar sections).
- [ ] Badges and the badge picker.
- [ ] Per-tab width (drag edge, double-click reset), Ctrl+wheel, global width.
- [ ] Ended session opens as a read-only preview ("Start a shell here" / "Close").
- [ ] Ctrl+Shift+Z reopens the last detached session at once (the list stays on ↺).
- [ ] Settings: grouped theme picker with arrow-key preview, scroll spy, section
      flash on jump, Browse… pickers, "Copied" feedback, QR code, typed port,
      "Keyboard shortcuts" and "About" sections, summon-hotkey picker.
- [ ] Shortcuts overlay: × button, keycaps, footer, same key closes.
- [ ] Daemon-outdated banner; ADMIN badge and elevated windows; `--workspace`.
- [ ] Backgrounds: Aurora / Nebula / Synth grid, https images, Nous grain; font
      fallbacks; chrome font follows the theme.
- [ ] History: match highlighted in hits, cwd tooltip, "Saved to" reverts.
- [ ] Editor-link failure note shown, not only traced.
- [ ] Everything in `settings.rs` PENDING.

## Not ported, on purpose

- The WebView2 engine warnings, renderer choice, WebGL budget.
