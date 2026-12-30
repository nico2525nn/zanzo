#!/bin/sh
# 配布する1つのファイル target/dist/ZanzoSetup.exe を作る。
set -e
cd "$(dirname "$0")/../.."
# 作った人のフォルダの場所を、配るファイルに残さない
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C target-feature=+crt-static --remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=zanzo"
T=x86_64-pc-windows-gnu; B=target/$T/release; D=target/dist
cargo build -q --release -p zanzo-engine --target $T &
cargo build -q --profile screen -p zanzo-ui --target $T --target-dir target/screen
wait $!
rm -rf $D; mkdir -p $D/files
# 外すときに使う版は、入れる中身を持たない
env -u ZANZO_PAYLOAD cargo build -q --release -p zanzo-setup --target $T --target-dir target/remover
cp $B/zanzo.exe $B/zanzo-cli.exe target/screen/$T/screen/zanzo-ui.exe $D/files/
cp target/remover/$T/release/zanzo-setup.exe $D/files/uninstall.exe
cp LICENSE $D/files/LICENSE.txt
python3 tools/package/licenses.py > $D/files/THIRD-PARTY.txt
python3 - $D/files > $D/payload <<'PY'
import os, struct, sys
out = sys.stdout.buffer
for n in sorted(os.listdir(sys.argv[1])):
    b = open(os.path.join(sys.argv[1], n), 'rb').read()
    out.write(bytes([len(n)]) + n.encode() + struct.pack('<Q', len(b)) + b)
out.write(b'\0')
PY
zstd -q --ultra -22 -f $D/payload -o $D/payload.zst
ZANZO_PAYLOAD="$PWD/$D/payload.zst" cargo build -q --release -p zanzo-setup --target $T
cp $B/zanzo-setup.exe $D/ZanzoSetup.exe
rm $D/payload $D/payload.zst
ls -l $D/files $D/ZanzoSetup.exe
sha256sum $D/ZanzoSetup.exe
