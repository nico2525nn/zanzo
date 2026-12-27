//! 開発用。動画ファイルを、画面と同じ部品で頭出しできるか確かめる。
//!
//! `probe <動画>...` ファイルとして開く場合と、流れとして渡す場合の両方を試す。

use rune::{ByteStream, MediaSource, MediaStream, ThumbnailPrecision, Thumbnails};
use std::sync::Arc;

struct Bytes(Vec<u8>);
impl ByteStream for Bytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn mime(&self) -> &str {
        "video/mp4"
    }
    fn ext(&self) -> &str {
        "mp4"
    }
    fn read_at(&self, o: u64, dst: &mut [u8]) -> std::io::Result<usize> {
        let rest = self.0.get(o as usize..).unwrap_or_default();
        let n = rest.len().min(dst.len());
        dst[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

fn main() {
    for f in std::env::args().skip(1) {
        let bytes = std::fs::read(&f).expect("読めません");
        for (how, source) in [("ファイル", MediaSource::from(std::path::PathBuf::from(&f))), ("流れ", MediaStream::new(Arc::new(Bytes(bytes))).into())] {
            let t = Thumbnails::request(source).times([0.0, 1.0, 3.5, 5.0]).max_size(160).precision(ThumbnailPrecision::Exact).start();
            t.wait();
            let r: Vec<_> = t.frames().iter().map(|x| x.error().map_or_else(|| format!("{:.3}", x.actual_time().unwrap_or(-1.0)), Into::into)).collect();
            println!("{f} {how}: {r:?}");
        }
    }
}
