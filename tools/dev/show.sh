#!/bin/sh
# 直前の pc.sh の結果を短く出す
cd "$(dirname "$0")/../.."
tr -d '\r' < target/pc/out/log.txt | grep -aE '^(3d|video|RAM|save|CPU|exited|書いて|音の機器|[0-9]+ コマ|[0-9]{10} )|"(frames|dropped|audio_drift_ms|trouble|restarts|buffer_bytes)"|中止|Exception|error' | awk '!seen[$0]++'
python3 tools/dev/check.py
