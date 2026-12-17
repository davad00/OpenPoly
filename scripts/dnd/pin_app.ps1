# Pin the OpenPoly window topmost on the left of the screen (0,0 900x760).
Add-Type 'using System; using System.Runtime.InteropServices; public static class TMApp { [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int ht, uint f); [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t); }'
$h = [TMApp]::FindWindow('Zed::Window', 'OpenPoly')
if ($h -eq [IntPtr]::Zero) { 'app window not found'; exit 1 }
[void][TMApp]::SetWindowPos($h, [IntPtr](-1), 0, 0, 900, 760, 0x40)
'app pinned'
