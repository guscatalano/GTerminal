# Functional checks for the prototype's terminal view, against a real daemon
# and the real window: what it drew, read back from GTPROTO_DUMP.
#
#   pwsh proto/gpui-client/check.ps1 -App <gterminal.exe for the daemon> [-Proto <exe>]
#
# Isolated (own LOCALAPPDATA); stops only what it started. Keys and clicks
# are posted to the prototype's own window and never touch the foreground,
# so nothing can be typed anywhere else.
# The clipboard is used for copy/paste and put back afterwards.
param(
  [Parameter(Mandatory)] [string] $App,
  [string] $Proto = (Join-Path $PSScriptRoot "target\release\gterminal-gpui-proto.exe"),
  [string] $Scratch = (Join-Path $env:TEMP "gterm-check-$PID")
)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace Chk -Name W -MemberDefinition @'
// PostMessageW: the default (ANSI) PostMessage pushes WM_CHAR through the
// ANSI code page, which cut every character above U+00FF to its low byte.
[DllImport("user32.dll", EntryPoint = "PostMessageW")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
[DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW")] static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr result);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int hh, uint f);
[DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
public struct POINT { public int X, Y; }
delegate bool EnumProc(IntPtr h, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
public static IntPtr[] FindAll(int pid) {
  var all = new System.Collections.Generic.List<IntPtr>();
  EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
    if (p == pid && IsWindowVisible(h)) all.Add(h); return true; }, IntPtr.Zero);
  return all.ToArray();
}
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
[StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int cb; public RECT mon, work; public uint flags; }
[DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] static extern bool IsWindow(IntPtr h);
[DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
public static string ClientSize(IntPtr h) { RECT r; GetClientRect(h, out r); return r.R + "x" + r.B; }
public static bool InClient(IntPtr h, int x, int y) { RECT r; GetClientRect(h, out r); return x >= 0 && y >= 0 && x < r.R && y < r.B; }
public static int ClientH(IntPtr h) { RECT r; GetClientRect(h, out r); return r.B; }
public static int ClientW(IntPtr h) { RECT r; GetClientRect(h, out r); return r.R; }
public static bool Alive(IntPtr h) { return IsWindow(h); }
// How far below the window's top its client area starts: a Windows caption's height, or about nothing.
public static int TopGap(IntPtr h) { RECT r; GetWindowRect(h, out r); POINT p = new POINT(); ClientToScreen(h, ref p); return p.Y - r.T; }
[DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint f);
[DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr m, ref MONITORINFO i);
// Full screen: the window is exactly its monitor, taskbar included.
public static bool CoversMonitor(IntPtr h) {
  RECT r; if (!GetWindowRect(h, out r)) return false;
  var i = new MONITORINFO(); i.cb = Marshal.SizeOf(i);
  if (!GetMonitorInfo(MonitorFromWindow(h, 2), ref i)) return false;
  return r.L <= i.mon.L && r.T <= i.mon.T && r.R >= i.mon.R && r.B >= i.mon.B;
}
public static IntPtr Find(int pid) {
  IntPtr found = IntPtr.Zero;
  EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
    if (p == pid && IsWindowVisible(h)) { found = h; return false; } return true; }, IntPtr.Zero);
  return found;
}
[DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
[DllImport("user32.dll", SetLastError = true)] static extern bool AttachThreadInput(uint a, uint b, bool attach);
// What the last chords did, for a check that saw one lose its modifiers.
public static System.Collections.Generic.List<string> ChordLog = new System.Collections.Generic.List<string>();
[DllImport("user32.dll")] static extern bool GetKeyboardState(byte[] s);
[DllImport("user32.dll")] static extern bool SetKeyboardState(byte[] s);
[DllImport("user32.dll")] static extern uint MapVirtualKey(uint c, uint t);
[DllImport("user32.dll")] static extern short VkKeyScan(char c);
// A key, with modifiers, posted to the window - never typed into whatever
// has focus. gpui reads modifiers from its thread's keyboard state, so that
// state says they are held while the key's messages are posted, and is put
// back after. Only the window's own thread is touched.
// Key repeats for the next chord, as a held key sends them.
static int Repeats = 0;
public static void ChordHeld(IntPtr h, uint vk, uint[] mods, int repeats) { Repeats = repeats; try { Chord(h, vk, mods); } finally { Repeats = 0; } }
public static void Chord(IntPtr h, uint vk, uint[] mods) {
  uint pid; uint target = GetWindowThreadProcessId(h, out pid); uint me = GetCurrentThreadId();
  bool attached = AttachThreadInput(me, target, true);
  int attachErr = attached ? 0 : Marshal.GetLastWin32Error();
  try {
    var saved = new byte[256]; GetKeyboardState(saved);
    var st = (byte[])saved.Clone(); foreach (var m in mods) st[m] = 0x80; SetKeyboardState(st);
    // With Alt held (and not Ctrl) Windows sends the system forms, with the
    // context bit (29) set: that is what a real Alt+C looks like.
    bool alt = System.Array.IndexOf(mods, 0x12u) >= 0 && System.Array.IndexOf(mods, 0x11u) < 0;
    uint down = alt ? 0x0104u : 0x0100u, up = alt ? 0x0105u : 0x0101u, ctx = alt ? 0x20000000u : 0u;
    foreach (var m in mods) PostMessage(h, m == 0x12u ? down : 0x0100u, new IntPtr(m), new IntPtr(unchecked((int)(1 | (MapVirtualKey(m, 0) << 16) | (m == 0x12u ? ctx : 0u)))));
    uint scan = MapVirtualKey(vk, 0);
    // The arrows and their block (Insert, Delete, Home, End, PageUp/Down)
    // are extended keys, flagged in bit 24. Without it they are the numpad's
    // keys, and Alt with numpad 4 is the Alt code for char 4: Alt+Left
    // typed a diamond into the shell.
    bool extended = (vk >= 0x21 && vk <= 0x28) || vk == 0x2D || vk == 0x2E;
    uint ext = extended ? 0x01000000u : 0u;
    PostMessage(h, down, new IntPtr(vk), new IntPtr(unchecked((int)(1 | (scan << 16) | ctx | ext))));
    for (int r = 0; r < Repeats; r++) PostMessage(h, down, new IntPtr(vk), new IntPtr(unchecked((int)(1 | (scan << 16) | ctx | ext | 0x40000000u))));
    PostMessage(h, up, new IntPtr(vk), new IntPtr(unchecked((int)(1 | (scan << 16) | ctx | ext | 0xC0000000u))));
    // The modifiers are only held while the keyboard state says so, and the
    // window reads that state when it gets to the key, not when it was
    // posted. Right after a start it is busy for longer than a fixed 20 ms,
    // and a Ctrl+4 arrived as a plain 4 and was typed into the shell. So
    // wait for the window to have read them. A sent message is answered
    // when the window next asks for a message - before it is handed the
    // posted ones waiting - so one answer only says it pumped, and the key
    // could still be in the queue (a Ctrl+Shift+M was read as a plain m
    // that way). Three answers in a row mean it has come back for more
    // after taking the key and its release.
    IntPtr res;
    for (int i = 0; i < 3; i++) { SendMessageTimeout(h, 0, IntPtr.Zero, IntPtr.Zero, 0x0002, 3000, out res); System.Threading.Thread.Sleep(15); }
    foreach (var m in mods) PostMessage(h, m == 0x12u ? up : 0x0101u, new IntPtr(m), new IntPtr(unchecked((int)(1 | (MapVirtualKey(m, 0) << 16) | 0xC0000000u))));
    SetKeyboardState(saved);
    ChordLog.Add(string.Format("vk {0:X} mods {1} attached {2} err {3}", vk, string.Join("+", System.Array.ConvertAll(mods, x => x.ToString("X"))), attached, attachErr));
    if (ChordLog.Count > 40) ChordLog.RemoveAt(0);
  } finally { AttachThreadInput(me, target, false); }
}
// Characters as text input delivers them - the emoji panel, an IME's
// committed text, a dead key's result: WM_CHAR, one per UTF-16 unit, so
// an emoji arrives as its surrogate pair.
public static void Chars(IntPtr h, string s) { foreach (char c in s) PostMessage(h, 0x0102, new IntPtr(c), new IntPtr(1)); }
// Text as key presses: gpui takes text only from a key down its own
// TranslateMessage turns into characters (bare WM_CHAR is ignored).
public static void Text(IntPtr h, string s) {
  foreach (char c in s) {
    short k = VkKeyScan(c); if (k == -1) continue;
    var mods = new System.Collections.Generic.List<uint>();
    if ((k & 0x100) != 0) mods.Add(0x10); if ((k & 0x200) != 0) mods.Add(0x11); if ((k & 0x400) != 0) mods.Add(0x12);
    Chord(h, (uint)(k & 0xff), mods.ToArray());
  }
}
'@ -ReferencedAssemblies System.Threading.Thread, System.Collections

$App = (Resolve-Path $App).Path; $Proto = (Resolve-Path $Proto).Path
New-Item -ItemType Directory -Force $Scratch | Out-Null
$env:LOCALAPPDATA = $Scratch
$state = Join-Path $Scratch "GTerminal"
$dump = Join-Path $Scratch "screen.json"
$env:GTPROTO_DUMP = $dump
# A clicked link is logged, never opened: no check puts a browser on the desktop.
$env:GTPROTO_NO_OPEN = "1"
# Exports go here rather than through Windows' save dialog.
$exportDir = Join-Path $Scratch "exports"
$env:GTPROTO_EXPORT_DIR = $exportDir
# Likewise a toast: logged, never shown.
$env:GTPROTO_NO_TOAST = "1"
# The first-run offers (a dialog over the window, a bubble under the
# shortcuts button) would sit over every check's first window: off, but in
# #36, which tests them.
$env:GTPROTO_NO_FIRSTRUN = "1"
# The update check reads a release list from a file instead of GitHub, so
# no check reaches the network: none newer, but in #37.
New-Item -ItemType Directory -Force $Scratch | Out-Null
$noReleases = Join-Path $Scratch "releases-none.json"
Set-Content $noReleases '[]'
$env:GTPROTO_RELEASES = $noReleases
# No tray icon for the windows the checks open (one stays in the user's
# tray, until hovered, for each window killed) except #27's, which tests it
# and quits through it. And a summoned window is shown without taking the
# keyboard from whatever the user is typing into.
$env:GTPROTO_NO_TRAY = "1"
$env:GTPROTO_NO_FOREGROUND = "1"
Add-Type -Namespace Chk -Name M -MemberDefinition @"
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
// The summon window of one process: message-only windows hang off HWND_MESSAGE (-3).
public static IntPtr Summon(int pid) {
  IntPtr h = IntPtr.Zero;
  while ((h = FindWindowEx(new IntPtr(-3), h, "GTProtoSummon", null)) != IntPtr.Zero) { uint p; GetWindowThreadProcessId(h, out p); if (p == pid) return h; }
  return IntPtr.Zero;
}
"@
# Each mouse move's finding, logged: #19 reads hover from there (see there).
$env:GTPROTO_TRACE_MOVES = "1"
$env:GTPROTO_TRACE_KEYS = "1"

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

# Literal text then Enter, posted to the window.
function Type-Line([string] $text) { [Chk.W]::Text($script:hwnd, $text); Press 0x0D }
function Press([uint32] $vk, [uint32[]] $mods = @()) { [Chk.W]::Chord($script:hwnd, $vk, $mods) }
function LParam([int] $x, [int] $y) { [IntPtr](($y -shl 16) -bor ($x -band 0xFFFF)) }
# A point inside a cell, `` of the way across it. A selection takes a cell
# once the pointer is past its middle (as Windows Terminal does), so aiming
# at the exact middle is a coin toss decided by pixel rounding: it happened
# to land past it at 200% scaling and short of it at 100%.
function CellXY($s, [int] $col, [int] $row, [double] $at = 0.5) {
  @([int]($s.origin_x + ($col + $at) * $s.cell_w), [int]($s.origin_y + ($row + 0.5) * $s.cell_h))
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
  $a = CellXY $s 0 $row 0.25; $b = CellXY $s ($want.Length - 1) $row 0.75
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $a[0] $a[1]))
  Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $b[0] $b[1]))
  Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $b[0] $b[1]))
  $s = Wait-Screen { param($s) $s.selection -eq $want } 3000
  if ($s.selection -eq $want) { Pass "drag selected '$want'" } else { Fail "selection is '$($s.selection)', wanted '$want'" }
  Set-Clipboard -Value "nothing-yet"
  Press 0x43 @(0x11, 0x10)   # Ctrl+Shift+C
  Start-Sleep -Milliseconds 400
  $clip = (Get-Clipboard -Raw)
  if ($clip -eq $want) { Pass "Ctrl+Shift+C copied it" } else { Fail "clipboard has '$clip', wanted '$want'" }

  # 6. Typing scrolls back to the bottom.
  Type-Line "cls"
  $s = Wait-Screen { param($s) $s.display_offset -eq 0 }
  if ($s.display_offset -eq 0) { Pass "typing returned to the bottom" } else { Fail "still scrolled back $($s.display_offset)" }

  # 7. Paste: Ctrl+V types the clipboard.
  Set-Clipboard -Value "echo pasted-ok"
  Press 0x56 @(0x11)         # Ctrl+V
  Press 0x0D
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1) { Pass "Ctrl+V pasted and ran" } else { Fail "no 'pasted-ok'`n$(Text $s)" }

  # 8. Ctrl+C with nothing selected is ^C, not copy.
  Type-Line "ping -n 30 127.0.0.1"
  Start-Sleep -Seconds 2
  Press 0x43 @(0x11)         # Ctrl+C
  $s = Wait-Screen { param($s) (Text $s) -match '\^C|Control-C' } 5000
  if ((Text $s) -match '\^C|Control-C') { Pass "Ctrl+C with no selection interrupted the program" } else { Fail "ping not interrupted`n$(Text $s)" }

  # 9. Text that does not come from a plain key press - the emoji panel, an
  # IME's committed text, a dead key's result - reaches the shell. Before the
  # view registered a text input handler, gpui dropped all of it.
  Type-Line "cls"
  Start-Sleep -Milliseconds 500
  [Chk.W]::Text($script:hwnd, "echo ")
  $intl = "caf" + [char]0xE9 + " " + [char]0x4E2D + [char]0x6587 + " " + [char]::ConvertFromUtf32(0x1F600)
  [Chk.W]::Chars($script:hwnd, $intl)
  Press 0x0D
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq $intl }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq $intl }).Count -ge 1) { Pass "text input reached the shell: $intl" }
  else { Fail "non-ASCII text input did not arrive
$(Text $s)" }

  # 10. A screen reader can find the terminal and read what it shows, and
  # sees the tabs as a tab list. Read through UI Automation, as Narrator and
  # NVDA do: nothing is typed or clicked, and connecting is what switches the
  # app's accessibility tree on.
  Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
  $A = [System.Windows.Automation.AutomationElement]
  $root = $A::FromHandle($script:hwnd)
  $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
  $termEl = $null; $tabs = @()
  foreach ($e in $all) {
    $c = $e.Current
    if ($c.Name -eq 'Terminal') { $termEl = $e }
    if ($c.ControlType -eq [System.Windows.Automation.ControlType]::TabItem) { $tabs += $c.Name }
  }
  $heard = ''
  if ($termEl) {
    $vp = $null
    foreach ($i in 1..30) {
      if ($termEl.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$vp)) { $heard = $vp.Current.Value }
      if ($heard -match [regex]::Escape($intl)) { break }
      Start-Sleep -Milliseconds 200
    }
  }
  if (-not $termEl) { Fail "no element named 'Terminal' in the accessibility tree ( $($all.Count) elements)" }
  elseif ($heard -notmatch [regex]::Escape($intl)) { Fail "the terminal's accessible text lacks what is on screen: '$heard'" }
  elseif ($tabs.Count -lt 1) { Fail "no tab items in the accessibility tree" }
  else { Pass "screen reader: terminal text readable, $($tabs.Count) tab(s): $($tabs -join ', ')" }
  # 11. Over a full-screen program, plain Ctrl+V is the program's (vim's
  # visual block, readline's quoted insert) - only Ctrl+Shift+V pastes.
  # PowerShell stands in for vim: it switches to the alternate screen and
  # reads a line, so whatever arrives is printed back once it leaves.
  Set-Clipboard -Value "from-clipboard"
  Type-Line ('powershell -nop -c "[Console]::Write([char]27+''[?1049h''); $l = [Console]::ReadLine(); [Console]::Write([char]27+''[?1049l''); (''go''+''t['') + $l + '']''"')
  $s = Wait-Screen { param($s) $s.alternate } 8000
  if (-not $s.alternate) { Fail "the stand-in full-screen program never switched to the alternate screen" }
  else {
    Press 0x56 @(0x11)          # Ctrl+V: the program's, not a paste
    Start-Sleep -Milliseconds 300
    Press 0x56 @(0x11, 0x10)    # Ctrl+Shift+V: always a paste
    Start-Sleep -Milliseconds 300
    Press 0x0D
    $s = Wait-Screen { param($s) -not $s.alternate -and ((Text $s) -match 'got\[') } 8000
    $got = [regex]::Match((Text $s), 'got\[([^\]]*)\]').Groups[1].Value
    # cmd's console turns the Ctrl+V the program got (^V) into nothing or a
    # control character; either way the clipboard must arrive exactly once.
    $times = ([regex]::Matches($got, 'from-clipboard')).Count
    if ($times -eq 1) { Pass "full-screen program: Ctrl+V left to it, Ctrl+Shift+V pasted once" }
    else { Fail "full-screen program received '$got' (clipboard $times time(s), wanted once)" }
  }

  # 12. Closing from the keyboard takes Ctrl+Shift+W twice within 2s; the
  # first press only marks the tab, and the mark wears off.
  function Tab-Names {
    $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
    # No window is no tabs: closing the last tab closes it, which is a failure
    # here to report, not a crash of the check.
    try { @($A::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond) | ForEach-Object { $_.Current.Name }) } catch { @() }
  }
  function Wait-Tabs([scriptblock] $ok, [int] $ms = 3000) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    do { $names = Tab-Names; if (& $ok $names) { return ,$names }; Start-Sleep -Milliseconds 100 } while ($t.ElapsedMilliseconds -lt $ms)
    return ,$names
  }
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  $names = Wait-Tabs { param($n) $n.Count -eq 2 } 8000
  if ($names.Count -ne 2) { Fail "Ctrl+Shift+T: wanted 2 tabs, have $($names.Count)" }
  else {
    Press 0x57 @(0x11, 0x10)  # Ctrl+Shift+W, once
    $names = Wait-Tabs { param($n) @($n | Where-Object { $_ -match 'again to close' }).Count -eq 1 }
    $marked = @($names | Where-Object { $_ -match 'again to close' }).Count -eq 1
    Start-Sleep -Milliseconds 2300
    $names = Tab-Names
    $cleared = $names.Count -eq 2 -and @($names | Where-Object { $_ -match 'again to close' }).Count -eq 0
    Press 0x57 @(0x11, 0x10)  # once more: arms again, does not close
    Start-Sleep -Milliseconds 400
    $stillTwo = (Tab-Names).Count -eq 2
    Press 0x57 @(0x11, 0x10)  # the second press inside the window
    $names = Wait-Tabs { param($n) $n.Count -eq 1 }
    if (-not $marked) { Fail "one Ctrl+Shift+W did not mark the tab: $($names -join ', ')" }
    elseif (-not $cleared) { Fail "the mark did not wear off, or the tab closed: $((Tab-Names) -join ', ')" }
    elseif (-not $stillTwo) { Fail "a press after the window ran out closed the tab" }
    elseif ($names.Count -ne 1) { Fail "two presses did not close the tab: $($names -join ', ')" }
    else { Pass "Ctrl+Shift+W: one press marks the tab and wears off, two close it" }
  }
  # 13. F11 is full screen with nothing but the terminal: the tab strip goes,
  # and comes back with the window's size on the second press. Kept short -
  # it covers the monitor while it lasts.
  Press 0x7A                  # F11
  $t = [Diagnostics.Stopwatch]::StartNew()
  do { Start-Sleep -Milliseconds 100; $full = [Chk.W]::CoversMonitor($script:hwnd) } until ($full -or $t.ElapsedMilliseconds -gt 3000)
  $stripGone = (Tab-Names).Count -eq 0
  Press 0x7A
  $t = [Diagnostics.Stopwatch]::StartNew()
  do { Start-Sleep -Milliseconds 100; $back = -not [Chk.W]::CoversMonitor($script:hwnd) } until ($back -or $t.ElapsedMilliseconds -gt 3000)
  $names = Wait-Tabs { param($n) $n.Count -ge 1 }
  if (-not $full) { Fail "F11 did not make the window full screen" }
  elseif (-not $stripGone) { Fail "F11 left the tab strip showing" }
  elseif (-not $back -or $names.Count -lt 1) { Fail "a second F11 did not restore the window and its tabs" }
  else { Pass "F11: full screen without the tab strip, and back" }

  # 14. Ctrl+Shift+N opens another window on a session of its own; closing
  # it leaves this one running.
  Press 0x4E @(0x11, 0x10)    # Ctrl+Shift+N
  $t = [Diagnostics.Stopwatch]::StartNew()
  do { Start-Sleep -Milliseconds 100; $wins = [Chk.W]::FindAll($p.Id) } until ($wins.Count -ge 2 -or $t.ElapsedMilliseconds -gt 8000)
  if ($wins.Count -lt 2) { Fail "Ctrl+Shift+N opened no second window" }
  else {
    $second = $wins | Where-Object { $_ -ne $script:hwnd } | Select-Object -First 1
    $secondTabs = 0
    $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
    foreach ($i in 1..30) { try { $secondTabs = @($A::FromHandle($second).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)).Count } catch {}; if ($secondTabs -ge 1) { break }; Start-Sleep -Milliseconds 200 }
    [void][Chk.W]::PostMessage($second, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)   # WM_CLOSE
    $t = [Diagnostics.Stopwatch]::StartNew()
    do { Start-Sleep -Milliseconds 100; $wins = [Chk.W]::FindAll($p.Id) } until ($wins.Count -le 1 -or $t.ElapsedMilliseconds -gt 5000)
    $alive = -not $p.HasExited -and $wins.Count -eq 1 -and $wins[0] -eq $script:hwnd
    if ($secondTabs -lt 1) { Fail "the second window has no tab" }
    elseif (-not $alive) { Fail "closing the second window took the first with it (exited: $($p.HasExited), windows: $($wins.Count))" }
    else {
      Type-Line "echo still-here"
      $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'still-here' }).Count -ge 1 }
      if (@($s.lines | Where-Object { $_ -eq 'still-here' }).Count -ge 1) { Pass "Ctrl+Shift+N: a second window with its own tab; closing it left this one working" }
      else { Fail "after the second window closed, this one stopped answering" }
    }
  }

  # 15. Prompt to prompt (Ctrl+Shift+Up/Down) and back through failures
  # (Ctrl+Shift+E), from the shell's command marks - in PowerShell, since
  # cmd's marks carry no exit code, so it has no failures to walk.
  # 13,000 lines between the two failures push the history
  # past what it keeps, so the first failure is trimmed away and every row
  # number has to have survived the trimming for the jumps to land.
  # The dump file is per process; this window takes it over.
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  Remove-Item $dump -ErrorAction SilentlyContinue
  $psid = (Send-Daemon '{"cmd":"create","cols":120,"rows":32,"shell":"powershell"}').id
  $p = Start-Process -FilePath $Proto -ArgumentList "--id", $psid -PassThru; $started += $p.Id
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..100) { Start-Sleep -Milliseconds 100; $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break } }
  $s = Wait-Screen { param($s) (Text $s) -match 'PS [A-Z]:\\[^>]*>' } 20000
  if (-not ((Text $s) -match 'PS [A-Z]:\\[^>]*>')) { Fail "PowerShell never drew its prompt`n$(Text $s)" }
  else {
    Type-Line "cmd /c exit 3"
    Type-Line '1..13000 | % { "fill $_" }'
    Type-Line "cmd /c exit 4"
    Type-Line '1..300 | % { "tail $_" }'
    Type-Line ('"done-" + "marker"')
    $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'done-marker' }).Count -ge 1 } 90000
    $top = { param($s) "$($s.lines[0])" }
    Press 0x45 @(0x11, 0x10)    # Ctrl+Shift+E
    $s = Wait-Screen { param($s) (& $top $s) -match 'exit 4' } 3000
    $failTop = & $top $s
    Press 0x45 @(0x11, 0x10)    # again: the exit 3 is trimmed away, so it wraps to the same one
    Start-Sleep -Milliseconds 400; $s = Screen
    $wrapTop = & $top $s
    Press 0x26 @(0x11, 0x10)    # Ctrl+Shift+Up: nothing above - that prompt went with the history
    Start-Sleep -Milliseconds 400; $s = Screen
    $upTop = & $top $s
    Press 0x28 @(0x11, 0x10)    # Ctrl+Shift+Down: the 300-line command
    $s = Wait-Screen { param($s) (& $top $s) -match '1\.\.300' } 3000
    $downTop = & $top $s
    Press 0x28 @(0x11, 0x10)    # Down again: the last prompt is in the live view, so that is where it stops
    $s = Wait-Screen { param($s) $s.display_offset -eq 0 } 3000
    $down2Top = & $top $s; $down2Live = $s.display_offset -eq 0
    Press 0x26 @(0x11, 0x10)    # and Up: back to the 300-line one
    $s = Wait-Screen { param($s) (& $top $s) -match '1\.\.300' } 3000
    $backTop = & $top $s
    if ($failTop -notmatch 'exit 4') { Fail "Ctrl+Shift+E: top row is '$failTop', wanted the 'exit 4' prompt" }
    elseif ($wrapTop -notmatch 'exit 4') { Fail "Ctrl+Shift+E again: top row is '$wrapTop', wanted the 'exit 4' prompt once more" }
    elseif ($upTop -notmatch 'exit 4') { Fail "Ctrl+Shift+Up with no prompt left above moved to '$upTop'" }
    elseif ($downTop -notmatch '1\.\.300') { Fail "Ctrl+Shift+Down: top row is '$downTop', wanted the 300-line command's prompt" }
    elseif (-not $down2Live) { Fail "Ctrl+Shift+Down toward the last prompt stopped short of the live view at '$down2Top'" }
    elseif ($backTop -notmatch '1\.\.300') { Fail "Ctrl+Shift+Up: top row is '$backTop', wanted the 300-line command's prompt" }
    else { Pass "command marks: Ctrl+Shift+E, Up and Down land on the right prompts after 13,000 lines trimmed the history" }

    # 16. Find (Ctrl+Shift+F), in the same window, its history now full.
    # Two lines carry the needle, 400 lines apart; the commands that print
    # them build it from pieces so their echo is not a match. Typing finds
    # the newer one; Enter goes up to the older, scrolled into view, and
    # wraps back; case is ignored until Alt+C; Esc closes and returns to
    # the live view, and nothing typed into the bar reached the shell.
    Press 0x4C @(0x11)          # Ctrl+L: a clean screen to read
    Type-Line '"nee" + "dle-7 first"'
    Type-Line '1..400 | % { "pad $_" }'
    Type-Line '"nee" + "dle-7 second"'
    Type-Line '1..5 | % { "after $_" }'
    $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'after 5' }).Count -ge 1 } 20000
    $rowText = { param($s) if ($s.find -and @($s.find.current).Count -gt 0) { "$($s.lines[$s.find.current[0][0]])" } else { "" } }
    Press 0x46 @(0x11, 0x10)    # Ctrl+Shift+F
    $s = Wait-Screen { param($s) $null -ne $s.find } 3000
    $opened = $null -ne $s.find
    [Chk.W]::Text($script:hwnd, "needle-7")
    $s = Wait-Screen { param($s) $s.find.status -eq '2 of 2' } 3000
    $typed = $s.find.status; $typedRow = & $rowText $s
    Press 0x0D                  # Enter: up to the older one
    $s = Wait-Screen { param($s) $s.find.status -eq '1 of 2' } 3000
    $olderStatus = $s.find.status; $olderRow = & $rowText $s; $olderOffset = $s.display_offset
    Press 0x0D                  # and again: wraps to the newest
    $s = Wait-Screen { param($s) $s.find.status -eq '2 of 2' } 3000
    $wrapStatus = $s.find.status
    foreach ($i in 1..8) { Press 0x08 }   # Backspace it all
    [Chk.W]::Text($script:hwnd, "NEEDLE-7")
    $s = Wait-Screen { param($s) $s.find.query -eq 'NEEDLE-7' -and $s.find.status -eq '2 of 2' } 3000
    $upperStatus = $s.find.status
    Press 0x43 @(0x12)          # Alt+C: match case
    $s = Wait-Screen { param($s) $s.find.case -eq $true } 3000
    $caseStatus = $s.find.status
    Press 0x1B                  # Esc
    $s = Wait-Screen { param($s) $null -eq $s.find -and $s.display_offset -eq 0 } 3000
    $closed = $null -eq $s.find -and $s.display_offset -eq 0
    $prompt = "$(@($s.lines | Where-Object { $_ -match '^PS [A-Z]:\\' })[-1])"
    if (-not $opened) { Fail "Ctrl+Shift+F did not open the find bar" }
    elseif ($typed -ne '2 of 2' -or $typedRow -notmatch 'needle-7 second') { Fail "typing found '$typed' on '$typedRow', wanted 2 of 2 on 'needle-7 second'" }
    elseif ($olderStatus -ne '1 of 2' -or $olderRow -notmatch 'needle-7 first' -or $olderOffset -le 0) { Fail "Enter found '$olderStatus' on '$olderRow' at offset $olderOffset, wanted 1 of 2 on 'needle-7 first', scrolled back" }
    elseif ($wrapStatus -ne '2 of 2') { Fail "Enter past the oldest gave '$wrapStatus', wanted it to wrap to 2 of 2" }
    elseif ($upperStatus -ne '2 of 2') { Fail "NEEDLE-7 with match case off found '$upperStatus', wanted 2 of 2" }
    elseif ($caseStatus -ne 'no matches') { Fail "with Alt+C on, NEEDLE-7 found '$caseStatus', wanted no matches" }
    elseif (-not $closed) { Fail "Esc left the bar open or the view scrolled back" }
    elseif ($prompt -match 'needle|NEEDLE') { Fail "the shell got what was typed into the bar: '$prompt'" }
    else { Pass "find: typing, Enter up and around, case, and Esc, over a full history" }
  }

  # 17. Restore on start. Every window closed - which detaches, so the
  # shells live on - and a start with no --id brings back what the app
  # would: not a tab that was closed (it is in its grace window, so this
  # turns the grace on and closes one), and in the saved tab order, written
  # here backwards so age order cannot pass for it. Then the order file
  # has the window's tabs in it.
  foreach ($id in $started | Where-Object { $_ -ne $d.Id }) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }   # the windows, not the daemon
  Start-Sleep -Milliseconds 800
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  $closedId = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  $null = Send-Daemon ('{"cmd":"kill","id":' + $closedId + '}')
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  $listed = @((Send-Daemon '{"cmd":"list"}').sessions)
  $want = @($listed | Where-Object { -not $_.expires_ms -and -not $_.attached } | ForEach-Object { [int]$_.id } | Sort-Object -Descending)
  $closing = @($listed | Where-Object { $_.expires_ms } | ForEach-Object { [int]$_.id })
  $orderFile = Join-Path $env:LOCALAPPDATA "GTerminal\gpui-ui.json"
  Set-Content $orderFile (@{ order = $want } | ConvertTo-Json -Compress)
  $trace = Join-Path $Scratch "trace-restore.log"; Remove-Item $trace -ErrorAction SilentlyContinue
  $env:GTPROTO_TRACE = $trace
  $p = Start-Process -FilePath $Proto -PassThru; $started += $p.Id
  $env:GTPROTO_TRACE = $null
  $opened = $null
  foreach ($i in 1..100) {
    Start-Sleep -Milliseconds 100
    $line = Get-Content $trace -ErrorAction SilentlyContinue | Where-Object { $_ -match 'window open, tabs \[(.*)\]' } | Select-Object -First 1
    if ($line) { $opened = @($Matches[1] -split ',\s*' | Where-Object { $_ } | ForEach-Object { [int]$_ }); break }
  }
  $saved = @((Get-Content $orderFile -Raw | ConvertFrom-Json).order)
  if ($closing -notcontains $closedId) { Fail "restore: the closed session $closedId is not in its grace window: $($listed | ConvertTo-Json -Compress)" }
  elseif ($want.Count -lt 2) { Fail "restore: wanted at least two sessions to order, the daemon had $($listed.Count): $($listed | ConvertTo-Json -Compress)" }
  elseif ($null -eq $opened) { Fail "restore: the window never said which tabs it opened`n$(Get-Content $trace -Raw -ErrorAction SilentlyContinue)" }
  elseif (($opened -join ',') -ne ($want -join ',')) { Fail "restore: opened tabs [$($opened -join ',')], wanted [$($want -join ',')] (closing: [$($closing -join ',')])" }
  elseif (($saved -join ',') -ne ($want -join ',')) { Fail "restore: the order file says [$($saved -join ',')] after opening, wanted [$($want -join ',')]" }
  else { Pass "restore on start: $($want.Count) sessions back in the saved order, the closed one left closed" }

  # 18. Dragging a tab, in the window #17 opened: the first tab, dropped
  # over the right half of the last, goes after it, and the order is saved.
  # Tab bounds come from UI Automation (screen pixels); the posted mouse
  # messages take client pixels.
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $null = Wait-Tabs { param($n) $n.Count -eq $want.Count } 5000
  $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
  $rects = @($A::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond) | ForEach-Object { $_.Current.BoundingRectangle })
  $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
  $client = { param($r, [double] $fx) @([int]($r.X + $r.Width * $fx - $o.X), [int]($r.Y + $r.Height / 2 - $o.Y)) }
  if ($rects.Count -ne $want.Count -or $rects[0].Width -le 0) { Fail "tab drag: UI Automation gave $($rects.Count) tab bounds ($($rects -join '; ')), wanted $($want.Count)" }
  else {
    $from = & $client $rects[0] 0.5
    $to = & $client $rects[-1] 0.8
    $dragMark = (Get-Content $trace).Count
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $from[0] $from[1]))
    Start-Sleep -Milliseconds 60
    foreach ($k in 1..12) {
      $x = [int]($from[0] + ($to[0] - $from[0]) * $k / 12)
      [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $x $to[1]))
      Start-Sleep -Milliseconds 30
    }
    Start-Sleep -Milliseconds 150
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $to[0] $to[1]))
    $moved = @($want[1..($want.Count - 1)]) + $want[0]
    $deadline = (Get-Date).AddSeconds(3)
    do { Start-Sleep -Milliseconds 100; $saved = @((Get-Content $orderFile -Raw | ConvertFrom-Json).order) } until (($saved -join ',') -eq ($moved -join ',') -or (Get-Date) -gt $deadline)
    $said = [string](Get-Content $trace | Where-Object { $_ -match 'tabs: moved' } | Select-Object -Last 1)
    $dragSaid = @(Get-Content $trace | Select-Object -Skip $dragMark | Where-Object { $_ -match 'tabs: |mouse' } | Select-Object -First 12) -join ' | '
    if (($saved -join ',') -ne ($moved -join ',')) { Fail "tab drag: order is [$($saved -join ',')], wanted [$($moved -join ',')]. From $($from -join ',') to $($to -join ',') in $([Chk.W]::ClientSize($script:hwnd)), tabs $($rects -join '; '). After: $dragSaid" }
    elseif ($said -notmatch [regex]::Escape("now [$($moved -join ', ')]")) { Fail "tab drag: the window's tabs are not in the saved order: $said" }
    else { Pass "tab drag: the first tab, dropped on the last one's right half, went after it, and the order was saved" }
  }

  # 19. Links. A URL in the output: hovering it finds it, hovering beside
  # it does not, a click opens it (logged, not opened), and a drag across it
  # selects instead of opening. Hover is read from the trace, per posted
  # move: Windows follows each posted move with one at the real cursor, and
  # if that is over the window it takes the hover straight back, so what
  # the screen shows at any moment is a race.
  # The tab in front is #15's PowerShell, where echo splits words onto lines.
  Type-Line ('"see https://example.com/gt-' + 'check-19 here"')
  $url = 'https://example.com/gt-check-19'
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq "see $url here" }).Count -ge 1 } 5000
  $row = [array]::IndexOf([string[]]$s.lines, "see $url here")
  if ($row -lt 0) { Fail "links: the URL line never drew`n$(Text $s)" }
  else {
    $on = CellXY $s 12 $row; $off = CellXY $s 1 $row; $end = CellXY $s ($url.Length + 3) $row
    $found = { param($xy) $line = Get-Content $trace | Where-Object { $_ -match "move $($xy[0]),$($xy[1]) link (\S+)" } | Select-Object -Last 1; if ($line -and $line -match 'link (\S+)$') { $Matches[1] } }
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $on[0] $on[1]))
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100; $hovered = [string](& $found $on) } until ($hovered -or (Get-Date) -gt $deadline)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $off[0] $off[1]))
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100; $beside = [string](& $found $off) } until ($beside -or (Get-Date) -gt $deadline)
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $on[0] $on[1]))
    Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $on[0] $on[1]))
    $opens = { @(Get-Content $trace | Where-Object { $_ -match [regex]::Escape("link: open $url") }).Count }
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100 } until ((& $opens) -ge 1 -or (Get-Date) -gt $deadline)
    $clicked = & $opens
    Start-Sleep -Milliseconds 600   # past the double-click time, so the drag is a fresh press
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $on[0] $on[1]))
    Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $end[0] $end[1]))
    Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $end[0] $end[1]))
    $s = Wait-Screen { param($s) $s.selection } 2000
    $selected = $s.selection; Start-Sleep -Milliseconds 300; $afterDrag = & $opens
    if ($hovered -ne $url) { Fail "links: hovering the URL gave '$hovered', wanted $url" }
    elseif ($beside -ne 'none') { Fail "links: hovering 'see' gave '$beside', wanted none" }
    elseif ($clicked -ne 1) { Fail "links: a click logged $clicked opens, wanted 1. $(Get-Content $trace | Where-Object { $_ -match 'link:' })" }
    elseif (-not $selected -or $afterDrag -ne 1) { Fail "links: a drag selected '$selected' and opens went to $afterDrag; wanted a selection and no open" }
    else { Pass "links: hover finds the URL and only the URL, a click opens it, a drag selects it instead" }
  }

  # 20. File links. In a folder with src\demo.ts in it, a relative
  # `src/demo.ts:7:3` is a link to that file (resolved against the folder
  # the prompt reported), `src/missing.ts:4` is not, and a click runs the
  # editor at the line (logged, not run).
  $proj = Join-Path $Scratch "proj"; New-Item -ItemType Directory -Force (Join-Path $proj "src") | Out-Null
  Set-Content (Join-Path $proj "src\demo.ts") "// a file for check 20"
  $full = Join-Path $proj "src\demo.ts"
  Type-Line "cd '$proj'"
  Type-Line ('"error at src/de' + 'mo.ts:7:3 and src/mis' + 'sing.ts:4"')
  $want = "error at src/demo.ts:7:3 and src/missing.ts:4"
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq $want }).Count -ge 1 } 5000
  $row = [array]::IndexOf([string[]]$s.lines, $want)
  if ($row -lt 0) { Fail "file links: the line never drew`n$(Text $s)" }
  else {
    $on = CellXY $s 14 $row; $off = CellXY $s 34 $row
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $on[0] $on[1]))
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100; $hovered = [string](& $found $on) } until ($hovered -or (Get-Date) -gt $deadline)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $off[0] $off[1]))
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100; $missing = [string](& $found $off) } until ($missing -or (Get-Date) -gt $deadline)
    Start-Sleep -Milliseconds 600
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $on[0] $on[1]))
    Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $on[0] $on[1]))
    $deadline = (Get-Date).AddSeconds(2); do { Start-Sleep -Milliseconds 100; $ran = [string](Get-Content $trace | Where-Object { $_ -match 'file: open' } | Select-Object -Last 1) } until ($ran -or (Get-Date) -gt $deadline)
    if ($hovered -ne $full) { Fail "file links: hovering src/demo.ts found '$hovered', wanted $full. $(Get-Content $trace | Where-Object { $_ -match 'cwd:' } | Select-Object -Last 1)" }
    elseif ($missing -ne 'none') { Fail "file links: a file that is not there was offered: '$missing'" }
    elseif ($ran -notmatch [regex]::Escape("code [`"-g`", `"$($full.Replace('\','\\')):7:3`"]")) { Fail "file links: the click ran '$ran', wanted code -g $($full):7:3" }
    else { Pass "file links: a path that is there opens at its line in the editor, one that is not is plain text" }
  }

  # 21. Notifications and the bell, in a new tab - PowerShell, the daemon's default (a tab reads the settings
  # when it starts). notify_when_focused is on, so whether this window
  # happens to be in front does not decide it; the wait is the 5 s floor.
  # A 6 s command is said, a quick one is not; a BEL flashes, then stops.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"notify_done":true,"notify_after_seconds":5,"notify_when_focused":true,"bell":"visual"}'
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  $s = Wait-Screen { param($s) (Text $s) -match '[A-Z]:\\[^>]*>\s*$' } 15000
  # No ">nul": Windows PowerShell 5.1 refuses it (a FileStream on a
  # device) before ping runs, so there the command ended at once.
  Type-Line "ping -n 7 127.0.0.1"
  $sent = $null; $deadline = (Get-Date).AddSeconds(15)
  do { Start-Sleep -Milliseconds 200; $sent = [string](Get-Content $trace | Where-Object { $_ -match 'notify: sent' } | Select-Object -Last 1) } until ($sent -or (Get-Date) -gt $deadline)
  Type-Line "echo quick"
  $skip = $null; $deadline = (Get-Date).AddSeconds(5)
  do { Start-Sleep -Milliseconds 200; $skip = [string](Get-Content $trace | Where-Object { $_ -match 'notify: skip' } | Select-Object -Last 1) } until ($skip -or (Get-Date) -gt $deadline)
  Type-Line "powershell -NoProfile -Command [char]7"
  $s = Wait-Screen { param($s) $s.belled -eq $true } 10000; $flashed = $s.belled -eq $true
  $s = Wait-Screen { param($s) $s.belled -eq $false } 2000; $stopped = $s.belled -eq $false
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($sent -notmatch [regex]::Escape('notify: sent Command finished / ping -n 7 127.0.0.1 — 6s')) { Fail "notify: a 6 s command gave '$sent'" }
  elseif (-not $skip -or $skip -notmatch 'ran \d{1,4}ms') { Fail "notify: a quick command was not skipped: '$skip'" }
  elseif (-not $flashed) { Fail "bell: a BEL did not flash the terminal. $(Get-Content $trace | Where-Object { $_ -match 'bell' } | Select-Object -Last 1)" }
  elseif (-not $stopped) { Fail "bell: the flash did not stop" }
  else { Pass "notify and bell: a long command is said with its time, a quick one is not, a BEL flashes and stops" }

  # 22. Split panes, in #21's tab - PowerShell: a tab made without naming a shell gets the daemon's default, not the harness's cmd. Ctrl+Shift+D splits it side by side
  # and the new pane starts in the folder the first one is in; Alt+Left goes
  # back to the first; Alt+Shift+- splits that one below; Ctrl+Shift+M zooms
  # and unzooms. A new window brings the tab back as the same three panes,
  # and a pane whose shell exits collapses its split.
  $lastTrace = { param($pat) [string](Get-Content $trace | Where-Object { $_ -match $pat } | Select-Object -Last 1) }
  $waitTrace = { param($pat, $ms = 5000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 100; $l = & $lastTrace $pat } until ($l -or (Get-Date) -gt $deadline); $l }
  Type-Line "cd `"$proj`""
  $s = Wait-Screen { param($s) (Text $s) -match ([regex]::Escape($proj) + '>\s*$') } 5000
  $splitCount = @(Get-Content $trace | Where-Object { $_ -match 'panes: split' }).Count
  Press 0x44 @(0x11, 0x10)    # Ctrl+Shift+D
  $split1 = & $waitTrace 'panes: split \d+ Row'
  $s = Wait-Screen { param($s) (Text $s) -match ([regex]::Escape($proj) + '>\s*$') -and (Text $s) -notmatch 'cd "' } 10000
  $newInProj = (Text $s) -match ([regex]::Escape($proj) + '>\s*$') -and (Text $s) -notmatch 'cd "'
  Type-Line ('echo pane-' + 'two')
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'pane-two' }).Count -ge 1 } 5000
  $typedInNew = @($s.lines | Where-Object { $_ -eq 'pane-two' }).Count -ge 1
  $first = if ($split1 -match 'split (\d+) Row') { [int]$Matches[1] } else { -1 }
  Press 0x25 @(0x12)          # Alt+Left
  $back = & $waitTrace "panes: focused $first\b" 3000
  $s = Wait-Screen { param($s) (Text $s) -match 'cd "' } 3000
  $firstShown = (Text $s) -match 'cd "' -and @($s.lines | Where-Object { $_ -eq 'pane-two' }).Count -eq 0
  Press 0xBD @(0x12, 0x10)    # Alt+Shift+-
  $split2 = & $waitTrace "panes: split $first Col"
  Press 0x4D @(0x11, 0x10)    # Ctrl+Shift+M
  $zoomIn = & $waitTrace 'panes: zoomed true' 3000
  Press 0x4D @(0x11, 0x10)
  $zoomOut = & $waitTrace 'panes: zoomed false' 3000
  $tree = if ($split2 -match 'now (\{.*\})$') { $Matches[1] | ConvertFrom-Json } else { $null }
  $leafIds = { param($n) if ($n.kind -eq 'leaf') { @([int]$n.id) } else { @(& $leafIds $n.a) + @(& $leafIds $n.b) } }
  $panes = if ($tree) { @(& $leafIds $tree) } else { @() }
  # A new window, as after a restart: the tab comes back split.
  Stop-Process -Id $p.Id -Force; Start-Sleep -Milliseconds 800
  $env:GTPROTO_TRACE = $trace
  $p = Start-Process -FilePath $Proto -PassThru; $started += $p.Id
  $env:GTPROTO_TRACE = $null
  $restored = & $waitTrace 'panes: restored tab' 10000
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $restoredIds = if ($restored -match 'as (\{.*\})$') { @(& $leafIds ($Matches[1] | ConvertFrom-Json)) } else { @() }
  # Its own tab in front? The restored window opens its first tab; go to the split one.
  $tabIndex = if ($restored -match 'restored tab (\d+)') { $tabId = [int]$Matches[1]; $opened = & $lastTrace 'window open, tabs'; if ($opened -match '\[(.*)\]') { [array]::IndexOf([int[]]@($Matches[1] -split ',\s*'), $tabId) } else { -1 } } else { -1 }
  if ($tabIndex -ge 0 -and $tabIndex -lt 9) { Press (0x31 + $tabIndex) @(0x11) }
  Start-Sleep -Milliseconds 500
  Type-Line "exit"
  $gone = & $waitTrace 'panes: \d+ gone' 8000
  $atExit = "daemon: $(@((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $restoredIds -contains $_.id } | ForEach-Object { "$($_.id) alive=$($_.alive) attached=$($_.attached)" }) -join '; '). screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 3) -join ' | ')"
  if (-not $split1 -or $first -lt 0) { Fail "panes: Ctrl+Shift+D did not split: $(& $lastTrace 'panes|split')" }
  elseif (-not $newInProj) { Fail "panes: the new pane did not start in $proj. cwd seen: $(& $lastTrace 'cwd:'). split: $split1. screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 3) -join ' | ')" }
  elseif (-not $typedInNew) { Fail "panes: typing did not go to the new pane" }
  elseif (-not $back -or -not $firstShown) { Fail "panes: Alt+Left did not go back to pane $first ('$back')" }
  elseif (-not $split2) { Fail "panes: Alt+Shift+- did not split pane $first below: $(& $lastTrace 'panes')" }
  elseif (-not $zoomIn -or -not $zoomOut) { Fail "panes: Ctrl+Shift+M zoom in '$zoomIn', out '$zoomOut'" }
  elseif ($panes.Count -ne 3) { Fail "panes: wanted three panes after two splits, the layout was: $split2" }
  elseif (($restoredIds -join ',') -ne ($panes -join ',')) { Fail "panes: the new window restored [$($restoredIds -join ',')], wanted [$($panes -join ',')]: $restored" }
  elseif ($gone -notmatch 'now \[\d+, \d+\]') { Fail "panes: exit in a pane gave '$gone', wanted the tab down to two panes. $atExit" }
  else { Pass "panes: split right in the same folder, Alt+arrows, split below, zoom, back as three panes in a new window, and a pane that exits collapses" }
  # An intermittent failure here once had Ctrl+Shift+M log nothing. If it
  # comes back, the keys gpui saw say whether the chord lost its modifiers.
  if (-not $zoomIn) { Write-Host "  zoom keys: $(@(Get-Content $trace | Where-Object { $_ -match 'key "m"' } | Select-Object -Last 2) -join ' / '); chords: $(@([Chk.W]::ChordLog | Select-Object -Last 6) -join ' / ')" }

  # 23. The rest of the app's pane and window keys, on #22's tab of two.
  # Ctrl+1 then Ctrl+9 lands on the last tab, whatever the count; Alt
  # numbers the panes and Alt+2 focuses the second; Ctrl+Shift+Alt+Left
  # swaps it with the first; Ctrl+Shift+A opens Arrange, whose 2 is even
  # rows and does not reach the shell; Ctrl+Shift+/ shows the shortcut list.
  $pair = if ($gone -match 'now \[(\d+), (\d+)\]') { @([int]$Matches[1], [int]$Matches[2]) } else { @() }
  $tabsNow = & $lastTrace 'window open, tabs'
  $lastTab = if ($tabsNow -match '\[(.*)\]') { [int](@($Matches[1] -split ',\s*')[-1]) } else { -1 }
  # Each step reads only the trace written after it began: an older line
  # that matches would make it pass on nothing.
  $since = { param($pat) [string](Get-Content $trace | Select-Object -Skip $mark | Where-Object { $_ -match $pat } | Select-Object -Last 1) }
  $waitSince = { param($pat, $ms = 3000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 100; $l = & $since $pat } until ($l -or (Get-Date) -gt $deadline); $l }
  Press 0x31 @(0x11); Start-Sleep -Milliseconds 300
  $mark = (Get-Content $trace).Count
  Press 0x39 @(0x11)
  $nine = & $waitSince "tabs: active \d+ \($lastTab\)"
  $mark = (Get-Content $trace).Count
  Press 0x32 @(0x12)          # Alt+2
  $numbered = & $waitSince 'panes: numbers true'
  $second = if ($pair.Count -eq 2) { & $waitSince "panes: focused $($pair[1])\b" } else { '' }
  Press 0x25 @(0x11, 0x10, 0x12)  # Ctrl+Shift+Alt+Left
  $moved = if ($pair.Count -eq 2) { & $waitSince "panes: moved $($pair[1]) Left" } else { '' }
  $swapped = $moved -match ('"a":\{"kind":"leaf","id":' + $pair[1] + '\}')
  Press 0x41 @(0x11, 0x10)    # Ctrl+Shift+A
  $arrange = & $waitSince 'overlay: arrange$'
  Press 0x32
  $rows = & $waitSince 'panes: arranged EvenRows.*"dir":"col"'
  Press 0x1B
  $closedA = & $waitSince 'overlay: closed arrange'
  $leaked = & $since 'text "2"'
  Press 0xBF @(0x11, 0x10)    # Ctrl+Shift+/
  $list = & $waitSince 'overlay: shortcuts'
  # The accessibility tree catches up with the frame a moment later.
  $win = $A::FromHandle($script:hwnd)
  $deadline = (Get-Date).AddSeconds(3)
  do { Start-Sleep -Milliseconds 150; $dialog = $win.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, 'Keyboard shortcuts'))) } until ($dialog -or (Get-Date) -gt $deadline)
  $seen = if (-not $dialog) { @($win.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Select-Object -First 40 | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName -replace 'ControlType\.','')'$($_.Current.Name)'" }) -join ', ' } else { '' }
  Press 0x1B
  $closedS = & $waitSince 'overlay: closed shortcuts'
  if (-not $nine) { Fail "keys: Ctrl+9 did not go to the last tab ($lastTab): $(& $lastTrace 'tabs: active')" }
  elseif ($pair.Count -ne 2) { Fail "keys: no tab of two panes to work on ('$gone')" }
  elseif (-not $numbered -or -not $second) { Fail "keys: Alt numbers '$numbered', Alt+2 to $($pair[1]) '$second'" }
  elseif (-not $swapped) { Fail "keys: Ctrl+Shift+Alt+Left did not move $($pair[1]) to the left: '$moved'" }
  elseif (-not $arrange -or -not $rows -or -not $closedA) { Fail "keys: Arrange open '$arrange', 2 = even rows '$rows', Esc '$closedA'" }
  elseif ($leaked) { Fail "keys: the 2 pressed in Arrange reached the shell: $leaked" }
  elseif (-not $list -or -not $dialog -or -not $closedS) { Fail "keys: shortcut list '$list', dialog found $([bool]$dialog), Esc '$closedS'. UIA saw: $seen" }
  else { Pass "keys: Ctrl+9 is the last tab, Alt numbers the panes, Ctrl+Shift+Alt moves one, Arrange's keys stay its own, and the shortcut list opens and closes" }

  # 24. Parking and the restore menu. Ctrl+Shift+H parks the first tab: its
  # session is detached, not ended, and shows as a pill. A new window does
  # not reopen it as a tab but shows the pill again, and a click on the pill
  # brings it back. Parking another and ending it from Ctrl+Shift+Z with
  # Delete twice ends it in the daemon, and its pill goes.
  $sessionOf = { param($id) @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $id }) | Select-Object -First 1 }
  $pills = { @($A::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -like 'Parked: *' }) }
  $opened = & $lastTrace 'window open, tabs'

  $mark = (Get-Content $trace).Count
  Press 0x31 @(0x11); Start-Sleep -Milliseconds 300
  Press 0x48 @(0x11, 0x10)    # Ctrl+Shift+H
  $park1 = & $waitSince 'parked: \[\d+\]'
  $parkedId = if ($park1 -match 'parked: \[(\d+)\]') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 500
  $s1 = & $sessionOf $parkedId
  $deadline = (Get-Date).AddSeconds(3); do { Start-Sleep -Milliseconds 150; $pill1 = & $pills } until ($pill1.Count -ge 1 -or (Get-Date) -gt $deadline)
  # A new window, as after a restart.
  Stop-Process -Id $p.Id -Force; Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  $env:GTPROTO_TRACE = $trace
  $p = Start-Process -FilePath $Proto -PassThru; $started += $p.Id
  $env:GTPROTO_TRACE = $null
  $reopened = & $waitSince 'window open, tabs' 10000
  $pillsBack = & $since 'parked pills: '
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $deadline = (Get-Date).AddSeconds(4); do { Start-Sleep -Milliseconds 150; $pill2 = & $pills } until ($pill2.Count -ge 1 -or (Get-Date) -gt $deadline)
  $clicked = ''
  if ($pill2.Count -ge 1) {
    $r = $pill2[0].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $at = LParam ([int]($r.X + $r.Width / 2 - $o.X)) ([int]($r.Y + $r.Height / 2 - $o.Y))
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
    $clicked = & $waitSince "unparked: \[$parkedId\]"
  }
  Start-Sleep -Milliseconds 400
  $s2 = & $sessionOf $parkedId
  # Park the tab now in front, then end it from the restore menu.
  $mark = (Get-Content $trace).Count
  Press 0x48 @(0x11, 0x10)
  $park2 = & $waitSince 'parked: \[\d+\]'
  $victim = if ($park2 -match 'parked: \[(\d+)\]') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 400
  Press 0x5A @(0x11, 0x10)    # Ctrl+Shift+Z
  $menu = & $waitSince 'restore menu: '
  $rows = if ($menu -match 'restore menu: \[(.*)\]$') { @([regex]::Matches($Matches[1], '"(\d+):') | ForEach-Object { [int]$_.Groups[1].Value }) } else { @() }
  $at = if ($rows.Count) { [array]::IndexOf([int[]]$rows, $victim) } else { -1 }
  # The menu opens on its last row; Down wraps to the first.
  if ($at -ge 0) { foreach ($i in 0..$at) { Press 0x28; Start-Sleep -Milliseconds 60 } }
  # With a grace window, so one kill (a close, still restorable) and the
  # menu's two (ended now) differ, as they do for the user.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  Press 0x2E; Start-Sleep -Milliseconds 150; Press 0x2E   # Delete, Delete
  $killed = & $waitSince "restore: killed $victim"
  Start-Sleep -Milliseconds 300
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  Press 0x1B
  Start-Sleep -Milliseconds 600
  $s3 = & $sessionOf $victim
  $pill3 = & $pills
  if ($parkedId -lt 0) { Fail "park: Ctrl+Shift+H parked nothing: $(& $lastTrace 'park')" }
  elseif (-not $s1 -or $s1.attached -or -not $s1.alive -or $s1.expires_ms) { Fail "park: session $parkedId should be alive and detached, the daemon has: $($s1 | ConvertTo-Json -Compress)" }
  elseif ($pill1.Count -lt 1) { Fail "park: no pill on the strip" }
  elseif ($reopened -match "\b$parkedId\b") { Fail "park: the new window reopened the parked session as a tab: $reopened" }
  elseif ($pillsBack -notmatch "\[$parkedId\]" -or $pill2.Count -lt 1) { Fail "park: the new window has no pill for $parkedId ('$pillsBack', $($pill2.Count) pills)" }
  elseif (-not $clicked -or -not $s2.attached) { Fail "park: clicking the pill did not bring $parkedId back ('$clicked', attached $($s2.attached))" }
  elseif ($victim -lt 0 -or $at -lt 0) { Fail "restore menu: the parked $victim is not in it: $menu" }
  elseif (-not $killed -or ($s3 -and $s3.alive)) { Fail "restore menu: Delete twice did not end $victim ('$killed', daemon: $($s3 | ConvertTo-Json -Compress))" }
  elseif (@($pill3 | Where-Object { $_.Current.Name -like '*' }).Count -ne 0) { Fail "restore menu: the ended session's pill stayed: $(@($pill3 | ForEach-Object { $_.Current.Name }) -join ', ')" }
  else { Pass "park and restore: a parked tab is detached and kept as a pill across a restart, a click brings it back, and the restore menu ends one with Delete twice" }

  # 25. Tab names, by the app's rules (titles.ts, smart mode): a folder
  # names the tab, a program running in it comes first while it runs, and
  # the tab goes back to the folder when it ends. The daemon is polled for
  # what runs, so each step waits a few polls.
  # Out of proj first, wherever the tab in front is: the name must change.
  $parentName = Split-Path (Split-Path $proj -Parent) -Leaf
  Type-Line "cd `"$(Split-Path $proj -Parent)`""
  $null = & $waitTrace "title: \d+ `"$([regex]::Escape($parentName))`"" 6000
  $mark = (Get-Content $trace).Count
  Type-Line "cd `"$proj`""
  $byFolder = & $waitSince 'title: \d+ "proj"' 6000
  $tabId = if ($byFolder -match 'title: (\d+) ') { $Matches[1] } else { 'x' }
  Type-Line "ping -n 6 127.0.0.1"
  $byProgram = & $waitSince "title: $tabId `"ping[^`"]* · proj`"" 6000
  $named = Wait-Tabs { param($n) @($n | Where-Object { $_ -match '^ping[^·]* · proj$' }).Count -ge 1 } 3000
  $back = ''
  if ($byProgram) { $mark = (Get-Content $trace).Count; $back = & $waitSince "title: $tabId `"proj`"" 12000 }
  if (-not $byFolder) { Fail "titles: cd did not name the tab after the folder: $(& $lastTrace 'title:')" }
  elseif (-not $byProgram) { Fail "titles: a running ping did not show on tab $tabId : $(& $lastTrace 'title:')" }
  elseif (@($named | Where-Object { $_ -match '^ping' }).Count -lt 1) { Fail "titles: the strip did not say it: $($named -join ', ')" }
  elseif (-not $back) { Fail "titles: the tab did not go back to the folder when ping ended: $(& $lastTrace 'title:')" }
  else { Pass "titles: the folder names a tab, a running program comes first, and the name goes back when it ends" }

  # 26. The right button's menu, the app's default. A line long enough to
  # wrap, right-clicked on its second row: "Copy this line" copies all of
  # it, joined, and "Copy output" copies what the command printed.
  $long = 'gt26-' + ('0123456789' * 40)
  Type-Line ('echo ' + $long)
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -like 'gt26-*' }).Count -ge 1 } 5000
  $row = -1; for ($i = 0; $i -lt $s.lines.Count; $i++) { if ($s.lines[$i] -like 'gt26-*') { $row = $i } }
  $rightClick = {
    param($r)
    $xy = CellXY (Screen) 3 $r
    [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $xy[0] $xy[1])); Start-Sleep -Milliseconds 40
    [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $xy[0] $xy[1]))
  }
  $choose = {
    param($pat)
    $mark = (Get-Content $trace).Count
    & $rightClick ($row + 1)
    $menu = & $waitSince 'menu: \['
    $items = if ($menu -match 'menu: \[(.*)\]$') { @([regex]::Matches($Matches[1], '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value }) } else { @() }
    $at = -1; for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i] -match $pat) { $at = $i; break } }
    if ($at -lt 0) { Press 0x1B; return @{ menu = $menu; clip = $null } }
    Set-Clipboard -Value 'gt26-before'
    for ($i = 0; $i -lt $at; $i++) { Press 0x28; Start-Sleep -Milliseconds 40 }
    Press 0x0D
    $null = & $waitSince 'menu: chose'
    Start-Sleep -Milliseconds 300
    @{ menu = $menu; clip = ([string](Get-Clipboard -Raw)).TrimEnd() }
  }
  $line = if ($row -ge 0) { & $choose '^Copy this line$' } else { @{} }
  $out = if ($row -ge 0) { & $choose '^Copy output' } else { @{} }
  if ($row -lt 0) { Fail "menu: the long line never showed. screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | '). keys: $(& $lastTrace 'key "e"|text "e"')" }
  elseif ($line.menu -notmatch 'Copy this line') { Fail "menu: no 'Copy this line' in $($line.menu)" }
  elseif ($line.clip -ne $long) { Fail "menu: Copy this line gave '$($line.clip)', wanted the whole $($long.Length)-char line" }
  elseif ($out.menu -notmatch 'Copy output') { Fail "menu: no 'Copy output' in $($out.menu)" }
  elseif ($out.clip -ne $long) { Fail "menu: Copy output gave '$($out.clip)'" }
  else { Pass "menu: the right button's menu copies a wrapped line whole, and a command's output" }

  # 28. Windows by name, and the tab's own menu. Ctrl+Shift+N opens
  # Window 2; right-clicking a tab in Window 1 offers "Move to Window 2",
  # which hands the tab over, sessions and all; "Rename tab" edits the
  # name in place, and the name is kept.
  $w1 = $script:hwnd
  $mark = (Get-Content $trace).Count
  Press 0x4E @(0x11, 0x10)    # Ctrl+Shift+N
  $second = & $waitSince 'window number 2' 8000
  Start-Sleep -Milliseconds 800
  $tabRect = {
    param($h, $i)
    # A window that has closed has no tabs (and UI Automation throws on it).
    if (-not [Chk.W]::Alive($h)) { return $null }
    $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
    $all = @($A::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond))
    if ($all.Count -le $i) { return $null }
    $r = $all[$i].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($h, [ref]$o)
    @{ x = [int]($r.X + $r.Width / 2 - $o.X); y = [int]($r.Y + $r.Height / 2 - $o.Y); name = $all[$i].Current.Name; count = $all.Count }
  }
  $tabMenu = {
    param($h, $i, $pat)
    $t = & $tabRect $h $i
    if (-not $t) { return '' }
    $script:mark = (Get-Content $trace).Count
    [void][Chk.W]::PostMessage($h, 0x204, [IntPtr]2, (LParam $t.x $t.y)); Start-Sleep -Milliseconds 40
    [void][Chk.W]::PostMessage($h, 0x205, [IntPtr]0, (LParam $t.x $t.y))
    $menu = & $waitSince 'tabmenu: \['
    $items = if ($menu -match 'tabmenu: \[(.*)\]$') { @([regex]::Matches($Matches[1], '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value }) } else { @() }
    $at = -1; for ($k = 0; $k -lt $items.Count; $k++) { if ($items[$k] -match $pat) { $at = $k; break } }
    if ($at -lt 0) { [Chk.W]::Chord($h, 0x1B, @()); return $menu }
    for ($k = 0; $k -lt $at; $k++) { [Chk.W]::Chord($h, 0x28, @()); Start-Sleep -Milliseconds 40 }
    [Chk.W]::Chord($h, 0x0D, @())
    $menu
  }
  $before = & $tabRect $w1 0
  $menu1 = & $tabMenu $w1 0 '^Move to Window 2$'
  $moved = & $waitSince 'tabs: moved \d+ to Window 2'
  $took = & $waitSince 'tabs: took \d+ from Window 1'
  $movedId = if ($moved -match 'moved (\d+) ') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 600
  $owner = & $sessionOf $movedId
  $after = & $tabRect $w1 0
  $menu2 = & $tabMenu $w1 0 '^Rename tab$'
  Start-Sleep -Milliseconds 200
  foreach ($k in 1..60) { [Chk.W]::Chord($w1, 0x08, @()) }
  [Chk.W]::Text($w1, 'gt28-name')
  [Chk.W]::Chord($w1, 0x0D, @())
  $renamed = & $waitSince 'rename: tab \d+ "gt28-name"'
  Start-Sleep -Milliseconds 300
  $shown = (& $tabRect $w1 0).name
  $saved = [string]((Get-Content (Join-Path $state 'gpui-ui.json') -Raw | ConvertFrom-Json).names | ConvertTo-Json -Compress)
  if (-not $second) { Fail "windows: Ctrl+Shift+N did not open Window 2" }
  elseif ($menu1 -notmatch 'Move to Window 2') { Fail "windows: the tab menu does not offer Window 2: $menu1" }
  elseif ($menu1 -match 'Move to Window 1') { Fail "windows: the tab menu offers the window it is in: $menu1" }
  elseif (-not $moved -or -not $took) { Fail "windows: the tab was not handed over ('$moved' / '$took')" }
  elseif (-not $owner -or -not $owner.attached -or -not $owner.alive) { Fail "windows: the moved session should be alive and attached in Window 2: $($owner | ConvertTo-Json -Compress)" }
  elseif ($after.count -ne $before.count - 1) { Fail "windows: Window 1 should have one tab fewer ($($before.count) then $($after.count))" }
  elseif (-not $renamed -or $shown -ne 'gt28-name') { Fail "rename: the tab reads '$shown' ('$renamed', menu $menu2)" }
  elseif ($saved -notmatch 'gt28-name') { Fail "rename: the name was not kept: $saved" }
  else { Pass "windows: Window 2 is offered and takes the tab with its session; a tab renamed in place keeps its name" }

  # 29. The start-up prompt. Past restore_prompt_at sessions it asks first:
  # one unticked and Enter brings the rest back and ends that one (its
  # box, on by default); next start, "Don't ask again" and Esc brings back
  # none, ends none, opens a fresh tab, and turns the prompt off.
  $restart = {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
    $script:mark = (Get-Content $trace).Count
    $env:GTPROTO_TRACE = $trace
    $script:p = Start-Process -FilePath $Proto -PassThru; $script:started += $script:p.Id
    $env:GTPROTO_TRACE = $null
    $script:hwnd = [IntPtr]::Zero
    foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($script:p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  }
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":true,"restore_prompt_at":1,"grace_minutes":0}'
  & $restart
  $asked = & $waitSince 'restore prompt: \[' 10000
  $offered = if ($asked -match 'restore prompt: \[(.*)\]$') { @([int[]]($Matches[1] -split ',\s*')) } else { @() }
  Start-Sleep -Milliseconds 600
  Press 0x28; Press 0x20     # Down, Space: untick the second
  Press 0x0D
  $answer = & $waitSince 'restore prompt: picked'
  Start-Sleep -Milliseconds 800
  $unticked = if ($offered.Count -ge 2) { $offered[1] } else { -1 }
  $list = @((Send-Daemon '{"cmd":"list"}').sessions)
  $back = @($list | Where-Object { $offered -contains $_.id -and $_.id -ne $unticked -and $_.attached }).Count
  $ended = -not @($list | Where-Object { $_.id -eq $unticked -and $_.alive -and -not $_.expires_ms })
  & $restart
  $asked2 = & $waitSince 'restore prompt: \[' 10000
  $offered2 = if ($asked2 -match 'restore prompt: \[(.*)\]$') { @([int[]]($Matches[1] -split ',\s*')) } else { @() }
  Start-Sleep -Milliseconds 600
  foreach ($i in 0..$offered2.Count) { Press 0x28 }   # to "Don't ask again", the last line
  Press 0x20
  Press 0x1B
  $answer2 = & $waitSince 'restore prompt: picked'
  Start-Sleep -Milliseconds 800
  $list2 = @((Send-Daemon '{"cmd":"list"}').sessions)
  $kept2 = @($list2 | Where-Object { $offered2 -contains $_.id -and $_.alive -and -not $_.attached }).Count
  $fresh = @($list2 | Where-Object { $offered2 -notcontains $_.id -and $_.attached }).Count
  $off = (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).restore_prompt
  if ($offered.Count -lt 2) { Fail "prompt: start-up did not ask about two or more sessions: '$asked'" }
  elseif ($answer -notmatch "closed \[$unticked\]") { Fail "prompt: Enter with $unticked unticked gave '$answer'" }
  elseif ($back -ne $offered.Count - 1) { Fail "prompt: $back of the $($offered.Count - 1) ticked sessions came back" }
  elseif (-not $ended) { Fail "prompt: the unticked $unticked is still running" }
  elseif ($answer2 -notmatch 'picked \[\], closed \[\], never true') { Fail "prompt: Esc with Don't ask again gave '$answer2'" }
  elseif ($kept2 -ne $offered2.Count) { Fail "prompt: after Esc $kept2 of $($offered2.Count) should still run, detached" }
  elseif ($fresh -lt 1) { Fail "prompt: Esc left the window without a tab" }
  elseif ($off -ne $false) { Fail "prompt: Don't ask again did not turn restore_prompt off ($off)" }
  else { Pass "prompt: start-up asks past the threshold; Enter restores the ticked and ends the rest, Esc restores none and ends none, and Don't ask again sticks" }

  # 30. Themes, read from the app's own definitions. Each start reads
  # config.json's theme: Matrix comes with its art and its own 80%
  # see-through (a 0.20 veil); bg_transparency overrides that; a custom
  # theme on Nord takes its name and keeps Nord's art; an unknown name is
  # One Dark, as in the app.
  $themeRun = {
    param($json)
    Set-Content (Join-Path $state "config.json") $json
    & $restart
    & $waitSince 'theme \S+ \(' 10000
  }
  $matrix = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"matrix"}'
  $override = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"matrix","bg_transparency":30}'
  $customT = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"custom-0","custom_themes":[{"name":"GT30 mine","base":"nord","fg":"#ffeedd"}]}'
  $unknown = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"no-such-theme"}'
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($matrix -notmatch 'theme matrix \(Matrix\).*art yes, veil 0\.20, chrome 0\.84') { Fail "themes: Matrix came up as '$matrix'" }
  elseif ($override -notmatch 'art yes, veil 0\.70, chrome 0\.94') { Fail "themes: bg_transparency 30 gave '$override'" }
  elseif ($customT -notmatch 'theme custom-0 \(GT30 mine\).*art yes') { Fail "themes: the custom theme came up as '$customT'" }
  elseif ($unknown -notmatch 'theme one-dark \(One Dark\)') { Fail "themes: an unknown theme came up as '$unknown'" }
  else { Pass "themes: the app's definitions, its see-through defaults and the user's override, custom themes on a base, and One Dark for a name it does not have" }

  # 31. The session sidebar. With a detached session and one closed (in its
  # grace window) in the daemon, Ctrl+Shift+B lists each in its section; a
  # click on the detached one opens it; the sidebar is still there after a
  # restart; Ctrl+Shift+B puts it away.
  $loose = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  $doomed = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  $null = Send-Daemon ('{"cmd":"kill","id":' + $doomed + '}')
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  $items = { param($h) @($A::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::ListItem))) | Where-Object { $_.Current.Name -match ' — ' }) }
  $sideList = { param($h) $A::FromHandle($h).FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, 'Sessions'))) }
  $mark = (Get-Content $trace).Count
  Press 0x42 @(0x11, 0x10)    # Ctrl+Shift+B
  $on = & $waitSince 'sidebar: on'
  $deadline = (Get-Date).AddSeconds(6)
  do { Start-Sleep -Milliseconds 300; $rows = & $items $script:hwnd } until ((@($rows | Where-Object { $_.Current.Name -match 'You closed this' }).Count -ge 1 -and @($rows | Where-Object { $_.Current.Name -match 'Detached and still running' }).Count -ge 1) -or (Get-Date) -gt $deadline)
  $closingRow = @($rows | Where-Object { $_.Current.Name -match 'You closed this' }).Count
  $detachedRows = @($rows | Where-Object { $_.Current.Name -match 'Detached and still running' })
  $picked = ''
  if ($detachedRows.Count) {
    $r = $detachedRows[-1].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $at = LParam ([int]($r.X + $r.Width / 2 - $o.X)) ([int]($r.Y + $r.Height / 2 - $o.Y))
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
    $picked = & $waitSince 'sidebar: picked \d+ Detached'
  }
  $pickedId = if ($picked -match 'picked (\d+) ') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 600
  $nowOpen = & $sessionOf $pickedId
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  $deadline = (Get-Date).AddSeconds(3)
  do { Start-Sleep -Milliseconds 200; $kept = [bool](& $sideList $script:hwnd) } until ($kept -or (Get-Date) -gt $deadline)
  $flag = [string]((Get-Content (Join-Path $state 'gpui-ui.json') -Raw | ConvertFrom-Json).sidebar)
  $mark = (Get-Content $trace).Count
  Press 0x42 @(0x11, 0x10)
  $offed = & $waitSince 'sidebar: off'
  Start-Sleep -Milliseconds 500
  $gone = -not (& $sideList $script:hwnd)
  if (-not $on) { Fail "sidebar: Ctrl+Shift+B did not open it" }
  elseif ($closingRow -lt 1) { Fail "sidebar: the closed session $doomed is not under Closing soon: $(@($rows | ForEach-Object { $_.Current.Name }) -join ' | ')" }
  elseif ($detachedRows.Count -lt 1) { Fail "sidebar: no detached session listed (made $loose)" }
  elseif ($pickedId -lt 0 -or -not $nowOpen.attached) { Fail "sidebar: clicking a detached row did not open it ('$picked')" }
  elseif (-not $kept) { Fail "sidebar: it was not there after a restart (saved sidebar: '$flag')" }
  elseif (-not $offed -or -not $gone) { Fail "sidebar: Ctrl+Shift+B did not put it away ('$offed', gone $gone)" }
  else { Pass "sidebar: sessions in their sections, a click opens a detached one, it stays across a restart, and Ctrl+Shift+B puts it away" }

  # 32. The status bar. With status_items cpu, sessions and shellpid it
  # shows those three with live values (the shell's PID the daemon's); a
  # click on CPU opens its detail; Task Manager there fires (only logged:
  # GTPROTO_NO_OPEN); Ctrl+Shift+S hides the bar and saves that to
  # config.json, as the app's toggle does.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_items":["cpu","sessions","shellpid"]}'
  & $restart
  $sampled = & $waitSince 'status: sampled' 10000
  # The first tab, whose first session is the pane it focuses: the PID
  # shown must be that shell's.
  Press 0x32 @(0x11)    # Ctrl+2 first: the move to tab 1 is what is logged
  $null = & $waitSince 'tabs: active 1 \('
  Press 0x31 @(0x11)    # Ctrl+1
  $firstTab = [string](& $waitSince 'tabs: active 0 \(\d+\)')
  $firstId = if ($firstTab -match 'active 0 \((\d+)\)') { [int]$Matches[1] } else { -1 }
  # Nothing, for a window that has closed: UI Automation throws on one.
  $byName = { param($h, $re) if (-not [Chk.W]::Alive($h)) { return , @() }; @($A::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -match $re }) }
  $clickEl = {
    param($el)
    $r = $el.Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $cx = [int]($r.X + $r.Width / 2 - $o.X); $cy = [int]($r.Y + $r.Height / 2 - $o.Y)
    # UI Automation lists what is scrolled out of view too, as on a small
    # screen, and gives its place unclipped, so a page's element can be out
    # of the window or under the title bar or the status bar. Its own hit
    # test is no help there (gpui's tree is unclipped too), but it does
    # tell the bars' own items, which sit at the edges, from a page's: so
    # an element that starts out of the window, or under something else of
    # this window, is wheeled into the window's middle third, clear of the
    # bars and of a page's own fixed header, as a person would; anything
    # else is clicked where it is.
    $clear = { $ch = [Chk.W]::ClientH($script:hwnd); $cx -ge 0 -and $cx -lt [Chk.W]::ClientW($script:hwnd) -and $cy -ge $ch / 3 -and $cy -le $ch * 2 / 3 }
    $edge = { $ch = [Chk.W]::ClientH($script:hwnd); $cy -ge 40 -and $cy -lt $ch - 40 }
    $mine = {
      if (-not [Chk.W]::InClient($script:hwnd, $cx, $cy)) { return $false }
      try { $hit = [System.Windows.Automation.AutomationElement]::FromPoint((New-Object System.Windows.Point ($cx + $o.X), ($cy + $o.Y))) } catch { return $true }
      # Another program on top (the taskbar, say) is not something a
      # scroll fixes: left as it is.
      if (-not $hit -or $hit.Current.ProcessId -ne $el.Current.ProcessId) { return $true }
      $want = $el.GetRuntimeId() -join '.'
      $walk = [System.Windows.Automation.TreeWalker]::ControlViewWalker
      for ($k = 0; $hit -and $k -lt 10; $k++) { if (($hit.GetRuntimeId() -join '.') -eq $want) { return $true }; $hit = $walk.GetParent($hit) }
      $false
    }
    $scrolled = 0
    $scroll = -not ((& $edge) -or (& $mine))
    while ($scroll -and -not (& $clear) -and $scrolled -lt 20) {
      $scrolled++
      $mid = New-Object Chk.W+POINT; $mid.X = [int]([Chk.W]::ClientW($script:hwnd) / 2); $mid.Y = [int]([Chk.W]::ClientH($script:hwnd) / 2)
      [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$mid)
      $delta = if ($cy -ge [Chk.W]::ClientH($script:hwnd) / 2) { -120 } else { 120 }
      [void][Chk.W]::PostMessage($script:hwnd, 0x20A, [IntPtr]([int]($delta -shl 16)), (LParam $mid.X $mid.Y))
      Start-Sleep -Milliseconds 120
      $r = $el.Current.BoundingRectangle
      $was = $cy
      $cx = [int]($r.X + $r.Width / 2 - $o.X); $cy = [int]($r.Y + $r.Height / 2 - $o.Y)
      # The page's end: it goes no further.
      if ($cy -eq $was) { break }
    }
    if ($scrolled) { Write-Host "  clickEl: scrolled '$($el.Current.Name)' $scrolled notches, now at $cx,$cy, $(if (& $clear) { 'clear' } else { 'still not clear' })" }
    if ($scrolled) { Start-Sleep -Milliseconds 150 }
    if (-not [Chk.W]::InClient($script:hwnd, $cx, $cy)) { Write-Host "  clickEl: '$($el.Current.Name)' is at $cx,$cy, outside the window's $([Chk.W]::ClientSize($script:hwnd)) client area" -ForegroundColor Yellow }
    $at = LParam $cx $cy
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
  }
  $deadline = (Get-Date).AddSeconds(6)
  do { Start-Sleep -Milliseconds 300; $items = & $byName $script:hwnd '^(CPU: CPU \d+%|Sessions: S \d+(/\d+)?|Shell PID: PID \d+)$' } until ($items.Count -ge 3 -or (Get-Date) -gt $deadline)
  $names = @($items | ForEach-Object { $_.Current.Name })
  $allBar = @(& $byName $script:hwnd '^(CPU|Sessions|Shell PID)' | ForEach-Object { "[$($_.Current.Name)]" }) -join ' '
  $shellPid = [string]((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $firstId } | Select-Object -First 1 -ExpandProperty pid)
  $cpuBtn = @($items | Where-Object { $_.Current.Name -like 'CPU:*' })
  $mark = (Get-Content $trace).Count
  $detail = @()
  if ($cpuBtn.Count) {
    & $clickEl $cpuBtn[0]
    $null = & $waitSince 'status: detail Some\("cpu"\)'
    $deadline = (Get-Date).AddSeconds(3)
    do { Start-Sleep -Milliseconds 200; $detail = & $byName $script:hwnd '^(Usage: \d+%|Task Manager)$' } until ($detail.Count -ge 2 -or (Get-Date) -gt $deadline)
  }
  $tm = @($detail | Where-Object { $_.Current.Name -eq 'Task Manager' })
  $fired = ''
  if ($tm.Count) { & $clickEl $tm[0]; $fired = & $waitSince 'status: button Run\("Task Manager"' }
  $mark = (Get-Content $trace).Count
  Press 0x53 @(0x11, 0x10)    # Ctrl+Shift+S
  $off = & $waitSince 'status bar: off'
  Start-Sleep -Milliseconds 500
  $barGone = (& $byName $script:hwnd '^Status bar$').Count -eq 0
  $saved = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).status_bar)
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $sampled) { Fail "status bar: it never sampled" }
  elseif ($names.Count -lt 3) { Fail "status bar: wanted CPU, Sessions and Shell PID, saw: $($names -join ' | '); the bar holds: $allBar" }
  elseif (-not ($names -contains "Shell PID: PID $shellPid")) { Fail "status bar: the shell PID is not the daemon's ($shellPid): $($names -join ' | ')" }
  elseif ($detail.Count -lt 2) { Fail "status bar: clicking CPU did not open its detail" }
  elseif (-not $fired) { Fail "status bar: Task Manager in the detail did nothing" }
  elseif (-not $off -or -not $barGone -or $saved -ne 'False') { Fail "status bar: Ctrl+Shift+S did not hide it and save that ('$off', gone $barGone, saved '$saved')" }
  else { Pass "status bar: the chosen items with live values, the shell's PID, a detail panel and its button, and Ctrl+Shift+S hides it and saves that" }

  # 33. Now Playing. The live theme comes up with its 0.6 dim floor and its
  # own 62% see-through for when a cover arrives, asks Windows' media
  # controls what is playing, and the status item shows the answer rather
  # than "not asked yet". What plays here is not the check's to choose, so
  # either answer passes; a cover's look is unit-tested.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"now-playing","status_items":["nowplaying"]}'
  & $restart
  $liveLine = [string](& $waitSince 'theme now-playing \(' 10000)
  $asked = [string](& $waitSince 'now playing: (♪|⏸) ' 10000)
  $deadline = (Get-Date).AddSeconds(4)
  do { Start-Sleep -Milliseconds 300; $npItem = @(& $byName $script:hwnd '^Now playing: ') } until (($npItem.Count -and $npItem[0].Current.Name -notmatch '♪ …$') -or (Get-Date) -gt $deadline)
  $npName = if ($npItem.Count) { $npItem[0].Current.Name } else { '' }
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($liveLine -notmatch 'art no, veil 1\.00, chrome 1\.00, live: dim 0\.60, veil 0\.38 under a cover') { Fail "now playing: the theme came up as '$liveLine'" }
  elseif (-not $asked) { Fail "now playing: it never asked what is playing" }
  elseif (-not $npName -or $npName -match '♪ …$') { Fail "now playing: the status item says '$npName'" }
  else { Pass "now playing: the live theme, solid until a cover comes, asks the media controls, and the status item shows the answer" }

  # 34. The settings page. The gear opens it; typing searches it; a number
  # row's + writes config.json and restyles the open panes at once; the
  # theme list switches the theme; a group tab brings its group to the
  # top (Terminal: the last group cannot scroll that far); Esc
  # closes it.
  & $restart
  $mark = (Get-Content $trace).Count
  $deadline = (Get-Date).AddSeconds(5)
  do { Start-Sleep -Milliseconds 200; $gear = @(& $byName $script:hwnd '^Settings$') } until ($gear.Count -or (Get-Date) -gt $deadline)
  if ($gear.Count) { & $clickEl $gear[0] }
  $opened = & $waitSince 'settings: open'
  [Chk.W]::Text($script:hwnd, 'font size')
  $found = [string](& $waitSince 'settings: search "font size" shows \["Font size"\]')
  $more = @(& $byName $script:hwnd '^Font size: more$')
  if ($more.Count) { & $clickEl $more[0] }
  $restyled = [string](& $waitSince 'term: restyled, font .+ 15px')
  $size = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).font_size)
  foreach ($k in 1..12) { [Chk.W]::Chord($script:hwnd, 0x08, @()) }
  [Chk.W]::Text($script:hwnd, 'theme')
  $null = & $waitSince 'settings: search "theme" shows \[[^\]]*"Theme"'
  $themeBtn = @(& $byName $script:hwnd '^Theme: ')
  if ($themeBtn.Count) { & $clickEl $themeBtn[0] }
  $deadline = (Get-Date).AddSeconds(3)
  do { Start-Sleep -Milliseconds 200; $dracula = @(& $byName $script:hwnd '^Theme: Dracula$') } until ($dracula.Count -or (Get-Date) -gt $deadline)
  if ($dracula.Count) { & $clickEl $dracula[0] }
  $themed = [string](& $waitSince 'theme dracula \(Dracula\)')
  foreach ($k in 1..8) { [Chk.W]::Chord($script:hwnd, 0x08, @()) }
  Start-Sleep -Milliseconds 300
  $winTab = @(& $byName $script:hwnd '^Terminal$' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'TabItem' })
  if ($winTab.Count) { & $clickEl $winTab[0] }
  $jumped = & $waitSince 'settings: jump Terminal'
  Start-Sleep -Milliseconds 500
  $list = @(& $byName $script:hwnd '^Settings list$')
  $closeRow = @(& $byName $script:hwnd '^Ctrl\+F finds$')
  $inView = $list.Count -and $closeRow.Count -and ($closeRow[0].Current.BoundingRectangle.Top -lt $list[0].Current.BoundingRectangle.Top + 160) -and ($closeRow[0].Current.BoundingRectangle.Top -ge $list[0].Current.BoundingRectangle.Top - 2)
  $where = "list top $(if ($list.Count) { $list[0].Current.BoundingRectangle.Top } else { 'none' }), row top $(if ($closeRow.Count) { $closeRow[0].Current.BoundingRectangle.Top } else { 'none' }), heading top $(@(& $byName $script:hwnd '^Terminal$' | ForEach-Object { $_.Current.ControlType.ProgrammaticName + ':' + $_.Current.BoundingRectangle.Top }) -join ',')"
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  $closed = & $waitSince 'settings: closed'
  $saved = Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $opened) { Fail "settings: the gear did not open the page (found $($gear.Count)); buttons: $(@(& $byName $script:hwnd '.' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'Button|Tab' } | ForEach-Object { '[' + $_.Current.Name + ' @' + [int]$_.Current.BoundingRectangle.X + ']' }) -join ' ')" }
  elseif (-not $found) { Fail "settings: searching 'font size' did not leave just its row: $(& $lastTrace 'settings: search')" }
  elseif (-not $restyled -or $size -ne '15') { Fail "settings: + on Font size gave '$size' and restyled '$restyled'" }
  elseif (-not $themed -or $saved.theme -ne 'dracula') { Fail "settings: the theme list did not switch to Dracula ('$themed', saved '$($saved.theme)', list $($dracula.Count))" }
  elseif (-not $jumped -or -not $inView) { Fail "settings: the Terminal tab did not bring its group to the top ('$jumped', in view $inView; $where)" }
  elseif (-not $closed) { Fail "settings: Esc did not close it" }
  else { Pass "settings: the gear, search, a number applied to open panes at once, the theme list, a group jump, and Esc" }

  # 35. History. A tab that ran "echo GT35-OLD" and exited leaves an ended
  # transcript; the open tab has "echo GT35-NEW". The History button opens
  # the page; a search finds both, the open tab under "Open now"; a hit in
  # the transcript opens it with find on the word; it saves as text (no
  # escapes left) and as HTML; Esc goes back; the open tab's hit takes you
  # to that tab, scrolled to the line.
  New-Item -ItemType Directory -Force $exportDir | Out-Null
  Get-ChildItem $exportDir -ErrorAction SilentlyContinue | Remove-Item -Force
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  Start-Sleep -Milliseconds 1500
  [Chk.W]::Text($script:hwnd, "echo GT35-OLD`r")
  Start-Sleep -Milliseconds 800
  [Chk.W]::Text($script:hwnd, "exit`r")
  $histDir = Join-Path $state "history"
  $deadline = (Get-Date).AddSeconds(10)
  do { Start-Sleep -Milliseconds 300; $oldLog = @(Get-ChildItem $histDir -Filter *.log -ErrorAction SilentlyContinue | Where-Object { (Get-Content $_.FullName -Raw -ErrorAction SilentlyContinue) -match 'GT35-OLD' }) } until ($oldLog.Count -or (Get-Date) -gt $deadline)
  Start-Sleep -Milliseconds 800
  Press 0x31 @(0x11)    # Ctrl+1
  Start-Sleep -Milliseconds 300
  [Chk.W]::Text($script:hwnd, "echo GT35-NEW`r")
  Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  $deadline = (Get-Date).AddSeconds(5)
  do { Start-Sleep -Milliseconds 200; $histBtn = @(& $byName $script:hwnd '^History$' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'Button' }) } until ($histBtn.Count -or (Get-Date) -gt $deadline)
  if ($histBtn.Count) { & $clickEl $histBtn[0] }
  $hOpen = [string](& $waitSince 'history: open, \d+ transcripts')
  [Chk.W]::Text($script:hwnd, "gt35`r")
  $searched = [string](& $waitSince 'history: search found open \[\d+(, \d+)*\], ended [1-9]' 10000)
  Start-Sleep -Milliseconds 500
  $oldHit = @(& $byName $script:hwnd '^Line \d+: .*GT35-OLD')
  $mark = (Get-Content $trace).Count
  if ($oldHit.Count) { & $clickEl $oldHit[-1] }
  $reading = [string](& $waitSince 'history: reading \d+-\d+')
  $foundIn = [string](& $waitSince 'find: Oldest "gt35" -> [1-9]')
  $exportTxt = @(& $byName $script:hwnd '^Save as text$')
  if ($exportTxt.Count) { & $clickEl $exportTxt[0] }
  $savedTxt = [string](& $waitSince 'history: export txt, \d+ bytes: Saved to ')
  $exportHtml = @(& $byName $script:hwnd '^Save as HTML$')
  if ($exportHtml.Count) { & $clickEl $exportHtml[0] }
  $savedHtml = [string](& $waitSince 'history: export html, \d+ bytes: Saved to ')
  $txtFile = @(Get-ChildItem $exportDir -Filter *.txt -ErrorAction SilentlyContinue)
  $htmlFile = @(Get-ChildItem $exportDir -Filter *.html -ErrorAction SilentlyContinue)
  $txt = if ($txtFile.Count) { Get-Content $txtFile[0].FullName -Raw } else { '' }
  $html = if ($htmlFile.Count) { Get-Content $htmlFile[0].FullName -Raw } else { '' }
  [Chk.W]::Chord($script:hwnd, 0x1B, @())    # back to the list
  $back = [string](& $waitSince 'history: back to the list')
  Start-Sleep -Milliseconds 500
  $newHit = @(& $byName $script:hwnd '^Line \d+: .*GT35-NEW')
  # The first: "Open now" comes before the transcripts (the open tab has one too).
  if ($newHit.Count) { & $clickEl $newHit[0] }
  $went = [string](& $waitSince 'term: scrolled to row \d+')
  $closedH = [string](& $lastTrace 'history: closed')
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $oldLog.Count) { Fail "history: the exited tab left no transcript with GT35-OLD in $histDir" }
  elseif (-not $hOpen) { Fail "history: the History button did not open the page (found $($histBtn.Count): $(@(& $byName $script:hwnd '^(History|Settings)$' | ForEach-Object { $_.Current.ControlType.ProgrammaticName + '@' + [int]$_.Current.BoundingRectangle.X }) -join ' '))" }
  elseif (-not $searched) { Fail "history: the search did not find GT35 open and ended: $(& $lastTrace 'history: search')" }
  elseif (-not $oldHit.Count -or -not $reading -or -not $foundIn) { Fail "history: a hit did not open the transcript on the word (hits $($oldHit.Count), '$reading', '$foundIn')" }
  elseif (-not $savedTxt -or $txt -notmatch 'GT35-OLD' -or $txt -match "\x1b") { Fail "history: the text export ('$savedTxt') is wrong: $($txt.Length) chars, escapes $($txt -match "\x1b")" }
  elseif (-not $savedHtml -or $html -notmatch '<pre>' -or $html -notmatch 'GT35-OLD') { Fail "history: the HTML export ('$savedHtml') is wrong" }
  elseif (-not $back) { Fail "history: Esc did not go back from the transcript" }
  elseif (-not $newHit.Count -or -not $went -or -not $closedH) { Fail "history: the open tab's hit did not take me there (hits $($newHit.Count), '$went')" }
  else { Pass "history: an ended and an open session found, a transcript opened on the word, saved as text and HTML, and an open tab's hit followed to its line" }

  # 36. Hints. A brand new install (an empty config, nothing running) is
  # offered the themes once, and has the bubble under the shortcuts button,
  # which opens the list; Esc is "Not now". An existing install gets the
  # bubble but not the offer, and neither comes back. "Show me the themes"
  # opens settings. Then, with a program reading the mouse, a drag that
  # selects nothing says to try Shift - twice, ever - and the menu says why
  # it has no Copy; and Ctrl+Shift+E with no failures says so.
  $std = '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  $fresh = {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
    foreach ($s in @((Send-Daemon '{"cmd":"list"}').sessions)) { $null = Send-Daemon ('{"cmd":"kill","id":' + $s.id + '}') }
    # With its last session gone the daemon ends itself; a new one, as
    # after a fresh install.
    $deadline = (Get-Date).AddSeconds(5)
    while ((Test-Path (Join-Path $state "daemon.port")) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
    Set-Content (Join-Path $state "config.json") '{}'
    $d2 = Start-Process -FilePath $App -ArgumentList "--daemon" -WindowStyle Hidden -PassThru; $script:started += $d2.Id
    foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; if (Test-Path (Join-Path $state "daemon.port")) { break } }
    Start-Sleep -Milliseconds 300
  }
  $firstRun = { param($cfg) if ($null -eq $cfg) { & $fresh } else { Set-Content (Join-Path $state "config.json") $cfg }; $env:GTPROTO_NO_FIRSTRUN = $null; & $restart; $env:GTPROTO_NO_FIRSTRUN = "1"; [string](& $waitSince 'firstrun: ' 10000) }
  $waitEl = { param($re, $ms = 4000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 200; $e = @(& $byName $script:hwnd $re) } until ($e.Count -or (Get-Date) -gt $deadline); , $e }
  $run1 = & $firstRun $null
  $offer = & $waitEl '^This one is deliberately plain$'
  $bubble = & $waitEl '^New: every keyboard shortcut lives here'
  $flags = Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json
  $mark = (Get-Content $trace).Count
  Start-Sleep -Milliseconds 500
  [Chk.W]::Chord($script:hwnd, 0x1B, @())    # Esc: not now
  $notNow = [string](& $waitSince 'firstrun: themes not now')
  Start-Sleep -Milliseconds 300
  $bubble = & $waitEl '^New: every keyboard shortcut lives here'
  if ($bubble.Count) { & $clickEl $bubble[0] }
  $listed = [string](& $waitSince 'overlay: shortcuts, from the hint')
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  $run2 = & $firstRun $std
  $run3 = & $firstRun $null
  # (fresh again, for the other answer)

  $go = & $waitEl '^Show me the themes$'
  $mark = (Get-Content $trace).Count
  if ($go.Count) { & $clickEl $go[0] }
  $shown = [string](& $waitSince 'firstrun: themes shown')
  $toSettings = [string](& $waitSince 'settings: open')

  # An install that has been through it: flags set, nothing else.
  $run5 = & $firstRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"themes_hint_shown":true,"shortcuts_hint_shown":true}'
  # The Shift hint, in a tab of its own where a program asks for the mouse.
  Set-Content (Join-Path $state "config.json") $std
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  Start-Sleep -Milliseconds 1500
  # A program that asks for the mouse as a TUI does: VT output and VT input
  # on, then the request, then, after a while, the request withdrawn.
  # Without VT input the console keeps the request to itself (cmd's prompt
  # writing it reached nothing).
  $tui = Join-Path $Scratch "wants-mouse.ps1"
  Set-Content $tui @(
    'Add-Type ''using System;using System.Runtime.InteropServices;public static class K{[DllImport("kernel32.dll")]public static extern IntPtr GetStdHandle(int n);[DllImport("kernel32.dll")]public static extern bool GetConsoleMode(IntPtr h,out uint m);[DllImport("kernel32.dll")]public static extern bool SetConsoleMode(IntPtr h,uint m);}'''
    '$in = [K]::GetStdHandle(-10); $m = 0; [void][K]::GetConsoleMode($in, [ref]$m); [void][K]::SetConsoleMode($in, ($m -bor 0x200) -band -bnot 0x7)'
    '$out = [K]::GetStdHandle(-11); [void][K]::GetConsoleMode($out, [ref]$m); [void][K]::SetConsoleMode($out, $m -bor 0x4)'
    '[Console]::Out.Write("$([char]27)[?1000h"); [Console]::Out.Flush()'
    'Start-Sleep 16'
    '[Console]::Out.Write("$([char]27)[?1000l"); [Console]::Out.Flush()'
  )
  $mark = (Get-Content $trace).Count
  [Chk.W]::Text($script:hwnd, "powershell -NoProfile -ExecutionPolicy Bypass -File `"$tui`"`r")
  $mouseOn = [string](& $waitSince 'term: mouse reporting on' 8000)
  Start-Sleep -Milliseconds 500
  $drag = {
    $s = Screen; $a = CellXY $s 2 3; $b = CellXY $s 24 5
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $a[0] $a[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $b[0] $b[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $b[0] $b[1]))
  }
  $atDrag = (@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | '
  $mark = (Get-Content $trace).Count
  & $drag
  $hint1 = [string](& $waitSince 'hint: shift, shown 1')
  $said = & $waitEl '^This program is using the mouse'
  Start-Sleep -Milliseconds 300
  & $drag
  $hint2 = [string](& $waitSince 'hint: shift, shown 2')
  Start-Sleep -Milliseconds 300
  & $drag
  $hint3 = [string](& $waitSince 'hint: shift, shown 3' 1500)
  $count = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).shift_hint_shown)
  $mark = (Get-Content $trace).Count
  $xy = CellXY (Screen) 3 4
  [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $xy[0] $xy[1])); Start-Sleep -Milliseconds 40
  [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $xy[0] $xy[1]))
  $noted = [string](& $waitSince 'menu: \[.*\], note: Nothing selected')
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  Start-Sleep -Milliseconds 300
  $mouseOff = [string](& $waitSince 'term: mouse reporting off' 20000)
  Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  Press 0x45 @(0x11, 0x10)    # Ctrl+Shift+E: cmd marks nothing
  $noFail = [string](& $waitSince 'hint: No failed commands')
  Type-Line "exit"
  Start-Sleep -Milliseconds 800
  Set-Content (Join-Path $state "config.json") $std
  if ($run1 -notmatch 'fresh true, themes true, shortcuts true' -or -not $offer.Count -or -not $bubble.Count) { Fail "hints: a new install was not offered the themes and the bubble ('$run1', offer $($offer.Count), bubble $($bubble.Count))" }
  elseif ($flags.themes_hint_shown -ne $true -or $flags.shortcuts_hint_shown -ne $true) { Fail "hints: the first run did not mark both as shown: $($flags | ConvertTo-Json -Compress)" }
  elseif (-not $notNow) { Fail "hints: Esc was not 'Not now'" }
  elseif (-not $listed) { Fail "hints: the bubble did not open the shortcut list" }
  elseif ($run2 -notmatch 'fresh false, themes false, shortcuts true') { Fail "hints: an existing install should get the bubble only: '$run2'" }
  elseif (-not $go.Count -or -not $shown -or -not $toSettings) { Fail "hints: 'Show me the themes' did not open settings (button $($go.Count), '$shown', '$toSettings')" }
  elseif ($run5 -notmatch 'fresh false, themes false, shortcuts false') { Fail "hints: shown once means never again: '$run5'" }
  elseif (-not $mouseOn -or -not $mouseOff) { Fail "hints: the program did not turn mouse reporting on and off ('$mouseOn', '$mouseOff'). Screen: $atDrag" }
  elseif (-not $hint1 -or -not $said.Count) { Fail "hints: a drag a program took said nothing ('$hint1', on screen $($said.Count)): $(& $lastTrace 'term: mouse|drag:'). Screen then: $atDrag" }
  elseif (-not $hint2 -or $hint3 -or $count -ne '2') { Fail "hints: the Shift hint should come twice and then never ('$hint2', '$hint3', saved '$count')" }
  elseif (-not $noted) { Fail "hints: the menu did not say why there is no Copy: $(& $lastTrace 'menu: ')" }
  elseif (-not $noFail) { Fail "hints: Ctrl+Shift+E with no failures said nothing: $(& $lastTrace 'jump|hint')" }
  else { Pass "hints: the themes offer to a new install only, the shortcuts bubble once, both answers, the Shift hint twice and then never, the menu's reason, and no failures said" }

  # 37. The update reminder. A release list with a newer version: the gear
  # gets its dot (and says so to a screen reader), and a click on it opens
  # settings at Updates, which names the version and links its release
  # page. "Clear the reminder" takes the dot away, and it stays away for
  # that version after a restart, when the gear opens at the top again.
  $releases = Join-Path $Scratch "releases-newer.json"
  Set-Content $releases '[{"tag_name":"v999.0.0","prerelease":false,"published_at":"2026-12-01T00:00:00Z","assets":[{"name":"GTerminal_999.0.0_x64.msi","browser_download_url":"https://github.com/guscatalano/GTerminal/releases/download/v999.0.0/GTerminal_999.0.0_x64.msi"}]}]'
  $env:GTPROTO_RELEASES = $releases
  $env:GTPROTO_UPDATE_DELAY_MS = "300"
  Set-Content (Join-Path $state "config.json") $std
  & $restart
  $found = [string](& $waitSince 'update: 999\.0\.0 available, dot true' 8000)
  $gearDot = & $waitEl '^Settings — version 999\.0\.0 is available$'
  $mark = (Get-Content $trace).Count
  if ($gearDot.Count) { & $clickEl $gearDot[0] }
  $atUpdates = [string](& $waitSince 'settings: jump Updates')
  Start-Sleep -Milliseconds 500
  $clear = & $waitEl '^Clear the reminder$'
  $win = [System.Windows.Automation.AutomationElement]::FromHandle($script:hwnd).Current.BoundingRectangle
  $inView = $clear.Count -and $clear[0].Current.BoundingRectangle.Y -ge $win.Y -and $clear[0].Current.BoundingRectangle.Bottom -le $win.Bottom
  $page = & $waitEl '^See what is new in 999\.0\.0$'
  if ($page.Count) { & $clickEl $page[0] }
  $opened = [string](& $waitSince 'update: open https://github\.com/guscatalano/GTerminal/releases/tag/v999\.0\.0 \(not, GTPROTO_NO_OPEN\)')
  if ($clear.Count) { & $clickEl $clear[0] }
  $cleared = [string](& $waitSince 'update: reminder cleared for 999\.0\.0')
  $dismissed = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).update_dismissed)
  $plainGear = & $waitEl '^Settings$'
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  $cfg = Get-Content (Join-Path $state "config.json") -Raw
  & $restart
  $quiet = [string](& $waitSince 'update: 999\.0\.0 available, dot false' 8000)
  $gearAfter = & $waitEl '^Settings$'
  if ($gearAfter.Count) { & $clickEl $gearAfter[0] }
  $openedTop = [string](& $waitSince 'settings: open')
  $jumpedAgain = [string](& $waitSince 'settings: jump Updates' 1000)
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  $env:GTPROTO_RELEASES = $noReleases
  $env:GTPROTO_UPDATE_DELAY_MS = $null
  Set-Content (Join-Path $state "config.json") $std
  if (-not $found) { Fail "update: the newer release was not found: $(& $lastTrace 'update: ')" }
  elseif (-not $gearDot.Count) { Fail "update: the gear does not say a version is out: $(@(& $byName $script:hwnd '^Settings') | ForEach-Object { '[' + $_.Current.Name + ']' })" }
  elseif (-not $atUpdates -or -not $clear.Count -or -not $inView) { Fail "update: the gear did not open at Updates ('$atUpdates', clear $($clear.Count), in view $inView)" }
  elseif (-not $opened) { Fail "update: the release page was not offered: $(& $lastTrace 'update: ')" }
  elseif (-not $cleared -or $dismissed -ne '999.0.0' -or -not $plainGear.Count) { Fail "update: clearing the reminder ('$cleared', saved '$dismissed', plain gear $($plainGear.Count))" }
  elseif (-not $quiet -or -not $gearAfter.Count) { Fail "update: a cleared version came back after a restart ('$quiet', plain gear $($gearAfter.Count)); config $cfg" }
  elseif (-not $openedTop -or $jumpedAgain) { Fail "update: without the dot the gear should open at the top ('$openedTop', '$jumpedAgain')" }
  else { Pass "update: a newer release puts a dot on the gear, which opens at Updates with its release page; clearing it keeps it cleared for that version" }

  # 38. AI titles. A stand-in endpoint on this machine (Anthropic's shape)
  # answers with five titles. The tab menu's "Suggest title…" lists the
  # local guesses and "Ask AI"; asking sends the app's prompt and request
  # and shows the five; picking one names the tab. With auto-titles on, an
  # unnamed tab is named on its own, and a named one is left alone.
  $aiPort = Get-Random -Minimum 20000 -Maximum 40000
  $aiLog = Join-Path $Scratch "ai-requests.log"
  Remove-Item $aiLog -ErrorAction SilentlyContinue
  $aiJob = Start-Job -ArgumentList $aiPort, $aiLog -ScriptBlock {
    param($port, $log)
    $l = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, $port); $l.Start()
    while ($true) {
      $c = $l.AcceptTcpClient()
      try {
        $s = $c.GetStream(); $s.ReadTimeout = 3000
        $r = [System.IO.StreamReader]::new($s, [Text.Encoding]::UTF8)
        $headers = @(); while ($null -ne ($line = $r.ReadLine()) -and $line -ne '') { $headers += $line }
        $len = 0; foreach ($h in $headers) { if ($h -match '^content-length:\s*(\d+)') { $len = [int]$Matches[1] } }
        $sb = [Text.StringBuilder]::new()
        try { while ($sb.Length -lt $len) { $ch = $r.Read(); if ($ch -lt 0) { break }; [void]$sb.Append([char]$ch); if ([Text.Encoding]::UTF8.GetByteCount($sb.ToString()) -ge $len) { break } } } catch {}
        Add-Content $log (($headers -join "`n") + "`n`n" + $sb.ToString() + "`n=====")
        $body = '{"content":[{"type":"text","text":"1. Build server\n2. Logs\n3. Deploy\n4. Tests\n5. Notes"}],"stop_reason":"end_turn"}'
        $bytes = [Text.Encoding]::UTF8.GetBytes($body)
        $head = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nContent-Type: application/json`r`nContent-Length: $($bytes.Length)`r`nConnection: close`r`n`r`n")
        $s.Write($head, 0, $head.Length); $s.Write($bytes, 0, $bytes.Length); $s.Flush()
      } catch {} finally { $c.Close() }
    }
  }
  Start-Sleep -Milliseconds 2500
  $aiCfg = '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"ai_base_url":"http://127.0.0.1:' + $aiPort + '"}'
  Set-Content (Join-Path $state "config.json") $aiCfg
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1200
  $deadline = (Get-Date).AddSeconds(5)
  do { Start-Sleep -Milliseconds 200; $tabRect0 = & $tabRect $script:hwnd 0 } until ($tabRect0 -or (Get-Date) -gt $deadline)
  $menuSeen = [string](& $tabMenu $script:hwnd 0 '^Suggest title')
  $sugg = [string](& $waitSince 'titles: suggested \[')
  $items = if ($sugg -match 'suggested \[(.*)\]$') { @([regex]::Matches($Matches[1], '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value }) } else { @() }
  $askAt = -1; for ($k = 0; $k -lt $items.Count; $k++) { if ($items[$k] -match 'Ask AI for titles') { $askAt = $k; break } }
  $mark = (Get-Content $trace).Count
  if ($askAt -ge 0) {
    for ($k = 0; $k -lt $askAt; $k++) { [Chk.W]::Chord($script:hwnd, 0x28, @()); Start-Sleep -Milliseconds 40 }
    [Chk.W]::Chord($script:hwnd, 0x0D, @())
  }
  $gave = [string](& $waitSince 'titles: the model gave \[' 10000)
  Start-Sleep -Milliseconds 300
  [Chk.W]::Chord($script:hwnd, 0x0D, @())    # the first: Build server
  $named = [string](& $waitSince 'titles: tab \d+ named "Build server"')
  $namedId = if ($named -match 'tab (\d+) named') { [int]$Matches[1] } else { -1 }
  $deadline = (Get-Date).AddSeconds(3)
  do { Start-Sleep -Milliseconds 200; $onTab = (& $tabRect $script:hwnd 0).name } until ($onTab -eq 'Build server' -or (Get-Date) -gt $deadline)
  $req = if (Test-Path $aiLog) { Get-Content $aiLog -Raw } else { '' }
  # Auto-titles: a second tab with something in it, unnamed.
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  Start-Sleep -Milliseconds 1500
  Type-Line "echo gt38-auto"
  Start-Sleep -Milliseconds 800
  Set-Content (Join-Path $state "config.json") ($aiCfg.TrimEnd('}') + ',"ai_auto_titles":true}')
  $env:GTPROTO_AI_TICK_MS = "1000"
  & $restart
  $env:GTPROTO_AI_TICK_MS = $null
  $auto = [string](& $waitSince 'titles: auto, tab \d+' 10000)
  $autoId = if ($auto -match 'auto, tab (\d+)') { [int]$Matches[1] } else { -1 }
  $autoNamed = [string](& $waitSince "titles: tab $autoId named `"Build server`"" 8000)
  Start-Sleep -Milliseconds 2500
  # Every unnamed tab once, one a tick; never twice, never the named one.
  $autoIds = @(Get-Content $trace | Select-Object -Skip $mark | Where-Object { $_ -match 'titles: auto, tab (\d+)' } | ForEach-Object { [int]($_ -replace '.*auto, tab (\d+).*', '$1') })
  Stop-Job $aiJob -ErrorAction SilentlyContinue; Remove-Job $aiJob -Force -ErrorAction SilentlyContinue
  Set-Content (Join-Path $state "config.json") $std
  if ($askAt -lt 0) { Fail "titles: Suggest title… had no Ask AI with an endpoint set: '$sugg'; tab menu '$menuSeen', tab $($tabRect0.name) of $($tabRect0.count); $(@(Get-Content $trace | Select-Object -Last 6) -join ' / ')" }
  elseif (-not $gave) { Fail "titles: asking the model gave nothing: $(& $lastTrace 'titles: ')" }
  elseif ($req -notmatch 'POST /v1/messages' -or $req -notmatch 'x-api-key: none' -or $req -notmatch 'anthropic-version: 2023-06-01' -or $req -notmatch 'You name terminal tabs' -or $req -notmatch 'Working directory: ') { Fail "titles: the request is not the app's: $($req.Substring(0, [math]::Min(600, $req.Length)))" }
  elseif (-not $named -or $onTab -ne 'Build server') { Fail "titles: picking 'Build server' did not name the tab ('$named', tab says '$onTab')" }
  elseif ($autoId -lt 0 -or $autoId -eq $namedId -or -not $autoNamed) { Fail "titles: auto-titles should name the unnamed tab only ('$auto', named before $namedId, '$autoNamed')" }
  elseif (@($autoIds | Select-Object -Unique).Count -ne $autoIds.Count -or $autoIds -contains $namedId) { Fail "titles: auto-titles came back to a named tab: passes on [$($autoIds -join ', ')], named by hand $namedId" }
  else { Pass "titles: Suggest title… with its guesses and Ask AI, the app's request, a pick names the tab, and auto-titles names only an unnamed tab" }

  # 39. Remote control and pairing, against the app's own server. Settings'
  # On starts it (a token made on the way in), on this machine only; the
  # strip's badge says it is on. A device asking to pair is listed with its
  # code; Allow hands it the token, and not before. Off closes the port.
  $rport = Get-Random -Minimum 41000 -Maximum 50000
  Set-Content (Join-Path $state "config.json") ('{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"remote_pairing":true,"remote_tls":false,"remote_port":' + $rport + '}')
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $gear = & $waitEl '^Settings$'
  if ($gear.Count) { & $clickEl $gear[0] }
  $null = & $waitSince 'settings: open'
  [Chk.W]::Text($script:hwnd, "remote control")
  Start-Sleep -Milliseconds 600
  $onBtn = & $waitEl '^On$'
  $mark = (Get-Content $trace).Count
  if ($onBtn.Count) { & $clickEl $onBtn[0] }
  $listening = [string](& $waitSince "remote: remote_enabled = true; Listening on 127\.0\.0\.1 only, port $rport\." 5000)
  $tok = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).remote_token)
  $badge = & $waitEl '^Remote on$'
  $start = $null; try { $start = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:$rport/pair/start" -UserAgent 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)' -TimeoutSec 5 } catch { $startErr = $_.Exception.Message }
  $timeline = @(); $waiting = @()
  if ($start) {
    foreach ($k in 1..16) {
      Start-Sleep -Milliseconds 500
      $all = @(& $byName $script:hwnd '.')
      $waiting = @($all | Where-Object { $_.Current.Name -match ('^iPhone wants to connect\. Code on it: ' + $start.code + '$') })
      $timeline += "$($k * 500)ms: $($all.Count) el, waiting $($waiting.Count), allow $(@($all | Where-Object { $_.Current.Name -eq 'Allow' }).Count), pairing row $(@($all | Where-Object { $_.Current.Name -eq 'Pairing from a device' }).Count)"
      if ($waiting.Count) { break }
    }
  }
  $treeAt = @(& $byName $script:hwnd '.')
  $before = $null; if ($start) { try { $before = Invoke-RestMethod -Uri "http://127.0.0.1:$rport/pair/status?id=$($start.id)" -TimeoutSec 5 } catch {} }
  $allow = & $waitEl '^Allow$'
  $mark = (Get-Content $trace).Count
  if ($allow.Count) { & $clickEl $allow[0] }
  $allowed = [string](& $waitSince 'remote: allowed a device \(true\)')
  $after = $null; if ($start) { try { $after = Invoke-RestMethod -Uri "http://127.0.0.1:$rport/pair/status?id=$($start.id)" -TimeoutSec 5 } catch {} }
  $offBtn = & $waitEl '^Off$'
  $mark = (Get-Content $trace).Count
  if ($offBtn.Count) { & $clickEl $offBtn[0] }
  $off = [string](& $waitSince 'remote: remote_enabled = false; Off\.')
  Start-Sleep -Milliseconds 500
  # A fresh TCP connection, not HTTP: a pooled keep-alive connection from
  # the requests above says nothing about whether the port is still open.
  $tcp = [System.Net.Sockets.TcpClient]::new()
  try { $stillUp = $tcp.ConnectAsync("127.0.0.1", $rport).Wait(1500); $offSaid = if ($stillUp) { 'connected' } else { 'no answer' } } catch { $stillUp = $false; $offSaid = $_.Exception.InnerException.Message } finally { $tcp.Dispose() }
  $badgeGone = -not @(& $byName $script:hwnd '^Remote on$').Count
  [Chk.W]::Chord($script:hwnd, 0x1B, @()); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x1B, @())
  Set-Content (Join-Path $state "config.json") $std
  if (-not $onBtn.Count -or -not $listening) { Fail "remote: On did not start the server on 127.0.0.1:$rport ('$listening'): $(& $lastTrace 'remote: ')" }
  elseif ($tok.Length -lt 20) { Fail "remote: turning it on made no token ('$tok')" }
  elseif (-not $badge.Count) { Fail "remote: the strip has no badge while it is on" }
  elseif (-not $start -or -not $start.code) { Fail "remote: the device could not ask to pair: $startErr" }
  elseif (-not $waiting.Count) { Fail "remote: the waiting device is not listed with its code $($start.code): $($timeline -join ' | '); $($treeAt.Count) elements, $((@($treeAt | Where-Object { $_.Current.Name } | Select-Object -Last 25 | ForEach-Object { '[' + $_.Current.Name + ']' })) -join ' '); trace $(& $lastTrace 'remote: ')" }
  elseif ($before.state -ne 'waiting' -or $before.token) { Fail "remote: before Allow the device got '$($before.state)' $(if ($before.token) { 'and a token' })" }
  elseif (-not $allowed -or $after.state -ne 'approved' -or $after.token -ne $tok) { Fail "remote: Allow did not hand over the token ('$allowed', state '$($after.state)'). Allow at $(if ($allow.Count) { $allow[0].Current.BoundingRectangle }), last: $(@(Get-Content $trace | Where-Object { $_ -match 'mouse: down|remote|settings: (open|closed)' } | Select-Object -Last 8) -join ' | ')" }
  elseif (-not $off -or $stillUp -or -not $badgeGone) { Fail "remote: Off did not close the port and drop the badge ('$off', still up $stillUp ($offSaid), badge gone $badgeGone)" }
  else { Pass "remote: On starts the app's server with a new token on this machine only, the badge says so, a pairing device is listed with its code and gets the token only on Allow, and Off closes the port" }

  # 40. The predictor's setting. "Smart dropdown" in settings is written as
  # the app writes it, and the daemon's predictor takes it up in the next
  # PowerShell it starts: a new tab's PSReadLine shows its list view.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"pwsh","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $gear = & $waitEl '^Settings$'
  if ($gear.Count) { & $clickEl $gear[0] }
  $null = & $waitSince 'settings: open'
  [Chk.W]::Text($script:hwnd, "autocomplete")
  Start-Sleep -Milliseconds 600
  # Six choices: a dropdown, opened from its current value.
  $opener = & $waitEl '^Autocomplete suggestions: Shell default$'
  if ($opener.Count) { & $clickEl $opener[0] }
  $listPill = & $waitEl '^Autocomplete suggestions: Smart dropdown \(history \+ GTerminal\)$'
  $mark = (Get-Content $trace).Count
  if ($listPill.Count) { & $clickEl $listPill[0] }
  $setTo = [string](& $waitSince 'settings: prediction = "list"')
  $saved = [string]((Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).prediction)
  [Chk.W]::Chord($script:hwnd, 0x1B, @()); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x1B, @())
  Start-Sleep -Milliseconds 400
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T: a new PowerShell
  Start-Sleep -Milliseconds 3500
  Type-Line '"view=" + (Get-PSReadLineOption).PredictionViewStyle'
  $s = Wait-Screen { param($s) (Text $s) -match 'view=\w+' } 8000
  $view = if ((Text $s) -match 'view=(\w+)') { $Matches[1] } else { '' }
  Type-Line "exit"
  Start-Sleep -Milliseconds 800
  Set-Content (Join-Path $state "config.json") $std
  if (-not $listPill.Count -or -not $setTo -or $saved -ne 'list') { Fail "predictor: the setting did not take 'Smart dropdown' (pill $($listPill.Count), '$setTo', saved '$saved')" }
  elseif ($view -ne 'ListView') { Fail "predictor: a new PowerShell has view '$view', wanted ListView. Screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 3) -join ' | ')" }
  else { Pass "predictor: Smart dropdown is saved as the app saves it, and the next PowerShell the daemon starts shows its suggestions as a list" }

  # 41. The title bar, as the app's. The tab strip is the window's title bar,
  # with no Windows caption above it, and carries the app's buttons and
  # window controls. "+" offers each shell, and a Command Prompt tab wears
  # the >_ badge. A tab's × closes it on a second click; the last tab closed
  # by hand leaves a new one. A tab click leaves Settings. A held
  # Ctrl+Shift+T opens one tab, not one per repeat. A double-click renames
  # in place, the typing replacing the name. Esc leaves full screen. A light
  # theme gets light chrome.
  & $fresh
  Set-Content (Join-Path $state "config.json") '{"default_shell":"pwsh","restore_prompt":false,"grace_minutes":0,"theme":"solarized-light"}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1200
  $themeLine = [string](& $lastTrace '^\s*[\d.]+ms theme ')
  $captionGap = [Chk.W]::TopGap($script:hwnd)
  $controls = @(& $byName $script:hwnd '^(Minimize|Maximize / restore|Close window — sessions keep running|Toggle session sidebar \(Ctrl\+Shift\+B\)|Split the terminal.*|Restore a detached session.*|Full screen \(F11\).*|Drag to move the window)$' | ForEach-Object { $_.Current.Name } | Sort-Object -Unique)
  # "+": its menu, and a Command Prompt tab from it.
  $plus = & $waitEl '^New tab \(Ctrl\+Shift\+T\)'
  $mark = (Get-Content $trace).Count
  if ($plus.Count) { & $clickEl $plus[0] }
  $plusMenu = [string](& $waitSince 'newtab menu: ')
  $cmdRow = & $waitEl '^New Command Prompt tab$'
  $mark = (Get-Content $trace).Count
  if ($cmdRow.Count) { & $clickEl $cmdRow[0] }
  $cmdTab = [string](& $waitSince 'new tab: cmd')
  $badge = & $waitEl '^Command Prompt$' 6000
  $tabsAfterPlus = (& $tabRect $script:hwnd 0).count
  # The new tab's ×: armed by one click, closed by the second.
  $xs = @(& $byName $script:hwnd '^Close tab — restorable')
  $mark = (Get-Content $trace).Count
  if ($xs.Count -ge 2) { & $clickEl $xs[1] }
  $armedX = [string](& $waitSince 'tabs: × armed on')
  $stillAfterOne = (& $tabRect $script:hwnd 0).count
  $xs = @(& $byName $script:hwnd '^(Close tab — restorable|\?$)')
  $xq = @(& $byName $script:hwnd '^Close tab — restorable')
  if ($xq.Count -ge 2) { & $clickEl $xq[1] }
  $closedX = [string](& $waitSince 'tabs: close \d+ by its ×')
  Start-Sleep -Milliseconds 1500
  $tabsAfterX = (& $tabRect $script:hwnd 0).count
  # The last tab, closed by hand: a new one, and the window stays.
  $mark = (Get-Content $trace).Count
  Press 0x57 @(0x11, 0x10); Start-Sleep -Milliseconds 300; Press 0x57 @(0x11, 0x10)
  $lastNew = [string](& $waitSince 'tabs: the last one closed, a new one opens' 6000)
  Start-Sleep -Milliseconds 1500
  $stillOpen = [Chk.W]::Alive($script:hwnd)
  $tabsAfterLast = (& $tabRect $script:hwnd 0).count
  # A tab click leaves Settings.
  Press 0x54 @(0x11, 0x10); Start-Sleep -Milliseconds 1500
  $gear = & $waitEl '^Settings$'
  if ($gear.Count) { & $clickEl $gear[0] }
  $null = & $waitSince 'settings: open'
  $mark = (Get-Content $trace).Count
  $t0 = & $tabRect $script:hwnd 0
  if ($t0) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $t0.x $t0.y)); Start-Sleep -Milliseconds 50; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $t0.x $t0.y)) }
  $leftSettings = [string](& $waitSince 'settings: closed' 3000)
  # Held Ctrl+Shift+T: one tab, however many repeats.
  Start-Sleep -Milliseconds 800
  $before = (& $tabRect $script:hwnd 0).count
  [Chk.W]::ChordHeld($script:hwnd, 0x54, @(0x11, 0x10), 6)
  Start-Sleep -Milliseconds 2500
  $afterHeld = (& $tabRect $script:hwnd 0).count
  # Double-click the first tab: rename, the typing replacing the name.
  $t0 = & $tabRect $script:hwnd 0
  $mark = (Get-Content $trace).Count
  if ($t0) {
    foreach ($k in 1..2) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $t0.x $t0.y)); Start-Sleep -Milliseconds 30; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $t0.x $t0.y)); Start-Sleep -Milliseconds 60 }
  }
  $renameStart = [string](& $waitSince 'rename: start' 3000)
  [Chk.W]::Text($script:hwnd, 'gt41')
  [Chk.W]::Chord($script:hwnd, 0x0D, @())
  $renamed = [string](& $waitSince 'rename: tab \d+ "gt41"' 3000)
  # A tab's – parks it; the restore menu's × on its row arms on the first
  # click and ends the session on the second.
  $mark = (Get-Content $trace).Count
  $hideBtn = @(& $byName $script:hwnd '^Hide tab — park it aside')
  if ($hideBtn.Count) { & $clickEl $hideBtn[0] }
  $hid = [string](& $waitSince 'tabs: hide \d+ by its –')
  Start-Sleep -Milliseconds 400
  $mark = (Get-Content $trace).Count
  Press 0x5A @(0x11, 0x10)    # Ctrl+Shift+Z
  $null = & $waitSince 'restore menu: '
  $kx = @(& $waitEl '^Kill session \(click twice\)$')
  if ($kx.Count) { & $clickEl $kx[$kx.Count - 1] }
  $xOn = [string](& $waitSince 'restore: × on')
  $killedAtOnce = [string](& $waitSince 'restore: killed' 600)
  $kx2 = @(& $waitEl '^Kill session — click again$')
  if ($kx2.Count) { & $clickEl $kx2[0] }
  $xKilled = [string](& $waitSince 'restore: killed \d+')
  Press 0x1B; Start-Sleep -Milliseconds 300
  # The Split button splits the tab; a double-click on the divider evens
  # the split out.
  $mark = (Get-Content $trace).Count
  $splitBtn = @(& $byName $script:hwnd '^Split the terminal')
  if ($splitBtn.Count) { & $clickEl $splitBtn[0] }
  $splitDone = [string](& $waitSince 'panes: split \d+ Row')
  $div = @(& $waitEl '^Divider$')
  if ($div.Count) {
    $r = $div[0].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $at = LParam ([int]($r.X + $r.Width / 2 - $o.X)) ([int]($r.Y + $r.Height / 2 - $o.Y))
    foreach ($k in 1..2) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 30; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at); Start-Sleep -Milliseconds 60 }
  }
  $evened = [string](& $waitSince 'panes: evened out')
  # F11, then Esc. In zen the status bar stays and the exit pill is up;
  # a second F11 and a click on the pill leaves it too.
  $mark = (Get-Content $trace).Count
  Press 0x7A; $zenOn = [string](& $waitSince 'zen: on' 3000)
  Start-Sleep -Milliseconds 400
  $zenStatus = @(& $byName $script:hwnd '^Status bar$').Count
  $zenPill = @(& $waitEl '^Exit full screen$')
  Press 0x1B; $zenOff = [string](& $waitSince 'zen: off' 3000)
  $mark = (Get-Content $trace).Count
  Press 0x7A; $null = & $waitSince 'zen: on' 3000
  $pill = @(& $waitEl '^Exit full screen$')
  # Drag it up and left: it moves there and is remembered.
  $pillMoved = ''; $pillFrom = $null; $pillTo = $null
  if ($pill.Count) {
    $pillFrom = $pill[0].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $px0 = [int]($pillFrom.X + $pillFrom.Width / 2 - $o.X); $py0 = [int]($pillFrom.Y + $pillFrom.Height / 2 - $o.Y)
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $px0 $py0)); Start-Sleep -Milliseconds 50
    foreach ($k in 1..10) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam ($px0 - 20 * $k) ($py0 - 10 * $k))); Start-Sleep -Milliseconds 30 }
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam ($px0 - 200) ($py0 - 100)))
    $pillMoved = [string](& $waitSince 'zen: pill moved to' 3000)
    Start-Sleep -Milliseconds 300
    $pill = @(& $waitEl '^Exit full screen$')
    if ($pill.Count) { $pillTo = $pill[0].Current.BoundingRectangle }
  }
  $pillSaved = Test-Path (Join-Path $state "proto-zen-pill.json")
  if ($pill.Count) { & $clickEl $pill[0] }
  $pillOff = [string](& $waitSince 'zen: off' 3000)
  Start-Sleep -Milliseconds 600
  Set-Content (Join-Path $state "config.json") $std
  $bar = if ($themeLine -match 'bar #([0-9a-f]{6})') { [Convert]::ToInt32($Matches[1], 16) } else { -1 }
  $barLight = $bar -ge 0 -and ((($bar -shr 16) -band 0xff) + (($bar -shr 8) -band 0xff) + ($bar -band 0xff)) -gt 600
  if ($captionGap -gt 4) { Fail "title bar: the client area starts $captionGap px under the window's top: a Windows caption is still there" }
  elseif ($controls.Count -lt 8) { Fail "title bar: missing the app's buttons and controls, have: $($controls -join ' | ')" }
  elseif ($plusMenu -notmatch 'New tab — default shell' -or $plusMenu -notmatch 'New Command Prompt tab' -or $plusMenu -notmatch 'New Windows PowerShell tab') { Fail "title bar: the + menu is '$plusMenu'" }
  elseif (-not $cmdTab -or -not $badge.Count) { Fail "title bar: + did not open a Command Prompt tab with its badge ('$cmdTab', badge $($badge.Count))" }
  elseif (-not $armedX -or $stillAfterOne -ne $tabsAfterPlus) { Fail "tabs: one click on × should arm it and close nothing ('$armedX', $tabsAfterPlus then $stillAfterOne)" }
  elseif (-not $closedX -or $tabsAfterX -ne $tabsAfterPlus - 1) { Fail "tabs: the second click on × did not close the tab ('$closedX', $tabsAfterPlus then $tabsAfterX)" }
  elseif (-not $lastNew -or -not $stillOpen -or $tabsAfterLast -ne 1) { Fail "tabs: closing the last tab should leave a new one in the window ('$lastNew', open $stillOpen, tabs $tabsAfterLast)" }
  elseif (-not $leftSettings) { Fail "tabs: a tab click left Settings open" }
  elseif ($afterHeld -ne $before + 1) { Fail "keys: a held Ctrl+Shift+T went from $before tabs to $afterHeld" }
  elseif (-not $renameStart -or -not $renamed) { Fail "tabs: a double-click should rename, the typing replacing the name ('$renameStart', '$renamed')" }
  elseif (-not $hid) { Fail "tabs: the – on a tab did not park it ($($hideBtn.Count) buttons)" }
  elseif (-not $xOn -or $killedAtOnce) { Fail "restore menu: one click on a row's × should arm it and end nothing ('$xOn', '$killedAtOnce', $($kx.Count) ×)" }
  elseif (-not $xKilled) { Fail "restore menu: the second click on × did not end the session ($($kx2.Count) armed ×)" }
  elseif (-not $splitDone -or -not $evened) { Fail "panes: the Split button should split and a double-click on the divider even it out ('$splitDone', $($div.Count) dividers, '$evened')" }
  elseif (-not $zenOn -or -not $zenOff) { Fail "zen: Esc did not leave full screen ('$zenOn', '$zenOff')" }
  elseif (-not $zenStatus -or -not $zenPill.Count) { Fail "zen: the status bar ($zenStatus) and the exit pill ($($zenPill.Count)) should both be up in full screen" }
  elseif (-not $pillMoved -or -not $pillTo -or [Math]::Abs(($pillFrom.X - $pillTo.X) - 200) -gt 8 -or -not $pillSaved) { Fail "zen: dragging the pill should move it 200 px left and keep that ('$pillMoved', from $pillFrom to $pillTo, saved $pillSaved)" }
  elseif (-not $pillOff) { Fail "zen: a click on the exit pill did not leave full screen ($($pill.Count) pill)" }
  elseif (-not $barLight) { Fail "title bar: Solarized Light's chrome is not light: '$themeLine'" }
  else { Pass "title bar: the strip is the title bar with the app's buttons and controls; + offers each shell and a cmd tab wears >_; × closes on a second click; the last tab leaves a new one; a tab click leaves Settings; a held Ctrl+Shift+T is one tab; a double-click renames; – parks a tab and the restore menu's × ends it on a second click; Split splits and a double-click on the divider evens it; full screen keeps the status bar and its pill, which a drag moves, and Esc or the pill leaves it; a light theme's chrome is light" }

  # 27. The summon hotkey and the tray. A window with a hotkey set (one
  # nobody uses) registers it and puts up a tray icon that names it.
  # Closing the last window hides it to the tray, keeping its sessions; the
  # hotkey brings it back, and so does the tray's click; the tray's Quit
  # ends the program and leaves the sessions running. Each is posted to the
  # program's own message window, never typed.
  Stop-Process -Id $p.Id -Force; Start-Sleep -Milliseconds 800
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"summon_hotkey":"Control+Alt+Shift+F23"}'
  $mark = (Get-Content $trace).Count
  $env:GTPROTO_TRACE = $trace; $env:GTPROTO_NO_TRAY = $null
  $p = Start-Process -FilePath $Proto -PassThru; $started += $p.Id
  $env:GTPROTO_TRACE = $null; $env:GTPROTO_NO_TRAY = "1"
  $opened = & $waitSince 'window open, tabs' 10000
  $ids = if ($opened -match '\[(.*)\]') { @([int[]]($Matches[1] -split ',\s*')) } else { @() }
  $registered = & $waitSince 'summon: registered Ctrl\+Alt\+Shift\+F23'
  $tray = & $waitSince 'tray: .*press Ctrl\+Alt\+Shift\+F23 to show'
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $msgWin = [IntPtr]::Zero
  foreach ($i in 1..30) { $msgWin = [Chk.M]::Summon($p.Id); if ($msgWin -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $waitVisible = { param($want) $deadline = (Get-Date).AddSeconds(3); do { Start-Sleep -Milliseconds 100 } until ([Chk.M]::IsWindowVisible($script:hwnd) -eq $want -or (Get-Date) -gt $deadline); [Chk.M]::IsWindowVisible($script:hwnd) -eq $want }
  [void][Chk.M]::PostMessage($script:hwnd, 0x10, [IntPtr]0, [IntPtr]0)        # WM_CLOSE
  $hid = & $waitSince 'close: hidden to the tray'
  $hidden = & $waitVisible $false
  $kept = @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $ids -contains $_.id -and $_.attached }).Count
  [void][Chk.M]::PostMessage($msgWin, 0x312, [IntPtr]1, [IntPtr]0)            # WM_HOTKEY
  $byKey = (& $waitSince 'summon: showed the window') -and (& $waitVisible $true)
  [void][Chk.M]::PostMessage($script:hwnd, 0x10, [IntPtr]0, [IntPtr]0)
  $null = & $waitVisible $false
  $mark = (Get-Content $trace).Count
  [void][Chk.M]::PostMessage($msgWin, 0x8001, [IntPtr]1, [IntPtr]0x202)       # the tray's callback: left button up
  $byTray = (& $waitSince 'summon: showed the window') -and (& $waitVisible $true)
  [void][Chk.M]::PostMessage($msgWin, 0x111, [IntPtr]2, [IntPtr]0)            # WM_COMMAND: Quit
  $quit = $p.WaitForExit(5000)
  $alive = @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $ids -contains $_.id -and $_.alive -and -not $_.expires_ms }).Count
  if (-not $registered) { Fail "summon: the hotkey was not registered: $(& $since 'summon')" }
  elseif (-not $tray) { Fail "summon: the tray does not name the hotkey: $(& $since 'tray')" }
  elseif ($msgWin -eq [IntPtr]::Zero) { Fail "summon: no message window for process $($p.Id)" }
  elseif (-not $hid -or -not $hidden) { Fail "summon: closing the last window did not hide it ('$hid', hidden $hidden)" }
  elseif ($kept -ne $ids.Count) { Fail "summon: hidden, the window should keep its $($ids.Count) sessions attached; $kept are" }
  elseif (-not $byKey) { Fail "summon: the hotkey did not bring the window back" }
  elseif (-not $byTray) { Fail "summon: the tray's click did not bring the window back" }
  elseif (-not $quit) { Fail "summon: the tray's Quit did not end the program" }
  elseif ($alive -ne $ids.Count) { Fail "summon: after Quit $alive of $($ids.Count) sessions run on, wanted all" }
  else { Pass "summon: the hotkey is registered and named in the tray, closing hides to the tray, the hotkey and the tray bring it back, and Quit leaves the sessions running" }
} finally {
  foreach ($id in $started) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
  if ($null -ne $savedClip) { Set-Clipboard -Value $savedClip }
}
if ($failed) { Write-Host "`n$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host "`nall prototype checks passed" -ForegroundColor Green
