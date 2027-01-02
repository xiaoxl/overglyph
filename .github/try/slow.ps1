# Which programs run when while Quarto converts a document.
$PSNativeCommandUseErrorActionPreference = $false
cargo build -q --release -p overglyph-quarto --example live --bins
$d = New-Item -ItemType Directory "$env:TEMP/slow doc"
Set-Location $d
"---`ntitle: A`nformat:`n  pdf:`n    pdf-engine: pdflatex`n---`n`n## One {#sec-a}`n`nPLACE`n" | Set-Content a.qmd
Register-CimIndicationEvent -ClassName Win32_ProcessStartTrace -SourceIdentifier s
Register-CimIndicationEvent -ClassName Win32_ProcessStopTrace -SourceIdentifier e
function Trace($name, $run) {
  Get-Event -ErrorAction Ignore | Remove-Event
  "==== $name"
  $begun = (Get-Date).ToUniversalTime()
  & $run
  "took {0:n2} s" -f ((Get-Date).ToUniversalTime() - $begun).TotalSeconds
  Start-Sleep 2
  Get-Event | ForEach-Object { $n = $_.SourceEventArgs.NewEvent; [pscustomobject]@{ T = [DateTime]::FromFileTimeUtc($n.TIME_CREATED); S = $_.SourceIdentifier; N = $n.ProcessName; I = $n.ProcessID; P = $n.ParentProcessID } } |
    Where-Object { $_.N -notmatch "conhost|WmiPrv|svchost" } | Sort-Object T |
    ForEach-Object { "{0,7:n2} {1} {2} {3} < {4}" -f ($_.T - $begun).TotalSeconds, $(if ($_.S -eq "s") { "+" } else { "-" }), $_.N, $_.I, $_.P }
}
$root = $env:GITHUB_WORKSPACE
Trace "plain render" { quarto render a.qmd --to pdf -M latex-tinytex:false 2>&1 | Select-Object -Last 2 }
Trace "plain render again" { quarto render a.qmd --to pdf -M latex-tinytex:false 2>&1 | Select-Object -Last 2 }
Trace "to latex" { quarto render a.qmd --to latex 2>&1 | Select-Object -Last 2 }
Remove-Item a.tex -ErrorAction Ignore
$env:QUARTO1 = 1
Trace "while typing" { & "$root/target/release/examples/live.exe" "$root/target/release/quarto-tex-stand-in.exe" "$d\a.qmd" PLACE Words 2>&1 | Select-String "typeset|converted|saved" }
