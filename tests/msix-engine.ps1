# Installed-package test of the "Window engine" setting. Sandbox only: it
# stops every gterminal* process, rewrites config.json and launches windows.
# Run as the desktop user after trusting the signing cert:
#   Import-Certificate GTerminal-signing.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
#   Add-AppxPackage GTerminal_<version>_x64.msix; powershell -File tests\msix-engine.ps1
# Writes C:\e2e\log.txt and screenshots. Config is written without a BOM:
# Windows PowerShell 5's -Encoding utf8 adds one, the app cannot parse it,
# and every launch then looks like the classic default.
$ErrorActionPreference = 'Continue'
$dir = 'C:\e2e'
$log = "$dir\log.txt"
Remove-Item $log -ErrorAction SilentlyContinue
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
function L($m) { "$(Get-Date -f HH:mm:ss.fff) $m" | Out-File -Append -Encoding utf8 $log }
function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$dir\$name.png"); $g.Dispose(); $bmp.Dispose()
}
function Procs {
  $o = Get-CimInstance Win32_Process | Where-Object { $_.Name -like 'gterminal*' } |
    ForEach-Object { "$($_.Name)#$($_.ProcessId)<-$($_.ParentProcessId)" }
  ($o -join ' ')
}
function Windows($name) { @(Get-Process $name -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 }).Count }
$pkg = Get-AppxPackage GusCatalano.GTerminal
$aumid = "$($pkg.PackageFamilyName)!GTerminal"
L "package $($pkg.PackageFullName) at $($pkg.InstallLocation)"
L ("files: " + ((Get-ChildItem $pkg.InstallLocation -Filter *.exe).Name -join ', '))
function Launch { Start-Process explorer.exe "shell:AppsFolder\$aumid" }
function Config {
  $c = @(Get-ChildItem "$env:LOCALAPPDATA\Packages\$($pkg.PackageFamilyName)" -Recurse -Filter config.json -ErrorAction SilentlyContinue) +
       @(Get-ChildItem "$env:LOCALAPPDATA\GTerminal" -Filter config.json -ErrorAction SilentlyContinue)
  $c | Select-Object -First 1 -ExpandProperty FullName
}
function SetEngine($v) {
  $p = Config
  $j = Get-Content $p -Raw | ConvertFrom-Json
  $j | Add-Member -NotePropertyName window_engine -NotePropertyValue $v -Force
  $j | Add-Member -NotePropertyName restore_prompt -NotePropertyValue $false -Force
  [IO.File]::WriteAllText($p, ($j | ConvertTo-Json -Depth 20), (New-Object System.Text.UTF8Encoding $false))
  L "config $p window_engine=$v"
}
function StopWindows { Get-Process gterminal, gterminal-gpui -ErrorAction SilentlyContinue | ForEach-Object { L "stop $($_.Name)#$($_.Id)"; Stop-Process -Id $_.Id -Force } ; Start-Sleep 2 }

# 1. First launch: classic (no setting).
Launch; Start-Sleep 10
L "1 classic? $(Procs) | windows: classic=$(Windows gterminal) gpui=$(Windows gterminal-gpui)"
Shot '1-first'
$cfg = Config; L "config file: $cfg"
StopWindows

# 2. Engine = gpui: the launch should end up in gterminal-gpui, attached to the same daemon.
SetEngine 'gpui'
Launch; Start-Sleep 1
L "2 at 1s: $(Procs)"
Start-Sleep 6
L "2 at 7s: $(Procs) | windows: classic=$(Windows gterminal) gpui=$(Windows gterminal-gpui)"
$gp = Get-Process gterminal-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if ($gp) { L "2 gpui path: $($gp.Path)" }
Shot '2-gpui'
StopWindows

# 3. Back to classic.
SetEngine 'classic'
Launch; Start-Sleep 10
L "3 classic again: $(Procs) | windows: classic=$(Windows gterminal) gpui=$(Windows gterminal-gpui)"
Shot '3-classic'
StopWindows

# 4. A GPUI window that cannot start: the classic one opens instead.
#    Loose copies (no package), a stand-in that exits with an error.
$loose = "$dir\loose"; New-Item -ItemType Directory -Force $loose | Out-Null
Copy-Item "$($pkg.InstallLocation)\gterminal.exe" "$loose\gterminal.exe" -Force
Copy-Item "$env:WINDIR\System32\where.exe" "$loose\gterminal-gpui.exe" -Force
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\GTerminal" | Out-Null
$lc = "$env:LOCALAPPDATA\GTerminal\config.json"
$j = if (Test-Path $lc) { Get-Content $lc -Raw | ConvertFrom-Json } else { [pscustomobject]@{} }
$j | Add-Member -NotePropertyName window_engine -NotePropertyValue 'gpui' -Force
[IO.File]::WriteAllText($lc, ($j | ConvertTo-Json -Depth 20), (New-Object System.Text.UTF8Encoding $false))
Start-Process "$loose\gterminal.exe"; Start-Sleep 10
L "4 broken gpui -> classic? $(Procs) | windows: classic=$(Windows gterminal)"
Shot '4-fallback'
StopWindows
L "daemons at end: $(Procs)"
'ALL DONE' | Out-File -Encoding utf8 "$dir\done.txt"
