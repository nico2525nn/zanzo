#!/usr/bin/env python3
"""検査用の窓を録ったクリップを調べる: コマの欠落・重複、表示の間隔、音ズレ。"""
import subprocess, sys, glob, sqlite3, os, numpy as np
def run(*a): return subprocess.run(a, capture_output=True, check=True).stdout
def check(p, card=None):
    w, h = map(int, run('ffprobe','-v','error','-select_streams','v','-show_entries','stream=width,height','-of','csv=p=0',p).split(b',')[:2])
    pts = np.array([float(x) for x in run('ffprobe','-v','error','-select_streams','v','-show_entries','frame=pts_time','-of','csv=p=0',p).replace(b',',b'').split()])
    v = np.frombuffer(run('ffmpeg','-v','error','-i',p,'-fps_mode','passthrough','-vf','scale=1280:720,format=gray','-f','rawvideo','-'), np.uint8).reshape(-1,720,1280)
    n = min(len(v), len(pts)); v, pts = v[:n], pts[:n]
    bits = np.stack([v[:, 620:660, 50+b*50:70+b*50].mean((1,2)) > 128 for b in range(24)], 1)
    ids = (bits * (1 << np.arange(24))).sum(1); d = np.diff(ids)
    gap = np.diff(pts) * 1000
    print(f'{p.split("/")[-1]}: {n}コマ {pts[-1]-pts[0]:.2f}秒  欠落 {int((d[d>0]-1).sum())} 重複 {int((d==0).sum())} 逆順 {int((d<0).sum())}  間隔 最大{gap.max():.1f}ms 中央{np.median(gap):.1f}ms')
    if (d > 1).any(): print('  欠けた所:', [(round(float(pts[i]),2), int(d[i]-1)) for i in np.where(d>1)[0][:20]])
    light = v[:, 450:560, 600:700].mean((1,2)) > 128
    lt = [pts[i] for i in range(1, n) if light[i] and not light[i-1]]
    a = np.frombuffer(run('ffmpeg','-v','error','-i',p,'-af','aresample=async=1:first_pts=0','-ac','1','-ar','48000','-f','f32le','-'), np.float32)
    env = np.abs(a).reshape(-1)[:len(a)//48*48].reshape(-1,48).max(1); th = env.max()*.4
    at = [i/1000 for i in range(20, len(env)) if env[i] > th and env[i-20:i].max() <= th]
    off = [(min(at, key=lambda x: abs(x-l))-l)*1000 for l in lt if at and min(abs(x-l) for x in at) < .4]
    print(f'  光 {len(lt)}回 音 {len(at)}回 音のずれ(ms, +は遅い): {[round(o) for o in off]}  音量の山 {env.max():.4f}')
    j = os.path.dirname(os.path.dirname(os.path.dirname(p)))+'/clips.db'
    if os.path.exists(j):
        for (start, file) in sqlite3.connect(j).execute('SELECT start, file FROM clips JOIN cuts ON clip = id WHERE pending = 0'):
            if file.split('/')[-1] != os.path.basename(p): continue
            z = lambda v: [round((start/1e7+x)%1*1000) for x in v]
            print('  秒の頭からの位置(ms): 光', z(lt), '音', z(at))
for p in sys.argv[1:] or glob.glob('target/pc/out/clips/*/*.mp4'): check(p)
