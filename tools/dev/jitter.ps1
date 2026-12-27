# 録画が、ゲームの描画を乱していないか。同じ窓を、録画なし・ありで交互に出して、描画の間隔を比べる。
param([string]$Tries='off,none',[int]$Rounds=2,[string]$Card='',[int]$Secs=7)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_TRACE='1'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
[IO.File]::WriteAllText("$d\home\config.toml","keep_minutes = 5`ngames = [{ exe = `"zanzo-testcard.exe`", name = `"T`" }]`n[keys]`noverlay = `"`"`n[overlay]`nvolume = 0")
foreach($r in 1..$Rounds){ foreach($m in $Tries.Split(',')){
  $env:ZANZO_TRY=$m.Replace('/',',')
  if($m -ne 'off'){ $z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep -Milliseconds 400 }
  $t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList "--seconds $Secs --volume 0 $($Card.Replace('_',' ')) --log $o\$($m.Replace('/','+'))-$r.csv" -PassThru; $null=$t.WaitForExit(15000)
  if($m -ne 'off'){ & "$d\zanzo-cli.exe" quit | Out-Null; if(!$z.WaitForExit(6000)){ $z.Kill() } } } }
Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
