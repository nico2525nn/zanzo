#!/bin/sh
# 窓も音も出さない検査を、PC で行う。ゲームが終わるのを待つ。  NOW=1 なら待たない。
#   drill.sh <10秒以上の H.264+AAC の MP4>
set -e
cd "$(dirname "$0")/../.."
H=${ZANZO_PC:?検査に使う Windows の ssh 先}; D=zanzo-dev; Q='-q -o BatchMode=yes'
cargo build -q --profile quick -p zanzo-ui --features snap --target x86_64-pc-windows-gnu --target-dir target/snap
cargo build -q --release -p zanzo-core --example fill --target x86_64-pc-windows-gnu
cargo build -q --release -p zanzo-engine --target x86_64-pc-windows-gnu
[ -n "$NOW" ] || until ssh $Q $H 'tasklist /nh' > target/tasks.txt 2>/dev/null && ! grep -qi r5apex target/tasks.txt; do sleep 60; done; rm -f target/tasks.txt
ssh $Q $H "mkdir $D" >/dev/null 2>&1 || true
(printf '\357\273\277'; cat tools/dev/drill.ps1) > target/drill.ps1
cp target/snap/x86_64-pc-windows-gnu/quick/zanzo-ui.exe target/snap.exe; cp "$1" target/src.mp4
scp $Q target/snap.exe target/src.mp4 target/drill.ps1 target/x86_64-pc-windows-gnu/release/examples/fill.exe target/x86_64-pc-windows-gnu/release/zanzo.exe $H:$D/
# 画面のある側で動かす。wscript を通すと、黒い窓も一瞬も出ない
printf 'CreateObject("WScript.Shell").Run "powershell -NoProfile -ExecutionPolicy Bypass -File %%USERPROFILE%%\\%s\\drill.ps1", 0' $D > target/drill.vbs
scp $Q target/drill.vbs $H:$D/; rm target/drill.vbs
ssh $Q $H "del /q $D\\out\\done & schtasks /create /f /it /tn ZanzoDrill /sc once /st 00:00 /tr \"wscript %USERPROFILE%\\$D\\drill.vbs\" & schtasks /run /tn ZanzoDrill" >/dev/null 2>&1
i=0; until ssh $Q $H "if exist $D\\out\\done echo y" | grep -q y; do sleep 2; i=$((i+1)); [ $i -lt 90 ] || { echo 時間切れ; late=1; break; }; done
ssh $Q $H "schtasks /delete /f /tn ZanzoDrill" >/dev/null 2>&1
rm -rf target/drill target/drill.ps1 target/snap.exe target/src.mp4; mkdir target/drill
ssh $Q $H "cd $D && tar -cf - out" | tar -xf - -C target/drill --strip-components 1
sed 's/^\xef\xbb\xbf//' target/drill/log.txt
for f in target/drill/*.bmp; do ffmpeg -nostdin -v error -y -i "$f" "${f%.bmp}.png" && rm "$f"; done
ssh $Q $H "rd /s /q $D" >/dev/null 2>&1 || true
[ -z "$late" ] && ! grep -q 不合格 target/drill/log.txt
