# 実機での検査。録画側と検査用の窓を動かし、クリップと状態を out に残す。
param([string]$Card='--seconds 12', [string]$Codec='h264', [int]$Last=6, [string]$Mode='basic', [int]$Quality=24)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_TRACE='1'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
@"
keep_minutes = 5
last_seconds = $Last
margin_seconds = 3
games = [{ exe = "zanzo-testcard.exe", name = "Test" }]
[keys]
save_last = ""
overlay = ""
mark = ""
[video]
codec = "$Codec"
quality = $Quality
[overlay]
volume = 0
"@ | Set-Content "$d\home\config.toml" -Encoding UTF8
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 1
$t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList "$Card --log $o\card.csv" -PassThru -RedirectStandardOutput "$o\card.txt" -NoNewWindow
Start-Sleep 3; $z.Refresh(); $c0=$z.TotalProcessorTime; $s0=Get-Date; Start-Sleep 6; $z.Refresh()
"CPU: {0:N2}% of one core" -f (100*($z.TotalProcessorTime-$c0).TotalSeconds/((Get-Date)-$s0).TotalSeconds)
if($Mode -eq 'gpu'){ (Get-Counter "\GPU Engine(pid_$($z.Id)_*)\Utilization Percentage" -EA 0).CounterSamples | ?{$_.CookedValue -gt 0.05} | %{ "{0} {1:N1}%" -f ($_.InstanceName -replace '.*engtype_',''),$_.CookedValue } }
$z.Refresh(); "RAM MB: private {0:N0} working {1:N0}" -f ($z.PrivateMemorySize64/1MB),($z.WorkingSet64/1MB)
& "$d\zanzo-cli.exe" status; Measure-Command { & "$d\zanzo-cli.exe" save | Out-Host } | %{ "save ms: $([int]$_.TotalMilliseconds)" }
$t.WaitForExit(20000) | Out-Null; Start-Sleep 2; & "$d\zanzo-cli.exe" status; & "$d\zanzo-cli.exe" quit; $z.WaitForExit(8000) | Out-Null; "exited: $($z.HasExited)"; if(!$z.HasExited){ $z.Kill() }
Get-Content "$o\card.txt" -Encoding UTF8
Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0
Get-ChildItem "$d\home" -Recurse -File | %{ "$($_.Length) $($_.FullName.Substring($d.Length))" }
Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0; Copy-Item "$d\home\buffer" "$o\buffer" -Recurse -EA 0
Mark-Own; Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
