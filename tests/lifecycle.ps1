# Lifecycle regression tests: every daemon-side behavior GTerminal relies on.
# Fully isolated (scratch LOCALAPPDATA, PID-scoped kills); exits nonzero on
# any failure.
param(
  # Which binary to drive. Defaults to this repo's debug build; the
  # coverage run points it at an instrumented copy in a scratch target
  # directory, because the default path is often a binary somebody is
  # running - on Windows that file is locked, and rebuilding over it
  # would take their terminal with it.
  [string]$Exe
)
$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent
$exe = if ($Exe) { $Exe } else { Join-Path $repo "src-tauri\target\debug\gterminal.exe" }
if (-not (Test-Path $exe)) { Write-Error "build first: cargo build in src-tauri" }

$env:LOCALAPPDATA = Join-Path $env:TEMP "gterminal-lifecycle-test"
New-Item -ItemType Directory -Force $env:LOCALAPPDATA | Out-Null
Remove-Item "$env:LOCALAPPDATA\GTerminal" -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\GTerminal" | Out-Null
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5}'

$failures = @()
$script:daemons = @()

function Pass { param($name) "PASS $name" }
function Fail { param($name, $detail) $script:failures += "${name}: $detail" }

function Start-Daemon {
  Remove-Item "$env:LOCALAPPDATA\GTerminal\daemon.port" -ErrorAction SilentlyContinue
  $p = Start-Process -FilePath $exe -ArgumentList "--daemon" -WindowStyle Hidden -PassThru
  $script:daemons += $p.Id
  foreach ($i in 1..50) {
    Start-Sleep -Milliseconds 100
    if (Test-Path "$env:LOCALAPPDATA\GTerminal\daemon.port") { break }
  }
  Start-Sleep -Milliseconds 300
  [int](Get-Content "$env:LOCALAPPDATA\GTerminal\daemon.port").Trim()
}

function Stop-DaemonTree {
  param($daemonPid)
  Get-CimInstance Win32_Process |
    Where-Object { $_.ParentProcessId -eq $daemonPid } |
    ForEach-Object { taskkill /PID $_.ProcessId /T /F 2>&1 | Out-Null }
  taskkill /PID $daemonPid /F 2>&1 | Out-Null
}

# The daemon's token, and a way to put it on a line.
#
# Every connection has to present it once, on its first request. The
# daemon writes it next to the port file before the port file exists, so
# a test that has a port always has a token to go with it.
function Daemon-Token {
  $f = "$env:LOCALAPPDATA\GTerminal\daemon.token"
  if (Test-Path $f) { (Get-Content $f -Raw).Trim() } else { "" }
}

# A request with the token folded in. Written as text rather than
# through ConvertTo-Json so that the JSON these tests send stays
# readable at the call site - half of them are checking what the daemon
# does with an exact string.
function With-Token {
  param([string] $json)
  $t = Daemon-Token
  if (-not $t) { return $json }
  $trimmed = $json.TrimEnd()
  if ($trimmed -eq "{}") { return "{`"token`":`"$t`"}" }
  # Insert as the first field, which keeps a malformed-on-purpose
  # payload malformed in the way the test intended.
  if ($trimmed.StartsWith("{")) { return "{`"token`":`"$t`"," + $trimmed.Substring(1) }
  $json
}

function New-Conn {
  param($port)
  $c = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $port)
  $c.NoDelay = $true
  $s = $c.GetStream()
  $w = [System.IO.StreamWriter]::new($s); $w.NewLine = "`n"; $w.AutoFlush = $true
  # Greet with the token. The daemon answers nothing to a line that is
  # only a token, so everything written after this behaves exactly as it
  # did before there was one - which matters here, where half the tests
  # read replies positionally.
  $t = Daemon-Token
  if ($t) { $w.WriteLine("{`"token`":`"$t`"}") }
  [pscustomobject]@{ Client = $c; Stream = $s; Writer = $w; Acc = ""; Buf = New-Object byte[] 65536 }
}

function Read-Line2 {
  param($conn, $timeoutMs = 3000)
  $deadline = [DateTime]::UtcNow.AddMilliseconds($timeoutMs)
  while (-not $conn.Acc.Contains("`n")) {
    if ($conn.Stream.DataAvailable) {
      $n = $conn.Stream.Read($conn.Buf, 0, $conn.Buf.Length)
      if ($n -eq 0) { return $null }
      $conn.Acc += [System.Text.Encoding]::UTF8.GetString($conn.Buf, 0, $n)
    } elseif ([DateTime]::UtcNow -gt $deadline) {
      return $null
    } else {
      Start-Sleep -Milliseconds 5
    }
  }
  $i = $conn.Acc.IndexOf("`n")
  $line = $conn.Acc.Substring(0, $i)
  $conn.Acc = $conn.Acc.Substring($i + 1)
  $line
}

function Drain2 {
  param($conn, $ms = 400)
  $out = ""
  while ($true) {
    $l = Read-Line2 $conn $ms
    if ($null -eq $l) { break }
    $out += $l + "`n"
  }
  $out
}

# Wait for the shell to finish a command, rather than for a number of
# seconds.
#
# The shell marks each new prompt with OSC 133;A, so "it has finished" is
# something to wait for rather than a duration to guess. Drain the
# connection first, or the prompt being waited for is the one that was
# already on screen.
function Run-Await {
  param($conn, [string]$data, [int]$timeoutSec = 45)
  $conn.Writer.WriteLine($data)
  $out = ""
  $deadline = (Get-Date).AddSeconds($timeoutSec)
  while ((Get-Date) -lt $deadline) {
    $out += Drain2 $conn 400
    if ($out -like "*]133;A*") { break }
  }
  $out
}

# Wait until the shell has drawn its first prompt.
#
# Every site that needed this slept five seconds and then DISCARDED what
# had arrived - throwing away the one piece of evidence that the shell was
# up at all. When five seconds was not enough, the checks that depend on
# the integration failed together, which is what gave it away: one at a
# time looked like flaky tests, all at once looked like the single cause
# it was.
function Wait-Ready {
  param($conn, [int]$timeoutSec = 60)
  $out = ""
  $deadline = (Get-Date).AddSeconds($timeoutSec)
  while ((Get-Date) -lt $deadline) {
    $out += Drain2 $conn 400
    if ($out -like "*]133;A*") { return $out }
  }
  Write-Host "  note: no prompt mark after ${timeoutSec}s - the shell never drew a prompt" -ForegroundColor DarkYellow
  $out
}

# The same wait, for callers that have NOT already answered blindly.
#
# A shell under ConPTY draws nothing until something answers its
# cursor-position question, and it usually asks in the gap around the
# attach. Firing the answer blindly straight after attaching - which is
# what most sites here do - loses that race whenever the answer goes
# first: it is consumed as stray input, the question arrives after it, and
# nothing ever replies. The shell then sits there forever and the test
# reports whatever it was really about, a session that "did not spawn" or
# a shell that "stopped responding after extreme resizes".
#
# Answering on demand is only possible at all since "Deliver the question
# the shell is waiting on"; before it the daemon stripped the question out
# of the replay and a client attaching late never saw it.
#
# Deliberately NOT folded into Wait-Ready. The sites that already answer
# blindly would then answer twice, and the second one is typed at the
# prompt as literal text - which broke prediction-off and osc133-native
# the moment it was tried.
function Wait-Ready-Answering {
  param($conn, [int]$timeoutSec = 60)
  $out = ""
  $answered = 0
  $deadline = (Get-Date).AddSeconds($timeoutSec)
  while ((Get-Date) -lt $deadline) {
    $out += Drain2 $conn 400
    $asked = [regex]::Matches($out, [regex]::Escape('\u001b[6n')).Count
    while ($answered -lt $asked) {
      $conn.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
      $answered++
    }
    if ($out -like "*]133;A*") { return $out }
  }
  Write-Host "  note: no prompt mark after ${timeoutSec}s - the shell never drew a prompt (answered $answered cursor query/queries)" -ForegroundColor DarkYellow
  $out
}

# Ask again until the answer arrives, or fail for real at a deadline.
#
# These checks are about whether the shell integration registers things: a
# prompt hook, a predictor plugin, a PredictionSource. All of it happens
# while the shell starts, and how long that takes is the machine's
# business. Asking once at a chosen moment tests how fast the machine is;
# asking until a deadline tests whether it happens at all, which is what
# is actually being claimed.
#
# Waiting for the first prompt was not enough on its own - that mark is
# emitted before the predictor subsystem has finished registering, so a
# run could see the prompt and still find no predictor.
function Retry-Until {
  param($conn, [string]$data, [scriptblock]$ok, [int]$timeoutSec = 40)
  $deadline = (Get-Date).AddSeconds($timeoutSec)
  $out = ""
  while ((Get-Date) -lt $deadline) {
    $null = Drain2 $conn
    $out = Run-Await $conn $data 12
    if (& $ok $out) { return $out }
    Start-Sleep -Milliseconds 500
  }
  $out
}


function Request2 {
  param($port, $json, $retries = 2)
  for ($r = 0; $r -le $retries; $r++) {
    try {
      $c = New-Conn $port
      $c.Writer.WriteLine($json)
      $resp = Read-Line2 $c 5000
      $c.Client.Close()
      if ($null -ne $resp) { return $resp | ConvertFrom-Json }
    } catch {}
    Start-Sleep -Milliseconds 500
  }
  throw "no response to $json on port $port"
}

function Get-Sessions {
  param($port)
  # The daemon exits when its last session dies — treat that as empty.
  try { (Request2 $port '{"cmd":"list"}').sessions } catch { @() }
}

# ════ boot ════
$port = Start-Daemon
$daemon1 = $script:daemons[-1]

# ── create + attach + cwd tracking ──
$id = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
if ($id -ne 1) { Fail "create" "expected id 1, got $id" } else { Pass "create session" }

$a = New-Conn $port
$a.Writer.WriteLine("{""cmd"":""attach"",""id"":$id}")
$ok = Read-Line2 $a
if (($ok | ConvertFrom-Json).ok -ne $true) { Fail "attach" "no ok: $ok" } else { Pass "attach" }
$a.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 4
$a.Writer.WriteLine('{"cmd":"write","data":"cd C:\\Windows\r"}')
Start-Sleep -Milliseconds 1500
$a.Writer.WriteLine('{"cmd":"write","data":"echo lifecycle-marker-999\r"}')
Start-Sleep -Seconds 6   # checkpoint flush + prompt cwd emission
$null = Drain2 $a

$s = Get-Sessions $port | Where-Object id -eq $id
if ($s.cwd -notlike "*Windows") { Fail "cwd-tracking" "cwd=$($s.cwd)" } else { Pass "cwd tracking via prompt hook" }
if (-not $s.attached) { Fail "list-attached" "attached=false while attached" } else { Pass "list shows attached" }

# ── detach keeps the session alive ──
$a.Writer.WriteLine('{"cmd":"detach"}')
Start-Sleep -Milliseconds 600
$a.Client.Close()
$s = Get-Sessions $port | Where-Object id -eq $id
if ($null -eq $s -or $s.attached -or -not $s.alive) { Fail "detach" "session gone or still attached" } else { Pass "detach keeps session alive" }

# ── reattach replays scrollback ──
$b = New-Conn $port
$b.Writer.WriteLine("{""cmd"":""attach"",""id"":$id}")
$null = Read-Line2 $b
$replay = Read-Line2 $b
if ($replay -notlike "*lifecycle-marker-999*") { Fail "replay" "marker missing from replay" } else { Pass "reattach replays scrollback" }

# What a full-screen program drew is not scrollback.
#
# Reported: restore a session that had vim in it and the output comes back
# looking wrong. It did. A terminal never puts alternate-screen output
# into scrollback - that is what the alternate screen is for - and we were
# recording all of it, so a replay was mostly absolute cursor moves and
# screen clears painted into a normal buffer at a different size.
#
# The fixture writes markers inside the alternate screen and either side
# of it, so the replay can be checked for both.
$altFixture = Join-Path (Split-Path $PSScriptRoot -Parent) "tests/fixtures/altscreen.ps1"
$b.Writer.WriteLine("{""cmd"":""write"",""data"":""echo before-the-fullscreen-program\r""}")
Start-Sleep -Seconds 3
$fsCmd = "& '" + $altFixture.Replace([char]92, [char]47) + "'"
$b.Writer.WriteLine("{""cmd"":""write"",""data"":""$fsCmd\r""}")
Start-Sleep -Seconds 20
$b.Writer.WriteLine("{""cmd"":""write"",""data"":""echo after-the-fullscreen-program\r""}")
Start-Sleep -Seconds 4
$null = Drain2 $b
$b.Writer.WriteLine('{"cmd":"detach"}')
Start-Sleep -Milliseconds 600
$b.Client.Close()

$c2 = New-Conn $port
$c2.Writer.WriteLine("{""cmd"":""attach"",""id"":$id}")
$null = Read-Line2 $c2
$fsReplayLine = Read-Line2 $c2
$fsReplay = try { ($fsReplayLine | ConvertFrom-Json).data } catch { "" }
$c2.Client.Close()

Write-Host ("  replay after a full-screen program: {0} chars" -f $fsReplay.Length) -ForegroundColor DarkGray
if ($fsReplay -match "before-the-fullscreen-program" -and $fsReplay -match "after-the-fullscreen-program") {
  Pass "a replay keeps what the shell printed either side of a full-screen program"
} else {
  Fail "fullscreen-replay" "the shell's own output is missing from the replay - nothing below was tested"
}
if ($fsReplay -match "ALTSCREEN-FIXTURE-READY") {
  Pass "and keeps what it printed before taking the screen"
} else {
  Fail "fullscreen-replay" "output from before the alternate screen was dropped too - the filter is eating too much"
}
foreach ($v in @("47", "1047", "1049")) {
  $c = ([regex]::Matches($fsReplay, "ALT-$v-ROW-")).Count
  Write-Host ("  drawn on the {0} alternate screen, still in the replay: {1}" -f $v, $c) -ForegroundColor DarkGray
}
$drawn = ([regex]::Matches($fsReplay, "ALT-1049-ROW-")).Count
if ($drawn -eq 0) { Pass "and none of what it drew on the alternate screen" }
else { Fail "fullscreen-replay" "the replay carries $drawn line(s) the program drew on its own screen - restoring paints them into the shell's buffer" }

# A replay must carry no questions.
#
# Reported as random characters in every new window - "?1;2c?1;2c", which
# is a terminal answering "what are you" twice. A terminal answers by
# writing back up the pipe, as though the answer had been typed. That is
# right when a running program asks and wrong when the question is a
# recording of one asked minutes ago, because the answer then arrives at a
# shell sitting at its prompt.
#
# Checked on the wire rather than on screen: the console host puts its own
# cursor-position question into every session's output, so there is always
# one to find, while whether the shell echoes the answer or quietly eats it
# varies by machine - which is why the screen is a poor place to look.
$esc = [char]27
$replayData = try { ($replay | ConvertFrom-Json).data } catch { "" }
if ($replayData.Length -eq 0) {
  Fail "replay-queries" "the replay payload could not be read - the checks below would pass on nothing"
} else {
  foreach ($q in @(@("cursor-position questions", "$esc[6n"), @("device-attributes questions", "$esc[c"))) {
    $n = [regex]::Matches($replayData, [regex]::Escape($q[1])).Count
    if ($n -eq 0) { Pass "and carries no $($q[0]) for the terminal to answer" }
    else { Fail "replay-queries" "the replay still carries $($q[0]) x$n - answering it types into a live shell" }
  }


# A replay must leave the terminal able to select text.
#
# Reported as "I cannot select text and copy in the new terminal". A
# program that turns mouse reporting on leaves that in the scrollback,
# and a window attaching afterwards replays it - switching mouse
# reporting on in a terminal nobody asked to. Dragging then sends mouse
# events to the shell rather than selecting, so there is nothing to copy.
#
# The window is new and the mode it inherited is not, which is what makes
# it baffling from the outside. Every replay now ends with the modes put
# back, and this is that check: the reset has to be there, and it has to
# be last, because anything after it could turn them on again.
$esc = [char]27
$mouseOff = "$esc[?1000l"
$sgrOff = "$esc[?1006l"
if ($replayData -match [regex]::Escape($mouseOff) -and $replayData -match [regex]::Escape($sgrOff)) {
  Pass "a replay puts mouse reporting back before handing over"
} else {
  Fail "replay-modes" "a replay does not reset mouse reporting - a window attaching after a program that turned it on cannot select text"
}
$lastOff = $replayData.LastIndexOf($mouseOff)
if ($lastOff -lt 0) {
  # Already reported by the check above. Saying it twice is better than
  # throwing here, which is what this did first - and a suite that dies
  # mid-file takes every check after it down with no explanation.
  Fail "replay-modes" "no reset to look after - nothing else can be said about ordering"
} else {
  $tail = $replayData.Substring($lastOff)
  if ($tail -notmatch [regex]::Escape("$esc[?1000h") -and $tail -notmatch [regex]::Escape("$esc[?1002h")) {
    Pass "and nothing after it turns them back on"
  } else {
    Fail "replay-modes" "something in the replay turns mouse reporting on after the reset"
  }
}
}

# ── soft kill: grace window, process survives ──
$null = Request2 $port "{""cmd"":""kill"",""id"":$id}"
Start-Sleep -Milliseconds 400
$b.Client.Close()
$s = Get-Sessions $port | Where-Object id -eq $id
if ($null -eq $s -or -not $s.alive -or $null -eq $s.expires_ms) { Fail "soft-kill" "expected alive doomed session, got: $($s | ConvertTo-Json -Compress)" } else { Pass "kill is soft: alive with expiry" }

# ── restore cancels the doom ──
$c = New-Conn $port
$c.Writer.WriteLine("{""cmd"":""attach"",""id"":$id}")
$null = Read-Line2 $c
$null = Read-Line2 $c
Start-Sleep -Milliseconds 400
$s = Get-Sessions $port | Where-Object id -eq $id
if ($null -ne $s.expires_ms) { Fail "undo-kill" "expiry not cleared on attach" } else { Pass "restore cancels pending kill" }

# ── kill twice is hard: gone immediately, checkpoint deleted ──
$null = Request2 $port "{""cmd"":""kill"",""id"":$id}"
# Final kill empties the daemon, which then exits; tolerate a lost reply.
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id}" 0 } catch {}
Start-Sleep -Milliseconds 600
$c.Client.Close()
$s = Get-Sessions $port | Where-Object id -eq $id
$files = Test-Path "$env:LOCALAPPDATA\GTerminal\sessions\$id.ring"
if ($null -ne $s -or $files) { Fail "hard-kill" "session or checkpoint survived double kill" } else { Pass "double kill is immediate and clean" }

# ── typed exit goes to restorable trash ──
$port = Start-Daemon   # previous daemon idle-exited with its last session
$id2 = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$d = New-Conn $port
$d.Writer.WriteLine("{""cmd"":""attach"",""id"":$id2}")
$null = Read-Line2 $d
$d.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 4
$null = Drain2 $d
$d.Writer.WriteLine('{"cmd":"write","data":"exit\r"}')
Start-Sleep -Seconds 3
$d.Client.Close()
$s = Get-Sessions $port | Where-Object id -eq $id2
if ($null -eq $s -or $s.alive -or $null -eq $s.expires_ms) { Fail "exit-trash" "expected dead session with expiry, got: $($s | ConvertTo-Json -Compress)" } else { Pass "typed exit lands in restorable trash" }

# ── trash resurrection shows the divider ──
$e = New-Conn $port
$e.Writer.WriteLine("{""cmd"":""attach"",""id"":$id2}")
$null = Read-Line2 $e
$replay = Read-Line2 $e
if ($replay -notlike "*restored*") { Fail "resurrect" "divider missing in replay" } else { Pass "trash resurrects with divider" }
$e.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id2}"
# Final kill empties the daemon, which then exits; tolerate a lost reply.
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id2}" 0 } catch {}

# ── reboot survival ──
$port = Start-Daemon   # old daemon may have idle-exited after the kills
$daemon2 = $script:daemons[-1]
$id3 = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$f = New-Conn $port
$f.Writer.WriteLine("{""cmd"":""attach"",""id"":$id3}")
$null = Read-Line2 $f
$f.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 4
$f.Writer.WriteLine('{"cmd":"write","data":"cd C:\\Windows\r"}')
Start-Sleep -Milliseconds 1500
$f.Writer.WriteLine('{"cmd":"write","data":"echo reboot-marker-777\r"}')
Start-Sleep -Seconds 6
$f.Client.Close()

# A session nobody ever typed into, going through the same "reboot" as the
# one above. It holds its own prompt and a screenful of erase sequences —
# nothing anyone would reopen to read, and reopening it only makes a new
# shell in a folder, which a new tab already does. The distinction is
# *typing*, not bytes written: the terminal answers the ESC[6n that every
# session opens with, so "something was written" is true even here.
$husk = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$hc = New-Conn $port
$hc.Writer.WriteLine("{""cmd"":""attach"",""id"":$husk}")
$null = Read-Line2 $hc
$hc.Writer.WriteLine('{"cmd":"write","data":"[1;1R"}')   # the terminal, not a person
Start-Sleep -Seconds 6                                          # prompt renders, checkpoint flushes
$hc.Client.Close()
$huskRing = "$env:LOCALAPPDATA\GTerminal\sessions\$husk.ring"
if (Test-Path $huskRing) { Pass "an untouched session checkpoints like any other" }
else { Fail "husk" "nothing was checkpointed, so the restart proves nothing" }

Stop-DaemonTree $daemon2
Start-Sleep -Seconds 1
if (-not (Test-Path "$env:LOCALAPPDATA\GTerminal\sessions\$id3.ring")) {
  Fail "reboot-checkpoint" "no checkpoint after daemon death"
} else { Pass "checkpoint survives daemon death" }

$port = Start-Daemon
$s = Get-Sessions $port | Where-Object id -eq $id3
if ($null -eq $s -or $s.alive) { Fail "reboot-cold" "cold session not offered after restart" } else { Pass "cold session offered after 'reboot'" }
# The one nobody typed into does not come back, and does not leave its
# checkpoint behind either — a file with no session is a phantom that
# reappears every restart.
if (Get-Sessions $port | Where-Object id -eq $husk) {
  Fail "husk" "a shell nobody typed into came back after the restart"
} else { Pass "a shell nobody typed into is dropped instead" }
if (Test-Path $huskRing) { Fail "husk" "its checkpoint was left on disk" }
else { Pass "and its checkpoint is deleted with it" }
$g = New-Conn $port
$g.Writer.WriteLine("{""cmd"":""attach"",""id"":$id3}")
$null = Read-Line2 $g
$replay = Read-Line2 $g
$okMarker = $replay -like "*reboot-marker-777*"
$okDivider = $replay -like "*restored*"
if (-not ($okMarker -and $okDivider)) { Fail "reboot-resurrect" "marker=$okMarker divider=$okDivider" } else { Pass "reboot resurrection replays scrollback" }
$g.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 4
$live = Drain2 $g 2000
if ($live -notlike "*C:\\Windows*") { Fail "reboot-cwd" "new shell not in saved cwd" } else { Pass "reboot resurrection restores cwd" }
$g.Client.Close()

# ── cmd shell profile: spawns and tracks cwd via its prompt hook ──
$id4 = (Request2 $port '{"cmd":"create","cols":100,"rows":30,"shell":"cmd"}').id
$h = New-Conn $port
$h.Writer.WriteLine("{""cmd"":""attach"",""id"":$id4}")
$null = Read-Line2 $h
$h.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 3
$h.Writer.WriteLine('{"cmd":"write","data":"cd C:\\Windows\r"}')
Start-Sleep -Seconds 6   # checkpoint flush + prompt cwd emission
$s = Get-Sessions $port | Where-Object id -eq $id4
if ($null -eq $s -or -not $s.alive) { Fail "cmd-shell" "cmd session did not survive" }
elseif ($s.cwd -notlike "*Windows*") { Fail "cmd-cwd" "cmd cwd tracking failed: cwd=$($s.cwd)" }
else { Pass "cmd shell profile with cwd tracking" }
$h.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id4}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id4}" 0 } catch {}

# ── default_cwd config: new sessions start in the configured directory ──
$defDir = Join-Path $env:TEMP "gterminal-defcwd-test"
New-Item -ItemType Directory -Force $defDir | Out-Null
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" ('{"grace_minutes": 5, "default_cwd": ' + ($defDir | ConvertTo-Json) + '}')
$id5 = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$i = New-Conn $port
$i.Writer.WriteLine("{""cmd"":""attach"",""id"":$id5}")
$null = Read-Line2 $i
$i.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 6   # prompt renders -> OSC 9;9 cwd emission
$s = Get-Sessions $port | Where-Object id -eq $id5
if ($s.cwd -notlike "*gterminal-defcwd-test*") { Fail "default-cwd" "cwd=$($s.cwd)" } else { Pass "default_cwd config honored for new sessions" }
$i.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id5}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id5}" 0 } catch {}
# bad path falls back to home instead of failing to spawn
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "default_cwd": "Q:\\does\\not\\exist"}'
$id6 = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$j = New-Conn $port
$j.Writer.WriteLine("{""cmd"":""attach"",""id"":$id6}")
$null = Read-Line2 $j
# No blind answer here: Wait-Ready-Answering below replies when the shell
# actually asks, and answering twice types the second one at the prompt.
# Six seconds was a guess, and on a loaded runner a shell still starting
# looks exactly like one that failed to spawn - which is what this
# reported. Wait for the prompt it draws when it is actually up.
$null = Wait-Ready-Answering $j 45
$s = Get-Sessions $port | Where-Object id -eq $id6
if ($null -eq $s -or -not $s.alive) { Fail "default-cwd-fallback" "session did not spawn with bad default_cwd" }
elseif ($s.cwd -like "*does*not*exist*") { Fail "default-cwd-fallback" "cwd=$($s.cwd)" }
else { Pass "bad default_cwd falls back to home" }
$j.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id6}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id6}" 0 } catch {}

# ── explicit create cwd (templates) beats config default_cwd ──
# config still points at the bogus Q:\ path; the request's cwd must win.
$id7 = (Request2 $port '{"cmd":"create","cols":100,"rows":30,"cwd":"C:\\Windows"}').id
$k = New-Conn $port
$k.Writer.WriteLine("{""cmd"":""attach"",""id"":$id7}")
$null = Read-Line2 $k
$k.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 6
$s = Get-Sessions $port | Where-Object id -eq $id7
if ($s.cwd -notlike "*Windows") { Fail "template-cwd" "cwd=$($s.cwd)" } else { Pass "explicit create cwd overrides default_cwd" }
$k.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id7}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id7}" 0 } catch {}
Remove-Item $defDir -Recurse -Force -ErrorAction SilentlyContinue

# ── history transcripts: output recorded durably, meta finalized ──
$hist = "$env:LOCALAPPDATA\GTerminal\history"
$log = Get-ChildItem $hist -Filter *.log -ErrorAction SilentlyContinue |
  Where-Object { (Get-Content $_.FullName -Raw) -like "*lifecycle-marker-999*" } |
  Select-Object -First 1
if (-not $log) { Fail "history-transcript" "no transcript contains the session-1 marker" }
else {
  Pass "history transcript captured session output"
  $hmPath = Join-Path $hist ($log.BaseName + ".json")
  if (-not (Test-Path $hmPath)) { Fail "history-meta" "meta json missing for $($log.Name)" }
  else {
    $hm = Get-Content $hmPath -Raw | ConvertFrom-Json
    if ($hm.ended_ms) { Pass "history meta finalized with ended_ms" }
    else { Fail "history-meta" "ended_ms not stamped after session death" }
  }
}
# retention: plant an ancient transcript pair and wait out a purge tick.
# A keeper session holds the daemon (and its purge thread) alive meanwhile.
$keep = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$oldTs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() - 90L * 24 * 3600 * 1000
Set-Content "$hist\$oldTs-99.log" "ancient output"
Set-Content "$hist\$oldTs-99.json" "{""id"":99,""created_ms"":$oldTs,""ended_ms"":$oldTs,""cwd"":""C:\\"",""shell"":""auto""}"
Start-Sleep -Seconds 20
if ((Test-Path "$hist\$oldTs-99.log") -or (Test-Path "$hist\$oldTs-99.json")) {
  Fail "history-purge" "90-day-old transcript survived the retention purge"
} else { Pass "history retention purge removes expired transcripts" }
$null = Request2 $port "{""cmd"":""kill"",""id"":$keep}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$keep}" 0 } catch {}

# ── transcript-fed predictor: command logging + plugin registration ──
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "list"}'
$id10 = (Request2 $port '{"cmd":"create","cols":110,"rows":30}').id
$p2 = New-Conn $port
$p2.Writer.WriteLine("{""cmd"":""attach"",""id"":$id10}")
$null = Read-Line2 $p2
$p2.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
$null = Wait-Ready $p2
# The prompt AFTER the command is what logs it, and the hook that writes
# it is installed while the shell starts. Run it again until the line
# turns up rather than once at a moment of this test's choosing.
$clog = "$env:LOCALAPPDATA\GTerminal\commands.log"
$clogText = ""
$clogDeadline = (Get-Date).AddSeconds(40)
while ((Get-Date) -lt $clogDeadline) {
  $null = Run-Await $p2 '{"cmd":"write","data":"echo gterm-cmdlog-777\r"}' 12
  Start-Sleep -Milliseconds 300
  $clogText = if (Test-Path $clog) { Get-Content $clog -Raw } else { "" }
  if ($clogText -like "*`techo gterm-cmdlog-777*") { break }
}
if ($clogText -like "*`techo gterm-cmdlog-777*") {
  Pass "prompt hook logs commands with their directory"
} else { Fail "cmdlog" "commands.log missing cwd-tab-command entry" }
$pred = Retry-Until $p2 ('{"cmd":"write","data":"[System.Management.Automation.Subsystem.SubsystemManager]::GetSubsystemInfo([System.Management.Automation.Subsystem.SubsystemKind]::CommandPredictor).Implementations.Name -join *q*,*q*\r"}'.Replace("*q*", "'")) { param($o) $o -like "*gterm*" }
if ($pred -like "*gterm*") { Pass "gterm predictor plugin registered" } else { Fail "predictor" "gterm not among CommandPredictor implementations" }
$p2.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id10}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id10}" 0 } catch {}

# ── "GTerminal only" mode: PredictionSource is Plugin, not HistoryAndPlugin ──
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "plugin-list"}'
$id11 = (Request2 $port '{"cmd":"create","cols":110,"rows":30}').id
$p3 = New-Conn $port
$p3.Writer.WriteLine("{""cmd"":""attach"",""id"":$id11}")
$null = Read-Line2 $p3
$p3.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
$null = Wait-Ready $p3
# Retried until it answers at all, not until it answers correctly: the
# assertion below is still the one deciding whether Plugin is the value.
$srcOut = Retry-Until $p3 '{"cmd":"write","data":"echo \"src=$((Get-PSReadLineOption).PredictionSource)\"\r"}' { param($o) $o -like "*src=Plugin*" -or $o -like "*src=HistoryAndPlugin*" }
if ($srcOut -like "*src=Plugin*" -and $srcOut -notlike "*src=HistoryAndPlugin*") {
  Pass "GTerminal-only mode sets PredictionSource Plugin"
} else { Fail "plugin-only" "PredictionSource not Plugin" }
$p3.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id11}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id11}" 0 } catch {}

# ── prediction "off": PSReadLine ghost suggestions suppressed ──
# The inline ghost renders as dim+italic (ESC[2m ESC[3m — see the SGR probe);
# with PredictionSource None those sequences must not appear while typing.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "off"}'
$id9 = (Request2 $port '{"cmd":"create","cols":100,"rows":30}').id
$n2 = New-Conn $port
$n2.Writer.WriteLine("{""cmd"":""attach"",""id"":$id9}")
$null = Read-Line2 $n2
$n2.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
$null = Wait-Ready $n2
foreach ($c in "git sta".ToCharArray()) {
  $n2.Writer.WriteLine("{""cmd"":""write"",""data"":""$c""}")
  Start-Sleep -Milliseconds 120
}
Start-Sleep -Seconds 1
$typed = Drain2 $n2 800
if ($typed.Contains('\u001b[2m\u001b[3m')) { Fail "prediction-off" "ghost suggestion escapes present with prediction=off" }
elseif (-not $typed.Contains('g')) { Fail "prediction-off" "no echo received while typing" }
else { Pass "prediction off suppresses ghost suggestions" }
$n2.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id9}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id9}" 0 } catch {}

# ── OSC 133 command blocks: marks, and honest exit codes ──
# The frontend's parsing is unit-tested (tests/blocks.mjs); this covers the
# half that lives in PowerShell, where the risk is. Exit codes especially:
# $LASTEXITCODE is only set by native executables, so a naive hook reports
# a failing cmdlet as a success, or blames it for an older failure.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "off"}'
$id12 = (Request2 $port '{"cmd":"create","cols":110,"rows":30}').id
$b1 = New-Conn $port
$b1.Writer.WriteLine("{""cmd"":""attach"",""id"":$id12}")
$null = Read-Line2 $b1
$b1.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
$firstPrompt = Wait-Ready $b1
if ($firstPrompt -like "*]133;A*" -and $firstPrompt -like "*]133;B*") {
  Pass "prompt emits OSC 133 A and B marks"
} else { Fail "osc133-ab" "no 133;A / 133;B in the first prompt" }
# The very first prompt closes nothing, so it must not claim a command ran.
if ($firstPrompt -like "*]133;D*") {
  Fail "osc133-phantom" "first prompt emitted a D for a command that never ran"
} else { Pass "the first prompt emits no D" }

# A native command with a real exit code.
$b1.Writer.WriteLine('{"cmd":"write","data":"cmd /c exit 3\r"}')
Start-Sleep -Seconds 3
$out133 = Drain2 $b1 2000
if ($out133 -like "*]133;D;3*") { Pass "native exit code reported as 133;D;3" }
else { Fail "osc133-native" "expected 133;D;3 after 'cmd /c exit 3'" }

# Success is 0.
$b1.Writer.WriteLine('{"cmd":"write","data":"echo gterm-ok\r"}')
Start-Sleep -Seconds 3
$okOut = Drain2 $b1 2000
if ($okOut -like "*]133;D;0*") { Pass "a successful command reports 133;D;0" }
else { Fail "osc133-ok" "expected 133;D;0 after a successful command" }

# A failing *cmdlet* sets no $LASTEXITCODE. Reading that variable alone
# would report the previous command's 0 here, marking a failure green.
$b1.Writer.WriteLine('{"cmd":"write","data":"Get-Item C:\\gterm-does-not-exist-xyz\r"}')
Start-Sleep -Seconds 3
$cmdletOut = Drain2 $b1 2000
if ($cmdletOut -like "*]133;D;0*") {
  Fail "osc133-cmdlet" "failing cmdlet reported as success — `$? is being ignored"
} elseif ($cmdletOut -like "*]133;D;*") {
  Pass "a failing cmdlet reports a non-zero code"
} else { Fail "osc133-cmdlet" "no D mark after a failing cmdlet" }

# Enter on an empty line runs nothing, so nothing may be closed.
$b1.Writer.WriteLine('{"cmd":"write","data":"\r"}')
Start-Sleep -Seconds 2
$emptyOut = Drain2 $b1 2000
if ($emptyOut -like "*]133;D*") {
  Fail "osc133-empty" "empty Enter emitted a D for a command that never ran"
} else { Pass "an empty line closes no block" }
$b1.Client.Close()
$null = Request2 $port "{""cmd"":""kill"",""id"":$id12}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$id12}" 0 } catch {}

# ── protocol robustness: one bad client must not cost anyone else ──
# Every window is a client of the same daemon, and every session in every
# window lives inside it. A frame the daemon does not expect has to be
# answered or ignored, never taken as a reason to fall over — the blast
# radius of a daemon crash is every session the user has open.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "off"}'
$guard = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$junk = New-Conn $port
$junk.Writer.WriteLine('this is not json at all')
$junk.Writer.WriteLine('{"cmd":')                       # truncated json
$junk.Writer.WriteLine('{"cmd":"nonsense","id":1}')     # unknown command
$junk.Writer.WriteLine('{"cmd":"attach","id":999999}')  # no such session
$junk.Writer.WriteLine('{"cmd":"kill","id":999999}')
$junk.Writer.WriteLine('{"cmd":"write","id":999999,"data":"x"}')
$junk.Writer.WriteLine('{"cmd":"resize","id":999999,"cols":0,"rows":0}')
$junk.Writer.WriteLine('{"cmd":"resize","id":999999,"cols":100000,"rows":100000}')
$junk.Writer.WriteLine('{}')                            # no command at all
$junk.Writer.WriteLine('[]')                            # right json, wrong shape
Start-Sleep -Seconds 2
try { $junk.Client.Close() } catch {}

# The daemon must still be answering, and the session it was holding must
# still be there.
$after = Request2 $port '{"cmd":"list"}'
if ($null -ne $after -and ($after.sessions | Where-Object { $_.id -eq $guard })) {
  Pass "daemon survives malformed frames with its sessions intact"
} else {
  Fail "protocol" "daemon stopped answering, or lost a session, after junk input"
}
$still = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
if ($still) { Pass "daemon still accepts new sessions after junk input" }
else { Fail "protocol" "create failed after junk input" }
foreach ($k in @($guard, $still)) {
  $null = Request2 $port "{""cmd"":""kill"",""id"":$k}"
  try { $null = Request2 $port "{""cmd"":""kill"",""id"":$k}" 0 } catch {}
}

# ── many sessions at once, and all of them restored correctly ──
# A window full of tabs is a window full of sessions. What matters is not
# just that they all start, but that each one comes back as *itself* on
# reattach: the failure worth catching is a mix-up, where a tab is
# restored with someone else's scrollback.
$N = 12
$many = @()
foreach ($i in 1..$N) {
  $sid = (Request2 $port "{""cmd"":""create"",""cols"":100,""rows"":30}").id
  if ($sid) { $many += $sid }
}
if ($many.Count -eq $N) { Pass "$N sessions created" }
else { Fail "many-create" "only $($many.Count) of $N sessions were created" }

$list = Request2 $port '{"cmd":"list"}'
$listed = @($list.sessions | Where-Object { $many -contains $_.id }).Count
if ($listed -eq $N) { Pass "all $N sessions are listed" }
else { Fail "many-list" "list reported $listed of $N" }

# Attach to all of them at once — that is what a window with twelve tabs
# does — then give each a marker of its own.
$conns = @{}
foreach ($sid in $many) {
  $c = New-Conn $port
  $c.Writer.WriteLine("{""cmd"":""attach"",""id"":$sid}")
  $null = Read-Line2 $c
  $c.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
  $conns[$sid] = $c
}
Start-Sleep -Seconds 6          # one wait for all twelve, not twelve waits
foreach ($sid in $many) {
  $null = Drain2 $conns[$sid] 200
  $conns[$sid].Writer.WriteLine("{""cmd"":""write"",""data"":""echo marker-$sid\r""}")
}
Start-Sleep -Seconds 4
$ownMarker = 0
foreach ($sid in $many) {
  $txt = Drain2 $conns[$sid] 400
  # its own marker, and nobody else's
  $others = @($many | Where-Object { $_ -ne $sid -and $txt -like "*marker-$_ *" }).Count
  if ($txt -like "*marker-$sid*" -and $others -eq 0) { $ownMarker++ }
}
if ($ownMarker -eq $N) { Pass "all $N sessions ran and returned their own output" }
else { Fail "many-run" "only $ownMarker of $N had their own marker and no one else's" }

# Detach every one of them, the way closing a window does.
foreach ($sid in $many) {
  $conns[$sid].Writer.WriteLine('{"cmd":"detach"}')
}
Start-Sleep -Seconds 1
foreach ($sid in $many) { try { $conns[$sid].Client.Close() } catch {} }
Start-Sleep -Seconds 2

$survivors = @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $many -contains $_.id }).Count
if ($survivors -eq $N) { Pass "all $N sessions survive being detached" }
else { Fail "many-detach" "$survivors of $N survived the detach" }

# Reattach all of them and check each replays its own scrollback. A
# restored tab showing another tab's history is the failure this is for.
$reconns = @{}
foreach ($sid in $many) {
  $c = New-Conn $port
  $c.Writer.WriteLine("{""cmd"":""attach"",""id"":$sid}")
  $null = Read-Line2 $c
  $reconns[$sid] = $c
}
Start-Sleep -Seconds 3
$restored = 0
foreach ($sid in $many) {
  $txt = Drain2 $reconns[$sid] 500
  $others = @($many | Where-Object { $_ -ne $sid -and $txt -like "*marker-$_ *" }).Count
  if ($txt -like "*marker-$sid*" -and $others -eq 0) { $restored++ }
}
if ($restored -eq $N) { Pass "all $N sessions replay their own scrollback on reattach" }
else { Fail "many-restore" "only $restored of $N replayed their own history" }

# And they still work afterwards.
$usable = 0
foreach ($sid in $many) {
  $reconns[$sid].Writer.WriteLine("{""cmd"":""write"",""data"":""echo back-$sid\r""}")
}
Start-Sleep -Seconds 4
foreach ($sid in $many) {
  if ((Drain2 $reconns[$sid] 400) -like "*back-$sid*") { $usable++ }
}
if ($usable -eq $N) { Pass "all $N restored sessions still take input" }
else { Fail "many-usable" "only $usable of $N accepted input after restore" }

foreach ($sid in $many) {
  try { $reconns[$sid].Client.Close() } catch {}
  $null = Request2 $port "{""cmd"":""kill"",""id"":$sid}"
  try { $null = Request2 $port "{""cmd"":""kill"",""id"":$sid}" 0 } catch {}
}

# ── the grace window, which is the whole "close never kills" promise ──
# Closing a tab must not end the process. The first kill is soft: the
# session keeps running, marked as closing, and attaching to it again
# cancels the doom. Getting this wrong loses work silently.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "off"}'
$g1 = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$null = Request2 $port "{""cmd"":""kill"",""id"":$g1}"
Start-Sleep -Seconds 1
$after = @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $g1 })
if ($after.Count -eq 1) { Pass "a closed session survives its grace window" }
else { Fail "grace" "the session vanished on the first kill" }
if ($after[0].expires_ms) { Pass "and is marked as closing" }
else { Fail "grace" "no expires_ms on a soft-killed session" }

# Reattaching cancels the pending kill — this is the undo.
$gc = New-Conn $port
$gc.Writer.WriteLine("{""cmd"":""attach"",""id"":$g1}")
$null = Read-Line2 $gc
Start-Sleep -Seconds 1
$revived = @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $g1 })
if ($revived.Count -eq 1 -and -not $revived[0].expires_ms) {
  Pass "reattaching cancels the pending kill"
} else { Fail "grace" "still marked for death after reattaching" }
$gc.Client.Close()

# The second kill is the real one.
$null = Request2 $port "{""cmd"":""kill"",""id"":$g1}"
$null = Request2 $port "{""cmd"":""kill"",""id"":$g1}"
Start-Sleep -Seconds 2
$gone = @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $g1 })
if ($gone.Count -eq 0) { Pass "killing twice ends the session for real" }
else { Fail "grace" "session survived a hard kill" }

# And when the window runs out, it goes when it says it will. Deadlines
# were checked every 15s, so "Closing soon" sat at 0:00 for up to that
# long - reported as closed tabs that never actually closed. A 3s window
# (fractional minutes are allowed for exactly this) and 2s of slack.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 0.05, "prediction": "off"}'
# Something else alive, so the daemon has a reason to stay up after.
$keeper = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$g2 = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$null = Request2 $port "{""cmd"":""kill"",""id"":$g2}"
$deadline = (@((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $g2 }))[0].expires_ms
$sw = [Diagnostics.Stopwatch]::StartNew(); $goneAt = $null
while ($sw.ElapsedMilliseconds -lt 25000) {
  Start-Sleep -Milliseconds 250
  if (-not @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $g2 }).Count) {
    $goneAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds(); break
  }
}
if ($null -eq $deadline) { Fail "grace expiry" "no expires_ms with grace_minutes 0.05" }
elseif ($null -eq $goneAt) { Fail "grace expiry" "still listed 25s after a 3s grace window" }
elseif ($goneAt - $deadline -le 2000) { Pass "an expired grace window ends within 2s of its deadline ($($goneAt - $deadline) ms)" }
else { Fail "grace expiry" "ended $($goneAt - $deadline) ms after its deadline" }
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5, "prediction": "off"}'
$null = Request2 $port "{""cmd"":""kill"",""id"":$keeper}"
$null = Request2 $port "{""cmd"":""kill"",""id"":$keeper}"

# ── writing to a session that is gone ──
# A window can hold a stale id across a kill; the daemon has to say no
# rather than fall over, because it is holding everyone else's sessions.
$keep = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$stale = New-Conn $port
$stale.Writer.WriteLine("{""cmd"":""write"",""id"":$g1,""data"":""hello""}")
$stale.Writer.WriteLine("{""cmd"":""resize"",""id"":$g1,""cols"":80,""rows"":24}")
Start-Sleep -Seconds 1
try { $stale.Client.Close() } catch {}
$alive2 = @((Request2 $port '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $keep })
if ($alive2.Count -eq 1) { Pass "writing to a dead session does not disturb the living" }
else { Fail "stale-write" "the daemon lost a session after a write to a dead id" }

# ── rapid create and kill ──
# Windows open and close tabs fast; a race in the session map shows up as
# a daemon that stops answering rather than as an error.
$burst = @()
foreach ($i in 1..10) { $burst += (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id }
foreach ($b in $burst) { $null = Request2 $port "{""cmd"":""kill"",""id"":$b}" }
foreach ($b in $burst) { try { $null = Request2 $port "{""cmd"":""kill"",""id"":$b}" 0 } catch {} }
Start-Sleep -Seconds 2
$stillThere = Request2 $port '{"cmd":"list"}'
if ($null -ne $stillThere) { Pass "the daemon survives ten sessions opened and closed in a burst" }
else { Fail "burst" "daemon stopped answering after a create/kill burst" }

# ── absurd resizes ──
# A zero-column terminal is a division by zero waiting to happen, and a
# hundred-thousand-column one is an allocation. Neither may take the
# daemon down.
$rz = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$rc = New-Conn $port
$rc.Writer.WriteLine("{""cmd"":""attach"",""id"":$rz}")
$null = Read-Line2 $rc
# Wait for the shell to actually be up, answering its cursor query when it
# asks, instead of firing the answer blindly and sleeping four seconds. A
# shell that never got its answer is not a shell wedged by the resizes
# below, but that is exactly what this reported.
$null = Wait-Ready-Answering $rc 60
foreach ($dim in '{"cols":0,"rows":0}', '{"cols":1,"rows":1}', '{"cols":9999,"rows":9999}', '{"cols":120,"rows":30}') {
  $rc.Writer.WriteLine("{""cmd"":""resize""," + $dim.Substring(1))
  Start-Sleep -Milliseconds 300
}
Start-Sleep -Seconds 1
# Asked until it answers. A shell a few seconds slower than the guess is
# not a shell that "stopped responding after extreme resizes", which is
# what a single look three seconds later reported.
# The full request, not the bare command: Run-Await writes what it is
# given straight down the socket, so passing 'echo resize-survivor\r' had
# the daemon answering {"error":"bad request"} to every retry while the
# shell sat there perfectly alive - reported as the session having stopped
# responding to the resizes above.
$rzOut = Retry-Until $rc '{"cmd":"write","data":"echo resize-survivor\r"}' { param($o) $o -like "*resize-survivor*" } 30
if ($rzOut -like "*resize-survivor*") { Pass "a session survives absurd resizes" }
else {
  Fail "resize-extremes" "the session stopped responding after extreme resizes"
  # Whether the shell died or the request was refused. Those look identical
  # from the assertion and are nothing alike: this said alive=True with
  # {"error":"bad request"} in the tail, which is a test sending rubbish,
  # not a session that stopped responding.
  $rzNow = Get-Sessions $port | Where-Object id -eq $rz
  Write-Host ("  rz: at failure alive=" + $(if ($rzNow) { $rzNow.alive } else { "GONE" }) + " lastOut=" + $rzOut.Length + " bytes") -ForegroundColor DarkYellow
  if ($rzOut.Length) { Write-Host ("  rz: tail=" + $rzOut.Substring([Math]::Max(0, $rzOut.Length - 300))) -ForegroundColor DarkYellow }
}
$rc.Client.Close()
foreach ($k in @($keep, $rz)) {
  $null = Request2 $port "{""cmd"":""kill"",""id"":$k}"
  try { $null = Request2 $port "{""cmd"":""kill"",""id"":$k}" 0 } catch {}
}


# ── a session moves between windows ──
# One attacher at a time, newest wins: that is what makes a second window
# safe, since a session is never shared - it is somewhere. The window
# that had it must be told, or it keeps a tab that will never speak
# again and looks hung.
$moved = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$first = New-Conn $port
$first.Writer.WriteLine("{""cmd"":""attach"",""id"":$moved}")
$null = Read-Line2 $first
$null = Drain2 $first 600
$second = New-Conn $port
$second.Writer.WriteLine("{""cmd"":""attach"",""id"":$moved}")
$okSecond = Read-Line2 $second
if (($okSecond | ConvertFrom-Json).ok -eq $true) { Pass "a second window may take a session" }
else { Fail "handover" "the second attach was refused: $okSecond" }
$told = Drain2 $first 2000
if ($told -match '"ev":"taken"') { Pass "and the first is told it lost it" }
else { Fail "handover" "the displaced client was never told: $($told -replace '\s+', ' ')" }
# The session itself is untouched by the move.
$still = @(Get-Sessions $port | Where-Object { $_.id -eq $moved -and $_.alive })
if ($still.Count -eq 1) { Pass "and the session itself is unharmed" }
else { Fail "handover" "the session did not survive being handed over" }
try { $first.Client.Close() } catch {}
try { $second.Client.Close() } catch {}
$null = Request2 $port "{""cmd"":""kill"",""id"":$moved}"
try { $null = Request2 $port "{""cmd"":""kill"",""id"":$moved}" 0 } catch {}

# ── the daemon says who it is ──
# The daemon outlives the app that started it, so an update leaves a new
# window talking to the previous release's daemon. Without these fields
# the window cannot tell "this session is empty" from "this daemon is too
# old to answer" — see docs/daemon-protocol.md.
$hello = Request2 $port '{"cmd":"list"}'
$proto = 0
if ($null -ne $hello.protocol -and [int]::TryParse([string]$hello.protocol, [ref]$proto) -and $proto -ge 2) {
  Pass "list reports a protocol number"
} else { Fail "protocol" "no protocol in the list reply: $($hello.protocol)" }
if ($hello.version -match '^\d+\.\d+\.\d+$') { Pass "and the version it is running" }
else { Fail "protocol" "no version in the list reply: $($hello.version)" }
# The pid is what the window uses to stop this exact process, so a wrong
# one would have it kill something else entirely.
if ($hello.pid -eq $script:daemons[-1]) { Pass "and its own pid, which is the one running" }
else { Fail "protocol" "reported pid $($hello.pid), daemon is $($script:daemons[-1])" }

# ── an unknown request is refused, not fatal ──
# This is what a *newer* window's request looks like to an older daemon:
# it must be answered and the connection left usable, or the window loses
# the session it was attached to as well as the feature.
$un = New-Conn $port
$un.Writer.WriteLine('{"cmd":"peek_the_future","id":1}')
$refusal = Read-Line2 $un 3000
if ($refusal -and ($refusal | ConvertFrom-Json).ok -eq $false) { Pass "an unknown request is refused" }
else { Fail "unknown-request" "no refusal came back: $refusal" }
$un.Writer.WriteLine('{"cmd":"list"}')
$still = Read-Line2 $un 3000
if ($still -and ($still | ConvertFrom-Json).ok -eq $true) { Pass "and the connection still works afterwards" }
else { Fail "unknown-request" "the connection died on an unknown request" }
$un.Client.Close()

# ── closing several sessions in a row ──
# Reported from real use: closing a handful of tabs left only *one* of them
# under "Closing soon" and the rest unaccounted for. Each close is its own
# soft kill, so every one of them should get its own grace window — and the
# daemon must not treat a set of doomed sessions as an empty one and exit.
$many = @()
foreach ($i in 1..4) { $many += (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id }
foreach ($m in $many) { $null = Request2 $port "{""cmd"":""kill"",""id"":$m}" }
Start-Sleep -Seconds 1
$after = @(Get-Sessions $port)
$doomed = @($after | Where-Object { $many -contains $_.id -and $_.expires_ms })
if ($doomed.Count -eq 4) { Pass "closing four sessions puts all four in the grace window" }
else {
  $ids = ($doomed | ForEach-Object { $_.id }) -join ","
  Fail "close-many" "expected 4 in the grace window, got $($doomed.Count) ($ids)"
}
$lost = @($many | Where-Object { $id = $_; -not ($after | Where-Object { $_.id -eq $id }) })
if ($lost.Count -eq 0) { Pass "and none of them vanish from the list" }
else { Fail "close-many" "sessions disappeared instead of closing soon: $($lost -join ',')" }

# The daemon holds four doomed sessions and nothing attached. Exiting here
# would take the grace window with it, and with it the whole point of it.
Start-Sleep -Seconds 2
if (@(Get-Sessions $port).Count -ge 4) { Pass "the daemon stays up while every session is closing" }
else { Fail "close-many" "the daemon exited while sessions were still in their grace window" }

# ── restoring one of them ──
# Attaching cancels that session's pending kill and must leave the others
# exactly as they were: undoing one close is not undoing all of them.
$revive = New-Conn $port
$revive.Writer.WriteLine("{""cmd"":""attach"",""id"":$($many[0])}")
$null = Read-Line2 $revive
Start-Sleep -Milliseconds 800
$after2 = @(Get-Sessions $port)
$one = $after2 | Where-Object { $_.id -eq $many[0] }
if ($one -and -not $one.expires_ms) { Pass "attaching cancels that session's grace window" }
else { Fail "revive" "the restored session is still marked as closing" }
$others = @($after2 | Where-Object { $many[1..3] -contains $_.id -and $_.expires_ms })
if ($others.Count -eq 3) { Pass "and leaves the other three closing" }
else { Fail "revive" "restoring one session disturbed the others ($($others.Count) of 3 still closing)" }
$revive.Writer.WriteLine('{"cmd":"detach"}')
Start-Sleep -Milliseconds 400
$revive.Client.Close()

# ── a hard kill takes one, not the set ──
$null = Request2 $port "{""cmd"":""kill"",""id"":$($many[1])}"
Start-Sleep -Milliseconds 800
$after3 = @(Get-Sessions $port)
if (-not ($after3 | Where-Object { $_.id -eq $many[1] })) { Pass "a second kill ends that one session" }
else { Fail "hard-kill" "the doomed session survived its second kill" }
$survivors = @($after3 | Where-Object { $many[2..3] -contains $_.id -and $_.expires_ms })
if ($survivors.Count -eq 2) { Pass "and the rest keep their grace windows" }
else { Fail "hard-kill" "a hard kill took the other closing sessions with it" }

# ── grace turned off ──
# grace_minutes is read from config on every kill, so a user who sets it to
# 0 gets an immediate close from then on, with no "Closing soon" stop.
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 0}'
$instant = (Request2 $port '{"cmd":"create","cols":80,"rows":24}').id
$null = Request2 $port "{""cmd"":""kill"",""id"":$instant}"
Start-Sleep -Milliseconds 800
if (-not (@(Get-Sessions $port) | Where-Object { $_.id -eq $instant })) {
  Pass "grace_minutes 0 closes immediately, with no grace window"
} else { Fail "grace-off" "the session lingered although the grace window is disabled" }
Set-Content "$env:LOCALAPPDATA\GTerminal\config.json" '{"grace_minutes": 5}'
foreach ($m in $many) { try { $null = Request2 $port "{""cmd"":""kill"",""id"":$m}" 0 } catch {} }

# == two daemons, one state directory ==
# A second daemon used to write its own port into the file and walk off
# with every client that looked the daemon up afterwards. Nothing
# crashed. The daemon holding the sessions kept running, unreachable,
# while the window found the newcomer and showed an empty sidebar - which
# is indistinguishable, from the outside, from having lost the lot.
#
# Hit for real: a stray daemon started by hand against the live state
# directory moved the port file, and the running sessions became
# unfindable until it was put back.
$portBefore = Start-Daemon
$firstPid = $script:daemons[-1]
# Deliberately not Start-Daemon: it clears the port file first, which is
# the one thing that makes a second daemon legitimate.
$second = Start-Process -FilePath $exe -ArgumentList "--daemon" -WindowStyle Hidden -PassThru
$script:daemons += $second.Id
Start-Sleep -Seconds 3
$portAfter = (Get-Content "$env:LOCALAPPDATA\GTerminal\daemon.port" -Raw).Trim()
$secondAlive = $null -ne (Get-Process -Id $second.Id -ErrorAction SilentlyContinue)

if ($portAfter -eq "$portBefore") { Pass "a second daemon leaves the port file pointing at the first" }
else { Fail "second-daemon" "the port file moved from $portBefore to $portAfter" }
if (-not $secondAlive) { Pass "and stands down instead of running alongside it" }
else { Fail "second-daemon" "the second daemon is still running" }
# Still serving, not just still named in a file.
try {
  $still = Request2 $portBefore '{"cmd":"list"}'
  if ($still.ok) { Pass "and the first daemon is still answering" }
  else { Fail "second-daemon" "the first daemon answered without ok: $($still | ConvertTo-Json -Compress)" }
} catch { Fail "second-daemon" "the first daemon stopped answering: $_" }

# ════ a window with no room left ════
# A pty with zero rows or columns is not a terminal, and the daemon
# refuses one. This holds that invariant; it does not demonstrate a bug.
#
# It was written chasing "if i keep a window minimized for too long it
# eventually goes into closing soon" - which is what a session whose SHELL
# HAS ENDED looks like while it waits out the grace window, so something
# is ending shells rather than killing sessions. A cmd shell was seen
# dying on a 100x0 resize once, and it did not reproduce: with the clamp
# removed, cmd survives every degenerate size, five runs out of five. The
# real cause is still open.
$zrPort = Start-Daemon
foreach ($zrShell in "pwsh", "cmd") {
  $zrId = (Request2 $zrPort ('{"cmd":"create","cols":100,"rows":30,"shell":"' + $zrShell + '"}')).id
  $zr = New-Conn $zrPort
  $zr.Writer.WriteLine("{""cmd"":""attach"",""id"":$zrId}")
  $null = Read-Line2 $zr
  # This used to send a RAW escape byte inside the JSON string, which is
  # not valid JSON: the daemon rejected the message, so the cursor report
  # never arrived, the shell never drew a prompt, and "survives being
  # resized to nothing" was asserted about a shell that had never
  # started. It passed for that reason rather than on merit.
  $null = Wait-Ready-Answering $zr
  # Checked after EVERY size, not once at the end. Done once at the end
  # this test did not notice the clamp being removed at all: a session
  # whose shell has ended leaves `live`, so the whole row disappears and
  # every reading of it looks the same as a session that is simply not
  # there yet. Which size killed it is also the useful part of the
  # answer - measured, cmd dies on 100x0 and survives 0x0.
  $zrDiedAt = ""
  foreach ($zrSize in @(@(0, 0), @(1, 1), @(0, 30), @(100, 0))) {
    $zr.Writer.WriteLine('{"cmd":"resize","cols":' + $zrSize[0] + ',"rows":' + $zrSize[1] + '}')
    Start-Sleep -Milliseconds 800
    $zrRow = (Request2 $zrPort '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $zrId }
    if (-not $zrRow -or $zrRow.alive -ne $true) {
      $zrDiedAt = "$($zrSize[0])x$($zrSize[1])"
      break
    }
  }
  if (-not $zrDiedAt) { Pass "a $zrShell shell survives being resized to nothing" }
  else { Fail "zero-resize" "the $zrShell shell died when its terminal was resized to $zrDiedAt" }
  $zr.Client.Close()
}
# ── a zero dimension is IGNORED, not clamped ──
# Aliveness is not the property that matters here, and testing it is how a
# clamp sat in the daemon for a day without a single test objecting: a
# shell in a one-column pty is perfectly alive and completely unusable.
# So this asks it to say something.
#
# Measured both ways, three runs each:
#   resize(0,0) passed through   -> shell stays 100x30 and answers
#   resize(0,0) clamped to 1x1   -> shell stops answering until resized back
#
# Windows refuses a zero-dimension ResizePseudoConsole and the daemon
# discards the error, so zero costs nothing. One column is a real size, and
# that is the one that hurts. A minimized window fitting to zero is exactly
# the case a clamp would make worse.
$zrqId = (Request2 $zrPort '{"cmd":"create","cols":100,"rows":30,"shell":"pwsh"}').id
$zrq = New-Conn $zrPort
$zrq.Writer.WriteLine("{""cmd"":""attach"",""id"":$zrqId}")
$null = Read-Line2 $zrq
$null = Wait-Ready-Answering $zrq
$zrq.Writer.WriteLine('{"cmd":"resize","cols":0,"rows":0}')
Start-Sleep -Milliseconds 600
$zrqOut = Retry-Until $zrq '{"cmd":"write","data":"echo ZR-STILL-USABLE\r"}' { param($o) $o -like "*ZR-STILL-USABLE*" } 25
if ($zrqOut -like "*ZR-STILL-USABLE*") { Pass "a zero-sized resize leaves the shell usable, not just alive" }
else { Fail "zero-ignored" "the shell stopped answering after a 0x0 resize - a zero dimension is being turned into a real (tiny) one" }
$zrq.Client.Close()


# ════ standing down gracefully ════
# A Store update replaces the package while the daemon keeps running, so a
# new window meets the previous release's daemon. Killing it was the only
# way to replace it, and killing it ends every shell it holds.
$sdPort = Start-Daemon
$sdPid = $script:daemons[-1]

# Retire while a shell is live: it must stay up, and say what it is
# waiting for.
$sdId = (Request2 $sdPort '{"cmd":"create","cols":80,"rows":24}').id
$sdRetire = Request2 $sdPort '{"cmd":"shutdown","when_idle":true}'
Start-Sleep -Seconds 1
# Alive AND answering. A process that is still listed but no longer
# serving is not "stayed up" in any sense the caller cares about.
$sdStillUp = $null -ne (Get-Process -Id $sdPid -ErrorAction SilentlyContinue)
if ($sdStillUp) {
  try { $sdStillUp = (Request2 $sdPort '{"cmd":"list"}').ok -eq $true } catch { $sdStillUp = $false }
}
if ($sdRetire.ok -and $sdRetire.retiring -and $sdRetire.live -ge 1) {
  Pass "a retiring daemon says how many shells it is waiting on"
} else { Fail "retire" "expected ok/retiring/live>=1, got $($sdRetire | ConvertTo-Json -Compress)" }
if ($sdStillUp) { Pass "and stays up while one is still running" }
else { Fail "retire" "the daemon exited with a live session" }

# Now end it. The daemon should go on its own, with nothing killed.
# Guarded: with the retire rule broken the daemon is already gone by now,
# and an unguarded request throws and takes the whole suite down with it -
# which reports the bug as a crash rather than as the one assertion that
# is actually wrong.
$sdKilled = $true
try {
  $null = Request2 $sdPort ('{"cmd":"kill","id":' + $sdId + '}')
  $null = Request2 $sdPort ('{"cmd":"kill","id":' + $sdId + '}')   # twice: skip the grace window
} catch { $sdKilled = $false }
if (-not $sdKilled) { Fail "retire" "the daemon stopped answering before its last shell ended" }
$sdGone = $false
foreach ($i in 1..60) {
  Start-Sleep -Milliseconds 250
  if (-not (Get-Process -Id $sdPid -ErrorAction SilentlyContinue)) { $sdGone = $true; break }
}
if ($sdGone) { Pass "and stands down by itself once the last shell ends" }
else { Fail "retire" "the daemon was still running after its last session ended" }

# The immediate form: checkpoint and exit on request, rather than being
# killed mid-write.
$sd2Port = Start-Daemon
$sd2Pid = $script:daemons[-1]
$null = Request2 $sd2Port '{"cmd":"create","cols":80,"rows":24}'
$sd2Reply = Request2 $sd2Port '{"cmd":"shutdown"}'
$sd2Gone = $false
foreach ($i in 1..40) {
  Start-Sleep -Milliseconds 250
  if (-not (Get-Process -Id $sd2Pid -ErrorAction SilentlyContinue)) { $sd2Gone = $true; break }
}
if ($sd2Reply.ok -and $sd2Reply.exiting) { Pass "an immediate shutdown is acknowledged before it goes" }
else { Fail "shutdown" "expected ok/exiting, got $($sd2Reply | ConvertTo-Json -Compress)" }
if ($sd2Gone) { Pass "and the daemon actually exits" }
else { Fail "shutdown" "the daemon was still running after being asked to stop" }
# Checkpointed on the way out, not left as whatever the last flush caught.
$sd2Meta = @(Get-ChildItem "$env:LOCALAPPDATA\GTerminal\sessions" -Filter *.json -ErrorAction SilentlyContinue)
if ($sd2Meta.Count -ge 1) { Pass "and wrote its sessions to disk before exiting" }
else { Fail "shutdown" "no session checkpoint was written on shutdown" }

# ════ a command that runs once the shell is up ════
#
# A template can carry a command to run on open. It goes through the
# daemon's pending_input, which holds it until the shell's prompt hook
# reports a cwd - the moment the shell can take input. Typing it any
# earlier is typing it into nothing: bytes written into a shell that is
# still starting are dropped while ConPTY initialises, about half the
# time, which is a flake that would look like the feature not working.
$runPort = Start-Daemon
$runMade = Request2 $runPort '{"cmd":"create","cols":100,"rows":30,"command":"echo RAN-ON-OPEN-8642"}'
$runId = $runMade.id
$runWin = New-Conn $runPort
$runWin.Writer.WriteLine('{"cmd":"attach","id":' + $runId + '}')
# The shell first, the way every other test here readies one: it asks
# where the cursor is and starts nothing until answered. The command is
# delivered when the prompt hook reports a cwd, which is after that -
# so "wait for the marker" alone waits for something that cannot happen
# until the query is answered, and the first version of this test did
# exactly that and called it a feature failure.
$runSaw = Wait-Ready-Answering $runWin
$runDeadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $runDeadline) {
  $runSaw += Drain2 $runWin 400
  if (([regex]::Matches($runSaw, "RAN-ON-OPEN-8642")).Count -ge 2) { break }
}
# The marker appears twice when it works - once echoed as the command,
# once as its output - and the output is the one that proves it ran
# rather than merely being typed. It follows a newline; the echo does
# not.
$ranCount = ([regex]::Matches($runSaw, "RAN-ON-OPEN-8642")).Count
if ($ranCount -ge 2) { Pass "a command given at create runs once the shell is up (seen $ranCount times: typed, then printed)" }
elseif ($ranCount -eq 1) { Fail "autorun" "the command was typed but never ran - it is sitting at the prompt" }
else { Fail "autorun" "the command never reached the shell" }

# And a blank one is nothing, not an Enter into a fresh prompt.
$blankMade = Request2 $runPort '{"cmd":"create","cols":100,"rows":30,"command":"   "}'
if ($blankMade.ok) { Pass "a blank command is accepted and ignored" }
else { Fail "autorun" "a blank command was refused: $($blankMade | ConvertTo-Json -Compress)" }
$runWin.Client.Close()

# ════ typing into a session without taking it ════
#
# `write` goes to whatever the connection attached to, and attaching
# takes the session off whoever had it - "one attacher at a time, and
# the newest wins". That rule is right for two windows and exactly
# wrong for the remote page, which has to be able to send one Ctrl-C
# without pulling a tab out from under the person at the keyboard.
# `send` addresses a session by id and leaves the attachment alone.
#
# Both halves are checked here, because only one of them failing is
# the interesting bug: text that arrives while the desktop silently
# loses its tab would look like a working feature right up until
# somebody was typing in that tab.
$sendPort = Start-Daemon
$sendList = Request2 $sendPort '{"cmd":"list"}'
if ($sendList.can -contains "send") { Pass "the daemon advertises send in its can list" }
else { Fail "send" "can was $($sendList.can | ConvertTo-Json -Compress)" }

$sendMade = Request2 $sendPort '{"cmd":"create","cols":100,"rows":30}'
$sendId = $sendMade.id
$sendWin = New-Conn $sendPort
$sendWin.Writer.WriteLine('{"cmd":"attach","id":' + $sendId + '}')
$null = Wait-Ready-Answering $sendWin

$sendReply = Request2 $sendPort ('{"cmd":"send","id":' + $sendId + ',"data":"echo SENTFROMELSEWHERE\r"}')
if ($sendReply.ok) { Pass "send is answered, so a caller over a network can tell it landed" }
else { Fail "send" "expected ok, got $($sendReply | ConvertTo-Json -Compress)" }

# The attached connection is the one that sees the output, exactly as
# it would have seen it had the keystrokes come from its own window.
$sendSaw = ""
$sendDeadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $sendDeadline) {
  $sendSaw += Drain2 $sendWin 400
  if ($sendSaw -like "*SENTFROMELSEWHERE*") { break }
}
if ($sendSaw -like "*SENTFROMELSEWHERE*") { Pass "and the text reaches the shell" }
else { Fail "send" "the shell never showed what was sent to it" }

$sendAfter = Request2 $sendPort '{"cmd":"list"}'
$sendSess = @($sendAfter.sessions | Where-Object { $_.id -eq $sendId })[0]
if ($sendSess -and $sendSess.attached) { Pass "and the window that had the session still has it" }
else { Fail "send" "the session lost its attachment to a send" }

$sendNowhere = Request2 $sendPort '{"cmd":"send","id":99999,"data":"x"}'
if (-not $sendNowhere.ok) { Pass "sending to a session that is not there is refused, not swallowed" }
else { Fail "send" "a send to a nonexistent session reported success" }
$sendWin.Client.Close()

# ════ observe: watching a session without taking it ════
#
# The phone view reads a session that a window on the desk is using, and
# neither of those may cost the other anything. Attach is the wrong verb
# for it - attach *moves* a session, the newest attacher wins and the old
# one is told it was taken - so `observe` exists to watch one instead.
#
# The half worth testing hardest is the full-screen program. The ring
# deliberately keeps nothing a program drew after it took over the screen,
# because thousands of repaints are not scrollback; a watcher reading the
# ring therefore sees nothing at all while such a program runs, which is
# how "I launched Claude Code and it didn't render in the web" happened.
# An observer is fed the pty directly and must see it.
$obsPort = Start-Daemon
$obsList = Request2 $obsPort '{"cmd":"list"}'
if ($obsList.can -contains "observe") { Pass "the daemon advertises observe in its can list" }
else { Fail "observe" "can was $($obsList.can | ConvertTo-Json -Compress)" }

$obsMade = Request2 $obsPort '{"cmd":"create","cols":100,"rows":30}'
$obsId = $obsMade.id
$obsWin = New-Conn $obsPort
$obsWin.Writer.WriteLine('{"cmd":"attach","id":' + $obsId + '}')
$null = Wait-Ready-Answering $obsWin

$obsWatch = New-Conn $obsPort
$obsWatch.Writer.WriteLine('{"cmd":"observe","id":' + $obsId + '}')
$obsHello = Drain2 $obsWatch 1500
if ($obsHello -like '*"ok":true*') { Pass "a session can be watched" }
else { Fail "observe" "the daemon refused to let a session be watched: $obsHello" }

# The window keeps its session. This is the whole point of the verb.
$obsAfter = Request2 $obsPort '{"cmd":"list"}'
$obsSess = @($obsAfter.sessions | Where-Object { $_.id -eq $obsId })[0]
if ($obsSess -and $obsSess.attached) { Pass "and the window that had it still has it" }
else { Fail "observe" "watching a session took it away from the window" }

# Ordinary output reaches both.
$null = Request2 $obsPort ('{"cmd":"send","id":' + $obsId + ',"data":"echo WATCHED-PLAIN\r"}')
$obsSaw = ""
$obsDeadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $obsDeadline) {
  $obsSaw += Drain2 $obsWatch 400
  if ($obsSaw -like "*WATCHED-PLAIN*") { break }
}
if ($obsSaw -like "*WATCHED-PLAIN*") { Pass "and what the shell prints reaches the watcher" }
else { Fail "observe" "the watcher never saw ordinary output" }

# The marker is written in two halves and joined by the shell, so that
# the string being looked for never appears in the command line itself.
# PSReadLine echoes what was typed, the echo is ordinary output, and the
# ring keeps it - so a whole marker in the command would turn up in the
# ring and read as proof that the ring is keeping repaints.
#
# And the case the ring refuses to keep: a program on the alternate
# screen. Entering it, drawing, and leaving is what every TUI does; the
# ring holds none of the middle part and the watcher must see all of it.
$altCmd = '[Console]::Write((([char]27)+\"[?1049h\")); ' +
  '[Console]::Write(\"FULLSCR\"+\"EEN-FRAME\"); Start-Sleep -Milliseconds 300; ' +
  '[Console]::Write((([char]27)+\"[?1049l\"))'
$null = Request2 $obsPort ('{"cmd":"send","id":' + $obsId + ',"data":"' + $altCmd + '\r"}')
$obsAlt = ""
$altDeadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $altDeadline) {
  $obsAlt += Drain2 $obsWatch 400
  if ($obsAlt -like "*FULLSCREEN-FRAME*") { break }
}
if ($obsAlt -like "*FULLSCREEN-FRAME*") { Pass "and a full-screen program's drawing reaches it too" }
else { Fail "observe" "nothing a full-screen program drew ever arrived - this is the Claude Code case" }

# The ring, for contrast: it should hold the plain output and none of
# what was drawn on the alternate screen. If this ever starts holding
# the frames, the ring has stopped being scrollback.
$obsPeek = Request2 $obsPort ('{"cmd":"peek","id":' + $obsId + '}')
if ($obsPeek.data -like "*WATCHED-PLAIN*") { Pass "the ring still holds ordinary output" }
else { Fail "observe" "the ring lost ordinary output" }
if ($obsPeek.data -notlike "*FULLSCREEN-FRAME*") { Pass "and still refuses to keep a full-screen repaint" }
else { Fail "observe" "the ring is keeping alternate-screen frames, which is what it exists not to do" }

$obsWatchGone = Request2 $obsPort '{"cmd":"observe","id":99999}'
if (-not $obsWatchGone.ok) { Pass "watching a session that is not there is refused" }
else { Fail "observe" "observing a nonexistent session reported success" }
$obsWatch.Client.Close()
$obsWin.Client.Close()

# ════ the token on the socket ════
#
# The daemon listens on loopback TCP, which anything running on this
# machine can reach - including a sandboxed process that cannot read a
# single file in the user's profile. It holds live shells, `send` types
# into them without attaching, and remote control put a network-facing
# server in front of it, so "anything local can drive a shell" stopped
# being a defensible default.
#
# The check is "can you read daemon.token", which is the question NTFS
# already answers for the rest of the state directory: no for another
# user, and no for a process that cannot see this profile.
$authPort = Start-Daemon

# A connection that says nothing about a token is refused and dropped.
$bare = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $authPort)
$bw = [System.IO.StreamWriter]::new($bare.GetStream()); $bw.NewLine = "`n"; $bw.AutoFlush = $true
$br = [System.IO.StreamReader]::new($bare.GetStream())
$bw.WriteLine('{"cmd":"list"}')
$bareAnswer = $br.ReadLine()
if ($bareAnswer -and ($bareAnswer | ConvertFrom-Json).error -eq "unauthorized") {
  Pass "a connection with no token is refused"
} else {
  Fail "auth" "expected unauthorized, got: $bareAnswer"
}
# And refused for good: the daemon closes rather than leaving a socket
# open for a guesser to keep trying on.
# A closed socket reads as null on a clean close and throws on a reset;
# both are the daemon having gone, and only "it answered again" is the
# failure being looked for.
$stillTalking = $false
try {
  $bw.WriteLine('{"cmd":"list"}')
  Start-Sleep -Milliseconds 300
  $again = $br.ReadLine()
  $stillTalking = $null -ne $again
} catch { $stillTalking = $false }
if (-not $stillTalking) { Pass "and the connection is closed rather than left open to guess on" }
else { Fail "auth" "the daemon kept talking to a connection it had refused" }
$bare.Close()

# A wrong token is no better than none.
$wrong = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $authPort)
$ww = [System.IO.StreamWriter]::new($wrong.GetStream()); $ww.NewLine = "`n"; $ww.AutoFlush = $true
$wr = [System.IO.StreamReader]::new($wrong.GetStream())
$ww.WriteLine('{"cmd":"list","token":"0000000000000000000000000000000000000000"}')
$wrongAnswer = $wr.ReadLine()
if ($wrongAnswer -and ($wrongAnswer | ConvertFrom-Json).error -eq "unauthorized") { Pass "and a wrong one is refused too" }
else { Fail "auth" "expected unauthorized for a wrong token, got: $wrongAnswer" }
$wrong.Close()

# The right one works, which New-Conn has been doing all along - said
# out loud here so the three cases sit together.
$good = Request2 $authPort '{"cmd":"list"}'
if ($good.ok) { Pass "and the token from the state directory is accepted" }
else { Fail "auth" "a connection carrying the real token was refused" }

# The token is not the port file. A daemon that wrote one and not the
# other would refuse every client it started.
if (Test-Path "$env:LOCALAPPDATA\GTerminal\daemon.token") { Pass "the daemon leaves its token where a client can find it" }
else { Fail "auth" "no daemon.token was written" }
$tokenText = (Get-Content "$env:LOCALAPPDATA\GTerminal\daemon.token" -Raw).Trim()
if ($tokenText.Length -ge 32) { Pass "and it is long enough to be worth checking ($($tokenText.Length) characters)" }
else { Fail "auth" "the token is $($tokenText.Length) characters, which is not a secret" }

# ════ the marks in a cmd session ════
#
# The prompt marks are what every feature of the last two days hangs
# off - blocks, jump-to-failure, finish notifications, run-on-open - and
# cmd only ever sent the cwd. Its prompt string can carry the rest, and
# this is the check that it does: a cmd session, a command, and the
# bytes the window would read.
#
# The exit code is the one thing cmd's prompt cannot carry (there is no
# escape for ERRORLEVEL), so the D mark is expected bare - and a bare D
# is the case blocks.ts already treats as "unknown", not as success.
$cmdPort = Start-Daemon
$cmdMade = Request2 $cmdPort '{"cmd":"create","cols":100,"rows":30,"shell":"cmd"}'
$cmdWin = New-Conn $cmdPort
$cmdWin.Writer.WriteLine('{"cmd":"attach","id":' + $cmdMade.id + '}')
# The first version of this said "cmd draws its prompt without a cursor
# query" and waited for the A mark without answering one. It does ask -
# ConPTY asks on the shell's behalf, whatever the shell - and a query
# unanswered is a shell that never starts. Wait-Ready-Answering is what
# every other session in this file uses, and it is what this uses now.
$cmdSeen = Wait-Ready-Answering $cmdWin
$cmdWin.Writer.WriteLine('{"cmd":"write","data":"echo CMD-MARKS-7531\r"}')
$cmdDeadline = (Get-Date).AddSeconds(20)
while ((Get-Date) -lt $cmdDeadline) {
  $cmdSeen += Drain2 $cmdWin 400
  if (([regex]::Matches($cmdSeen, "CMD-MARKS-7531")).Count -ge 2 -and ([regex]::Matches($cmdSeen, [regex]::Escape('\u001b]133;A'))).Count -ge 2) { break }
}
$cmdWin.Client.Close()
# What the session actually said, when it did not say what was expected.
if (-not $cmdSeen.Contains('\u001b]133;A')) {
  Write-Host ("  cmd session sent {0} chars; first 300: {1}" -f $cmdSeen.Length, ($cmdSeen.Substring(0, [Math]::Min(300, $cmdSeen.Length)) -replace "`n", " ")) -ForegroundColor DarkGray
}

if ($cmdSeen.Contains('\u001b]133;A')) { Pass "cmd marks where its prompt begins" } else { Fail "cmd-marks" "no 133;A from cmd" }
if ($cmdSeen.Contains('\u001b]133;B')) { Pass "and where typing starts" } else { Fail "cmd-marks" "no 133;B from cmd" }
# The prompt ends in the B mark's terminator, ESC \ - the last character of
# the argument. Passed as one argument with a space in it, it was quoted, and
# Windows quoting doubles a backslash that sits before the closing quote; cmd
# /K takes its command line as it is, so it printed the extra one, and every
# cmd prompt read `C:\Users\you>\`. (Seen here as JSON: ESC is \u001b and a
# backslash is \\.)
#
# Checked on the decoded stream, not the JSON lines: the stray backslash
# can arrive as the first byte of the next data event, and a first version
# that searched the raw lines passed against the broken build.
$cmdText = -join @(($cmdSeen -split "`n") | ForEach-Object {
  try { ($_ | ConvertFrom-Json -ErrorAction Stop).data } catch { }
})
if ($cmdText.Contains("`e]133;B`e\") -and -not $cmdText.Contains("`e]133;B`e\\")) {
  Pass "and the prompt ends at its terminator, with no stray backslash after it"
} else { Fail "cmd-prompt" "the B mark is not followed by just ESC \ - cmd printed a stray backslash after its prompt" }
if ($cmdSeen.Contains('\u001b]9;9;')) { Pass "and still reports its folder" } else { Fail "cmd-marks" "cmd stopped reporting its cwd" }
# D after the command: the second prompt carries it, and it has to be
# bare - a made-up code would be a lie the scrollbar then tells.
$afterCmd = $cmdSeen.Substring([Math]::Max(0, $cmdSeen.IndexOf("CMD-MARKS-7531")))
if ($afterCmd.Contains('\u001b]133;D')) { Pass "and closes the block when the command ends" } else { Fail "cmd-marks" "no 133;D after the command ran" }
if ($afterCmd -notmatch [regex]::Escape('\u001b]133;D;')) { Pass "with no exit code, honestly, since cmd's prompt has none to give" }
else { Fail "cmd-marks" "cmd reported an exit code its prompt cannot know" }

# ════ the app crashing, as opposed to rebooting ════
#
# The daemon outlives the app by design, and every restore scene tests
# the reboot: kill app and daemon together, start again on the same
# state. Nobody had tested the other case - the app dying and the daemon
# not - and it is the one that happens more, because a window crashes
# far more often than Windows does.
#
# What has to be true: the sessions are still there, and the *next*
# window can take them. The second half is the interesting one. The
# daemon permits one attacher, and a fresh window will not adopt a
# session another window already has - so if a crashed window's
# attachment lingers, the next launch sees every session as "open
# elsewhere" and offers to restore nothing. Which would look exactly
# like the crash having lost them.
#
# The crash is a client whose socket vanishes without a detach, which
# is what a killed process looks like to the daemon. Nothing here is a
# real window; the wire is the same.
$crashPort = Start-Daemon
$crashMade = Request2 $crashPort '{"cmd":"create","cols":100,"rows":30}'
$crashId = $crashMade.id
$crashWin = New-Conn $crashPort
$crashWin.Writer.WriteLine('{"cmd":"attach","id":' + $crashId + '}')
$null = Wait-Ready-Answering $crashWin
$crashWin.Writer.WriteLine('{"cmd":"write","data":"echo SURVIVED-THE-CRASH-1357\r"}')
Start-Sleep -Seconds 3
$null = Drain2 $crashWin 500

$beforeCrash = @((Request2 $crashPort '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $crashId })[0]
if ($beforeCrash -and $beforeCrash.attached) { Pass "a window has the session, as the daemon sees it" }
else { Fail "crash" "setup: the session was not attached before the crash" }

# The crash. No detach, no goodbye - the socket is simply gone, which is
# what Windows does to a process's sockets when the process dies.
$crashWin.Client.Client.Close()
$crashWin.Client.Dispose()

# How long until the daemon notices. Measured rather than slept past:
# the number is the answer to "how soon after a crash can I relaunch",
# and a fixed sleep would hide it.
$noticed = $false
$sw = [Diagnostics.Stopwatch]::StartNew()
while ($sw.Elapsed.TotalSeconds -lt 20) {
  $now = @((Request2 $crashPort '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $crashId })[0]
  if ($now -and -not $now.attached) { $noticed = $true; break }
  Start-Sleep -Milliseconds 250
}
$took = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
if ($noticed) { Pass "after the window dies, the daemon releases the session (took ${took}s)" }
else { Fail "crash" "20s after the window died the daemon still shows the session attached - the next window would refuse to adopt it" }

# The session is intact: still alive, still holding what was typed.
$afterCrash = @((Request2 $crashPort '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $crashId })[0]
if ($afterCrash -and $afterCrash.alive) { Pass "and the shell in it is still running" }
else { Fail "crash" "the session died with the window" }
$peek = Request2 $crashPort ('{"cmd":"peek","id":' + $crashId + '}')
if ($peek.data -like "*SURVIVED-THE-CRASH-1357*") { Pass "with its scrollback intact" }
else { Fail "crash" "the scrollback did not survive the window dying" }

# And the next window takes it - attaches, and gets the replay.
$nextWin = New-Conn $crashPort
$nextWin.Writer.WriteLine('{"cmd":"attach","id":' + $crashId + '}')
$replay = Drain2 $nextWin 3000
if ($replay -like "*SURVIVED-THE-CRASH-1357*") { Pass "and a new window attaches and sees what was there" }
else { Fail "crash" "a new window attached but the replay did not carry the old output" }
$nextWin.Client.Close()

# ── agent status: the session variable, report and seen, and the agent's end ──
# docs/agent-status.md. Every shell knows its session from GTERMINAL_SESSION;
# an agent's hooks report through `report`; a window's `seen` turns done
# into idle; and an agent that ends without a word is not left "working".
function Wait-For { param([scriptblock]$ok, [int]$ms = 5000)
  $sw = [Diagnostics.Stopwatch]::StartNew()
  do { if (& $ok) { return $true }; Start-Sleep -Milliseconds 200 } while ($sw.ElapsedMilliseconds -lt $ms)
  $false
}
$agPort = Start-Daemon
$list0 = Request2 $agPort '{"cmd":"list"}'
if ((@($list0.can) -contains "report") -and (@($list0.can) -contains "seen")) { Pass "agent: report and seen are advertised" }
else { Fail "agent-can" "can = $($list0.can -join ',')" }
$agId = (Request2 $agPort '{"cmd":"create","cols":100,"rows":30,"shell":"cmd"}').id
$ag = New-Conn $agPort
$ag.Writer.WriteLine("{""cmd"":""attach"",""id"":$agId}")
$null = Read-Line2 $ag
$ag.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 2
$ag.Writer.WriteLine('{"cmd":"write","data":"echo GTS=[%GTERMINAL_SESSION%]\r"}')
$seenVar = Wait-For { (Request2 $agPort ('{"cmd":"peek","id":' + $agId + '}')).data -like "*GTS=``[$agId``]*" } 8000
if ($seenVar) { Pass "agent: the shell knows its session (GTERMINAL_SESSION=$agId)" }
else { Fail "agent-env" "no GTS=[$agId] in the session's output" }

function Agent-Of { param($id) (Get-Sessions $agPort | Where-Object id -eq $id).agent }
$r = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"working","conversation":"conv-1"}')
$a = Agent-Of $agId
if ($r.ok -and $a.state -eq "working" -and $a.agent -eq "claude" -and $a.conversation -eq "conv-1") { Pass "agent: a report shows in list" }
else { Fail "agent-report" "reply $($r | ConvertTo-Json -Compress); list $($a | ConvertTo-Json -Compress)" }
$null = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"blocked","message":"needs permission for Bash"}')
$null = Request2 $agPort ('{"cmd":"seen","id":' + $agId + '}')
$a = Agent-Of $agId
if ($a.state -eq "blocked" -and $a.message -eq "needs permission for Bash" -and $a.conversation -eq "conv-1") { Pass "agent: seeing a blocked agent leaves it blocked, conversation kept" }
else { Fail "agent-blocked" ($a | ConvertTo-Json -Compress) }
$null = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"done"}')
$doneState = (Agent-Of $agId).state
$null = Request2 $agPort ('{"cmd":"seen","id":' + $agId + '}')
$a = Agent-Of $agId
if ($doneState -eq "done" -and $a.state -eq "idle") { Pass "agent: done becomes idle once seen" }
else { Fail "agent-seen" "after done: $doneState; after seen: $($a.state)" }
$null = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"none"}')
if ($null -eq (Agent-Of $agId)) { Pass "agent: none clears it" } else { Fail "agent-none" "still $((Agent-Of $agId) | ConvertTo-Json -Compress)" }
$bad = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"asleep"}')
$gone = Request2 $agPort '{"cmd":"report","id":99999,"agent":"claude","state":"working"}'
if ($bad.ok -eq $false -and $gone.ok -eq $false -and $null -eq (Agent-Of $agId)) { Pass "agent: an unknown state or session is refused" }
else { Fail "agent-refuse" "bad: $($bad | ConvertTo-Json -Compress); gone: $($gone | ConvertTo-Json -Compress)" }

# The agent's end. A program run at the prompt, with the reporter below it
# (cmd → ping here, as claude → bash → reporter would be): the report names
# the reporter, the daemon watches the shell's child, and when that ends
# the state goes, with nobody reporting it.
$shellPid = (Get-Sessions $agPort | Where-Object id -eq $agId).pid
$ag.Writer.WriteLine('{"cmd":"write","data":"cmd /c ping -n 120 127.0.0.1 >nul\r"}')
$fakeAgent = $null; $reporter = $null
foreach ($i in 1..50) {
  Start-Sleep -Milliseconds 200
  $fakeAgent = Get-CimInstance Win32_Process -Filter "ParentProcessId=$shellPid AND Name='cmd.exe'" | Select-Object -First 1
  if ($fakeAgent) { $reporter = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($fakeAgent.ProcessId) AND Name='PING.EXE'" | Select-Object -First 1 }
  if ($reporter) { break }
}
if (-not $reporter) { Fail "agent-watch" "the stand-in agent never started under shell $shellPid" }
else {
  $r = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"claude","state":"working","pid":' + $reporter.ProcessId + '}')
  if ($r.watching -ne $fakeAgent.ProcessId -or (Agent-Of $agId).state -ne "working") { Fail "agent-watch" "watching $($r.watching), wanted the shell's child $($fakeAgent.ProcessId); state $((Agent-Of $agId).state)" }
  else {
    Pass "agent: the watched process is the shell's child, not the reporter"
    # Ended the way a crash ends it: no SessionEnd, no report.
    Stop-Process -Id $reporter.ProcessId -Force
    $cleared = Wait-For { $null -eq (Agent-Of $agId) } 6000
    if ($cleared) { Pass "agent: the state clears when the agent ends without a word" }
    else { Fail "agent-watch" "still $((Agent-Of $agId) | ConvertTo-Json -Compress) after the agent ended" }
  }
}
# The reporter, as an agent's hook runs it: a hook payload on stdin, from a
# process below the agent. The stand-in agent here is a PowerShell that runs
# it and then stays, as claude does between hooks.
$reporterExe = Join-Path (Split-Path $exe) "gterminal-report.exe"
if (-not (Test-Path $reporterExe)) { Fail "reporter" "not built: $reporterExe (cargo build -p gterminal-core)" }
else {
  $payloadFile = Join-Path $env:TEMP "gterminal-report-payload.json"
  Set-Content $payloadFile '{"hook_event_name":"PermissionRequest","session_id":"conv-9","tool_name":"Bash"}' -NoNewline -Encoding ascii
  $reportLog = Join-Path $env:TEMP "gterminal-report-e2e.log"; Remove-Item $reportLog -ErrorAction SilentlyContinue
  # agent (powershell) → a shell of its own (cmd) → the reporter, as claude → bash → hook.
  $line = "powershell -NoProfile -Command ""`$env:GTERMINAL_REPORT_LOG='$reportLog'; cmd /c '""$reporterExe"" --agent claude < ""$payloadFile""'; Start-Sleep 60""`r"
  $ag.Writer.WriteLine((@{ cmd = "write"; data = $line } | ConvertTo-Json -Compress))
  $reported = Wait-For { (Agent-Of $agId).state -eq "blocked" } 15000
  $a = Agent-Of $agId
  if ($reported -and $a.message -eq "needs permission for Bash" -and $a.conversation -eq "conv-9" -and $a.agent -eq "claude") { Pass "reporter: a hook payload becomes the session's state" }
  else {
    $tail = (Request2 $agPort ('{"cmd":"peek","id":' + $agId + '}')).data; if ($tail.Length -gt 800) { $tail = $tail.Substring($tail.Length - 800) }
    Fail "reporter" "state after the hook: $($a | ConvertTo-Json -Compress)`n  reporter log: $(Get-Content $reportLog -Raw -ErrorAction SilentlyContinue)`n  screen: $tail"
  }

  # It must never cost the agent anything.
  function Time-Reporter { param([hashtable] $envs, [string] $stdin = '{"hook_event_name":"Stop","session_id":"x"}')
    $psi = [Diagnostics.ProcessStartInfo]::new($reporterExe, "--agent claude")
    $psi.UseShellExecute = $false; $psi.RedirectStandardInput = $true; $psi.CreateNoWindow = $true
    $psi.Environment.Remove("GTERMINAL_SESSION") | Out-Null; $psi.Environment.Remove("GTERMINAL_DIR") | Out-Null
    foreach ($k in $envs.Keys) { $psi.Environment[$k] = $envs[$k] }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $pr = [Diagnostics.Process]::Start($psi); $pr.StandardInput.Write($stdin); $pr.StandardInput.Close()
    if (-not $pr.WaitForExit(5000)) { $pr.Kill(); return @{ ms = 99999; code = -1 } }
    @{ ms = $sw.ElapsedMilliseconds; code = $pr.ExitCode }
  }
  $outside = Time-Reporter @{}
  $emptyDir = Join-Path $env:TEMP "gterminal-report-nodaemon"; New-Item -ItemType Directory -Force $emptyDir | Out-Null
  $noDaemon = Time-Reporter @{ GTERMINAL_SESSION = "1"; GTERMINAL_DIR = $emptyDir }
  # A daemon that takes the connection and never answers.
  $mute = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0); $mute.Start()
  $muteDir = Join-Path $env:TEMP "gterminal-report-mute"; New-Item -ItemType Directory -Force $muteDir | Out-Null
  Set-Content (Join-Path $muteDir "daemon.port") $mute.LocalEndpoint.Port
  $silent = Time-Reporter @{ GTERMINAL_SESSION = "1"; GTERMINAL_DIR = $muteDir }
  $garbage = Time-Reporter @{ GTERMINAL_SESSION = "1"; GTERMINAL_DIR = $muteDir } "not json at all"
  $mute.Stop()
  $all = @($outside, $noDaemon, $silent, $garbage)
  if (@($all | Where-Object { $_.code -ne 0 }).Count -eq 0 -and @($all | Where-Object { $_.ms -gt 1500 }).Count -eq 0) {
    Pass "reporter: exits 0 at once outside a session, with no daemon, with a mute one, and on garbage ($(($all | % { "$($_.ms)ms" }) -join ', '))"
  } else { Fail "reporter-budget" ($all | % { "exit $($_.code) in $($_.ms)ms" }) -join '; ' }
}
# Pushed to the window holding the session, at once rather than at its next
# poll; and on attach, so a window reopening on a blocked agent shows it.
$null = Drain2 $ag 300
$null = Request2 $agPort ('{"cmd":"report","id":' + $agId + ',"agent":"codex","state":"blocked","message":"pushed-7731"}')
$pushed = Drain2 $ag 1000
if ($pushed -match '"ev":"agent"' -and $pushed -match 'pushed-7731') { Pass "agent: a change is pushed to the attached window" }
else { Fail "agent-push" "nothing about the agent arrived on the attached connection: $($pushed.Substring(0, [math]::Min(300, $pushed.Length)))" }
$ag2 = New-Conn $agPort
$ag2.Writer.WriteLine("{""cmd"":""attach"",""id"":$agId}")
$onAttach = Drain2 $ag2 1500
if ($onAttach -match '"ev":"agent"' -and $onAttach -match 'pushed-7731') { Pass "agent: and a window attaching is told straight away" }
else { Fail "agent-push" "attaching did not bring the agent's state" }
$ag2.Client.Close()
$ag.Client.Close()
# Exact resume, across a reboot. A program called claude is running when the
# daemon dies; the agent had reported its conversation; the session brought
# back pre-types `claude --resume <that id>`, not `--continue`, which takes
# the newest conversation in the folder - the wrong one when two agents
# shared it.
$fakeDir = Join-Path $env:TEMP "gterminal-fake-claude"; New-Item -ItemType Directory -Force $fakeDir | Out-Null
$fakeClaude = Join-Path $fakeDir "claude.exe"
# Ours to stop: an earlier run that failed part-way may have left one running.
Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -eq $fakeClaude } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Copy-Item "$env:SystemRoot\System32\PING.EXE" $fakeClaude -Force
$rbPort = Start-Daemon
$rbDaemon = $script:daemons[-1]
$rbId = (Request2 $rbPort '{"cmd":"create","cols":100,"rows":30,"shell":"cmd"}').id
$rb = New-Conn $rbPort
$rb.Writer.WriteLine("{""cmd"":""attach"",""id"":$rbId}")
$null = Read-Line2 $rb
$rb.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
Start-Sleep -Seconds 2
$rb.Writer.WriteLine((@{ cmd = "write"; data = "`"$fakeDir\claude.exe`" -n 600 127.0.0.1 >nul`r" } | ConvertTo-Json -Compress))
$null = Wait-For { (Get-Sessions $rbPort | Where-Object id -eq $rbId).running -contains "claude" } 8000
$null = Request2 $rbPort ('{"cmd":"report","id":' + $rbId + ',"agent":"claude","state":"working","conversation":"conv-reboot-5150"}')
$metaFile = "$env:LOCALAPPDATA\GTerminal\sessions\$rbId.json"
$saved = Wait-For { (Test-Path $metaFile) -and ((Get-Content $metaFile -Raw) -match 'conv-reboot-5150') -and ((Get-Content $metaFile -Raw) -match '"running":\[[^\]]*"claude"') } 10000
$rb.Client.Close()
if (-not $saved) { Fail "resume" "the checkpoint never recorded the conversation: $(Get-Content $metaFile -Raw -ErrorAction SilentlyContinue)" }
else {
  # The daemon first, as a reboot takes it: killing the shells first (as
  # Stop-DaemonTree does) gives it a moment to checkpoint "nothing running"
  # over the record of what was, which no reboot does.
  $orphans = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$rbDaemon" | ForEach-Object { $_.ProcessId })
  Stop-Process -Id $rbDaemon -Force
  foreach ($o in $orphans) { taskkill /PID $o /T /F 2>&1 | Out-Null }
  Start-Sleep -Seconds 1
  $rbPort = Start-Daemon
  $rb = New-Conn $rbPort
  $rb.Writer.WriteLine("{""cmd"":""attach"",""id"":$rbId}")
  $null = Read-Line2 $rb 5000
  $rb.Writer.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
  $back = ""
  $null = Wait-For { $script:back += (Drain2 $rb 500); $script:back -match 'claude --resume conv-reboot-5150' } 15000
  if ($back -match 'claude --resume conv-reboot-5150') { Pass "agent: after a reboot the session pre-types claude --resume with the exact conversation" }
  elseif ($back -match 'claude --continue') { Fail "resume" "it pre-typed claude --continue: the conversation id was lost" }
  else { $tailB = $back.Substring([math]::Max(0, $back.Length - 700)); Fail "resume" "nothing was pre-typed after the restart. checkpoint: $(Get-Content $metaFile -Raw -ErrorAction SilentlyContinue)`n  output: $tailB" }
  $rb.Client.Close()
}
Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -eq $fakeClaude } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
# ── the command line: gterminal-cli over this daemon (docs/cli.md) ──
# A session started, named, typed into, read, waited on and killed from a
# prompt, with no window anywhere. Beside the app's exe, as it is built.
$cli = Join-Path (Split-Path $exe -Parent) "gterminal-cli.exe"
if (-not (Test-Path $cli)) { Fail "cli" "not built: $cli" }
else {
  Remove-Item Env:GTERMINAL_DIR -ErrorAction SilentlyContinue
  # Not "Cli": that is an alias of Clear-Item, and aliases win.
  function Gtc { $o = & $cli @args 2>&1 | Out-String; @{ out = $o.TrimEnd(); code = $LASTEXITCODE } }
  $cliPort = Start-Daemon
  $l = Request2 $cliPort '{"cmd":"list"}'
  if ((@($l.can) -contains "name") -and (@($l.can) -contains "subscribe")) { Pass "cli: name and subscribe are advertised" }
  else { Fail "cli-can" "can = $($l.can -join ',')" }
  $cliDir = Join-Path $env:TEMP "gterminal-cli-test"; New-Item -ItemType Directory -Force $cliDir | Out-Null
  $made = Gtc new --cwd $cliDir --name build --shell cmd -- "echo cli-hello-4242"
  $cid = 0
  if ($made.code -eq 0 -and [int]::TryParse($made.out, [ref]$cid)) { Pass "cli: new prints the session's number" }
  else { Fail "cli-new" "exit $($made.code): $($made.out)" }
  $s = Get-Sessions $cliPort | Where-Object id -eq $cid
  if ($s.name -eq "build" -and $s.cwd -like "*gterminal-cli-test*") { Pass "cli: the session has its name and folder" }
  else { Fail "cli-name" "name '$($s.name)' cwd '$($s.cwd)'" }
  # Nobody attached: the daemon answered the shell's opening question, so
  # the command ran with no window ever opening it.
  $ran = Wait-For { (Gtc read build).out -match "cli-hello-4242" } 15000
  if ($ran) { Pass "cli: a headless session runs its command" }
  else { Fail "cli-run" "read: $((Gtc read $cid).out)" }
  $txt = (Gtc read build).out
  if ($txt -notmatch "\x1b") { Pass "cli: read is text, without escape codes" } else { Fail "cli-read-clean" ($txt -replace "\x1b", "<ESC>") }
  $null = Gtc send build "echo second-7777" --enter
  if (Wait-For { (Gtc read build --lines 50).out -match "(?m)^second-7777" } 8000) { Pass "cli: send --enter types and runs it" }
  else { Fail "cli-send" (Gtc read build --lines 50).out }
  $table = (Gtc ls).out
  if ($table -match "(?m)^$cid\s+build\s+detached\s") { Pass "cli: ls lists it by number, name and state" } else { Fail "cli-ls" $table }
  $json = (Gtc ls --json).out | ConvertFrom-Json
  if (@($json | Where-Object { $_.id -eq $cid -and $_.name -eq "build" }).Count -eq 1) { Pass "cli: ls --json is the daemon's list" } else { Fail "cli-ls-json" "$json" }
  # The name is kept with the session, so it outlives the daemon.
  $meta = "$env:LOCALAPPDATA\GTerminal\sessions\$cid.json"
  if (Wait-For { (Test-Path $meta) -and ((Get-Content $meta -Raw) -match '"name":"build"') } 8000) { Pass "cli: the name is checkpointed" }
  else { Fail "cli-name-saved" (Get-Content $meta -Raw -ErrorAction SilentlyContinue) }
  # wait: already there is at once; a change is pushed, not polled for.
  $t = Gtc wait build --state done --timeout 1s
  if ($t.code -eq 2) { Pass "cli: wait times out with 2" } else { Fail "cli-wait-timeout" "exit $($t.code): $($t.out)" }
  $wOut = Join-Path $cliDir "wait.out"
  $w = Start-Process -FilePath $cli -ArgumentList "wait", "build", "--state", "blocked", "--timeout", "30s" -RedirectStandardOutput $wOut -WindowStyle Hidden -PassThru
  Start-Sleep -Milliseconds 800
  # Reported from inside the session, as an agent's script would: it finds
  # its session from GTERMINAL_SESSION, with no --id.
  $r = Gtc send build "$cli report --state blocked --agent claude --message permission" --enter
  if ($w.WaitForExit(5000) -and $w.ExitCode -eq 0 -and (Get-Content $wOut -Raw).Trim() -eq "blocked") { Pass "cli: wait returns when report says blocked" }
  else { if (-not $w.HasExited) { Stop-Process -Id $w.Id -Force }; Fail "cli-wait" "report exit $($r.code) $($r.out); wait exit $($w.ExitCode): $(Get-Content $wOut -Raw -ErrorAction SilentlyContinue)" }
  $now = Gtc wait build --state blocked,done --timeout 1s
  if ($now.code -eq 0 -and $now.out -eq "blocked") { Pass "cli: wait on a state already reached returns at once" } else { Fail "cli-wait-now" "exit $($now.code): $($now.out)" }
  # And it stays: the daemon checks every second whether the agent's
  # process has ended, and the program that reported is not that process.
  Start-Sleep -Milliseconds 2500
  $state = ((Gtc ls --json).out | ConvertFrom-Json | Where-Object id -eq $cid).agent.state
  if ($state -eq "blocked") { Pass "cli: report sets the agent's state, and it stays" } else { Fail "cli-report" "state $state" }
  $w2 = Start-Process -FilePath $cli -ArgumentList "wait", "build", "--state", "done", "--timeout", "30s" -WindowStyle Hidden -PassThru
  Start-Sleep -Milliseconds 800
  $k = Gtc kill build --now
  if ($w2.WaitForExit(5000) -and $w2.ExitCode -eq 3) { Pass "cli: wait ends with 3 when the session is killed" }
  else { if (-not $w2.HasExited) { Stop-Process -Id $w2.Id -Force }; Fail "cli-wait-gone" "kill exit $($k.code) $($k.out); wait exit $($w2.ExitCode)" }
  if (-not (Get-Sessions $cliPort | Where-Object id -eq $cid)) { Pass "cli: kill ends it" } else { Fail "cli-kill" "still listed" }
  # Without --now, kill is the window's close: an undo window first.
  # (The last session went with the kill above, and the daemon with it.)
  $cliPort = Start-Daemon
  $soft = [int](Gtc new --shell cmd).out
  # A wait on it ends when it is closed: nothing in it will get there now.
  $w3 = Start-Process -FilePath $cli -ArgumentList "wait", "$soft", "--timeout", "30s" -WindowStyle Hidden -PassThru
  Start-Sleep -Milliseconds 800
  $once = Gtc kill $soft
  if ($w3.WaitForExit(5000) -and $w3.ExitCode -eq 3) { Pass "cli: wait ends with 3 when the session is closed" }
  else { if (-not $w3.HasExited) { Stop-Process -Id $w3.Id -Force }; Fail "cli-wait-closed" "wait exit $($w3.ExitCode)" }
  $st = ((Gtc ls --json).out | ConvertFrom-Json | Where-Object id -eq $soft)
  if ($once.code -eq 0 -and $once.out -match "reopened" -and $st.expires_ms) { Pass "cli: kill closes into the undo window, and says so" }
  else { Fail "cli-kill-soft" "exit $($once.code): $($once.out); listed $($st | ConvertTo-Json -Compress)" }
  $null = Gtc kill $soft
  if (-not (Get-Sessions $cliPort | Where-Object id -eq $soft)) { Pass "cli: a second kill ends it" } else { Fail "cli-kill-twice" "still listed" }
  $env:GTERMINAL_DIR = Join-Path $cliDir "nothing-here"
  $no = Gtc ls
  Remove-Item Env:GTERMINAL_DIR
  if ($no.code -eq 1 -and $no.out -match "not running") { Pass "cli: with no GTerminal running it says so" } else { Fail "cli-no-daemon" "exit $($no.code): $($no.out)" }

  # ── tasks: a worktree per task (core git.rs, docs/cli.md) ──
  # Started from a real repo, its setup run in it, a change made and read
  # back, finishing refused while that change would be lost, then forced.
  if (-not (Get-Command git -ErrorAction SilentlyContinue)) { Fail "task" "git is not on PATH" }
  else {
    $cliPort = Start-Daemon
    $taskTop = Join-Path $env:TEMP "gterminal-task-test"
    Remove-Item $taskTop -Recurse -Force -ErrorAction SilentlyContinue
    $repoDir = Join-Path $taskTop "app"
    New-Item -ItemType Directory -Force $repoDir | Out-Null
    git -C $repoDir init -q -b main 2>&1 | Out-Null
    git -C $repoDir config user.email t@example.com; git -C $repoDir config user.name t
    Set-Content (Join-Path $repoDir "a.txt") "one"
    git -C $repoDir add . 2>&1 | Out-Null; git -C $repoDir commit -q -m first 2>&1 | Out-Null
    $tk = Gtc task new --cwd $repoDir --name "Try it" --agent shell --setup "echo setup-ran-8181"
    $tid = 0
    $wt = Join-Path $taskTop "app.worktrees\try-it"
    if ($tk.code -eq 0 -and [int]::TryParse($tk.out, [ref]$tid) -and (Test-Path (Join-Path $wt "a.txt"))) { Pass "task: new makes a worktree beside the repo and prints the session" }
    else { Fail "task-new" "exit $($tk.code): $($tk.out)" }
    $br = (git -C $wt rev-parse --abbrev-ref HEAD 2>&1 | Out-String).Trim()
    $ts = Get-Sessions $cliPort | Where-Object id -eq $tid
    if ($br -eq "gt/try-it" -and $ts.name -eq "Try it" -and $ts.cwd -like "*app.worktrees*try-it*") { Pass "task: on its own branch, named, in its worktree" }
    else { Fail "task-where" "branch '$br' name '$($ts.name)' cwd '$($ts.cwd)'" }
    if (Wait-For { (Gtc read $tid).out -match "setup-ran-8181" } 15000) { Pass "task: the setup command runs in it" }
    else { Fail "task-setup" (Gtc read $tid).out }
    $null = Gtc send $tid "Set-Content new.txt task-line-5151" --enter
    if (Wait-For { (Gtc task changes $tid).out -match "new\.txt" } 10000) { Pass "task: changes lists what the agent made" }
    else { Fail "task-changes" (Gtc task changes $tid).out }
    $d = (Gtc task diff $tid new.txt).out
    if ($d -match "\+task-line-5151") { Pass "task: diff shows it" } else { Fail "task-diff" $d }
    $no = Gtc task finish $tid
    if ($no.code -eq 1 -and $no.out -match "not finished" -and (Test-Path $wt) -and (Get-Sessions $cliPort | Where-Object id -eq $tid)) { Pass "task: finish refuses while work would be lost, and ends nothing" }
    else { Fail "task-finish-refused" "exit $($no.code): $($no.out)" }
    $yes = Gtc task finish $tid --force
    $branchLeft = (git -C $repoDir branch --list "gt/try-it" 2>&1 | Out-String).Trim()
    if ($yes.code -eq 0 -and -not (Test-Path $wt) -and -not $branchLeft -and -not (Get-Sessions $cliPort | Where-Object id -eq $tid)) { Pass "task: finish --force ends its session and removes the worktree and branch" }
    else { Fail "task-finish" "exit $($yes.code): $($yes.out); worktree there: $(Test-Path $wt); branch '$branchLeft'" }
    if (Test-Path (Join-Path $repoDir "a.txt")) { Pass "task: the repo itself is untouched" } else { Fail "task-repo" "a.txt is gone" }
    Remove-Item $taskTop -Recurse -Force -ErrorAction SilentlyContinue
  }
}
# ════ cleanup ════
foreach ($d in $script:daemons) {
  if (Get-Process -Id $d -ErrorAction SilentlyContinue) { Stop-DaemonTree $d }
}
Remove-Item "$env:LOCALAPPDATA\GTerminal" -Recurse -Force -ErrorAction SilentlyContinue

if ($failures.Count) {
  $failures | ForEach-Object { Write-Host "FAIL $_" -ForegroundColor Red }
  exit 1
}
"all lifecycle tests passed"
exit 0
