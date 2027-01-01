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

# Updates the real program by pressing the button, and looks at what is left afterwards.
$home_ = "C:\work\app"; $site = "C:\work\site"
New-Item -ItemType Directory -Force $home_, "$site\Overglyph", "$env:APPDATA\overglyph" | Out-Null
[IO.File]::WriteAllText("$env:APPDATA\overglyph\settings.toml", "language = `"en`"`n")
Copy-Item target\debug\overglyph.exe "$home_\Overglyph.exe"; [IO.File]::WriteAllText("$home_\overglyph-cli.exe", "old")
[IO.File]::WriteAllText("$home_\mine.txt", "mine"); [IO.File]::WriteAllText("C:\work\note.md", "# A note`n")
# The new one has a little more at its end, which Windows doesn't mind
$bytes = [IO.File]::ReadAllBytes("$home_\Overglyph.exe") + [Text.Encoding]::ASCII.GetBytes("NEW")
[IO.File]::WriteAllBytes("$site\Overglyph\Overglyph.exe", [byte[]]$bytes); [IO.File]::WriteAllText("$site\Overglyph\overglyph-cli.exe", "new")
Push-Location $site; 7z a -tzip -mx1 new.zip Overglyph | Out-Null
$sum = (Get-FileHash new.zip -Algorithm SHA256).Hash.ToLower()
@{ tag_name = "v9.0.0"; html_url = ""; assets = @(@{ browser_download_url = "http://127.0.0.1:8123/new.zip"; size = (Get-Item new.zip).Length; digest = "sha256:$sum" }) } | ConvertTo-Json -Depth 5 | Set-Content latest.json
Pop-Location
$server = Start-Process python -ArgumentList "-m http.server 8123 --bind 127.0.0.1 --directory $site" -WindowStyle Hidden -PassThru
$app = Start-Process "$home_\Overglyph.exe" -ArgumentList "C:\work\note.md" -PassThru
Start-Sleep 8
$w = [IntPtr]::Zero
[void][U.W]::EnumWindows({ param($h, $l)
  $p = 0; [void][U.W]::GetWindowThreadProcessId($h, [ref]$p)
  $s = New-Object System.Text.StringBuilder 200; [void][U.W]::GetWindowText($h, $s, 200)
  if ($p -eq $app.Id -and [U.W]::IsWindowVisible($h) -and "$s" -match "Overglyph$") { $script:w = $h }; $true }, [IntPtr]::Zero)
[void][U.W]::MoveWindow($w, 0, 0, 1000, 700, $true); Start-Sleep 1
Click 500 400; Keys "{F1}" 1000; Keys "update" 1000; Keys "{ENTER}" 4000; Shot "found"
Click 397 256; $begun = Get-Date; $new = $null
while (-not $new -and ((Get-Date) - $begun).TotalSeconds -lt 60) {
  Start-Sleep -Milliseconds 200
  $new = Get-Process Overglyph -ErrorAction Ignore | Where-Object { $_.Id -ne $app.Id }
}
"==== restarted after {0:N1} s" -f ((Get-Date) - $begun).TotalSeconds
Start-Sleep 12; Shot "after"
$tail = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes("$home_\Overglyph.exe")[-3..-1])
$files = (Get-ChildItem -Force $home_ | Sort-Object Name).Name -join " "
$running = @(Get-Process Overglyph -ErrorAction Ignore)
"==== program: $tail; companion: $(Get-Content "$home_\overglyph-cli.exe"); files: $files; running: $($running.Count), title: $($running.MainWindowTitle)"
$good = $tail -eq "NEW" -and $running.Count -eq 1 -and $files -eq "mine.txt Overglyph.exe overglyph-cli.exe"
$running | Stop-Process; Stop-Process -Id $server.Id
exit [int](-not $good)
