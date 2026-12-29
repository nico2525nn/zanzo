//! 圧縮済みの映像・音声を「どのファイルのどこにあるか」の一覧として扱う。
//!
//! リング、保存済みクリップ、Steam のクリップを同じ形にそろえるので、
//! 切り出しと書き出しは1通りで済む。

use crate::lang::tr;
use crate::{SECOND, Ticks};
use anyhow::{Result, ensure};
use std::fs::File;
use std::io;
use std::sync::Arc;

/// 位置を指定して読めるもの。
pub trait ReadAt: Send + Sync {
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> io::Result<usize>;
    fn size(&self) -> io::Result<u64>;

    fn read_exact_at(&self, mut offset: u64, mut dst: &mut [u8]) -> io::Result<()> {
        while !dst.is_empty() {
            match self.read_at(offset, dst) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    offset += n as u64;
                    dst = &mut dst[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl ReadAt for File {
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        return std::os::unix::fs::FileExt::read_at(self, dst, offset);
        #[cfg(windows)]
        return std::os::windows::fs::FileExt::seek_read(self, dst, offset);
    }
    fn size(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }
}

impl ReadAt for Vec<u8> {
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        let Some(rest) = usize::try_from(offset).ok().and_then(|o| self.get(o..)) else { return Ok(0) };
        let n = rest.len().min(dst.len());
        dst[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
    fn size(&self) -> io::Result<u64> {
        Ok(self.len() as u64)
    }
}

pub type Source = Arc<dyn ReadAt>;

/// 圧縮済みの1コマ、または音声の1かたまり。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// [`Media::sources`] の番号。
    pub source: u32,
    pub offset: u64,
    pub size: u32,
    /// 見せる時刻。
    pub pts: Ticks,
    /// 解く順番を決める時刻。前後のコマを参照する圧縮（Steam の HEVC など）では `pts` より早い。
    pub dts: Ticks,
    pub duration: Ticks,
    pub key: bool,
}

impl Sample {
    pub fn end(&self) -> Ticks {
        self.pts + self.duration
    }
    pub fn shift(&mut self, by: Ticks) {
        self.pts += by;
        self.dts += by;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    /// `stsd` の中身1件（`avc1` や `mp4a` の箱そのまま）。
    pub entry: Vec<u8>,
    /// 時刻の細かさ。映像は 90000、音声はサンプルレート。
    pub timescale: u32,
    /// 解く順（`dts` の順）に並ぶ。見せる順とは限らない。
    pub samples: Vec<Sample>,
}

impl Track {
    pub fn start(&self) -> Option<Ticks> {
        self.samples.iter().map(|s| s.pts).min()
    }
    pub fn end(&self) -> Option<Ticks> {
        self.samples.iter().map(Sample::end).max()
    }
    /// `t` を含む、または直前のキーフレームの番号。
    pub fn key_before(&self, t: Ticks) -> Option<usize> {
        self.samples.iter().rposition(|s| s.key && s.pts <= t).or_else(|| self.samples.iter().position(|s| s.key))
    }
    /// 次のコマが来るまで、前のコマを見せ続けることにする。
    pub fn fill_gaps(&mut self) {
        let mut order: Vec<u32> = (0..self.samples.len() as u32).collect();
        order.sort_by_key(|i| self.samples[*i as usize].pts);
        for w in order.windows(2) {
            self.samples[w[0] as usize].duration = self.samples[w[1] as usize].pts - self.samples[w[0] as usize].pts;
        }
    }
}

#[derive(Clone, Default)]
pub struct Media {
    pub sources: Vec<Source>,
    pub video: Track,
    /// 聞かせる音。
    pub audio: Option<Track>,
    /// 同じ音に、自分の声（マイク）を重ねたもの。マイクを録っていたときだけある。書き出すときに、どちらかを選ぶ。
    pub voiced: Option<Track>,
    pub width: u32,
    pub height: u32,
    /// 再生を始める時刻。これより前のコマは復号のためだけにある。
    pub start: Ticks,
    pub end: Ticks,
}

impl Media {
    pub fn duration(&self) -> Ticks {
        self.end - self.start
    }

    /// `t` に見えているコマの、始まりと終わり。
    pub fn frame_at(&self, t: Ticks) -> Option<(Ticks, Ticks)> {
        let s = self.video.samples.iter().filter(|s| s.pts <= t).max_by_key(|s| s.pts)?;
        Some((s.pts, s.end().min(self.end)))
    }
    /// 一番近い、コマの境目。絵が止まっている所には境目がないので、`t` のまま。
    pub fn cut_near(&self, t: Ticks) -> Ticks {
        match self.frame_at(t) {
            Some((a, b)) if b - a <= SECOND / 15 && t < b => if t - a < b - t { a } else { b },
            _ => t,
        }
    }
    /// `[from, to)` にあるデータの、おおよその大きさ。`both` なら、声の入った音と入っていない音の両方を数える。
    pub fn weight(&self, from: Ticks, to: Ticks, both: bool) -> u64 {
        let tracks = [Some(&self.video), self.audio.as_ref(), self.voiced.as_ref().filter(|_| both)];
        tracks.into_iter().flatten().flat_map(|t| &t.samples).filter(|s| (from..to).contains(&s.pts)).map(|s| u64::from(s.size)).sum()
    }

    /// `[from, to)` だけを残す。映像は直前のキーフレームから持ち、余りは再生時に飛ばす。
    pub fn slice(&self, from: Ticks, to: Ticks) -> Result<Media> {
        let from = from.max(self.start);
        let to = to.min(self.end);
        ensure!(to > from, "{}", tr("There is no video in that range", "選んだ範囲に映像がありません"));
        let first = self.video.key_before(from);
        let Some(first) = first else { anyhow::bail!("no key frame") };
        let from = from.max(self.video.samples[first].pts);
        // 見せるコマが参照しているコマは、`to` より後のものでも要る
        let last = self.video.samples.iter().rposition(|s| s.pts < to).map_or(0, |i| i + 1);
        ensure!(last > first, "{}", tr("There is no video in that range", "選んだ範囲に映像がありません"));
        let video = Track { samples: self.video.samples[first..last].to_vec(), ..self.video.clone_head() };
        let cut = |a: &Track| {
            let i = a.samples.partition_point(|s| s.end() <= from);
            let j = a.samples.partition_point(|s| s.pts < to);
            Some(Track { samples: a.samples[i..j.max(i)].to_vec(), ..a.clone_head() }).filter(|a| !a.samples.is_empty())
        };
        let (audio, voiced) = (self.audio.as_ref().and_then(cut), self.voiced.as_ref().and_then(cut));
        Ok(Media { sources: self.sources.clone(), video, audio, voiced, width: self.width, height: self.height, start: from, end: to }
            .compact())
    }

    /// 音を1つに決める。`voice` なら、自分の声が入ったほう。
    pub fn pick(mut self, voice: bool) -> Media {
        let voiced = self.voiced.take();
        if voice && voiced.is_some() {
            self.audio = voiced;
        }
        self.compact()
    }

    /// 全部のデータ。
    pub(crate) fn samples_mut(&mut self) -> impl Iterator<Item = &mut Sample> {
        [Some(&mut self.video), self.audio.as_mut(), self.voiced.as_mut()].into_iter().flatten().flat_map(|t| t.samples.iter_mut())
    }

    /// 最後のコマを `until` まで見せ続ける。絵が止まっている間は、新しいコマが来ないため。
    pub fn hold(&mut self, until: Ticks) {
        if let Some(s) = self.video.samples.iter_mut().max_by_key(|s| s.pts)
            && until > s.end()
        {
            s.duration = until - s.pts;
        }
        self.end = self.end.max(until);
    }

    /// 使っていない元ファイルへの参照を手放す。
    fn compact(mut self) -> Self {
        let mut map = vec![None; self.sources.len()];
        let mut kept = Vec::new();
        let sources = std::mem::take(&mut self.sources);
        for s in self.samples_mut() {
            let slot = &mut map[s.source as usize];
            s.source = *slot.get_or_insert_with(|| {
                kept.push(sources[s.source as usize].clone());
                kept.len() as u32 - 1
            });
        }
        self.sources = kept;
        self
    }
}

impl Track {
    fn clone_head(&self) -> Track {
        Track { entry: self.entry.clone(), timescale: self.timescale, samples: Vec::new() }
    }
}
