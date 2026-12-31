# Measure the WebView2 window against the GPUI prototype, on the same daemon,
# the same shell and the same output.
#
#   pwsh proto/gpui-client/bench.ps1 -App <gterminal.exe> -Proto <proto.exe> [-Runs 5]
#
# Isolated: its own LOCALAPPDATA and WebView2 profile under -Scratch, so the
# person's sessions and daemon are never touched. Stops only the processes
# it started.
#
# Per client:
#   startup  launch -> session text painted, found by screenshot (PrintWindow)
#            rather than by "window exists": a window that is up but blank is
#            not started. One untimed warm-up first, since a first-ever
#            WebView2 profile creation is not what a person sees daily.
#   idle     private bytes and working set of the client's whole process tree
#            (WebView2's browser, GPU and renderer processes included), after
#            settling. The daemon is excluded: it is the same for both.
#   burst    a large coloured file printed into the attached session: client
#            CPU seconds and wall time until the client goes quiet, and the
#            peak working set along the way.
param(
  [Parameter(Mandatory)] [string] $App,
  [Parameter(Mandatory)] [string] $Proto,
  [int] $Runs = 5,
  [string] $Scratch = (Join-Path $env:TEMP "gterm-bench-$PID"),
  [int] $BurstLines = 200000,
  # Sessions in the daemon, all of which both clients adopt as tabs.
  [int] $Tabs = 1,
  [switch] $NoBurst,
  # A theme key from the app's config ("catppuccin"); both clients read it.
  [string] $Theme = ""
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Bench -Name Win -ReferencedAssemblies System.Drawing, System.Drawing.Common, System.Drawing.Primitives, System.Private.Windows.GdiPlus, System.Private.Windows.Core -MemberDefinition @'
[DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
[DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
delegate bool EnumProc(IntPtr h, IntPtr l);
[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
// The biggest visible top-level window the process owns. MainWindowHandle
// is .NET's guess and misses windows a process shows later or reparents.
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
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int hh, uint f);
public struct RECT { public int L, T, R, B; }
// Share of bright pixels in the middle of the window: the seeded session is
// rows of '#', so a painted terminal is bright there and a blank or
// still-loading one is not.
public static double Bright(IntPtr h, string save) {
  RECT r; if (!GetWindowRect(h, out r)) return -1;
  int w = r.R - r.L, ht = r.B - r.T; if (w < 50 || ht < 50) return -1;
  using (var bmp = new System.Drawing.Bitmap(w, ht)) {
    using (var g = System.Drawing.Graphics.FromImage(bmp)) {
      IntPtr dc = g.GetHdc(); PrintWindow(h, dc, 2); g.ReleaseHdc(dc);
    }
    // PowerShell passes $null for a string as "", not null.
    if (!string.IsNullOrEmpty(save)) bmp.Save(save, System.Drawing.Imaging.ImageFormat.Png);
    int x0 = w * 30 / 100, x1 = w * 70 / 100, y0 = ht * 25 / 100, y1 = ht * 60 / 100;
    var d = bmp.LockBits(new System.Drawing.Rectangle(0, 0, w, ht),
      System.Drawing.Imaging.ImageLockMode.ReadOnly, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
    var px = new byte[d.Stride * ht];
    System.Runtime.InteropServices.Marshal.Copy(d.Scan0, px, 0, px.Length);
    bmp.UnlockBits(d);
    long n = 0, b = 0;
    for (int y = y0; y < y1; y++) for (int x = x0; x < x1; x++) {
      int i = y * d.Stride + x * 4; n++;
      if (px[i] + px[i + 1] + px[i + 2] > 360) b++;
    }
    return n == 0 ? 0 : (double)b / n;
  }
}
'@

$App = (Resolve-Path $App).Path
$Proto = (Resolve-Path $Proto).Path
New-Item -ItemType Directory -Force $Scratch | Out-Null
$state = Join-Path $Scratch "GTerminal"
$shots = Join-Path $Scratch "shots"
New-Item -ItemType Directory -Force $shots | Out-Null
$env:LOCALAPPDATA = $Scratch
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $Scratch "webview2"
# Single-instance is machine-wide: without this the app hands its launch to
# whatever GTerminal is already running on the desk, and exits.
$env:GTERMINAL_ALLOW_MULTI = "1"

# The burst: 200k short lines with SGR colour, the shape of a build log.
$big = Join-Path $Scratch "burst.txt"
if (-not (Test-Path $big)) {
  $sb = [System.Text.StringBuilder]::new()
  $e = [char]27
  for ($i = 0; $i -lt $BurstLines; $i++) {
    $c = 31 + ($i % 6)
    [void]$sb.Append("$e[${c}mline $i$e[0m the quick brown fox jumps over the lazy dog $($i * 7919)`r`n")
  }
  [IO.File]::WriteAllText($big, $sb.ToString())
}
$bigMB = [math]::Round((Get-Item $big).Length / 1MB, 1)

function Send-Daemon([string] $json) {
  $port = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
  $tok = (Get-Content (Join-Path $state "daemon.token") -Raw).Trim()
  $c = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $port)
  try {
    $w = [System.IO.StreamWriter]::new($c.GetStream()); $w.NewLine = "`n"; $w.AutoFlush = $true
    $r = [System.IO.StreamReader]::new($c.GetStream())
    $w.WriteLine("{`"token`":`"$tok`"}")
    $w.WriteLine($json)
    $r.ReadLine() | ConvertFrom-Json
  } finally { $c.Close() }
}

# A daemon of our own with $Tabs cmd sessions, each screen rows of '#' -
# whichever one a client shows first, it is bright when painted. Seeded in
# parallel: one at a time is four seconds a session.
function Start-Daemon {
  Remove-Item $state -Recurse -Force -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force $state | Out-Null
  $themeCfg = if ($Theme) { ",`"theme`":`"$Theme`"" } else { "" }
  Set-Content (Join-Path $state "config.json") "{`"default_shell`":`"cmd`",`"restore_prompt`":false,`"grace_minutes`":0$themeCfg}"
  $d = Start-Process -FilePath $App -ArgumentList "--daemon" -WindowStyle Hidden -PassThru
  foreach ($i in 1..50) { Start-Sleep -Milliseconds 100; if (Test-Path (Join-Path $state "daemon.port")) { break } }
  Start-Sleep -Milliseconds 300
  $ids = @(foreach ($n in 1..$Tabs) { (Send-Daemon '{"cmd":"create","cols":120,"rows":32,"shell":"cmd"}').id })
  $port = [int](Get-Content (Join-Path $state "daemon.port") -Raw).Trim()
  $tok = (Get-Content (Join-Path $state "daemon.token") -Raw).Trim()
  $conns = foreach ($id in $ids) {
    $c = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $port)
    $w = [System.IO.StreamWriter]::new($c.GetStream()); $w.NewLine = "`n"; $w.AutoFlush = $true
    $r = [System.IO.StreamReader]::new($c.GetStream())
    $w.WriteLine("{`"token`":`"$tok`"}")
    $w.WriteLine("{`"cmd`":`"attach`",`"id`":$id}"); $null = $r.ReadLine()
    # Answer the shell's cursor question so it draws.
    $w.WriteLine('{"cmd":"write","data":"\u001b[1;1R"}')
    [pscustomobject]@{ C = $c; W = $w }
  }
  Start-Sleep -Seconds 2
  $hashes = '#' * 110
  foreach ($x in $conns) { $x.W.WriteLine("{`"cmd`":`"write`",`"data`":`"cls & for /L %i in (1,1,40) do @echo $hashes\r`"}") }
  Start-Sleep -Seconds 2
  foreach ($x in $conns) { $x.W.WriteLine('{"cmd":"detach"}') }
  Start-Sleep -Milliseconds 300
  foreach ($x in $conns) { $x.C.Close() }
  [pscustomobject]@{ Proc = $d; Id = $ids[0]; Ids = $ids }
}

function Count-Attached {
  @((Send-Daemon '{"cmd":"list"}').sessions | Where-Object { $_.attached }).Count
}

function Stop-Daemon($d) {
  try { $null = Send-Daemon '{"cmd":"shutdown"}' } catch {}
  Start-Sleep -Milliseconds 500
  Stop-Process -Id $d.Proc.Id -Force -ErrorAction SilentlyContinue
}

# The client's process tree: it, and everything descended from it.
function Get-Tree([int] $root) {
  $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId
  $ids = [System.Collections.Generic.HashSet[int]]::new(); [void]$ids.Add($root)
  do {
    $grew = $false
    foreach ($p in $all) {
      if ($ids.Contains([int]$p.ParentProcessId) -and $ids.Add([int]$p.ProcessId)) { $grew = $true }
    }
  } while ($grew)
  @($ids)
}

function Measure-Tree([int[]] $ids) {
  $ps = @(Get-Process -Id $ids -ErrorAction SilentlyContinue)
  [pscustomobject]@{
    Procs   = $ps.Count
    Private = ($ps | Measure-Object PrivateMemorySize64 -Sum).Sum
    WS      = ($ps | Measure-Object WorkingSet64 -Sum).Sum
    Cpu     = ($ps | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
  }
}

function Stop-Tree([int[]] $ids) {
  foreach ($i in $ids) { Stop-Process -Id $i -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 800
}

# Launch and wait for painted text. Returns the process, its window, and ms.
function Start-Client([string] $name, [string] $exe, [string] $shot) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $exe -PassThru
  $h = [IntPtr]::Zero; $ms = $null
  while ($sw.ElapsedMilliseconds -lt 30000) {
    if ($h -eq [IntPtr]::Zero) { $h = [Bench.Win]::Biggest($p.Id) }
    if ($h -ne [IntPtr]::Zero -and [Bench.Win]::Bright($h, $null) -gt 0.04) { $ms = $sw.ElapsedMilliseconds; break }
    Start-Sleep -Milliseconds 15
  }
  if ($h -ne [IntPtr]::Zero -and $shot) { [void][Bench.Win]::Bright($h, $shot) }
  # And every tab holding its session: a window with one tab drawn and
  # sixteen still connecting has not finished starting.
  $all = $null
  while ($sw.ElapsedMilliseconds -lt 60000) {
    if ((Count-Attached) -ge $Tabs) { $all = $sw.ElapsedMilliseconds; break }
    Start-Sleep -Milliseconds 50
  }
  [pscustomobject]@{ Proc = $p; Hwnd = $h; Ms = $ms; AllMs = $all }
}

$clients = [ordered]@{ "WebView2 (Tauri)" = $App; "GPUI proto" = $Proto }
$results = @()
foreach ($name in $clients.Keys) {
  $exe = $clients[$name]
  Write-Host "`n== $name" -ForegroundColor Cyan
  $times = @(); $allTimes = @()
  for ($run = 0; $run -le $Runs; $run++) {
    $d = Start-Daemon
    $slug = ($name -replace '\W', '')
    $c = Start-Client $name $exe (Join-Path $shots "$slug-start$run.png")
    $tree = Get-Tree $c.Proc.Id
    Stop-Tree $tree
    Stop-Daemon $d
    if ($run -eq 0) { Write-Host "  warm-up: $($c.Ms) ms, all $Tabs attached $($c.AllMs) ms"; continue }
    Write-Host "  run ${run}: $($c.Ms) ms, all $Tabs attached $($c.AllMs) ms"
    $times += $c.Ms
    $allTimes += $c.AllMs
  }

  # One long-lived client for memory and the burst.
  $d = Start-Daemon
  $c = Start-Client $name $exe $null
  [void][Bench.Win]::SetWindowPos($c.Hwnd, [IntPtr]::Zero, 80, 60, 1200, 800, 0x0004)
  Start-Sleep -Seconds 8
  $tree = Get-Tree $c.Proc.Id
  $idle = Measure-Tree $tree
  [void][Bench.Win]::Bright($c.Hwnd, (Join-Path $shots "$slug-idle.png"))

  # Its own background work (timers, polling) is the floor "quiet" is
  # measured against, or an app that is never idle never finishes.
  $i0 = Measure-Tree $tree; Start-Sleep -Seconds 5; $i1 = Measure-Tree $tree
  $idleRate = ($i1.Cpu - $i0.Cpu) / 5.0
  $before = Measure-Tree $tree
  $sw = [Diagnostics.Stopwatch]::StartNew()
  if (-not $NoBurst) {
  $null = Send-Daemon "{`"cmd`":`"send`",`"id`":$($d.Id),`"data`":`"type $($big -replace '\\','\\\\')\r`"}"
  # Quiet = under 3% of one core for two consecutive half-seconds.
  $peak = 0; $quiet = 0; $last = $before.Cpu; $lastT = 0
  while ($sw.ElapsedMilliseconds -lt 180000) {
    Start-Sleep -Milliseconds 500
    $m = Measure-Tree $tree
    if ($m.WS -gt $peak) { $peak = $m.WS }
    $t = $sw.ElapsedMilliseconds
    $rate = ($m.Cpu - $last) / (($t - $lastT) / 1000.0)
    $last = $m.Cpu; $lastT = $t
    if ($t -gt 1500 -and $rate -lt ($idleRate + 0.03)) { $quiet++ } else { $quiet = 0 }
    if ($quiet -ge 2) { break }
  }
  }
  $burstWall = ($sw.ElapsedMilliseconds - 1000) / 1000.0
  $after = Measure-Tree $tree
  [void][Bench.Win]::Bright($c.Hwnd, (Join-Path $shots "$slug-burst.png"))
  Start-Sleep -Seconds 5
  $settled = Measure-Tree $tree
  Stop-Tree $tree
  Stop-Daemon $d

  $sorted = $times | Where-Object { $_ } | Sort-Object
  $results += [pscustomobject]@{
    Client            = $name
    "Startup median ms" = if ($sorted) { $sorted[[int][math]::Floor(($sorted.Count - 1) / 2)] } else { "timeout" }
    "Startup range ms"  = if ($sorted) { "$($sorted[0])-$($sorted[-1])" } else { "" }
    Tabs              = $Tabs
    "All attached median ms" = $(
      $a = $allTimes | Where-Object { $_ } | Sort-Object
      if ($a) { $a[[int][math]::Floor(($a.Count - 1) / 2)] } else { "timeout" })
    Processes         = $idle.Procs
    "Idle private MB" = [math]::Round($idle.Private / 1MB)
    "Idle WS MB"      = [math]::Round($idle.WS / 1MB)
    "Idle CPU %"      = [math]::Round($idleRate * 100, 1)
    "Burst CPU s"     = [math]::Round($after.Cpu - $before.Cpu, 2)
    "Burst wall s"    = [math]::Round($burstWall, 1)
    "Burst peak WS MB" = [math]::Round($peak / 1MB)
    "After burst private MB" = [math]::Round($settled.Private / 1MB)
  }
}

Write-Host "`nBurst: $BurstLines coloured lines, $bigMB MB. Screenshots: $shots"
$results | Format-List
$results | ConvertTo-Json | Set-Content (Join-Path $Scratch "results.json")
