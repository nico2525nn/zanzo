//! 見た目。状態を読んで並べるだけで、判断は `state` と `work` に任せる。
//!
//! 決めごと: iOS の標準の部品と同じ寸法・同じ灰色で作り、独自の飾りを足さない。
//! - 左右の余白は 16。行の高さは 46。一覧の角は 10、切り替えの角は 9。
//! - 上下に並ぶものは、必ず同じ線にそろえる。
//! - 色は水色1つ。残す範囲と、押すと何かが起きるものだけに使う。
//! - うまくいっている間は、状態を出さない。キーの案内は、重ねたときだけ出す。

use crate::state::{Busy, Grab, Guest, Origin, Page, Reel, State, clock_text, edit, size_text};
use crate::{pc, work};
use rune::tok::TextStyle;
use rune::{
    Align, Color, Cursor, Cx, Drag, El, GridSection, GridSectionItem, LineCap, Phase, PlayerState, ScrollSpec, Shape, SurfaceFit, TextEdit, Tx, WheelEvent, col, el, row, text, text_input,
};
use std::borrow::Cow;
use std::rc::Rc;
use zanzo_core::clip::Clip;
use zanzo_core::config::{Codec, Config, Language};
use zanzo_core::lang::tr;
use zanzo_core::protocol::Health;
use zanzo_core::{Ticks, tf};

const BODY: TextStyle = TextStyle::new(15.0, 400.0);
const STRONG: TextStyle = TextStyle::new(15.0, 600.0);
const FOOT: TextStyle = TextStyle::new(13.0, 400.0);
const PICK: TextStyle = TextStyle::new(13.0, 500.0);
const CLOCK: TextStyle = TextStyle::new(12.0, 400.0).features("'tnum' 1");

/// iOS の暗い配色。`Color` は光の強さで持つので、その値に直してある。
const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color { r, g, b, a }
}
const BG: Color = rgba(0.0116, 0.0116, 0.0130, 1.0); // 1C1C1E
const WELL: Color = rgba(0.0070, 0.0070, 0.0075, 1.0); // 141415
const CELL: Color = rgba(0.0252, 0.0252, 0.0273, 1.0); // 2C2C2E
const PRESSED: Color = rgba(0.0423, 0.0423, 0.0452, 1.0); // 3A3A3C
const THUMB: Color = rgba(0.1248, 0.1248, 0.1329, 1.0); // 636366
const TRACK: Color = rgba(0.181, 0.181, 0.216, 0.24); // 767680
const LINE: Color = rgba(0.0887, 0.0887, 0.0976, 0.6); // 545458
const LABEL: Color = Color::WHITE;
const SECOND: Color = rgba(0.831, 0.831, 0.913, 0.6); // EBEBF5
const THIRD: Color = rgba(0.831, 0.831, 0.913, 0.3);

const EDGE: f32 = 16.0;
const TOP: f32 = 52.0;
const VIDEO: f32 = 540.0;
const BOTTOM: f32 = 104.0;
/// パネルの大きさ。画面の高さを 1000 としたときの値。横幅は 16:9 の映像に合わせる。
pub const PANEL: (f32, f32) = (960.0, TOP + VIDEO + BOTTOM);

fn tint(s: &State) -> Color {
    rune::hex(&s.config.overlay.accent).unwrap_or(rgba(0.127, 0.645, 1.0, 1.0)) // 64D2FF
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // パネルは画面の高さに合わせた大きさで開く。中身も同じ比率で拡大する
    let height = cx.window_size().1 * s.zoom.get();
    s.zoom.set((height / PANEL.1).clamp(0.6, 4.0));
    cx.zoom(s.zoom.get());
    let page = match s.page {
        Page::Edit => editor(s),
        Page::Library => library(s),
        Page::Settings => settings(s),
    };
    // 伝えないと、漢字だけの言葉が中国語の書体になる
    col().w_full().h_full().lang(if zanzo_core::lang::japanese() { "ja" } else { "en" }).fill(BG).child(top(s)).child(page.transition(rune::Transition::none())).children(banner(s))
}

// ───────── 部品 ─────────

/// 文字だけのボタン。
fn link(key: impl Into<String>, words: impl Into<String>, ink: Color) -> El {
    let words = words.into();
    el().key(key.into()).role("button").label(words.clone()).h(32.0).center().cursor(Cursor::Pointer).child(text(words).font(BODY).color(ink).truncate())
}

/// 塗ったボタン。画面に1つだけ。
fn filled(s: &State, key: &'static str, words: String, width: f32) -> El {
    el().key(key).role("button").label(words.clone()).w(width).h(52.0).center().radius(10.0).continuous_corners().fill(tint(s)).press_scale(0.97).cursor(Cursor::Pointer)
        .child(text(words).font(STRONG).color(Color::BLACK))
}

/// いくつかの中から1つを選ぶ切り替え。幅は等分する。
fn segmented(key: &'static str, (width, height): (f32, f32), items: &[(&'static str, bool)], press: impl Fn(usize, El) -> El) -> El {
    let each = (width - 4.0) / items.len() as f32;
    let mut b = el().key(key).role("radiogroup").size(width, height).radius(9.0).continuous_corners().fill(TRACK);
    if let Some(i) = items.iter().position(|x| x.1) {
        b = b.child(el().key("thumb").absolute(2.0 + each * i as f32, 2.0).size(each, height - 4.0).radius(7.0).continuous_corners().fill(THUMB).a11y_hidden());
    }
    for (i, (name, on)) in items.iter().enumerate() {
        let one = el().key(format!("{i}")).role("radio").label(*name).absolute(2.0 + each * i as f32, 2.0).size(each, height - 4.0).center().cursor(Cursor::Pointer);
        b = b.child(press(i, one.child(text(*name).font(PICK).color(if *on { LABEL } else { SECOND }))));
    }
    b
}

/// 角の丸い一覧。間に細い線を引く。
fn group(key: &'static str, rows: Vec<El>) -> El {
    let mut c = col().key(key).w_full().radius(10.0).continuous_corners().clip_rounded(10.0).fill(CELL);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            c = c.child(row().key(format!("line{i}")).w_full().h(1.0).pl(EDGE).child(el().grow(1.0).h(1.0).fill(LINE)));
        }
        c = c.child(r);
    }
    c
}

fn cell(key: impl Into<String>, name: impl Into<String>) -> El {
    row().key(key.into()).w_full().h(46.0).px(EDGE).gap(EDGE).items_center().child(text(name.into()).font(BODY).color(LABEL).truncate().grow(1.0))
}

/// 押すと、変える画面や待ち受けに進む行。
fn detail(key: impl Into<String>, name: impl Into<String>, now: impl Into<String>, ink: Color) -> El {
    let arrow = Shape::new().line([1.5, 1.5], [6.5, 6.5], 1.8, LineCap::Round, THIRD).line([6.5, 6.5], [1.5, 11.5], 1.8, LineCap::Round, THIRD);
    cell(key, name).role("button").cursor(Cursor::Pointer).press_fill(PRESSED)
        .child(text(now.into()).font(BODY).color(ink).truncate().max_w(420.0))
        .child(el().size(8.0, 13.0).shape(arrow).a11y_hidden())
}

/// 入り切り。
fn switch(s: &State, on: bool) -> El {
    el().role("switch").size(51.0, 31.0).radius(15.5).fill(if on { tint(s) } else { PRESSED }).cursor(Cursor::Pointer)
        .child(el().key("knob").absolute(if on { 22.0 } else { 2.0 }, 2.0).size(27.0, 27.0).radius(13.5).fill(Color::WHITE).a11y_hidden())
}

// ───────── 上の行 ─────────

fn top(s: &State) -> El {
    let x = Shape::new().line([9.5, 9.5], [18.5, 18.5], 2.0, LineCap::Round, SECOND).line([18.5, 9.5], [9.5, 18.5], 2.0, LineCap::Round, SECOND);
    let close = el().key("close").role("button").label(tr("Back to game", "ゲームに戻る")).size(28.0, 28.0).radius(14.0).fill(PRESSED).cursor(Cursor::Pointer)
        .help(tr("Back to game (Esc)", "ゲームに戻る（Esc）")).on_press(pc::close).shape(x);
    let (left, middle, right) = match s.saved().filter(|_| s.page == Page::Edit) {
        Some(c) => clip_bar(s, c),
        None => (aside(s), Some(tabs(s)), None),
    };
    let side = || row().h_full().items_center().gap(20.0);
    el().key("top").w_full().h(TOP)
        .child(row().key("middle").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().children(middle))
        .child(side().key("left").pin(Some(EDGE), Some(0.0), None, None).max_w(290.0).children(left))
        .child(side().key("right").pin(None, Some(0.0), Some(EDGE), None).children(right.unwrap_or_default()).child(close))
}

fn tabs(s: &State) -> El {
    let items = [(tr("Replay", "リプレイ"), Page::Edit), (tr("Clips", "クリップ"), Page::Library), (tr("Settings", "設定"), Page::Settings)];
    let go: [fn(&mut State); 3] = [work::replay, work::library, |s| s.go(Page::Settings)];
    segmented("tabs", (330.0, 32.0), &items.map(|(name, p)| (name, s.page == p)), |i, b| b.role("tab").on_press(go[i]))
}

/// 左上。録画の不調と、前の録画への行き来。ふだんは何も出ない。
fn aside(s: &State) -> Option<El> {
    // 録れていないことは、リンクより上に出す
    let st = &s.status;
    let trouble = st.trouble.clone().or_else(|| (st.recording && (st.video == Health::Restarting || st.audio == Health::Restarting)).then(|| tr("Restarting the recording…", "録画を立て直しています…").into()))
;
    let r = s.reel.as_ref().filter(|_| s.page == Page::Edit);
    let go = |n: u64| move |s: &mut State| work::record(s, Some(n));
    let mut links: Vec<El> = Vec::new();
    if let Some(g) = s.guest.as_ref().filter(|g| g.full && r.is_some()) {
        links.push(link("guest", record_words(g), tint(s)).on_press(work::add_game));
    }
    if let Some(r) = r {
        links.extend(r.sessions.older.map(|n| link("older", tr("Earlier recording", "前の録画"), tint(s)).on_press(go(n))));
        links.extend(r.sessions.newer.map(|n| link("newer", tr("Later recording", "次の録画"), tint(s)).on_press(go(n))));
    }
    let lines = if links.is_empty() { 2 } else { 1 };
    let trouble = trouble.map(|t| text(t.clone()).key("trouble").role("status").font(FOOT).color(SECOND).wrap().max_lines(lines).w(290.0).help(t));
    let links = (!links.is_empty()).then(|| row().key("links").gap(20.0).h(if trouble.is_some() { 22.0 } else { 32.0 }).items_center().children(links));
    (trouble.is_some() || links.is_some()).then(|| col().key("aside").children(trouble).children(links))
}

type Bar = (Option<El>, Option<El>, Option<Vec<El>>);

/// 保存済みのクリップを開いているとき。左で戻り、中央に名前、右に操作。
fn clip_bar(s: &State, c: &Clip) -> Bar {
    let ink = tint(s);
    if s.doomed {
        let ask = text(tr("Delete this clip?", "このクリップを消しますか？")).font(STRONG).color(LABEL);
        let no = link("no", tr("Cancel", "やめる"), ink).on_press(|s: &mut State| s.doomed = false);
        let yes = link("yes", tr("Delete", "消す"), ink).on_press(work::delete);
        return (None, Some(ask), Some(vec![no, yes]));
    }
    let arrow = Shape::new().line([8.5, 2.0], [2.0, 9.0], 2.2, LineCap::Round, ink).line([2.0, 9.0], [8.5, 16.0], 2.2, LineCap::Round, ink);
    let words = tr("Clips", "クリップ");
    let back = row().key("back").role("button").label(words).h(32.0).gap(6.0).items_center().cursor(Cursor::Pointer).on_press(work::library)
        .child(el().size(10.0, 18.0).shape(arrow)).child(text(words).font(BODY).color(ink));
    let name = c.info.name.clone();
    let middle = match &s.naming {
        Some(e) => text_input(e, BODY).single_line().align_y(Align::Center).key("name").label(tr("Name", "名前")).w(360.0).h(32.0).px(10.0).radius(9.0).continuous_corners().fill(TRACK).color(LABEL)
            .on_edit(name_field).on_submit(|s: &mut State, _: &mut Tx| work::rename(s)),
        None => el().key("rename").role("button").label(name.clone()).h(32.0).max_w(420.0).center().cursor(Cursor::Pointer).help(tr("Rename", "名前を変える"))
            .child(text(name.clone()).font(STRONG).color(LABEL).truncate())
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.naming = Some(edit(name.clone()));
                tx.focus("name", false);
            }),
    };
    let show = link("show", tr("Show file", "場所を開く"), ink).on_press(|s: &mut State| {
        if let Some(p) = s.saved().map(Clip::path) {
            work::reveal(s, &p);
        }
    });
    let delete = link("delete", tr("Delete", "消す"), ink).on_press(|s: &mut State| s.doomed = true);
    (Some(back), Some(middle), Some(vec![show, delete]))
}

fn name_field(s: &mut State) -> &mut TextEdit {
    s.naming.get_or_insert_with(TextEdit::default)
}

/// 結果やエラー。上から少しの間だけ出る。
fn banner(s: &State) -> Option<El> {
    let n = s.note.as_ref()?;
    let words = text(n.text.clone()).key("note").role("status").font(FOOT).color(LABEL).wrap().max_w(520.0).align(Align::Center);
    let card = el().px(EDGE).py(11.0).radius(12.0).continuous_corners().fill(PRESSED).shadow(4.0, 18.0, Color::BLACK.alpha(0.5)).child(words);
    Some(row().key("banner").pin(Some(0.0), Some(TOP + 8.0), Some(0.0), None).justify_center().child(card))
}

fn record_words(g: &Guest) -> String {
    let name = &g.name;
    tf!("Record {name}", "{name} を録画する")
}

// ───────── 切り抜き ─────────

fn editor(s: &State) -> El {
    let page = col().key("editor").w_full().grow(1.0).min_h(0.0);
    let Some(r) = &s.reel else {
        let middle = col().w_full().grow(1.0).center();
        return page.child(match &s.guest {
            _ if s.busy.is_some() => middle,
            Some(g) => middle.child(filled(s, "guest", record_words(g), 280.0).on_press(work::add_game)),
            None if s.playing.is_some() => middle.child(text(tr("Recording starts when you go back to the game", "ゲームに戻ると、録画が始まります")).font(BODY).color(SECOND)),
            None => middle.child(text(tr("Nothing recorded yet", "録画はまだありません")).font(BODY).color(SECOND)),
        });
    };
    let screen = el().key("screen").w_full().h(VIDEO).fill(Color::BLACK);
    let screen = match r.player.state() {
        PlayerState::Failed(e) => screen.center().child(text(format!("{}: {e}", tr("Cannot play this", "再生できません"))).font(BODY).color(SECOND)),
        _ => screen.video(&r.player, SurfaceFit::Fit).on_press(|s: &mut State| s.reel.iter_mut().for_each(Reel::toggle)),
    };
    const GAP: f32 = 12.0;
    const PLAY: f32 = 52.0;
    const SAVE: f32 = 132.0;
    // 上の段と下の段で、縦の線をそろえる
    let controls = row().w_full().h(52.0).child(play(r, PLAY)).child(el().w(GAP)).child(strip(s, r)).child(el().w(GAP)).children(r.has_voice().then(|| voice(s, r, PLAY))).children(r.has_voice().then(|| el().w(8.0))).child(copy(s, PLAY)).child(el().w(8.0)).child(save(s, r, SAVE));
    let clock = text("").live_text(&s.moving.clock).font(CLOCK).color(SECOND).align(Align::Center).size(PLAY, 14.0);
    let again = matches!(r.origin, Origin::Saved(_)) && r.changed() && s.busy.is_none();
    let again = again.then(|| {
        let words = tr("Save as new", "別に保存");
        el().key("new").role("button").label(words).w(SAVE).h(16.0).center().cursor(Cursor::Pointer).help("Shift+Enter").on_press(|s: &mut State| work::save(s, true)).child(text(words).font(FOOT).color(tint(s)))
    });
    let below = row().w_full().h(28.0).items_end().child(clock).child(el().w(GAP)).child(whole(s, r)).child(el().w(GAP + PLAY + 8.0 + if r.has_voice() { PLAY + 8.0 } else { 0.0 })).child(el().w(SAVE).children(again));
    page.child(screen).child(col().key("cut").w_full().h(BOTTOM).px(EDGE).pt(12.0).gap(4.0).child(controls).child(below))
}

fn play(r: &Reel, size: f32) -> El {
    let playing = r.player.is_playing();
    let shape = if playing {
        Shape::new().rounded_rect([18.0, 16.0, 5.5, 20.0], 1.5, LABEL).rounded_rect([28.5, 16.0, 5.5, 20.0], 1.5, LABEL)
    } else {
        Shape::new().fill(vec![[19.0, 15.0], [37.0, 26.0], [19.0, 37.0]], LABEL)
    };
    el().key("play").role("button").label(if playing { tr("Pause", "止める") } else { tr("Play", "再生") }).size(size, size).radius(10.0).continuous_corners().fill(CELL).press_fill(PRESSED)
        .cursor(Cursor::Pointer).help(tr("Space", "Space")).on_press(|s: &mut State| s.reel.iter_mut().for_each(Reel::toggle)).shape(shape)
}

/// 重なった2枚の紙。コピーの印。
fn sheets([x, y]: [f32; 2], size: f32) -> Shape {
    // 後ろの1枚は、前の1枚に隠れて縁だけが見える
    let (w, h, d) = (size * 0.72, size * 0.84, size * 0.26);
    let gap = size * 0.09;
    Shape::new().rounded_rect([x, y, w, h], size * 0.14, LABEL).rounded_rect([x + d - gap, y + d - gap, w + gap * 2.0, h + gap * 2.0], size * 0.18, CELL).rounded_rect([x + d, y + d, w, h], size * 0.14, LABEL)
}

/// 保存しないで、選んだ所をコピーする。
fn copy(s: &State, size: f32) -> El {
    let words = tr("Copy without saving (Ctrl+C)", "保存せずにコピー（Ctrl+C）");
    el().key("copy").role("button").label(words).size(size, size).radius(10.0).continuous_corners().fill(CELL).press_fill(PRESSED).cursor(Cursor::Pointer).help(words)
        .opacity(if s.copying { 0.4 } else { 1.0 }).shape(sheets([16.0, 15.0], 20.0)).on_press(work::copy)
}

/// 自分の声を入れるか。声を録ったときだけ出る。
fn voice(s: &State, r: &Reel, size: f32) -> El {
    let ink = if r.voice { tint(s) } else { SECOND };
    let mut mic = Shape::new().rounded_rect([21.5, 13.0, 9.0, 16.0], 4.5, ink)
        .line([17.0, 25.0], [17.6, 28.0], 2.0, LineCap::Round, ink).line([17.6, 28.0], [19.6, 31.0], 2.0, LineCap::Round, ink).line([19.6, 31.0], [22.6, 33.0], 2.0, LineCap::Round, ink)
        .line([22.6, 33.0], [26.0, 33.6], 2.0, LineCap::Round, ink).line([26.0, 33.6], [29.4, 33.0], 2.0, LineCap::Round, ink).line([29.4, 33.0], [32.4, 31.0], 2.0, LineCap::Round, ink)
        .line([32.4, 31.0], [34.4, 28.0], 2.0, LineCap::Round, ink).line([34.4, 28.0], [35.0, 25.0], 2.0, LineCap::Round, ink).line([26.0, 34.0], [26.0, 38.5], 2.0, LineCap::Round, ink);
    if !r.voice {
        mic = mic.line([15.0, 14.0], [37.0, 38.0], 5.5, LineCap::Butt, CELL).line([15.0, 14.0], [37.0, 38.0], 2.0, LineCap::Round, ink);
    }
    let words = if r.voice { tr("My voice is in (V)", "自分の声を入れる（V）") } else { tr("My voice is out (V)", "自分の声を入れない（V）") };
    el().key("voice").role("switch").label(words).size(size, size).radius(10.0).continuous_corners().fill(CELL).press_fill(PRESSED).cursor(Cursor::Pointer).help(words).on_press(work::toggle_voice).shape(mic)
}

/// 残す長さを、そのままボタンに書く。
fn save(s: &State, r: &Reel, width: f32) -> El {
    let secs = zanzo_core::to_secs(r.to - r.from);
    let words = if s.busy == Some(Busy::Save) {
        tr("Saving…", "保存中…").into()
    } else if !r.changed() {
        tr("Saved", "保存済み").into()
    } else if secs < 10.0 {
        tf!("Save {secs:.1} s", "{secs:.1}秒を保存")
    } else if secs < 60.0 {
        tf!("Save {secs:.0} s", "{secs:.0}秒を保存")
    } else {
        let long = clock_text(r.to - r.from, false);
        tf!("Save {long}", "{long} を保存")
    };
    if s.busy.is_none() && r.changed() {
        filled(s, "save", words, width).help("Enter").on_press(|s: &mut State| work::save(s, false))
    } else {
        el().key("save").role("button").label(words.clone()).disabled(true).w(width).h(52.0).center().radius(10.0).continuous_corners().fill(CELL).child(text(words).font(STRONG).color(SECOND))
    }
}

const STRIP_H: f32 = 52.0;
/// つまみの幅。残す範囲の外側に付けるので、端のコマを隠さない。
const KNOB: f32 = 14.0;
/// 枠の線。つかむと、長さを変えずに範囲ごと動く。
const RAIL: f32 = 3.0;

fn strip(s: &State, r: &Reel) -> El {
    let ink = tint(s);
    let (a, b) = (r.place(r.from), r.place(r.to));
    let mut film = el().key("film").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).clip_rounded(0.0).a11y_hidden();
    let step = r.step();
    for t in r.tile_times() {
        let (x, end) = (r.place(t), r.place(t + step));
        if let Some(f) = r.tile(t) {
            film = film.child(el().key(format!("tile{t}")).absolute_frac(x, 0.0).w_frac(end - x + 0.001).h_full().pixels_fit(f, SurfaceFit::Fill));
        }
    }
    let shade = |x: f32, end: f32| {
        el().absolute_frac(x.clamp(0.0, 1.0), 0.0).w_frac((end.clamp(0.0, 1.0) - x.clamp(0.0, 1.0)).max(0.0)).h_full().fill(Color::BLACK.alpha(0.55))
    };
    film = film.child(shade(0.0, a).key("before")).child(shade(b, 1.0).key("after"));
    let mut e = el().key("inner").pin(Some(KNOB), Some(0.0), Some(KNOB), Some(0.0)).child(film);
    for (i, m) in r.marks.iter().enumerate() {
        let x = r.place(*m);
        if (0.0..=1.0).contains(&x) {
            e = e.child(el().key(format!("mark{i}")).absolute_frac(x, 0.0).size(0.0, 0.0).child(el().absolute(-3.0, 6.0).size(6.0, 6.0).radius(3.0).fill(LABEL)).a11y_hidden());
        }
    }
    let (left, right) = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
    if right > left {
        for (key, y) in [("over", 0.0), ("under", (STRIP_H - RAIL) / STRIP_H)] {
            e = e.child(el().key(key).absolute_frac(left, y).w_frac(right - left).h(RAIL).fill(ink).cursor(Cursor::Grab).a11y_hidden());
        }
    }
    // 山形の印は、つまみを動かす向き
    let mark = |x: f32, d: f32| Shape::new().line([x + d, 20.0], [x - d, 26.0], 2.0, LineCap::Round, Color::BLACK).line([x - d, 26.0], [x + d, 32.0], 2.0, LineCap::Round, Color::BLACK);
    for (key, x, side, corners, d) in [("from", a, -KNOB, [8.0, 0.0, 0.0, 8.0], 1.8), ("to", b, 0.0, [0.0, 8.0, 8.0, 0.0], -1.8)] {
        if (0.0..=1.0).contains(&x) {
            let knob = el().size(KNOB, STRIP_H).absolute(side, 0.0).corners(corners).fill(ink).cursor(Cursor::ResizeEw).shape(mark(KNOB / 2.0, d));
            e = e.child(el().key(key).absolute_frac(x, 0.0).size(0.0, STRIP_H).child(knob).a11y_hidden());
        }
    }
    e = e.child(el().key("head").absolute(-1.5, -3.0).size(3.0, STRIP_H + 6.0).radius(1.5).fill(LABEL).live_offset(&s.moving.strip).a11y_hidden());
    let e = e.on_layout(|s: &mut State, [_, _, w, _]| {
        s.moving.strip_w = w;
        with(s, |r, m| r.show_now(m));
    });
    // つまみは帯の外側に付くので、その分だけ広く受け取る
    let e = el().key("strip").role("slider").label(tr("Part to keep", "残す範囲")).grow(1.0).h(STRIP_H).cursor(Cursor::Pointer)
        .child(el().key("well").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(8.0).continuous_corners().fill(WELL).a11y_hidden())
        .child(e);
    e.on_drag(drag_strip).on_wheel(|s: &mut State, w: WheelEvent, tx: &mut Tx| {
        let width = s.moving.strip_w.max(1.0);
        let Some(r) = &mut s.reel else { return false };
        tx.instant();
        if w.mods.ctrl {
            r.zoom(((w.x - KNOB) / width).clamp(0.0, 1.0), if w.dy > 0.0 { 0.8 } else { 1.25 });
        } else {
            let turn = if w.dy.abs() > w.dx.abs() { w.dy } else { w.dx };
            r.pan(-turn / width * 1.5);
        }
        true
    })
}

fn drag_strip(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    let Some(r) = &mut s.reel else { return };
    tx.instant();
    let view = r.view;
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
    r.show_now(&s.moving);
    // 位置を動かしただけなら、画面を組み直さない
    if d.phase == Phase::Move && r.grab == Some(Grab::Head) && r.view == view {
        tx.live_only();
        tx.request_poll();
    }
    if done {
        r.grab = None;
    }
}

/// 録画全体の中で、残す範囲がどこにあるか。押した所へ範囲が動く。
fn whole(st: &State, r: &Reel) -> El {
    let (s, e) = r.span();
    let len = (e - s).max(1) as f64;
    let at = move |t: Ticks| ((t - s) as f64 / len) as f32;
    const H: f32 = 4.0;
    let cut = el().key("cut").absolute_frac(at(r.from), 0.0).w_frac((at(r.to) - at(r.from)).max(0.006)).h_full().radius(H / 2.0).fill(tint(st)).a11y_hidden();
    // 帯に全部が出ているなら、同じことを2度は見せない
    let zoomed = r.view != (s, e);
    // 帯に見えているのは、全体のうちのここ
    let seen = el().key("seen").absolute_frac(at(r.view.0), 0.0).w_frac(at(r.view.1) - at(r.view.0)).h_full().radius(H / 2.0).fill(THUMB).a11y_hidden();
    let mut bar = el().w_full().h(H).radius(H / 2.0).fill(TRACK).child(seen).child(cut);
    for (i, m) in r.marks.iter().enumerate().filter(|(_, m)| (s..=e).contains(*m)) {
        bar = bar.child(el().key(format!("mark{i}")).absolute_frac(at(*m), 0.0).size(H, H).radius(H / 2.0).fill(LABEL).a11y_hidden());
    }
    if !zoomed {
        bar = el().w_full().h(H);
    }
    let hit = el().key("whole").role("slider").label(tr("Whole recording", "録画全体")).w_full().py(5.0).cursor(Cursor::Pointer).child(bar);
    let hit = if zoomed { hit } else { hit.cursor(Cursor::Default) };
    let hit = hit.on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
        // 線を出していないときは、何もしない
        let Some(r) = s.reel.as_mut().filter(|_| zoomed) else { return };
        tx.instant();
        if d.phase == Phase::Down {
            r.player.pause();
        }
        let (a, b) = r.span();
        let t = a + ((b - a) as f64 * f64::from((d.x / d.w.max(1.0)).clamp(0.0, 1.0))) as Ticks;
        // 見ている所と、残す所を離さない
        r.slide(t - (r.to - r.from) / 2);
        r.go((r.from + r.to) / 2);
        r.seek(r.from, d.phase == Phase::Up);
        r.show_now(&s.moving);
    });
    let edge = |t: Ticks| text(r.label(t, false)).font(CLOCK).color(SECOND);
    // 線は、上の帯とちょうど同じ幅。時刻はその下の両端
    col().key("overview").grow(1.0).child(hit).child(row().w_full().h(14.0).items_center().child(edge(s)).child(el().grow(1.0)).child(edge(e)))
}

fn with(s: &mut State, f: impl FnOnce(&mut Reel, &crate::state::Moving)) {
    if let Some(r) = &mut s.reel {
        f(r, &s.moving);
    }
}

// ───────── 一覧 ─────────

/// 3列。左右は、見出しや他のページと同じ線にそろえる。大きさは隙間を含む。
const TILE: (f32, f32) = (312.0, 179.0);
/// 絵どうしの隙間。
const GAP: f32 = 8.0;

fn library(s: &State) -> El {
    let page = col().key("library").w_full().grow(1.0).min_h(0.0).children(importer(s));
    if s.clips.is_empty() {
        let key = zanzo_pc::key_label(&s.config.keys.save_last);
        let words = match key.is_empty() {
            true => tr("No clips yet", "クリップはまだありません").into(),
            false => tf!("Press {key} in a game to save a clip. They appear here.", "ゲーム中に {key} を押すとクリップが保存され、ここに並びます"),
        };
        return page.child(col().w_full().grow(1.0).center().child(text(words).font(BODY).color(SECOND)));
    }
    // 日付ごとに区切る。(見出し, 最初のクリップの番号, 本数)
    let mut days: Vec<(String, usize, usize)> = Vec::new();
    for (i, c) in s.clips.iter().enumerate() {
        let name = day(c.info.recorded_ms);
        match days.last_mut() {
            Some(d) if d.0 == name => d.2 += 1,
            _ => days.push((name, i, 1)),
        }
    }
    let sections: Vec<_> = days.iter().map(|d| GridSection { count: d.2, header_height: Some(44.0), sticky: false }).collect();
    let days = Rc::new(days);
    let (keys, seen) = (days.clone(), days.clone());
    // 右端の隙間は、右の余白にはみ出させる
    let grid = col().key("grid").ml(EDGE).w(TILE.0 * 3.0)
        .virtual_grid_sections(
            sections,
            TILE,
            move |s: &State, item| match item {
                GridSectionItem::Header(i) => Cow::Owned(format!("day {}", keys.get(i).map_or("", |d| d.0.as_str()))),
                GridSectionItem::Tile { section, index } => Cow::Borrowed(keys.get(section).and_then(|d| s.clips.get(d.1 + index)).map_or("", |c| c.id.as_str())),
            },
            move |s: &State, item| match item {
                GridSectionItem::Header(i) => row().w_full().h(44.0).items_center().child(text(days.get(i).map_or(String::new(), |d| d.0.clone())).font(STRONG).color(LABEL)),
                GridSectionItem::Tile { section, index } => days.get(section).and_then(|d| s.clips.get(d.1 + index)).map_or_else(el, |c| tile(s, c)),
            },
        )
        .virtual_grid_cols(3)
        .on_visible_rows(move |s: &mut State, r| {
            // 見出しも1つと数えた番号から、クリップの番号に直す
            let clip = |flat: usize| {
                let mut at = 0;
                for d in seen.iter() {
                    if flat <= at + d.2 {
                        return d.1 + flat.saturating_sub(at + 1);
                    }
                    at += d.2 + 1;
                }
                seen.last().map_or(0, |d| d.1 + d.2)
            };
            let r = clip(r.start)..clip(r.end);
            let changed = s.visible != r;
            s.visible = r;
            changed
        });
    page.child(col().key("scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(grid))
}

fn day(ms: i64) -> String {
    if ms <= 0 {
        return tr("Unknown date", "日付なし").into();
    }
    let (y, m, d, _) = zanzo_core::civil(ms / 1000 + zanzo_pc::paths::utc_offset(ms));
    let month = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][(m - 1).clamp(0, 11) as usize];
    tf!("{month} {d}, {y}", "{y}年{m}月{d}日")
}

fn importer(s: &State) -> Option<El> {
    let t = &s.import.tally;
    let (done, found, size) = (t.done, t.found, size_text(t.bytes));
    let line = if s.import.running {
        cell("importing", tr("Importing from Steam", "Steam から取り込んでいます")).child(text(format!("{done} / {found}")).font(BODY).color(SECOND))
    } else if found > 0 {
        cell("import", tf!("{found} clips from Steam, {size}", "Steam のクリップ {found}本、{size}")).child(link("go", tr("Import", "取り込む"), tint(s)).on_press(work::import))
    } else {
        return None;
    };
    Some(col().w_full().px(EDGE).pt(4.0).pb(8.0).child(group("steam", vec![line])))
}

fn tile(s: &State, c: &Clip) -> El {
    let id = c.id.clone();
    let picture = el().key("open").role("button").label(c.info.name.clone()).size(TILE.0 - GAP, TILE.1 - GAP).radius(10.0).fill(CELL).cursor(Cursor::Pointer).on_press(move |s: &mut State| {
        if let Some(c) = s.clips.iter().find(|c| c.id == id).cloned() {
            work::open_clip(s, c);
        }
    });
    let picture = match s.covers.get(&c.id).and_then(Option::as_ref) {
        Some(p) => picture.pixels_fit(p, SurfaceFit::Fill),
        None => picture,
    };
    let length = text(clock_text(c.to() - c.from(), false)).font(PICK.features("'tnum' 1")).color(LABEL);
    let length = el().pin(None, None, Some(6.0), Some(6.0)).px(5.0).py(1.0).radius(4.0).fill(Color::BLACK.alpha(0.45)).child(length);
    // 乗せたときだけ出る。開かずに、そのままコピーできる
    let one = c.clone();
    let copy = el().key("copy").role("button").label(tr("Copy", "コピー")).help(tr("Copy", "コピー")).pin(None, Some(6.0), Some(6.0), None).size(32.0, 32.0).radius(8.0).continuous_corners()
        .fill(CELL).press_fill(PRESSED).cursor(Cursor::Pointer).group_opacity(0.0, 1.0).shape(sheets([9.0, 8.0], 14.0)).on_press(move |s: &mut State| work::copy_clip(s, one.clone()));
    el().size(TILE.0, TILE.1).child(picture.hover_group().child(length).child(copy))
}

// ───────── 設定 ─────────

fn settings(s: &State) -> El {
    let c = &s.draft.config;
    let pick = |key: &'static str, name: &'static str, items: &'static [(u32, &'static str)], now: u32, set: fn(&mut Config, u32)| {
        let all: Vec<_> = items.iter().map(|&(v, n)| (n, v == now)).collect();
        // 設定ファイルで独自の値にしてあれば、その値を見せる
        if !all.iter().any(|x| x.1) {
            return cell(key, name).child(text(format!("{now}")).font(BODY).color(SECOND));
        }
        cell(key, name).child(segmented("pick", (320.0, 30.0), &all, |i, b| {
            let v = items[i].0;
            b.on_press(move |s: &mut State| {
                set(&mut s.draft.config, v);
                work::apply(s);
            })
        }))
    };
    let flip = |key: &'static str, name: &'static str, on: bool, set: fn(&mut Config, bool)| {
        cell(key, name).child(switch(s, on).label(name).on_press(move |s: &mut State| {
            set(&mut s.draft.config, !on);
            work::apply(s);
        }))
    };
    let key = |i: usize, name: &'static str, now: &str| {
        let now = zanzo_pc::key_label(now);
        let (words, ink) = match s.capturing == Some(i) {
            true => (tr("Press a key…", "キーを押してください…"), tint(s)),
            false if now.is_empty() => (tr("Off", "なし"), SECOND),
            false => (&*now, SECOND),
        };
        detail(format!("key{i}"), name, words, ink).on_press(move |s: &mut State| work::begin_capture(s, i))
    };
    let l = usize::from(zanzo_core::lang::japanese());
    let mut games = vec![flip("auto", tr("Record games automatically", "ゲームを自動で録る"), c.auto_games, |c, on| c.auto_games = on)];
    if let Some(g) = s.playing.as_ref().filter(|_| c.auto_games) {
        games.push(cell("playing", g.name.clone()).child(link("refuse", tr("Don’t record", "録らない"), tint(s)).on_press(work::refuse_game)));
    }
    if let Some(g) = &s.guest {
        games.push(cell("guest", g.name.clone()).child(link("add", tr("Record", "録画する"), tint(s)).on_press(work::add_game)));
    }
    games.extend(c.games.iter().enumerate().map(|(i, g)| {
        let words = if g.record { tr("Remove", "外す") } else { tr("Record again", "また録る") };
        cell(format!("game{i}"), g.name.clone()).child(link("drop", words, tint(s)).on_press(move |s: &mut State| {
            s.draft.config.games.remove(i);
            work::apply(s);
        }))
    }));
    let mut groups = [
        (tr("Recording", "録画"), Some(tr("The microphone is kept apart, so each clip can have your voice or not. Changes start a new recording when you go back to the game.", "マイクは別に録り、自分の声を入れるかはクリップごとに選べます。ここを変えると、ゲームに戻ったときに録画を始め直します。")), vec![
            pick("keep", tr("Replay length", "さかのぼれる長さ"), MINUTES[l], c.keep_minutes, |c, v| c.keep_minutes = v),
            pick("quality", tr("Quality", "画質"), QUALITY[l], c.video.quality, |c, v| c.video.quality = v),
            pick("size", tr("Resolution", "解像度"), &[(720, "720p"), (1080, "1080p"), (1440, "1440p")], c.video.height, |c, v| c.video.height = v),
            pick("fps", tr("Frame rate", "フレームレート"), &[(30, "30"), (60, "60"), (120, "120")], c.video.fps, |c, v| c.video.fps = v),
            pick("codec", tr("Format", "形式"), &[(0, "H.264"), (1, "HEVC")], u32::from(c.video.codec == Codec::Hevc), |c, v| c.video.codec = if v == 1 { Codec::Hevc } else { Codec::H264 }),
            pick("sound", tr("Sound", "音"), SOUND[l], if !c.audio.enabled { 0 } else { 1 + u32::from(!c.audio.only_game) }, |c, v| (c.audio.enabled, c.audio.only_game) = (v > 0, v == 1)),
            flip("mic", tr("Microphone", "マイク"), c.audio.mic, |c, on| c.audio.mic = on),
        ]),
        (tr("Games", "録画するゲーム"), Some(tr("Finds Steam, Epic and Riot games. To add another, open this page from inside the game.", "Steam・Epic・Riot のゲームを見つけます。他は、そのゲームの中でこの画面を開くと、ここから加えられます。")), games),
        (tr("Keys", "キー"), None, vec![
            key(0, tr("Save a clip in a game", "ゲーム中にクリップを保存"), &c.keys.save_last),
            // 欲しい人だけのもの。しおりのキーは、設定ファイルでだけ決められる
            key(1, tr("Copy a clip in a game", "ゲーム中にクリップをコピー"), &c.keys.copy_last),
            key(2, tr("Open Zanzo", "Zanzo を開く"), &c.keys.overlay),
        ]),
        (tr("Clips", "クリップ"), Some(tr("Discord takes 20 MB, or 50 MB with Nitro Basic. Longer copies are made smaller to fit.", "Discord は無料で 20 MB、Nitro Basic で 50 MB まで。超える長さは、収まるように小さくしてコピーします。")), vec![
            pick("length", tr("Clip length", "保存キーで残す長さ"), SECONDS[l], c.last_seconds, |c, v| c.last_seconds = v),
            pick("extra", tr("Extra at each end", "前後の余白"), SPARE[l], c.margin_seconds, |c, v| c.margin_seconds = v),
            pick("limit", tr("Copy size limit", "コピーの大きさの上限"), LIMIT[l], c.copy_mb, |c, v| c.copy_mb = v),
            pick("volume", tr("Sound when saved", "保存したときの音"), VOLUME[l], c.overlay.volume, |c, v| c.overlay.volume = v),
            detail("folder", tr("Folder", "保存先"), c.clips.display().to_string(), SECOND).on_press(work::pick_folder),
        ]),
        ("Zanzo", None, vec![
            pick("language", "Language / 言語", AUTO[l], c.language as u32, |c, v| c.language = [Language::Auto, Language::En, Language::Ja][v as usize]),
        ]),
    ];
    if !c.audio.enabled {
        // 音を録らないなら、マイクも録らない
        groups[0].2.pop();
    }
    let list = groups.into_iter().enumerate().map(|(i, (name, about, rows))| {
        col().key(format!("part{i}")).w_full().gap(8.0).child(row().px(EDGE).child(text(name).font(FOOT).color(SECOND))).children((!rows.is_empty()).then(|| group("group", rows)))
            .children(about.map(|t| row().w_full().px(EDGE).child(text(t).font(FOOT).color(SECOND).wrap().grow(1.0))))
    });
    col().key("settings").w_full().grow(1.0).min_h(0.0).items_center().scroll(ScrollSpec::default()).child(col().w(680.0).pt(14.0).pb(32.0).gap(26.0).children(list))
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
