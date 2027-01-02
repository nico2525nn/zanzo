//! 直前の数分を貯めておく場所。
//!
//! 約2秒を1区間として、圧縮済みのデータをそのまま並べ、目次を末尾に付ける。区間を約30秒ぶん
//! 1つのファイルに書き足していく。ファイルを作る・消す回数が減り、ウイルス対策の検査も減る。
//! 目次をメモリに持ち続けないので、録画側の常駐メモリは区間1つ分で済む。
//! 書きかけで落ちても、読めなくなるのは最後の区間だけ。
//! 別のプロセスは、ファイルを開くだけで読める。開いている間は消されても読み続けられる。

use crate::lang::tr;
use crate::media::{Media, ReadAt, Sample, Source, Track};
use crate::{SECOND, Ticks};
use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const MAGIC: &[u8; 8] = b"ZNZSEG04";
const ROW: usize = 24;
const TAIL: usize = 24;
/// 先頭の印と、区間全体の長さ。
const HEAD: usize = 16;

/// 録画1回分に共通する情報。各区間に入れるので、どの区間からでも読める。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Format {
    pub video_entry: Vec<u8>,
    pub audio_entry: Vec<u8>,
    pub audio_rate: u32,
    pub width: u32,
    pub height: u32,
    /// 時刻 0 にあたる実時間（1970年からのミリ秒）。
    pub epoch_ms: i64,
    pub game: String,
}

impl Format {
    /// 数はそのまま、長さの決まらないものは長さを先に付けて並べる。
    fn write(&self, out: &mut Vec<u8>) {
        out.extend(self.epoch_ms.to_le_bytes());
        [self.audio_rate, self.width, self.height].iter().for_each(|n| out.extend(n.to_le_bytes()));
        for b in [&self.video_entry, &self.audio_entry, self.game.as_bytes()] {
            out.extend((b.len() as u32).to_le_bytes());
            out.extend(b);
        }
    }
    fn read(mut b: &[u8]) -> Option<Self> {
        let mut take = |n: usize| {
            let (head, rest) = b.split_at_checked(n)?;
            b = rest;
            Some(head)
        };
        let epoch_ms = i64::from_le_bytes(take(8)?.try_into().ok()?);
        let mut number = || Some(u32::from_le_bytes(take(4)?.try_into().ok()?));
        let (audio_rate, width, height) = (number()?, number()?, number()?);
        let mut block = || {
            let n = u32::from_le_bytes(take(4)?.try_into().ok()?);
            take(n as usize)
        };
        let (video_entry, audio_entry) = (block()?.into(), block()?.into());
        Some(Self { video_entry, audio_entry, audio_rate, width, height, epoch_ms, game: String::from_utf8(block()?.into()).ok()? })
    }
}

/// 中身の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Audio = 0,
    Video = 1,
    /// 自分の声を重ねた音。
    Voiced = 2,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    kind: Kind,
    key: bool,
    size: u32,
    pts: Ticks,
    /// `pts` から `dts` までの差。
    delay: u32,
    duration: u32,
}

impl Row {
    fn new(kind: Kind, s: &Sample) -> Self {
        let short = |t: Ticks| u32::try_from(t.max(0)).unwrap_or(u32::MAX);
        Row { kind, key: s.key, size: s.size, pts: s.pts, delay: short(s.pts - s.dts), duration: short(s.duration) }
    }
    fn sample(&self, source: u32, offset: u64) -> Sample {
        let dts = self.pts - Ticks::from(self.delay);
        Sample { source, offset, size: self.size, pts: self.pts, dts, duration: Ticks::from(self.duration), key: self.key }
    }
}

/// 書きかけの1区間。閉じるまでメモリに置き、1回の書き込みで済ませる。
pub struct Segment {
    head: usize,
    data: Vec<u8>,
    rows: Vec<Row>,
}

impl Segment {
    /// `reuse` は前の区間の入れ物。確保し直さずに使い回す。
    pub fn new(format: &Format, mut reuse: Vec<u8>) -> Self {
        reuse.clear();
        reuse.extend_from_slice(MAGIC);
        // 区間全体の長さは、閉じるときに書く
        reuse.extend_from_slice(&[0; 8]);
        format.write(&mut reuse);
        Self { head: reuse.len(), data: reuse, rows: Vec::with_capacity(256) }
    }
    pub fn push_sample(&mut self, kind: Kind, s: &Sample, bytes: &[u8]) {
        self.rows.push(Row::new(kind, &Sample { size: bytes.len() as u32, ..*s }));
        self.data.extend_from_slice(bytes);
    }
    fn end(&self) -> Option<Ticks> {
        self.rows.iter().map(|r| r.pts + Ticks::from(r.duration)).max()
    }
    /// 目次を付けて、書ける形にする。
    fn seal(mut self) -> Vec<u8> {
        self.data.extend(index(&self.rows, self.head, self.data.len() as u64));
        let len = self.data.len() as u64;
        self.data[8..16].copy_from_slice(&len.to_le_bytes());
        self.data
    }
}

/// 区間の末尾に付ける目次。`table` は、目次が始まる位置。
fn index(rows: &[Row], head: usize, table: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(rows.len() * ROW + TAIL);
    for r in rows {
        out.extend_from_slice(&[r.kind as u8, u8::from(r.key), 0, 0]);
        out.extend_from_slice(&r.size.to_le_bytes());
        out.extend_from_slice(&r.pts.to_le_bytes());
        out.extend_from_slice(&r.duration.to_le_bytes());
        out.extend_from_slice(&r.delay.to_le_bytes());
    }
    out.extend_from_slice(&(head as u32).to_le_bytes());
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    out.extend_from_slice(&table.to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}

/// `samples` を、1つの区間だけのファイルにする。長くてもメモリに溜めない。ディスクに届くまで待つ。
pub fn save(path: &Path, format: &Format, sources: &[Source], samples: &[(Kind, Sample)]) -> Result<()> {
    let empty = Segment::new(format, Vec::new());
    let (head, mut start) = (empty.head, empty.data);
    let rows: Vec<Row> = samples.iter().map(|(k, s)| Row::new(*k, s)).collect();
    let table = head as u64 + rows.iter().map(|r| u64::from(r.size)).sum::<u64>();
    let end = index(&rows, head, table);
    start[8..16].copy_from_slice(&(table + end.len() as u64).to_le_bytes());
    let written = (|| {
        let mut f = std::io::BufWriter::with_capacity(1 << 20, File::create(path)?);
        f.write_all(&start)?;
        let mut b = Vec::new();
        for (_, s) in samples {
            b.resize(s.size as usize, 0);
            sources[s.source as usize].read_exact_at(s.offset, &mut b)?;
            f.write_all(&b)?;
            crate::progress::wrote(b.len())?;
        }
        f.write_all(&end)?;
        f.into_inner().map_err(std::io::IntoInnerError::into_error)?.sync_all()
    })();
    Ok(written.inspect_err(|_| {
        fs::remove_file(path).ok();
    })?)
}

/// `at` から始まる区間の長さ。書きかけや、区間でないものなら `None`。
fn length(file: &dyn ReadAt, at: u64, size: u64) -> Option<u64> {
    let mut b = [0; 16];
    (size >= at + (HEAD + TAIL) as u64).then_some(())?;
    file.read_exact_at(at, &mut b).ok()?;
    let len = u64::from_le_bytes(b[8..].try_into().ok()?);
    (&b[..8] == MAGIC && len >= (HEAD + TAIL) as u64 && at + len <= size).then_some(len)
}

/// ファイルに入っている区間の (始まり, 長さ)。
fn walk(file: &dyn ReadAt) -> Vec<(u64, u64)> {
    let size = file.size().unwrap_or(0);
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(len) = length(file, at, size) {
        out.push((at, len));
        at += len;
    }
    out
}

/// 区間1つの目次を読む。
fn read(file: &dyn ReadAt, at: u64, size: u64) -> Result<(Format, u64, Vec<Row>)> {
    let mut tail = [0; TAIL];
    file.read_exact_at(at + size - TAIL as u64, &mut tail)?;
    ensure!(&tail[16..] == MAGIC, "segment has no index");
    let head = u32::from_le_bytes(tail[..4].try_into()?) as u64;
    let count = u32::from_le_bytes(tail[4..8].try_into()?) as usize;
    let table = u64::from_le_bytes(tail[8..16].try_into()?);
    ensure!(head >= HEAD as u64 && head <= table && table + (count * ROW + TAIL) as u64 == size, "segment index is damaged");
    let mut info = vec![0; head as usize - HEAD];
    file.read_exact_at(at + HEAD as u64, &mut info)?;
    let format = Format::read(&info).context("segment header is damaged")?;
    let mut raw = vec![0; count * ROW];
    file.read_exact_at(at + table, &mut raw)?;
    let rows: Vec<Row> = raw
        .chunks_exact(ROW)
        .map(|r| Row {
            kind: match r[0] {
                0 => Kind::Audio,
                1 => Kind::Video,
                _ => Kind::Voiced,
            },
            key: r[1] != 0,
            size: u32::from_le_bytes(r[4..8].try_into().expect("4")),
            pts: i64::from_le_bytes(r[8..16].try_into().expect("8")),
            duration: u32::from_le_bytes(r[16..20].try_into().expect("4")),
            delay: u32::from_le_bytes(r[20..24].try_into().expect("4")),
        })
        .collect();
    let bytes: u64 = rows.iter().map(|r| u64::from(r.size)).sum();
    ensure!(head + bytes == table, "segment index does not match its data");
    Ok((format, at + head, rows))
}

/// 複数の区間を、続いた1本として読む。
fn join(sources: Vec<Source>, segments: Vec<(u32, (Format, u64, Vec<Row>))>) -> Result<(Media, Format)> {
    let mut m = Media { sources, ..Default::default() };
    let (mut audio, mut voiced) = (Track::default(), Track::default());
    let mut format: Option<Format> = None;
    for (source, (f, mut at, rows)) in segments {
        let known = format.get_or_insert_with(|| f.clone());
        // 解像度などが変わったら、新しいほうだけを残す
        if known.video_entry != f.video_entry || known.epoch_ms != f.epoch_ms {
            (m.video, audio, voiced) = Default::default();
            *known = f;
        } else if known.audio_entry.is_empty() {
            // 音が映像より後に始まると、最初の区間には音の情報がない
            (known.audio_entry, known.audio_rate) = (f.audio_entry, f.audio_rate);
        }
        for r in rows {
            let s = r.sample(source, at);
            at += u64::from(r.size);
            let track = match r.kind {
                Kind::Video => &mut m.video,
                Kind::Audio => &mut audio,
                Kind::Voiced => &mut voiced,
            };
            // 時刻が戻るデータは再生を壊すので入れない
            if track.samples.last().is_none_or(|p| p.dts < s.dts) {
                track.samples.push(s);
            }
        }
    }
    let format = format.context(tr("Nothing recorded yet", "録画がまだありません"))?;
    m.video.entry.clone_from(&format.video_entry);
    m.video.timescale = crate::mp4::VIDEO_SCALE;
    for a in [&mut audio, &mut voiced] {
        a.entry.clone_from(&format.audio_entry);
        a.timescale = format.audio_rate;
    }
    (m.width, m.height) = (format.width, format.height);
    let first = m.video.samples.iter().position(|s| s.key).context(tr("Nothing recorded yet", "録画がまだありません"))?;
    m.video.samples.drain(..first);
    // 空いた所は直前のコマを出し続ける
    m.video.fill_gaps();
    m.start = m.video.start().unwrap_or(0);
    m.end = m.video.end().unwrap_or(m.start);
    if !audio.entry.is_empty() {
        for (a, slot) in [(audio, &mut m.audio), (voiced, &mut m.voiced)] {
            let mut a = a;
            a.samples.retain(|s| s.end() > m.start);
            m.end = m.end.max(a.end().unwrap_or(m.end));
            *slot = Some(a).filter(|a| !a.samples.is_empty());
        }
    }
    Ok((m, format))
}

pub(crate) fn quiet_gaps(m: &mut Media) {
    for a in [&mut m.audio, &mut m.voiced].into_iter().flatten() {
        fill_quiet(a, m.start, &mut m.sources);
    }
}
/// 音のない所に、無音を入れる。`start` からの、始まりの遅れも埋める。間を空けたままにすると、後ろの音が前へ詰まる再生ソフトがある。
fn fill_quiet(a: &mut Track, start: Ticks, sources: &mut Vec<Source>) {
    /// 48kHz ステレオの AAC-LC の、無音の1つ分（1024サンプル）。
    const SILENCE: [u8; 6] = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
    const LONG: Ticks = 1024 * SECOND / 48_000;
    /// これより長い途切れは、そのままにする。スリープを挟んだクリップでは何十時間にもなり、目次だけで数百 MB になる。
    const MOST: Ticks = 3600 * SECOND;
    if !matches!(crate::mp4::audio_config(&a.entry), Some([0x11, 0x90] | [0x11, 0x90, 0x56, 0xe5, 0x00])) {
        return;
    }
    let source = sources.len() as u32;
    let mut out: Vec<Sample> = Vec::with_capacity(a.samples.len());
    let mut budget = MOST;
    if let Some(first) = a.samples.first().filter(|s| s.pts - start < MOST) {
        // 切り捨てて、始点より前には無音を置かない
        let late = (first.pts - start).max(0) / LONG;
        let fill = late.min(budget / LONG);
        budget -= fill * LONG;
        out.extend((1..=fill).rev().map(|n| Sample { source, offset: 0, size: SILENCE.len() as u32, pts: first.pts - n * LONG, dts: first.pts - n * LONG, duration: LONG, key: true }));
    }
    for s in &a.samples {
        while budget >= LONG
            && let Some(end) = out.last().map(Sample::end).filter(|end| (LONG / 2 + 1..MOST).contains(&(s.pts - end)))
        {
            out.push(Sample { source, offset: 0, size: SILENCE.len() as u32, pts: end, dts: end, duration: LONG, key: true });
            budget -= LONG;
        }
        out.push(*s);
    }
    if out.len() > a.samples.len() {
        sources.push(Arc::new(SILENCE.to_vec()));
        a.samples = out;
    }
}

/// 書いたファイル。
struct Kept {
    path: PathBuf,
    end: Ticks,
    size: u64,
    /// 最初のキーフレーム。
    key: Option<Ticks>,
    segments: u32,
}

/// 貯めている区間の並び。古いものから消す。
struct Ring {
    dir: PathBuf,
    session: u64,
    next: u32,
    /// 1つのファイルに入れる区間の数。
    chunk: u32,
    kept: Vec<Kept>,
    /// 書き足している途中のファイル。`kept` の最後。
    open: Option<File>,
    keep: Ticks,
    /// 前の録画の区間。ゲームが落ちた直前を残すため、期限が来るまでは消さない。
    old: std::collections::VecDeque<(PathBuf, SystemTime)>,
}

fn segments(dir: &Path) -> Vec<(u64, u32, PathBuf)> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            // 利用者が他のファイルも置いている場所かもしれない。Zanzo が付ける名前だけを相手にする
            let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
            let (a, b) = p.file_name()?.to_str()?.strip_suffix(".zseg")?.split_once('-')?;
            (digits(a) && digits(b) && b.len() == 8).then_some(())?;
            Some((a.parse().ok()?, b.parse().ok()?, p))
        })
        .collect();
    v.sort_unstable();
    v
}

/// 残っている録画。古い順。最後のものが、今の（または最後の）録画。
pub fn sessions(dir: &Path) -> Vec<u64> {
    let mut v: Vec<u64> = segments(dir).into_iter().map(|s| s.0).collect();
    v.dedup();
    v
}

fn marks_file(dir: &Path, session: u64) -> PathBuf {
    dir.join(format!("{session}.marks"))
}
/// しおり（1行に1つの時刻）。録画中は足すだけなので、読むのと書くのが重なっても壊れない。
pub fn marks(dir: &Path, session: u64) -> Vec<Ticks> {
    fs::read_to_string(marks_file(dir, session)).unwrap_or_default().lines().filter_map(|l| l.parse().ok()).collect()
}
pub fn mark(dir: &Path, session: u64, at: Ticks) -> std::io::Result<()> {
    writeln!(File::options().append(true).create(true).open(marks_file(dir, session))?, "{at}")
}

/// 録画がもうない、しおりだけを消す。
fn drop_orphan_marks(dir: &Path) {
    let left = sessions(dir);
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let session = p.file_name().and_then(|n| n.to_str()?.strip_suffix(".marks")?.parse::<u64>().ok());
        if session.is_some_and(|n| !left.contains(&n) && marks_file(dir, n) == p) {
            fs::remove_file(p).ok();
        }
    }
}

/// `keep` より古い録画を消す。もう何も残っていないと言い切れるときだけ真。
///
/// 外してあるドライブなどで読めないときは、残っているかもしれないので偽。
pub fn expire(dir: &Path, keep: Ticks) -> bool {
    Ring::old(dir, None, keep);
    drop_orphan_marks(dir);
    fs::read_dir(dir).is_ok() && sessions(dir).is_empty()
}

/// 録画を、期限に関係なく全部消す。消せないものが残ったら偽。
pub fn purge(dir: &Path) -> bool {
    for (_, _, p) in segments(dir) {
        fs::remove_file(p).ok();
    }
    drop_orphan_marks(dir);
    sessions(dir).is_empty()
}

impl Ring {
    fn create(dir: &Path, session: u64, keep: Ticks) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        // 消すのはファイル単位なので、長すぎると余分に残る
        let chunk = (keep / 16 / SEGMENT).clamp(1, 15) as u32;
        let old = Self::old(dir, Some(session), keep);
        drop_orphan_marks(dir);
        Ok(Self { dir: dir.into(), session, next: 0, chunk, kept: Vec::new(), open: None, keep, old })
    }
    /// 前の録画の区間と、消してよくなる時刻。期限を過ぎているものは、ここで消す。
    fn old(dir: &Path, except: Option<u64>, keep: Ticks) -> std::collections::VecDeque<(PathBuf, SystemTime)> {
        let life = Duration::from_micros(keep.max(0) as u64 / 10);
        let mut old = segments(dir)
            .into_iter()
            .filter(|s| Some(s.0) != except)
            .map(|(_, _, p)| {
                let written = fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                (p, written + life)
            })
            .collect();
        Self::expire(&mut old);
        old
    }
    fn expire(old: &mut std::collections::VecDeque<(PathBuf, SystemTime)>) {
        let now = SystemTime::now();
        // 時計が大きく戻されたら、残っている理由が分からないので消す
        let far = now + Duration::from_secs(24 * 3600);
        old.retain(|(p, until)| {
            let stay = (now..=far).contains(until);
            if !stay {
                fs::remove_file(p).ok();
            }
            stay
        });
    }
    /// 区間を書き足し、期限を過ぎたファイルを消す。入れ物を返す。
    fn push(&mut self, s: Segment) -> std::io::Result<Vec<u8>> {
        let end = s.end().unwrap_or(0);
        let key = s.rows.iter().find(|r| r.kind == Kind::Video && r.key).map(|r| r.pts);
        let data = s.seal();
        if self.open.is_none() || self.kept.last().is_none_or(|k| k.segments >= self.chunk) {
            let path = self.dir.join(format!("{}-{:08}.zseg", self.session, self.next));
            self.next += 1;
            self.open = Some(File::create(&path)?);
            self.kept.push(Kept { path, end, size: 0, key: None, segments: 0 });
        }
        let (file, k) = (self.open.as_mut().expect("open"), self.kept.last_mut().expect("kept"));
        if let Err(e) = file.write_all(&data) {
            // 途中まで書けた所は読めない。続きは新しいファイルに書く
            self.open = None;
            // 満杯で書けないのかもしれない。期限の切れた分を消して、空きを作る
            self.sweep(end);
            return Err(e);
        }
        k.size += data.len() as u64;
        k.end = k.end.max(end);
        k.key = k.key.or(key);
        k.segments += 1;
        self.sweep(end);
        Ok(data)
    }
    fn sweep(&mut self, end: Ticks) {
        Self::expire(&mut self.old);
        let limit = end - self.keep;
        // 絵が止まっている間は新しいコマが来ない。その絵が入った区間は、期限を過ぎても残す
        let anchor = self.kept.iter().rposition(|k| k.key.is_some_and(|t| t <= limit));
        let (mut i, last) = (0, self.kept.len().saturating_sub(1));
        self.kept.retain(|k| {
            let stay = k.end >= limit || Some(i) == anchor || i == last;
            i += 1;
            if !stay {
                fs::remove_file(&k.path).ok();
            }
            stay
        });
    }
}

/// 録画したデータを区間に分けて貯める。
pub struct Writer {
    ring: Ring,
    format: Format,
    segment: Option<(Segment, Ticks)>,
    spare: Vec<u8>,
    need_key: bool,
    last: Ticks,
}

/// 1区間の長さ。
const SEGMENT: Ticks = 2 * SECOND;

impl Writer {
    pub fn create(dir: &Path, session: u64, keep: Ticks, format: Format) -> std::io::Result<Self> {
        let ring = Ring::create(dir, session, keep)?;
        Ok(Self { ring, format, segment: None, spare: Vec::with_capacity(4 << 20), need_key: true, last: Ticks::MIN })
    }
    /// 復号の情報が変わった。前の区間を閉じて切り替える。
    pub fn video_format(&mut self, entry: &[u8], width: u32, height: u32) -> std::io::Result<()> {
        if self.format.video_entry == entry {
            return Ok(());
        }
        let r = self.flush();
        (self.format.width, self.format.height) = (width, height);
        self.format.video_entry = entry.into();
        r
    }
    pub fn audio_format(&mut self, entry: &[u8]) -> std::io::Result<()> {
        if self.format.audio_entry == entry {
            return Ok(());
        }
        let r = self.flush();
        self.format.audio_entry = entry.into();
        r
    }
    pub fn video(&mut self, s: &Sample, bytes: &[u8]) -> std::io::Result<()> {
        if self.format.video_entry.is_empty() || s.dts <= self.last || (self.need_key && !s.key) {
            return Ok(());
        }
        // どの区間からでも見られるように、キーフレームの前で切る
        let mut r = Ok(());
        if s.key && self.segment.as_ref().is_some_and(|(_, since)| s.pts - since >= SEGMENT) {
            r = self.flush();
        }
        (self.need_key, self.last) = (false, s.dts);
        self.current(s.pts).push_sample(Kind::Video, s, bytes);
        r
    }
    /// `voiced` は、自分の声を重ねた音。
    pub fn audio(&mut self, voiced: bool, s: &Sample, bytes: &[u8]) -> std::io::Result<()> {
        // 映像が始まるまでの音は要らない
        if self.last == Ticks::MIN {
            return Ok(());
        }
        self.current(s.pts).push_sample(if voiced { Kind::Voiced } else { Kind::Audio }, s, bytes);
        // 絵が止まっていてキーフレームが来ない間も、区間を区切る
        if self.segment.as_ref().is_some_and(|(_, since)| s.pts - since >= SEGMENT * 2) { self.flush() } else { Ok(()) }
    }
    fn current(&mut self, at: Ticks) -> &mut Segment {
        let (format, spare) = (&self.format, &mut self.spare);
        &mut self.segment.get_or_insert_with(|| (Segment::new(format, std::mem::take(spare)), at)).0
    }
    /// 今の区間を閉じて、他から読めるようにする。
    pub fn flush(&mut self) -> std::io::Result<()> {
        let Some((g, _)) = self.segment.take() else { return Ok(()) };
        match self.ring.push(g) {
            Ok(buffer) => {
                self.spare = buffer;
                Ok(())
            }
            Err(e) => {
                // 欠けた所の続きは復号できないので、次のキーフレームまで捨てる
                self.need_key = true;
                Err(e)
            }
        }
    }
    /// 検査用。書き込みに失敗したのと同じ状態にする。
    #[doc(hidden)]
    pub fn lose(&mut self) -> std::io::Result<()> {
        self.segment = None;
        self.need_key = true;
        Err(std::io::ErrorKind::StorageFull.into())
    }
    pub fn bytes(&self) -> u64 {
        self.ring.kept.iter().map(|k| k.size).sum()
    }
}

/// 最後の録画の、後ろから `last` の長さを開く。開いた区間は、読み終わるまで消えても読める。
pub fn snapshot(dir: &Path, last: Ticks) -> Result<(Media, Format)> {
    snapshot_of(dir, *sessions(dir).last().context(tr("Nothing recorded yet", "録画がまだありません"))?, last)
}

pub fn snapshot_of(dir: &Path, session: u64, last: Ticks) -> Result<(Media, Format)> {
    let mut sources: Vec<Source> = Vec::new();
    let mut found = Vec::new();
    let mut end = None;
    'all: for (_, _, p) in segments(dir).iter().rev().filter(|s| s.0 == session) {
        // 掃除と行き違いになったファイルや、壊れた区間は飛ばす
        let Ok(f) = File::open(p) else { continue };
        let f: Source = Arc::new(f);
        let source = sources.len() as u32;
        sources.push(f.clone());
        for (at, len) in walk(&*f).into_iter().rev() {
            let Ok(x) = read(&*f, at, len) else { continue };
            let Some(t) = x.2.iter().map(|r| r.pts + Ticks::from(r.duration)).max() else { continue };
            let from = *end.get_or_insert(t) - last;
            let enough = x.2.iter().any(|r| r.kind == Kind::Video && r.key && r.pts <= from);
            found.push((source, x));
            if enough {
                break 'all;
            }
        }
    }
    // 画面に渡す1本は、古い順に並んでいるほうが読みやすい
    found.reverse();
    let n = sources.len() as u32;
    sources.reverse();
    found.iter_mut().for_each(|f| f.0 = n - 1 - f.0);
    let (m, f) = join(sources, found)?;
    let from = m.end - last;
    let mut m = if m.start < from { m.slice(from, m.end)? } else { m };
    // 切り出した後で埋める。スリープを挟んだ録画では、途切れが何十時間にもなる
    quiet_gaps(&mut m);
    Ok((m, f))
}

/// 区間1つの中身。余白の読み出しに使う。
pub(crate) fn raw(file: &Source) -> Result<Vec<(Kind, Sample)>> {
    let (_, mut at, rows) = read(&**file, 0, file.size()?)?;
    let mut place = |r: Row| {
        let s = r.sample(0, at);
        at += u64::from(r.size);
        (r.kind, s)
    };
    Ok(rows.into_iter().map(&mut place).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_reads_back_and_a_cut_one_is_refused() {
        let f = Format { video_entry: vec![0, 255, 7], audio_entry: Vec::new(), audio_rate: 48_000, width: 1920, height: 1080, epoch_ms: -5, game: "ゲーム".into() };
        let mut b = Vec::new();
        f.write(&mut b);
        assert_eq!(Format::read(&b), Some(f));
        assert!((0..b.len()).all(|n| Format::read(&b[..n]).is_none()));
    }

    #[test]
    fn fill_quiet_checks_esds_keeps_start_and_caps_total() {
        let long = 1024 * SECOND / 48_000;
        let sample = |t: Ticks| Sample { source: 0, offset: 0, size: 4, pts: t, dts: t, duration: long, key: true };
        // ビットレートに 0x11 0x90 を含む別形式は触らない
        let mut other = Track { entry: crate::mp4::mp4a(44_100, 2, 0x0011_9000, &[0x12, 0x10]), timescale: 44_100, samples: vec![sample(SECOND)] };
        let mut sources = vec![Arc::new(vec![0u8; 4]) as Source];
        fill_quiet(&mut other, 0, &mut sources);
        assert_eq!(other.samples.len(), 1);
        // 頭を埋めても start より前には置かない
        let mut aac = Track { entry: crate::mp4::mp4a(48_000, 2, 128_000, &[0x11, 0x90]), timescale: 48_000, samples: vec![sample(long * 3 / 2)] };
        fill_quiet(&mut aac, 0, &mut sources);
        assert!(aac.samples.first().unwrap().pts >= 0);
        // 50分の途切れが2回続いても、全体で MOST（60分）以内に抑える
        let gap = 50 * 60 * SECOND;
        let mut slept = Track {
            entry: crate::mp4::mp4a(48_000, 2, 128_000, &[0x11, 0x90]),
            timescale: 48_000,
            samples: vec![sample(0), sample(gap), sample(gap * 2)],
        };
        let mut sources = vec![Arc::new(vec![0u8; 4]) as Source];
        fill_quiet(&mut slept, 0, &mut sources);
        assert!(slept.samples.len() as Ticks * long <= 3600 * SECOND + 3 * long);
    }
}
