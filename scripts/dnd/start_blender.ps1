# Start Blender 4.5 with the probe, pin it topmost on the right half of the screen.
param([string]$State = 'H:\opx-dnd\state.json',
      [string]$Blender = 'C:\Program Files\Blender Foundation\Blender 4.5\blender.exe')
Remove-Item "$State*" -ErrorAction SilentlyContinue
$p = Start-Process $Blender -ArgumentList "--python `"$PSScriptRoot\blender_probe.py`" -- `"$State`"" -PassThru
for ($i = 0; $i -lt 60 -and -not (Test-Path $State); $i++) { Start-Sleep -Milliseconds 500 }
Start-Sleep -Seconds 3
Add-Type 'using System; using System.Runtime.InteropServices; public static class TMBlender { [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int ht, uint f); }'
$p.Refresh()
[void][TMBlender]::SetWindowPos($p.MainWindowHandle, [IntPtr](-1), 900, 0, 466, 720, 0x40)
"blender pid $($p.Id)"
