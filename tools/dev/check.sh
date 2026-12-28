#!/bin/sh
# 実機の検査をまとめて。PC は1台なので順番に、空いている間だけ。  check.sh [audio encoder write hang crash games mic long run switch setup ui]
cd "$(dirname "$0")/../.."; export SKIP_BUILD=1
W="sh tools/dev/when-idle.sh sh tools/dev/pc.sh"; L="sh tools/dev/log.sh"
clips() { find target/pc/out/clips -name '*.mp4' -print0 | xargs -0 python3 tools/dev/check.py | tail -4; }
for c in ${*:-games jitter mic audio encoder switch run long ui setup}; do echo "== $c"; case $c in
audio|encoder|write|hang|crash) case $c in audio) F=audio@8+12;; encoder) F=encoder@8+3;; write) F=write@8+0.5;; hang) F='hang@6+60 -Seconds 36';; crash) F='crash@32+1 -Seconds 44';; esac
  SCRIPT=fault $W -Fault $F; $L | grep -a '秒 \|保存\|終了\|audio:\|video:\|encoder:\|録画が\|crash\|internal\|残った';;
games) SCRIPT=games $W; $L | grep -a '録画=\|saved\|failed\|終了した\|recording\|audio:\|settings'
  find target/pc/out/clips -name '*.mp4' | while read -r f; do echo "$f"; ffmpeg -nostdin -hide_banner -i "$f" -af volumedetect -f null - 2>&1 | grep max_volume; done;;
mic) SCRIPT=mic $W; $L | grep -a 'CPU:\|録画=\|保存\|終了\|mic\|audio:\|コピー'; clips; python3 tools/dev/check.py target/pc/out/shared.mp4;;
jitter) SCRIPT=jitter $W -Rounds 3 -Secs 8 -Card --full_--uncapped_--load_75; python3 tools/dev/jitter.py;;
switch) SCRIPT=switch $W; $L | grep -a '前面\|だけ\|保存\|終了\|switching\|recording';;
run) $W; $L | grep -a 'save ms\|aved\|trouble\|CPU\|audio:\|setting' | head; clips;;
long) SCRIPT=ui $W -Long; $L | grep -a 'コピー\|前面\|CPU\|送れない\|残\|shrink' | head -40; ffprobe -v error -show_entries stream=codec_name,width,height,r_frame_rate,duration,bit_rate -of csv=p=0 target/pc/out/shared.mp4; cp target/pc/out/shared.mp4 target/; mkdir -p target/shots; cp target/pc/out/*.png target/shots/;;
ui) SCRIPT=ui $W; $L | grep -a '前面\|private\|opened\|送れない\|残\|撮らない' | head -40; mkdir -p target/shots; cp target/pc/out/*.png target/shots/;;
setup) SCRIPT=setup $W; $L | grep -a '終了値\|残\|後';;
esac; done
