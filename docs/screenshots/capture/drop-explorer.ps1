# Open $Folder in Explorer first (explorer.exe <folder>), start the app at 0,0.
# Scripted drag of an asset card from OpenPoly onto an Explorer folder window (real cursor).
param([int]$X = 436, [int]$Y = 343, [string]$Folder = 'H:\opx-runs\shots\drop')
. h:\code\16spam\reveng\openpoly\docs\screenshots\capture\win.ps1
$app = Find-AppWindow
[W]::ShowWindow($app, 9) | Out-Null
[W]::MoveWindow($app, 0, 0, 1300, 788, $true) | Out-Null
$ex = [IntPtr]::Zero
for ($i = 0; $i -lt 20 -and $ex -eq [IntPtr]::Zero; $i++) { $ex = [W]::FindWindow('CabinetWClass', (Split-Path $Folder -Leaf)); Start-Sleep -Milliseconds 300 }
if ($ex -eq [IntPtr]::Zero) { throw 'explorer window not found' }
[W]::ShowWindow($ex, 9) | Out-Null
[W]::MoveWindow($ex, 1000, 150, 700, 550, $true) | Out-Null
Start-Sleep -Milliseconds 800
[W]::SetForegroundWindow($app) | Out-Null
Start-Sleep -Milliseconds 500
[W]::SetCursorPos($X, $Y); Start-Sleep -Milliseconds 200
[W]::mouse_event(2, 0, 0, 0, 0)
# move past the drag threshold slowly, then travel to the Explorer file list
for ($i = 1; $i -le 40; $i++) {
  [W]::SetCursorPos([int]($X + (1300 - $X) * $i / 40), [int]($Y + (450 - $Y) * $i / 40)); Start-Sleep -Milliseconds 40
}
Start-Sleep -Milliseconds 600
[W]::mouse_event(4, 0, 0, 0, 0)
Start-Sleep -Seconds 3
Get-ChildItem $Folder | Select-Object Name, Length
