#!/usr/bin/env python3
"""毎秒光って鳴る動画の、光と音の位置。縮めたコピーの音ズレを見る。"""
import subprocess, sys, numpy as np
for p in sys.argv[1:]:
    run = lambda *a: subprocess.run(['ffmpeg', '-v', 'error', '-i', p, *a, '-'], capture_output=True).stdout
    pts = np.array([float(x) for x in subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'v', '-show_entries', 'frame=pts_time', '-of', 'csv=p=0', p], capture_output=True, text=True).stdout.replace(',', '').split()])
    v = np.frombuffer(run('-fps_mode', 'passthrough', '-vf', 'scale=32:18,format=gray', '-f', 'rawvideo'), np.uint8).reshape(-1, 576).mean(1) > 200
    a = np.abs(np.frombuffer(run('-af', 'aresample=async=1:first_pts=0', '-ac', '1', '-ar', '48000', '-f', 'f32le'), np.float32)); a = a[:len(a)//48*48].reshape(-1, 48).max(1) > .2
    l = [pts[i] for i in range(1, len(v)) if v[i] and not v[i-1]]; s = [i/1000 for i in range(30, len(a)) if a[i] and not a[i-30:i].any()]
    d = [1000*(min(s, key=lambda x: abs(x-t))-t) for t in l] if s else []
    print(p.split('/')[-1], f'{len(v)}コマ {pts[-1]:.2f}秒 光{len(l)} 音{len(s)} ずれ {min(d):.0f}〜{max(d):.0f}ms' if d else '音なし')
