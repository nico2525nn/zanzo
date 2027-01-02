//! 帯と一覧に並べる、小さな絵。
//!
//! 要るコマだけを詰めた短い動画を作り、GPU に復号と縮小をまとめて頼む。
//! 普通に再生部品で位置を変えながら1枚ずつ取るより、ずっと速い。

use crate::scene::Picture;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use zanzo_core::media::{Media, Sample, Track};
use zanzo_core::{SECOND, Ticks, mp4};

/// 集めたコマを並べる間隔。元の時刻のまま不揃いに並べると、Windows の画像の変換が、間を均して違うコマを出す（実測）。
const EACH: Ticks = SECOND / 60;

/// `t` に見せる絵。
pub fn one(media: &Media, t: Ticks, width: u32) -> Option<Picture> {
    let mut got = None;
    make(media, &[t], false, width, &mut |_, p| {
        got = p;
        true
    });
    got
}

/// `times` の絵を幅 `width` で作り、できたものから、その番号と一緒に `done` へ渡す。だめだったものは `None`。
/// `done` が偽を返したら、残りをやめる。
///
/// `fine` なら、その時刻のコマ。そうでなければ、手前のキーフレーム。ずっと速い。
pub fn make(media: &Media, times: &[Ticks], fine: bool, width: u32, done: &mut dyn FnMut(usize, Option<Picture>) -> bool) {
    // 縦横比を保った偶数の大きさ
    let size = (width & !1, (width * media.height / media.width.max(1)).max(2) & !1);
    let mut left: Vec<usize> = (0..times.len()).collect();
    let r = pick(media, times, fine).and_then(|(file, targets)| {
        decode(file, &targets, size, &mut |n, p| {
            let mut go = true;
            left.retain(|i| {
                let hit = go && targets[*i] == n;
                if hit {
                    go = done(*i, Some(p.clone()));
                }
                !hit
            });
            go
        })
    });
    match r {
        // 途中でやめた
        Ok(false) => return,
        Ok(true) => {}
        Err(_) if cfg!(test) => {}
        Err(e) => zanzo_pc::log("ui", &format!("stills: {e:#}")),
    }
    for i in left {
        if !done(i, None) {
            return;
        }
    }
}

/// 要るコマと、その復号に要るコマだけを集めた動画。`times` のそれぞれに見せるコマが、その中で何番目に出るかも返す。
fn pick(media: &Media, times: &[Ticks], fine: bool) -> Result<(Vec<u8>, Vec<usize>)> {
    let all = &media.video.samples;
    // キーフレームごとの、どこまで要るか
    let mut runs: BTreeMap<usize, usize> = BTreeMap::new();
    let mut wanted = Vec::with_capacity(times.len());
    for t in times {
        let key = media.video.key_before(*t).context("no key frame")?;
        let (mut last, mut shown) = (key, key);
        // 見せる順に並んでいるとは限らないので、次のキーフレームまで見る
        for i in (key + 1..all.len()).take_while(|i| fine && !all[*i].key).filter(|i| all[*i].pts <= *t) {
            last = i;
            if all[i].pts > all[shown].pts {
                shown = i;
            }
        }
        let end = runs.entry(key).or_insert(last);
        *end = last.max(*end);
        wanted.push(shown);
    }
    let mut samples: Vec<Sample> = Vec::new();
    let mut shown: Vec<(Ticks, usize)> = Vec::new();
    for i in runs.into_iter().flat_map(|(a, b)| a..=b) {
        shown.push((all[i].pts, samples.len()));
        samples.push(Sample { dts: EACH * samples.len() as Ticks, duration: EACH, ..all[i] });
    }
    // 見せる順に、等間隔に並べ直す。解くより前には見せられないので、その分だけ全体を遅らせる
    shown.sort_unstable();
    let slip = shown.iter().enumerate().map(|(rank, (_, n))| n.saturating_sub(rank)).max().unwrap_or(0);
    for (rank, (_, n)) in shown.iter().enumerate() {
        samples[*n].pts = EACH * (rank + slip) as Ticks;
    }
    let targets = wanted.iter().map(|i| shown.partition_point(|(pts, _)| *pts < all[*i].pts)).collect();
    let (start, end) = (EACH * slip as Ticks, EACH * (slip + samples.len()) as Ticks);
    // 元の timescale が小さいと、詰め込みの1目盛りや丸めでコマ位置がずれる
    let video = Track { samples, entry: media.video.entry.clone(), timescale: mp4::VIDEO_SCALE };
    let short = Media { sources: media.sources.clone(), video, audio: None, voiced: None, width: media.width, height: media.height, start, end };
    let mut file = Vec::with_capacity(mp4::written_size(&short)? as usize);
    mp4::write(&short, &mut file)?;
    Ok((file, targets))
}

#[cfg(all(windows, not(feature = "fake")))]
use win::decode;

#[cfg(all(windows, not(feature = "fake")))]
mod win {
    use crate::gpu;
    use crate::scene::Picture;
    use super::EACH;
    use anyhow::{Context, Result};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::Interface;
    

    /// `targets` 番目のコマを、復号できた順に `done` へ渡す。`done` が偽を返したら、やめて偽を返す。
    pub fn decode(file: Vec<u8>, targets: &[usize], (w, h): (u32, u32), done: &mut dyn FnMut(usize, &Picture) -> bool) -> Result<bool> {
        let gpu = gpu::shared()?;
        unsafe {
            let stream = MFCreateMFByteStreamOnStream(&SHCreateMemStream(Some(&file)).context("out of memory")?)?;
            stream.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
            let mut at = None;
            MFCreateAttributes(&mut at, 3)?;
            let at = at.context("attributes")?;
            at.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &gpu.manager)?;
            at.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            at.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&stream, &at)?;
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, u64::from(w) << 32 | u64::from(h))?;
            reader.SetCurrentMediaType(video, None, &t)?;
            let mut want: Vec<usize> = targets.to_vec();
            loop {
                let (mut flags, mut time, mut sample) = (0, 0, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                if let Some(s) = sample
                    && let Ok(n) = usize::try_from((time + EACH / 2).div_euclid(EACH))
                    && want.contains(&n)
                {
                    want.retain(|x| *x != n);
                    if !done(n, &pixels(&s, w, h)?) {
                        return Ok(false);
                    }
                    if want.is_empty() {
                        return Ok(true);
                    }
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(true);
                }
            }
        }
    }

    unsafe fn pixels(s: &IMFSample, w: u32, h: u32) -> Result<Picture> {
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let size = (w * h * 4) as usize;
            let mut data = if p.is_null() || n == 0 { Vec::new() } else { std::slice::from_raw_parts(p, (n as usize).min(size)).to_vec() };
            b.Unlock()?;
            data.resize(size, 0);
            // 4つ目は使われていない。不透明にする
            data.as_chunks_mut::<4>().0.iter_mut().for_each(|c| c[3] = 255);
            Ok(Picture::new(w, h, data))
        }
    }
}

/// Windows の外では、色を変えた模様を返す。
#[cfg(any(not(windows), feature = "fake"))]
#[allow(clippy::needless_pass_by_value)]
fn decode(_: Vec<u8>, targets: &[usize], (w, h): (u32, u32), done: &mut dyn FnMut(usize, &Picture) -> bool) -> Result<bool> {
    let one = |n: usize| (0..w * h).flat_map(move |i| [(i % w * 160 / w) as u8, (i / w * 160 / h) as u8, (n * 37 % 160) as u8, 255]).collect();
    Ok(targets.iter().all(|n| done(*n, &Picture::new(w, h, one(*n)))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// 4コマごとにキーフレーム。大きさで見分ける。`pts` は、解く順に並べた、見せる番号。
    fn media(pts: &[i64], every: usize) -> Media {
        let each = SECOND / 30;
        let sample = |(n, p): (usize, &i64)| Sample { source: 0, offset: 0, size: *p as u32 + 1, pts: p * each, dts: n as Ticks * each - 2 * each, duration: each, key: n % every == 0 };
        let video = Track { samples: pts.iter().enumerate().map(sample).collect(), entry: [&[0, 0, 0, 16][..], b"avc1", &[0; 8]].concat(), timescale: 90_000 };
        Media { sources: vec![Arc::new(vec![0u8; 100])], video, width: 1920, height: 1080, end: pts.len() as Ticks * each, ..Default::default() }
    }
    /// `times`（番号）に見せるコマの大きさと、集めたコマの数。
    fn picked(m: &Media, times: &[i64], fine: bool) -> (Vec<u32>, usize) {
        // コマの途中の時刻でも、そのコマが見えている
        let times: Vec<_> = times.iter().map(|n| n * SECOND / 30 + SECOND / 100).collect();
        let (file, targets) = pick(m, &times, fine).unwrap();
        let made = mp4::open(Arc::new(file)).unwrap().video.samples;
        let mut shown = made.clone();
        shown.sort_by_key(|s| s.pts);
        // 間が空いていると、違うコマが出る
        assert!(shown.windows(2).all(|w| (w[1].pts - w[0].pts - EACH).abs() < SECOND / 10_000));
        (targets.iter().map(|n| shown[*n].size - 1).collect(), made.len())
    }

    #[test]
    fn only_the_frames_that_matter_are_gathered() {
        let m = media(&(0..40).collect::<Vec<_>>(), 10);
        assert_eq!(picked(&m, &[3, 25, 39], false), (vec![0, 20, 30], 3));
        assert_eq!(picked(&m, &[3, 25, 26], true), (vec![3, 25, 26], 4 + 7));
        // 同じコマを2回頼んでもよい
        assert_eq!(picked(&m, &[12, 12], true), (vec![12, 12], 3));
    }

    #[test]
    fn reordered_frames_are_found() {
        let m = media(&[0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 10, 13, 11, 12, 16, 14, 15, 19, 17, 18], 10);
        let all: Vec<i64> = (0..20).collect();
        assert_eq!(picked(&m, &all, true), ((0..20).collect(), 20));
        assert_eq!(picked(&m, &[4, 11], true), (vec![4, 11], 6 + 3));
        assert_eq!(picked(&m, &[4, 11], false), (vec![0, 10], 2));
    }

    #[test]
    fn low_timescale_keeps_exact_frame_spacing() {
        let mut m = media(&[0, 3, 1, 2, 6, 4, 5, 9, 7, 8], 10);
        m.video.timescale = 30;
        let all: Vec<i64> = (0..10).collect();
        assert_eq!(picked(&m, &all, true), ((0..10).collect(), 10));
    }

    #[test]
    fn nothing_more_is_made_once_told_to_stop() {
        let m = media(&(0..40).collect::<Vec<_>>(), 10);
        let times: Vec<_> = (0..4).map(|n| n * SECOND / 3).collect();
        let mut got = Vec::new();
        make(&m, &times, false, 200, &mut |i, p| {
            got.push((i, p.is_some()));
            got.len() < 2
        });
        assert_eq!(got, [(0, true), (1, true)]);
        // 読めなくても、全部に返事がある
        let broken = Media { sources: vec![Arc::new(Vec::new())], ..m };
        let mut failed = 0;
        make(&broken, &times, false, 200, &mut |_, p| {
            failed += i32::from(p.is_none());
            true
        });
        assert_eq!(failed, 4);
    }
}
