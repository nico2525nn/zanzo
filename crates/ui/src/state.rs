//! 画面の状態。描き方にも Windows にも依存しない。

use crate::player::Player;
use crate::scene::{Picture, Scroll};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use zanzo_core::clip::Clip;
use zanzo_core::config::{Action, Config};
use zanzo_core::media::Media;
use zanzo_core::progress::Progress;
use zanzo_core::protocol::Status;
use zanzo_core::steam::Tally;
use zanzo_core::ring::Format;
use zanzo_core::lang::tr;
use zanzo_core::{SECOND, Ticks, mp4, tf, to_secs};

/// 帯をドラッグしているもの。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grab {
    From,
    To,
    Head,
    /// 見えている範囲を横へ送る。
    Pan,
    /// 端のボタンを押している。値は向き。
    Slide(i8),
}

/// 帯をつかんでいる間のこと。長さの単位は、帯の横幅 `width` と同じ。
#[derive(Clone, Copy, Debug)]
pub struct Pull {
    pub grab: Grab,
    /// つかんだ所と、動かす端との差。触れただけで端が飛ばないように引く。
    off: f32,
    x: f32,
    began: f32,
    width: f32,
    /// 触れただけでなく、動かした。
    moved: bool,
    /// 押し続けている秒数。
    held: f64,
    /// つかむ前に映っていたコマの、始まりと終わり。端が吸い付く。
    pub ghost: (Ticks, Ticks),
}

/// 裏で書き出しているもの。
pub struct Job {
    pub progress: Arc<Progress>,
    pub began: std::time::Instant,
    /// 小さくしている。時間がかかる。
    pub small: bool,
}
impl Job {
    pub fn new(small: bool) -> Self {
        Self { progress: Arc::default(), began: std::time::Instant::now(), small }
    }
}

/// 開いているメニュー。
#[derive(Clone, PartialEq, Debug)]
pub enum Menu {
    Copy,
    Save,
    /// 一覧のクリップと、押した場所。
    Clip(String, [f32; 2]),
}

/// クリップの情報。ファイルを開かないと分からないものも含む。
pub struct Facts {
    pub clip: Clip,
    pub size: u64,
    pub spare: u64,
    pub fps: f64,
    pub voiced: bool,
    /// 前後に広げられる長さ。
    pub margin: (Ticks, Ticks),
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

/// 開いている1本。
pub struct Reel {
    pub sessions: Sessions,
    pub origin: Origin,
    pub media: Arc<Media>,
    pub format: Format,
    pub marks: Vec<Ticks>,
    pub player: Player,
    /// 帯の絵。作れなかったものは `None`。
    tiles: HashMap<Still, Option<Picture>>,
    /// 作っている途中の絵。
    making: Option<Making>,
    pub from: Ticks,
    pub to: Ticks,
    /// 帯に見えている範囲。
    pub view: (Ticks, Ticks),
    /// なめらかに動かしている先。
    goal: Option<(Ticks, Ticks)>,
    /// 最後に動かした時刻。動いていなければ `None`。
    gliding: Option<f64>,
    /// 動かしている途中の位置。
    pub scrub: Option<Ticks>,
    pub pull: Option<Pull>,
    /// 再生を選択範囲の終わりで止める。
    pub bounded: bool,
    /// 利用者が範囲を変えた。
    pub touched: Option<i64>,
    /// 自分の声を入れるか。録っていないときは意味がない。
    pub voice: bool,
    /// 最後に保存した内容。
    pub saved: Option<Saved>,
    /// 直前を選ぶときの長さ。
    last: Ticks,
}

/// リプレイから保存した範囲。
pub struct Saved {
    pub from: Ticks,
    pub to: Ticks,
    pub voice: bool,
}

/// 帯に並べる小さな絵の、多くてもこれくらいという数。
const TILES: Ticks = 10;
/// 覚えておく絵の数。1枚は約90KB。
const MOST_TILES: usize = 200;
/// これより細かく並べるときは、キーフレームでなく、そのコマを出す。
const FINE: Ticks = SECOND;

/// 帯の絵1枚。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Still {
    pub at: Ticks,
    /// その時刻のコマか、手前のキーフレームか。
    pub fine: bool,
}
impl Still {
    /// `t` から `step` の間に置く1枚。端のコマは暗転などが多いので、真ん中の絵を使う。
    fn new(t: Ticks, step: Ticks, end: Ticks) -> Self {
        Self { at: (t + step / 2).min(end), fine: step < FINE }
    }
}

/// 裏で作っている絵。
#[derive(Clone)]
pub struct Making {
    /// まだできていないもの。早い順で、細かさは全部同じ。
    pub left: Vec<Still>,
    /// もう要らない。
    pub stop: Arc<AtomicBool>,
}

/// 見えている範囲に合う、絵の間隔。
fn step((a, b): (Ticks, Ticks)) -> Ticks {
    let found = [1, 2, 5, 10, 20, 50, 100, 200, 600, 1200].map(|s| s * SECOND / 10).into_iter().find(|s| (b - a) / s <= TILES);
    if let Some(s) = found {
        return s;
    }
    let mut s = 300 * SECOND;
    while (b - a) / s > TILES && s <= Ticks::MAX / 2 {
        s *= 2;
    }
    s
}
/// `[a, b)` にかかる絵の、始まりの時刻。`s` から `step` ごとに並ぶ。
fn grid((a, b): (Ticks, Ticks), step: Ticks, s: Ticks, e: Ticks) -> impl Iterator<Item = Ticks> + use<> {
    ((a - s).div_euclid(step).max(0)..).map(move |n| s + n * step).take_while(move |t| *t < b.min(e))
}
/// これより狭くは拡大しない。60fps なら、1コマが15ほどの幅になる。
const MIN_VIEW: Ticks = SECOND;
/// 開いたときに見せる長さ。
const FIRST_VIEW: Ticks = 120 * SECOND;
/// コマの境目ちょうどを頼むと、丸めで隣のコマになることがある。その分だけ内側を頼む。
const SLACK: Ticks = SECOND / 1000;
/// 帯の端の、押し付けると見える範囲が広がる幅。
const BRINK: f32 = 20.0;
/// 選べる最短の長さ。
pub const MIN_CUT: Ticks = SECOND / 5;

fn play(media: &Media, voice: bool) -> anyhow::Result<Player> {
    Player::new(mp4::view(&media.clone().pick(voice))?)
}

impl Drop for Reel {
    fn drop(&mut self) {
        if let Some(m) = &self.making {
            m.stop.store(true, Relaxed);
        }
    }
}

impl Reel {
    pub fn new(origin: Origin, media: Media, format: Format, marks: Vec<Ticks>, last: Ticks, voice: bool) -> anyhow::Result<Self> {
        let (from, to, voice) = match &origin {
            Origin::Live => ((media.end - last).max(media.start), media.end, voice),
            Origin::Saved(c) => (c.from().max(media.start), c.to().min(media.end), c.voice()),
        };
        let voice = voice && media.voiced.is_some();
        let player = play(&media, voice)?;
        let mut r = Self { origin, sessions: Sessions::default(), media: Arc::new(media), format, marks, player, tiles: HashMap::new(), making: None, from, to, view: (0, 0), goal: None, gliding: None, scrub: None, pull: None, bounded: false, touched: None, voice, saved: None, last };
        r.fit();
        r.seek(r.from + SLACK);
        Ok(r)
    }
    /// 再生部品を作り直す。`voice` は、自分の声を入れるか。位置も、再生中かも、そのまま。
    pub fn restart(&mut self, voice: bool) -> anyhow::Result<()> {
        let (at, playing, muted) = (self.now(), self.player.is_playing(), self.player.muted());
        let player = play(&self.media, voice)?;
        player.set_muted(muted);
        (self.player, self.voice, self.scrub) = (player, voice, None);
        // GPU の装置が使えなくなって作れなかった絵を、もう一度作る。途中のものも、作れないまま終わる
        if let Some(m) = self.making.take() {
            m.stop.store(true, Relaxed);
        }
        self.tiles.retain(|_, p| p.is_some());
        self.seek(at);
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
    /// 開いたときの見え方。選んだ範囲と、その周りを見せる。
    pub fn fit(&mut self) {
        let len = FIRST_VIEW.max((self.to - self.from) * 3 / 2);
        let middle = (self.from + self.to) / 2;
        self.show(self.within(middle - len / 2, len));
    }
    /// 録画からはみ出さない範囲にする。
    fn within(&self, a: Ticks, len: Ticks) -> (Ticks, Ticks) {
        let (s, e) = self.span();
        let len = len.clamp(MIN_VIEW.min(e - s), e - s);
        let a = a.clamp(s, e - len);
        (a, a + len)
    }
    /// すぐに見せる。
    fn show(&mut self, view: (Ticks, Ticks)) {
        self.goal = None;
        if view != self.view {
            self.view = view;
        }
    }
    /// なめらかに動かす。
    fn look(&mut self, a: Ticks, len: Ticks) {
        let to = self.within(a, len);
        self.goal = (to != self.view).then_some(to);
    }
    /// 動き終わった後に見えている範囲。
    pub fn aim(&self) -> (Ticks, Ticks) {
        self.goal.unwrap_or(self.view)
    }
    pub fn shows_all(&self) -> bool {
        self.aim() == self.span()
    }
    /// 全体と、選んだ範囲とを行き来する。
    pub fn flip(&mut self) {
        let (s, e) = self.span();
        if self.shows_all() {
            let len = (self.to - self.from) * 3 / 2;
            self.look((self.from + self.to - len) / 2, len);
        } else {
            self.look(s, e - s);
        }
    }
    /// 帯の `x` にある時刻を動かさずに、見える長さを `by` 倍にする。つまみや再生位置の近くなら、それを軸にする。
    pub fn zoom(&mut self, x: f32, width: f32, by: f32) {
        const NEAR: f32 = 14.0;
        let place = |t: Ticks| self.place(t) * width;
        let around = match self.pull.map(|p| p.grab) {
            Some(Grab::From) => self.from,
            Some(Grab::To) => self.to,
            Some(Grab::Head) => self.now(),
            _ => {
                // つまみは範囲の外側に付いている
                let near = [(self.now(), 0.0), (self.from, -NEAR / 2.0), (self.to, NEAR / 2.0)].map(|(t, side)| ((place(t) + side - x).abs(), t));
                let near = near.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).filter(|n| n.0 < NEAR);
                near.map_or_else(|| self.at(x / width), |n| n.1)
            }
        };
        let at = f64::from(self.place(around));
        let (a, b) = self.aim();
        let (s, e) = self.span();
        let len = (((b - a) as f64 * f64::from(by)) as Ticks).clamp(MIN_VIEW.min(e - s), e - s);
        self.look(around - (len as f64 * at) as Ticks, len);
    }
    /// 見える範囲を横へずらす。`by` は、見えている長さに対する割合。
    pub fn pan(&mut self, by: f32) {
        let (a, b) = self.aim();
        self.look(a + ((b - a) as f64 * f64::from(by)) as Ticks, b - a);
    }
    /// `t` が見えていなければ、真ん中に出す。
    fn reveal(&mut self, t: Ticks) {
        let (a, b) = self.aim();
        let edge = (b - a) / 50;
        let (s, e) = self.span();
        if t < a + edge && a > s || t > b - edge && b < e {
            self.look(t - (b - a) / 2, b - a);
        }
    }
    /// 見える範囲を、`clock` まで動かす。まだ動いているなら真。
    pub fn glide(&mut self, clock: f64) -> bool {
        // 動き始めは、前に動いてからの時間が長い。1回分だけ進める
        let dt = self.gliding.map_or(1.0 / 60.0, |t| (clock - t).clamp(0.0, 0.05));
        if self.player.is_playing() && self.goal.is_none() && self.pull.is_none() {
            // 再生が端まで来たら、1画面ぶん送る
            let ((a, b), now) = (self.view, self.now());
            if b < self.span().1 && (b - (b - a) / 50..b + (b - a) / 2).contains(&now) {
                self.look(now - (b - a) / 10, b - a);
            }
        }
        if let Some((a, b)) = self.goal {
            let q = 1.0 - (-dt * 22.0).exp();
            let step = |v: Ticks, to: Ticks| v + ((to - v) as f64 * q) as Ticks;
            let next = (step(self.view.0, a), step(self.view.1, b));
            if (next.0 - a).abs() + (next.1 - b).abs() < (b - a) / 1000 {
                (self.view, self.goal) = ((a, b), None);
            } else {
                self.view = next;
            }
        }
        let pushed = self.push(dt);
        let moving = self.goal.is_some() || pushed;
        self.gliding = moving.then_some(clock);
        moving
    }
    /// つまみを端に押し付けている間、見える範囲をその向きへ広げる。強く押すほど速い。
    fn push(&mut self, dt: f64) -> bool {
        if let Some(Pull { grab: Grab::Slide(way), held, .. }) = &mut self.pull {
            *held += dt;
            // 少し押し続けたら、離すまで流す
            if *held > 0.35 {
                let (a, b) = self.view;
                let by = ((b - a) as f64 * dt * 1.2) as Ticks * Ticks::from(*way);
                self.show(self.within(a + by, b - a));
            }
            return true;
        }
        let Some(p) = self.pull.filter(|p| p.moved && p.grab != Grab::Pan) else { return false };
        let ((a, b), (s, e)) = (self.view, self.span());
        let (left, right) = (BRINK - p.x, p.x - (p.width - BRINK));
        let (past, view) = if right > 0.0 && p.x > p.began && b < e {
            (right, true)
        } else if left > 0.0 && p.x < p.began && a > s {
            (left, false)
        } else {
            return false;
        };
        let speed = 1.2 + f64::from((past / 50.0).min(1.0)) * 2.0;
        let more = ((b - a) as f64 * ((dt * speed).exp() - 1.0)) as Ticks + 1;
        self.show(if view { (a, (b + more).min(e)) } else { ((a - more).max(s), b) });
        self.follow(false);
        true
    }
    /// 帯の `x` をつかむ。
    pub fn grab(&mut self, grab: Grab, x: f32, width: f32) {
        // 動いている途中でも、見えている所をつかむ
        self.goal = None;
        let now = self.now();
        let edge = match grab {
            Grab::From => self.from,
            Grab::To => self.to,
            _ => self.at(x / width),
        };
        let ghost = self.media.frame_at(now).unwrap_or((now, now));
        self.pull = Some(Pull { grab, off: x - self.place(edge) * width, x, began: x, width, moved: false, held: 0.0, ghost });
        if let Grab::Slide(way) = grab {
            return self.pan(0.5 * f32::from(way));
        }
        if grab != Grab::Pan {
            self.player.pause();
            self.follow(false);
        }
    }
    /// つかんだまま `x` へ。
    pub fn pull_to(&mut self, x: f32) {
        let Some(p) = &mut self.pull else { return };
        if matches!(p.grab, Grab::Slide(_)) {
            return;
        }
        let by = p.x - x;
        p.x = x;
        p.moved |= (x - p.began).abs() > 2.0;
        if p.grab == Grab::Pan {
            let (a, b) = self.view;
            let by = ((b - a) as f64 * f64::from(by / p.width)) as Ticks;
            return self.show(self.within(a + by, b - a));
        }
        self.goal = None;
        self.follow(false);
    }
    /// 放す。
    pub fn release(&mut self) {
        if self.pull.is_some_and(|p| !matches!(p.grab, Grab::Pan | Grab::Slide(_))) {
            self.follow(true);
        }
        self.pull = None;
    }
    /// つかんでいるものを、今の位置に合わせる。
    fn follow(&mut self, done: bool) {
        let Some(p) = self.pull else { return };
        let near = |t: Ticks, far: f32| (t - self.at((p.x - p.off) / p.width)).abs() < ((self.view.1 - self.view.0) as f64 * f64::from(far / p.width)) as Ticks;
        let t = self.at((p.x - p.off) / p.width);
        if p.grab == Grab::Head {
            let t = [self.from + SLACK, self.to - SLACK].into_iter().find(|e| near(*e, 5.0)).unwrap_or(t);
            return self.seek_for(t, done);
        }
        if p.moved {
            let ghost = if p.grab == Grab::From { p.ghost.0 } else { p.ghost.1 };
            let snap = [ghost].into_iter().chain(self.marks.iter().copied()).find(|e| near(*e, 6.0));
            let t = snap.unwrap_or_else(|| self.media.cut_near(t));
            if p.grab == Grab::From { self.set_from(t) } else { self.set_to(t) }
        }
        // 始まりは最初のコマ、終わりは最後に残るコマを見せる
        self.seek_for(if p.grab == Grab::From { self.from + SLACK } else { self.to - SLACK }, done);
    }
    /// 選んだ範囲の、おおよその大きさ。声の入った音は、どちらか片方だけを書き出す。
    pub fn weight(&self) -> u64 {
        self.media.weight(self.from, self.to, false)
    }
    /// 今映っている位置。
    pub fn now(&self) -> Ticks {
        self.scrub.unwrap_or_else(|| self.media.start + zanzo_core::secs(self.player.time()))
    }
    /// `t` へ移り、そこを帯に出す。
    pub fn seek(&mut self, t: Ticks) {
        self.seek_for(t, true);
        self.reveal(self.now());
    }
    /// `done` でなければ、動かしている途中。粗く見ているときは、近くのキーフレームで済ませる。
    fn seek_for(&mut self, t: Ticks, done: bool) {
        let (s, e) = self.span();
        let t = t.clamp(s, (e - SLACK).max(s));
        let at = to_secs(t - s);
        if done || self.view.1 - self.view.0 < 30 * SECOND {
            self.player.seek(at);
        } else {
            self.player.seek_fast(at);
        }
        self.scrub = (!done).then_some(t);
    }
    /// 選んだ範囲の始まりへ。
    pub fn to_start(&mut self) {
        self.player.pause();
        self.seek(self.from + SLACK);
    }
    /// 選んだ範囲の、最後のコマへ。
    pub fn to_end(&mut self) {
        self.player.pause();
        self.seek(self.to - SLACK);
    }
    /// 再生していれば、続けたまま動く。
    pub fn skip(&mut self, by: Ticks) {
        self.seek(self.now() + by);
        self.bounded = (self.from..self.to).contains(&self.now());
    }
    /// 今のコマから始める。終わりより後ろなら、終わりは録画の最後まで延ばす。
    pub fn start_here(&mut self) {
        let t = self.media.frame_at(self.now() + SLACK).map_or(self.now(), |f| f.0);
        if t > self.to - MIN_CUT {
            self.set_to(self.media.end);
        }
        self.set_from(t);
        self.bounded = true;
    }
    /// 今のコマまで残す。始まりより前なら、始まりは直前に選ぶ長さだけ戻す。
    pub fn end_here(&mut self) {
        let t = self.media.frame_at(self.now() + SLACK).map_or(self.now(), |f| f.1);
        if t < self.from + MIN_CUT {
            self.set_from(t - self.last);
        }
        self.set_to(t);
        self.to_end();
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
        self.bounded = (self.from - SLACK..self.to - SECOND / 30).contains(&now);
        self.player.play();
    }
    /// 再生が終わりに来ていたら、そこで止める。終わるまでの時間を返す。
    pub fn stop_at_end(&mut self) -> Duration {
        let (now, end) = (self.now(), if self.bounded { self.to } else { self.media.end });
        if self.pull.is_none() && !self.player.is_seeking() && now >= end - SLACK {
            self.player.pause();
            self.seek(end - SLACK);
        }
        Duration::from_secs_f64(to_secs((end - now).max(0)) + 0.005)
    }
    /// 選択範囲を頭から再生する。
    pub fn play_cut(&mut self) {
        self.seek(self.from + SLACK);
        self.bounded = true;
        self.player.play();
    }
    pub fn toggle(&mut self) {
        if self.player.is_playing() { self.player.pause() } else { self.play() }
    }
    /// 帯に並べる絵の間隔。切りのよい時刻にそろえるので、ずらしても拡大しても使い回せる。
    pub fn step(&self) -> Ticks {
        step(self.view)
    }
    /// 今見えている範囲の絵の、始まりの時刻。
    pub fn tile_times(&self) -> impl Iterator<Item = Ticks> + use<> {
        let (s, e) = self.span();
        grid(self.view, step(self.view), s, e)
    }
    /// `t` から始まる1枚の絵。まだなければ、一番近い時刻のもの。拡大の途中で黒くしない。
    pub fn tile(&self, t: Ticks) -> Option<&Picture> {
        let want = Still::new(t, self.step(), self.media.end);
        let near = || self.tiles.iter().filter_map(|(k, p)| Some(((k.at - want.at).abs(), p.as_ref()?))).min_by_key(|x| x.0).map(|x| x.1);
        self.tiles.get(&want).and_then(Option::as_ref).or_else(near)
    }
    /// `t` から始まる1枚が、もう作ってあるか。
    #[cfg(all(windows, feature = "snap"))]
    pub fn has_tile(&self, t: Ticks) -> bool {
        self.tiles.get(&Still::new(t, self.step(), self.media.end)).is_some_and(Option::is_some)
    }
    /// 次に作る絵。なければ `None`。作っている間も `None` だが、もう見えない絵を作っていたら、やめさせる。
    pub fn next_tiles(&mut self) -> Option<Making> {
        // 動いている途中なら、行き先の絵を作る
        let (a, b) = self.aim();
        let (each, (s, e)) = (step((a, b)), self.span());
        let missing = |a: Ticks, b: Ticks| grid((a, b), each, s, e).map(|t| Still::new(t, each, e)).filter(|k| !self.tiles.contains_key(k)).collect::<Vec<_>>();
        let mut need = missing(a, b);
        if let Some(m) = &self.making {
            // 半分より多くが要らなくなっていたら、新しい範囲へ移る
            let useful = need.iter().filter(|k| m.left.contains(k)).count();
            if !need.is_empty() && useful * 2 < m.left.len() {
                m.stop.store(true, Relaxed);
            }
            return None;
        }
        // 見えている分ができたら、両隣も用意しておく
        let beside = (b - a) / 2;
        if need.is_empty() {
            need = missing(a - beside, b + beside);
        }
        if need.is_empty() {
            return None;
        }
        if self.tiles.len() + need.len() > MOST_TILES {
            let near: Vec<_> = grid((a - beside, b + beside), each, s, e).map(|t| Still::new(t, each, e)).collect();
            self.tiles.retain(|k, _| near.contains(k));
        }
        let making = Making { left: need, stop: Arc::default() };
        self.making = Some(making.clone());
        Some(making)
    }
    /// 頼んだ絵が1枚できた。`done` なら、もう来ない。前に見ていたものの分なら、使わない。
    pub fn set_tile(&mut self, from: &Making, made: Option<(Still, Option<Picture>)>) {
        let Some(m) = self.making.as_mut().filter(|m| Arc::ptr_eq(&m.stop, &from.stop)) else { return };
        match made {
            Some((k, p)) => {
                m.left.retain(|x| *x != k);
                self.tiles.insert(k, p);
            }
            None => self.making = None,
        }
    }
    /// 1コマ進める・戻す。
    pub fn nudge(&mut self, forward: bool) {
        self.player.pause();
        // 見せる順に並んでいるとは限らない
        let (now, slack) = (self.now(), SECOND / 1000);
        let times = self.media.video.samples.iter().map(|s| s.pts);
        let to = if forward {
            times.filter(|t| *t > now + slack).min()
        } else {
            // 今のコマの始まりの、1つ前
            let this = times.clone().filter(|t| *t <= now + slack).max();
            times.filter(|t| this.is_some_and(|x| *t < x)).max()
        };
        if let Some(t) = to {
            // ちょうど境目だと、丸めで前のコマになることがある
            self.seek(t + slack);
        }
    }
    /// 位置の線が1ピクセル動くのにかかる時間。これより細かく描き直しても見た目は変わらない。
    pub fn frame_time(&self, width: f32) -> Duration {
        let secs = to_secs(self.view.1 - self.view.0) / f64::from(width.max(1.0));
        Duration::from_secs_f64(secs.clamp(0.033, 0.1))
    }
    /// 録画は「今から何分何秒前」、クリップは始点からの時間で見せる。
    pub fn label(&self, t: Ticks, fraction: bool) -> String {
        clock_text(t - self.zero(), fraction)
    }
    /// 時刻を 0 と書く所。
    pub fn zero(&self) -> Ticks {
        match &self.origin {
            Origin::Live => self.media.end,
            // つまみを動かしている間に、目盛りがずれないように、保存してある始まりから数える
            Origin::Saved(c) => c.from(),
        }
    }
    /// どの録画・クリップか。
    pub fn key(&self) -> String {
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

#[derive(Default)]
pub struct Import {
    pub tally: Tally,
    pub running: bool,
    pub scanned: bool,
}

/// Zanzo を開いたときに、前面にあったプログラム。
#[derive(Clone)]
pub struct Front {
    /// 実行ファイルの場所。
    pub path: String,
    pub name: String,
    /// 画面いっぱいに出ている。ゲームの見込みが高い。
    pub full: bool,
    /// Steam・Epic・Riot のゲーム。
    pub store: bool,
}

/// 前面のプログラムを、録るかどうか。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standing {
    /// 録る対象に入っていない。
    Unknown,
    /// 自動で録る。
    Auto,
    /// 利用者が、録る・録らないと決めた。
    Chosen(bool),
}
impl Standing {
    pub fn records(self) -> bool {
        matches!(self, Self::Auto | Self::Chosen(true))
    }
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
    /// `clips` を日付ごとに分けたもの。
    pub days: Vec<Day>,
    /// 一覧を読んでいる途中。
    pub listing: bool,
    /// 一覧を読んだ回数。
    pub list_turn: u32,
    /// 一覧の絵。作っている間と、作れなかったものは `None`。
    pub covers: HashMap<String, Option<Picture>>,
    pub making_covers: bool,
    pub visible: Range<usize>,
    pub status: Status,
    /// もう知らせた不調。
    pub told: Option<String>,
    pub front: Option<Front>,
    pub note: Option<Note>,
    /// 画面が見えているか。見えない間の失敗は、次に開いたときに出す。
    pub shown: bool,
    pub unread: Option<String>,
    /// 開くものを読んでいる途中。
    pub loading: bool,
    /// 読んでいるのは、保存済みのクリップ。
    pub opening_clip: bool,
    /// 保存や切り直しの途中。ファイルを書き換えているので、その間は消したり、重ねて保存したりしない。
    pub saving: Option<Job>,
    /// コピーを作っている途中。保存や切り直しとは、互いに待たない。
    pub copying: Option<Job>,
    pub menu: Option<Menu>,
    pub facts: Option<Facts>,
    /// 選んだまま、まだ保存していない範囲。ページを移っても、閉じても、戻せば残っている。
    kept: HashMap<String, Kept>,
    pub import: Import,
    /// 消してよいか、確かめているクリップ。
    pub deleting: Option<Clip>,
    /// 名前を変えているクリップ。書いている途中の字は、入力欄が持つ。
    pub naming: Option<Clip>,
    /// どのキーの設定を待っているか。
    pub capturing: Option<Action>,

    /// 設定画面で変えている内容。
    pub draft: Config,
    /// 一覧と設定の、送った位置。
    pub library: Scroll,
    pub settings: Scroll,
}

impl State {
    pub fn new(config: Config) -> Self {
        Self {
            page: Page::Edit,
            draft: config.clone(),
            config,
            broken: None,
            reel: None,
            turn: 0,
            clips: Vec::new(),
            days: Vec::new(),
            listing: false,
            list_turn: 0,
            covers: HashMap::new(),
            making_covers: false,
            visible: 0..0,
            status: Status::default(),
            told: None,
            front: None,
            note: None,
            shown: false,
            unread: None,
            loading: false,
            opening_clip: false,
            saving: None,
            copying: None,
            menu: None,
            facts: None,
            kept: recall().unwrap_or_default(),
            import: Import::default(),
            deleting: None,
            naming: None,
            capturing: None,
            library: Scroll::default(),
            settings: Scroll::default(),
        }
    }
    /// 一覧を入れ替える。新しい順に並んでいること。
    pub fn list(&mut self, clips: Vec<Clip>) {
        self.days.clear();
        for (first, c) in clips.iter().enumerate() {
            let name = day_text(c.info.recorded_ms);
            match self.days.last_mut() {
                Some(d) if d.name == name => d.count += 1,
                _ => self.days.push(Day { name, first, count: 1 }),
            }
        }
        self.clips = clips;
    }
    /// 前面のプログラムを、今の設定で録るか。
    pub fn standing(&self) -> Option<(&Front, Standing)> {
        let f = self.front.as_ref()?;
        let how = match self.draft.game(&f.path) {
            Some(g) => Standing::Chosen(g.record),
            None if f.store && self.draft.auto_games => Standing::Auto,
            None => Standing::Unknown,
        };
        Some((f, how))
    }
    /// コピーの上限（バイト）。0 なら、上限なし。
    pub fn limit(&self) -> u64 {
        u64::from(self.config.copy_mb) * 1_000_000
    }
    /// 上限を超えていて、縮めないと収まらないか。
    pub fn is_big(&self, bytes: u64) -> bool {
        self.limit() > 0 && bytes > self.limit()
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
        self.deleting = None;
        self.menu = None;
        self.facts = None;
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
                self.draft = c.clone();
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
        self.loading = false;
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
            r.seek(r.from + SLACK);
        }
    }
    /// 映像や絵の読み込みを手放す。閉じている間はメモリも GPU も使わない。
    pub fn release(&mut self) {
        self.turn += 1;
        self.stash();
        self.remember();
        crate::work::rehook();
        self.reel = None;
        self.list(Vec::new());
        self.covers = HashMap::new();
        self.library = Scroll::default();
        self.settings = Scroll::default();
        self.deleting = None;
        self.menu = None;
        self.facts = None;
        self.naming = None;
        self.capturing = None;
        self.note = None;
        self.loading = false;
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

/// 一覧の、同じ日のひとまとまり。
pub struct Day {
    pub name: String,
    /// 最初のクリップの番号と、本数。
    pub first: usize,
    pub count: usize,
}

fn day_text(ms: i64) -> String {
    if ms <= 0 {
        return tr("Unknown date", "日付なし").into();
    }
    let (y, m, d, _) = zanzo_core::civil(ms / 1000 + zanzo_pc::paths::utc_offset(ms));
    let month = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][(m - 1).clamp(0, 11) as usize];
    tf!("{month} {d}, {y}", "{y}年{m}月{d}日")
}

/// 日付と時刻。
pub fn when_text(ms: i64) -> String {
    if ms <= 0 {
        return day_text(ms);
    }
    let (_, _, _, s) = zanzo_core::civil(ms / 1000 + zanzo_pc::paths::utc_offset(ms));
    format!("{} {:02}:{:02}", day_text(ms), s / 3600, s / 60 % 60)
}

pub fn clock_text(t: Ticks, fraction: bool) -> String {
    let neg = if t < 0 { "-" } else { "" };
    if fraction {
        let n = (t.abs() + 50_000) / 100_000;
        return format!("{}{}:{:02}.{:02}", if n > 0 { neg } else { "" }, n / 6000, n / 100 % 60, n % 100);
    }
    let n = (t.abs() + SECOND / 2) / SECOND;
    format!("{}{}:{:02}", if n > 0 { neg } else { "" }, n / 60, n % 60)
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
        // 他の試験は範囲を覚えさせないので、この場所を見ない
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
