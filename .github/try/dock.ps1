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
function Drag($x, $y, $tx, $ty, $name) {
  [void][U.M]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 200
  [U.M]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 150
  foreach ($i in 1..30) { [void][U.M]::SetCursorPos($x + ($tx - $x) * $i / 30, $y + ($ty - $y) * $i / 30); [U.M]::mouse_event(1, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 25 }
  Start-Sleep -Milliseconds 500; if ($name) { Shot $name }
  [U.M]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 1200
}
function Said { "---- $args"; Get-Content $log -Encoding utf8 | Select-Object -Skip $script:seen; $script:seen = @(Get-Content $log).Count }

"==== plain"
$log = "$env:RUNNER_TEMP\dock.log"; $script:seen = 0
# 一页的 PDF，用浏览器做
$html = "$env:RUNNER_TEMP\a.html"; "<h1>PDF page</h1><p>Some words.</p>" | Set-Content $html
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
Start-Process $edge -ArgumentList "--headless", "--disable-gpu", "--print-to-pdf=$env:RUNNER_TEMP\a.pdf", $html -Wait
$app = Start-Process spikes/dockspace/target/release/dockspike.exe -ArgumentList "$env:RUNNER_TEMP\a.pdf" -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru
Start-Sleep 8; Shot "1start"; Said "打开"
# 程序自己打印了每个标签在屏幕上的位置：1 one.md，2 two.md，3 PDF，4 网页，5 预览区的占位
function Tab($n) {
  $line = Get-Content $log -Encoding utf8 | Where-Object { $_ -like "tabs*" } | Select-Object -Last 1
  if ($line -match " ${n}:(-?\d+),(-?\d+)") { @([int]$matches[1], [int]$matches[2]) } else { "没有标签 $n"; @(0, 0) }
}
function Move($n, $tx, $ty, $name) { $a = Tab $n; Drag $a[0] $a[1] $tx $ty $name }

# 内存和空闲时的处理器占用，不算网页自己的进程
function Cost($what) { $p = Get-Process -Id $app.Id; $t = $p.TotalProcessorTime; Start-Sleep 4; $p = Get-Process -Id $app.Id; "费用 ${what}：私有内存 {0:N0} MB，工作集 {1:N0} MB，空闲处理器 {2:N1}%，句柄 {3}" -f ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), (($p.TotalProcessorTime - $t).TotalSeconds / 4 * 100), $p.HandleCount }
Cost "一个窗口"
Haul 2 200 640; Cost "两个窗口"
$b = Tab 1; Haul 2 ($b[0] + 60) $b[1]; Cost "拖回"
foreach ($i in 1..12) { Haul 2 200 640; $b = Tab 1; Haul 2 ($b[0] + 60) $b[1]; if ($i % 4 -eq 0) { Cost "拆合 $i 次" } }
Said "反复拆合"
$a = Tab 4; Click $a[0] $a[1]; Start-Sleep 4; Shot "2web"; Said "选网页"
$a = Tab 4; Click ($a[0] - 100) ($a[1] + 125); Start-Sleep -Milliseconds 300; Keys "in"; Said "网页里打字"
Haul 4 830 250 "3dragging"; Start-Sleep 1; Shot "4web-out"; Said "网页拆出"
$a = Tab 4; Click ($a[0] + 40) ($a[1] + 125); Start-Sleep -Milliseconds 300; Keys "{END}out"; Shot "5web-typed"; Said "拆出的网页里打字"
$b = Tab 4; Haul 3 ($b[0] + 70) $b[1]; Shot "6pdf-merged"; Said "PDF 并进网页窗口"
$b = Tab 4; Haul 1 ($b[0] + 40) $b[1] "7refused"; Said "编辑器拖到预览窗口，应当没有变化"
$b = Tab 5; Haul 4 ($b[0] + 90) $b[1]; Start-Sleep 1; Shot "8web-back"; Said "网页拖回主窗口"
Haul 2 200 640; Shot "9edit-out"; Said "two.md 拆出"
$a = Tab 2; Click ($a[0] + 100) ($a[1] + 100); Keys "abc中文"; Shot "10typed"; Said "拆出的编辑器里打字"

# 微软拼音：装得上就真的用输入法打
$ErrorActionPreference = "Continue"
$list = New-WinUserLanguageList zh-Hans-CN; $list.Add("en-US"); Set-WinUserLanguageList $list -Force
Start-Sleep 3; (Get-WinUserLanguageList | ForEach-Object { "$($_.LanguageTag) $($_.InputMethodTips)" })
Add-Type -Namespace U -Name K -MemberDefinition '
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool PostMessage(System.IntPtr h, uint m, System.IntPtr w, System.IntPtr l);
[DllImport("user32.dll")] public static extern System.IntPtr LoadKeyboardLayout(string id, uint f);
[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, System.UIntPtr e);'
function Press($text) { foreach ($c in $text.ToUpper().ToCharArray()) { [U.K]::keybd_event([byte]$c, 0, 0, [UIntPtr]::Zero); [U.K]::keybd_event([byte]$c, 0, 2, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120 } }
$layout = [U.K]::LoadKeyboardLayout("00000804", 1)
$a = Tab 2; Click ($a[0] + 100) ($a[1] + 100)
[void][U.K]::PostMessage([U.K]::GetForegroundWindow(), 0x50, [IntPtr]::Zero, $layout); Start-Sleep 2
Press "nihao"; Start-Sleep 1; Shot "11ime"; Press " "; Start-Sleep 1; Shot "12ime-done"; Said "输入法"

$b = Tab 1; Haul 2 ($b[0] + 60) $b[1]; Shot "13edit-back"; Said "two.md 拖回"
"还在运行：$(-not $app.HasExited)"; "内存 {0:N0} MB" -f ((Get-Process -Id $app.Id).WorkingSet64 / 1MB)
Get-Content "$log.err" | Select-Object -Last 20
Stop-Process -Id $app.Id -ErrorAction SilentlyContinue
exit 0
