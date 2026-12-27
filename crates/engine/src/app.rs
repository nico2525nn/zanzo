//! ホットキー、ゲームの検知、保存、通知領域のアイコン。

use zanzo_core::lang::tr;
use crate::audio::{Sound, Sounds};
use crate::recorder::Recorder;
use crate::{clock, log, pipe};
use anyhow::{Context, Result, bail};
use std::fs::File;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use zanzo_core::clip::{Clip, New};
use zanzo_core::config::{Config, parse_hotkey};
use zanzo_core::media::Media;
use zanzo_core::protocol::{Event, Health, Request, Status};
use zanzo_core::{SECOND, Ticks, ring, tf};
use zanzo_pc::{games, paths};

const TRAY: u32 = WM_APP + 1;
const RELOAD: u32 = WM_APP + 2;
const FREE: u32 = WM_APP + 3;
const TICK: usize = 1;
const SAVE: i32 = 1;
const OVERLAY: i32 = 2;
const MARK: i32 = 3;
const COPY: i32 = 4;
const MENU_OPEN: usize = 1;
const MENU_SETTINGS: usize = 2;
const MENU_QUIT: usize = 3;

struct App {
    config: Config,
    recorder: Option<Recorder>,
    /// 録画をやめた後、次に試すまで待つ時刻。
    rest_until: Ticks,
    trouble: Option<String>,
    /// 使えないキー。録画の不調とは別に、直すまで出し続ける。
    bad_keys: Vec<String>,
    /// この時刻まで、キーを手放している。
    keys_free_until: Ticks,
    /// 最後に知らせた不調と、その時刻。
    told: (Option<String>, Ticks),
    /// 終わるまで Zanzo を終了させられない仕事。
    jobs: Vec<std::thread::JoinHandle<()>>,
    screens: Vec<(File, u32)>,
    /// 起こしたばかりで、まだつながっていない画面。
    starting: Option<std::process::Child>,
    sounds: Arc<Sounds>,
    window: isize,
    /// 録画中のゲームが前面にあり、その中だけのキーを取っているか。
    in_game: bool,
    /// 通知領域に出している、録画中のゲーム。
    drawn: Option<String>,
    /// 録り始めを知らせたゲーム。
    greeted: Vec<String>,
    /// 前面にある、録画していないゲームの窓と、続けて見た秒数。
    front: (isize, u32),
}

static TASKBAR: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<Mutex<App>> = OnceLock::new();

fn app() -> MutexGuard<'static, App> {
    APP.get().expect("started").lock().unwrap_or_else(|e| e.into_inner())
}

pub fn message(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Zanzo"), MB_OK | MB_ICONWARNING) };
}

pub fn run() -> Result<()> {
    let config = paths::config()?;
    if let Err(e) = pipe::serve(answer) {
        // もう動いている。スタートメニューから開こうとしているので、画面を出す
        return zanzo_pc::link::ask(&Request::OpenOverlay).map(drop).map_err(|_| e);
    }
    zanzo_core::clip::recover(&paths::shelf(&config)?);
    let sounds = Arc::new(Sounds::new(config.overlay.volume));
    APP.set(Mutex::new(App { config, recorder: None, rest_until: 0, trouble: None, bad_keys: Vec::new(), keys_free_until: 0, told: (None, 0), jobs: Vec::new(), screens: Vec::new(), starting: None, sounds, window: 0, in_game: false, drawn: None, greeted: Vec::new(), front: (0, 0) })).ok();
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: w!("ZanzoEngine"), ..Default::default() };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(), w!("ZanzoEngine"), w!("Zanzo"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(instance.into()), None,
        )?;
        app().window = hwnd.0 as isize;
        TASKBAR.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        tray(hwnd, NIM_ADD, None);
        keys(hwnd);
        SetTimer(Some(hwnd), TICK, 1000, None);
        look();
        show_state();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        tray(hwnd, NIM_DELETE, None);
    }
    finish();
    Ok(())
}

/// 受け付けた保存と、書きかけの録画を終わらせる。
fn finish() {
    let (recorder, jobs) = {
        let mut a = app();
        (a.recorder.take(), std::mem::take(&mut a.jobs))
    };
    for j in jobs {
        j.join().ok();
    }
    drop(recorder);
}

fn job(a: &mut App, f: impl FnOnce() + Send + 'static) {
    a.jobs.retain(|j| !j.is_finished());
    a.jobs.push(std::thread::spawn(f));
}

unsafe extern "system" fn procedure(hwnd: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_HOTKEY => match w.0 as i32 {
                SAVE => save_last(),
                OVERLAY => open(),
                MARK => mark(),
                COPY => copy_last(),
                _ => {}
            },
            WM_TIMER => {
                look();
                show_state();
                follow_game();
            }
            // エクスプローラーが起動し直すと、アイコンが消える
            m if m != 0 && m == TASKBAR.load(Relaxed) => tray(hwnd, NIM_ADD, None),
            RELOAD => keys(hwnd),
            FREE => [SAVE, OVERLAY, MARK, COPY].into_iter().for_each(|id| {
                UnregisterHotKey(Some(hwnd), id).ok();
            }),
            TRAY if l.0 as u32 == WM_LBUTTONUP => open(),
            TRAY if l.0 as u32 == WM_RBUTTONUP => menu(hwnd),
            WM_DESTROY => PostQuitMessage(0),
            // 終了が取り消されることもある。本当に終わるときは、戻った時点で落とされるので先に片付ける
            WM_ENDSESSION if w.0 != 0 => finish(),
            _ => return DefWindowProcW(hwnd, m, w, l),
        }
    }
    LRESULT(0)
}

/// ホットキーを登録し直す。使えないキーは知らせて、設定が変わるまで覚えておく。
/// 録画中のゲームが前面にあるか。
fn playing(a: &App) -> bool {
    a.recorder.as_ref().is_some_and(|r| r.window == unsafe { GetForegroundWindow() }.0 as isize)
}

/// ゲームの中だけのキーを、ゲームに入ったときに取り、出たら放す。
fn follow_game() {
    let mut a = app();
    let now = playing(&a);
    if a.keys_free_until != 0 || std::mem::replace(&mut a.in_game, now) == now {
        return;
    }
    let hwnd = HWND(a.window as _);
    drop(a);
    keys(hwnd);
}

fn keys(hwnd: HWND) {
    let (k, inside) = {
        let mut a = app();
        a.in_game = playing(&a);
        (a.config.keys.clone(), a.in_game)
    };
    let mut bad = Vec::new();
    for (id, text) in [(SAVE, &k.save_last), (OVERLAY, &k.overlay), (MARK, &k.mark), (COPY, &k.copy_last)] {
        unsafe { UnregisterHotKey(Some(hwnd), id) }.ok();
        if text.trim().is_empty() {
            continue;
        }
        let ok = parse_hotkey(text).and_then(|h| {
            let mut m = MOD_NOREPEAT;
            for (on, f) in [(h.ctrl, MOD_CONTROL), (h.alt, MOD_ALT), (h.shift, MOD_SHIFT), (h.win, MOD_WIN)] {
                if on {
                    m |= f;
                }
            }
            let key = if text.trim().ends_with('=') { zanzo_pc::equals_key() } else { h.key };
            unsafe { RegisterHotKey(Some(hwnd), id, m, key) }?;
            // 画面を開くキー以外は、ゲームの外では使わない。取れることだけを確かめて、すぐ放す
            if id != OVERLAY && !inside {
                unsafe { UnregisterHotKey(Some(hwnd), id) }.ok();
            }
            Ok(())
        });
        if let Err(e) = ok {
            log(&format!("hotkey {text}: {e:#}"));
            bad.push(text.clone());
        }
    }
    let new = !bad.is_empty() && bad != app().bad_keys;
    // 通知はエクスプローラー次第で遅れる。鍵を放してから出す
    let why = {
        let mut a = app();
        a.bad_keys = bad;
        bad_keys(&a).filter(|_| new)
    };
    if let Some(why) = why {
        tray(hwnd, NIM_MODIFY, Some(&why));
    }
}

/// マイクを録るはずなのに、録れていない。元の録画には差し支えない。
fn no_mic(s: &Status) -> Option<String> {
    (s.mic == Health::Restarting).then(|| tr("The microphone is not being recorded", "マイクの音が入っていません").into())
}

fn bad_keys(a: &App) -> Option<String> {
    let k = a.bad_keys.iter().map(|k| zanzo_pc::key_label(k)).collect::<Vec<_>>().join(", ");
    (!k.is_empty()).then(|| tf!("{k} is used by another app. Change it in Settings.", "{k} は他のアプリが使っています。設定で変えてください。"))
}

fn copy(to: &mut [u16], s: &str) {
    let n = to.len() - 1;
    for (d, c) in to.iter_mut().zip(s.encode_utf16().take(n).chain([0])) {
        *d = c;
    }
}

/// 録画を始めた・やめたときに、通知領域のアイコンを変える。
fn show_state() {
    let (hwnd, game) = {
        let mut a = app();
        let game = a.recorder.as_ref().map(|r| r.game.clone());
        if a.drawn == game {
            return;
        }
        a.drawn.clone_from(&game);
        (HWND(a.window as _), game)
    };
    *DRAWN.lock().unwrap_or_else(|e| e.into_inner()) = game;
    tray(hwnd, NIM_MODIFY, None);
}
/// アイコンで見せている、録画中のゲーム。
static DRAWN: Mutex<Option<String>> = Mutex::new(None);

fn tray(hwnd: HWND, what: NOTIFY_ICON_MESSAGE, balloon: Option<&str>) {
    let game = DRAWN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut d = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = TRAY;
    d.hIcon = unsafe { GetModuleHandleW(None).and_then(|m| LoadIconW(Some(m.into()), PCWSTR(if game.is_some() { 2 } else { 1 } as _))) }.unwrap_or_default();
    copy(&mut d.szTip, &game.map_or_else(|| tr("Zanzo: not recording", "Zanzo: 録画していません").into(), |g| tf!("Zanzo: recording {g}", "Zanzo: {g} を録画中")));
    if let Some(b) = balloon {
        d.uFlags |= NIF_INFO;
        copy(&mut d.szInfoTitle, "Zanzo");
        copy(&mut d.szInfo, b);
        d.dwInfoFlags = NIIF_WARNING;
    }
    let _ = unsafe { Shell_NotifyIconW(what, &d) };
}

fn menu(hwnd: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        AppendMenuW(m, MF_STRING, MENU_OPEN, &HSTRING::from(tr("Open", "開く"))).ok();
        AppendMenuW(m, MF_STRING, MENU_SETTINGS, &HSTRING::from(tr("Open settings file", "設定ファイルを開く"))).ok();
        AppendMenuW(m, MF_SEPARATOR, 0, None).ok();
        AppendMenuW(m, MF_STRING, MENU_QUIT, &HSTRING::from(tr("Quit", "終了"))).ok();
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok();
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hwnd, None).0 as usize;
        DestroyMenu(m).ok();
        match picked {
            MENU_OPEN => open(),
            MENU_SETTINGS => {
                if let Ok(p) = paths::config_file() {
                    ShellExecuteW(None, w!("open"), &HSTRING::from(p.as_path()), None, None, SW_SHOWNORMAL);
                }
            }
            MENU_QUIT => {
                DestroyWindow(hwnd).ok();
            }
            _ => {}
        }
    }
}

/// 窓を持つプロセスの実行ファイルの場所。ゲームの中は見ない。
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

/// 前面にある、録画すべきゲームの窓。録画中の窓そのものは除く。
///
/// 間違えて始めない・移らないように、確かさで待ち時間を変える。画面いっぱいのものと、利用者が加えたものは確か。
/// 自動で見つけた窓表示のものは、起動画面や設定の窓かもしれないので、使い続けているときだけ認める。
fn candidate(a: &mut App) -> Option<(HWND, String)> {
    let front = unsafe { GetForegroundWindow() };
    let now = a.recorder.as_ref().map(|r| r.window);
    let found = Some(front).filter(|f| !f.is_invalid() && now != Some(f.0 as isize) && big(*f)).and_then(owner);
    let Some((path, name)) = found.and_then(|p| games::find(&a.config, &p).map(|n| (p, n))) else {
        a.front = (0, 0);
        return None;
    };
    a.front = (front.0 as isize, if a.front.0 == front.0 as isize { a.front.1 + 1 } else { 0 });
    let sure = full(front) || a.config.game(&path).is_some();
    let wait = match (sure, now) {
        (true, None) => 0,
        (true, Some(_)) => 3,
        (false, _) => 10,
    };
    (a.front.1 >= wait).then_some((front, name))
}

/// 画面いっぱいに出ているか。
fn full(w: HWND) -> bool {
    let (mut r, mut m) = (Default::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
    let known = unsafe { GetWindowRect(w, &mut r).is_ok() && GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() };
    let s = m.rcMonitor;
    known && r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
}

/// 起動中の小さな窓（スプラッシュ）は録らない。
fn big(w: HWND) -> bool {
    let mut size = Default::default();
    unsafe { GetClientRect(w, &mut size) }.is_ok() && size.right >= 640 && size.bottom >= 360
}

/// 1秒ごとに、録画するゲームが前面にあるかを見る。
fn look() {
    let mut a = app();
    if a.keys_free_until != 0 && clock::now() > a.keys_free_until {
        a.keys_free_until = 0;
        let hwnd = HWND(a.window as _);
        drop(a);
        keys(hwnd);
        a = app();
    }
    if let Some(r) = &a.recorder {
        let now = r.status();
        let now = now.trouble.clone().or_else(|| no_mic(&now));
        if r.alive() && !r.gave_up() {
            let renew = !r.follows(&a.config) && unsafe { GetForegroundWindow() }.0 as isize == r.window;
            if renew || candidate(&mut a).is_some() {
                log(if renew { "settings changed; starting over" } else { "another game window is in front; switching to it" });
                let old = a.recorder.take();
                job(&mut a, move || drop(old));
                return;
            }
            let (told, at) = &a.told;
            if now.is_some() && now != *told && clock::now() - at > 30 * SECOND {
                a.told = (now.clone(), clock::now());
                a.sounds.play(Sound::Failed);
                let hwnd = HWND(a.window as _);
                drop(a);
                tray(hwnd, NIM_MODIFY, now.as_deref());
            } else if now.is_none() && told.is_some() && clock::now() - at > 30 * SECOND {
                a.told = (None, 0);
            }
            return;
        }
        let gave_up = r.gave_up();
        let old = a.recorder.take();
        // 片付けには時間がかかることがある。ホットキーを止めないよう、ここでは待たない
        job(&mut a, move || drop(old));
        if gave_up {
            let why = now.unwrap_or_else(|| tr("Recording stopped", "録画を止めました").into());
            a.trouble = Some(why.clone());
            a.rest_until = clock::now() + 60 * SECOND;
            a.sounds.play(Sound::Failed);
            let hwnd = HWND(a.window as _);
            drop(a);
            tray(hwnd, NIM_MODIFY, Some(&why));
        }
        return;
    }
    if clock::now() < a.rest_until {
        return;
    }
    let Some((front, name)) = candidate(&mut a) else { return };
    match Recorder::start(&a.config, &name, front.0 as isize) {
        Ok(r) => {
            log(&format!("recording {name}"));
            (a.recorder, a.trouble) = (Some(r), None);
            // 通知領域は隠れていることが多い。録り始めたことを、そのゲームで最初の1回だけ音で知らせる
            if !a.greeted.contains(&name) {
                a.greeted.push(name);
                a.sounds.play(Sound::Heard);
            }
        }
        Err(e) => {
            log(&format!("cannot record: {e:#}"));
            let why = tf!("Not recording: {e:#}", "録画できません: {e:#}");
            a.trouble = Some(why.clone());
            a.rest_until = clock::now() + 30 * SECOND;
            // 同じことを、30秒ごとに鳴らし続けない
            if a.told.0.as_ref() != Some(&why) {
                a.told = (Some(why.clone()), clock::now());
                a.sounds.play(Sound::Failed);
                let hwnd = HWND(a.window as _);
                drop(a);
                tray(hwnd, NIM_MODIFY, Some(&why));
            }
        }
    }
}

fn mark() {
    let a = app();
    let ok = a.recorder.as_ref().is_some_and(|r| ring::mark(&r.dir, r.session, clock::now()).is_ok());
    a.sounds.play(if ok { Sound::Heard } else { Sound::Failed });
}

/// オーバーレイを開閉する。画面のプロセスは、必要になってから起こす。
fn open() {
    let mut a = app();
    let game = unsafe { GetForegroundWindow() }.0 as isize;
    let mut told = false;
    a.screens.retain(|(f, pid)| {
        // 前面に出る権利を渡してから知らせる
        unsafe { AllowSetForegroundWindow(*pid) }.ok();
        let ok = pipe::send(f, &Event::Toggle { game }).is_ok();
        told |= ok;
        ok
    });
    if told {
        return;
    }
    // 起動中にもう一度押された。2つ目を起こすと、前面に出る権利がそちらへ移ってしまう
    if let Some(c) = &mut a.starting
        && c.try_wait().is_ok_and(|s| s.is_none())
    {
        unsafe { AllowSetForegroundWindow(c.id()) }.ok();
        return;
    }
    let started = std::env::current_exe()
        .map(|p| p.with_file_name("zanzo-ui.exe"))
        .and_then(|p| std::process::Command::new(p).arg(format!("--game={game}")).spawn());
    match started {
        Ok(c) => {
            unsafe { AllowSetForegroundWindow(c.id()) }.ok();
            a.starting = Some(c);
        }
        Err(e) => {
            log(&format!("cannot open the screen: {e}"));
            a.sounds.play(Sound::Failed);
        }
    }
}

fn save_last() {
    hurry(|t| save(t).map(|c| Event::Saved { id: c.id.clone(), file: c.path().display().to_string() }));
}
fn copy_last() {
    hurry(|t| copy_now(t).map(|()| Event::Ok));
}

/// キーを押した瞬間の時刻で仕事をし、結果を音と画面で知らせる。
fn hurry(work: impl FnOnce(Ticks) -> Result<Event> + Send + 'static) {
    let mut a = app();
    a.sounds.play(Sound::Heard);
    let pressed = clock::now();
    job(&mut a, move || {
        let r = work(pressed);
        let mut quiet = None;
        let mut a = app();
        let e = match r {
            Ok(e) => {
                a.sounds.play(Sound::Done);
                a.trouble = None;
                e
            }
            Err(e) => {
                let why = format!("{e:#}");
                log(&format!("{why}"));
                a.sounds.play(Sound::Failed);
                let hwnd = HWND(a.window as _);
                quiet = a.screens.is_empty().then(|| (hwnd, why.clone()));
                Event::Failed { why }
            }
        };
        a.screens.retain(|(f, _)| pipe::send(f, &e).is_ok());
        drop(a);
        if let Some((hwnd, why)) = quiet {
            tray(hwnd, NIM_MODIFY, Some(&why));
        }
    });
}

/// 直前の数十秒。
struct Last {
    c: Config,
    /// 余白も含む。
    media: Media,
    format: ring::Format,
    from: Ticks,
    to: Ticks,
    name: String,
    marks: Vec<Ticks>,
    /// 最後の部分に入っていないもの。
    missing: Option<&'static str>,
}

/// 保存しないで、上限に収まる大きさにしてコピーする。
fn copy_now(pressed: Ticks) -> Result<()> {
    let l = last(pressed)?;
    let name = format!("{} {}", l.format.game, l.name);
    let file = zanzo_pc::share::make(&l.c, &l.media, (l.from, l.to), l.c.audio.voice, &name)?;
    zanzo_pc::share::copy(&file)?;
    if let Some(what) = l.missing {
        bail!(tf!("Copied, but the end is missing its {what}: capture had stopped", "コピーしましたが、{what}の取り込みが止まっていて、最後の部分が入っていません"));
    }
    Ok(())
}

/// `pressed` から直前の数十秒を保存する。録れていない所があれば、保存した上で失敗として返す。
fn save(pressed: Ticks) -> Result<Clip> {
    let l = last(pressed)?;
    let clip = Clip::create(&paths::shelf(&l.c)?, New { media: &l.media, format: &l.format, name: l.name, from: l.from, to: l.to, voice: l.c.audio.voice, marks: &l.marks, origin: None, note: None })?;
    if let Err(e) = zanzo_pc::after_save(&l.c, &clip.path()) {
        log(&format!("{e:#}"));
    }
    if let Some(what) = l.missing {
        bail!(tf!("Saved, but the end is missing its {what}: capture had stopped", "保存しましたが、{what}の取り込みが止まっていて、最後の部分が入っていません"));
    }
    Ok(clip)
}

fn last(pressed: Ticks) -> Result<Last> {
    let (c, dir, session, audio, state, flushing) = {
        let a = app();
        let r = a.recorder.as_ref().context(tr("Zanzo is not recording", "録画していません"))?;
        (a.config.clone(), r.dir.clone(), r.session, r.audio, r.status(), r.flush()?)
    };
    flushing.wait()?;
    let last = Ticks::from(c.last_seconds) * SECOND;
    let margin = Ticks::from(c.margin_seconds) * SECOND;
    let (mut m, f) = ring::snapshot_of(&dir, session, last + margin + SECOND)?;
    // 正常なのに新しいコマがないなら、絵が止まっているだけ。最後の絵を今まで見せる
    // 不調が出ている間は、動いているように見えても信じない
    let well = state.trouble.is_none();
    let missing = |good: bool, end: Option<Ticks>| !(good && well) && end.is_none_or(|t| pressed - t > SECOND);
    let no_video = missing(state.video == Health::Good, m.video.end());
    // 音は、静かでも途切れない。末尾が古ければ、不調の知らせがまだでも止まっている
    let no_sound = audio && m.audio.as_ref().and_then(|a| a.end()).map_or(!(state.audio == Health::Good && well), |t| pressed - t > SECOND * 3 / 2);
    if !no_video {
        m.hold(pressed);
    }
    let to = m.end.min(pressed);
    if to <= m.start {
        bail!("{}", tr("Nothing recorded yet", "まだ録画が貯まっていません"));
    }
    let from = (to - last).max(m.start);
    let m = m.slice(from - margin, m.end)?;
    let marks = ring::marks(&dir, session);
    let name = zanzo_pc::stamp(f.epoch_ms + to / 10_000);
    let missing = if no_video { Some(tr("video", "映像")) } else { no_sound.then(|| tr("audio", "音")) };
    Ok(Last { c, media: m, format: f, from, to, name, marks, missing })
}

fn status(a: &App) -> Status {
    let mut s = a.recorder.as_ref().map(Recorder::status).unwrap_or_default();
    let mic = no_mic(&s);
    s.trouble = s.trouble.or_else(|| a.trouble.clone()).or_else(|| bad_keys(a)).or_else(|| mic);
    s
}

fn answer(r: Request, from: &File) -> Option<Event> {
    let result = (|| -> Result<Option<Event>> {
        let mut a = app();
        Ok(Some(match r {
            Request::Watch { pid } => {
                a.screens.push((from.try_clone()?, pid));
                a.starting = None;
                return Ok(None);
            }
            Request::Status => Event::Status(status(&a)),
            Request::Flush => {
                let flushing = a.recorder.as_ref().context(tr("Not recording", "録画していません"))?.flush()?;
                drop(a);
                flushing.wait()?;
                Event::Flushed
            }
            Request::SaveLast => {
                drop(a);
                let c = save(clock::now())?;
                Event::Saved { id: c.id.clone(), file: c.path().display().to_string() }
            }
            Request::CopyLast => {
                drop(a);
                copy_now(clock::now())?;
                Event::Ok
            }
            Request::Mark => {
                drop(a);
                mark();
                Event::Ok
            }
            Request::OpenOverlay => {
                drop(a);
                open();
                Event::Ok
            }
            Request::Reload => {
                let c = paths::config()?;
                a.sounds = Arc::new(Sounds::new(c.overlay.volume));
                // 画質や音が変わったら、ゲームに戻ったときに録り直す（look）。前の分は残る
                a.config = c;
                a.trouble = None;
                // 録らないことにしたゲームは、すぐやめる
                let path = a.recorder.as_ref().and_then(|r| owner(HWND(r.window as _)));
                if path.is_some_and(|p| games::find(&a.config, &p).is_none()) {
                    let old = a.recorder.take();
                    job(&mut a, move || drop(old));
                }
                a.keys_free_until = 0;
                let h = HWND(a.window as _);
                drop(a);
                // 登録は窓を持つスレッドでしかできないので、頼んで待つ
                unsafe { SendMessageW(h, RELOAD, None, None) };
                Event::Reloaded { bad_keys: app().bad_keys.clone() }
            }
            Request::ReleaseKeys => {
                a.keys_free_until = clock::now() + 60 * SECOND;
                let h = HWND(a.window as _);
                drop(a);
                unsafe { SendMessageW(h, FREE, None, None) };
                Event::Ok
            }
            Request::Report { ok } => {
                a.sounds.play(if ok { Sound::Done } else { Sound::Failed });
                Event::Ok
            }
            Request::Leave { pid } => {
                a.screens.retain(|s| s.1 != pid);
                Event::Ok
            }
            Request::Quit => {
                unsafe { PostMessageW(Some(HWND(a.window as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }?;
                Event::Ok
            }
        }))
    })();
    result.unwrap_or_else(|e| Some(Event::Failed { why: format!("{e:#}") }))
}
