# Capture the OpenPoly window and a second window (Blender or Explorer) with PrintWindow
# and place them side by side, so other windows on top of them do not end up in the image.
param([string]$Out, [string]$Second = 'blender')
. "$PSScriptRoot\..\..\docs\screenshots\capture\win.ps1"
function Grab($h) {
  $r = Get-Rect $h; $w = $r.R - $r.L; $ht = $r.B - $r.T
  $bmp = New-Object System.Drawing.Bitmap $w, $ht
  $g = [System.Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc()
  [W]::PrintWindow($h, $dc, 2) | Out-Null; $g.ReleaseHdc($dc); $g.Dispose(); $bmp
}
$app = Find-AppWindow
if ($Second -eq 'blender') {
  $other = (Get-Process blender | Where-Object MainWindowHandle -ne 0 | Sort-Object StartTime | Select-Object -Last 1).MainWindowHandle
} else {
  $other = [W]::FindWindow('CabinetWClass', $Second)
}
[void][W]::ShowWindow($app, 9); [void][W]::ShowWindow($other, 9)
[void][W]::MoveWindow($app, 0, 0, 900, 760, $true); [void][W]::MoveWindow($other, 900, 0, 466, 720, $true)
Start-Sleep -Seconds 2
$a = Grab $app; $b = Grab $other
$img = New-Object System.Drawing.Bitmap ($a.Width + $b.Width), ([Math]::Max($a.Height, $b.Height))
$g = [System.Drawing.Graphics]::FromImage($img)
$g.Clear([System.Drawing.Color]::Black); $g.DrawImage($a, 0, 0); $g.DrawImage($b, $a.Width, 0); $g.Dispose()
$img.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
"saved $Out"
