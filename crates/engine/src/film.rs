//! 映像を取り込み、GPU で縮めて圧縮に回す。

use crate::capture::{Capture, Frame};
use crate::clock;
use crate::encode::{Step, Surface, VideoEncoder, start_media};
use crate::gpu::{Converter, Gpu};
use crate::recorder::{Item, Part, Shared, join, thread};
use anyhow::{Result, bail, ensure};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, sync_channel};
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, IsWindow};
use zanzo_core::config::Video;
use zanzo_core::lang::tr;
use zanzo_core::picture::{Thrift, fit};
use zanzo_core::protocol::Health;
use zanzo_core::{SECOND, Ticks};

/// 渡したコマの結果がこれだけ返らなければ、圧縮が固まったとみなす。
const STUCK: Ticks = 2 * SECOND;
/// 前面のゲームからこれだけ長くコマが来なければ、取り込みを作り直してみる。
const PATIENCE: Ticks = 10 * SECOND;
/// これだけ続けてコマが来たら、ちゃんと動いている。
const LIVELY: u32 = 30;

/// 作り直しても引き継ぐもの。
pub struct Memory {
    /// 録画の大きさ。途中で変えると、前の分とつながらなくなる。
    size: Option<(u32, u32)>,
    still: Still,
}
impl Memory {
    pub fn new() -> Self {
        Self { size: None, still: Still { patience: PATIENCE, repeats: 0 } }
    }
}

/// コマが来ないとき、止まった絵なのか、取り込みの故障なのかを見極める。どちらも、何も届かないだけで区別がつかない。
struct Still {
    patience: Ticks,
    /// 作り直しても、すぐまた来なくなった回数。
    repeats: u32,
}
impl Still {
    /// コマが続けて `moved` 枚届いた。
    fn moves(&mut self, moved: u32) {
        if moved > LIVELY {
            self.patience = PATIENCE;
        }
    }
    /// 作り直してみる。`moved` は、前に作ってから届いた数。故障の見込みが高ければ真。
    fn retry(&mut self, moved: u32) -> bool {
        // 本当に止まった絵なら、作り直しても1枚しか来ない。次はもっと長く待つ
        self.patience = (self.patience * 2).min(300 * SECOND);
        // 普通のゲームは、同じ絵でも描き続ける。何度作り直しても続かないなら、止まっている見込みが高い
        self.repeats = if moved > LIVELY { 0 } else { self.repeats + 1 };
        self.repeats >= 2
    }
}

/// 窓が前面にあって、見えているか。
fn in_front(w: HWND) -> bool {
    unsafe { GetForegroundWindow() == w && !IsIconic(w).as_bool() }
}
fn ensure_open(w: HWND) -> Result<()> {
    ensure!(unsafe { IsWindow(Some(w)) }.as_bool(), "the game window closed");
    Ok(())
}

/// 録画を止めるように言われるか、静かなので作り直すまで続ける。
pub fn film(s: &Shared, out: &Sender<Item>, window: isize, v: &Video, memory: &mut Memory) -> Result<()> {
    let id = window;
    let window = HWND(id as _);
    ensure_open(window)?;
    start_media()?;
    let gpu = Gpu::new()?;
    let mut capture = Capture::new(&gpu, id)?;
    // 起動直後は窓の大きさが落ち着かないので、最初のコマを待って決める
    let Some(first) = first_frame(s, &mut capture, window)? else { return Ok(()) };
    let source = capture.size();
    let target = *memory.size.get_or_insert_with(|| fit(source.0, source.1, v.height));
    s.outgrown.store(outgrown(source, target, v), Relaxed);
    let press = Press::new(&gpu, target, v, out)?;
    s.encoder.lock().unwrap().clone_from(&press.encoder.name);
    s.size.store((u64::from(target.0) << 32) | u64::from(target.1), Relaxed);
    s.video.set(Health::Good);
    let every = SECOND / Ticks::from(v.fps);
    let converter = Converter::new(&gpu, source, target, v.fps)?;
    let mut film = Film { s, gpu, capture, converter, press, target, v, every, due: Ticks::MIN / 2, key: Ticks::MIN / 2, thrift: Thrift::new(every) };
    let r = film.roll(first, window, &mut memory.still);
    film.press.finish(r.is_err());
    r
}

/// 小さな窓で始まって、後から広がった。録画の大きさは変えられないので、このままだと、ずっと粗いまま録ることになる。
fn outgrown((w, h): (u32, u32), target: (u32, u32), v: &Video) -> bool {
    fit(w, h, v.height).1 * 4 > target.1 * 5
}

fn first_frame(s: &Shared, capture: &mut Capture, window: HWND) -> Result<Option<Frame>> {
    let mut since = clock::now();
    while !s.stopped() {
        s.beat(Part::Video);
        if let Some(f) = capture.next(500)? {
            return Ok(Some(f));
        }
        ensure_open(window)?;
        // 前面にあるのに1枚も来ないなら、この窓は録れていない。黙って待たない
        if !in_front(window) {
            since = clock::now();
        }
        ensure!(clock::now() - since < 10 * SECOND, "no frames are arriving");
    }
    Ok(None)
}

struct Film<'a> {
    s: &'a Shared,
    gpu: Gpu,
    capture: Capture,
    converter: Converter,
    press: Press,
    target: (u32, u32),
    v: &'a Video,
    every: Ticks,
    /// 次のコマを取る予定の時刻。前のコマからの間隔で決めると、130fps のゲームで 65fps になってしまう。
    due: Ticks,
    /// 最後のキーフレーム。
    key: Ticks,
    thrift: Thrift,
}

impl Film<'_> {
    fn roll(&mut self, first: Frame, window: HWND, still: &mut Still) -> Result<()> {
        let (mut heard, mut moved, mut next) = (clock::now(), 0, Some(first));
        while !self.s.stopped() {
            self.s.beat(Part::Video);
            self.press.check()?;
            if crate::fault("frames") {
                std::thread::sleep(Duration::from_millis(200));
                bail!("no frames are arriving");
            }
            while crate::fault("hang") {
                std::thread::sleep(Duration::from_millis(50));
            }
            let frame = match next.take() {
                Some(f) => Some(f),
                None => self.capture.next(500)?,
            };
            let Some(frame) = frame else {
                ensure_open(window)?;
                if in_front(window) && clock::now() - heard > still.patience {
                    crate::log("video: no frames for a while; starting over");
                    if still.retry(moved) {
                        self.s.complain(Part::Video, tr("The picture may be frozen", "映像が止まっているかもしれません").to_string());
                    }
                    return Ok(());
                }
                continue;
            };
            heard = clock::now();
            moved += 1;
            still.moves(moved);
            self.s.seen.fetch_add(1, Relaxed);
            self.take(frame)?;
        }
        Ok(())
    }

    /// 届いた1コマを、録るなら縮めて圧縮に渡す。
    fn take(&mut self, frame: Frame) -> Result<()> {
        if let Some(on) = self.thrift.see(frame.time) {
            if crate::tracing() {
                crate::log(&format!("thrift: {on}"));
            }
            drop(frame);
            return self.capture.thrifty(on);
        }
        let time = frame.time;
        if time < self.due - self.every * if self.thrift.on { 75 } else { 35 } / 100 {
            return Ok(());
        }
        if frame.size != self.converter.source() {
            self.converter = Converter::new(&self.gpu, frame.size, self.target, self.v.fps)?;
            self.s.outgrown.store(outgrown(frame.size, self.target, self.v), Relaxed);
        }
        self.press.expect();
        let Some(surface) = self.press.encoder.surface()? else {
            self.s.dropped.fetch_add(1, Relaxed);
            return Ok(());
        };
        self.converter.run(&frame.texture, &surface.texture, surface.slice)?;
        // 変換の命令を GPU に渡し終えてから返す。先に返すと、次のコマで上書きされる
        unsafe { self.gpu.context.Flush() };
        let hold = self.thrift.on.then_some(frame);
        let is_key = time - self.key >= SECOND;
        if self.press.feed(surface, time, is_key)? {
            // 遅れたら、予定をそこからやり直す
            self.due = if time - self.due > self.every { time + self.every } else { self.due + self.every };
            if is_key {
                self.key = time;
            }
            self.s.frames.fetch_add(1, Relaxed);
        } else {
            // 圧縮が追いつかない。ゲームを待たせず、このコマを捨てる
            self.s.dropped.fetch_add(1, Relaxed);
        }
        if hold.is_some() {
            let left = self.due - self.every * 65 / 100 - clock::now();
            if left > 0 {
                std::thread::sleep(Duration::from_nanos(left as u64 * 100));
            }
        }
        Ok(())
    }
}

/// 圧縮を受け持つスレッドと、そこへの渡し口。
struct Press {
    encoder: Arc<VideoEncoder>,
    to: Option<SyncSender<(Surface, Ticks, bool)>>,
    worker: Option<std::thread::JoinHandle<()>>,
    failed: Arc<AtomicBool>,
    waiting: Arc<Waiting>,
}

/// 結果が返るのを待ち始めた時刻と、それから渡そうとしたコマの数。
#[derive(Default)]
struct Waiting {
    since: AtomicI64,
    frames: AtomicU32,
}

impl Press {
    fn new(gpu: &Gpu, size: (u32, u32), v: &Video, out: &Sender<Item>) -> Result<Self> {
        let encoder = Arc::new(VideoEncoder::new(gpu, size, v)?);
        let (to, from) = sync_channel(2);
        let (failed, waiting) = (Arc::new(AtomicBool::new(false)), Arc::new(Waiting::default()));
        let (e, f, o, w, every) = (encoder.clone(), failed.clone(), out.clone(), waiting.clone(), SECOND / Ticks::from(v.fps));
        let worker = thread("encode", THREAD_PRIORITY_ABOVE_NORMAL, move || {
            if let Err(why) = encode(&e, &from, &o, every, &w) {
                crate::log(&format!("encoder: {why:#}"));
                f.store(true, Relaxed);
            }
            e.stop();
        })?;
        Ok(Self { encoder, to: Some(to), worker: Some(worker), failed, waiting })
    }
    fn check(&self) -> Result<()> {
        ensure!(!self.failed.load(Relaxed), "the GPU encoder stopped");
        // エラーも結果も返さずに固まることがある
        let since = self.waiting.since.load(Relaxed);
        ensure!(since == 0 || self.waiting.frames.load(Relaxed) < 4 || clock::now() - since < STUCK, "the GPU encoder is stuck");
        Ok(())
    }
    /// これからコマを渡す。
    fn expect(&self) {
        self.waiting.since.compare_exchange(0, clock::now(), Relaxed, Relaxed).ok();
        self.waiting.frames.fetch_add(1, Relaxed);
    }
    /// 渡せたら真。詰まっていれば待たずに偽。
    fn feed(&self, surface: Surface, time: Ticks, key: bool) -> Result<bool> {
        match self.to.as_ref().expect("open").try_send((surface, time, key)) {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => Ok(false),
            Err(TrySendError::Disconnected(_)) => bail!("the GPU encoder stopped"),
        }
    }
    fn finish(&mut self, broken: bool) {
        self.to = None;
        if broken {
            // 合図を待ったまま固まっていても、これで戻ってくる
            self.encoder.shut_down();
        }
        if let Some(w) = self.worker.take() {
            join(w, Duration::from_secs(3));
        }
    }
}

fn encode(e: &VideoEncoder, from: &Receiver<(Surface, Ticks, bool)>, out: &Sender<Item>, every: Ticks, waiting: &Waiting) -> Result<()> {
    loop {
        // 合図が来なくなった状態。shut_down しても戻らない最悪の形にする
        while crate::fault("encoder") {
            std::thread::sleep(Duration::from_millis(50));
        }
        match e.wait()? {
            Step::NeedInput => {
                let Ok((surface, pts, key)) = from.recv() else { return Ok(()) };
                e.send(surface, pts, every, key)?;
            }
            Step::Output(p) => {
                waiting.since.store(0, Relaxed);
                waiting.frames.store(0, Relaxed);
                if out.send(Item::Video(p, every)).is_err() {
                    return Ok(());
                }
            }
            Step::Nothing | Step::Done => {}
        }
    }
}
