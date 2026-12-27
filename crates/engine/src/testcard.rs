//! 録画を検査するための窓。毎秒ちょうどに小さな印が出て鳴り、1コマごとに番号を描く。
//!
//! `zanzo-testcard [--seconds 20] [--uncapped | --fps 130] [--size 2560x1440 | --full] [--still] [--load 40] [--volume 0.02] [--log 描いた記録.csv]`

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
#[path = "clock.rs"]
#[allow(dead_code)]
mod clock;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    card::run()
}

#[cfg(windows)]
mod card {
    use super::clock;
    use anyhow::{Context, Result};
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{Interface, w};

    /// 番号と、毎秒の印の明るさ。
    const MARK: [f32; 4] = [0.4, 0.4, 0.4, 1.0];
    const DARK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    const SECOND: i64 = 10_000_000;

    unsafe extern "system" fn procedure(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if m == WM_DESTROY {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            DefWindowProcW(h, m, w, l)
        }
    }

    fn option(name: &str) -> Option<String> {
        let a: Vec<String> = std::env::args().collect();
        a.iter().position(|x| x == name).map(|i| a.get(i + 1).cloned().unwrap_or_default())
    }

    /// 毎秒ちょうどに 50ms 鳴らす。何番目の音がいつ出るかは、機器の時計から計算する。
    fn beep(stop: &AtomicBool, volume: f32) -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = list.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            let f = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 1_000_000, 0, &f, None)?;
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            let position: IAudioClock = client.GetService()?;
            let unit = position.GetFrequency()? as f64;
            println!("音の機器: 遅延 {:.1}ms", client.GetStreamLatency()? as f64 / 10_000.0);
            client.Start()?;
            let mut sent = 0u64;
            while !stop.load(Relaxed) {
                let free = size - client.GetCurrentPadding()?;
                let (mut played, mut at) = (0, 0);
                position.GetPosition(&mut played, Some(&mut at))?;
                let played = played as f64 / unit * 48_000.0;
                let p = std::slice::from_raw_parts_mut(render.GetBuffer(free)?.cast::<f32>(), free as usize * 2);
                for (i, s) in p.chunks_exact_mut(2).enumerate() {
                    if i == 0 && sent > 48_000 && sent < 49_000 {
                        println!("書いてから鳴るまで {:.1}ms（うち自分の待ち {:.1}ms）", (sent as f64 - played) / 48.0, (size - free) as f64 / 48.0);
                    }
                    let t = at as f64 + ((sent + i as u64) as f64 - played) / 48_000.0 * SECOND as f64;
                    let in_second = t.rem_euclid(SECOND as f64) / SECOND as f64;
                    let v = if at > 0 && in_second < 0.05 { (in_second * 1000.0 * std::f64::consts::TAU).sin() as f32 * volume } else { 0.0 };
                    s.fill(v);
                }
                render.ReleaseBuffer(free, 0)?;
                sent += u64::from(free);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            client.Stop()?;
        }
        Ok(())
    }

    pub fn run() -> Result<()> {
        let seconds: i64 = option("--seconds").and_then(|s| s.parse().ok()).unwrap_or(20);
        let volume: f32 = option("--volume").and_then(|s| s.parse().ok()).unwrap_or(0.02);
        let (uncapped, still) = (option("--uncapped").is_some(), option("--still").is_some());
        // 決めた速さで描く。ゲームの代わり
        let fps: Option<i64> = option("--fps").and_then(|s| s.parse().ok());
        let uncapped = uncapped || fps.is_some();
        let (width, height) = option("--size").and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1280u32, 720u32));
        // 全画面のゲームのように、画面いっぱいに出す
        let full = option("--full").is_some();
        let (width, height) = if full {
            unsafe {
                let _ = SetProcessDPIAware();
                (GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32)
            }
        } else {
            (width, height)
        };
        let corner = if full { 0 } else { 40 };
        let mut record = option("--log").map(std::fs::File::create).transpose()?.map(std::io::BufWriter::new);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let sound = std::thread::spawn(move || beep(&s, volume));
        unsafe {
            let instance = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: w!("ZanzoCard"), ..Default::default() });
            let hwnd = CreateWindowExW(WS_EX_TOPMOST, w!("ZanzoCard"), w!("Zanzo 検査"), WS_POPUP | WS_VISIBLE, corner, corner, width as i32, height as i32, None, None, Some(instance.into()), None)?;
            let _ = SetForegroundWindow(hwnd);
            let desc = DXGI_SWAP_CHAIN_DESC {
                BufferDesc: DXGI_MODE_DESC { Width: width, Height: height, Format: DXGI_FORMAT_B8G8R8A8_UNORM, ..Default::default() },
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                OutputWindow: hwnd,
                Windowed: true.into(),
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
            };
            let (mut chain, mut device, mut context) = (None, None, None);
            D3D11CreateDeviceAndSwapChain(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&desc), Some(&mut chain), Some(&mut device), None, Some(&mut context))?;
            let (chain, device, context) = (chain.context("chain")?, device.context("device")?, context.context("context")?);
            // 描いたものがすぐ画面に出るよう、溜めるのは1コマまで
            device.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1)?;
            let context: ID3D11DeviceContext1 = context.cast()?;
            // GPU が限界の場面の代わり。4K の絵を何度も写す
            let load: u32 = option("--load").and_then(|s| s.parse().ok()).unwrap_or(0);
            let desc = D3D11_TEXTURE2D_DESC { Width: 3840, Height: 2160, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_R8G8B8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default() };
            let mut heavy = Vec::new();
            for _ in 0..if load > 0 { 2 } else { 0 } {
                let mut t = None;
                device.CreateTexture2D(&desc, None, Some(&mut t))?;
                heavy.push(t.context("texture")?);
            }
            let begin = clock::now();
            let mut n = 0u32;
            let mut m = MSG::default();
            while clock::now() - begin < seconds * SECOND {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                let back: ID3D11Texture2D = chain.GetBuffer(0)?;
                let mut view = None;
                device.CreateRenderTargetView(&back, None, Some(&mut view))?;
                let view = view.context("view")?;
                let now = clock::now();
                let flash = now % SECOND < SECOND / 20;
                // 画面全体は光らせない。近くに寝ている人がいるかもしれない
                context.ClearRenderTargetView(&view, &[0.03, 0.03, 0.03, 1.0]);
                for i in 0..load as usize {
                    context.CopyResource(&heavy[i % 2], &heavy[(i + 1) % 2]);
                }
                let id = if still { 0 } else { n };
                // 下の帯に番号を2進数で描く。動く棒は、動きのある場面の代わり
                for bit in 0..24 {
                    let on = id >> bit & 1 == 1;
                    let x = 40 + bit * 50;
                    context.ClearView(&view, &if on { MARK } else { DARK }, Some(&[RECT { left: x, top: 600, right: x + 40, bottom: 680 }]));
                }
                context.ClearView(&view, &if flash { MARK } else { DARK }, Some(&[RECT { left: 600, top: 450, right: 700, bottom: 560 }]));
                let x = (id * 11 % 1200) as i32;
                context.ClearView(&view, &[0.05, 0.2, 0.3, 1.0], Some(&[RECT { left: x, top: 100, right: x + 80, bottom: 400 }]));
                let r = if uncapped { chain.Present(0, DXGI_PRESENT_ALLOW_TEARING) } else { chain.Present(1, DXGI_PRESENT(0)) };
                r.ok()?;
                if let Some(f) = &mut record {
                    writeln!(f, "{n},{now},{}", clock::now())?;
                }
                n += 1;
                if let Some(fps) = fps {
                    while clock::now() < begin + i64::from(n) * SECOND / fps {
                        std::hint::spin_loop();
                    }
                }
            }
            DestroyWindow(hwnd)?;
            println!("{n} コマ、{:.1} fps", f64::from(n) * SECOND as f64 / (clock::now() - begin) as f64);
        }
        stop.store(true, Relaxed);
        if let Ok(Err(e)) = sound.join() {
            println!("音: {e:#}");
        }
        Ok(())
    }
}
