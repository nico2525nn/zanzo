//! 帯と一覧に並べる、小さな絵。
//!
//! 要るキーフレームだけを詰めた短い動画を作り、GPU に復号と縮小をまとめて頼む。
//! 普通に再生部品で位置を変えながら1枚ずつ取るより、ずっと速い。

use crate::scene::Picture;
use anyhow::Result;
use zanzo_core::media::{Media, Sample, Track};
use zanzo_core::{SECOND, Ticks, mp4};

/// 1枚の長さ。
const EACH: Ticks = SECOND / 2;

/// これより細かく並べるときは、キーフレームでなく、そのコマを出す。
const FINE: Ticks = SECOND;

/// `media` の `times`（早い順）の絵を、幅 `width` で作る。だめだったものは `None`。
pub fn make(media: &Media, times: &[Ticks], width: u32) -> Vec<Option<Picture>> {
    // 縦横比を保った偶数の大きさ
    let size = (width & !1, (width * media.height / media.width.max(1)).max(2) & !1);
    let fine = times.windows(2).any(|w| w[1] - w[0] < FINE);
    let r = if fine { exact(media, times, size) } else { coarse(media, times, size) };
    r.unwrap_or_else(|e| {
        zanzo_pc::log("ui", &format!("stills: {e:#}"));
        vec![None; times.len()]
    })
}

/// 一番近い、手前のキーフレーム。
fn coarse(media: &Media, times: &[Ticks], size: (u32, u32)) -> Result<Vec<Option<Picture>>> {
    let key = |(i, t): (usize, &Ticks)| {
        let pts = EACH * i as Ticks;
        Some(Sample { pts, dts: pts, duration: EACH, ..media.video.samples[media.video.key_before(*t)?] })
    };
    let samples: Vec<_> = times.iter().enumerate().filter_map(key).collect();
    let end = EACH * samples.len() as Ticks;
    let video = Track { samples, entry: media.video.entry.clone(), timescale: media.video.timescale };
    let short = Media { sources: media.sources.clone(), video, audio: None, voiced: None, width: media.width, height: media.height, start: 0, end };
    let mut file = Vec::new();
    mp4::write(&short, &mut file)?;
    decode(file, &(0..times.len() as Ticks).map(|i| EACH * i).collect::<Vec<_>>(), size)
}

/// その時刻のコマ。手前のキーフレームから、順に復号する。
fn exact(media: &Media, times: &[Ticks], size: (u32, u32)) -> Result<Vec<Option<Picture>>> {
    let (Some(first), Some(last)) = (times.first(), times.last()) else { return Ok(Vec::new()) };
    let key = media.video.key_before(*first).map_or(media.start, |i| media.video.samples[i].pts).max(media.start);
    let part = Media { audio: None, voiced: None, ..media.slice(key, last + SECOND / 5)? };
    let mut file = Vec::new();
    mp4::write(&part, &mut file)?;
    decode(file, &times.iter().map(|t| t - part.start).collect::<Vec<_>>(), size)
}

#[cfg(all(windows, not(feature = "fake")))]
use win::decode;

#[cfg(all(windows, not(feature = "fake")))]
mod win {
    use crate::gpu;
    use crate::scene::Picture;
    use anyhow::{Context, Result};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::Interface;
    use zanzo_core::{SECOND, Ticks};

    /// `times`（早い順）に見えているコマを取り出す。
    pub fn decode(file: Vec<u8>, times: &[Ticks], (w, h): (u32, u32)) -> Result<Vec<Option<Picture>>> {
        let mut out = Vec::with_capacity(times.len());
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
            // 次のコマが来て初めて、前のコマがいつまで見えていたかが分かる
            let mut before: Option<IMFSample> = None;
            while out.len() < times.len() {
                let (mut flags, mut time, mut sample) = (0, 0, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                let ended = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
                if sample.is_some() || ended {
                    let until = if ended { Ticks::MAX } else { time - SECOND / 1000 };
                    let seen = times[out.len()..].iter().take_while(|t| **t < until).count();
                    if seen > 0 {
                        let p = before.as_ref().map(|s| pixels(s, w, h)).transpose()?;
                        out.extend(std::iter::repeat_n(p, seen));
                    }
                    before = sample;
                }
                if ended {
                    break;
                }
            }
        }
        Ok(out)
    }

    unsafe fn pixels(s: &IMFSample, w: u32, h: u32) -> Result<Picture> {
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let size = (w * h * 4) as usize;
            let mut data = std::slice::from_raw_parts(p, (n as usize).min(size)).to_vec();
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
fn decode(_: Vec<u8>, times: &[Ticks], (w, h): (u32, u32)) -> Result<Vec<Option<Picture>>> {
    let one = |n: usize| (0..w * h).flat_map(move |i| [(i % w * 160 / w) as u8, (i / w * 160 / h) as u8, (n * 37 % 160) as u8, 255]).collect();
    Ok((0..times.len()).map(|n| Some(Picture::new(w, h, one(n)))).collect())
}
