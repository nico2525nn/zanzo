//! 開発用。窓を出さずに、画面を画像にする。
//!
//! `zanzo-ui.exe --snap 画像.bmp --scene library [--scale 1.5] [--hover キー] [--scroll 300]`

use crate::gpu::{self, Brush, Canvas, Fonts};
use crate::scene::{Motion, Shape, Ui};
use crate::state::{Page, Reel, State};
use crate::{stills, view, window, work};
use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP};
use zanzo_core::SECOND;

pub fn asked() -> bool {
    let args: Vec<String> = std::env::args().collect();
    let get = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let Some(out) = get("--snap") else { return false };
    let number = |name: &str| get(name).and_then(|v| v.parse::<f32>().ok());
    if let Err(e) = snap(&out, &get("--scene").unwrap_or_default(), number("--scale").unwrap_or(1.5), get("--hover"), number("--scroll")) {
        std::fs::write(format!("{out}.txt"), format!("{e:#}")).ok();
    }
    true
}

/// 普段のクリップや設定に触らないよう、試験用の置き場所があるときだけ動かす。
fn ensure_apart() -> Result<()> {
    anyhow::ensure!(std::env::var_os("ZANZO_HOME").is_some(), "ZANZO_HOME is not set");
    Ok(())
}

fn snap(out: &str, scene: &str, scale: f32, hover: Option<String>, scroll: Option<f32>) -> Result<()> {
    ensure_apart()?;
    if scene == "drill" {
        return drill(out, scale);
    }
    let mut s = State::new(Default::default());
    s.shown = true;
    s.configure(zanzo_pc::paths::config());
    match scene {
        // 画像に写すクリップを、録画から作る
        "seed" => return seed(&s.config),
        "strip" => return strip(s, out),
        "library" => work::library(&mut s),
        "settings" => s.go(Page::Settings),
        "clip" => {
            let c = zanzo_core::clip::list(&zanzo_pc::paths::shelf(&s.config)?)?.into_iter().next().context("no clips")?;
            work::open_clip(&mut s, c);
        }
        "facts" => {
            let c = zanzo_core::clip::list(&zanzo_pc::paths::shelf(&s.config)?)?.into_iter().next().context("no clips")?;
            work::open_clip(&mut s, c.clone());
            work::facts(&mut s, c);
        }
        "menu" => {
            work::live(&mut s);
            s.menu = Some(crate::state::Menu::Copy);
        }
        "tiles" => {
            work::library(&mut s);
            let c = zanzo_core::clip::list(&zanzo_pc::paths::shelf(&s.config)?)?.into_iter().nth(1).context("no clips")?;
            s.menu = Some(crate::state::Menu::Clip(c.id, [420.0, 220.0]));
        }
        "note" => {
            s.say("Copied, 18.2 MB. Paste it anywhere.", crate::state::Tone::Good);
            work::live(&mut s);
        }
        _ => work::live(&mut s),
    }
    let (fonts, mut motion) = (Fonts::new()?, Motion::default());
    let began = Instant::now();
    // 裏の仕事が終わるまで、普段と同じように回す
    let (items, above, video) = loop {
        work::collect(&mut s);
        let clock = began.elapsed().as_secs_f64();
        crate::poll(&mut s, clock);
        // 映像の出る先を決めないと、再生部品は最初の絵を出さない
        if let Some(h) = s.reel.as_ref().filter(|r| r.player.is_ready()).and_then(|r| r.player.surface()) {
            unsafe { windows::Win32::Foundation::CloseHandle(h) }.ok();
        }
        if let Some(y) = scroll {
            s.library.jump(y);
            s.settings.jump(y);
        }
        // 両方のつまみが、見えている範囲の外にあるとき
        if scene == "close"
            && let Some(r) = s.reel.as_mut().filter(|r| r.view.1 - r.view.0 > 20 * SECOND)
        {
            r.zoom(view::FILM.w * 0.85, view::FILM.w, 0.05);
        }
        let mut ui = Ui::new(&fonts, &mut motion, clock);
        ui.hover = hover.as_deref();
        window::scene(&mut s, &mut ui, true);
        let made = (ui.items, ui.above, ui.video);
        work::covers(&mut s);
        let ready = s.reel.as_ref().is_none_or(|r| r.player.is_shown());
        if clock > 1.0 && ready && !work::active() || clock > 15.0 {
            break made;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut items = items;
    // 映像は別の面に出るので、同じ所の絵を代わりに置く
    if let (Some(at), Some(r)) = (video, &s.reel)
        && let Some(p) = stills::one(&r.media, r.now(), 1920)
        && let Some(i) = items.iter().position(|i| matches!(i.shape, Shape::Box { .. }) && i.at.w == view::PANEL.0 && i.at.y > 0.0)
    {
        items.insert(i + 1, crate::scene::Item { at, ink: crate::scene::Color(0, 1.0), shape: Shape::Picture { picture: p, radius: 0.0 }, clip: None });
    }
    let (w, h) = ((view::PANEL.0 * scale) as u32, (view::PANEL.1 * scale) as u32);
    let data = unsafe {
        let brush = Brush::new()?;
        let c = brush.on(&gpu::shared()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let format = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
        let make = |o| {
            let how = D2D1_BITMAP_PROPERTIES1 { pixelFormat: format, dpiX: 96.0, dpiY: 96.0, bitmapOptions: o, ..Default::default() };
            c.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &how)
        };
        let target = make(D2D1_BITMAP_OPTIONS_TARGET)?;
        c.SetTarget(&target);
        c.BeginDraw();
        let all = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let to = |clear| Canvas { context: c.clone(), part: all, offset: (0.0, 0.0), clear };
        brush.draw(&fonts, &items, scale, &to(Some(D2D1_COLOR_F { a: 1.0, ..Default::default() })))?;
        // 手前の分は、消さずに重ねる
        brush.draw(&fonts, &above, scale, &to(None))?;
        c.EndDraw(None, None)?;
        let read = make(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)?;
        read.CopyFromBitmap(None, &target, None)?;
        let m = read.Map(D2D1_MAP_OPTIONS_READ)?;
        let data: Vec<u8> = (0..h as usize).flat_map(|y| std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), w as usize * 4)).copied().collect();
        read.Unmap()?;
        data
    };
    let mut file = b"BM".to_vec();
    file.extend((54 + data.len() as u32).to_le_bytes());
    file.extend([0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0]);
    file.extend(w.to_le_bytes());
    // 高さが負なら、上から順に並ぶ
    file.extend((-(h as i32)).to_le_bytes());
    file.extend([1, 0, 32, 0]);
    file.extend([0; 24]);
    file.extend(data);
    Ok(std::fs::write(out, file)?)
}

fn seed(c: &zanzo_core::config::Config) -> Result<()> {
    use zanzo_core::{clip::New, ring};
    let (m, format) = ring::snapshot(&c.buffer, c.keep())?;
    for n in 0..14 {
        let from = m.start + (n * 7 + 3) * SECOND;
        let to = from + (n % 4 * 6 + 5) * SECOND;
        let mut format = format.clone();
        // 日付ごとの見出しも確かめる
        format.epoch_ms -= n / 4 * 86_400_000;
        let part = m.slice(from - 3 * SECOND, to + 3 * SECOND)?;
        zanzo_pc::keep(c, New { media: &part, format: &format, name: zanzo_pc::stamp(format.epoch_ms + to / 10_000), from, to, voice: false, marks: &[], origin: None, note: None })?;
    }
    Ok(())
}

/// 帯の絵が、操作からどれだけで並ぶかを測る。`ZANZO_HOME` の設定にある録画を読むだけ。
fn strip(mut s: State, out: &str) -> Result<()> {
    use crate::state::Grab;
    let full = |r: &Reel| r.aim() == r.view && r.tile_times().all(|t| r.has_tile(t));
    let part = |r: &Reel| {
        let all: Vec<bool> = r.tile_times().map(|t| r.has_tile(t)).collect();
        all.iter().filter(|x| **x).count() as f64 / all.len().max(1) as f64
    };
    let began = Instant::now();
    let turn = |s: &mut State| {
        work::collect(s);
        crate::poll(s, began.elapsed().as_secs_f64());
        if let Some(h) = s.reel.as_ref().filter(|r| r.player.is_ready()).and_then(|r| r.player.surface()) {
            unsafe { windows::Win32::Foundation::CloseHandle(h) }.ok();
        }
        rest(4);
    };
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let log = std::cell::RefCell::new(String::new());
    // 1つめは冷えた状態、2つめは温まった状態
    for n in ["冷えた状態で開く", "もう一度開く"] {
        s.reel = None;
        let t = Instant::now();
        work::live(&mut s);
        let mut at = [f64::NAN; 4];
        while at.iter().any(|x| x.is_nan()) && ms(t) < 5000.0 {
            turn(&mut s);
            let Some(r) = &s.reel else { continue };
            for (slot, done) in at.iter_mut().zip([true, r.player.is_shown(), part(r) > 0.0, full(r)]) {
                if slot.is_nan() && done {
                    *slot = ms(t);
                }
            }
        }
        *log.borrow_mut() += &format!("{n}: 読み込み {:.0} 映像 {:.0} 最初の絵 {:.0} 全部の絵 {:.0} ms\n", at[0], at[1], at[2], at[3]);
    }
    let r = s.reel.as_mut().context("no reel")?;
    r.to_start();
    let act = |s: &mut State, name: &str, f: &dyn Fn(&mut Reel)| {
        let t = Instant::now();
        s.reel.iter_mut().for_each(f);
        let mut first = f64::NAN;
        while ms(t) < 5000.0 && !s.reel.as_ref().is_some_and(full) {
            turn(s);
            if first.is_nan() && s.reel.as_ref().is_some_and(|r| part(r) > 0.0) {
                first = ms(t);
            }
        }
        let r = s.reel.as_ref().expect("reel");
        *log.borrow_mut() += &format!("{name}: 最初 {first:.0} 全部 {:.0} ms（{}秒ごと {}枚）\n", ms(t), zanzo_core::to_secs(r.step()), r.tile_times().count());
        // 次の操作まで、少し手を止める
        let t = Instant::now();
        while ms(t) < 500.0 {
            turn(s);
        }
    };
    for n in 0..6 {
        act(&mut s, &format!("拡大{}", n + 1), &|r| r.zoom(400.0, view::FILM.w, 0.45));
        act(&mut s, "  半分送る", &|r| r.pan(0.5));
        act(&mut s, "  1画面戻る", &|r| r.pan(-1.0));
    }
    for (n, len) in [("1分を見ながら引き続ける", 60.0), ("10秒を見ながら引き続ける", 10.0), ("2秒を見ながら引き続ける", 2.0)] {
        act(&mut s, n, &|r| r.zoom(400.0, view::FILM.w, len / zanzo_core::to_secs(r.aim().1 - r.aim().0) as f32));
        let Some(r) = s.reel.as_mut() else { continue };
        r.grab(Grab::Pan, 0.0, view::FILM.w);
        let (t, mut seen, mut count) = (Instant::now(), 0.0, 0.0);
        while ms(t) < 1500.0 {
            let x = ms(t) as f32 * 0.6;
            s.reel.iter_mut().for_each(|r| r.pull_to(x));
            turn(&mut s);
            seen += s.reel.as_ref().map_or(0.0, part);
            count += 1.0;
        }
        s.reel.iter_mut().for_each(Reel::release);
        *log.borrow_mut() += &format!("  引いている間、正しい絵が出ていた割合 {:.0}%\n", seen / count * 100.0);
    }
    *log.borrow_mut() += &format!("メモリ {} MB\n", memory());
    Ok(std::fs::write(out, log.into_inner())?)
}

/// 使っているメモリ（MB）。
fn memory() -> usize {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m, size_of_val(&m) as u32) }.ok();
    m.PagefileUsage >> 20
}

/// 裏の後始末が終わる頃の値。瞬間の値は、数十 MB 揺れる。
fn settled() -> usize {
    (0..12).map(|_| { rest(250); memory() }).min().unwrap_or(0)
}

/// 画面のスレッドに頼んで、答えを受け取る。
fn ask<R: Send + 'static>(f: impl FnOnce(&mut State) -> R + Send + 'static) -> R {
    let (tx, rx) = std::sync::mpsc::channel();
    work::post(move |s| drop(tx.send(f(s))));
    rx.recv().expect("screen")
}
fn rest(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
fn shown(s: &mut State) -> bool {
    !s.loading && s.reel.as_ref().is_some_and(|r| r.player.is_shown())
}
/// GPU の装置が使えなくなったことにする。
fn lose_gpu() {
    if let Ok(d) = gpu::shared() {
        gpu::discard(d.turn);
    }
}
/// 今の位置（秒）。
fn at(s: &mut State) -> f64 {
    s.reel.as_ref().map_or(-1.0, |r| zanzo_core::to_secs(r.now() - r.media.start))
}

/// `ms` の間に、このプロセスが使った CPU の割合（1コアに対する %）。
///
/// Windows の CPU 時間は約16ミリ秒刻みで、一瞬起きただけでも大きく出る。実際に動いたクロックの数で測る。
fn busy(ms: u64) -> f64 {
    use windows::Win32::System::{Threading::GetCurrentProcess, WindowsProgramming::QueryProcessCycleTime};
    let now = || {
        let mut n = 0;
        unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut n) }.ok();
        (n, unsafe { std::arch::x86_64::_rdtsc() })
    };
    let (used, all) = now();
    rest(ms);
    let (u, a) = now();
    (u - used) as f64 / (a - all) as f64 * 100.0
}

/// 窓を見せずに行う検査。結果を1行ずつ残す。
struct Drill {
    hwnd: HWND,
    scale: f32,
    log: String,
    failed: u32,
}

impl Drill {
    fn check(&mut self, name: &str, ok: bool, seen: impl std::fmt::Display) {
        self.failed += u32::from(!ok);
        self.log += &format!("{} {name}: {seen}\n", if ok { "合格" } else { "不合格" });
    }
    /// `f` が真になるまで待ち、`limit` ミリ秒以内なら合格。
    fn within(&mut self, name: &str, limit: f64, f: fn(&mut State) -> bool) {
        let ms = Self::wait(f);
        self.check(name, ms <= limit, format!("{ms:.0} ms（{limit:.0} 以内）"));
    }
    fn wait(f: fn(&mut State) -> bool) -> f64 {
        let t = Instant::now();
        while !ask(f) && t.elapsed().as_secs() < 8 {
            rest(2);
        }
        t.elapsed().as_secs_f64() * 1000.0
    }
    fn send(&self, m: u32, w: usize, l: isize) {
        unsafe { PostMessageW(Some(self.hwnd), m, WPARAM(w), LPARAM(l)) }.ok();
    }
    fn key(&self, k: u16) {
        self.send(WM_KEYDOWN, usize::from(k), 0);
    }
    fn mouse(&self, m: u32, x: f32, y: f32) {
        self.send(m, 0, self.spot(x, y));
    }
    fn wheel(&self, x: f32, y: f32, up: bool) {
        let turn = if up { 120i16 } else { -120 };
        // 窓は画面の左上にあるので、画面での位置も同じになる
        self.send(WM_MOUSEWHEEL, usize::from(turn as u16) << 16, self.spot(x, y));
    }
    fn spot(&self, x: f32, y: f32) -> isize {
        ((y * self.scale) as isize) << 16 | (x * self.scale) as isize
    }
    fn open(&self) {
        let px = |v: f32| (v * self.scale) as i32;
        window::command(window::Command::Open(RECT { left: 0, top: 0, right: px(view::PANEL.0), bottom: px(view::PANEL.1) }));
        work::post(work::live);
    }
    fn close(&self) {
        window::command(window::Command::Hide);
        work::post(State::release);
    }

    fn playing(&mut self) {
        let len = ask(|s| s.reel.as_ref().map_or(0, |r| r.media.duration()));
        let mut times: Vec<f64> = (0..20).map(|i| {
            let to = len / 1000 * (i * 613 % 1000);
            ask(move |s| s.reel.iter_mut().for_each(|r| r.seek(r.media.start + to)));
            Self::wait(shown)
        }).collect();
        times.sort_by(f64::total_cmp);
        self.check("頭出し", times[19] <= 200.0, format!("中央 {:.0} ms、最悪 {:.0} ms", times[10], times[19]));
        let a = ask(at);
        self.key(VK_OEM_PERIOD.0);
        rest(50);
        Self::wait(shown);
        let b = ask(at);
        self.key(VK_OEM_COMMA.0);
        rest(50);
        Self::wait(shown);
        let c = ask(at);
        self.check("1コマ送り", (0.010..0.025).contains(&(b - a)) && (0.010..0.025).contains(&(b - c)), format!("+{:.4} -{:.4}", b - a, b - c));
        self.key(VK_HOME.0);
        rest(50);
        Self::wait(shown);
        let a = ask(at);
        self.key(VK_SPACE.0);
        rest(3000);
        let by = ask(at) - a;
        self.check("再生の速さ", (2.8..3.1).contains(&by), format!("3秒で {by:.2} 秒"));
        self.key(VK_SPACE.0);
        rest(100);
        let still = ask(|s| s.reel.as_ref().is_some_and(|r| !r.player.is_playing()));
        self.check("一時停止", still, still);
        ask(|s| s.reel.iter_mut().for_each(|r| r.seek(r.to - SECOND)));
        Self::wait(shown);
        self.key(VK_SPACE.0);
        rest(2500);
        let off = |s: &mut State| s.reel.as_ref().map_or(9.0, |r| if r.player.is_playing() { 9.0 } else { zanzo_core::to_secs(r.now() - r.to) });
        let off = ask(off);
        self.check("範囲の終わりで止まる", off.abs() < 0.03, format!("ずれ {off:.3} 秒"));
        // 録画の最後まで再生した後、位置を変えても、ひとりでに進まない
        ask(|s| s.reel.iter_mut().for_each(|r| { r.seek(r.media.end - SECOND); r.bounded = false; r.player.play(); }));
        rest(2000);
        self.key(VK_LEFT.0);
        rest(50);
        Self::wait(shown);
        let a = ask(at);
        rest(500);
        let by = ask(at) - a;
        self.check("最後まで見た後も止まったまま", by.abs() < 0.001, format!("{by:.3} 秒"));
    }

    fn editing(&mut self) {
        let (x, from) = ask(|s| s.reel.as_ref().map_or((0.0, 0), |r| (view::FILM.x + r.place(r.from) * view::FILM.w - 7.0, r.from)));
        self.mouse(WM_LBUTTONDOWN, x, 640.0);
        (1..=30).for_each(|i| {
            self.mouse(WM_MOUSEMOVE, x + i as f32 * 2.0, 640.0);
            rest(8);
        });
        self.mouse(WM_LBUTTONUP, x + 60.0, 640.0);
        rest(50);
        Self::wait(shown);
        let by = ask(move |s| s.reel.as_ref().map_or(0.0, |r| zanzo_core::to_secs(r.from - from)));
        self.check("つまみを引く", by > 1.0, format!("{by:.2} 秒"));
        let long = |s: &mut State| s.reel.as_ref().map_or(0, |r| r.view.1 - r.view.0);
        let before = ask(long);
        self.wheel(400.0, 640.0, true);
        rest(100);
        let after = ask(long);
        self.check("ホイールで拡大", after < before, format!("{} → {} 秒", before / SECOND, after / SECOND));
        // 一番細かくして、本当のコマが並ぶまで
        for _ in 0..14 {
            self.wheel(400.0, 640.0, true);
        }
        rest(600);
        self.within("1秒まで拡大した絵", 1500.0, |s| s.reel.as_ref().is_some_and(|r| r.view.1 - r.view.0 == SECOND && r.tile_times().all(|t| r.has_tile(t))));
        let kinds = ask(|s| {
            let r = s.reel.as_ref()?;
            let mut v: Vec<Vec<u8>> = r.tile_times().filter_map(|t| Some(r.tile(t)?.data.clone())).collect();
            let all = v.len();
            v.sort();
            v.dedup();
            Some((v.len(), all))
        });
        self.check("拡大すると、1枚ずつ違うコマ", kinds.is_some_and(|k| k.0 + 1 >= k.1 && k.1 >= 9), format!("{kinds:?}"));
        for _ in 0..20 {
            self.wheel(400.0, 640.0, false);
        }
        rest(500);
        let all = ask(|s| s.reel.as_ref().is_some_and(|r| r.shows_all()));
        self.check("全体まで戻る", all, all);
        self.key(VK_RETURN.0);
        rest(20);
        self.within("保存", 1000.0, |s| s.saving.is_none() && s.reel.as_ref().is_some_and(|r| !r.changed()));
    }

    fn clips(&mut self) {
        // 本物の圧縮で、進み具合が出て、途中でやめられる
        ask(|s| {
            s.reel.iter_mut().for_each(|r| r.set_from(r.to - 90 * SECOND));
            work::copy(s, true);
        });
        let seen = Self::wait(|s| s.copying.as_ref().is_none_or(|j| j.progress.part() > 0.2));
        let part = ask(|s| s.copying.as_ref().map(|j| {
            j.progress.stop();
            j.progress.part()
        }));
        self.check("縮めている間の進み具合", part.is_some_and(|p| p < 0.9), format!("{seen:.0} ms で {part:?}"));
        self.within("コピーの中止", 500.0, |s| s.copying.is_none());
        ask(|s| {
            s.reel.iter_mut().for_each(|r| r.set_from(r.to - 30 * SECOND));
            work::copy(s, true);
        });
        let ms: f64 = (0..5).map(|_| Self::wait(|s| s.copying.is_none())).sum();
        let words = ask(|s| s.note.as_ref().map(|n| n.text.clone()).unwrap_or_default());
        self.check("30秒を縮めてコピー", words.contains("MB"), format!("{ms:.0} ms {words}"));
        ask(|s| work::copy(s, false));
        let ms: f64 = (0..5).map(|_| Self::wait(|s| s.copying.is_none())).sum();
        let words = ask(|s| s.note.as_ref().map(|n| n.text.clone()).unwrap_or_default());
        self.check("30秒をそのままコピー", words.contains("MB") && ms < 2000.0, format!("{ms:.0} ms {words}"));
        self.key(VK_2.0);
        self.within("一覧", 300.0, |s| !s.clips.is_empty());
        self.within("一覧の絵", 1000.0, |s| s.covers.values().any(Option::is_some));
        self.wheel(400.0, 300.0, false);
        rest(500);
        let y = ask(|s| s.library.at);
        self.check("一覧を送る", y > 50.0, format!("{y:.0}"));
        ask(|s| {
            let c = s.clips[0].clone();
            work::open_clip(s, c);
        });
        self.within("クリップを開く", 500.0, shown);
        // 切り直しても、開いたまま。保存中に動かした範囲も残る
        let id = ask(|s| {
            let r = s.reel.as_mut()?;
            r.set_from(r.from + SECOND);
            let id = r.player.id;
            work::save(s, false);
            let r = s.reel.as_mut()?;
            r.set_to(r.to - SECOND);
            Some(id)
        });
        Self::wait(|s| s.saving.is_none());
        let kept = ask(move |s| s.reel.as_ref().is_some_and(|r| Some(r.player.id) == id && r.changed()));
        self.check("切り直しの間に動かした範囲が残る", kept, kept);
        // 素早く2回押しても、「消す」の確認は素通りしない
        let n = ask(|s| s.clips.len());
        for _ in 0..2 {
            self.mouse(WM_LBUTTONDOWN, 886.0, 28.0);
            self.mouse(WM_LBUTTONUP, 886.0, 28.0);
            rest(60);
        }
        let asking = ask(|s| s.deleting.is_some() && s.saved().is_some());
        self.check("消すのを2回押しても残る", asking, asking);
        rest(900);
        self.mouse(WM_LBUTTONDOWN, 886.0, 28.0);
        self.mouse(WM_LBUTTONUP, 886.0, 28.0);
        rest(20);
        Self::wait(|s| s.page == Page::Library && !s.listing && !s.clips.is_empty());
        let left = ask(|s| s.clips.len());
        self.check("確かめてから消す", left + 1 == n, format!("{n} → {left} 本"));
    }

    /// 読み込みの途中でページを行き来しても、映像が出る。出し先をもらえずに、黙って止まることがあった。
    fn hopping(&mut self) {
        let mut worst = 0.0_f64;
        for n in 0..60 {
            ask(work::live);
            for k in [[VK_2, VK_1], [VK_HOME, VK_2], [VK_R, VK_2]][n % 3] {
                self.key(k.0);
                rest(n as u64 * 7 % 40);
            }
            if ask(|s| s.page != Page::Edit || s.reel.is_none()) {
                ask(work::live);
            }
            worst = worst.max(Self::wait(shown));
        }
        self.check("ページを行き来しても映像が出る", worst < 1500.0, format!("60回、最悪 {worst:.0} ms"));
    }

    fn memory(&mut self) {
        for _ in 0..5 {
            self.close();
            rest(100);
            self.open();
            Self::wait(shown);
        }
        let before = settled();
        for _ in 0..40 {
            ask(work::live);
            Self::wait(shown);
        }
        let after = settled();
        // 120回続けても、起動ごとに 240〜400 MB のどこかで横ばいになる（実測）
        self.check("開き直してもメモリが増え続けない", after < 450, format!("{before} → {after} MB"));
    }

    /// GPU の装置が使えなくなる。1回ごとに、Windows の再生部品がメモリを残すので、最後に行う。
    fn reset(&mut self) {
        // 装置が使えなくなっても、範囲を保ったまま映像が戻る
        let turn = ask(|s| {
            let r = s.reel.as_mut()?;
            r.set_from(r.from + 3 * SECOND);
            Some((r.player.id, r.from))
        });
        lose_gpu();
        window::wake();
        rest(1200);
        Self::wait(shown);
        let back = ask(move |s| s.reel.as_ref().is_some_and(|r| r.player.is_current() && turn.is_some_and(|t| t.0 != r.player.id && t.1 == r.from)));
        self.check("GPU がリセットされても戻る", back, back);
    }

    /// でたらめに操作する。落ちず、固まらないこと。
    fn monkey(&mut self) {
        let mut seed = 20_261_228_u64;
        let mut dice = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let keys = [VK_SPACE, VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_1, VK_2, VK_3, VK_I, VK_O, VK_P, VK_R, VK_F, VK_V, VK_M, VK_RETURN, VK_TAB, VK_OEM_COMMA, VK_OEM_PERIOD, VK_NEXT, VK_PRIOR, VK_UP, VK_DOWN, VK_ESCAPE];
        let mut worst = 0.0_f64;
        for n in 0..6000 {
            // 上下の端は、押せるものが集まっている
            let y = match dice(3) { 0 => dice(52), 1 => 596 + dice(170), _ => dice(766) } as f32;
            let x = dice(960) as f32;
            match dice(13) {
                0..=2 => self.key(keys[dice(keys.len() as u64) as usize].0),
                3..=5 => {
                    self.mouse(WM_LBUTTONDOWN, x, y);
                    self.mouse(WM_LBUTTONUP, x, y);
                }
                6 => self.mouse(WM_LBUTTONDOWN, x, y),
                7 => self.mouse(WM_LBUTTONUP, x, y),
                9 => {
                    self.mouse(WM_RBUTTONDOWN, x, y);
                    self.mouse(WM_MOUSEMOVE, x + 30.0, y);
                    self.mouse(WM_RBUTTONUP, x + 30.0, y);
                }
                8 => self.wheel(x, y, dice(2) == 0),
                _ => self.mouse(WM_MOUSEMOVE, x, y),
            }
            if n % 5 == 0 {
                rest(8);
            }
            if n % 100 == 99 {
                let t = Instant::now();
                ask(|_| ());
                worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
            }
            match n % 1500 {
                700 => self.close(),
                720 => self.open(),
                _ => {}
            }
        }
        self.check("でたらめな操作で固まらない", worst < 1000.0, format!("最悪の返事 {worst:.0} ms"));
        rest(1200);
        ask(work::live);
        self.within("その後も使える", 1500.0, shown);
    }
}

/// 窓を見せず、音も出さずに、本物の再生と操作を一通り行う。1つでも不合格なら、失敗で終わる。
fn drill(out: &str, scale: f32) -> Result<()> {
    gpu::warm();
    std::thread::spawn(crate::player::warm);
    let mut s = State::new(Default::default());
    s.configure(zanzo_pc::paths::config());
    let (path, handle) = (out.to_string(), window::create()?.0 as isize);
    std::thread::spawn(move || {
        let mut d = Drill { hwnd: HWND(handle as _), scale, log: String::new(), failed: 0 };
        d.open();
        d.within("最初の映像", 1500.0, shown);
        rest(1500);
        let calm = busy(2000);
        let fresh = memory();
        d.playing();
        d.editing();
        d.clips();
        d.hopping();
        ask(work::live);
        d.memory();
        d.monkey();
        rest(1500);
        let used = busy(3000);
        d.check("止めている間の CPU が、操作の後も増えない", used < calm + 1.0, format!("{calm:.2}% → {used:.2}%"));
        ask(|s| s.reel.iter_mut().for_each(Reel::play_cut));
        rest(500);
        let used = busy(3000);
        d.check("再生中の CPU", used < 15.0, format!("{used:.2}%"));
        ask(|s| s.reel.iter().for_each(|r| r.player.pause()));
        let mb = memory();
        // 開け閉めのたびに数 MB 残り、400 MB ほどで頭打ちになる（40回で実測）。閉じて少しすれば、プロセスごと消える
        d.check("一通り使った後のメモリ", mb < 450, format!("{fresh} → {mb} MB"));
        d.reset();
        std::fs::write(&path, &d.log).ok();
        // 外から、メモリと CPU を測る間
        ask(|s| s.reel.iter_mut().for_each(|r| {
            r.seek(r.media.start);
            r.play();
        }));
        rest(8000);
        ask(|s| s.reel.iter().for_each(|r| r.player.pause()));
        rest(4000);
        std::process::exit(d.failed.min(1) as i32);
    });
    window::run(HWND(handle as _), s)
}
