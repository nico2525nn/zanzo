#!/usr/bin/env python3
"""jitter.ps1 の結果。候補ごとに、窓の描画の間隔がどれだけ乱れたか。"""
import csv, glob, os, numpy as np
rows = {}
for f in glob.glob('target/pc/out/*-[0-9].csv'):
    a = np.array([[int(x) for x in l] for l in csv.reader(open(f)) if len(l) == 3]); e = np.diff(a[len(a)*9//20:, 2]) / 1e4; c = np.median(e)
    rows.setdefault(os.path.basename(f)[:-6], []).append(((abs(e-c) > 1).mean()*100, (e > c*1.5).sum(), e.max(), 1000/e.mean(), np.percentile(e, 99)))
for k, v in sorted(rows.items(), key=lambda x: np.mean([y[0] for y in x[1]])):
    print(f'{k:22}', '  '.join(f'乱れ{a:4.1f}% 1.5倍超{b:3d} 99%{q:5.1f}ms 最大{m:5.1f}ms {fps:5.1f}fps' for a, b, m, fps, q in v))
