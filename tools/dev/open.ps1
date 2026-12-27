# 画面を何度も開き直し、作り方の候補（ZANZO_TRY を見て分ける仮のコードを入れておく）ごとに、開いた直後の重さを比べる。  -Tries none,nowarm
param([string]$Tries='none',[int]$Rounds=3)
$d="$env:USERPROFILE\zanzo-dev"; $env:ZANZO_HOME="$d\home"; $env:ZANZO_PIPE='test'; $env:ZANZO_SHOW_IN_CAPTURE='1'; $env:RUST_BACKTRACE='1'; $env:RUNE_VIDEO_LOG='1'; $o="$d\out"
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
$f=(Get-ChildItem "$d\home\Zanzo" -Recurse -Filter *.mp4)[0].FullName
& "$d\fill.exe" $f "$d\home\buffer" 900 | Out-Null
(Get-Content "$d\home\config.toml") -replace '^games.*','games = []' -replace '^keep_minutes.*','keep_minutes = 15' | Set-Content "$d\home\config.toml" -Encoding UTF8
$mark=[Z.W]::Last(); $all=@{}
foreach($r in 1..$Rounds){ foreach($t in $Tries.Split(',')){
  if([Z.W]::Last() -ne $mark){ '利用者が触ったので、ここまで'; break }
  $env:ZANZO_TRY=$t
  $z=Start-Process "$d\zanzo.exe" -PassThru -NoNewWindow -RedirectStandardError "$o\err-$t-$r.txt"; Start-Sleep -Milliseconds 700
  & "$d\zanzo-cli.exe" open | Out-Null; $null=Wait-Front 'zanzo-ui' 4000; Start-Sleep -Milliseconds 2500
  $u=(Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" })
  if($u){ $m=[regex]::Match((Get-Content "$o\err-$t-$r.txt" -Raw),'(\d+) us: first picture on the surface').Groups[1].Value
    "{0,-14} CPU {1:N2} s  private {2:N0}  ws {3:N0}  picture {4:N0} ms" -f $t,$u.TotalProcessorTime.TotalSeconds,($u.PrivateMemorySize64/1MB),($u.WorkingSet64/1MB),([double]$m/1000) } else { "${t}: いない" }
  & "$d\zanzo-cli.exe" quit | Out-Null; if(!$z.WaitForExit(4000)){ $z.Kill() }; (Get-Process zanzo-ui -EA 0 | ?{ $_.Path -like "$d\*" }) | %{ if(!$_.WaitForExit(2000)){ $_.Kill() } }
} }
Get-Content "$d\home\*.log" -Encoding UTF8 -EA 0 | Select-String stills
Remove-Item "$d\home\buffer" -Recurse -Force
Finish
