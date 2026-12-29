//! 映像と音の再生。Windows の再生部品（Media Engine）に、GPU の専用の面へ直接出させる。
//!
//! 部品からの知らせは別のスレッドで届く。印だけを付け、頼みごとは画面のスレッドの [`Player::tick`] で行う。

#[cfg(all(windows, not(feature = "fake")))]
pub use win::{Player, warm};

#[cfg(all(windows, not(feature = "fake")))]
mod win {
    use crate::{gpu, pc};
    use anyhow::Result;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{E_NOTIMPL, E_POINTER, HANDLE, RECT, STG_E_INVALIDFUNCTION};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::*;
    use windows::core::{BSTR, HRESULT, Interface, Ref, implement};
    use zanzo_core::media::ReadAt;
    use zanzo_core::mp4::Virtual;
    use zanzo_core::lang::tr;

    /// 部品から届いた知らせ。
    #[derive(Default)]
    struct Progress {
        /// 長さや大きさが分かった。これより前には、位置を変えられない。
        ready: AtomicBool,
        shown: AtomicBool,
        seeking: AtomicBool,
        ended: AtomicBool,
        /// GPU の装置が使えなくなった。作り直すしかない。
        lost: AtomicBool,
        failed: AtomicI32,
        code: AtomicU32,
    }

    #[implement(IMFMediaEngineNotify)]
    struct Listener(Arc<Progress>);
    impl IMFMediaEngineNotify_Impl for Listener_Impl {
        fn EventNotify(&self, event: u32, one: usize, two: u32) -> windows::core::Result<()> {
            let n = &self.0;
            match MF_MEDIA_ENGINE_EVENT(event as i32) {
                MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => n.ready.store(true, Relaxed),
                MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY => n.shown.store(true, Relaxed),
                MF_MEDIA_ENGINE_EVENT_SEEKED => n.seeking.store(false, Relaxed),
                MF_MEDIA_ENGINE_EVENT_ENDED => n.ended.store(true, Relaxed),
                MF_MEDIA_ENGINE_EVENT_RESOURCELOST => n.lost.store(true, Relaxed),
                MF_MEDIA_ENGINE_EVENT_ERROR => {
                    n.code.store(two, Relaxed);
                    n.failed.store(one.max(1) as i32, Relaxed);
                }
                // 映像を復号できない。音だけ鳴る黒い画面にせず、理由を出す
                MF_MEDIA_ENGINE_EVENT_STREAMRENDERINGERROR if one as i32 == MF_MEDIA_ENGINE_STREAMTYPE_FAILED_VIDEO.0 => {
                    n.code.store(two, Relaxed);
                    n.failed.store(MF_MEDIA_ENGINE_ERR_DECODE.0, Relaxed);
                }
                // 音だけが出せない（ヘッドホンを抜いたなど）。映像は続いている
                MF_MEDIA_ENGINE_EVENT_STREAMRENDERINGERROR => zanzo_pc::log("ui", &format!("player: a stream stopped ({one}, {two:#x})")),
                _ => return Ok(()),
            }
            pc::wake();
            Ok(())
        }
    }

    /// 録画やクリップを、普通のファイルのように読ませる。
    #[implement(IStream)]
    struct Bytes {
        file: Arc<Virtual>,
        at: Mutex<u64>,
    }
    impl ISequentialStream_Impl for Bytes_Impl {
        fn Read(&self, to: *mut core::ffi::c_void, n: u32, read: *mut u32) -> HRESULT {
            if to.is_null() {
                return E_POINTER;
            }
            let mut at = self.at.lock().unwrap_or_else(|e| e.into_inner());
            let left = self.file.size().unwrap_or(0).saturating_sub(*at);
            let n = u64::from(n).min(left) as usize;
            let to = unsafe { std::slice::from_raw_parts_mut(to.cast::<u8>(), n) };
            // 途中までしか返さないと、終わりと誤解される。必ず埋めきる
            let r = self.file.read_exact_at(*at, to);
            if let Err(e) = r {
                return windows::core::Error::from(e).code();
            }
            *at += n as u64;
            if !read.is_null() {
                unsafe { *read = n as u32 };
            }
            HRESULT(0)
        }
        fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
            STG_E_INVALIDFUNCTION
        }
    }
    impl IStream_Impl for Bytes_Impl {
        fn Seek(&self, by: i64, from: STREAM_SEEK, now: *mut u64) -> windows::core::Result<()> {
            let mut at = self.at.lock().unwrap_or_else(|e| e.into_inner());
            let base = match from {
                STREAM_SEEK_SET => 0,
                STREAM_SEEK_CUR => *at,
                _ => self.file.size().unwrap_or(0),
            };
            *at = base.checked_add_signed(by).ok_or(STG_E_INVALIDFUNCTION)?;
            if !now.is_null() {
                unsafe { *now = *at };
            }
            Ok(())
        }
        fn Stat(&self, to: *mut STATSTG, _: &STATFLAG) -> windows::core::Result<()> {
            let s = STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.file.size().unwrap_or(0), grfMode: STGM_READ, ..Default::default() };
            if to.is_null() {
                return Err(E_POINTER.into());
            }
            unsafe { to.write(s) };
            Ok(())
        }
        fn Clone(&self) -> windows::core::Result<IStream> {
            let at = *self.at.lock().unwrap_or_else(|e| e.into_inner());
            Ok(Bytes { file: self.file.clone(), at: Mutex::new(at) }.into())
        }
        fn SetSize(&self, _: u64) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn Commit(&self, _: &STGC) -> windows::core::Result<()> {
            Ok(())
        }
        fn Revert(&self) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
    }

    pub struct Player {
        /// 作るたびに変わる番号。
        pub id: u32,
        /// 使っている装置の番号。
        gpu: u32,
        engine: IMFMediaEngineEx,
        progress: Arc<Progress>,
        /// 次に行く位置と、ぴったり合わせるか。前の移動が終わるまで待たせ、最後の1つだけを行う。
        want: Cell<Option<(f64, bool)>>,
        /// 最後に頼んだ位置。移動が終わるまでは、ここにいることにする。
        aim: Cell<f64>,
        playing: Cell<bool>,
        size: Cell<(i32, i32)>,
    }
    // Media Engine は、どのスレッドから呼んでもよい。`Cell` は、渡した先のスレッドだけが使う
    unsafe impl Send for Player {}

    fn factory() -> Result<IMFMediaEngineClassFactory> {
        Ok(unsafe { CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)? })
    }
    /// 再生部品を読み込んでおく。最初の1本が早く出る。
    pub fn warm() {
        factory().ok();
    }

    impl Player {
        pub fn new(file: Arc<Virtual>) -> Result<Self> {
            let gpu = gpu::shared()?;
            let progress = Arc::new(Progress::default());
            unsafe {
                let listener: IMFMediaEngineNotify = Listener(progress.clone()).into();
                let mut at = None;
                MFCreateAttributes(&mut at, 3)?;
                let at = at.expect("attributes");
                at.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &listener)?;
                at.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.manager)?;
                at.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_NV12.0 as u32)?;
                let engine: IMFMediaEngineEx = factory()?.CreateInstance(0, &at)?.cast()?;
                // 読み始めた後で決めると、出し先をもらえないまま、最初の絵を待ち続けることがある
                engine.EnableWindowlessSwapchainMode(true)?;
                engine.SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC)?;
                let stream: IStream = Bytes { file, at: Mutex::new(0) }.into();
                let stream = MFCreateMFByteStreamOnStream(&stream)?;
                stream.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
                engine.SetSourceFromByteStream(&stream, &BSTR::from("zanzo.mp4"))?;
                static MADE: AtomicU32 = AtomicU32::new(0);
                engine.SetMuted(pc::TRIAL)?;
                Ok(Self { id: MADE.fetch_add(1, Relaxed), gpu: gpu.turn, engine, progress, want: Cell::new(None), aim: Cell::new(0.0), playing: Cell::new(false), size: Cell::new((0, 0)) })
            }
        }
        /// 届いた知らせに応じて、待たせていたことを行う。
        pub fn tick(&self) {
            let n = &self.progress;
            // 止めておかないと、次に位置を変えたときに、ひとりでに再生が続く
            if n.ended.load(Relaxed) && self.playing.get() {
                self.pause();
            }
            if !n.ready.load(Relaxed) || n.seeking.load(Relaxed) {
                return;
            }
            let Some((to, exact)) = self.want.take() else { return };
            n.seeking.store(true, Relaxed);
            let how = if exact { MF_MEDIA_ENGINE_SEEK_MODE_NORMAL } else { MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE };
            if unsafe { self.engine.SetCurrentTimeEx(to, how) }.is_err() {
                n.seeking.store(false, Relaxed);
            }
        }
        fn go(&self, to: f64, exact: bool) {
            self.progress.ended.store(false, Relaxed);
            self.aim.set(to);
            self.want.set(Some((to, exact)));
            self.tick();
        }
        pub fn seek(&self, to: f64) {
            self.go(to, true);
        }
        /// 近くのキーフレームへ。速い。
        pub fn seek_fast(&self, to: f64) {
            self.go(to, false);
        }
        pub fn is_seeking(&self) -> bool {
            self.want.get().is_some() || self.progress.seeking.load(Relaxed)
        }
        /// 今の位置（秒）。
        pub fn time(&self) -> f64 {
            if self.is_seeking() || !self.progress.ready.load(Relaxed) {
                return self.aim.get();
            }
            unsafe {
                let t = self.engine.GetCurrentTime();
                if self.progress.ended.load(Relaxed) { t.max(self.engine.GetDuration()) } else { t }
            }
        }
        pub fn play(&self) {
            self.playing.set(unsafe { self.engine.Play() }.is_ok());
        }
        pub fn pause(&self) {
            self.playing.set(false);
            unsafe { self.engine.Pause() }.ok();
        }
        pub fn is_playing(&self) -> bool {
            self.playing.get()
        }
        pub fn muted(&self) -> bool {
            unsafe { self.engine.GetMuted() }.as_bool()
        }
        pub fn set_muted(&self, on: bool) {
            unsafe { self.engine.SetMuted(on || pc::TRIAL) }.ok();
        }
        pub fn is_ready(&self) -> bool {
            self.progress.ready.load(Relaxed)
        }
        /// 頼んだ位置の絵が出ているか。
        pub fn is_shown(&self) -> bool {
            self.progress.shown.load(Relaxed) && !self.is_seeking()
        }
        /// 今の装置で動いているか。違えば、作り直すまで絵が出ない。
        pub fn is_current(&self) -> bool {
            if self.progress.lost.load(Relaxed) {
                gpu::discard(self.gpu);
            }
            gpu::is_current(self.gpu)
        }
        pub fn failed(&self) -> Option<String> {
            let n = self.progress.failed.load(Relaxed);
            (n != 0).then(|| format!("{} ({n}, {:#x})", tr("Cannot play this", "再生できません"), self.progress.code.load(Relaxed)))
        }

        /// 映像が出る面。準備ができていなければ `None`。使い終わったら閉じること。
        pub fn surface(&self) -> Option<HANDLE> {
            unsafe {
                self.engine.EnableWindowlessSwapchainMode(true).ok()?;
                self.engine.GetVideoSwapchainHandle().ok().filter(|h| !h.is_invalid())
            }
        }
        /// 映像を出す大きさ（ピクセル）。
        pub fn resize(&self, w: i32, h: i32) {
            if self.size.replace((w, h)) != (w, h) {
                let all = MFVideoNormalizedRect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };
                let to = RECT { left: 0, top: 0, right: w, bottom: h };
                unsafe { self.engine.UpdateVideoStream(Some(&all), Some(&to), None) }.ok();
            }
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            // 後始末には時間がかかることがある。画面を待たせない
            struct Old(IMFMediaEngineEx);
            unsafe impl Send for Old {}
            let old = Old(self.engine.clone());
            std::thread::spawn(move || {
                let old = old;
                unsafe { old.0.Shutdown() }.ok();
            });
        }
    }
}

#[cfg(all(windows, feature = "fake"))]
pub fn warm() {}

/// Windows の外では、位置だけを覚える。状態の自動試験に使う。
#[cfg(any(not(windows), feature = "fake"))]
#[derive(Default)]
pub struct Player {
    pub id: u32,
    at: std::cell::Cell<f64>,
    playing: std::cell::Cell<bool>,
    muted: std::cell::Cell<bool>,
}
#[cfg(any(not(windows), feature = "fake"))]
#[allow(clippy::unused_self)]
impl Player {
    pub fn new(_: std::sync::Arc<zanzo_core::mp4::Virtual>) -> anyhow::Result<Self> {
        Ok(Self::default())
    }
    pub fn tick(&self) {}
    pub fn seek(&self, to: f64) {
        self.at.set(to);
    }
    pub fn seek_fast(&self, to: f64) {
        self.at.set(to);
    }
    pub fn is_seeking(&self) -> bool {
        false
    }
    pub fn time(&self) -> f64 {
        self.at.get()
    }
    pub fn play(&self) {
        self.playing.set(true);
    }
    pub fn pause(&self) {
        self.playing.set(false);
    }
    pub fn is_playing(&self) -> bool {
        self.playing.get()
    }
    pub fn muted(&self) -> bool {
        self.muted.get()
    }
    pub fn set_muted(&self, on: bool) {
        self.muted.set(on);
    }
    pub fn is_shown(&self) -> bool {
        true
    }
    pub fn is_current(&self) -> bool {
        true
    }
    pub fn failed(&self) -> Option<String> {
        None
    }
    #[cfg(windows)]
    pub fn is_ready(&self) -> bool {
        true
    }
    #[cfg(windows)]
    pub fn surface(&self) -> Option<windows::Win32::Foundation::HANDLE> {
        None
    }
    #[cfg(windows)]
    pub fn resize(&self, _: i32, _: i32) {}
}
