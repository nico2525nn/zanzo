//! クリップを、決めた大きさに収まるように作り直す。復号・縮小・圧縮のすべてを GPU の専用回路に任せる。
//!
//! `zanzo.exe --shrink 元 先 飛ばす長さ 残す長さ 上限バイト` として、別のプロセスで動く。

use crate::encode::{AudioEncoder, CHANNELS, Rate, RATE, Step, VideoEncoder, start_media};
use crate::gpu::{Converter, Gpu};
use anyhow::{Context, Result, ensure};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{HSTRING, Interface};
use zanzo_core::picture::fit;
use zanzo_core::config::{Codec, Video};
use zanzo_core::media::{Media, Sample, Track};
use zanzo_core::shrink::{Plan, plan};
use zanzo_core::{SECOND, Ticks, mp4};

pub fn run(a: &[String]) -> Result<()> {
    let [from, to, skip, length, limit] = a else { anyhow::bail!("bad arguments") };
    let (skip, length, limit): (Ticks, Ticks, u64) = (skip.parse()?, length.parse()?, limit.parse()?);
    start_media()?;
    let from = Path::new(from);
    let source = mp4::open(Arc::new(std::fs::File::open(from)?))?;
    // 絵が止まっていた所を含むと、平均では少なく出る。間隔の真ん中の値で決める
    let mut gaps: Vec<Ticks> = source.video.samples.iter().map(|s| s.duration).collect();
    gaps.sort_unstable();
    let fps = (SECOND as f64 / gaps.get(gaps.len() / 2).copied().unwrap_or(SECOND / 60).max(1) as f64).round().clamp(10.0, 240.0) as u32;
    let sound = source.audio.as_ref().map_or(0, |a| {
        let bytes: u64 = a.samples.iter().map(|s| u64::from(s.size)).sum();
        (bytes * 8 * 10_000 / source.duration().max(1) as u64) as u32
    });
    // 同じ大きさなら、HEVC のほうがずっときれい。使えない GPU では H.264
    let first = fit_in(from, to, &source, (skip, length), limit, (fps, sound), Codec::Hevc);
    first.or_else(|e| {
        crate::log(&format!("shrink: HEVC failed ({e:#}); using H.264"));
        fit_in(from, to, &source, (skip, length), limit, (fps, sound), Codec::H264)
    })
}

fn fit_in(from: &Path, to: &str, source: &Media, (skip, length): (Ticks, Ticks), limit: u64, (fps, sound): (u32, u32), codec: Codec) -> Result<()> {
    // HEVC は頼んだ平均より3〜6%ほど多く出る（実測）。最初から見込んでおくと、作り直さずに済む
    let mut tight = if codec == Codec::Hevc { 0.94 } else { 1.0 };
    for turn in 0..4 {
        let p = plan(length, limit, (source.height, fps), sound, codec == Codec::Hevc, tight);
        let m = encode(from, source, (skip, length), p, codec, |t| {
            // 1回で収まらないこともある。その分を残しておき、進み具合が戻ったり、止まって見えたりしないようにする
            let past = 1.0 - 0.3_f64.powi(turn);
            let part = past + (1.0 - past) * 0.7 * t as f64 / length as f64;
            // 読む相手がいなくても続ける
            writeln!(std::io::stdout(), "{}", (part * length as f64) as Ticks).ok();
        })?;
        let size = mp4::written_size(&m)?;
        crate::log(&format!("shrink: {codec:?} {p:?} -> {:.2} of {:.2} MB", size as f64 / 1e6, limit as f64 / 1e6));
        if size <= limit {
            let mut w = std::io::BufWriter::new(std::fs::File::create(to)?);
            mp4::write(&m, &mut w)?;
            return Ok(w.flush()?);
        }
        // 平均の指定は目安なので、はみ出すことがある。細かい絵では、1割下げても5%ほどしか減らない（実測）。倍に締めて、次で収める
        tight *= (limit as f64 / size as f64).powi(2) * 0.985;
    }
    anyhow::bail!("could not reach the size limit")
}

fn encode(from: &Path, source: &Media, (skip, length): (Ticks, Ticks), p: Plan, codec: Codec, mut tell: impl FnMut(Ticks)) -> Result<Media> {
    // ゲームの邪魔をしない
    let gpu = Gpu::with(-2)?;
    let size = fit(source.width, source.height, p.height);
    let v = Video { height: p.height, fps: p.fps, codec, ..Default::default() };
    let encoder = VideoEncoder::with(&gpu, size, &v, Rate::exactly(p.kbps * 1000))?;
    let mut converter = Converter::decoded(&gpu, (source.width, source.height), size, p.fps)?;
    let frames = Frames::open(from, &gpu)?;
    let every = SECOND / Ticks::from(p.fps);
    let (mut data, mut samples, mut entry) = (Vec::new(), Vec::<Sample>::new(), Vec::new());
    let (mut due, mut ended) = (0, false);
    // 始点より前の最後のコマと、次に渡すと決まっているコマ
    let (mut before, mut waiting, mut more) = (None, None, true);
    let mut told = 0;
    loop {
        match encoder.wait()? {
            Step::NeedInput if !ended => {
                let mut next = waiting.take();
                while next.is_none() && more {
                    let Some((t, f)) = frames.next()? else {
                        more = false;
                        break;
                    };
                    // 復号のためだけのコマと、コマ数を減らすときの間のコマを飛ばす
                    let t = t - skip;
                    if t >= length {
                        more = false;
                        break;
                    }
                    if t < -every / 2 {
                        before = Some(f);
                    } else if t >= due - every * 35 / 100 {
                        // 始点で絵が止まっていたら、その前のコマから見せる
                        next = match before.take().filter(|_| t > every / 2) {
                            Some(b) => {
                                waiting = Some((t, f));
                                Some((0, b))
                            }
                            None => Some((t.max(0), f)),
                        };
                    }
                }
                // 範囲の間ずっと絵が止まっていたら、直前の1枚だけを送る
                if next.is_none() && !more && due == 0 {
                    next = before.take().map(|b| (0, b));
                }
                let Some((t, f)) = next else {
                    ended = true;
                    encoder.drain()?;
                    continue;
                };
                due = if t - due > every { t + every } else { due + every };
                let surface = loop {
                    if let Some(s) = encoder.surface()? {
                        break s;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                };
                converter.run_slice(&f.texture, f.slice, &surface.texture, surface.slice)?;
                unsafe { gpu.context.Flush() };
                encoder.send(surface, t, every, false)?;
            }
            Step::Output(o) => {
                if let Some(e) = o.entry {
                    entry = e;
                }
                if o.pts - told > length / 100 {
                    told = o.pts;
                    tell(told);
                }
                samples.push(Sample { source: 0, offset: data.len() as u64, size: o.data.len() as u32, pts: o.pts, dts: o.pts, duration: every, key: o.key });
                data.extend(o.data);
            }
            Step::Done => break,
            _ => {}
        }
    }
    ensure!(!samples.is_empty() && !entry.is_empty(), "nothing was encoded");
    let mut video = Track { entry, timescale: mp4::VIDEO_SCALE, samples };
    video.fill_gaps();
    let mut sources: Vec<zanzo_core::media::Source> = vec![Arc::new(data)];
    let audio = match (&source.audio, p.audio_kbps) {
        (None, _) => None,
        (Some(a), None) => {
            // 音は元のまま入れる
            sources.extend(source.sources.iter().cloned());
            let from = source.start + skip;
            let near = a.samples.iter().filter(|s| s.end() > from && s.pts < from + length);
            Some(Track { samples: near.map(|s| Sample { source: s.source + 1, pts: s.pts - from, dts: s.dts - from, ..*s }).collect(), entry: a.entry.clone(), timescale: a.timescale })
        }
        (Some(_), Some(kbps)) => {
            let (track, bytes) = sound(from, source, kbps, skip, length)?;
            sources.push(Arc::new(bytes));
            Some(track)
        }
    };
    Ok(Media { sources, video, audio: audio.filter(|a| !a.samples.is_empty()), voiced: None, width: size.0, height: size.1, start: 0, end: length })
}

fn sound(from: &Path, source: &Media, kbps: u32, skip: Ticks, length: Ticks) -> Result<(Track, Vec<u8>)> {
    let mut aac = AudioEncoder::new(kbps)?;
    let (mut data, mut samples) = (Vec::new(), Vec::new());
    let each = |i: u64| (i as i64 * 1024) * SECOND / Ticks::from(RATE);
    unsafe {
        let reader = MFCreateSourceReaderFromByteStream(&stream(from)?, None)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        let at = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        reader.SetStreamSelection(at, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        reader.SetCurrentMediaType(at, None, &t)?;
        // 映像の始まりから見た、最初の音の位置。読み出し側の時刻は、そこを0とみなすことがある
        let first = source.audio.as_ref().and_then(Track::start).unwrap_or(source.start) - source.start;
        let (mut shift, mut written) = (None, 0usize);
        while let Some((time, s)) = read(&reader, at)? {
            let time = time + *shift.get_or_insert(first - time);
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let pcm = std::slice::from_raw_parts(p.cast::<i16>(), n as usize / 2);
            // 見せる範囲だけにする
            let frame = |t: Ticks| (t.max(0) * Ticks::from(RATE) / SECOND) as usize * CHANNELS;
            let (a, z) = (frame(skip - time).min(pcm.len()), frame(skip + length - time).min(pcm.len()));
            // 途切れていた所は、その長さだけ無音にする。詰めると、以後の音が早まる
            let place = frame(time.max(skip) - skip);
            let mut pcm = pcm[a..z.max(a)].to_vec();
            if !pcm.is_empty() && place > written + RATE as usize / 100 * CHANNELS {
                pcm.splice(0..0, std::iter::repeat_n(0, place - written));
            }
            written += pcm.len();
            let r = aac.push(&pcm, |i, d| {
                samples.push(Sample { source: 1, offset: data.len() as u64, size: d.len() as u32, pts: each(i), dts: each(i), duration: each(1), key: true });
                data.extend_from_slice(d);
            });
            b.Unlock()?;
            r?;
            if time > skip + length {
                break;
            }
        }
    }
    Ok((Track { samples, entry: aac.entry.clone(), timescale: RATE }, data))
}

unsafe fn stream(path: &Path) -> Result<IMFByteStream> {
    unsafe {
        let s = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &HSTRING::from(path))?;
        // 拡張子が .mp4 でないので、中身を伝える
        s.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
        Ok(s)
    }
}

unsafe fn read(reader: &IMFSourceReader, at: u32) -> Result<Option<(Ticks, IMFSample)>> {
    unsafe {
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            reader.ReadSample(at, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if let Some(s) = sample {
                return Ok(Some((time, s)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }
}

/// GPU で復号したコマ。使い終わるまで、入れ物を返さない。
struct Frame {
    texture: ID3D11Texture2D,
    slice: u32,
    _hold: IMFSample,
}

struct Frames(IMFSourceReader);

impl Frames {
    fn open(path: &Path, gpu: &Gpu) -> Result<Self> {
        unsafe {
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("could not share the GPU")?;
            manager.ResetDevice(&gpu.device, token)?;
            let mut at = None;
            MFCreateAttributes(&mut at, 2)?;
            let at = at.context("attributes")?;
            at.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
            at.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&stream(path)?, &at)?;
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(video, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            // Steam の 10bit HEVC は、そのままの形で受け取る
            if reader.SetCurrentMediaType(video, None, &t).is_err() {
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_P010)?;
                reader.SetCurrentMediaType(video, None, &t)?;
            }
            Ok(Self(reader))
        }
    }
    fn next(&self) -> Result<Option<(Ticks, Frame)>> {
        unsafe {
            let Some((t, s)) = read(&self.0, MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)? else { return Ok(None) };
            let b: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast().context("this video cannot be decoded on the GPU")?;
            let mut raw = std::ptr::null_mut();
            b.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            Ok(Some((t, Frame { texture: ID3D11Texture2D::from_raw(raw), slice: b.GetSubresourceIndex()?, _hold: s })))
        }
    }
}
