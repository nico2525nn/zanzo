//! 画面。必要なときだけ起き、閉じてしばらくすると終わる。録画には関わらない。

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod access;
#[cfg(windows)]
mod gpu;
mod keys;
mod pc;
mod player;
mod scene;
#[cfg(all(windows, feature = "snap"))]
mod snap;
mod state;
mod stills;
mod view;
#[cfg(windows)]
mod window;
mod work;

use keys::{Key, Press};
use state::{Origin, Page, State, Tone};
use zanzo_core::SECOND;
use zanzo_core::lang::tr;

/// 時間が来たことを行い、次に起きるまでの秒数を返す。
fn poll(s: &mut State, clock: f64) -> f64 {
    let mut wait = f64::INFINITY;
    if let Some(n) = &mut s.note {
        let until = *n.until.get_or_insert(clock + n.hold);
        if clock >= until {
            s.note = None;
        } else {
            wait = until - clock;
        }
    }
    if let Some(t) = work::tiles(s, clock) {
        wait = wait.min(t);
    }
    if let Some(r) = &mut s.reel {
        r.player.tick();
        if r.player.is_playing() {
            let left = r.stop_at_end();
            wait = wait.min(r.frame_time(view::FILM.w).min(left).as_secs_f64());
        }
        if r.glide(clock) {
            wait = 0.0;
        }
    }
    if s.copying.is_some() || s.saving.is_some() {
        wait = wait.min(0.1);
    }
    wait
}

fn on_key(s: &mut State, p: &Press) {
    // 上に出ているものがあれば、それを閉じるだけ
    if s.menu.take().is_some() | s.facts.take().is_some() {
        return;
    }
    if p.key == Key::Escape {
        // 長めに押したら閉じてしまう、ということがないようにする
        if !p.again && s.deleting.take().is_none() {
            pc::close();
        }
        return;
    }
    // 「消しますか？」と聞いている間に、Enter で保存が動くようなことがないようにする
    if s.deleting.is_some() {
        return;
    }
    // 押しっぱなしで続けてよいのは、動かすキーだけ
    let moves = matches!(p.key, Key::Left | Key::Right | Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Char(',' | '.'));
    if p.again && !moves || work::game_key(s, p) {
        return;
    }
    if (p.key, p.ctrl, p.alt) == (Key::Char('c'), true, false) {
        if s.page == Page::Edit {
            work::copy(s, !p.shift);
        }
        return;
    }
    match p.plain() {
        Some('1') => return work::replay(s),
        Some('2' | 'l') => return work::library(s),
        Some('3') => return s.go(Page::Settings),
        _ => {}
    }
    if s.page != Page::Edit {
        let list = if s.page == Page::Settings { &mut s.settings } else { &mut s.library };
        let page = list.seen * 0.9;
        return match p.key {
            Key::Up => list.by(-90.0),
            Key::Down => list.by(90.0),
            Key::PageUp => list.by(-page),
            Key::PageDown => list.by(page),
            Key::Home => list.by(f32::MIN / 2.0),
            Key::End => list.by(f32::MAX / 2.0),
            _ => {}
        };
    }
    if let Some(c) = p.plain() {
        return edit(s, c);
    }
    if p.key == Key::Enter {
        return work::save(s, p.shift);
    }
    let Some(r) = &mut s.reel else { return };
    let step = if p.shift { 5 * SECOND } else { SECOND };
    match p.key {
        Key::Left => r.skip(-step),
        Key::Right => r.skip(step),
        Key::Home => r.to_start(),
        Key::End => r.to_end(),
        _ => {}
    }
}

fn edit(s: &mut State, key: char) {
    if key == 'r' && s.reel.as_ref().is_none_or(|r| matches!(r.origin, Origin::Live)) {
        // 連打しても、同じ読み込みを重ねない
        if !s.loading {
            work::live(s);
        }
        return;
    }
    let Some(r) = &mut s.reel else { return };
    match key {
        ' ' => r.toggle(),
        'p' => r.play_cut(),
        'm' => {
            let on = !r.player.muted();
            r.player.set_muted(on);
            // うっかり押すと、音が出ない理由が分からない
            s.say(if on { tr("Sound off (M)", "音を消しました（M で戻す）") } else { tr("Sound on", "音を出します") }, Tone::Good);
        }
        'v' => work::toggle_voice(s),
        'i' => r.start_here(),
        'o' => r.end_here(),
        ',' | '.' => r.nudge(key == '.'),
        'f' => r.flip(),
        _ => {}
    }
}

#[cfg(windows)]
fn main() {
    use std::time::Duration;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoIncrementMTAUsage, CoInitializeEx};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).ok();
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok();
        // 裏の仕事をするスレッドは、何もしなくても部品を使える
        CoIncrementMTAUsage().ok();
    }
    #[cfg(feature = "snap")]
    if snap::asked() {
        return;
    }
    if !pc::only_one() {
        return;
    }
    // 装置を作るのが一番かかる。窓や設定の用意と、同時に進める
    gpu::warm();
    std::thread::spawn(player::warm);
    let game = std::env::args().find_map(|a| a.strip_prefix("--game=")?.parse().ok());
    let mut s = State::new(Default::default());
    s.configure(zanzo_pc::paths::config());
    let idle = Duration::from_secs(s.config.overlay.idle_seconds.into());
    let r = window::create().and_then(|w| {
        pc::control(game, idle);
        window::run(w, s)
    });
    if let Err(e) = r {
        zanzo_pc::log("ui", &format!("{e:#}"));
    }
    std::process::exit(0);
}

#[cfg(not(windows))]
fn main() {
    println!("Windows only");
}
