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
function Pixel($x, $y) {
  $image = New-Object System.Drawing.Bitmap 1, 1
  [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($x, $y, 0, 0, $image.Size)
  $image.GetPixel(0, 0)
}
# 预览区的工具栏现在的样子
function Bar {
  $image = New-Object System.Drawing.Bitmap 360, 20
  [System.Drawing.Graphics]::FromImage($image).CopyFromScreen(620, 72, 0, 0, $image.Size)
  $stream = New-Object IO.MemoryStream; $image.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
  [Convert]::ToBase64String($stream.ToArray())
}
function Start-App($exe) {
  $script:app = Start-Process $exe -ArgumentList $dir, "$dir\a.md", "$dir\b.md", "$dir\a.pdf" -PassThru
  foreach ($i in 1..60) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { Start-Sleep 1; Keys "{ENTER}" 1500; break }; Start-Sleep -Milliseconds 200 }
  Start-Sleep 3
  $w = Wins | Select-Object -First 1
  [void][U.W]::MoveWindow($w.Handle, 0, 0, 1000, 480, $true); Start-Sleep 1
}
# 打开网页面板，输入本地文件，到红色的网页画出来为止
function Open-Web {
  Click 168 16; Keys "{DOWN 5}" 200; [void][U.M]::SetCursorPos(400, 300); Start-Sleep -Milliseconds 800
  $before = Bar; $watch = [Diagnostics.Stopwatch]::StartNew(); Keys "{ENTER}" 0
  while ($watch.Elapsed.TotalSeconds -lt 30 -and (Bar) -eq $before) { Start-Sleep -Milliseconds 20 }
  "面板用了 {0:N1} 秒" -f $watch.Elapsed.TotalSeconds
  Start-Sleep 1; Click 800 82; Start-Sleep -Milliseconds 300; Keys "$dir\p.html" 200; $watch.Restart(); Keys "{ENTER}" 0
  while ($watch.Elapsed.TotalSeconds -lt 30) { $c = Pixel 800 300; if ($c.R -gt 200 -and $c.G -lt 50) { break }; Start-Sleep -Milliseconds 20 }
  "网页用了 {0:N1} 秒" -f $watch.Elapsed.TotalSeconds
}

"==== plain"
@'
now <- function() as.numeric(Sys.time())
set.seed(1); d <- data.frame(x = rnorm(1e5), y = rnorm(1e5)); f <- tempfile()
for (aa in c("default", "none")) {
  png(f, 7, 5, "in", res = 200, antialias = aa); dev.control("enable")
  t <- now(); plot(d); t <- now() - t
  plot(1); w <- c(strwidth("Hello legend", "inches"), strheight("Hg", "inches"), strwidth("\u4e2d\u6587", "inches"), strwidth("mmmm", cex = .7, units = "inches"))
  dev.off(); cat("R", aa, round(t, 2), "s widths", round(w, 4), "\n")
}
dir.create("C:/work/big/out", recursive = TRUE)
pdf("C:/work/big/out/latex.pdf", 8.5, 11); par(mar = rep(1, 4)); plot.new(); text(.5, seq(.02, .98, .03), "The Trapezoidal Rule: enlarged text stays sharp"); invisible(dev.off())
jpeg("C:/work/big/p.jpg", 6000, 4000); par(mar = rep(0, 4)); image(matrix(runif(600), 30), col = rainbow(20)); invisible(dev.off())
'@ | Set-Content m.R
Rscript m.R
$dir = "C:\work\big"
[IO.File]::WriteAllText("$dir\latex.tex", "\documentclass{article}`n\begin{document}`nHello`n\end{document}`n")
[IO.File]::WriteAllText("$dir\b.md", "# 照片`n`n![图](p.jpg)`n")
[IO.File]::WriteAllText("$dir\a.py", "import matplotlib.pyplot as plt`nplt.plot([1, 3, 2])`n")
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\overglyph\data" | Out-Null
[IO.File]::WriteAllText("$env:LOCALAPPDATA\overglyph\data\state.json", '{"lang":"zh"}')
function Open($file) {
  $script:app = Start-Process app/Overglyph.exe -ArgumentList "`"$dir`"", "`"$dir\$file`"" -PassThru
  foreach ($i in 1..15) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { Start-Sleep 1; Keys "{ENTER}" 1500; break }; Start-Sleep -Milliseconds 200 }
  Start-Sleep 3; $w = Wins | Select-Object -First 1
  [void][U.W]::MoveWindow($w.Handle, 0, 0, 1000, 720, $true); Start-Sleep 2
}
function Shut { if (-not $app.HasExited) { Stop-Process -Id $app.Id }; Start-Sleep 1; Remove-Item "$env:LOCALAPPDATA\overglyph\data\state.json" -ErrorAction SilentlyContinue; [IO.File]::WriteAllText("$env:LOCALAPPDATA\overglyph\data\state.json", '{"lang":"zh"}') }
"==== 照片"
Open "b.md"; Start-Sleep 2; Shot "1photo"; Cost "一张 6000x4000 的照片"; Shut
"==== PDF"
Open "latex.tex"; Shot "2pdf"; Cost "PDF"
[void][U.M]::SetCursorPos(780, 300); Start-Sleep -Milliseconds 300
[System.Windows.Forms.SendKeys]::Flush()
Add-Type -Namespace U -Name K -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, System.UIntPtr e);'
[U.K]::keybd_event(0x11, 0, 0, [UIntPtr]::Zero)
1..40 | ForEach-Object { [U.M]::mouse_event(0x800, 0, 0, 120, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60 }
[U.K]::keybd_event(0x11, 0, 2, [UIntPtr]::Zero)
Start-Sleep 2; Shot "3zoom"; Cost "PDF 500%"; Shut
"==== Python"
Open "a.py"; Click 330 100; Keys "^+{ENTER}" 12000; Shot "4python"; Cost "Python 的图"
Click 858 84; Start-Sleep 1
"剪贴板里有图: $([System.Windows.Forms.Clipboard]::ContainsImage())"
Shut
exit 0
