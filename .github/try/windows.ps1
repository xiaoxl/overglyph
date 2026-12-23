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

"==== 时间"
cargo build --release --quiet -p quicktex --example watch
New-Item -ItemType Directory -Force C:/work | Out-Null
Copy-Item -Recurse demo C:/work/demo -Force
Set-Location C:/work/demo
function Mk { $t = Measure-Command { latexmk -lualatex -synctex=1 -interaction=nonstopmode -file-line-error -outdir=out latex.tex *> mk.txt }; "费用 latexmk $($t.TotalSeconds) 秒，返回 $LASTEXITCODE" }
$src = [IO.File]::ReadAllText("C:/work/demo/latex.tex")
function Edit($k) { [IO.File]::WriteAllText("C:/work/demo/latex.tex", $src.Replace("\end{document}", "Edited $k.`n\end{document}")) }
Mk; if ($LASTEXITCODE) { Select-String -Path mk.txt -Pattern "not found|^!|:\d+: " | Select-Object -First 8 | ForEach-Object { "Problem $($_.Line)" } }
Edit "a"; Mk; Edit "b"; Mk
$exe = (Get-ChildItem $env:GITHUB_WORKSPACE/target/release/examples/watch.exe).FullName
$p = Start-Process $exe -ArgumentList "lualatex", "latex.tex" -PassThru -NoNewWindow -RedirectStandardOutput w.txt
foreach ($k in 1..4) { Start-Sleep 6; Edit "c$k" }
Start-Sleep 6
Get-Process lualatex, luahbtex, luatex -ErrorAction SilentlyContinue | ForEach-Object { "费用 $($_.Name) 私有内存 $([int]($_.PrivateMemorySize64/1MB)) MB" }
Stop-Process -Id $p.Id; Start-Sleep 2
"留下的引擎：$((Get-Process lualatex, luahbtex, luatex -ErrorAction SilentlyContinue | Measure-Object).Count)"
Get-Content w.txt | ForEach-Object { "费用 $_" }
exit 0
