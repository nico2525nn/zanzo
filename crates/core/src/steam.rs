//! Steam ゲームレコーディングの取り込み。
//!
//! Steam のフォルダは読むだけで、書き込みも削除もしない。形式は公開されていないので、
//! 知らない項目は無視し、一部が読めなくても残りで取り込む。

use crate::clip::{Clip, New, Shelf};
use crate::media::{Media, Source};
use crate::ring::Format;
use crate::lang::tr;
use crate::{SECOND, Ticks, mp4, secs, tf};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 取り込む前の1本。
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub dir: PathBuf,
    pub id: String,
    pub name: Option<String>,
    pub app: u64,
    /// 録画した日時（1970年からのミリ秒）。
    pub recorded_ms: Option<i64>,
    pub bytes: u64,
}

/// 音の補正量の記録。日時（秒）→ 48kHz でのサンプル数。
#[derive(Clone, Debug, Default)]
pub struct Drift(BTreeMap<i64, i64>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// ずれていない、または直した。
    Fixed(Ticks),
    Fine,
    /// 録画時に壊れていて、音のデータがない。
    Lost,
    /// 記録が残っていない。
    Unknown,
}

/// Steam の場所から、録画のある場所を全部探す。
pub fn libraries(steam: &Path) -> Vec<PathBuf> {
    fs::read_dir(steam.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("gamerecordings"))
        .filter(|p| p.join("clips").is_dir())
        .collect()
}

pub fn scan(library: &Path) -> Vec<Found> {
    let mut v: Vec<Found> = fs::read_dir(library.join("clips"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| describe(&e.path()))
        .collect();
    v.sort_by(|a, b| b.recorded_ms.cmp(&a.recorded_ms).then_with(|| b.id.cmp(&a.id)));
    v
}

fn describe(dir: &Path) -> Found {
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut f = Found { dir: dir.into(), app: id.split('_').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0), id, ..Default::default() };
    if let Ok(b) = fs::read(dir.join("clip.pb")) {
        for (field, v) in proto(&b) {
            match (field, v) {
                (7, Value::Bytes(s)) => f.name = String::from_utf8(s.to_vec()).ok().filter(|s| !s.trim().is_empty()),
                (4, Value::Int(app)) => f.app = app,
                _ => {}
            }
        }
    }
    let videos = recordings(dir);
    f.recorded_ms = videos.first().and_then(|v| when(v).ok());
    f.bytes = videos.iter().flat_map(|v| fs::read_dir(v).into_iter().flatten().flatten()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum();
    f
}

fn recordings(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir.join("video"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("session.mpd").is_file())
        .collect();
    v.sort();
    v
}

/// クリップの先頭の実時間。録画の開始時刻（フォルダ名、UTC）＋ MPD の開始位置。
fn when(video: &Path) -> Result<i64> {
    let name = video.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let mut it = name.rsplitn(3, '_');
    let (time, date) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    ensure!(date.len() == 8 && time.len() == 6, "unreadable recording date: {name}");
    let n = |s: &str, a: usize, b: usize| s.get(a..b).and_then(|s| s.parse::<i64>().ok()).context("unreadable recording date");
    let day = days(n(date, 0, 4)?, n(date, 4, 6)?, n(date, 6, 8)?);
    let start = (day * 86_400 + n(time, 0, 2)? * 3600 + n(time, 2, 4)? * 60 + n(time, 4, 6)?) * 1000;
    let mpd = fs::read_to_string(video.join("session.mpd"))?;
    let offset = mpd
        .split_once("<Period")
        .and_then(|(_, r)| r.split('>').next()?.split_once("start=\"")?.1.split('"').next())
        .and_then(duration)
        .unwrap_or(0.0);
    Ok(start + (offset * 1000.0).round() as i64)
}

/// 1970年1月1日からの日数。
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `PT1H42M16.502S` を秒にする。
fn duration(s: &str) -> Option<f64> {
    let mut rest = s.strip_prefix("PT")?;
    let mut total = 0.0;
    for (unit, scale) in [('H', 3600.0), ('M', 60.0), ('S', 1.0)] {
        if let Some((n, r)) = rest.split_once(unit) {
            total += n.parse::<f64>().ok()? * scale;
            rest = r;
        }
    }
    Some(total)
}

fn load(video: &Path) -> Result<Media> {
    let stream = |n: u32| -> Result<Media> {
        let init = fs::read(video.join(format!("init-stream{n}.m4s"))).context("no init segment")?;
        let mut files: Vec<(u64, PathBuf)> = fs::read_dir(video)?
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let k = p.file_name()?.to_str()?.strip_prefix(&format!("chunk-stream{n}-"))?.strip_suffix(".m4s")?.parse().ok()?;
                Some((k, p))
            })
            .collect();
        files.sort();
        ensure!(!files.is_empty(), "no recorded data");
        // 途中が欠けていたら、続いている所までで止める
        let run = files.windows(2).position(|w| w[1].0 != w[0].0 + 1).map_or(files.len(), |i| i + 1);
        let sources = files[..run].iter().map(|(_, p)| Ok(Arc::new(File::open(p)?) as Source)).collect::<Result<Vec<_>>>()?;
        mp4::open_fragments(&init, sources)
    };
    let mut m = stream(0)?;
    ensure!(!m.video.samples.is_empty(), "no video");
    if let Ok(a) = stream(1)
        && let Some(mut t) = a.audio
    {
        let shift = m.sources.len() as u32;
        t.samples.iter_mut().for_each(|s| s.source += shift);
        m.sources.extend(a.sources);
        m.audio = Some(t);
    }
    Ok(m)
}

impl Drift {
    /// Steam のログを読む。`utc_offset` は日本なら 32400 秒。
    pub fn read(steam: &Path, utc_offset: i64) -> Self {
        let mut d = Self::default();
        for name in ["streaming_log.previous.txt", "streaming_log.txt"] {
            let Ok(text) = fs::read(steam.join("logs").join(name)) else { continue };
            for l in String::from_utf8_lossy(&text).lines() {
                // [2026-12-25 10:43:17][..] Audio source [..]: init=305059963428, adjustment=90366, ...
                let Some((_, r)) = l.split_once("]: init=") else { continue };
                let Some((init, r)) = r.split_once(", adjustment=") else { continue };
                if init != "0"
                    && let (Some(t), Some(adj)) = (l.get(1..20), r.split(',').next())
                {
                    d.add(t, adj, utc_offset);
                }
            }
        }
        d
    }
    fn add(&mut self, time: &str, adj: &str, utc_offset: i64) {
        let n = |a: usize, b: usize| time.get(a..b).and_then(|s| s.parse::<i64>().ok());
        if let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s), Ok(adj)) =
            (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19), adj.trim().parse())
        {
            self.0.insert(days(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s - utc_offset, adj);
        }
    }
    /// その時刻の補正量。Steam は1分ごとに書くので、90秒以内の一番近いものを使う。
    pub fn at(&self, ms: i64) -> Sound {
        let t = ms / 1000;
        let near = self.0.range(t - 90..=t + 90).min_by_key(|(k, _)| (*k - t).abs());
        match near {
            None => Sound::Unknown,
            Some((_, a)) if a.abs() < 4800 => Sound::Fine,
            Some((_, a)) if *a < 0 || *a > 5 * 48_000 => Sound::Lost,
            Some((_, a)) => Sound::Fixed(a * SECOND / 48_000),
        }
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// まとめて調べた・取り込んだ結果。
#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub found: usize,
    pub done: usize,
    pub bytes: u64,
    pub fixed: usize,
    pub lost: usize,
    /// 前に取り込んだもの。
    pub already: usize,
    pub failed: Vec<String>,
}

/// ゲームの名前。Steam のクリップには番号しか入っていないので、入れてあるゲームの記録から探す。
fn title(steam: &Path, app: u64) -> String {
    let folders = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
    let others = folders.lines().filter_map(|l| entry(l, "path")).map(|p| PathBuf::from(p.replace("\\\\", "\\")));
    let found = std::iter::once(steam.to_path_buf()).chain(others).find_map(|l| {
        let text = fs::read_to_string(l.join(format!("steamapps/appmanifest_{app}.acf"))).ok()?;
        value(&text, "name").map(plain_name)
    });
    found.unwrap_or_else(|| format!("Steam {app}"))
}

/// Steam の記録の1行（`"name"  "Apex Legends"`）が `key` のものなら、その値。
fn entry<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut p = line.trim().split('"');
    p.nth(1)?.eq_ignore_ascii_case(key).then(|| p.nth(1)).flatten()
}
/// Steam の記録（`"name"  "Apex Legends"` が並ぶ）から値を取る。
pub fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| entry(l, key))
}
/// 商標の印を除いた名前。フォルダの名前にもなる。
pub fn plain_name(name: &str) -> String {
    name.replace(['™', '®', '©'], "").trim().into()
}

/// 全部を調べる。`go` なら、まだのものを取り込む。1本ごとに `step` を呼び、`false` ならやめる。
pub fn run(steam: &Path, shelf: &Shelf, drift: &Drift, go: bool, only: Option<&str>, mut step: impl FnMut(&Tally) -> bool) -> Result<Tally> {
    let have: std::collections::HashSet<_> = crate::clip::list(shelf)?.into_iter().filter_map(|c| c.info.origin).collect();
    let all: Vec<Found> = libraries(steam).iter().flat_map(|l| scan(l)).filter(|f| only.is_none_or(|o| f.id.contains(o))).collect();
    let (old, new): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| have.contains(&format!("steam:{}", f.id)));
    let mut t = Tally { found: new.len(), already: old.len(), ..Default::default() };
    if !go {
        t.bytes = new.iter().map(|f| f.bytes).sum();
    }
    for f in new {
        let sound = if go {
            import(&f, shelf, &title(steam, f.app), drift).map(|(_, s)| s)
        } else {
            Ok(f.recorded_ms.map_or(Sound::Unknown, |ms| drift.at(ms)))
        };
        match sound {
            Ok(s) => {
                t.fixed += usize::from(matches!(s, Sound::Fixed(_)));
                t.lost += usize::from(s == Sound::Lost);
            }
            Err(e) => t.failed.push(format!("{}: {e:#}", f.id)),
        }
        t.done += 1;
        if go {
            t.bytes += f.bytes;
            if !step(&t) {
                break;
            }
        }
    }
    Ok(t)
}

/// 1本をコピーして取り込む。映像も音声も再圧縮しない。
pub fn import(found: &Found, shelf: &Shelf, game: &str, drift: &Drift) -> Result<(Clip, Sound)> {
    let videos = recordings(&found.dir);
    let video = videos.first().context("no video folder")?;
    let mut m = load(video)?;
    let recorded = found.recorded_ms.or_else(|| when(video).ok());
    let mut sound = recorded.map_or(Sound::Unknown, |t| drift.at(t));
    if let Sound::Fixed(late) = sound
        && let Some(a) = &mut m.audio
    {
        a.samples.iter_mut().for_each(|s| s.shift(-late));
    }
    if m.audio.is_none() {
        sound = Sound::Lost;
    }
    m.start = m.video.start().unwrap_or(0);
    m.end = m.video.end().unwrap_or(m.start);
    // 映像のない所にはみ出した音は捨てる。余白として残しても使い道がない
    let m = m.slice(m.start, m.end)?;
    let format = Format {
        video_entry: m.video.entry.clone(),
        audio_entry: m.audio.as_ref().map(|a| a.entry.clone()).unwrap_or_default(),
        audio_rate: m.audio.as_ref().map_or(48_000, |a| a.timescale),
        width: m.width,
        height: m.height,
        epoch_ms: recorded.unwrap_or(0) - m.start / 10_000,
        game: game.into(),
    };
    let note = match sound {
        Sound::Fixed(t) => {
            let late = crate::to_secs(t);
            Some(tf!("Fixed Steam audio that was {late:.2} s late", "Steam 録画の音ズレ {late:.2} 秒を修正"))
        },
        Sound::Lost => Some(tr("Steam recorded this without sound", "録画時の不具合で音が入っていません").into()),
        Sound::Fine | Sound::Unknown => None,
    };
    let mut note = note;
    if videos.len() > 1 {
        let rest = videos.len() - 1;
        let more = tf!("{rest} further recordings in this clip were not imported", "続きの録画 {rest} 本は取り込めませんでした");
        note = Some(note.map_or(more.clone(), |n| format!("{n} / {more}")));
    }
    let clip = Clip::create(
        shelf,
        New {
            media: &m,
            format: &format,
            name: found.name.clone().unwrap_or_else(|| found.id.clone()),
            from: m.start,
            to: m.end,
            voice: false,
            marks: &marks(&found.dir, &m),
            origin: Some(format!("steam:{}", found.id)),
            note,
        },
    )?;
    Ok((clip, sound))
}

/// タイムラインのしおり。位置はタイムラインの先頭からのミリ秒。
fn marks(dir: &Path, m: &Media) -> Vec<Ticks> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir.join("timelines")).into_iter().flatten().flatten() {
        let Some(v) = fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
        for x in v["entries"].as_array().into_iter().flatten() {
            let ms = x["time"].as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x["time"].as_f64());
            if let (Some("usermarker"), Some(ms)) = (x["type"].as_str(), ms) {
                out.push(m.start + secs(ms / 1000.0));
            }
        }
    }
    out.retain(|t| (m.start..m.end).contains(t));
    out.sort_unstable();
    out
}

enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

/// protobuf を1段だけ読む。壊れていたら、読めた所まで。
fn proto(mut b: &[u8]) -> Vec<(u64, Value<'_>)> {
    fn varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0;
        for i in 0..10 {
            let (&c, rest) = b.split_first()?;
            *b = rest;
            v |= u64::from(c & 0x7f).checked_shl(i * 7)?;
            if c < 0x80 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    while let Some(k) = varint(&mut b) {
        let skip = match k & 7 {
            0 => {
                let Some(v) = varint(&mut b) else { break };
                out.push((k >> 3, Value::Int(v)));
                continue;
            }
            2 => {
                let Some(n) = varint(&mut b).and_then(|n| usize::try_from(n).ok()) else { break };
                let Some(v) = b.get(..n) else { break };
                out.push((k >> 3, Value::Bytes(v)));
                n
            }
            1 => 8,
            5 => 4,
            _ => break,
        };
        let Some(rest) = b.get(skip..) else { break };
        b = rest;
    }
    out
}
