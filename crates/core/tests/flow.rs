//! 本物の H.264/AAC で、貯める→切る→切り直す→取り込むまでを通す。ffmpeg が必要。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use zanzo_core::db::{Db, Value};
use zanzo_core::clip::{self, Clip, New, Shelf};
use zanzo_core::media::{Media, ReadAt, Source};
use zanzo_core::ring::{self, Format, Writer};
use zanzo_core::steam::{self, Drift, Sound};
use zanzo_core::{SECOND, Ticks, mp4, secs};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("zanzo-{name}-{}", std::process::id()));
        fs::remove_dir_all(&p).ok();
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn ffmpeg(args: &[&str]) -> Vec<u8> {
    let o = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).output().expect("ffmpeg");
    assert!(o.status.success() && o.stderr.is_empty(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}
/// 毎秒頭に白く光って鳴る、60fps の映像。
fn sample(dir: &Path, seconds: u32) -> PathBuf {
    encode(dir, seconds, &["-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-keyint_min", "60", "-sc_threshold", "0", "-bf", "0"])
}
fn encode(dir: &Path, seconds: u32, codec: &[&str]) -> PathBuf {
    let out = dir.join("in.mp4");
    let v = format!("testsrc2=s=320x180:r=60:d={seconds},drawbox=color=white:t=fill:enable='lt(mod(t,1),0.05)'");
    let a = format!("aevalsrc='if(lt(mod(t,1),0.05),0.8*sin(6283*t),0)':s=48000:d={seconds}");
    let mut args = vec!["-f", "lavfi", "-i", &v, "-f", "lavfi", "-i", &a];
    args.extend(codec);
    args.extend(["-pix_fmt", "yuv420p", "-c:a", "aac", out.to_str().unwrap()]);
    ffmpeg(&args);
    out
}
fn open(p: &Path) -> Media {
    mp4::open(Arc::new(fs::File::open(p).unwrap())).unwrap()
}
const EPOCH: Ticks = 5_000 * SECOND;

fn record_as(dir: &Path, session: u64, m: &Media, all: &[(bool, zanzo_core::media::Sample)], format: &Format, keep: Ticks) {
    let mut w = Writer::create(dir, session, keep, format.clone()).unwrap();
    for (video, s) in all {
        let mut b = vec![0; s.size as usize];
        m.sources[s.source as usize].read_exact_at(s.offset, &mut b).unwrap();
        let mut s = *s;
        s.shift(EPOCH);
        if *video { w.video(&s, &b).unwrap() } else { w.audio(false, &s, &b).unwrap() }
    }
    w.flush().unwrap();
}
fn tracks(m: &Media) -> Vec<(bool, zanzo_core::media::Sample)> {
    let mut all: Vec<_> = m.video.samples.iter().map(|s| (true, *s)).collect();
    all.extend(m.audio.as_ref().unwrap().samples.iter().map(|s| (false, *s)));
    all.sort_by_key(|(v, s)| (s.dts, !v));
    all
}
/// 録画側と同じ書き方で、区間に分けて貯める。
fn record(dir: &Path, m: &Media, keep: Ticks) -> Format {
    let format = Format {
        video_entry: m.video.entry.clone(),
        audio_entry: m.audio.as_ref().unwrap().entry.clone(),
        audio_rate: 48_000,
        width: m.width,
        height: m.height,
        epoch_ms: 1_798_000_000_000,
        game: "テスト: ゲーム?".into(),
    };
    let all = tracks(m);
    record_as(dir, 7, m, &all, &format, keep);
    format
}
fn save(m: &Media, p: &Path) {
    let mut f = fs::File::create(p).unwrap();
    let n = mp4::write(m, &mut f).unwrap();
    assert_eq!(n, fs::metadata(p).unwrap().len());
    assert_eq!(n, mp4::written_size(m).unwrap());
}
/// 復号した各コマの (表示時刻, 内容)。
fn frames(p: &Path) -> Vec<(f64, String)> {
    let o = ffmpeg(&["-i", p.to_str().unwrap(), "-map", "0:v", "-fps_mode", "passthrough", "-f", "framemd5", "-"]);
    String::from_utf8(o).unwrap().lines().filter(|l| !l.starts_with('#')).map(|l| {
        let c: Vec<&str> = l.split(',').map(str::trim).collect();
        (c[2].parse::<f64>().unwrap(), c[5].to_string())
    }).collect()
}
/// 編集リストを見ない再生ソフトでの、光った時刻と鳴った時刻。Windows の再生部品がそう。
fn beats_unedited(p: &Path) -> (Vec<f64>, Vec<f64>) {
    let mut b = fs::read(p).unwrap();
    let moov = b.windows(4).position(|w| w == b"mdat").unwrap();
    for i in 0..moov {
        if &b[i..i + 4] == b"edts" {
            b[i..i + 4].copy_from_slice(b"free");
        }
    }
    let plain = p.with_extension("plain.mp4");
    fs::write(&plain, b).unwrap();
    beats(&plain)
}
/// 光った時刻と鳴った時刻（それぞれ秒）。
fn beats(p: &Path) -> (Vec<f64>, Vec<f64>) {
    let p = p.to_str().unwrap();
    let v = ffmpeg(&["-i", p, "-map", "0:v", "-vf", "fps=60:start_time=0,scale=1:1,format=gray", "-f", "rawvideo", "-"]);
    let a = ffmpeg(&["-i", p, "-map", "0:a", "-af", "aresample=async=1:first_pts=0", "-ac", "1", "-ar", "48000", "-f", "s16le", "-"]);
    let rise = |on: Vec<bool>, rate: f64| (0..on.len()).filter(|&i| on[i] && (i == 0 || !on[i - 1])).map(|i| i as f64 / rate).collect::<Vec<_>>();
    let light = rise(v.iter().map(|b| *b > 200).collect(), 60.0);
    let loud: Vec<bool> = a.chunks_exact(96).map(|c| c.chunks_exact(2).any(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 4000)).collect();
    // 波が0をまたぐ所を無視する
    let sound = rise((0..loud.len()).map(|i| loud[i..(i + 8).min(loud.len())].iter().any(|b| *b)).collect(), 1000.0);
    (light, sound.into_iter().map(|t| t + 0.007).collect())
}

#[test]
fn virtual_file_decodes_like_the_original() {
    let d = Dir::new("virtual");
    let src = sample(&d.0, 11);
    let m = open(&src);
    assert_eq!((m.video.samples.len(), m.width, m.height), (660, 320, 180));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    assert_eq!(all.video.samples.len(), 660);
    assert_eq!(f.game, "テスト: ゲーム?");
    let v = mp4::view(&all).unwrap();
    let mut bytes = vec![0; v.size().unwrap() as usize];
    v.read_exact_at(0, &mut bytes).unwrap();
    // 半端な大きさで読んでも同じ
    let mut odd = Vec::new();
    let mut buf = [0; 7919];
    loop {
        let n = v.read_at(odd.len() as u64, &mut buf).unwrap();
        if n == 0 { break }
        assert!(n == buf.len() || odd.len() + n == bytes.len(), "途中で短く返した");
        odd.extend_from_slice(&buf[..n]);
    }
    assert!(bytes == odd);
    let out = d.0.join("v.mp4");
    fs::write(&out, bytes).unwrap();
    let (a, b) = (frames(&src), frames(&out));
    assert_eq!(a.len(), b.len());
    assert!(a.iter().zip(&b).all(|(a, b)| a.1 == b.1));
}

/// 各コマを見せる時刻（秒、最初のコマからの差、早い順）。
fn times(p: &Path) -> Vec<f64> {
    let o = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v", "-show_entries", "packet=pts_time", "-of", "csv=p=0"]).arg(p).output().unwrap();
    let mut t: Vec<f64> = String::from_utf8(o.stdout).unwrap().lines().filter_map(|l| l.trim_end_matches(',').parse().ok()).collect();
    t.sort_by(f64::total_cmp);
    t.iter().map(|x| x - t[0]).collect()
}

/// Steam の HEVC は、解く順と見せる順が違う（B フレーム）。
#[test]
fn reordered_frames_keep_their_order_and_timing() {
    for codec in [
        &["-c:v", "libx264", "-preset", "fast", "-g", "60", "-keyint_min", "60", "-sc_threshold", "0", "-bf", "3"][..],
        &["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "keyint=60:min-keyint=60:scenecut=0:bframes=2:open-gop=0:log-level=none"],
    ] {
        let d = Dir::new(&format!("reorder-{}", codec[1]));
        let src = encode(&d.0, 10, codec);
        let m = open(&src);
        assert!(m.video.samples.iter().any(|s| s.pts != s.dts));
        record(&d.0.join("ring"), &m, 900 * SECOND);
        let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
        let root = d.0.join("clips");
        let from = all.start;
        let new = New { from: from + secs(2.4), to: from + secs(7.7), ..new_clip(&all, &f, 0.0, 1.0) };
        let mut c = Clip::create(&shelf(&root), new).unwrap();
        let (l, s) = beats(&c.path());
        assert_eq!((l.len(), s.len()), (5, 5), "{l:?} {s:?}");
        assert!((l[0] - 0.6).abs() < 0.02 && l.iter().zip(&s).all(|(l, s)| (l - s).abs() < 0.03), "{l:?} {s:?}");
        let (l, s) = beats_unedited(&c.path());
        assert_eq!((l.len(), s.len()), (5, 5), "{l:?} {s:?}");
        assert!((l[0] - 0.6).abs() < 0.02 && l.iter().zip(&s).all(|(l, s)| (l - s).abs() < 0.04), "{l:?} {s:?}");
        for _ in 0..3 {
            c.recut(from + secs(4.3), from + secs(5.1), false).unwrap();
            c.recut(from, all.end, false).unwrap();
        }
        let (a, b) = (frames(&src), frames(&c.path()));
        assert_eq!((a.len(), b.len()), (600, 600));
        assert!(a.iter().zip(&b).all(|(a, b)| a.1 == b.1), "コマの順が変わった");
        let (a, b) = (times(&src), times(&c.path()));
        assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 0.001), "見せる時刻が変わった");
    }
}

#[test]
fn a_cut_starts_exactly_and_stays_in_sync() {
    let d = Dir::new("cut");
    let m = open(&sample(&d.0, 10));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, _) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    // キーフレームの間（2.4秒）から
    let cut = all.slice(EPOCH + secs(2.4), EPOCH + secs(7.7)).unwrap();
    assert!((zanzo_core::to_secs(cut.duration()) - 5.3).abs() < 0.001);
    let out = d.0.join("c.mp4");
    save(&cut, &out);
    let (light, sound) = beats(&out);
    assert_eq!(light.len(), 5, "{light:?}");
    assert!((light[0] - 0.6).abs() < 0.02, "{light:?}");
    assert_eq!(sound.len(), 5, "{sound:?}");
    for (l, s) in light.iter().zip(&sound) {
        assert!((l - s).abs() < 0.03, "映像 {l} 音 {s}");
    }
    let (light, sound) = beats_unedited(&out);
    assert_eq!((light.len(), sound.len()), (5, 5), "{light:?} {sound:?}");
    assert!((light[0] - 0.6).abs() < 0.02 && light.iter().zip(&sound).all(|(l, s)| (l - s).abs() < 0.04), "{light:?} {sound:?}");
    // 読み戻しても範囲が同じ
    let back = open(&out);
    assert!((back.duration() - cut.duration()).abs() < SECOND / 50, "{} {}", back.duration(), cut.duration());
    // 見せないコマの時刻も、元のまま戻る。範囲を広げたときに要る
    let times = |m: &Media| m.video.samples.iter().map(|s| s.pts - m.start).collect::<Vec<_>>();
    assert_eq!(times(&back).len(), times(&cut).len());
    assert!(times(&back).iter().zip(times(&cut)).all(|(a, b)| (a - b).abs() < SECOND / 10_000));
}

/// 切り直しの画面で見る、余白とつないだもの。編集リストを見ない再生ソフトでも合い、データは再生する順に並ぶ。
#[test]
fn a_clip_with_its_margin_plays_in_sync_everywhere() {
    let d = Dir::new("whole");
    let m = open(&encode(&d.0, 12, &["-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-bf", "0", "-ac", "2"]));
    let format = record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, _) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    // 余白を付けて保存するときは、キーフレームの間から始まる
    let part = all.slice(EPOCH + secs(1.7), EPOCH + secs(11.5)).unwrap();
    let mut c = Clip::create(&shelf(&d.0.join("clips")), new_clip(&part, &format, 5.3, 8.4)).unwrap();
    for _ in 0..2 {
        let whole = c.media().unwrap();
        let v = mp4::view(&whole).unwrap();
        let mut b = vec![0; v.size().unwrap() as usize];
        v.read_exact_at(0, &mut b).unwrap();
        let out = d.0.join("whole.mp4");
        fs::write(&out, b).unwrap();
        let (light, sound) = beats_unedited(&out);
        assert_eq!((light.len(), sound.len()), (11, 10), "{light:?} {sound:?}");
        assert!(light[1..].iter().zip(&sound).all(|(l, s)| (l - s).abs() < 0.04), "{light:?} {sound:?}");
        let made = open(&out);
        let mut order: Vec<_> = made.video.samples.iter().chain(&made.audio.as_ref().unwrap().samples).collect();
        order.sort_by_key(|s| s.offset);
        assert!(order.windows(2).all(|w| w[0].dts - w[1].dts < SECOND), "データの並びが、再生する順と違う");
        c.recut(EPOCH + secs(4.1), EPOCH + secs(9.2), false).unwrap();
    }
}

/// 選んだ範囲の間ずっと絵が止まっていても、長さは変わらず、何度でも切り直せる。
#[test]
fn a_cut_inside_a_still_picture_keeps_its_length() {
    let d = Dir::new("frozen");
    let m = open(&sample(&d.0, 10));
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: m.audio.as_ref().unwrap().entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    for silent in [true, false] {
        let mut still = m.clone();
        still.video.samples.truncate(3);
        if silent {
            still.audio = None;
        }
        still.hold(10 * SECOND);
        for s in still.video.samples.iter_mut().chain(still.audio.iter_mut().flat_map(|a| &mut a.samples)) {
            s.shift(EPOCH);
        }
        (still.start, still.end) = (still.start + EPOCH, still.end + EPOCH);
        let mut c = Clip::create(&shelf(&d.0.join(format!("clips{silent}"))), new_clip(&still, &format, 6.0, 10.0)).unwrap();
        for _ in 0..3 {
            let whole = c.media().unwrap();
            assert!((c.to() - c.from() - 4 * SECOND).abs() < SECOND / 20 && (whole.video.end().unwrap() - EPOCH - 10 * SECOND).abs() < SECOND / 20, "{:?}", whole.video.end());
            let (from, to) = (c.from(), c.to());
            c.recut(from, to, false).unwrap();
        }
    }
}

/// 映像や音が途中から始まっても、編集リストを見ない再生ソフトで、もう片方と合う。
#[test]
fn a_late_start_stays_in_sync_everywhere() {
    let d = Dir::new("head");
    let m = open(&encode(&d.0, 6, &["-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-bf", "0", "-ac", "2"]));
    let part: Vec<_> = tracks(&m).into_iter().filter(|(v, s)| *v || s.pts > 14 * SECOND / 10).collect();
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: m.audio.as_ref().unwrap().entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    record_as(&d.0.join("ring"), 1, &m, &part, &format, 900 * SECOND);
    let (all, _) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let out = d.0.join("sound.mp4");
    save(&all, &out);
    let (light, sound) = beats_unedited(&out);
    assert_eq!((light.len(), sound.len()), (6, 4), "{light:?} {sound:?}");
    assert!(light[2..].iter().zip(&sound).all(|(l, s)| (l - s).abs() < 0.04), "{light:?} {sound:?}");
    // 映像のほうが遅い
    let mut late = m.clone();
    late.video.samples.drain(..60);
    late.start = secs(0.5);
    late.audio.as_mut().unwrap().samples.retain(|s| s.end() > secs(0.5));
    let out = d.0.join("picture.mp4");
    save(&late, &out);
    let (light, sound) = beats_unedited(&out);
    assert!(light[1..].iter().zip(&sound[1..]).all(|(l, s)| (l - s).abs() < 0.04), "{light:?} {sound:?}");
    let back = open(&out);
    assert!((back.video.start().unwrap() - back.start - secs(0.5)).abs() < SECOND / 1000);
}

#[test]
fn the_ring_drops_old_segments_but_open_ones_stay_readable() {
    let d = Dir::new("ring");
    let ring_dir = d.0.join("ring");
    let m = open(&sample(&d.0, 12));
    record(&ring_dir, &m, 900 * SECOND);
    let (all, _) = ring::snapshot(&ring_dir, 900 * SECOND).unwrap();
    let (last, _) = ring::snapshot(&ring_dir, 3 * SECOND).unwrap();
    assert!(last.video.samples.len() < all.video.samples.len());
    assert!(last.duration() >= 3 * SECOND);
    let format = record(&d.0.join("other"), &m, SECOND);
    record_as(&ring_dir, 8, &m, &tracks(&m), &format, 4 * SECOND);
    let left = fs::read_dir(&ring_dir).unwrap().count();
    assert!(left <= 5, "{left}");
    save(&all, &d.0.join("old.mp4"));
    assert_eq!(frames(&d.0.join("old.mp4")).len(), 720);
    // 壊れた区間は飛ばす
    let mut files: Vec<_> = fs::read_dir(&ring_dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().unwrap() == "zseg").collect();
    files.sort();
    let half = fs::read(&files[0]).unwrap();
    fs::write(&files[0], &half[..half.len() / 2]).unwrap();
    assert!(ring::snapshot(&ring_dir, 900 * SECOND).is_ok());
}

fn new_clip<'a>(m: &'a Media, f: &'a Format, from: f64, to: f64) -> New<'a> {
    New { media: m, format: f, name: "試合: 1/2".into(), from: EPOCH + secs(from), to: EPOCH + secs(to), voice: false, marks: &[], origin: None, note: None }
}
fn total(c: &Clip) -> u64 {
    let (a, b) = c.bytes();
    a + b
}

#[test]
fn a_clip_can_shrink_and_grow_again_without_losing_or_doubling_data() {
    let d = Dir::new("clip");
    let m = open(&sample(&d.0, 10));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let mut c = Clip::create(&shelf(&root), new_clip(&all, &f, 3.0, 8.0)).unwrap();
    assert_eq!(c.path().file_name().unwrap(), "試合- 1-2.mp4");
    assert_eq!(frames(&c.path()).len(), 300);
    let raw: u64 = all.video.samples.iter().chain(&all.audio.as_ref().unwrap().samples).map(|s| u64::from(s.size)).sum();
    assert!(total(&c) < raw + 40_000, "二重に持っている: {} / {raw}", total(&c));
    let whole = c.media().unwrap();
    assert_eq!(whole.video.samples.len(), 600);

    for i in 0..20 {
        let a = 1.0 + f64::from(i % 5) * 0.7;
        c.recut(EPOCH + secs(a), EPOCH + secs(9.5 - f64::from(i % 3)), false).unwrap();
    }
    c.recut(EPOCH, EPOCH + secs(10.0), false).unwrap();
    let p = d.0.join("all.mp4");
    save(&all, &p);
    let (a, b) = (frames(&p), frames(&c.path()));
    assert_eq!(a.len(), b.len());
    assert!(a.iter().zip(&b).all(|(a, b)| a.1 == b.1), "切り直しでコマが変わった");
    let (l, s) = beats(&c.path());
    assert_eq!((l.len(), s.len()), (10, 10));
    assert!(l.iter().zip(&s).all(|(l, s)| (l - s).abs() < 0.03), "{l:?} {s:?}");
    // 余計なファイルが残らない
    assert!(fs::read_dir(root.join(".zanzo")).unwrap().count() <= 3);

    let copy = c.save_as("別名", EPOCH + secs(2.0), EPOCH + secs(4.0), false).unwrap();
    assert_eq!(frames(&copy.path()).len(), 120);
    c.rename("新しい名前").unwrap();
    c.recut(EPOCH + secs(4.0), EPOCH + secs(6.0), false).unwrap();
    // 並べた時点の古い内容からでも、今の中身が開く。他の保存の途中でも待たない
    let stale = clip::list(&shelf(&root)).unwrap().into_iter().find(|x| x.id == c.id).unwrap();
    c.recut(EPOCH + secs(5.0), EPOCH + secs(6.0), false).unwrap();
    let busy = fs::File::open(root.join(".zanzo/clips.lock")).unwrap();
    busy.lock().unwrap();
    let (now, media) = stale.open().unwrap();
    drop(busy);
    assert_eq!((now.from(), media.video.samples.len()), (c.from(), c.media().unwrap().video.samples.len()));
    // 大文字と小文字だけの違いでも、変えられる
    c.rename("Name").unwrap();
    c.rename("name").unwrap();
    c.rename("新しい名前").unwrap();
    let names: Vec<_> = clip::list(&shelf(&root)).unwrap().iter().map(|c| c.info.name.clone()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"新しい名前".to_string()));
    assert!(clip::list(&shelf(&root)).unwrap().iter().all(|c| c.media().is_ok()));
}

#[test]
fn my_voice_can_be_added_and_removed_after_saving() {
    let d = Dir::new("voice");
    let m = open(&sample(&d.0, 6));
    let format = record(&d.0.join("other"), &m, 900 * SECOND);
    // 声の入った音の代わりに、見分けの付く中身を書く
    let mut w = Writer::create(&d.0.join("ring"), 7, 900 * SECOND, format).unwrap();
    for (video, mut s) in tracks(&m) {
        let mut b = vec![0; s.size as usize];
        m.sources[s.source as usize].read_exact_at(s.offset, &mut b).unwrap();
        s.shift(EPOCH);
        if video {
            w.video(&s, &b).unwrap();
        } else {
            w.audio(false, &s, &b).unwrap();
            w.audio(true, &s, &vec![0x5a; b.len()]).unwrap();
        }
    }
    w.flush().unwrap();
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    assert_eq!(all.audio.as_ref().unwrap().samples.len(), all.voiced.as_ref().unwrap().samples.len());
    let voiced = |p: &Path| {
        let m = open(p);
        let a = m.audio.as_ref().unwrap();
        let bytes = |s: &zanzo_core::media::Sample| {
            let mut b = vec![0; s.size as usize];
            m.sources[s.source as usize].read_exact_at(s.offset, &mut b).unwrap();
            b.iter().all(|x| *x == 0x5a)
        };
        let n = a.samples.iter().filter(|s| bytes(s)).count();
        assert!(n == 0 || n == a.samples.len(), "混ざっている: {n}");
        n > 0
    };
    let root = d.0.join("clips");
    let at = |s: f64| EPOCH + secs(s);
    let mut c = Clip::create(&shelf(&root), new_clip(&all, &f, 1.0, 3.0)).unwrap();
    assert!(!voiced(&c.path()) && !c.voice());
    // 声を入れないファイルには、声が残っていない
    assert!(!fs::read(c.path()).unwrap().windows(64).any(|w| w == [0x5a; 64]));
    for (from, to, voice) in [(1.0, 3.0, true), (0.0, 5.0, true), (2.0, 4.0, false), (0.5, 5.5, true), (0.0, 6.0, false)] {
        c.recut(at(from), at(to), voice).unwrap();
        assert_eq!((voiced(&c.path()), c.voice()), (voice, voice));
        let now = c.media().unwrap();
        assert_eq!(now.audio.unwrap().samples.len(), all.audio.as_ref().unwrap().samples.len());
        assert_eq!(now.voiced.unwrap().samples.len(), all.voiced.as_ref().unwrap().samples.len());
        assert_eq!(now.video.samples.len(), all.video.samples.len());
    }
    let (l, s) = beats(&c.path());
    assert!(l.len() == s.len() && l.iter().zip(&s).all(|(l, s)| (l - s).abs() < 0.03), "{l:?} {s:?}");
    // マイクを録っていなければ、頼まれても声なし
    let mut plain = all.clone();
    plain.voiced = None;
    let c = Clip::create(&shelf(&root), New { voice: true, ..new_clip(&plain, &f, 1.0, 3.0) }).unwrap();
    assert!(!c.voice());
}

const DB: &str = ".zanzo/clips.db";
/// 試験では、一覧も同じフォルダに置く。まとめて写せるように。
fn shelf(root: &Path) -> Shelf {
    Shelf { clips: root.into(), data: root.join(".zanzo") }
}

fn margin_name(root: &Path) -> String {
    Db::open(&root.join(DB), false).unwrap().rows("SELECT margin FROM cuts WHERE pending = 0", &[], |r| r.text(0)).unwrap().remove(0)
}

/// `new` の範囲へ「これから入れ替える」と書いた所で落ちた形にする。
fn about_to_become(root: &Path, new: &Path) {
    let db = Db::open(&root.join(DB), false).unwrap();
    db.run("ATTACH ? AS new", &[Value::Text(new.join(DB).to_str().unwrap())]).unwrap();
    db.exec("INSERT INTO cuts SELECT clip, 1, start, stop, size, mark_a, mark_b, margin, voice FROM new.cuts WHERE pending = 0").unwrap();
}

#[test]
fn a_crash_while_recutting_keeps_one_consistent_version() {
    let d = Dir::new("crash");
    let m = open(&sample(&d.0, 8));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let mut c = Clip::create(&shelf(&root), new_clip(&all, &f, 2.0, 5.0)).unwrap();
    let copy = |to: &str| {
        let out = d.0.join(to);
        fs::remove_dir_all(&out).ok();
        assert!(Command::new("cp").arg("-r").arg(&root).arg(&out).status().unwrap().success());
        out
    };
    let before = copy("before");
    c.recut(EPOCH + secs(1.0), EPOCH + secs(6.0), false).unwrap();
    let after = copy("after");
    let margin = |r: &Path| r.join(".zanzo").join(margin_name(r));
    for (swapped, seconds) in [(false, 3.0), (true, 5.0)] {
        // 余白は新旧両方ある。MP4 だけが、入れ替わる前か後か
        let root = d.0.join("mid");
        fs::remove_dir_all(&root).ok();
        assert!(Command::new("cp").arg("-r").arg(if swapped { &after } else { &before }).arg(&root).status().unwrap().success());
        for from in [&before, &after] {
            fs::copy(margin(from), root.join(".zanzo").join(margin(from).file_name().unwrap())).unwrap();
        }
        fs::copy(before.join(DB), root.join(DB)).unwrap();
        about_to_become(&root, &after);
        Db::open(&root.join(DB), false).unwrap().run("UPDATE clips SET folder = ?", &[Value::Text(root.to_str().unwrap())]).unwrap();
        let list = clip::list(&shelf(&root)).unwrap();
        assert_eq!(list.len(), 1);
        let c = &list[0];
        assert!((zanzo_core::to_secs(c.to() - c.from()) - seconds).abs() < 0.01);
        assert_eq!(c.media().unwrap().video.samples.len(), 480);
        clip::recover(&shelf(&root));
        assert_eq!(fs::read_dir(root.join(".zanzo")).unwrap().count(), 3);
    }
}

/// 保存や切り直しの最中に一覧を読んでも、何も壊れない。
#[test]
fn listing_never_disturbs_work_in_progress() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let d = Dir::new("busy");
    let m = open(&sample(&d.0, 8));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let stop = AtomicBool::new(false);
    std::thread::scope(|t| {
        for _ in 0..2 {
            t.spawn(|| while !stop.load(Relaxed) {
                clip::list(&shelf(&root)).unwrap();
                clip::recover(&shelf(&root));
            });
        }
        let mut c = Clip::create(&shelf(&root), new_clip(&all, &f, 2.0, 5.0)).unwrap();
        for i in 0..20 {
            // 始点が同じでも、別のクリップになる
            Clip::create(&shelf(&root), new_clip(&all, &f, 1.0, 3.0 + f64::from(i) * 0.1)).unwrap();
            c.recut(EPOCH + secs(f64::from(i % 3)), EPOCH + secs(4.0), false).unwrap();
            assert_eq!(c.media().unwrap().video.samples.len(), 480);
        }
        stop.store(true, Relaxed);
    });
    let list = clip::list(&shelf(&root)).unwrap();
    assert_eq!(list.len(), 21);
    assert!(list.iter().all(|c| c.media().unwrap().video.samples.len() == 480));
}

/// 消しても行は残る。ごみ箱から戻せば並び、同じ名前で保存し直せば入れ替わる。
#[test]
fn a_deleted_clip_can_come_back() {
    let d = Dir::new("trash");
    let m = open(&sample(&d.0, 6));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let marks = [EPOCH + secs(1.5), EPOCH + secs(2.5)];
    let c = Clip::create(&shelf(&root), New { marks: &marks, note: Some("メモ".into()), ..new_clip(&all, &f, 1.0, 3.0) }).unwrap();
    assert_eq!(clip::list(&shelf(&root)).unwrap()[0].info, c.info);
    let bin = d.0.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let files = c.files();
    files.iter().for_each(|p| fs::rename(p, bin.join(p.file_name().unwrap())).unwrap());
    assert!(clip::list(&shelf(&root)).unwrap().is_empty());
    files.iter().for_each(|p| fs::rename(bin.join(p.file_name().unwrap()), p).unwrap());
    let back = clip::list(&shelf(&root)).unwrap();
    assert_eq!(back[0].info, c.info);
    assert!(back[0].media().is_ok());
    files.iter().for_each(|p| fs::remove_file(p).unwrap());
    let new = Clip::create(&shelf(&root), new_clip(&all, &f, 1.0, 4.0)).unwrap();
    let list = clip::list(&shelf(&root)).unwrap();
    assert_eq!((list.len(), &list[0].id), (1, &new.id));
}

/// 保存先を変えても前のクリップは並び、動画ごと移しても見つかる。
#[test]
fn clips_survive_a_change_of_folder() {
    let d = Dir::new("move");
    let m = open(&sample(&d.0, 6));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let at = |x: &str| Shelf { clips: d.0.join(x), data: d.0.join("data") };
    Clip::create(&at("one"), new_clip(&all, &f, 1.0, 3.0)).unwrap();
    Clip::create(&at("two"), new_clip(&all, &f, 1.0, 3.0)).unwrap();
    assert_eq!(clip::list(&at("two")).unwrap().len(), 2);
    fs::rename(d.0.join("one"), d.0.join("three")).unwrap();
    fs::rename(d.0.join("two"), d.0.join("four")).unwrap();
    assert!(clip::list(&at("two")).unwrap().is_empty());
    let mut c = clip::list(&at("three")).unwrap().remove(0);
    assert!(c.path().starts_with(d.0.join("three")));
    c.recut(EPOCH, EPOCH + secs(6.0), false).unwrap();
    // 余白がなくなれば、隠しフォルダも残らない
    assert!(!d.0.join("three/.zanzo").exists());
    assert_eq!(clip::list(&at("two")).unwrap()[0].info, c.info);
}

/// 余白のファイルがなくても、動画は開けて、短くできる。広げられないだけ。
#[test]
fn a_clip_outlives_its_margin() {
    let d = Dir::new("bare");
    let m = open(&sample(&d.0, 6));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let at = Shelf { clips: root.clone(), data: d.0.clone() };
    let mut c = Clip::create(&at, new_clip(&all, &f, 1.0, 5.0)).unwrap();
    fs::remove_dir_all(root.join(".zanzo")).unwrap();
    assert_eq!(c.media().unwrap().video.samples.len(), 240);
    c.recut(EPOCH + secs(2.0), EPOCH + secs(4.0), false).unwrap();
    assert_eq!(frames(&c.path()).len(), 120);
    assert_eq!(c.media().unwrap().video.samples.len(), 240);
}

/// 切り直しの途中で落ち、次の起動でドライブが見えなくても、戻ってきたときに何も失っていない。
#[test]
fn a_missing_drive_decides_nothing() {
    let d = Dir::new("away");
    let m = open(&sample(&d.0, 6));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let (root, away) = (d.0.join("clips"), d.0.join("away"));
    let shelf = Shelf { clips: root.clone(), data: d.0.clone() };
    let mut c = Clip::create(&shelf, new_clip(&all, &f, 2.0, 5.0)).unwrap();
    fs::copy(d.0.join("clips.db"), d.0.join("old.db")).unwrap();
    c.recut(EPOCH + secs(3.0), EPOCH + secs(4.0), false).unwrap();
    // 動画は新しいほうに入れ替わったが、記録は「これから入れ替える」のまま
    Db::open(&d.0.join("clips.db"), false).unwrap().exec(&format!("ATTACH '{}' AS old;
        UPDATE cuts SET pending = 1;
        INSERT INTO cuts SELECT * FROM old.cuts", d.0.join("old.db").display())).unwrap();
    fs::rename(&root, &away).unwrap();
    clip::recover(&shelf);
    fs::rename(&away, &root).unwrap();
    clip::recover(&shelf);
    let list = clip::list(&shelf).unwrap();
    assert!((zanzo_core::to_secs(list[0].to() - list[0].from()) - 1.0).abs() < 0.01);
    assert_eq!(list[0].media().unwrap().video.samples.len(), 360);
}

/// 一覧の一部だけが壊れても、保存は続けられ、読める行は残る。
#[test]
fn a_damaged_list_keeps_what_it_can() {
    let d = Dir::new("damaged");
    let m = open(&sample(&d.0, 3));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let list = d.0.join(DB);
    for _ in 0..12 {
        Clip::create(&shelf(&d.0), new_clip(&all, &f, 1.0, 2.0)).unwrap();
    }
    let good = fs::read(&list).unwrap();
    let mut kept = 0;
    // 1ページずつ壊してみる
    for page in 1..good.len() / 4096 {
        let mut b = good.clone();
        b[page * 4096..(page + 1) * 4096].fill(0xa5);
        fs::write(&list, b).unwrap();
        Clip::create(&shelf(&d.0), new_clip(&all, &f, 1.0, 2.0)).unwrap_or_else(|e| panic!("{page}: {e:#}"));
        kept = kept.max(clip::list(&shelf(&d.0)).map_or(0, |v| v.len()));
    }
    assert!(kept > 6, "{kept}");
}

/// 一覧が壊れていたら、空とは言わずに知らせる。それでも、新しいクリップは保存できる。
#[test]
fn a_broken_list_is_not_an_empty_one() {
    let d = Dir::new("broken");
    fs::create_dir_all(d.0.join(".zanzo")).unwrap();
    assert!(clip::list(&shelf(&d.0)).unwrap().is_empty());
    fs::write(d.0.join(DB), "x".repeat(5000)).unwrap();
    assert!(clip::list(&shelf(&d.0)).is_err());
    let m = open(&sample(&d.0, 3));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    Clip::create(&shelf(&d.0), new_clip(&all, &f, 1.0, 2.0)).unwrap();
    assert_eq!(clip::list(&shelf(&d.0)).unwrap().len(), 1);
    // 壊れたものも、捨てずに残す
    assert!(fs::read_dir(d.0.join(".zanzo")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("broken-")));
}

#[test]
fn a_save_that_died_is_cleaned_up() {
    let d = Dir::new("dead");
    let m = open(&sample(&d.0, 6));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let c = Clip::create(&shelf(&root), new_clip(&all, &f, 1.0, 3.0)).unwrap();
    // MP4 を書く前に落ちた形に戻す
    let db = Db::open(&root.join(DB), false).unwrap();
    db.exec("INSERT INTO cuts SELECT clip, 1, start, stop, size, mark_a, mark_b, margin, voice FROM cuts;
             UPDATE cuts SET start = 0, stop = 0, size = 0, margin = NULL WHERE pending = 0").unwrap();
    drop(db);
    fs::write(c.path(), []).unwrap();
    assert!(clip::list(&shelf(&root)).unwrap().is_empty());
    clip::recover(&shelf(&root));
    let left: Vec<_> = walk(&root).into_iter().filter(|p| !["clips.lock", "clips.db"].contains(&p.file_name().unwrap().to_str().unwrap())).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// 書いている途中で落ちても、失うのは最後の区間だけ。ファイルは約30秒に1つ。
#[test]
fn a_torn_write_loses_only_the_last_segment() {
    let d = Dir::new("torn");
    let ring_dir = d.0.join("ring");
    let m = open(&sample(&d.0, 66));
    record(&ring_dir, &m, 900 * SECOND);
    let mut files: Vec<_> = walk(&ring_dir);
    files.sort();
    assert_eq!(files.len(), 3);
    let last = files.pop().unwrap();
    let all = fs::read(&last).unwrap();
    fs::write(&last, &all[..all.len() - 100]).unwrap();
    let (got, _) = ring::snapshot(&ring_dir, 900 * SECOND).unwrap();
    assert!((got.duration() - 64 * SECOND).abs() < SECOND, "{}", got.duration());
    let out = d.0.join("torn.mp4");
    save(&got, &out);
    assert_eq!(frames(&out).len(), 64 * 60);
}

/// 大きさが同じでも、入れ替わる前か後かを見分ける。
#[test]
fn a_crash_between_equal_sizes_loses_nothing() {
    let d = Dir::new("equal");
    let mut m = open(&sample(&d.0, 6));
    let entry = m.audio.take().unwrap().entry;
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: entry, audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    let all: Vec<_> = m.video.samples.iter().map(|s| (true, *s)).collect();
    record_as(&d.0.join("ring"), 1, &m, &all, &format, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let root = d.0.join("clips");
    let mut c = Clip::create(&shelf(&root), new_clip(&all, &f, 2.102, 4.0)).unwrap();
    let mp4 = c.path();
    let old = (fs::read(root.join(DB)).unwrap(), fs::read(&mp4).unwrap());
    let margin = root.join(".zanzo").join(margin_name(&root));
    let kept = (margin.clone(), fs::read(margin).unwrap());
    c.recut(EPOCH + secs(2.108), EPOCH + secs(4.0), false).unwrap();
    assert_eq!(fs::metadata(&mp4).unwrap().len() as usize, old.1.len());
    let after = d.0.join("after");
    fs::create_dir_all(after.join(".zanzo")).unwrap();
    fs::rename(root.join(DB), after.join(DB)).unwrap();
    fs::write(root.join(DB), &old.0).unwrap();
    about_to_become(&root, &after);
    fs::write(&mp4, &old.1).unwrap();
    fs::write(&kept.0, &kept.1).unwrap();
    clip::recover(&shelf(&root));
    let c = &clip::list(&shelf(&root)).unwrap()[0];
    assert!((c.from() - EPOCH - secs(2.102)).abs() < SECOND / 1000);
    assert_eq!(c.media().unwrap().video.samples.len(), 360);
}

/// 録画先に、利用者の他のファイルがあっても触らない。
#[test]
fn other_peoples_files_are_left_alone() {
    let d = Dir::new("others");
    let m = open(&sample(&d.0, 3));
    let ring_dir = d.0.join("ring");
    fs::create_dir_all(&ring_dir).unwrap();
    let mine = ["movie.mkv.part", "notes.marks", "a-1.zseg", "12-3.zseg", "+7-00000000.zseg", "+7.marks"];
    mine.iter().for_each(|n| fs::write(ring_dir.join(n), "x").unwrap());
    fs::write(ring_dir.join("5.marks"), "1").unwrap();
    record(&ring_dir, &m, 900 * SECOND);
    assert!(!ring_dir.join("5.marks").exists());
    assert!(!ring::expire(&ring_dir, 900 * SECOND));
    assert!(ring::purge(&ring_dir));
    // 読めない場所は「もうない」とは言わない
    assert!(!ring::expire(&d.0.join("unplugged"), 0));
    let mut left: Vec<_> = fs::read_dir(&ring_dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    let mut mine: Vec<_> = mine.map(String::from).into();
    mine.sort();
    assert_eq!(left, mine);
}

/// 音のない範囲で保存しても、余白の音は失わない。
#[test]
fn margin_sound_survives_a_silent_cut() {
    let d = Dir::new("quiet");
    let m = open(&sample(&d.0, 10));
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: m.audio.as_ref().unwrap().entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    let part: Vec<_> = tracks(&m).into_iter().filter(|(v, s)| *v || s.pts < 45 * SECOND / 10).collect();
    record_as(&d.0.join("ring"), 1, &m, &part, &format, 900 * SECOND);
    let (all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let mut c = Clip::create(&shelf(&d.0.join("clips")), new_clip(&all, &f, 6.0, 9.0)).unwrap();
    assert!(open(&c.path()).audio.is_none());
    c.recut(EPOCH, EPOCH + secs(10.0), false).unwrap();
    assert_eq!(beats(&c.path()).1.len(), 5);
}

/// 音の準備が映像より遅れても、後の音は残る。
#[test]
fn sound_that_starts_late_is_kept() {
    let d = Dir::new("late");
    let m = open(&sample(&d.0, 9));
    let audio = m.audio.as_ref().unwrap().entry.clone();
    let format = Format { video_entry: m.video.entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    let mut w = Writer::create(&d.0, 1, 900 * SECOND, format).unwrap();
    for (video, s) in tracks(&m) {
        let mut b = vec![0; s.size as usize];
        m.sources[0].read_exact_at(s.offset, &mut b).unwrap();
        if video {
            w.video(&s, &b).unwrap();
        } else if s.pts > 5 * SECOND {
            w.audio_format(&audio).unwrap();
            w.audio(false, &s, &b).unwrap();
        }
    }
    w.flush().unwrap();
    let (all, _) = ring::snapshot(&d.0, 900 * SECOND).unwrap();
    assert!((all.audio.unwrap().start().unwrap() - 5 * SECOND).abs() < SECOND / 10);
    assert_eq!(all.video.samples.len(), 540);
}

/// 音の取り込みが止まっていた間は、無音になる。後ろの音は、詰まらずに元の時刻で鳴る。
#[test]
fn lost_sound_becomes_silence() {
    let d = Dir::new("gap");
    // 録画側と同じ、ステレオの音で
    let m = open(&encode(&d.0, 10, &["-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-bf", "0", "-ac", "2"]));
    let all: Vec<_> = tracks(&m).into_iter().filter(|(v, s)| *v || !(33 * SECOND / 10..67 * SECOND / 10).contains(&s.pts)).collect();
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: m.audio.as_ref().unwrap().entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    record_as(&d.0.join("ring"), 1, &m, &all, &format, 900 * SECOND);
    let (got, _) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    // 長く眠っていた PC でも、無音は頼んだ長さの分しか作らない
    let late: Vec<_> = tracks(&m).into_iter().map(|(v, mut s)| {
        if s.pts >= 5 * SECOND {
            s.shift(60 * 3600 * SECOND);
        }
        (v, s)
    }).collect();
    let slept = d.0.join("slept");
    let mut w = Writer::create(&slept, 1, 900 * SECOND, format.clone()).unwrap();
    for (i, (v, s)) in late.iter().enumerate() {
        let mut b = vec![0; s.size as usize];
        m.sources[s.source as usize].read_exact_at(s.offset, &mut b).unwrap();
        if *v { w.video(&zanzo_core::media::Sample { key: s.key || i == 0, ..*s }, &b).unwrap() } else { w.audio(false, s, &b).unwrap() }
    }
    w.flush().unwrap();
    let (long, _) = ring::snapshot(&slept, 40 * SECOND).unwrap();
    assert!((long.duration() - 40 * SECOND).abs() < SECOND, "{}", long.duration());
    assert!(long.audio.unwrap().samples.len() < 40 * 47 + 10);
    let a = &got.audio.as_ref().unwrap().samples;
    assert!(a.windows(2).all(|w| w[1].pts - w[0].end() < SECOND / 50));
    let p = d.0.join("gap.mp4");
    save(&got, &p);
    // 時刻を見ずに、音をただつないだもの。それでも光とそろっている
    let pcm = ffmpeg(&["-i", p.to_str().unwrap(), "-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "s16le", "-"]);
    assert!((pcm.len() as f64 / 96_000.0 - 10.0).abs() < 0.1, "{}", pcm.len() as f64 / 96_000.0);
    let (light, sound) = beats(&p);
    assert_eq!(light.len(), 10);
    assert!(sound.len() == 7 || sound.len() == 6, "{sound:?}");
    assert!(sound.iter().all(|s| light.iter().any(|l| (l - s).abs() < 0.03)), "{light:?} {sound:?}");
}

/// 絵が止まっている間も、頼んだ長さが返り、止まった絵が見える。
#[test]
fn a_still_picture_is_held() {
    let d = Dir::new("still");
    let m = open(&sample(&d.0, 80));
    let all: Vec<_> = tracks(&m).into_iter().filter(|(v, s)| !v || !(3 * SECOND..75 * SECOND).contains(&s.pts)).collect();
    let format = Format { video_entry: m.video.entry.clone(), audio_entry: m.audio.as_ref().unwrap().entry.clone(), audio_rate: 48_000, width: 320, height: 180, ..Default::default() };
    // 10秒しか残さない設定でも、止まった絵のある区間は消さない
    for (session, end) in [(1, 80), (2, 60)] {
        let part: Vec<_> = all.iter().copied().filter(|(_, s)| s.pts < end * SECOND).collect();
        record_as(&d.0.join("ring"), session, &m, &part, &format, 10 * SECOND);
        let (got, _) = ring::snapshot(&d.0.join("ring"), 9 * SECOND).unwrap();
        assert!((got.duration() - 9 * SECOND).abs() < SECOND / 10, "{}", got.duration());
        assert!(got.video.start().unwrap() < got.start);
        let out = d.0.join("still.mp4");
        save(&got, &out);
        let back = open(&out);
        assert!((back.duration() - got.duration()).abs() < SECOND / 20, "{} {}", back.duration(), got.duration());
    }
}

/// ゲームが落ちて録画が始まり直しても、前の録画は期限まで残る。
#[test]
fn the_previous_recording_survives_a_restart() {
    let d = Dir::new("again");
    let ring_dir = d.0.join("ring");
    let m = open(&sample(&d.0, 6));
    let all = tracks(&m);
    let format = record(&ring_dir, &m, 900 * SECOND);
    ring::mark(&ring_dir, 7, 123).unwrap();
    record_as(&ring_dir, 8, &m, &all, &format, 900 * SECOND);
    assert_eq!(ring::sessions(&ring_dir), [7, 8]);
    assert_eq!(ring::snapshot_of(&ring_dir, 7, 900 * SECOND).unwrap().0.video.samples.len(), 360);
    assert_eq!(ring::marks(&ring_dir, 7), [123]);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    record_as(&ring_dir, 9, &m, &all, &format, SECOND);
    assert_eq!(ring::sessions(&ring_dir), [9]);
    record_as(&ring_dir, 10, &m, &all, &format, 900 * SECOND);
    assert!(!ring_dir.join("7.marks").exists());
}

#[test]
fn a_failed_save_leaves_nothing_behind() {
    let d = Dir::new("fail");
    let m = open(&sample(&d.0, 3));
    record(&d.0.join("ring"), &m, 900 * SECOND);
    let (mut all, f) = ring::snapshot(&d.0.join("ring"), 900 * SECOND).unwrap();
    let cut: Source = Arc::new(vec![0u8; 100]);
    *all.sources.last_mut().unwrap() = cut;
    let root = d.0.join("clips");
    assert!(Clip::create(&shelf(&root), new_clip(&all, &f, 0.0, 3.0)).is_err());
    assert!(clip::list(&shelf(&root)).unwrap().is_empty());
    let left: Vec<_> = walk(&root).into_iter().filter(|p| !["clips.lock", "clips.db"].contains(&p.file_name().unwrap().to_str().unwrap())).collect();
    assert!(left.is_empty(), "{left:?}");
}
fn walk(p: &Path) -> Vec<PathBuf> {
    fs::read_dir(p).into_iter().flatten().flatten().flat_map(|e| {
        let p = e.path();
        if p.is_dir() { walk(&p) } else { vec![p] }
    }).collect()
}

/// Steam と同じ形（3秒ごとの断片と MPD）。音は `late` 秒遅らせる。
fn steam_clip(dir: &Path, src: &Path, late: f64) -> PathBuf {
    let steam = dir.join("steam");
    let clip = steam.join("userdata/1/gamerecordings/clips/clip_1172470_20261225_143812");
    let video = clip.join("video/bg_1172470_20261225_014148");
    fs::create_dir_all(&video).unwrap();
    fs::create_dir_all(steam.join("logs")).unwrap();
    let af = format!("adelay={}:all=1", (late * 1000.0) as u32);
    let s = src.to_str().unwrap();
    ffmpeg(&["-i", s, "-c:v", "copy", "-c:a", "aac", "-af", &af, "-t", "12", "-f", "dash", "-seg_duration", "3", "-use_template", "1",
        "-use_timeline", "0", "-init_seg_name", "init-stream$RepresentationID$.m4s", "-media_seg_name",
        "chunk-stream$RepresentationID$-$Number%05d$.m4s", video.join("session.mpd").to_str().unwrap()]);
    let mpd = fs::read_to_string(video.join("session.mpd")).unwrap().replace("start=\"PT0.0S\"", "start=\"PT5H10M42.0S\"");
    assert!(mpd.contains("PT5H10M42.0S"));
    fs::write(video.join("session.mpd"), mpd).unwrap();
    let name = "エーペックスレジェンズ - 2026-12-25 23:38:10".as_bytes();
    let mut pb = vec![0x20, 0xf6, 0xc7, 0x47, 0x3a, name.len() as u8];
    pb.extend_from_slice(name);
    fs::write(clip.join("clip.pb"), pb).unwrap();
    // 録画開始 10:41:48 JST + 5:10:42 = 15:52:30 JST
    fs::write(steam.join("logs/streaming_log.txt"),
        "[2026-12-25 15:52:17][1.0] Audio source [X (3- DAC)]: init=5, adjustment=72000, through=1, mixed=2\n").unwrap();
    steam
}

#[test]
fn steam_clips_come_in_with_their_sound_fixed() {
    let d = Dir::new("steam");
    let steam = steam_clip(&d.0, &sample(&d.0, 12), 1.5);
    let before: Vec<_> = walk(&steam).into_iter().map(|p| (fs::read(&p).unwrap(), p)).collect();
    let lib = steam::libraries(&steam);
    assert_eq!(lib.len(), 1);
    let found = steam::scan(&lib[0]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].app, 1_172_470);
    assert_eq!(found[0].name.as_deref(), Some("エーペックスレジェンズ - 2026-12-25 23:38:10"));
    let drift = Drift::read(&steam, 32_400);
    assert_eq!(drift.len(), 1);
    let root = d.0.join("clips");
    let (c, sound) = steam::import(&found[0], &shelf(&root), "Apex Legends", &drift).unwrap();
    assert_eq!(sound, Sound::Fixed(secs(1.5)));
    assert_eq!(c.info.recorded_ms, 1_798_181_550_000);
    let (l, s) = beats(&c.path());
    assert!(l.len() >= 11 && s.len() >= 9, "{l:?} {s:?}");
    for s in &s {
        assert!(l.iter().any(|l| (l - s).abs() < 0.04), "映像 {l:?} 音 {s}");
    }
    assert!(before.iter().all(|(b, p)| fs::read(p).unwrap() == *b), "Steam のファイルが変わった");
    // clip.pb が壊れていても、断片が欠けていても取り込む
    let clip = &found[0].dir;
    fs::write(clip.join("clip.pb"), [0xff; 40]).unwrap();
    fs::remove_file(clip.join("video/bg_1172470_20261225_014148/chunk-stream0-00003.m4s")).unwrap();
    let again = steam::scan(&lib[0]);
    let (c, _) = steam::import(&again[0], &shelf(&root), "Apex Legends", &Drift::default()).unwrap();
    assert_eq!(frames(&c.path()).len(), 360);
}

/// クリップには番号しかない。別のドライブに入れたゲームでも、名前を見つける。
#[test]
fn steam_clips_get_the_name_of_their_game() {
    let d = Dir::new("title");
    let steam = steam_clip(&d.0, &sample(&d.0, 4), 0.0);
    let other = d.0.join("other");
    let games = || clip::list(&shelf(&d.0.join("clips"))).unwrap().into_iter().map(|c| c.info.game).collect::<Vec<_>>();
    let import = |to: &str| steam::run(&steam, &shelf(&d.0.join(to)), &Drift::default(), true, None, |_| true).unwrap();
    assert_eq!(import("unknown").done, 1);
    assert_eq!(clip::list(&shelf(&d.0.join("unknown"))).unwrap()[0].info.game, "Steam 1172470");
    for p in [&steam, &other] {
        fs::create_dir_all(p.join("steamapps")).unwrap();
    }
    fs::write(steam.join("steamapps/libraryfolders.vdf"), format!("\"0\"\n{{\n\t\"path\"\t\t\"{}\"\n}}", other.display())).unwrap();
    fs::write(other.join("steamapps/appmanifest_1172470.acf"), "\"appid\"\t\"1172470\"\n\"name\"\t\t\"Apex Legends™\"\n").unwrap();
    assert_eq!(import("clips").done, 1);
    assert_eq!(games(), ["Apex Legends"]);
    assert_eq!(import("clips").already, 1);
    // 要らないと消したものは、もう一度取り込んでも戻ってこない
    let at = shelf(&d.0.join("clips"));
    fs::remove_file(clip::list(&at).unwrap()[0].path()).unwrap();
    assert_eq!((import("clips").done, clip::list(&at).unwrap().len()), (0, 0));
}

/// `ZANZO_STEAM_CLIP=<クリップのフォルダ>` を渡すと、実物でも確かめる。
#[test]
fn a_real_steam_clip() {
    let Ok(dir) = std::env::var("ZANZO_STEAM_CLIP") else { return };
    let d = Dir::new("real");
    let dir = PathBuf::from(dir);
    fs::create_dir_all(d.0.join("clips")).unwrap();
    std::os::unix::fs::symlink(&dir, d.0.join("clips").join(dir.file_name().unwrap())).unwrap();
    let found = steam::scan(&d.0);
    let (c, _) = steam::import(&found[0], &shelf(&d.0.join("out")), "Apex Legends", &Drift::default()).unwrap();
    let f = frames(&c.path());
    println!("{:?} {:?} {}コマ {:?} {:?}", found[0].name, c.info.recorded_ms, f.len(), c.bytes(), c.info.note);
    // 元の断片をつないだものと、同じコマが同じ間隔で並ぶ
    let video = fs::read_dir(dir.join("video")).unwrap().next().unwrap().unwrap().path();
    let mut parts: Vec<_> = fs::read_dir(&video).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_str().unwrap().contains("chunk-stream0")).collect();
    parts.sort();
    parts.insert(0, video.join("init-stream0.m4s"));
    let joined = d.0.join("joined.mp4");
    fs::write(&joined, parts.iter().flat_map(|p| fs::read(p).unwrap()).collect::<Vec<_>>()).unwrap();
    let (a, b) = (frames(&joined), &f);
    assert_eq!(a.len(), b.len());
    assert!(a.iter().zip(b).all(|(a, b)| a.1 == b.1));
    assert!(times(&joined).iter().zip(times(&c.path())).all(|(a, b)| (a - b).abs() < 0.001));
}
