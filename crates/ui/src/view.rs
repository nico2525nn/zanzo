//! 見た目。状態を読んで並べ、触れたときに `state` と `work` のどれを呼ぶかを決める。
//!
//! 決めごと: iOS の標準の部品と同じ寸法・同じ灰色で作り、独自の飾りを足さない。
//! - 左右の余白は 20。行の高さは 46、押すものは 44。角は、大きいものが 12、切り替えが 9。
//! - 上下に並ぶものは、必ず同じ線にそろえる。
//! - 色は水色1つ。残す範囲と、押すと何かが起きるものだけに使う。
//! - うまくいっている間は、状態を出さない。キーの案内は、重ねたときだけ出す。

use crate::scene::{Align, Color, Cursor, Drag, Hit, Phase, Rect, Style, Ui, Wheel, rect};
use crate::state::{Front, Grab, Job, Menu, Origin, Page, Reel, Standing, State, clock_text, size_text};
use crate::{pc, work};
use zanzo_core::clip::Clip;
use zanzo_core::config::{Action, Codec, Config, Language};
use zanzo_core::lang::tr;
use zanzo_core::protocol::Health;
use zanzo_core::{SECOND, Ticks, tf};

pub const BODY: Style = Style::new(15.0, 400);
const STRONG: Style = Style::new(15.0, 600);
const FOOT: Style = Style::new(13.0, 400);
const PICK: Style = Style::new(13.0, 500);
const CLOCK: Style = Style::new(12.0, 400).digits();

/// iOS の暗い配色。
const BG: Color = Color(0x1c1c1e, 1.0);
const WELL: Color = Color(0x141415, 1.0);
const CELL: Color = Color(0x2c2c2e, 1.0);
const PRESSED: Color = Color(0x3a3a3c, 1.0);
const THUMB: Color = Color(0x636366, 1.0);
const TRACK: Color = Color(0x767680, 0.24);
/// 入力欄。`BG` に `TRACK` を重ねたのと同じ色。
pub const FIELD: u32 = 0x323236;
const LINE: Color = Color(0x545458, 0.6);
const LABEL: Color = Color(0xffffff, 1.0);
const GRAY: Color = Color(0xebebf5, 0.6);
const DIM: Color = Color(0xebebf5, 0.3);
/// 選んだ所と、押せる言葉。色はこれだけ。
const TINT: Color = Color(0x64d2ff, 1.0);
const BLACK: Color = Color(0, 1.0);

const EDGE: f32 = 20.0;
const TOP: f32 = 56.0;
const VIDEO: f32 = 540.0;
const BOTTOM: f32 = 170.0;
/// パネルの大きさ。画面の高さを 1000 としたときの値。横幅は 16:9 の映像に合わせる。
pub const PANEL: (f32, f32) = (960.0, TOP + VIDEO + BOTTOM);
/// 上の行より下。
const BODY_AT: Rect = rect(0.0, TOP, PANEL.0, VIDEO + BOTTOM);

pub fn view(s: &mut State, ui: &mut Ui) {
    ui.fill(rect(0.0, 0.0, PANEL.0, PANEL.1), BG);
    match s.page {
        Page::Edit => editor(s, ui),
        Page::Library => library(s, ui),
        Page::Settings => settings(s, ui),
    }
    top(s, ui);
    banner(s, ui);
    menu(s, ui);
    facts(s, ui);
    if let Some(f) = ui.focus.and_then(|k| ui.hits.iter().find(|h| h.key == k)).map(|h| h.at) {
        ring(ui, f);
    }
}

/// キーで選んでいるものの印。映像より手前に出す。
fn ring(ui: &mut Ui, at: Rect) {
    let from = ui.items.len();
    let r = at.inset(-2.0, -2.0);
    // 角の丸みの中心と、そこから回り始める向き
    const R: f32 = 11.0;
    let turns = [(r.x + R, r.y + R, 2.0), (r.right() - R, r.y + R, 3.0), (r.right() - R, r.bottom() - R, 0.0), (r.x + R, r.bottom() - R, 1.0), (r.x + R, r.y + R, 2.0)];
    let around: Vec<[f32; 2]> = turns.into_iter().flat_map(|(x, y, from)| (0..=8).map(move |i| {
        let (sin, cos) = ((from + i as f32 / 8.0) * std::f32::consts::FRAC_PI_2).sin_cos();
        [x + cos * R, y + sin * R]
    })).collect();
    ui.line([0.0, 0.0], &around, 2.0, LABEL);
    ui.raise(from);
}

// ───────── 部品 ─────────

/// 文字だけのボタン。`right` に右端をそろえて置き、左端を返す。
fn link(ui: &mut Ui, key: &str, right: f32, middle: f32, words: &str, f: impl Fn(&mut State) + 'static) -> f32 {
    let w = ui.width(words, BODY);
    link_at(ui, key, rect(right - w, middle - 16.0, w, 32.0), words, f);
    right - w
}
fn link_at(ui: &mut Ui, key: &str, at: Rect, words: &str, f: impl Fn(&mut State) + 'static) {
    let ink = if ui.is_pressed(key) { Color(TINT.0, 0.5) } else { TINT };
    ui.text(at, words, BODY, Align::Left, ink);
    ui.press(key, at, words, f);
}

/// 塗ったボタン。画面に1つだけ。
fn filled<'u>(ui: &'u mut Ui, key: &str, at: Rect, words: &str, f: impl Fn(&mut State) + 'static) -> &'u mut Hit {
    let by = ui.glide(&format!("press {key}"), if ui.is_pressed(key) { 0.015 } else { 0.0 });
    ui.smooth(at.inset(at.w * by, at.h * by), 12.0, TINT);
    ui.text(at, words, STRONG, Align::Center, BLACK);
    ui.press(key, at, words, f)
}

/// 絵だけの四角いボタン。絵は、呼んだ側が描く。
fn square<'u>(ui: &'u mut Ui, key: &str, at: Rect, name: &str, f: impl Fn(&mut State) + 'static) -> &'u mut Hit {
    let ink = if ui.is_pressed(key) { PRESSED } else { CELL };
    ui.smooth(at, if at.w > 40.0 { 12.0 } else { 8.0 }, ink);
    ui.press(key, at, name, f)
}

/// いくつかの中から1つを選ぶ切り替え。幅は等分する。
fn segmented(ui: &mut Ui, key: &str, at: Rect, items: &[(&str, bool)], press: impl Fn(&mut State, usize) + Clone + 'static) {
    let each = (at.w - 4.0) / items.len() as f32;
    let one = |x: f32| rect(at.x + 2.0 + x, at.y + 2.0, each, at.h - 4.0);
    ui.smooth(at, 9.0, TRACK);
    if let Some(i) = items.iter().position(|x| x.1) {
        let x = ui.glide(key, each * i as f32);
        ui.smooth(one(x), 7.0, THUMB);
    }
    for (i, (name, on)) in items.iter().enumerate() {
        let r = one(each * i as f32);
        ui.text(r, *name, PICK, Align::Center, if *on { LABEL } else { GRAY });
        let press = press.clone();
        ui.press(format!("{key} {i}"), r, *name, move |s| press(s, i)).on(*on);
    }
}

/// 山形の印。
fn chevron(ui: &mut Ui, at: [f32; 2], (w, h): (f32, f32), width: f32, ink: Color) {
    ui.line(at, &[[0.0, 0.0], [w, h], [0.0, h * 2.0]], width, ink);
}

// ───────── 上の行 ─────────

fn top(s: &State, ui: &mut Ui) {
    let x = rect(PANEL.0 - EDGE - 28.0, 14.0, 28.0, 28.0);
    ui.round(x, 14.0, if ui.is_pressed("close") { THUMB } else { PRESSED });
    ui.line([x.x, x.y], &[[9.5, 9.5], [18.5, 18.5]], 2.0, GRAY);
    ui.line([x.x, x.y], &[[18.5, 9.5], [9.5, 18.5]], 2.0, GRAY);
    ui.press("close", x, tr("Back to game", "ゲームに戻る"), |_| pc::close()).help(tr("Back to game (Esc)", "ゲームに戻る（Esc）"));
    let right = x.x - 20.0;
    if s.deleting.is_some() {
        let middle = TOP / 2.0;
        ui.text(rect(300.0, 0.0, 360.0, TOP), tr("Delete this clip?", "このクリップを消しますか？"), STRONG, Align::Center, LABEL);
        let x = link(ui, "yes", right, middle, tr("Delete", "消す"), work::delete);
        link(ui, "no", x - 20.0, middle, tr("Cancel", "やめる"), |s| s.deleting = None);
        return;
    }
    match s.saved().filter(|_| s.page == Page::Edit) {
        Some(c) => clip_bar(s, c, ui, right),
        None if s.naming.is_some() => ui.smooth(NAME, 9.0, Color(FIELD, 1.0)),
        None => {
            aside(s, ui);
            // クリップを読んでいる間に、「リプレイ」へ移ったように見せない
            let now = if s.page == Page::Edit && s.loading && s.opening_clip { Page::Library } else { s.page };
            let items = [(tr("Replay", "リプレイ"), Page::Edit), (tr("Clips", "クリップ"), Page::Library), (tr("Settings", "設定"), Page::Settings)];
            segmented(ui, "tabs", rect((PANEL.0 - 330.0) / 2.0, 12.0, 330.0, 32.0), &items.map(|(name, p)| (name, p == now)), |s, i| match i {
                0 => work::replay(s),
                1 => work::library(s),
                _ => s.go(Page::Settings),
            });
        }
    }
}

/// 左上。録画の不調と、前の録画への行き来。ふだんは何も出ない。
fn aside(s: &State, ui: &mut Ui) {
    const W: f32 = 290.0;
    let st = &s.status;
    let trouble = st.trouble.clone().or_else(|| (st.recording && (st.video == Health::Restarting || st.audio == Health::Restarting)).then(|| tr("Restarting the recording…", "録画を立て直しています…").into()));
    let r = s.reel.as_ref().filter(|_| s.page == Page::Edit);
    let offer = s.standing().filter(|(f, how)| f.full && r.is_some() && !how.records()).map(|x| x.0);
    let (older, newer) = r.map_or((None, None), |r| (r.sessions.older, r.sessions.newer));
    let links = offer.is_some() || older.is_some() || newer.is_some();
    // 録れていないことは、リンクより上に出す
    if let Some(t) = &trouble {
        let at = if links { rect(EDGE, 8.0, W, 18.0) } else { rect(EDGE, 0.0, W, TOP) };
        ui.words(at, t.clone(), FOOT, Align::Left, if links { 1 } else { 2 }, GRAY);
        ui.area("trouble", at, t.clone()).help(t.clone());
    }
    let middle = if trouble.is_some() { 40.0 } else { TOP / 2.0 };
    let mut x = EDGE;
    let mut add = |ui: &mut Ui, key: &str, words: String, f: Box<dyn Fn(&mut State)>| {
        let w = ui.width(&words, BODY).min(EDGE + W - x);
        if w > 30.0 {
            link_at(ui, key, rect(x, middle - 14.0, w, 28.0), &words, f);
            x += w + 20.0;
        }
    };
    if let Some(f) = offer {
        add(ui, "record", record_words(f), Box::new(work::add_game));
    }
    if let Some(n) = older {
        add(ui, "older", tr("Earlier recording", "前の録画").into(), Box::new(move |s| work::record(s, Some(n))));
    }
    if let Some(n) = newer {
        add(ui, "newer", tr("Later recording", "次の録画").into(), Box::new(move |s| work::record(s, Some(n))));
    }
}

/// 名前の入力欄。
pub const NAME: Rect = rect((PANEL.0 - 360.0) / 2.0, 12.0, 360.0, 32.0);

/// 保存済みのクリップを開いているとき。左で戻り、中央に名前、右に操作。
fn clip_bar(s: &State, c: &Clip, ui: &mut Ui, right: f32) {
    let middle = TOP / 2.0;
    let words = tr("Clips", "クリップ");
    let back = rect(EDGE, 12.0, 16.0 + ui.width(words, BODY), 32.0);
    let ink = if ui.is_pressed("back") { Color(TINT.0, 0.5) } else { TINT };
    ui.line([EDGE, 19.0], &[[8.5, 2.0], [2.0, 9.0], [8.5, 16.0]], 2.2, ink);
    ui.text(rect(EDGE + 16.0, 12.0, back.w - 16.0, 32.0), words, BODY, Align::Left, ink);
    ui.press("back", back, words, work::library);
    let x = link(ui, "delete", right, middle, tr("Delete", "消す"), |s| s.deleting = s.saved().cloned());
    let clip = c.clone();
    let x = link(ui, "facts", x - 20.0, middle, tr("Info", "情報"), move |s| work::facts(s, clip.clone()));
    if s.naming.is_some() {
        return ui.smooth(NAME, 9.0, Color(FIELD, 1.0));
    }
    // 中央にそろえ、左右の操作には重ねない
    let room = (PANEL.0 / 2.0 - back.right()).min(x - PANEL.0 / 2.0) - 16.0;
    let name = c.info.name.clone();
    let w = ui.width(&name, STRONG).min(room * 2.0);
    let at = rect((PANEL.0 - w) / 2.0, 12.0, w, 32.0);
    ui.text(at, name.clone(), STRONG, Align::Center, LABEL);
    ui.press("rename", at, name.clone(), |s| s.naming = s.saved().cloned()).help(tr("Rename", "名前を変える"));
}

/// 結果やエラー。上から少しの間だけ出る。待たせる仕事をしている間は、進み具合を出す。
fn banner(s: &State, ui: &mut Ui) {
    let from = ui.items.len();
    let place = |w: f32, h: f32| rect((PANEL.0 - w) / 2.0, TOP + 12.0, w, h);
    if let Some(n) = &s.note {
        card(ui, &n.text, FOOT, 520.0, place, (EDGE, 11.0));
    } else if let Some(j) = s.copying.as_ref().filter(|j| j.small || j.began.elapsed().as_millis() > 300) {
        let percent = (j.progress.part() * 100.0) as u32;
        let mb = s.config.copy_mb;
        let words = if j.small { tf!("Fitting into {mb} MB… {percent}%", "{mb}MBに縮めています {percent}%") } else { tf!("Copying… {percent}%", "コピーしています {percent}%") };
        let stop = tr("Cancel", "中止");
        // 数字が増えても、幅を変えない
        let (w, end) = (ui.width(&words.replace(|c: char| c.is_ascii_digit(), "0"), FOOT.digits()) + 10.0, ui.width(stop, PICK));
        let at = place(w + end + EDGE * 2.0 + 12.0, 40.0);
        ui.shadow(rect(at.x, at.y + 4.0, at.w, at.h), 20.0, 14.0, Color(0, 0.5));
        ui.smooth(at, 20.0, PRESSED);
        ui.text(rect(at.x + EDGE, at.y, w, at.h), words, FOOT.digits(), Align::Left, LABEL);
        let link = rect(at.right() - EDGE - end, at.y, end, at.h);
        ui.text(link, stop, PICK, Align::Left, TINT);
        ui.press("stop", link.inset(-10.0, 0.0), stop, |s| {
            if let Some(j) = &s.copying {
                j.progress.stop();
            }
        });
    }
    ui.raise(from);
}

/// メニューの1行。
struct Choice {
    key: &'static str,
    name: &'static str,
    side: String,
    /// 選べないときは `None`。
    does: Option<Box<dyn Fn(&mut State)>>,
}
fn choice(key: &'static str, name: &'static str, side: impl Into<String>, f: impl Fn(&mut State) + 'static) -> Choice {
    Choice { key, name, side: side.into(), does: Some(Box::new(f)) }
}

/// 開いている間は、後ろのものに触れない。外を押すと閉じる。
fn cover(ui: &mut Ui, f: impl Fn(&mut State) + 'static) {
    ui.hits.clear();
    ui.press("off", rect(0.0, 0.0, PANEL.0, PANEL.1), tr("Close", "閉じる"), f).cursor(Cursor::Arrow);
}

fn menu(s: &State, ui: &mut Ui) {
    const ROW: f32 = 44.0;
    let Some(m) = s.menu.clone() else { return };
    let mb = |n: u64| format!("{} MB", n.div_ceil(1_000_000));
    let small = |fits: bool, f: fn(&mut State)| Choice {
        key: "menu small",
        name: tr("Copy, compressed", "縮めてコピー"),
        side: if fits { format!("{} MB", s.config.copy_mb) } else { tr("Too long", "長すぎます").into() },
        does: fits.then(|| Box::new(f) as Box<dyn Fn(&mut State)>),
    };
    let (rows, corner, up) = match m {
        Menu::Copy | Menu::Save => {
            let Some(r) = s.reel.as_ref().filter(|_| s.page == Page::Edit) else { return };
            let at = bars(r.has_voice());
            if m == Menu::Copy {
                let fits = zanzo_pc::share::can_shrink(s.limit(), r.to - r.from);
                let rows = vec![small(fits, |s| work::copy(s, true)), choice("menu copy", tr("Copy as is", "そのままコピー"), mb(r.weight()), |s| work::copy(s, false))];
                (rows, [at.copy.right(), at.copy.y - 8.0], true)
            } else {
                let rows = vec![choice("menu save", tr("Save", "上書き保存"), "", |s| work::save(s, false)), choice("menu new", tr("Save as new clip", "別のクリップとして保存"), "", |s| work::save(s, true))];
                (rows, [at.save.right(), at.save.y - 8.0], true)
            }
        }
        Menu::Clip(id, at) => {
            let Some(c) = s.clips.iter().find(|c| c.id == id) else { return };
            let bytes = c.info.shown_bytes();
            let with = |f: fn(&mut State, Clip)| {
                let c = c.clone();
                move |s: &mut State| f(s, c.clone())
            };
            let mut rows = vec![choice("menu open", tr("Open", "開く"), "", with(work::open_clip))];
            if s.is_big(bytes) {
                let fits = zanzo_pc::share::can_shrink(s.limit(), c.to() - c.from());
                let f = with(|s, c| work::copy_clip(s, c, true));
                rows.push(Choice { does: fits.then(|| Box::new(f) as Box<dyn Fn(&mut State)>), ..small(fits, |_| {}) });
            }
            rows.push(choice("menu copy", if s.is_big(bytes) { tr("Copy as is", "そのままコピー") } else { tr("Copy", "コピー") }, mb(bytes), with(|s, c| work::copy_clip(s, c, false))));
            rows.push(choice("menu facts", tr("Info", "情報"), "", with(work::facts)));
            rows.push(choice("menu name", tr("Rename", "名前を変える"), "", with(|s, c| s.naming = Some(c))));
            rows.push(choice("menu delete", tr("Delete", "消す"), "", with(|s, c| s.deleting = Some(c))));
            (rows, at, false)
        }
    };
    cover(ui, |s| s.menu = None);
    let from = ui.items.len();
    let wide = rows.iter().map(|r| ui.width(r.name, BODY) + if r.side.is_empty() { 0.0 } else { ui.width(&r.side, BODY) + 28.0 }).fold(168.0, f32::max) + 32.0;
    let tall = ROW * rows.len() as f32;
    // 押した所の近くで、パネルからはみ出さない所
    let (x, y) = if up { (corner[0] - wide, corner[1] - tall) } else { (corner[0], corner[1]) };
    let at = rect(x.clamp(8.0, PANEL.0 - wide - 8.0), y.clamp(8.0, PANEL.1 - tall - 8.0), wide, tall);
    ui.shadow(rect(at.x, at.y + 6.0, at.w, at.h), 14.0, 20.0, Color(0, 0.55));
    ui.smooth(at, 14.0, CELL);
    let last = rows.len() - 1;
    for (i, row) in rows.into_iter().enumerate() {
        let r = rect(at.x, at.y + ROW * i as f32, wide, ROW);
        if row.does.is_some() && (ui.hover == Some(row.key) || ui.focus == Some(row.key)) {
            let corner = |on: bool| if on { 14.0 } else { 0.0 };
            ui.corners(r, [corner(i == 0), corner(i == 0), corner(i == last), corner(i == last)], PRESSED);
        }
        if i > 0 {
            ui.fill(rect(r.x, r.y, r.w, 0.5), LINE);
        }
        let inside = r.inset(16.0, 0.0);
        ui.text(inside, row.name, BODY, Align::Left, if row.does.is_some() { LABEL } else { DIM });
        ui.text(inside, row.side, BODY.digits(), Align::Right, GRAY);
        if let Some(f) = row.does {
            ui.press(row.key, r, row.name, move |s| {
                s.menu = None;
                f(s);
            });
        }
    }
    ui.raise(from);
}

/// クリップの情報。
fn facts(s: &State, ui: &mut Ui) {
    const ROW: f32 = 42.0;
    const W: f32 = 440.0;
    let Some(f) = &s.facts else { return };
    let (c, i) = (&f.clip, &f.clip.info);
    let long = c.to() - c.from();
    let codec = if i.format.video_entry.windows(4).any(|w| w == b"hvc1" || w == b"hev1") { "HEVC" } else { "H.264" };
    let (w, h, fps) = (i.format.width, i.format.height, f.fps.round());
    let rate = f.size as f64 * 8.0 / 1e6 / zanzo_core::to_secs(long).max(0.1);
    let sound = match (f.voiced, c.voice()) {
        (false, _) => tr("Game", "ゲーム").to_string(),
        (true, true) => tr("Game and my voice", "ゲームと自分の声").into(),
        (true, false) => tr("Game (my voice is off)", "ゲーム（自分の声は切）").into(),
    };
    let secs = |t: Ticks| format!("{:.0}", zanzo_core::to_secs(t));
    let (before, after) = (secs(f.margin.0), secs(f.margin.1));
    let mut rows = vec![
        (tr("Game", "ゲーム"), if i.format.game.is_empty() { i.game.clone() } else { i.format.game.clone() }),
        (tr("Recorded", "録画した日時"), crate::state::when_text(i.recorded_ms)),
        (tr("Length", "長さ"), clock_text(long, true)),
        (tr("Size", "大きさ"), size_text(f.size)),
        (tr("Video", "映像"), tf!("{w} × {h}, {fps} fps, {codec}, {rate:.0} Mbps", "{w} × {h}・{fps}fps・{codec}・{rate:.0}Mbps")),
        (tr("Sound", "音"), sound),
    ];
    if f.spare > 0 {
        let size = size_text(f.spare);
        rows.push((tr("Can be extended by", "あとから広げられる長さ"), tf!("{before} s before, {after} s after ({size})", "前 {before}秒・後 {after}秒（{size}）")));
    }
    cover(ui, |s| s.facts = None);
    let from = ui.items.len();
    let tall = 52.0 + ROW * rows.len() as f32 + 56.0;
    let at = rect((PANEL.0 - W) / 2.0, (PANEL.1 - tall) / 2.0, W, tall);
    ui.fill(rect(0.0, 0.0, PANEL.0, PANEL.1), Color(0, 0.45));
    ui.shadow(rect(at.x, at.y + 6.0, at.w, at.h), 16.0, 24.0, Color(0, 0.5));
    ui.smooth(at, 16.0, CELL);
    ui.text(rect(at.x + EDGE, at.y + 4.0, W - EDGE * 2.0, 48.0), i.name.clone(), STRONG, Align::Center, LABEL);
    for (n, (name, value)) in rows.into_iter().enumerate() {
        let r = rect(at.x + EDGE, at.y + 52.0 + ROW * n as f32, W - EDGE * 2.0, ROW);
        ui.fill(rect(r.x, r.y, r.w, 0.5), LINE);
        let w = ui.width(name, FOOT) + 16.0;
        ui.text(r, name, FOOT, Align::Left, GRAY);
        ui.text(rect(r.x + w, r.y, r.w - w, r.h), value, FOOT.digits(), Align::Right, LABEL);
    }
    let foot = rect(at.x + EDGE, at.bottom() - 56.0, W - EDGE * 2.0, 56.0);
    ui.fill(rect(foot.x, foot.y, foot.w, 0.5), LINE);
    ui.area("facts body", at, "");
    let path = c.path();
    let words = tr("Show file", "場所を開く");
    let w = ui.width(words, BODY);
    link_at(ui, "show", rect(foot.x, foot.y + 12.0, w, 32.0), words, move |s| work::reveal(s, &path));
    link(ui, "done", foot.right(), foot.y + 28.0, tr("Done", "閉じる"), |s| s.facts = None);
    ui.raise(from);
}

/// 映像の上に浮かぶ札。
fn card(ui: &mut Ui, words: &str, style: Style, most: f32, place: impl Fn(f32, f32) -> Rect, pad: (f32, f32)) {
    let w = ui.width(words, style).min(most);
    let lines = ui.measure.lines(words, style, w + 1.0);
    let at = place(w + 1.0 + pad.0 * 2.0, style.line() * lines as f32 + pad.1 * 2.0);
    ui.shadow(rect(at.x, at.y + 4.0, at.w, at.h), 12.0, 14.0, Color(0, 0.5));
    ui.smooth(at, 12.0_f32.min(at.h / 3.0), PRESSED);
    ui.words(at.inset(pad.0, pad.1), words, style, if lines > 1 { Align::Left } else { Align::Center }, lines, LABEL);
}

/// 重ねている間だけ出る説明。`at` は、説明しているものの場所。
pub fn tip(ui: &mut Ui, at: Rect, words: &str) {
    let from = ui.items.len();
    card(ui, words, FOOT, 360.0, |w, h| {
        let x = (at.x + (at.w - w) / 2.0).clamp(8.0, PANEL.0 - w - 8.0);
        // 上に入らなければ下に出す
        let y = if at.y > h + 12.0 { at.y - h - 8.0 } else { at.bottom() + 8.0 };
        rect(x, y, w, h)
    }, (10.0, 6.0));
    ui.raise(from);
}

fn record_words(f: &Front) -> String {
    let name = &f.name;
    tf!("Record {name}", "{name} を録画する")
}

// ───────── 切り抜き ─────────

const SCREEN: Rect = rect(0.0, TOP, PANEL.0, VIDEO);
/// 映像の下。帯・目盛り・操作の順に、左右をそろえて並べる。
const STRIP: Rect = rect(EDGE, TOP + VIDEO + 16.0, PANEL.0 - EDGE * 2.0, 56.0);
const RULER: Rect = rect(EDGE, STRIP.y + STRIP.h, STRIP.w, 30.0);
const CONTROLS: f32 = RULER.y + RULER.h + 4.0;
/// 押すものの高さ。
const TALL: f32 = 44.0;

/// 一番下の段の置き場所。
struct Bars {
    /// 自分の声を録ったときだけ。
    voice: Option<Rect>,
    copy: Rect,
    save: Rect,
}
/// コピーと保存の、選び方を出す印の幅。
const MORE: f32 = 26.0;

fn bars(has_voice: bool) -> Bars {
    let save = rect(PANEL.0 - EDGE - 140.0, CONTROLS, 140.0, TALL);
    let copy = rect(save.x - 12.0 - TALL - MORE, CONTROLS, TALL + MORE, TALL);
    let voice = has_voice.then(|| rect(copy.x - 12.0 - TALL, CONTROLS, TALL, TALL));
    Bars { voice, copy, save }
}

/// 帯のうち、映像が並ぶ部分。
pub const FILM: Rect = STRIP.inset(KNOB, 0.0);

fn editor(s: &State, ui: &mut Ui) {
    let Some(r) = &s.reel else {
        let words = match s.standing() {
            _ if s.loading => return,
            Some((f, how)) if !how.records() => {
                let words = record_words(f);
                let w = (ui.width(&words, STRONG) + 48.0).clamp(280.0, 600.0);
                filled(ui, "record", rect((PANEL.0 - w) / 2.0, BODY_AT.y + (BODY_AT.h - 52.0) / 2.0, w, 52.0), &words, work::add_game);
                return;
            }
            Some(_) => tr("Recording starts when you go back to the game", "ゲームに戻ると、録画が始まります"),
            None => tr("Nothing recorded yet", "録画はまだありません"),
        };
        return ui.text(BODY_AT, words, BODY, Align::Center, GRAY);
    };
    ui.fill(SCREEN, BLACK);
    match r.player.failed() {
        Some(why) => ui.text(SCREEN, why, BODY, Align::Center, GRAY),
        None => {
            // 縦横比を保って収める
            let (w, h) = (r.media.width.max(1) as f32, r.media.height.max(1) as f32);
            let k = (SCREEN.w / w).min(SCREEN.h / h);
            ui.video = Some(rect(SCREEN.x + (SCREEN.w - w * k) / 2.0, SCREEN.y + (SCREEN.h - h * k) / 2.0, w * k, h * k));
            ui.press("screen", SCREEN, tr("Play or pause", "再生・一時停止"), |s| s.reel.iter_mut().for_each(Reel::toggle));
        }
    }
    strip(r, ui);
    ruler(r, ui);
    // 時刻は左、動かすものは真ん中（左右の空きの真ん中なので、少し左）、残すものは右
    ui.text(rect(EDGE + 2.0, CONTROLS, 110.0, TALL), r.label(r.now(), true), BODY.digits(), Align::Left, GRAY);
    transport(r, ui);
    let at = bars(r.has_voice());
    if let Some(at) = at.voice {
        voice(r, ui, at);
    }
    copy(s, r, ui, at.copy);
    save(s, r, ui, at.save);
}

/// 背景のない印だけのボタン。乗せると下地が出る。
fn plain(ui: &mut Ui, key: &str, at: Rect, name: &str, help: &str, f: impl Fn(&mut State) + 'static) {
    let ink = if ui.is_pressed(key) { PRESSED } else if ui.hover == Some(key) { CELL } else { BG };
    ui.smooth(at, 12.0, ink);
    ui.press(key, at, name, f).help(help);
}

/// 音楽プレーヤーと同じ並び。始まりへ・戻る・再生・進む・終わりへ。その外側に、切る所を決める印。
fn transport(r: &Reel, ui: &mut Ui) {
    const WIDE: f32 = 64.0;
    const GAP: f32 = 12.0;
    let one = TALL + GAP;
    let middle = 430.0;
    let big = rect(middle - WIDE / 2.0, CONTROLS, WIDE, TALL);
    let at = |n: f32| if n < 0.0 { rect(big.x + one * n, CONTROLS, TALL, TALL) } else { rect(big.right() + GAP + one * (n - 1.0), CONTROLS, TALL, TALL) };
    // 左右は、鏡に映した同じ形
    for (n, key, name, help) in [(-2.0, "start", tr("Go to the start", "始まりへ"), tr("Start (Home)", "始まりへ（Home）")), (2.0, "end", tr("Go to the end", "終わりへ"), tr("End (End)", "終わりへ（End）"))] {
        let (at, side) = (at(n), if n > 0.0 { 1.0 } else { -1.0 });
        plain(ui, key, at, name, help, move |s| s.reel.iter_mut().for_each(|r| if side > 0.0 { r.to_end() } else { r.to_start() }));
        let c = [at.x + TALL / 2.0, at.y + TALL / 2.0];
        ui.polygon(c, &[[-7.5 * side, -7.5], [4.5 * side, 0.0], [-7.5 * side, 7.5]], LABEL);
        ui.round(rect(c[0] + 6.5 * side - 1.25, c[1] - 7.5, 2.5, 15.0), 1.0, LABEL);
    }
    // 切る所の印。つまみと同じ色で、同じ端のことだと分かるように
    for (n, key, name, help) in [(-3.0, "from here", tr("Start here", "今の位置を始まりにする"), tr("Start here (I)", "今の位置を始まりにする（I）")), (3.0, "to here", tr("End here", "今の位置を終わりにする"), tr("End here (O)", "今の位置を終わりにする（O）"))] {
        let (at, side) = (at(n), if n > 0.0 { 1.0 } else { -1.0 });
        plain(ui, key, at, name, help, move |s| s.reel.iter_mut().for_each(|r| if side > 0.0 { r.end_here() } else { r.start_here() }));
        let c = [at.x + TALL / 2.0, at.y + TALL / 2.0];
        ui.line(c, &[[-3.5 * side, -8.0], [3.0 * side, -8.0], [3.0 * side, 8.0], [-3.5 * side, 8.0]], 2.4, TINT);
    }
    for (n, key, name) in [(-1.0, "back", tr("Back 10 seconds", "10秒戻る")), (1.0, "ahead", tr("Forward 10 seconds", "10秒進む"))] {
        let (at, side) = (at(n), if n > 0.0 { 1.0 } else { -1.0 });
        plain(ui, key, at, name, name, move |s| s.reel.iter_mut().for_each(|r| r.skip(side as Ticks * 10 * SECOND)));
        let c = [at.x + TALL / 2.0, at.y + TALL / 2.0 + 1.0];
        const R: f32 = 11.0;
        // 上から少し進んだ所を空けて、ぐるりと回る。空いた所に矢じり
        let arc: Vec<[f32; 2]> = (0..=40).map(|i| {
            let (sin, cos) = ((32.0 + i as f32 / 40.0 * 296.0_f32).to_radians()).sin_cos();
            [sin * R * side, -cos * R]
        }).collect();
        ui.line(c, &arc, 1.8, LABEL);
        ui.polygon(c, &[[-1.6 * side, -R - 4.2], [4.6 * side, -R], [-1.6 * side, -R + 4.2]], LABEL);
        ui.text(rect(c[0] - 10.0, c[1] - 7.0, 20.0, 14.0), "10", Style::new(9.5, 700), Align::Center, LABEL);
    }
    let on = r.player.is_playing();
    square(ui, "play", big, if on { tr("Pause", "止める") } else { tr("Play", "再生") }, |s| s.reel.iter_mut().for_each(Reel::toggle)).help(tr("Play or pause (Space)", "再生・一時停止（Space）"));
    let c = [big.x + WIDE / 2.0, big.y + TALL / 2.0];
    if on {
        ui.round(rect(c[0] - 7.5, c[1] - 9.0, 5.0, 18.0), 1.5, LABEL);
        ui.round(rect(c[0] + 2.5, c[1] - 9.0, 5.0, 18.0), 1.5, LABEL);
    } else {
        ui.polygon(c, &[[-6.5, -9.5], [10.0, 0.0], [-6.5, 9.5]], LABEL);
    }
}

/// 重なった2枚の紙。コピーの印。
fn copy_mark(ui: &mut Ui, [x, y]: [f32; 2], size: f32, back: Color, ink: Color) {
    // 後ろの1枚は、前の1枚に隠れて縁だけが見える
    let (w, h, d) = (size * 0.72, size * 0.84, size * 0.26);
    let gap = size * 0.09;
    ui.round(rect(x, y, w, h), size * 0.14, ink);
    ui.round(rect(x + d - gap, y + d - gap, w + gap * 2.0, h + gap * 2.0), size * 0.18, back);
    ui.round(rect(x + d, y + d, w, h), size * 0.14, ink);
}

/// 進み具合を、ボタンの左から塗る。
fn progress(ui: &mut Ui, at: Rect, job: Option<&Job>) {
    if let Some(j) = job {
        ui.clip = Some(rect(at.x, at.y, at.w * j.progress.part(), at.h));
        ui.smooth(at, 12.0, Color(TINT.0, 0.35));
        ui.clip = None;
    }
}

/// 下向きの小さな山形。選び方のメニューを出す。
fn more(ui: &mut Ui, key: &str, at: Rect, name: &str, ink: Color, menu: Menu) {
    let c = [at.x + at.w / 2.0 - 2.0, at.y + at.h / 2.0];
    ui.line(c, &[[-4.0, -2.0], [0.0, 2.0], [4.0, -2.0]], 1.8, ink);
    ui.press(key, at, name, move |s| s.menu = Some(menu.clone())).help(name);
}

/// 保存しないで、選んだ所をコピーする。大きいときは、縮めるかどうかも選べる。
fn copy(s: &State, r: &Reel, ui: &mut Ui, at: Rect) {
    let big = s.is_big(r.weight());
    // 選んだ長さで大きさが変わっても、ボタンは動かさない
    let icon = if big { rect(at.x, at.y, at.w - MORE, at.h) } else { at };
    let mb = s.config.copy_mb;
    let help = if big { tf!("Copy within {mb} MB (Ctrl+C)", "{mb}MBに縮めてコピー（Ctrl+C）") } else { tr("Copy without saving (Ctrl+C)", "保存せずにコピー（Ctrl+C）").into() };
    let ink = if ui.is_pressed("copy") { PRESSED } else { CELL };
    ui.smooth(at, 12.0, ink);
    progress(ui, at, s.copying.as_ref());
    let hit = ui.press("copy", icon, help.clone(), |s| work::copy(s, true)).help(help);
    if big {
        hit.right(|s, d| {
            if d.phase == Phase::Down {
                s.menu = Some(Menu::Copy);
            }
        });
    }
    copy_mark(ui, [icon.x + icon.w / 2.0 - 9.0, at.y + 12.0], 19.0, ink, if s.copying.is_some() { Color(0x9d9da3, 1.0) } else { LABEL });
    if big {
        more(ui, "copy more", rect(icon.right(), at.y, MORE, at.h), tr("Ways to copy", "コピーのしかた"), GRAY, Menu::Copy);
    }
}

/// 自分の声を入れるか。声を録ったときだけ出る。
fn voice(r: &Reel, ui: &mut Ui, at: Rect) {
    let words = if r.voice { tr("My voice: on (V)", "自分の声: 入（V）") } else { tr("My voice: off (V)", "自分の声: 切（V）") };
    square(ui, "voice", at, words, work::toggle_voice).help(words).on(r.voice);
    // 半透明だと、重なった所だけ濃くなる
    let ink = if r.voice { TINT } else { Color(0x9d9da3, 1.0) };
    let o = [at.x - 4.0, at.y - 4.0];
    ui.round(rect(o[0] + 21.5, o[1] + 13.0, 9.0, 16.0), 4.5, ink);
    let cup: Vec<[f32; 2]> = (0..=16).map(|i| (i as f32 / 16.0 * std::f32::consts::PI).sin_cos()).map(|(y, x)| [26.0 - x * 9.0, 25.0 + y * 8.6]).collect();
    ui.line(o, &cup, 2.0, ink);
    ui.line(o, &[[26.0, 34.0], [26.0, 38.5]], 2.0, ink);
    if !r.voice {
        let back = if ui.is_pressed("voice") { PRESSED } else { CELL };
        ui.stroke(o, &[[15.0, 14.0], [37.0, 38.0]], 5.5, false, back);
        ui.line(o, &[[15.0, 14.0], [37.0, 38.0]], 2.0, ink);
    }
}

/// 残す長さを、そのままボタンに書く。
fn save(s: &State, r: &Reel, ui: &mut Ui, at: Rect) {
    let secs = zanzo_core::to_secs(r.to - r.from);
    let words = if let Some(j) = &s.saving {
        let percent = (j.progress.part() * 100.0) as u32;
        // すぐ終わるものに、数字をちらつかせない
        if j.began.elapsed().as_millis() > 300 { tf!("Saving {percent}%", "保存中 {percent}%") } else { tr("Saving…", "保存中…").into() }
    } else if !r.changed() {
        tr("Saved", "保存済み").into()
    } else if secs < 59.95 {
        tf!("Save {secs:.1} s", "{secs:.1}秒を保存")
    } else {
        let long = clock_text(r.to - r.from, false);
        tf!("Save {long}", "{long}を保存")
    };
    if s.saving.is_some() || !r.changed() {
        ui.smooth(at, 12.0, CELL);
        progress(ui, at, s.saving.as_ref());
        return ui.text(at, words, STRONG.digits(), Align::Center, GRAY);
    }
    if !matches!(r.origin, Origin::Saved(_)) {
        filled(ui, "save", at, &words, |s| work::save(s, false)).help("Enter");
        return;
    }
    // 切り直しは、上書きするか、別に残すかを選べる
    let main = rect(at.x, at.y, at.w - MORE, at.h);
    ui.smooth(at, 12.0, TINT);
    ui.text(rect(main.x + 4.0, main.y, main.w, main.h), words, STRONG.digits(), Align::Center, BLACK);
    ui.press("save", main, tr("Save", "保存"), |s| work::save(s, false)).help("Enter");
    more(ui, "save more", rect(main.right(), at.y, MORE, at.h), tr("Ways to save", "保存のしかた"), BLACK, Menu::Save);
}

/// つまみの幅。残す範囲の外側に付けるので、端のコマを隠さない。
const KNOB: f32 = 14.0;
/// 残す範囲の、上下の枠の太さ。
const RAIL: f32 = 3.0;

fn strip(r: &Reel, ui: &mut Ui) {
    let (at, film) = (STRIP, FILM);
    ui.smooth(at, 10.0, WELL);
    let x = |place: f32| film.x + place * film.w;
    let (a, b) = (r.place(r.from), r.place(r.to));
    ui.clip = Some(film);
    let step = r.step();
    for t in r.tile_times() {
        if let Some(p) = r.tile(t) {
            let from = x(r.place(t));
            ui.picture(rect(from, at.y, x(r.place(t + step)) - from, at.h), 0.0, p);
        }
    }
    let (left, right) = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
    for (from, to) in [(0.0, left), (right, 1.0)] {
        if to > from {
            ui.fill(rect(x(from), at.y, (to - from) * film.w, at.h), Color(0, 0.55));
        }
    }
    ui.clip = None;
    let seen = |place: &f32| (-0.0005..=1.0005).contains(place);
    for m in r.marks.iter().map(|m| r.place(*m)).filter(seen) {
        ui.round(rect(x(m) - 3.0, at.y + 7.0, 6.0, 6.0), 3.0, LABEL);
    }
    if right > left {
        for y in [at.y, at.bottom() - RAIL] {
            ui.fill(rect(x(left), y, (right - left) * film.w, RAIL), TINT);
        }
    }
    // コマの境目にそろえると、端からわずかにはみ出すことがある。その分は、端にあることにする
    let shown = |place: f32| (-0.01..=1.01).contains(&place).then(|| place.clamp(0.0, 1.0));
    let middle = at.y + at.h / 2.0;
    let knobs = [(Grab::From, shown(a), -KNOB, 1.0), (Grab::To, shown(b), 0.0, -1.0)];
    for (_, place, side, d) in knobs {
        if let Some(place) = place {
            let k = rect(x(place) + side, at.y, KNOB, at.h);
            ui.corners(k, if d > 0.0 { [8.0, 0.0, 0.0, 8.0] } else { [0.0, 8.0, 8.0, 0.0] }, TINT);
            // 山形の印は、つまみを動かす向き
            ui.line([k.x + KNOB / 2.0, middle], &[[1.8 * d, -6.0], [-1.8 * d, 0.0], [1.8 * d, 6.0]], 2.0, BLACK);
        }
    }
    let trimming = r.pull.filter(|p| matches!(p.grab, Grab::From | Grab::To));
    if let Some(p) = trimming {
        // つかむ前に見ていた所。端が吸い付く
        let ghost = r.place(if p.grab == Grab::From { p.ghost.0 } else { p.ghost.1 });
        if seen(&ghost) {
            ui.fill(rect(x(ghost) - 0.75, at.y, 1.5, at.h), Color(0xffffff, 0.6));
        }
    }
    let now = r.place(r.now());
    if trimming.is_none() && seen(&now) {
        ui.round(rect(x(now) - 1.5, at.y - 3.0, 3.0, at.h + 6.0), 1.5, LABEL);
    }
    if let Some(p) = trimming {
        let (name, t) = if p.grab == Grab::From { (tr("Start", "始まり"), r.from) } else { (tr("End", "終わり"), r.to) };
        let (at, long) = (r.label(t, true), clock_text(r.to - r.from, true));
        let words = tf!("{name} {at}   Length {long}", "{name} {at}　長さ {long}");
        let from = ui.items.len();
        let w = ui.width(&words, BODY.digits()) + 32.0;
        let card = rect((PANEL.0 - w) / 2.0, STRIP.y - 16.0 - 48.0, w, 36.0);
        ui.smooth(card, 18.0, Color(0, 0.65));
        ui.text(card, words, BODY.digits(), Align::Center, LABEL);
        ui.raise(from);
    }
    ui.drag("strip", at, tr("Timeline", "タイムライン"), |s, d| pull(s, Grab::Head, &d, KNOB)).wheel(turn).right(|s, d| pull(s, Grab::Pan, &d, KNOB));
    // 両端は、横へ移るボタン。つまみがそこにあるときは、つまみに譲る
    for (key, way, taken, name) in [("left", -1, knobs[0].1 == Some(0.0), tr("Earlier", "前へ移る")), ("right", 1, knobs[1].1 == Some(1.0), tr("Later", "後ろへ移る"))] {
        if taken {
            continue;
        }
        let k = rect(if way < 0 { at.x } else { film.right() }, at.y, KNOB, at.h);
        let (s, e) = r.span();
        let more = if way < 0 { r.view.0 > s } else { r.view.1 < e };
        let on = more && (ui.hover == Some(key) || ui.is_pressed(key));
        ui.corners(k, if way < 0 { [10.0, 0.0, 0.0, 10.0] } else { [0.0, 10.0, 10.0, 0.0] }, if on { THUMB } else { CELL });
        let d = -1.8 * f32::from(way);
        ui.line([k.x + KNOB / 2.0, middle], &[[d, -5.0], [-d, 0.0], [d, 5.0]], 2.0, if more { LABEL } else { DIM });
        // 細いので、パネルの余白まで受け取る
        let wide = rect(if way < 0 { k.x - 14.0 } else { k.x }, k.y, k.w + 14.0, k.h);
        ui.drag(key, wide, name, move |s, d| pull(s, Grab::Slide(way), &d, 0.0)).cursor(Cursor::Hand).wheel(turn);
    }
    for (grab, place, side, _) in knobs {
        if let Some(place) = place {
            let (key, name) = if grab == Grab::From { ("from", tr("Start", "始まり")) } else { ("to", tr("End", "終わり")) };
            let k = rect(x(place) + side, at.y, KNOB, at.h);
            // 外側だけを広く受け取る。内側は、押した所へ飛ぶほうが自然
            let k = if grab == Grab::From { rect(k.x - 6.0, k.y, k.w + 10.0, k.h) } else { rect(k.x - 4.0, k.y, k.w + 10.0, k.h) };
            let off = FILM.x - k.x;
            ui.drag(key, k, name, move |s, d| pull(s, grab, &d, off)).cursor(Cursor::Sides).right(move |s, d| pull(s, Grab::Pan, &d, off));
        }
    }
}

/// 帯の上の操作。`left` は、受け取る所の左端から見た、帯の始まり。
fn pull(s: &mut State, grab: Grab, d: &Drag, left: f32) {
    let Some(r) = &mut s.reel else { return };
    match d.phase {
        Phase::Down => r.grab(grab, d.x - left, FILM.w),
        Phase::Move => r.pull_to(d.x - left),
        Phase::Up => {
            r.pull_to(d.x - left);
            r.release();
        }
    }
}

/// 帯の上でホイールを回す。縦は拡大、横（と Shift）は横送り。
fn turn(s: &mut State, w: Wheel) {
    let Some(r) = &mut s.reel else { return };
    if w.dy.abs() > w.dx.abs() {
        r.zoom(w.x - KNOB, FILM.w, 1.5_f32.powf(-w.dy / 40.0));
    } else {
        r.pan(-w.dx / FILM.w * 2.5);
    }
}

/// 帯の下の目盛り。引くと横に送れる。
fn ruler(r: &Reel, ui: &mut Ui) {
    let words = if r.shows_all() { tr("Selection", "範囲を拡大") } else { tr("Show all", "全体を見る") };
    let w = ui.width(words, FOOT);
    let button = rect(RULER.right() - w, RULER.y + 5.0, w, 26.0);
    // 目盛りの間隔と、その間を何等分するか
    const STEPS: [(Ticks, Ticks); 12] = [(1, 5), (2, 2), (5, 5), (10, 5), (20, 4), (50, 5), (100, 5), (300, 3), (600, 6), (1200, 4), (3000, 5), (6000, 5)];
    let (a, b) = r.view;
    let px = f64::from(FILM.w) / (b - a).max(1) as f64;
    let (step, parts) = STEPS.into_iter().map(|(s, n)| (s * SECOND / 10, n)).find(|s| s.0 as f64 * px >= 84.0).unwrap_or((1200 * SECOND, 4));
    let (small, zero) = (step / parts, r.zero());
    let first = (a - zero).div_euclid(small) + i64::from((a - zero).rem_euclid(small) > 0);
    for n in (first..).take_while(|n| zero + n * small <= b) {
        let t = zero + n * small;
        let x = FILM.x + ((t - a) as f64 * px) as f32;
        let big = n % parts == 0;
        ui.fill(rect(x - 0.5, RULER.y + 5.0, 1.0, if big { 5.0 } else { 3.0 }), if big { GRAY } else { DIM });
        if big {
            let words = if step < SECOND { ruler_text(t - zero) } else { clock_text(t - zero, false) };
            let w = ui.width(&words, CLOCK) + 2.0;
            let at = rect((x - w / 2.0).max(FILM.x), RULER.y + 11.0, w, 14.0);
            if at.right() < button.x - 12.0 {
                ui.text(at, words, CLOCK, Align::Center, GRAY);
            }
        }
    }
    ui.drag("ruler", RULER, tr("Scroll the timeline", "横に送る"), |s, d| pull(s, Grab::Pan, &d, KNOB)).wheel(turn).cursor(Cursor::Sides);
    let ink = if ui.is_pressed("flip") { Color(TINT.0, 0.5) } else { TINT };
    ui.text(button, words, FOOT, Align::Left, ink);
    ui.press("flip", button.inset(-6.0, 0.0), words, |s| s.reel.iter_mut().for_each(Reel::flip)).help("F");
}
/// `-0:07.3`
fn ruler_text(t: Ticks) -> String {
    let n = (t.abs() + SECOND / 20) * 10 / SECOND;
    format!("{}{}:{:02}.{}", if t < 0 && n > 0 { "-" } else { "" }, n / 600, n / 10 % 60, n % 10)
}

// ───────── 送れる所 ─────────

/// 右端の細い棒。動かしている間と、右端に寄せたときだけ出る。
fn scrollbar(ui: &mut Ui, at: Rect, s: crate::scene::Scroll, set: impl Fn(&mut State) -> &mut crate::scene::Scroll + 'static) {
    if s.most() <= 0.0 {
        return;
    }
    let lane = rect(PANEL.0 - 14.0, at.y, 14.0, at.h);
    let near = ui.hover == Some("scroll") || ui.is_pressed("scroll");
    let shown = near || ui.clock - s.moved < 0.9;
    let long = (at.h * s.seen / s.full).max(36.0);
    let room = at.h - long - 8.0;
    if shown {
        let w = if near { 6.0 } else { 4.0 };
        ui.round(rect(lane.right() - w - 4.0, at.y + 4.0 + room * (s.at / s.most()), w, long), w / 2.0, Color(0xffffff, 0.35));
    }
    ui.drag("scroll", lane, "", move |state, d| {
        let s = set(state);
        let (y, top) = (d.y - 4.0, room * (s.at / s.most().max(1.0)));
        if d.phase == Phase::Down {
            // 棒をつかんだら、触れただけでは動かさない。外を押したら、真ん中をそこへ
            s.grip = if (top..top + long).contains(&y) { y - top } else { long / 2.0 };
        }
        s.jump((y - s.grip) / room.max(1.0) * s.most());
    }).cursor(Cursor::Arrow);
}

// ───────── 一覧 ─────────

/// 3列。左右は、見出しや他のページと同じ線にそろえる。大きさは隙間を含む。
const TILE: (f32, f32) = ((PANEL.0 - EDGE * 2.0 + GAP) / 3.0, (PANEL.0 - EDGE * 2.0 - GAP * 2.0) / 3.0 * 9.0 / 16.0 + GAP);
/// 絵どうしの隙間。
const GAP: f32 = 12.0;
const DAY: f32 = 44.0;

fn library(s: &mut State, ui: &mut Ui) {
    let y = TOP + importer(s, ui);
    let at = rect(0.0, y, PANEL.0, PANEL.1 - y);
    if s.clips.is_empty() {
        let key = zanzo_pc::key_label(&s.config.keys.save_last);
        let words = match key.is_empty() {
            _ if s.listing => return,
            true => tr("No clips yet", "クリップはまだありません").into(),
            false => tf!("Press {key} in a game to save a clip. They appear here.", "ゲーム中に {key} を押すとクリップが保存され、ここに並びます"),
        };
        return ui.text(at, words, BODY, Align::Center, GRAY);
    }
    let height = |n: usize| DAY + n.div_ceil(3) as f32 * TILE.1;
    s.library.fit(s.days.iter().map(|d| height(d.count)).sum::<f32>() + GAP, at.h);
    let scroll = s.library;
    ui.area("list", at, "").wheel(|s, w| s.library.by(-w.dy * 2.5));
    ui.clip = Some(at);
    let mut y = at.y - scroll.at;
    let mut seen: Option<(usize, usize)> = None;
    for d in &s.days {
        let tall = height(d.count);
        if y < at.bottom() && y + tall > at.y {
            ui.text(rect(EDGE, y, 600.0, DAY), &*d.name, STRONG, Align::Left, LABEL);
            for i in 0..d.count {
                let r = rect(EDGE + (i % 3) as f32 * TILE.0, y + DAY + (i / 3) as f32 * TILE.1, TILE.0 - GAP, TILE.1 - GAP);
                // キーで次へ進めるよう、すぐ外の1段も並べておく
                if r.inset(0.0, -TILE.1).cross(&at).is_empty() {
                    continue;
                }
                let n = d.first + i;
                seen = Some((seen.map_or(n, |x| x.0), n + 1));
                tile(s, &s.clips[n], ui, r);
            }
        }
        y += tall;
    }
    ui.clip = None;
    s.visible = seen.map_or(0..0, |(a, b)| a..b);
    scrollbar(ui, at, scroll, |s| &mut s.library);
}

/// 使った高さを返す。
fn importer(s: &State, ui: &mut Ui) -> f32 {
    let t = &s.import.tally;
    let (done, found, size) = (t.done, t.found, size_text(t.bytes));
    if !s.import.running && found == 0 {
        return 0.0;
    }
    let at = rect(EDGE, TOP + 4.0, PANEL.0 - EDGE * 2.0, 46.0);
    ui.smooth(at, 10.0, CELL);
    let words = at.inset(EDGE, 0.0);
    if s.import.running {
        ui.text(words, tr("Importing from Steam", "Steam から取り込んでいます"), BODY, Align::Left, LABEL);
        ui.text(words, format!("{done} / {found}"), BODY, Align::Right, GRAY);
    } else {
        ui.text(words, tf!("{found} clips from Steam, {size}", "Steam のクリップ {found}本、{size}"), BODY, Align::Left, LABEL);
        link(ui, "import", words.right(), at.y + at.h / 2.0, tr("Import", "取り込む"), work::import);
    }
    58.0
}

fn tile(s: &State, c: &Clip, ui: &mut Ui, at: Rect) {
    let (key, copy) = (format!("clip {}", c.id), format!("copy {}", c.id));
    match s.covers.get(&c.id).and_then(Option::as_ref) {
        Some(p) => ui.picture(at, 12.0, p),
        None => ui.round(at, 12.0, CELL),
    }
    let long = clock_text(c.to() - c.from(), false);
    let w = ui.width(&long, PICK.digits()) + 10.0;
    let tag = rect(at.right() - 6.0 - w, at.bottom() - 26.0, w, 20.0);
    ui.round(tag, 4.0, Color(0, 0.45));
    ui.text(tag, long, PICK.digits(), Align::Center, LABEL);
    let id = c.id.clone();
    let right = |id: String, at: Rect| move |s: &mut State, d: Drag| {
        if d.phase == Phase::Down {
            s.menu = Some(Menu::Clip(id.clone(), [at.x + d.x, at.y + d.y]));
        }
    };
    // 送って一部が隠れていると、触れる所の左上は絵の左上と違う
    let seen = ui.clip.map_or(at, |c| c.cross(&at));
    ui.press(key.clone(), at, c.info.name.clone(), move |s| {
        if let Some(c) = s.clips.iter().find(|c| c.id == id).cloned() {
            work::open_clip(s, c);
        }
    }).right(right(c.id.clone(), seen));
    // 乗せたときだけ出る。開かずに、そのままコピーできる
    let on = |k: Option<&str>| k.is_some_and(|k| k == key || k == copy);
    if on(ui.hover) || on(ui.focus) {
        let (r, one) = (rect(at.right() - 38.0, at.y + 6.0, 32.0, 32.0), c.clone());
        square(ui, &copy, r, tr("Copy", "コピー"), move |s| work::copy_clip(s, one.clone(), true)).help(tr("Copy", "コピー")).right(right(c.id.clone(), r));
        let back = if ui.is_pressed(&copy) { PRESSED } else { CELL };
        copy_mark(ui, [r.x + 9.0, r.y + 8.0], 14.0, back, LABEL);
    }
}

// ───────── 設定 ─────────

/// 1行の右側。
enum Side {
    /// 選択肢と、今の値。
    Pick(&'static [(u32, &'static str)], u32, fn(&mut Config, u32)),
    Flip(bool, fn(&mut Config, bool)),
    /// 押すと進む行。
    More(String, Color, std::rc::Rc<dyn Fn(&mut State)>),
    Link(&'static str, std::rc::Rc<dyn Fn(&mut State)>),
}
struct Row {
    key: String,
    name: String,
    side: Side,
}
struct Group {
    name: &'static str,
    about: Option<&'static str>,
    rows: Vec<Row>,
}

const WIDE: f32 = 680.0;

fn settings(s: &mut State, ui: &mut Ui) {
    const TALL: f32 = 46.0;
    let groups = groups(s);
    let x = (PANEL.0 - WIDE) / 2.0;
    let mut y = TOP + 14.0 - s.settings.at;
    ui.area("list", BODY_AT, "").wheel(|s, w| s.settings.by(-w.dy * 2.5));
    ui.clip = Some(BODY_AT);
    for g in groups {
        ui.text(rect(x + EDGE, y, WIDE, FOOT.line()), g.name, FOOT, Align::Left, GRAY);
        y += FOOT.line() + 8.0;
        let n = g.rows.len();
        if n > 0 {
            let all = rect(x, y, WIDE, TALL * n as f32 + (n - 1) as f32);
            ui.smooth(all, 10.0, CELL);
            for (i, row) in g.rows.into_iter().enumerate() {
                if i > 0 {
                    ui.fill(rect(x + EDGE, y, WIDE - EDGE, 1.0), LINE);
                    y += 1.0;
                }
                cell(ui, rect(x, y, WIDE, TALL), row, (i == 0, i + 1 == n));
                y += TALL;
            }
        }
        if let Some(about) = g.about {
            let w = WIDE - EDGE * 2.0;
            let lines = ui.measure.lines(about, FOOT, w);
            let h = FOOT.line() * lines as f32;
            ui.words(rect(x + EDGE, y + 8.0, w, h), about, FOOT, Align::Left, lines, GRAY);
            y += 8.0 + h;
        }
        y += 26.0;
    }
    ui.clip = None;
    let full = y + s.settings.at - TOP + 6.0;
    s.settings.fit(full, BODY_AT.h);
    scrollbar(ui, BODY_AT, s.settings, |s| &mut s.settings);
}

fn cell(ui: &mut Ui, at: Rect, row: Row, (first, last): (bool, bool)) {
    let Row { key, name, side } = row;
    let inner = at.inset(EDGE, 0.0);
    let middle = at.y + at.h / 2.0;
    let mut right = inner.right();
    match side {
        Side::Pick(items, now, set) => {
            let all: Vec<_> = items.iter().map(|&(v, n)| (n, v == now)).collect();
            // 設定ファイルで独自の値にしてあれば、その値を見せる
            if all.iter().any(|x| x.1) {
                right -= 320.0;
                segmented(ui, &key, rect(right, middle - 15.0, 320.0, 30.0), &all, move |s, i| {
                    set(&mut s.draft, items[i].0);
                    work::apply(s);
                });
            } else {
                right -= 100.0;
                ui.text(rect(right, at.y, 100.0, at.h), now.to_string(), BODY, Align::Right, GRAY);
            }
        }
        Side::Flip(on, set) => {
            right -= 51.0;
            let r = rect(right, middle - 15.5, 51.0, 31.0);
            let x = ui.glide(&key, if on { 22.0 } else { 2.0 });
            ui.round(r, 15.5, if on { TINT } else { PRESSED });
            ui.round(rect(r.x + x, r.y + 2.0, 27.0, 27.0), 13.5, LABEL);
            ui.press(key, r, name.clone(), move |s| {
                set(&mut s.draft, !on);
                work::apply(s);
            }).on(on);
        }
        Side::More(now, ink, f) => {
            if ui.is_pressed(&key) {
                let (a, b) = (if first { 10.0 } else { 0.0 }, if last { 10.0 } else { 0.0 });
                ui.corners(at, [a, a, b, b], PRESSED);
            }
            right -= 6.5;
            chevron(ui, [right, middle - 5.0], (5.0, 5.0), 1.8, DIM);
            let w = ui.width(&now, BODY).min(420.0);
            right -= 14.0 + w;
            ui.text(rect(right, at.y, w, at.h), now, BODY, Align::Right, ink);
            ui.press(key, at, name.clone(), move |s| f(s));
        }
        Side::Link(words, f) => right = link(ui, &key, right, middle, words, move |s| f(s)),
    }
    ui.text(rect(inner.x, at.y, right - EDGE - inner.x, at.h), name, BODY, Align::Left, LABEL);
}

fn groups(s: &State) -> Vec<Group> {
    use std::rc::Rc;
    let c = &s.draft;
    let row = |key: &str, name: &str, side: Side| Row { key: key.into(), name: name.into(), side };
    let pick = |key: &str, name: &str, items: &'static [(u32, &'static str)], now: u32, set: fn(&mut Config, u32)| row(key, name, Side::Pick(items, now, set));
    let flip = |key: &str, name: &str, on: bool, set: fn(&mut Config, bool)| row(key, name, Side::Flip(on, set));
    let key = |action: Action, name: &str| {
        let now = zanzo_pc::key_label(c.keys.get(action));
        let (words, ink) = match s.capturing == Some(action) {
            true => (match action {
                // 画面を開くキーだけは、なしにできない
                Action::Open => tr("Press a key…", "キーを押してください…"),
                _ => tr("Press a key, or Backspace for none", "キーを押してください（Backspace でなし）"),
            }.into(), TINT),
            false if now.is_empty() => (tr("Off", "なし").into(), GRAY),
            false => (now, GRAY),
        };
        row(&format!("{action:?}"), name, Side::More(words, ink, Rc::new(move |s| work::begin_capture(s, action))))
    };
    let l = usize::from(zanzo_core::lang::japanese());
    let mut games = vec![flip("auto", tr("Record games automatically", "ゲームを自動で録る"), c.auto_games, |c, on| c.auto_games = on)];
    // 前面にあるもの。利用者が決めたものは、下に並ぶ
    match s.standing() {
        Some((f, Standing::Auto)) => games.push(row("front", &f.name, Side::Link(tr("Don’t record", "録らない"), Rc::new(work::refuse_game)))),
        Some((f, Standing::Unknown)) => games.push(row("front", &f.name, Side::Link(tr("Record", "録画する"), Rc::new(work::add_game)))),
        _ => {}
    }
    games.extend(c.games.iter().map(|g| {
        let (words, exe) = (if g.record { tr("Remove", "外す") } else { tr("Record again", "また録る") }, g.exe.clone());
        row(&format!("game {exe}"), &g.name, Side::Link(words, Rc::new(move |s| work::forget_game(s, &exe))))
    }));
    let mut recording = vec![
        pick("keep", tr("Replay length", "さかのぼれる長さ"), MINUTES[l], c.keep_minutes, |c, v| c.keep_minutes = v),
        pick("quality", tr("Quality", "画質"), QUALITY[l], c.video.quality, |c, v| c.video.quality = v),
        pick("size", tr("Resolution", "解像度"), &[(720, "720p"), (1080, "1080p"), (1440, "1440p")], c.video.height, |c, v| c.video.height = v),
        pick("fps", tr("Frame rate", "フレームレート"), &[(30, "30"), (60, "60"), (120, "120")], c.video.fps, |c, v| c.video.fps = v),
        pick("codec", tr("Format", "形式"), &[(0, "H.264"), (1, "HEVC")], u32::from(c.video.codec == Codec::Hevc), |c, v| c.video.codec = if v == 1 { Codec::Hevc } else { Codec::H264 }),
        pick("sound", tr("Sound", "音"), SOUND[l], if c.audio.enabled { 1 + u32::from(!c.audio.only_game) } else { 0 }, |c, v| {
            c.audio.enabled = v > 0;
            // 切るときは、ゲームだけかどうかを変えない
            if v > 0 {
                c.audio.only_game = v == 1;
            }
        }),
    ];
    // 音を録らないなら、マイクも録らない
    if c.audio.enabled {
        recording.push(flip("mic", tr("Microphone", "マイク"), c.audio.mic, |c, on| c.audio.mic = on));
    }
    vec![
        Group {
            name: tr("Recording", "録画"),
            about: Some(tr("The microphone is kept apart, so each clip can have your voice or not. Changes start a new recording when you go back to the game.", "マイクは別に録り、自分の声を入れるかはクリップごとに選べます。ここを変えると、ゲームに戻ったときに録画を始め直します。")),
            rows: recording,
        },
        Group {
            name: tr("Games", "録画するゲーム"),
            about: Some(tr("Finds Steam, Epic and Riot games. To add another, open this page from inside the game.", "Steam・Epic・Riot のゲームを見つけます。他は、そのゲームの中でこの画面を開くと、ここから加えられます。")),
            rows: games,
        },
        Group {
            name: tr("Keys", "キー"),
            about: None,
            rows: vec![
                key(Action::Save, tr("Save a clip in a game", "ゲーム中にクリップを保存")),
                // 欲しい人だけのもの。しおりのキーは、設定ファイルでだけ決められる
                key(Action::Copy, tr("Copy a clip in a game", "ゲーム中にクリップをコピー")),
                key(Action::Open, tr("Open Zanzo", "Zanzo を開く")),
            ],
        },
        Group {
            name: tr("Clips", "クリップ"),
            about: Some(tr("Discord takes 20 MB, or 50 MB with Nitro Basic. Longer copies are made smaller to fit.", "Discord は無料で 20 MB、Nitro Basic で 50 MB まで。超える長さは、収まるように小さくしてコピーします。")),
            rows: vec![
                pick("length", tr("Clip length", "保存キーで残す長さ"), SECONDS[l], c.last_seconds, |c, v| c.last_seconds = v),
                pick("extra", tr("Extra at each end", "前後の余白"), SPARE[l], c.margin_seconds, |c, v| c.margin_seconds = v),
                pick("limit", tr("Copy size limit", "コピーの大きさの上限"), LIMIT[l], c.copy_mb, |c, v| c.copy_mb = v),
                pick("volume", tr("Sound when saved", "保存したときの音"), VOLUME[l], c.overlay.volume, |c, v| c.overlay.volume = v),
                row("folder", tr("Folder", "保存先"), Side::More(c.clips.display().to_string(), GRAY, Rc::new(work::pick_folder))),
            ],
        },
        Group {
            name: "Zanzo",
            about: None,
            rows: vec![pick("language", "Language / 言語", AUTO[l], c.language as u32, |c, v| c.language = [Language::Auto, Language::En, Language::Ja][v as usize])],
        },
    ]
}

type Choices = [&'static [(u32, &'static str)]; 2];
const MINUTES: Choices = [&[(5, "5 min"), (15, "15 min"), (30, "30 min"), (60, "1 h")], &[(5, "5分"), (15, "15分"), (30, "30分"), (60, "1時間")]];
const SECONDS: Choices = [&[(15, "15 s"), (30, "30 s"), (60, "1 min"), (120, "2 min")], &[(15, "15秒"), (30, "30秒"), (60, "1分"), (120, "2分")]];
const SOUND: Choices = [&[(0, "Off"), (1, "Game only"), (2, "Everything")], &[(0, "なし"), (1, "ゲームだけ"), (2, "すべて")]];
const QUALITY: Choices = [&[(28, "Smaller"), (24, "Standard"), (20, "Better")], &[(28, "軽い"), (24, "標準"), (20, "きれい")]];
const SPARE: Choices = [&[(0, "Off"), (5, "5 s"), (10, "10 s"), (30, "30 s")], &[(0, "なし"), (5, "5秒"), (10, "10秒"), (30, "30秒")]];
/// Discord の、無料・Nitro Basic・Nitro の上限。
const LIMIT: Choices = [&[(20, "20 MB"), (50, "50 MB"), (500, "500 MB"), (0, "None")], &[(20, "20 MB"), (50, "50 MB"), (500, "500 MB"), (0, "なし")]];
const VOLUME: Choices = [&[(0, "Off"), (20, "Low"), (35, "Medium"), (70, "High")], &[(0, "なし"), (20, "小"), (35, "中"), (70, "大")]];
const AUTO: Choices = [&[(0, "Auto"), (1, "English"), (2, "日本語")], &[(0, "自動"), (1, "English"), (2, "日本語")]];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Does, Measure, Motion};
    use zanzo_core::SECOND as S;
    use zanzo_core::media::{Media, Sample, Track};
    use zanzo_core::ring::Format;
    use std::sync::atomic::Ordering::Relaxed;

    /// 字の幅の、おおよその値。
    struct Rough;
    impl Measure for Rough {
        fn width(&self, words: &str, style: Style) -> f32 {
            words.chars().map(|c| if c.is_ascii() { 0.55 } else { 1.0 }).sum::<f32>() * style.size
        }
        fn lines(&self, words: &str, style: Style, width: f32) -> u32 {
            (self.width(words, style) / width).ceil().max(1.0) as u32
        }
    }

    /// 60fps で100秒の録画。
    fn state() -> State {
        let each = S / 60;
        let sample = |n: i64| Sample { source: 0, offset: 0, size: 100, pts: n * each, dts: n * each, duration: each, key: n % 60 == 0 };
        let video = Track { samples: (0..6000).map(sample).collect(), entry: vec![0; 16], timescale: 90_000 };
        let m = Media { sources: vec![std::sync::Arc::new(vec![0u8; 200])], video, width: 1920, height: 1080, end: 6000 * each, ..Default::default() };
        let mut s = State::new(Config::default());
        s.reel = Some(Reel::new(Origin::Live, m, Format::default(), vec![95 * S], 30 * S, true).unwrap());
        s
    }
    fn hits(s: &mut State) -> Vec<Hit> {
        let mut m = Motion::default();
        let mut ui = Ui::new(&Rough, &mut m, 0.0);
        view(s, &mut ui);
        ui.hits
    }
    fn find(s: &mut State, key: &str) -> Hit {
        hits(s).into_iter().find(|h| h.key == key).unwrap_or_else(|| panic!("no {key}"))
    }
    fn press(s: &mut State, key: &str) {
        let Does::Press(f) = find(s, key).does else { panic!("{key}") };
        f(s);
    }
    /// 帯の `x` から `by` だけ引く。
    fn pull(s: &mut State, key: &str, x: f32, by: f32) {
        let h = find(s, key);
        let Does::Drag(f) = h.does else { panic!("{key}") };
        for (phase, d) in [(Phase::Down, 0.0), (Phase::Move, by / 2.0), (Phase::Move, by), (Phase::Up, by)] {
            f(s, Drag { phase, x: x + d, y: 26.0 });
        }
    }

    #[test]
    fn every_page_stays_inside_the_panel_and_nothing_overlaps() {
        let mut s = state();
        for page in [Page::Edit, Page::Library, Page::Settings] {
            s.page = page;
            let all = hits(&mut s);
            // 帯のつまみ、一覧の下地、送る棒は、重なるのが正しい
            let solid: Vec<_> = all.iter().filter(|h| matches!(h.does, Does::Press(_)) && !h.at.is_empty()).collect();
            for (i, a) in solid.iter().enumerate() {
                assert!(a.at.x >= 0.0 && a.at.right() <= PANEL.0 && a.at.y >= 0.0 && a.at.bottom() <= PANEL.1, "{} {:?}", a.key, a.at);
                assert!(!a.name.is_empty(), "{}", a.key);
                for b in &solid[i + 1..] {
                    assert!(a.at.cross(&b.at).is_empty(), "{} / {}", a.key, b.key);
                }
            }
            let mut keys: Vec<_> = all.iter().map(|h| &h.key).collect();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), all.len(), "同じ名札が2つある");
        }
    }

    fn reel(s: &mut State) -> &mut Reel {
        s.reel.as_mut().unwrap()
    }
    /// 見える範囲が落ち着くまで進める。
    fn settle(s: &mut State) {
        let mut n = 0;
        while reel(s).glide(f64::from(n) / 60.0) {
            n += 1;
            assert!(n < 300, "止まらない");
        }
    }
    fn spin(s: &mut State, x: f32, dy: f32) {
        find(s, "strip").wheel.unwrap()(s, Wheel { x, dx: 0.0, dy });
        settle(s);
    }

    #[test]
    fn the_strip_trims_and_seeks() {
        let mut s = state();
        let (from, to) = (reel(&mut s).from, reel(&mut s).to);
        assert_eq!((from, to), (reel(&mut s).span().1 - 30 * S, reel(&mut s).span().1));
        let frame = S / 60;
        // 触れただけでは動かない
        pull(&mut s, "from", 10.0, 0.0);
        assert_eq!(reel(&mut s).from, from);
        let per = (reel(&mut s).view.1 - reel(&mut s).view.0) as f64 / f64::from(FILM.w);
        pull(&mut s, "from", 10.0, 50.0);
        let r = reel(&mut s);
        assert!((r.from - from - (per * 50.0) as i64).abs() <= frame && r.to == to && r.pull.is_none());
        // コマの境目にそろう
        assert_eq!(r.from % frame, 0);
        // 帯の途中を押すと、範囲は変えずに位置だけが動く
        let (a, b) = (r.from, r.to);
        pull(&mut s, "strip", KNOB + FILM.w / 2.0, 30.0);
        let r = reel(&mut s);
        assert_eq!((r.from, r.to), (a, b));
        assert!((r.now() - r.at(0.5 + 30.0 / FILM.w)).abs() < S / 50);
        // 終わりのつまみは、見ているコマの終わりに吸い付く
        reel(&mut s).seek(90 * S + S / 200);
        let x = reel(&mut s).place(90 * S) - reel(&mut s).place(to);
        pull(&mut s, "to", 6.0, x * FILM.w + 3.0);
        let r = reel(&mut s);
        assert_eq!(r.to, r.media.frame_at(90 * S + S / 200).unwrap().1);
    }

    #[test]
    fn the_wheel_zooms_around_what_is_under_it() {
        let mut s = state();
        let r = reel(&mut s);
        let (from, x) = (r.from, r.place(r.from) * FILM.w);
        // つまみの上で回すと、つまみは動かない
        for _ in 0..30 {
            spin(&mut s, KNOB + x - 6.0, 40.0);
            assert!((reel(&mut s).place(from) * FILM.w - x).abs() < 0.5);
        }
        assert_eq!(reel(&mut s).view.1 - reel(&mut s).view.0, S);
        // 1秒の幅では、細かい絵を並べる
        assert_eq!(reel(&mut s).step(), S / 10);
        for _ in 0..30 {
            spin(&mut s, 300.0, -40.0);
        }
        assert!(reel(&mut s).shows_all());
        press(&mut s, "flip");
        settle(&mut s);
        let r = reel(&mut s);
        assert!(!r.shows_all() && r.view.0 < r.from && r.view.1 >= r.to);
        // 横に送っても、長さは変わらない
        let (a, b) = r.view;
        pull(&mut s, "ruler", 400.0, 200.0);
        let r = reel(&mut s);
        assert!(r.view.0 < a && r.view.1 - r.view.0 == b - a && r.pull.is_none());
    }

    #[test]
    fn pushing_a_handle_against_the_edge_widens_the_view() {
        let mut s = state();
        let r = reel(&mut s);
        let x = r.place(r.from) * FILM.w;
        for _ in 0..4 {
            spin(&mut s, KNOB + x - 6.0, 40.0);
        }
        let (view, to) = (reel(&mut s).view, reel(&mut s).to);
        let r = reel(&mut s);
        r.grab(Grab::From, x, FILM.w);
        r.pull_to(-60.0);
        // 動かさなくても、押し付けている間は広がり続ける
        let clock = |n: i32| f64::from(n) / 60.0;
        assert!((0..40).all(|n| r.glide(clock(n)) || r.view.0 == 0));
        assert!(r.view.0 < view.0 && r.view.1 == view.1);
        assert!((r.from - r.view.0).abs() <= S / 60 && r.to == to);
        assert!((0..400).any(|n| !r.glide(clock(n))));
        assert_eq!((r.from, r.view.0), (0, 0));
        // つかんだまま戻して、拡大できる
        r.pull_to(300.0);
        let at = r.from;
        r.zoom(0.0, FILM.w, 0.5);
        settle(&mut s);
        let r = reel(&mut s);
        assert!((r.place(at) * FILM.w - 300.0).abs() < 2.0);
        r.release();
        assert!((r.from - at).abs() <= S / 60 && r.pull.is_none());
    }

    #[test]
    fn pictures_are_made_for_where_the_view_is_going() {
        let mut s = state();
        let r = reel(&mut s);
        let finish = |r: &mut Reel| {
            let m = r.next_tiles().unwrap();
            for k in &m.left {
                r.set_tile(&m, Some((*k, None)));
            }
            r.set_tile(&m, None);
            m.left
        };
        // 開いたらすぐ、見えている分。作っている間は、次を頼まない
        let seen = r.tile_times().count();
        let first = r.next_tiles().unwrap();
        assert_eq!(first.left.len(), seen);
        assert!(r.next_tiles().is_none() && !first.stop.load(Relaxed));
        // 拡大し始めたら、動き終わる前に、行き先の分へ移る。前の分は、もう要らない
        r.zoom(400.0, FILM.w, 0.1);
        assert!(r.view != r.aim() && r.next_tiles().is_none() && first.stop.load(Relaxed));
        r.set_tile(&first, None);
        let (a, b) = r.aim();
        let next = finish(r);
        assert!(next.iter().all(|k| (a - S..b + S).contains(&k.at)) && next.len() >= 9);
        // 見えている分ができたら、両隣。それで終わり
        let beside = finish(r);
        assert!(beside.iter().any(|k| k.at < a) && beside.iter().any(|k| k.at > b) && beside.iter().all(|k| !next.contains(k)));
        assert!(r.next_tiles().is_none());
        // 遅れて届いた、前の頼みの分は使わない
        r.zoom(0.0, FILM.w, 1000.0);
        let now = r.next_tiles().unwrap();
        r.set_tile(&first, None);
        assert!(r.next_tiles().is_none() && !now.stop.load(Relaxed));
        // 閉じたら、やめさせる
        s.reel = None;
        assert!(now.stop.load(Relaxed));
    }

    #[test]
    fn long_span_stays_within_tile_limit_and_stale_batch_stops() {
        let mut s = state();
        let day = 24 * 3600 * S;
        let video = Track {
            samples: (0..2).map(|n| Sample { source: 0, offset: 0, size: 1, pts: n * day, dts: n * day, duration: S / 60, key: true }).collect(),
            timescale: 90_000,
            ..Default::default()
        };
        let m = Media { sources: vec![std::sync::Arc::new(vec![0u8; 1])], video, width: 1920, height: 1080, start: 0, end: day + S, ..Default::default() };
        let mut r = Reel::new(Origin::Live, m, Format { width: 1920, height: 1080, ..Default::default() }, Vec::new(), day, false).unwrap();
        r.flip();
        r.glide(1.0);
        let wide = r.next_tiles().unwrap();
        assert!(wide.left.len() <= 11, "{}", wide.left.len());
        // ほとんど重ならない範囲へ飛んだら、残りを待たずに止める
        let r = reel(&mut s);
        r.zoom(0.0, FILM.w, 0.2);
        r.glide(1.0);
        r.to_start();
        let first = r.next_tiles().unwrap();
        r.pan(0.9);
        assert!(r.next_tiles().is_none() && first.stop.load(Relaxed));
    }

    #[test]
    fn the_ends_move_the_view() {
        let mut s = state();
        for _ in 0..5 {
            spin(&mut s, KNOB + FILM.w * 0.4, 40.0);
        }
        let view = reel(&mut s).view;
        let (len, chosen) = (view.1 - view.0, (reel(&mut s).from, reel(&mut s).to));
        // 1回押すと、見えている長さの半分だけ動く
        pull(&mut s, "right", 20.0, 0.0);
        settle(&mut s);
        assert_eq!(reel(&mut s).view, (view.0 + len / 2, view.1 + len / 2));
        pull(&mut s, "left", 5.0, 0.0);
        settle(&mut s);
        assert_eq!(reel(&mut s).view, view);
        // 押し続けると、端まで流れる
        let r = reel(&mut s);
        r.grab(Grab::Slide(-1), 0.0, FILM.w);
        assert!((0..600).all(|n| r.glide(f64::from(n) / 60.0)));
        assert_eq!(r.view, (0, len));
        r.release();
        assert!(r.pull.is_none() && (r.from, r.to) == chosen);
    }

    #[test]
    fn marking_here_never_makes_an_empty_range() {
        let mut s = state();
        let r = reel(&mut s);
        r.seek(20 * S + S / 200);
        r.end_here();
        assert_eq!((r.from, r.to), (0, r.media.frame_at(20 * S + S / 200).unwrap().1));
        r.seek(50 * S + S / 200);
        r.start_here();
        assert_eq!((r.from, r.to), (r.media.frame_at(50 * S + S / 200).unwrap().0, r.span().1));
        r.to_end();
        assert!(r.now() < r.to && r.to - r.now() < S / 60);
        r.play();
        assert!((r.now() - r.from).abs() < S / 60);
        r.skip(-10 * S);
        assert!((r.now() - 40 * S).abs() < S / 60 && r.player.is_playing());
    }

    #[test]
    fn menus_cover_everything_behind_them() {
        let mut s = state();
        s.config.copy_mb = 1;
        // 1コマ100バイトなので、上限に収まる
        assert!(hits(&mut s).iter().all(|h| h.key != "copy more"));
        let mut m = (*reel(&mut s).media).clone();
        m.video.samples.iter_mut().for_each(|s| s.size = 5000);
        reel(&mut s).media = std::sync::Arc::new(m);
        press(&mut s, "copy more");
        assert_eq!(s.menu, Some(Menu::Copy));
        let keys: Vec<_> = hits(&mut s).into_iter().map(|h| h.key).collect();
        // 30秒は1MBに収めようがない
        assert_eq!(keys, ["off", "menu copy"]);
        press(&mut s, "off");
        assert_eq!(s.menu, None);
        s.config.copy_mb = 20;
        let bytes = reel(&mut s).weight();
        assert!(!s.is_big(bytes));
    }

    #[test]
    fn buttons_and_single_frames() {
        let mut s = state();
        press(&mut s, "play");
        assert!(s.reel.as_ref().unwrap().player.is_playing());
        press(&mut s, "screen");
        let r = s.reel.as_mut().unwrap();
        assert!(!r.player.is_playing());
        let t = r.now();
        r.nudge(true);
        let one = r.now() - t;
        assert!((S / 200..S / 50).contains(&one), "{one}");
        r.nudge(true);
        r.nudge(false);
        r.nudge(false);
        assert!((r.now() - t).abs() < S / 200);
        press(&mut s, "tabs 2");
        assert_eq!(s.page, Page::Settings);
        // 送って隠れた行は触れない
        find(&mut s, "list").wheel.unwrap()(&mut s, Wheel { x: 0.0, dx: 0.0, dy: -400.0 });
        let mut n = 0;
        while s.settings.step(f64::from(n) / 60.0) {
            n += 1;
        }
        assert!(s.settings.at > 100.0);
        assert!(find(&mut s, "keep 0").at.is_empty());
    }
}
