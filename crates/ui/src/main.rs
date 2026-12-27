//! 画面。必要なときだけ起き、閉じてしばらくすると終わる。録画には関わらない。

#![cfg_attr(windows, windows_subsystem = "windows")]

mod pc;
mod state;
mod stills;
mod view;
mod work;

use rune::{Key, KeyEvent, Tx, Waker};
use state::{Origin, Page, Seen, State};
use std::time::Duration;
use zanzo_core::SECOND;

fn state() -> State {
    let mut s = State::new(Default::default());
    s.configure(zanzo_pc::paths::config());
    s
}

/// 日本語の書体。一番そろっているものから。言葉の途中で書体が変わらないよう、かなと漢字で同じにする。
#[cfg(windows)]
const JAPANESE: &str = "'Noto Sans JP', 'Yu Gothic UI', Meiryo";

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
}

fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut changed = work::collect(s, tx);
    if let Some(n) = &mut s.note {
        let until = *n.until.get_or_insert(clock + n.hold);
        if clock >= until {
            s.note = None;
            changed = true;
        } else {
            tx.wake_after(Duration::from_secs_f64(until - clock));
        }
    }
    work::covers(s);
    if let Some(wait) = work::tiles(s, clock) {
        tx.wake_after(Duration::from_secs_f64(wait));
    }
    let mut now = Seen::default();
    if let (Page::Edit, Some(r)) = (s.page, &mut s.reel) {
        if r.player.is_playing() {
            let left = r.stop_at_end();
            tx.wake_after(r.frame_time(&s.moving).min(left));
        } else if r.player.is_seeking() {
            tx.wake_after(Duration::from_millis(33));
        }
        r.show_now(&s.moving);
        now.playing = r.player.is_playing();
        now.size = r.player.natural_size();
        if let rune::PlayerState::Failed(e) = r.player.state() {
            now.error = Some(e.to_string());
        }
    }
    if now != s.seen {
        s.seen = now;
        changed = true;
    }
    changed
}

fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.capturing.is_some() {
        work::capture(s, e);
        return true;
    }
    if e.key == Key::Escape {
        if s.naming.take().is_none() && !std::mem::take(&mut s.doomed) {
            pc::close(s, tx);
        }
        return true;
    }
    if work::game_key(s, e) {
        return true;
    }
    if e.is_command('c') {
        // 名前の入力中は、文字のコピーに譲る
        if s.page != Page::Edit || s.naming.is_some() {
            return false;
        }
        work::copy(s);
        return true;
    }
    if let Key::Text(t) = &e.key {
        match t.to_ascii_lowercase().as_str() {
            "1" => work::replay(s),
            "2" | "l" => work::library(s),
            "3" => s.go(Page::Settings),
            k if s.page == Page::Edit => return edit_text(s, k),
            _ => return false,
        }
        return true;
    }
    if s.page != Page::Edit {
        return false;
    }
    if e.key == Key::Enter {
        work::save(s, e.mods.shift);
        return true;
    }
    let Some(r) = &mut s.reel else { return false };
    let step = if e.mods.shift { 5 * SECOND } else { SECOND };
    match e.key {
        Key::Left => r.seek(r.now() - step, true),
        Key::Right => r.seek(r.now() + step, true),
        Key::Home => r.seek(r.from, true),
        Key::End => r.seek(r.to, true),
        _ => return false,
    }
    true
}

fn edit_text(s: &mut State, key: &str) -> bool {
    if key == "r" && s.reel.as_ref().is_none_or(|r| matches!(r.origin, Origin::Live)) {
        work::live(s);
        return true;
    }
    let Some(r) = &mut s.reel else { return false };
    match key {
        " " | "\u{3000}" => r.toggle(),
        "p" => r.play_cut(),
        "m" => r.player.set_muted(!r.player.muted()),
        "v" => work::toggle_voice(s),
        "i" => r.set_from(r.now()),
        "o" => r.set_to(r.now()),
        "," | "." => {
            r.player.pause();
            r.scrub = None;
            r.player.step(if key == "," { -1 } else { 1 });
        }
        "f" => r.fit(),
        _ => return false,
    }
    true
}

#[cfg(windows)]
fn main() {
    use rune::{App, AppSpec, WindowOptions};
    if !pc::only_one() {
        return;
    }
    let game = std::env::args().find_map(|a| a.strip_prefix("--game=")?.parse().ok());
    let state = state();
    let idle = Duration::from_secs(state.config.overlay.idle_seconds.into());
    // 不透明な普通の窓にする。再生中の動画を GPU の専用の面へ直接出せて、開くのも速い
    // （半透明にすると、最初に開くまでが 0.1秒 から 0.5秒 になった）
    let options = WindowOptions::default()
        .borderless(true)
        .always_on_top(true)
        .windows(|w| w.tool_window(true).exclude_from_capture(std::env::var_os("ZANZO_SHOW_IN_CAPTURE").is_none()));
    let spec = AppSpec { setup: Some(setup), poll: Some(poll), on_key: Some(on_key), ..AppSpec::new("Zanzo", (1280.0, 720.0), self::state, view::view) };
    let app = App::new(spec).init(move || state).on_window(pc::round).script_fallbacks([*b"Hira", *b"Kana", *b"Hani"].map(|script| (script, JAPANESE))).window_options(options).windowless().keep_running().release_gpu_when_closed();
    pc::control(app.handle(), game, idle);
    app.run();
}

/// 開発用。普通の窓で開くか、`--snap 画像.png --scene library` で画像にする。
#[cfg(not(windows))]
fn main() {
    fn settle(s: &mut State) {
        // 画像にするときは、裏の仕事が終わるのを待つ
        std::thread::sleep(Duration::from_millis(1500));
        let _ = s;
    }
    rune::run(rune::AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[
            ("edit", |s| {
                work::live(s);
                settle(s);
            }),
            ("library", |s| {
                work::library(s);
                settle(s);
            }),
            ("settings", |s| s.page = Page::Settings),
            ("clip", |s| {
                s.clips = zanzo_pc::paths::shelf(&s.config).and_then(|x| zanzo_core::clip::list(&x)).unwrap_or_default();
                if let Some(c) = s.clips.first().cloned() {
                    work::open_clip(s, c);
                }
                settle(s);
            }),
        ],
        ..rune::AppSpec::new("Zanzo", view::PANEL, state, view::view)
    });
}
