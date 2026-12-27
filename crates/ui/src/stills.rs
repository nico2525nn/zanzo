//! 帯と一覧に並べる、小さな絵。
//!
//! 要るキーフレームだけを詰めた短い動画を作り、GPU に復号と縮小をまとめて頼む。
//! 再生部品にも小さな絵を作る機能はあるが、CPU で全画素を変換するので、1枚に 50ms（4K では 200ms）かかる。

use rune::Pixels;
use zanzo_core::media::{Media, Sample, Track};
use zanzo_core::{SECOND, Ticks, mp4};

/// 1枚の長さ。
const EACH: Ticks = SECOND / 2;

/// `media` の `times` に一番近い、手前のキーフレームを、幅 `width` の絵にする。だめだったものは `None`。
pub fn make(media: &Media, times: &[Ticks], width: u32) -> Vec<Option<Pixels>> {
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

#[cfg(windows)]
pub use win::forget;
#[cfg(windows)]
use win::decode;

#[cfg(windows)]
mod win {
    use super::EACH;
    use anyhow::{Context, Result};
    use rune::Pixels;
    use std::sync::Mutex;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::Interface;

    /// GPU の装置は、画面が開いている間だけ使い回す。
    static GPU: Mutex<Option<Gpu>> = Mutex::new(None);
    struct Gpu(IMFDXGIDeviceManager);
    unsafe impl Send for Gpu {}

    /// 装置を手放す。作っている途中なら終わるのを待つので、画面を待たせないよう別のスレッドで。
    pub fn forget() {
        std::thread::spawn(|| *GPU.lock().unwrap_or_else(|e| e.into_inner()) = None);
    }

    fn open() -> Result<Gpu> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let mut device = None;
            // 毎秒何十枚も作るわけではないので、ドライバーの内部スレッドは要らない
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
            let device: ID3D11Device = device.context("no GPU")?;
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("no device manager")?;
            manager.ResetDevice(&device, token)?;
            Ok(Gpu(manager))
        }
    }

    pub fn decode(file: Vec<u8>, count: usize, (w, h): (u32, u32)) -> Result<Vec<Option<Pixels>>> {
        let mut out = vec![None; count];
        let mut gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok();
            if gpu.is_none() {
                *gpu = Some(open()?);
            }
            let manager = &gpu.as_ref().context("no GPU")?.0;
            let stream = MFCreateMFByteStreamOnStream(&SHCreateMemStream(Some(&file)).context("out of memory")?)?;
            stream.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
            let mut at = None;
            MFCreateAttributes(&mut at, 3)?;
            let at = at.context("attributes")?;
            at.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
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

    unsafe fn pixels(s: &IMFSample, w: u32, h: u32) -> Result<Pixels> {
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let size = (w * h * 4) as usize;
            let mut rgba = std::slice::from_raw_parts(p, (n as usize).min(size)).to_vec();
            b.Unlock()?;
            rgba.resize(size, 0);
            // BGRX で来る
            rgba.chunks_exact_mut(4).for_each(|c| {
                c.swap(0, 2);
                c[3] = 255;
            });
            Ok(Pixels::from_rgba(w, h, rgba))
        }
    }
}

/// 開発用。ffmpeg で同じものを作る。
#[cfg(not(windows))]
fn decode(file: Vec<u8>, count: usize, (w, h): (u32, u32)) -> anyhow::Result<Vec<Option<Pixels>>> {
    let at = std::env::temp_dir().join(format!("zanzo-still-{}-{:?}.mp4", std::process::id(), std::thread::current().id()));
    std::fs::write(&at, file)?;
    let o = std::process::Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&at)
        .args(["-fps_mode", "passthrough", "-vf", &format!("scale={w}:{h},format=rgba"), "-f", "rawvideo", "-"]).output();
    std::fs::remove_file(&at).ok();
    let mut out: Vec<_> = o?.stdout.chunks_exact((w * h * 4) as usize).map(|c| Some(Pixels::from_rgba(w, h, c.to_vec()))).collect();
    out.resize(count, None);
    Ok(out)
}
#[cfg(not(windows))]
pub fn forget() {}
