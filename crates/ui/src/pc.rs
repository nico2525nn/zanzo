//! 前面の受け渡しなど、Windows そのものに頼むこと。

#[cfg(windows)]
pub use win::*;

/// 検査用の版か。でたらめに操作するので、画面の外のものには触らず、音も出さない。
pub const TRIAL: bool = cfg!(feature = "snap");

#[cfg(windows)]
mod win {
    use super::TRIAL;
    use crate::state::{Guest, State};
    use crate::view::PANEL;
    use crate::window as screen;
    use crate::work;
    use anyhow::{Result, ensure};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, RECT};
    use windows::Win32::Graphics::Gdi::HMONITOR;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, w};
    use zanzo_core::lang::tr;
    use zanzo_core::protocol::{Event, Request};
    use zanzo_pc::link::{Line, ask};
    use zanzo_pc::{games, window};

    pub enum Order {
        Toggle(isize),
        Close,
        Told(Event),
        /// 録画側がいなくなった。
        Lost,
    }

    static ORDERS: OnceLock<Sender<Order>> = OnceLock::new();

    /// 画面を閉じてゲームに戻る。
    pub fn close() {
        if let Some(o) = ORDERS.get() {
            o.send(Order::Close).ok();
        }
    }
    pub use screen::wake;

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
    pub fn control(first: Option<isize>, idle: Duration) {
        let (tx, rx) = channel();
        ORDERS.set(tx.clone()).ok();
        if let Some(game) = first {
            tx.send(Order::Toggle(game)).ok();
        }
        std::thread::spawn(move || {
            loop {
                watch(&tx);
                run(&rx, idle);
                // 先に抜けると伝える。返事の後に押されたキーは、新しい画面を起こす
                ask(&Request::Leave { pid: std::process::id() }).ok();
                // 行き違いで届いていたら、もう一度開く
                let missed = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(50)).ok()).find(|o| matches!(o, Order::Toggle(_)));
                let Some(o) = missed else { break };
                tx.send(o).ok();
            }
            screen::order(screen::Order::Quit);
            // 映像の後始末で止まることがあっても、居座らない
            std::thread::sleep(Duration::from_secs(2));
            std::process::exit(0);
        });
    }

    fn run(orders: &Receiver<Order>, idle: Duration) {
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
                    if show(g) {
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
                    hide(Some(g));
                    ask(&Request::Report { ok: false }).ok();
                }
                Ok(Order::Toggle(_) | Order::Close) => hide(game),
                Ok(Order::Told(e)) => {
                    work::post(move |s: &mut State| match e {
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
                    hide(None);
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
        window::process(h) == std::process::id()
    }

    fn show(game: HWND) -> bool {
        // 開くキーの修飾キーが残っていると、最初の操作が別の意味に化ける。
        // 全部のキーは見ない。IME のキーなど、押していなくても「押されている」と返るものがある
        let began = Instant::now();
        let held = |k: i32| unsafe { GetAsyncKeyState(k) } < 0;
        until(Duration::from_millis(150), || ![0x10, 0x11, 0x12, 0x5b, 0x5c].into_iter().any(held));
        let waited = began.elapsed();
        let monitor = window::monitor(game);
        let full = window::full(game);
        let guest = window::owner(game).filter(|_| window::big(game)).map(|path| Guest { name: games::call(&path, &window::title(game)), path, full });
        work::post(move |s: &mut State| {
            s.release();
            s.shown = true;
            if let Some(why) = s.unread.take() {
                s.say(why, crate::state::Tone::Bad);
            }
            work::forget_accepted();
            s.configure(zanzo_pc::paths::config());
            let guest = guest.filter(|g| !SHELL.iter().any(|x| g.path.to_ascii_lowercase().ends_with(x)));
            let found = guest.as_ref().and_then(|g| games::find(&s.config, &g.path));
            (s.guest, s.playing) = match (guest, found) {
                (Some(g), Some(name)) => (None, s.config.game(&g.path).is_none().then_some(Guest { name, ..g })),
                (g, _) => (g, None),
            };
            work::live(s);
        });
        let hwnd = screen::handle();
        let focus = || {
            let _ = unsafe { SetForegroundWindow(hwnd) };
        };
        screen::order(screen::Order::Open(panel(monitor)));
        // 初めての起動では、窓ができるまでに時間がかかる。窓が出た後は、長く待たない。
        // キーがゲームに届いたまま、視界だけをふさぐことになる
        until(Duration::from_secs(5), || unsafe { IsWindowVisible(hwnd) }.as_bool());
        focus();
        let front = || ours(unsafe { GetForegroundWindow() });
        let ok = (0..3).any(|_| until(Duration::from_millis(150), front) || { focus(); false });
        let ms = began.elapsed().as_millis();
        zanzo_pc::log("ui", &format!("opened in {ms}ms (waited {}ms for keys)", waited.as_millis()));
        ok
    }

    /// 録画の対象にしても意味がないもの。
    const SHELL: [&str; 5] = ["\\explorer.exe", "\\searchhost.exe", "\\zanzo.exe", "\\zanzo-ui.exe", "\\applicationframehost.exe"];

    fn hide(back: Option<HWND>) {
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
        screen::order(screen::Order::Hide);
        work::post(|s: &mut State| {
            s.release();
            s.shown = false;
        });
    }

    /// パネルを置く場所。その画面の中央。
    fn panel(monitor: HMONITOR) -> RECT {
        let r = window::bounds(monitor).unwrap_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 });
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        // 横に狭い画面でも、はみ出さない
        let unit = (h as f32 / 1000.0).min(w as f32 * 0.96 / PANEL.0);
        let (width, height) = ((PANEL.0 * unit).round() as i32, (PANEL.1 * unit).round() as i32);
        let (left, top) = (r.left + (w - width) / 2, r.top + (h - height) / 2);
        RECT { left, top, right: left + width, bottom: top + height }
    }

    /// フォルダーを選ぶ、Windows 標準の窓を出す。
    pub fn pick_folder(now: &Path) -> Result<Option<PathBuf>> {
        if TRIAL {
            return Ok(None);
        }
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
        ensure!(!TRIAL, "trial");
        let mut from: Vec<u16> = files.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).collect();
        from.push(0);
        let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
        let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: flags.0 as u16, ..Default::default() };
        let r = unsafe { SHFileOperationW(&mut op) };
        ensure!(r == 0 && !op.fAnyOperationsAborted.as_bool(), "{} ({r:#x})", tr("Could not move it to the Recycle Bin", "ごみ箱に移せませんでした"));
        Ok(())
    }

    pub fn reveal(path: &Path) -> Result<()> {
        ensure!(!TRIAL, "trial");
        use std::os::windows::process::CommandExt;
        if path.is_dir() {
            std::process::Command::new("explorer").arg(path).spawn()?;
        } else {
            std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()?;
        }
        Ok(())
    }
}

/// Windows の外では、自動試験をするだけ。
#[cfg(not(windows))]
mod other {
    use anyhow::{Result, bail};
    use std::path::{Path, PathBuf};
    pub fn close() {}
    pub fn wake() {}
    pub fn trash(_: &[PathBuf]) -> Result<()> {
        bail!("Windows only")
    }
    pub fn reveal(_: &Path) -> Result<()> {
        bail!("Windows only")
    }
    pub fn pick_folder(_: &Path) -> Result<Option<PathBuf>> {
        Ok(None)
    }
}
#[cfg(not(windows))]
pub use other::*;
