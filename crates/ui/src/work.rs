//! 画面を止めずに行う仕事。別スレッドで行い、結果を画面のスレッドで受け取る。

use crate::{pc, stills};
use crate::state::{Busy, Draft, Origin, Page, Reel, Saved, Sessions, State, Tone};
use rune::{Key, KeyEvent, Tx};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use zanzo_core::clip::{self, Clip, New};
use zanzo_core::config::Config;
use zanzo_core::protocol::{Event, Request};
use zanzo_core::lang::tr;
use zanzo_core::{SECOND, Ticks, ring, tf};
use zanzo_pc::{games, link, paths, share};

type Done = Box<dyn FnOnce(&mut State, &mut Tx) + Send>;
/// 裏で動いている仕事の数。0になるまで、プロセスを終わらせない。
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
pub fn active() -> bool {
    ACTIVE.load(Relaxed) > 0
}
static DONE: Mutex<Vec<Done>> = Mutex::new(Vec::new());

fn spawn<R: Send + 'static>(s: &State, work: impl FnOnce() -> R + Send + 'static, done: impl FnOnce(&mut State, R, &mut Tx) + Send + 'static) {
    struct Count;
    impl Drop for Count {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Relaxed);
        }
    }
    let waker = s.waker.clone();
    ACTIVE.fetch_add(1, Relaxed);
    let count = Count;
    let _job = std::thread::spawn(move || {
        let _count = count;
        let r = work();
        post(&waker, move |s, tx| done(s, r, tx));
    });
    // 開発機で画像にするときは時間が早回しなので、終わるまで待つ
    #[cfg(not(windows))]
    _job.join().ok();
}

fn post(waker: &Option<rune::Waker>, f: impl FnOnce(&mut State, &mut Tx) + Send + 'static) {
    DONE.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
    if let Some(w) = waker {
        w();
    }
}

/// 終わった仕事の結果を受け取る。
pub fn collect(s: &mut State, tx: &mut Tx) -> bool {
    let done = std::mem::take(&mut *DONE.lock().unwrap_or_else(|e| e.into_inner()));
    let any = !done.is_empty();
    done.into_iter().for_each(|f| f(s, tx));
    any
}

fn seconds(n: u32) -> Ticks {
    Ticks::from(n) * SECOND
}

fn load(s: &mut State, work: impl FnOnce() -> anyhow::Result<Option<Reel>> + Send + 'static) {
    s.stash();
    s.turn += 1;
    let turn = s.turn;
    s.busy = Some(Busy::Load);
    spawn(s, work, move |s, r, _| {
        if s.turn == turn {
            s.open(r);
        }
    });
}

/// リプレイのページへ移る。開いているものがあれば、そのまま使う。
pub fn replay(s: &mut State) {
    if s.reel.as_ref().is_some_and(|r| matches!(r.origin, Origin::Live)) {
        s.go(Page::Edit);
        status(s);
    } else {
        live(s);
    }
}

/// 今の（または最後の）録画を開く。
pub fn live(s: &mut State) {
    record(s, None);
    status(s);
}

/// 残っている録画のうちの1つを開く。
pub fn record(s: &mut State, session: Option<u64>) {
    s.go(Page::Edit);
    let c = s.config.clone();
    load(s, move || {
        // 録画していなければ、残っている分だけを見せる
        link::ask(&Request::Flush).ok();
        let dir = match link::ask(&Request::Status) {
            Ok(Event::Status(s)) if !s.buffer.is_empty() => s.buffer.into(),
            _ => c.buffer.clone(),
        };
        let all = ring::sessions(&dir);
        let Some(i) = session.and_then(|n| all.iter().position(|x| *x == n)).or(all.len().checked_sub(1)) else { return Ok(None) };
        let (m, f) = ring::snapshot_of(&dir, all[i], c.keep())?;
        let mut r = Reel::new(Origin::Live, m, f, ring::marks(&dir, all[i]), seconds(c.last_seconds), c.audio.voice)?;
        r.sessions = Sessions { this: all[i], older: i.checked_sub(1).map(|i| all[i]), newer: all.get(i + 1).copied() };
        Ok(Some(r))
    });
}

pub fn status(s: &State) {
    spawn(s, || link::ask(&Request::Status), |s, r, _| {
        s.status = match r {
            Ok(Event::Status(x)) => x,
            Ok(_) => return,
            // 説明用の画像を作るとき
            Err(_) if cfg!(not(windows)) => return,
            Err(e) => {
                zanzo_pc::log("ui", &format!("{e:#}"));
                zanzo_core::protocol::Status { trouble: Some(tr("Zanzo isn't recording. Start it again.", "録画が止まっています。Zanzo を起動し直してください。").into()), ..Default::default() }
            }
        };
        // 新しい不調は、一度はっきり知らせる
        if s.status.trouble != s.told {
            s.told = s.status.trouble.clone();
            if let Some(t) = s.told.clone() {
                s.say(t, Tone::Bad);
            }
        }
    });
}

pub fn open_clip(s: &mut State, c: Clip) {
    if s.saved().is_some_and(|o| o.id == c.id && o.from() == c.from() && o.to() == c.to() && o.voice() == c.voice()) {
        return s.go(Page::Edit);
    }
    s.go(Page::Edit);
    load(s, move || {
        let (m, f, marks) = (c.media()?, c.info.format.clone(), c.info.marks.clone());
        Reel::new(Origin::Saved(c), m, f, marks, 0, true).map(Some)
    });
}

/// 今の選択範囲を保存する。クリップを開いているときは、そのクリップを切り直す。
pub fn save(s: &mut State, as_new: bool) {
    if !s.usable() {
        return;
    }
    let Some(r) = s.reel.as_ref().filter(|_| s.busy.is_none()) else { return };
    let (origin, from, to, voice) = (r.origin.clone(), r.from, r.to, r.voice);
    let (media, format, marks, c) = (r.media.clone(), r.format.clone(), r.marks.clone(), s.config.clone());
    let recut = matches!(origin, Origin::Saved(_)) && !as_new;
    // 同じものを2回保存しない
    if !as_new && !r.changed() {
        return;
    }
    s.busy = Some(Busy::Save);
    let range = s.take_range();
    let work = move || -> anyhow::Result<Clip> {
        match origin {
            Origin::Saved(mut old) if recut => {
                old.recut(from, to, voice)?;
                Ok(old)
            }
            Origin::Saved(old) => old.save_as(&old.info.name, from, to, voice),
            Origin::Live => {
                let margin = seconds(c.margin_seconds);
                let m = media.slice(from - margin, to + margin)?;
                let name = zanzo_pc::stamp(format.epoch_ms + to / 10_000);
                let new = New { media: &m, format: &format, name, from, to, voice, marks: &marks, origin: None, note: None };
                let clip = Clip::create(&paths::shelf(&c)?, new)?;
                if let Err(e) = zanzo_pc::after_save(&c, &clip.path()) {
                    zanzo_pc::log("ui", &format!("{e:#}"));
                }
                Ok(clip)
            }
        }
    };
    // ゲームに戻った後で終わることもあるので、結果は音でも知らせる
    let work = || {
        let r = work();
        link::ask(&Request::Report { ok: r.is_ok() }).ok();
        r
    };
    spawn(s, work, move |s, r, _| {
        s.busy = None;
        match r {
            Ok(c) => {
                s.say(tr("Saved", "保存しました"), Tone::Good);
                match s.reel.as_mut().map(|r| (&r.origin, &mut r.saved)) {
                    // 保存した範囲を覚え、同じものを2回保存しない
                    Some((Origin::Live, saved)) => *saved = Some(Saved { from, to, voice }),
                    // 別に保存したら、できたほうを開く。元のクリップを続けて切ってしまわないように
                    Some((Origin::Saved(o), _)) if as_new || o.id == c.id => {
                        s.reel = None;
                        if s.page == Page::Edit {
                            open_clip(s, c);
                        }
                    }
                    _ => {}
                }
            }
            Err(e) => {
                if let Some(range) = range {
                    s.put_back(range);
                }
                s.say(tf!("Not saved: {e:#}", "保存できませんでした: {e:#}"), Tone::Bad);
            }
        }
    });
}

/// 選んでいる所を、保存しないでコピーする。
pub fn copy(s: &mut State) {
    let Some(r) = s.reel.as_ref() else { return };
    let (media, range, voice) = (r.media.clone(), (r.from, r.to), r.voice);
    let name = match &r.origin {
        Origin::Live => format!("{} {}", r.format.game, zanzo_pc::stamp(r.format.epoch_ms + r.to / 10_000)),
        Origin::Saved(c) => c.info.name.clone(),
    };
    let c = s.config.clone();
    copy_made(s, move || share::make(&c, &media, range, voice, &name));
}
/// 保存してあるクリップをコピーする。
pub fn copy_clip(s: &mut State, clip: Clip) {
    let c = s.config.clone();
    copy_made(s, move || {
        // 上限に収まっているなら、そのファイル自体を渡す
        if c.copy_mb == 0 || clip.info.shown_bytes() <= u64::from(c.copy_mb) * 1_000_000 {
            return Ok(clip.path());
        }
        share::make(&c, &clip.media()?, (clip.from(), clip.to()), clip.voice(), &clip.info.name)
    });
}
fn copy_made(s: &mut State, make: impl FnOnce() -> anyhow::Result<std::path::PathBuf> + Send + 'static) {
    if s.copying {
        return s.say(tr("Still copying the last one. Press again when it is done.", "前のコピーがまだ終わっていません。終わったら、もう一度押してください。"), Tone::Bad);
    }
    s.copying = true;
    s.say(tr("Copying…", "コピーしています…"), Tone::Good);
    let work = move || {
        let r = make().and_then(|p| {
            share::copy(&p)?;
            Ok(std::fs::metadata(p)?.len())
        });
        // ゲームに戻った後で終わることもあるので、結果は音でも知らせる
        link::ask(&Request::Report { ok: r.is_ok() }).ok();
        r
    };
    spawn(s, work, move |s, r, _| {
        s.copying = false;
        match r {
            Ok(size) => {
                let size = crate::state::size_text(size);
                s.say(tf!("Copied, {size}. Paste it anywhere.", "コピーしました（{size}）。そのまま貼れます。"), Tone::Good);
            }
            Err(e) => s.say(format!("{e:#}"), Tone::Bad),
        }
    });
}

/// 自分の声を入れる・抜く。
pub fn toggle_voice(s: &mut State) {
    let waker = s.waker.clone();
    let Some(r) = s.reel.as_mut().filter(|r| r.has_voice() && s.busy.is_none()) else { return };
    let only_voice = !r.changed();
    let voice = !r.voice;
    if let Err(e) = r.set_voice(voice, waker) {
        return s.say(format!("{e:#}"), Tone::Bad);
    }
    match r.origin {
        // 次からも同じにする。ゲーム中のキーでの保存とコピーも、これに従う
        Origin::Live => {
            s.draft.config.audio.voice = voice;
            apply(s);
        }
        // 抜いたつもりで元のファイルを送ってしまわないよう、すぐ書き換える。画質は変わらない
        Origin::Saved(_) if only_voice => save(s, false),
        Origin::Saved(_) => {}
    }
}

pub fn library(s: &mut State) {
    s.go(Page::Library);
    // 設定が読めないと、保存先が分からない
    if !s.usable() {
        return;
    }
    let c = s.config.clone();
    spawn(s, move || clip::list(&paths::shelf(&c)?), |s, r, _| match r {
        Ok(v) => s.clips = v,
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
    if !s.import.scanned && !s.import.running {
        s.import.scanned = true;
        let c = s.config.clone();
        spawn(s, move || zanzo_pc::steam(&c, false, None, |_| true), |s, r, _| s.import.tally = r.unwrap_or_default());
    }
}

pub fn delete(s: &mut State) {
    s.doomed = false;
    let Some(c) = s.saved().cloned() else { return };
    let id = c.id.clone();
    spawn(s, move || pc::trash(&c.files()), move |s, r, _| match r {
        Ok(()) if s.saved().is_some_and(|c| c.id == id) => {
            s.reel = None;
            if s.page == Page::Edit {
                library(s);
            }
        }
        Ok(()) => {}
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
}

pub fn rename(s: &mut State) {
    let (Some(name), Some(mut c)) = (s.naming.take(), s.saved().cloned()) else { return };
    spawn(s, move || c.rename(&name.text).map(|()| c), |s, r, _| match r {
        // 開いているファイルは、名前が変わってもそのまま読める。開き直さない
        Ok(c) => {
            if let Some(Origin::Saved(o)) = s.reel.as_mut().map(|r| &mut r.origin).filter(|o| matches!(o, Origin::Saved(x) if x.id == c.id)) {
                *o = c;
            }
        }
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
}

/// 帯の、足りない絵を作る。待つ必要があれば、残り秒数を返す。
pub fn tiles(s: &mut State, clock: f64) -> Option<f64> {
    let r = s.reel.as_mut().filter(|_| s.page == Page::Edit)?;
    let times = match r.missing_tiles(clock) {
        Ok(t) if t.is_empty() => return None,
        Ok(t) => t,
        Err(wait) => return Some(wait),
    };
    // 端のコマは暗転などが多いので、間隔の真ん中の絵を使う
    let (media, half, turn) = (r.media.clone(), r.step() / 2, s.turn);
    let work = move || {
        let at: Vec<_> = times.iter().map(|t| (t + half).min(media.end)).collect();
        let made = stills::make(&media, &at, 200);
        (times, made)
    };
    spawn(s, work, move |s, (times, made), _| {
        if let Some(r) = s.reel.as_mut().filter(|_| s.turn == turn) {
            r.set_tiles(times.into_iter().zip(made));
        }
    });
    None
}

/// 一覧の、見えている所の絵を作る。
pub fn covers(s: &mut State) {
    let clips = s.missing_covers();
    if clips.is_empty() {
        return;
    }
    s.making_covers = true;
    let work = move || {
        let one = |c: &Clip| {
            let m = c.media().ok()?;
            stills::make(&m, &[c.from() + (c.to() - c.from()) * 2 / 5], 480).pop()?
        };
        clips.iter().map(|c| (c.id.clone(), one(c))).collect::<Vec<_>>()
    };
    spawn(s, work, |s, made, _| {
        s.making_covers = false;
        for (id, p) in made {
            if let Some(slot) = s.covers.get_mut(&id) {
                *slot = p;
            }
        }
    });
}

pub fn import(s: &mut State) {
    if !s.usable() || s.import.running {
        return;
    }
    s.import.running = true;
    let (c, waker) = (s.config.clone(), s.waker.clone());
    spawn(
        s,
        move || {
            zanzo_pc::steam(&c, true, None, |t| {
                let t = t.clone();
                post(&waker, move |s, _| s.import.tally = t);
                true
            })
        },
        |s, r, _| {
            s.import.running = false;
            match r {
                Ok(t) => {
                    for f in &t.failed {
                        zanzo_pc::log("ui", &format!("Steam import: {f}"));
                    }
                    let (ok, bad) = (t.done - t.failed.len(), t.failed.len());
                    if bad == 0 {
                        s.say(tf!("Imported {ok} clips", "{ok}本を取り込みました"), Tone::Good);
                    } else {
                        s.say(tf!("Imported {ok} clips. {bad} could not be read", "{ok}本を取り込みました。{bad}本は読めませんでした"), Tone::Bad);
                    }
                }
                Err(e) => s.say(format!("{e:#}"), Tone::Bad),
            }
            s.import.scanned = false;
            if s.page == Page::Library {
                library(s);
            }
        },
    );
}

/// 設定を書いて、録画側に伝える。今回変えたキーが使えなければ、元に戻す。
fn store(c: &Config, old: &Config) -> anyhow::Result<()> {
    let file = paths::config_file()?;
    c.save(&file).map_err(|e| {
        zanzo_pc::log("ui", &format!("settings: {e:#}"));
        anyhow::anyhow!(tr("Couldn't save the settings", "設定を保存できません"))
    })?;
    // 録画側がいなければ、書くだけ
    if link::ask(&Request::Status).is_err() {
        return Ok(());
    }
    let Event::Reloaded { bad_keys } = link::ask(&Request::Reload)? else { return Ok(()) };
    let keys = |c: &Config| [c.keys.save_last.clone(), c.keys.copy_last.clone(), c.keys.overlay.clone(), c.keys.mark.clone()];
    if let Some(k) = keys(c).into_iter().zip(keys(old)).find(|(a, b)| a != b && bad_keys.contains(a)).map(|x| x.0) {
        old.save(&file)?;
        link::ask(&Request::Reload).ok();
        let k = zanzo_pc::key_label(&k);
        anyhow::bail!(tf!("{k} is used by another app", "{k} は他のアプリが使っています"));
    }
    Ok(())
}

/// 設定を変えたら、すぐ反映する。
pub fn apply(s: &mut State) {
    if !s.usable() {
        s.draft = Draft::new(&s.config);
        return;
    }
    settle(s, s.draft.config.clone());
}

/// キーを手放してもらっている間か。
static RELEASED: AtomicBool = AtomicBool::new(false);

/// 手放していたキーがあれば、元に戻してもらう。
pub fn rehook() {
    if RELEASED.swap(false, Relaxed) {
        std::thread::spawn(|| link::ask(&Request::Reload));
    }
}

pub fn begin_capture(s: &mut State, i: usize) {
    s.capturing = Some(i);
    RELEASED.store(true, Relaxed);
    // 今使っているキーは録画側が先に受け取ってしまうので、手放してもらう
    spawn(s, || link::ask(&Request::ReleaseKeys), |_, _, _| {});
}

/// 設定の並びでの、画面を開くキーの番号。
const OPEN: usize = 2;

/// ショートカットに使える文字。設定に書く形にそろえる。
fn symbol(c: char) -> Option<char> {
    match c {
        c if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase()),
        // 日本語配列では、同じ場所に「^」がある
        '=' | '^' => Some('='),
        '-' | ',' | '.' => Some(c),
        _ => None,
    }
}

/// 押されたキーの、設定での書き方。使えないキーなら `None`。
fn written(e: &KeyEvent) -> Option<String> {
    let name = match &e.key {
        Key::Function(n) => format!("F{n}"),
        Key::Command(c) => symbol(*c)?.to_string(),
        Key::Text(t) => t.chars().next().filter(|_| t.chars().count() == 1).and_then(symbol)?.to_string(),
        _ => return None,
    };
    let m = &e.mods;
    let held = [(m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+"), (m.logo, "Win+")];
    Some(held.into_iter().filter(|h| h.0).map(|h| h.1).collect::<String>() + &name)
}

/// ゲーム中のキーを、画面を開いたままでも同じ意味で使えるようにする。
pub fn game_key(s: &mut State, e: &KeyEvent) -> bool {
    let Some(k) = written(e) else { return false };
    let is = |set: &str| set.eq_ignore_ascii_case(&k);
    if s.page == Page::Edit && is(&s.config.keys.save_last) {
        save(s, false);
    } else if s.page == Page::Edit && is(&s.config.keys.copy_last) {
        copy(s);
    } else {
        return false;
    }
    true
}

/// 押されたキーを、ショートカットにする。
pub fn capture(s: &mut State, e: &KeyEvent) {
    let Some(i) = s.capturing else { return };
    let words = match &e.key {
        Key::Escape => {
            s.capturing = None;
            return rehook();
        }
        // 画面を開くキーだけは、なしにできない
        Key::Backspace if i != OPEN => String::new(),
        _ => {
            let Some(words) = written(e) else { return };
            // 文字だけのキーを取ると、ゲームでもチャットでも使えなくなる
            let bare = !matches!(e.key, Key::Function(_)) && !(e.mods.ctrl || e.mods.alt || e.mods.logo);
            if bare {
                return s.say(tr("Add Ctrl, Alt or Win", "Ctrl・Alt・Win のどれかと組み合わせてください"), Tone::Bad);
            }
            words
        }
    };
    let k = &mut s.draft.config.keys;
    *[&mut k.save_last, &mut k.copy_last, &mut k.overlay, &mut k.mark][i] = words;
    s.capturing = None;
    RELEASED.store(false, Relaxed);
    apply(s);
}

pub fn add_game(s: &mut State) {
    let Some(g) = s.guest.take() else { return };
    games::accept(&mut s.draft.config, &g.path, &g.name);
    s.playing = Some(g);
    apply(s);
}
/// 自動で見つかったゲームを、録らないことにする。
pub fn refuse_game(s: &mut State) {
    let Some(g) = s.playing.take() else { return };
    games::refuse(&mut s.draft.config, &g.path, &g.name);
    s.guest = Some(g);
    apply(s);
}

/// 変えた順に1つずつ書く。追い越されると、古い内容で上書きしてしまう。
///
/// 中身は、録画側が最後に受け入れた設定。だめだったときは、ここへ戻す。
static ORDER: Mutex<Option<Config>> = Mutex::new(None);
pub fn forget_accepted() {
    *ORDER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
static LATEST: AtomicUsize = AtomicUsize::new(0);

fn settle(s: &mut State, c: Config) {
    let old = std::mem::replace(&mut s.config, c.clone());
    let n = LATEST.fetch_add(1, Relaxed) + 1;
    paths::use_language(c.language);
    let work = move || {
        let mut accepted = ORDER.lock().unwrap_or_else(|e| e.into_inner());
        let old = accepted.get_or_insert(old).clone();
        // 後の変更が待っているなら、そちらに全部入っている
        if LATEST.load(Relaxed) != n {
            return Ok(());
        }
        store(&c, &old).map_err(|e| (e, old))?;
        *accepted = Some(c);
        Ok(())
    };
    spawn(s, work, move |s, r, _| {
        let Err((e, old)) = r else { return };
        s.say(format!("{e:#}"), Tone::Bad);
        if LATEST.load(Relaxed) == n {
            s.draft = Draft::new(&old);
            paths::use_language(old.language);
            s.config = old;
        }
    });
}

/// 保存先を選んでもらう。
pub fn pick_folder(s: &mut State) {
    let now = s.config.clips.clone();
    spawn(s, move || pc::pick_folder(&now), |s, r, _| match r {
        Ok(Some(p)) => {
            s.draft.config.clips = p;
            apply(s);
        }
        Ok(None) => {}
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
}

pub fn reveal(s: &mut State, path: &Path) {
    if let Err(e) = pc::reveal(path) {
        s.say(format!("{e:#}"), Tone::Bad);
    }
}
