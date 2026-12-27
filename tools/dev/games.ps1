# ゲームの自動判別と「ゲームだけ」の音の検査。Steam のフォルダの形をまねた所に検査用の窓を置く。
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $o="$d\out"; $lib="$d\lib\steamapps"
Remove-Item $o,"$d\home","$d\lib" -Recurse -Force -EA 0; mkdir $o,"$d\home","$lib\common\Fake" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
Copy-Item "$d\zanzo-testcard.exe" "$lib\common\Fake\fake.exe"; Copy-Item "$d\zanzo-testcard.exe" "$d\noise.exe"
[IO.File]::WriteAllText("$lib\appmanifest_999.acf","`"AppState`"`n{`n`t`"appid`"`t`t`"999`"`n`t`"name`"`t`t`"Fake Game`"`n`t`"installdir`"`t`t`"Fake`"`n}")
# 設定がまだ無い、入れたての状態で、既定のキーが使えるか
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 2; $s=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json; "入れたて: 録画=$($s.recording) 知らせ=[$($s.trouble)]"; & "$d\zanzo-cli.exe" quit | Out-Null; $null=$z.WaitForExit(5000)
$l="keep_minutes = 5`nlast_seconds = 5`nmargin_seconds = 0`n[keys]`nsave_last = `"`"`noverlay = `"`"`nmark = `"`"`n[audio]`nonly_game = true`n[overlay]`nvolume = 0"
[IO.File]::WriteAllText("$d\home\config.toml",$l)
function S($label){ $s=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json; "${label}: 録画=$($s.recording) ゲーム=$($s.game) 音=$($s.audio) 知らせ=$($s.trouble)" }
function Save($label){ "${label}: $((& "$d\zanzo-cli.exe" save 2>&1 | Out-String) -replace '\s+',' ')" }
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 1
$n=Start-Process "$d\noise.exe" -ArgumentList '--seconds 50 --volume 0.05' -PassThru; Start-Sleep 3; S '登録していない窓が前面'
$a=Start-Process "$lib\common\Fake\fake.exe" -ArgumentList '--seconds 40 --volume 0' -PassThru; Start-Sleep 5; S '窓表示のゲーム 5秒'
Start-Sleep 9; S '窓表示のゲーム 14秒'; Start-Sleep 5; Save '無音のゲームと、鳴っている他のアプリ'; S '保存の後'
$a.Kill(); Start-Sleep 3
$a=Start-Process "$lib\common\Fake\fake.exe" -ArgumentList "--seconds 30 --volume 0.05 --full" -PassThru; Start-Sleep 3; S "全画面のゲーム 3秒"
Start-Sleep 6; Save '鳴っているゲーム'
[IO.File]::WriteAllText("$d\home\config.toml","games = [{ exe = `"fake.exe`", name = `"Fake Game`", record = false }]`n"+$l); & "$d\zanzo-cli.exe" reload | Out-Null; Start-Sleep 3; S '録らないことにした'
& "$d\zanzo-cli.exe" quit | Out-Null; "終了した: $($z.WaitForExit(12000))"; foreach($p in $z,$a,$n){ if(!$p.HasExited){ $p.Kill() } }
Start-Sleep 1; Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0; Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0; Remove-Item "$d\lib","$d\noise.exe" -Recurse -Force -EA 0
Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
