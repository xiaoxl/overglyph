Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace U -Name M -MemberDefinition '
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern System.IntPtr FindWindow(string c, string t);
[DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, System.UIntPtr e);'

function Shot($name) {
  $area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $image = New-Object System.Drawing.Bitmap $area.Width, $area.Height
  [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
  $image.Save("$env:RUNNER_TEMP/$name.png")
  "SHOT:${name}:" + [Convert]::ToBase64String([IO.File]::ReadAllBytes("$env:RUNNER_TEMP/$name.png"))
}
function Keys($keys, $wait = 500) { [System.Windows.Forms.SendKeys]::SendWait($keys); Start-Sleep -Milliseconds $wait }
function Click($x, $y, $times = 1) {
  [void][U.M]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 200
  1..$times | ForEach-Object { [U.M]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [U.M]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60 }
}
Add-Type -Namespace U -Name W -UsingNamespace System.Text -MemberDefinition '
public delegate bool Each(System.IntPtr h, System.IntPtr l);
[DllImport("user32.dll")] public static extern bool EnumWindows(Each f, System.IntPtr l);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint p);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(System.IntPtr h, StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool MoveWindow(System.IntPtr h, int x, int y, int w, int t, bool r);
[DllImport("user32.dll")] public static extern bool PostMessage(System.IntPtr h, uint m, System.IntPtr a, System.IntPtr b);
[DllImport("user32.dll")] public static extern bool GetWindowRect(System.IntPtr h, out R r);
public struct R { public int Left, Top, Right, Bottom; }'
function Drag($x, $y, $tx, $ty, $name) {
  [void][U.M]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 200
  [U.M]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 150
  foreach ($i in 1..30) { [void][U.M]::SetCursorPos($x + ($tx - $x) * $i / 30, $y + ($ty - $y) * $i / 30); [U.M]::mouse_event(1, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 25 }
  Start-Sleep -Milliseconds 500; if ($name) { Shot $name }
  [U.M]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 1500
}
# 程序的窗口：名字和位置
function Wins {
  $script:found = @()
  [void][U.W]::EnumWindows({ param($h, $l)
    $p = 0; [void][U.W]::GetWindowThreadProcessId($h, [ref]$p)
    if ($p -eq $app.Id -and [U.W]::IsWindowVisible($h)) {
      $s = New-Object System.Text.StringBuilder 200; [void][U.W]::GetWindowText($h, $s, 200)
      $r = New-Object U.W+R; [void][U.W]::GetWindowRect($h, [ref]$r)
      if ("$s") { $script:found += [pscustomobject]@{ Name = "$s"; Handle = $h; X = $r.Left; Y = $r.Top; W = $r.Right - $r.Left; H = $r.Bottom - $r.Top } }
    }; $true }, [IntPtr]::Zero)
  $script:found
}
function Said($what) { "---- $what"; Wins | ForEach-Object { "  $($_.Name)  $($_.X),$($_.Y) $($_.W)x$($_.H)" } }
function Cost($what) { $p = Get-Process -Id $app.Id; $t = $p.TotalProcessorTime; Start-Sleep 4; $p = Get-Process -Id $app.Id; "费用 ${what}：私有内存 {0:N0} MB，工作集 {1:N0} MB，空闲处理器 {2:N1}%，句柄 {3}" -f ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), (($p.TotalProcessorTime - $t).TotalSeconds / 4 * 100), $p.HandleCount }
function Pixel($x, $y) {
  $image = New-Object System.Drawing.Bitmap 1, 1
  [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($x, $y, 0, 0, $image.Size)
  $image.GetPixel(0, 0)
}

function Launch($arguments) {
  $script:app = if ($arguments) { Start-Process app/Overglyph.exe -ArgumentList $arguments -PassThru } else { Start-Process app/Overglyph.exe -PassThru }
  foreach ($i in 1..40) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { Start-Sleep 1; Keys "{ENTER}" 1500; break }; Start-Sleep -Milliseconds 200 }
  Start-Sleep 6
}
function Quit { $main = Wins | Where-Object { $_.Name -notmatch 'pdf' } | Select-Object -First 1; [void][U.W]::PostMessage($main.Handle, 16, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep 4; "程序还在: $(-not $app.HasExited)"; if (-not $app.HasExited) { Stop-Process -Id $app.Id } }

"==== plain"
$dir = "C:\work\one"; New-Item -ItemType Directory -Force $dir | Out-Null
$utf = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText("$dir\main.tex", "\documentclass{article}`n\begin{document}`n\section{One}`nText.`n\end{document}`n", $utf)
[IO.File]::WriteAllText("$dir\a.py", "import matplotlib.pyplot as plt`nplt.plot([1, 3, 2])`nplt.show()`n", $utf)
python -m pip install -q matplotlib
python -c "import matplotlib; matplotlib.use('Agg'); import matplotlib.pyplot as p; p.plot([1,2]); p.savefig(r'$dir\main.pdf')"
$data = "$env:LOCALAPPDATA\overglyph\data"; New-Item -ItemType Directory -Force $data | Out-Null
$pdf = @{ pdf = "$dir\main.pdf" }
$out = @{ place = @{ bounds = @(420, 90, 500, 560); scale = 100 }; panels = @($pdf); shown = $pdf }
$state = @{ lang = "zh"; trusted = @($dir); folder = $dir; files = @(); projects = @(@{ path = $dir; files = @("$dir\a.py", "$dir\main.tex"); outs = @($out) }) }
[IO.File]::WriteAllText("$data\state.json", ($state | ConvertTo-Json -Depth 9), $utf)
"==== 窗口"
Launch; Said "从记住的位置打开"; Shot "1restored"
$w = Wins | Where-Object { $_.Name -match 'pdf' } | Select-Object -First 1
if ($w) { [void][U.W]::MoveWindow($w.Handle, 300, 130, 620, 500, $true) }; Start-Sleep 1; Said "移动以后"; Quit
"记住的: $((Get-Content "$data\state.json" -Raw | ConvertFrom-Json).projects[0].outs | ConvertTo-Json -Depth 9 -Compress)"
Launch; Said "再打开"; Shot "2again"; Quit
"==== 复制"
$state.projects[0].outs = @(); $state.projects[0].files = @("$dir\main.tex", "$dir\a.py")
[IO.File]::WriteAllText("$data\state.json", ($state | ConvertTo-Json -Depth 9), $utf)
Launch
$w = Wins | Select-Object -First 1; [void][U.W]::MoveWindow($w.Handle, 0, 0, 1000, 720, $true); Start-Sleep 1
Click 420 130; Keys "^+{ENTER}" 15000; Shot "3plot"
[System.Windows.Forms.Clipboard]::Clear()
foreach ($x in 780, 795, 810, 825, 840, 855, 870, 885, 900) {
  Click $x 82; Start-Sleep -Milliseconds 400
  $formats = [System.Windows.Forms.Clipboard]::GetDataObject().GetFormats()
  if ($formats) { "剪贴板 点在 ${x}: $($formats -join ', ')"; break }
}
"剪贴板 普通图片: $([System.Windows.Forms.Clipboard]::ContainsImage())"
$png = [System.Windows.Forms.Clipboard]::GetDataObject().GetData("PNG")
if ($png) { $image = [System.Drawing.Image]::FromStream($png); "剪贴板 PNG: $($image.Width)x$($image.Height)" }
Shot "4copied"; Quit
exit 0
