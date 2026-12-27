//! パソコンの音を録る。Zanzo 自身（子プロセスの画面も含む）の音は入らない。

use zanzo_core::lang::tr;
use crate::clock;
use anyhow::{Context, Result, bail};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcessId, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{IUnknown, Interface, Ref, implement};
use zanzo_core::Ticks;

const RATE: u32 = 48_000;

fn format() -> WAVEFORMATEX {
    WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        self.0.send(()).ok();
        Ok(())
    }
}

pub struct Loopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    signal: HANDLE,
    /// 無音の間もデータが届き続けるか。機器の音をそのまま録るときは、何も鳴っていないと届かない。
    pub steady: bool,
    /// 録っている機器。
    device: Option<String>,
    flow: EDataFlow,
}

fn default_device(flow: EDataFlow) -> Result<(IMMDevice, String)> {
    unsafe {
        let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = list.GetDefaultAudioEndpoint(flow, eConsole).context(if flow == eCapture { tr("No microphone", "マイクがありません") } else { tr("No audio output device", "音の出力先がありません") })?;
        let id = d.GetId()?;
        let name = id.to_string();
        CoTaskMemFree(Some(id.0 as _));
        Ok((d, name?))
    }
}

/// 1回分の音。`time` はデバイスが返した時刻（QPC）。
pub struct Block {
    pub time: Option<Ticks>,
    pub silent: bool,
}

impl Loopback {
    /// `game` があれば、そのプロセス一式の音だけ。だめなら失敗させる。黙って他の音まで録らない。
    pub fn new(game: Option<u32>) -> Result<Self> {
        if let Some(pid) = game {
            return Self::processes(pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE);
        }
        Self::others().or_else(|e| Self::device().with_context(|| format!("{e:#}")))
    }

    /// 自分のプロセス一式を除いた全部の音。出力先の切り替えにも影響されない。
    fn others() -> Result<Self> {
        Self::processes(unsafe { GetCurrentProcessId() }, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
    }
    fn processes(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<Self> {
        unsafe {
            let params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: mode,
                    },
                },
            };
            // 中身は借りているだけ。PROPVARIANT に解放させない
            let prop = std::mem::ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_BLOB,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            blob: BLOB { cbSize: size_of_val(&params) as u32, pBlobData: (&raw const params).cast_mut().cast() },
                        },
                    }),
                },
            });
            let (tx, rx) = channel();
            let handler: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
            let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*prop), &handler)?;
            rx.recv_timeout(std::time::Duration::from_secs(5)).context("audio setup timed out")?;
            let (mut hr, mut unknown): (_, Option<IUnknown>) = (windows::core::HRESULT(0), None);
            op.GetActivateResult(&mut hr, &mut unknown)?;
            hr.ok()?;
            let client: IAudioClient = unknown.context("audio setup failed")?.cast()?;
            Self::start(client, true, AUDCLNT_STREAMFLAGS_LOOPBACK)
        }
    }

    fn device() -> Result<Self> {
        Self::of(eRender)
    }
    /// 既定のマイク。
    pub fn mic() -> Result<Self> {
        Self::of(eCapture)
    }
    fn of(flow: EDataFlow) -> Result<Self> {
        let (device, id) = default_device(flow)?;
        let loopback = if flow == eRender { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
        let mut this = unsafe { Self::start(device.Activate(CLSCTX_ALL, None)?, false, loopback)? };
        (this.device, this.flow) = (Some(id), flow);
        Ok(this)
    }
    /// 録っている機器が、今も既定の出力先か。
    pub fn still_default(&self) -> bool {
        self.device.is_none() || default_device(self.flow).is_ok_and(|(_, id)| self.device.as_deref() == Some(&*id))
    }
    pub fn can_be_steady() -> bool {
        Self::others().is_ok()
    }

    unsafe fn start(client: IAudioClient, steady: bool, loopback: u32) -> Result<Self> {
        unsafe {
            let flags = loopback
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 3_000_000, 0, &format(), None)?;
            let signal = CreateEventW(None, false, false, None)?;
            let this = Self { capture: client.GetService()?, client, signal, steady, device: None, flow: eRender };
            this.client.SetEventHandle(signal)?;
            this.client.Start()?;
            Ok(this)
        }
    }

    /// 音が来るまで最大 `ms` 待ち、あるだけ渡す。渡した数を返す。
    pub fn read(&self, ms: u32, mut f: impl FnMut(Block, &[f32])) -> Result<u32> {
        unsafe {
            if WaitForSingleObject(self.signal, ms) != WAIT_OBJECT_0 {
                return Ok(0);
            }
            let mut blocks = 0;
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc))?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                // 返ってくる時刻は、すでに 100ns 単位になっている
                let time = (flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 && qpc > 0).then_some(qpc as Ticks);
                let time = time.filter(|t| (t - clock::now()).abs() < 5 * zanzo_core::SECOND);
                if !p.is_null() {
                    f(Block { time, silent }, std::slice::from_raw_parts(p.cast::<f32>(), n as usize * 2));
                }
                self.capture.ReleaseBuffer(n)?;
                blocks += 1;
                if blocks > 1000 {
                    bail!("audio data never ends");
                }
            }
            Ok(blocks)
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        unsafe {
            self.client.Stop().ok();
            CloseHandle(self.signal).ok();
        }
    }
}

/// 保存の合図の音。
pub struct Sounds([Arc<Vec<u8>>; 3]);

#[derive(Clone, Copy)]
pub enum Sound {
    Heard = 0,
    Done = 1,
    Failed = 2,
}

impl Sounds {
    pub fn new(volume: u32) -> Self {
        let tone = |notes: &[(f32, f32)]| {
            let mut pcm = Vec::new();
            for &(hz, len) in notes {
                let n = (len * RATE as f32) as usize;
                pcm.extend((0..n).map(|i| {
                    let t = i as f32 / RATE as f32;
                    let fade = (1.0 - i as f32 / n as f32) * (t * 200.0).min(1.0);
                    ((t * hz * std::f32::consts::TAU).sin() * fade * volume as f32 / 100.0 * 12_000.0) as i16
                }));
            }
            let data = pcm.len() as u32 * 2;
            let mut w = Vec::with_capacity(44 + data as usize);
            w.extend_from_slice(b"RIFF");
            w.extend_from_slice(&(36 + data).to_le_bytes());
            w.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
            w.extend_from_slice(&RATE.to_le_bytes());
            w.extend_from_slice(&(RATE * 2).to_le_bytes());
            w.extend_from_slice(&[2, 0, 16, 0]);
            w.extend_from_slice(b"data");
            w.extend_from_slice(&data.to_le_bytes());
            pcm.iter().for_each(|s| w.extend_from_slice(&s.to_le_bytes()));
            Arc::new(w)
        };
        Self([tone(&[(880.0, 0.06)]), tone(&[(988.0, 0.07), (1319.0, 0.16)]), tone(&[(330.0, 0.16), (247.0, 0.28)])])
    }
    pub fn play(&self, s: Sound) {
        let w = self.0[s as usize].clone();
        std::thread::spawn(move || unsafe {
            let _ = PlaySoundW(windows::core::PCWSTR(w.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT);
        });
    }
}
