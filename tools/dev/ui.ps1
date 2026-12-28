# 実機で画面を開き、操作し、写真を out に残す。利用者が PC を触っている間は何もしない。
param([switch]$Long)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_SHOW_IN_CAPTURE='1'; $env:RUST_BACKTRACE='1'; $o="$d\out"
Remove-Item $o,"$d\home" -Recurse -Force -EA 0; mkdir $o,"$d\home" | Out-Null
Start-Transcript "$o\log.txt" | Out-Null
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -Name W -Namespace Z -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[StructLayout(LayoutKind.Sequential)] public struct L { public uint cb; public uint t; }
[DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref L l);
[DllImport("kernel32.dll")] public static extern IntPtr OpenThread(uint a, bool b, uint id);
[DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
[DllImport("kernel32.dll", CharSet=CharSet.Unicode)] public static extern int GetThreadDescription(IntPtr h, out IntPtr d);
public static string Name(uint id){ var h=OpenThread(0x800,false,id); if(h==IntPtr.Zero) return "?"; IntPtr d; GetThreadDescription(h,out d); CloseHandle(h); return Marshal.PtrToStringUni(d); }
public static uint Last(){ var l=new L(); l.cb=8; GetLastInputInfo(ref l); return l.t; }
public static uint Idle(){ return ((uint)System.Environment.TickCount-Last())/1000; }
'@
[void][Z.W]::SetProcessDPIAware()
function Front { $p=0; [void][Z.W]::GetWindowThreadProcessId([Z.W]::GetForegroundWindow(),[ref]$p); (Get-Process -Id $p -EA 0).ProcessName }
function Finish { Mark-Own; Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
function Wait-Front($name,$ms){ $w=[Diagnostics.Stopwatch]::StartNew(); while((Front) -ne $name -and $w.ElapsedMilliseconds -lt $ms){ Start-Sleep -Milliseconds 5 }; "{0} が前面: {1} ({2} ms)" -f $name,((Front) -eq $name),$w.ElapsedMilliseconds }
function Shot($name){ if((Front) -ne 'zanzo-ui'){ "撮らない: $name"; return }; $b=[Windows.Forms.Screen]::PrimaryScreen.Bounds; $i=New-Object Drawing.Bitmap $b.Width,$b.Height; $g=[Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location,[Drawing.Point]::Empty,$b.Size); $i.Save("$o\$name.png"); $g.Dispose(); $i.Dispose() }
# 他の窓に文字を打ち込まないよう、画面が前面のときだけ送る
function Key($k){ if((Front) -eq 'zanzo-ui'){ [Windows.Forms.SendKeys]::SendWait($k) } else { "送れない: $k （前面は $(Front)）" } }
function Load($label){ $u=(Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }); if($u){ "{0}: private {1:N0} MB, working {2:N0} MB, CPU {3:N2} s" -f $label,($u.PrivateMemorySize64/1MB),($u.WorkingSet64/1MB),$u.TotalProcessorTime.TotalSeconds } else { "${label}: いない" } }
. "$d\idle.ps1"; if($busy){ Stop-Transcript | Out-Null; 'done' | Set-Content "$o\done"; exit }
@"
keep_minutes = 5
last_seconds = 6
margin_seconds = 3
games = [{ exe = "zanzo-testcard.exe", name = "Test" }]
[keys]
save_last = ""
overlay = "Ctrl+Alt+F9"
mark = ""
[overlay]
volume = 0
idle_seconds = 5
"@ | Set-Content "$d\home\config.toml" -Encoding UTF8
& "$d\zanzo-cli.exe" steam 20261225_143947 --import
function Busy($label,$sec){ $u=(Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }); if(!$u){ "${label}: いない"; return }
  $c=$u.TotalProcessorTime; $w=[Diagnostics.Stopwatch]::StartNew(); $g=(Get-Counter "\GPU Engine(pid_$($u.Id)_*)\Utilization Percentage" -SampleInterval $sec -EA 0).CounterSamples | ?{$_.CookedValue -gt 0.1} | %{ "{0} {1:N1}%" -f ($_.InstanceName -replace '.*engtype_',''),$_.CookedValue }
  $u.Refresh(); "{0}: CPU {1:N1}%/1コア  GPU {2}" -f $label,(100*($u.TotalProcessorTime-$c).TotalMilliseconds/$w.ElapsedMilliseconds),($g -join ', ') }
function Threads { $u=(Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }); $u.Threads | sort { -$_.TotalProcessorTime.TotalMilliseconds } | select -First 7 | %{ "    {0,6:N0} ms  {1}" -f $_.TotalProcessorTime.TotalMilliseconds,[Z.W]::Name($_.Id) } }
if($Long){
  # 15分ぶんの本物の映像を開く。録画はしない
  $f=(Get-ChildItem "$d\home\Zanzo" -Recurse -Filter *.mp4)[0].FullName
  & "$d\fill.exe" $f "$d\home\buffer" 900
  (Get-Content "$d\home\config.toml") -replace '^games.*','games = []' -replace '^keep_minutes.*','keep_minutes = 15' -replace '^last_seconds.*','last_seconds = 30' -replace '^idle_seconds.*','idle_seconds = 20' -replace '^keep_minutes',"language = `"en`"`nkeep_minutes" | Set-Content "$d\home\config.toml" -Encoding UTF8
  "容量 MB: {0:N0}" -f ((Get-ChildItem "$d\home\buffer" | Measure-Object Length -Sum).Sum/1MB)
  $z=Start-Process "$d\zanzo.exe" -PassThru -NoNewWindow -RedirectStandardError "$o\err.txt"; Start-Sleep 1
  & "$d\zanzo-cli.exe" open | Out-Null; Wait-Front 'zanzo-ui' 6000; Start-Sleep 3; Shot 'edit'; Load '開いた直後'; Threads
  foreach($k in '+{LEFT}','+{LEFT}','{LEFT}','{HOME}',','){ Key $k; Start-Sleep -Milliseconds 700 }; Shot 'seek'; Threads; Busy '止めて眺める' 3; Threads; Key ' '; Start-Sleep 1; Busy '再生中' 3; Load '再生中'; Shot 'play'
  Key '{END}'; Start-Sleep -Milliseconds 700; Key '{LEFT}'; Key '{LEFT}'; Start-Sleep -Milliseconds 700; Key ' '; Start-Sleep 5; Shot 'ended'; Key '{HOME}'; Start-Sleep -Milliseconds 700
  Key '{ENTER}'; Start-Sleep 3; Shot 'saved'; Load '保存後'; Copy-Test { Key '^c'; Start-Sleep 1; Shot 'copying' } "$o\shared.mp4"; Shot 'copied'; Load 'コピー後'; Start-Sleep 3; Key ' '; Start-Sleep 1; Key 'v'; Start-Sleep 1; Shot 'voice'; Key ' '; Key '{ESC}'; Start-Sleep 1; Load '閉じた後'; Busy '閉じている' 2
  & "$d\zanzo-cli.exe" open | Out-Null; Wait-Front 'zanzo-ui' 3000; Start-Sleep 1; Key '2'; Start-Sleep 2; Shot 'library'; Key '3'; Start-Sleep 1; Shot 'settings'; Key '1'; Start-Sleep -Milliseconds 1500; Shot 'back'; Key '{ESC}'; Start-Sleep 1
  & "$d\zanzo-cli.exe" clips; & "$d\zanzo-cli.exe" quit | Out-Null; Start-Sleep 3; Get-Process zanzo* -EA 0 | ?{ $_.Path -like "$d\*" } | %{ "残った: $($_.Name)"; $_.Kill() }
  Get-Content "$d\home\*.log" -Encoding UTF8 -EA 0; Remove-Item "$d\home\buffer" -Recurse -Force
  Finish
}
$z=Start-Process "$d\zanzo.exe" -PassThru -NoNewWindow -RedirectStandardError "$o\err.txt"; Start-Sleep 1
$t=Start-Process "$d\zanzo-testcard.exe" -ArgumentList "--seconds 38" -PassThru
Start-Sleep 9; "開く前の前面: $(Front)"
& "$d\zanzo-cli.exe" open | Out-Null; Wait-Front 'zanzo-ui' 6000; Start-Sleep 3; Shot 'edit'; Load '編集'
Key ' '; Start-Sleep 2; Shot 'play'; Load '再生中'
Key '{LEFT}'; Start-Sleep -Milliseconds 300; Key 'i'; Key '{ENTER}'; Key '{ESC}'; Wait-Front 'zanzo-testcard' 2000; Start-Sleep 1
& "$d\zanzo-cli.exe" clips; & "$d\zanzo-cli.exe" open | Out-Null; & "$d\zanzo-cli.exe" reload; Wait-Front 'zanzo-ui' 2000; Start-Sleep 1; Shot 'again'
Key '2'; Start-Sleep 2; Shot 'library'; Load '一覧'
# 読み上げソフトと同じ入口から、クリップを開いて名前を変える
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$root=[Windows.Automation.AutomationElement]::RootElement.FindFirst('Children',(New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::ClassNameProperty,'ZanzoScreen')))
function Items { $root.FindAll('Children',[Windows.Automation.Condition]::TrueCondition) }
Items | Out-Null; Start-Sleep -Milliseconds 300
function Press-Item($like){ $i=Items | ?{ $_.Current.AutomationId -like $like } | select -First 1; if($i){ $i.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke(); Start-Sleep -Milliseconds 700 } else { "ない: $like" } }
"見える部品: $((Items | %{ $_.Current.Name }) -join ' / ')"
Press-Item 'clip *'; Shot 'clip'; Press-Item 'rename'; Key 'やめる名前'; Shot 'naming'; Key '{ESC}'; Start-Sleep -Milliseconds 300; Press-Item 'rename'; Key 'テスト abc'; Key '{ENTER}'; Start-Sleep 1; Shot 'renamed'; & "$d\zanzo-cli.exe" clips
Key '{TAB}'; Key '{TAB}'; Start-Sleep -Milliseconds 300; Shot 'focus'; Key '{ESC}'
Key '3'; Start-Sleep -Milliseconds 600; Shot 'settings'
Key '{ESC}'; Wait-Front 'zanzo-testcard' 2000; Start-Sleep 1; Load '閉じた後'
[Windows.Forms.SendKeys]::SendWait('^%{F9}'); Wait-Front 'zanzo-ui' 3000; Start-Sleep 1; Shot 'again'; Load '2回目'
& "$d\zanzo-cli.exe" open | Out-Null; Wait-Front 'zanzo-testcard' 2000
Start-Sleep 8; Load '放置後'
& "$d\zanzo-cli.exe" status; & "$d\zanzo-cli.exe" quit | Out-Null
if(!$t.HasExited){ $t.Kill() }; if(!$z.WaitForExit(6000)){ '録画側が終わらない'; $z.Kill() }; (Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }) | %{ '画面が残った'; $_.Kill() }
Get-Content "$d\home\*.log" -Encoding UTF8 -EA 0
Get-WinEvent -FilterHashtable @{LogName='Application';Id=1000;StartTime=(Get-Date).AddMinutes(-2)} -EA 0 | ?{ $_.Message -match 'zanzo' } | %{ $_.Message.Substring(0,400) }
Copy-Item "$d\home\Zanzo" "$o\clips" -Recurse -EA 0
Finish
