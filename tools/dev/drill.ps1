# 窓も音も出さずに、本物の再生と操作を確かめる（crates/ui/src/snap.rs の drill）。画面の画像も作る。
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\drill"; $env:ZANZO_PIPE='drill'; $env:RUST_BACKTRACE='1'; $o="$d\out"
Remove-Item $o,"$d\drill" -Recurse -Force -EA 0; mkdir $o,"$d\drill" | Out-Null
& {
"language = `"en`"`nkeep_minutes = 15`nlast_seconds = 30" | Set-Content "$d\drill\config.toml"
& "$d\fill.exe" "$d\src.mp4" "$d\drill\buffer" 900
"録画 MB: {0:N0}" -f ((Get-ChildItem "$d\drill\buffer" | Measure-Object Length -Sum).Sum/1MB)
& "$d\snap.exe" --snap "$o\seed" --scene seed | Out-Null
$u=Start-Process "$d\snap.exe" -ArgumentList "--snap $o\drill.txt --scene drill --scale 1.5" -PassThru; $null=$u.Handle
$w=[Diagnostics.Stopwatch]::StartNew(); while(!(Test-Path "$o\drill.txt") -and !$u.HasExited -and $w.Elapsed.TotalSeconds -lt 110){ Start-Sleep -Milliseconds 100 }
function Load($n,$s){ if($u.HasExited){ "${n}: 終わっている ($($u.ExitCode))"; return }; $u.Refresh(); $c=$u.TotalProcessorTime; $t=[Diagnostics.Stopwatch]::StartNew(); Start-Sleep $s; $u.Refresh(); "{0}: private {1:N0} MB, working {2:N0} MB, CPU {3:N1}%/1コア" -f $n,($u.PrivateMemorySize64/1MB),($u.WorkingSet64/1MB),(100*($u.TotalProcessorTime-$c).TotalMilliseconds/$t.ElapsedMilliseconds) }
Start-Sleep 1; Load '再生中' 2; Load '再生中' 2; Load '再生中' 2; Start-Sleep 3; Load '止めた後' 2
if(!$u.WaitForExit(15000)){ '不合格 終わらない'; $u.Kill() } elseif($u.ExitCode){ "不合格がある（終了値 $($u.ExitCode)）" }
Get-Content "$o\drill.txt" -Encoding UTF8 -EA 0
# でたらめな操作で変わった設定を戻す
"language = `"ja`"`nkeep_minutes = 15`nlast_seconds = 40" | Set-Content "$d\drill\config.toml"; Remove-Item "$d\drill\ranges.txt" -EA 0
foreach($s in 'edit','close','library','settings','clip','note','facts','menu','tiles'){ Start-Process "$d\snap.exe" -ArgumentList "--snap $o\$s.bmp --scene $s --scale 1.5" -Wait }
# 説明に載せる画像
foreach($l in 'en','ja'){ "language = `"$l`"`nlast_seconds = 30" | Set-Content "$d\drill\config.toml"; Start-Process "$d\snap.exe" -ArgumentList "--snap $o\screen-$l.bmp --scene edit --scale 1.5" -Wait }
Get-ChildItem "$d\drill\*.log","$o\*.txt.txt","$o\*.bmp.txt" -EA 0 | %{ "== $($_.Name)"; Get-Content $_ -Encoding UTF8 }
} *>&1 | Out-File "$o\log.txt" -Encoding utf8
Remove-Item "$d\drill" -Recurse -Force
'done' | Set-Content "$o\done"
