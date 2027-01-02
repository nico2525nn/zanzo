//! 保存したクリップ。
//!
//! ```text
//! <保存先>/<ゲーム>/<名前>.mp4            選んだ範囲だけ。人に送るのはこれ
//! <保存先>/.zanzo/<id>-<版>.zseg          選んだ範囲からはみ出した分（余白）。映像なので、動画と同じドライブに置く
//! <設定の場所>/clips.db                    名前・範囲・しおり（全部のクリップで1つ）
//! ```
//!
//! 同じデータを2か所に置かない。切り直すと、2つのファイルの間でコマを移し替える。

use crate::db::{Broken, Db, Row, Value};
use crate::lang::tr;
use crate::media::{Media, Sample, Source, Track};
use crate::ring::{self, Format, Kind};
use crate::{Ticks, mp4};
use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 表の形の番号。列を変えたら増やし、古い一覧を直してから使う。
const VERSION: i64 = 1;
const TABLES: &str = "
CREATE TABLE IF NOT EXISTS clips (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    game TEXT NOT NULL,
    folder TEXT NOT NULL,
    file TEXT NOT NULL,
    recorded_ms INTEGER NOT NULL,
    origin TEXT,
    note TEXT,
    video_entry BLOB NOT NULL,
    audio_entry BLOB NOT NULL,
    audio_rate INTEGER NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    epoch_ms INTEGER NOT NULL,
    title TEXT NOT NULL,
    UNIQUE (folder, file)
) STRICT;
CREATE TABLE IF NOT EXISTS cuts (
    clip TEXT NOT NULL REFERENCES clips ON DELETE CASCADE,
    pending INTEGER NOT NULL,
    start INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    size INTEGER NOT NULL,
    mark_a INTEGER NOT NULL,
    mark_b INTEGER NOT NULL,
    margin TEXT,
    voice INTEGER NOT NULL,
    PRIMARY KEY (clip, pending)
) STRICT;
CREATE TABLE IF NOT EXISTS marks (
    clip TEXT NOT NULL REFERENCES clips ON DELETE CASCADE,
    at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS marks_clip ON marks (clip);
";
const LOAD: &str = "
SELECT id, name, game, file, recorded_ms, origin, note, video_entry, audio_entry, audio_rate, width, height, epoch_ms, title,
    (SELECT group_concat(at) FROM marks WHERE clip = id),
    c.start, c.stop, c.size, c.mark_a, c.mark_b, c.margin, c.voice,
    p.start, p.stop, p.size, p.mark_a, p.mark_b, p.margin, p.voice,
    folder
FROM clips JOIN cuts c ON c.clip = id AND c.pending = 0 LEFT JOIN cuts p ON p.clip = id AND p.pending = 1";

#[derive(Clone, Debug, PartialEq)]
struct Cut {
    /// 見せている MP4 の、元の時刻での始まりと終わり。
    from: Ticks,
    to: Ticks,
    /// 見せている MP4 の大きさ。途中で落ちたとき、どちらの版かを見分ける。
    size: u64,
    /// 目次の印。大きさが同じでも見分けられる。
    mark: (u64, u64),
    margin: Option<String>,
    /// 見せている MP4 の音に、自分の声が入っているか。
    voice: bool,
}

impl Cut {
    fn read(r: &Row, i: i32) -> Cut {
        let mark = (r.int(i + 3) as u64, r.int(i + 4) as u64);
        Cut { from: r.int(i), to: r.int(i + 1), size: r.int(i + 2) as u64, mark, margin: r.maybe(i + 5), voice: r.int(i + 6) != 0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub name: String,
    pub game: String,
    /// 見せている MP4 の、保存先からの相対位置。
    file: String,
    /// クリップの始まりの実時間（1970年からのミリ秒）。
    pub recorded_ms: i64,
    pub format: Format,
    /// しおり（元の時刻）。
    pub marks: Vec<Ticks>,
    cut: Cut,
    pending: Option<Cut>,
    /// どこから来たか（Steam の取り込みなど）。同じものを2回取り込まないために使う。
    pub origin: Option<String>,
    pub note: Option<String>,
}

/// クリップの置き場所。
#[derive(Clone, Debug)]
pub struct Shelf {
    /// 新しいクリップの保存先。前の保存先のクリップも、一覧には並ぶ。
    pub clips: PathBuf,
    /// 一覧（clips.db）を置くフォルダ。
    pub data: PathBuf,
}

impl Shelf {
    fn db(&self, create: bool) -> Result<Db> {
        let words = tr("Cannot read the list of clips", "クリップの一覧を読めません");
        let db = Db::open(&self.data.join("clips.db"), create).context(words)?;
        let version = db.rows("PRAGMA user_version", &[], |r| r.int(0)).context(words)?;
        ensure!(version.first().is_none_or(|v| *v <= VERSION), "{}", tr("This list of clips was made by a newer Zanzo", "クリップの一覧が、新しい Zanzo のものです"));
        Ok(db)
    }
    /// 壊れた一覧を作り直す。壊れたものは名前を変えて残し、読める行だけを新しいほうへ移す。
    fn rescue(&self) -> Result<()> {
        let list = self.data.join("clips.db");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let old = list.with_extension(format!("broken-{now}.db"));
        crate::replace(&list, &old)?;
        fs::remove_file(self.data.join("clips.db-journal")).ok();
        // まとめて読むと、壊れた所で全部が止まる。1行ずつ読む。行の数も、壊れていて当てにならないことがある
        let Ok(broken) = Db::open(&old, false) else { return Ok(()) };
        let most = broken.rows("SELECT max(rowid) FROM clips", &[], |r| r.int(0)).ok().and_then(|v| v.first().copied()).unwrap_or(10_000).min(100_000);
        let new = self.db(true)?;
        for n in 1..=most {
            let row = broken.rows(&format!("{LOAD} WHERE clips.rowid = ?"), &[Value::Int(n)], |r| Clip::read(self, r));
            if let Some(c) = row.ok().and_then(|v| v.into_iter().next()) {
                c.write(&new)?;
            }
        }
        Ok(())
    }
    /// クリップを書き換える間の鍵。別のプロセスや、作業中の一覧表示と行き違わないようにする。
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.data)?;
        let f = File::create(self.data.join("clips.lock"))?;
        // 抜けたドライブなどで固まった仕事に、付き合い続けない
        let started = Instant::now();
        while f.try_lock().is_err() {
            ensure!(started.elapsed() < Duration::from_secs(60), "{}", tr("Another save is still running", "前の保存がまだ終わっていません"));
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(f)
    }
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub id: String,
    pub info: Info,
    shelf: Shelf,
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
    fn meta(&self) -> PathBuf {
        self.shelf.clips.join(".zanzo")
    }
    pub fn path(&self) -> PathBuf {
        // 保存してあるのは `/` 区切り。Windows の一部の機能は、混ざったパスを扱えない
        self.info.file.split('/').fold(self.shelf.clips.clone(), |p, x| p.join(x))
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
        self.info.cut.margin.as_ref().map(|m| self.meta().join(m))
    }
    /// 要らなくなった余白を消す。最後の1つなら、フォルダも残さない。
    fn discard(&self, margin: &Path) {
        fs::remove_file(margin).ok();
        fs::remove_dir(self.meta()).ok();
    }
    /// 鍵を取った後で、他で変えられていないかを読み直す。
    fn refresh(&mut self) -> Result<()> {
        self.info = self.recorded()?;
        self.settle()
    }

    /// 今の内容を読み直して、中身と一緒に返す。
    ///
    /// 一覧にあるものは、並べた時点の内容。そのまま開くと、入れ替わった動画を古い範囲で読んでしまう。
    pub fn open(mut self) -> Result<(Clip, Media)> {
        // 別のクリップの保存を待たずに済むよう、まず鍵なしで読む。前後で記録が同じなら、その間に入れ替わってはいない
        let mut quick = || -> Result<Option<Media>> {
            self.info = self.recorded()?;
            if self.info.pending.is_some() {
                return Ok(None);
            }
            let m = self.media()?;
            Ok((self.recorded()? == self.info).then_some(m))
        };
        if let Ok(Some(m)) = quick() {
            return Ok((self, m));
        }
        let _lock = self.shelf.lock()?;
        self.refresh()?;
        let m = self.media()?;
        Ok((self, m))
    }
    /// 一覧に書いてある、今の内容。
    fn recorded(&self) -> Result<Info> {
        let found = self.shelf.db(false)?.rows(&format!("{LOAD} WHERE id = ?"), &[Value::Text(&self.id)], |r| Self::read(&self.shelf, r))?;
        Ok(found.into_iter().next().context(tr("Clip not found", "クリップが見つかりません"))?.info)
    }

    /// このクリップが使っている容量（余白を含む）。
    pub fn bytes(&self) -> (u64, u64) {
        let size = |p: PathBuf| fs::metadata(p).map_or(0, |m| m.len());
        (size(self.path()), self.margin().map_or(0, size))
    }

    /// 保存する。ファイルを閉じ、開き直して読めることを確かめてから返す。
    pub fn create(shelf: &Shelf, new: New) -> Result<Clip> {
        let game = safe_name(if new.format.game.is_empty() { tr("Game", "ゲーム") } else { &new.format.game });
        let _lock = shelf.lock()?;
        let root = &shelf.clips;
        fs::create_dir_all(root.join(&game)).context(tr("Cannot write to the clips folder", "保存先に書けません"))?;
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
            format!("{recorded_ms:x}-{now:x}")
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
        let mut clip = Clip { id, info, shelf: shelf.clone() };
        clip.apply(new.media, new.from, new.to, new.voice).inspect_err(|_| {
            fs::remove_file(clip.path()).ok();
            let margins = [clip.info.cut.margin.take(), clip.info.pending.take().and_then(|p| p.margin)];
            margins.into_iter().flatten().for_each(|m| {
                clip.discard(&clip.meta().join(m));
            });
            clip.forget().ok();
        })?;
        Ok(clip)
    }

    fn read(shelf: &Shelf, r: &Row) -> Clip {
        let format = Format {
            video_entry: r.blob(7),
            audio_entry: r.blob(8),
            audio_rate: r.int(9) as u32,
            width: r.int(10) as u32,
            height: r.int(11) as u32,
            epoch_ms: r.int(12),
            game: r.text(13),
        };
        let mut marks: Vec<Ticks> = r.text(14).split(',').filter_map(|t| t.parse().ok()).collect();
        marks.sort_unstable();
        let info = Info {
            name: r.text(1),
            game: r.text(2),
            file: r.text(3),
            recorded_ms: r.int(4),
            origin: r.maybe(5),
            note: r.maybe(6),
            format,
            marks,
            cut: Cut::read(r, 15),
            pending: (!r.is_null(22)).then(|| Cut::read(r, 22)),
        };
        Clip { id: r.text(0), info, shelf: Shelf { clips: r.text(29).into(), data: shelf.data.clone() } }
    }
    fn store(&self) -> Result<()> {
        let r = self.shelf.db(true).and_then(|db| self.write(&db));
        // 一覧が壊れても、保存は続けられるようにする
        if r.as_ref().is_err_and(|e| e.downcast_ref::<Broken>().is_some()) {
            self.shelf.rescue()?;
            return self.write(&self.shelf.db(true)?);
        }
        r
    }
    /// 途中で失敗したら、何も変わらない。
    fn write(&self, db: &Db) -> Result<()> {
        db.exec("BEGIN IMMEDIATE")?;
        db.exec(TABLES)?;
        db.exec(&format!("PRAGMA user_version = {VERSION}"))?;
        let (i, f, id) = (&self.info, &self.info.format, &self.id);
        let folder = Value::Text(self.shelf.clips.to_str().context("unreadable path")?);
        // 同じ場所の古い行は、もう MP4 がないもの（ごみ箱から戻せるように残してある）
        db.run("DELETE FROM clips WHERE id = ? OR (folder = ? AND file = ?)", &[id.into(), folder, (&i.file).into()])?;
        db.run(
            "INSERT INTO clips (id, name, game, file, recorded_ms, origin, note, video_entry, audio_entry, audio_rate, width, height, epoch_ms, title, folder)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                id.into(),
                (&i.name).into(),
                (&i.game).into(),
                (&i.file).into(),
                i.recorded_ms.into(),
                (&i.origin).into(),
                (&i.note).into(),
                (&f.video_entry).into(),
                (&f.audio_entry).into(),
                f.audio_rate.into(),
                f.width.into(),
                f.height.into(),
                f.epoch_ms.into(),
                (&f.game).into(),
                folder,
            ],
        )?;
        for (pending, c) in [(false, Some(&i.cut)), (true, i.pending.as_ref())] {
            let Some(c) = c else { continue };
            let (a, b) = (c.mark.0 as i64, c.mark.1 as i64);
            db.run(
                "INSERT INTO cuts (clip, pending, start, stop, size, mark_a, mark_b, margin, voice) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[id.into(), pending.into(), c.from.into(), c.to.into(), (c.size as i64).into(), a.into(), b.into(), (&c.margin).into(), c.voice.into()],
            )?;
        }
        for m in &i.marks {
            db.run("INSERT INTO marks (clip, at) VALUES (?, ?)", &[id.into(), (*m).into()])?;
        }
        db.exec("COMMIT")
    }
    fn forget(&self) -> Result<()> {
        self.shelf.db(false)?.run("DELETE FROM clips WHERE id = ?", &[Value::Text(&self.id)])
    }

    /// `all` から `[from, to)` を見せる MP4 に、残りを余白に書き分ける。
    fn apply(&mut self, all: &Media, from: Ticks, to: Ticks, voice: bool) -> Result<()> {
        let voice = voice && all.voiced.is_some();
        let shown = all.slice(from, to)?.pick(voice);
        let old = self.margin();
        let version = old.as_ref().and_then(|p| p.file_stem()?.to_str()?.rsplit('-').next()?.parse::<u32>().ok()).unwrap_or(0) + 1;
        let margin = format!("{}-{version}.zseg", self.id);
        let extra = self.meta().join(&margin);
        let has_margin = write_margin(all, &shown, voice, &self.info.format, &extra)?;
        let size = mp4::written_size(&shown)?;
        let next = Cut { from: shown.start, to: shown.end, size, mark: mp4::mark(&shown)?, margin: has_margin.then_some(margin), voice };
        // 先に「これから入れ替える」と書いておく。途中で落ちても load が続きを判断できる
        self.info.pending = Some(next.clone());
        let path = self.path();
        let written = self.store().and_then(|()| write_atomic(&path, |w| mp4::write(&shown, w).map(drop)));
        if let Err(e) = written {
            // MP4 はまだ前のまま。新しい余白は要らない
            self.discard(&extra);
            self.info.pending = None;
            self.store().ok();
            return Err(e);
        }
        mp4::open(Arc::new(crate::patient(|| File::open(&path))?)).context(tr("The saved file could not be read back", "保存したファイルを読み直せません"))?;
        self.info.cut = next;
        self.info.pending = None;
        // もう動画は入れ替わっている。記録だけができなくても、次に開いたとき、先に書いた予定から分かる。前の余白も、それまで残す
        if self.store().is_err() {
            return Ok(());
        }
        if let Some(old) = old {
            self.discard(&old);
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
        if let Some(margin) = self.margin() {
            match crate::patient(|| File::open(&margin)) {
                Ok(f) => {
                    let file: Source = Arc::new(f);
                    m = merge(m, ring::raw(&file)?, file, &self.info.format)?;
                }
                // 余白だけを消したか、動画だけを移した。広げられないだけで、見ることも短くすることもできる
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).context(tr("Cannot read the spare footage", "余白のファイルを読めません")),
            }
        }
        // 映像がキーフレームから始まり音が後から始まると、音だけが早く鳴る再生ソフトがある
        ring::quiet_gaps(&mut m);
        Ok(m)
    }

    /// 範囲を変える。狭くも広くもできる。
    pub fn recut(&mut self, from: Ticks, to: Ticks, voice: bool) -> Result<()> {
        let _lock = self.shelf.lock()?;
        self.refresh()?;
        let all = self.media()?;
        self.apply(&all, from, to, voice)
    }

    /// 範囲を変えたものを、別のクリップとして残す。
    pub fn save_as(&self, name: &str, from: Ticks, to: Ticks, voice: bool) -> Result<Clip> {
        let all = self.media()?;
        let origin = None;
        let marks = &self.info.marks;
        Self::create(&self.shelf, New { media: &all, format: &self.info.format, name: name.into(), from, to, voice, marks, origin, note: None })
    }

    pub fn rename(&mut self, name: &str) -> Result<()> {
        let _lock = self.shelf.lock()?;
        self.refresh()?;
        let name = safe_name(name);
        let file = format!("{}/{name}.mp4", self.info.game);
        if file == self.info.file {
            return Ok(());
        }
        // 大文字と小文字だけの違いなら、見つかるのは自分自身
        let same = file.to_lowercase() == self.info.file.to_lowercase();
        ensure!(same || !self.shelf.clips.join(&file).exists(), "{}", tr("A clip with that name already exists", "同じ名前のクリップがあります"));
        let before = self.path();
        (self.info.name, self.info.file) = (name, file);
        crate::replace(&before, &self.path())?;
        self.store().inspect_err(|_| {
            fs::rename(self.path(), &before).ok();
        })
    }

    /// このクリップを構成するファイル。消すときはごみ箱へ送る（画面側の仕事）。
    /// 一覧の行は残す。MP4 がなければ並ばず、ごみ箱から戻せば元どおりに並ぶ。
    pub fn files(&self) -> Vec<PathBuf> {
        [Some(self.path()), self.margin()].into_iter().flatten().filter(|p| p.exists()).collect()
    }

    /// 入れ替えの途中なら、MP4 を見て、新旧どちらになっているかを決め、要らないほうを返す。
    ///
    /// ドライブが外れているなどで MP4 を見られなければ、何も決めない。決めつけて片付けると、使っているほうの余白まで失う。
    fn choose(&mut self) -> Result<Option<Cut>> {
        let Some(p) = &self.info.pending else { return Ok(None) };
        let done = match File::open(self.path()).and_then(|f| Ok((f.metadata()?.len(), f))) {
            Ok((size, f)) => size == p.size && mp4::has_mark(&f, p.mark),
            // 最初の保存の途中で、場所取りのファイルを消された
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.info.cut.size == 0 && self.shelf.clips.exists() => false,
            Err(e) => return Err(e).context(tr("The clip file cannot be read", "クリップのファイルを読めません")),
        };
        let p = self.info.pending.take().expect("checked");
        Ok(Some(if done { std::mem::replace(&mut self.info.cut, p) } else { p }))
    }

    /// 前に途中で落ちていたら、どちらか一方にそろえる。鍵を持っているときだけ呼ぶ。
    fn settle(&mut self) -> Result<()> {
        let Some(stale) = self.choose()? else { return Ok(()) };
        if self.info.cut.size == 0 {
            // 最初の保存の途中で落ちた。場所取りの空のファイルだけを消す
            if fs::metadata(self.path()).is_ok_and(|m| m.len() == 0) {
                fs::remove_file(self.path()).ok();
            }
            self.forget()?;
        } else {
            self.store()?;
        }
        let mut part = self.path().into_os_string();
        part.push(".part");
        fs::remove_file(part).ok();
        if let Some(m) = stale.margin.filter(|m| Some(m) != self.info.cut.margin.as_ref()) {
            self.discard(&self.meta().join(m));
        }
        Ok(())
    }
}

/// 一覧ができているか。最初の1本を保存している最中は、ファイルがあっても、まだ表がない。
fn has_list(shelf: &Shelf) -> Result<bool> {
    Ok(shelf.data.join("clips.db").exists() && !shelf.db(false)?.rows("SELECT 1 FROM sqlite_master WHERE name = 'clips'", &[], |_| ())?.is_empty())
}
fn load_all(shelf: &Shelf) -> Result<Vec<Clip>> {
    if !has_list(shelf)? {
        return Ok(Vec::new());
    }
    shelf.db(false)?.rows(LOAD, &[], |r| Clip::read(shelf, r))
}

/// これまでに取り込んだもの。消したクリップの分も含む。
pub fn origins(shelf: &Shelf) -> Result<std::collections::HashSet<String>> {
    if !has_list(shelf)? {
        return Ok(Default::default());
    }
    Ok(shelf.db(false)?.rows("SELECT origin FROM clips WHERE origin IS NOT NULL", &[], |r| r.text(0))?.into_iter().collect())
}

/// 前に途中で落ちた跡を片付ける。誰かが作業中なら何もしない。
pub fn recover(shelf: &Shelf) {
    let Ok(f) = File::options().write(true).open(shelf.data.join("clips.lock")) else { return };
    if f.try_lock().is_ok() {
        load_all(shelf).into_iter().flatten().for_each(|mut c| {
            c.settle().ok();
        });
    }
}

/// 保存済みのクリップを新しい順に並べる。読むだけで、何も書き換えない。
pub fn list(shelf: &Shelf) -> Result<Vec<Clip>> {
    let mut v: Vec<Clip> = load_all(shelf)?
        .into_iter()
        .filter_map(|mut c| {
            // 元の場所になければ、今の保存先へ動画ごと移したのかもしれない
            if !c.path().exists() {
                c.shelf.clips.clone_from(&shelf.clips);
            }
            c.choose().ok();
            (c.info.cut.size > 0 && c.path().exists()).then_some(c)
        })
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.info.recorded_ms));
    Ok(v)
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
    fs::create_dir_all(path.parent().expect("in a folder")).context(tr("Cannot write to the clips folder", "保存先に書けません"))?;
    // 切り直しでは、ここにしかないコマがある。元を消す前に、ディスクへ届くまで待つ
    ring::save(path, format, &all.sources, &rows).context(tr("Cannot save the spare footage", "余白を保存できません"))?;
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
