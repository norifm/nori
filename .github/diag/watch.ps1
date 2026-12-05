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
  switch ($i) {
    4  { Shot "t20-home" }
    8  { [void][W]::SetForegroundWindow($h); [W]::Click($rect.L + [int]($wd*0.25), $rect.T + [int]($ht*0.35)); }
    10 { Shot "t50-clicked" }
    11 { [W]::Click($rect.L + [int]($wd*0.25), $rect.T + [int]($ht*0.35)); Start-Sleep -Milliseconds 120; [W]::Click($rect.L + [int]($wd*0.25), $rect.T + [int]($ht*0.35)) }
    13 { Shot "t65"; [System.Windows.Forms.SendKeys]::SendWait(" ") }
    16 { Shot "t80" }
    18 { [W]::Click($rect.L + [int]($wd*0.5), $rect.T + [int]($ht*0.5)); Start-Sleep -Milliseconds 120; [W]::Click($rect.L + [int]($wd*0.5), $rect.T + [int]($ht*0.5)) }
    20 { Shot "t100" }
    30 { Shot "t150" }
    59 { Shot "t295"; Stacks "stacks-end" }
  }
}
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Copy-Item -Recurse "$env:LOCALAPPDATA\nori\logs" out/logs -ErrorAction SilentlyContinue
Get-ChildItem -Recurse "$env:LOCALAPPDATA\nori" -ErrorAction SilentlyContinue | Select-Object FullName, Length | Format-Table -AutoSize | Out-File out/data-files.txt
Get-Content out/watch.txt
