#!/bin/sh
# ビルドして実機で検査し、結果を target/pc に持ってくる。
#   pc.sh [run.ps1 の引数...]     録画の検査
#   SCRIPT=ui pc.sh [-Long]       画面の検査
#   SCRIPT=fault pc.sh -Fault encoder@8+3   わざと壊す検査
#   SCRIPT=setup pc.sh            インストーラーの検査（先に pack.sh）
set -e
cd "$(dirname "$0")/../.."
H=${ZANZO_PC:?検査に使う Windows の ssh 先}; D=zanzo-dev; Q='-q -o BatchMode=yes'
P=${SCRIPT:-run}.ps1
B=target/x86_64-pc-windows-gnu/release
# 故障の検査だけは、わざと壊せる版を使う
case "$SCRIPT" in fault|mic|jitter) [ -n "$SKIP_BUILD" ] || cargo build -q --release -p zanzo-engine --features faults --target x86_64-pc-windows-gnu --target-dir target/faults; B=target/faults/x86_64-pc-windows-gnu/release; SKIP_BUILD=1;; esac
# 作り直すときは、すぐ終わる作り方の画面を使う。重さは配る版（SKIP_BUILD）で見る
UI=${UI:-target/screen/x86_64-pc-windows-gnu/$([ -n "$SKIP_BUILD" ] && echo screen || echo quick)/zanzo-ui.exe}
[ -n "$SKIP_BUILD" ] || { cargo build -q --release -p zanzo-engine --target x86_64-pc-windows-gnu && cargo build -q --release -p zanzo-core --example fill --target x86_64-pc-windows-gnu & cargo build -q --profile quick -p zanzo-ui --target x86_64-pc-windows-gnu --target-dir target/screen; wait; }
ssh $Q $H "del /q zanzo-dev\\out\\done & mkdir zanzo-dev & schtasks /delete /f /tn ZanzoDev" >/dev/null 2>&1 || true
for f in "$P" idle.ps1; do (printf '\357\273\277'; cat "tools/dev/$f") > "target/$f"; done
scp $Q $B/zanzo.exe $B/zanzo-cli.exe $B/zanzo-testcard.exe $UI target/x86_64-pc-windows-gnu/release/examples/fill.exe "target/$P" target/idle.ps1 $([ -f target/dist/ZanzoSetup.exe ] && echo target/dist/ZanzoSetup.exe) $H:$D/ 2>/dev/null
ssh $Q $H "schtasks /create /f /it /tn ZanzoDev /sc once /st 00:00 /tr \"powershell -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File %USERPROFILE%\\zanzo-dev\\$P $*\" >nul 2>&1 & schtasks /run /tn ZanzoDev >nul" 2>/dev/null
i=0; until ssh $Q $H 'if exist zanzo-dev\out\done echo y' 2>/dev/null | grep -q y; do sleep 2; i=$((i+1)); [ $i -lt 100 ] || { echo 時間切れ; break; }; done
rm -rf target/pc; mkdir -p target/pc
ssh $Q $H "cd zanzo-dev && tar -cf - out" 2>/dev/null | tar -xf - -C target/pc
ssh $Q $H "schtasks /delete /f /tn ZanzoDev" >/dev/null 2>&1 || true
LC_ALL=C grep -avE 'zseg|"(on|recording|game|encoder|file|id|width|height)"|^[{}]|^.?\*\*\*|^$' target/pc/out/log.txt | tr -d "\r"
