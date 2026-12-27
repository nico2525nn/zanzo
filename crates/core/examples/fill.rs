//! 開発用。MP4 を繰り返しつないで、録画中と同じ形のデータを作る。
//!
//! `cargo run --example fill -- <元.mp4> <buffer の場所> <秒数>`

use std::path::Path;
use std::sync::Arc;
use zanzo_core::ring::{self, Format, Writer};
use zanzo_core::{SECOND, Ticks, mp4};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (from, to) = (&a[1], Path::new(&a[2]));
    let length: Ticks = a[3].parse::<Ticks>()? * SECOND;
    let m = mp4::open(Arc::new(std::fs::File::open(from)?))?;
    let audio = m.audio.as_ref().expect("音声");
    let format = Format {
        video_entry: m.video.entry.clone(),
        audio_entry: audio.entry.clone(),
        audio_rate: audio.timescale,
        width: m.width,
        height: m.height,
        epoch_ms: 1_798_000_000_000,
        game: "Apex Legends".into(),
    };
    let mut all: Vec<_> = m.video.samples.iter().map(|s| (true, *s)).chain(audio.samples.iter().map(|s| (false, *s))).collect();
    all.sort_by_key(|(v, s)| (s.dts, !v));
    let mut w = Writer::create(to, 1, length, format)?;
    let mut b = Vec::new();
    let lap = m.video.end().unwrap_or(0) - m.start;
    for n in 0..=length / lap.max(1) {
        for (video, s) in &all {
            b.resize(s.size as usize, 0);
            m.sources[s.source as usize].read_exact_at(s.offset, &mut b)?;
            let mut s = *s;
            s.shift(n * lap);
            if *video { w.video(&s, &b)? } else { w.audio(false, &s, &b)?; w.audio(true, &s, &b)? }
        }
    }
    w.flush()?;
    for t in [length / 2, length - 21 * SECOND, length - 8 * SECOND] {
        ring::mark(to, 1, t)?;
    }
    Ok(())
}
