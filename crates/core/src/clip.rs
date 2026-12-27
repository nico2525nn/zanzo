//! 保存したクリップ。
//!
//! ```text
//! <保存先>/<ゲーム>/<名前>.mp4            選んだ範囲だけ。人に送るのはこれ
//! <保存先>/.zanzo/<id>.json               名前・範囲・しおり
//! <保存先>/.zanzo/<id>-<版>.zseg          選んだ範囲からはみ出した分（余白）
//! ```
//!
//! 同じデータを2か所に置かない。切り直すと、2つのファイルの間でコマを移し替える。

use crate::lang::tr;
use crate::media::{Media, Sample, Source, Track};
use crate::ring::{self, Format, Kind, Segment};
use crate::{Ticks, mp4};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Cut {
    /// 見せている MP4 の、元の時刻での始まりと終わり。
    from: Ticks,
    to: Ticks,
    /// 見せている MP4 の大きさ。途中で落ちたとき、どちらの版かを見分ける。
    size: u64,
    /// 目次の印。大きさが同じでも見分けられる。
    #[serde(default)]
    mark: (u64, u64),
    margin: Option<String>,
    /// 見せている MP4 の音に、自分の声が入っているか。
    #[serde(default)]
    voice: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub game: String,
    /// 見せている MP4 の、保存先からの相対位置。
    file: String,
    /// クリップの始まりの実時間（1970年からのミリ秒）。
    pub recorded_ms: i64,
    pub format: Format,
    /// しおり（元の時刻）。
    #[serde(default)]
    pub marks: Vec<Ticks>,
    cut: Cut,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Cut>,
    /// どこから来たか（Steam の取り込みなど）。同じものを2回取り込まないために使う。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub id: String,
    pub info: Info,
    root: PathBuf,
}

/// ファイル名に使えない文字を置き換える。
pub fn safe_name(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .take(120)
        .collect();
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    let out = out.trim_start().to_string();
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    match out.as_str() {
        "" => tr("Untitled", "無題").into(),
        _ if device => format!("_{out}"),
        _ => out,
    }
}

fn write_atomic(path: &Path, f: impl FnOnce(&mut BufWriter<File>) -> Result<()>) -> Result<u64> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = (|| {
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&part)?);
        f(&mut w)?;
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok(file.metadata()?.len())
    })();
    if result.is_err() {
        fs::remove_file(&part).ok();
        return result;
    }
    let size = result?;
    crate::replace(&part, path).inspect_err(|_| {
        fs::remove_file(&part).ok();
    })?;
    Ok(size)
}

/// 新しいクリップの内容。
pub struct New<'a> {
    pub media: &'a Media,
    pub format: &'a Format,
    pub name: String,
    /// 見せる範囲。`media` のうち残りは余白として取っておく。
    pub from: Ticks,
    pub to: Ticks,
    /// 自分の声を入れるか。入れなくても、余白に取っておく。
    pub voice: bool,
    pub marks: &'a [Ticks],
    pub origin: Option<String>,
    pub note: Option<String>,
}

impl Info {
    /// 見せている MP4 の大きさ。ファイルを見に行かずに分かる。
    pub fn shown_bytes(&self) -> u64 {
        self.cut.size
    }
}

impl Clip {
    pub fn has_margin(&self) -> bool {
        self.info.cut.margin.is_some()
    }
    fn meta(root: &Path) -> PathBuf {
        root.join(".zanzo")
    }
    pub fn path(&self) -> PathBuf {
        // 保存してあるのは `/` 区切り。Windows の一部の機能は、混ざったパスを扱えない
        self.info.file.split('/').fold(self.root.clone(), |p, x| p.join(x))
    }
    pub fn from(&self) -> Ticks {
        self.info.cut.from
    }
    pub fn to(&self) -> Ticks {
        self.info.cut.to
    }
    /// 自分の声を入れてあるか。
    pub fn voice(&self) -> bool {
        self.info.cut.voice
    }
    fn margin(&self) -> Option<PathBuf> {
        self.info.cut.margin.as_ref().map(|m| Self::meta(&self.root).join(m))
    }
    /// 保存先を書き換える間の鍵。別のプロセスや、作業中の一覧表示と行き違わないようにする。
    fn lock(root: &Path) -> Result<File> {
        fs::create_dir_all(Self::meta(root)).context(tr("Cannot write to the clips folder", "保存先に書けません"))?;
        let f = File::create(Self::meta(root).join("lock"))?;
        f.lock()?;
        Ok(f)
    }
    /// 鍵を取った後で、他で変えられていないかを読み直す。
    fn refresh(&mut self) -> Result<()> {
        self.info = serde_json::from_slice(&fs::read(self.json()).context(tr("Clip not found", "クリップが見つかりません"))?)?;
        self.settle()
    }

    /// このクリップが使っている容量（余白を含む）。
    pub fn bytes(&self) -> (u64, u64) {
        let size = |p: PathBuf| fs::metadata(p).map_or(0, |m| m.len());
        (size(self.path()), self.margin().map_or(0, size))
    }

    /// 保存する。ファイルを閉じ、開き直して読めることを確かめてから返す。
    pub fn create(root: &Path, new: New) -> Result<Clip> {
        let game = safe_name(if new.format.game.is_empty() { tr("Game", "ゲーム") } else { &new.format.game });
        let _lock = Self::lock(root)?;
        fs::create_dir_all(root.join(&game))?;
        let name = safe_name(&new.name);
        let mut n = 1;
        // 「別に保存」で、同じ名前が2つ並ばないようにする
        let (name, file) = loop {
            let shown = if n == 1 { name.clone() } else { format!("{name} ({n})") };
            let file = format!("{game}/{shown}.mp4");
            // 同じ名前を同時に取り合わないよう、空のファイルで場所を取る
            match File::create_new(root.join(&game).join(format!("{shown}.mp4"))) {
                Ok(_) => break (shown, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e).context(tr("Cannot write to the clips folder", "保存先に書けません")),
            }
        };
        let recorded_ms = new.format.epoch_ms + new.from / 10_000;
        let id = {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let name = |i: u128| format!("{recorded_ms:x}-{:x}", now + i);
            (0..).map(name).find(|id| !Self::meta(root).join(format!("{id}.json")).exists()).expect("free name")
        };
        let info = Info {
            name,
            game,
            file,
            recorded_ms,
            format: new.format.clone(),
            marks: new.marks.iter().copied().filter(|t| (new.media.start..=new.media.end).contains(t)).collect(),
            cut: Cut { from: new.from, to: new.to, size: 0, mark: (0, 0), margin: None, voice: false },
            pending: None,
            origin: new.origin,
            note: new.note,
        };
        let mut clip = Clip { id, info, root: root.into() };
        clip.apply(new.media, new.from, new.to, new.voice).inspect_err(|_| {
            fs::remove_file(clip.path()).ok();
            let margins = [clip.info.cut.margin.take(), clip.info.pending.take().and_then(|p| p.margin)];
            margins.into_iter().flatten().for_each(|m| {
                fs::remove_file(Self::meta(root).join(m)).ok();
            });
            fs::remove_file(clip.json()).ok();
        })?;
        Ok(clip)
    }

    fn json(&self) -> PathBuf {
        Self::meta(&self.root).join(format!("{}.json", self.id))
    }
    fn store(&self) -> Result<()> {
        write_atomic(&self.json(), |w| Ok(serde_json::to_writer_pretty(w, &self.info)?))?;
        Ok(())
    }

    /// `all` から `[from, to)` を見せる MP4 に、残りを余白に書き分ける。
    fn apply(&mut self, all: &Media, from: Ticks, to: Ticks, voice: bool) -> Result<()> {
        let voice = voice && all.voiced.is_some();
        let shown = all.slice(from, to)?.pick(voice);
        let old = self.margin();
        let version = old.as_ref().and_then(|p| p.file_stem()?.to_str()?.rsplit('-').next()?.parse::<u32>().ok()).unwrap_or(0) + 1;
        let margin = format!("{}-{version}.zseg", self.id);
        let extra = Self::meta(&self.root).join(&margin);
        let has_margin = write_margin(all, &shown, voice, &self.info.format, &extra)?;
        let size = mp4::written_size(&shown)?;
        let next = Cut { from: shown.start, to: shown.end, size, mark: mp4::mark(&shown)?, margin: has_margin.then_some(margin), voice };
        // 先に「これから入れ替える」と書いておく。途中で落ちても load が続きを判断できる
        self.info.pending = Some(next.clone());
        let path = self.path();
        let written = self.store().and_then(|()| write_atomic(&path, |w| mp4::write(&shown, w).map(drop)));
        if let Err(e) = written {
            // MP4 はまだ前のまま。新しい余白は要らない
            fs::remove_file(extra).ok();
            self.info.pending = None;
            self.store().ok();
            return Err(e);
        }
        mp4::open(Arc::new(crate::patient(|| File::open(&path))?)).context(tr("The saved file could not be read back", "保存したファイルを読み直せません"))?;
        self.info.cut = next;
        self.info.pending = None;
        self.store()?;
        if let Some(old) = old {
            fs::remove_file(old).ok();
        }
        Ok(())
    }

    /// 余白も含めた全体。切り直しの画面で使う。
    pub fn media(&self) -> Result<Media> {
        let mut m = mp4::open(Arc::new(File::open(self.path()).context(tr("The clip file is missing", "クリップのファイルがありません"))?))?;
        let shift = self.info.cut.from - m.start;
        shift_all(&mut m, shift);
        if self.info.cut.voice {
            m.voiced = m.audio.take();
        }
        let Some(margin) = self.margin() else { return Ok(m) };
        let file: Source = Arc::new(File::open(margin).context(tr("The spare footage is missing", "余白のファイルがありません"))?);
        merge(m, ring::raw(&file)?, file, &self.info.format)
    }

    /// 範囲を変える。狭くも広くもできる。
    pub fn recut(&mut self, from: Ticks, to: Ticks, voice: bool) -> Result<()> {
        let _lock = Self::lock(&self.root)?;
        self.refresh()?;
        let all = self.media()?;
        self.apply(&all, from, to, voice)
    }

    /// 範囲を変えたものを、別のクリップとして残す。
    pub fn save_as(&self, name: &str, from: Ticks, to: Ticks, voice: bool) -> Result<Clip> {
        let all = self.media()?;
        let origin = None;
        let marks = &self.info.marks;
        Self::create(&self.root, New { media: &all, format: &self.info.format, name: name.into(), from, to, voice, marks, origin, note: None })
    }

    /// 余白を捨てて容量を空ける。以後、外側には広げられない。
    pub fn drop_margin(&mut self) -> Result<()> {
        let _lock = Self::lock(&self.root)?;
        self.refresh()?;
        if let Some(m) = self.margin() {
            self.info.cut.margin = None;
            self.store()?;
            fs::remove_file(m).ok();
        }
        Ok(())
    }

    pub fn rename(&mut self, name: &str) -> Result<()> {
        let _lock = Self::lock(&self.root)?;
        self.refresh()?;
        let name = safe_name(name);
        let file = format!("{}/{name}.mp4", self.info.game);
        if file == self.info.file {
            return Ok(());
        }
        ensure!(!self.root.join(&file).exists(), "{}", tr("A clip with that name already exists", "同じ名前のクリップがあります"));
        let before = self.path();
        (self.info.name, self.info.file) = (name, file);
        crate::replace(&before, &self.path())?;
        self.store().inspect_err(|_| {
            fs::rename(self.path(), &before).ok();
        })
    }

    /// このクリップを構成するファイル。消すときはごみ箱へ送る（画面側の仕事）。
    pub fn files(&self) -> Vec<PathBuf> {
        [Some(self.path()), self.margin(), Some(self.json())].into_iter().flatten().filter(|p| p.exists()).collect()
    }

    /// 入れ替えの途中なら、MP4 の大きさを見て、新旧どちらになっているかを決める。
    fn choose(&mut self) -> Option<Cut> {
        let p = self.info.pending.take()?;
        let done = File::open(self.path()).is_ok_and(|f| f.metadata().is_ok_and(|m| m.len() == p.size) && mp4::has_mark(&f, p.mark));
        Some(if done { std::mem::replace(&mut self.info.cut, p) } else { p })
    }

    /// 前に途中で落ちていたら、どちらか一方にそろえる。鍵を持っているときだけ呼ぶ。
    fn settle(&mut self) -> Result<()> {
        let Some(stale) = self.choose() else { return Ok(()) };
        if self.info.cut.size == 0 {
            // 最初の保存の途中で落ちた。場所取りの空のファイルだけを消す
            if fs::metadata(self.path()).is_ok_and(|m| m.len() == 0) {
                fs::remove_file(self.path()).ok();
            }
            fs::remove_file(self.json()).ok();
        } else {
            self.store()?;
        }
        let mut part = self.path().into_os_string();
        part.push(".part");
        fs::remove_file(part).ok();
        if let Some(m) = stale.margin.filter(|m| Some(m) != self.info.cut.margin.as_ref()) {
            fs::remove_file(Self::meta(&self.root).join(m)).ok();
        }
        Ok(())
    }

    /// 読むだけ。作業中のクリップを見ても、何も書き換えない。
    fn load(root: &Path, json: &Path) -> Result<Clip> {
        let info: Info = serde_json::from_slice(&fs::read(json)?)?;
        let id = json.file_stem().and_then(|s| s.to_str()).context("unreadable name")?.to_string();
        Ok(Clip { id, info, root: root.into() })
    }
}

fn load_all(root: &Path) -> impl Iterator<Item = Clip> {
    let json = fs::read_dir(Clip::meta(root)).into_iter().flatten().flatten().map(|e| e.path());
    json.filter(|p| p.extension().is_some_and(|x| x == "json")).filter_map(move |p| Clip::load(root, &p).ok())
}

/// 前に途中で落ちた跡を片付ける。誰かが作業中なら何もしない。
pub fn recover(root: &Path) {
    let Ok(f) = File::options().write(true).open(Clip::meta(root).join("lock")) else { return };
    if f.try_lock().is_ok() {
        load_all(root).for_each(|mut c| {
            c.settle().ok();
        });
    }
}

/// 保存済みのクリップを新しい順に並べる。読むだけで、何も書き換えない。
pub fn list(root: &Path) -> Vec<Clip> {
    let mut v: Vec<Clip> = load_all(root)
        .filter_map(|mut c| {
            c.choose();
            (c.info.cut.size > 0 && c.path().exists()).then_some(c)
        })
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.info.recorded_ms));
    v
}

fn shift_all(m: &mut Media, by: Ticks) {
    for s in m.samples_mut() {
        s.shift(by);
    }
    m.start += by;
    m.end += by;
}

fn write_margin(all: &Media, shown: &Media, voice: bool, format: &Format, path: &Path) -> Result<bool> {
    let outside = |t: &Track, shown: Option<&Track>| -> Vec<Sample> {
        let range = shown.and_then(|s| Some((s.samples.first()?.dts, s.samples.last()?.dts)));
        t.samples.iter().copied().filter(|s| range.is_none_or(|(a, b)| s.dts < a || s.dts > b)).collect()
    };
    let mut rows: Vec<(Kind, Sample)> = outside(&all.video, Some(&shown.video)).into_iter().map(|s| (Kind::Video, s)).collect();
    // 見せていないほうの音は、丸ごと取っておく。後から入れ替えられる
    for (kind, t, used) in [(Kind::Audio, &all.audio, !voice), (Kind::Voiced, &all.voiced, voice)] {
        if let Some(t) = t {
            rows.extend(outside(t, shown.audio.as_ref().filter(|_| used)).into_iter().map(|s| (kind, s)));
        }
    }
    if rows.is_empty() {
        return Ok(false);
    }
    rows.sort_by_key(|(_, s)| s.dts);
    let mut seg = Segment::new(format, Vec::new());
    let mut buf = Vec::new();
    for (kind, s) in rows {
        buf.resize(s.size as usize, 0);
        all.sources[s.source as usize].read_exact_at(s.offset, &mut buf).context("could not read the spare footage")?;
        seg.push_sample(kind, &s, &buf);
    }
    // 切り直しでは、ここにしかないコマがある。元を消す前に、ディスクへ届くまで待つ
    seg.save(path)?;
    Ok(true)
}

fn merge(mut m: Media, extra: Vec<(Kind, Sample)>, file: Source, format: &Format) -> Result<Media> {
    let source = m.sources.len() as u32;
    m.sources.push(file);
    let add = |t: &mut Track, v: Vec<Sample>| {
        t.samples.extend(v.into_iter().map(|s| Sample { source, ..s }));
        t.samples.sort_by_key(|s| s.dts);
        t.samples.dedup_by(|b, a| b.dts - a.dts < 100);
    };
    let of = |kind: Kind| -> Vec<Sample> { extra.iter().filter(|e| e.0 == kind).map(|e| e.1).collect() };
    add(&mut m.video, of(Kind::Video));
    for (kind, slot) in [(Kind::Audio, &mut m.audio), (Kind::Voiced, &mut m.voiced)] {
        let more = of(kind);
        // 見せている範囲に音がなくても、余白にはあるかもしれない
        if !more.is_empty() {
            add(slot.get_or_insert_with(|| Track { entry: format.audio_entry.clone(), timescale: format.audio_rate, samples: Vec::new() }), more);
        }
    }
    let first = m.video.samples.iter().position(|s| s.key).context("no key frame")?;
    m.video.samples.drain(..first);
    m.video.fill_gaps();
    m.start = m.video.start().unwrap_or(0);
    m.end = [&m.audio, &m.voiced].into_iter().flatten().filter_map(Track::end).fold(m.video.end().unwrap_or(m.end), Ticks::max);
    Ok(m)
}
