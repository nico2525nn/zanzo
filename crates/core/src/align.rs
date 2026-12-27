//! 音を実際の時刻の位置に置く。
//!
//! 途切れは無音で埋め、機器の時計のずれは1サンプルずつ足し引きして吸収する。
//! ずれを持ち越さないので、一度の途切れが録画全体の音ズレになることはない。

use crate::{SECOND, Ticks};

const CHANNELS: usize = 2;
/// これを超えるずれは、時計の誤差ではなく途切れや重なりとみなす（50ms）。
const JUMP: i64 = 2400;
/// 平均でこれを超えたら少しずつ直す（5ms）。
const SLACK: f64 = 240.0;
/// 何サンプルごとに1つ足し引きするか（0.2%。聞こえない）。
const STEP: usize = 480;

pub struct Aligner {
    origin: Ticks,
    written: i64,
    average: f64,
    /// 直前まで音が無かった。次の音は、許容幅を使わずにぴったり合わせる。
    fresh: bool,
    pub gaps: u32,
    pub overlaps: u32,
}

impl Aligner {
    /// `origin` を先頭の時刻とする。48kHz ステレオ専用。
    pub fn new(origin: Ticks) -> Self {
        Self { origin, written: 0, average: 0.0, fresh: true, gaps: 0, overlaps: 0 }
    }
    fn frame_at(&self, t: Ticks) -> i64 {
        ((i128::from(t - self.origin)) * 48_000 / i128::from(SECOND)) as i64
    }
    /// 書き終えた所の時刻。
    pub fn end(&self) -> Ticks {
        self.origin + (i128::from(self.written) * i128::from(SECOND) / 48_000) as Ticks
    }
    /// 今の平均のずれ（ミリ秒）。
    pub fn drift_ms(&self) -> f64 {
        self.average / 48.0
    }

    /// 時刻 `t` から始まる音を置く。`t` が無ければ直前の続きとみなす。
    pub fn push(&mut self, t: Option<Ticks>, pcm: &[f32], out: &mut Vec<i16>) {
        let mut pcm = pcm;
        let mut fix = 0;
        if let Some(t) = t {
            let off = self.frame_at(t) - self.written;
            let jump = if self.fresh { 0 } else { JUMP };
            if off > jump {
                self.gaps += u32::from(!self.fresh);
                self.silence(off, out);
                self.average = 0.0;
                if self.frame_at(t) - self.written > JUMP {
                    // 埋めきれないほど空いた（スリープ明けなど）。続きは次の回に埋める
                    return;
                }
            } else if off < -jump {
                self.overlaps += u32::from(!self.fresh);
                self.average = 0.0;
                pcm = &pcm[(off.unsigned_abs() as usize * CHANNELS).min(pcm.len())..];
            } else {
                self.average += (off as f64 - self.average) * 0.05;
                if self.average.abs() > SLACK {
                    fix = self.average.signum() as i32;
                }
            }
        }
        self.fresh &= pcm.is_empty();
        for (i, f) in pcm.chunks_exact(CHANNELS).enumerate() {
            let nudge = fix != 0 && i % STEP == STEP - 1;
            if nudge && fix < 0 {
                continue;
            }
            for _ in 0..if nudge { 2 } else { 1 } {
                out.extend(f.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
                self.written += 1;
            }
        }
    }

    /// `t` まで無音で埋める。
    pub fn fill(&mut self, t: Ticks, out: &mut Vec<i16>) {
        let n = self.frame_at(t) - self.written;
        if n > 0 {
            self.silence(n, out);
            self.fresh = true;
        }
    }
    fn silence(&mut self, frames: i64, out: &mut Vec<i16>) {
        // 何時間も空いても一度に巨大な領域を取らない（呼ぶ側が続きを埋める）
        let frames = frames.min(48_000 * 60);
        out.resize(out.len() + frames as usize * CHANNELS, 0);
        self.written += frames;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: usize = 480;
    fn at(frame: i64) -> Ticks {
        1_000 * SECOND + frame * SECOND / 48_000
    }

    #[test]
    fn a_long_silence_before_the_first_sound_leaves_no_delay() {
        // Steam が約1.9秒の遅れを残した状況
        for quiet in [3, 24, 444] {
            let mut a = Aligner::new(at(0));
            let mut out = Vec::new();
            let start = quiet * 48_000;
            for i in 0..200 {
                while a.end() < at(start) {
                    a.push(Some(at(start)), &[], &mut out);
                }
                a.push(Some(at(start + i * PACKET as i64)), &[0.5; PACKET * 2], &mut out);
            }
            let first = out.iter().position(|s| *s != 0).unwrap() / 2;
            assert_eq!(first as i64, start);
            assert_eq!(out.len() / 2, start as usize + 200 * PACKET);
        }
    }

    #[test]
    fn small_backward_steps_never_silence_the_recording() {
        // Steam が桁あふれして無音になった、-2 パケットのずれ
        let mut a = Aligner::new(at(0));
        let mut out = Vec::new();
        for i in 0..6000i64 {
            let back = if i % 50 == 49 { -960 } else { 0 };
            a.push(Some(at(i * PACKET as i64 + back)), &[0.5; PACKET * 2], &mut out);
        }
        assert!(out.iter().all(|s| *s != 0));
        assert!((out.len() as i64 / 2 - 6000 * PACKET as i64).abs() < 480);
    }

    #[test]
    fn the_first_sound_lands_exactly() {
        for late in [-1500, -7, 0, 7, 1500] {
            let mut a = Aligner::new(at(0));
            let mut out = Vec::new();
            let mut loud = [0.0; PACKET * 8];
            loud[PACKET * 4..].fill(0.5);
            a.push(Some(at(late)), &loud, &mut out);
            let first = out.iter().position(|s| *s != 0).unwrap() as i64 / 2;
            assert!((first - (late + PACKET as i64 * 2).max(0)).abs() <= 1, "{late}: {first}");
        }
    }

    fn eight_hours(ppm: f64) {
        let mut a = Aligner::new(at(0));
        let mut out = Vec::new();
        let mut worst = 0.0f64;
        for i in 0..8 * 3600 * 100i64 {
            let real = (i * PACKET as i64) as f64 * (1.0 + ppm / 1e6);
            a.push(Some(1_000 * SECOND + (real * SECOND as f64 / 48_000.0) as Ticks), &[0.1; PACKET * 2], &mut out);
            out.clear();
            let wall = 1_000.0 + (real + PACKET as f64) / 48_000.0;
            worst = worst.max((a.end() as f64 / SECOND as f64 - wall).abs());
        }
        assert!(worst < 0.020, "{ppm} ppm: {worst}");
        assert_eq!((a.gaps, a.overlaps), (0, 0));
    }
    #[test]
    fn a_fast_device_clock_stays_within_20_ms_for_8_hours() {
        eight_hours(300.0);
    }
    #[test]
    fn a_slow_device_clock_stays_within_20_ms_for_8_hours() {
        eight_hours(-300.0);
    }

    #[test]
    fn a_stalled_device_resumes_at_the_right_place() {
        let mut a = Aligner::new(at(0));
        let mut out = Vec::new();
        a.push(Some(at(0)), &[0.5; PACKET * 2], &mut out);
        a.fill(at(48_000), &mut out);
        a.push(Some(at(96_000)), &[0.5; PACKET * 2], &mut out);
        assert_eq!(out[96_000 * 2 - 1], 0);
        assert_ne!(out[96_000 * 2], 0);
        // 埋めた後に古い音が来たら、重なる分だけ捨てる
        a.push(Some(at(90_000)), &[0.5; PACKET * 2], &mut out);
        assert_eq!(out.len() / 2, 96_480);
    }
}
