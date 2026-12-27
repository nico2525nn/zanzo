//! 送り先の上限に収めるときの、大きさ・コマ数・ビットレートの決め方。

use crate::{SECOND, Ticks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub height: u32,
    pub fps: u32,
    /// 映像の平均。
    pub kbps: u32,
    /// 音を作り直すときの大きさ。`None` なら元のまま入れる。
    pub audio_kbps: Option<u32>,
}

/// `limit` バイトに収まる中で、一番きれいに見える組み合わせ。`tight` は、前の回ではみ出した分の締め具合（1.0 から下げる）。
pub fn plan(length: Ticks, limit: u64, (height, fps): (u32, u32), audio_kbps: u32, hevc: bool, tight: f64) -> Plan {
    let secs = (length as f64 / SECOND as f64).max(0.1);
    // 目次などの分を引く
    let total = (limit as f64 * 0.985 - 20_000.0).max(10_000.0) * 8.0 / 1000.0 / secs;
    // 音が全体の1割を超えるほど長いときだけ、音も小さくする
    let small = f64::from(audio_kbps) > total * 0.1 && audio_kbps > 96;
    let sound = if small { 96.0 } else { f64::from(audio_kbps) };
    let kbps = ((total - sound) * tight).max(80.0);
    // 同じ量なら、細かくて崩れた絵より、少し粗くて崩れない絵のほうが見やすい。HEVC は6割ほどの量で同じ画質
    let worth = if hevc { kbps / 0.65 } else { kbps };
    let steps = [(4200.0, 1080, 60), (1900.0, 720, 60), (1100.0, 720, 30), (600.0, 540, 30), (0.0, 360, 30)];
    let (_, h, f) = steps.into_iter().find(|s| worth >= s.0).expect("last is 0");
    Plan { height: h.min(height), fps: f.min(fps), kbps: kbps.min(40_000.0) as u32, audio_kbps: small.then_some(96) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_and_longer_clips_get_coarser() {
        let mut last = u32::MAX;
        for secs in [5, 15, 30, 60, 120, 300, 900] {
            let limit = 20_000_000;
            let p = plan(secs * SECOND, limit, (1080, 60), 160, false, 1.0);
            let bytes = f64::from(p.kbps + p.audio_kbps.unwrap_or(160)) * 125.0 * secs as f64;
            assert!(bytes < limit as f64, "{secs}秒 {p:?}");
            assert!(p.height * p.fps <= last, "{secs}秒 {p:?}");
            last = p.height * p.fps;
        }
        assert_eq!(plan(30 * SECOND, 20_000_000, (1080, 60), 160, false, 1.0).height, 1080);
        // 元より大きくはしない
        assert_eq!(plan(5 * SECOND, 20_000_000, (720, 30), 160, false, 1.0).height, 720);
    }
}
