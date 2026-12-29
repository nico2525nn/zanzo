//! ホットキー、ゲームの検知、保存、通知領域のアイコン。

use zanzo_core::lang::tr;
use crate::audio::{Sound, Sounds};
use crate::recorder::Recorder;
use crate::{clock, log, pipe};
use anyhow::{Context, Result, bail};
use std::fs::File;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};
use zanzo_core::clip::{Clip, New};
use zanzo_core::config::{Action, Config, EQUALS, parse_hotkey};
use zanzo_core::media::Media;
use zanzo_core::protocol::{Event, Health, Request, Status};
use zanzo_core::{SECOND, Ticks, ring, tf};
use zanzo_pc::{games, paths, window};

const TRAY: u32 = WM_APP + 1;
const RELOAD: u32 = WM_APP + 2;
const FREE: u32 = WM_APP + 3;
const MENU_OPEN: usize = 1;
const MENU_SETTINGS: usize = 2;
const MENU_QUIT: usize = 3;

struct App {
    config: Config,
    recorder: Option<Recorder>,
    /// 録画をやめた後、次に試すまで待つ時刻。
    rest_until: Ticks,
    trouble: Option<String>,
    /// 設定ファイルが読めない理由。直るまで、既定の設定で動く。
    bad_config: Option<String>,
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
    /// 録画が続けられなくなっている、窓が録画よりずっと大きい、録画していない。それぞれ、続けて見た秒数。
    broken: u32,
    outgrown: u32,
    idle: u32,
    /// 最後に録っていた窓。
    last: isize,
    quitting: bool,
}

/// 名前の欄を埋めるだけの、始まりの状態。
fn fresh(config: Config, bad_config: Option<String>) -> App {
    let sounds = Arc::new(Sounds::new(config.overlay.volume));
    App {
        config,
        recorder: None,
        rest_until: 0,
        trouble: None,
        bad_config,
        bad_keys: Vec::new(),
        keys_free_until: 0,
        told: (None, 0),
        jobs: Vec::new(),
        screens: Vec::new(),
        starting: None,
        sounds,
        window: 0,
        in_game: false,
        drawn: None,
        greeted: Vec::new(),
        front: (0, 0),
        broken: 0,
        outgrown: 0,
        idle: 0,
        last: 0,
        quitting: false,
    }
}

static TASKBAR: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<Mutex<App>> = OnceLock::new();

fn app() -> MutexGuard<'static, App> {
    APP.get().expect("started").lock().unwrap_or_else(|e| e.into_inner())
}

pub fn message(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Zanzo"), MB_OK | MB_ICONWARNING) };
}

/// `again` は、落ちたので起こし直されたとき。
pub fn run(again: bool) -> Result<()> {
    let claim = match pipe::claim() {
        Ok(c) => c,
        // もう動いている。スタートメニューから開こうとしているので、画面を出す
        Err(e) => return zanzo_pc::link::ask(&Request::OpenOverlay).map(drop).map_err(|_| e),
    };
    crate::watch::begin();
    // 設定が読めなくても、録画はする。読めないファイルは、直せるようにそのまま残す
    let (config, bad) = match paths::config() {
        Ok(c) => (c, None),
        Err(e) => {
            log(&format!("settings: {e:#}"));
            (paths::default_config()?, Some(format!("{e:#}")))
        }
    };
    // 保存先のドライブが眠っていることもあるので、待たない
    let shelf = paths::shelf(&config)?;
    std::thread::spawn(move || zanzo_core::clip::recover(&shelf));
    APP.set(Mutex::new(fresh(config, bad))).ok();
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
        pipe::serve(claim, answer)?;
        std::thread::Builder::new().name("look".into()).spawn(|| {
            // ここだけが終わると、録画が始まらないまま動き続けてしまう。全体を終わらせて、見張りに起こし直してもらう
            if std::panic::catch_unwind(watch_games).is_err() {
                std::process::exit(crate::watch::PANIC as i32);
            }
        })?;
        let news = match app().bad_config.clone() {
            _ if again => Some(tr("Zanzo stopped unexpectedly and was started again. Earlier recordings are still there.", "Zanzo が落ちたので、起動し直しました。前の録画は残っています。").to_string()),
            bad => bad,
        };
        if let Some(why) = news {
            app().sounds.play(Sound::Failed);
            tray(hwnd, NIM_MODIFY, Some(&why));
        }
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
        a.quitting = true;
        (a.recorder.take(), std::mem::take(&mut a.jobs))
    };
    // 抜けたドライブなどで固まった仕事に、付き合い続けない
    let until = Instant::now() + Duration::from_secs(120);
    while jobs.iter().any(|j| !j.is_finished()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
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
            WM_HOTKEY => match Action::ALL.into_iter().find(|a| *a as usize == w.0) {
                Some(Action::Save) => save_last(),
                Some(Action::Open) => open(),
                Some(Action::Mark) => mark(),
                Some(Action::Copy) => copy_last(),
                None => {}
            },
            // エクスプローラーが起動し直すと、アイコンが消える
            m if m != 0 && m == TASKBAR.load(Relaxed) => tray(hwnd, NIM_ADD, None),
            RELOAD => keys(hwnd),
            FREE => Action::ALL.into_iter().for_each(|a| {
                UnregisterHotKey(Some(hwnd), a as i32).ok();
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
    drop(a);
    ask_keys();
}

/// ホットキーの登録し直しを頼んで、終わるのを待つ。登録は、窓を持つスレッドでしかできない。`app()` を持ったまま呼ばないこと。
fn ask_keys() {
    let hwnd = HWND(app().window as _);
    unsafe { SendMessageW(hwnd, RELOAD, None, None) };
}

/// ホットキーを登録し直す。使えないキーは知らせて、設定が変わるまで覚えておく。
fn keys(hwnd: HWND) {
    let (k, inside) = {
        let mut a = app();
        a.in_game = playing(&a);
        (a.config.keys.clone(), a.in_game)
    };
    let mut bad = Vec::new();
    for action in Action::ALL {
        let (id, text) = (action as i32, k.get(action));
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
            let key = if h.key == EQUALS { zanzo_pc::equals_key() } else { h.key };
            unsafe { RegisterHotKey(Some(hwnd), id, m, key) }?;
            // 画面を開くキー以外は、ゲームの外では使わない。取れることだけを確かめて、すぐ放す
            if action != Action::Open && !inside {
                unsafe { UnregisterHotKey(Some(hwnd), id) }.ok();
            }
            Ok(())
        });
        if let Err(e) = ok {
            log(&format!("hotkey {text}: {e:#}"));
            bad.push(text.to_string());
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

/// 前面にある、録画すべきゲームの窓。録画中の窓そのものは除く。
///
/// 間違えて始めない・移らないように、確かさで待ち時間を変える。画面いっぱいのものと、利用者が加えたものは確か。
/// 自動で見つけた窓表示のものは、起動画面や設定の窓かもしれないので、使い続けているときだけ認める。
fn candidate(a: &mut App) -> Option<(HWND, String)> {
    let front = unsafe { GetForegroundWindow() };
    let now = a.recorder.as_ref().map(|r| r.window);
    let found = Some(front).filter(|f| !f.is_invalid() && now != Some(f.0 as isize) && window::big(*f)).and_then(window::owner);
    let Some((path, name)) = found.and_then(|p| games::find(&a.config, &p).map(|n| (p, n))) else {
        a.front = (0, 0);
        return None;
    };
    a.front = (front.0 as isize, if a.front.0 == front.0 as isize { a.front.1 + 1 } else { 0 });
    // さっきまで録っていた窓なら、録り直し。間を空けない
    let sure = window::full(front) || a.config.game(&path).is_some() || a.last == front.0 as isize;
    let wait = match (sure, now) {
        (true, None) => 0,
        (true, Some(_)) => 3,
        (false, _) => 10,
    };
    (a.front.1 >= wait).then_some((front, name))
}

/// 1秒ごとに、録画するゲームが前面にあるかを見る。重いファイル操作もあるので、窓とは別のスレッドで行う。
fn watch_games() {
    while !app().quitting {
        if crate::fault("crash") {
            std::process::abort();
        }
        look();
        show_state();
        follow_game();
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn look() {
    // 前面が何のゲームかは、ファイルを読んで調べる。`app()` を取ったままだと、その間キーに応えられない。先に調べて、答えを覚えさせておく
    let (now, config) = {
        let a = app();
        (a.recorder.as_ref().map(|r| r.window), a.config.clone())
    };
    let front = unsafe { GetForegroundWindow() };
    if now != Some(front.0 as isize)
        && let Some(p) = window::owner(front)
    {
        games::find(&config, &p);
    }
    let mut a = app();
    if a.keys_free_until != 0 && clock::now() > a.keys_free_until {
        a.keys_free_until = 0;
        drop(a);
        ask_keys();
        a = app();
    }
    if a.recorder.is_some() { mind(a) } else { begin(a) }
}

/// 録画をやめる。片付けには時間がかかることがあるので、待たない。
fn retire(a: &mut App) {
    (a.broken, a.outgrown, a.idle) = (0, 0, 0);
    let old = a.recorder.take();
    a.last = old.as_ref().map_or(0, |r| r.window);
    job(a, move || drop(old));
}

/// 録れていないことを知らせ、`rest` 秒休む。
fn fail(mut a: MutexGuard<App>, why: String, rest: Ticks) {
    log(&why);
    a.rest_until = clock::now() + rest * SECOND;
    // 同じことを、何度も鳴らし続けない
    let new = a.told.0.as_ref() != Some(&why);
    a.trouble = Some(why.clone());
    if new {
        a.told = (Some(why.clone()), clock::now());
        a.sounds.play(Sound::Failed);
        let hwnd = HWND(a.window as _);
        drop(a);
        tray(hwnd, NIM_MODIFY, Some(&why));
    }
}

/// 録画中のものを見る。ゲームが終わった・壊れた・条件が変わったなら、やめる。次の回で始め直す。
fn mind(mut a: MutexGuard<App>) {
    let Some(r) = &a.recorder else { return };
    let status = r.status();
    let trouble = status.trouble.clone().or_else(|| no_mic(&status));
    let front = unsafe { GetForegroundWindow() }.0 as isize == r.window;
    let (alive, gave_up, broken, stale, small) = (r.alive(), r.gave_up(), r.broken(), !r.follows(&a.config), r.outgrown());
    if !alive || gave_up {
        retire(&mut a);
        if gave_up {
            fail(a, trouble.unwrap_or_else(|| tr("Recording stopped", "録画を止めました").into()), 60);
        }
        return;
    }
    a.broken = if broken.is_some() { a.broken + 1 } else { 0 };
    if let Some((why, _)) = broken.filter(|(_, sure)| *sure || a.broken >= 3) {
        retire(&mut a);
        return fail(a, why, 2);
    }
    // 全画面への切り替えの途中など、一瞬だけ大きいときは待つ
    a.outgrown = if small && front { a.outgrown + 1 } else { 0 };
    let why = if stale && front {
        "settings changed; starting over"
    } else if a.outgrown >= 5 {
        "the window grew; starting over"
    } else if candidate(&mut a).is_some() {
        "another game window is in front; switching to it"
    } else {
        ""
    };
    if !why.is_empty() {
        log(why);
        return retire(&mut a);
    }
    let (told, at) = &a.told;
    let quiet = clock::now() - at > 30 * SECOND;
    if trouble.is_some() && trouble != *told && quiet {
        a.told = (trouble.clone(), clock::now());
        a.sounds.play(Sound::Failed);
        let hwnd = HWND(a.window as _);
        drop(a);
        tray(hwnd, NIM_MODIFY, trouble.as_deref());
    } else if trouble.is_none() && told.is_some() && quiet {
        a.told = (None, 0);
    }
}

/// 前面にゲームがあれば、録り始める。
fn begin(mut a: MutexGuard<App>) {
    a.idle += 1;
    if a.idle.is_multiple_of(60) {
        // 遊び終わった後の録画も、期限が来たら消す
        let keep = a.config.keep();
        job(&mut a, move || zanzo_pc::buffers::sweep(keep));
    }
    if clock::now() < a.rest_until {
        return;
    }
    let Some((front, name)) = candidate(&mut a) else { return };
    let c = a.config.clone();
    // 録画先のドライブが眠っていることもある。その間も、キーや画面に応えられるようにする
    drop(a);
    let r = Recorder::start(&c, &name, front.0 as isize);
    let mut a = app();
    match r {
        Ok(r) if a.quitting => drop(r),
        Ok(r) => {
            log(&format!("recording {name}"));
            (a.recorder, a.trouble) = (Some(r), None);
            // 通知領域は隠れていることが多い。録り始めたことを、そのゲームで最初の1回だけ音で知らせる
            if !a.greeted.contains(&name) {
                a.greeted.push(name);
                a.sounds.play(Sound::Heard);
            }
        }
        Err(e) => fail(a, tf!("Not recording: {e:#}", "録画できません: {e:#}"), 30),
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
        // 内部エラーでも、黙って終わらない。保存できたと思わせてしまう
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(pressed))).unwrap_or_else(|_| Err(anyhow::anyhow!(tr("Internal error", "内部エラー"))));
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
                log(&why);
                a.sounds.play(Sound::Failed);
                quiet = Some((HWND(a.window as _), why.clone()));
                Event::Failed { why }
            }
        };
        a.screens.retain(|(f, _)| pipe::send(f, &e).is_ok());
        // 画面があれば、そちらに出る
        let quiet = quiet.filter(|_| a.screens.is_empty());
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
    let file = zanzo_pc::share::make(&l.c, &l.media, (l.from, l.to), l.c.audio.voice, &name, zanzo_pc::share::Pace::Gentle, &Default::default())?;
    zanzo_pc::share::copy(&file)?;
    if let Some(what) = l.missing {
        bail!(tf!("Copied, but the end is missing its {what}: capture had stopped", "コピーしましたが、{what}の取り込みが止まっていて、最後の部分が入っていません"));
    }
    Ok(())
}

/// `pressed` から直前の数十秒を保存する。録れていない所があれば、保存した上で失敗として返す。
fn save(pressed: Ticks) -> Result<Clip> {
    let l = last(pressed)?;
    let clip = zanzo_pc::keep(&l.c, New { media: &l.media, format: &l.format, name: l.name, from: l.from, to: l.to, voice: l.c.audio.voice, marks: &l.marks, origin: None, note: None })?;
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
    let old = |end: Option<Ticks>, slack| end.is_none_or(|t| pressed - t > slack);
    let no_video = !(state.video == Health::Good && well) && old(m.video.end(), SECOND);
    // 音は、静かでも途切れない。末尾が古ければ、不調の知らせがまだでも止まっている
    let no_sound = audio && old(m.audio.as_ref().and_then(|a| a.end()), SECOND * 3 / 2);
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
    s.trouble = s.trouble.or_else(|| a.trouble.clone()).or_else(|| a.bad_config.clone()).or_else(|| bad_keys(a)).or_else(|| mic);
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
                (a.trouble, a.bad_config, a.rest_until) = (None, None, 0);
                // 録らないことにしたゲームは、すぐやめる
                let path = a.recorder.as_ref().and_then(|r| window::owner(HWND(r.window as _)));
                if path.is_some_and(|p| games::find(&a.config, &p).is_none()) {
                    let old = a.recorder.take();
                    job(&mut a, move || drop(old));
                }
                a.keys_free_until = 0;
                drop(a);
                ask_keys();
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
