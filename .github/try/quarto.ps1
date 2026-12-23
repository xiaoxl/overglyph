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
function Quartos { @(Get-Process q2 -ErrorAction SilentlyContinue).Count }

"==== plain"
"q2: " + (q2 --version) + "; " + (pandoc --version | Select-Object -First 1)
$dir = "C:\work\论文 一"; $doc = "$dir\note.qmd"
New-Item -ItemType Directory -Force $dir | Out-Null
$words = 1..12 | ForEach-Object { "Paragraph number $_ has some words that fill a line and then a few more words so that it wraps.`n" }
$body = "---`ntitle: Sample`nformat:`n  html: default`n  pdf:`n    documentclass: article`n---`n`n# First`n`nHello there, this is the first paragraph.`n`n`$`$`na^2 + b^2 = c^2`n`$`$ {#eq-a}`n`n" + ($words -join "`n") + "`n# Last`n`nThe end, see @eq-a.`n"
[IO.File]::WriteAllText($doc, $body)
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\overglyph\data" | Out-Null
[IO.File]::WriteAllText("$env:LOCALAPPDATA\overglyph\data\state.json", '{"lang":"zh"}')
$app = Start-Process app/Overglyph.exe -ArgumentList "`"$dir`"", "`"$doc`"" -PassThru
foreach ($i in 1..100) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 200 }
Start-Sleep 2; Keys "{ENTER}" 2000
Keys "^%p"
foreach ($i in 1..60) { if (Quartos) { break }; Start-Sleep -Milliseconds 500 }
Start-Sleep 12; Shot "1live"
"q2 进程: $(Quartos)"
Keys "^{HOME}" 300; Keys "{DOWN 10}" 300; Keys "{HOME}+{END}" 1500; Shot "2marked"
Keys "{END} LIVE" 4000; Shot "3updated"
Click 800 330; Start-Sleep 1; Click 800 330 2; Start-Sleep 2; Shot "4jumped"
"==== PDF"
Keys "^+b" 1000
foreach ($i in 1..90) { if (Test-Path "$dir\note.pdf") { break }; Start-Sleep 1 }
Start-Sleep 5; "PDF 等了 $i 秒"; Shot "5pdf"
Click 420 300; Keys "^{HOME}" 300; Keys "{DOWN 10}" 300; Keys "{HOME}+{END}" 1500; Shot "6pdfmarked"
Get-ChildItem $dir -Recurse -File | ForEach-Object { $_.FullName }
"==== 关闭"
Keys "%{F4}" 4000; "程序还在: $(-not $app.HasExited); q2 进程: $(Quartos)"
Shot "7closed"
if (-not $app.HasExited) { Stop-Process -Id $app.Id }
"==== 强行结束"
$app = Start-Process app/Overglyph.exe -ArgumentList "`"$dir`"", "`"$doc`"" -PassThru
Start-Sleep 5; Keys "{ENTER}" 1500; Keys "^%p" 12000; "q2 进程: $(Quartos)"
Stop-Process -Id $app.Id -Force; Start-Sleep 3; "强行结束后 q2 进程: $(Quartos)"
Get-Content "$env:LOCALAPPDATA\overglyph\data\state.json"
