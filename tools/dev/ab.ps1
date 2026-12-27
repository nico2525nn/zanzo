# 作り方の候補を1つずつ入れ替えて、同じ条件で比べる。faults 付きの版が要る。
param([string]$Tries='none,single,buf2,prio0', [int]$Rounds=2, [string]$Card='', [int]$Secs=13)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $o="$d\out"
Remove-Item $o -Recurse -Force -EA 0; mkdir "$o\clips\AB" -Force | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
$all=@()
foreach($r in 1..$Rounds){ foreach($v in $Tries.Split(',')){
  Remove-Item "$d\home" -Recurse -Force -EA 0; mkdir "$d\home" | Out-Null; $env:ZANZO_TRY=$v; $env:ZANZO_TRACE='1'
  [IO.File]::WriteAllText("$d\home\config.toml","keep_minutes = 5`nlast_seconds = 6`nmargin_seconds = 0`ngames = [{ exe = `"zanzo-testcard.exe`", name = `"T`" }]`n[keys]`nsave_last = `"`"`noverlay = `"`"`nmark = `"`"`n[overlay]`nvolume = 0")
  $z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep -Milliseconds 700
  $t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList ("--seconds $Secs --volume 0 "+$Card.Replace('_',' ')) -PassThru; Start-Sleep 3
  $s0=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json; $z.Refresh(); $c0=$z.TotalProcessorTime; $w=[Diagnostics.Stopwatch]::StartNew()
  $g=(Get-Counter "\GPU Engine(pid_$($z.Id)_*)\Utilization Percentage","\GPU Process Memory(pid_$($z.Id)_*)\Dedicated Usage","\GPU Engine(pid_$((Get-Process dwm)[0].Id)_*)\Utilization Percentage" -SampleInterval 1 -MaxSamples ($Secs-7) -EA 0).CounterSamples
  $s1=& "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json; $z.Refresh(); $sec=$w.Elapsed.TotalSeconds
  $me="pid_$($z.Id)_"; $dw="pid_$((Get-Process dwm)[0].Id)_"
  $f={ param($m) ($g | ?{$_.Path -match $me -and $_.Path -match $m} | measure CookedValue -Sum).Sum }
  $dwm=($g | ?{$_.Path -match $dw} | measure CookedValue -Sum).Sum/($Secs-7)
  $all+=[pscustomobject]@{ try=$v; dwm=$dwm; cpu=100*($z.TotalProcessorTime-$c0).TotalSeconds/$sec; gpu3d=(& $f 'engtype_3d')/($Secs-7); copy=(& $f 'engtype_copy')/($Secs-7); enc=(& $f 'engtype_videoencode')/($Secs-7); vram=(& $f 'dedicated')/($Secs-7)/1MB; priv=$z.PrivateMemorySize64/1MB; ws=$z.WorkingSet64/1MB; threads=$z.Threads.Count; seen=($s1.seen-$s0.seen)/$sec; kept=($s1.frames-$s0.frames)/$sec; lost=$s1.dropped }
  & "$d\zanzo-cli.exe" save | Out-Null; Get-ChildItem "$d\home\Zanzo" -Recurse -Filter *.mp4 | select -First 1 | Copy-Item -Destination "$o\clips\AB\$($v -replace '=','')-$r.mp4"
  & "$d\zanzo-cli.exe" quit | Out-Null; if(!$z.WaitForExit(8000)){ $z.Kill() }; if(!$t.HasExited){ $t.Kill() }
  "$v-$r  " + ((Get-Content "$d\home\zanzo.log" -Encoding UTF8 -EA 0 | ?{ $_ -match 'CPU \d' } | %{ $_ -replace '^\S+ \S+ ','' }) -join '  ') } }
$all | %{ "{0,-10} dwm {12,5:N2}%  CPU {1,5:N2}%  3D {2,5:N2}%  copy {3,5:N2}%  enc {4,5:N1}%  VRAM {5,5:N0}  private {6,4:N0}  ws {7,4:N0}  thr {8,3}  seen {9,6:N1}  kept {10,5:N1}  lost {11}" -f $_.try,$_.cpu,$_.gpu3d,$_.copy,$_.enc,$_.vram,$_.priv,$_.ws,$_.threads,$_.seen,$_.kept,$_.lost,$_.dwm }
Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"
