# インストーラーの検査。置き場所を仮の所に変えて、入れる → 更新する → 外す を通す。
$d="$env:USERPROFILE\zanzo-dev"; $o="$d\out"; $t="$d\setup-test"
Remove-Item $o,$t -Recurse -Force -EA 0; mkdir $o,"$t\local","$t\roaming\Microsoft\Windows\Start Menu\Programs" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
$env:LOCALAPPDATA="$t\local"; $env:APPDATA="$t\roaming"
$run='HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'; $app='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Zanzo'
if((Get-ItemProperty $run -EA 0).Zanzo -or (Test-Path $app)){ '本物の Zanzo が入っているので中止'; Stop-Transcript; 'done' | Set-Content "$o\done"; exit }
# -Wait は、起動した Zanzo 本体の終わりまで待ってしまう
function Go($exe,$a){ $p=Start-Process $exe $a -PassThru; [void]$p.Handle; if(!$p.WaitForExit(40000)){ '終わらない'; $p.Kill() }; $p }
function Look($label){ "== $label"
  "ファイル: " + ((Get-ChildItem "$t\local\Programs\Zanzo" -EA 0 | %{ "$($_.Name) $([int]($_.Length/1KB))KB" }) -join ', ')
  "動いている: " + ((Get-Process zanzo,zanzo-ui -EA 0 | ?{ $_.Path -like "$t*" } | %{ "$($_.Name) $($_.Id)" }) -join ', ')
  "起動時: $((Get-ItemProperty $run -EA 0).Zanzo)"; "アプリ一覧: $((Get-ItemProperty $app -EA 0).DisplayVersion) $((Get-ItemProperty $app -EA 0).EstimatedSize)KB"
  "ショートカット: $(Test-Path "$t\roaming\Microsoft\Windows\Start Menu\Programs\Zanzo.lnk")" }
$w=[Diagnostics.Stopwatch]::StartNew()
$p=Go "$d\ZanzoSetup.exe" '--quiet'; "入れる: 終了値 $($p.ExitCode) $($w.ElapsedMilliseconds)ms"; Start-Sleep 1; Look '入れた後'
Get-Item "$t\local\Programs\Zanzo\zanzo.exe" | %{ "版の情報: $($_.VersionInfo.ProductName) $($_.VersionInfo.ProductVersion)" }
$w.Restart(); $p=Go "$d\ZanzoSetup.exe" '--quiet'; "更新: 終了値 $($p.ExitCode) $($w.ElapsedMilliseconds)ms"; Start-Sleep 1; Look '更新の後'
mkdir "$t\local\Zanzo\buffer" -Force | Out-Null; 'x' | Set-Content "$t\local\Zanzo\buffer\1-00000000.zseg"; 'mine' | Set-Content "$t\local\Zanzo\buffer\my-file.txt"
$w.Restart(); $p=Go "$t\local\Programs\Zanzo\uninstall.exe" '--uninstall --quiet'; "外す: 終了値 $($p.ExitCode) $($w.ElapsedMilliseconds)ms"; Start-Sleep 5; Look '外した後'
"残ったもの: " + ((Get-ChildItem $t -Recurse -File | %{ $_.FullName.Substring($t.Length) }) -join ', ')
Get-Process zanzo,zanzo-ui -EA 0 | ?{ $_.Path -like "$t*" } | Stop-Process -Force
Remove-Item $t -Recurse -Force -EA 0
Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
