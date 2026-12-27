#!/bin/sh
# PC が空くまで、1分おきに試す。  when-idle.sh <コマンド...>
cd "$(dirname "$0")/../.."
n=0; while [ $n -lt 60 ]; do "$@" >/dev/null 2>&1; sh tools/dev/log.sh | grep -aq '使っているので中止' || exit 0; n=$((n+1)); sleep 60; done; echo ずっと使用中; exit 1
