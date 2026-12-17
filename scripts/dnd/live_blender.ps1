# End-to-end live OS drop into a running Blender 4.5 with the openpoly_drop add-on installed.
# Needs: the app running on the test library (start_app.ps1), the asset card at
# FromX/FromY (screen pixels), nothing else on top of the right half of the screen.
# Starts Blender with blender_probe.py, drags the card onto the 3D Viewport with the real
# cursor, picks "Import OpenPoly Asset" in Blender's handler chooser, prints the probe's
# scene state and saves an app+Blender capture to -Shot.
param([int]$FromX = 436, [int]$FromY = 380, [string]$Shot = '', [string]$State = 'H:\opx-dnd\state.json')
$d = $PSScriptRoot
. "$d\..\..\docs\screenshots\capture\win.ps1"
& "$d\start_blender.ps1" -State $State
Start-Sleep -Seconds 4
# close the splash screen and any add-on popups: click empty viewport space twice
foreach ($i in 1..2) { & "$d\click.ps1" -X 1150 -Y 610; Start-Sleep -Milliseconds 800 }
# select the default Cube so the material is assigned to it
& "$d\click.ps1" -X 1093 -Y 345; Start-Sleep -Milliseconds 500
& "$d\pin_app.ps1" | Out-Null
& "$d\drag.ps1" -FromX $FromX -FromY $FromY -ToX 1000 -ToY 300
Start-Sleep -Milliseconds 800
& "$d\click.ps1" -X 1020 -Y 293     # second chooser entry: Import OpenPoly Asset
Start-Sleep -Seconds 3
Get-Content "$State.log" -ErrorAction SilentlyContinue
Get-Content $State
if ($Shot) { & "$d\capture_pair.ps1" -Out $Shot }
