# Do the tests actually catch the bugs they are named after?
#
# A passing test proves nothing on its own. Several of the tests in this
# repository passed against the very behaviour they were written to catch
# - a scene that clicked a button which was never there, a replay check
# that ran against an empty replay, a paste test that could not tell one
# paste from two. Each was found by breaking the app on purpose and
# watching the test stay green, and every one of those checks was done by
# hand and left nothing behind.
#
# This is that, written down. Each entry breaks something specific and
# names the checks that must fail because of it. A mutation nobody
# catches is reported as loudly as a failing test, because it means the
# test guarding it is decoration.
#
# Run: npm run test:mutate            (all of them)
#      npm run test:mutate -- -Only paste-twice
#
# It rebuilds the app once per mutation, so it takes minutes rather than
# seconds. That is the price of knowing.
param(
  [string]$Only,
  [switch]$Force,
  [switch]$Yes
)
$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent
$scratch = Join-Path $env:TEMP "gterminal-mutate"
$target = Join-Path $scratch "target"
New-Item -ItemType Directory -Force $scratch | Out-Null

# Each mutation: what to break, and which checks must notice.
#
# Find text has to be unique in the file - the runner refuses rather than
# guess, because a mutation that lands somewhere unintended tests nothing
# and blames the wrong guard.
$mutations = @(
  @{
    Name = "paste-twice"
    What = "paste the clipboard a second time"
    File = "src/main.ts"
    Find = 'function pasteText(id: number, text: string, source = "unknown") {'
    With = 'function pasteText(id: number, text: string, source = "unknown") {' + "`n" + '  invoke("write_session", { id, data: text }).catch(() => {});'
    Check = "visual:pasteonce"
  },
  @{
    Name = "close-last-tab-closes-window"
    What = "close the window when the last tab closes"
    File = "src/main.ts"
    Find = '  if (wasLastTab) await createTab();' + "`n" + '  window.setTimeout(() => refreshChrome(), 500);'
    With = '  if (wasLastTab) await getCurrentWindow().close();' + "`n" + '  window.setTimeout(() => refreshChrome(), 500);'
    Check = "visual:closeall"
  },
  @{
    Name = "replay-answers-questions"
    What = "replay a scrollback with its questions left in"
    File = "src-tauri/core/src/mux.rs"
    # The stripping moved into replay_for when the reattach path was
    # factored into build_attach_replay; this bypasses it there. `text` is
    # a Cow<str>, so .to_string() leaves the questions in while keeping the
    # line compiling and `stripped` used. lifecycle's replay-queries check
    # fails on a replay that still carries ESC[6n / ESC[c.
    Find = '    let stripped = strip_queries(&text);'
    With = '    let stripped = text.to_string();'
    Check = "lifecycle"
  },
  @{
    Name = "record-the-alternate-screen"
    What = "keep full-screen drawing in the scrollback"
    File = "src-tauri/core/src/mux.rs"
    Find = 'let keep = s.ring_filter.keep(&buf[..n]);'
    With = 'let keep = buf[..n].to_vec();'
    Check = "lifecycle"
  },
  @{
    Name = "replay-keeps-mouse-mode"
    What = "hand over a replay without putting the modes back"
    File = "src-tauri/core/src/mux.rs"
    Find = 'replay.push_str(MODE_RESET_INLINE);'
    # Slices the reset down to nothing rather than deleting the line: the
    # constant and the variable both stay used, so the build still
    # compiles and the mutation is about behaviour rather than syntax.
    With = 'replay.push_str(&MODE_RESET_INLINE[..0]);'
    Check = "lifecycle"
  },
  @{
    Name = "maximize-keeps-the-focus"
    What = "leave focus on the maximize button after it is clicked"
    File = "src/main.ts"
    Find = '    await win.toggleMaximize();' + "`n" + '    void markMaximized();' + "`n" + '    handBackToTerminal();'
    With = '    await win.toggleMaximize();' + "`n" + '    void markMaximized();'
    Check = "visual:maxtop"
  },
  @{
    Name = "tabs-below-the-top-edge"
    What = "keep the maximized tab row's top padding, so its first pixels are not tab"
    # Renaming the selector rather than deleting the rule: the rule stays
    # in the file for the stylesheet test to find, and only stops applying
    # to the window - which is the shape the bug had.
    File = "src/styles.css"
    Find = '#app.maximized #tabbar-row {'
    With = '#app.was-maximized #tabbar-row {'
    Check = "visual:maxtop"
  },
  @{
    Name = "update-installs-from-anywhere"
    What = "accept an installer URL from any host the releases list names"
    File = "src-tauri/src/update.rs"
    Find = '        if !url.starts_with("https://github.com/guscatalano/GTerminal/releases/download/") {'
    With = '        if false {'
    Check = "rust"
  },
  @{
    Name = "update-ignores-a-pin"
    What = "update past a pinned version"
    File = "src-tauri/src/update.rs"
    Find = '    if let Some(pin) = pinned {'
    With = '    if let Some(pin) = None::<&str> {'
    Check = "rust"
  },
  @{
    Name = "update-compares-versions-as-text"
    What = "compare versions as text, so 0.12.9 looks newer than 0.12.10"
    File = "src-tauri/src/update.rs"
    Find = '    let (a, b) = (parts(a), parts(b));'
    With = '    if true { return a.trim_start_matches(''v'').cmp(b.trim_start_matches(''v'')); }' + "`n" + '    let (a, b) = (parts(a), parts(b));'
    Check = "rust"
  },
  @{
    Name = "store-install-updates-itself"
    What = "let a Store install run an MSI over itself"
    File = "src-tauri/src/update.rs"
    Find = '    !packaged'
    With = '    let _ = packaged; true'
    Check = "rust"
  },
  @{
    Name = "dev-channel-shares-the-real-state-dir"
    What = "put a test build's daemon in the folder holding real sessions"
    File = "src-tauri/core/src/mux.rs"
    Find = '        format!("GTerminal-{channel}")'
    With = '        "GTerminal".to_string()'
    Check = "rust"
  },
  # ── the parsers that fail quietly ──────────────────────────────────
  @{
    Name = "command-output-cap-counts-bytes"
    What = "cap a status item's output in bytes, slicing a character in half"
    File = "src-tauri/src/stats.rs"
    Find = '    stdout' + "`n" + '        .lines()' + "`n" + '        .next()' + "`n" + '        .unwrap_or("")' + "`n" + '        .trim()' + "`n" + '        .chars()' + "`n" + '        .take(120)' + "`n" + '        .collect()'
    With = '    let line = stdout.lines().next().unwrap_or("").trim();' + "`n" + '    String::from_utf8_lossy(&line.as_bytes()[..line.len().min(120)]).into_owned()'
    Check = "rust"
  },
  @{
    Name = "command-output-cap-loosened"
    What = "let a status item put 1000 characters in a one-line bar"
    File = "src-tauri/src/stats.rs"
    Find = '        .take(120)'
    With = '        .take(1000)'
    Check = "rust"
  },
  @{
    Name = "multi-sz-keeps-its-empty-tail"
    What = "read a nul-terminated MULTI_SZ as having a trailing empty entry"
    File = "src-tauri/src/stats.rs"
    Find = '            .filter(|s| !s.is_empty())'
    With = '            .filter(|_s| true)'
    Check = "rust"
  },
  @{
    Name = "filetime-halves-swapped"
    What = "recombine FILETIME backwards, so CPU% is nonsense that looks fine"
    File = "src-tauri/src/stats.rs"
    Find = '        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64'
    With = '        ((f.dwLowDateTime as u64) << 32) | f.dwHighDateTime as u64'
    Check = "rust"
  },
  @{
    Name = "gpu-engines-grouped-per-process"
    What = "group GPU engines on the whole instance name, one row per process"
    File = "src-tauri/src/stats.rs"
    Find = '            .map(|(_, k)| k.to_string())'
    With = '            .map(|(k, _)| k.to_string())'
    Check = "rust"
  },
  @{
    Name = "adapter-filter-stops-lowercasing"
    What = "let loopback and tunnel adapters into the network total by case"
    File = "src-tauri/src/stats.rs"
    Find = '        let n = name.to_ascii_lowercase();'
    With = '        let n = name.to_string();'
    Check = "rust"
  },
  # ── the terminal's own bytes ───────────────────────────────────────
  @{
    Name = "utf8-decodes-the-incomplete-tail"
    What = "decode a character split across two PTY reads - the mojibake bug"
    File = "src-tauri/core/src/mux.rs"
    Find = '            let valid = e.valid_up_to();'
    With = '            let valid = carry.len();'
    Check = "rust"
  },
  @{
    Name = "utf8-junk-stalls-the-stream"
    What = "hold every byte after a stray one hostage for ever"
    File = "src-tauri/core/src/mux.rs"
    Find = '            } else if carry.len() >= 8 {'
    With = '            } else if false {'
    Check = "rust"
  },
  @{
    Name = "utf8-drops-the-held-back-half"
    What = "throw away the first half of a split character instead of keeping it"
    File = "src-tauri/core/src/mux.rs"
    Find = '                carry.drain(..valid);'
    With = '                carry.clear();'
    Check = "rust"
  },
  # ── paths ──────────────────────────────────────────────────────────
  @{
    Name = "transcript-stem-escapes-its-directory"
    What = "accept dots and separators in a stem, so it can name any file"
    File = "src-tauri/src/lib.rs"
    Find = "c.is_ascii_digit() || c == '-'"
    With = "c.is_numeric() || c == '-' || c == '.' || c == '/'"
    Check = "rust"
  },
  @{
    Name = "channel-shell-log-points-at-the-release-folder"
    What = "inject the release folder's command log into a channel build's shell"
    File = "src-tauri/core/src/mux.rs"
    Find = '    let mut ps_init = with_state_dir_in(base, dir);'
    With = '    let mut ps_init = base.to_string();'
    Check = "rust"
  },
  @{
    Name = "channel-predictor-points-at-the-release-folder"
    What = "dot-source the release build's predictor from a channel build"
    File = "src-tauri/core/src/mux.rs"
    Find = '            ps_init.push_str(&with_state_dir_in2(dir, '
    With = '            ps_init.push_str(&String::from('
    Check = "rust"
  },
  # ── what a subscription plan costs ─────────────────────────────────
  @{
    Name = "zero-cost-reported-as-a-cost"
    What = "show $0.00 when a plan records no per-token cost at all"
    File = "src-tauri/src/claude_usage.rs"
    Find = '    if cost <= 0.0 {'
    With = '    if false {'
    Check = "rust"
  },
  # ── standing down after an update ──────────────────────────────────
  @{
    Name = "retiring-daemon-leaves-at-once"
    What = "exit the moment retirement is asked for, taking the live shells"
    File = "src-tauri/core/src/mux.rs"
    Find = '    let done = if state.retiring {' + "`n" + '        state.live.is_empty()'
    With = '    let done = if state.retiring {' + "`n" + '        true'
    Check = "lifecycle"
  },
  @{
    Name = "shutdown-acknowledges-but-stays"
    What = "answer a shutdown request and then keep running"
    File = "src-tauri/core/src/mux.rs"
    Find = '                    std::thread::sleep(Duration::from_millis(200));' + "`n" + '                    std::process::exit(0);'
    With = '                    std::thread::sleep(Duration::from_millis(200));'
    Check = "lifecycle"
  },
  @{
    Name = "daemon-staleness-ignores-version"
    What = "call a daemon six releases old current because the protocol matches"
    File = "src/daemon.ts"
    Find = '    (!!info.app && !!info.version && olderThan(info.version, info.app));'
    With = '    false;'
    Check = "node"
  },
  @{
    Name = "daemon-versions-compared-as-text"
    What = "compare versions as text, so 0.12.9 looks newer than 0.12.10"
    File = "src/daemon.ts"
    Find = '  const pa = a.split(".").map((n) => Number(n) || 0);'
    With = '  if (true) return a < b;' + "`n" + '  const pa = a.split(".").map((n) => Number(n) || 0);'
    Check = "node"
  },
  @{
    Name = "minify-with-esbuild"
    What = "minify with the bundler that breaks xterm's enums"
    File = "vite.config.ts"
    Find = 'minify: "terser",'
    With = 'minify: "esbuild",'
    Check = "bundle"
  }
)

if ($Only) { $mutations = @($mutations | Where-Object { $_.Name -eq $Only }) }
if (-not $mutations.Count) { Write-Host "no mutation by that name" -ForegroundColor Red; exit 2 }

# Leftovers from an earlier mutation hold the binary open, and Windows will
# not let cargo replace a running exe: the build dies with "Access is denied.
# (os error 5)", or - when the lock clears mid-build - leaves a silently stale
# binary that reports a mutation as uncaught when it was never built.
#
# This has to run BEFORE the build, which is the only place it can help. It
# used to run after one, where the comment claiming it prevented a stale build
# was true of the NEXT build and no use at all to the one that had just died on
# the lock - so in the single situation it was written for, the throw jumped
# over it and it never ran. That is what took the 2026-11-15 run down after
# five of thirty mutations.
#
# Only ever this runner's own target directory, never the repo's and never
# WindowsApps. The daily driver on a dev machine runs from the repo's target,
# and an earlier version of this sweep would have killed it mid-session; it
# never fired only because a corrupted string in the path matched nothing.
# The filter is that safety property, not an optimisation - keep it.
function Stop-LeftoverApps {
  $mine = @(Get-CimInstance Win32_Process | Where-Object {
    $_.Name -like "gterminal*" -and
    $_.ExecutablePath -like "$target*" -and
    $_.ExecutablePath -notlike "*WindowsApps*"
  })
  foreach ($p in $mine) {
    Write-Host "   stopping a leftover gterminal (pid $($p.ProcessId)) that still holds the binary" -ForegroundColor DarkYellow
    Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
  }

  # Stop-Process returns before the handles are released, and waiting for the
  # pids to vanish is not enough either - a dying process keeps its image
  # mapped for a moment longer. So ask the filesystem the question cargo is
  # about to ask: can this file be replaced?
  $exe = Join-Path $target "debug\gterminal.exe"
  if (-not (Test-Path $exe)) { return }
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline) {
    try {
      $h = [IO.File]::Open($exe, 'Open', 'ReadWrite', 'None')
      $h.Close()
      return
    } catch { Start-Sleep -Milliseconds 250 }
  }
  Write-Host "   $exe is still locked after 30s - the build is about to fail on it" -ForegroundColor Yellow
}

# The suites do not all run the same binary. The visual scenes take one
# on the command line; lifecycle and typing run the repo's own debug
# build from its default location. Building only one of those is how a
# mutation gets tested against an unmutated app - which this runner did
# on its first outing, and reported the guard as useless.
function Build-For {
  param([string]$check)
  Push-Location $repo
  try {
    # Everything builds into this runner's own target directory, and the
    # suites are pointed at it with -Exe.
    #
    # It used to build over src-tauri	arget\debug\gterminal.exe and stop
    # whatever was holding that file first. That is somebody's terminal:
    # the daily driver on this machine runs from exactly that path, and a
    # mutation run would have killed it mid-session. It never fired only
    # because the path had a corrupted string in it and matched nothing -
    # fixing that typo is what made it dangerous, which is a poor way for
    # a safety property to be held.
    #
    # Nothing here writes to the repo's target now, so nothing here has to
    # kill anything to get at it.
    Stop-LeftoverApps
    $env:CARGO_TARGET_DIR = $target
    try {
      & npm run build 2>&1 | Out-Null
      if ($check -like "visual:*") {
        & npx tauri build --debug --no-bundle 2>&1 | Out-Null
      } else {
        $buildLog = & cargo build --manifest-path src-tauri/Cargo.toml 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0) {
          # Printed rather than swallowed: the first failure here was a
          # daemon holding the exe open, and "cargo build failed" on its
          # own sent the search in the wrong direction.
          Write-Host $buildLog -ForegroundColor DarkGray
          throw "cargo build failed"
        }
      }
    } finally { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }

    $exe = Join-Path $target "debug\gterminal.exe"
    if (-not (Test-Path $exe)) { throw "build produced no binary at $exe" }
    return $exe
  } finally { Pop-Location }
}

# Runs a check and reports whether it FAILED, which is what is wanted.
function Invoke-Check {
  param([string]$check, [string]$exe)
  Push-Location $repo
  try {
    switch -Regex ($check) {
      '^visual:(.+)$' {
        $scene = $Matches[1]
        $args = @("run", "test:visual", "--", "-Yes", "-Only", $scene, "-Exe", $exe)
        if ($Force) { $args += "-Force" }
        & npm @args 2>&1 | Out-String -OutVariable out | Out-Null
        return @{ Failed = ($LASTEXITCODE -ne 0); Output = $out }
      }
      '^lifecycle$' {
        & pwsh -NoProfile -File tests/lifecycle.ps1 -Exe $exe 2>&1 | Out-String -OutVariable out | Out-Null
        return @{ Failed = ($LASTEXITCODE -ne 0); Output = $out }
      }
      '^node$' {
        & node tests/daemon.mjs 2>&1 | Out-String -OutVariable out | Out-Null
        return @{ Failed = ($LASTEXITCODE -ne 0); Output = $out }
      }
      '^rust$' {
        & cargo test --manifest-path src-tauri/Cargo.toml --workspace --lib 2>&1 | Out-String -OutVariable out | Out-Null
        return @{ Failed = ($LASTEXITCODE -ne 0); Output = $out }
      }
      '^bundle$' {
        & node tests/bundle.mjs 2>&1 | Out-String -OutVariable out | Out-Null
        return @{ Failed = ($LASTEXITCODE -ne 0); Output = $out }
      }
      default { throw "unknown check: $check" }
    }
  } finally { Pop-Location }
}

$uncaught = @()
# Kept apart from $uncaught: "nobody caught this" is a verdict about a test,
# "this would not build" is a verdict about the run. Reporting the second as
# the first is how a broken runner reads as a rotted guard.
$unbuilt = @()
foreach ($m in $mutations) {
  $path = Join-Path $repo $m.File
  $original = Get-Content $path -Raw
  # Match and replace against an LF-normalised copy. The Find/With anchors
  # here join their lines with `n (LF), but a Windows checkout gives the
  # source CRLF — so every *multi-line* anchor matched zero times and was
  # reported as drifted when the code was in fact unchanged. (This is why
  # this suite had been red for months.) Normalise for the search and the
  # edit; the mutated build compiles the same under either newline, and the
  # untouched $original is what gets restored at the end, byte for byte.
  $norm = $original -replace "`r`n", "`n"
  $hits = ([regex]::Matches($norm, [regex]::Escape($m.Find))).Count
  if ($hits -ne 1) {
    Write-Host "SKIP $($m.Name): its anchor appears $hits times in $($m.File), so the mutation would land somewhere unintended" -ForegroundColor Yellow
    $uncaught += "$($m.Name) (anchor no longer unique)"
    continue
  }
  Write-Host "── $($m.Name): $($m.What)" -ForegroundColor Cyan
  try {
    Set-Content -Path $path -Value ($norm.Replace($m.Find, $m.With)) -NoNewline
    $exe = $null
    # Neither of these needs the app built: the bundle check reads dist,
    # and cargo test compiles what it runs. Sending them through Build-For
    # would also make a mutation that does not compile abort the whole run
    # instead of being reported as the one entry it is.
    $buildError = $null
    if ($m.Check -eq "bundle") { Push-Location $repo; & npm run build 2>&1 | Out-Null; Pop-Location }
    elseif ($m.Check -eq "rust" -or $m.Check -eq "node") { }
    else {
      # A mutation that cannot be built is one entry, the same way a
      # mutation that does not compile is for the checks routed around
      # Build-For above. It used to end the run: a single locked binary
      # left 25 of the 30 mutations never attempted, and reported it as
      # one red X indistinguishable from a guard having rotted.
      try { $exe = Build-For $m.Check }
      catch { $buildError = $_.Exception.Message }
    }
    if ($buildError) {
      Write-Host "   could not build: $buildError" -ForegroundColor Yellow
      $unbuilt += "$($m.Name): could not build - $buildError"
    } else {
      $r = Invoke-Check $m.Check $exe
      if ($r.Failed) {
        Write-Host "   caught by $($m.Check)" -ForegroundColor Green
      } else {
        Write-Host "   NOT CAUGHT - $($m.Check) passed with this broken on purpose" -ForegroundColor Red
        $uncaught += "$($m.Name): $($m.Check) did not notice"
      }
    }
  } finally {
    # Always, whatever happened. A mutation left behind is a bug shipped.
    Set-Content -Path $path -Value $original -NoNewline
  }
}

# Put the tree back exactly as it was found, including anything built
# from a mutated source - a stale binary outlives the mutation that made
# it and would quietly poison the next run of anything.
Push-Location $repo
try {
  & npm run build 2>&1 | Out-Null
  & cargo build --manifest-path src-tauri/Cargo.toml 2>&1 | Out-Null
} finally { Pop-Location }

if ($unbuilt.Count) {
  Write-Host ""
  Write-Host "mutations that never got as far as being tested:" -ForegroundColor Yellow
  $unbuilt | ForEach-Object { Write-Host "  $_" -ForegroundColor Yellow }
}
if ($uncaught.Count) {
  Write-Host ""
  Write-Host "mutations nobody caught:" -ForegroundColor Red
  $uncaught | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
  exit 1
}
if ($unbuilt.Count) {
  Write-Host ""
  Write-Host "every mutation that was tested was caught, but $($unbuilt.Count) could not be built" -ForegroundColor Yellow
  exit 1
}
Write-Host ""
Write-Host "every mutation was caught" -ForegroundColor Green
