# Installs rocas, uses it the way a person would, updates it, removes it. For a
# machine nobody works on, such as in CI: it changes the user's own rocas.
param(
    [Parameter(Mandatory)] [string] $Setup,
    [Parameter(Mandatory)] [string] $Pictures
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Win {
  [DllImport("user32", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}
'@
$app = "$env:LOCALAPPDATA\Programs\Rocas"
$state = "$env:APPDATA\rocas"
$config = "$state\rocas.toml"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$box = "$env:TEMP\rocas-try"
New-Item -ItemType Directory -Force $Pictures, "$box\in", "$box\out" | Out-Null

function Await([string] $what, [scriptblock] $done) {
    foreach ($i in 1..150) { if (& $done) { Write-Host "ok: $what"; return }; Start-Sleep -Milliseconds 200 }
    if (Test-Path "$state\rocas.log") { Get-Content "$state\rocas.log" }
    throw "timed out: $what"
}
function Check([string] $what, $true_) { if (-not $true_) { throw "failed: $what" }; Write-Host "ok: $what" }
function Picture([string] $name) {
    $size = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = [Drawing.Bitmap]::new($size.Width, $size.Height)
    [Drawing.Graphics]::FromImage($image).CopyFromScreen(0, 0, 0, 0, $size.Size)
    $image.Save((Join-Path (Resolve-Path $Pictures) "$name.png"))
}
function Tray([uint32] $message, [int] $w, [int] $l = 0) {
    $window = [Win]::FindWindowW('RocasTray', $state)
    if ($window -eq [IntPtr]::Zero) { throw 'rocas has no window for its icon' }
    [void] [Win]::PostMessageW($window, $message, $w, $l)
}
# Not -Wait: that waits for rocas too, which the installer starts.
function Install([string] $what) {
    $log = "$box\setup.log"
    $process = Start-Process $Setup "/VERYSILENT /SUPPRESSMSGBOXES /LOG=`"$log`"" -PassThru
    [void] $process.Handle # else there is no exit code
    if (-not $process.WaitForExit(120000)) { Picture 'stuck'; Get-Content $log; throw "$what does not end" }
    if ($process.ExitCode -ne 0) { Get-Content $log; throw "$what ended with $($process.ExitCode)" }
}
$command = 0x111; $icon = 0x8001; $contextMenu = 0x7B

Install 'the installation'
Await 'rocas runs after the installation' { Get-Process rocas -ErrorAction SilentlyContinue }
Await 'its icon is there' { [Win]::FindWindowW('RocasTray', $state) -ne [IntPtr]::Zero }
Check 'it starts at login without a console' ((Get-ItemProperty $run).Rocas -like '*rocasw.exe" "--config" *')
Check 'it is in the start menu' (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Rocas.lnk")
Check 'it has no console window' (-not (Get-Process rocas | Where-Object MainWindowHandle -ne 0))

# The settings window, first asked as its page asks, then looked at.
$env:ROCAS_NO_BROWSER = '1'
Start-Process "$app\rocas.exe" "--config `"$config`" settings" -RedirectStandardOutput "$box\url.txt" -WindowStyle Hidden
Await 'the settings answer' { (Get-Content "$box\url.txt" -ErrorAction SilentlyContinue) -match 'http' }
$env:ROCAS_NO_BROWSER = $null
$address, $token = ((Get-Content "$box\url.txt")[0] -replace '^Settings: ', '') -split '#'
$headers = @{ 'X-Rocas-Token' = $token }
$now = Invoke-RestMethod "${address}state" -Headers $headers
Check 'the settings know that rocas runs' ($now.running -and $now.autostart -and $now.windows)
$body = @{
    version = $now.version
    sections = @{ watcher = @{ watch_paths = @("$box\in"); settle_ms = 200 } }
    rules = @(@{ from = $null; rule = @{ name = 'Texts'; patterns = @('*.txt'); destination = "$box\out" } })
} | ConvertTo-Json -Depth 9
[void] (Invoke-RestMethod "${address}save" -Method Post -Headers $headers -Body $body)
[void] (Invoke-RestMethod "${address}bye" -Method Post -Headers $headers -Body '{}')
Await 'rocas uses the new rule' { Select-String -Quiet 'Config reloaded: 1 rule' "$state\rocas.log" }
Set-Content "$box\in\one.txt" 'x'
Await 'a file is moved' { Test-Path "$box\out\one.txt" }

Tray $command 2
Await 'it pauses' { Select-String -Quiet 'Paused' "$state\rocas.log" }
Set-Content "$box\in\two.txt" 'x'
Start-Sleep 3
Check 'a pause holds files back' (Test-Path "$box\in\two.txt")
Tray $command 2
Await 'it goes on after the pause' { Test-Path "$box\out\two.txt" }
Tray $command 100
Await 'the menu switches a rule off' { Select-String -Quiet 'enabled = false' $config }
Tray $icon 0 $contextMenu
Start-Sleep 2
Picture 'menu'
[Windows.Forms.SendKeys]::SendWait('{ESC}')
Tray $command 1
Start-Sleep 12
Picture 'settings'

# Again over the running one, as an update, with the settings still open.
& "$app\rocas.exe" autostart off
$before = Get-Content -Raw $config
Install 'the update'
Await 'rocas runs after the update' { [Win]::FindWindowW('RocasTray', $state) -ne [IntPtr]::Zero }
Check 'the update leaves starting at login off' (-not (Get-ItemProperty $run).Rocas)
Check 'the update keeps the settings' ((Get-Content -Raw $config) -eq $before)

$remove = Get-ChildItem "$app\unins*.exe" | Select-Object -First 1
Start-Process $remove.FullName '/VERYSILENT /SUPPRESSMSGBOXES' -Wait
Await 'the program is gone' { -not (Test-Path "$app\rocas.exe") }
Check 'nothing starts at login any more' (-not (Get-ItemProperty $run).Rocas)
Check 'the rules are kept' (Test-Path $config)
