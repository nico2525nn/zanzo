//! 描くものと、触れる所の一覧。Windows に依存しない。
//!
//! 毎回、画面全部の一覧を作り直す。前の一覧と比べ、違う所だけを描き直す。
//! 大きさの単位は、パネルの横幅を 960 としたときの値。

use crate::state::State;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// 0xRRGGBB と、濃さ。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color(pub u32, pub f32);

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub const fn right(&self) -> f32 {
        self.x + self.w
    }
    pub const fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    /// 各辺を内側へ動かす。負なら広げる。
    pub const fn inset(&self, x: f32, y: f32) -> Rect {
        rect(self.x + x, self.y + y, self.w - x * 2.0, self.h - y * 2.0)
    }
    pub fn cross(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        rect(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }
    /// 両方を含む四角。空のものは数えない。
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        rect(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
}

/// 小さな絵。中身は BGRA。
#[derive(Clone)]
pub struct Picture(Arc<Pixels>);
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}
impl Picture {
    pub fn new(w: u32, h: u32, data: Vec<u8>) -> Self {
        Self(Arc::new(Pixels { w, h, data }))
    }
    /// 同じ絵かどうかを見分ける番号。
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}
impl std::ops::Deref for Picture {
    type Target = Pixels;
    fn deref(&self) -> &Pixels {
        &self.0
    }
}
impl PartialEq for Picture {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub size: f32,
    pub weight: u32,
    /// 数字の幅をそろえる。動く時刻が左右に揺れない。
    pub digits: bool,
}
impl Style {
    pub const fn new(size: f32, weight: u32) -> Self {
        Self { size, weight, digits: false }
    }
    pub const fn digits(self) -> Self {
        Self { digits: true, ..self }
    }
    /// 1行の高さ。
    pub fn line(&self) -> f32 {
        (self.size * 1.35).round()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, PartialEq)]
pub enum Shape {
    /// 角の丸みは、左上・右上・右下・左下。`smooth` は、iOS と同じなめらかな角。
    Box { corners: [f32; 4], smooth: bool },
    /// `at` の中の座標で、点を結ぶ。
    Line { points: Vec<[f32; 2]>, width: f32, round: bool },
    Fill { points: Vec<[f32; 2]> },
    Text { words: String, style: Style, align: Align, lines: u32 },
    /// はみ出す分は切って、隙間なく埋める。
    Picture { picture: Picture, radius: f32 },
    /// ぼかした影。`at` は、影を落とすものの四角。
    Shadow { radius: f32, blur: f32 },
}

#[derive(Clone, PartialEq)]
pub struct Item {
    pub at: Rect,
    pub ink: Color,
    pub shape: Shape,
    pub clip: Option<Rect>,
}

impl Item {
    /// 描くと変わる範囲。
    pub fn reach(&self) -> Rect {
        let more = match &self.shape {
            Shape::Line { width, .. } => *width,
            Shape::Shadow { blur, .. } => *blur * 1.5,
            // 字は枠から少しはみ出すことがある
            Shape::Text { .. } => 3.0,
            _ => 1.0,
        };
        let r = self.at.inset(-more, -more);
        self.clip.map_or(r, |c| r.cross(&c.inset(-1.0, -1.0)))
    }
}

/// 2つの一覧の違いを含む四角。同じなら空。
pub fn damage(old: &[Item], new: &[Item]) -> Rect {
    let mut r = Rect::default();
    if old.len() == new.len() {
        for (a, b) in old.iter().zip(new).filter(|(a, b)| a != b) {
            r = r.union(&a.reach()).union(&b.reach());
        }
        return r;
    }
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[head..], &new[head..]);
    let tail = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| a == b).count();
    old[..old.len() - tail].iter().chain(&new[..new.len() - tail]).fold(r, |r, i| r.union(&i.reach()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cursor {
    Arrow,
    Hand,
    /// 左右に動かす。
    Sides,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Down,
    Move,
    Up,
}

/// 触れたものの中での位置。
pub struct Drag {
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
}

pub struct Wheel {
    pub x: f32,
    /// 上や左へ回すと正。1段で 40 ほど。
    pub dx: f32,
    pub dy: f32,
}

type On<T> = Rc<dyn Fn(&mut State, T)>;

#[derive(Clone)]
pub enum Does {
    Nothing,
    Press(Rc<dyn Fn(&mut State)>),
    Drag(On<Drag>),
}

/// 触れる所。後のものほど手前にある。
#[derive(Clone)]
pub struct Hit {
    pub key: String,
    pub at: Rect,
    /// 送って隠れている分も含めた四角。キーで選んだとき、見える所まで送るのに使う。
    pub whole: Rect,
    pub name: String,
    pub help: Option<String>,
    pub cursor: Cursor,
    pub does: Does,
    pub wheel: Option<On<Wheel>>,
    /// 右ボタンを押したとき。
    pub right: Option<On<Drag>>,
    /// 入り切りするものの、今の状態。
    pub on: Option<bool>,
}

impl Hit {
    pub fn help(&mut self, s: impl Into<String>) -> &mut Self {
        self.help = Some(s.into());
        self
    }
    pub fn cursor(&mut self, c: Cursor) -> &mut Self {
        self.cursor = c;
        self
    }
    pub fn wheel(&mut self, f: impl Fn(&mut State, Wheel) + 'static) -> &mut Self {
        self.wheel = Some(Rc::new(f));
        self
    }
    pub fn right(&mut self, f: impl Fn(&mut State, Drag) + 'static) -> &mut Self {
        self.right = Some(Rc::new(f));
        self
    }
    pub fn on(&mut self, on: bool) -> &mut Self {
        self.on = Some(on);
        self
    }
}

/// 字の幅を測るもの。
pub trait Measure {
    fn width(&self, words: &str, style: Style) -> f32;
    /// `width` で折り返したときの行数。
    fn lines(&self, words: &str, style: Style, width: f32) -> u32;
}

/// なめらかに動かしている値。
#[derive(Default)]
pub struct Motion {
    values: HashMap<String, (f32, f32, f64)>,
    pub moving: bool,
}
/// 動き終わるまでの秒数。
const GLIDE: f64 = 0.18;

impl Motion {
    /// `key` の値を `to` へ動かす。初めてのものは、すぐその値になる。
    pub fn glide(&mut self, clock: f64, key: &str, to: f32) -> f32 {
        let Some(v) = self.values.get_mut(key) else {
            self.values.insert(key.into(), (to, to, 0.0));
            return to;
        };
        let at = |v: &(f32, f32, f64)| {
            let t = ((clock - v.2) / GLIDE).clamp(0.0, 1.0) as f32;
            v.0 + (v.1 - v.0) * (1.0 - (1.0 - t).powi(3))
        };
        if v.1 != to {
            *v = (at(v), to, clock);
        }
        self.moving |= clock - v.2 < GLIDE && v.0 != v.1;
        at(v)
    }
    pub fn forget(&mut self) {
        self.values.clear();
    }
}

/// 一覧を組み立てる。
pub struct Ui<'a> {
    pub measure: &'a dyn Measure,
    pub motion: &'a mut Motion,
    pub clock: f64,
    pub hover: Option<&'a str>,
    pub pressed: Option<&'a str>,
    /// キーで選んでいるもの。
    pub focus: Option<&'a str>,
    pub items: Vec<Item>,
    /// 映像より手前に出すもの。
    pub above: Vec<Item>,
    pub hits: Vec<Hit>,
    pub clip: Option<Rect>,
    /// 映像を出す所。
    pub video: Option<Rect>,
}

impl<'a> Ui<'a> {
    pub fn new(measure: &'a dyn Measure, motion: &'a mut Motion, clock: f64) -> Self {
        motion.moving = false;
        Self { measure, motion, clock, hover: None, pressed: None, focus: None, items: Vec::new(), above: Vec::new(), hits: Vec::new(), clip: None, video: None }
    }
    fn put(&mut self, at: Rect, ink: Color, shape: Shape) {
        if self.clip.is_none_or(|c| !c.cross(&at.inset(-1.0, -1.0)).is_empty()) {
            self.items.push(Item { at, ink, shape, clip: self.clip });
        }
    }
    pub fn fill(&mut self, at: Rect, ink: Color) {
        self.put(at, ink, Shape::Box { corners: [0.0; 4], smooth: false });
    }
    /// 角の丸い四角。
    pub fn round(&mut self, at: Rect, radius: f32, ink: Color) {
        self.put(at, ink, Shape::Box { corners: [radius; 4], smooth: false });
    }
    /// 角のなめらかな四角。
    pub fn smooth(&mut self, at: Rect, radius: f32, ink: Color) {
        self.put(at, ink, Shape::Box { corners: [radius; 4], smooth: true });
    }
    pub fn corners(&mut self, at: Rect, corners: [f32; 4], ink: Color) {
        self.put(at, ink, Shape::Box { corners, smooth: true });
    }
    pub fn line(&mut self, [x, y]: [f32; 2], points: &[[f32; 2]], width: f32, ink: Color) {
        self.stroke([x, y], points, width, true, ink);
    }
    pub fn stroke(&mut self, at: [f32; 2], points: &[[f32; 2]], width: f32, round: bool, ink: Color) {
        self.put(around(at, points), ink, Shape::Line { points: points.iter().map(|p| [p[0] + at[0], p[1] + at[1]]).collect(), width, round });
    }
    pub fn polygon(&mut self, at: [f32; 2], points: &[[f32; 2]], ink: Color) {
        self.put(around(at, points), ink, Shape::Fill { points: points.iter().map(|p| [p[0] + at[0], p[1] + at[1]]).collect() });
    }
    /// 1行の字。枠の上下の中央に置き、はみ出す分は「…」にする。
    pub fn text(&mut self, at: Rect, words: impl Into<String>, style: Style, align: Align, ink: Color) {
        self.words(at, words, style, align, 1, ink);
    }
    pub fn words(&mut self, at: Rect, words: impl Into<String>, style: Style, align: Align, lines: u32, ink: Color) {
        self.put(at, ink, Shape::Text { words: words.into(), style, align, lines });
    }
    pub fn picture(&mut self, at: Rect, radius: f32, picture: &Picture) {
        self.put(at, Color(0, 1.0), Shape::Picture { picture: picture.clone(), radius });
    }
    pub fn shadow(&mut self, at: Rect, radius: f32, blur: f32, ink: Color) {
        self.put(at, ink, Shape::Shadow { radius, blur });
    }
    pub fn width(&self, words: &str, style: Style) -> f32 {
        self.measure.width(words, style).ceil()
    }
    pub fn glide(&mut self, key: &str, to: f32) -> f32 {
        self.motion.glide(self.clock, key, to)
    }
    pub fn is_pressed(&self, key: &str) -> bool {
        self.pressed == Some(key)
    }

    fn hit(&mut self, key: impl Into<String>, at: Rect, name: impl Into<String>, does: Does) -> &mut Hit {
        // 隠れている所は触れない
        let whole = at;
        let at = self.clip.map_or(at, |c| c.cross(&at));
        let cursor = if matches!(does, Does::Nothing) { Cursor::Arrow } else { Cursor::Hand };
        self.hits.push(Hit { key: key.into(), at, whole, name: name.into(), help: None, cursor, does, wheel: None, right: None, on: None });
        self.hits.last_mut().expect("just pushed")
    }
    pub fn press(&mut self, key: impl Into<String>, at: Rect, name: impl Into<String>, f: impl Fn(&mut State) + 'static) -> &mut Hit {
        self.hit(key, at, name, Does::Press(Rc::new(f)))
    }
    pub fn drag(&mut self, key: impl Into<String>, at: Rect, name: impl Into<String>, f: impl Fn(&mut State, Drag) + 'static) -> &mut Hit {
        self.hit(key, at, name, Does::Drag(Rc::new(f)))
    }
    /// 押せないが、説明を出したり、回したりできる所。
    pub fn area(&mut self, key: impl Into<String>, at: Rect, name: impl Into<String>) -> &mut Hit {
        self.hit(key, at, name, Does::Nothing)
    }
    /// ここから先に描いたものを、映像より手前に移す。
    pub fn raise(&mut self, from: usize) {
        self.above.extend(self.items.drain(from..));
    }
}

fn around([x, y]: [f32; 2], points: &[[f32; 2]]) -> Rect {
    let (mut a, mut b) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in points {
        for i in 0..2 {
            a[i] = a[i].min(p[i]);
            b[i] = b[i].max(p[i]);
        }
    }
    rect(a[0] + x, a[1] + y, b[0] - a[0], b[1] - a[1])
}

/// 一覧を上下に送る位置。
#[derive(Default, Clone, Copy, Debug)]
pub struct Scroll {
    pub at: f32,
    goal: f32,
    /// 中身の高さと、見えている高さ。
    pub full: f32,
    pub seen: f32,
    /// 送る棒の、つかんだ所。棒の上端から。
    pub grip: f32,
    /// 最後に動いた時刻。止まったら、しばらくして棒を消す。
    pub moved: f64,
    last: f64,
}

impl Scroll {
    pub fn most(&self) -> f32 {
        (self.full - self.seen).max(0.0)
    }
    /// 中身の大きさを伝える。縮んだら、はみ出さない所まで戻す。
    pub fn fit(&mut self, full: f32, seen: f32) {
        (self.full, self.seen) = (full, seen);
        self.at = self.at.clamp(0.0, self.most());
        self.goal = self.goal.clamp(0.0, self.most());
    }
    pub fn by(&mut self, d: f32) {
        self.goal = (self.goal + d).clamp(0.0, self.most());
    }
    /// なめらかに送らず、すぐそこへ。
    pub fn jump(&mut self, to: f32) {
        self.goal = to.clamp(0.0, self.most());
        self.at = self.goal;
    }
    /// `clock` まで進める。まだ動いているなら真。
    pub fn step(&mut self, clock: f64) -> bool {
        let dt = (clock - std::mem::replace(&mut self.last, clock)).clamp(0.0, 0.05) as f32;
        if self.at == self.goal {
            return false;
        }
        self.moved = clock;
        self.at += (self.goal - self.at) * (1.0 - (-dt * 18.0).exp());
        if (self.goal - self.at).abs() < 0.3 {
            self.at = self.goal;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(x: f32) -> Item {
        Item { at: rect(x, 0.0, 10.0, 10.0), ink: Color(0, 1.0), shape: Shape::Box { corners: [0.0; 4], smooth: false }, clip: None }
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let old = vec![block(0.0), block(100.0), block(200.0)];
        assert!(damage(&old, &old).is_empty());
        let mut new = old.clone();
        new[1] = block(120.0);
        assert_eq!(damage(&old, &new), rect(99.0, -1.0, 32.0, 12.0));
        // 数が変わっても、前後の同じものは描き直さない
        new = old.clone();
        new.insert(1, block(50.0));
        assert_eq!(damage(&old, &new), rect(49.0, -1.0, 12.0, 12.0));
        new.remove(3);
        assert_eq!(damage(&new, &[]), rect(-1.0, -1.0, 112.0, 12.0));
    }

    #[test]
    fn values_and_scrolling_settle() {
        let mut m = Motion::default();
        assert_eq!(m.glide(0.0, "a", 1.0), 1.0);
        assert!(!m.moving);
        assert_eq!(m.glide(1.0, "a", 2.0), 1.0);
        assert!(m.moving);
        m.moving = false;
        assert_eq!(m.glide(1.5, "a", 2.0), 2.0);
        assert!(!m.moving);
        let mut s = Scroll::default();
        s.fit(1000.0, 400.0);
        s.by(5000.0);
        let mut n = 0;
        while s.step(f64::from(n) / 60.0) {
            n += 1;
            assert!(n < 120);
        }
        assert_eq!(s.at, 600.0);
        s.fit(500.0, 400.0);
        assert_eq!(s.at, 100.0);
    }
}
