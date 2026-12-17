# Move the real cursor to X/Y (physical screen pixels), hover, then left-click.
param([int]$X, [int]$Y)
. "$PSScriptRoot\..\..\docs\screenshots\capture\win.ps1"
[void][W]::SetCursorPos($X - 10, $Y); Start-Sleep -Milliseconds 200
[void][W]::SetCursorPos($X, $Y); Start-Sleep -Milliseconds 400
[W]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 80; [W]::mouse_event(4, 0, 0, 0, 0)
