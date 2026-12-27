//! 前面の受け渡しなど、Windows そのものに頼むこと。

#[cfg(not(windows))]
use zanzo_core::lang::tr;
#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use crate::state::{Guest, State};
    use crate::view::PANEL;
    use crate::work;
    use anyhow::{Result, ensure};
    use rune::{AppHandle, DisplayTarget, NativeDisplayId, OverlayPlacement};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND};
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::System::Threading::*;
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, PWSTR, w};
    use zanzo_core::lang::tr;
    use zanzo_core::protocol::{Event, Request};
    use zanzo_pc::link::{Line, ask};

    pub enum Order {
        Toggle(isize),
        Close,
        Told(Event),
        /// 録画側がいなくなった。
        Lost,
    }

    static ORDERS: OnceLock<Sender<Order>> = OnceLock::new();

    /// 画面を閉じてゲームに戻る。
    pub fn close(_: &mut State, _: &mut rune::Tx) {
        if let Some(o) = ORDERS.get() {
            o.send(Order::Close).ok();
        }
    }

    /// 窓の角を、Windows 11 の他の窓と同じ丸みにする。古い Windows では何も起きない。
    pub fn round(w: &rune::WindowHandle) {
        // 最初の1枚を CPU で描き終えるのを待たずに、GPU の準備を始める
        rune::warm_gpu(rune::wgpu::Features::empty());
        w.with_raw_handle(|h| {
            if let rune::raw_window_handle::RawWindowHandle::Win32(h) = h.as_raw() {
                let how = DWMWCP_ROUND;
                unsafe { DwmSetWindowAttribute(HWND(h.hwnd.get() as _), DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const how).cast(), size_of_val(&how) as u32) }.ok();
            }
        })
        .ok();
    }

    pub fn only_one() -> bool {
        // 前の画面が終わりかけていることがある。すぐ諦めると、押したキーが無反応になる
        until(Duration::from_secs(4), || unsafe {
            let r = CreateMutexW(None, false, w!("Local\\ZanzoScreen"));
            // 取れたら閉じない。プロセスが終わるまで持ち続ける
            let mine = r.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS;
            if let (Ok(h), false) = (r, mine) {
                CloseHandle(h).ok();
            }
            mine
        })
    }

    /// 録画側につながり、知らせを受け取り始める。
    fn watch(tx: &Sender<Order>) {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut line = Line::open(&Request::Watch { pid: std::process::id() });
            while let Ok(l) = &mut line {
                let order = match l.next() {
                    Ok(Event::Toggle { game }) => Order::Toggle(game),
                    Ok(e) => Order::Told(e),
                    Err(_) => break,
                };
                tx.send(order).ok();
            }
            tx.send(Order::Lost).ok();
        });
    }

    /// 画面の開け閉めを受け持つスレッドを始める。
    pub fn control(screen: AppHandle<State>, first: Option<isize>, idle: Duration) {
        let (tx, rx) = channel();
        ORDERS.set(tx.clone()).ok();
        if let Some(game) = first {
            tx.send(Order::Toggle(game)).ok();
        }
        std::thread::spawn(move || {
            loop {
                watch(&tx);
                run(&screen, &rx, idle);
                // 先に抜けると伝える。返事の後に押されたキーは、新しい画面を起こす
                ask(&Request::Leave { pid: std::process::id() }).ok();
                // 行き違いで届いていたら、もう一度開く
                let missed = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(50)).ok()).find(|o| matches!(o, Order::Toggle(_)));
                let Some(o) = missed else { break };
                tx.send(o).ok();
            }
            screen.quit();
            // 映像の後始末で止まることがあっても、居座らない
            std::thread::sleep(Duration::from_secs(2));
            std::process::exit(0);
        });
    }

    fn run(screen: &AppHandle<State>, orders: &Receiver<Order>, idle: Duration) {
        let mut game: Option<HWND> = None;
        let mut hidden = Instant::now();
        let mut lost = false;
        loop {
            let wait = match game {
                Some(_) => Duration::from_millis(200),
                // 保存や取り込みの途中では終わらない
                None if work::active() => Duration::from_millis(500),
                None if lost => return,
                None => idle.saturating_sub(hidden.elapsed()),
            };
            match orders.recv_timeout(wait) {
                Ok(Order::Toggle(g)) if game.is_none() => {
                    let g = HWND(g as _);
                    if show(screen, g) {
                        // 開くのを待つ間にもう一度押されていても、すぐ閉じない
                        let queued: Vec<_> = orders.try_iter().filter(|o| !matches!(o, Order::Toggle(_))).collect();
                        if let Some(tx) = ORDERS.get() {
                            queued.into_iter().for_each(|o| {
                                tx.send(o).ok();
                            });
                        }
                        game = Some(g);
                        continue;
                    }
                    zanzo_pc::log("ui", "could not take the foreground; not opening");
                    hide(screen, Some(g));
                    ask(&Request::Report { ok: false }).ok();
                }
                Ok(Order::Toggle(_) | Order::Close) => hide(screen, game),
                Ok(Order::Told(e)) => {
                    screen.update(move |s, _| match e {
                        Event::Saved { .. } if s.page == crate::state::Page::Library => work::library(s),
                        Event::Failed { why } => s.say(why, crate::state::Tone::Bad),
                        _ => {}
                    });
                    continue;
                }
                Ok(Order::Lost) => {
                    lost = true;
                    continue;
                }
                // 他の窓へ切り替えたら、上に居座らずに消える
                Err(RecvTimeoutError::Timeout) if game.is_some() => {
                    if ours(unsafe { GetForegroundWindow() }) {
                        continue;
                    }
                    hide(screen, None);
                }
                Err(_) if work::active() || !lost && hidden.elapsed() < idle => continue,
                Err(_) => return,
            }
            game = None;
            hidden = Instant::now();
        }
    }

    fn until(limit: Duration, ok: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !ok() {
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        true
    }

    fn ours(h: HWND) -> bool {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        pid == std::process::id()
    }

    fn show(screen: &AppHandle<State>, game: HWND) -> bool {
        // 開くキーの修飾キーが残っていると、最初の操作が別の意味に化ける。
        // 全部のキーは見ない。IME のキーなど、押していなくても「押されている」と返るものがある
        let began = Instant::now();
        let held = |k: i32| unsafe { GetAsyncKeyState(k) } < 0;
        until(Duration::from_millis(150), || ![0x10, 0x11, 0x12, 0x5b, 0x5c].into_iter().any(held));
        let waited = began.elapsed();
        let monitor = unsafe { MonitorFromWindow(game, MONITOR_DEFAULTTONEAREST) };
        screen.place(DisplayTarget::Native(NativeDisplayId::Windows(monitor.0 as isize)), panel(monitor));
        let full = covers(game, monitor);
        let guest = owner(game).filter(|_| large(game)).map(|path| Guest { name: zanzo_pc::games::call(&path, &title(game)), path, full });
        screen.update(move |s, _| {
            s.release();
            s.shown = true;
            if let Some(why) = s.unread.take() {
                s.say(why, crate::state::Tone::Bad);
            }
            work::forget_accepted();
            s.configure(zanzo_pc::paths::config());
            let guest = guest.filter(|g| !SHELL.iter().any(|x| g.path.to_ascii_lowercase().ends_with(x)));
            let found = guest.as_ref().and_then(|g| zanzo_pc::games::find(&s.config, &g.path));
            (s.guest, s.playing) = match (guest, found) {
                (Some(g), Some(name)) => (None, s.config.game(&g.path).is_none().then_some(Guest { name, ..g })),
                (g, _) => (g, None),
            };
            work::live(s);
        });
        screen.open();
        screen.focus();
        // 初めての起動では、窓ができるまでに時間がかかる。窓が出た後は、長く待たない。
        // キーがゲームに届いたまま、視界だけをふさぐことになる
        until(Duration::from_secs(5), || screen.is_visible());
        let front = || ours(unsafe { GetForegroundWindow() });
        let ok = (0..3).any(|_| until(Duration::from_millis(150), front) || { screen.focus(); false });
        let ms = began.elapsed().as_millis();
        zanzo_pc::log("ui", &format!("opened in {ms}ms (waited {}ms for keys)", waited.as_millis()));
        ok
    }

    /// 録画の対象にしても意味がないもの。
    const SHELL: [&str; 5] = ["\\explorer.exe", "\\searchhost.exe", "\\zanzo.exe", "\\zanzo-ui.exe", "\\applicationframehost.exe"];

    fn hide(screen: &AppHandle<State>, back: Option<HWND>) {
        // 自分が前面にいるうちに渡す。隠してからだと、別の窓に渡ってしまう
        if let Some(g) = back.filter(|g| unsafe { IsWindow(Some(*g)) }.as_bool()) {
            let front = || unsafe { GetForegroundWindow() } == g;
            let ok = (0..3).any(|_| {
                let _ = unsafe { SetForegroundWindow(g) };
                until(Duration::from_millis(100), front)
            });
            if !ok {
                zanzo_pc::log("ui", "could not give the foreground back to the game");
            }
        }
        screen.hide();
        screen.update(|s, _| {
            s.release();
            s.shown = false;
        });
    }

    /// パネルを置く場所。その画面の中央。
    fn panel(monitor: HMONITOR) -> OverlayPlacement {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut same) = (96, 96);
        unsafe {
            let _ = GetMonitorInfoW(monitor, &mut m);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).ok();
        }
        let scale = dpi.max(96) as f32 / 96.0;
        let (w, h) = ((m.rcMonitor.right - m.rcMonitor.left) as f32 / scale, (m.rcMonitor.bottom - m.rcMonitor.top) as f32 / scale);
        // 横に狭い画面でも、はみ出さない
        let unit = (h / 1000.0).min(w * 0.96 / PANEL.0);
        let (width, height) = ((PANEL.0 * unit).round(), (PANEL.1 * unit).round());
        OverlayPlacement::Rect { x: ((w - width) / 2.0).round(), y: ((h - height) / 2.0).round(), width, height }
    }

    /// 録画側が録れる大きさか。
    fn large(hwnd: HWND) -> bool {
        let mut r = Default::default();
        unsafe { GetClientRect(hwnd, &mut r) }.is_ok() && r.right >= 640 && r.bottom >= 360
    }

    /// 画面いっぱいに出ているか。ゲームでない窓に「録画する」と出さないため。
    fn covers(hwnd: HWND, monitor: HMONITOR) -> bool {
        let (mut w, mut m) = (Default::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        let known = unsafe { GetWindowRect(hwnd, &mut w).is_ok() && GetMonitorInfoW(monitor, &mut m).as_bool() };
        known
            && w.left <= m.rcMonitor.left
            && w.top <= m.rcMonitor.top
            && w.right >= m.rcMonitor.right
            && w.bottom >= m.rcMonitor.bottom
    }

    fn title(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    fn owner(hwnd: HWND) -> Option<String> {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
            CloseHandle(p).ok();
            r.ok()?;
            Some(String::from_utf16_lossy(&buf[..n as usize]))
        }
    }

    /// フォルダーを選ぶ、Windows 標準の窓を出す。
    pub fn pick_folder(now: &Path) -> Result<Option<PathBuf>> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok();
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
            d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            if let Ok(at) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(now), None) {
                d.SetFolder(&at).ok();
            }
            if d.Show(Some(GetForegroundWindow())).is_err() {
                return Ok(None);
            }
            let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0 as _));
            Ok(Some(s?.into()))
        }
    }

    pub fn trash(files: &[PathBuf]) -> Result<()> {
        let mut from: Vec<u16> = files.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).collect();
        from.push(0);
        let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
        let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: flags.0 as u16, ..Default::default() };
        let r = unsafe { SHFileOperationW(&mut op) };
        ensure!(r == 0 && !op.fAnyOperationsAborted.as_bool(), "{} ({r:#x})", tr("Could not move it to the Recycle Bin", "ごみ箱に移せませんでした"));
        Ok(())
    }

    pub fn reveal(path: &Path) -> Result<()> {
        use std::os::windows::process::CommandExt;
        if path.is_dir() {
            std::process::Command::new("explorer").arg(path).spawn()?;
        } else {
            std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn close(_: &mut crate::state::State, tx: &mut rune::Tx) {
    tx.quit();
}
#[cfg(not(windows))]
pub fn trash(_: &[std::path::PathBuf]) -> anyhow::Result<()> {
    anyhow::bail!("{}", tr("Windows only", "Windows でだけ使えます"))
}
#[cfg(not(windows))]
pub fn reveal(_: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!("{}", tr("Windows only", "Windows でだけ使えます"))
}
#[cfg(not(windows))]
pub fn pick_folder(_: &std::path::Path) -> anyhow::Result<Option<std::path::PathBuf>> {
    Ok(None)
}
