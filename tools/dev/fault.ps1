# 録画中にわざと壊して、知らせることと、立ち直ることを確かめる。faults 付きの版が要る。
param([string]$Fault='encoder@8+3',[int]$Seconds=27)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_FAULT=$Fault; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
$l="keep_minutes = 5`nlast_seconds = 15`nmargin_seconds = 0`ngames = [{ exe = `"zanzo-testcard.exe`", name = `"Test`" }]`n[keys]`nsave_last = `"`"`noverlay = `"`"`nmark = `"`"`n[overlay]`nvolume = 0"
[IO.File]::WriteAllText("$d\home\config.toml",$l)
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 1; $t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList "--seconds $($Seconds+3)" -PassThru
$last=''; $w=[Diagnostics.Stopwatch]::StartNew(); $saved=$false
while($w.Elapsed.TotalSeconds -lt $Seconds){
  $s=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json
  $now="録画={0} 映像={1} 音={2} 作り直し={3} 知らせ={4}" -f $s.recording,$s.video,$s.audio,$s.restarts,$s.trouble
  if($now -ne $last){ "{0,5:N1}秒  {1}  コマ {2}" -f $w.Elapsed.TotalSeconds,$now,$s.frames; $last=$now }
  if(!$saved -and $w.Elapsed.TotalSeconds -gt 10){ $saved=$true; "        途中で保存: $((& "$d\zanzo-cli.exe" save 2>&1 | Out-String) -replace '\s+',' ')" }
  Start-Sleep -Milliseconds 300 }
"最後に保存: $((& "$d\zanzo-cli.exe" save 2>&1 | Out-String) -replace '\s+',' ')"
& "$d\zanzo-cli.exe" quit | Out-Null; Start-Sleep 3; $left=@(Get-Process zanzo -EA 0 | ?{ $_.Path -like "$d\*" }); "残ったプロセス: $($left.Count)"; $left | %{ $_.Kill() }; if(!$t.HasExited){ $t.Kill() }
Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0
Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0
Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
