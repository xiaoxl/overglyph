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
function Launch {
  $script:app = Start-Process app/Overglyph.exe -ArgumentList $dir, "$dir\main.tex" -PassThru
  foreach ($i in 1..40) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { Start-Sleep 1; Keys "{ENTER}" 1500; break }; Start-Sleep -Milliseconds 200 }
  Start-Sleep 4
  $w = Wins | Select-Object -First 1; [void][U.W]::MoveWindow($w.Handle, 0, 0, 1000, 700, $true); Start-Sleep 1
}
function Stats($name) {
  foreach ($kind in "key", "stall") {
    $v = @(Get-Content $env:OVERGLYPH_PACE | Where-Object { $_ -like "$kind *" } | ForEach-Object { [double]$_.Split(" ")[1] } | Sort-Object)
    if ($v.Count) { "==== $name ${kind}：{0} 次，中位 {1:N0}，95% {2:N0}，最长 {3:N0} 毫秒" -f $v.Count, $v[[int][math]::Floor($v.Count / 2)], $v[[int][math]::Floor($v.Count * .95)], $v[-1] } else { "==== $name ${kind}：没有" }
  }
}
"==== plain"
$dir = "C:\work\one"; New-Item -ItemType Directory -Force $dir | Out-Null
$utf = New-Object Text.UTF8Encoding $false
$text = "\documentclass{article}`n\usepackage{amsmath,amsthm,hyperref}`n\newtheorem{thm}{Theorem}[section]`n\begin{document}`n\tableofcontents`n"
foreach ($i in 0..39) {
  $text += "\section{Part $i}\label{s$i}`n"
  foreach ($j in 0..5) { $text += ("Some plain words about nothing in particular, see \ref{s$i}. " * 6) + "`n`n\begin{thm}\label{t$i-$j} A claim. \end{thm}`n\begin{equation}\label{e$i-$j}\int_0^$j f(x)\,dx = \sum_{k=1}^n \frac{a_k}{k^2}\end{equation}`n`n" }
}
$data = "$env:LOCALAPPDATA\overglyph\data"; $config = "$env:APPDATA\overglyph"
New-Item -ItemType Directory -Force $data, $config | Out-Null
# 只剩 uv 的 Python
$env:PATH = ($env:PATH.Split(";") | Where-Object { $_ -notmatch "Python|WindowsApps" }) -join ";"
$words = " quick words here now"
foreach ($mode in "live", "off") {
  [IO.File]::WriteAllText("$dir\main.tex", $text + "\end{document}`n", $utf); Remove-Item -Recurse -Force "$dir\out" -ErrorAction Ignore
  [IO.File]::WriteAllText("$config\settings.toml", $(if ($mode -eq "off") { "latex_live = false`n" } else { "" }), $utf)
  [IO.File]::WriteAllText("$data\state.json", (@{ lang = "zh"; trusted = @($dir) } | ConvertTo-Json -Depth 9), $utf)
  $env:OVERGLYPH_PACE = "$env:RUNNER_TEMP\pace-$mode"
  Launch
  Keys "^%b" 25000
  Click 400 300; Keys "^{END}" 400; Keys "{UP 3}" 300; Keys "{END}" 500
  Start-Sleep 1; [IO.File]::WriteAllText($env:OVERGLYPH_PACE, "")
  foreach ($n in 1..12) { foreach ($c in $words.ToCharArray()) { Keys "$c" 60 }; Start-Sleep -Milliseconds $(if ($n % 3) { 500 } else { 1200 }) }
  Start-Sleep 3; Stats $mode; Shot $mode
  if ($mode -eq "live") {
    Keys "^s" 5000; Shot saved
    Keys " \oops " 300; Keys "^s" 9000; Shot error1
    Keys " more " 300; Keys "^s" 6000; Shot error2
    Keys " `$x{DELETE}" 300; Keys "{UP 5}" 2500; Shot held
    # 改好，关掉，再打开直接写，不按保存
    Stop-Process -Id $app.Id; Start-Sleep 2
    [IO.File]::WriteAllText("$dir\main.tex", $text + "The end \oops here.`n`nLast words.`n\end{document}`n", $utf)
    [IO.File]::WriteAllText($env:OVERGLYPH_PACE, "")
    Launch; Shot opened
    Keys "^%b" 20000; Stop-Process -Id $app.Id; Start-Sleep 2
    "记录："; Get-ChildItem "$dir\out" | Select-Object -ExpandProperty Name
    Launch
    Click 400 300; Keys "^{END}" 400; Keys "{UP 2}" 300; Keys "{END}" 500
    Keys " reopened" 200
    foreach ($n in 1..20) { if (-not (Test-Path "$dir\out\main.fdb_latexmk")) { "==== 重开以后 $($n * 0.5) 秒更新"; break }; Start-Sleep -Milliseconds 500 }
    Start-Sleep 4; Shot reopened
    # 鼠标扫过正文，找到有说明的地方
    foreach ($y in 440, 461, 482, 503, 524, 545, 566, 587) { [void][U.M]::SetCursorPos(372, $y); Start-Sleep -Milliseconds 300; Shot "hover$y" }
    Click 118 16; Start-Sleep 1; Shot menu; Keys "{ESC}" 500
  }
  Stop-Process -Id $app.Id; Start-Sleep 2
}
"==== 留下的引擎"
Get-Process lualatex, luahbtex -ErrorAction Ignore | Select-Object -ExpandProperty Name
