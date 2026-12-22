Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace U -Name M -MemberDefinition '
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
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

function Try-Folder($tag, $dir) {
  "==== $tag $dir"
  New-Item -ItemType Directory -Force $dir | Out-Null
  $tex = "$dir\main.tex"; $pdf = "$dir\main.pdf"
  $body = 1..12 | ForEach-Object { "Paragraph $_ has some words that fill the line until it wraps around in the output of the document.`r`n" }
  [IO.File]::WriteAllText($tex, "\documentclass{article}`r`n\begin{document}`r`n" + ($body -join "`r`n") + "`r`n\end{document}`r`n")
  $app = Start-Process app/Triscript.exe -ArgumentList "`"$dir`"", "`"$tex`"" -PassThru
  Start-Sleep 7
  Shot "$tag-1open"
  Keys "^{HOME}"; Keys "{DOWN}{DOWN}{END}"; Keys " AUTOSAVED" 4500
  "自动保存: " + [bool](Select-String -Path $tex -Pattern AUTOSAVED -Quiet)
  Shot "$tag-2typed"
  if (-not (Select-String -Path $tex -Pattern AUTOSAVED -Quiet)) {
    Keys "^s" 1500; "Ctrl+S 保存: " + [bool](Select-String -Path $tex -Pattern AUTOSAVED -Quiet)
  }
  Keys "^%b" 2500
  Shot "$tag-3ask"
  Keys "{ENTER}"
  foreach ($i in 1..90) { if ((Test-Path $pdf) -and (Test-Path "$dir\main.synctex.gz")) { break }; Start-Sleep 1 }
  "编译等了 $i 秒"; Start-Sleep 6
  Get-ChildItem $dir | Format-Table Name, Length, LastWriteTime | Out-String
  Shot "$tag-4built"
  $before = (Get-Item $pdf -ErrorAction SilentlyContinue).LastWriteTime
  Keys " AGAIN" 14000
  "第二次自动保存: " + [bool](Select-String -Path $tex -Pattern AGAIN -Quiet)
  "自动编译: " + ((Get-Item $pdf -ErrorAction SilentlyContinue).LastWriteTime -gt $before)
  Shot "$tag-5rebuilt"
  Keys "^{HOME}"; Keys "{DOWN 4}"; Keys "+{DOWN}" 1500
  Shot "$tag-6selected"
  Keys "{DOWN 4}"; Keys "^%j" 1500
  Shot "$tag-7jump"
  Click 820 300 2; Start-Sleep 2
  Shot "$tag-8pdf"
  if (Test-Path "$dir\main.synctex.gz") {
    $in = New-Object IO.Compression.GZipStream ([IO.File]::OpenRead("$dir\main.synctex.gz")), ([IO.Compression.CompressionMode]::Decompress)
    (New-Object IO.StreamReader $in).ReadToEnd().Split("`n") | Where-Object { $_ -match "^Input.*(main|article)" }
  }
  Stop-Process -Id $app.Id -ErrorAction SilentlyContinue
  Start-Sleep 1
}

# 编译迟迟不结束时，看是哪个程序还在运行
function Procs($app) {
  $all = Get-CimInstance Win32_Process
  $ids = @($app.Id); $out = @()
  while ($ids) { $kids = $all | Where-Object { $_.ParentProcessId -in $ids -and $_.ProcessId -ne 0 }; $out += $kids; $ids = @($kids.ProcessId) }
  $out | ForEach-Object { "  $($_.ParentProcessId) > $($_.ProcessId) $($_.Name) CPU $([math]::Round(($_.UserModeTime + $_.KernelModeTime) / 1e7, 1)) :: $($_.CommandLine)" }
}
function Watch-Build($tag, $dir) {
  "==== $tag $dir"
  New-Item -ItemType Directory -Force $dir | Out-Null
  [IO.File]::WriteAllText("$dir\main.tex", "\documentclass{article}`r`n\begin{document}`r`nHello.`r`n\end{document}`r`n")
  $app = Start-Process app/Triscript.exe -ArgumentList "`"$dir`"", "`"$dir\main.tex`"" -PassThru
  Start-Sleep 6; Keys "^%b" 2500; Keys "{ENTER}" 1000
  $quiet = 0
  foreach ($i in 1..60) {
    $p = Procs $app
    if ($p) { $quiet = 0; if ($i % 3 -eq 1) { "[$([DateTime]::Now.ToString('HH:mm:ss'))]"; $p } } elseif (++$quiet -ge 3) { break }
    Start-Sleep 2
  }
  "[$([DateTime]::Now.ToString('HH:mm:ss'))] 没有子进程了，第 $i 次"
  Get-ChildItem $dir -Recurse -File | Format-Table Name, Length, LastWriteTime | Out-String
  Shot "$tag"
  Stop-Process -Id $app.Id
}
"==== plain"
Watch-Build first C:\work\one
Watch-Build second C:\work\two
