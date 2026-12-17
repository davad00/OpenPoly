# Window capture / input helpers for screenshotting the running app.
# Usage: . .\win.ps1 ; $h = Find-AppWindow ; Save-Window $h out.png ; Click $h 100 200 ; Keys '{ENTER}'
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, int d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int ht, bool r);
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] public static extern IntPtr PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string c, string t);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
"@
[W]::SetProcessDPIAware() | Out-Null

function Find-AppWindow($name = 'openpoly') {
  for ($i = 0; $i -lt 60; $i++) {
    $w = [W]::FindWindow('Zed::Window', 'OpenPoly')
    if ($w -ne [IntPtr]::Zero) { return $w }
    Start-Sleep -Milliseconds 500
  }
  throw "window not found"
}
function Place($h) { [W]::ShowWindow($h, 4) | Out-Null; [W]::MoveWindow($h, 0, 0, 1300, 900, $true) | Out-Null; Start-Sleep -Milliseconds 500 }
function Get-Rect($h) { $r = New-Object W+RECT; [W]::GetWindowRect($h, [ref]$r) | Out-Null; $r }
function Save-Window($h, $path) {
  [W]::SetForegroundWindow($h) | Out-Null; Start-Sleep -Milliseconds 300
  $r = Get-Rect $h; $w = $r.R - $r.L; $ht = $r.B - $r.T
  $bmp = New-Object System.Drawing.Bitmap $w, $ht
  $g = [System.Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc(); [W]::PrintWindow($h, $dc, 2) | Out-Null; $g.ReleaseHdc($dc); $g.Dispose()
  $bmp.Save($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($path), [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
}
# x, y relative to the window's top-left corner (physical pixels).
function Click($h, $x, $y, [switch]$Double) {
  [W]::SetForegroundWindow($h) | Out-Null; $r = Get-Rect $h
  [W]::SetCursorPos($r.L + $x, $r.T + $y); Start-Sleep -Milliseconds 100
  $n = if ($Double) { 2 } else { 1 }
  for ($i = 0; $i -lt $n; $i++) { [W]::mouse_event(2, 0, 0, 0, 0); [W]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 60 }
}
function Drag($h, $x, $y, $dx, $dy) {
  [W]::SetForegroundWindow($h) | Out-Null; $r = Get-Rect $h
  [W]::SetCursorPos($r.L + $x, $r.T + $y); [W]::mouse_event(2, 0, 0, 0, 0)
  for ($i = 1; $i -le 10; $i++) { [W]::SetCursorPos($r.L + $x + $dx * $i / 10, $r.T + $y + $dy * $i / 10); Start-Sleep -Milliseconds 40 }
  [W]::mouse_event(4, 0, 0, 0, 0)
}
# Background input via posted window messages: does not move the real cursor
# or steal focus. x, y are in Save-Window image coordinates.
function LParam($h, $x, $y) {
  $r = Get-Rect $h; $p = New-Object W+POINT; [W]::ClientToScreen($h, [ref]$p) | Out-Null
  $cx = $x - ($p.X - $r.L); $cy = $y - ($p.Y - $r.T)
  [IntPtr](($cy -shl 16) -bor ($cx -band 0xffff))
}
function PMove($h, $x, $y, $btn = 0) { [W]::PostMessage($h, 0x200, [IntPtr]$btn, (LParam $h $x $y)) | Out-Null }
function PClick($h, $x, $y, [switch]$Double) {
  PMove $h $x $y; Start-Sleep -Milliseconds 80
  $n = if ($Double) { 2 } else { 1 }
  for ($i = 0; $i -lt $n; $i++) {
    $l = LParam $h $x $y
    [W]::PostMessage($h, 0x201, [IntPtr]1, $l) | Out-Null; Start-Sleep -Milliseconds 50
    [W]::PostMessage($h, 0x202, [IntPtr]0, $l) | Out-Null; Start-Sleep -Milliseconds 80
  }
}
function PDrag($h, [int]$x, [int]$y, [int]$dx, [int]$dy) {
  PMove $h $x $y; [W]::PostMessage($h, 0x201, [IntPtr]1, (LParam $h $x $y)) | Out-Null
  for ($i = 1; $i -le 10; $i++) { PMove $h ($x + $dx * $i / 10) ($y + $dy * $i / 10) 1; Start-Sleep -Milliseconds 60 }
  [W]::PostMessage($h, 0x202, [IntPtr]0, (LParam $h ($x + $dx) ($y + $dy))) | Out-Null
}
function PKey($h, $vk) { [W]::PostMessage($h, 0x100, [IntPtr]$vk, [IntPtr]1) | Out-Null; Start-Sleep -Milliseconds 50; [W]::PostMessage($h, 0x101, [IntPtr]$vk, [IntPtr]0xC0000001) | Out-Null }
function Keys($k) { [System.Windows.Forms.SendKeys]::SendWait($k) }
