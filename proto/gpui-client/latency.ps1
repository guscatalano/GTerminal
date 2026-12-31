# Keypress-to-screen latency: the WebView2 window against the GPUI prototype.
#
#   pwsh proto/gpui-client/latency.ps1 -App <gterminal.exe> -Proto <proto.exe> [-Samples 100]
#
# Each sample posts a key to the client's window and times how long until
# the typed character is on the screen - read back from the desktop as
# DWM composed it, so it is what a person sees, not when the app thinks it
# drew. Then it erases the character and waits for the screen to return.
# The whole path is in it: key handling, the write to the daemon, cmd's
# echo through the pty, the daemon, the client's parse and paint, and the
# compositor.
#
# Safe to run beside other work: keys are posted to the client's own
# window handle (PostMessage), never injected into whatever has focus, so
# they cannot land anywhere else. The window is put on top without being
# activated, so it is visible to read back but does not take focus.
#
# Isolated like bench.ps1: its own LOCALAPPDATA and WebView2 profile, and
# it stops only the processes it started.
param(
  [Parameter(Mandatory)] [string] $App,
  [Parameter(Mandatory)] [string] $Proto,
  [int] $Samples = 100,
  # Type while another tab prints without pause.
  [switch] $Load,
  [string] $Scratch = (Join-Path $env:TEMP "gterm-latency-$PID")
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Lat -Name Win -ReferencedAssemblies System.Drawing, System.Drawing.Common, System.Drawing.Primitives, System.Private.Windows.GdiPlus, System.Private.Windows.Core, System.Collections, System.Console, System.Threading.Thread -MemberDefinition @'
[DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr v);
// Real pixels: without this the coordinates are scaled and the read-back
// looks at the wrong part of the screen.
public static void DpiAware() { SetProcessDpiAwarenessContext(new IntPtr(-4)); }
[DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
delegate bool EnumProc(IntPtr h, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr p, EnumProc f, IntPtr l);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int hh, uint f);
[DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
[DllImport("user32.dll")] static extern uint MapVirtualKey(uint c, uint t);
public struct RECT { public int L, T, R, B; }
public static int[] Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new[] { r.L, r.T, r.R - r.L, r.B - r.T }; }
public static IntPtr Biggest(int pid) {
  IntPtr best = IntPtr.Zero; long area = 0;
  EnumWindows((h, l) => {
    uint p; GetWindowThreadProcessId(h, out p);
    if (p == pid && IsWindowVisible(h)) {
      RECT r; GetWindowRect(h, out r);
      long a = (long)(r.R - r.L) * (r.B - r.T);
      if (a > area && r.R - r.L > 200) { area = a; best = h; }
    }
    return true;
  }, IntPtr.Zero);
  return best;
}
public static string Class(IntPtr h) { var s = new System.Text.StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
// The window and every window inside it: which one reads keys differs by
// client (WebView2 reads them in a child of its host).
public static IntPtr[] Family(IntPtr top) {
  var all = new System.Collections.Generic.List<IntPtr> { top };
  EnumChildWindows(top, (h, l) => { all.Add(h); return true; }, IntPtr.Zero);
  return all.ToArray();
}
// A key press as the window would get it from the keyboard: down and up.
// The client's own message loop turns the down into the character.
public static void Key(IntPtr h, uint vk) {
  uint scan = MapVirtualKey(vk, 0);
  PostMessage(h, 0x0100, new IntPtr(vk), new IntPtr(1 | (scan << 16)));
  PostMessage(h, 0x0101, new IntPtr(vk), new IntPtr(unchecked((int)(1 | (scan << 16) | 0xC0000000u))));
}
static System.Drawing.Bitmap bmp; static System.Drawing.Graphics g;
// The pixels of a screen rectangle as DWM composed them.
public static int[] Grab(int x, int y, int w, int h) {
  if (bmp == null || bmp.Width != w || bmp.Height != h) {
    if (g != null) g.Dispose(); if (bmp != null) bmp.Dispose();
    bmp = new System.Drawing.Bitmap(w, h, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
    g = System.Drawing.Graphics.FromImage(bmp);
  }
  g.CopyFromScreen(x, y, 0, 0, new System.Drawing.Size(w, h));
  var d = bmp.LockBits(new System.Drawing.Rectangle(0, 0, w, h), System.Drawing.Imaging.ImageLockMode.ReadOnly, bmp.PixelFormat);
  var px = new int[w * h];
  for (int row = 0; row < h; row++) Marshal.Copy(d.Scan0 + row * d.Stride, px, row * w, w);
  bmp.UnlockBits(d);
  return px;
}
public static bool Same(int[] a, int[] b) {
  if (a.Length != b.Length) return false;
  for (int i = 0; i < a.Length; i++) if (a[i] != b[i]) return false;
  return true;
}
// Bounding box of what differs, or null.
public static int[] Box(int[] a, int[] b, int w) {
  int x0 = int.MaxValue, y0 = int.MaxValue, x1 = -1, y1 = -1;
  for (int i = 0; i < a.Length; i++) if (a[i] != b[i]) {
    int x = i % w, y = i / w;
    if (x < x0) x0 = x; if (y < y0) y0 = y; if (x > x1) x1 = x; if (y > y1) y1 = y;
  }
  return x1 < 0 ? null : new[] { x0, y0, x1 - x0 + 1, y1 - y0 + 1 };
}
// Post a key to h and wait until the rectangle differs from before. ms, or
// -1 if nothing changed within the timeout.
public static double Change(IntPtr h, uint vk, int x, int y, int w, int hh, int timeoutMs, int[] before) {
  var sw = System.Diagnostics.Stopwatch.StartNew();
  Key(h, vk);
  while (sw.ElapsedMilliseconds < timeoutMs) {
    if (!Same(Grab(x, y, w, hh), before)) return sw.Elapsed.TotalMilliseconds;
  }
  return -1;
}
// Wait until the rectangle is back to `want`; true if it got there.
public static bool Until(int[] want, int x, int y, int w, int h, int timeoutMs) {
  var sw = System.Diagnostics.Stopwatch.StartNew();
  while (sw.ElapsedMilliseconds < timeoutMs) { if (Same(Grab(x, y, w, h), want)) return true; System.Threading.Thread.Sleep(2); }
  return false;
}
'@
[Lat.Win]::DpiAware()

$App = (Resolve-Path $App).Path
$Proto = (Resolve-Path $Proto).Path
New-Item -ItemType Directory -Force $Scratch | Out-Null
$state = Join-Path $Scratch "GTerminal"
$env:LOCALAPPDATA = $Scratch
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $Scratch "webview2"
$env:GTERMINAL_ALLOW_MULTI = "1"
$VK_X = 0x58; $VK_BACK = 0x08

function Send-Daemon([string] $json) {
  $port = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
  $tok = (Get-Content (Join-Path $state "daemon.token") -Raw).Trim()
  $c = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $port)
  try {
    $w = [System.IO.StreamWriter]::new($c.GetStream()); $w.NewLine = "`n"; $w.AutoFlush = $true
    $r = [System.IO.StreamReader]::new($c.GetStream())
    $w.WriteLine("{`"token`":`"$tok`"}"); $w.WriteLine($json); $r.ReadLine() | ConvertFrom-Json
  } finally { $c.Close() }
}

function Get-Tree([int] $root) {
  $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId
  $ids = [System.Collections.Generic.HashSet[int]]::new(); [void]$ids.Add($root)
  do {
    $grew = $false
    foreach ($p in $all) { if ($ids.Contains([int]$p.ParentProcessId) -and $ids.Add([int]$p.ProcessId)) { $grew = $true } }
  } while ($grew)
  @($ids)
}

# Median and percentiles of what was measured.
function Summarize([double[]] $v) {
  $s = @($v | Sort-Object)
  $at = { param($q) $s[[math]::Min($s.Count - 1, [int][math]::Floor($q * $s.Count))] }
  [pscustomobject]@{
    n = $s.Count; min = [math]::Round($s[0], 1); median = [math]::Round((& $at 0.5), 1)
    p95 = [math]::Round((& $at 0.95), 1); max = [math]::Round($s[-1], 1)
    mean = [math]::Round(($s | Measure-Object -Average).Average, 1)
  }
}

$results = [ordered]@{}
foreach ($pair in @(@("WebView2 (Tauri)", $App), @("GPUI proto", $Proto))) {
  $name, $exe = $pair
  Write-Host "`n== $name" -ForegroundColor Cyan
  Remove-Item $state -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force $state | Out-Null
  # No blinking cursor: a blink would read as the character arriving.
  Set-Content (Join-Path $state "config.json") '{"default_shell":"cmd","restore_prompt":false,"grace_minutes":0,"cursor_blink":false}'
  $d = Start-Process -FilePath $App -ArgumentList "--daemon" -WindowStyle Hidden -PassThru
  foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; if (Test-Path (Join-Path $state "daemon.port")) { break } }
  Start-Sleep -Milliseconds 300
  # Under load the client gets two sessions to adopt as tabs; otherwise it
  # makes its own one.
  $sessionIds = @()
  if ($Load) { $sessionIds = @(foreach ($n in 1..2) { (Send-Daemon '{"cmd":"create","cols":120,"rows":32,"shell":"cmd"}').id }) }
  $p = Start-Process -FilePath $exe -PassThru
  $tree = @()
  try {
    $h = [IntPtr]::Zero
    foreach ($i in 1..200) { Start-Sleep -Milliseconds 100; $h = [Lat.Win]::Biggest($p.Id); if ($h -ne [IntPtr]::Zero) { break } }
    if ($h -eq [IntPtr]::Zero) { throw "$name showed no window" }
    # On top so the screen shows it, not activated so it takes no focus.
    [void][Lat.Win]::SetWindowPos($h, [IntPtr](-1), 120, 120, 1400, 900, 0x0010)
    Start-Sleep -Seconds 6
    $x, $y, $w, $hh = [Lat.Win]::Rect($h)
    # Inside the window only. Its rectangle includes the invisible resize
    # borders, and through those the window behind it shows - which, when
    # that is a busy terminal, passed for the echo.
    $x += 20; $y += 20; $w -= 40; $hh -= 40
    # Done starting means nothing on it has changed for a second: adopted
    # tabs draw their prompts some time after the window is up.
    $calm = $false; $last = [Lat.Win]::Grab($x, $y, $w, $hh)
    for ($t = 0; $t -lt 40 -and -not $calm; $t++) {
      Start-Sleep -Milliseconds 1000
      $now = [Lat.Win]::Grab($x, $y, $w, $hh); $calm = [Lat.Win]::Same($last, $now); $last = $now
    }

    # Which window reads keys, and where the character lands: post one to
    # each window in the family until the screen changes.
    $target = [IntPtr]::Zero; $box = $null
    # Only a change the size of a cell or two counts: the window has other
    # things that move on their own (the status strip at the bottom of the
    # WebView2 window), and one of those once passed for the echo.
    foreach ($cand in @(1..3 | ForEach-Object { [Lat.Win]::Family($h) })) {
      $before = [Lat.Win]::Grab($x, $y, $w, $hh)
      Start-Sleep -Milliseconds 300
      if (-not [Lat.Win]::Same($before, [Lat.Win]::Grab($x, $y, $w, $hh))) { $before = [Lat.Win]::Grab($x, $y, $w, $hh) }
      [Lat.Win]::Key($cand, $VK_X); Start-Sleep -Milliseconds 800
      $box = [Lat.Win]::Box($before, [Lat.Win]::Grab($x, $y, $w, $hh), $w)
      $desc = if ($box) { "$($box[2])x$($box[3]) at $($box[0]),$($box[1])" } else { "nothing" }
      Write-Host "  tried $([Lat.Win]::Class($cand)): $desc"
      if (-not $box -or $box[2] -gt 120 -or $box[3] -gt 100 -or $box[3] -lt 20) { continue }
      [Lat.Win]::Key($cand, $VK_BACK); Start-Sleep -Milliseconds 400
      $target = $cand
      Write-Host "  keys go to $([Lat.Win]::Class($cand)); the character changed a $($box[2])x$($box[3]) box at $($box[0]),$($box[1])"
      break
    }
    if ($target -eq [IntPtr]::Zero) { throw "$name took no key from any of its windows" }
    # Read back only around the cursor: smaller is faster to read, and
    # nothing else on the window can be mistaken for the echo.
    $pad = 8
    $rx = $x + [math]::Max(0, $box[0] - $pad); $ry = $y + [math]::Max(0, $box[1] - $pad)
    $rw = $box[2] + 2 * $pad; $rh = $box[3] + 2 * $pad

    if ($Load) {
      # Flood a tab that is not on screen, the way a build runs in another
      # tab while you type in this one. Which tab is hidden is found by
      # looking: flood one, and if the window moves, it was the visible one -
      # stop it, clear it, and flood the other.
      #
      # Twice this looked at a flooding tab and saw it still. cmd expands
      # %random% and %time% once for the whole loop, so every line was the
      # same; and with a counter, only the number at the start of the line
      # changes, so the cursor's corner alone shows the same letters on
      # every line. Hence a counter, and the text compared from the left edge: ten rows down
      # from the prompt, wide enough for the numbers, and clear of the tab strip
      # and status bar, which show activity in a busy tab that is not on screen.
      $tx = $x; $ty = $y + $box[1]; $tw = [math]::Min($w, $box[0] + 200); $th = [math]::Min($hh - $box[1] - 60, 10 * $box[3])
      $flood = 'for /L %i in (1,1,2000000000) do @echo %i the quick brown fox jumps over the lazy dog\r'
      $hidden = $null
      foreach ($sid in $sessionIds) {
        $null = Send-Daemon "{`"cmd`":`"send`",`"id`":$sid,`"data`":`"$flood`"}"
        Start-Sleep -Milliseconds 1500
        $a = [Lat.Win]::Grab($tx, $ty, $tw, $th); Start-Sleep -Milliseconds 300
        if ([Lat.Win]::Same($a, [Lat.Win]::Grab($tx, $ty, $tw, $th))) { $hidden = $sid; break }
        $null = Send-Daemon "{`"cmd`":`"send`",`"id`":$sid,`"data`":`"\u0003`"}"
        Start-Sleep -Milliseconds 800
        $null = Send-Daemon "{`"cmd`":`"send`",`"id`":$sid,`"data`":`"cls\r`"}"
        Start-Sleep -Milliseconds 1500
      }
      if ($null -eq $hidden) { throw "${name}: could not find a tab that is not on screen" }
      Write-Host "  flooding session $hidden in a hidden tab"
      Start-Sleep -Seconds 2
    }

    # The client's CPU over the samples: under load, the proof that the
    # hidden tab's output really was reaching it while keys were timed.
    $cpuIds = Get-Tree $p.Id
    $cpu0 = (Get-Process -Id $cpuIds -ErrorAction SilentlyContinue | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
    $wall = [Diagnostics.Stopwatch]::StartNew()
    $lat = [System.Collections.Generic.List[double]]::new(); $lost = 0; $unsettled = 0
    $rand = [Random]::new(7)
    for ($i = 0; $i -lt $Samples + 5; $i++) {
      $before = [Lat.Win]::Grab($rx, $ry, $rw, $rh)
      # Still settling from the last sample: not a fair start.
      Start-Sleep -Milliseconds 30
      if (-not [Lat.Win]::Same($before, [Lat.Win]::Grab($rx, $ry, $rw, $rh))) { $unsettled++; Start-Sleep -Milliseconds 200; $i--; if ($unsettled -gt 50) { throw "$name's screen never settles around the cursor" }; continue }
      $ms = [Lat.Win]::Change($target, $VK_X, $rx, $ry, $rw, $rh, 2000, $before)
      if ($ms -lt 0) { $lost++ } elseif ($i -ge 5) { $lat.Add($ms) }
      [Lat.Win]::Key($target, $VK_BACK)
      if (-not [Lat.Win]::Until($before, $rx, $ry, $rw, $rh, 2000)) { $lost++ }
      # Off the beat of the display, so samples do not all land at the
      # same point in its refresh.
      Start-Sleep -Milliseconds (40 + $rand.Next(0, 60))
    }
    $cpu1 = (Get-Process -Id $cpuIds -ErrorAction SilentlyContinue | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
    $sum = Summarize $lat.ToArray()
    $sum | Add-Member cpu ([math]::Round(100 * ($cpu1 - $cpu0) / $wall.Elapsed.TotalSeconds))
    $sum | Add-Member lost $lost
    $results[$name] = $sum
    Write-Host ("  {0} samples: median {1} ms, p95 {2}, min {3}, max {4}, mean {5}; {6} lost; client CPU {7}% of a core" -f $sum.n, $sum.median, $sum.p95, $sum.min, $sum.max, $sum.mean, $lost, $sum.cpu)
  } finally {
    $tree = Get-Tree $p.Id
    foreach ($id in $tree) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
    try { $null = Send-Daemon '{"cmd":"shutdown"}' } catch {}
    Start-Sleep -Milliseconds 500
    Stop-Process -Id $d.Id -Force -ErrorAction SilentlyContinue
  }
}

# The read-back waits for the compositor, so it runs once a display frame:
# every figure is good to a frame (8.3 ms at 120 Hz), no finer.
Write-Host "`nkeypress to screen, ms$(if ($Load) { ', another tab printing' }) (resolution: one display frame)" -ForegroundColor Cyan
$results.GetEnumerator() | ForEach-Object { [pscustomobject]([ordered]@{ client = $_.Key } + [ordered]@{ median = $_.Value.median; p95 = $_.Value.p95; min = $_.Value.min; max = $_.Value.max; mean = $_.Value.mean; n = $_.Value.n; lost = $_.Value.lost; "cpu%" = $_.Value.cpu }) } | Format-Table -AutoSize
