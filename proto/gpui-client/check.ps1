# Functional checks for the prototype's terminal view, against a real daemon
# and the real window: what it drew, read back from GTPROTO_DUMP.
#
#   pwsh proto/gpui-client/check.ps1 -App <gterminal.exe for the daemon> [-Proto <exe>]
#
# Isolated (own LOCALAPPDATA); stops only what it started. Typing goes
# through SendKeys, so the window takes the foreground for a few seconds.
# The clipboard is used for copy/paste and put back afterwards.
param(
  [Parameter(Mandatory)] [string] $App,
  [string] $Proto = (Join-Path $PSScriptRoot "target\release\gterminal-gpui-proto.exe"),
  [string] $Scratch = (Join-Path $env:TEMP "gterm-check-$PID")
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -Namespace Chk -Name W -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int hh, uint f);
[DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
public struct POINT { public int X, Y; }
delegate bool EnumProc(IntPtr h, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
public static IntPtr Find(int pid) {
  IntPtr found = IntPtr.Zero;
  EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
    if (p == pid && IsWindowVisible(h)) { found = h; return false; } return true; }, IntPtr.Zero);
  return found;
}
'@

$App = (Resolve-Path $App).Path; $Proto = (Resolve-Path $Proto).Path
New-Item -ItemType Directory -Force $Scratch | Out-Null
$env:LOCALAPPDATA = $Scratch
$state = Join-Path $Scratch "GTerminal"
$dump = Join-Path $Scratch "screen.json"
$env:GTPROTO_DUMP = $dump

$failed = 0
function Pass($m) { Write-Host "PASS $m" -ForegroundColor Green }
function Fail($m) { Write-Host "FAIL $m" -ForegroundColor Red; $script:failed++ }

function Send-Daemon([string] $json) {
  $port = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
  $tok = (Get-Content (Join-Path $state "daemon.token") -Raw).Trim()
  $c = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $port)
  try {
    $w = [System.IO.StreamWriter]::new($c.GetStream()); $w.NewLine = "`n"; $w.AutoFlush = $true
    $r = [System.IO.StreamReader]::new($c.GetStream())
    $w.WriteLine("{`"token`":`"$tok`"}"); $w.WriteLine($json)
    $r.ReadLine() | ConvertFrom-Json
  } finally { $c.Close() }
}

function Screen { try { Get-Content $dump -Raw | ConvertFrom-Json } catch { $null } }
# Wait for the drawn screen to satisfy a test, up to $ms.
function Wait-Screen([scriptblock] $ok, [int] $ms = 8000) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) {
    $s = Screen
    if ($s -and (& $ok $s)) { return $s }
    Start-Sleep -Milliseconds 100
  }
  Screen
}
function Text($s) { ($s.lines -join "`n") }

# Literal text then Enter. SendKeys reads + ^ % ~ ( ) { } [ ] as commands.
function Type-Line([string] $text) { Keys (([regex]::Replace($text, '[+^%~(){}\[\]]', '{$0}')) + '{ENTER}') }
# SendKeys types into whatever has focus. Windows can refuse to hand focus
# over, and then the keys land in the person's own window - this script once
# typed "cls" into the chat it was launched from. So: never type unless the
# prototype is the foreground window at that moment, and stop the run if it
# is not.
function Keys([string] $k) {
  for ($i = 0; $i -lt 10; $i++) {
    [void][Chk.W]::SetForegroundWindow($script:hwnd)
    Start-Sleep -Milliseconds 100
    if ([Chk.W]::GetForegroundWindow() -eq $script:hwnd) {
      [System.Windows.Forms.SendKeys]::SendWait($k)
      return
    }
  }
  throw "the prototype window would not take focus; not typing '$k' anywhere else"
}
function LParam([int] $x, [int] $y) { [IntPtr](($y -shl 16) -bor ($x -band 0xFFFF)) }
function CellXY($s, [int] $col, [int] $row) {
  @([int]($s.origin_x + ($col + 0.5) * $s.cell_w), [int]($s.origin_y + ($row + 0.5) * $s.cell_h))
}
function Wheel([int] $notches) {
  $s = Screen; $xy = CellXY $s 5 5
  $p = New-Object Chk.W+POINT; $p.X = $xy[0]; $p.Y = $xy[1]
  [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$p)
  $delta = 120 * $notches
  [void][Chk.W]::PostMessage($script:hwnd, 0x20A, [IntPtr]([int]($delta -shl 16)), (LParam $p.X $p.Y))
}

$savedClip = Get-Clipboard -Raw -ErrorAction SilentlyContinue
$started = @()
try {
  Remove-Item $state -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force $state | Out-Null
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  $d = Start-Process -FilePath $App -ArgumentList "--daemon" -WindowStyle Hidden -PassThru; $started += $d.Id
  foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; if (Test-Path (Join-Path $state "daemon.port")) { break } }
  Start-Sleep -Milliseconds 300
  # Nobody answers this session's cursor question before the window does.
  $sid = (Send-Daemon '{"cmd":"create","cols":120,"rows":32,"shell":"cmd"}').id

  $p = Start-Process -FilePath $Proto -ArgumentList "--id", $sid -PassThru; $started += $p.Id
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..100) { Start-Sleep -Milliseconds 100; $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break } }
  if ($script:hwnd -eq [IntPtr]::Zero) { throw "the window never appeared" }
  [void][Chk.W]::SetWindowPos($script:hwnd, [IntPtr]::Zero, 100, 80, 1100, 700, 0x0004)

  # 1. The shell's startup question answered by the terminal itself.
  $s = Wait-Screen { param($s) (Text $s) -match '[A-Z]:\\[^>]*>' }
  if ((Text $s) -match '[A-Z]:\\[^>]*>') { Pass "cmd drew its prompt: the cursor-position query was answered" }
  else { Fail "no prompt drawn - the shell is still waiting on its query`n$(Text $s)" }

  # 2. Typing reaches the shell and its output comes back.
  Type-Line "echo hello-gpui"
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'hello-gpui' }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq 'hello-gpui' }).Count -ge 1) { Pass "typed command ran and its output was drawn" }
  else { Fail "no 'hello-gpui' output line`n$(Text $s)" }

  # 3. Resize: the grid follows the window, and the daemon's pty with it.
  $before = $s.cols
  [void][Chk.W]::SetWindowPos($script:hwnd, [IntPtr]::Zero, 100, 80, 800, 600, 0x0004)
  $s = Wait-Screen { param($s) $s.cols -lt $before }
  Start-Sleep -Milliseconds 500
  $info = @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $sid })[0]
  if ($s.cols -lt $before -and $info.cols -eq $s.cols -and $info.rows -eq $s.rows) {
    Pass "resize: grid $before -> $($s.cols) cols, daemon pty $($info.cols)x$($info.rows)"
  } else { Fail "resize: grid $before -> $($s.cols), daemon says $($info.cols)x$($info.rows)" }
  [void][Chk.W]::SetWindowPos($script:hwnd, [IntPtr]::Zero, 100, 80, 1100, 700, 0x0004)
  Start-Sleep -Milliseconds 500

  # 4. Scrollback: 300 lines, wheel up, see older ones; typing returns.
  Type-Line "cls & for /L %i in (1,1,300) do @echo row-%i"
  $s = Wait-Screen { param($s) (Text $s) -match '(?m)^row-300$' }
  Wheel 10
  $s = Wait-Screen { param($s) $s.display_offset -gt 0 }
  $off = $s.display_offset
  if ($off -gt 0 -and -not ((Text $s) -match '(?m)^row-300$') -and (Text $s) -match '(?m)^row-2\d\d$') {
    Pass "wheel scrolled back $off lines, older rows on screen"
  } else { Fail "scrollback: offset $off`n$(Text $s)" }

  # 5. Selection by drag, copied with Ctrl+Shift+C.
  $row = [array]::IndexOf([string[]]$s.lines, ($s.lines | Where-Object { $_ -match '^row-\d+$' } | Select-Object -First 1))
  $want = $s.lines[$row]
  $a = CellXY $s 0 $row; $b = CellXY $s ($want.Length - 1) $row
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $a[0] $a[1]))
  Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $b[0] $b[1]))
  Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $b[0] $b[1]))
  $s = Wait-Screen { param($s) $s.selection -eq $want } 3000
  if ($s.selection -eq $want) { Pass "drag selected '$want'" } else { Fail "selection is '$($s.selection)', wanted '$want'" }
  Set-Clipboard -Value "nothing-yet"
  Keys "^+c"
  Start-Sleep -Milliseconds 400
  $clip = (Get-Clipboard -Raw)
  if ($clip -eq $want) { Pass "Ctrl+Shift+C copied it" } else { Fail "clipboard has '$clip', wanted '$want'" }

  # 6. Typing scrolls back to the bottom.
  Type-Line "cls"
  $s = Wait-Screen { param($s) $s.display_offset -eq 0 }
  if ($s.display_offset -eq 0) { Pass "typing returned to the bottom" } else { Fail "still scrolled back $($s.display_offset)" }

  # 7. Paste: Ctrl+V types the clipboard.
  Set-Clipboard -Value "echo pasted-ok"
  Keys "^v"
  Keys "{ENTER}"
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1) { Pass "Ctrl+V pasted and ran" } else { Fail "no 'pasted-ok'`n$(Text $s)" }

  # 8. Ctrl+C with nothing selected is ^C, not copy.
  Type-Line "ping -n 30 127.0.0.1"
  Start-Sleep -Seconds 2
  Keys "^c"
  $s = Wait-Screen { param($s) (Text $s) -match '\^C|Control-C' } 5000
  if ((Text $s) -match '\^C|Control-C') { Pass "Ctrl+C with no selection interrupted the program" } else { Fail "ping not interrupted`n$(Text $s)" }
} finally {
  foreach ($id in $started) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
  if ($null -ne $savedClip) { Set-Clipboard -Value $savedClip }
}
if ($failed) { Write-Host "`n$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host "`nall prototype checks passed" -ForegroundColor Green
