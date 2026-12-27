//! 録画の統括。映像・音声・書き込みを別のスレッドで動かし、止まったものだけを作り直す。

use zanzo_core::lang::tr;
use crate::audio::Loopback;
use crate::capture::Capture;
use crate::clock;
use crate::encode::{AudioEncoder, CHANNELS, Packet, RATE, Step, Surface, VideoEncoder, start_media};
use crate::gpu::{Converter, Gpu, fit};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, GetThreadTimes, SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, GetForegroundWindow, IsIconic, IsWindow};
use zanzo_core::align::Aligner;
use zanzo_core::config::Config;
use zanzo_core::protocol::{Health, Status};
use zanzo_core::media::Sample;
use zanzo_core::ring::{Format, Writer};
use zanzo_core::{SECOND, Ticks, tf};

/// 空き容量がこれを切ったら録画を止める。
const MIN_FREE: u64 = 5 << 30;
/// 渡したコマの結果がこれだけ返らなければ、圧縮が固まったとみなす。
const STUCK: Ticks = 2 * SECOND;

/// 作り直しが効いたとみなす、届いた数。映像はコマ、音は受け取った数（10ミリ秒ごと）で、どちらも1〜2秒ぶん。
/// 1つ届いただけで効いたことにすると、すぐ止まるのを繰り返しても、いつまでも知らせない。
const ENOUGH: [u64; 2] = [60, 100];
/// 前面のゲームからこれだけ長くコマが来なければ、取り込みを作り直してみる。
const PATIENCE: Ticks = 10 * SECOND;

/// 不調の出どころ。直ったら、その分だけを取り下げる。
#[derive(Clone, Copy)]
enum Part {
    Video,
    Audio,
    Disk,
}

enum Item {
    Video(Packet, Ticks),
    AudioEntry(Vec<u8>),
    /// 自分の声を重ねたものか、時刻、中身。
    Audio(bool, Ticks, Vec<u8>),
    Flush(SyncSender<std::result::Result<(), String>>),
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// 届いたコマ。そのうち録ったものが `frames`。
    seen: AtomicU64,
    frames: AtomicU64,
    dropped: AtomicU64,
    restarts: AtomicU32,
    video: AtomicU32,
    audio: AtomicU32,
    mic: Arc<AtomicU32>,
    drift_us: AtomicI64,
    size: AtomicU64,
    bytes: AtomicU64,
    first: AtomicI64,
    last: AtomicI64,
    /// 届いたデータの数。映像と音。
    arrived: [AtomicU64; 2],
    /// 不調を知らせたときの `arrived`。そこから続けて届けば、直ったとみなす。
    blamed: [AtomicU64; 2],
    encoder: Mutex<String>,
    trouble: Mutex<[Option<String>; 3]>,
}

fn health(v: &AtomicU32) -> Health {
    match v.load(Relaxed) {
        0 => Health::Off,
        1 => Health::Good,
        _ => Health::Restarting,
    }
}

pub struct Recorder {
    shared: Arc<Shared>,
    items: Option<Sender<Item>>,
    threads: Vec<JoinHandle<()>>,
    pub window: isize,
    pub game: String,
    /// 録画中のデータの場所と番号。設定が途中で変わっても、これは変わらない。
    pub dir: PathBuf,
    pub session: u64,
    /// 音も録っているか。設定が途中で変わっても、これは変わらない。
    pub audio: bool,
    started: Ticks,
    keep: Ticks,
    recipe: Recipe,
}

/// 録画の途中では変えられない設定。違うものになったら、録り直す。
#[derive(PartialEq)]
pub struct Recipe(zanzo_core::config::Video, zanzo_core::config::Audio, PathBuf, Ticks);

impl Recipe {
    fn of(c: &Config) -> Self {
        // 声を入れるかは、保存するときに決める
        Self(c.video.clone(), zanzo_core::config::Audio { voice: true, ..c.audio.clone() }, c.buffer.clone(), c.keep())
    }
}

pub struct Flushing(Receiver<std::result::Result<(), String>>);

impl Flushing {
    pub fn wait(self) -> Result<()> {
        self.0.recv_timeout(Duration::from_secs(5)).context("writing timed out")?.map_err(|e| anyhow::anyhow!("{}: {e}", tr("Cannot write the recording", "録画データを書けません")))
    }
}

fn thread(name: &str, priority: THREAD_PRIORITY, f: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>> {
    let label = name.to_string();
    Ok(std::thread::Builder::new().name(name.into()).stack_size(256 << 10).spawn(move || {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok();
            SetThreadPriority(GetCurrentThread(), if crate::trying("nothr") { THREAD_PRIORITY(0) } else { priority }).ok();
            // 録画用の順番で動かしてもらう。だめでも普通に動く
            if priority.0 > 0 && !crate::trying("nommcss") {
                AvSetMmThreadCharacteristicsW(windows::core::w!("Capture"), &mut 0).ok();
            }
        }
        f();
        if crate::tracing() {
            crate::log(&format!("{label}: CPU {:.0}ms", cpu_ms()));
        }
    })?)
}

/// このスレッドが使った CPU 時間。
fn cpu_ms() -> f64 {
    let mut t = [Default::default(); 4];
    let [a, b, k, u] = &mut t;
    unsafe { GetThreadTimes(GetCurrentThread(), a, b, k, u) }.ok();
    let ms = |f: &windows::Win32::Foundation::FILETIME| ((u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)) as f64 / 10_000.0;
    ms(k) + ms(u)
}

pub fn free_space(dir: &Path) -> Option<u64> {
    let mut free = 0;
    let dir = windows::core::HSTRING::from(dir);
    unsafe { GetDiskFreeSpaceExW(&dir, Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// 失敗を続けたときの待ち時間。
fn wait_before_retry(tries: u32) -> Duration {
    Duration::from_millis(match tries {
        0 => 250,
        1 => 1000,
        _ => 5000,
    })
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    fn pause(&self, d: Duration) {
        let until = std::time::Instant::now() + d;
        while !self.stopped() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn complain(&self, part: Part, why: impl Into<Option<String>>) {
        let why = why.into();
        if let (Some(b), Some(n)) = (self.blamed.get(part as usize), self.arrived.get(part as usize))
            && why.is_some()
        {
            b.store(n.load(Relaxed), Relaxed);
        }
        self.trouble.lock().unwrap()[part as usize] = why;
    }
    /// データが届いた。作り直した直後の数個だけでは、不調を取り下げない。
    fn arrive(&self, part: Part, n: u64) {
        let i = part as usize;
        let all = self.arrived[i].fetch_add(n, Relaxed) + n;
        if all - self.blamed[i].load(Relaxed) >= ENOUGH[i] / 2 {
            self.complain(part, None);
        }
    }
    /// `run` を、止めるように言われるまで動かし続ける。落ちたら間を空けてやり直す。
    fn keep_alive(&self, part: Part, what: &str, state: &AtomicU32, mut run: impl FnMut() -> Result<()>) {
        let mut tries = 0;
        let arrived = || self.arrived[part as usize].load(Relaxed);
        while !self.stopped() {
            let before = arrived();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut run)).unwrap_or_else(|_| Err(anyhow::anyhow!("internal error")));
            if self.stopped() {
                break;
            }
            // 正常に戻ってきたのは、静止画面を念のため作り直すとき。失敗には数えない
            if r.is_ok() || arrived() >= before + ENOUGH[part as usize] {
                tries = 0;
            }
            state.store(2, Relaxed);
            self.restarts.fetch_add(1, Relaxed);
            if let Err(e) = r {
                crate::log(&format!("{}: {e:#}", ["video", "audio", "disk"][part as usize]));
                if tries >= 1 {
                    self.complain(part, tf!("{what} capture stopped: {e:#}", "{what}の取り込みが止まりました: {e:#}"));
                }
            }
            self.pause(wait_before_retry(tries));
            tries += 1;
        }
        state.store(0, Relaxed);
    }
}

impl Recorder {
    pub fn start(c: &Config, game: &str, window: isize) -> Result<Self> {
        zanzo_pc::buffers::begin(&c.buffer, c.keep()).ok();
        std::fs::create_dir_all(&c.buffer).with_context(|| format!("{}: {}", tr("Cannot write to", "書けません"), c.buffer.display()))?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = channel();
        let format = Format { audio_rate: RATE, epoch_ms: clock::epoch_ms(), game: game.into(), ..Format::default() };
        let session = format.epoch_ms as u64 + clock::now() as u64 / 10_000;
        let writer = Writer::create(&c.buffer, session, c.keep() + SECOND * 4, format)
            .with_context(|| format!("{}: {}", tr("Cannot write to", "書けません"), c.buffer.display()))?;
        // 期限の切れた録画を消した後で調べる。それで足りるかもしれない
        ensure!(free_space(&c.buffer).context(tr("Cannot read the free space of the buffer drive", "録画先の空き容量が分かりません"))? >= MIN_FREE, "{}", tr("Not enough free space (5 GB needed)", "空き容量が足りません（5GB 以上必要です）"));
        let mut threads = Vec::new();
        let (s, dir) = (shared.clone(), c.buffer.clone());
        threads.push(thread("write", THREAD_PRIORITY(0), move || write(&s, &rx, writer, &dir))?);
        let (s, t, v) = (shared.clone(), tx.clone(), c.video.clone());
        threads.push(thread("capture", THREAD_PRIORITY_ABOVE_NORMAL, move || {
            // 作り直しても録画の大きさは変えない。変えると、前の分とつながらなくなる
            let mut size = None;
            let mut patience = (PATIENCE, 0);
            s.keep_alive(Part::Video, tr("Video", "映像"), &s.video, || film(&s, &t, window, &v, &mut size, &mut patience));
        })?);
        if c.audio.enabled {
            let (s, t, kbps) = (shared.clone(), tx.clone(), c.audio.kbps);
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(HWND(window as _), Some(&mut pid)) };
            let (game, mic) = (c.audio.only_game.then_some(pid), c.audio.mic);
            threads.push(thread("sound", THREAD_PRIORITY_HIGHEST, move || {
                s.keep_alive(Part::Audio, tr("Audio", "音"), &s.audio, || listen(&s, &t, kbps, game, mic));
            })?);
        }
        Ok(Self { shared, items: Some(tx), threads, window, game: game.into(), dir: c.buffer.clone(), session, audio: c.audio.enabled, started: clock::now(), keep: c.keep(), recipe: Recipe::of(c) })
    }

    /// 今までの分を、他から読めるように書き出させる。終わるのは [`Flushing::wait`] で待つ。
    pub fn flush(&self) -> Result<Flushing> {
        let (tx, rx) = sync_channel(1);
        self.items.as_ref().context(tr("Not recording", "録画していません"))?.send(Item::Flush(tx)).ok().context("writing has stopped")?;
        Ok(Flushing(rx))
    }

    /// 自分から録画をやめた（空き容量が足りないなど）。
    pub fn gave_up(&self) -> bool {
        self.shared.stopped()
    }

    /// 今の設定のとおりに録っているか。
    pub fn follows(&self, c: &Config) -> bool {
        self.recipe == Recipe::of(c)
    }

    pub fn alive(&self) -> bool {
        unsafe { IsWindow(Some(HWND(self.window as _))) }.as_bool()
    }

    pub fn status(&self) -> Status {
        let s = &self.shared;
        let size = s.size.load(Relaxed);
        let (first, last) = (s.first.load(Relaxed), s.last.load(Relaxed));
        Status {
            recording: true,
            game: self.game.clone(),
            video: health(&s.video),
            audio: health(&s.audio),
            mic: health(&s.mic),
            width: (size >> 32) as u32,
            height: size as u32,
            encoder: s.encoder.lock().unwrap().clone(),
            seen: s.seen.load(Relaxed),
            frames: s.frames.load(Relaxed),
            dropped: s.dropped.load(Relaxed),
            seconds: zanzo_core::to_secs(clock::now() - self.started),
            buffered_seconds: zanzo_core::to_secs((last - first).clamp(0, self.keep)),
            buffer_bytes: s.bytes.load(Relaxed),
            restarts: s.restarts.load(Relaxed),
            audio_drift_ms: s.drift_us.load(Relaxed) as f64 / 1000.0,
            trouble: s.trouble.lock().unwrap().iter().flatten().next().cloned(),
            buffer: self.dir.display().to_string(),
        }
    }
}

/// 終わるのを待つ。固まっていたら置いていく。
fn join(t: JoinHandle<()>, limit: Duration) {
    let until = std::time::Instant::now() + limit;
    while !t.is_finished() {
        if std::time::Instant::now() > until {
            crate::log(&format!("{} did not stop; leaving it behind", t.thread().name().unwrap_or("?")));
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    t.join().ok();
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        self.items = None;
        for t in self.threads.drain(..).rev() {
            join(t, Duration::from_secs(8));
        }
    }
}

// ---------------------------------------------------------------- 映像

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
            let change = if self.on { self.late >= 2 } else { fast && !crate::trying("nothrift") && t > self.rest && self.since > 0 };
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

fn film(s: &Shared, out: &Sender<Item>, window: isize, v: &zanzo_core::config::Video, fixed: &mut Option<(u32, u32)>, (patience, stills): &mut (Ticks, u32)) -> Result<()> {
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

    s.video.store(1, Relaxed);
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
            if crate::trying("noconv") {
                continue;
            }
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

// ---------------------------------------------------------------- 音声

fn listen(s: &Shared, out: &Sender<Item>, kbps: u32, game: Option<u32>, mic: bool) -> Result<()> {
    start_media()?;
    let sound = Loopback::new(game)?;
    if !sound.steady {
        crate::log("process loopback is unavailable; recording the output device");
    }
    let mut aac = AudioEncoder::new(kbps)?;
    out.send(Item::AudioEntry(aac.entry.clone())).ok().context("writing stopped")?;
    let origin = clock::now();
    let mut place = Aligner::new(origin);
    let mut voice = mic.then(|| Voice::new(s, kbps, origin)).transpose()?;
    let mut pcm: Vec<i16> = Vec::with_capacity(RATE as usize);
    // AAC は1024サンプルごと
    let at = |n: i64| origin + (n * 1024) * SECOND / Ticks::from(RATE);
    s.audio.store(1, Relaxed);
    let (mut heard, mut looked, mut retried) = (origin, origin, origin);
    let (mut trace, mut lag) = (if crate::tracing() { 500 } else { 0 }, Vec::new());
    let (mut calm, mut onset) = (0u32, Vec::new());
    while !s.stopped() {
        // 音は10msごとに届き、Windows は3つ（30ms）しか取っておいてくれない。大きなバッファを頼んでも変わらない。
        // 起きる回数を減らそうと間を空けると抜け落ちるので、来るたびに受け取る
        let n = sound.read(100, |b, data| {
            if trace > 0
                && let Some(t) = b.time
            {
                trace -= 1;
                lag.push((clock::now() - t) / 10_000 - data.len() as i64 / 96);
            }
            if crate::tracing()
                && let Some(t) = b.time
            {
                // 検査用の窓の音（毎秒ちょうど）が、生のデータで何ミリ秒の位置にあるか
                for (i, f) in data.chunks_exact(2).enumerate() {
                    if f[0].abs() >= 0.004 && calm > 14_400 {
                        onset.push((t + i as Ticks * SECOND / 48_000).rem_euclid(SECOND) / 10_000);
                    }
                    calm = if f[0].abs() < 0.004 { calm + 1 } else { 0 };
                }
            }
            if b.silent {
                let t = b.time.unwrap_or_else(|| place.end());
                place.push(Some(t), &[], &mut pcm);
                place.fill(t + data.len() as Ticks / CHANNELS as Ticks * SECOND / Ticks::from(RATE), &mut pcm);
            } else {
                place.push(b.time, data, &mut pcm);
            }
        })?;
        let n = if crate::fault("audio") { 0 } else { n };
        let now = clock::now();
        if n > 0 {
            heard = now;
            s.arrive(Part::Audio, n.into());
        } else if now - heard > 2 * SECOND {
            if sound.steady {
                // この録り方は無音でもデータが来続ける。来ないなら止まっている
                bail!("no audio is arriving");
            }
            heard = now;
        }
        // 機器の音をそのまま録っている間は、出力先の切り替えに自分で付いていく
        if !sound.steady && now - looked > 3 * SECOND {
            looked = now;
            ensure!(sound.still_default(), "the default audio device changed");
            if now - retried > 60 * SECOND {
                retried = now;
                ensure!(!Loopback::can_be_steady(), "switching back to process loopback");
            }
        }
        // 機器の音は、何も鳴っていないと届かない。その間は無音で埋める。
        // 本来いつも届く録り方で来ないのは故障なので、埋めない。埋めると、録れているように見えてしまう
        if !sound.steady {
            place.fill(now - SECOND / 2, &mut pcm);
        }
        s.drift_us.store((place.drift_ms() * 1000.0) as i64, Relaxed);
        // 圧縮は、50msぶんまとめて頼む
        if pcm.len() < RATE as usize / 20 * CHANNELS {
            continue;
        }
        let mut gone = false;
        aac.push(&pcm, |i, data| gone |= out.send(Item::Audio(false, at(i as i64), data.to_vec())).is_err())?;
        if let Some(v) = &mut voice {
            v.mix(&pcm, place.end(), |i, data| gone |= out.send(Item::Audio(true, at(i as i64), data.to_vec())).is_err())?;
        }
        pcm.clear();
        if gone {
            return Ok(());
        }
    }
    if !onset.is_empty() {
        crate::log(&format!("raw audio onsets (ms into the second): {onset:?}"));
    }
    if place.gaps + place.overlaps > 0 {
        crate::log(&format!("audio: {} gaps, {} overlaps", place.gaps, place.overlaps));
    }
    if !lag.is_empty() {
        lag.sort_unstable();
        crate::log(&format!("audio arrival (ms): min {} median {} max {}", lag[0], lag[lag.len() / 2], lag[lag.len() - 1]));
    }
    Ok(())
}

/// 録っている音に、マイクの音を重ねた、もう1本の音を作る。
///
/// マイクが無い・抜かれた間は、声の所を無音にして続ける。録画も、元の音も、巻き込まない。
struct Voice {
    mic: Receiver<Heard>,
    state: Arc<AtomicU32>,
    place: Aligner,
    aac: AudioEncoder,
    /// まだ重ねていない分。どちらも同じ時刻から始まる。
    game: std::collections::VecDeque<i16>,
    mine: Vec<i16>,
}

/// マイクから届いた1かたまり。中身が空なら無音。
struct Heard {
    time: Option<Ticks>,
    frames: usize,
    data: Vec<f32>,
}

/// マイクを開いて読む。開くのに時間がかかることがあるので、元の音を受け取るスレッドではやらない。
/// 受け取る側がいなくなったら終わる。
fn hear(state: &AtomicU32, out: &SyncSender<Heard>) {
    let (mut told, test) = (false, crate::trying("micbeep"));
    while !told_gone(out) {
        let r = (|| -> Result<()> {
            let mic = Loopback::mic()?;
            let (mut heard, mut looked, mut gone) = (clock::now(), clock::now(), false);
            while !gone {
                let n = mic.read(100, |b, data| {
                    let frames = data.len() / CHANNELS;
                    let mut data = if b.silent { Vec::new() } else { data.to_vec() };
                    // 検査では、部屋の音を残さない。毎秒の頭に鳴る合図に差し替えて、位置だけを確かめる
                    if test && let Some(t) = b.time {
                        let on = |i: usize| (t + (i / CHANNELS) as Ticks * SECOND / Ticks::from(RATE)).rem_euclid(SECOND) < SECOND / 20;
                        data = (0..frames * CHANNELS).map(|i| if on(i) { 0.3 } else { 0.0 }).collect();
                    }
                    // 詰まっているときは捨てる。後で無音になる
                    gone |= matches!(out.try_send(Heard { time: b.time, frames, data }), Err(TrySendError::Disconnected(_)));
                })?;
                let now = clock::now();
                if n > 0 {
                    (heard, told) = (now, false);
                    state.store(1, Relaxed);
                }
                // マイクは、静かでもデータが来続ける。来ないなら、抜けたか止まっている
                ensure!(now - heard < 2 * SECOND, "the microphone went quiet");
                if now - looked > 3 * SECOND {
                    looked = now;
                    ensure!(mic.still_default(), "the default microphone changed");
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            state.store(2, Relaxed);
            // つなぎ直しは続くので、記録は1回だけ
            if !std::mem::replace(&mut told, true) {
                crate::log(&format!("mic: {e:#}"));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
/// 受け取る側がいないか。空の知らせを送ってみる。
fn told_gone(out: &SyncSender<Heard>) -> bool {
    matches!(out.try_send(Heard { time: None, frames: 0, data: Vec::new() }), Err(TrySendError::Disconnected(_)))
}

impl Voice {
    fn new(s: &Shared, kbps: u32, origin: Ticks) -> Result<Self> {
        let (tx, mic) = sync_channel(64);
        let state = s.mic.clone();
        thread("mic", THREAD_PRIORITY_HIGHEST, move || hear(&state, &tx))?;
        Ok(Self { mic, state: s.mic.clone(), place: Aligner::new(origin), aac: AudioEncoder::new(kbps)?, game: Default::default(), mine: Vec::new() })
    }
    fn mix(&mut self, game: &[i16], end: Ticks, out: impl FnMut(u64, &[u8])) -> Result<()> {
        self.game.extend(game);
        for h in self.mic.try_iter().filter(|h| h.frames > 0) {
            let t = h.time.unwrap_or_else(|| self.place.end());
            self.place.push(Some(t), &h.data, &mut self.mine);
            if h.data.is_empty() {
                self.place.fill(t + h.frames as Ticks * SECOND / Ticks::from(RATE), &mut self.mine);
            }
        }
        // マイクは少し遅れて届く。待ちすぎると、声の入った音だけが遅れて残る
        let live = self.state.load(Relaxed) == 1;
        self.place.fill(if live { end - SECOND / 5 } else { end }, &mut self.mine);
        let n = self.game.len().min(self.mine.len()) / CHANNELS * CHANNELS;
        let both: Vec<i16> = self.game.drain(..n).zip(self.mine.drain(..n)).map(|(a, b)| a.saturating_add(b)).collect();
        self.aac.push(&both, out)
    }
}

// ---------------------------------------------------------------- 書き込み

fn write(s: &Shared, rx: &Receiver<Item>, mut w: Writer, dir: &Path) {
    let mut checked = clock::now();
    let mut logged = 0;
    let audio_len = 1024 * SECOND / Ticks::from(RATE);
    let sample = |pts, duration, key| Sample { source: 0, offset: 0, size: 0, pts, dts: pts, duration, key };
    loop {
        let item = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(i) => Some(i),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let before = w.bytes();
        let r = match item {
            Some(Item::Video(p, d)) => {
                let size = s.size.load(Relaxed);
                let changed = p.entry.as_ref().map_or(Ok(()), |e| w.video_format(e, (size >> 32) as u32, size as u32));
                s.arrive(Part::Video, 1);
                s.first.compare_exchange(0, p.pts, Relaxed, Relaxed).ok();
                s.last.fetch_max(p.pts, Relaxed);
                changed.and(w.video(&sample(p.pts, d, p.key), &p.data))
            }
            Some(Item::Audio(voiced, pts, data)) => {
                s.last.fetch_max(pts, Relaxed);
                w.audio(voiced, &sample(pts, audio_len, true), &data)
            }
            Some(Item::AudioEntry(e)) => w.audio_format(&e),
            Some(Item::Flush(reply)) => {
                let r = w.flush();
                reply.send(r.as_ref().map(|()| ()).map_err(ToString::to_string)).ok();
                r
            }
            None => Ok(()),
        };
        let r = if crate::fault("disk") { w.lose() } else { r };
        match r {
            Err(e) => {
                // コマごとに失敗し続けるので、記録は時々にする
                if clock::now() - logged > 10 * SECOND {
                    logged = clock::now();
                    crate::log(&format!("write: {e}"));
                }
                s.complain(Part::Disk, tf!("Cannot write the recording: {e}", "録画データを書けません: {e}"));
            }
            Ok(()) if w.bytes() != before => {
                s.bytes.store(w.bytes(), Relaxed);
                s.complain(Part::Disk, None);
            }
            Ok(()) => {}
        }
        if clock::now() - checked > 10 * SECOND {
            checked = clock::now();
            match free_space(dir) {
                Some(free) if free < MIN_FREE => {
                    s.complain(Part::Disk, tr("Recording stopped: less than 5 GB free", "空き容量が 5GB を切ったので、録画を止めました").to_string());
                    s.stop.store(true, Relaxed);
                    break;
                }
                Some(_) => {}
                None => s.complain(Part::Disk, tr("The buffer drive is gone", "録画先が見つかりません").to_string()),
            }
        }
    }
    if let Err(e) = w.flush() {
        crate::log(&format!("write: {e}"));
    }
}
