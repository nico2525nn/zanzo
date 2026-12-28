//! 帯と一覧に並べる、小さな絵。
//!
//! 要るキーフレームだけを詰めた短い動画を作り、GPU に復号と縮小をまとめて頼む。
//! 普通に再生部品で位置を変えながら1枚ずつ取るより、ずっと速い。

use crate::scene::Picture;
use zanzo_core::media::{Media, Sample, Track};
use zanzo_core::{SECOND, Ticks, mp4};

/// 1枚の長さ。
const EACH: Ticks = SECOND / 2;

/// `media` の `times` に一番近い、手前のキーフレームを、幅 `width` の絵にする。だめだったものは `None`。
pub fn make(media: &Media, times: &[Ticks], width: u32) -> Vec<Option<Picture>> {
    let samples = times.iter().enumerate().filter_map(|(i, t)| {
        let pts = EACH * i as Ticks;
        Some(Sample { pts, dts: pts, duration: EACH, ..media.video.samples[media.video.key_before(*t)?] })
    });
    let samples: Vec<_> = samples.collect();
    let end = EACH * samples.len() as Ticks;
    let video = Track { samples, entry: media.video.entry.clone(), timescale: media.video.timescale };
    let short = Media { sources: media.sources.clone(), video, audio: None, voiced: None, width: media.width, height: media.height, start: 0, end };
    let mut file = Vec::new();
    // 縦横比を保った偶数の大きさ
    let height = (width * media.height / media.width.max(1)).max(2) & !1;
    let r = mp4::write(&short, &mut file).and_then(|_| decode(file, times.len(), (width & !1, height)));
    r.unwrap_or_else(|e| {
        zanzo_pc::log("ui", &format!("stills: {e:#}"));
        vec![None; times.len()]
    })
}

#[cfg(all(windows, not(feature = "fake")))]
use win::decode;

#[cfg(all(windows, not(feature = "fake")))]
mod win {
    use super::EACH;
    use crate::gpu;
    use crate::scene::Picture;
    use anyhow::{Context, Result};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::Interface;

    pub fn decode(file: Vec<u8>, count: usize, (w, h): (u32, u32)) -> Result<Vec<Option<Picture>>> {
        let mut out = vec![None; count];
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
            for _ in 0..count * 2 {
                let (mut flags, mut time, mut sample) = (0, 0, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                if let Some(s) = sample {
                    let i = ((time + EACH / 2) / EACH) as usize;
                    if let Some(slot) = out.get_mut(i) {
                        *slot = Some(pixels(&s, w, h)?);
                    }
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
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
fn decode(_: Vec<u8>, count: usize, (w, h): (u32, u32)) -> anyhow::Result<Vec<Option<Picture>>> {
    let one = |n: usize| (0..w * h).flat_map(move |i| [(i % w * 160 / w) as u8, (i / w * 160 / h) as u8, (n * 37 % 160) as u8, 255]).collect();
    Ok((0..count).map(|n| Some(Picture::new(w, h, one(n)))).collect())
}
