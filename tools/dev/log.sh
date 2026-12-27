#!/bin/sh
# 直前の pc.sh の記録を、見出しを除いて読む
cd "$(dirname "$0")/../.."
iconv -c -f utf-8 -t utf-8 target/pc/out/log.txt | tr -d '\r' | sed '1,/^SerializationVersion/d' | tr -d '\000' | grep -avE '^\*+$|^$|トランスクリプト|終了時刻'
