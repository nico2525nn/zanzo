//! 画面の状態。Windows にも Rune の描画にも依存しない部分を先に置く。

use rune::{ByteStream, Live, LiveText, MediaSource, MediaStream, Pixels, Player, TextEdit, Waker};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use zanzo_core::clip::Clip;
use zanzo_core::config::Config;
use zanzo_core::media::{Media, ReadAt};
use zanzo_core::mp4::Virtual;
use zanzo_core::protocol::Status;
use zanzo_core::steam::Tally;
use zanzo_core::ring::Format;
use zanzo_core::{SECOND, Ticks, mp4, to_secs};

/// 録画やクリップを、Rune の再生部品に渡す窓口。
struct Stream(Arc<Virtual>);
impl ByteStream for Stream {
    fn len(&self) -> u64 {
        self.0.size().unwrap_or(0)
    }
    fn mime(&self) -> &str {
        "video/mp4"
    }
    fn ext(&self) -> &str {
        "mp4"
    }
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> std::io::Result<usize> {
        ReadAt::read_at(&*self.0, offset, dst)
    }
}

/// 帯をドラッグしているもの。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grab {
    /// 値は、つかんだ所と、動かす端との差。触れただけで端が飛ばないように引く。
    From(Ticks),
    To(Ticks),
    /// 選択範囲ごと。
    All(Ticks),
    Head,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Edit,
    Library,
    Settings,
}

#[derive(Clone)]
pub enum Origin {
    /// 直前の録画。
    Live,
    Saved(Clip),
}

/// 録画のうち、どれを開いたか。
#[derive(Clone, Copy, Default)]
pub struct Sessions {
    pub this: u64,
    pub older: Option<u64>,
    pub newer: Option<u64>,
}

/// 再生中に動き続けるもの。画面を組み直さず、ここだけを描き直す。
pub struct Moving {
    /// 帯と全体バーの上の、今の位置。
    pub strip: Live<[f32; 2]>,
    pub whole: Live<[f32; 2]>,
    pub clock: LiveText,
    pub strip_w: f32,
    pub whole_w: f32,
}

impl Default for Moving {
    fn default() -> Self {
        Self { strip: Live::new([OUT, 0.0]), whole: Live::new([OUT, 0.0]), clock: LiveText::new(""), strip_w: 0.0, whole_w: 0.0 }
    }
}
/// 見えない所。
const OUT: f32 = -9999.0;

/// 開いている1本。
pub struct Reel {
    pub sessions: Sessions,
    pub origin: Origin,
    pub media: Arc<Media>,
    pub format: Format,
    pub marks: Vec<Ticks>,
    pub player: Player,
    /// 帯の絵。作っている間と、作れなかったものは `None`。
    tiles: HashMap<Ticks, Option<Pixels>>,
    moved: f64,
    pub from: Ticks,
    pub to: Ticks,
    /// 拡大して見せている範囲。
    pub view: (Ticks, Ticks),
    /// 動かしている途中の位置。
    pub scrub: Option<Ticks>,
    pub grab: Option<Grab>,
    /// 再生を選択範囲の終わりで止める。
    pub bounded: bool,
    /// 再生中に、最後に見た位置。
    last: Option<Ticks>,
    /// 利用者が範囲を変えた。
    pub touched: Option<i64>,
    /// 自分の声を入れるか。録っていないときは意味がない。
    pub voice: bool,
    /// 最後に保存した内容。
    pub saved: Option<Saved>,
}

/// リプレイから保存した範囲と、できたファイル。
pub struct Saved {
    pub from: Ticks,
    pub to: Ticks,
    pub voice: bool,
}

/// 帯に並べる小さな絵の、多くてもこれくらいという数。
const TILES: Ticks = 10;
/// これより狭くは拡大しない。
const MIN_VIEW: Ticks = 4 * SECOND;
/// 選べる最短の長さ。
pub const MIN_CUT: Ticks = SECOND / 5;

fn play(media: &Media, voice: bool) -> anyhow::Result<Player> {
    let player = Player::new(MediaSource::from(MediaStream::new(Arc::new(Stream(mp4::view(&media.clone().pick(voice))?)))));
    player.set_muted(false);
    Ok(player)
}

impl Reel {
    pub fn new(origin: Origin, media: Media, format: Format, marks: Vec<Ticks>, last: Ticks, voice: bool) -> anyhow::Result<Self> {
        let (from, to, voice) = match &origin {
            Origin::Live => ((media.end - last).max(media.start), media.end, voice),
            Origin::Saved(c) => (c.from().max(media.start), c.to().min(media.end), c.voice()),
        };
        let voice = voice && media.voiced.is_some();
        let player = play(&media, voice)?;
        let mut r = Self { origin, sessions: Sessions::default(), media: Arc::new(media), format, marks, player, tiles: HashMap::new(), moved: f64::NAN, from, to, view: (0, 0), scrub: None, grab: None, bounded: false, last: None, touched: None, voice, saved: None };
        r.fit();
        r.seek(r.from, true);
        Ok(r)
    }
    /// 自分の声を入れる・抜く。聞こえる音も、すぐ変える。
    pub fn set_voice(&mut self, voice: bool, waker: Option<Waker>) -> anyhow::Result<()> {
        let (at, playing, muted) = (self.now(), self.player.is_playing(), self.player.muted());
        let player = play(&self.media, voice)?;
        player.set_muted(muted);
        if let Some(w) = waker {
            player.set_waker(w);
        }
        (self.player, self.voice, self.scrub) = (player, voice, None);
        self.seek(at, true);
        if playing {
            self.player.play();
        }
        Ok(())
    }
    pub fn has_voice(&self) -> bool {
        self.media.voiced.is_some()
    }
    pub fn span(&self) -> (Ticks, Ticks) {
        (self.media.start, self.media.end)
    }
    /// 選択範囲が見やすい大きさに拡大する。
    pub fn fit(&mut self) {
        let len = (self.to - self.from) * 2;
        let mid = (self.from + self.to) / 2;
        // 全体と大差ないなら、中途半端に拡大しないで全部を見せる
        let (s, e) = self.span();
        let len = if len * 10 > (e - s) * 6 { e - s } else { len };
        self.look(mid - len / 2, mid + len / 2);
    }
    fn look(&mut self, a: Ticks, b: Ticks) {
        let (s, e) = self.span();
        let len = (b - a).clamp(MIN_VIEW.min(e - s), e - s);
        let a = a.clamp(s, e - len);
        if (a, a + len) != self.view {
            self.view = (a, a + len);
            self.moved = f64::NAN;
        }
    }
    pub fn zoom(&mut self, around: f32, by: f32) {
        let len = (self.view.1 - self.view.0) as f64;
        let at = self.view.0 as f64 + len * f64::from(around);
        let new = len * f64::from(by);
        let a = at - new * f64::from(around);
        self.look(a as Ticks, (a + new) as Ticks);
    }
    /// 表示している範囲を横へずらす。`by` は、表示している長さに対する割合。
    pub fn pan(&mut self, by: f32) {
        let d = ((self.view.1 - self.view.0) as f64 * f64::from(by)) as Ticks;
        self.look(self.view.0 + d, self.view.1 + d);
    }
    /// 全体の帯で選んだ所へ、拡大の窓を動かす。
    pub fn go(&mut self, middle: Ticks) {
        let half = (self.view.1 - self.view.0) / 2;
        self.look(middle - half, middle + half);
    }
    /// 今映っている位置。
    pub fn now(&self) -> Ticks {
        self.scrub.unwrap_or_else(|| self.media.start + zanzo_core::secs(self.player.time()))
    }
    pub fn seek(&mut self, t: Ticks, exact: bool) {
        self.last = None;
        let (s, e) = self.span();
        let t = t.clamp(s, (e - SECOND / 60).max(s));
        let at = to_secs(t - s);
        if exact {
            self.player.seek(at);
            self.scrub = None;
        } else {
            self.player.seek_fast(at);
            self.scrub = Some(t);
        }
        // つかんでいる間に表示がずれると、同じマウスの位置が別の時刻になって走り続ける
        if self.grab.is_none() && !(self.view.0..=self.view.1).contains(&t) {
            self.go(t);
        }
    }
    pub fn set_from(&mut self, t: Ticks) {
        self.touched = Some(now());
        self.from = t.clamp(self.media.start, self.media.end - MIN_CUT);
        self.to = self.to.max(self.from + MIN_CUT);
    }
    pub fn set_to(&mut self, t: Ticks) {
        self.touched = Some(now());
        self.to = t.clamp(self.media.start + MIN_CUT, self.media.end);
        self.from = self.from.min(self.to - MIN_CUT);
    }
    /// 選んだ範囲を、長さを変えずに動かす。
    pub fn slide(&mut self, from: Ticks) {
        self.touched = Some(now());
        let len = self.to - self.from;
        self.from = from.clamp(self.media.start, self.media.end - len);
        self.to = self.from + len;
    }
    /// 帯の上の位置（0〜1）。
    pub fn place(&self, t: Ticks) -> f32 {
        ((t - self.view.0) as f64 / (self.view.1 - self.view.0).max(1) as f64) as f32
    }
    pub fn at(&self, x: f32) -> Ticks {
        self.view.0 + ((self.view.1 - self.view.0) as f64 * f64::from(x.clamp(0.0, 1.0))) as Ticks
    }
    /// 今の位置から再生する。範囲の中から始めたときは、範囲の終わりで止める。
    pub fn play(&mut self) {
        let now = self.now();
        // 範囲の終わりにいるのは、終わりを決めた直後か、最後まで見た後。頭から見せる
        if now >= self.media.end - SECOND / 20 || (now - self.to).abs() < SECOND / 10 {
            return self.play_cut();
        }
        self.bounded = (self.from..self.to - SECOND / 30).contains(&now);
        self.player.play();
    }
    /// 再生が終わりに来ていたら、そこで止める。終わるまでの時間を返す。
    pub fn stop_at_end(&mut self) -> Duration {
        let (now, end) = (self.now(), if self.bounded { self.to } else { self.media.end });
        // 再生部品の時計は、動画の長さを過ぎると0に戻って進み続ける。戻ったのも、終わりとみなす
        let wrapped = self.last.is_some_and(|l| l > end - SECOND && l - now > SECOND / 2);
        self.last = Some(now);
        if self.grab.is_none() && !self.player.is_seeking() && (now >= end || wrapped) {
            self.player.pause();
            self.seek(end, true);
        }
        Duration::from_secs_f64(to_secs((end - now).max(0)) + 0.005)
    }
    /// 選択範囲を頭から再生する。
    pub fn play_cut(&mut self) {
        self.seek(self.from, true);
        self.bounded = true;
        self.player.play();
    }
    pub fn toggle(&mut self) {
        if self.player.is_playing() { self.player.pause() } else { self.play() }
    }
    /// 帯に並べる絵の間隔。切りのよい時刻にそろえるので、ずらしても拡大しても使い回せる。
    pub fn step(&self) -> Ticks {
        let len = self.view.1 - self.view.0;
        [1, 2, 5, 10, 20, 60, 120].map(|s| s * SECOND).into_iter().find(|s| len / s <= TILES).unwrap_or(300 * SECOND)
    }
    /// 今見えている範囲の絵の時刻。
    pub fn tile_times(&self) -> impl Iterator<Item = Ticks> + use<> {
        let (step, (a, b), (s, e)) = (self.step(), self.view, self.span());
        let first = (a - s).div_euclid(step);
        (first..).map(move |n| s + n * step).take_while(move |t| *t < b.min(e))
    }
    pub fn tile(&self, t: Ticks) -> Option<&Pixels> {
        self.tiles.get(&t)?.as_ref()
    }
    /// 足りない絵の時刻。動かしている間は、落ち着くまで待つ。待つなら残り秒数を返す。
    pub fn missing_tiles(&mut self, clock: f64) -> Result<Vec<Ticks>, f64> {
        // 先に見せるべき映像を待たせない
        if self.tiles.is_empty() && (self.player.presented_time().is_none() || self.player.is_seeking()) {
            return Ok(Vec::new());
        }
        let missing: Vec<Ticks> = self.tile_times().filter(|t| !self.tiles.contains_key(t)).collect();
        if missing.is_empty() {
            return Ok(missing);
        }
        if self.moved.is_nan() {
            self.moved = clock;
        }
        let wait = if self.tiles.is_empty() { 0.0 } else { 0.12 - (clock - self.moved) };
        if wait > 0.0 {
            return Err(wait);
        }
        if self.tiles.len() + missing.len() > 60 {
            let keep: Vec<Ticks> = self.tile_times().collect();
            self.tiles.retain(|t, _| keep.contains(t));
        }
        self.tiles.extend(missing.iter().map(|t| (*t, None)));
        Ok(missing)
    }
    pub fn set_tiles(&mut self, made: impl Iterator<Item = (Ticks, Option<Pixels>)>) {
        for (t, p) in made {
            if let Some(slot) = self.tiles.get_mut(&t) {
                *slot = p;
            }
        }
    }
    /// 今の位置を、動く部分に伝える。
    pub fn show_now(&self, m: &Moving) {
        let now = self.now();
        let x = self.place(now);
        m.strip.set([if (0.0..=1.0).contains(&x) { x * m.strip_w } else { OUT }, 0.0]);
        let (s, e) = self.span();
        m.whole.set([((now - s) as f64 / (e - s).max(1) as f64) as f32 * m.whole_w, 0.0]);
        m.clock.set(self.label(now, true));
    }
    /// 位置の線が1ピクセル動くのにかかる時間。これより細かく描き直しても見た目は変わらない。
    pub fn frame_time(&self, m: &Moving) -> Duration {
        let secs = to_secs(self.view.1 - self.view.0) / f64::from(m.strip_w.max(1.0));
        Duration::from_secs_f64(secs.clamp(0.033, 0.1))
    }
    /// 録画は「今から何分何秒前」、クリップは始点からの時間で見せる。
    pub fn label(&self, t: Ticks, fraction: bool) -> String {
        match self.origin {
            Origin::Live => clock_text((t - self.media.end).min(0), fraction),
            Origin::Saved(_) => clock_text(t - self.from, fraction),
        }
    }
    fn key(&self) -> String {
        match &self.origin {
            Origin::Live => format!("live {}", self.sessions.this),
            Origin::Saved(c) => c.id.clone(),
        }
    }
    pub fn changed(&self) -> bool {
        match &self.origin {
            Origin::Live => self.saved.as_ref().is_none_or(|s| (s.from, s.to, s.voice) != (self.from, self.to, self.voice)),
            Origin::Saved(c) => self.voice != c.voice() || (self.from - c.from()).abs() > SECOND / 100 || (self.to - c.to()).abs() > SECOND / 100,
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum Tone {
    Good,
    Bad,
}

pub struct Note {
    pub text: String,
    /// 出しておく秒数と、消す時刻。時刻は、実際に出たときに決まる。
    pub hold: f64,
    pub until: Option<f64>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// 選んだまま、まだ保存していない範囲。`at` は、最後に手で動かした時刻（秒）。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Kept {
    from: Ticks,
    to: Ticks,
    at: i64,
}

impl Kept {
    /// リプレイは、開けば「今の直前」が出てほしいもの。少し前の続きのときだけ戻す。クリップの切り直しは長めに待つ。
    fn fresh(&self, key: &str) -> bool {
        (0..if key.starts_with("live ") { 60 } else { 600 }).contains(&(now() - self.at))
    }
}

/// 閉じるとじきにプロセスごと終わる。ゲームに戻って、また開いても続きからできるよう、選んだ範囲をファイルに残す。
/// 1行に、始点・終点・動かした時刻・対象。
fn remember(kept: &HashMap<String, Kept>) -> anyhow::Result<()> {
    let path = zanzo_pc::paths::home()?.join("ranges.txt");
    if kept.is_empty() {
        std::fs::remove_file(path).ok();
        return Ok(());
    }
    Ok(std::fs::write(path, kept.iter().map(|(key, k)| format!("{}\t{}\t{}\t{key}\n", k.from, k.to, k.at)).collect::<String>())?)
}
/// 前に閉じたときの範囲。
fn recall() -> Option<HashMap<String, Kept>> {
    let path = zanzo_pc::paths::home().ok()?.join("ranges.txt");
    let line = |l: &str| {
        let mut p = l.splitn(4, '\t');
        let k = Kept { from: p.next()?.parse().ok()?, to: p.next()?.parse().ok()?, at: p.next()?.parse().ok()? };
        Some((p.next()?.to_string(), k))
    };
    Some(std::fs::read_to_string(path).ok()?.lines().filter_map(line).collect())
}

/// 設定画面で変えている内容。
pub struct Draft {
    pub config: Config,
}

#[allow(clippy::field_reassign_with_default)] // TextEdit は Drop を持つので、まとめて書けない
pub fn edit(s: impl Into<String>) -> TextEdit {
    let mut e = TextEdit::default();
    e.text = s.into();
    e.set_caret(e.text.len());
    e
}

impl Draft {
    pub fn new(c: &Config) -> Self {
        Self { config: c.clone() }
    }
}

#[derive(Default)]
pub struct Import {
    pub tally: Tally,
    pub running: bool,
    pub scanned: bool,
}

/// 録画の対象に入っていない、前面のプログラム。
#[derive(Clone)]
pub struct Guest {
    /// 実行ファイルの場所。
    pub path: String,
    pub name: String,
    /// 画面いっぱいに出ている。ゲームの見込みが高い。
    pub full: bool,
}

/// 待っている仕事。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Busy {
    Load,
    Save,
}

pub struct State {
    pub page: Page,
    pub config: Config,
    /// 設定ファイルが読めなかった理由。直るまで、書き換えも保存もしない。
    pub broken: Option<String>,
    pub reel: Option<Reel>,
    /// 開き直した回数。前に頼んだ読み込みが後から届いても、取り違えない。
    pub turn: u32,
    pub clips: Vec<Clip>,
    /// 一覧の絵。作っている間と、作れなかったものは `None`。
    pub covers: HashMap<String, Option<Pixels>>,
    pub making_covers: bool,
    pub visible: Range<usize>,
    pub status: Status,
    /// もう知らせた不調。
    pub told: Option<String>,
    /// 前面にあったが、録画の対象に入っていない実行ファイル。
    pub guest: Option<Guest>,
    /// 自動で見つかって、録っているゲーム。
    pub playing: Option<Guest>,
    pub note: Option<Note>,
    /// 画面が見えているか。見えない間の失敗は、次に開いたときに出す。
    pub shown: bool,
    pub unread: Option<String>,
    pub busy: Option<Busy>,
    /// コピーを作っている途中。保存や切り直しとは、互いに待たない。
    pub copying: bool,
    /// 選んだまま、まだ保存していない範囲。ページを移っても、閉じても、戻せば残っている。
    kept: HashMap<String, Kept>,
    pub import: Import,
    /// 開いているクリップを消すか、確かめている。
    pub doomed: bool,
    pub naming: Option<TextEdit>,
    /// どのキーの設定を待っているか。
    pub capturing: Option<usize>,

    pub draft: Draft,
    pub waker: Option<Waker>,
    pub clock: f64,
    pub seen: Seen,
    pub moving: Moving,
    /// 画面全体の拡大率。
    pub zoom: Cell<f32>,
}

/// 前に描いたときの様子。変わったときだけ描き直す。
#[derive(Default, PartialEq, Clone)]
pub struct Seen {
    pub playing: bool,
    pub size: Option<(u32, u32)>,
    pub error: Option<String>,
}

impl State {
    pub fn new(config: Config) -> Self {
        Self {
            page: Page::Edit,
            draft: Draft::new(&config),
            config,
            broken: None,
            reel: None,
            turn: 0,
            clips: Vec::new(),
            covers: HashMap::new(),
            making_covers: false,
            visible: 0..0,
            status: Status::default(),
            told: None,
            guest: None,
            playing: None,
            note: None,
            shown: false,
            unread: None,
            busy: None,
            copying: false,
            kept: recall().unwrap_or_default(),
            import: Import::default(),
            doomed: false,
            naming: None,
            capturing: None,
            waker: None,
            clock: 0.0,
            seen: Seen::default(),
            moving: Moving::default(),
            zoom: Cell::new(1.0),
        }
    }
    /// 今の範囲を覚えておく。別のものを開く前に呼ぶ。
    pub fn stash(&mut self) {
        if let Some(r) = self.reel.as_ref().filter(|r| r.changed())
            && let Some(at) = r.touched
        {
            self.kept.insert(r.key(), Kept { from: r.from, to: r.to, at });
        }
    }
    /// 保存を始めた範囲は、もう覚えておかない。返すのは、失敗したときに [`State::put_back`] で戻すためのもの。
    pub fn take_range(&mut self) -> Option<(String, Kept)> {
        let r = self.reel.as_mut()?;
        let (key, at) = (r.key(), r.touched.take());
        self.kept.remove(&key);
        Some((key, Kept { from: r.from, to: r.to, at: at? }))
    }
    pub fn put_back(&mut self, (key, k): (String, Kept)) {
        match self.reel.as_mut().filter(|r| r.key() == key) {
            Some(r) => r.touched = r.touched.or(Some(k.at)),
            None => {
                self.kept.insert(key, k);
                self.remember();
            }
        }
    }
    fn remember(&mut self) {
        self.kept.retain(|key, k| k.fresh(key));
        remember(&self.kept).ok();
    }
    /// ページを移る。途中の操作は取り消す。
    pub fn go(&mut self, page: Page) {
        self.page = page;
        self.doomed = false;
        self.naming = None;
        self.capturing = None;
        crate::work::rehook();
        if let Some(r) = self.reel.as_ref().filter(|_| page != Page::Edit) {
            r.player.pause();
        }
    }
    /// 設定を読み直した結果を受け取る。
    pub fn configure(&mut self, c: anyhow::Result<Config>) {
        match c {
            Ok(c) => {
                self.draft = Draft::new(&c);
                self.config = c;
                self.broken = None;
            }
            Err(e) => {
                self.broken = Some(format!("{e:#}"));
                self.usable();
            }
        }
    }
    /// 設定が読めているか。読めていなければ、理由を出す。
    pub fn usable(&mut self) -> bool {
        if let Some(why) = self.broken.clone() {
            self.say(why, Tone::Bad);
            return false;
        }
        true
    }
    /// 開いている保存済みのクリップ。
    pub fn saved(&self) -> Option<&Clip> {
        match &self.reel.as_ref()?.origin {
            Origin::Saved(c) => Some(c),
            Origin::Live => None,
        }
    }
    pub fn say(&mut self, text: impl Into<String>, tone: Tone) {
        let (text, hold) = (text.into(), if tone == Tone::Bad { 8.0 } else { 3.0 });
        if tone == Tone::Bad && !self.shown {
            self.unread = Some(text.clone());
        }
        self.note = Some(Note { text, hold, until: None });
    }
    pub fn open(&mut self, r: anyhow::Result<Option<Reel>>) {
        self.busy = None;
        self.reel = r.unwrap_or_else(|e| {
            self.say(format!("{e:#}"), Tone::Bad);
            None
        });
        if let Some(r) = &mut self.reel
            && let Some(k) = self.kept.remove(&r.key())
            && k.fresh(&r.key())
            && k.from >= r.media.start
            && k.to <= r.media.end
        {
            r.set_from(k.from);
            r.set_to(k.to);
            // 開き直しただけでは、期限を延ばさない
            r.touched = Some(k.at);
            r.fit();
            r.seek(r.from, true);
        }
        if let (Some(r), Some(w)) = (&self.reel, &self.waker) {
            r.player.set_waker(w.clone());
        }
    }
    /// 映像や絵の読み込みを手放す。閉じている間はメモリも GPU も使わない。
    pub fn release(&mut self) {
        self.turn += 1;
        self.stash();
        self.remember();
        crate::work::rehook();
        self.reel = None;
        self.clips = Vec::new();
        self.covers = HashMap::new();
        crate::stills::forget();
        self.doomed = false;
        self.naming = None;
        self.capturing = None;
        self.note = None;
        self.busy = None;
        self.page = Page::Edit;
    }
    /// 見えている範囲で、まだ絵のないクリップ。少しずつ頼む。離れたものは手放す。
    pub fn missing_covers(&mut self) -> Vec<Clip> {
        if self.page != Page::Library || self.making_covers {
            return Vec::new();
        }
        let near = self.visible.start.saturating_sub(6)..(self.visible.end + 6).min(self.clips.len());
        let near = &self.clips[near.start.min(near.end)..near.end];
        self.covers.retain(|id, _| near.iter().any(|c| c.id == *id));
        let missing: Vec<Clip> = near.iter().filter(|c| !self.covers.contains_key(&c.id)).take(6).cloned().collect();
        self.covers.extend(missing.iter().map(|c| (c.id.clone(), None)));
        missing
    }
}

pub fn clock_text(t: Ticks, fraction: bool) -> String {
    let neg = if t < 0 { "-" } else { "" };
    let ms = (t.abs() + 5_000) / 10_000;
    let (m, s) = (ms / 60_000, ms / 1000 % 60);
    if fraction { format!("{neg}{m}:{s:02}.{}", ms / 100 % 10) } else { format!("{neg}{m}:{s:02}") }
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_ranges_survive_the_process() {
        let home = std::env::temp_dir().join(format!("zanzo-ranges-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // この crate の試験はこれ1つなので、他のスレッドは環境変数を見ていない
        unsafe { std::env::set_var("ZANZO_HOME", &home) };
        assert!(recall().is_none());
        let k = |from, to| Kept { from, to, at: now() };
        let kept = HashMap::from([("live 123".to_string(), k(-5, 60 * SECOND)), ("1a2b-3c".to_string(), k(0, 7))]);
        remember(&kept).unwrap();
        assert_eq!(recall(), Some(kept));
        std::fs::write(home.join("ranges.txt"), "壊れた行\n1\t2\t3\tok\n").unwrap();
        assert_eq!(recall(), Some(HashMap::from([("ok".to_string(), Kept { from: 1, to: 2, at: 3 })])));
        remember(&HashMap::new()).unwrap();
        assert!(recall().is_none());
        std::fs::remove_dir_all(home).unwrap();
        // リプレイは1分、クリップは10分で忘れる
        let old = |s| Kept { from: 0, to: 1, at: now() - s };
        assert!(old(30).fresh("live 1") && !old(90).fresh("live 1"));
        assert!(old(90).fresh("1a2b-3c") && !old(700).fresh("1a2b-3c"));
    }
}
