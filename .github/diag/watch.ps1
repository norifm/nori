# Runs nori-desktop signed in to Navidrome's public demo, clicks around, and records whether the window
# answers, screenshots, every thread's stack and the app's log.
param([string]$Exe, [string]$Symbols = "")
$ErrorActionPreference = "Continue"
New-Item -ItemType Directory -Force out | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Ri, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
  public static void Click(int x, int y) { SetCursorPos(x, y); mouse_event(2,0,0,0,UIntPtr.Zero); mouse_event(4,0,0,0,UIntPtr.Zero); }
}
"@
function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("out/$name.png"); $g.Dispose(); $bmp.Dispose()
}
function Stacks($name) {
  $cdb = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe" -ErrorAction SilentlyContinue
  if (-not $cdb) { "no cdb" | Out-File "out/$name.txt"; return }
  $env:_NT_SYMBOL_PATH = "$Symbols;srv*C:\sym*https://msdl.microsoft.com/download/symbols"
  & $cdb.FullName -pv -p $script:p.Id -c ".reload; ~*kn 60; qd" > "out/$name.txt" 2>&1
}
$script:p = Start-Process $Exe -ArgumentList "--url","https://demo.navidrome.org","--user","demo","--password","demo" -PassThru -RedirectStandardOutput out/stdout.txt -RedirectStandardError out/stderr.txt
$hungStacks = 0
for ($i = 1; $i -le 60; $i++) {
  Start-Sleep -Seconds 5
  $q = Get-Process -Id $p.Id -ErrorAction SilentlyContinue
  if (-not $q) { "t=$($i*5)s exited code=$($p.ExitCode)" | Tee-Object -Append out/watch.txt; break }
  $q.Refresh(); $h = $q.MainWindowHandle
  $r = [IntPtr]::Zero; $sw = [Diagnostics.Stopwatch]::StartNew()
  $ok = [W]::SendMessageTimeout($h, 0, [IntPtr]::Zero, [IntPtr]::Zero, 2, 10000, [ref]$r) -ne [IntPtr]::Zero
  $ms = $sw.ElapsedMilliseconds
  "t=$($i*5)s answered=$ok in ${ms}ms hung=$([W]::IsHungAppWindow($h)) responding=$($q.Responding) title='$($q.MainWindowTitle)' cpu=$([math]::Round($q.CPU,1)) threads=$($q.Threads.Count) ws=$([math]::Round($q.WorkingSet64/1MB))MB" | Tee-Object -Append out/watch.txt
  if ((-not $ok -or $ms -gt 2000) -and $hungStacks -lt 3) { $hungStacks++; Shot "hung$hungStacks"; Stacks "stacks-hung$hungStacks" }
  $rect = New-Object W+R; [void][W]::GetWindowRect($h, [ref]$rect)
  $wd = $rect.Ri - $rect.L; $ht = $rect.B - $rect.T
  function At($x, $y) { [void][W]::SetForegroundWindow($h); [W]::Click($rect.L + $x, $rect.T + $y) }
  function Wheel($n) { for ($k = 0; $k -lt $n; $k++) { [W]::mouse_event(0x800, 0, 0, [uint32]4294967176, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60 } }
  switch ($i) {
    4  { Shot "t20-home" }
    5  { At 259 312 }
    8  { Shot "t40-resumed" }
    9  { At 487 63 }
    11 { Shot "t55-songs"; [W]::SetCursorPos($rect.L + 400, $rect.T + 450); Wheel 40 }
    13 { Shot "t65-songs-scrolled"; [W]::SetCursorPos($rect.L + 400, $rect.T + 450); [W]::Click($rect.L + 400, $rect.T + 450); Start-Sleep -Milliseconds 100; [W]::Click($rect.L + 400, $rect.T + 450) }
    15 { Shot "t75-song-played" }
    16 { At 279 63 }
    18 { Shot "t90-albums"; [W]::SetCursorPos($rect.L + 400, $rect.T + 450); Wheel 60 }
    20 { Shot "t100-albums-scrolled"; At 392 63 }
    22 { Shot "t110-artists"; [W]::SetCursorPos($rect.L + 200, $rect.T + 450); Wheel 60 }
    24 { Shot "t120-artists-scrolled"; At 173 63 }
    30 { Shot "t150" }
    45 { Shot "t225" }
    59 { Shot "t295"; Stacks "stacks-end" }
  }
}
}
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Copy-Item -Recurse "$env:LOCALAPPDATA\nori\logs" out/logs -ErrorAction SilentlyContinue
Get-ChildItem -Recurse "$env:LOCALAPPDATA\nori" -ErrorAction SilentlyContinue | Select-Object FullName, Length | Format-Table -AutoSize | Out-File out/data-files.txt
Get-Content out/watch.txt
