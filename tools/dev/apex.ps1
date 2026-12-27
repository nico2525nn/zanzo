# 動いている Apex で、録画と画面の開閉がゲームの描画に与える影響を測る。ゲームには何も入力しない。
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
Add-Type -Name W -Namespace Z -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
[StructLayout(LayoutKind.Sequential)] public struct L { public uint cb; public uint t; }
[DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref L l);
[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);
public static uint Idle(){ var l=new L(); l.cb=8; GetLastInputInfo(ref l); return ((uint)System.Environment.TickCount-l.t)/1000; }
'@
function Front { $p=0; [void][Z.W]::GetWindowThreadProcessId([Z.W]::GetForegroundWindow(),[ref]$p); (Get-Process -Id $p -EA 0).ProcessName }
# 登録したキーは Windows が受け取り、ゲームには届かない
function Hot { [Z.W]::keybd_event(0x87,0,0,[UIntPtr]::Zero); [Z.W]::keybd_event(0x87,0,2,[UIntPtr]::Zero) }
function Status { & "$d\zanzo-cli.exe" status | Out-String | ConvertFrom-Json }
function Load($label,$sec){ $s0=Status; $w=[Diagnostics.Stopwatch]::StartNew()
  $c=(Get-Counter "\GPU Engine(pid_$($a.Id)_*engtype_3D)\Utilization Percentage","\Process(r5apex_dx12)\% Processor Time" -SampleInterval 1 -MaxSamples $sec -EA 0).CounterSamples
  $s1=Status; $g=($c | ?{$_.Path -match 'gpu engine'} | Measure-Object CookedValue -Sum).Sum/$sec; $p=($c | ?{$_.Path -match 'processor time'} | Measure-Object CookedValue -Average).Average
  "{0}: Apex GPU {1:N1}%  CPU {2:N0}%/1コア  届いたコマ {3:N1}/秒 捨てた {4}  前面={5}" -f $label,$g,$p,(($s1.frames-$s0.frames)/$w.Elapsed.TotalSeconds),($s1.dropped-$s0.dropped),(Front) }
function Finish { Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
$a=Get-Process r5apex_dx12 -EA 0
if(!$a){ 'Apex が動いていない'; Finish }
. "$d\idle.ps1" apex; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
@"
keep_minutes = 5
last_seconds = 6
[keys]
save_last = ""
overlay = "F24"
mark = ""
[overlay]
volume = 0
"@ | Set-Content "$d\home\config.toml" -Encoding UTF8
[void](New-Object -ComObject WScript.Shell).AppActivate($a.Id); Start-Sleep 2
if((Front) -ne 'r5apex_dx12'){ "Apex を前面にできない: $(Front)"; Finish }
Load '録画なし' 6
$z=Start-Process "$d\zanzo.exe" -PassThru; Start-Sleep 3
Load '録画中' 6
& "$d\zanzo-cli.exe" save | Out-Null
Hot; Start-Sleep 2; Load '画面を開いている' 4
Hot; Start-Sleep 1; Load '閉じた後' 5
foreach($i in 1..8){ Hot; Start-Sleep -Milliseconds 500; $u=Front; Hot; Start-Sleep -Milliseconds 300; "開閉 ${i}: 開いた=$u 閉じた=$(Front)" }
Load '開閉を繰り返した後' 5
$s=Status; "録画: $($s.width)x$($s.height) 合計 $($s.frames) コマ、捨てた $($s.dropped)、作り直し $($s.restarts)、音のずれ $($s.audio_drift_ms)ms、不調 $($s.trouble)"
& "$d\zanzo-cli.exe" quit | Out-Null; if(!$z.WaitForExit(6000)){ '録画側が終わらない'; $z.Kill() }; (Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }) | %{ $_.Kill() }
Get-Content "$d\home\*.log" -Encoding UTF8 -EA 0
Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0
Finish
