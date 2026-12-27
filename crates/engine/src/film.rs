//! 映像を取り込み、GPU で縮めて圧縮に回す。

use crate::capture::Capture;
use crate::clock;
use crate::encode::{Step, Surface, VideoEncoder, start_media};
use crate::gpu::{Converter, Gpu, fit};
use crate::recorder::{Item, Part, Shared, join, thread};
use anyhow::{Result, bail, ensure};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, TrySendError, sync_channel};
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, IsWindow};
use zanzo_core::config::Video;
use zanzo_core::lang::tr;
use zanzo_core::protocol::Health;
use zanzo_core::{SECOND, Ticks};

/// 渡したコマの結果がこれだけ返らなければ、圧縮が固まったとみなす。
const STUCK: Ticks = 2 * SECOND;
/// 前面のゲームからこれだけ長くコマが来なければ、取り込みを作り直してみる。
pub const PATIENCE: Ticks = 10 * SECOND;

/// ゲームが録画よりずっと速いとき、使わないコマまで Windows に写させない仕組み。
///
/// 130fps のゲームなら、写す回数が半分になり、GPU が限界のときの FPS の低下が約1.5%減る（実測）。
/// 受け皿を次に要る直前まで返さないので、遅いゲームではコマが抜ける。そのときは、すぐやめる。
struct Thrift {
    on: bool,
    every: Ticks,
    /// 数え始めた時刻と、それから届いた数。
    since: Ticks,
    count: u32,
    last: Ticks,
    late: u32,
    /// これより前には、もう一度試さない。だめだったら、次はもっと長く待つ。
    rest: Ticks,
    patience: Ticks,
    windows: u32,
}

impl Thrift {
    fn new(every: Ticks) -> Self {
        Self { on: false, every, since: 0, count: 0, last: 0, late: 0, rest: 0, patience: 30 * SECOND, windows: 0 }
    }
    /// コマが届いた。切り替えるべきなら、新しい状態を返す。
    fn see(&mut self, t: Ticks) -> Option<bool> {
        let gap = t - std::mem::replace(&mut self.last, t);
        if t - self.since > SECOND || self.since == 0 {
            let fast = Ticks::from(self.count) * self.every * 10 > (t - self.since) * 18;
            let change = if self.on { self.late >= 2 } else { fast && t > self.rest && self.since > 0 };
            (self.since, self.count) = (t, 0);
            // 抜けは10秒の合計で見る。毎秒1つずつ抜け続けるのも見逃さない
            self.windows += 1;
            if self.windows >= 10 {
                (self.windows, self.late) = (0, 0);
            }
            if change {
                self.on = !self.on;
                (self.windows, self.late) = (0, 0);
                if !self.on {
                    self.rest = t + self.patience;
                    self.patience = (self.patience * 4).min(3600 * SECOND);
                }
                return Some(self.on);
            }
        }
        self.count += 1;
        self.late += u32::from(self.on && gap > self.every * 3 / 2);
        None
    }
}

pub fn film(s: &Shared, out: &Sender<Item>, window: isize, v: &Video, fixed: &mut Option<(u32, u32)>, (patience, stills): &mut (Ticks, u32)) -> Result<()> {
    let hwnd = HWND(window as _);
    ensure!(unsafe { IsWindow(Some(hwnd)) }.as_bool(), "the game window closed");
    start_media()?;
    let gpu = Gpu::new()?;
    let mut capture = Capture::new(&gpu, window)?;
    // 起動直後は窓の大きさが落ち着かないので、最初のコマを待って決める
    let mut first = None;
    let mut since = clock::now();
    while first.is_none() {
        if s.stopped() {
            return Ok(());
        }
        first = capture.next(500)?;
        if first.is_none() && !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            bail!("the game window closed");
        }
        // 前面にあるのに1枚も来ないなら、この窓は録れていない。黙って待たない
        if !unsafe { GetForegroundWindow() == hwnd && !IsIconic(hwnd).as_bool() } {
            since = clock::now();
        }
        ensure!(first.is_some() || clock::now() - since < 10 * SECOND, "no frames are arriving");
    }
    let source = capture.size();
    let target = *fixed.get_or_insert_with(|| fit(source.0, source.1, v.height));
    let encoder = Arc::new(VideoEncoder::new(&gpu, target, v)?);
    s.encoder.lock().unwrap().clone_from(&encoder.name);
    s.size.store((u64::from(target.0) << 32) | u64::from(target.1), Relaxed);
    let mut converter = Converter::new(&gpu, source, target, v.fps)?;

    let every = SECOND / Ticks::from(v.fps);
    let (tx, rx) = sync_channel::<(Surface, Ticks, bool)>(2);
    let failed = Arc::new(AtomicBool::new(false));
    // 結果が返るのを待ち始めた時刻と、それから渡そうとしたコマの数
    let waiting = Arc::new((AtomicI64::new(0), AtomicU32::new(0)));
    let (e, f, o, w) = (encoder.clone(), failed.clone(), out.clone(), waiting.clone());
    let worker = thread("encode", THREAD_PRIORITY_ABOVE_NORMAL, move || {
        if let Err(why) = feed(&e, &rx, &o, every, &w) {
            crate::log(&format!("encoder: {why:#}"));
            f.store(true, Relaxed);
        }
        e.stop();
    })?;

    s.video.set(Health::Good);
    let result = (|| {
        // 次のコマを取る予定の時刻。前のコマからの間隔で決めると、130fps のゲームで 65fps になってしまう
        let (mut due, mut key, mut heard) = (Ticks::MIN / 2, Ticks::MIN / 2, clock::now());
        let mut next = first;
        let mut moved = 0;
        let mut thrift = Thrift::new(every);
        loop {
            if s.stopped() {
                return Ok(());
            }
            ensure!(!failed.load(Relaxed), "the GPU encoder stopped");
            // エラーも結果も返さずに固まることがある
            let since = waiting.0.load(Relaxed);
            ensure!(since == 0 || waiting.1.load(Relaxed) < 4 || clock::now() - since < STUCK, "the GPU encoder is stuck");
            if crate::fault("frames") {
                std::thread::sleep(Duration::from_millis(200));
                bail!("no frames are arriving");
            }
            let frame = match next.take() {
                Some(f) => Some(f),
                None => capture.next(500)?,
            };
            let Some(frame) = frame else {
                ensure!(unsafe { IsWindow(Some(hwnd)) }.as_bool(), "the game window closed");
                // 静止画面なら何もしない。前面にあるのに長く来なければ、念のため作り直す
                let front = unsafe { GetForegroundWindow() == hwnd && !IsIconic(hwnd).as_bool() };
                if front && clock::now() - heard > *patience {
                    // 本当に止まった絵なら、作り直しても1枚しか来ない。次はもっと長く待つ
                    *patience = (*patience * 2).min(300 * SECOND);
                    crate::log("video: no frames for a while; starting over");
                    // 普通のゲームは、同じ絵でも描き続ける。何度作り直しても続かないなら、止まっている見込みが高い
                    *stills = if moved > 30 { 0 } else { *stills + 1 };
                    if *stills >= 2 {
                        s.complain(Part::Video, tr("The picture may be frozen", "映像が止まっているかもしれません").to_string());
                    }
                    return Ok(());
                }
                continue;
            };
            heard = clock::now();
            moved += 1;
            if moved > 30 {
                *patience = PATIENCE;
            }
            s.seen.fetch_add(1, Relaxed);
            if let Some(on) = thrift.see(frame.time) {
                if crate::tracing() {
                    crate::log(&format!("thrift: {on}"));
                }
                drop(frame);
                capture.thrifty(on)?;
                continue;
            }
            if frame.time < due - every * if thrift.on { 75 } else { 35 } / 100 {
                continue;
            }
            if frame.size != converter.source() {
                converter = Converter::new(&gpu, frame.size, target, v.fps)?;
            }
            waiting.0.compare_exchange(0, clock::now(), Relaxed, Relaxed).ok();
            waiting.1.fetch_add(1, Relaxed);
            let Some(surface) = encoder.surface()? else {
                s.dropped.fetch_add(1, Relaxed);
                continue;
            };
            converter.run(&frame.texture, &surface.texture, surface.slice)?;
            let time = frame.time;
            // 変換の命令を GPU に渡し終えてから返す。先に返すと、次のコマで上書きされる
            unsafe { gpu.context.Flush() };
            let hold = thrift.on.then_some(frame);
            let is_key = time - key >= SECOND;
            match tx.try_send((surface, time, is_key)) {
                Ok(()) => {
                    // 遅れたら、予定をそこからやり直す
                    due = if time - due > every { time + every } else { due + every };
                    if is_key {
                        key = time;
                    }
                    s.frames.fetch_add(1, Relaxed);
                }
                // 圧縮が追いつかない。ゲームを待たせず、このコマを捨てる
                Err(TrySendError::Full(_)) => {
                    s.dropped.fetch_add(1, Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => bail!("the GPU encoder stopped"),
            }
            if let Some(f) = hold {
                let left = due - every * 65 / 100 - clock::now();
                if left > 0 {
                    std::thread::sleep(Duration::from_nanos(left as u64 * 100));
                }
                drop(f);
            }
        }
    })();
    drop(tx);
    if result.is_err() {
        // 合図を待ったまま固まっていても、これで戻ってくる
        encoder.shut_down();
    }
    join(worker, Duration::from_secs(3));
    result
}

fn feed(e: &VideoEncoder, rx: &Receiver<(Surface, Ticks, bool)>, out: &Sender<Item>, every: Ticks, waiting: &(AtomicI64, AtomicU32)) -> Result<()> {
    loop {
        // 合図が来なくなった状態。shut_down しても戻らない最悪の形にする
        while crate::fault("encoder") {
            std::thread::sleep(Duration::from_millis(50));
        }
        match e.wait()? {
            Step::NeedInput => {
                let Ok((surface, pts, key)) = rx.recv() else { return Ok(()) };
                e.send(surface, pts, every, key)?;
            }
            Step::Output(p) => {
                waiting.0.store(0, Relaxed);
                waiting.1.store(0, Relaxed);
                if out.send(Item::Video(p, every)).is_err() {
                    return Ok(());
                }
            }
            Step::Nothing | Step::Done => {}
        }
    }
}
