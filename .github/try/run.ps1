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


"==== plain"
$dir = "C:\work\论文 一"; $tex = "$dir\main.tex"; $out = "$dir\out"
New-Item -ItemType Directory -Force "$dir\ch" | Out-Null
[IO.File]::WriteAllText($tex, "\documentclass{article}`r`n\begin{document}`r`nFirst paragraph.`r`n`r`n\include{ch/one}`r`n\end{document}`r`n")
[IO.File]::WriteAllText("$dir\ch\one.tex", "Chapter text.`r`n")
# Let TeX build its font cache first.
New-Item -ItemType Directory -Force C:\work\warm | Out-Null
[IO.File]::WriteAllText("C:\work\warm\a.tex", "\documentclass{article}\begin{document}x\end{document}")
Push-Location C:\work\warm; latexmk -lualatex -outdir=out -synctex=1 -interaction=nonstopmode -pvc- -pv- ./a.tex > said.txt 2> err.txt; Get-Content said.txt | Select-String "Latexmk|targets|output|log"; Get-Content err.txt; Pop-Location
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\triscript\data" | Out-Null
[IO.File]::WriteAllText("$env:LOCALAPPDATA\triscript\data\state.json", '{"lang":"zh"}')
$app = Start-Process app/Overglyph.exe -ArgumentList "`"$dir`"", "`"$tex`"" -PassThru
foreach ($i in 1..100) { if ([U.M]::FindWindow("#32770", "Warning") -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 200 }
Start-Sleep 2; Shot "0trust"; Keys "{ENTER}" 2000
Keys "^{HOME}"; Keys "{DOWN}{DOWN}{END}" 300; Keys "{ENTER}" 300
Keys "\begin{{}center{}}" 800; Keys "Inside" 3500
[IO.File]::WriteAllText("$dir\main.pdf", "old")
"---- 自动补 end，自动保存"; Get-Content $tex; Shot "1begin"
Keys "^/" 3500
"---- 注释"; Get-Content $tex; Shot "2comment"
Keys "^/" 3500
"---- 取消"; Get-Content $tex
Keys "^%b"
foreach ($i in 1..60) { if (Test-Path "$out\main.synctex.gz") { break }; Start-Sleep 1 }
Start-Sleep 7
"---- 编译等了 $i 秒"; Get-ChildItem $dir -Recurse -File | ForEach-Object { $_.FullName }
Shot "3built"
$before = (Get-Item "$out\main.pdf").LastWriteTime
Keys " AGAIN" 12000
"自动编译: " + ((Get-Item "$out\main.pdf").LastWriteTime -gt $before)
Keys "{HOME}+{END}" 1500; Shot "4selected"

"==== git"
git config --global user.name Tester; git config --global user.email t@example.com
Keys "^+g" 1500; Shot "5git"
Click 63 168; Start-Sleep 3
Click 100 121; Keys "first" 800; Shot "6init"
Click 115 172; Start-Sleep 4
git -C $dir log --stat --format=%s; git -C $dir status --short
[IO.File]::WriteAllText("$dir\notes.md", "new`r`n")
Click 420 128; Keys "{END} more words" 4000
Click 60 228; Start-Sleep 2; Shot "7diff"
Click 194 254; Start-Sleep 2; Shot "8discard"
Keys "{ENTER}" 3000; Shot "9after"
"notes.md 还在: " + (Test-Path "$dir\notes.md")
git init -q --bare -b main C:\work\r.git
git -C $dir remote add origin C:\work\r.git
Click 420 128; Keys "^+g" 3000
Click 199 86; Start-Sleep 5; Shot "10push"
git -C C:\work\r.git log --oneline --all; git -C C:\work\r.git branch
"==== 设置"
Keys "^," 3000; Shot "11settings"
$file = Get-ChildItem $env:APPDATA, $env:LOCALAPPDATA -Recurse -Filter settings.toml -ErrorAction SilentlyContinue | Where-Object FullName -like "*overglyph*" | Select-Object -First 1
$file.FullName; $text = [IO.File]::ReadAllText($file.FullName); "CRLF: " + $text.Contains("`r`n")
[IO.File]::WriteAllText($file.FullName, $text.Replace('theme = "auto"', 'theme = "dark"').Replace('editor_font = ""', 'editor_font = "Consolas"'))
Start-Sleep 4; Shot "12dark"
Keys "^{TAB}" 1000; Keys "^{=}" 300; Keys "^{=}" 1500; Shot "13larger"
Select-String -Path $file.FullName -Pattern "editor_font_size =", "theme ="
"==== 粘贴图片"
[IO.File]::WriteAllText($tex, "\documentclass{article}`r`n\usepackage{graphicx,hyperref}`r`n\begin{document}`r`n\section{One}`r`nWords.`r`n\newpage`r`n\section{Two}`r`n`r`n\end{document}`r`n")
Start-Sleep 3
[System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile("$env:RUNNER_TEMP/12dark.png"))
Keys "^{END}{UP}{UP}" 500; Keys "^v" 2500; Keys "Shot" 500; Shot "14pasted"
Keys "^%b" 20000
$named = New-Object System.Collections.Specialized.StringCollection; [void]$named.Add("$env:RUNNER_TEMP\13larger.png")
[System.Windows.Forms.Clipboard]::SetFileDropList($named)
Keys "^{END}{UP}{UP}{END}" 500; Keys "^v" 2500
Get-ChildItem "$dir\assets" -Recurse -File | ForEach-Object { "$($_.FullName) $($_.Length)" }
Shot "15file"; Keys "^s" 1000; Get-Content $tex
Stop-Process -Id $app.Id
Get-ChildItem app | ForEach-Object { "$($_.Name) $($_.Length)" }
"旧文件夹还在: " + (Test-Path "$env:LOCALAPPDATA\triscript\data"); Get-ChildItem "$env:LOCALAPPDATA\overglyph\data" | ForEach-Object { $_.Name }
