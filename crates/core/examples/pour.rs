//! 開発用。録画と同じ書き方で、実際の10倍の速さで書き続ける。書き方の違いによる負荷を比べる。
//!
//! `pour <場所> <残す秒数> <書く秒数>`  残す秒数を短くすると、区間ごとに別のファイルになる。

use zanzo_core::SECOND;
use zanzo_core::media::Sample;
use zanzo_core::ring::{Format, Writer};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let format = Format { video_entry: vec![1; 100], ..Default::default() };
    let mut w = Writer::create(a[1].as_ref(), 1, a[2].parse::<i64>()? * SECOND, format)?;
    // 12Mbps の1秒ぶん。圧縮済みのデータに似せて、規則のない値にする
    let mut x = 88_172_645_463_325_252_u64;
    let started = std::time::Instant::now();
    for i in 0..a[3].parse::<i64>()? * 10 {
        let data: Vec<u8> = (0..1_500_000 / 8).flat_map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x.to_le_bytes() }).collect();
        w.video(&Sample { source: 0, offset: 0, size: 0, pts: i * SECOND + 1, dts: i * SECOND + 1, duration: SECOND, key: true }, &data)?;
        std::thread::sleep(std::time::Duration::from_millis(100 * (i as u64 + 1)).saturating_sub(started.elapsed()));
    }
    Ok(w.flush()?)
}
