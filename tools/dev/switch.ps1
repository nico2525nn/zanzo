# 録画中に、別の登録したゲームへ移る検査。前面のゲームへ録画が移ることと、保存先を見る。
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
Copy-Item "$d\zanzo-testcard.exe" "$d\zanzo-testcard2.exe" -Force
$l="keep_minutes = 5`nlast_seconds = 5`nmargin_seconds = 0`ngames = [{ exe = `"zanzo-testcard.exe`", name = `"A`" }, { exe = `"zanzo-testcard2.exe`", name = `"B`" }]`n[keys]`nsave_last = `"`"`noverlay = `"`"`nmark = `"`"`n[overlay]`nvolume = 0"
[IO.File]::WriteAllText("$d\home\config.toml",$l)
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 1
$a=Start-Process "$d\zanzo-testcard.exe" -ArgumentList '--seconds 22' -PassThru; Start-Sleep 4
"Aだけ: $((& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json).game)"
$b=Start-Process "$d\zanzo-testcard2.exe" -ArgumentList '--seconds 16' -PassThru; Start-Sleep 11
"Bが前面: $((& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json).game)"
"保存: $((& "$d\zanzo-cli.exe" save 2>&1 | Out-String) -replace '\s+',' ')"
& "$d\zanzo-cli.exe" quit | Out-Null; "終了した: $($z.WaitForExit(12000))"; foreach($p in $z,$a,$b){ if(!$p.HasExited){ $p.Kill() } }
Start-Sleep 1; Remove-Item "$d\zanzo-testcard2.exe" -Force -EA 0
Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0
Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
