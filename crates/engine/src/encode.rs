//! GPU のエンコーダー（Media Foundation 経由）と、AAC。

use zanzo_core::lang::tr;
use crate::gpu::Gpu;
use anyhow::{Context, Result, bail, ensure};
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, CoTaskMemFree};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface};
use zanzo_core::config::{Codec, Video};
use zanzo_core::{Ticks, mp4};

/// Media Foundation を使うスレッドで1回呼ぶ。
pub fn start_media() -> Result<()> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
    Ok(())
}

fn pair(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}
fn number(v: u32) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        let i = &mut *x.Anonymous.Anonymous;
        i.vt = VT_UI4;
        i.Anonymous.ulVal = v;
    }
    x
}
fn flag(v: bool) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        let i = &mut *x.Anonymous.Anonymous;
        i.vt = VT_BOOL;
        i.Anonymous.boolVal = v.into();
    }
    x
}

pub struct VideoEncoder {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    allocator: IMFVideoSampleAllocatorEx,
    _manager: IMFDXGIDeviceManager,
    _gpu: IMFActivate,
    pub name: String,
    kind: Codec,
    size: (u32, u32),
}
unsafe impl Send for VideoEncoder {}
unsafe impl Sync for VideoEncoder {}

/// 圧縮の量の決め方。
pub struct Rate {
    mean: u32,
    max: u32,
    min_qp: u32,
    /// 録画のように、遅れを小さくするか。
    live: bool,
}

impl Rate {
    fn live(v: &Video) -> Self {
        let max = v.max_mbps * 1_000_000;
        // 激しい場面では、平均の指定がそのまま大きさと画質を決める。上限16Mbps なら 28: 7、24: 10.5、20: 14Mbps。
        // Apex の試合を H.264 1080p60 で測ると、VMAF は 6.7Mbps で 92、10Mbps で 97.6
        let mean = max / 1000 * (875 - 54 * (v.quality.clamp(16, 32) as i32 - 20)).min(1000) as u32;
        // HEVC は、7割の大きさで同じ画質になる（6.7Mbps で 97.7）
        let mean = if v.codec == Codec::Hevc { mean / 10 * 7 } else { mean };
        Self { mean, max, min_qp: v.quality.saturating_sub(2).max(12), live: true }
    }
    /// 平均をぴったり使い切る。
    pub fn exactly(bps: u32) -> Self {
        Self { mean: bps, max: bps / 2 * 3, min_qp: 12, live: false }
    }
}

pub enum Step {
    /// 頼んだ分が全部出た。
    Done,
    NeedInput,
    Output(Packet),
    Nothing,
}

pub struct Packet {
    pub pts: Ticks,
    pub key: bool,
    /// 長さ＋NAL の並び。
    pub data: Vec<u8>,
    /// 新しい復号情報（最初のキーフレームなど）。
    pub entry: Option<Vec<u8>>,
}

impl VideoEncoder {
    pub fn new(gpu: &Gpu, size: (u32, u32), v: &Video) -> Result<Self> {
        Self::with(gpu, size, v, Rate::live(v))
    }
    pub fn with(gpu: &Gpu, size: (u32, u32), v: &Video, rate: Rate) -> Result<Self> {
        let subtype = match v.codec {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
        };
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )?;
            let found: Vec<IMFActivate> = (0..count as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as _));
            ensure!(!found.is_empty(), "{}", tr("No GPU video encoder was found", "GPU のエンコーダーが見つかりません"));
            let mut last = None;
            for a in found {
                match Self::open(gpu, &a, size, v, &rate, subtype) {
                    Ok(e) => return Ok(e),
                    Err(e) => last = Some(e),
                }
            }
            Err(last.expect("tried")).context(tr("The GPU video encoder cannot be used", "GPU のエンコーダーを使えません"))
        }
    }

    unsafe fn open(gpu: &Gpu, a: &IMFActivate, size: (u32, u32), v: &Video, rate: &Rate, subtype: GUID) -> Result<Self> {
        unsafe {
            let mut raw = windows::core::PWSTR::null();
            let mut n = 0;
            let name = match a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut raw, &mut n) {
                Ok(()) => {
                    let s = raw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(raw.0 as _));
                    s
                }
                Err(_) => "GPU".into(),
            };
            let mft: IMFTransform = a.ActivateObject()?;
            let at = mft.GetAttributes()?;
            at.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            at.SetUINT32(&MF_LOW_LATENCY, rate.live.into()).ok();
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.context("could not share the GPU")?;
            manager.ResetDevice(&gpu.device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            let codec = mft.cast::<ICodecAPI>().ok();
            let set = |id: &GUID, x: VARIANT| codec.as_ref().is_some_and(|c| c.SetValue(id, &x).inspect_err(|e| crate::log(&format!("encoder setting {id:?}: {e}"))).is_ok());
            // 画質を基準に、上限だけを決める。動きが少なければ小さくなる
            set(&CODECAPI_AVEncCommonRateControlMode, number(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
            set(&CODECAPI_AVEncCommonMeanBitRate, number(rate.mean));
            set(&CODECAPI_AVEncCommonMaxBitRate, number(rate.max));
            set(&CODECAPI_AVEncCommonBufferSize, number(rate.max));
            set(&CODECAPI_AVLowLatencyMode, flag(rate.live));
            // B フレームは元々使わないので、断られてもよい（NVIDIA は断る）
            codec.as_ref().inspect(|c| drop(c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &number(0))));
            set(&CODECAPI_AVEncMPVGOPSize, number(v.fps * 4));
            set(&CODECAPI_AVEncVideoMinQP, number(rate.min_qp));

            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            t.SetUINT32(&MF_MT_AVG_BITRATE, rate.mean)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pair(size.0, size.1))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pair(v.fps, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            if v.codec == Codec::H264 {
                t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            }
            for (k, x) in [
                (MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
                (MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
                (MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
                (MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
            ] {
                t.SetUINT32(&k, x as u32)?;
            }
            mft.SetOutputType(0, &t, 0)?;
            let i = MFCreateMediaType()?;
            i.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            i.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            i.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            i.SetUINT64(&MF_MT_FRAME_SIZE, pair(size.0, size.1))?;
            i.SetUINT64(&MF_MT_FRAME_RATE, pair(v.fps, 1))?;
            i.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            mft.SetInputType(0, &i, 0)?;

            // 使い終わった入れ物を自動で回収する仕組み。増やしすぎない
            let mut raw = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw)?;
            let allocator = IMFVideoSampleAllocatorEx::from_raw(raw);
            allocator.SetDirectXManager(&manager)?;
            let mut at = None;
            MFCreateAttributes(&mut at, 2)?;
            let at = at.context("attributes")?;
            at.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32)?;
            allocator.InitializeSampleAllocatorEx(2, 5, &at, &i)?;

            let events: IMFMediaEventGenerator = mft.cast()?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { mft, events, codec, allocator, _manager: manager, _gpu: a.clone(), name, kind: v.codec, size })
        }
    }

    /// 書き込み先を1枚借りる。全部使用中なら `None`（このコマは捨てる）。
    pub fn surface(&self) -> Result<Option<Surface>> {
        unsafe {
            match self.allocator.AllocateSample() {
                Ok(sample) => {
                    let b: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                    let mut raw = std::ptr::null_mut();
                    b.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
                    Ok(Some(Surface { sample, texture: ID3D11Texture2D::from_raw(raw), slice: b.GetSubresourceIndex()? }))
                }
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }

    pub fn send(&self, s: Surface, pts: Ticks, duration: Ticks, key: bool) -> Result<()> {
        unsafe {
            if key && let Some(c) = &self.codec {
                c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &number(1)).ok();
            }
            s.sample.SetSampleTime(pts)?;
            s.sample.SetSampleDuration(duration)?;
            self.mft.ProcessInput(0, &s.sample, 0)?;
        }
        Ok(())
    }

    /// エンコーダーの次の合図を待つ。
    pub fn wait(&self) -> Result<Step> {
        unsafe {
            let e = self.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))?;
            e.GetStatus()?.ok()?;
            let kind = MF_EVENT_TYPE(e.GetType()? as i32);
            if kind == METransformNeedInput {
                Ok(Step::NeedInput)
            } else if kind == METransformHaveOutput {
                self.output()
            } else if kind == METransformDrainComplete {
                Ok(Step::Done)
            } else {
                Ok(Step::Nothing)
            }
        }
    }

    unsafe fn output(&self) -> Result<Step> {
        unsafe {
            let mut b = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut b, &mut status);
            let sample = std::mem::ManuallyDrop::take(&mut b[0].pSample);
            std::mem::ManuallyDrop::drop(&mut b[0].pEvents);
            if let Err(e) = r {
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(Step::Nothing);
                }
                return Err(e.into());
            }
            let sample = sample.context("the encoder returned nothing")?;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut p, None, Some(&mut n))?;
            let nals = Nals::split(std::slice::from_raw_parts(p, n as usize), self.kind);
            buffer.Unlock()?;
            let entry = nals.entry(self.kind, self.size)?;
            Ok(Step::Output(Packet { pts: sample.GetSampleTime()?, key: nals.key, data: nals.data, entry }))
        }
    }

    /// もう渡すものはない。残りを出させる。
    pub fn drain(&self) -> Result<()> {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        Ok(())
    }

    pub fn stop(&self) {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).ok();
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0).ok();
        }
    }
}

impl VideoEncoder {
    /// 合図を待っているスレッドを起こして、終わらせる。どのスレッドから呼んでもよい。
    pub fn shut_down(&self) {
        if let Ok(s) = self.mft.cast::<IMFShutdown>() {
            unsafe { s.Shutdown() }.ok();
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0).ok();
            self.shut_down();
            self.allocator.UninitializeSampleAllocator().ok();
            self._gpu.ShutdownObject().ok();
        }
    }
}

pub struct Surface {
    sample: IMFSample,
    pub texture: ID3D11Texture2D,
    pub slice: u32,
}
unsafe impl Send for Surface {}

/// 開始符号で区切られたデータを、MP4 の形（長さ＋NAL）に直す。
#[derive(Default)]
struct Nals {
    data: Vec<u8>,
    key: bool,
    sets: [Option<Vec<u8>>; 3],
}

impl Nals {
    fn split(b: &[u8], kind: Codec) -> Self {
        let mut out = Self { data: Vec::with_capacity(b.len() + 16), ..Self::default() };
        let mut starts = Vec::with_capacity(8);
        let mut i = 0;
        while i + 3 <= b.len() {
            if b[i + 2] > 1 {
                i += 3;
            } else if b[i..i + 3] == [0, 0, 1] {
                starts.push(i + 3);
                i += 3;
            } else {
                i += 1;
            }
        }
        for (n, &s) in starts.iter().enumerate() {
            let mut e = starts.get(n + 1).map_or(b.len(), |x| x - 3);
            while e > s && b[e - 1] == 0 {
                e -= 1;
            }
            let nal = &b[s..e];
            let Some(&h) = nal.first() else { continue };
            // (復号情報の番号, 捨てる, キーフレーム)
            let (set, skip, key) = match kind {
                Codec::H264 => match h & 0x1f {
                    7 => (Some(1), true, false),
                    8 => (Some(2), true, false),
                    9 | 12 => (None, true, false),
                    t => (None, false, t == 5),
                },
                Codec::Hevc => match (h >> 1) & 0x3f {
                    t @ 32..=34 => (Some(t as usize - 32), true, false),
                    35 | 38 => (None, true, false),
                    t => (None, false, (16..=21).contains(&t)),
                },
            };
            if let Some(k) = set {
                out.sets[k] = Some(nal.to_vec());
            }
            out.key |= key;
            if !skip {
                out.data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                out.data.extend_from_slice(nal);
            }
        }
        out
    }
    fn entry(&self, kind: Codec, size: (u32, u32)) -> Result<Option<Vec<u8>>> {
        let (w, h) = (size.0 as u16, size.1 as u16);
        Ok(match (kind, &self.sets) {
            (Codec::H264, [_, Some(sps), Some(pps)]) => Some(mp4::avc1(w, h, sps, pps)?),
            (Codec::Hevc, [Some(vps), Some(sps), Some(pps)]) => Some(mp4::hvc1(w, h, vps, sps, pps)?),
            _ => None,
        })
    }
}

/// AAC-LC。1024サンプルごとに1つ出る。
pub struct AudioEncoder {
    mft: IMFTransform,
    size: u32,
    pub entry: Vec<u8>,
    sent: u64,
    got: u64,
}

/// Windows に入っている AAC エンコーダー。
const AAC_ENCODER: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);
pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

impl AudioEncoder {
    pub fn new(kbps: u32) -> Result<Self> {
        // Windows の AAC が受け付ける値だけを使う
        let bytes = [12_000u32, 16_000, 20_000, 24_000].into_iter().min_by_key(|b| b.abs_diff(kbps * 125)).expect("list");
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&AAC_ENCODER, None, CLSCTX_INPROC_SERVER)?;
            let make = |sub: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
                Ok(t)
            };
            let i = make(&MFAudioFormat_PCM)?;
            i.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            i.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)?;
            mft.SetInputType(0, &i, 0)?;
            let o = make(&MFAudioFormat_AAC)?;
            o.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
            o.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            mft.SetOutputType(0, &o, 0)?;
            let current = mft.GetOutputCurrentType(0)?;
            // HEAACWAVEINFO（12バイト）の後ろが AudioSpecificConfig
            let mut user = vec![0; current.GetBlobSize(&MF_MT_USER_DATA)? as usize];
            current.GetBlob(&MF_MT_USER_DATA, &mut user, None)?;
            ensure!(user.len() >= 14, "no AAC configuration");
            let size = mft.GetOutputStreamInfo(0)?.cbSize.max(8192);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { mft, size, entry: mp4::mp4a(RATE, CHANNELS as u16, bytes * 8, &user[12..14]), sent: 0, got: 0 })
        }
    }

    /// 連続した音を渡す。出てきた分を `out(何個目か, データ)` に渡す。
    pub fn push(&mut self, pcm: &[i16], mut out: impl FnMut(u64, &[u8])) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let bytes = std::slice::from_raw_parts(pcm.as_ptr().cast::<u8>(), pcm.len() * 2);
            let b = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            b.Unlock()?;
            b.SetCurrentLength(bytes.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            let frames = (pcm.len() / CHANNELS) as u64;
            s.SetSampleTime((self.sent * 10_000_000 / u64::from(RATE)) as i64)?;
            s.SetSampleDuration((frames * 10_000_000 / u64::from(RATE)) as i64)?;
            self.sent += frames;
            self.mft.ProcessInput(0, &s, 0)?;
            loop {
                let buffer = MFCreateMemoryBuffer(self.size)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(Some(sample)), ..Default::default() }];
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut o, &mut status);
                std::mem::ManuallyDrop::drop(&mut o[0].pSample);
                std::mem::ManuallyDrop::drop(&mut o[0].pEvents);
                match r {
                    Ok(()) => {
                        let (mut p, mut n) = (std::ptr::null_mut(), 0);
                        buffer.Lock(&mut p, None, Some(&mut n))?;
                        out(self.got, std::slice::from_raw_parts(p, n as usize));
                        buffer.Unlock()?;
                        self.got += 1;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => bail!("AAC: {e}"),
                }
            }
        }
    }
}
