# Real OS drag with the system cursor (SetCursorPos + mouse_event, i.e. SendInput-level input).
# Usage: .\drag.ps1 -FromX 436 -FromY 380 -ToX 1100 -ToY 400
# Coordinates are physical screen pixels. The source window must be visible at FromX/FromY.
param([int]$FromX, [int]$FromY, [int]$ToX, [int]$ToY, [int]$Steps = 50)
. "$PSScriptRoot\..\..\docs\screenshots\capture\win.ps1"
[void][W]::SetCursorPos($FromX, $FromY); Start-Sleep -Milliseconds 300
[W]::mouse_event(2, 0, 0, 0, 0)   # left down
Start-Sleep -Milliseconds 150
for ($i = 1; $i -le $Steps; $i++) {
  [void][W]::SetCursorPos([int]($FromX + ($ToX - $FromX) * $i / $Steps), [int]($FromY + ($ToY - $FromY) * $i / $Steps))
  Start-Sleep -Milliseconds 40
}
# wiggle over the target so the drop target sees DragOver
for ($i = 0; $i -lt 6; $i++) { [void][W]::SetCursorPos($ToX + ($i % 2) * 4, $ToY); Start-Sleep -Milliseconds 120 }
[W]::mouse_event(4, 0, 0, 0, 0)   # left up
Start-Sleep -Seconds 2
