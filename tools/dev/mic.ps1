# マイクの検査。faults 付きの版で、届いた音を毎秒の合図に差し替える。部屋の音は残さない。
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_TRY='micbeep'; $env:ZANZO_TRACE='1'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
$l="keep_minutes = 5`nlast_seconds = 6`nmargin_seconds = 2`ngames = [{ exe = `"zanzo-testcard.exe`", name = `"Test`" }]`n[keys]`nsave_last = `"`"`noverlay = `"`"`nmark = `"`"`n[audio]`nmic = true`n[overlay]`nvolume = 0"
[IO.File]::WriteAllText("$d\home\config.toml",$l)
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 1; $t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList '--seconds 22' -PassThru
Start-Sleep 4; $c0=$z.TotalProcessorTime; Start-Sleep 7; $z.Refresh(); "CPU: {0:N2}%" -f (($z.TotalProcessorTime-$c0).TotalSeconds/7*100)
$s=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json; "録画=$($s.recording) 音=$($s.audio) マイク=$($s.mic) 知らせ=$($s.trouble)"
"保存: $((& "$d\zanzo-cli.exe" save 2>&1 | Out-String) -replace '\s+',' ')"
Copy-Test { & "$d\zanzo-cli.exe" copy | Out-Null } "$o\shared.mp4"
& "$d\zanzo-cli.exe" quit | Out-Null; "終了した: $($z.WaitForExit(12000))"; foreach($p in $z,$t){ if(!$p.HasExited){ $p.Kill() } }
Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0; Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0
Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
