//! 録る映像の大きさと、コマの間引き方。

use crate::{SECOND, Ticks};

/// 縦横比を保って収めた大きさ（偶数）。拡大はしない。
pub fn fit(width: u32, height: u32, max_height: u32) -> (u32, u32) {
    /// H.264 のエンコーダーが受け付ける横幅。
    const WIDEST: u32 = 4096;
    let (width, height) = (width.max(1), height.max(1));
    // 横に長い画面では、横幅のほうで決まる
    let k = (f64::from(max_height) / f64::from(height)).min(f64::from(WIDEST) / f64::from(width)).min(1.0);
    let even = |v: u32| (((f64::from(v) * k).round() as u32 + 1) & !1).max(2);
    (even(width).min(WIDEST), even(height).min(max_height.max(2)))
}

/// ゲームが録画よりずっと速いとき、使わないコマまで Windows に写させない仕組み。
///
/// 130fps のゲームなら、写す回数が半分になり、GPU が限界のときの FPS の低下が約1.5%減る（実測）。
/// 受け皿を次に要る直前まで返さないので、遅いゲームではコマが抜ける。そのときは、すぐやめる。
pub struct Thrift {
    pub on: bool,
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
    pub fn new(every: Ticks) -> Self {
        Self { on: false, every, since: 0, count: 0, last: 0, late: 0, rest: 0, patience: 30 * SECOND, windows: 0 }
    }
    /// コマが届いた。切り替えるべきなら、新しい状態を返す。
    pub fn see(&mut self, t: Ticks) -> Option<bool> {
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

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: Ticks = SECOND / 60;
    /// `fps` のコマを `secs` 秒ぶん見せる。`skip` 番目ごとに1つ抜く。最後の状態を返す。
    fn play(t: &mut Thrift, from: &mut Ticks, fps: Ticks, secs: Ticks, skip: Ticks) -> bool {
        for n in 0..fps * secs {
            *from += SECOND / fps;
            if skip == 0 || n % skip != 0 {
                t.see(*from);
            }
        }
        t.on
    }

    #[test]
    fn fast_games_are_thinned_until_frames_go_missing() {
        let (mut t, mut now) = (Thrift::new(EVERY), SECOND);
        assert!(!play(&mut t, &mut now, 60, 5, 0), "録画と同じ速さなら、何もしない");
        assert!(play(&mut t, &mut now, 144, 5, 0));
        // 絞っている間は、要る分だけが届く
        assert!(play(&mut t, &mut now, 60, 20, 0));
        assert!(!play(&mut t, &mut now, 60, 3, 20), "抜けるなら、やめる");
        assert!(!play(&mut t, &mut now, 144, 20, 0), "しばらくは試さない");
        assert!(play(&mut t, &mut now, 144, 60, 0));
    }

    #[test]
    fn the_shape_is_kept_even_on_wide_screens() {
        assert_eq!(fit(3840, 2160, 1080), (1920, 1080));
        assert_eq!(fit(1366, 768, 1080), (1366, 768));
        assert_eq!(fit(853, 480, 1080), (854, 480));
        assert_eq!(fit(5120, 1440, 1440), (4096, 1152));
        assert_eq!(fit(3440, 1440, 1080), (2580, 1080));
    }
}
