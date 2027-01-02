//! MP4 の読み書き。
//!
//! 書く側は「目次が先頭にある普通の MP4」だけを作る。読む側は、それに加えて
//! 断片化された MP4（Steam の録画）も扱う。

use crate::lang::tr;
use crate::media::{Media, ReadAt, Sample, Source, Track};
use crate::{SECOND, Ticks};
use anyhow::{Context, Result, bail, ensure};
use std::io::{self, Write};
use std::sync::Arc;

const MOVIE_SCALE: u32 = 90_000;
pub const VIDEO_SCALE: u32 = 90_000;

// ---------------------------------------------------------------- 書く

fn boxed(kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut b = vec![0; 4];
    b.extend_from_slice(kind);
    body(&mut b);
    let n = u32::try_from(b.len()).expect("box under 4 GiB");
    b[..4].copy_from_slice(&n.to_be_bytes());
    b
}
fn full(kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    boxed(kind, |b| {
        b.extend_from_slice(&((u32::from(version) << 24) | flags).to_be_bytes());
        body(b);
    })
}
fn p16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn p32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn p64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_be_bytes());
}

/// `t` を `scale` 分の1秒に丸める。
fn rescale(t: Ticks, scale: u32) -> i64 {
    let n = i128::from(t) * i128::from(scale);
    let half = i128::from(SECOND / 2);
    (n + half).div_euclid(i128::from(SECOND)) as i64
}

/// H.264 の `avc1`。`sps` と `pps` は開始符号なし。
pub fn avc1(width: u16, height: u16, sps: &[u8], pps: &[u8]) -> Result<Vec<u8>> {
    ensure!(sps.len() >= 4 && !pps.is_empty(), "no SPS/PPS");
    let config = boxed(b"avcC", |b| {
        b.extend_from_slice(&[1, sps[1], sps[2], sps[3], 0xff, 0xe1]);
        p16(b, sps.len() as u16);
        b.extend_from_slice(sps);
        b.push(1);
        p16(b, pps.len() as u16);
        b.extend_from_slice(pps);
        if matches!(sps[1], 100 | 110 | 122 | 144) {
            b.extend_from_slice(&[0xfd, 0xf8, 0xf8, 0]); // 4:2:0 8bit
        }
    });
    Ok(visual(b"avc1", width, height, &config))
}

fn visual(kind: &[u8; 4], width: u16, height: u16, config: &[u8]) -> Vec<u8> {
    boxed(kind, |b| {
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        b.extend_from_slice(&[0; 16]);
        p16(b, width);
        p16(b, height);
        p32(b, 0x0048_0000);
        p32(b, 0x0048_0000);
        p32(b, 0);
        p16(b, 1);
        b.extend_from_slice(&[0; 32]);
        p16(b, 24);
        p16(b, 0xffff);
        b.extend_from_slice(config);
        // BT.709、テレビ用の範囲
        b.extend_from_slice(&boxed(b"colr", |b| {
            b.extend_from_slice(b"nclx");
            p16(b, 1);
            p16(b, 1);
            p16(b, 1);
            b.push(0);
        }));
    })
}

/// HEVC の `hvc1`。NAL は開始符号なし。
pub fn hvc1(width: u16, height: u16, vps: &[u8], sps: &[u8], pps: &[u8]) -> Result<Vec<u8>> {
    // 0x000003 の 3 を取り除いてから、先頭の profile_tier_level（12バイト）を写す
    let mut plain = Vec::with_capacity(sps.len());
    for &b in sps {
        let n = plain.len();
        if !(b == 3 && n >= 2 && plain[n - 2..] == [0, 0]) {
            plain.push(b);
        }
    }
    ensure!(plain.len() >= 15 && !vps.is_empty() && !pps.is_empty(), "no VPS/SPS/PPS");
    let config = boxed(b"hvcC", |b| {
        b.push(1);
        b.extend_from_slice(&plain[3..15]);
        // 並列化などの項目は「不明」、4:2:0 8bit、NAL の長さは4バイト
        b.extend_from_slice(&[0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
        for (kind, nal) in [(32u8, vps), (33, sps), (34, pps)] {
            b.push(0x80 | kind);
            p16(b, 1);
            p16(b, nal.len() as u16);
            b.extend_from_slice(nal);
        }
    });
    Ok(visual(b"hvc1", width, height, &config))
}

/// AAC-LC の `mp4a`。`asc` は AudioSpecificConfig。
pub fn mp4a(rate: u32, channels: u16, bitrate: u32, asc: &[u8]) -> Vec<u8> {
    let tag = |id: u8, body: &[u8]| {
        let mut v = vec![id, body.len() as u8];
        v.extend_from_slice(body);
        v
    };
    let mut dec = vec![0x40, 0x15, 0, 0, 0];
    p32(&mut dec, bitrate);
    p32(&mut dec, bitrate);
    dec.extend(tag(5, asc));
    let mut es = vec![0, 0, 0];
    es.extend(tag(4, &dec));
    es.extend(tag(6, &[2]));
    boxed(b"mp4a", |b| {
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        b.extend_from_slice(&[0; 8]);
        p16(b, channels);
        p16(b, 16);
        p32(b, 0);
        p32(b, rate << 16);
        b.extend_from_slice(&full(b"esds", 0, 0, |b| b.extend_from_slice(&tag(3, &es))));
    })
}

/// 映像の先頭にある、見せないコマの本当の時刻を控えておく箱。切り直しで範囲を広げるときに使う。
const HIDDEN: &[u8; 4] = b"zhid";

/// ファイルに書く時刻（トラックの細かさで）。
struct Clock {
    /// 各サンプルの (解く時刻, 見せる時刻)。
    at: Vec<(i64, i64)>,
    /// トラックの終わり。
    end: i64,
    /// 見せ始める所。編集リストで、ここから見せるように伝える。負なら、その分だけ遅れて始まる。
    lead: i64,
    /// 先頭からこの数だけは、本当の時刻と違う。
    moved: usize,
}

impl Clock {
    /// そのまま並べる。
    fn plain(t: &Track, start: Ticks) -> Self {
        // 端数が溜まらないよう、絶対時刻を丸めてから差を取る
        let at = |ticks: Ticks| rescale(ticks - t.samples[0].dts, t.timescale);
        Self { at: t.samples.iter().map(|s| (at(s.dts), at(s.pts))).collect(), end: at(t.end().unwrap_or(0)), lead: at(start), moved: 0 }
    }
    /// 始点より前のコマを、ごく短い間に詰める。
    ///
    /// 始点より前は復号のためだけにあり、編集リストで飛ばす。ところが Windows の再生部品は編集リストを見ない。
    /// 本当の時刻のまま書くと、映像だけが最大1秒ほど遅れて見える（実測）。詰めておけば、どの再生ソフトでも合う。
    fn packed(t: &Track, start: Ticks) -> Self {
        let early = t.samples.partition_point(|s| s.dts < start);
        // 見せないコマを、見せる順に並べる。1コマに、時刻の最小の1目盛りを使う
        let mut order: Vec<usize> = (0..early).filter(|i| t.samples[*i].pts < start).collect();
        order.sort_by_key(|i| t.samples[*i].pts);
        // 解くより前に見せることはできない。解く順と見せる順が違うときは、その分だけ後ろへずらす
        let slip = order.iter().enumerate().map(|(rank, i)| i.saturating_sub(rank)).max().unwrap_or(0);
        let lead = (early + slip) as i64;
        let at = |ticks: Ticks| lead + rescale(ticks - start, t.timescale);
        let mut out: Vec<(i64, i64)> = t.samples.iter().enumerate().map(|(i, s)| (if i < early { i as i64 } else { at(s.dts) }, at(s.pts))).collect();
        for (rank, i) in order.iter().enumerate() {
            out[*i].1 = (rank + slip) as i64;
        }
        let mut moved = early;
        // 始点にまだコマがなければ、最初のコマを始点から見せる
        if t.start().is_some_and(|first| first > start) {
            out[0] = (out[0].0.min(lead), lead);
            moved = moved.max(1);
        }
        Self { at: out, end: at(t.end().unwrap_or(0)), lead, moved }
    }
}

/// 1本分のトラック。`place` はサンプルの書き込み先の位置を返す。
fn trak(id: u32, t: &Track, m: &Media, video: bool, place: &dyn Fn(usize) -> u64, wide: bool) -> Vec<u8> {
    let clock = if video { Clock::packed(t, m.start) } else { Clock::plain(t, m.start) };
    let n = t.samples.len();
    let mut stts: Vec<(u32, u32)> = Vec::new();
    for i in 0..n {
        let next = clock.at.get(i + 1).map_or(clock.end, |c| c.0);
        let d = (next - clock.at[i].0).max(1) as u32;
        match stts.last_mut() {
            Some((c, v)) if *v == d => *c += 1,
            _ => stts.push((1, d)),
        }
    }
    // 解く時刻と見せる時刻の差
    let mut ctts: Vec<(u32, u32)> = Vec::new();
    for (dts, pts) in &clock.at {
        let d = (pts - dts).max(0) as u32;
        match ctts.last_mut() {
            Some((c, v)) if *v == d => *c += 1,
            _ => ctts.push((1, d)),
        }
    }
    if ctts.iter().all(|(_, d)| *d == 0) {
        ctts.clear();
    }
    let media_len: u64 = stts.iter().map(|(c, d)| u64::from(*c) * u64::from(*d)).sum();
    let shown = rescale(m.duration(), MOVIE_SCALE).max(1) as u64;

    // 連続して並ぶサンプルを1つの塊にまとめる
    let mut chunks: Vec<(u64, u32)> = Vec::new();
    let mut expect = u64::MAX;
    for (i, s) in t.samples.iter().enumerate() {
        let o = place(i);
        match chunks.last_mut() {
            Some((_, c)) if o == expect => *c += 1,
            _ => chunks.push((o, 1)),
        }
        expect = o + u64::from(s.size);
    }
    let mut stsc: Vec<(u32, u32)> = Vec::new();
    for (i, (_, c)) in chunks.iter().enumerate() {
        if stsc.last().is_none_or(|(_, v)| v != c) {
            stsc.push((i as u32 + 1, *c));
        }
    }

    boxed(b"trak", |b| {
        b.extend(full(b"tkhd", 1, 3, |b| {
            p64(b, 0);
            p64(b, 0);
            p32(b, id);
            p32(b, 0);
            p64(b, shown);
            b.extend_from_slice(&[0; 12]);
            p16(b, if video { 0 } else { 0x0100 });
            p16(b, 0);
            for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
                p32(b, v);
            }
            p32(b, if video { m.width << 16 } else { 0 });
            p32(b, if video { m.height << 16 } else { 0 });
        }));
        b.extend(boxed(b"edts", |b| {
            b.extend(full(b"elst", 1, 0, |b| {
                if clock.lead < 0 {
                    // 先頭より遅れて始まるトラック
                    let gap = (-clock.lead * i64::from(MOVIE_SCALE) / i64::from(t.timescale)) as u64;
                    p32(b, 2);
                    p64(b, gap);
                    p64(b, u64::MAX);
                    p32(b, 0x10000);
                    p64(b, shown.saturating_sub(gap).max(1));
                    p64(b, 0);
                } else {
                    p32(b, 1);
                    p64(b, shown);
                    p64(b, clock.lead as u64);
                }
                p32(b, 0x10000);
            }));
        }));
        if clock.moved > 0 {
            b.extend(boxed(b"udta", |b| {
                b.extend(boxed(HIDDEN, |b| {
                    for s in &t.samples[..clock.moved] {
                        p64(b, (s.dts - m.start) as u64);
                        p64(b, (s.pts - m.start) as u64);
                    }
                }));
            }));
        }
        b.extend(boxed(b"mdia", |b| {
            b.extend(full(b"mdhd", 1, 0, |b| {
                p64(b, 0);
                p64(b, 0);
                p32(b, t.timescale);
                p64(b, media_len);
                p16(b, 0x55c4);
                p16(b, 0);
            }));
            b.extend(full(b"hdlr", 0, 0, |b| {
                p32(b, 0);
                b.extend_from_slice(if video { b"vide" } else { b"soun" });
                b.extend_from_slice(&[0; 12]);
                b.extend_from_slice(b"Zanzo\0");
            }));
            b.extend(boxed(b"minf", |b| {
                if video {
                    b.extend(full(b"vmhd", 0, 1, |b| b.extend_from_slice(&[0; 8])));
                } else {
                    b.extend(full(b"smhd", 0, 0, |b| b.extend_from_slice(&[0; 4])));
                }
                b.extend(boxed(b"dinf", |b| {
                    b.extend(full(b"dref", 0, 0, |b| {
                        p32(b, 1);
                        b.extend(full(b"url ", 0, 1, |_| {}));
                    }));
                }));
                b.extend(boxed(b"stbl", |b| {
                    b.extend(full(b"stsd", 0, 0, |b| {
                        p32(b, 1);
                        b.extend_from_slice(&t.entry);
                    }));
                    b.extend(full(b"stts", 0, 0, |b| {
                        p32(b, stts.len() as u32);
                        for (c, d) in &stts {
                            p32(b, *c);
                            p32(b, *d);
                        }
                    }));
                    if !ctts.is_empty() {
                        b.extend(full(b"ctts", 0, 0, |b| {
                            p32(b, ctts.len() as u32);
                            for (c, d) in &ctts {
                                p32(b, *c);
                                p32(b, *d);
                            }
                        }));
                    }
                    if video {
                        b.extend(full(b"stss", 0, 0, |b| {
                            let keys: Vec<u32> =
                                t.samples.iter().enumerate().filter(|(_, s)| s.key).map(|(i, _)| i as u32 + 1).collect();
                            p32(b, keys.len() as u32);
                            keys.iter().for_each(|k| p32(b, *k));
                        }));
                    }
                    b.extend(full(b"stsc", 0, 0, |b| {
                        p32(b, stsc.len() as u32);
                        for (first, c) in &stsc {
                            p32(b, *first);
                            p32(b, *c);
                            p32(b, 1);
                        }
                    }));
                    b.extend(full(b"stsz", 0, 0, |b| {
                        p32(b, 0);
                        p32(b, n as u32);
                        t.samples.iter().for_each(|s| p32(b, s.size));
                    }));
                    b.extend(full(if wide { b"co64" } else { b"stco" }, 0, 0, |b| {
                        p32(b, chunks.len() as u32);
                        for (o, _) in &chunks {
                            if wide { p64(b, *o) } else { p32(b, *o as u32) }
                        }
                    }));
                }));
            }));
        }));
    })
}

/// `ftyp` と `moov` と `mdat` の見出し。位置は先頭の長さで変わるので2回作る。
fn head(m: &Media, body: u64, place: &dyn Fn(bool, usize) -> u64) -> Vec<u8> {
    let make = |shift: u64, wide: bool| {
        let mut out = boxed(b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            p32(b, 0x200);
            b.extend_from_slice(b"isomiso2avc1mp41");
        });
        out.extend(boxed(b"moov", |b| {
            b.extend(full(b"mvhd", 1, 0, |b| {
                p64(b, 0);
                p64(b, 0);
                p32(b, MOVIE_SCALE);
                p64(b, rescale(m.duration(), MOVIE_SCALE).max(1) as u64);
                p32(b, 0x10000);
                p16(b, 0x0100);
                b.extend_from_slice(&[0; 10]);
                for v in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
                    p32(b, v);
                }
                b.extend_from_slice(&[0; 24]);
                p32(b, 3);
            }));
            b.extend(trak(1, &m.video, m, true, &|i| shift + place(true, i), wide));
            if let Some(a) = &m.audio {
                b.extend(trak(2, a, m, false, &|i| shift + place(false, i), wide));
            }
        }));
        p32(&mut out, 1);
        out.extend_from_slice(b"mdat");
        p64(&mut out, body + 16);
        out
    };
    let probe = make(0, true).len() as u64;
    if probe + body < u64::from(u32::MAX) {
        let len = make(0, false).len() as u64;
        make(len, false)
    } else {
        make(probe, true)
    }
}

/// 書き出すときの並び順と、目次。
struct Plan {
    head: Vec<u8>,
    order: Vec<Sample>,
    body: u64,
}

fn plan(m: &Media) -> Result<Plan> {
    ensure!(!m.video.samples.is_empty(), "no video");
    // 映像と音声を約0.5秒ごとに交互に並べる
    let empty = Vec::new();
    let audio = m.audio.as_ref().map_or(&empty, |a| &a.samples);
    let video = &m.video.samples;
    let mut order = Vec::with_capacity(video.len() + audio.len());
    let (mut vo, mut ao) = (Vec::with_capacity(video.len()), Vec::with_capacity(audio.len()));
    let mut body = 0u64;
    while let Some(next) = [video.get(vo.len()), audio.get(ao.len())].into_iter().flatten().map(|s| s.dts).min() {
        // 大きく空いた所は一気に飛ばし、オーバーフローもしない
        let until = next.saturating_add(SECOND / 2);
        for (samples, offsets) in [(video, &mut vo), (audio, &mut ao)] {
            while let Some(s) = samples.get(offsets.len()).filter(|s| s.dts <= until) {
                offsets.push(body);
                body += u64::from(s.size);
                order.push(*s);
            }
        }
    }
    let head = head(m, body, &|is_video, i| if is_video { vo[i] } else { ao[i] });
    Ok(Plan { head, order, body })
}

/// [`write`] が書く大きさ。
pub fn written_size(m: &Media) -> Result<u64> {
    let p = plan(m)?;
    Ok(p.head.len() as u64 + p.body)
}

/// 書いたファイルを見分ける印。目次の長さと、その中身から作った値。
///
/// 始点だけを少し変えた切り直しでは、ファイルの大きさが同じになることがある。
pub fn mark(m: &Media) -> Result<(u64, u64)> {
    let head = plan(m)?.head;
    Ok((head.len() as u64, hash(&head)))
}
pub fn has_mark(file: &dyn ReadAt, (len, value): (u64, u64)) -> bool {
    let mut head = vec![0; usize::try_from(len).unwrap_or(0)];
    file.read_exact_at(0, &mut head).is_ok() && hash(&head) == value
}
fn hash(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x100_0000_01b3))
}

/// 切り出した範囲だけを詰めて、普通の MP4 として書く。
pub fn write(m: &Media, out: &mut impl Write) -> Result<u64> {
    let Plan { head, order, body } = plan(m)?;
    out.write_all(&head)?;
    let mut buf = Vec::new();
    let mut i = 0;
    while i < order.len() {
        // 元のファイルでも連続していれば、まとめて読む
        let s = order[i];
        let mut len = u64::from(s.size);
        i += 1;
        while i < order.len() && len < 4 << 20 {
            let t = order[i];
            if t.source != s.source || t.offset != s.offset + len {
                break;
            }
            len += u64::from(t.size);
            i += 1;
        }
        buf.resize(len as usize, 0);
        m.sources[s.source as usize].read_exact_at(s.offset, &mut buf).context(tr("Could not read the recording", "録画データを読めません"))?;
        out.write_all(&buf)?;
        crate::progress::wrote(buf.len())?;
    }
    Ok(head.len() as u64 + body)
}

/// 元のファイルを動かさずに、1本の MP4 として読めるようにしたもの。
///
/// 目次だけを作り、中身は元のファイルから、[`write`] が書くのと同じ順に並べて見せる。
/// 元のファイルの並びのまま見せると、余白と切り出した動画の間で大きく飛ぶ。Windows の再生部品は、そこを終わりと誤解した（実測）。
pub struct Virtual {
    head: Vec<u8>,
    /// 元のファイルで連続している塊。(このファイルでの位置, 元のファイルの番号, そこでの位置)
    parts: Vec<(u64, u32, u64)>,
    sources: Vec<Source>,
    len: u64,
}

impl Virtual {
    pub fn new(m: &Media) -> Result<Self> {
        let Plan { head, order, body } = plan(m)?;
        let mut parts: Vec<(u64, u32, u64)> = Vec::new();
        let mut at = head.len() as u64;
        for s in &order {
            if parts.last().is_none_or(|(p, source, offset)| *source != s.source || offset + (at - p) != s.offset) {
                parts.push((at, s.source, s.offset));
            }
            at += u64::from(s.size);
        }
        Ok(Self { len: head.len() as u64 + body, head, parts, sources: m.sources.clone() })
    }
}

impl ReadAt for Virtual {
    /// 継ぎ目をまたいで、渡された分を埋めきる。短い読み取りをファイルの終わりとみなす再生部品がある。
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        let mut i = self.parts.partition_point(|p| p.0 <= offset);
        while done < dst.len() {
            let (at, rest) = (offset + done as u64, &mut dst[done..]);
            let n = if let Some(head) = usize::try_from(at).ok().and_then(|o| self.head.get(o..)).filter(|r| !r.is_empty()) {
                let n = head.len().min(rest.len());
                rest[..n].copy_from_slice(&head[..n]);
                n
            } else {
                let end = self.parts.get(i).map_or(self.len, |p| p.0);
                if at >= end {
                    if i >= self.parts.len() {
                        break;
                    }
                    i += 1;
                    continue;
                }
                let (start, source, from) = self.parts[i - 1];
                let n = (end - at).min(rest.len() as u64) as usize;
                self.sources[source as usize].read_exact_at(from + (at - start), &mut rest[..n])?;
                n
            };
            done += n;
        }
        Ok(done)
    }
    fn size(&self) -> io::Result<u64> {
        Ok(self.len)
    }
}

// ---------------------------------------------------------------- 読む

struct Boxes<'a>(&'a [u8]);

impl<'a> Iterator for Boxes<'a> {
    type Item = ([u8; 4], &'a [u8]);
    fn next(&mut self) -> Option<Self::Item> {
        let b = self.0;
        let kind: [u8; 4] = b.get(4..8)?.try_into().ok()?;
        let small = be32(b, 0)? as usize;
        let (head, size) = match small {
            0 => (8, b.len()),
            1 => (16, usize::try_from(be64(b, 8)?).ok()?),
            n => (8, n),
        };
        let body = b.get(head..size)?;
        self.0 = &b[size..];
        Some((kind, body))
    }
}

fn be32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn be64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn find<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    Boxes(b).find(|(k, _)| k == kind).map(|(_, v)| v)
}
fn path<'a>(b: &'a [u8], kinds: &[&[u8; 4]]) -> Option<&'a [u8]> {
    kinds.iter().try_fold(b, |b, k| find(b, k))
}
fn unscale(v: i64, scale: u32) -> Ticks {
    (i128::from(v) * i128::from(SECOND) / i128::from(scale.max(1))) as Ticks
}

/// `mp4a` の箱から AudioSpecificConfig（`esds` の tag 5）を取り出す。
pub(crate) fn audio_config(entry: &[u8]) -> Option<&[u8]> {
    let body = find(entry, b"mp4a")?;
    let esds = find(body.get(28..)?, b"esds")?;
    let mut b = esds.get(4..)?;
    fn take<'a>(b: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
        let tag = *b.first()?;
        let mut rest = &b[1..];
        let mut len = 0usize;
        for _ in 0..4 {
            let x = *rest.first()?;
            rest = &rest[1..];
            len = (len << 7) | usize::from(x & 0x7f);
            if x & 0x80 == 0 {
                let (data, after) = rest.split_at_checked(len)?;
                *b = after;
                return Some((tag, data));
            }
        }
        None
    }
    let (3, mut es) = take(&mut b)? else { return None };
    let flags = *es.get(2)?;
    let mut skip = 3;
    if flags & 0x80 != 0 {
        skip += 2;
    }
    if flags & 0x40 != 0 {
        skip += 1 + usize::from(*es.get(skip)?);
    }
    if flags & 0x20 != 0 {
        skip += 2;
    }
    es = es.get(skip..)?;
    while let Some((tag, data)) = take(&mut es) {
        if tag == 4 {
            let mut dec = data.get(13..)?;
            while let Some((tag, asc)) = take(&mut dec) {
                if tag == 5 {
                    return Some(asc);
                }
            }
            return None;
        }
    }
    None
}

/// `moov` にあるトラックの、サンプル以外の情報。
struct Head {
    id: u32,
    video: bool,
    track: Track,
    width: u32,
    height: u32,
    /// 編集リストで飛ばす長さ（正）または遅れ（負）。
    lead: Ticks,
    /// 先頭のサンプルの、始点から見た本当の (解く時刻, 見せる時刻)。
    hidden: Vec<(Ticks, Ticks)>,
}

fn heads(moov: &[u8]) -> Result<Vec<(Head, &[u8])>> {
    let movie_scale = find(moov, b"mvhd")
        .and_then(|b| if b.first() == Some(&1) { be32(b, 20) } else { be32(b, 12) })
        .unwrap_or(MOVIE_SCALE);
    let mut out = Vec::new();
    for (_, trak) in Boxes(moov).filter(|(k, _)| k == b"trak") {
        let kind = path(trak, &[b"mdia", b"hdlr"]).and_then(|b| b.get(8..12)).unwrap_or_default();
        let video = match kind {
            b"vide" => true,
            b"soun" => false,
            _ => continue,
        };
        let tkhd = find(trak, b"tkhd").context("no tkhd")?;
        let v1 = tkhd.first() == Some(&1);
        let id = be32(tkhd, if v1 { 20 } else { 12 }).context("damaged tkhd")?;
        let dims = tkhd.len().saturating_sub(8);
        let mdhd = path(trak, &[b"mdia", b"mdhd"]).context("no mdhd")?;
        let timescale = be32(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 }).context("damaged mdhd")?;
        let stbl = path(trak, &[b"mdia", b"minf", b"stbl"]).context("no stbl")?;
        let stsd = find(stbl, b"stsd").context("no stsd")?;
        let n = be32(stsd, 8).context("damaged stsd")? as usize;
        let entry = stsd.get(8..8 + n).context("damaged stsd")?.to_vec();
        let mut lead = 0;
        if let Some(e) = path(trak, &[b"edts", b"elst"]) {
            let wide = e.first() == Some(&1);
            let count = be32(e, 4).unwrap_or(0);
            let step = if wide { 20 } else { 12 };
            for i in 0..count as usize {
                let o = 8 + i * step;
                let (dur, at) = if wide {
                    (be64(e, o).unwrap_or(0), be64(e, o + 8).unwrap_or(0) as i64)
                } else {
                    (u64::from(be32(e, o).unwrap_or(0)), i64::from(be32(e, o + 4).unwrap_or(0) as i32))
                };
                if at < 0 {
                    lead -= unscale(dur as i64, movie_scale);
                } else {
                    lead += unscale(at, timescale);
                    break;
                }
            }
        }
        let hidden = if video {
            path(trak, &[b"udta", HIDDEN])
                .unwrap_or_default()
                .as_chunks::<16>()
                .0
                .iter()
                .filter_map(|c| Some((be64(c, 0)? as Ticks, be64(c, 8)? as Ticks)))
                .collect()
        } else {
            Vec::new()
        };
        let head = Head {
            id,
            video,
            track: Track { entry, timescale, samples: Vec::new() },
            width: be32(tkhd, dims).unwrap_or(0) >> 16,
            height: be32(tkhd, dims + 4).unwrap_or(0) >> 16,
            lead,
            hidden,
        };
        out.push((head, stbl));
    }
    Ok(out)
}

/// 目次が揃った普通の MP4 を開く。
pub fn open(source: Source) -> Result<Media> {
    let size = source.size()?;
    let mut offset = 0;
    let moov = loop {
        ensure!(offset + 8 <= size, "no moov (unfinished file)");
        let mut h = [0; 16];
        let n = source.read_at(offset, &mut h)?;
        let small = be32(&h, 0).unwrap_or(0);
        let (head, len) = match small {
            0 => (8, size - offset),
            1 if n == 16 => (16, be64(&h, 8).unwrap_or(0)),
            v => (8, u64::from(v)),
        };
        ensure!(len >= head && offset + len <= size, "damaged MP4");
        if &h[4..8] == b"moov" {
            ensure!(len < 1 << 30, "moov is too large");
            let mut b = vec![0; (len - head) as usize];
            source.read_exact_at(offset + head, &mut b)?;
            break b;
        }
        offset += len;
    };
    let mut parsed = Vec::new();
    for (mut h, stbl) in heads(&moov)? {
        h.track.samples = table(stbl, h.track.timescale, h.video)?;
        parsed.push(h);
    }
    assemble(parsed, vec![source])
}

fn table(stbl: &[u8], scale: u32, video: bool) -> Result<Vec<Sample>> {
    let get = |k: &[u8; 4]| find(stbl, k).with_context(|| format!("no {}", String::from_utf8_lossy(k)));
    let (stsz, stts, stsc) = (get(b"stsz")?, get(b"stts")?, get(b"stsc")?);
    let fixed = be32(stsz, 4).unwrap_or(0);
    let count = be32(stsz, 8).unwrap_or(0) as usize;
    ensure!(fixed != 0 || stsz.len() >= 12 + count * 4, "damaged stsz");
    let keys: Option<Vec<u32>> = find(stbl, b"stss")
        .map(|b| (0..be32(b, 4).unwrap_or(0) as usize).filter_map(|i| be32(b, 8 + i * 4)).collect());
    let offsets: Vec<u64> = if let Some(b) = find(stbl, b"co64") {
        (0..be32(b, 4).unwrap_or(0) as usize).filter_map(|i| be64(b, 8 + i * 8)).collect()
    } else {
        let b = get(b"stco")?;
        (0..be32(b, 4).unwrap_or(0) as usize).filter_map(|i| be32(b, 8 + i * 4).map(u64::from)).collect()
    };
    let runs: Vec<(u32, u32)> = (0..be32(stsc, 4).unwrap_or(0) as usize)
        .filter_map(|i| Some((be32(stsc, 8 + i * 12)?, be32(stsc, 12 + i * 12)?)))
        .collect();
    let mut times = (0..be32(stts, 4).unwrap_or(0) as usize)
        .filter_map(|i| Some((be32(stts, 8 + i * 8)?, be32(stts, 12 + i * 8)?)))
        .flat_map(|(c, d)| std::iter::repeat_n(d, c as usize));
    let late = find(stbl, b"ctts").unwrap_or_default();
    let signed = late.first() == Some(&1);
    let mut late = (0..be32(late, 4).unwrap_or(0) as usize)
        .filter_map(|i| Some((be32(late, 8 + i * 8)?, be32(late, 12 + i * 8)?)))
        .flat_map(|(c, d)| std::iter::repeat_n(if signed { i64::from(d as i32) } else { i64::from(d) }, c as usize));
    let mut out = Vec::with_capacity(count);
    let mut clock = 0i64;
    let mut run = 0;
    for (c, start) in offsets.iter().enumerate() {
        while run + 1 < runs.len() && runs[run + 1].0 as usize <= c + 1 {
            run += 1;
        }
        let mut at = *start;
        for _ in 0..runs.get(run).map_or(0, |r| r.1) {
            let i = out.len();
            if i >= count {
                break;
            }
            let size = if fixed != 0 { fixed } else { be32(stsz, 12 + i * 4).unwrap_or(0) };
            let d = i64::from(times.next().context("stts is too short")?);
            let (pts, dts) = (unscale(clock + late.next().unwrap_or(0), scale), unscale(clock, scale));
            clock += d;
            let key = !video || keys.as_ref().is_none_or(|k| k.binary_search(&(i as u32 + 1)).is_ok());
            out.push(Sample { source: 0, offset: at, size, pts, dts, duration: unscale(clock, scale) - dts, key });
            at += u64::from(size);
        }
    }
    ensure!(out.len() == count, "sample count mismatch");
    Ok(out)
}

/// 断片化された MP4（初期化データ＋断片のファイル列）を1トラック分読む。
pub fn open_fragments(init: &[u8], chunks: Vec<Source>) -> Result<Media> {
    let moov = find(init, b"moov").context("no moov in the init segment")?;
    let mut tracks: Vec<Head> = heads(moov)?.into_iter().map(|(h, _)| h).collect();
    // 既定値（trex）: 長さ、サイズ、フラグ
    let mvex = find(moov, b"mvex").unwrap_or_default();
    let defaults = |id: u32| {
        Boxes(mvex)
            .filter(|(k, _)| k == b"trex")
            .find(|(_, b)| be32(b, 4) == Some(id))
            .map_or((0, 0, 0), |(_, b)| (be32(b, 12).unwrap_or(0), be32(b, 16).unwrap_or(0), be32(b, 20).unwrap_or(0)))
    };
    for (n, chunk) in chunks.iter().enumerate() {
        let mut data = vec![0; usize::try_from(chunk.size()?)?];
        chunk.read_exact_at(0, &mut data)?;
        let mut pos = 0usize;
        let mut it = Boxes(&data);
        while let Some((kind, body)) = it.next() {
            let start = pos;
            pos = data.len() - it.0.len();
            if &kind != b"moof" {
                continue;
            }
            for (_, traf) in Boxes(body).filter(|(k, _)| k == b"traf") {
                let tfhd = find(traf, b"tfhd").context("no tfhd")?;
                let flags = be32(tfhd, 0).unwrap_or(0) & 0xff_ffff;
                let id = be32(tfhd, 4).unwrap_or(0);
                let Some(h) = tracks.iter_mut().find(|h| h.id == id) else { continue };
                let (mut dur, mut size, mut fl) = defaults(id);
                let mut o = 8;
                let mut base = start as u64;
                if flags & 1 != 0 {
                    base = be64(tfhd, o).unwrap_or(0);
                    o += 8;
                }
                if flags & 2 != 0 {
                    o += 4;
                }
                for (bit, v) in [(8, &mut dur), (0x10, &mut size), (0x20, &mut fl)] {
                    if flags & bit != 0 {
                        *v = be32(tfhd, o).unwrap_or(0);
                        o += 4;
                    }
                }
                let mut clock = find(traf, b"tfdt")
                    .and_then(|b| if b.first() == Some(&1) { be64(b, 4) } else { be32(b, 4).map(u64::from) })
                    .context("no tfdt")? as i64;
                let mut at = base;
                for (_, trun) in Boxes(traf).filter(|(k, _)| k == b"trun") {
                    let version = trun.first().copied().unwrap_or(0);
                    let tf = be32(trun, 0).unwrap_or(0) & 0xff_ffff;
                    let count = be32(trun, 4).unwrap_or(0);
                    let mut o = 8;
                    if tf & 1 != 0 {
                        at = base.wrapping_add_signed(i64::from(be32(trun, o).unwrap_or(0) as i32));
                        o += 4;
                    }
                    let mut first = None;
                    if tf & 4 != 0 {
                        first = be32(trun, o);
                        o += 4;
                    }
                    for i in 0..count {
                        let mut next = |bit: u32, d: u32| {
                            if tf & bit == 0 {
                                return Some(d);
                            }
                            o += 4;
                            be32(trun, o - 4)
                        };
                        let d = next(0x100, dur).context("damaged trun")?;
                        let z = next(0x200, size).context("damaged trun")?;
                        let default_flags = if i == 0 { first.unwrap_or(fl) } else { fl };
                        let f = next(0x400, default_flags).context("damaged trun")?;
                        let c = next(0x800, 0).context("damaged trun")?;
                        let c = if version == 0 { i64::from(c) } else { i64::from(c as i32) };
                        ensure!(at + u64::from(z) <= data.len() as u64, "truncated fragment");
                        let s = h.track.timescale;
                        h.track.samples.push(Sample {
                            source: n as u32,
                            offset: at,
                            size: z,
                            pts: unscale(clock + c, s),
                            dts: unscale(clock, s),
                            duration: unscale(i64::from(d), s),
                            key: !h.video || f & 0x1_0000 == 0,
                        });
                        clock += i64::from(d);
                        at += u64::from(z);
                    }
                }
            }
        }
    }
    assemble(tracks, chunks)
}

fn assemble(tracks: Vec<Head>, sources: Vec<Source>) -> Result<Media> {
    let mut m = Media { sources, ..Media::default() };
    let (mut found, mut exact) = (false, false);
    for mut h in tracks {
        // 編集リストの分をずらし、再生の始まりを 0 にそろえる
        for s in &mut h.track.samples {
            s.shift(-h.lead);
        }
        for (s, (dts, pts)) in h.track.samples.iter_mut().zip(&h.hidden) {
            // 終わりの時刻は、詰めても変わっていない
            s.duration += s.pts - *pts;
            (s.dts, s.pts) = (*dts, *pts);
        }
        exact |= !h.hidden.is_empty();
        if h.video {
            h.track.fill_gaps();
        }
        if h.video && !found {
            found = true;
            (m.width, m.height, m.video) = (h.width, h.height, h.track);
        } else if !h.video && m.audio.is_none() {
            m.audio = Some(h.track).filter(|a| !a.samples.is_empty());
        }
    }
    let ends = [m.video.end(), m.audio.as_ref().and_then(Track::end)];
    m.end = ends.into_iter().flatten().max().unwrap_or(0);
    let starts = [m.video.start(), m.audio.as_ref().and_then(Track::start)];
    // 控えがあれば、始点は 0 と分かっている。最初のコマが、それより後のこともある
    m.start = if exact { 0 } else { starts.into_iter().flatten().min().unwrap_or(0).max(0) };
    if m.video.samples.is_empty() && m.audio.is_none() {
        bail!("no video or audio");
    }
    Ok(m)
}

/// 目次の付いた1本の MP4 として読めるようにする。
pub fn view(m: &Media) -> Result<Arc<Virtual>> {
    Ok(Arc::new(Virtual::new(m)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_config_ignores_bitrate_bytes() {
        let aac_48k = mp4a(48_000, 2, 128_000, &[0x11, 0x90]);
        assert_eq!(audio_config(&aac_48k), Some(&[0x11, 0x90][..]));
        // ビットレート欄に偶然 0x11 0x90 が含まれていても、44.1kHz と見分ける
        let aac_44k = mp4a(44_100, 2, 0x0011_9000, &[0x12, 0x10]);
        assert_eq!(audio_config(&aac_44k), Some(&[0x12, 0x10][..]));
        assert_eq!(audio_config(b"not an mp4a box"), None);
    }

    #[test]
    fn plan_handles_huge_gaps_and_near_max_timestamps() {
        let video = Track {
            entry: Vec::new(),
            timescale: VIDEO_SCALE,
            samples: vec![
                Sample { source: 0, offset: 0, size: 10, pts: 0, dts: 0, duration: SECOND / 60, key: true },
                Sample { source: 0, offset: 10, size: 10, pts: Ticks::MAX - 10, dts: Ticks::MAX - 10, duration: 10, key: true },
            ],
        };
        let audio = Track {
            entry: Vec::new(),
            timescale: 48_000,
            samples: vec![Sample { source: 0, offset: 20, size: 5, pts: 0, dts: 0, duration: SECOND / 50, key: true }],
        };
        let m = Media { sources: vec![Arc::new(vec![0u8; 25])], video, audio: Some(audio), start: 0, end: Ticks::MAX, ..Default::default() };
        let p = plan(&m).unwrap();
        assert_eq!(p.order.len(), 3);
        assert_eq!(p.body, 25);
    }
}
