//! ゲームの窓だけを取り込む（Windows.Graphics.Capture）。ゲームの中には触らない。

use zanzo_core::lang::tr;
use crate::gpu::Gpu;
use anyhow::{Context, Result};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};
use zanzo_core::Ticks;

/// 受け皿の数。多めにして、一瞬遅れても落とさない。
const MANY: i32 = 3;

struct Signal(HANDLE);
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}
impl Drop for Signal {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) }.ok();
    }
}

pub struct Capture {
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    signal: std::sync::Arc<Signal>,
    size: SizeInt32,
    buffers: i32,
}

pub struct Frame {
    /// 画面に出た時刻（QPC）。受け取った時刻ではない。
    pub time: Ticks,
    pub texture: ID3D11Texture2D,
    pub size: (u32, u32),
    _hold: Direct3D11CaptureFrame,
}

impl Capture {
    pub fn new(gpu: &Gpu, window: isize) -> Result<Self> {
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(window as _)) }.context(tr("This window cannot be recorded", "この窓は録画できません"))?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, DirectXPixelFormat::B8G8R8A8UIntNormalized, MANY, size)?;
        let signal = std::sync::Arc::new(Signal(unsafe { CreateEventW(None, false, false, None)? }));
        let s = signal.clone();
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| unsafe { SetEvent(s.0) }))?;
        let s = signal.clone();
        item.Closed(&TypedEventHandler::new(move |_, _| unsafe { SetEvent(s.0) }))?;
        let session = pool.CreateCaptureSession(&item)?;
        // 新しい Windows だけにある設定。古ければそのままで動く
        if let Err(e) = session.SetIsBorderRequired(false) {
            crate::log(&format!("the capture border stays: {e}"));
        }
        session.SetIsCursorCaptureEnabled(false).ok();
        // 既定の約16.7ms や 8ms では、60Hz の画面で1割前後のコマが抜けた（実測）。
        // 1ms なら画面の更新ごとに届く。多すぎる分は受け取った側で捨てる
        session.SetMinUpdateInterval(TimeSpan { Duration: crate::trying_value("mui").unwrap_or(10_000) }).ok();
        session.StartCapture()?;
        Ok(Self { device, pool, session, signal, size, buffers: MANY })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.size.Width.max(2) as u32, self.size.Height.max(2) as u32)
    }

    /// 受け皿を1つに絞る（`true`）か、元に戻す。
    ///
    /// 絞ると、返すまでの間は次のコマが写されない。速いゲームで、使わないコマを写させないため。
    pub fn thrifty(&mut self, on: bool) -> Result<()> {
        self.buffers = if on { 1 } else { MANY };
        Ok(self.pool.Recreate(&self.device, DirectXPixelFormat::B8G8R8A8UIntNormalized, self.buffers, self.size)?)
    }

    /// 次のコマを届いた順に取る。時間切れなら `None`。
    pub fn next(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
        let mut frame = self.pool.TryGetNextFrame().ok();
        if frame.is_none() {
            if unsafe { WaitForSingleObject(self.signal.0, timeout_ms) } != WAIT_OBJECT_0 {
                return Ok(None);
            }
            frame = self.pool.TryGetNextFrame().ok();
        }
        let Some(frame) = frame else { return Ok(None) };
        let size = frame.ContentSize()?;
        if size != self.size && size.Width > 1 && size.Height > 1 {
            // 窓の大きさが変わった。この1コマは捨てて、受け皿を作り直す
            self.size = size;
            frame.Close().ok();
            self.pool.Recreate(&self.device, DirectXPixelFormat::B8G8R8A8UIntNormalized, self.buffers, size)?;
            return Ok(None);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture = unsafe { access.GetInterface()? };
        Ok(Some(Frame { time: frame.SystemRelativeTime()?.Duration, texture, size: self.size(), _hold: frame }))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        self._hold.Close().ok();
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.session.Close().ok();
        self.pool.Close().ok();
    }
}
