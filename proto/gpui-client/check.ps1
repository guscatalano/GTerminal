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
  [string] $Scratch = (Join-Path $env:TEMP "gterm-check-$PID"),
  # For mutants: stop at the first failure that matches, once it has said
  # what it was there to say; the rest would only take time.
  [string] $StopOn = '',
  # Start at check N (with a window of its own) and stop after check N:
  # 0 is from the first and to the last. Not -From and -To: PowerShell's
  # names ignore case, and checks have $from and $to of their own.
  [int] $StartAt = 0,
  [int] $StopAt = 0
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
    // A modifier pressed with Alt down is a system key too (Shift after
    // Alt comes as WM_SYSKEYDOWN, context bit set), as a keyboard sends it.
    bool altDown = false;
    foreach (var m in mods) {
      bool sys = alt && (m == 0x12u || altDown);
      PostMessage(h, sys ? 0x0104u : 0x0100u, new IntPtr(m), new IntPtr(unchecked((int)(1 | (MapVirtualKey(m, 0) << 16) | (sys ? ctx : 0u)))));
      if (m == 0x12u) altDown = true;
    }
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
    // Released last to first, as fingers do. While Alt is held the others
    // come up as system keys; Alt's own release, after a key was pressed
    // with it, is a plain WM_KEYUP. A WM_SYSKEYUP for Alt is what a
    // keyboard sends only for Alt pressed alone: DefWindowProc takes it as
    // that and puts the window in menu mode, where the next keys wait (a
    // Ctrl+Shift+M after Alt+Shift+- was read 8 s late).
    for (int j = mods.Length - 1; j >= 0; j--) {
      uint m = mods[j];
      bool held = alt && m != 0x12u && System.Array.IndexOf(mods, 0x12u) < j;
      PostMessage(h, held ? 0x0105u : 0x0101u, new IntPtr(m), new IntPtr(unchecked((int)(1 | (MapVirtualKey(m, 0) << 16) | (held ? ctx : 0u) | 0xC0000000u))));
    }
    SetKeyboardState(saved);
    ChordLog.Add(string.Format("vk {0:X} mods {1} attached {2} err {3}", vk, string.Join("+", System.Array.ConvertAll(mods, x => x.ToString("X"))), attached, attachErr));
    if (ChordLog.Count > 40) ChordLog.RemoveAt(0);
  } finally { AttachThreadInput(me, target, false); }
}
// A wheel notch with modifiers held, the way Chord holds them: in the
// window thread's keyboard state until the window has taken the message.
// x and y are screen coordinates, as WM_MOUSEWHEEL carries them.
// A mouse message with modifiers held, as ModWheel holds them.
public static void ModMsg(IntPtr h, uint msg, int wp, int x, int y, uint[] mods) {
  uint pid; uint target = GetWindowThreadProcessId(h, out pid); uint me = GetCurrentThreadId();
  AttachThreadInput(me, target, true);
  try {
    var saved = new byte[256]; GetKeyboardState(saved);
    var st = (byte[])saved.Clone(); foreach (var m in mods) st[m] = 0x80; SetKeyboardState(st);
    PostMessage(h, msg, new IntPtr(wp), new IntPtr(unchecked((int)(((uint)(y & 0xffff) << 16) | (uint)(x & 0xffff)))));
    IntPtr res;
    for (int i = 0; i < 3; i++) { SendMessageTimeout(h, 0, IntPtr.Zero, IntPtr.Zero, 0x0002, 3000, out res); System.Threading.Thread.Sleep(15); }
    SetKeyboardState(saved);
  } finally { AttachThreadInput(me, target, false); }
}
public static void ModWheel(IntPtr h, int delta, int x, int y, uint[] mods) {
  uint pid; uint target = GetWindowThreadProcessId(h, out pid); uint me = GetCurrentThreadId();
  AttachThreadInput(me, target, true);
  try {
    var saved = new byte[256]; GetKeyboardState(saved);
    var st = (byte[])saved.Clone(); foreach (var m in mods) st[m] = 0x80; SetKeyboardState(st);
    uint keys = System.Array.IndexOf(mods, 0x11u) >= 0 ? 0x0008u : 0u;
    PostMessage(h, 0x020A, new IntPtr(unchecked((int)(((uint)(delta & 0xffff) << 16) | keys))), new IntPtr(unchecked((int)(((uint)(y & 0xffff) << 16) | (uint)(x & 0xffff)))));
    IntPtr res;
    for (int i = 0; i < 3; i++) { SendMessageTimeout(h, 0, IntPtr.Zero, IntPtr.Zero, 0x0002, 3000, out res); System.Threading.Thread.Sleep(15); }
    SetKeyboardState(saved);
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
function Fail($m) {
  Write-Host "FAIL $m" -ForegroundColor Red; $script:failed++
  if ($StopOn -and $m -match $StopOn) { Write-Host "STOPPED at the failure wanted ($StopOn)"; throw "stopped at the failure wanted" }
}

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
function Use-Chk70 {
  if (-not ('Chk70' -as [type])) {
    Add-Type -ReferencedAssemblies System.Drawing, System.Drawing.Common, System.Drawing.Primitives, System.Private.Windows.GdiPlus, System.Private.Windows.Core -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class Chk70 {
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out R r);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref P p);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  public struct R { public int L, T, Rr, B; } public struct P { public int X, Y; }
  // The window's client area, as drawn.
  public static System.Drawing.Bitmap Client(IntPtr h) {
    R w; GetWindowRect(h, out w); R c; GetClientRect(h, out c); P o = new P(); ClientToScreen(h, ref o);
    using (var all = new System.Drawing.Bitmap(w.Rr - w.L, w.B - w.T)) {
      using (var g = System.Drawing.Graphics.FromImage(all)) { var dc = g.GetHdc(); PrintWindow(h, dc, 2); g.ReleaseHdc(dc); }
      return all.Clone(new System.Drawing.Rectangle(o.X - w.L, o.Y - w.T, c.Rr, c.B), all.PixelFormat);
    }
  }
}
'@
  }
}
function Press([uint32] $vk, [uint32[]] $mods = @()) { [Chk.W]::Chord($script:hwnd, $vk, $mods) }
# The config, written while the window may be writing it too: a sharing
# violation is a moment's wait, not a failed check.
function Set-Config([string] $json) {
  $path = Join-Path $state "config.json"
  foreach ($i in 1..30) {
    try { Set-Content -LiteralPath $path -Value $json -ErrorAction Stop; return } catch { Start-Sleep -Milliseconds 100 }
  }
  Set-Content -LiteralPath $path -Value $json
}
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
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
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

  Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
  $UiaEl = [System.Windows.Automation.AutomationElement]
  function Tab-Names {
    $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
    # No window is no tabs: closing the last tab closes it, which is a failure
    # here to report, not a crash of the check.
    try { @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond) | ForEach-Object { $_.Current.Name }) } catch { @() }
  }
  function Wait-Tabs([scriptblock] $ok, [int] $ms = 3000) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    do { $names = Tab-Names; if (& $ok $names) { return ,$names }; Start-Sleep -Milliseconds 100 } while ($t.ElapsedMilliseconds -lt $ms)
    return ,$names
  }
  $tabCond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
  # The helpers every check shares, here so that -From can start at any
  # check: each binds what it reads (the trace, the window) when called.
  $client = { param($r, [double] $fx) @([int]($r.X + $r.Width * $fx - $o.X), [int]($r.Y + $r.Height / 2 - $o.Y)) }
  $lastTrace = { param($pat) [string](Get-Content $trace | Where-Object { $_ -match $pat } | Select-Object -Last 1) }
  $waitTrace = { param($pat, $ms = 5000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 100; $l = & $lastTrace $pat } until ($l -or (Get-Date) -gt $deadline); $l }
  $leafIds = { param($n) if ($n.kind -eq 'leaf') { @([int]$n.id) } else { @(& $leafIds $n.a) + @(& $leafIds $n.b) } }
  $since = { param($pat) [string](Get-Content $trace | Select-Object -Skip $mark | Where-Object { $_ -match $pat } | Select-Object -Last 1) }
  $waitSince = { param($pat, $ms = 3000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 100; $l = & $since $pat } until ($l -or (Get-Date) -gt $deadline); $l }
  $sessionOf = { param($id) @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.id -eq $id }) | Select-Object -First 1 }
  $pills = { @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -like 'Parked: *' }) }
  $namesAndBars = { @(Tab-Names) + @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -match '^Pane \d: ' } | ForEach-Object { $_.Current.Name -replace '^Pane \d: ', '' }) }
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
    # Rows only: the arrows skip the separators ("" in the trace).
    $items = if ($menu -match 'menu: \[(.*)\]') { @([regex]::Matches($Matches[1], '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value } | Where-Object { $_ }) } else { @() }
    $at = -1; for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i] -match $pat) { $at = $i; break } }
    if ($at -lt 0) { Press 0x1B; return @{ menu = $menu; clip = $null } }
    Set-Clipboard -Value 'gt26-before'
    for ($i = 0; $i -lt $at; $i++) { Press 0x28; Start-Sleep -Milliseconds 40 }
    Press 0x0D
    $null = & $waitSince 'menu: chose'
    Start-Sleep -Milliseconds 300
    @{ menu = $menu; clip = ([string](Get-Clipboard -Raw)).TrimEnd() }
  }
  $tabRect = {
    param($h, $i)
    # A window that has closed has no tabs (and UI Automation throws on it).
    if (-not [Chk.W]::Alive($h)) { return $null }
    $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
    $all = @($UiaEl::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond))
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
    # Rows only: the arrows skip the separators ("" in the trace).
    # A row's own quotes come escaped (\"), as Rust's {:?} writes them.
    $items = if ($menu -match 'tabmenu: \[(.*)\]$') { @([regex]::Matches($Matches[1], '"((?:[^"\\]|\\.)*)"') | ForEach-Object { $_.Groups[1].Value -replace '\\"', '"' } | Where-Object { $_ }) } else { @() }
    $at = -1; for ($k = 0; $k -lt $items.Count; $k++) { if ($items[$k] -match $pat) { $at = $k; break } }
    if ($at -lt 0) { [Chk.W]::Chord($h, 0x1B, @()); return $menu }
    for ($k = 0; $k -lt $at; $k++) { [Chk.W]::Chord($h, 0x28, @()); Start-Sleep -Milliseconds 40 }
    [Chk.W]::Chord($h, 0x0D, @())
    $menu
  }
  $restart = {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
    $script:mark = (Get-Content $trace).Count
    $env:GTPROTO_TRACE = $trace
    $script:p = Start-Process -FilePath $Proto -PassThru; $script:started += $script:p.Id
    $env:GTPROTO_TRACE = $null
    $script:hwnd = [IntPtr]::Zero
    foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($script:p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  }
  $themeRun = {
    param($json)
    Set-Config $json
    & $restart
    & $waitSince 'theme \S+ \(' 10000
  }
  $items = { param($h) @($UiaEl::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::ListItem))) | Where-Object { $_.Current.Name -match ' — ' }) }
  $sideList = { param($h) $UiaEl::FromHandle($h).FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($UiaEl::NameProperty, 'Sessions'))) }
  $byName = { param($h, $re) if (-not [Chk.W]::Alive($h)) { return , @() }; @($UiaEl::FromHandle($h).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -match $re }) }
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
    while ($scroll -and -not (& $clear) -and $scrolled -lt 40) {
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
  $fresh = {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
    foreach ($s in @((Send-Daemon '{"cmd":"list"}').sessions)) { $null = Send-Daemon ('{"cmd":"kill","id":' + $s.id + '}') }
    # With its last session gone the daemon ends itself; a new one, as
    # after a fresh install.
    $deadline = (Get-Date).AddSeconds(5)
    while ((Test-Path (Join-Path $state "daemon.port")) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
    Set-Config '{}'
    $d2 = Start-Process -FilePath $App -ArgumentList "--daemon" -WindowStyle Hidden -PassThru; $script:started += $d2.Id
    foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; if (Test-Path (Join-Path $state "daemon.port")) { break } }
    Start-Sleep -Milliseconds 300
  }
  $firstRun = { param($cfg) if ($null -eq $cfg) { & $fresh } else { Set-Config $cfg }; $env:GTPROTO_NO_FIRSTRUN = $null; & $restart; $env:GTPROTO_NO_FIRSTRUN = "1"; [string](& $waitSince 'firstrun: ' 10000) }
  $waitEl = { param($re, $ms = 4000) $deadline = (Get-Date).AddMilliseconds($ms); do { Start-Sleep -Milliseconds 200; $e = @(& $byName $script:hwnd $re) } until ($e.Count -or (Get-Date) -gt $deadline); $e }
  $drag = {
    $s = Screen; $a = CellXY $s 2 3; $b = CellXY $s 24 5
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $a[0] $a[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $b[0] $b[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $b[0] $b[1]))
  }
  $ownDaemon = {
    if (Test-Path (Join-Path $state "daemon.port")) {
      $dp = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
      foreach ($q in @(Get-NetTCPConnection -LocalPort $dp -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.OwningProcess })) { if ($script:started -notcontains $q) { $script:started += $q } }
    }
  }
  $cfgNow = { Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json }
  $rows49 = { @(& $byName $script:hwnd ' — (Open in a tab|Detached and still running)') }
  $mid = { param($el, $fy = 0.5) $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o); $r = $el.Current.BoundingRectangle; @([int]($r.X + $r.Width / 2 - $o.X), [int]($r.Y + $r.Height * $fy - $o.Y)) }
  $at50 = { param($el, $fx = 0.5, $fy = 0.5) $r = $el.Current.BoundingRectangle; @([int]($r.X + $r.Width * $fx - $o.X), [int]($r.Y + $r.Height * $fy - $o.Y)) }
  $drag50 = { param($from, $to)
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $from[0] $from[1])); Start-Sleep -Milliseconds 60
    foreach ($k in 1..12) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam ([int]($from[0] + ($to[0] - $from[0]) * $k / 12)) ([int]($from[1] + ($to[1] - $from[1]) * $k / 12)))); Start-Sleep -Milliseconds 30 }
    Start-Sleep -Milliseconds 200
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $to[0] $to[1])); Start-Sleep -Milliseconds 300
  }
  $tabs50 = { @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $tabCond) | Sort-Object { $_.Current.BoundingRectangle.X }) }
  $waitVisible = { param($want) $deadline = (Get-Date).AddSeconds(3); do { Start-Sleep -Milliseconds 100 } until ([Chk.M]::IsWindowVisible($script:hwnd) -eq $want -or (Get-Date) -gt $deadline); [Chk.M]::IsWindowVisible($script:hwnd) -eq $want }
  $startWith = { param([string[]] $argv)
    Stop-Process -Id $script:p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
    $script:mark = (Get-Content $trace).Count
    $env:GTPROTO_TRACE = $trace
    $script:p = if ($argv.Count) { Start-Process -FilePath $Proto -ArgumentList $argv -PassThru } else { Start-Process -FilePath $Proto -PassThru }
    $script:started += $script:p.Id
    $env:GTPROTO_TRACE = $null
    $script:hwnd = [IntPtr]::Zero
    foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($script:p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  }
  $onlyNewest = {
    Stop-Process -Id $script:p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
    $left = @((Send-Daemon '{"cmd":"list"}').sessions | Sort-Object created_ms)
    foreach ($x in ($left | Select-Object -SkipLast 1)) { foreach ($twice in 1, 2) { try { $null = Send-Daemon ('{"cmd":"kill","id":' + $x.id + '}') } catch {} } }
    Start-Sleep -Milliseconds 800
    $ui = Join-Path $state "gpui-ui.json"
    if (Test-Path $ui) { $j = Get-Content $ui -Raw | ConvertFrom-Json; $j | Add-Member -NotePropertyName parked -NotePropertyValue @() -Force; Set-Content $ui ($j | ConvertTo-Json -Depth 20) }
  }
  $tabW = { @(& $byName $script:hwnd '.' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'TabItem' } | Sort-Object { $_.Current.BoundingRectangle.X } | ForEach-Object { [int]$_.Current.BoundingRectangle.Width }) }
  $elMenu = {
    param($el, $tracePat, $pat)
    $o57 = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o57)
    $r = $el.Current.BoundingRectangle
    $x = [int]($r.X + $r.Width / 2 - $o57.X); $y = [int]($r.Y + $r.Height / 2 - $o57.Y)
    $script:mark = (Get-Content $trace).Count
    [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $x $y)); Start-Sleep -Milliseconds 40
    [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $x $y))
    $menu = [string](& $waitSince $tracePat 2000)
    $items = @([regex]::Matches($menu, '"((?:[^"\\]|\\.)*)"') | ForEach-Object { $_.Groups[1].Value -replace '\\"', '"' } | Where-Object { $_ })
    $at = -1; for ($k = 0; $k -lt $items.Count; $k++) { if ($items[$k] -match $pat) { $at = $k; break } }
    if ($at -lt 0) { [Chk.W]::Chord($script:hwnd, 0x1B, @()); return $menu }
    for ($k = 0; $k -lt $at; $k++) { [Chk.W]::Chord($script:hwnd, 0x28, @()); Start-Sleep -Milliseconds 40 }
    [Chk.W]::Chord($script:hwnd, 0x0D, @())
    $menu
  }
  $chipOf = { param($re) @(& $waitEl $re 2000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button }) }
  $cfg58 = { param($dir) Set-Config ('{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"copy_on_select":true,"default_cwd":' + (ConvertTo-Json $dir) + '}') }
  # -From N starts at check N, with a window of its own; -To N stops after
  # it. A mutant is run through its own check only, not all before it.
  $script:skipTo = $StartAt; $script:done = $false
  $boot = {
    $script:trace = Join-Path $Scratch "trace-restore.log"
    if (-not (Test-Path $script:trace)) { Set-Content $script:trace '' }
    $script:proj = Join-Path $Scratch "proj"; New-Item -ItemType Directory -Force (Join-Path $script:proj "src") | Out-Null
    if (-not (Test-Path (Join-Path $script:proj "src\demo.ts"))) { Set-Content (Join-Path $script:proj "src\demo.ts") "// a file for check 20" }
    Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
    & $startWith @()
    $null = & $waitSince 'window open, tabs' 10000
    Start-Sleep -Milliseconds 800
  }
  $runs = {
    param($n)
    if ($script:done) { return $false }
    if ($script:skipTo) { if ($n -ne $script:skipTo) { return $false }; $script:skipTo = 0; & $boot }
    if ($StopAt -and $n -eq $StopAt) { $script:done = $true }
    $true
  }
  if (& $runs 1) {
  # 1. The shell's startup question answered by the terminal itself.
  $s = Wait-Screen { param($s) (Text $s) -match '[A-Z]:\\[^>]*>' }
  if ((Text $s) -match '[A-Z]:\\[^>]*>') { Pass "cmd drew its prompt: the cursor-position query was answered" }
  else { Fail "no prompt drawn - the shell is still waiting on its query`n$(Text $s)" }

  }
  if (& $runs 2) {
  # 2. Typing reaches the shell and its output comes back.
  Type-Line "echo hello-gpui"
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'hello-gpui' }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq 'hello-gpui' }).Count -ge 1) { Pass "typed command ran and its output was drawn" }
  else { Fail "no 'hello-gpui' output line`n$(Text $s)" }

  }
  if (& $runs 3) {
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

  }
  if (& $runs 4) {
  # 4. Scrollback: 300 lines, wheel up, see older ones; typing returns.
  Type-Line "cls & for /L %i in (1,1,300) do @echo row-%i"
  $s = Wait-Screen { param($s) (Text $s) -match '(?m)^row-300$' }
  Wheel 10
  $s = Wait-Screen { param($s) $s.display_offset -gt 0 }
  $off = $s.display_offset
  if ($off -gt 0 -and -not ((Text $s) -match '(?m)^row-300$') -and (Text $s) -match '(?m)^row-2\d\d$') {
    Pass "wheel scrolled back $off lines, older rows on screen"
  } else { Fail "scrollback: offset $off`n$(Text $s)" }

  }
  if (& $runs 5) {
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
  # And the highlight stays, as xterm's does after a copy.
  $kept = (Screen).selection
  if ($clip -eq $want -and $kept -eq $want) { Pass "Ctrl+Shift+C copied it and the selection stays lit" } else { Fail "clipboard has '$clip', wanted '$want'; the selection after is '$kept'" }

  }
  if (& $runs 6) {
  # 6. Typing scrolls back to the bottom.
  Type-Line "cls"
  $s = Wait-Screen { param($s) $s.display_offset -eq 0 }
  if ($s.display_offset -eq 0) { Pass "typing returned to the bottom" } else { Fail "still scrolled back $($s.display_offset)" }

  }
  if (& $runs 7) {
  # 7. Paste: Ctrl+V types the clipboard.
  Set-Clipboard -Value "echo pasted-ok"
  Press 0x56 @(0x11)         # Ctrl+V
  Press 0x0D
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1 }
  if (@($s.lines | Where-Object { $_ -eq 'pasted-ok' }).Count -ge 1) { Pass "Ctrl+V pasted and ran" } else { Fail "no 'pasted-ok'`n$(Text $s)" }

  }
  if (& $runs 8) {
  # 8. Ctrl+C is ^C, not copy, even with something selected: the app's
  # (xterm's), where only Ctrl+Shift+C copies.
  Type-Line "ping -n 30 127.0.0.1"
  Start-Sleep -Seconds 2
  $s = Screen; $row8 = [array]::IndexOf(@($s.lines), (@($s.lines | Where-Object { $_ -match 'ping -n 30' }) | Select-Object -First 1))
  $c1 = CellXY $s 0 $row8 0.2; $c2 = CellXY $s 4 $row8 0.8
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $c1[0] $c1[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $c2[0] $c2[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $c2[0] $c2[1])); Start-Sleep -Milliseconds 300
  $sel8 = [string](Screen).selection
  Press 0x43 @(0x11)         # Ctrl+C
  $s = Wait-Screen { param($s) (Text $s) -match '\^C|Control-C' } 5000
  if (-not $sel8) { Fail "Ctrl+C: the drag to select before it selected nothing" }
  elseif ((Text $s) -match '\^C|Control-C') { Pass "Ctrl+C with a selection still interrupted the program" } else { Fail "ping not interrupted`n$(Text $s)" }

  }
  if (& $runs 9) {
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

  }
  if (& $runs 10) {
  # 10. A screen reader can find the terminal and read what it shows, and
  # sees the tabs as a tab list. Read through UI Automation, as Narrator and
  # NVDA do: nothing is typed or clicked, and connecting is what switches the
  # app's accessibility tree on.
  $root = $UiaEl::FromHandle($script:hwnd)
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
  }
  if (& $runs 11) {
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

  }
  if (& $runs 12) {
  # 12. Closing from the keyboard takes Ctrl+Shift+W twice within 2s; the
  # first press only marks the tab, and the mark wears off.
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
  }
  if (& $runs 13) {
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

  }
  if (& $runs 14) {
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
    foreach ($i in 1..30) { try { $secondTabs = @($UiaEl::FromHandle($second).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)).Count } catch {}; if ($secondTabs -ge 1) { break }; Start-Sleep -Milliseconds 200 }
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

  }
  if (& $runs 15) {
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
    # Three lines carry the needle, the first 400 lines above the others
    # (three, so going on and going back cannot pass for each other); the
    # commands that print
    # them build it from pieces so their echo is not a match. As the app's
    # xterm search (findNext from the top, incremental while typing):
    # typing finds the oldest, scrolled into view; Enter goes on to the
    # next and wraps back to it, Shift+Enter goes back; case is ignored until
    # Alt+C; Esc closes and leaves the view where it was, and nothing typed
    # into the bar reached the shell.
    Press 0x4C @(0x11)          # Ctrl+L: a clean screen to read
    Type-Line '"nee" + "dle-7 first"'
    Type-Line '1..400 | % { "pad $_" }'
    Type-Line '"nee" + "dle-7 second"'
    Type-Line '"nee" + "dle-7 third"'
    Type-Line '1..5 | % { "after $_" }'
    $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'after 5' }).Count -ge 1 } 20000
    $rowText = { param($s) if ($s.find -and @($s.find.current).Count -gt 0) { "$($s.lines[$s.find.current[0][0]])" } else { "" } }
    Press 0x46 @(0x11, 0x10)    # Ctrl+Shift+F
    $s = Wait-Screen { param($s) $null -ne $s.find } 3000
    $opened = $null -ne $s.find
    [Chk.W]::Text($script:hwnd, "needle-7")
    $s = Wait-Screen { param($s) $s.find.status -eq '1/3' -and $s.display_offset -gt 0 } 3000
    $typed = $s.find.status; $typedRow = & $rowText $s; $typedOffset = $s.display_offset
    Press 0x0D                  # Enter: on to the next one
    $s = Wait-Screen { param($s) $s.find.status -eq '2/3' } 3000
    $newerStatus = $s.find.status; $newerRow = & $rowText $s
    Press 0x0D                  # twice more: the newest, then round to the oldest
    $null = Wait-Screen { param($s) $s.find.status -eq '3/3' } 3000
    Press 0x0D
    $s = Wait-Screen { param($s) $s.find.status -eq '1/3' } 3000
    $wrapStatus = $s.find.status
    Press 0x0D @(0x10)          # Shift+Enter: back, past the oldest, to the newest
    $s = Wait-Screen { param($s) $s.find.status -eq '3/3' } 3000
    $backStatus = $s.find.status
    foreach ($i in 1..8) { Press 0x08 }   # Backspace it all
    [Chk.W]::Text($script:hwnd, "NEEDLE-7")
    $s = Wait-Screen { param($s) $s.find.query -eq 'NEEDLE-7' -and $s.find.status -eq '1/3' } 3000
    $upperStatus = $s.find.status
    Press 0x43 @(0x12)          # Alt+C: match case
    $s = Wait-Screen { param($s) $s.find.case -eq $true } 3000
    $caseStatus = $s.find.status
    # Case off again: the search settles on the older match, scrolled back.
    # Esc from there must leave the view on it.
    Press 0x43 @(0x12)
    $s = Wait-Screen { param($s) $s.find.case -eq $false -and $s.find.status -eq '1/3' -and $s.display_offset -gt 0 } 3000
    $preEsc = (Screen).display_offset
    Press 0x1B                  # Esc: the bar goes and the view stays, as the app's
    $s = Wait-Screen { param($s) $null -eq $s.find } 3000
    $closed = $null -eq $s.find -and $preEsc -gt 0 -and $s.display_offset -eq $preEsc
    $prompt = "$(@($s.lines | Where-Object { $_ -match '^PS [A-Z]:\\' })[-1])"
    if (-not $opened) { Fail "Ctrl+Shift+F did not open the find bar" }
    elseif ($typed -ne '1/3' -or $typedRow -notmatch 'needle-7 first' -or $typedOffset -le 0) { Fail "typing found '$typed' on '$typedRow' at offset $typedOffset, wanted 1/3 on 'needle-7 first', scrolled back" }
    elseif ($newerStatus -ne '2/3' -or $newerRow -notmatch 'needle-7 second') { Fail "Enter found '$newerStatus' on '$newerRow', wanted 2/3 on 'needle-7 second'" }
    elseif ($wrapStatus -ne '1/3') { Fail "Enter past the newest gave '$wrapStatus', wanted it to wrap to 1/3" }
    elseif ($backStatus -ne '3/3') { Fail "Shift+Enter past the oldest gave '$backStatus', wanted it to wrap back to 3/3" }
    elseif ($upperStatus -ne '1/3') { Fail "NEEDLE-7 with match case off found '$upperStatus', wanted 1/3" }
    elseif ($caseStatus -ne 'no results') { Fail "with Alt+C on, NEEDLE-7 found '$caseStatus', wanted no results" }
    elseif (-not $closed) { Fail "Esc left the bar open or moved the view (offset $preEsc before, $($s.display_offset) after)" }
    elseif ($prompt -match 'needle|NEEDLE') { Fail "the shell got what was typed into the bar: '$prompt'" }
    else { Pass "find: typing from the top, Enter on and around, Shift+Enter back, case, and Esc, over a full history" }
  }

  }
  if (& $runs 17) {
  # 17. Restore on start. Every window closed - which detaches, so the
  # shells live on - and a start with no --id brings back what the app
  # would: not a tab that was closed (it is in its grace window, so this
  # turns the grace on and closes one), and in the saved tab order, written
  # here backwards so age order cannot pass for it. Then the order file
  # has the window's tabs in it.
  foreach ($id in $started | Where-Object { $_ -ne $d.Id }) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }   # the windows, not the daemon
  Start-Sleep -Milliseconds 800
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  $closedId = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  $null = Send-Daemon ('{"cmd":"kill","id":' + $closedId + '}')
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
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

  }
  if (& $runs 18) {
  # 18. Dragging a tab, in the window #17 opened: the first tab, dropped
  # over the right half of the last, goes after it, and the order is saved.
  # Tab bounds come from UI Automation (screen pixels); the posted mouse
  # messages take client pixels.
  $script:hwnd = [IntPtr]::Zero
  foreach ($i in 1..50) { $script:hwnd = [Chk.W]::Find($p.Id); if ($script:hwnd -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  $null = Wait-Tabs { param($n) $n.Count -eq $want.Count } 5000
  $cond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::TabItem)
  $rects = @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond) | ForEach-Object { $_.Current.BoundingRectangle })
  $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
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

  }
  if (& $runs 19) {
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

  }
  if (& $runs 20) {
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

  }
  if (& $runs 21) {
  # 21. Notifications and the bell, in a new tab - PowerShell, the daemon's default (a tab reads the settings
  # when it starts). notify_when_focused is on, so whether this window
  # happens to be in front does not decide it; the wait is the 5 s floor.
  # A 6 s command is said, a quick one is not; a BEL flashes, then stops.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"notify_done":true,"notify_after_seconds":5,"notify_when_focused":true,"bell":"visual"}'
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
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($sent -notmatch [regex]::Escape('notify: sent Command finished / ping -n 7 127.0.0.1 — 6s')) { Fail "notify: a 6 s command gave '$sent'" }
  elseif (-not $skip -or $skip -notmatch 'ran \d{1,4}ms') { Fail "notify: a quick command was not skipped: '$skip'" }
  elseif (-not $flashed) { Fail "bell: a BEL did not flash the terminal. $(Get-Content $trace | Where-Object { $_ -match 'bell' } | Select-Object -Last 1)" }
  elseif (-not $stopped) { Fail "bell: the flash did not stop" }
  else { Pass "notify and bell: a long command is said with its time, a quick one is not, a BEL flashes and stops" }

  }
  if (& $runs 22) {
  # 22. Split panes, in #21's tab - PowerShell: a tab made without naming a shell gets the daemon's default, not the harness's cmd. Ctrl+Shift+D splits it side by side
  # and the new pane starts in the folder the first one is in; Alt+Left goes
  # back to the first; Alt+Shift+- splits that one below; Ctrl+Shift+M zooms
  # and unzooms. A new window brings the tab back as the same three panes,
  # and a pane whose shell exits collapses its split.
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
  $mark = (Get-Content $trace).Count
  Press 0xBD @(0x12, 0x10)    # Alt+Shift+-
  $split2 = & $waitTrace "panes: split $first Col"
  # Once the new pane has drawn, as someone pressing it would have seen:
  # a chord posted while its shell is still starting can go unread.
  $null = & $waitSince 'session \d+: first output' 3000; Start-Sleep -Milliseconds 400
  Press 0x4D @(0x11, 0x10)    # Ctrl+Shift+M
  $zoomIn = & $waitTrace 'panes: zoomed true' 3000
  Press 0x4D @(0x11, 0x10)
  $zoomOut = & $waitTrace 'panes: zoomed false' 3000
  $tree = if ($split2 -match 'now (\{.*\})$') { $Matches[1] | ConvertFrom-Json } else { $null }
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
  elseif (-not $zoomIn -or -not $zoomOut) { Fail "panes: Ctrl+Shift+M zoom in '$zoomIn', out '$zoomOut'. last keys: $((@(Get-Content $trace | Where-Object { $_ -match 'keystroke|probe|key \"|zoom|focus|split' }) | Select-Object -Last 14) -join ' / '). chords: $(([Chk.W]::ChordLog | Select-Object -Last 6) -join ' / ')" }
  elseif ($panes.Count -ne 3) { Fail "panes: wanted three panes after two splits, the layout was: $split2" }
  elseif (($restoredIds -join ',') -ne ($panes -join ',')) { Fail "panes: the new window restored [$($restoredIds -join ',')], wanted [$($panes -join ',')]: $restored" }
  elseif ($gone -notmatch 'now \[\d+, \d+\]') { Fail "panes: exit in a pane gave '$gone', wanted the tab down to two panes. $atExit" }
  else { Pass "panes: split right in the same folder, Alt+arrows, split below, zoom, back as three panes in a new window, and a pane that exits collapses" }
  # An intermittent failure here once had Ctrl+Shift+M log nothing. If it
  # comes back, the keys gpui saw say whether the chord lost its modifiers.
  if (-not $zoomIn) { Write-Host "  zoom keys: $(@(Get-Content $trace | Where-Object { $_ -match 'key "m"' } | Select-Object -Last 2) -join ' / '); chords: $(@([Chk.W]::ChordLog | Select-Object -Last 6) -join ' / ')" }

  }
  if (& $runs 23) {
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
  $win = $UiaEl::FromHandle($script:hwnd)
  $deadline = (Get-Date).AddSeconds(3)
  do { Start-Sleep -Milliseconds 150; $dialog = $win.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($UiaEl::NameProperty, 'Keyboard shortcuts'))) } until ($dialog -or (Get-Date) -gt $deadline)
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

  }
  if (& $runs 24) {
  # 24. Parking and the restore menu. Ctrl+Shift+H parks the first tab: its
  # session is detached, not ended, and shows as a pill. A new window does
  # not reopen it as a tab but shows the pill again, and a click on the pill
  # brings it back. Parking another and ending it from Ctrl+Shift+Z with
  # Delete twice ends it in the daemon, and its pill goes.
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
  # The list is on ↺ (Ctrl+Shift+Z reopens the last at once, as the app's).
  $rb = @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -match '^Restore a detached session \(Ctrl\+Shift\+Z\)$' })
  if ($rb.Count) {
    $r = $rb[0].Current.BoundingRectangle; $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $bx = [int]($r.X + $r.Width / 2 - $o.X); $by = [int]($r.Y + $r.Height / 2 - $o.Y)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $bx $by)); [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $bx $by)); Start-Sleep -Milliseconds 50; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $bx $by))
  }
  $menu = & $waitSince 'restore menu: '
  $rows = if ($menu -match 'restore menu: \[(.*)\]$') { @([regex]::Matches($Matches[1], '"(\d+):') | ForEach-Object { [int]$_.Groups[1].Value }) } else { @() }
  $at = if ($rows.Count) { [array]::IndexOf([int[]]$rows, $victim) } else { -1 }
  # The menu opens on its last row; Down wraps to the first.
  if ($at -ge 0) { foreach ($i in 0..$at) { Press 0x28; Start-Sleep -Milliseconds 60 } }
  # With a grace window, so one kill (a close, still restorable) and the
  # menu's two (ended now) differ, as they do for the user.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  Press 0x2E; Start-Sleep -Milliseconds 150; Press 0x2E   # Delete, Delete
  $killed = & $waitSince "restore: killed $victim"
  Start-Sleep -Milliseconds 300
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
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

  }
  if (& $runs 25) {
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
  # A tab alone says it; a split says it in the pane's name bar, the tab
  # being "Split N", as the app's tabTitleOf.
  $t25 = [Diagnostics.Stopwatch]::StartNew()
  do { $named = & $namesAndBars; if (@($named | Where-Object { $_ -match '^ping[^·]* · proj$' }).Count) { break }; Start-Sleep -Milliseconds 100 } while ($t25.ElapsedMilliseconds -lt 3000)
  $back = ''
  if ($byProgram) { $mark = (Get-Content $trace).Count; $back = & $waitSince "title: $tabId `"proj`"" 12000 }
  if (-not $byFolder) { Fail "titles: cd did not name the tab after the folder: $(& $lastTrace 'title:')" }
  elseif (-not $byProgram) { Fail "titles: a running ping did not show on tab $tabId : $(& $lastTrace 'title:')" }
  elseif (@($named | Where-Object { $_ -match '^ping' }).Count -lt 1) { Fail "titles: the strip did not say it: $($named -join ', ')" }
  elseif (-not $back) { Fail "titles: the tab did not go back to the folder when ping ended: $(& $lastTrace 'title:')" }
  else { Pass "titles: the folder names a tab, a running program comes first, and the name goes back when it ends" }

  }
  if (& $runs 26) {
  # 26. The right button's menu, the app's default. A line long enough to
  # wrap, right-clicked on its second row: "Copy this line" copies all of
  # it, joined, and "Copy output" copies what the command printed.
  # In PowerShell: cmd's long input comes back from ConPTY as rows ended
  # by CRLFs, not wrapped, so no terminal can tell where its command ends
  # (the app's blockText does not try: its output starts on the row after
  # the prompt's).
  Set-Config '{"default_shell":"powershell","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $long = 'gt26-' + ('0123456789' * 40)
  Type-Line ('echo ' + $long)
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -like 'gt26-*' }).Count -ge 1 } 5000
  $row = -1; for ($i = 0; $i -lt $s.lines.Count; $i++) { if ($s.lines[$i] -like 'gt26-*') { $row = $i } }
  $line = if ($row -ge 0) { & $choose '^Copy this line$' } else { @{} }
  $out = if ($row -ge 0) { & $choose '^Copy output' } else { @{} }
  if ($row -lt 0) { Fail "menu: the long line never showed. screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | '). keys: $(& $lastTrace 'key "e"|text "e"')" }
  elseif ($line.menu -notmatch 'Copy this line') { Fail "menu: no 'Copy this line' in $($line.menu)" }
  elseif ($line.clip -ne $long) { Fail "menu: Copy this line gave '$($line.clip)', wanted the whole $($long.Length)-char line" }
  elseif ($out.menu -notmatch 'Copy output') { Fail "menu: no 'Copy output' in $($out.menu)" }
  elseif ($out.clip -ne $long) { Fail "menu: Copy output gave '$($out.clip)'" }
  else { Pass "menu: the right button's menu copies a wrapped line whole, and a command's output" }

  }
  if (& $runs 28) {
  # 28. Windows by name, and the tab's own menu. Ctrl+Shift+N opens
  # Window 2; right-clicking a tab in Window 1 offers "Move to Window 2",
  # which hands the tab over, sessions and all; "Rename tab" edits the
  # name in place, and the name is kept.
  $w1 = $script:hwnd
  $mark = (Get-Content $trace).Count
  Press 0x4E @(0x11, 0x10)    # Ctrl+Shift+N
  $second = & $waitSince 'window number 2' 8000
  Start-Sleep -Milliseconds 800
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

  }
  if (& $runs 29) {
  # 29. The start-up prompt. Past restore_prompt_at sessions it asks first:
  # one unticked and Enter brings the rest back and ends that one (its
  # box, on by default); next start, "Don't ask again" and Esc brings back
  # none, ends none, opens a fresh tab, and turns the prompt off.
  Set-Config '{"default_shell":"cmd","restore_prompt":true,"restore_prompt_at":1,"grace_minutes":0}'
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
  $freshTabs = @($list2 | Where-Object { $offered2 -notcontains $_.id -and $_.attached }).Count
  $off = (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).restore_prompt
  if ($offered.Count -lt 2) { Fail "prompt: start-up did not ask about two or more sessions: '$asked'" }
  elseif ($answer -notmatch "closed \[$unticked\]") { Fail "prompt: Enter with $unticked unticked gave '$answer'" }
  elseif ($back -ne $offered.Count - 1) { Fail "prompt: $back of the $($offered.Count - 1) ticked sessions came back" }
  elseif (-not $ended) { Fail "prompt: the unticked $unticked is still running" }
  elseif ($answer2 -notmatch 'picked \[\], closed \[\], never true') { Fail "prompt: Esc with Don't ask again gave '$answer2'" }
  elseif ($kept2 -ne $offered2.Count) { Fail "prompt: after Esc $kept2 of $($offered2.Count) should still run, detached" }
  elseif ($freshTabs -lt 1) { Fail "prompt: Esc left the window without a tab" }
  elseif ($off -ne $false) { Fail "prompt: Don't ask again did not turn restore_prompt off ($off)" }
  else { Pass "prompt: start-up asks past the threshold; Enter restores the ticked and ends the rest, Esc restores none and ends none, and Don't ask again sticks" }

  }
  if (& $runs 30) {
  # 30. Themes, read from the app's own definitions. Each start reads
  # config.json's theme: Matrix comes with its art and its own 80%
  # see-through (a 0.20 veil); bg_transparency overrides that; a custom
  # theme on Nord takes its name and keeps Nord's art; an unknown name is
  # One Dark, as in the app.
  $matrix = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"matrix"}'
  $override = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"matrix","bg_transparency":30}'
  $customT = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"custom-0","custom_themes":[{"name":"GT30 mine","base":"nord","fg":"#ffeedd"}]}'
  $unknown = & $themeRun '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"no-such-theme"}'
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($matrix -notmatch 'theme matrix \(Matrix\).*art yes, veil 0\.20, chrome 0\.84') { Fail "themes: Matrix came up as '$matrix'" }
  elseif ($override -notmatch 'art yes, veil 0\.70, chrome 0\.94') { Fail "themes: bg_transparency 30 gave '$override'" }
  elseif ($customT -notmatch 'theme custom-0 \(GT30 mine\).*art yes') { Fail "themes: the custom theme came up as '$customT'" }
  elseif ($unknown -notmatch 'theme one-dark \(One Dark\)') { Fail "themes: an unknown theme came up as '$unknown'" }
  else { Pass "themes: the app's definitions, its see-through defaults and the user's override, custom themes on a base, and One Dark for a name it does not have" }

  }
  if (& $runs 31) {
  # 31. The session sidebar. With a detached session and one closed (in its
  # grace window) in the daemon, Ctrl+Shift+B lists each in its section; a
  # click on the detached one opens it; the sidebar is still there after a
  # restart; Ctrl+Shift+B puts it away.
  $loose = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5}'
  $doomed = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  $null = Send-Daemon ('{"cmd":"kill","id":' + $doomed + '}')
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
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

  }
  if (& $runs 32) {
  # 32. The status bar. With status_items cpu, sessions and shellpid it
  # shows those three with live values (the shell's PID the daemon's); a
  # click on CPU opens its detail; Task Manager there fires (only logged:
  # GTPROTO_NO_OPEN); Ctrl+Shift+S hides the bar and saves that to
  # config.json, as the app's toggle does.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_items":["cpu","sessions","shellpid"]}'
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
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $sampled) { Fail "status bar: it never sampled" }
  elseif ($names.Count -lt 3) { Fail "status bar: wanted CPU, Sessions and Shell PID, saw: $($names -join ' | '); the bar holds: $allBar" }
  elseif (-not ($names -contains "Shell PID: PID $shellPid")) { Fail "status bar: the shell PID is not the daemon's ($shellPid): $($names -join ' | ')" }
  elseif ($detail.Count -lt 2) { Fail "status bar: clicking CPU did not open its detail" }
  elseif (-not $fired) { Fail "status bar: Task Manager in the detail did nothing" }
  elseif (-not $off -or -not $barGone -or $saved -ne 'False') { Fail "status bar: Ctrl+Shift+S did not hide it and save that ('$off', gone $barGone, saved '$saved')" }
  else { Pass "status bar: the chosen items with live values, the shell's PID, a detail panel and its button, and Ctrl+Shift+S hides it and saves that" }

  }
  if (& $runs 47) {
  # 47. The rest of the app's status items, and its panel's manners. Weather
  # with no postcode says so, Claude Code reads today's usage, the frame
  # rate is measured off the render loop, a performance counter and a
  # command item draw from config; the panel opens centred on its item and
  # goes on Esc or a click outside.
  $cfg47 = @{ default_shell = "cmd"; restore_prompt = $false; grace_minutes = 0; status_items = @("clock", "weather", "claude", "fps", "p47", "c47"); status_perf = @(@{ id = "p47"; label = "PT"; path = '\Processor(_Total)\% Processor Time'; format = "pct" }); status_custom = @(@{ id = "c47"; label = "cmd"; command = "Write-Output hello-47"; interval_s = 2 }) }
  Set-Config ($cfg47 | ConvertTo-Json -Depth 5)
  & $restart
  $null = & $waitSince 'status: sampled' 10000
  $want47 = '^(Weather: wx: set a postcode|Claude Code: Claude Code (—|[\d.]+[KMB]? tok)|Frame rate: [1-9]\d* fps|PT: PT \d+%|cmd: cmd hello-47)$'
  $deadline = (Get-Date).AddSeconds(10)
  do { Start-Sleep -Milliseconds 400; $items47 = @(& $byName $script:hwnd $want47) } until ($items47.Count -ge 5 -or (Get-Date) -gt $deadline)
  $names47 = @($items47 | ForEach-Object { $_.Current.Name })
  $bar47 = @(& $byName $script:hwnd '^(Weather|Claude Code|Frame rate|PT|cmd|Clock):' | ForEach-Object { "[$($_.Current.Name)]" }) -join ' '
  $wx = @($items47 | Where-Object { $_.Current.Name -like 'Weather:*' })
  $mark = (Get-Content $trace).Count
  $wxRow = @(); $centred = $false; $off47 = ''
  if ($wx.Count) {
    & $clickEl $wx[0]
    $null = & $waitSince 'status: detail Some\("weather"\)'
    $deadline = (Get-Date).AddSeconds(3)
    do { Start-Sleep -Milliseconds 200; $wxRow = @(& $byName $script:hwnd '^Status: Set one in Settings → Weather$') } until ($wxRow.Count -or (Get-Date) -gt $deadline)
    # Where the panel was drawn, as the window measured it (UI Automation's
    # box for it is the union of its children's, wider than the panel).
    $null = & $waitSince 'status: panel -?\d+\.\.\d+ over \d+' 2000
    Start-Sleep -Milliseconds 500
    $placed = [string](& $since 'status: panel -?\d+\.\.\d+ over \d+')
    if ($placed -match 'panel (-?\d+)\.\.(\d+) over (\d+)') {
      # Centred on the item, or held inside the window where centring
      # would cross its edge, as the app's placeStatusDetail.
      $l47 = [int]$Matches[1]; $r47 = [int]$Matches[2]; $c47 = [int]$Matches[3]; $cw47 = [Chk.W]::ClientW($script:hwnd)
      $centred = $l47 -ge 0 -and $r47 -le $cw47 -and ([math]::Abs(($l47 + $r47) / 2 - $c47) -le 2 -or ($c47 - ($r47 - $l47) / 2 -lt 4 -and $l47 -le 6) -or ($c47 + ($r47 - $l47) / 2 -gt $cw47 - 4 -and $r47 -ge $cw47 - 6))
    }
    if (-not $centred) { Write-Host "  status: '$placed'" }
    Press 0x1B
    $esc47 = [string](& $waitSince 'status: detail None \(Esc\)' 2000)
    & $clickEl $wx[0]
    $null = & $waitSince 'status: detail Some\("weather"\)'
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $at = LParam ([int]([Chk.W]::ClientW($script:hwnd) / 2)) ([int]([Chk.W]::ClientH($script:hwnd) / 2))
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
    $off47 = [string](& $waitSince 'status: detail None \(outside\)' 2000)
  }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($names47.Count -lt 5) { Fail "status items: wanted weather, Claude Code, frame rate, a counter and a command, saw: $($names47 -join ' | '); the bar holds: $bar47" }
  elseif (-not $wxRow.Count) { Fail "status items: the weather panel should say where to set a postcode" }
  elseif (-not $centred) { Fail "status items: the panel should sit centred above its item" }
  elseif (-not $esc47 -or -not $off47) { Fail "status items: the panel should go on Esc ('$esc47') and on a click outside ('$off47')" }
  else { Pass "status items: $($names47 -join ', '); the panel centred on its item, gone on Esc and on a click outside" }

  }
  if (& $runs 33) {
  # 33. Now Playing. The live theme comes up with its 0.6 dim floor and its
  # own 62% see-through for when a cover arrives, asks Windows' media
  # controls what is playing, and the status item shows the answer rather
  # than "not asked yet". What plays here is not the check's to choose, so
  # either answer passes; a cover's look is unit-tested.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"theme":"now-playing","status_items":["nowplaying"]}'
  & $restart
  $liveLine = [string](& $waitSince 'theme now-playing \(' 10000)
  $asked = [string](& $waitSince 'now playing: (♪|⏸) ' 10000)
  $deadline = (Get-Date).AddSeconds(4)
  do { Start-Sleep -Milliseconds 300; $npItem = @(& $byName $script:hwnd '^Now playing: ') } until (($npItem.Count -and $npItem[0].Current.Name -notmatch '♪ …$') -or (Get-Date) -gt $deadline)
  $npName = if ($npItem.Count) { $npItem[0].Current.Name } else { '' }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($liveLine -notmatch 'art no, veil 1\.00, chrome 1\.00, live: dim 0\.60, veil 0\.38 under a cover') { Fail "now playing: the theme came up as '$liveLine'" }
  elseif (-not $asked) { Fail "now playing: it never asked what is playing" }
  elseif (-not $npName -or $npName -match '♪ …$') { Fail "now playing: the status item says '$npName'" }
  else { Pass "now playing: the live theme, solid until a cover comes, asks the media controls, and the status item shows the answer" }

  }
  if (& $runs 34) {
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
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $opened) { Fail "settings: the gear did not open the page (found $($gear.Count)); buttons: $(@(& $byName $script:hwnd '.' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'Button|Tab' } | ForEach-Object { '[' + $_.Current.Name + ' @' + [int]$_.Current.BoundingRectangle.X + ']' }) -join ' ')" }
  elseif (-not $found) { Fail "settings: searching 'font size' did not leave just its row: $(& $lastTrace 'settings: search')" }
  elseif (-not $restyled -or $size -ne '15') { Fail "settings: + on Font size gave '$size' and restyled '$restyled'" }
  elseif (-not $themed -or $saved.theme -ne 'dracula') { Fail "settings: the theme list did not switch to Dracula ('$themed', saved '$($saved.theme)', list $($dracula.Count))" }
  elseif (-not $jumped -or -not $inView) { Fail "settings: the Terminal tab did not bring its group to the top ('$jumped', in view $inView; $where)" }
  elseif (-not $closed) { Fail "settings: Esc did not close it" }
  else { Pass "settings: the gear, search, a number applied to open panes at once, the theme list, a group jump, and Esc" }

  }
  if (& $runs 35) {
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
  # The word marked in each hit, as the app's <mark>.
  $marked = @(& $byName $script:hwnd '^GT35$')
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
  $savedGone = [string](& $waitSince 'history: Saved to gone' 4500)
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
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $oldLog.Count) { Fail "history: the exited tab left no transcript with GT35-OLD in $histDir" }
  elseif (-not $hOpen) { Fail "history: the History button did not open the page (found $($histBtn.Count): $(@(& $byName $script:hwnd '^(History|Settings)$' | ForEach-Object { $_.Current.ControlType.ProgrammaticName + '@' + [int]$_.Current.BoundingRectangle.X }) -join ' '))" }
  elseif (-not $searched) { Fail "history: the search did not find GT35 open and ended: $(& $lastTrace 'history: search')" }
  elseif (-not $oldHit.Count -or -not $reading -or -not $foundIn) { Fail "history: a hit did not open the transcript on the word (hits $($oldHit.Count), '$reading', '$foundIn')" }
  elseif (-not $savedTxt -or $txt -notmatch 'GT35-OLD' -or $txt -match "\x1b") { Fail "history: the text export ('$savedTxt') is wrong: $($txt.Length) chars, escapes $($txt -match "\x1b")" }
  elseif (-not $savedHtml -or $html -notmatch '<pre>' -or $html -notmatch 'GT35-OLD') { Fail "history: the HTML export ('$savedHtml') is wrong" }
  elseif ($marked.Count -lt 2) { Fail "history: each hit should mark the word; $($marked.Count) marks" }
  elseif (-not $savedGone) { Fail "history: 'Saved to' should give the bar back after a moment" }
  elseif (-not $back) { Fail "history: Esc did not go back from the transcript" }
  elseif (-not $newHit.Count -or -not $went -or -not $closedH) { Fail "history: the open tab's hit did not take me there (hits $($newHit.Count), '$went')" }
  else { Pass "history: an ended and an open session found, a transcript opened on the word, saved as text and HTML, and an open tab's hit followed to its line" }

  }
  if (& $runs 36) {
  # 36. Hints. A brand new install (an empty config, nothing running) is
  # offered the themes once, and has the bubble under the shortcuts button,
  # which opens the list; Esc is "Not now". An existing install gets the
  # bubble but not the offer, and neither comes back. "Show me the themes"
  # opens settings. Then, with a program reading the mouse, a drag that
  # selects nothing says to try Shift - twice, ever - and the menu says why
  # it has no Copy; and Ctrl+Shift+E with no failures says so.
  $std = '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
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
  Set-Config $std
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
  Set-Config $std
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

  }
  if (& $runs 37) {
  # 37. The update reminder. A release list with a newer version: the gear
  # gets its dot (and says so to a screen reader), and a click on it opens
  # settings at Updates, which names the version and links its release
  # page. "Clear the reminder" takes the dot away, and it stays away for
  # that version after a restart, when the gear opens at the top again.
  $releases = Join-Path $Scratch "releases-newer.json"
  Set-Content $releases '[{"tag_name":"v999.0.0","prerelease":false,"published_at":"2026-12-01T00:00:00Z","assets":[{"name":"GTerminal_999.0.0_x64.msi","browser_download_url":"https://github.com/guscatalano/GTerminal/releases/download/v999.0.0/GTerminal_999.0.0_x64.msi"}]}]'
  $env:GTPROTO_RELEASES = $releases
  $env:GTPROTO_UPDATE_DELAY_MS = "300"
  Set-Config $std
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
  Set-Config $std
  if (-not $found) { Fail "update: the newer release was not found: $(& $lastTrace 'update: ')" }
  elseif (-not $gearDot.Count) { Fail "update: the gear does not say a version is out: $(@(& $byName $script:hwnd '^Settings') | ForEach-Object { '[' + $_.Current.Name + ']' })" }
  elseif (-not $atUpdates -or -not $clear.Count -or -not $inView) { Fail "update: the gear did not open at Updates ('$atUpdates', clear $($clear.Count), in view $inView)" }
  elseif (-not $opened) { Fail "update: the release page was not offered: $(& $lastTrace 'update: ')" }
  elseif (-not $cleared -or $dismissed -ne '999.0.0' -or -not $plainGear.Count) { Fail "update: clearing the reminder ('$cleared', saved '$dismissed', plain gear $($plainGear.Count))" }
  elseif (-not $quiet -or -not $gearAfter.Count) { Fail "update: a cleared version came back after a restart ('$quiet', plain gear $($gearAfter.Count)); config $cfg" }
  elseif (-not $openedTop -or $jumpedAgain) { Fail "update: without the dot the gear should open at the top ('$openedTop', '$jumpedAgain')" }
  else { Pass "update: a newer release puts a dot on the gear, which opens at Updates with its release page; clearing it keeps it cleared for that version" }

  }
  if (& $runs 38) {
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
  Set-Config $aiCfg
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
  Set-Config ($aiCfg.TrimEnd('}') + ',"ai_auto_titles":true}')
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
  Set-Config $std
  if ($askAt -lt 0) { Fail "titles: Suggest title… had no Ask AI with an endpoint set: '$sugg'; tab menu '$menuSeen', tab $($tabRect0.name) of $($tabRect0.count); $(@(Get-Content $trace | Select-Object -Last 6) -join ' / ')" }
  elseif (-not $gave) { Fail "titles: asking the model gave nothing: $(& $lastTrace 'titles: ')" }
  elseif ($req -notmatch 'POST /v1/messages' -or $req -notmatch 'x-api-key: none' -or $req -notmatch 'anthropic-version: 2023-06-01' -or $req -notmatch 'You name terminal tabs' -or $req -notmatch 'Working directory: ') { Fail "titles: the request is not the app's: $($req.Substring(0, [math]::Min(600, $req.Length)))" }
  elseif (-not $named -or $onTab -ne 'Build server') { Fail "titles: picking 'Build server' did not name the tab ('$named', tab says '$onTab')" }
  elseif ($autoId -lt 0 -or $autoId -eq $namedId -or -not $autoNamed) { Fail "titles: auto-titles should name the unnamed tab only ('$auto', named before $namedId, '$autoNamed')" }
  elseif (@($autoIds | Select-Object -Unique).Count -ne $autoIds.Count -or $autoIds -contains $namedId) { Fail "titles: auto-titles came back to a named tab: passes on [$($autoIds -join ', ')], named by hand $namedId" }
  else { Pass "titles: Suggest title… with its guesses and Ask AI, the app's request, a pick names the tab, and auto-titles names only an unnamed tab" }

  }
  if (& $runs 39) {
  # 39. Remote control and pairing, against the app's own server. Settings'
  # On starts it (a token made on the way in), on this machine only; the
  # strip's badge says it is on. A device asking to pair is listed with its
  # code; Allow hands it the token, and not before. Off closes the port.
  $rport = Get-Random -Minimum 41000 -Maximum 50000
  Set-Config ('{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"remote_pairing":true,"remote_tls":false,"remote_port":' + $rport + '}')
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
  Set-Config $std
  if (-not $onBtn.Count -or -not $listening) { Fail "remote: On did not start the server on 127.0.0.1:$rport ('$listening'): $(& $lastTrace 'remote: ')" }
  elseif ($tok.Length -lt 20) { Fail "remote: turning it on made no token ('$tok')" }
  elseif (-not $badge.Count) { Fail "remote: the strip has no badge while it is on" }
  elseif (-not $start -or -not $start.code) { Fail "remote: the device could not ask to pair: $startErr" }
  elseif (-not $waiting.Count) { Fail "remote: the waiting device is not listed with its code $($start.code): $($timeline -join ' | '); $($treeAt.Count) elements, $((@($treeAt | Where-Object { $_.Current.Name } | Select-Object -Last 25 | ForEach-Object { '[' + $_.Current.Name + ']' })) -join ' '); trace $(& $lastTrace 'remote: ')" }
  elseif ($before.state -ne 'waiting' -or $before.token) { Fail "remote: before Allow the device got '$($before.state)' $(if ($before.token) { 'and a token' })" }
  elseif (-not $allowed -or $after.state -ne 'approved' -or $after.token -ne $tok) { Fail "remote: Allow did not hand over the token ('$allowed', state '$($after.state)'). Allow at $(if ($allow.Count) { $allow[0].Current.BoundingRectangle }), last: $(@(Get-Content $trace | Where-Object { $_ -match 'mouse: down|remote|settings: (open|closed)' } | Select-Object -Last 8) -join ' | ')" }
  elseif (-not $off -or $stillUp -or -not $badgeGone) { Fail "remote: Off did not close the port and drop the badge ('$off', still up $stillUp ($offSaid), badge gone $badgeGone)" }
  else { Pass "remote: On starts the app's server with a new token on this machine only, the badge says so, a pairing device is listed with its code and gets the token only on Allow, and Off closes the port" }

  }
  if (& $runs 40) {
  # 40. The predictor's setting. "Smart dropdown" in settings is written as
  # the app writes it, and the daemon's predictor takes it up in the next
  # PowerShell it starts: a new tab's PSReadLine shows its list view.
  Set-Config '{"default_shell":"powershell","restore_prompt":false,"grace_minutes":0}'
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
  Set-Config $std
  if (-not $listPill.Count -or -not $setTo -or $saved -ne 'list') { Fail "predictor: the setting did not take 'Smart dropdown' (pill $($listPill.Count), '$setTo', saved '$saved')" }
  elseif ($view -ne 'ListView') { Fail "predictor: a new PowerShell has view '$view', wanted ListView. Screen: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 3) -join ' | ')" }
  else { Pass "predictor: Smart dropdown is saved as the app saves it, and the next PowerShell the daemon starts shows its suggestions as a list" }

  }
  if (& $runs 41) {
  # 41. The title bar, as the app's. The tab strip is the window's title bar,
  # with no Windows caption above it, and carries the app's buttons and
  # window controls. "+" offers each shell, and a Command Prompt tab wears
  # the >_ badge. A tab's × closes it on a second click; the last tab closed
  # by hand leaves a new one. A tab click leaves Settings. A held
  # Ctrl+Shift+T opens one tab, not one per repeat. A double-click renames
  # in place, the typing replacing the name. Esc leaves full screen. A light
  # theme gets light chrome.
  & $fresh
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0,"theme":"solarized-light"}'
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
  $rb = @(& $byName $script:hwnd '^Restore a detached session \(Ctrl\+Shift\+Z\)$'); if ($rb.Count) { & $clickEl $rb[0] }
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
  Set-Config $std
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

  }
  if (& $runs 42) {
  # 42. Text fields, as the app's inputs, and the cursor's blink. The
  # terminal cursor blinks (the app's default). A rename has a caret:
  # Home, End and Ctrl+Backspace edit at it and a click places it. The
  # settings search's Esc clears it before it closes the page, and a row's
  # field saves when it loses the keyboard. The find bar's buttons work by
  # mouse: match case, next, close.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  # From here on every tab is a single pane: the splits the checks above
  # made are let go of (their sessions open as tabs of their own).
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
  $ui = Join-Path $state "gpui-ui.json"
  if (Test-Path $ui) { $j = Get-Content $ui -Raw | ConvertFrom-Json; $j | Add-Member -NotePropertyName layouts -NotePropertyValue @() -Force; Set-Content $ui ($j | ConvertTo-Json -Depth 20) }
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $seen = @{}
  foreach ($i in 1..26) { $s = Screen; if ($s -and $null -ne $s.cursor) { $seen[[string]$s.cursor] = 1 }; Start-Sleep -Milliseconds 110 }
  $blinks = $seen.ContainsKey('True') -and $seen.ContainsKey('False')
  # Rename: "PowerShell" -> Home, A -> End, " x", Ctrl+Backspace -> a
  # click at the field's left edge -> Z: "ZAPowerShell".
  $t0 = & $tabRect $script:hwnd 0
  $mark = (Get-Content $trace).Count
  if ($t0) {
    foreach ($k in 1..2) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $t0.x $t0.y)); Start-Sleep -Milliseconds 30; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $t0.x $t0.y)); Start-Sleep -Milliseconds 60 }
  }
  $rStart = [string](& $waitSince 'rename: start' 3000)
  $old = if ($rStart -match 'rename: start \d+ "(.*)"') { $Matches[1] } else { '' }
  Press 0x24; [Chk.W]::Text($script:hwnd, 'A')
  Press 0x23; [Chk.W]::Text($script:hwnd, ' x')
  Press 0x08 @(0x11)
  Start-Sleep -Milliseconds 300
  $box = @(& $waitEl '^Rename tab: ')
  if ($box.Count) {
    $r = $box[0].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $at = LParam ([int]($r.X + 4 - $o.X)) ([int]($r.Y + $r.Height / 2 - $o.Y))
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 40; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
    Start-Sleep -Milliseconds 250
  }
  [Chk.W]::Text($script:hwnd, 'Z')
  Press 0x0D
  $rDone = [string](& $waitSince 'rename: tab \d+ ' 3000)
  $rWant = "ZA$old"
  # Settings: Esc clears the search and keeps the page; a row's field
  # saves when the search is clicked.
  $gear = & $waitEl '^Settings$'
  if ($gear.Count) { & $clickEl $gear[0] }
  $null = & $waitSince 'settings: open'
  $mark = (Get-Content $trace).Count
  [Chk.W]::Text($script:hwnd, 'cursor')
  $null = & $waitSince 'settings: search "cursor"'
  Press 0x1B
  $cleared = [string](& $waitSince 'settings: search "" \(Esc\)' 2000)
  $closedEarly = [string](& $since 'settings: closed')
  $blinkRow = @(& $waitEl '^Cursor blink: On \(chosen\)$')
  [Chk.W]::Text($script:hwnd, 'opened with')
  Start-Sleep -Milliseconds 500
  $ed = @(& $waitEl '^…opened with: ')
  if ($ed.Count) { & $clickEl $ed[0] }
  $editing = [string](& $waitSince 'settings: editing editor_command')
  [Chk.W]::Text($script:hwnd, 'code -g')
  Press 0x41 @(0x11)
  [Chk.W]::Text($script:hwnd, 'notepad')
  Start-Sleep -Milliseconds 200
  $sb = @(& $byName $script:hwnd '^Search settings: ')
  if ($sb.Count) { & $clickEl $sb[0] }
  $edSaved = [string](& $waitSince 'settings: editor_command = "notepad"' 3000)
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B
  $null = & $waitSince 'settings: closed'
  Start-Sleep -Milliseconds 400
  # Find by mouse.
  Type-Line 'echo fld-42-needle'
  Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  Press 0x46 @(0x11, 0x10)
  $null = & $waitSince 'find: open'
  [Chk.W]::Text($script:hwnd, 'FLD-42')
  Start-Sleep -Milliseconds 400
  $findBtns = @(& $byName $script:hwnd '^(Match case|Regular expression|Whole word|Previous match \(Shift\+Enter\)|Next match \(Enter\)|Close \(Esc\))$' | ForEach-Object { $_.Current.Name } | Sort-Object -Unique)
  $before = (Screen).find
  $mc = @(& $byName $script:hwnd '^Match case$')
  if ($mc.Count) { & $clickEl $mc[0] }
  $caseOn = Wait-Screen { param($s) $s.find -and $s.find.case -eq $true } 3000
  $caseStatus = if ($caseOn -and $caseOn.find.case -eq $true) { $caseOn.find.status } else { '' }
  if ($mc.Count) { & $clickEl $mc[0] }
  $null = Wait-Screen { param($s) $s.find -and $s.find.case -eq $false } 3000
  $mark = (Get-Content $trace).Count
  $nx = @(& $byName $script:hwnd '^Next match \(Enter\)$')
  if ($nx.Count) { & $clickEl $nx[0] }
  $stepped = [string](& $waitSince 'find: Prev "FLD-42"' 2000)
  $cl = @(& $byName $script:hwnd '^Close \(Esc\)$')
  if ($cl.Count) { & $clickEl $cl[0] }
  $findClosed = [string](& $waitSince 'find: closed' 2000)
  if (-not $blinks) { Fail "cursor: the focused cursor should blink; frames showed it $(($seen.Keys | Sort-Object) -join ' and ')" }
  elseif ($rDone -notmatch [regex]::Escape('"' + $rWant + '"')) { Fail "fields: the rename should read '$rWant' after Home, End, Ctrl+Backspace and a click at its start ('$rStart', '$rDone', $($box.Count) field)" }
  elseif (-not $cleared -or $closedEarly) { Fail "settings: Esc in the search should clear it and keep the page ('$cleared', closed '$closedEarly')" }
  elseif (-not $blinkRow.Count) { Fail "settings: no 'Cursor blink: On' row" }
  elseif (-not $editing -or -not $edSaved) { Fail "settings: a row's field should save when the search is clicked ('$editing', '$edSaved', $($ed.Count) row)" }
  elseif ($findBtns.Count -ne 6) { Fail "find: the bar should have the app's six buttons, has: $($findBtns -join ', ')" }
  elseif (-not $before -or $before.status -notmatch '^\d+/\d+$' -or $caseStatus -ne 'no results') { Fail "find: Match case by mouse should turn the count from '$($before.status)' to 'no results', got '$caseStatus'" }
  elseif (-not $stepped -or -not $findClosed) { Fail "find: Next and Close by mouse ('$stepped', '$findClosed')" }
  else { Pass "fields: the cursor blinks; a rename has a caret that keys and a click move; Esc clears the settings search first; a row saves on leaving it; the find bar's buttons work by mouse" }

  }
  if (& $runs 43) {
  # 43. Pasting, as the app's. A paste of three lines is shown first:
  # Esc leaves it out, the dialog's Paste puts it in. The terminal menu
  # offers what is on the clipboard by name, the older texts below it, and
  # the clipboard history, whose Paste puts one in.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 2500
  $mark = (Get-Content $trace).Count
  Set-Clipboard -Value "echo pa-43`r`necho pb-43`r`necho pc-43"
  Press 0x56 @(0x11)
  $asked = [string](& $waitSince 'paste: dialog, Paste 3 lines\?' 3000)
  $dlg = @(& $waitEl '^Paste 3 lines\? \(')
  Press 0x1B
  $cancelled = [string](& $waitSince 'paste: cancelled' 2000)
  Start-Sleep -Milliseconds 600
  $leaked = @((Screen).lines | Where-Object { $_ -match '^p[abc]-43$' }).Count
  Press 0x56 @(0x11)
  $null = & $waitSince 'paste: dialog' 3000
  $go = @(& $waitEl '^Paste$')
  if ($go.Count) { & $clickEl $go[$go.Count - 1] }
  $confirmed = [string](& $waitSince 'paste: confirmed' 2000)
  # The last line has no line end: it waits at the prompt for Enter, as it
  # does in the app.
  Start-Sleep -Milliseconds 500
  Press 0x0D
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^p[abc]-43$' }).Count -ge 3 } 6000
  $ran = @($s.lines | Where-Object { $_ -match '^p[abc]-43$' }).Count
  # The menu: the clipboard by name, the older paste below it.
  Set-Clipboard -Value 'echo pm-43'
  Start-Sleep -Milliseconds 300
  $mark = (Get-Content $trace).Count
  $xy = CellXY (Screen) 3 1
  [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $xy[0] $xy[1])); Start-Sleep -Milliseconds 40
  [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $xy[0] $xy[1]))
  $menu = [string](& $waitSince 'menu: \[' 3000)
  $hist = @(& $waitEl '^Clipboard history…$')
  if ($hist.Count) { & $clickEl $hist[0] }
  $opened = [string](& $waitSince 'clip: history, \d+ entries' 2000)
  $rows = @(& $waitEl '^Clipboard 1: ')
  $rowNames = @(& $byName $script:hwnd '^Clipboard \d: ' | ForEach-Object { $_.Current.Name })
  Set-Clipboard -Value 'something-else'
  $mark = (Get-Content $trace).Count
  $pb = @(& $byName $script:hwnd '^Paste$')
  if ($pb.Count) { & $clickEl $pb[0] }
  $fromHist = [string](& $waitSince 'clip: paste from the history' 2000)
  Press 0x0D
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'pm-43' }).Count -ge 1 } 5000
  $histRan = @($s.lines | Where-Object { $_ -eq 'pm-43' }).Count
  if (-not $asked -or -not $dlg.Count) { Fail "paste: three lines should be shown first ('$asked', $($dlg.Count) dialog)" }
  elseif (-not $cancelled -or $leaked) { Fail "paste: Esc should leave the paste out ('$cancelled', $leaked lines ran)" }
  elseif (-not $confirmed -or $ran -lt 3) { Fail "paste: the dialog's Paste should put it in ('$confirmed', $ran of 3 lines ran)" }
  elseif ($menu -notmatch [regex]::Escape('"Paste: echo pm-43"') -or $menu -notmatch [regex]::Escape('"Paste: echo pa-43 ⏎ echo pb-43 ⏎ echo pc-43"') -or $menu -notmatch 'Clipboard history…') { Fail "paste: the menu should offer the clipboard by name, the older paste and the history: $menu" }
  elseif (-not $opened -or -not $rows.Count -or $rowNames[0] -notmatch 'pm-43') { Fail "paste: the clipboard history should list the newest first ('$opened', $($rowNames -join ' | '))" }
  elseif (-not $fromHist -or -not $histRan) { Fail "paste: the history's Paste should put its text in ('$fromHist', ran $histRan)" }
  else { Pass "paste: a big paste is shown first, Esc leaves it out and Paste puts it in; the menu names the clipboard and the older texts; the clipboard history pastes" }

  }
  if (& $runs 44) {
  # 44. The tab's own menu, as the app's, and a daemon of its own. The
  # menu leads with the shell's PID and ends with Duplicate, Reopen
  # elevated, Hide, Close and Kill; Duplicate opens a tab like it, Reopen
  # elevated leaves the folder and output for the administrator's window
  # (the prompt itself is not raised here), and Kill asks "— sure?" before
  # it ends the session. With no daemon running, the window starts one.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  $env:GTPROTO_NO_ELEVATE = "1"
  & $restart
  $env:GTPROTO_NO_ELEVATE = $null
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 2500
  $tabsBefore = (& $tabRect $script:hwnd 0).count
  $menuRows = & $tabMenu $script:hwnd 0 '^\bnothing\b$'
  $dupRows = & $tabMenu $script:hwnd 0 '^Duplicate tab$'
  $dup = [string](& $waitSince 'tabs: duplicate \d+' 3000)
  Start-Sleep -Milliseconds 1500
  $tabsAfter = (& $tabRect $script:hwnd 0).count
  # Two tabs of one name in one folder: the second is numbered.
  $n0 = (& $tabRect $script:hwnd 0).name; $n1 = (& $tabRect $script:hwnd ($tabsAfter - 1)).name
  Remove-Item (Join-Path $Scratch "GTerminal-elevated\handoff.json") -ErrorAction SilentlyContinue
  $null = & $tabMenu $script:hwnd 0 '^Reopen elevated…$'
  $elev = [string](& $waitSince 'elevate: would run .* --channel elevated' 3000)
  $handoff = try { Get-Content (Join-Path $Scratch "GTerminal-elevated\handoff.json") -Raw | ConvertFrom-Json } catch { $null }
  # Kill: the first Enter arms it, the second ends the session.
  $last = (& $tabRect $script:hwnd 0).count - 1
  $null = & $tabMenu $script:hwnd $last '^Kill session$'
  $armedKill = [string](& $waitSince 'menu: armed Kill session' 2000)
  $sure = @(& $waitEl '^Kill session — sure\?$' 2000)
  [Chk.W]::Chord($script:hwnd, 0x0D, @())
  $killed = [string](& $waitSince 'tabs: killed \d+' 3000)
  $killedId = if ($killed -match 'killed (\d+)') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 800
  $gone = -not (& $sessionOf $killedId)
  # No daemon: every session ended, it ends itself; the window starts one.
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
  # The daemon goes with its last session, so a later kill finds no daemon.
  foreach ($x in @((Send-Daemon '{"cmd":"list"}').sessions)) { foreach ($twice in 1, 2) { try { $null = Send-Daemon ('{"cmd":"kill","id":' + $x.id + '}') } catch {} } }
  $deadline = (Get-Date).AddSeconds(6)
  while ((Test-Path (Join-Path $state "daemon.port")) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
  $daemonGone = -not (Test-Path (Join-Path $state "daemon.port"))
  & $restart
  $ownOpen = [string](& $waitSince 'window open, tabs \[\d' 15000)
  $ownPid = 0
  if (Test-Path (Join-Path $state "daemon.port")) {
    $dp = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
    $ownPid = @(Get-NetTCPConnection -LocalPort $dp -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.OwningProcess })[0]
    if ($ownPid) { $started += $ownPid }
  }
  $ownExe = if ($ownPid) { (Get-Process -Id $ownPid -ErrorAction SilentlyContinue).Path } else { '' }
  if ($menuRows -notmatch 'tabmenu: \["Shell PID \d+[^"]* — copy", "", "Rename tab"' -or $menuRows -notmatch '"Duplicate tab", "Reopen elevated…", "Hide tab", "Close tab", "Kill session"\]$') { Fail "tab menu: not the app's rows in its order: $menuRows" }
  elseif (-not $dup -or $tabsAfter -ne $tabsBefore + 1) { Fail "tab menu: Duplicate should open one more tab ('$dup', $tabsBefore -> $tabsAfter)" }
  elseif ($n1 -ne "$n0 (2)") { Fail "tabs: a duplicate of '$n0' should read '$n0 (2)', reads '$n1'" }
  elseif (-not $elev -or -not $handoff -or -not $handoff.replay) { Fail "tab menu: Reopen elevated should leave the folder and output for the elevated channel ('$elev', handoff $([bool]$handoff))" }
  elseif (-not $armedKill -or -not $sure.Count -or -not $killed -or -not $gone) { Fail "tab menu: Kill session should ask '— sure?' and then end it ('$armedKill', $($sure.Count) sure, '$killed', gone $gone)" }
  elseif (-not $daemonGone -or -not $ownOpen -or $ownExe -notmatch 'gterminal-daemon') { Fail "daemon: with none running the window should start one (gone $daemonGone, '$ownOpen', daemon '$ownExe')" }
  else { Pass "tab menu: the shell's PID first, the app's rows in its order; Duplicate, Reopen elevated and a two-click Kill work; identical names are numbered; with no daemon the window starts its own" }

  }
  if (& $runs 45) {
  # 45. Closing, as the app's. With terminals running the last window
  # asks what becomes of them, "Close but remember" (the default when
  # nothing is set) highlighted; Esc keeps the window. "Close but
  # remember" ends the shells and the next start reopens their folders.
  # "Do this from now on" keeps the choice; with confirming off, the
  # stored choice just happens.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  & $ownDaemon
  Start-Sleep -Milliseconds 2500
  Type-Line 'cd C:\Windows'
  $null = & $waitSince 'cwd: C:\\Windows' 5000
  Press 0x54 @(0x11, 0x10)
  Start-Sleep -Milliseconds 2500
  $mark = (Get-Content $trace).Count
  [void][Chk.W]::PostMessage($script:hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
  $asked = [string](& $waitSince 'close: asked, 2 running, default remember' 3000)
  $defEl = @(& $waitEl '^Close but remember \(default\)$')
  Press 0x1B
  $kept = [string](& $waitSince 'close: cancelled' 2000)
  Start-Sleep -Milliseconds 300
  $stillUp = [Chk.W]::Alive($script:hwnd) -and -not $p.HasExited
  # A window that closed without asking may have taken the daemon with it.
  $ids = try { @((Send-Daemon '{"cmd":"list"}').sessions | ForEach-Object { $_.id }) } catch { @() }
  [void][Chk.W]::PostMessage($script:hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
  $rem = @(& $waitEl '^Close but remember \(default\)$')
  if ($rem.Count) { & $clickEl $rem[0] }
  $remembered = [string](& $waitSince 'close: remember, 2 terminals' 3000)
  $exited = $p.WaitForExit(5000)
  $ws = (& $cfgNow).workspace_restore
  $wsCwds = @($ws | ForEach-Object { $_.cwd })
  Start-Sleep -Milliseconds 800
  & $restart
  $reopened = [string](& $waitSince 'workspace: reopened 2 folders' 10000)
  & $ownDaemon
  $winCwd = [string](& $waitSince 'cwd: C:\\Windows' 8000)
  $wsCleared = $null -eq (& $cfgNow).workspace_restore
  Start-Sleep -Milliseconds 1500
  # "Do this from now on", Keep them running: kept, and the shells live on.
  $live = try { @((Send-Daemon '{"cmd":"list"}').sessions | ForEach-Object { $_.id }) } catch { @() }
  [void][Chk.W]::PostMessage($script:hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
  # The box itself comes from UI Automation with no bounds (its name
  # matches, its rectangle is empty), so it is clicked where it is drawn:
  # on Cancel's row, at the options' left edge. The trace says it ticked.
  $ticked = ''
  $opt = @(& $waitEl '^Keep them running$' 3000)
  $cancel = @(& $byName $script:hwnd '^Cancel$')
  if ($opt.Count -and $cancel.Count) {
    $or = $opt[0].Current.BoundingRectangle; $cr = $cancel[0].Current.BoundingRectangle
    $o45 = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o45)
    $bx = [int]($or.X + 14 - $o45.X); $by = [int]($cr.Y + $cr.Height / 2 - $o45.Y)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $bx $by)); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $bx $by)); Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $bx $by))
    $ticked = [string](& $waitSince 'close: from now on true' 1500)
    if (-not $ticked) { Write-Host "  close: the box at $bx,$by did not tick (option $or, cancel $cr)" }
  }
  $keepEl = @(& $waitEl '^Keep them running$')
  if ($keepEl.Count) { & $clickEl $keepEl[0] }
  $keptMode = [string](& $waitSince 'close: keep from now on' 3000)
  $exited2 = $p.WaitForExit(5000)
  $stored = (& $cfgNow).close_action
  $liveAfter = try { @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $live -contains $_.id -and $_.alive }).Count } catch { 0 }
  # Confirming off: the stored choice, no dialog.
  $c = & $cfgNow; $c | Add-Member -NotePropertyName close_confirm -NotePropertyValue $false -Force; $c | Add-Member -NotePropertyName close_action -NotePropertyValue 'close' -Force
  Set-Config ($c | ConvertTo-Json -Depth 5)
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $mark = (Get-Content $trace).Count
  [void][Chk.W]::PostMessage($script:hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
  $silent = [string](& $waitSince 'close: close, \d+ terminals' 3000)
  $noAsk = -not (& $since 'close: asked')
  $exited3 = $p.WaitForExit(5000)
  # Closing ends its tabs without opening another to replace them.
  $reopenedTab = [string](& $since 'tabs: none left after a close|new tab: ')
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  & $ownDaemon
  if (-not $asked -or -not $defEl.Count) { Fail "close: the last window should ask, Close but remember highlighted ('$asked', $($defEl.Count))" }
  elseif (-not $kept -or -not $stillUp) { Fail "close: Esc should keep the window ('$kept', up $stillUp)" }
  elseif (-not $remembered -or -not $exited -or $wsCwds -notcontains 'C:\Windows') { Fail "close: Close but remember should end and leave the folders ('$remembered', exited $exited, folders $($wsCwds -join ', '))" }
  elseif (-not $reopened -or -not $winCwd -or -not $wsCleared) { Fail "close: the next start should reopen those folders once ('$reopened', '$winCwd', cleared $wsCleared)" }
  elseif (-not $keptMode -or -not $exited2 -or $stored -ne 'keep' -or $liveAfter -lt 1) { Fail "close: Do this from now on with Keep should store keep and leave the shells ('$keptMode', exited $exited2, stored '$stored', $liveAfter alive)" }
  elseif (-not $silent -or -not $noAsk -or -not $exited3) { Fail "close: with confirming off the stored choice should just happen ('$silent', asked $(-not $noAsk), exited $exited3)" }
  elseif ($reopenedTab) { Fail "close: a closing window should not open a tab to replace the ones it ends: '$reopenedTab'" }
  else { Pass "close: the last window asks, Close but remember by default; Esc keeps it; remember reopens the folders once; Do this from now on keeps the choice; confirming off just does it" }

  }
  if (& $runs 46) {
  # 46. A slow restore shows its progress, as the app's: "Restoring 2 of
  # 3 — name" and a bar, gone when every pane has its history; a quick one
  # shows nothing.
  $null = Send-Daemon '{"cmd":"create","cols":80,"rows":24}'; $null = Send-Daemon '{"cmd":"create","cols":80,"rows":24}'
  Start-Sleep -Milliseconds 800
  $env:GTPROTO_SLOW_ATTACH_MS = "1500"
  & $restart
  $env:GTPROTO_SLOW_ATTACH_MS = $null
  $prog = @(& $waitEl '^Restoring \d+ of \d+ — ' 4000)
  $progName = if ($prog.Count) { $prog[0].Current.Name } else { '' }
  $slowDone = [string](& $waitSince 'boot: \d+ restored in \d+ ms, the progress shown' 8000)
  $progGone = -not @(& $byName $script:hwnd '^Restoring ').Count
  & $restart
  $fastDone = [string](& $waitSince 'boot: \d+ restored in \d+ ms' 8000)
  if (-not $progName -or -not $slowDone -or -not $progGone) { Fail "boot: a slow restore should show 'Restoring k of n — name' until done ('$progName', '$slowDone', gone $progGone)" }
  elseif (-not $fastDone -or $fastDone -match 'shown') { Fail "boot: a quick restore should show nothing ('$fastDone')" }
  else { Pass "boot: a slow restore shows the app's progress ('$progName') until every pane is in; a quick one shows nothing" }

  }
  if (& $runs 48) {
  # 48. The scrollbar and its overview ruler, as the app's. With
  # scrollback there is a thumb; a failed command marks the ruler, and so
  # do find's matches; a click on the track goes there, a drag of the thumb
  # brings the view with it.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  # A tab of the shell this check is about, whatever earlier ones left.
  Start-Sleep -Milliseconds 800; $script:mark = (Get-Content $trace).Count; Press 0x54 @(0x11, 0x10); $null = & $waitSince 'new tab' 3000
  $null = Wait-Screen { param($s) (Text $s) -match 'PS [A-Z]:\\[^>]*>' } 20000
  Type-Line '1..200 | % { "sb-48 $_" }'
  Type-Line 'cmd /c exit 5'
  Type-Line ('"done-" + "48"')
  $null = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'done-48' }).Count -ge 1 } 10000
  $failMark = [string](& $waitSince 'ruler: 1 failed, 0 found' 3000)
  $bar = @(& $waitEl '^Scrollback, 0 of \d+ lines up: 1 failed, 0 found$' 3000)
  Press 0x46 @(0x11)    # Ctrl+F
  $null = & $waitSince 'find: open' 2000
  foreach ($ch in [char[]]'sb-48 1') { [void][Chk.W]::PostMessage($script:hwnd, 0x102, [IntPtr][int]$ch, [IntPtr]1); Start-Sleep -Milliseconds 30 }
  $foundMark = [string](& $waitSince 'ruler: 1 failed, [1-9]\d* found' 3000)
  Press 0x1B
  $null = & $waitSince 'ruler: 1 failed, 0 found' 2000
  $bar = @(& $byName $script:hwnd '^Scrollback, ')
  $clicked = ''; $dragged = ''; $topOff = -1; $after = -1
  if ($bar.Count) {
    $r = $bar[0].Current.BoundingRectangle
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $bx = [int]($r.X + $r.Width / 2 - $o.X); $by = [int]($r.Y - $o.Y)
    # The track's top: the view goes to the top of the scrollback.
    $at = LParam $bx ($by + 2)
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, $at)
    $clicked = [string](& $waitSince 'scrollbar: to \d+ of \d+' 2000)
    Start-Sleep -Milliseconds 300
    $topOff = (Screen).display_offset
    # The thumb, now at the top, dragged most of the way down.
    $at = LParam $bx ($by + 6)
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, $at)
    foreach ($k in 1..10) { Start-Sleep -Milliseconds 40; [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $bx ($by + 6 + [int]($r.Height * 0.08 * $k)))) }
    Start-Sleep -Milliseconds 100
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $bx ($by + 6 + [int]($r.Height * 0.8))))
    $dragged = [string](& $waitSince 'scrollbar: dragged from \d+ to \d+' 2000)
    Start-Sleep -Milliseconds 300
    $after = (Screen).display_offset
  }
  if (-not $failMark -or -not $bar.Count) { Fail "scrollbar: a failed command should mark the ruler ('$failMark', bar $($bar.Count))" }
  elseif (-not $foundMark) { Fail "scrollbar: find's matches should mark the ruler: $(& $since 'ruler')" }
  elseif (-not $clicked -or $topOff -lt 150) { Fail "scrollbar: a click at the track's top should go to the top ('$clicked', offset $topOff)" }
  elseif (-not $dragged -or $after -ge $topOff / 2) { Fail "scrollbar: dragging the thumb down should bring the view down ('$dragged', $topOff -> $after)" }
  else { Pass "scrollbar: a thumb with scrollback; the ruler marks a failed command and find's matches; the track and a thumb drag move the view ($topOff -> $after)" }

  }
  if (& $runs 49) {
  # 49. The sidebar's own chrome, as the app's. It runs the window's
  # height with a collapse button, "+ new session" and a resizable edge;
  # the strip drops its tabs while it lists them. Open rows reorder by
  # dragging and hide by their –; a row's × asks for a second click; a
  # detached row's menu is Rename, Restore and Kill session, and its
  # Rename is a field in the row.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T: two tabs
  $null = & $waitSince 'tabs: active 1 \(' 3000
  $loose49 = @((Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id, (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id)
  Start-Sleep -Milliseconds 1500
  $mark = (Get-Content $trace).Count
  Press 0x42 @(0x11, 0x10)    # Ctrl+Shift+B
  $null = & $waitSince 'sidebar: on' 2000
  $collapse = @(& $waitEl '^Collapse sidebar \(Ctrl\+Shift\+B\)$' 3000)
  $newSess = @(& $byName $script:hwnd '^\+ new session$')
  $edge = @(& $byName $script:hwnd '^Drag to resize — double-click to collapse$')
  $stripTabs = @($UiaEl::FromHandle($script:hwnd).FindAll([System.Windows.Automation.TreeScope]::Descendants, $tabCond)).Count
  $deadline = (Get-Date).AddSeconds(6)
  do { Start-Sleep -Milliseconds 300; $rs = & $rows49 } until (@($rs | Where-Object { $_.Current.Name -match 'Detached' }).Count -ge 2 -or (Get-Date) -gt $deadline)
  $openRows = @($rs | Where-Object { $_.Current.Name -match 'Open in a tab' })
  $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
  # + new session: the shells.
  $newMenu = ''
  if ($newSess.Count) { & $clickEl $newSess[0]; $newMenu = [string](& $waitSince 'newtab menu: \["New tab — default shell"' 2000); Press 0x1B; Start-Sleep -Milliseconds 300 }
  # Drag the second open row above the first.
  $moved49 = ''
  if ($openRows.Count -ge 2) {
    $from = & $mid $openRows[1]; $to = & $mid $openRows[0] 0.2
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $from[0] $from[1])); Start-Sleep -Milliseconds 60
    foreach ($k in 1..12) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $to[0] ([int]($from[1] + ($to[1] - $from[1]) * $k / 12)))); Start-Sleep -Milliseconds 30 }
    Start-Sleep -Milliseconds 150
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $to[0] $to[1]))
    $moved49 = [string](& $waitSince 'tabs: moved 1 to Spot \{ target: Some\(0\), before: true \}' 3000)
  }
  # A detached row's ×, shown on hover: armed, then gone.
  $rs = & $rows49
  $det = @($rs | Where-Object { $_.Current.Name -match 'Detached' })
  $armed49 = ''; $sure49 = @(); $killed49 = ''
  if ($det.Count) {
    $at = & $mid $det[-1]
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $at[0] $at[1])); Start-Sleep -Milliseconds 300
    # Every detached row has one, shown on hover: the hovered row's.
    $rowR = $det[-1].Current.BoundingRectangle
    $x = @(& $waitEl '^Kill session — click twice$' 2000) | Where-Object { $b = $_.Current.BoundingRectangle; $b.Y -ge $rowR.Y - 1 -and $b.Bottom -le $rowR.Bottom + 1 }
    $x = @($x)
    if ($x.Count) {
      & $clickEl $x[0]
      $armed49 = [string](& $waitSince 'sidebar: × armed on \d+' 2000)
      $sure49 = @(@(& $waitEl '^Kill session — click twice — sure\?$' 2000) | Where-Object { $b = $_.Current.BoundingRectangle; $b.Y -ge $rowR.Y - 1 -and $b.Bottom -le $rowR.Bottom + 1 })
      if ($sure49.Count) { & $clickEl $sure49[0] }
      $killed49 = [string](& $waitSince 'sidebar: killed \d+' 2000)
    }
  }
  # The other detached row's menu, and its Rename.
  Start-Sleep -Milliseconds 800
  $rs = & $rows49
  $det = @($rs | Where-Object { $_.Current.Name -match 'Detached' })
  $sideMenu = ''; $renamed49 = @()
  if ($det.Count) {
    $at = & $mid $det[0]
    [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $at[0] $at[1])); Start-Sleep -Milliseconds 50
    [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $at[0] $at[1]))
    $sideMenu = [string](& $waitSince 'sidebar menu: ' 2000)
    Press 0x0D
    $null = & $waitSince 'sidebar: renaming \d+' 2000
    [Chk.W]::Text($script:hwnd, 'side-49')
    Press 0x0D
    $renamed49 = @(& $waitEl '^side-49 — Detached' 3000)
  }
  # The open row's –: parked.
  $rs = & $rows49
  $openRows = @($rs | Where-Object { $_.Current.Name -match 'Open in a tab' })
  $hid49 = ''
  if ($openRows.Count) {
    $at = & $mid $openRows[-1]
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $at[0] $at[1])); Start-Sleep -Milliseconds 300
    $rowR = $openRows[-1].Current.BoundingRectangle
    $h = @(@(& $waitEl '^Hide \(Ctrl\+Shift\+H\)$' 2000) | Where-Object { $b = $_.Current.BoundingRectangle; $b.Y -ge $rowR.Y - 1 -and $b.Bottom -le $rowR.Bottom + 1 })
    if ($h.Count) { & $clickEl $h[-1]; $hid49 = [string](& $waitSince 'sidebar: hide \d+' 2000) }
  }
  # The edge, dragged to 300 px.
  $width49 = ''
  if ($edge.Count) {
    $at = & $mid $edge[0]
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $at[0] $at[1])); Start-Sleep -Milliseconds 50
    foreach ($k in 1..8) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam ([int]($at[0] + (300 - $at[0]) * $k / 8)) $at[1])); Start-Sleep -Milliseconds 30 }
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam 300 $at[1]))
    $width49 = [string](& $waitSince 'sidebar: width 30\d' 2000)
  }
  $collapsed = ''
  $collapse = @(& $byName $script:hwnd '^Collapse sidebar \(Ctrl\+Shift\+B\)$')
  if ($collapse.Count) { & $clickEl $collapse[0]; $collapsed = [string](& $waitSince 'sidebar: off' 2000) }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $collapse.Count -or -not $newSess.Count -or -not $edge.Count) { Fail "sidebar chrome: collapse $($collapse.Count), + new session $($newSess.Count), edge $($edge.Count)" }
  elseif ($stripTabs -ne 0) { Fail "sidebar chrome: the strip should drop its tabs while the sidebar lists them ($stripTabs)" }
  elseif (-not $newMenu) { Fail "sidebar chrome: + new session should offer the shells" }
  elseif (-not $moved49) { Fail "sidebar chrome: dragging the second open row above the first should move it: $(& $since 'tabs: |sidebar: drag')" }
  elseif (-not $armed49 -or -not $sure49.Count -or -not $killed49) { Fail "sidebar chrome: a row's × should ask for a second click ('$armed49', sure $($sure49.Count), '$killed49')" }
  elseif ($sideMenu -notmatch [regex]::Escape('["Rename", "Restore", "", "Kill session"]') -or -not $renamed49.Count) { Fail "sidebar chrome: a detached row's menu and its Rename ('$sideMenu', renamed $($renamed49.Count))" }
  elseif (-not $hid49) { Fail "sidebar chrome: an open row's – should hide it" }
  elseif (-not $width49) { Fail "sidebar chrome: dragging the edge should resize it: $(& $since 'sidebar')" }
  elseif (-not $collapsed) { Fail "sidebar chrome: the collapse button should put it away" }
  else { Pass "sidebar chrome: full height with collapse, + new session and a resizable edge; no tabs on the strip; rows drag, hide, × twice, and a detached row's menu renames it there" }

  }
  if (& $runs 50) {
  # 50. Splits, as the app's. A split tab is "Split N", with its colour
  # and a pane count; each pane has a name bar along its bottom. A bar
  # dragged onto another pane's edge puts it there; its ⧉ takes the pane
  # out to a tab of its own; a tab dropped on another's middle folds into
  # it, and a bar dropped on the strip takes the pane back out. Arrange
  # mode puts a box over each pane, swaps two by dragging, and names the
  # split from its bar.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $restart
  $null = & $waitSince 'window open, tabs' 10000
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  $null = & $waitSince 'tabs: active 1 \(' 3000
  Start-Sleep -Milliseconds 600
  Press 0x44 @(0x11, 0x10)    # Ctrl+Shift+D: the second tab split
  $named50 = [string](& $waitSince 'panes: tab \d+ is Split \d+' 4000)
  Start-Sleep -Milliseconds 800
  $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
  $splitTab = @(& $tabs50 | Where-Object { $_.Current.Name -match '^Split \d+$' })
  $count50 = @(& $byName $script:hwnd '^2 panes — Ctrl\+Shift\+A to arrange$')
  $bars = @(& $byName $script:hwnd '^Pane \d: ' | Sort-Object { $_.Current.BoundingRectangle.X })
  # The right pane's bar onto the left pane's left edge.
  $dropped50 = ''
  if ($bars.Count -eq 2) {
    $r1 = $bars[0].Current.BoundingRectangle
    & $drag50 (& $at50 $bars[1] 0.3) @([int]($r1.X + $r1.Width * 0.05 - $o.X), [int]($r1.Y - 120 - $o.Y))
    $dropped50 = [string](& $waitSince 'panes: dropped \d+ Left of \d+' 3000)
  }
  # ⧉ on the focused pane: out to its own tab.
  $out50 = ''
  $outs = & $waitEl '^Take this pane out of the split, back to its own tab$' 2000
  $outs = @($outs | Where-Object { -not $_.Current.IsOffscreen })
  if ($outs.Count) { & $clickEl $outs[0]; $out50 = [string](& $waitSince 'panes: \d+ to its own tab' 3000) }
  Start-Sleep -Milliseconds 600
  # The last tab dropped on the middle of the one before it: merged.
  $merged50 = ''
  $ts = & $tabs50
  if ($ts.Count -ge 3) {
    & $drag50 (& $at50 $ts[-1] 0.3) (& $at50 $ts[-2] 0.5)
    $merged50 = [string](& $waitSince 'tabs: merged \d+ into \d+' 3000)
  }
  Start-Sleep -Milliseconds 800
  # A bar dropped on the strip: its pane in a tab of its own.
  $stripped50 = ''
  $bars = @(& $byName $script:hwnd '^Pane \d: ')
  $ts = & $tabs50
  if ($bars.Count -eq 2 -and $ts.Count) {
    $mark2 = (Get-Content $trace).Count
    # The strip's empty stretch, past the last tab.
    $lr = $ts[-1].Current.BoundingRectangle
    & $drag50 (& $at50 $bars[0] 0.3) @([int]($lr.Right + 40 - $o.X), [int]($lr.Y + $lr.Height / 2 - $o.Y))
    $stripped50 = [string](Get-Content $trace | Select-Object -Skip $mark2 | Where-Object { $_ -match 'panes: \d+ to its own tab' } | Select-Object -Last 1)
    if (-not $stripped50) { Start-Sleep -Milliseconds 800; $stripped50 = [string](Get-Content $trace | Select-Object -Skip $mark2 | Where-Object { $_ -match 'panes: \d+ to its own tab' } | Select-Object -Last 1) }
  }
  Start-Sleep -Milliseconds 600
  # Fold it back, then arrange: a box per pane, a swap, and the split named.
  $ts = & $tabs50
  if ($ts.Count -ge 2) { & $drag50 (& $at50 $ts[-1] 0.3) (& $at50 $ts[-2] 0.5); $null = & $waitSince 'tabs: merged \d+ into \d+' 3000 }
  Start-Sleep -Milliseconds 600
  Press 0x41 @(0x11, 0x10)    # Ctrl+Shift+A
  $null = & $waitSince 'overlay: arrange$' 2000
  $boxes = & $waitEl '^Arrange pane \d: ' 2000
  $boxes = @($boxes | Sort-Object { $_.Current.BoundingRectangle.X })
  $noBars = @(& $byName $script:hwnd '^Pane \d: ').Count -eq 0
  $swap50 = ''
  if ($boxes.Count -eq 2) {
    & $drag50 (& $at50 $boxes[1] 0.5 0.4) (& $at50 $boxes[0] 0.5 0.5)
    $swap50 = [string](& $waitSince 'panes: dropped \d+ Swap of \d+' 3000)
  }
  $renamed50 = @()
  $name50 = @(& $waitEl '^Split \d+ — click to rename this split$' 2000)
  if ($name50.Count) {
    & $clickEl $name50[0]
    $null = & $waitEl '^Rename split: ' 2000
    [Chk.W]::Text($script:hwnd, 'grid-50')
    Press 0x0D
    $null = & $waitSince 'rename: split \d+ "grid-50"' 2000
    $renamed50 = @(& $waitEl '^grid-50$' 2000)
  }
  Press 0x1B
  $closed50 = [string](& $waitSince 'overlay: closed arrange' 2000)
  if (-not $splitTab.Count -or -not $count50.Count) { Fail "splits: a split tab should be 'Split N' with its pane count ('$named50', tab $($splitTab.Count), count $($count50.Count))" }
  elseif (-not $dropped50) { Fail "splits: a bar dropped on another pane's left edge should put it there (bars $($bars.Count)): $(& $since 'panes: (drag|dropped)')" }
  elseif (-not $out50) { Fail "splits: ⧉ should take the pane out to its own tab (buttons $($outs.Count))" }
  elseif (-not $merged50) { Fail "splits: a tab dropped on another's middle should fold into it: $(& $since 'tabs: (drag|merged|moved)')" }
  elseif (-not $stripped50) { Fail "splits: a bar dropped on the strip should take its pane out: $(& $since 'panes: (drag|dropped)')" }
  elseif ($boxes.Count -ne 2 -or -not $noBars) { Fail "splits: arranging should put a box over each pane and hide the bars (boxes $($boxes.Count), bars hidden $noBars)" }
  elseif (-not $swap50) { Fail "splits: a box dropped on another's middle should swap them: $(& $since 'panes: (drag|dropped)|arrange:')" }
  elseif (-not $renamed50.Count) { Fail "splits: the arrange bar should rename the split: $(& $since 'rename')" }
  elseif (-not $closed50) { Fail "splits: Esc should leave arranging" }
  else { Pass "splits: 'Split N' with a count, name bars that drag to an edge or the strip, ⧉ out, a tab dropped on another merges, and Arrange's boxes swap and name the split" }

  }
  if (& $runs 51) {
  # 51. Smaller things, as the app's. A file link whose editor will not
  # run says so over the pane (the editor here is a program that is not
  # there, so nothing opens). The shortcuts sheet closes by its ×, by the
  # key that opened it, and by the backdrop. Ctrl+Shift+Z brings the newest
  # detached session back at once.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0,"editor_command":"nope-editor-51 {file}:{line}"}'
  $env:GTPROTO_NO_OPEN = $null
  & $restart
  $env:GTPROTO_NO_OPEN = "1"
  $null = & $waitSince 'window open, tabs' 10000
  # A tab of the shell this check is about, whatever earlier ones left.
  Start-Sleep -Milliseconds 800; $script:mark = (Get-Content $trace).Count; Press 0x54 @(0x11, 0x10); $null = & $waitSince 'new tab' 3000
  Start-Sleep -Milliseconds 2000
  Type-Line "cd '$proj'"
  Type-Line ('"see src/de' + 'mo.ts:7 here"')
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'see src/demo.ts:7 here' }).Count -ge 1 } 6000
  $row = [array]::IndexOf([string[]]$s.lines, 'see src/demo.ts:7 here')
  $note51 = ''
  if ($row -ge 0) {
    $on = CellXY $s 8 $row
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $on[0] $on[1])); Start-Sleep -Milliseconds 700
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $on[0] $on[1])); Start-Sleep -Milliseconds 60
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $on[0] $on[1]))
    $note51 = [string](& $waitSince 'hint: Could not open it: could not run nope-editor-51' 3000)
  }
  # The sheet: ×, its own key, the backdrop.
  Press 0x70                  # F1
  $null = & $waitSince 'overlay: shortcuts' 2000
  $x51 = @(& $waitEl '^Close \(Esc\)$' 2000)
  if ($x51.Count) { & $clickEl $x51[0] }
  $byX = [string](& $waitSince 'shortcuts: ×' 2000)
  Press 0xBF @(0x11, 0x10)    # Ctrl+Shift+/
  $null = & $waitSince 'overlay: shortcuts' 2000
  Start-Sleep -Milliseconds 300
  Press 0xBF @(0x11, 0x10)
  $byKey = [string](& $waitSince 'shortcuts: closed by its key' 2000)
  Press 0x70
  $null = & $waitSince 'overlay: shortcuts' 2000
  Start-Sleep -Milliseconds 300
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam 12 ([Chk.W]::ClientH($script:hwnd) - 60))); Start-Sleep -Milliseconds 60
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam 12 ([Chk.W]::ClientH($script:hwnd) - 60)))
  $byBackdrop = [string](& $waitSince 'shortcuts: backdrop' 2000)
  # Ctrl+Shift+Z: the newest detached session, at once.
  $new51 = (Send-Daemon '{"cmd":"create","cols":80,"rows":24,"shell":"cmd"}').id
  Start-Sleep -Milliseconds 800
  Press 0x5A @(0x11, 0x10)    # Ctrl+Shift+Z
  $last51 = [string](& $waitSince "restore: opened $new51\b" 3000)
  $noMenu = -not (& $since 'restore menu: ')
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $note51) { Fail "small: a file link whose editor will not run should say so over the pane (row $row): $(& $since 'file:|hint:')" }
  elseif (-not $byX -or -not $byKey -or -not $byBackdrop) { Fail "small: the shortcuts sheet should close by its × '$byX', its key '$byKey' and the backdrop '$byBackdrop'" }
  elseif (-not $last51 -or -not $noMenu) { Fail "small: Ctrl+Shift+Z should bring back $new51 at once ('$last51', no list $noMenu): $(& $since 'restore')" }
  else { Pass "small: an editor that will not run is said over the pane; the shortcuts sheet closes by ×, its key and the backdrop; Ctrl+Shift+Z brings the newest detached session back" }

  }
  if (& $runs 27) {
  # 27. The summon hotkey and the tray. A window with a hotkey set (one
  # nobody uses) registers it and puts up a tray icon that names it.
  # Closing the last window hides it to the tray, keeping its sessions; the
  # hotkey brings it back, and so does the tray's click; the tray's Quit
  # ends the program and leaves the sessions running. Each is posted to the
  # program's own message window, never typed.
  Stop-Process -Id $p.Id -Force; Start-Sleep -Milliseconds 800
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"close_action":"hide","summon_hotkey":"Control+Alt+Shift+F23"}'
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

  }
  if (& $runs 52) {
  # 52. Start-up's other ways in, and the daemon of an older build, as the
  # app's. `--workspace "name"` opens the templates it lists. A window in
  # the elevated channel wears an ADMIN badge and takes the handoff left
  # for it: a tab in that folder, the old output above the new prompt. A
  # daemon older than this build (stood in for by GTPROTO_DAEMON_INFO) is
  # said in a bar; Not now puts it away, When my shells end hands over,
  # and Restart it ends the shells, starts a new daemon and the window
  # again. Last, because that restart ends this daemon's sessions.
  Set-Config (@{
    default_shell = "cmd"; restore_prompt = $false; grace_minutes = 0; close_action = "keep"
    templates = @(@{ name = "t52a"; shell = "cmd"; cwd = $Scratch; title = "ws-a-52" }, @{ name = "t52b"; shell = "cmd"; cwd = "C:\Windows"; title = "ws-b-52" })
    workspaces = @(@{ name = "Pair 52"; templates = @("t52a", "T52B") })
  } | ConvertTo-Json -Depth 5)
  # Few tabs before the workspace's two, so neither goes under the
  # overflow chip, where the strip's names cannot be read: every session
  # earlier checks left but the newest is ended (that one keeps the daemon).
  & $onlyNewest
  & $startWith @('--workspace', '"pair 52"')
  $wsOpened = [string](& $waitSince 'workspace: opened "pair 52", 2 templates' 10000)
  $wsTabs = Wait-Tabs { param($n) @($n | Where-Object { $_ -match '^ws-(a|b)-52$' }).Count -ge 2 } 5000
  # The elevated channel, with a handoff waiting.
  $elevState = Join-Path $Scratch "GTerminal-elevated"
  New-Item -ItemType Directory -Force $elevState | Out-Null
  Copy-Item (Join-Path $state "config.json") (Join-Path $elevState "config.json") -Force
  $nowMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  Set-Content (Join-Path $elevState "handoff.json") (@{ cwd = "C:\Windows"; replay = "carried-52 from before`r`n"; at_ms = $nowMs } | ConvertTo-Json)
  & $startWith @('--channel', 'elevated')
  $took = [string](& $waitSince 'handoff: took it, tab \d+' 10000)
  $shownH = [string](& $waitSince 'handoff: \d+ bytes shown' 5000)
  $s = Wait-Screen { param($s) (Text $s) -match 'carried-52 from before' -and (Text $s) -match 'carried over from the window that opened this one · C:\\Windows' } 6000
  $replayed = (Text $s) -match 'carried-52 from before' -and (Text $s) -match 'carried over from the window that opened this one · C:\\Windows'
  $admin = @(& $waitEl '^ADMIN — This window is running as administrator' 3000)
  $handoffGone = -not (Test-Path (Join-Path $elevState "handoff.json"))
  if (Test-Path (Join-Path $elevState "daemon.port")) {
    $edp = [int](Get-Content (Join-Path $elevState "daemon.port") -Raw).Trim()
    foreach ($q in @(Get-NetTCPConnection -LocalPort $edp -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.OwningProcess })) { if ($script:started -notcontains $q) { $script:started += $q } }
  }
  # A plain window wears no badge.
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $noAdmin = @(& $byName $script:hwnd '^ADMIN').Count -eq 0
  # An older daemon.
  $env:GTPROTO_DAEMON_INFO = '{"version":"0.1.0","protocol":3}'
  & $startWith @()
  $env:GTPROTO_DAEMON_INFO = $null
  $said52 = [string](& $waitSince 'daemon: notice: The background service is still running version 0\.1\.0, so some things this window can do are unavailable\. Restarting it ends \d+ shells?' 8000)
  $bar52 = @(& $waitEl '^The background service is still running version 0\.1\.0' 3000)
  $later = @(& $byName $script:hwnd '^Not now$')
  if ($later.Count) { & $clickEl $later[0] }
  $away = [string](& $waitSince 'daemon: notice put away' 2000)
  $env:GTPROTO_DAEMON_INFO = '{"version":"0.1.0","protocol":3}'
  & $startWith @()
  $env:GTPROTO_DAEMON_INFO = $null
  $null = & $waitSince 'daemon: notice: ' 8000
  $idle = @(& $waitEl '^When my shells end$' 3000)
  if ($idle.Count) { & $clickEl $idle[0] }
  $handing = [string](& $waitSince 'daemon: handing over, \d+ live' 3000)
  $handText = @(& $waitEl '^The background service will hand over when your last' 2000)
  # After a hand-over "Restart it" stays disabled, as the app's: restart
  # from a window that has just said it.
  $env:GTPROTO_DAEMON_INFO = '{"version":"0.1.0","protocol":3}'
  & $startWith @()
  $env:GTPROTO_DAEMON_INFO = $null
  $null = & $waitSince 'daemon: notice: ' 8000
  $null = & $waitEl '^Restart it$' 3000
  $p = $script:p
  $oldDaemon = if (Test-Path (Join-Path $state "daemon.port")) { @(Get-NetTCPConnection -LocalPort ([int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()) -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.OwningProcess }) } else { @() }
  $restartBtn = @(& $byName $script:hwnd '^Restart it$')
  $mark = (Get-Content $trace).Count
  if ($restartBtn.Count) { & $clickEl $restartBtn[0] }
  $again = [string](& $waitSince 'daemon: restarted; the window again as \d+' 40000)
  if ($again -match 'again as (\d+)') { $script:started += [int]$Matches[1] }
  $oldGone = $p.WaitForExit(5000)
  & $ownDaemon
  $newDaemon = if (Test-Path (Join-Path $state "daemon.port")) { @(Get-NetTCPConnection -LocalPort ([int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()) -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $_.OwningProcess }) } else { @() }
  $reopened52 = $false
  $deadline = (Get-Date).AddSeconds(10)
  do { Start-Sleep -Milliseconds 300; $reopened52 = @(Get-Content $trace | Select-Object -Skip $mark | Where-Object { $_ -match 'window open, tabs' }).Count -ge 1 } until ($reopened52 -or (Get-Date) -gt $deadline)
  if (-not $wsOpened -or @($wsTabs | Where-Object { $_ -match '^ws-(a|b)-52$' }).Count -lt 2) { Fail "start-up: --workspace should open its two templates ('$wsOpened', tabs $($wsTabs -join ', '))" }
  elseif (-not $took -or -not $shownH -or -not $replayed -or -not $handoffGone) { Fail "start-up: the elevated window should take the handoff ('$took', '$shownH', replayed $replayed, removed $handoffGone)" }
  elseif (-not $admin.Count -or -not $noAdmin) { Fail "start-up: ADMIN on the elevated window ($($admin.Count)) and not on a plain one ($noAdmin)" }
  elseif (-not $said52 -or -not $bar52.Count -or -not $away) { Fail "daemon: an older daemon should be said in a bar that Not now puts away ('$said52', bar $($bar52.Count), '$away')" }
  elseif (-not $handing -or -not $handText.Count) { Fail "daemon: When my shells end should hand over ('$handing', said $($handText.Count))" }
  elseif (-not $again -or -not $oldGone -or -not $reopened52 -or -not $newDaemon.Count -or ($oldDaemon.Count -and $newDaemon[0] -eq $oldDaemon[0])) { Fail "daemon: Restart it should start a new daemon and the window again ('$again', old window gone $oldGone, reopened $reopened52, daemon $($oldDaemon -join ',') -> $($newDaemon -join ','))" }
  else { Pass "start-up and daemon: --workspace opens its templates; the elevated window wears ADMIN and takes its handoff; an older daemon is said, put away, handed over, and restarted with the window" }

  }
  if (& $runs 53) {
  # 53. An ended session opens read-only, as the app's showEndedPreview: its
  # saved output, a note, "Start a shell here" and "Close". Close leaves
  # the session as it was; Start attaches it, the output replayed.
  if ($again -match 'again as (\d+)') { Stop-Process -Id ([int]$Matches[1]) -Force -ErrorAction SilentlyContinue }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":5,"close_action":"keep"}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  Start-Sleep -Milliseconds 1500
  [Chk.W]::Text($script:hwnd, "echo GT53-KEPT`r")
  Start-Sleep -Milliseconds 800
  [Chk.W]::Text($script:hwnd, "exit`r")
  $ended53 = $null
  $deadline = (Get-Date).AddSeconds(8)
  do { Start-Sleep -Milliseconds 300; $ended53 = @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.alive -eq $false -and $_.expires_ms } | Sort-Object created_ms | Select-Object -Last 1) } until ($ended53.Count -or (Get-Date) -gt $deadline)
  $id53 = if ($ended53.Count) { [int]$ended53[0].id } else { -1 }
  $script:mark = (Get-Content $trace).Count
  Press 0x5A @(0x11, 0x10)    # Ctrl+Shift+Z: the last one detached
  $pv53 = [string](& $waitSince "preview: $id53, [1-9]\d* bytes, `"This shell ended — its output is kept" 6000)
  $kept53 = Wait-Screen { param($s) (Text $s) -match 'GT53-KEPT' } 4000
  $kept53 = $kept53 -and (Text $kept53) -match 'GT53-KEPT'
  $bar53 = @(& $waitEl '^This shell ended — its output is kept\. Nothing is running here\.$' 3000)
  # Typing goes nowhere: nothing runs to take it.
  [Chk.W]::Text($script:hwnd, "echo GT53-TYPED`r")
  Start-Sleep -Milliseconds 800
  $typed53 = (Text (Screen)) -match 'GT53-TYPED'
  $script:mark = (Get-Content $trace).Count
  $close53 = @(& $byName $script:hwnd '^Close$')
  if ($close53.Count) { & $clickEl $close53[-1] }
  $shut53 = [string](& $waitSince "preview: $id53 closed, the session kept" 3000)
  Start-Sleep -Milliseconds 500
  $still53 = & $sessionOf $id53
  $script:mark = (Get-Content $trace).Count
  Press 0x5A @(0x11, 0x10)
  $null = & $waitSince "preview: $id53, " 6000
  $go53 = @(& $waitEl '^Start a shell here$' 3000)
  if ($go53.Count) { & $clickEl $go53[0] }
  $started53 = [string](& $waitSince "preview: $id53 started" 5000)
  Start-Sleep -Milliseconds 1500
  [Chk.W]::Text($script:hwnd, "echo GT53-NEW`r")
  $new53 = Wait-Screen { param($s) (Text $s) -match 'GT53-NEW' -and (Text $s) -match 'GT53-KEPT' } 6000
  $last53 = (@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 8) -join ' | '
  if ((Text (Screen)) -notmatch 'GT53-KEPT') {
    Wheel 5; Start-Sleep -Milliseconds 400
    $up53 = Screen
    $last53 += " / after scrolling up (offset $($up53.display_offset)): kept $((Text $up53) -match 'GT53-KEPT'): $((@($up53.lines) | Where-Object { $_ } | Select-Object -First 6) -join ' | ')"
  }
  $new53 = $new53 -and (Text $new53) -match 'GT53-NEW' -and (Text $new53) -match 'GT53-KEPT'
  $live53 = & $sessionOf $id53
  if ($id53 -lt 0) { Fail "preview: a shell that exited with a grace window should be kept, ended" }
  elseif (-not $pv53 -or -not $kept53 -or -not $bar53.Count) { Fail "preview: Ctrl+Shift+Z on an ended session should show its output and the note ('$pv53', output $([bool]$kept53), note $($bar53.Count))" }
  elseif ($typed53) { Fail "preview: typing into an ended session's preview should go nowhere" }
  elseif (-not $shut53 -or -not $still53 -or $still53.alive -ne $false) { Fail "preview: Close should leave the ended session as it was ('$shut53', alive $($still53.alive))" }
  elseif (-not $started53 -or -not $new53 -or -not $live53 -or -not $live53.alive -or -not $live53.attached) { Fail "preview: Start a shell here should attach it, the output kept ('$started53', screen $([bool]$new53): $last53, alive $($live53.alive), attached $($live53.attached))" }
  else { Pass "preview: an ended session opens read-only with its output and the app's note; Close keeps it; Start a shell here brings it back with its output" }

  }
  if (& $runs 54) {
  # 54. The strip when it is full, as the app's: tabs past what fits go
  # under a "+N ⌄" chip (the active one always shown), and its menu
  # brings one back; a hidden pill's × kills on the second click; past
  # two hidden, one "◌ N hidden ⌄" chip lists them.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  # Nothing hidden to start with: earlier checks leave sessions parked,
  # and the counts below are of this check's own.
  Stop-Process -Id $script:p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500
  $ui54 = Join-Path $state "gpui-ui.json"
  if (Test-Path $ui54) { $j = Get-Content $ui54 -Raw | ConvertFrom-Json; $j | Add-Member -NotePropertyName parked -NotePropertyValue @() -Force; Set-Content $ui54 ($j | ConvertTo-Json -Depth 20) }
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  foreach ($k in 1..16) { Press 0x54 @(0x11, 0x10); Start-Sleep -Milliseconds 250 }
  Start-Sleep -Milliseconds 1500
  $over54 = [string](& $waitSince 'tabs: [1-9]\d* over, under the chip' 5000)
  $chip54 = @(& $waitEl '^[1-9]\d* more tabs$' 3000)
  $activeShown = @(& $byName $script:hwnd '.' | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'TabItem' -and $_.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected }).Count
  $script:mark = (Get-Content $trace).Count
  if ($chip54.Count) { & $clickEl $chip54[0] }
  $menu54 = [string](& $waitSince 'overflow: menu \["' 3000)
  $first54 = if ($menu54 -match 'overflow: menu \["([^"]+)"') { $Matches[1] } else { '' }
  Start-Sleep -Milliseconds 300
  Press 0x0D
  $chose54 = [string](& $waitSince 'menu: chose ' 3000)
  Start-Sleep -Milliseconds 500
  $nowShown = @(& $byName $script:hwnd ('^' + [regex]::Escape($first54) + '$') | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'TabItem' })
  # Three hidden: one chip, its menu each by name and a Kill for each.
  foreach ($k in 1..3) { Press 0x48 @(0x11, 0x10); Start-Sleep -Milliseconds 600 }
  $hidChip = @(& $waitEl '^3 hidden sessions$' 3000)
  $pillsAt3 = @(& $byName $script:hwnd '^Parked: ').Count
  $script:mark = (Get-Content $trace).Count
  if ($hidChip.Count) { & $clickEl $hidChip[0] }
  $hidMenu = [string](& $waitSince 'hidden: menu \[' 3000)
  Start-Sleep -Milliseconds 300
  Press 0x0D    # the first: back as a tab
  $null = & $waitSince 'menu: chose ' 3000
  Start-Sleep -Milliseconds 800
  $pills54 = @(& $byName $script:hwnd '^Parked: ')
  $kill54 = @(& $byName $script:hwnd '^Kill session \(click twice\)$')
  $script:mark = (Get-Content $trace).Count
  if ($kill54.Count) { & $clickEl $kill54[0] }
  $armed54 = [string](& $waitSince 'pill: armed \d+' 2000)
  $sure54 = @(& $waitEl '^Kill session — click again$' 1500)
  if ($sure54.Count) { & $clickEl $sure54[0] }
  $killed54 = [string](& $waitSince 'pill: killed \d+' 2000)
  $kid = if ($killed54 -match 'killed (\d+)') { [int]$Matches[1] } else { -1 }
  Start-Sleep -Milliseconds 800
  $gone54 = -not (& $sessionOf $kid)
  $pillsLeft = @(& $byName $script:hwnd '^Parked: ').Count
  if (-not $over54 -or -not $chip54.Count -or $activeShown -lt 1) { Fail "overflow: sixteen more tabs should put some under a chip, the active one shown ('$over54', chip $($chip54.Count), active shown $activeShown)" }
  elseif (-not $first54 -or -not $chose54 -or -not $nowShown.Count) { Fail "overflow: the chip's menu should bring a tab back into view ('$menu54', '$chose54', '$first54' shown $($nowShown.Count))" }
  elseif (-not $hidChip.Count -or $pillsAt3 -ne 0 -or $hidMenu -notmatch '"Kill ') { Fail "hidden: three hidden should be one chip listing them with a Kill each (chip $($hidChip.Count), pills $pillsAt3, '$hidMenu')" }
  elseif ($pills54.Count -ne 2 -or -not $armed54 -or -not $sure54.Count -or -not $killed54 -or -not $gone54 -or $pillsLeft -ne 1) { Fail "hidden: two pills, and a pill's × should ask once and kill on the second click (pills $($pills54.Count), '$armed54', sure $($sure54.Count), '$killed54', gone $gone54, left $pillsLeft)" }
  else { Pass "overflow: tabs that do not fit go under +N, the active one shown, and its menu brings one back; past two hidden one chip lists them; a pill's × kills on the second click" }

  }
  if (& $runs 55) {
  # 55. Tab width, as the app's: a tab's right edge drags to size that tab
  # alone, kept for next time, and a double-click gives it back to the
  # setting; Ctrl+wheel over the strip changes the setting itself.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  Remove-Item (Join-Path $state "proto-tab-widths.json") -ErrorAction SilentlyContinue
  # One tab to start with, so the strip has room for a wider one.
  & $onlyNewest
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  Press 0x54 @(0x11, 0x10)
  Start-Sleep -Milliseconds 1200
  $before55 = & $tabW
  $edge = @(& $byName $script:hwnd '^Drag to resize this tab' | Where-Object { $_.Current.BoundingRectangle.Width -gt 0 } | Sort-Object { $_.Current.BoundingRectangle.X })
  $o55 = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o55)
  $script:mark = (Get-Content $trace).Count
  if ($edge.Count) {
    $r = $edge[0].Current.BoundingRectangle
    $ex = [int]($r.X + $r.Width / 2 - $o55.X); $ey = [int]($r.Y + $r.Height / 2 - $o55.Y)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $ex $ey)); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $ex $ey)); Start-Sleep -Milliseconds 80
    foreach ($k in 1..8) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam ($ex + 10 * $k) $ey)); Start-Sleep -Milliseconds 40 }
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam ($ex + 80) $ey))
  }
  $saved55 = [string](& $waitSince 'tabs: widths \d+=\d+' 3000)
  Start-Sleep -Milliseconds 400
  $after55 = & $tabW
  $stored55 = try { Get-Content (Join-Path $state "proto-tab-widths.json") -Raw | ConvertFrom-Json } catch { $null }
  # Kept: the next window draws it the same.
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1200
  $again55 = & $tabW
  $edge = @(& $byName $script:hwnd '^Drag to resize this tab' | Where-Object { $_.Current.BoundingRectangle.Width -gt 0 } | Sort-Object { $_.Current.BoundingRectangle.X })
  $o55 = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o55)
  $script:mark = (Get-Content $trace).Count
  if ($edge.Count) {
    $r = $edge[0].Current.BoundingRectangle
    $ex = [int]($r.X + $r.Width / 2 - $o55.X); $ey = [int]($r.Y + $r.Height / 2 - $o55.Y)
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $ex $ey)); Start-Sleep -Milliseconds 60
    foreach ($k in 1, 2) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $ex $ey)); Start-Sleep -Milliseconds 30; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $ex $ey)); Start-Sleep -Milliseconds 60 }
  }
  $reset55 = [string](& $waitSince 'tabs: \d+ back to the setting' 3000)
  Start-Sleep -Milliseconds 400
  $back55 = & $tabW
  # Ctrl+wheel up over the strip, twice - once over the first tab, once
  # over the empty end of the row (a tab hides the row's own handler, as
  # the app's does not): the setting goes 220 -> 244.
  $tabsEl = @(& $byName $script:hwnd '^Tabs$')
  if ($tabsEl.Count) {
    $r = $tabsEl[0].Current.BoundingRectangle
    foreach ($wx in [int]($r.X + 60), [int]($r.X + $r.Width - 40)) { [Chk.W]::ModWheel($script:hwnd, 120, $wx, [int]($r.Y + $r.Height / 2), @(0x11)); Start-Sleep -Milliseconds 200 }
  }
  $wheel55 = [string](& $waitSince 'tabs: width 244' 3000)
  $cfg55 = (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).tab_width
  if (-not $edge.Count -or -not $saved55 -or $after55.Count -lt 1 -or [math]::Abs($after55[0] - $before55[0] - 80) -gt 8) { Fail "tab width: dragging a tab's edge 80 px should widen it by that ('$saved55', $($before55 -join ',') -> $($after55 -join ','))" }
  elseif (-not $stored55 -or $again55[0] -ne $after55[0]) { Fail "tab width: a tab's width should be kept for the next window (stored $([bool]$stored55), $($after55[0]) then $($again55[0]))" }
  elseif (-not $reset55 -or [math]::Abs($back55[0] - $before55[0]) -gt 4) { Fail "tab width: a double-click on the edge should give the tab back to the setting ('$reset55', $($before55[0]) -> $($back55[0]))" }
  elseif (-not $wheel55 -or $cfg55 -ne 244) { Fail "tab width: Ctrl+wheel over a tab and over the row should each change the setting ('$wheel55', stored $cfg55, wanted 244)" }
  else { Pass "tab width: an edge drag sizes one tab and is kept, a double-click resets it, Ctrl+wheel changes the setting" }

  }
  if (& $runs 56) {
  # 56. Badges, as the app's: "Set badge…" on the tab menu opens the
  # picker; a search picks an emoji, typed text that matches nothing is
  # added as text, a choice is clicked; three at most; they show on the
  # tab in the shell badge's place and are kept; "Reset badge to shell"
  # takes them away.
  Remove-Item (Join-Path $state "proto-badges.json") -ErrorAction SilentlyContinue
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1000
  $m56 = [string](& $tabMenu $script:hwnd 0 '^Set badge…$')
  $picker = [string](& $waitSince 'badges: picker for \d+' 3000)
  $bid = if ($picker -match 'picker for (\d+)') { $Matches[1] } else { '-1' }
  Start-Sleep -Milliseconds 300
  [Chk.W]::Text($script:hwnd, "duck"); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x0D, @())
  $duck = [string](& $waitSince "badges: $bid now 🦆$" 2000)
  # Enter picks the first match and leaves the search as it was, as the
  # app's; a hand clears it before typing the next.
  foreach ($k in 1..4) { [Chk.W]::Chord($script:hwnd, 0x08, @()); Start-Sleep -Milliseconds 40 }
  [Chk.W]::Text($script:hwnd, "zq1"); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x0D, @())
  $typed56 = [string](& $waitSince "badges: $bid now 🦆 zq1$" 2000)
  # The grid scrolls, and UI Automation gives an option's place unclipped:
  # search, as a hand would, so the one wanted is in view.
  [Chk.W]::Text($script:hwnd, "target"); Start-Sleep -Milliseconds 300
  $target = @(& $waitEl '^🎯 target' 2000)
  if ($target.Count) { & $clickEl $target[0] }
  $third = [string](& $waitSince "badges: $bid now 🦆 zq1 🎯$" 2000)
  # Full: a fourth is refused.
  [Chk.W]::Text($script:hwnd, "cat"); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x0D, @())
  Start-Sleep -Milliseconds 500
  $fourth = @(Get-Content $trace | Select-Object -Skip $mark | Where-Object { $_ -match "badges: $bid now .*🐱" }).Count
  [Chk.W]::Chord($script:hwnd, 0x1B, @())
  $closed56 = [string](& $waitSince 'badges: picker closed' 2000)
  Start-Sleep -Milliseconds 400
  $onTab = @(& $byName $script:hwnd '^Badges: 🦆 zq1 🎯$').Count
  $file56 = try { (Get-Content (Join-Path $state "proto-badges.json") -Raw -Encoding utf8 | ConvertFrom-Json).$bid -join ' ' } catch { '' }
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1000
  $kept56 = @(& $byName $script:hwnd '^Badges: 🦆 zq1 🎯$').Count
  $m56b = [string](& $tabMenu $script:hwnd 0 '^Reset badge to shell$')
  $reset56 = [string](& $waitSince "badges: $bid back to the shell's" 3000)
  Start-Sleep -Milliseconds 400
  $gone56 = @(& $byName $script:hwnd '^Badges: ').Count -eq 0
  if ($m56 -notmatch '"Set badge…"' -or -not $picker) { Fail "badges: the tab menu should have Set badge… and open the picker ('$m56', '$picker')" }
  elseif (-not $duck -or -not $typed56 -or -not $target.Count -or -not $third) { Fail "badges: a search, typed text and a click should each add one ('$duck', '$typed56', target $($target.Count), '$third')" }
  elseif ($fourth -or -not $closed56) { Fail "badges: a fourth should be refused and Esc should close the picker (fourth $fourth, '$closed56')" }
  elseif (-not $onTab -or $file56 -ne '🦆 zq1 🎯' -or -not $kept56) { Fail "badges: the tab should show them and keep them (on the tab $onTab, stored '$file56', kept $kept56)" }
  elseif ($m56b -notmatch '"Reset badge to shell"' -or -not $reset56 -or -not $gone56) { Fail "badges: Reset badge to shell should take them away ('$reset56', gone $gone56)" }
  else { Pass "badges: the picker adds by search, by typed text and by click, three at most; the tab shows them and keeps them; Reset badge to shell takes them away" }
  }
  if (& $runs 57) {
  # 57. Tab groups, as the app's: "New group with tab" makes "Group 1" with
  # a chip before it; "Add to" brings another tab beside it; the chip folds
  # the group (its count shown, the active tab moved out) and opens it; the
  # chip's menu renames it, changes its colour and ungroups it; the sidebar
  # heads its rows with it; it is kept; the last one out deletes it.
  Remove-Item (Join-Path $state "proto-groups.json") -ErrorAction SilentlyContinue
  # One tab to start with: the two new ones are the second and third.
  & $onlyNewest
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  foreach ($k in 1, 2) { $script:mark = (Get-Content $trace).Count; Press 0x54 @(0x11, 0x10); $null = & $waitSince 'new tab' 3000; Start-Sleep -Milliseconds 700 }
  $m57 = [string](& $tabMenu $script:hwnd 0 '^New group with tab$')
  $new57 = [string](& $waitSince 'groups: a new group with \d+; now' 3000)
  $g57 = if ($new57 -match 'with (\d+);') { $Matches[1] } else { '-1' }
  $chip57 = @(& $chipOf '^Group 1$').Count
  $m57b = [string](& $tabMenu $script:hwnd 2 '^Add to "Group 1"$')
  $add57 = [string](& $waitSince 'groups: \d+ into g\d+; now' 3000)
  $a57 = if ($add57 -match 'groups: (\d+) into') { $Matches[1] } else { '-2' }
  $beside57 = $add57 -match "Group 1#61afef\[\d+, \d+\]`"\], tabs \[$g57, $a57, \d+\]$"
  # The chip folds the group: the active tab (the one added) moves out.
  $c = & $chipOf '^Group 1$'; if ($c.Count) { & $clickEl $c[0] }
  $fold57 = [string](& $waitSince 'groups: g\d+ folded; now \[".*folded"\]' 3000)
  $count57 = @(& $chipOf '^Group 1 \(2\)$').Count
  $outside57 = [string](& $since 'tabs: active \d+')
  $c = & $chipOf '^Group 1 \(2\)$'; if ($c.Count) { & $clickEl $c[0] }
  $open57 = [string](& $waitSince 'groups: g\d+ opened' 3000)
  # Its menu: renamed, a new colour.
  $c = & $chipOf '^Group 1$'
  $gm57 = if ($c.Count) { [string](& $elMenu $c[0] 'groupmenu: ' '^Rename group$') } else { '' }
  $null = & $waitSince 'groups: renaming g\d+' 2000
  Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, "build"); Start-Sleep -Milliseconds 200; [Chk.W]::Chord($script:hwnd, 0x0D, @())
  $named57 = [string](& $waitSince 'groups: g\d+ renamed "build"; now \["build#' 3000)
  $c = & $chipOf '^build$'
  $null = if ($c.Count) { & $elMenu $c[0] 'groupmenu: ' '^Change color$' }
  $colour57 = [string](& $waitSince 'groups: g\d+ a new colour; now \["build#98c379' 3000)
  # The sidebar heads the group's rows with it, then "Ungrouped".
  Press 0x42 @(0x11, 0x10); Start-Sleep -Milliseconds 900
  $heads57 = @(& $byName $script:hwnd '^(build|Ungrouped)$' | Where-Object { $_.Current.ControlType -ne [System.Windows.Automation.ControlType]::Button } | ForEach-Object { $_.Current.Name }) -join ','
  Press 0x42 @(0x11, 0x10); Start-Sleep -Milliseconds 600
  # Kept across a restart.
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1000
  $kept57 = @(& $chipOf '^build$').Count
  $file57 = try { $j = Get-Content (Join-Path $state "proto-groups.json") -Raw | ConvertFrom-Json; "$($j.groups[0].name) $($j.groups[0].color)" } catch { '' }
  # One out leaves the group; the group's menu ungroups the other.
  $m57c = [string](& $tabMenu $script:hwnd 0 '^Remove from group$')
  $left57 = [string](& $waitSince 'groups: \d+ out of its group; now \["build#98c379\[\d+\]"\]' 3000)
  $c = & $chipOf '^build$'
  $null = if ($c.Count) { & $elMenu $c[0] 'groupmenu: ' '^Ungroup \(delete group\)$' }
  $gone57 = [string](& $waitSince 'groups: g\d+ ungrouped; now \[\]' 3000)
  Start-Sleep -Milliseconds 400
  $noChip57 = @(& $byName $script:hwnd '^build$').Count -eq 0
  if ($m57 -notmatch '"New group with tab"' -or -not $new57 -or -not $chip57) { Fail "groups: New group with tab should make Group 1 with its chip ('$m57', '$new57', chip $chip57)" }
  elseif ($m57b -notmatch '"Add to \\"Group 1\\""' -or -not $beside57) { Fail "groups: Add to `"Group 1`" should bring the tab beside its first ('$add57')" }
  elseif (-not $fold57 -or -not $count57 -or -not ($outside57 -match 'tabs: active \d+ \((\d+)\)' -and $Matches[1] -ne $a57) -or -not $open57) { Fail "groups: the chip should fold the group, show its count, move the active tab out, and open it again ('$fold57', count $count57, '$outside57', '$open57')" }
  elseif ($gm57 -notmatch '"Rename group", "Change color", "Ungroup \(delete group\)"' -or -not $named57 -or -not $colour57) { Fail "groups: the chip's menu should rename and recolour it ('$gm57', '$named57', '$colour57')" }
  elseif ($heads57 -notmatch '^build,Ungrouped$') { Fail "groups: the sidebar should head the rows with build then Ungrouped ('$heads57')" }
  elseif (-not $kept57 -or $file57 -ne "build $(0x98c379)") { Fail "groups: the group should be kept (chip $kept57, stored '$file57')" }
  elseif ($m57c -notmatch '"Remove from group"' -or -not $left57 -or -not $gone57 -or -not $noChip57) { Fail "groups: Remove from group and Ungroup should end it ('$left57', '$gone57', chip gone $noChip57)" }
  else { Pass "groups: a new group with its chip, a tab added beside it, folded and opened, renamed and recoloured, headed in the sidebar, kept, and ended by leaving and ungrouping" }
  }
  if (& $runs 58) {
  # 58. Copy on select and Default directory, as the app's: with
  # copy_on_select on, a drag puts the selection on the clipboard; a new
  # tab starts in default_cwd when that folder is there, at home when not.
  $dir58 = Join-Path $state "default-58"; New-Item -ItemType Directory -Force $dir58 | Out-Null
  & $cfg58 $dir58
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1000
  Type-Line "echo sel-58-word"
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'sel-58-word' }).Count -ge 1 } 4000
  $row = [array]::IndexOf([string[]]$s.lines, 'sel-58-word')
  Set-Clipboard -Value "nothing-yet"
  $copied58 = ''; $clip58 = ''
  if ($row -ge 0) {
    $a = CellXY $s 0 $row 0.25; $b = CellXY $s 10 $row 0.75
    $script:mark = (Get-Content $trace).Count
    [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $a[0] $a[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $b[0] $b[1])); Start-Sleep -Milliseconds 80
    [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $b[0] $b[1]))
    $copied58 = [string](& $waitSince 'copy: on select, 11 chars' 2000)
    Start-Sleep -Milliseconds 300
    $clip58 = Get-Clipboard -Raw
  }
  # A new tab: in the folder.
  $script:mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)
  $cwd58 = [string](& $waitSince 'cwd: default directory' 3000)
  $s = Wait-Screen { param($s) (Text $s) -match ([regex]::Escape($dir58) + '>') } 6000
  $inDir58 = (Text $s) -match ([regex]::Escape($dir58) + '>')
  # A folder that is not there: home.
  & $cfg58 (Join-Path $state "not-there-58")
  $script:mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)
  $home58 = [string](& $waitSince 'cwd: default directory .* is not there, so home' 3000)
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($row -lt 0 -or -not $copied58 -or $clip58 -ne 'sel-58-word') { Fail "copy on select: a drag should copy it (row $row, '$copied58', clipboard '$clip58')" }
  elseif (-not $cwd58 -or -not $inDir58) { Fail "default directory: a new tab should start in $dir58 ('$cwd58'; screen $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 2) -join ' | '))" }
  elseif (-not $home58) { Fail "default directory: a folder that is not there should fall back to home ('$(& $since 'cwd: default')')" }
  else { Pass "copy on select copies a drag; a new tab starts in Default directory, or at home when it is not there" }
  }
  if (& $runs 59) {
  # 59. Settings' other sections, as the app's: a group's tab jumps to it
  # and lights (scroll spy), Keyboard shortcuts lists each shortcut with its
  # keys, About has the version and the logs folder; scrolled back up, the
  # first group's tab lights again. Browse… sets Default directory (the
  # system's picker answered by GTPROTO_BROWSE).
  $browse59 = Join-Path $state "browsed-59"; New-Item -ItemType Directory -Force $browse59 | Out-Null
  $env:GTPROTO_BROWSE = $browse59
  & $startWith @()
  $env:GTPROTO_BROWSE = $null
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $gear59 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear59.Count) { & $clickEl $gear59[0] }
  $open59 = [string](& $waitSince 'settings: open' 3000)
  Start-Sleep -Milliseconds 600
  $sys59 = @(& $waitEl '^System$' 2000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::TabItem })
  if ($sys59.Count) { & $clickEl $sys59[0] }
  $jump59 = [string](& $waitSince 'settings: jump System' 2000)
  $spy59 = [string](& $waitSince 'settings: spy (System|Remote control)' 2000)
  Start-Sleep -Milliseconds 500
  $kbd59 = @(& $byName $script:hwnd '^New tab — Ctrl\+Shift\+T$').Count
  # About's button: Diagnostics' row has a pill whose text says the same.
  $logs59 = @(& $waitEl '^Open logs folder$' 2000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  $all59 = @(& $byName $script:hwnd '^Open logs folder$' | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName)@$([int]$_.Current.BoundingRectangle.Y)" }) -join ', '
  if (-not $logs59.Count) { $opened59Why = "elements: $all59" }
  if ($logs59.Count) { & $clickEl $logs59[0] }
  $opened59 = [string](& $waitSince 'about: logs folder .*\(not, GTPROTO_NO_OPEN\)' 5000)
  if (-not $opened59) { $opened59Why += " last: $(& $lastTrace 'about: '); elements: $all59" }
  # Back to the top: the first group lights.
  $script:mark = (Get-Content $trace).Count
  $mid59 = New-Object Chk.W+POINT; $mid59.X = [int]([Chk.W]::ClientW($script:hwnd) / 2); $mid59.Y = [int]([Chk.W]::ClientH($script:hwnd) / 2)
  [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$mid59)
  foreach ($k in 1..60) { [void][Chk.W]::PostMessage($script:hwnd, 0x20A, [IntPtr]([int](360 -shl 16)), (LParam $mid59.X $mid59.Y)); Start-Sleep -Milliseconds 25 }
  $up59 = [string](& $waitSince 'settings: spy Appearance' 3000)
  [Chk.W]::Text($script:hwnd, 'default directory')
  $null = & $waitSince 'settings: search "default directory" shows' 2000
  $br59 = @(& $waitEl '^Browse…$' 2000)
  if ($br59.Count) { & $clickEl $br59[0] }
  $browsed59 = [string](& $waitSince 'settings: browsed default_cwd' 2000)
  Start-Sleep -Milliseconds 300
  $cwd59 = try { (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).default_cwd } catch { '' }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $open59 -or -not $jump59 -or -not $spy59) { Fail "settings: the System tab should jump there and light ('$open59', '$jump59', '$spy59')" }
  elseif (-not $kbd59) { Fail "settings: Keyboard shortcuts should list New tab with its keys ($kbd59)" }
  elseif (-not $logs59.Count -or -not $opened59) { Fail "settings: About should have Open logs folder (button $($logs59.Count), '$opened59' $opened59Why)" }
  elseif (-not $up59) { Fail "settings: scrolled back up, Appearance should light ('$(& $since 'settings: spy')')" }
  elseif (-not $br59.Count -or -not $browsed59 -or $cwd59 -ne $browse59) { Fail "settings: Browse… should set Default directory (button $($br59.Count), '$browsed59', stored '$cwd59')" }
  else { Pass "settings: a group's tab jumps and lights, Keyboard shortcuts lists the keys, About opens the logs folder, and the spy follows the scroll" }
  }
  if (& $runs 60) {
  # 60. The theme picker, as the app's: its list is in the app's groups
  # (Start here, Accessibility, Classics…), and with it open Up and Down
  # step through the themes, each applied as it is reached.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $gear60 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear60.Count) { & $clickEl $gear60[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 500
  [Chk.W]::Text($script:hwnd, 'theme')
  $null = & $waitSince 'settings: search "theme" shows' 2000
  $pick60 = @(& $waitEl '^Theme: Plain$' 2000)
  if ($pick60.Count) { & $clickEl $pick60[0] }
  Start-Sleep -Milliseconds 500
  $heads60 = @(& $byName $script:hwnd '^(Start here|Accessibility|Classics)$' | ForEach-Object { $_.Current.Name }) -join ','
  $script:mark = (Get-Content $trace).Count
  Press 0x28; $down1 = [string](& $waitSince 'settings: theme preview high-contrast' 2000)
  Press 0x28; $down2 = [string](& $waitSince 'settings: theme preview colorblind' 2000)
  Press 0x26; $up60 = [string](& $waitSince 'settings: theme preview high-contrast' 2000)
  Start-Sleep -Milliseconds 300
  $theme60 = try { (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).theme } catch { '' }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $pick60.Count -or $heads60 -notmatch 'Start here' -or $heads60 -notmatch 'Accessibility' -or $heads60 -notmatch 'Classics') { Fail "theme picker: the list should be in the app's groups (picker $($pick60.Count), headings '$heads60')" }
  elseif (-not $down1 -or -not $down2 -or -not $up60 -or $theme60 -ne 'high-contrast') { Fail "theme picker: Up and Down should step through the themes ('$down1', '$down2', '$up60', stored '$theme60')" }
  else { Pass "theme picker: the app's groups, and Up and Down apply the theme before or after" }
  }
  if (& $runs 61) {
  # 61. Remote control's address, as the app's: a QR code of it, "Copy
  # address" saying Copied for a moment, and a port that can be typed.
  $rport61 = Get-Random -Minimum 41000 -Maximum 50000
  Set-Config ('{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"remote_enabled":true,"remote_token":"chk61tokenabcdefghijklmnopqrstuv","remote_tls":false,"remote_port":' + $rport61 + '}')
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $gear61 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear61.Count) { & $clickEl $gear61[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 500
  [Chk.W]::Text($script:hwnd, 'address to open')
  $qr61 = @(& $waitEl '^QR code that opens the remote address$' 4000).Count
  $seen61 = (@(& $byName $script:hwnd '(http|QR|Copy|Nothing is being|Turned on|Listening)') | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName -replace 'ControlType\.'):$($_.Current.Name)" }) -join ' | '
  $listen61 = @(Get-NetTCPConnection -LocalPort $rport61 -State Listen -ErrorAction SilentlyContinue).Count
  Set-Clipboard -Value "nothing-yet"
  $copy61 = @(& $waitEl '^Copy address$' 2000)
  if ($copy61.Count) { & $clickEl $copy61[0] }
  $copied61 = @(& $waitEl '^Copied$' 1000).Count
  $clip61 = Get-Clipboard -Raw
  Start-Sleep -Milliseconds 1800
  $back61 = @(& $byName $script:hwnd '^Copy address$').Count
  # The port, typed.
  Press 0x1B; Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, 'port')
  $new61 = $rport61 + 7
  $portEl = @(& $waitEl "^Port: $rport61$" 2000)
  if ($portEl.Count) { & $clickEl $portEl[0] }
  $null = & $waitSince 'settings: editing remote_port' 2000
  [Chk.W]::Text($script:hwnd, "$new61"); Start-Sleep -Milliseconds 200; Press 0x0D
  $moved61 = [string](& $waitSince "remote: remote_port = $new61" 3000)
  Start-Sleep -Milliseconds 300
  $stored61 = try { (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).remote_port } catch { 0 }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if (-not $qr61) { Fail "remote address: a QR code should show it ($qr61; listening $listen61; seen $seen61)" }
  elseif (-not $copy61.Count -or -not $copied61 -or $clip61 -notmatch "^http://127\.0\.0\.1:$rport61/" -or -not $back61) { Fail "remote address: Copy address should copy it and say Copied for a moment (button $($copy61.Count), copied $copied61, clipboard '$clip61', back $back61)" }
  elseif (-not $portEl.Count -or -not $moved61 -or $stored61 -ne $new61) { Fail "remote port: a typed port should be used (field $($portEl.Count), '$moved61', stored $stored61)" }
  else { Pass "remote address: a QR code, Copy address says Copied, and the port can be typed" }
  }
  if (& $runs 62) {
  # 62. The line under Postcode, as the app's: blank asks nothing; a
  # postcode says where it is looked up.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $gear62 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear62.Count) { & $clickEl $gear62[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 500
  [Chk.W]::Text($script:hwnd, 'postcode')
  $null = & $waitSince 'settings: search "postcode" shows' 2000
  $blank62 = @(& $waitEl '^Blank: nothing is requested' 3000).Count
  $seen62 = (@(& $byName $script:hwnd '(Blank|Looked|Postcode|Zippopotam)') | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName -replace 'ControlType\.'):$($_.Current.Name.Substring(0, [Math]::Min(40, $_.Current.Name.Length)))" }) -join ' | '
  $zipEl = @(& $waitEl '^Postcode: $' 2000)
  if ($zipEl.Count) { & $clickEl $zipEl[0] }
  $null = & $waitSince 'settings: editing weather_zip' 2000
  [Chk.W]::Text($script:hwnd, '10001'); Start-Sleep -Milliseconds 200; Press 0x0D
  $null = & $waitSince 'settings: weather_zip' 3000
  $looked62 = @(& $waitEl '^Looked up through Zippopotam' 3000).Count
  $zip62 = try { (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).weather_zip } catch { '' }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  if (-not $blank62 -or -not $looked62 -or $zip62 -ne '10001') { Fail "postcode: the line under it should say what a blank and a postcode do (blank $blank62, field $($zipEl.Count), set $looked62, stored '$zip62'; seen $seen62)" }
  else { Pass "postcode: the line under it says what a blank and a postcode do" }
  }
  if (& $runs 63) {
  # 63. Tooltips, as the app's titles: a history row's folder shows in full
  # on hover.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  [Chk.W]::Text($script:hwnd, "echo GT63`r"); Start-Sleep -Milliseconds 800
  $histBtn63 = @(& $waitEl '^History$' 3000 | Where-Object { $_.Current.ControlType.ProgrammaticName -match 'Button' })
  $mark = (Get-Content $trace).Count
  if ($histBtn63.Count) { & $clickEl $histBtn63[0] }
  $null = & $waitSince 'history: open, \d+ transcripts' 4000
  $row63 = @(& $waitEl '^Transcript .* [A-Z]:\\' 3000)
  $tip63 = ''; $cwd63 = ''
  if ($row63.Count) {
    $cwd63 = if ($row63[0].Current.Name -match ' ([A-Z]:\\.*)$') { $Matches[1] } else { '' }
    $o = New-Object Chk.W+POINT; [void][Chk.W]::ClientToScreen($script:hwnd, [ref]$o)
    $r = $row63[0].Current.BoundingRectangle
    $x = [int]($r.X - $o.X + 270); $y = [int]($r.Y - $o.Y + $r.Height / 2)
    foreach ($k in 0..3) { [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam ($x + $k * 3) $y)); Start-Sleep -Milliseconds 120 }
    $tip63 = [string](& $waitSince ('tip: ' + [regex]::Escape($cwd63) + '$') 4000)
  }
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam 5 5)); Start-Sleep -Milliseconds 200
  Press 0x1B; Start-Sleep -Milliseconds 300
  if (-not $row63.Count -or -not $tip63) { Fail "tooltips: a history row's folder should show in full on hover (row $($row63.Count), cwd '$cwd63', '$tip63', last '$(& $since 'tip: ')')" }
  else { Pass "tooltips: a history row's folder shows in full on hover" }
  }
  if (& $runs 64) {
  # 64. The summon hotkey's picker, as the app's: Set, then the combination
  # pressed, is registered with Windows at once; Choose… takes one from
  # the list (and frees the old); Clear removes it; one another program
  # holds says it could not be registered.
  if (-not ('Chk.HK' -as [type])) {
    Add-Type -Namespace Chk -Name HK -MemberDefinition '[DllImport("user32.dll")] public static extern bool RegisterHotKey(IntPtr h, int id, uint mods, uint vk); [DllImport("user32.dll")] public static extern bool UnregisterHotKey(IntPtr h, int id);'
  }
  # Is a combination free? Taken for a moment by this thread, and let go.
  $free64 = { param($mods, $vk) if ([Chk.HK]::RegisterHotKey([IntPtr]::Zero, 0x6400, $mods, $vk)) { [void][Chk.HK]::UnregisterHotKey([IntPtr]::Zero, 0x6400); $true } else { $false } }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $gear64 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear64.Count) { & $clickEl $gear64[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 400
  [Chk.W]::Text($script:hwnd, 'summon hotkey')
  $null = & $waitSince 'settings: search "summon hotkey" shows' 2000
  $none64 = @(& $waitEl '^Summon hotkey: None$' 3000).Count
  # Set, then Ctrl+Alt+K (MOD_CONTROL|MOD_ALT = 3, K = 0x4B).
  $set64 = @(& $waitEl '^Set$' 2000)
  if ($set64.Count) { & $clickEl $set64[0] }
  $cap64 = [string](& $waitSince 'settings: hotkey capturing' 2000)
  Press 0x4B @(0x11, 0x12)
  $reg64 = [string](& $waitSince 'settings: summon_hotkey = Control\+Alt\+K; registered' 3000)
  $shown64 = @(& $waitEl '^Summon hotkey: Control\+Alt\+K$' 2000).Count
  $takenK = -not (& $free64 3 0x4B)
  # Choose… Ctrl+Alt+T: K is let go.
  $choose64 = @(& $byName $script:hwnd '^Summon hotkey: Choose…$')
  if ($choose64.Count) { & $clickEl $choose64[0] }
  $preset64 = @(& $waitEl '^Summon hotkey: Ctrl\+Alt\+T$' 2000)
  if ($preset64.Count) { & $clickEl $preset64[0] }
  $regT = [string](& $waitSince 'settings: summon_hotkey = Control\+Alt\+T; registered' 3000)
  $freedK = & $free64 3 0x4B
  $takenT = -not (& $free64 3 0x54)
  # One this thread holds: Ctrl+Alt+J cannot be registered, and says so.
  $held64 = [Chk.HK]::RegisterHotKey([IntPtr]::Zero, 0x6401, 3, 0x4A)
  $set64 = @(& $byName $script:hwnd '^Set$')
  if ($set64.Count) { & $clickEl $set64[0] }
  $null = & $waitSince 'settings: hotkey capturing' 2000
  Press 0x4A @(0x11, 0x12)
  $bad64 = [string](& $waitSince 'settings: summon_hotkey = Control\+Alt\+J; could not register' 3000)
  $badShown = @(& $waitEl '^Summon hotkey: Control\+Alt\+J — could not register$' 2000).Count
  if ($held64) { [void][Chk.HK]::UnregisterHotKey([IntPtr]::Zero, 0x6401) }
  # Clear.
  Start-Sleep -Milliseconds 2700
  $clear64 = @(& $waitEl '^Clear$' 2000)
  if ($clear64.Count) { & $clickEl $clear64[0] }
  $gone64 = [string](& $waitSince 'settings: summon_hotkey = \(none\)' 3000)
  $stored64 = try { [string](Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).summon_hotkey } catch { '?' }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  if (-not $none64 -or -not $cap64 -or -not $reg64 -or -not $shown64 -or -not $takenK) { Fail "summon hotkey: Set and a pressed combination should register it (none $none64, '$cap64', '$reg64', shown $shown64, taken $takenK)" }
  elseif (-not $regT -or -not $freedK -or -not $takenT) { Fail "summon hotkey: a choice from the list should take its place ('$regT', K freed $freedK, T taken $takenT)" }
  elseif (-not $held64 -or -not $bad64 -or -not $badShown) { Fail "summon hotkey: one another program holds should say it could not be registered (held $held64, '$bad64', shown $badShown)" }
  elseif (-not $gone64 -or $stored64) { Fail "summon hotkey: Clear should remove it ('$gone64', stored '$stored64')" }
  else { Pass "summon hotkey: Set and a press registers it, the list replaces it, a taken one says so, and Clear removes it" }
  }
  if (& $runs 65) {
  # 65. The summon animation, as the app's: with Fade (the default) the
  # window fades out as it goes to the tray and in as the hotkey brings it
  # back, and is no longer layered after either; with Instant, neither.
  if (-not ('Chk.L' -as [type])) {
    Add-Type -Namespace Chk -Name L -MemberDefinition '[DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] public static extern IntPtr GetWindowLongPtr(IntPtr h, int i);'
  }
  $layered65 = { ([Int64][Chk.L]::GetWindowLongPtr($script:hwnd, -20) -band 0x80000) -ne 0 }
  $waitVis65 = { param($want) $deadline = (Get-Date).AddSeconds(3); do { Start-Sleep -Milliseconds 50 } until ([Chk.M]::IsWindowVisible($script:hwnd) -eq $want -or (Get-Date) -gt $deadline); [Chk.M]::IsWindowVisible($script:hwnd) -eq $want }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"close_action":"hide"}'
  $env:GTPROTO_NO_TRAY = $null
  & $startWith @()
  $env:GTPROTO_NO_TRAY = "1"
  $null = & $waitSince 'window open, tabs' 10000
  $msg65 = [IntPtr]::Zero
  foreach ($i in 1..30) { $msg65 = [Chk.M]::Summon($script:p.Id); if ($msg65 -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
  Start-Sleep -Milliseconds 800
  [void][Chk.M]::PostMessage($script:hwnd, 0x10, [IntPtr]0, [IntPtr]0)        # WM_CLOSE: to the tray
  $out65 = [string](& $waitSince 'summon: faded out' 2000)
  $gone65 = & $waitVis65 $false
  $outLayer = & $layered65
  [void][Chk.M]::PostMessage($msg65, 0x312, [IntPtr]1, [IntPtr]0)             # WM_HOTKEY
  $in65 = [string](& $waitSince 'summon: faded in' 2000)
  $back65 = & $waitVis65 $true
  Start-Sleep -Milliseconds 100
  $inLayer = & $layered65
  # Instant.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"close_action":"hide","summon_animation":"none"}'
  $mark = (Get-Content $trace).Count
  [void][Chk.M]::PostMessage($script:hwnd, 0x10, [IntPtr]0, [IntPtr]0)
  $gone65b = & $waitVis65 $false
  [void][Chk.M]::PostMessage($msg65, 0x312, [IntPtr]1, [IntPtr]0)
  $back65b = & $waitVis65 $true
  Start-Sleep -Milliseconds 600
  $faded65b = [string](& $since 'summon: faded')
  [void][Chk.M]::PostMessage($msg65, 0x111, [IntPtr]2, [IntPtr]0)             # the tray's Quit
  $null = $script:p.WaitForExit(5000)
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  if ($msg65 -eq [IntPtr]::Zero) { Fail "summon animation: no message window for process $($script:p.Id)" }
  elseif (-not $out65 -or -not $gone65 -or $outLayer -or -not $in65 -or -not $back65 -or $inLayer) { Fail "summon animation: Fade should fade out to the tray and in on the hotkey, and leave the window unlayered ('$out65', hidden $gone65, layered $outLayer; '$in65', shown $back65, layered $inLayer)" }
  elseif (-not $gone65b -or -not $back65b -or $faded65b) { Fail "summon animation: Instant should hide and show without a fade (hidden $gone65b, shown $back65b, '$faded65b')" }
  else { Pass "summon animation: Fade fades out to the tray and in on the hotkey; Instant does neither" }
  }
  if (& $runs 66) {
  # 66. The decoration gutter's setting, as the app's overview_ruler: hidden,
  # a failed command marks nothing; shown again from settings, it does.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0,"overview_ruler":false}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800; $script:mark = (Get-Content $trace).Count; Press 0x54 @(0x11, 0x10); $null = & $waitSince 'new tab' 3000
  $null = Wait-Screen { param($s) (Text $s) -match 'PS [A-Z]:\\[^>]*>' } 20000
  Type-Line 'cmd /c exit 5'
  Type-Line ('"done-" + "66"')
  $null = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'done-66' }).Count -ge 1 } 10000
  Start-Sleep -Milliseconds 500
  $off66 = @(& $waitEl '^Scrollback, .*: 0 failed, 0 found$' 2000).Count
  $gear66 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear66.Count) { & $clickEl $gear66[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 400
  [Chk.W]::Text($script:hwnd, 'decoration gutter')
  $null = & $waitSince 'settings: search "decoration gutter" shows' 2000
  $show66 = @(& $waitEl '^Decoration gutter: Show$' 2000)
  if ($show66.Count) { & $clickEl $show66[0] }
  $set66 = [string](& $waitSince 'settings: overview_ruler = true' 2000)
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B
  $null = & $waitSince 'settings: closed' 2000
  $on66 = @(& $waitEl '^Scrollback, .*: 1 failed, 0 found$' 3000).Count
  if (-not $off66 -or -not $show66.Count -or -not $set66 -or -not $on66) { Fail "decoration gutter: hidden it should mark nothing, and shown from settings mark the failure (off $off66, option $($show66.Count), '$set66', on $on66; bar '$(@(& $byName $script:hwnd '^Scrollback') | ForEach-Object { $_.Current.Name })')" }
  else { Pass "decoration gutter: hidden it marks nothing, and shown again from settings it marks the failed command" }
  }
  if (& $runs 67) {
  # 67. Templates and workspaces, as the app's. Settings adds a template and
  # sets its name, shell, folder (Browse), title and command; the + menu
  # lists it (with "New elevated window…") and opens it: the shell in that
  # folder, the title, the command run. A workspace lists it; "Copy cmd"
  # copies the command line and "Save shortcut…" writes the .lnk. ✕ removes
  # each.
  $proj67 = Join-Path $Scratch "proj67"; New-Item -ItemType Directory -Force $proj67 | Out-Null
  $lnk67 = Join-Path $Scratch "ws67.lnk"; Remove-Item $lnk67 -ErrorAction SilentlyContinue
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0}'
  $env:GTPROTO_BROWSE = $proj67; $env:GTPROTO_SAVE = $lnk67
  & $startWith @()
  $env:GTPROTO_BROWSE = $null; $env:GTPROTO_SAVE = $null
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $typeInto67 = { param($pat, $text)
    $el = @(& $waitEl $pat 2000)
    if (-not $el.Count) { return $false }
    & $clickEl $el[0]; Start-Sleep -Milliseconds 300
    foreach ($k in 1..14) { Press 0x08 }
    [Chk.W]::Text($script:hwnd, $text); Start-Sleep -Milliseconds 200; Press 0x0D; Start-Sleep -Milliseconds 400
    $true
  }
  $gear67 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear67.Count) { & $clickEl $gear67[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 400
  [Chk.W]::Text($script:hwnd, 'templates')
  $null = & $waitSince 'settings: search "templates" shows' 2000
  $add67 = @(& $waitEl '^\+ Add template$' 2000)
  if ($add67.Count) { & $clickEl $add67[0] }
  $added67 = [string](& $waitSince 'settings: templates = \[\{"name":"Template 1"\}\]' 2000)
  $n67 = & $typeInto67 '^Template 1: Name: Template 1$' 'tpl67'
  $sh67 = @(& $waitEl '^Template 1: shell: Default shell$' 2000)
  if ($sh67.Count) { & $clickEl $sh67[0] }
  $cmd67 = @(& $waitEl '^Template 1: shell: Command Prompt$' 2000)
  if ($cmd67.Count) { & $clickEl $cmd67[0] }
  Start-Sleep -Milliseconds 300
  $br67 = @(& $waitEl '^Template 1: Browse for a folder$' 2000)
  if ($br67.Count) { & $clickEl $br67[0] }
  $null = & $waitSince 'settings: browsed template 0' 2000
  $t67 = & $typeInto67 '^Template 1: Tab title \(blank = automatic\): $' 'T67'
  $c67 = & $typeInto67 '^Template 1: Run on open \(blank = nothing\): $' 'echo tpl-67-ran'
  Start-Sleep -Milliseconds 300
  $tpl67 = try { (Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json).templates } catch { $null }
  $tplOk = $tpl67 -and $tpl67.Count -eq 1 -and $tpl67[0].name -eq 'tpl67' -and $tpl67[0].shell -eq 'cmd' -and $tpl67[0].cwd -eq $proj67 -and $tpl67[0].title -eq 'T67' -and $tpl67[0].command -eq 'echo tpl-67-ran'
  $tplSaid = if ($tpl67) { $tpl67 | ConvertTo-Json -Compress } else { '' }
  # A workspace of it.
  Press 0x1B; Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, 'workspaces')
  $null = & $waitSince 'settings: search "workspaces" shows' 2000
  $addW = @(& $waitEl '^\+ Add workspace$' 2000)
  if ($addW.Count) { & $clickEl $addW[0] }
  $null = & $waitSince 'settings: templates = .*; workspaces = \[\{"name":"Workspace 1","templates":\[\]\}\]' 2000
  $w67 = & $typeInto67 '^Workspace 1: Templates, comma-separated: $' 'tpl67'
  $wsSet = [string](& $waitSince 'workspaces = \[\{"name":"Workspace 1","templates":\["tpl67"\]\}\]' 2000)
  Set-Clipboard -Value 'nothing-67'
  $copyW = @(& $waitEl '^Workspace 1: Copy cmd$' 2000)
  if ($copyW.Count) { & $clickEl $copyW[0] }
  $copiedW = @(& $waitEl '^Workspace 1: Copied!$' 1000).Count
  $clipW = Get-Clipboard -Raw
  $saveW = @(& $byName $script:hwnd '^Workspace 1: Save shortcut…$')
  if ($saveW.Count) { & $clickEl $saveW[0] }
  $savedW = [string](& $waitSince 'settings: shortcut .*: saved' 8000)
  $lnkArgs = if (Test-Path $lnk67) { (New-Object -ComObject WScript.Shell).CreateShortcut($lnk67).Arguments } else { '' }
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B
  $null = & $waitSince 'settings: closed' 2000
  # The + menu, and the template from it.
  $plus67 = @(& $waitEl '^New tab \(Ctrl\+Shift\+T\)' 2000)
  $mark = (Get-Content $trace).Count
  if ($plus67.Count) { & $clickEl $plus67[0] }
  $menu67 = [string](& $waitSince 'newtab menu: ' 2000)
  $item67 = @(& $waitEl '^tpl67$' 2000)
  if ($item67.Count) { & $clickEl $item67[0] }
  $opened67 = [string](& $waitSince 'new tab: template "tpl67"' 2000)
  $ran67 = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'tpl-67-ran' }).Count -ge 1 -and (Text $s) -match ([regex]::Escape($proj67) + '>') } 10000
  if ($env:CHK_DEBUG) { "DEBUG 67 screen: " + ((@($ran67.lines) | Where-Object { $_.Trim() }) -join ' | ') }
  $ran67 = $ran67 -and @($ran67.lines | Where-Object { $_ -eq 'tpl-67-ran' }).Count -ge 1
  $deadline = (Get-Date).AddSeconds(3); do { Start-Sleep -Milliseconds 200; $title67 = @(Tab-Names | Where-Object { $_ -eq 'T67' }).Count } until ($title67 -or (Get-Date) -gt $deadline)
  # ✕ each.
  $gear67 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear67.Count) { & $clickEl $gear67[0] }
  $null = & $waitSince 'settings: open' 3000
  [Chk.W]::Text($script:hwnd, 'templates')
  Start-Sleep -Milliseconds 500
  $delT = @(& $waitEl '^Remove template 1$' 2000)
  if ($delT.Count) { & $clickEl $delT[0] }
  Start-Sleep -Milliseconds 300
  Press 0x1B; Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, 'workspaces')
  Start-Sleep -Milliseconds 500
  $delW = @(& $waitEl '^Remove workspace 1$' 2000)
  if ($delW.Count) { & $clickEl $delW[0] }
  Start-Sleep -Milliseconds 300
  $left67 = Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  if (-not $added67 -or -not $tplOk) { Fail "templates: settings should add one and set its name, shell, folder, title and command ('$added67', $tplSaid)" }
  elseif (-not $wsSet -or -not $copiedW -or $clipW -notmatch '^".*\.exe" --workspace "Workspace 1"$' -or -not $savedW -or $lnkArgs -ne '--workspace "Workspace 1"') { Fail "workspaces: one should list the template, Copy cmd copy its command line and Save shortcut write the .lnk ('$wsSet', copied $copiedW, clip '$clipW', '$savedW', args '$lnkArgs')" }
  elseif ($menu67 -notmatch '"tpl67"' -or $menu67 -notmatch 'New elevated window…' -or -not $opened67 -or -not $ran67 -or -not $title67) { Fail "templates: the + menu should list it and open it with its folder, title and command ('$menu67', '$opened67', ran $([bool]$ran67), title $title67)" }
  elseif ($left67.PSObject.Properties.Name -contains 'templates' -or $left67.PSObject.Properties.Name -contains 'workspaces') { Fail "templates: ✕ should remove the template and the workspace ($($left67 | ConvertTo-Json -Compress))" }
  else { Pass "templates: settings makes one and a workspace of it, the + menu opens it with its folder, title and command, Copy cmd and Save shortcut work, and ✕ removes them" }
  }
  if (& $runs 68) {
  # 68. The status bar's lists, as the app's. Items: an item picked, moved
  # left, one added and removed, and the bar follows. Performance counters:
  # the browser lists the objects, picks Processor and _Total, a counter
  # picked makes the path, "Add to status bar" puts it there, its format
  # is changed and ✕ takes it off. Command items: one added, its label,
  # command and interval set (under 2 s is 2), its output on the bar.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0,"status_bar":true,"status_items":["clock","cpu"]}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $cfg68 = { try { Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json } catch { $null } }
  $items68 = { $c = & $cfg68; if ($c) { (@($c.status_items) -join ',') } else { '' } }
  $click68 = { param($pat, $ms = 2000) $el = @(& $waitEl $pat $ms); if ($el.Count) { & $clickEl $el[0]; Start-Sleep -Milliseconds 350; $true } else { $false } }
  $type68 = { param($pat, $text)
    if (-not (& $click68 $pat)) { return $false }
    foreach ($k in 1..40) { Press 0x08 }
    [Chk.W]::Text($script:hwnd, $text); Start-Sleep -Milliseconds 200; Press 0x0D; Start-Sleep -Milliseconds 400
    $true
  }
  $search68 = { param($q) Press 0x1B; Start-Sleep -Milliseconds 200; [Chk.W]::Text($script:hwnd, $q); Start-Sleep -Milliseconds 600 }
  $gear68 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear68.Count) { & $clickEl $gear68[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 400
  # Items.
  [Chk.W]::Text($script:hwnd, 'rearrange'); Start-Sleep -Milliseconds 600
  $null = & $click68 '^Item 2: CPU$'
  $null = & $click68 '^Item 2: Memory$'
  $picked68 = & $items68
  $null = & $click68 '^Item 2: Move left along the bar$'
  $moved68 = & $items68
  $null = & $click68 '^\+ Add item$'
  $added68 = & $items68
  $null = & $click68 '^Item 3: Remove from the bar$'
  $removed68 = & $items68
  $memX = @(& $byName $script:hwnd '^Memory: MEM ') | ForEach-Object { $_.Current.BoundingRectangle.X }
  $clockX = @(& $byName $script:hwnd '^Clock: ') | ForEach-Object { $_.Current.BoundingRectangle.X }
  $barOrder68 = $memX.Count -and $clockX.Count -and $memX[0] -lt $clockX[0]
  # Performance counters.
  & $search68 'pdh'
  $null = & $click68 '^Browse counters…$'
  $objs68 = [string](& $waitSince 'settings: counter browser: \d+ objects' 15000)
  $proc68 = [string](& $waitSince 'settings: counter browser: Processor has \d+ counters, \d+ instances; path "\\\\Processor\(_Total\)\\\\' 15000)
  Start-Sleep -Milliseconds 500
  $counters68 = @(& $byName $script:hwnd '^Counter: ')
  $want68 = if ($counters68.Count -ge 2) { $counters68[1].Current.Name -replace '^Counter: ', '' } else { '' }
  if ($counters68.Count -ge 2) { & $clickEl $counters68[1]; Start-Sleep -Milliseconds 400 }
  $path68 = "\Processor(_Total)\$want68"
  $pathEl68 = @(& $waitEl ('^Counter path: ' + [regex]::Escape($path68) + '$') 2000).Count
  $null = & $click68 '^Add to status bar$'
  Start-Sleep -Milliseconds 300
  $c = & $cfg68
  $perf68 = if ($c) { @($c.status_perf) } else { @() }
  $perfOk = $perf68.Count -eq 1 -and $perf68[0].path -eq $path68 -and $perf68[0].format -eq 'raw' -and (@($c.status_items) -contains $perf68[0].id)
  $short68 = if ($perf68.Count) { [string]$perf68[0].label } else { '?' }
  $onBar68 = @(& $waitEl ('^' + [regex]::Escape($short68) + ': ' + [regex]::Escape($short68) + ' ') 8000).Count
  $null = & $click68 '^Counter 1: format: Number$'
  $null = & $click68 '^Counter 1: format: Percent$'
  $fmt68 = [string](@((& $cfg68).status_perf)[0].format)
  $null = & $click68 '^Remove counter 1$'
  $c = & $cfg68
  $perfGone = $c -and -not ($c.PSObject.Properties.Name -contains 'status_perf') -and (@($c.status_items) -join ',') -eq 'mem,clock'
  # Command items.
  & $search68 'own timer'
  $null = & $click68 '^\+ Add command$'
  $cmdAdded = [string](@((& $cfg68).status_custom)[0].command)
  $null = & $type68 '^Command 1: Label: branch$' 'c68'
  $null = & $type68 '^Command 1: PowerShell command: git branch --show-current$' 'Write-Output chk68-out'
  $null = & $type68 '^Command 1: seconds: 10$' '1'
  $c = & $cfg68
  $cmd68 = if ($c) { @($c.status_custom) } else { @() }
  $cmdOk = $cmd68.Count -eq 1 -and $cmd68[0].label -eq 'c68' -and $cmd68[0].command -eq 'Write-Output chk68-out' -and $cmd68[0].interval_s -eq 2 -and (@($c.status_items) -contains $cmd68[0].id)
  $cmdBar = @(& $waitEl '^c68: c68 chk68-out$' 10000).Count
  $null = & $click68 '^Remove command 1$'
  $c = & $cfg68
  $cmdGone = $c -and -not ($c.PSObject.Properties.Name -contains 'status_custom') -and (@($c.status_items) -join ',') -eq 'mem,clock'
  Press 0x1B; Start-Sleep -Milliseconds 200; Press 0x1B; Start-Sleep -Milliseconds 300
  if ($picked68 -ne 'clock,mem' -or $moved68 -ne 'mem,clock' -or $added68 -ne 'mem,clock,shellpid' -or $removed68 -ne 'mem,clock' -or -not $barOrder68) { Fail "status items: pick, move, add and remove should change the bar ('$picked68', '$moved68', '$added68', '$removed68', bar order $barOrder68)" }
  elseif (-not $objs68 -or -not $proc68 -or -not $want68 -or -not $pathEl68 -or -not $perfOk -or -not $onBar68) { Fail "status counters: the browser should pick Processor and _Total, a counter make the path, and Add put it on the bar ('$objs68', '$proc68', '$want68', path shown $pathEl68, $(($perf68 | ConvertTo-Json -Compress)), on bar $onBar68)" }
  elseif ($fmt68 -ne 'pct' -or -not $perfGone) { Fail "status counters: the format should change and ✕ remove it from the bar too (format '$fmt68', $(& $cfg68 | ConvertTo-Json -Compress))" }
  elseif ($cmdAdded -ne 'git branch --show-current' -or -not $cmdOk -or -not $cmdBar -or -not $cmdGone) { Fail "status commands: one should be added, edited (2 s at least), run on the bar and removed ('$cmdAdded', $(($cmd68 | ConvertTo-Json -Compress)), bar $cmdBar, gone $cmdGone)" }
  else { Pass "status bar lists: items pick, move, add and remove; the counter browser adds a counter, its format changes and ✕ removes it; a command item is edited, runs on the bar and goes" }
  }
  if (& $runs 69) {
  # 69. Custom themes, as the app's editor: "+ New theme from current"
  # copies One Dark; its name, background and base are set; "Use" puts it
  # on the window, its colour too; a second copies the first (its base);
  # ✕ on the first keeps the second in use under its new key, and ✕ on the
  # last goes back to One Dark.
  Set-Config '{"default_shell":"auto","restore_prompt":false,"grace_minutes":0,"theme":"one-dark"}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1500
  $cfg69 = { try { Get-Content (Join-Path $state "config.json") -Raw | ConvertFrom-Json } catch { $null } }
  $click69 = { param($pat, $ms = 2000) $el = @(& $waitEl $pat $ms); if ($el.Count) { & $clickEl $el[0]; Start-Sleep -Milliseconds 400; $true } else { $false } }
  $type69 = { param($pat, $text)
    if (-not (& $click69 $pat)) { return $false }
    foreach ($k in 1..30) { Press 0x08 }
    [Chk.W]::Text($script:hwnd, $text); Start-Sleep -Milliseconds 200; Press 0x0D; Start-Sleep -Milliseconds 500
    $true
  }
  $gear69 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear69.Count) { & $clickEl $gear69[0] }
  $null = & $waitSince 'settings: open' 3000
  Start-Sleep -Milliseconds 400
  [Chk.W]::Text($script:hwnd, 'override background'); Start-Sleep -Milliseconds 700
  $null = & $click69 '^\+ New theme from current$'
  $c = & $cfg69
  $first69 = if ($c) { @($c.custom_themes) } else { @() }
  $copied69 = $first69.Count -eq 1 -and $first69[0].name -match '^My ' -and $first69[0].base -eq 'one-dark' -and $first69[0].bg -match '^#[0-9a-f]{6}$'
  $null = & $type69 '^Custom theme 1: Name: My ' 'ct69'
  $null = & $type69 '^Custom theme 1: Background color: #' '#123456'
  $null = & $click69 '^Custom theme 1: base: [^(]*$'
  $bases69 = @(& $byName $script:hwnd '^Custom theme 1: base: .*') | Where-Object { $_.Current.Name -notmatch '\(chosen\)$' -and $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button }
  # The chooser's entries come after the pill itself.
  $pick69 = if ($bases69.Count -ge 3) { $bases69[2] } else { $null }
  $pickName69 = if ($pick69) { $pick69.Current.Name -replace '^Custom theme 1: base: ', '' } else { '' }
  if ($pick69) { & $clickEl $pick69; Start-Sleep -Milliseconds 400 }
  $c = & $cfg69
  $set69 = $c -and @($c.custom_themes)[0].name -eq 'ct69' -and @($c.custom_themes)[0].bg -eq '#123456' -and @($c.custom_themes)[0].base -ne 'one-dark'
  $base69 = if ($c) { [string]@($c.custom_themes)[0].base } else { '' }
  $basePill69 = @(& $waitEl ('^Custom theme 1: base: ' + [regex]::Escape($pickName69) + '$') 1500).Count
  $mark = (Get-Content $trace).Count
  $null = & $click69 '^Custom theme 1: Use$'
  $used69 = [string](& $waitSince 'theme custom-0 \(ct69\).*colours #123456 ' 3000)
  $active69 = @(& $waitEl '^Custom theme 1: Active$' 1500).Count
  $null = & $click69 '^\+ New theme from current$'
  $c = & $cfg69
  $second69 = $c -and @($c.custom_themes).Count -eq 2 -and @($c.custom_themes)[1].name -eq 'My ct69' -and @($c.custom_themes)[1].base -eq $base69 -and @($c.custom_themes)[1].bg -eq '#123456'
  $null = & $click69 '^Custom theme 2: Use$'
  $null = & $click69 '^Remove custom theme 1$'
  $c = & $cfg69
  $shifted69 = $c -and $c.theme -eq 'custom-0' -and @($c.custom_themes).Count -eq 1 -and @($c.custom_themes)[0].name -eq 'My ct69'
  $mark = (Get-Content $trace).Count
  $null = & $click69 '^Remove custom theme 1$'
  $c = & $cfg69
  $back69 = $c -and $c.theme -eq 'one-dark' -and -not ($c.PSObject.Properties.Name -contains 'custom_themes')
  $backLine69 = [string](& $waitSince 'theme one-dark \(' 3000)
  Press 0x1B; Start-Sleep -Milliseconds 300
  if (-not $copied69 -or -not $set69 -or -not $basePill69) { Fail "custom themes: one should copy One Dark and take a name, background and base ($(($first69 | ConvertTo-Json -Compress)), then $(& $cfg69 | ConvertTo-Json -Compress -Depth 4), picked '$pickName69' shown $basePill69)" }
  elseif (-not $used69 -or -not $active69) { Fail "custom themes: Use should put it on the window with its colour ('$used69', active $active69)" }
  elseif (-not $second69) { Fail "custom themes: a second should copy the first, on its base ($(& $cfg69 | ConvertTo-Json -Compress -Depth 4))" }
  elseif (-not $shifted69 -or -not $back69 -or -not $backLine69) { Fail "custom themes: ✕ should keep the one in use under its new key, and the last ✕ go back to One Dark (shifted $shifted69, back $back69, '$backLine69')" }
  else { Pass "custom themes: made from the current theme, named, coloured and based; Use puts it on the window; ✕ keeps the one in use and the last goes back to One Dark" }
  }
  if (& $runs 70) {
  # 70. Backgrounds and fonts, as the app's. Aurora's lights are where its
  # CSS puts them (blue at the top left, teal along the bottom) and a plain
  # colour has neither; the Synth grid's lines are 42px apart; an http
  # picture is fetched and drawn; a font stack falls back to the first
  # family this machine has; Hermes' art wears its grain.
  Use-Chk70
  $px70 = { param($bmp, $fx, $fy) $c = $bmp.GetPixel([int]($bmp.Width * $fx), [int]($bmp.Height * $fy)); @($c.R, $c.G, $c.B) }
  $base70 = '"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_bar":false,"theme":"one-dark","bg_dim":0,"bg_transparency":100'
  # Aurora, and the plain colour.
  Set-Config "{$base70,`"bg_style`":`"aurora`"}"
  & $startWith @()
  $boot70 = [string](& $waitSince 'window open, tabs' 10000)
  Start-Sleep -Milliseconds 2500
  $auroraLine = [string](& $lastTrace '^\s*[\d.]+ms theme one-dark ')
  $bmp = [Chk70]::Client($script:hwnd)
  $tl70 = & $px70 $bmp 0.25 0.14; $bc70 = & $px70 $bmp 0.5 0.95
  $bmp.Dispose()
  Set-Config "{$base70,`"bg_style`":`"none`"}"
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 2500
  $bmp = [Chk70]::Client($script:hwnd)
  $tlNone = & $px70 $bmp 0.25 0.14
  $bmp.Dispose()
  $auroraOk = ($tl70[2] - $tl70[0]) -gt 30 -and ($bc70[1] - $bc70[0]) -gt 20 -and ($tlNone[2] - $tlNone[0]) -lt 20
  # The grid: a scanline's brighter columns, 42px apart at this DPI.
  Set-Config "{$base70,`"bg_style`":`"grid`"}"
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 2500
  $gridLine = [string](& $lastTrace '^\s*[\d.]+ms theme one-dark ')
  $bmp = [Chk70]::Client($script:hwnd)
  $y70 = [int]($bmp.Height * 0.6); $peaks70 = @()
  for ($x = 2; $x -lt $bmp.Width - 2; $x++) {
    $b = $bmp.GetPixel($x, $y70).B; $l = $bmp.GetPixel($x - 2, $y70).B; $r = $bmp.GetPixel($x + 2, $y70).B
    if ($b -gt $l + 8 -and $b -gt $r + 8) { $peaks70 += $x }
  }
  $bmp.Dispose()
  $scale70 = [Chk70]::GetDpiForWindow($script:hwnd) / 96.0
  $gaps70 = @(for ($i = 1; $i -lt $peaks70.Count; $i++) { $peaks70[$i] - $peaks70[$i - 1] })
  $want70 = 42 * $scale70
  $goodGaps70 = @($gaps70 | Where-Object { [math]::Abs($_ - $want70) -le 2 }).Count
  $gridOk = $peaks70.Count -ge 10 -and $goodGaps70 -ge ($gaps70.Count - 1)
  # An http picture: a red square from a listener here.
  $port70 = Get-Random -Minimum 41000 -Maximum 49000
  $png70 = Join-Path $Scratch "red70.png"
  $red = New-Object System.Drawing.Bitmap 64, 64
  $g = [System.Drawing.Graphics]::FromImage($red); $g.Clear([System.Drawing.Color]::FromArgb(255, 220, 20, 20)); $g.Dispose()
  $red.Save($png70, [System.Drawing.Imaging.ImageFormat]::Png); $red.Dispose()
  $serve70 = Start-ThreadJob -ArgumentList $port70, $png70 -ScriptBlock { param($port, $file)
    $l = [System.Net.HttpListener]::new(); $l.Prefixes.Add("http://localhost:$port/"); $l.Start()
    $deadline = (Get-Date).AddSeconds(40)
    while ((Get-Date) -lt $deadline) {
      $t = $l.GetContextAsync(); while (-not $t.Wait(500)) { if ((Get-Date) -gt $deadline) { break } }
      if (-not $t.IsCompleted) { break }
      $ctx = $t.Result; $bytes = [IO.File]::ReadAllBytes($file)
      $ctx.Response.ContentType = 'image/png'; $ctx.Response.OutputStream.Write($bytes, 0, $bytes.Length); $ctx.Response.Close()
    }
    $l.Stop()
  }
  Start-Sleep -Milliseconds 800
  Set-Config "{$base70,`"bg_style`":`"custom`",`"bg_image`":`"http://localhost:$port70/red70.png`"}"
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  $fetched70 = [string](& $waitSince "background: fetched http://localhost:$port70/red70.png" 15000)
  Start-Sleep -Milliseconds 3000
  $bmp = [Chk70]::Client($script:hwnd)
  $mid70 = & $px70 $bmp 0.5 0.6
  $bmp.Dispose()
  Stop-Job $serve70 -ErrorAction SilentlyContinue; Remove-Job $serve70 -Force -ErrorAction SilentlyContinue
  $httpOk = $fetched70 -and $mid70[0] -gt 180 -and $mid70[1] -lt 80
  # Fonts: a stack whose first family is not here falls back along it.
  $have70 = @((New-Object System.Drawing.Text.InstalledFontCollection).Families | ForEach-Object { $_.Name })
  $want70f = @('Cascadia Code', 'Cascadia Mono') | Where-Object { $have70 -contains $_ } | Select-Object -First 1
  if (-not $want70f) { $want70f = 'Consolas' }
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_bar":false,"theme":"dracula","font_family":"NoSuchFont70, Consolas, monospace"}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $fontLine = [string](& $lastTrace '^\s*[\d.]+ms theme dracula ')
  # Hermes' grain.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_bar":false,"theme":"hermes"}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $hermesLine = [string](& $lastTrace '^\s*[\d.]+ms theme hermes ')
  if ($auroraLine -notmatch 'preset aurora under 0\.00' -or -not $auroraOk) { Fail "backgrounds: Aurora should light the top left blue and the bottom teal, the plain colour neither ('$auroraLine', top left $($tl70 -join ','), bottom $($bc70 -join ','), plain $($tlNone -join ','))" }
  elseif ($gridLine -notmatch 'preset grid' -or -not $gridOk) { Fail "backgrounds: the Synth grid's lines should be $want70 px apart (peaks $($peaks70.Count), gaps $($gaps70 -join ','))" }
  elseif (-not $httpOk) { Fail "backgrounds: an http picture should be fetched and drawn ('$fetched70', middle $($mid70 -join ','))" }
  elseif ($fontLine -notmatch [regex]::Escape("font $want70f,") -or $fontLine -notmatch 'term font Consolas$') { Fail "fonts: a stack should fall back to the first family here (want theme font $want70f and term font Consolas: '$fontLine')" }
  elseif ($hermesLine -notmatch ', grain,') { Fail "backgrounds: Hermes' art should wear its grain ('$hermesLine')" }
  else { Pass "backgrounds: Aurora's lights where its CSS puts them, the grid's lines $want70 px apart, an http picture fetched and drawn, a font stack falling back to the first family here, and Hermes' grain" }
  }
  if (& $runs 71) {
  # 71. ui.log, as the app's "Log what this window does": Everything,
  # picked in Settings, writes what the window does to ui.log in the state
  # folder - but never what was typed (no key or text lines, no search, a
  # quoted string only as its length). Nothing writes nothing more. "Where
  # the logs are" names the folder and opens it.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0}'
  $uilog71 = Join-Path $state "ui.log"; Remove-Item $uilog71 -ErrorAction SilentlyContinue
  $env:GTPROTO_NO_OPEN = "1"
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 1200
  $gear71 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear71.Count) { & $clickEl $gear71[0] }
  $null = & $waitSince 'settings: open' 3000
  [Chk.W]::Text($script:hwnd, 'ui.log'); Start-Sleep -Milliseconds 600
  $where71 = @(& $waitEl ('^Logs: ' + [regex]::Escape($state) + '$') 2000).Count
  $mark = (Get-Content $trace).Count
  $open71 = @(& $waitEl '^Diagnostics: Open logs folder$' 2000)
  if ($open71.Count) { & $clickEl $open71[0] }
  $opened71 = [string](& $waitSince 'about: logs folder' 2000)
  $full71 = @(& $waitEl '^Log what this window does: Everything$' 2000)
  if ($full71.Count) { & $clickEl $full71[0] }
  $set71 = [string](& $waitSince 'settings: ui_log = "full"' 2000)
  Press 0x1B; Start-Sleep -Milliseconds 300; Press 0x1B; Start-Sleep -Milliseconds 400
  # Typing, and a menu: the typing must not reach ui.log.
  Type-Line 'echo uilog-71-secret'
  Start-Sleep -Milliseconds 800
  $plus71 = @(& $waitEl '^New tab \(Ctrl\+Shift\+T\)' 2000)
  if ($plus71.Count) { & $clickEl $plus71[0] }
  $null = & $waitSince 'newtab menu: ' 2000
  Press 0x1B; Start-Sleep -Milliseconds 600
  $log71 = if (Test-Path $uilog71) { Get-Content $uilog71 -Raw } else { '' }
  $menuSeen = $log71 -match 'newtab menu: \['
  $secretSeen = $log71 -match 'uilog-71-secret|secret' -or $log71 -match '(?m)^\S+ (key |text |keystroke)'
  $stamped = $log71 -match '(?m)^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3} '
  $redacted71 = $log71 -match 'newtab menu: \["\(\d+ chars\)"' -and $log71 -notmatch 'New tab — default shell'
  # Nothing: no more lines.
  $gear71 = @(& $waitEl '^Settings$' 3000 | Where-Object { $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button })
  if ($gear71.Count) { & $clickEl $gear71[0] }
  $null = & $waitSince 'settings: open' 3000
  [Chk.W]::Text($script:hwnd, 'ui.log'); Start-Sleep -Milliseconds 600
  $off71 = @(& $waitEl '^Log what this window does: Nothing$' 2000)
  if ($off71.Count) { & $clickEl $off71[0] }
  Start-Sleep -Milliseconds 400
  Press 0x1B; Start-Sleep -Milliseconds 300; Press 0x1B; Start-Sleep -Milliseconds 400
  $before71 = (Get-Item $uilog71 -ErrorAction SilentlyContinue).Length
  if ($plus71.Count) { $plus71 = @(& $waitEl '^New tab \(Ctrl\+Shift\+T\)' 2000); & $clickEl $plus71[0] }
  Start-Sleep -Milliseconds 600; Press 0x1B; Start-Sleep -Milliseconds 600
  $after71 = (Get-Item $uilog71 -ErrorAction SilentlyContinue).Length
  $env:GTPROTO_NO_OPEN = "1"
  if (-not $where71 -or -not $opened71) { Fail "ui.log: Where the logs are should name the folder and open it (shown $where71, '$opened71')" }
  elseif (-not $set71 -or -not $menuSeen -or -not $stamped) { Fail "ui.log: Everything should write what the window does, stamped ('$set71', menu $menuSeen, stamped $stamped)" }
  elseif ($secretSeen -or -not $redacted71) { Fail "ui.log: what was typed reached the log, or quoted text was kept whole (typed $secretSeen, redacted $redacted71)" }
  elseif ($after71 -ne $before71) { Fail "ui.log: Nothing should write nothing more ($before71 -> $after71 bytes)" }
  else { Pass "ui.log: Everything writes what the window does and nothing typed, Nothing writes nothing, and Where the logs are names and opens the folder" }
  }
  if (& $runs 72) {
  # 72. "Default shell", then the terminal's mouse, as xterm's. A program that asks for all
  # motion (1003, SGR) gets the middle button, a bare move, and a click with
  # Ctrl in its bits. Without it: Alt+drag selects a block, Shift+click
  # carries a selection on, Alt+click moves the cursor along the prompt, a
  # selection dragged past the top scrolls back, and Select all copies with
  # Copy on select on.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"copy_on_select":true}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  # "Default shell": the first tab is cmd, by its prompt (C:\...>, where
  # PowerShell's is PS C:\...>); the daemon's cmd prints no banner.
  $cmd72 = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^[A-Z]:\\[^>]*>$' }).Count -ge 1 } 8000
  $cmd72 = $cmd72 -and @($cmd72.lines | Where-Object { $_ -match '^[A-Z]:\\[^>]*>$' }).Count -ge 1
  # And a tab opened by hand, which is made another way.
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  $null = & $waitSince 'session \d+: first output' 8000
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^[A-Z]:\\[^>]*>$' }).Count -ge 1 } 6000
  $tab72 = $s -and @($s.lines | Where-Object { $_ -match '^[A-Z]:\\[^>]*>$' }).Count -ge 1
  Start-Sleep -Milliseconds 1500
  $tui72 = Join-Path $Scratch "wants-motion.ps1"
  Set-Content $tui72 @(
    'Add-Type ''using System;using System.Runtime.InteropServices;public static class K{[DllImport("kernel32.dll")]public static extern IntPtr GetStdHandle(int n);[DllImport("kernel32.dll")]public static extern bool GetConsoleMode(IntPtr h,out uint m);[DllImport("kernel32.dll")]public static extern bool SetConsoleMode(IntPtr h,uint m);}'''
    '$in = [K]::GetStdHandle(-10); $m = 0; [void][K]::GetConsoleMode($in, [ref]$m); [void][K]::SetConsoleMode($in, ($m -bor 0x200) -band -bnot 0x7)'
    '$out = [K]::GetStdHandle(-11); $o = 0; [void][K]::GetConsoleMode($out, [ref]$o); [void][K]::SetConsoleMode($out, $o -bor 0x4)'
    '[Console]::Out.Write("$([char]27)[?1003h$([char]27)[?1006h"); [Console]::Out.Flush()'
    'Start-Sleep 12'
    '[Console]::Out.Write("$([char]27)[?1006l$([char]27)[?1003l"); [Console]::Out.Flush()'
    # Its console modes put back as it found them, or cmd after it reads
    # arrow keys as the text of their escapes.
    '$Host.UI.RawUI.FlushInputBuffer(); [void][K]::SetConsoleMode($in, $m)'
  )
  $mark = (Get-Content $trace).Count
  [Chk.W]::Text($script:hwnd, "powershell -NoProfile -ExecutionPolicy Bypass -File `"$tui72`"`r")
  $on72 = [string](& $waitSince 'term: mouse reporting on' 10000)
  Start-Sleep -Milliseconds 600
  $s = Screen
  $a = CellXY $s 5 3; $b = CellXY $s 8 4; $c = CellXY $s 10 5
  $mark = (Get-Content $trace).Count
  [void][Chk.W]::PostMessage($script:hwnd, 0x207, [IntPtr]0x10, (LParam $a[0] $a[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x208, [IntPtr]0, (LParam $a[0] $a[1])); Start-Sleep -Milliseconds 200
  $mid72 = [string](& $waitSince 'term: report ESC\[<1;6;4M' 2000)
  $midUp72 = [string](& $since 'term: report ESC\[<1;6;4m')
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]0, (LParam $b[0] $b[1])); Start-Sleep -Milliseconds 200
  $move72 = [string](& $waitSince 'term: report ESC\[<35;9;5M' 2000)
  [Chk.W]::ModMsg($script:hwnd, 0x201, 0x9, $c[0], $c[1], @(0x11))
  [Chk.W]::ModMsg($script:hwnd, 0x202, 0x8, $c[0], $c[1], @(0x11))
  $ctrl72 = [string](& $waitSince 'term: report ESC\[<16;11;6M' 2000)
  $null = & $waitSince 'term: mouse reporting off' 20000
  Start-Sleep -Milliseconds 800
  # Selections, at a prompt.
  Type-Line 'cls'
  Start-Sleep -Milliseconds 600
  Type-Line 'echo AAAA1111& echo BBBB2222& echo CCCC3333'
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'CCCC3333' }).Count -ge 1 } 5000
  $rowA = [array]::IndexOf(@($s.lines), 'AAAA1111'); $rowC = [array]::IndexOf(@($s.lines), 'CCCC3333')
  $p1 = CellXY $s 4 $rowA 0.2; $p2 = CellXY $s 7 $rowC 0.8
  [Chk.W]::ModMsg($script:hwnd, 0x201, 1, $p1[0], $p1[1], @(0x12))
  [Chk.W]::ModMsg($script:hwnd, 0x200, 1, $p2[0], $p2[1], @(0x12))
  [Chk.W]::ModMsg($script:hwnd, 0x202, 0, $p2[0], $p2[1], @(0x12))
  Start-Sleep -Milliseconds 300
  $block72 = ([string](Screen).selection) -replace "`r", ''
  $q1 = CellXY $s 0 $rowA 0.2; $q2 = CellXY $s 3 $rowA 0.8; $q3 = CellXY $s 3 ($rowA + 1) 0.8
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $q1[0] $q1[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, (LParam $q2[0] $q2[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $q2[0] $q2[1])); Start-Sleep -Milliseconds 400
  [Chk.W]::ModMsg($script:hwnd, 0x201, 5, $q3[0], $q3[1], @(0x10))
  [Chk.W]::ModMsg($script:hwnd, 0x202, 4, $q3[0], $q3[1], @(0x10))
  Start-Sleep -Milliseconds 300
  $extended72 = ([string](Screen).selection) -replace "`r", ''
  # Alt+click on the prompt.
  [Chk.W]::Text($script:hwnd, 'echo xyzw')
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '>echo xyzw$' }).Count -ge 1 } 4000
  $prow = [array]::IndexOf(@($s.lines), (@($s.lines | Where-Object { $_ -match '>echo xyzw$' }) | Select-Object -Last 1))
  $xcol = ([string]$s.lines[$prow]).IndexOf('xyzw')
  $r = CellXY $s $xcol $prow 0.3
  $before72 = "$($s.cursor_at -join ',') row $prow"
  $mark = (Get-Content $trace).Count
  [Chk.W]::ModMsg($script:hwnd, 0x201, 1, $r[0], $r[1], @(0x12))
  [Chk.W]::ModMsg($script:hwnd, 0x202, 0, $r[0], $r[1], @(0x12))
  $altLine = [string](& $waitSince 'term: alt\+click moves the cursor -4 cells' 2000)
  $s = Wait-Screen { param($s) $s.cursor_at[0] -eq $xcol } 3000
  $s = Screen
  $cursor72 = $s.cursor_at[0]
  $after72 = "$($s.cursor_at -join ','), line '$($s.lines[$s.cursor_at[1]])', offset $($s.display_offset)"
  Press 0x1B; Start-Sleep -Milliseconds 300
  # Past the top: the view scrolls back while the selection is held there.
  Type-Line 'for /l %i in (1,1,150) do @echo line%i'
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'line150' }).Count -ge 1 } 8000
  $t1 = CellXY $s 2 8; $aboveY = [int]($s.origin_y - 3 * $s.cell_h)
  $mark = (Get-Content $trace).Count
  [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $t1[0] $t1[1])); Start-Sleep -Milliseconds 80
  [void][Chk.W]::PostMessage($script:hwnd, 0x200, [IntPtr]1, [IntPtr]((($aboveY -band 0xffff) -shl 16) -bor ($t1[0] -band 0xffff))); Start-Sleep -Milliseconds 1500
  $scrolled72 = [int](Screen).display_offset
  [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, [IntPtr]((($aboveY -band 0xffff) -shl 16) -bor ($t1[0] -band 0xffff))); Start-Sleep -Milliseconds 300
  $edge72 = [string](& $since 'term: selection scrolls past the edge')
  # Select all, with Copy on select on.
  Set-Clipboard -Value 'nothing-72'
  $s = Screen; $m = CellXY $s 6 6
  [void][Chk.W]::PostMessage($script:hwnd, 0x204, [IntPtr]2, (LParam $m[0] $m[1])); Start-Sleep -Milliseconds 40
  [void][Chk.W]::PostMessage($script:hwnd, 0x205, [IntPtr]0, (LParam $m[0] $m[1]))
  $all72 = @(& $waitEl '^Select all$' 2000)
  if ($all72.Count) { & $clickEl $all72[0] }
  Start-Sleep -Milliseconds 500
  $clip72 = [string](Get-Clipboard -Raw)
  if (-not $tab72) { Fail "Default shell: cmd was set and a new tab was not cmd: $(((Screen).lines | Where-Object { $_ } | Select-Object -First 3) -join ' | ')" }
  elseif (-not $cmd72) { Fail "Default shell: cmd was set and the first tab was not cmd: $(((Screen).lines | Where-Object { $_ } | Select-Object -First 3) -join ' | ')" }
  elseif (-not $on72 -or -not $mid72 -or -not $midUp72 -or -not $move72 -or -not $ctrl72) { Fail "mouse: a program with 1003 should get the middle button, a bare move and Ctrl's bit ('$mid72', '$midUp72', '$move72', '$ctrl72')" }
  elseif ($block72.Trim() -ne "1111`n2222`n3333") { Fail "mouse: Alt+drag should select a block, got '$($block72 -replace "`n", '\n')'" }
  elseif ($extended72 -notmatch '^AAAA1111\s*\nBBBB') { Fail "mouse: Shift+click should carry the selection on, got '$($extended72 -replace "`n", '\n')'" }
  elseif (-not $altLine -or $cursor72 -ne $xcol) { Fail "mouse: Alt+click should move the cursor along the prompt ('$altLine', cursor before $before72, after $after72, wanted $xcol)" }
  elseif (-not $edge72 -or $scrolled72 -lt 3) { Fail "mouse: a selection held past the top should scroll back ('$edge72', offset $scrolled72)" }
  elseif ($clip72 -notmatch 'line150') { Fail "mouse: Select all should copy with Copy on select on (clipboard '$($clip72.Substring(0, [Math]::Min(40, $clip72.Length)))')" }
  else { Pass "mouse: a program gets the middle button, motion and modifiers; Alt+drag selects a block, Shift+click extends, Alt+click moves the cursor, a drag past the top scrolls, Select all copies" }
  }
  if (& $runs 73) {
  # 73. Keys with modifiers, in xterm's forms as the app's xterm.js sends
  # them: Ctrl+Left is a word back in PSReadLine, Ctrl+Backspace deletes a
  # word, and Shift+Insert pastes, the console's own. In a new tab whose
  # Default shell, pwsh, is not installed here: it opens the daemon's own
  # choice, Windows PowerShell, rather than nothing.
  Set-Config '{"default_shell":"pwsh","restore_prompt":false,"grace_minutes":0}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T
  # Whether pwsh starts depends on the daemon's PATH, not this script's
  # (pwsh 7 puts its own folder on its children's): what must hold either
  # way is that a tab opens.
  $fell73 = [string](& $waitSince 'session \d+: first output' 8000)
  $null = Wait-Screen { param($s) (Text $s) -match 'PS [A-Z]:\\' } 10000
  Start-Sleep -Milliseconds 1500
  [Chk.W]::Text($script:hwnd, 'echo aaa73 bbb73 ccc73')
  Start-Sleep -Milliseconds 300
  Press 0x25 @(0x11)          # Ctrl+Left: to the start of ccc73
  Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, "X`r")
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^ccc73$|^Xccc73$' }).Count -ge 1 } 5000
  $word73 = @($s.lines | Where-Object { $_ -eq 'Xccc73' }).Count -ge 1
  $lines73a = (@($s.lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | '
  [Chk.W]::Text($script:hwnd, 'echo keep73 drop73')
  Start-Sleep -Milliseconds 300
  Press 0x08 @(0x11)          # Ctrl+Backspace
  Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, "`r")
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^keep73' }).Count -ge 1 } 5000
  Start-Sleep -Milliseconds 300; $s = Screen
  $back73 = @($s.lines | Where-Object { $_ -eq 'keep73' }).Count -ge 1 -and @($s.lines | Where-Object { $_ -match '^drop' }).Count -eq 0
  $lines73b = (@($s.lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | '
  Set-Clipboard -Value 'echo ins73-pasted'
  Press 0x2D @(0x10)          # Shift+Insert
  Start-Sleep -Milliseconds 400
  [Chk.W]::Text($script:hwnd, "`r")
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'ins73-pasted' }).Count -ge 1 } 5000
  $ins73 = @($s.lines | Where-Object { $_ -eq 'ins73-pasted' }).Count -ge 1
  if (-not $fell73) { Fail "Default shell: one that will not start should fall back to the daemon's own, and no tab opened: $(& $lastTrace 'default shell|new tab|tabs:')" }
  elseif (-not $word73) { Fail "keys: Ctrl+Left should go back a word: $lines73a" }
  elseif (-not $back73) { Fail "keys: Ctrl+Backspace should delete a word: $lines73b" }
  elseif (-not $ins73) { Fail "keys: Shift+Insert should paste: $((@((Screen).lines) | Where-Object { $_ } | Select-Object -Last 4) -join ' | ')" }
  else { Pass "keys: a Default shell that will not start falls back; Ctrl+Left goes back a word, Ctrl+Backspace deletes one, Shift+Insert pastes" }
  }
  if (& $runs 74) {
  # 74. The terminal as xterm.js draws and reports it. Bold red is the
  # bright red (One Dark's #ef7d85, not its #e06c75); a double-click takes
  # a Windows path with its :line whole; focus going to the find bar and
  # back is reported to ConPTY, which asks for it (1004); and Ctrl+Shift+A
  # on a tab that is not split types nothing.
  Use-Chk70
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_bar":false,"theme":"one-dark","bg_style":"none","line_height":1.6}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)    # a fresh tab
  $null = & $waitSince 'session \d+: first output' 8000
  Start-Sleep -Milliseconds 1500
  Type-Line 'cls'
  Start-Sleep -Milliseconds 500
  $bold74 = Join-Path $Scratch "bold74.ps1"
  Set-Content $bold74 '$e = [char]27; $b = [string][char]0x2588 * 6; $v = [string][char]0x2502; [Console]::Write("$e[1;31m$b$e[0m $e[31m$b$e[0m`n$v box74`n$v box74`n$v box74`n")'
  Type-Line "powershell -NoProfile -ExecutionPolicy Bypass -File `"$bold74`""
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^\u2588{6} \u2588{6}$' }).Count -ge 1 } 8000
  $rowB = [array]::IndexOf(@($s.lines), (@($s.lines | Where-Object { $_ -match '^\u2588{6} \u2588{6}$' }) | Select-Object -First 1))
  $bmp = [Chk70]::Client($script:hwnd)
  $pb = CellXY $s 2 $rowB; $pn = CellXY $s 9 $rowB
  $cb = $bmp.GetPixel($pb[0], $pb[1]); $cn = $bmp.GetPixel($pn[0], $pn[1]); $bmp.Dispose()
  $boldRgb = '{0:x2}{1:x2}{2:x2}' -f $cb.R, $cb.G, $cb.B; $plainRgb = '{0:x2}{1:x2}{2:x2}' -f $cn.R, $cn.G, $cn.B
  # A column of box lines meets across the row's edge: some pixel across
  # the first cell, on the line between two rows, is the line's colour,
  # not the background's.
  $rowV = [array]::IndexOf(@($s.lines), (@($s.lines | Where-Object { $_ -match '^\u2502 box74$' }) | Select-Object -First 1))
  $joined74 = $false; $gapAt74 = ''
  if ($rowV -ge 0) {
    $bmp = [Chk70]::Client($script:hwnd)
    $edgeY = [int]($s.origin_y + ($rowV + 1) * $s.cell_h)
    $bgPx = $bmp.GetPixel([int]($s.origin_x + 60 * $s.cell_w), $edgeY)
    foreach ($dy in -1, 0, 1) {
      $hit = $false
      for ($xx = [int]$s.origin_x; $xx -lt [int]($s.origin_x + $s.cell_w); $xx++) {
        $p = $bmp.GetPixel($xx, $edgeY + $dy)
        if ([Math]::Abs($p.R - $bgPx.R) + [Math]::Abs($p.G - $bgPx.G) + [Math]::Abs($p.B - $bgPx.B) -gt 90) { $hit = $true; break }
      }
      if (-not $hit) { $gapAt74 += " $dy" }
    }
    $joined74 = -not $gapAt74
    $bmp.Dispose()
  }
  # A double-click on a path with its line.
  Type-Line 'echo C:\gt74\a.txt:12 tail74'
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -eq 'C:\gt74\a.txt:12 tail74' }).Count -ge 1 } 5000
  $rowP = [array]::IndexOf(@($s.lines), 'C:\gt74\a.txt:12 tail74')
  $dc = CellXY $s 4 $rowP
  foreach ($k in 1..2) { [void][Chk.W]::PostMessage($script:hwnd, 0x201, [IntPtr]1, (LParam $dc[0] $dc[1])); Start-Sleep -Milliseconds 30; [void][Chk.W]::PostMessage($script:hwnd, 0x202, [IntPtr]0, (LParam $dc[0] $dc[1])); Start-Sleep -Milliseconds 60 }
  Start-Sleep -Milliseconds 300
  $word74 = [string](Screen).selection
  Press 0x1B; Start-Sleep -Milliseconds 200
  # Focus out to the settings page, and back: this tab's shell is new, so
  # its ConPTY's request for focus reports (?1004h) was not replayed away.
  $mark = (Get-Content $trace).Count
  $gear74 = @(& $waitEl '^Settings$')
  if ($gear74.Count) { & $clickEl $gear74[0] }
  $out74 = [string](& $waitSince 'term: focus out reported' 3000)
  Press 0x1B; Start-Sleep -Milliseconds 300
  $in74 = [string](& $waitSince 'term: focus in reported' 3000)
  if (-not $out74) { $out74Why = & $lastTrace 'term: focus' }
  # Ctrl+Shift+A, not split.
  [Chk.W]::Text($script:hwnd, 'echo a74')
  $mark = (Get-Content $trace).Count
  Press 0x41 @(0x11, 0x10)
  Start-Sleep -Milliseconds 300
  $taken74 = [string](& $since 'keys: Ctrl\+Shift\+A with no split, taken')
  Start-Sleep -Milliseconds 200
  [Chk.W]::Text($script:hwnd, "`r")
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match '^a74' }).Count -ge 1 } 5000
  $a74 = @(@($s.lines | Where-Object { $_ -match '^a74' }) | Select-Object -Last 1)[0]
  if ($rowB -lt 0 -or $boldRgb -eq $plainRgb) { Fail "bold: bold red should be the bright red, both drew #$boldRgb (plain #$plainRgb)" }
  elseif (-not $joined74) { Fail "box lines: a column of \u2502 should meet across rows, gaps at row edge$gapAt74 (row $rowV)" }
  elseif ($word74 -ne 'C:\gt74\a.txt:12') { Fail "double-click: should take the path and its line whole, took '$word74'" }
  elseif (-not $out74 -or -not $in74) { Fail "focus: ConPTY asked for focus reports and got out '$out74', in '$in74' (last: $out74Why)" }
  elseif (-not $taken74 -or $a74 -ne 'a74') { Fail "Ctrl+Shift+A on an unsplit tab should type nothing, the line was '$a74', taken '$taken74'" }
  else { Pass "terminal: bold red is bright (#$boldRgb, plain #$plainRgb), box lines meet across rows, a double-click takes a path:line whole, focus is reported, Ctrl+Shift+A unsplit types nothing" }
  }
  if (& $runs 75) {
  # 75. Shapes and symbols as the app's xterm.js draws them, read off the
  # window's pixels in One Dark. A black block is black: box, block and
  # Powerline glyphs are left out of the contrast rule (xterm.js treats
  # them as background colour), where a letter in black would be lifted to
  # grey. The light shade is xterm.js's dot pattern, some pixels the
  # colour and most the background, not a flat tint. And a symbol that is
  # text by default (a red warning sign) is drawn in its colour, as the
  # webview draws it, not as a colour emoji.
  Use-Chk70
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"status_bar":false,"theme":"one-dark","bg_style":"none","line_height":1.6,"font_size":20}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)
  $null = & $waitSince 'session \d+: first output' 8000
  Start-Sleep -Milliseconds 1500
  Type-Line 'cls'
  Start-Sleep -Milliseconds 500
  $draw75 = Join-Path $Scratch "draw75.ps1"
  Set-Content $draw75 '[Console]::OutputEncoding = [Text.Encoding]::UTF8; $e = [char]27; [Console]::Write("$e[30m" + ([string][char]0x2588 * 6) + "$e[0m blk75`n$e[97m" + ([string][char]0x2591 * 6) + "$e[0m shd75`n$e[31m" + ([string][char]0x26A0 + " ") * 6 + "$e[0m chk75`n")'
  Type-Line "powershell -NoProfile -ExecutionPolicy Bypass -File `"$draw75`""
  $s = Wait-Screen { param($s) @($s.lines | Where-Object { $_ -match 'chk75$' }).Count -ge 1 } 8000
  $rowOf = { param($pat) [array]::IndexOf(@($s.lines), (@($s.lines | Where-Object { $_ -match $pat }) | Select-Object -First 1)) }
  $rowK = & $rowOf 'blk75$'; $rowS = & $rowOf 'shd75$'; $rowC = & $rowOf '^\u26A0 .*chk75$'
  $bmp = [Chk70]::Client($script:hwnd)
  $bg75 = $bmp.GetPixel([int]($s.origin_x + 70 * $s.cell_w), [int]($s.origin_y + ($rowK + 0.5) * $s.cell_h))
  $diff = { param($a, $b) [Math]::Abs($a.R - $b.R) + [Math]::Abs($a.G - $b.G) + [Math]::Abs($a.B - $b.B) }
  # The black block, in the middle of its second cell.
  $kp = CellXY $s 1 $rowK; $k75 = $bmp.GetPixel($kp[0], $kp[1])
  $black75 = '{0:x2}{1:x2}{2:x2}' -f $k75.R, $k75.G, $k75.B
  $dark75 = [Math]::Max($k75.R, [Math]::Max($k75.G, $k75.B)) -lt 0x50
  # Every pixel of the shade's third cell: bright ones and background ones.
  $x0 = [int]($s.origin_x + 2 * $s.cell_w); $y0 = [int]($s.origin_y + $rowS * $s.cell_h)
  $lit75 = 0; $plain75 = 0; $all75 = 0
  for ($yy = $y0 + 1; $yy -lt [int]($y0 + $s.cell_h) - 1; $yy++) {
    for ($xx = $x0 + 1; $xx -lt [int]($x0 + $s.cell_w) - 1; $xx++) {
      $p = $bmp.GetPixel($xx, $yy); $all75++
      if ([Math]::Min($p.R, [Math]::Min($p.G, $p.B)) -gt 0xb0) { $lit75++ }
      elseif ((& $diff $p $bg75) -lt 24) { $plain75++ }
    }
  }
  $dots75 = $lit75 -gt 0 -and $plain75 * 2 -gt $all75
  # The warning signs: of the pixels that are not background, how many
  # are red - One Dark's red, not the colour emoji's orange-yellow, whose
  # green is most of its red.
  $red75 = 0; $ink75 = 0
  $x0 = [int]$s.origin_x; $y0 = [int]($s.origin_y + $rowC * $s.cell_h)
  for ($yy = $y0; $yy -lt [int]($y0 + $s.cell_h); $yy++) {
    for ($xx = $x0; $xx -lt [int]($x0 + 12 * $s.cell_w); $xx++) {
      $p = $bmp.GetPixel($xx, $yy)
      if ((& $diff $p $bg75) -gt 60) { $ink75++; if ($p.G -lt $p.R * 0.6 -and $p.B -lt $p.R * 0.7) { $red75++ } }
    }
  }
  # The row as drawn, kept beside the log for a run read later.
  try { $crop = $bmp.Clone([Drawing.Rectangle]::new([int]$s.origin_x, [int]($s.origin_y + $rowC * $s.cell_h), [int](14 * $s.cell_w), [int]$s.cell_h), $bmp.PixelFormat); $crop.Save((Join-Path $Scratch 'symbols75.png')); $crop.Dispose() } catch {}
  $bmp.Dispose()
  $redShare75 = if ($ink75) { [Math]::Round($red75 / $ink75, 2) } else { 0 }
  if ($rowK -lt 0 -or -not $dark75) { Fail "shapes: a black block should stay black, as xterm.js leaves blocks out of the contrast rule; drew #$black75 (row $rowK)" }
  elseif ($rowS -lt 0 -or -not $dots75) { Fail "shades: the light shade should be dots on the background, got $lit75 lit and $plain75 background of $all75 pixels (row $rowS)" }
  elseif ($rowC -lt 0 -or $ink75 -lt 20 -or $redShare75 -lt 0.6) { Fail "symbols: a red warning sign should be drawn red, as text, not a yellow emoji; $red75 of $ink75 inked pixels were red (row $rowC)" }
  else { Pass "drawing: a black block stays black (#$black75), the light shade is dots ($lit75 lit of $all75), a red warning sign is red text ($red75 of $ink75)" }
  }
  if (& $runs 76) {
  # 76. Agent status (docs/agent-status.md), as the app's tab badge: the
  # daemon's report reaches the tab within a second, saying why ("Claude
  # needs permission for Bash"); a finish in the tab in front of you is
  # seen at once and clears; and with the setting off there is no mark.
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"agent_status":true}'
  & $startWith @()
  $null = & $waitSince 'window open, tabs' 10000
  Start-Sleep -Milliseconds 800
  $mark = (Get-Content $trace).Count
  Press 0x54 @(0x11, 0x10)    # Ctrl+Shift+T: the tab in front is this new one
  $sid76 = ([string](& $waitSince 'session \d+: first output' 8000)) -replace '^.*session (\d+): first output.*$', '$1'
  Start-Sleep -Milliseconds 600
  $null = Send-Daemon ('{"cmd":"report","id":' + $sid76 + ',"agent":"claude","state":"blocked","message":"needs permission for Bash"}')
  $t76 = [Diagnostics.Stopwatch]::StartNew()
  do { Start-Sleep -Milliseconds 50; $b76 = @(& $byName $script:hwnd '^Claude needs permission for Bash$') } until ($b76.Count -or $t76.ElapsedMilliseconds -gt 3000)
  $ms76 = $t76.ElapsedMilliseconds
  $mark = (Get-Content $trace).Count
  $null = Send-Daemon ('{"cmd":"report","id":' + $sid76 + ',"agent":"claude","state":"done"}')
  $seen76 = [string](& $waitSince "agent: $sid76 seen" 3000)
  $idle76 = [string](& $waitSince "agent: $sid76 idle" 3000)
  Start-Sleep -Milliseconds 300
  $left76 = @(& $byName $script:hwnd '^Claude (finished|needs permission for Bash)$').Count
  Set-Config '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"agent_status":false}'
  $mark = (Get-Content $trace).Count
  $null = Send-Daemon ('{"cmd":"report","id":' + $sid76 + ',"agent":"claude","state":"working"}')
  $work76 = [string](& $waitSince "agent: $sid76 working" 3000)
  Start-Sleep -Milliseconds 500
  $off76 = @(& $byName $script:hwnd '^Claude is working$').Count
  if (-not $sid76 -or $sid76 -notmatch '^\d+$') { Fail "agent status: no session for the new tab: $(& $lastTrace 'session|tabs')" }
  elseif (-not $b76.Count) { Fail "agent status: a blocked report should mark the tab 'Claude needs permission for Bash' within a second; nothing after $ms76 ms: $(& $lastTrace 'agent')" }
  elseif ($ms76 -gt 1000) { Fail "agent status: the blocked mark took $ms76 ms, not under a second" }
  elseif (-not $seen76 -or -not $idle76) { Fail "agent status: a finish in the tab in front should be seen at once and come back idle (seen: '$seen76', idle: '$idle76')" }
  elseif ($left76) { Fail "agent status: the mark should clear once seen; $left76 still there" }
  elseif (-not $work76) { Fail "agent status: the working report never arrived: $(& $lastTrace 'agent')" }
  elseif ($off76) { Fail "agent status: with the setting off, the tab should carry no mark" }
  else { Pass "agent status: blocked marks the tab in $ms76 ms saying why, a finish in front is seen and clears, and off shows nothing" }
  }
} catch {
  # Where a check broke, not only what: the line, for a run read later.
  Write-Host "ERROR at check.ps1:$($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
  Write-Host "ERROR stack: $($_.ScriptStackTrace -replace '\r?\n', ' <- ')"
  throw
} finally {
  foreach ($id in $started) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
  if ($null -ne $savedClip) { Set-Clipboard -Value $savedClip }
}
if ($failed) { Write-Host "`n$failed check(s) failed" -ForegroundColor Red; exit 1 }
Write-Host "`nall prototype checks passed" -ForegroundColor Green
