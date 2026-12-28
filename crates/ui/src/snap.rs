//! 開発用。窓を出さずに、画面を画像にする。
//!
//! `zanzo-ui.exe --snap 画像.bmp --scene library [--scale 1.5] [--hover キー] [--scroll 300]`

use crate::gpu::{self, Brush, Canvas, Fonts};
use crate::scene::{Motion, Shape, Ui};
use crate::state::{Page, State};
use crate::{stills, view, window, work};
use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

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

fn snap(out: &str, scene: &str, scale: f32, hover: Option<String>, scroll: Option<f32>) -> Result<()> {
    if scene == "drill" {
        return drill(out, scale);
    }
    let mut s = State::new(Default::default());
    s.shown = true;
    s.configure(zanzo_pc::paths::config());
    match scene {
        // 画像に写すクリップを、録画から作る
        "seed" => return seed(&s.config),
        "library" => work::library(&mut s),
        "settings" => s.go(Page::Settings),
        "clip" => {
            let c = zanzo_core::clip::list(&zanzo_pc::paths::shelf(&s.config)?)?.into_iter().next().context("no clips")?;
            work::open_clip(&mut s, c);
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
        if let Some(y) = scroll {
            s.library.jump(y);
            s.settings.jump(y);
        }
        let mut ui = Ui::new(&fonts, &mut motion, clock);
        ui.hover = hover.as_deref();
        window::scene(&mut s, &mut ui, true);
        let made = (ui.items, ui.above, ui.video);
        work::covers(&mut s);
        if clock > 1.0 && !work::active() || clock > 15.0 {
            break made;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut items = items;
    // 映像は別の面に出るので、同じ所の絵を代わりに置く
    if let (Some(at), Some(r)) = (video, &s.reel)
        && let Some(p) = stills::make(&r.media, &[r.now()], 1920).pop().flatten()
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
    use zanzo_core::{SECOND, clip::New, ring};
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

/// 使っているメモリ（MB）。
fn memory() -> usize {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m, size_of_val(&m) as u32) }.ok();
    m.PagefileUsage >> 20
}

/// 窓を見せず、音も出さずに、本物の再生と操作を一通り行い、かかった時間を書き出す。
fn drill(out: &str, scale: f32) -> Result<()> {
    use std::sync::mpsc::channel;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL};
    let start = Instant::now();
    gpu::warm();
    std::thread::spawn(crate::player::warm);
    let mut s = State::new(Default::default());
    s.configure(zanzo_pc::paths::config());
    let hwnd = window::create()?;
    let made = start.elapsed();
    let (path, handle) = (out.to_string(), hwnd.0 as isize);
    std::thread::spawn(move || {
        let mut log = format!("window {made:?}\n");
        let hwnd = windows::Win32::Foundation::HWND(handle as _);
        // 画面のスレッドで調べ、答えを受け取る
        fn ask<R: Send + 'static>(f: impl FnOnce(&mut State) -> R + Send + 'static) -> R {
            let (tx, rx) = channel();
            work::post(move |s| drop(tx.send(f(s))));
            rx.recv().expect("screen")
        }
        let until = |f: fn(&mut State) -> bool| {
            let t = Instant::now();
            while !ask(f) && t.elapsed().as_secs() < 8 {
                std::thread::sleep(Duration::from_millis(2));
            }
            t.elapsed().as_secs_f64() * 1000.0
        };
        let shown = |s: &mut State| s.reel.as_ref().is_some_and(|r| r.player.is_shown() || r.player.failed().is_some());
        let at = |s: &mut State| s.reel.as_ref().map_or(-1.0, |r| zanzo_core::to_secs(r.now() - r.media.start));
        let send = |m, w: usize, l: isize| drop(unsafe { PostMessageW(Some(hwnd), m, WPARAM(w), LPARAM(l)) });
        let key = |k: usize| send(WM_KEYDOWN, k, 0);
        let mouse = |m, x: f32, y: f32| send(m, 0, (((y * scale) as isize) << 16) | (x * scale) as isize);
        let open = || window::order(window::Order::Open(RECT { left: 0, top: 0, right: (view::PANEL.0 * scale) as i32, bottom: (view::PANEL.1 * scale) as i32 }));
        let rest = |ms| std::thread::sleep(Duration::from_millis(ms));
        open();
        work::post(work::live);
        log += &format!("loaded {:.0}", until(|s| s.reel.is_some()));
        log += &format!(", ready {:.0}", until(|s| s.reel.as_ref().is_some_and(|r| r.player.is_ready())));
        log += &format!(", first frame {:.0} ms\n", until(shown));
        log += &format!("since start {:?}, failed {:?}\n", start.elapsed(), ask(|s| s.reel.as_ref().map(|r| r.player.failed())));
        ask(|s| s.reel.iter().for_each(|r| r.player.set_muted(true)));
        // 頭出し
        let len = ask(|s| s.reel.as_ref().map_or(0, |r| r.media.duration()));
        let mut times: Vec<f64> = (0..20).map(|i| {
            let to = len / 1000 * (i * 613 % 1000);
            ask(move |s| s.reel.iter_mut().for_each(|r| r.seek(r.media.start + to, true)));
            until(shown)
        }).collect();
        times.sort_by(f64::total_cmp);
        log += &format!("seek ms: median {:.0}, worst {:.0}\n", times[10], times[19]);
        // 1コマずつ
        let a = ask(at);
        key(0xbe);
        until(shown);
        let b = ask(at);
        key(0xbc);
        until(shown);
        log += &format!("step +{:.4} back {:.4}\n", b - a, ask(at) - b);
        // 再生
        key(0x24);
        until(shown);
        let a = ask(at);
        key(0x20);
        let t = Instant::now();
        rest(4000);
        log += &format!("played {:.2} s in {:.2} s\n", ask(at) - a, t.elapsed().as_secs_f64());
        rest(1000);
        key(0x20);
        rest(200);
        log += &format!("paused {}\n", ask(|s| s.reel.as_ref().is_some_and(|r| !r.player.is_playing())));
        // 範囲の終わりで止まる
        ask(|s| s.reel.iter_mut().for_each(|r| r.seek(r.to - zanzo_core::SECOND, true)));
        until(shown);
        key(0x20);
        rest(2500);
        log += &format!("stopped at end: {}, off by {:.3} s\n", ask(|s| s.reel.as_ref().is_some_and(|r| !r.player.is_playing())), ask(|s| s.reel.as_ref().map_or(9.0, |r| zanzo_core::to_secs(r.now() - r.to))));
        rest(1500);
        log += &format!("still there: {:.3}\n", ask(|s| s.reel.as_ref().map_or(9.0, |r| zanzo_core::to_secs(r.now() - r.to))));
        // 左のつまみを引く
        let grip = ask(|s| s.reel.as_ref().map_or(0.0, |r| 94.0 + r.place(r.from) * view::film_width(r) - 7.0));
        let from = ask(|s| s.reel.as_ref().map_or(0, |r| r.from));
        mouse(WM_LBUTTONDOWN, grip, 630.0);
        (1..=30).for_each(|i| {
            mouse(WM_MOUSEMOVE, grip + i as f32 * 2.0, 630.0);
            rest(8);
        });
        mouse(WM_LBUTTONUP, grip + 60.0, 630.0);
        until(shown);
        log += &format!("dragged {:.2} s\n", ask(move |s| s.reel.as_ref().map_or(0.0, |r| zanzo_core::to_secs(r.from - from))));
        // 保存、一覧、設定、クリップ
        key(0x0d);
        log += &format!("saved {:.0} ms", until(|s| s.busy.is_none() && s.reel.as_ref().is_some_and(|r| !r.changed())));
        log += &format!(" {:?}\n", ask(|s| s.note.as_ref().map(|n| n.text.clone())));
        key(0x32);
        log += &format!("library {:.0} ms", until(|s| !s.clips.is_empty()));
        log += &format!(", covers {:.0} ms\n", until(|s| s.covers.values().filter(|c| c.is_some()).count() >= s.visible.len().min(6)));
        (0..10).for_each(|_| send(WM_MOUSEWHEEL, (-120i32 as u32 as usize) << 16, 0));
        rest(600);
        log += &format!("scrolled {:.0}\n", ask(|s| s.library.at));
        key(0x33);
        rest(400);
        key(0x32);
        until(|s| !s.clips.is_empty());
        ask(|s| {
            let c = s.clips[0].clone();
            work::open_clip(s, c);
        });
        log += &format!("clip {:.0} ms\n", until(shown));
        // 開け閉めを繰り返す
        for _ in 0..5 {
            window::order(window::Order::Hide);
            work::post(|s| s.release());
            rest(150);
            open();
            work::post(work::live);
            log += &format!("reopened {:.0} ms\n", until(shown));
        }
        // 開き直しを繰り返しても、メモリが増え続けない
        log += &format!("memory {} MB", memory());
        for n in 1..=60 {
            ask(work::live);
            until(shown);
            if n % 20 == 0 {
                rest(500);
                log += &format!(", {n} loads {}", memory());
            }
        }
        log += "\n";
        // GPU がリセットされても、映像ごと元に戻る
        gpu::lose();
        window::wake();
        rest(300);
        log += &format!("recovered {:.0} ms\n", until(shown));
        // でたらめに操作する。落ちず、固まらないこと
        let mut seed = 20_261_228_u64;
        let mut dice = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let (mut worst, keys) = (0.0_f64, [0x20, 0x25, 0x27, 0x24, 0x23, 0x31, 0x32, 0x33, 0x49, 0x4f, 0x50, 0x52, 0x46, 0x56, 0x0d, 0x09, 0xbc, 0xbe, 0x22, 0x21, 0x26, 0x28, 0x1b]);
        for n in 0..6000 {
            // 上下の端は、押せるものが集まっている
            let y = match dice(3) { 0 => dice(52), 1 => 600 + dice(96), _ => dice(696) } as f32;
            let x = dice(960) as f32;
            match dice(12) {
                0..=2 => key(keys[dice(keys.len() as u64) as usize]),
                3..=5 => { mouse(WM_LBUTTONDOWN, x, y); mouse(WM_LBUTTONUP, x, y); }
                6 => mouse(WM_LBUTTONDOWN, x, y),
                7 => mouse(WM_LBUTTONUP, x, y),
                8 => send(WM_MOUSEWHEEL, ((if dice(2) == 0 { 120i32 } else { -120 }) as u32 as usize) << 16, 0),
                _ => mouse(WM_MOUSEMOVE, x, y),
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
                700 => { window::order(window::Order::Hide); work::post(|s| s.release()); }
                720 => { open(); work::post(work::live); }
                1200 => gpu::lose(),
                _ => {}
            }
        }
        log += &format!("random input: worst answer {worst:.0} ms, page {:?}, player {:?}\n", ask(|s| s.page), ask(|s| s.reel.as_ref().map(|r| r.player.failed())));
        ask(work::live);
        log += &format!("still works {:.0} ms\n", until(shown));
        log += &format!("last note {:?}\n", ask(|s| s.note.as_ref().map(|n| n.text.clone())));
        std::fs::write(&path, &log).ok();
        // 外から、メモリと CPU を測る間
        ask(|s| s.reel.iter_mut().for_each(|r| { r.player.set_muted(true); r.seek(r.media.start, true); r.play(); }));
        rest(8000);
        ask(|s| s.reel.iter().for_each(|r| r.player.pause()));
        rest(5000);
        window::order(window::Order::Quit);
    });
    window::run(hwnd, s)
}
