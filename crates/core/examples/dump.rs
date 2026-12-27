//! 開発用。録画中のデータを、画面が読むのと同じ仮想 MP4 として書き出す。
//!
//! `cargo run --example dump -- <buffer の場所> <秒数> <出力.mp4>`

use zanzo_core::media::ReadAt;
use zanzo_core::{SECOND, mp4, ring};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (m, _) = ring::snapshot(a[1].as_ref(), a[2].parse::<i64>()? * SECOND)?;
    let v = mp4::view(&m)?;
    let mut all = vec![0; v.size()? as usize];
    v.read_exact_at(0, &mut all)?;
    std::fs::write(&a[3], all)?;
    println!("映像 {} コマ、{:.3} 秒", m.video.samples.len(), zanzo_core::to_secs(m.end - m.start));
    Ok(())
}
