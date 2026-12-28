# 利用者が PC を使っているか。各検査の最初に読み込む。使っていれば、何も出さずに終わる。
Add-Type -Name I -Namespace Z -MemberDefinition @'
[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
[StructLayout(LayoutKind.Sequential)] struct L { public uint cb; public uint t; }
[DllImport("user32.dll")] static extern bool GetLastInputInfo(ref L l);
public static uint Last(){ var l=new L(); l.cb=8; GetLastInputInfo(ref l); return l.t; }
public static uint Idle(){ return ((uint)System.Environment.TickCount-Last())/1000; }
public static uint Front(){ uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
'@
$stamp="$env:USERPROFILE\zanzo-dev\last.txt"
# 利用者が「今やっていい」と言ったら、go というファイルを置く。1時間で効かなくなる
$go=(Get-Item "$PSScriptRoot\go" -EA 0).LastWriteTime -gt (Get-Date).AddHours(-1)
# 前の検査で自分が送ったキーは、利用者の操作に数えない
$own=(Get-Content $stamp -EA 0) -eq [string][Z.I]::Last()
$front=(Get-Process -Id ([Z.I]::Front()) -EA 0).ProcessName
$night=(Get-Date).Hour -ge 22 -or (Get-Date).Hour -lt 9 # 窓も音も出るので、夜は動かさない
if(!$go -and ($night -or $front -like 'r5apex*' -or ([Z.I]::Idle() -lt 120 -and !$own))){ "使っているので中止（前面 $front、最後の操作から $([Z.I]::Idle()) 秒）"; $busy=$true } else { $busy=$false }
function Mark-Own { [Z.I]::Last() | Set-Content $stamp }

# コピーの検査。利用者のクリップボードに文字以外が入っていたら、壊さないよう試さない。終わったら元に戻す
function Copy-Test([scriptblock]$go,[string]$to) {
  Add-Type -AssemblyName System.Windows.Forms; $cb=[Windows.Forms.Clipboard]; $had=$cb::GetDataObject(); $kinds=if($had){ $had.GetFormats() }else{ @() }
  if($kinds.Count -and !$cb::ContainsText()){ 'コピー: 文字以外が入っているので試さない'; return }
  $old=if($cb::ContainsText()){ $cb::GetText() }; $cb::Clear(); $w=[Diagnostics.Stopwatch]::StartNew(); & $go
  while(!$cb::ContainsFileDropList() -and $w.ElapsedMilliseconds -lt 40000){ Start-Sleep -Milliseconds 100 }
  $f=@($cb::GetFileDropList()); "コピー: $($w.ElapsedMilliseconds)ms $(($f | %{ "$_ ($([Math]::Round((Get-Item -LiteralPath $_).Length/1e6,2)) MB)" }) -join ', ')"
  if($f){ Copy-Item -LiteralPath $f[0] $to }
  if($old){ $cb::SetText($old) } else { $cb::Clear() } }
