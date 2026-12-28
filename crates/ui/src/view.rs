//! 見た目。状態を読んで並べ、触れたときに `state` と `work` のどれを呼ぶかを決める。
//!
//! 決めごと: iOS の標準の部品と同じ寸法・同じ灰色で作り、独自の飾りを足さない。
//! - 左右の余白は 16。行の高さは 46。一覧の角は 10、切り替えの角は 9。
//! - 上下に並ぶものは、必ず同じ線にそろえる。
//! - 色は水色1つ。残す範囲と、押すと何かが起きるものだけに使う。
//! - うまくいっている間は、状態を出さない。キーの案内は、重ねたときだけ出す。

use crate::scene::{Align, Color, Cursor, Drag, Hit, Phase, Rect, Style, Ui, Wheel, rect};
use crate::state::{Front, Grab, Origin, Page, Reel, Standing, State, clock_text, size_text};
use crate::{pc, work};
use zanzo_core::clip::Clip;
use zanzo_core::config::{Action, Codec, Config, Language};
use zanzo_core::lang::tr;
use zanzo_core::protocol::Health;
use zanzo_core::{Ticks, tf};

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

const EDGE: f32 = 16.0;
const TOP: f32 = 52.0;
const VIDEO: f32 = 540.0;
const BOTTOM: f32 = 104.0;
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
    ui.smooth(at.inset(at.w * by, at.h * by), 10.0, TINT);
    ui.text(at, words, STRONG, Align::Center, BLACK);
    ui.press(key, at, words, f)
}

/// 絵だけの四角いボタン。絵は、呼んだ側が描く。
fn square<'u>(ui: &'u mut Ui, key: &str, at: Rect, name: &str, f: impl Fn(&mut State) + 'static) -> &'u mut Hit {
    let ink = if ui.is_pressed(key) { PRESSED } else { CELL };
    ui.smooth(at, if at.w > 40.0 { 10.0 } else { 8.0 }, ink);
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
    let x = rect(PANEL.0 - EDGE - 28.0, 12.0, 28.0, 28.0);
    ui.round(x, 14.0, if ui.is_pressed("close") { THUMB } else { PRESSED });
    ui.line([x.x, x.y], &[[9.5, 9.5], [18.5, 18.5]], 2.0, GRAY);
    ui.line([x.x, x.y], &[[18.5, 9.5], [9.5, 18.5]], 2.0, GRAY);
    ui.press("close", x, tr("Back to game", "ゲームに戻る"), |_| pc::close()).help(tr("Back to game (Esc)", "ゲームに戻る（Esc）"));
    match s.saved().filter(|_| s.page == Page::Edit) {
        Some(c) => clip_bar(s, c, ui, x.x - 20.0),
        None => {
            aside(s, ui);
            // クリップを読んでいる間に、「リプレイ」へ移ったように見せない
            let now = if s.page == Page::Edit && s.loading && s.opening_clip { Page::Library } else { s.page };
            let items = [(tr("Replay", "リプレイ"), Page::Edit), (tr("Clips", "クリップ"), Page::Library), (tr("Settings", "設定"), Page::Settings)];
            segmented(ui, "tabs", rect((PANEL.0 - 330.0) / 2.0, 10.0, 330.0, 32.0), &items.map(|(name, p)| (name, p == now)), |s, i| match i {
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
        let at = if links { rect(EDGE, 6.0, W, 18.0) } else { rect(EDGE, 0.0, W, TOP) };
        ui.words(at, t.clone(), FOOT, Align::Left, if links { 1 } else { 2 }, GRAY);
        ui.area("trouble", at, t.clone()).help(t.clone());
    }
    let middle = if trouble.is_some() { 36.0 } else { TOP / 2.0 };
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
pub const NAME: Rect = rect((PANEL.0 - 360.0) / 2.0, 10.0, 360.0, 32.0);

/// 保存済みのクリップを開いているとき。左で戻り、中央に名前、右に操作。
fn clip_bar(s: &State, c: &Clip, ui: &mut Ui, right: f32) {
    let middle = TOP / 2.0;
    if s.confirming_delete {
        ui.text(rect(300.0, 0.0, 360.0, TOP), tr("Delete this clip?", "このクリップを消しますか？"), STRONG, Align::Center, LABEL);
        let x = link(ui, "yes", right, middle, tr("Delete", "消す"), work::delete);
        link(ui, "no", x - 20.0, middle, tr("Cancel", "やめる"), |s| s.confirming_delete = false);
        return;
    }
    let words = tr("Clips", "クリップ");
    let back = rect(EDGE, 10.0, 16.0 + ui.width(words, BODY), 32.0);
    let ink = if ui.is_pressed("back") { Color(TINT.0, 0.5) } else { TINT };
    ui.line([EDGE, 17.0], &[[8.5, 2.0], [2.0, 9.0], [8.5, 16.0]], 2.2, ink);
    ui.text(rect(EDGE + 16.0, 10.0, back.w - 16.0, 32.0), words, BODY, Align::Left, ink);
    ui.press("back", back, words, work::library);
    let x = link(ui, "delete", right, middle, tr("Delete", "消す"), |s| s.confirming_delete = true);
    let x = link(ui, "show", x - 20.0, middle, tr("Show file", "場所を開く"), |s| {
        if let Some(p) = s.saved().map(Clip::path) {
            work::reveal(s, &p);
        }
    });
    if s.naming.is_some() {
        return ui.smooth(NAME, 9.0, Color(FIELD, 1.0));
    }
    // 中央にそろえ、左右の操作には重ねない
    let room = (PANEL.0 / 2.0 - back.right()).min(x - PANEL.0 / 2.0) - 16.0;
    let name = c.info.name.clone();
    let w = ui.width(&name, STRONG).min(room * 2.0);
    let at = rect((PANEL.0 - w) / 2.0, 10.0, w, 32.0);
    ui.text(at, name.clone(), STRONG, Align::Center, LABEL);
    ui.press("rename", at, name.clone(), move |s| s.naming = Some(name.clone())).help(tr("Rename", "名前を変える"));
}

/// 結果やエラー。上から少しの間だけ出る。
fn banner(s: &State, ui: &mut Ui) {
    let Some(n) = &s.note else { return };
    let from = ui.items.len();
    card(ui, &n.text, FOOT, 520.0, |w, h| rect((PANEL.0 - w) / 2.0, TOP + 8.0, w, h), (EDGE, 11.0));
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
/// 映像の下の段。
const CONTROLS: f32 = TOP + VIDEO + 12.0;
const STRIP_H: f32 = 52.0;

/// 映像の下に並ぶものの置き場所。上の段と下の段で、縦の線をそろえる。
struct Bars {
    play: Rect,
    strip: Rect,
    /// 自分の声を録ったときだけ。
    voice: Option<Rect>,
    copy: Rect,
    save: Rect,
}

fn bars(has_voice: bool) -> Bars {
    const SQUARE: f32 = 52.0;
    let square = |x: f32| rect(x, CONTROLS, SQUARE, SQUARE);
    let save = rect(PANEL.0 - EDGE - 132.0, CONTROLS, 132.0, STRIP_H);
    let copy = square(save.x - 8.0 - SQUARE);
    let voice = has_voice.then(|| square(copy.x - 8.0 - SQUARE));
    let play = square(EDGE);
    let (left, right) = (play.right() + 12.0, voice.unwrap_or(copy).x - 12.0);
    Bars { play, strip: rect(left, CONTROLS, right - left, STRIP_H), voice, copy, save }
}

/// 帯のうち、映像が並ぶ部分。
pub fn film(r: &Reel) -> Rect {
    bars(r.has_voice()).strip.inset(KNOB, 0.0)
}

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
    let at = bars(r.has_voice());
    play(r, ui, at.play);
    strip(r, ui, at.strip);
    if let Some(at) = at.voice {
        voice(r, ui, at);
    }
    copy(s, ui, at.copy);
    save(s, r, ui, at.save);
    ui.text(rect(at.play.x - 6.0, CONTROLS + 70.0, at.play.w + 12.0, 14.0), r.label(r.now(), true), CLOCK, Align::Center, GRAY);
    whole(r, ui, rect(at.strip.x, CONTROLS + 56.0, at.strip.w, 28.0));
    if matches!(r.origin, Origin::Saved(_)) && r.changed() && !s.saving {
        let words = tr("Save as new", "別に保存");
        let at = rect(at.save.x, CONTROLS + 66.0, at.save.w, 20.0);
        ui.text(at, words, FOOT, Align::Center, TINT);
        ui.press("new", at, words, |s| work::save(s, true)).help("Shift+Enter");
    }
}

fn play(r: &Reel, ui: &mut Ui, at: Rect) {
    let on = r.player.is_playing();
    square(ui, "play", at, if on { tr("Pause", "止める") } else { tr("Play", "再生") }, |s| s.reel.iter_mut().for_each(Reel::toggle)).help("Space");
    if on {
        ui.round(rect(at.x + 18.0, at.y + 16.0, 5.5, 20.0), 1.5, LABEL);
        ui.round(rect(at.x + 28.5, at.y + 16.0, 5.5, 20.0), 1.5, LABEL);
    } else {
        ui.polygon([at.x, at.y], &[[19.0, 15.0], [37.0, 26.0], [19.0, 37.0]], LABEL);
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

/// 保存しないで、選んだ所をコピーする。
fn copy(s: &State, ui: &mut Ui, at: Rect) {
    let words = tr("Copy without saving (Ctrl+C)", "保存せずにコピー（Ctrl+C）");
    square(ui, "copy", at, words, work::copy).help(words);
    let back = if ui.is_pressed("copy") { PRESSED } else { CELL };
    copy_mark(ui, [at.x + 16.0, at.y + 15.0], 20.0, back, if s.copying { Color(0x808080, 1.0) } else { LABEL });
}

/// 自分の声を入れるか。声を録ったときだけ出る。
fn voice(r: &Reel, ui: &mut Ui, at: Rect) {
    let words = if r.voice { tr("My voice: on (V)", "自分の声: 入（V）") } else { tr("My voice: off (V)", "自分の声: 切（V）") };
    square(ui, "voice", at, words, work::toggle_voice).help(words).on(r.voice);
    // 半透明だと、重なった所だけ濃くなる
    let ink = if r.voice { TINT } else { Color(0x9d9da3, 1.0) };
    let o = [at.x, at.y];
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
    let words = if s.saving {
        tr("Saving…", "保存中…").into()
    } else if !r.changed() {
        tr("Saved", "保存済み").into()
    } else if secs < 10.0 {
        tf!("Save {secs:.1} s", "{secs:.1}秒を保存")
    } else if secs < 59.5 {
        tf!("Save {secs:.0} s", "{secs:.0}秒を保存")
    } else {
        let long = clock_text(r.to - r.from, false);
        tf!("Save {long}", "{long} を保存")
    };
    if !s.saving && r.changed() {
        filled(ui, "save", at, &words, |s| work::save(s, false)).help("Enter");
    } else {
        ui.smooth(at, 10.0, CELL);
        ui.text(at, words, STRONG, Align::Center, GRAY);
    }
}

/// つまみの幅。残す範囲の外側に付けるので、端のコマを隠さない。
const KNOB: f32 = 14.0;
/// 枠の線。つかむと、長さを変えずに範囲ごと動く。
const RAIL: f32 = 3.0;

fn strip(r: &Reel, ui: &mut Ui, at: Rect) {
    let film = at.inset(KNOB, 0.0);
    ui.smooth(at, 8.0, WELL);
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
    for m in r.marks.iter().map(|m| r.place(*m)).filter(|x| (0.0..=1.0).contains(x)) {
        ui.round(rect(x(m) - 3.0, at.y + 6.0, 6.0, 6.0), 3.0, LABEL);
    }
    if right > left {
        for y in [at.y, at.bottom() - RAIL] {
            ui.fill(rect(x(left), y, (right - left) * film.w, RAIL), TINT);
        }
    }
    // 山形の印は、つまみを動かす向き
    for (place, side, corners, d) in [(a, -KNOB, [6.0, 0.0, 0.0, 6.0], 1.8), (b, 0.0, [0.0, 6.0, 6.0, 0.0], -1.8)] {
        if (0.0..=1.0).contains(&place) {
            let k = rect(x(place) + side, at.y, KNOB, at.h);
            ui.corners(k, corners, TINT);
            let c = k.x + KNOB / 2.0;
            ui.line([c, k.y], &[[d, 20.0], [-d, 26.0], [d, 32.0]], 2.0, BLACK);
        }
    }
    let now = r.place(r.now());
    if (0.0..=1.0).contains(&now) {
        ui.round(rect(x(now) - 1.5, at.y - 3.0, 3.0, at.h + 6.0), 1.5, LABEL);
    }
    // つまみは帯の外側に付くので、その分だけ広く受け取る
    let width = film.w;
    ui.drag("strip", at, tr("Part to keep", "残す範囲"), drag_strip).wheel(move |s: &mut State, w: Wheel| {
        let Some(r) = &mut s.reel else { return };
        if w.ctrl {
            r.zoom(((w.x - KNOB) / width).clamp(0.0, 1.0), if w.dy > 0.0 { 0.8 } else { 1.25 });
        } else {
            let turn = if w.dy.abs() > w.dx.abs() { w.dy } else { w.dx };
            r.pan(-turn / width * 1.5);
        }
    });
    // つまみの上では、動かせる向きを見せる。つかむのは帯と同じ
    for (key, place, side) in [("from", a, -KNOB), ("to", b, 0.0)] {
        if (0.0..=1.0).contains(&place) {
            let k = rect(x(place) + side, at.y, KNOB, at.h).inset(-5.0, 0.0);
            let off = k.x - at.x;
            ui.drag(key, k, "", move |s, d| drag_strip(s, Drag { x: d.x + off, w: width + KNOB * 2.0, ..d })).cursor(Cursor::Sides);
        }
    }
}

fn drag_strip(s: &mut State, d: Drag) {
    let Some(r) = &mut s.reel else { return };
    let (x, width) = (d.x - KNOB, (d.w - KNOB * 2.0).max(1.0));
    let t = r.at(x / width);
    if d.phase == Phase::Down {
        r.player.pause();
        // つまみは範囲の外側に付いている
        let (a, b) = (r.place(r.from) * width - x, x - r.place(r.to) * width);
        let near = |past: f32| (-5.0..=KNOB + 5.0).contains(&past);
        let edge = d.y < RAIL + 4.0 || d.y > STRIP_H - RAIL - 4.0;
        r.grab = Some(if near(a) && (!near(b) || a.abs() < b.abs()) {
            Grab::From(t - r.from)
        } else if near(b) {
            Grab::To(t - r.to)
        } else if edge && (r.from..r.to).contains(&t) {
            Grab::All(t - r.from)
        } else {
            Grab::Head
        });
    }
    let show = match r.grab {
        Some(Grab::From(off)) => {
            r.set_from(t - off);
            r.from
        }
        Some(Grab::To(off)) => {
            r.set_to(t - off);
            r.to
        }
        Some(Grab::All(off)) => {
            r.slide(t - off);
            r.from
        }
        _ => t,
    };
    let done = d.phase == Phase::Up;
    // 見えている端まで引いたら、続きが見えるように広げる
    if done && matches!(r.grab, Some(Grab::From(_) | Grab::To(_))) {
        let near = (r.view.1 - r.view.0) / 50;
        if r.from - r.view.0 < near && r.view.0 > r.span().0 || r.view.1 - r.to < near && r.view.1 < r.span().1 {
            r.fit();
        }
    }
    r.seek(show, done);
    if done {
        r.grab = None;
    }
}

/// 録画全体の中で、残す範囲がどこにあるか。押した所へ範囲が動く。
fn whole(r: &Reel, ui: &mut Ui, at: Rect) {
    let (s, e) = r.span();
    let len = (e - s).max(1) as f64;
    let x = |t: Ticks| at.x + ((t - s) as f64 / len) as f32 * at.w;
    const H: f32 = 4.0;
    // 帯に全部が出ているなら、同じことを2度は見せない
    if r.view != (s, e) {
        let bar = rect(at.x, at.y + 5.0, at.w, H);
        let part = |a: Ticks, b: Ticks| rect(x(a), bar.y, (x(b) - x(a)).max(6.0), H);
        ui.round(bar, H / 2.0, TRACK);
        // 帯に見えているのは、全体のうちのここ
        ui.round(part(r.view.0, r.view.1), H / 2.0, THUMB);
        ui.round(part(r.from, r.to), H / 2.0, TINT);
        for m in r.marks.iter().filter(|m| (s..=e).contains(*m)) {
            ui.round(rect(x(*m), bar.y, H, H), H / 2.0, LABEL);
        }
        ui.drag("whole", rect(at.x, at.y, at.w, 14.0), tr("Whole recording", "録画全体"), |s: &mut State, d: Drag| {
            let Some(r) = &mut s.reel else { return };
            if d.phase == Phase::Down {
                r.player.pause();
            }
            let (a, b) = r.span();
            let t = a + ((b - a) as f64 * f64::from((d.x / d.w.max(1.0)).clamp(0.0, 1.0))) as Ticks;
            if d.phase == Phase::Down {
                // 範囲の中をつかんだら、触れただけでは動かさない。外を押したら、真ん中をそこへ
                let inside = (r.from..r.to).contains(&t);
                r.grab = Some(Grab::All(if inside { t - r.from } else { (r.to - r.from) / 2 }));
            }
            let Some(Grab::All(off)) = r.grab else { return };
            // 見ている所と、残す所を離さない
            r.slide(t - off);
            r.go((r.from + r.to) / 2);
            r.seek(r.from, d.phase == Phase::Up);
            if d.phase == Phase::Up {
                r.grab = None;
            }
        });
    }
    // 時刻は、線の下の両端
    let under = rect(at.x, at.y + 14.0, at.w, 14.0);
    ui.text(under, r.label(s, false), CLOCK, Align::Left, GRAY);
    ui.text(under, r.label(e, false), CLOCK, Align::Right, GRAY);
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
const TILE: (f32, f32) = (312.0, 179.0);
/// 絵どうしの隙間。
const GAP: f32 = 8.0;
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
        Some(p) => ui.picture(at, 10.0, p),
        None => ui.round(at, 10.0, CELL),
    }
    let long = clock_text(c.to() - c.from(), false);
    let w = ui.width(&long, PICK.digits()) + 10.0;
    let tag = rect(at.right() - 6.0 - w, at.bottom() - 26.0, w, 20.0);
    ui.round(tag, 4.0, Color(0, 0.45));
    ui.text(tag, long, PICK.digits(), Align::Center, LABEL);
    let id = c.id.clone();
    ui.press(key.clone(), at, c.info.name.clone(), move |s| {
        if let Some(c) = s.clips.iter().find(|c| c.id == id).cloned() {
            work::open_clip(s, c);
        }
    });
    // 乗せたときだけ出る。開かずに、そのままコピーできる
    let on = |k: Option<&str>| k.is_some_and(|k| k == key || k == copy);
    if on(ui.hover) || on(ui.focus) {
        let (r, one) = (rect(at.right() - 38.0, at.y + 6.0, 32.0, 32.0), c.clone());
        square(ui, &copy, r, tr("Copy", "コピー"), move |s| work::copy_clip(s, one.clone())).help(tr("Copy", "コピー"));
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
            f(s, Drag { phase, x: x + d, y: 26.0, w: h.at.w });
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

    #[test]
    fn the_strip_trims_moves_and_seeks() {
        let mut s = state();
        let r = s.reel.as_ref().unwrap();
        let (from, to, width) = (r.from, r.to, film(r).w);
        assert_eq!((from, to), (r.span().1 - 30 * S, r.span().1));
        assert!((find(&mut s, "strip").at.w - KNOB * 2.0 - width).abs() < 0.01);
        let per = |s: &State| (s.reel.as_ref().unwrap().view.1 - s.reel.as_ref().unwrap().view.0) as f64 / f64::from(width);
        // 左のつまみを右へ。触れただけでは動かない
        pull(&mut s, "from", 10.0, 0.0);
        assert!((s.reel.as_ref().unwrap().from - from).abs() < S / 100);
        let by = (per(&s) * 50.0) as i64;
        pull(&mut s, "from", 10.0, 50.0);
        let r = s.reel.as_ref().unwrap();
        assert!((r.from - from - by).abs() < S / 100 && r.to == to && r.grab.is_none());
        // 帯の途中を押すと、範囲は変えずに位置だけが動く
        let (a, b) = (r.from, r.to);
        pull(&mut s, "strip", KNOB + width / 2.0, 30.0);
        let r = s.reel.as_ref().unwrap();
        assert_eq!((r.from, r.to), (a, b));
        assert!((r.now() - r.at(0.5 + 30.0 / width)).abs() < S / 50);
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
        find(&mut s, "list").wheel.unwrap()(&mut s, Wheel { x: 0.0, dx: 0.0, dy: -400.0, ctrl: false });
        let mut n = 0;
        while s.settings.step(f64::from(n) / 60.0) {
            n += 1;
        }
        assert!(s.settings.at > 100.0);
        assert!(find(&mut s, "keep 0").at.is_empty());
    }
}
