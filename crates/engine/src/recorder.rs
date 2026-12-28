//! 録画の統括。映像・音声・書き込みを別のスレッドで動かし、止まったものだけを作り直す。

use zanzo_core::lang::tr;
use crate::clock;
use crate::encode::{Packet, RATE};
use crate::film::{Memory, film};
use crate::listen::listen;
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, GetThreadTimes, SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
use zanzo_core::config::Config;
use zanzo_core::protocol::{Health, Status};
use zanzo_core::media::Sample;
use zanzo_core::ring::{Format, Writer};
use zanzo_core::{SECOND, Ticks, tf};

/// 空き容量がこれを切ったら録画を止める。
const MIN_FREE: u64 = 5 << 30;

/// 作り直しが効いたとみなす、届いた数。映像はコマ、音は受け取った数（10ミリ秒ごと）で、どちらも1〜2秒ぶん。
/// 1つ届いただけで効いたことにすると、すぐ止まるのを繰り返しても、いつまでも知らせない。
const ENOUGH: [u64; 2] = [60, 100];

/// スレッドがこれだけ長く応えなければ、固まったとみなす。
const HUNG: Ticks = 15 * SECOND;
/// これだけ応えなければ、まだ作り直さないが、調子がよいとは言わない。その間に保存したものを、成功したと思わせないため。
const SLOW: Ticks = 3 * SECOND;
/// この間に何度も止まったら、そのたびに直っていても知らせる。
const OFTEN: (Ticks, usize) = (300 * SECOND, 3);

/// 不調の出どころ。直ったら、その分だけを取り下げる。
#[derive(Clone, Copy)]
pub enum Part {
    Video,
    Audio,
    Disk,
}

pub enum Item {
    Video(Packet, Ticks),
    AudioEntry(Vec<u8>),
    /// 自分の声を重ねたものか、時刻、中身。
    Audio(bool, Ticks, Vec<u8>),
    Flush(SyncSender<std::result::Result<(), String>>),
}

#[derive(Default)]
pub struct Shared {
    pub stop: AtomicBool,
    /// 届いたコマ。そのうち録ったものが `frames`。
    pub seen: AtomicU64,
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    pub restarts: AtomicU32,
    pub video: Lamp,
    pub audio: Lamp,
    pub mic: Arc<Lamp>,
    pub drift_us: AtomicI64,
    pub size: AtomicU64,
    pub bytes: AtomicU64,
    pub first: AtomicI64,
    pub last: AtomicI64,
    /// 届いたデータの数。映像と音。
    pub arrived: [AtomicU64; 2],
    /// 不調を知らせたときの `arrived`。そこから続けて届けば、直ったとみなす。
    pub blamed: [AtomicU64; 2],
    /// 各スレッドが最後に動いた時刻。始まる前は 0。
    beats: [AtomicI64; 3],
    /// 録画の大きさより、窓がずっと大きくなった。
    pub outgrown: AtomicBool,
    pub encoder: Mutex<String>,
    pub trouble: Mutex<[Option<String>; 3]>,
}

/// スレッドの間で見せ合う調子。
#[derive(Default)]
pub struct Lamp(AtomicU32);

impl Lamp {
    pub fn set(&self, h: Health) {
        self.0.store(h as u32, Relaxed);
    }
    pub fn get(&self) -> Health {
        [Health::Off, Health::Good, Health::Restarting][self.0.load(Relaxed) as usize]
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

pub fn thread(name: &str, priority: THREAD_PRIORITY, f: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>> {
    let label = name.to_string();
    Ok(std::thread::Builder::new().name(name.into()).stack_size(256 << 10).spawn(move || {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok();
            SetThreadPriority(GetCurrentThread(), priority).ok();
            // 録画用の順番で動かしてもらう。だめでも普通に動く
            if priority.0 > 0 {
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

fn free_space(dir: &Path) -> Option<u64> {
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
    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    /// 最後に動いてからの時間。始まる前は 0。
    fn silence(&self, part: Part) -> Ticks {
        match self.beats[part as usize].load(Relaxed) {
            0 => 0,
            at => clock::now() - at,
        }
    }
    /// 固まっていないことを示す。
    pub fn beat(&self, part: Part) {
        self.beats[part as usize].store(clock::now(), Relaxed);
    }
    fn pause(&self, part: Part, d: Duration) {
        let until = std::time::Instant::now() + d;
        while !self.stopped() && std::time::Instant::now() < until {
            self.beat(part);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    pub fn complain(&self, part: Part, why: impl Into<Option<String>>) {
        let why = why.into();
        if let (Some(b), Some(n)) = (self.blamed.get(part as usize), self.arrived.get(part as usize))
            && why.is_some()
        {
            b.store(n.load(Relaxed), Relaxed);
        }
        self.trouble.lock().unwrap()[part as usize] = why;
    }
    /// データが届いた。作り直した直後の数個だけでは、不調を取り下げない。
    pub fn arrive(&self, part: Part, n: u64) {
        let i = part as usize;
        let all = self.arrived[i].fetch_add(n, Relaxed) + n;
        if all - self.blamed[i].load(Relaxed) >= ENOUGH[i] / 2 {
            self.complain(part, None);
        }
    }
    /// `run` を、止めるように言われるまで動かし続ける。落ちたら間を空けてやり直す。
    fn keep_alive(&self, part: Part, what: &str, state: &Lamp, mut run: impl FnMut() -> Result<()>) {
        let (mut tries, mut stops) = (0, Vec::new());
        let arrived = || self.arrived[part as usize].load(Relaxed);
        while !self.stopped() {
            self.beat(part);
            let before = arrived();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut run)).unwrap_or_else(|_| Err(anyhow::anyhow!("internal error")));
            if self.stopped() {
                break;
            }
            // 正常に戻ってきたのは、静止画面を念のため作り直すとき。失敗には数えない
            if r.is_ok() || arrived() >= before + ENOUGH[part as usize] {
                tries = 0;
            }
            state.set(Health::Restarting);
            self.restarts.fetch_add(1, Relaxed);
            if let Err(e) = r {
                crate::log(&format!("{}: {e:#}", ["video", "audio", "disk"][part as usize]));
                let now = clock::now();
                stops.retain(|t| now - t < OFTEN.0);
                stops.push(now);
                if tries >= 1 || stops.len() >= OFTEN.1 {
                    self.complain(part, tf!("{what} capture stopped: {e:#}", "{what}の取り込みが止まりました: {e:#}"));
                }
            }
            self.pause(part, wait_before_retry(tries));
            tries += 1;
        }
        state.set(Health::Off);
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
            let mut memory = Memory::new();
            s.keep_alive(Part::Video, tr("Video", "映像"), &s.video, || film(&s, &t, window, &v, &mut memory));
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

    /// 続けられなくなったスレッドがあれば、その理由と、確かか。録画ごと始め直すしかない。
    pub fn broken(&self) -> Option<(String, bool)> {
        if self.gave_up() {
            return None;
        }
        // 止めていないのに終わっているのは、内部エラー
        if self.threads.iter().any(JoinHandle::is_finished) {
            return Some((tr("Recording stopped because of an internal error", "内部エラーで録画が止まりました").into(), true));
        }
        let hung = |p: Part| self.shared.silence(p) > HUNG;
        let what = [(Part::Disk, tr("the disk", "ディスク")), (Part::Video, tr("the video", "映像")), (Part::Audio, tr("the audio", "音"))].into_iter().find(|x| hung(x.0))?.1;
        // スリープから戻った直後は、どのスレッドもしばらく動いていなかったように見える
        Some((tf!("Recording stopped: {what} is not responding", "録画が止まりました（{what}が応えません）"), false))
    }

    /// 録画の大きさより、窓がずっと大きくなっているか。
    pub fn outgrown(&self) -> bool {
        self.shared.outgrown.load(Relaxed)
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
        let state = |lamp: &Lamp, part| if lamp.get() == Health::Good && s.silence(part) > SLOW { Health::Restarting } else { lamp.get() };
        Status {
            recording: true,
            game: self.game.clone(),
            video: state(&s.video, Part::Video),
            audio: state(&s.audio, Part::Audio),
            mic: s.mic.get(),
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
pub fn join(t: JoinHandle<()>, limit: Duration) {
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

fn write(s: &Shared, rx: &Receiver<Item>, mut w: Writer, dir: &Path) {
    let mut checked = clock::now();
    let mut logged = 0;
    let audio_len = 1024 * SECOND / Ticks::from(RATE);
    let sample = |pts, duration, key| Sample { source: 0, offset: 0, size: 0, pts, dts: pts, duration, key };
    loop {
        s.beat(Part::Disk);
        let item = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(i) => Some(i),
            // 固まって置き去りにしたスレッドがいると、送り口がいつまでも閉じない
            Err(RecvTimeoutError::Timeout) if s.stopped() => break,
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
        assert!(!crate::fault("write"), "trial");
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
