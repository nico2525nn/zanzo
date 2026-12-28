//! 音を取り込み、時刻どおりに並べて圧縮する。マイクは別に受け取り、重ねたものをもう1本作る。

use crate::audio::Loopback;
use crate::clock;
use crate::encode::{AudioEncoder, CHANNELS, RATE, start_media};
use crate::recorder::{Item, Lamp, Part, Shared, thread};
use anyhow::{Context, Result, bail, ensure};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, sync_channel};
use std::time::Duration;
use windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;
use zanzo_core::align::Aligner;
use zanzo_core::protocol::Health;
use zanzo_core::{SECOND, Ticks};

pub fn listen(s: &Shared, out: &Sender<Item>, kbps: u32, game: Option<u32>, mic: bool) -> Result<()> {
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
    s.audio.set(Health::Good);
    let (mut heard, mut looked, mut retried) = (origin, origin, origin);
    while !s.stopped() {
        s.beat(Part::Audio);
        // 音は10msごとに届き、Windows は3つ（30ms）しか取っておいてくれない。大きなバッファを頼んでも変わらない。
        // 起きる回数を減らそうと間を空けると抜け落ちるので、来るたびに受け取る
        let n = sound.read(100, |b, data| {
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
    if place.gaps + place.overlaps > 0 {
        crate::log(&format!("audio: {} gaps, {} overlaps", place.gaps, place.overlaps));
    }
    Ok(())
}

/// 録っている音に、マイクの音を重ねた、もう1本の音を作る。
///
/// マイクが無い・抜かれた間は、声の所を無音にして続ける。録画も、元の音も、巻き込まない。
struct Voice {
    mic: Receiver<Heard>,
    state: Arc<Lamp>,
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
fn hear(state: &Lamp, out: &SyncSender<Heard>) {
    let (mut told, test) = (false, crate::beeping_mic());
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
                    state.set(Health::Good);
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
            state.set(Health::Restarting);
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
        thread("mic", THREAD_PRIORITY_HIGHEST, move || {
            // 内部エラーで終わっても、受け取る側がいる間は続ける
            while std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hear(&state, &tx))).is_err() {
                state.set(Health::Restarting);
                std::thread::sleep(Duration::from_secs(1));
            }
        })?;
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
        let live = self.state.get() == Health::Good;
        self.place.fill(if live { end - SECOND / 5 } else { end }, &mut self.mine);
        let n = self.game.len().min(self.mine.len()) / CHANNELS * CHANNELS;
        let both: Vec<i16> = self.game.drain(..n).zip(self.mine.drain(..n)).map(|(a, b)| a.saturating_add(b)).collect();
        self.aac.push(&both, out)
    }
}
