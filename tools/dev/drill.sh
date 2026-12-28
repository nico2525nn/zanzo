#!/bin/sh
# 窓も音も出さない検査を、PC で行う。ゲームが終わるのを待つ。  drill.sh <10秒以上の H.264+AAC の MP4>
set -e
cd "$(dirname "$0")/../.."
H=${ZANZO_PC:?検査に使う Windows の ssh 先}; D=zanzo-dev; Q='-q -o BatchMode=yes'
cargo build -q --profile quick -p zanzo-ui --features snap --target x86_64-pc-windows-gnu --target-dir target/snap
cargo build -q --release -p zanzo-core --example fill --target x86_64-pc-windows-gnu
until ssh $Q $H 'tasklist /nh' > target/tasks.txt 2>/dev/null && ! grep -qi r5apex target/tasks.txt; do sleep 60; done; rm target/tasks.txt
ssh $Q $H "mkdir $D" >/dev/null 2>&1 || true
(printf '\357\273\277'; cat tools/dev/drill.ps1) > target/drill.ps1
cp target/snap/x86_64-pc-windows-gnu/quick/zanzo-ui.exe target/snap.exe; cp "$1" target/src.mp4
scp $Q target/snap.exe target/src.mp4 target/drill.ps1 target/x86_64-pc-windows-gnu/release/examples/fill.exe $H:$D/
ssh $Q $H "powershell -NoProfile -ExecutionPolicy Bypass -File %USERPROFILE%\\$D\\drill.ps1" | iconv -f cp932 -t utf-8 -c
rm -rf target/drill target/drill.ps1 target/snap.exe target/src.mp4; mkdir target/drill
ssh $Q $H "cd $D && tar -cf - out" | tar -xf - -C target/drill --strip-components 1
for f in target/drill/*.bmp; do ffmpeg -nostdin -v error -y -i "$f" "${f%.bmp}.png" && rm "$f"; done
ssh $Q $H "rd /s /q $D" >/dev/null 2>&1 || true
