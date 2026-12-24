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
function Launch($exe) {
  $script:app = Start-Process $exe -ArgumentList "`"$dir`"", "`"$dir\body_v2.tex`"" -PassThru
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
"==== 本来的优先级：$((Get-Process -Id $PID).PriorityClass)"
(Get-Process -Id $PID).PriorityClass = 'Normal'
"==== 改成：$((Get-Process -Id $PID).PriorityClass)"
$script:seen = @{}
function Peek { Get-Process | Where-Object { $_.Name -match 'latex|luahb|perl' } | ForEach-Object { $script:seen["$($_.Name) $($_.PriorityClass)"] = 1 } }
function Peeked($what) { "==== $name ${what}时的优先级：" + (($script:seen.Keys | Sort-Object) -join '，'); $script:seen = @{} }
"==== 杀毒：$((Get-MpComputerStatus).RealTimeProtectionEnabled)"
$utf = New-Object Text.UTF8Encoding $false
$data = "$env:LOCALAPPDATA\overglyph\data"; $config = "$env:APPDATA\overglyph"
New-Item -ItemType Directory -Force $data, $config | Out-Null
$pre = "\documentclass[12pt]{amsart}`n\usepackage{amsmath,amssymb}`n\usepackage{unicode-math}`n\usepackage[margin=2.5cm]{geometry}`n\usepackage{graphicx}`n\title{T}\author{A, B}\date{\today}`n\newtheorem{thm}{Theorem}[section]`n\begin{document}`n\maketitle`n"
$text = ""
foreach ($i in 0..7) {
  $text += "\section{Part $i}\label{s$i}`n"
  foreach ($j in 0..5) { $text += ("Some plain words about nothing in particular, see \ref{s$i}. " * 6) + "`n`n\begin{thm}\label{t$i-$j} A claim. \end{thm}`n\begin{equation}\label{e$i-$j}\int_0^$j f(x)\,dx = \sum_{k=1}^n \frac{a_k}{k^2}\end{equation}`n`n" }
}
# 等到 PDF 换新，说用了多久、是不是完整编译
function Wait-Pdf($what, $before) {
  $begun = Get-Date; $pdf = "$dir\out\main_v2.pdf"
  while (((Get-Date) - $begun).TotalSeconds -lt 30) {
    if ((Test-Path $pdf) -and (Get-Item $pdf).LastWriteTimeUtc -gt $before) {
      Start-Sleep -Milliseconds 700
      "==== $name ${what}：{0:N1} 秒，完整编译 {1}" -f (((Get-Date) - $begun).TotalSeconds - 0.7), (Test-Path "$dir\out\main_v2.fdb_latexmk"); return
    }
    Start-Sleep -Milliseconds 50; Peek
  }
  "==== $name ${what}：30 秒没有更新，out 里有 $((Get-ChildItem "$dir\out" -Filter *.pdf -ErrorAction Ignore).Name)"
}

$cores = [Environment]::ProcessorCount
foreach ($case in @("旧版空闲", "old", 0), @("新版空闲", "app", 0), @("旧版满载", "old", $cores), @("新版满载", "app", $cores), @("新版两倍满载", "app", (2 * $cores))) {
  $name, $exe, $many = $case; $dir = "C:\work\two"
  Remove-Item -Recurse -Force $dir -ErrorAction Ignore; New-Item -ItemType Directory -Force $dir | Out-Null
  [IO.File]::WriteAllText("$dir\main.tex", $pre + "\input{body.tex}`n\end{document}`n", $utf)
  [IO.File]::WriteAllText("$dir\main_v2.tex", $pre + "\input{body_v2.tex}`n\end{document}`n", $utf)
  [IO.File]::WriteAllText("$dir\body.tex", "Old text.`n", $utf); [IO.File]::WriteAllText("$dir\body_v2.tex", $text, $utf)
  [IO.File]::WriteAllText("$config\settings.toml", "", $utf)
  [IO.File]::WriteAllText("$data\state.json", (@{ lang = "zh"; trusted = @($dir) } | ConvertTo-Json -Depth 9), $utf)
  $env:OVERGLYPH_PACE = "$env:RUNNER_TEMP\pace-$name"; [IO.File]::WriteAllText($env:OVERGLYPH_PACE, "")
  Launch "$exe/Overglyph.exe"
  Click 400 300; Keys "^{HOME}" 300; Keys "{DOWN 1}{END}" 300
  $t = (Get-Date).ToUniversalTime(); Keys " first words" 100; Wait-Pdf "直接写" $t; Start-Sleep 6
  $busy = @(); if ($many) { $busy = 1..$many | ForEach-Object { Start-Process powershell -ArgumentList '-NoProfile -Command "while(1){}"' -WindowStyle Hidden -PassThru }; Start-Sleep 5; Click 400 300; Keys "{END}" 300 }
  "==== $name 处理器：{0:N0}%" -f (Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average
  foreach ($n in 1..3) { $t = (Get-Date).ToUniversalTime(); Keys " typed$n" 100; Wait-Pdf "边写$n" $t; Start-Sleep 3 }
  Peeked "停下"; if ($many) { Shot "live-$exe-$many" }
  foreach ($n in 1..3) { $t = (Get-Date).ToUniversalTime(); Keys " saved$n" 100; Keys "^s" 10; Wait-Pdf "保存$n" $t; Start-Sleep 3 }
  Peeked "保存"
  "==== $name 程序：" + ((Get-Process | Where-Object { $_.Name -match 'overglyph|tex' } | ForEach-Object { "{0} {1:N0} MB {2}" -f $_.Name, ($_.WorkingSet64 / 1MB), $_.PriorityClass }) -join "；")
  Start-Sleep 1; [IO.File]::WriteAllText($env:OVERGLYPH_PACE, "")
  foreach ($r in 1..12) { foreach ($c in "quick words ".ToCharArray()) { Keys "$c" 60 }; Peek; if ($many -and $r -eq 8) { Shot "type-$exe-$many" }; Start-Sleep -Milliseconds 500 }
  Peeked "打字"
  Start-Sleep 2; Stats $name
  $busy | ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction Ignore }
  Click 118 16; Start-Sleep 1; Keys "{UP}" 300; Keys "{ENTER}" 1500; "==== 记录"; Get-Clipboard; "==== 记录完"
  Stop-Process -Id $app.Id; Start-Sleep 2
}
