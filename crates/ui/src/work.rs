//! 画面を止めずに行う仕事。別スレッドで行い、結果を画面のスレッドで受け取る。

use crate::{pc, stills};
use crate::state::{Facts, Job, Origin, Page, Reel, Saved, Sessions, State, Tone};
use crate::keys::{Key, Press};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use zanzo_core::clip::{self, Clip, New};
use zanzo_core::config::{Action, Config};
use zanzo_core::protocol::{Event, Request};
use zanzo_core::lang::tr;
use zanzo_core::progress::during;
use zanzo_core::{SECOND, Ticks, ring, tf};
use zanzo_pc::{games, link, paths, share};

type Done = Box<dyn FnOnce(&mut State) + Send>;
/// 裏で動いている仕事の数。0になるまで、プロセスを終わらせない。
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
pub fn active() -> bool {
    ACTIVE.load(Relaxed) > 0
}
static DONE: Mutex<Vec<Done>> = Mutex::new(Vec::new());

fn spawn<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static, done: impl FnOnce(&mut State, R) + Send + 'static) {
    struct Count;
    impl Drop for Count {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Relaxed);
        }
    }
    ACTIVE.fetch_add(1, Relaxed);
    let count = Count;
    std::thread::spawn(move || {
        let _count = count;
        let r = work();
        post(move |s| done(s, r));
    });
}

/// 画面のスレッドで行うことを頼む。
pub fn post(f: impl FnOnce(&mut State) + Send + 'static) {
    DONE.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
    pc::wake();
}

/// 終わった仕事の結果を受け取る。
pub fn collect(s: &mut State) {
    let done = std::mem::take(&mut *DONE.lock().unwrap_or_else(|e| e.into_inner()));
    done.into_iter().for_each(|f| f(s));
}

fn seconds(n: u32) -> Ticks {
    Ticks::from(n) * SECOND
}

fn load(s: &mut State, work: impl FnOnce() -> anyhow::Result<Option<Reel>> + Send + 'static) {
    s.stash();
    s.turn += 1;
    let turn = s.turn;
    s.loading = true;
    spawn(work, move |s, r| {
        if s.turn == turn {
            s.open(r);
        }
    });
}

/// 開いているものを片付ける。次のものが出るまで、前の映像を残さない。
fn close_reel(s: &mut State) {
    s.stash();
    s.reel = None;
}

/// リプレイのページへ移る。開いているものがあれば、そのまま使う。
pub fn replay(s: &mut State) {
    if s.reel.as_ref().is_some_and(|r| matches!(r.origin, Origin::Live)) {
        s.go(Page::Edit);
        status();
    } else {
        live(s);
    }
}

/// 今の（または最後の）録画を開く。
pub fn live(s: &mut State) {
    record(s, None);
    status();
}

/// 残っている録画のうちの1つを開く。
pub fn record(s: &mut State, session: Option<u64>) {
    s.go(Page::Edit);
    s.opening_clip = false;
    if s.saved().is_some() {
        close_reel(s);
    }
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

pub fn status() {
    spawn(|| link::ask(&Request::Status), |s, r| {
        s.status = match r {
            Ok(Event::Status(x)) => x,
            Ok(_) => return,
            // 説明用の画像を作るとき
            Err(_) if pc::TRIAL => return,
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
    close_reel(s);
    s.opening_clip = true;
    load(s, move || {
        let r = c.open().and_then(|(c, m)| {
            let (f, marks) = (c.info.format.clone(), c.info.marks.clone());
            Reel::new(Origin::Saved(c), m, f, marks, 0, true).map(Some)
        });
        if r.is_err() {
            // 「録画はまだありません」と出しても、分からない
            post(library);
        }
        r
    });
}

/// 今の選択範囲を保存する。クリップを開いているときは、そのクリップを切り直す。
pub fn save(s: &mut State, as_new: bool) {
    if !s.usable() {
        return;
    }
    let Some(r) = s.reel.as_ref().filter(|_| s.saving.is_none()) else { return };
    let (origin, from, to, voice) = (r.origin.clone(), r.from, r.to, r.voice);
    let (media, format, marks, c) = (r.media.clone(), r.format.clone(), r.marks.clone(), s.config.clone());
    let recut = matches!(origin, Origin::Saved(_)) && !as_new;
    // 同じものを2回保存しない
    if !as_new && !r.changed() {
        return;
    }
    let margin = seconds(c.margin_seconds);
    let job = Job::new(false);
    let progress = job.progress.clone();
    // 切り直しでは、余白も全部書き直す
    let (a, b) = if matches!(origin, Origin::Live) { (from - margin, to + margin) } else { r.span() };
    progress.expect(media.weight(a, b, true));
    s.saving = Some(job);
    let key = r.key();
    let range = s.take_range();
    let work = move || -> anyhow::Result<Clip> {
        match origin {
            Origin::Saved(mut old) if recut => {
                old.recut(from, to, voice)?;
                Ok(old)
            }
            Origin::Saved(old) => old.save_as(&old.info.name, from, to, voice),
            Origin::Live => {
                let m = media.slice(from - margin, to + margin)?;
                let name = zanzo_pc::stamp(format.epoch_ms + to / 10_000);
                let new = New { media: &m, format: &format, name, from, to, voice, marks: &marks, origin: None, note: None };
                zanzo_pc::keep(&c, new)
            }
        }
    };
    // ゲームに戻った後で終わることもあるので、結果は音でも知らせる
    let work = move || {
        let r = during(&progress, work);
        link::ask(&Request::Report { ok: r.is_ok() }).ok();
        r
    };
    spawn(work, move |s, r| {
        s.saving = None;
        match r {
            Ok(c) => {
                s.say(tr("Saved", "保存しました"), Tone::Good);
                // 切り直したら、一覧の絵も変わる
                s.covers.remove(&c.id);
                relist(s);
                // 待っている間に、別のものを開いていれば触らない
                let Some(r) = s.reel.as_mut().filter(|r| r.key() == key) else { return };
                match &mut r.origin {
                    // 保存した範囲を覚え、同じものを2回保存しない
                    Origin::Live => r.saved = Some(Saved { from, to, voice }),
                    // 別に保存したら、できたほうを開く。元のクリップを続けて切ってしまわないように
                    Origin::Saved(_) if as_new => {
                        if s.page == Page::Edit {
                            open_clip(s, c);
                        } else {
                            s.reel = None;
                        }
                    }
                    // 開いている中身は変わらない。保存中に動かした範囲も、再生も、そのまま続ける
                    Origin::Saved(o) => *o = c,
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

/// 選んでいる所を、保存しないでコピーする。`small` なら、上限に収まるように縮める。
pub fn copy(s: &mut State, small: bool) {
    let Some(r) = s.reel.as_ref() else { return };
    // 保存したままの範囲なら、そのファイルを渡せば済む
    if let Origin::Saved(c) = &r.origin
        && !r.changed()
    {
        let c = c.clone();
        return copy_clip(s, c, small);
    }
    let small = small && s.is_big(r.weight());
    let (media, range, voice) = (r.media.clone(), (r.from, r.to), r.voice);
    let name = match &r.origin {
        Origin::Live => format!("{} {}", r.format.game, zanzo_pc::stamp(r.format.epoch_ms + r.to / 10_000)),
        Origin::Saved(c) => c.info.name.clone(),
    };
    let c = limited(s, small);
    copy_made(s, small, move |p| share::make(&c, &media, range, voice, &name, share::Pace::Hurry, p));
}
/// 縮めないなら、上限のない設定にする。
fn limited(s: &State, small: bool) -> Config {
    let mut c = s.config.clone();
    if !small {
        c.copy_mb = 0;
    }
    c
}
/// 保存してあるクリップをコピーする。
pub fn copy_clip(s: &mut State, clip: Clip, small: bool) {
    let small = small && s.is_big(clip.info.shown_bytes());
    let c = limited(s, small);
    copy_made(s, small, move |p| {
        let (clip, media) = clip.open()?;
        if !small {
            return Ok(clip.path());
        }
        share::make(&c, &media, (clip.from(), clip.to()), clip.voice(), &clip.info.name, share::Pace::Hurry, p)
    });
}
fn copy_made(s: &mut State, small: bool, make: impl FnOnce(&std::sync::Arc<zanzo_core::progress::Progress>) -> anyhow::Result<std::path::PathBuf> + Send + 'static) {
    if s.copying.is_some() {
        return s.say(tr("Still copying the last one. Press again when it is done.", "前のコピーがまだ終わっていません。終わったら、もう一度押してください。"), Tone::Bad);
    }
    let job = Job::new(small);
    let progress = job.progress.clone();
    s.copying = Some(job);
    s.note = None;
    let work = move || {
        let r = make(&progress).and_then(|p| {
            // 最後の瞬間に中止を押しても、前にコピーしたものを消さない
            anyhow::ensure!(!progress.is_stopped(), "stopped");
            pc::copy(&p)?;
            Ok(std::fs::metadata(p)?.len())
        });
        if progress.is_stopped() && r.is_err() {
            return None;
        }
        // ゲームに戻った後で終わることもあるので、結果は音でも知らせる
        link::ask(&Request::Report { ok: r.is_ok() }).ok();
        Some(r)
    };
    spawn(work, move |s, r| {
        s.copying = None;
        match r {
            Some(Ok(size)) => {
                let size = crate::state::size_text(size);
                s.say(tf!("Copied, {size}. Paste it anywhere.", "コピーしました（{size}）。そのまま貼れます。"), Tone::Good);
            }
            Some(Err(e)) => s.say(format!("{e:#}"), Tone::Bad),
            None => s.say(tr("Canceled", "中止しました"), Tone::Good),
        }
    });
}

/// クリップの情報を調べて出す。
pub fn facts(s: &mut State, clip: Clip) {
    let turn = s.turn;
    let work = move || {
        let (clip, m) = clip.open()?;
        let (size, spare) = clip.bytes();
        // 絵が止まっていた所は間隔が長い。真ん中の値で決める
        let mut gaps: Vec<Ticks> = m.video.samples.iter().map(|s| s.duration).filter(|d| *d > 0).collect();
        gaps.sort_unstable();
        let fps = SECOND as f64 / gaps.get(gaps.len() / 2).copied().unwrap_or(SECOND / 60) as f64;
        let margin = ((clip.from() - m.start).max(0), (m.end - clip.to()).max(0));
        Ok(Facts { size, spare, fps, voiced: m.voiced.is_some(), margin, clip })
    };
    spawn(work, move |s, r: anyhow::Result<Facts>| match r {
        // 待っている間に閉じたら、もう出さない
        Ok(f) if s.turn == turn => s.facts = Some(f),
        Ok(_) => {}
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
}

/// 自分の声を入れる・抜く。
pub fn toggle_voice(s: &mut State) {
    let Some(r) = s.reel.as_mut().filter(|r| r.has_voice() && s.saving.is_none()) else { return };
    let only_voice = !r.changed();
    let voice = !r.voice;
    if let Err(e) = r.restart(voice) {
        return s.say(format!("{e:#}"), Tone::Bad);
    }
    match r.origin {
        // 次からも同じにする。ゲーム中のキーでの保存とコピーも、これに従う
        Origin::Live => {
            s.draft.audio.voice = voice;
            apply(s);
        }
        // 抜いたつもりで元のファイルを送ってしまわないよう、すぐ書き換える。画質は変わらない
        Origin::Saved(_) if only_voice => save(s, false),
        Origin::Saved(_) => {}
    }
}

/// 一覧を読む。
fn list(s: &mut State) {
    let c = s.config.clone();
    s.list_turn += 1;
    let turn = s.list_turn;
    s.listing = true;
    spawn(move || clip::list(&paths::shelf(&c)?), move |s, r| {
        // 後から頼んだほうが新しい
        if s.list_turn != turn {
            return;
        }
        s.listing = false;
        match r {
            // 閉じた後に届いたら、もう要らない
            Ok(v) if s.page == Page::Library => s.list(v),
            Ok(_) => {}
            Err(e) => s.say(format!("{e:#}"), Tone::Bad),
        }
    });
}
/// 一覧を見ているなら、読み直す。保存や改名が、一覧を開いた後に終わることがある。
fn relist(s: &mut State) {
    if s.page == Page::Library {
        list(s);
    }
}

pub fn library(s: &mut State) {
    s.go(Page::Library);
    // 設定が読めないと、保存先が分からない
    if !s.usable() {
        return;
    }
    list(s);
    if !s.import.scanned && !s.import.running {
        s.import.scanned = true;
        let c = s.config.clone();
        spawn(move || zanzo_pc::steam(&c, false, None, |_| true), |s, r| s.import.tally = r.unwrap_or_default());
    }
}

pub fn delete(s: &mut State) {
    let Some(c) = s.deleting.take() else { return };
    // 書き換えている途中で消すと、できあがったファイルがまた現れる
    if s.saving.is_some() {
        return s.say(tr("Still saving. Try again when it is done.", "保存しています。終わってから、もう一度押してください。"), Tone::Bad);
    }
    let id = c.id.clone();
    spawn(move || pc::trash(&c.files()), move |s, r| match r {
        Ok(()) if s.saved().is_some_and(|c| c.id == id) => {
            s.reel = None;
            if s.page == Page::Edit {
                library(s);
            } else {
                // 移し終わる前に、一覧を開いていた
                relist(s);
            }
        }
        Ok(()) => relist(s),
        Err(e) => s.say(format!("{e:#}"), Tone::Bad),
    });
}

pub fn rename(s: &mut State, name: String) {
    let Some(mut c) = s.naming.take().filter(|c| c.info.name != name) else { return };
    spawn(move || c.rename(&name).map(|()| c), |s, r| match r {
        // 開いているファイルは、名前が変わってもそのまま読める。開き直さない
        Ok(c) => {
            if let Some(Origin::Saved(o)) = s.reel.as_mut().map(|r| &mut r.origin).filter(|o| matches!(o, Origin::Saved(x) if x.id == c.id)) {
                *o = c;
            }
            relist(s);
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
    spawn(work, move |s, (times, made)| {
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
            stills::make(&m, &[c.from() + (c.to() - c.from()) * 2 / 5], 640).pop()?
        };
        clips.iter().map(|c| (c.id.clone(), one(c))).collect::<Vec<_>>()
    };
    spawn(work, |s, made| {
        s.making_covers = false;
        for (id, p) in made {
            if let Some(slot) = s.covers.get_mut(&id) {
                *slot = p;
            }
        }
    });
}

pub fn import(s: &mut State) {
    if !s.usable() || s.import.running || pc::TRIAL {
        return;
    }
    s.import.running = true;
    let c = s.config.clone();
    spawn(
        move || {
            zanzo_pc::steam(&c, true, None, |t| {
                let t = t.clone();
                post(move |s| s.import.tally = t);
                true
            })
        },
        |s, r| {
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
    let changed = Action::ALL.into_iter().filter(|a| c.keys.get(*a) != old.keys.get(*a)).map(|a| c.keys.get(a));
    if let Some(k) = changed.into_iter().find(|k| bad_keys.iter().any(|b| b == k)) {
        old.save(&file)?;
        link::ask(&Request::Reload).ok();
        let k = zanzo_pc::key_label(k);
        anyhow::bail!(tf!("{k} is used by another app", "{k} は他のアプリが使っています"));
    }
    Ok(())
}

/// 設定を変えたら、すぐ反映する。
pub fn apply(s: &mut State) {
    if !s.usable() {
        s.draft = s.config.clone();
        return;
    }
    settle(s, s.draft.clone());
}

/// キーを手放してもらっている間か。
static RELEASED: AtomicBool = AtomicBool::new(false);

/// 手放していたキーがあれば、元に戻してもらう。
pub fn rehook() {
    if RELEASED.swap(false, Relaxed) {
        std::thread::spawn(|| link::ask(&Request::Reload));
    }
}

pub fn begin_capture(s: &mut State, a: Action) {
    s.capturing = Some(a);
    RELEASED.store(true, Relaxed);
    // 今使っているキーは録画側が先に受け取ってしまうので、手放してもらう
    spawn(|| link::ask(&Request::ReleaseKeys), |_, _| {});
}

/// ゲーム中のキーを、画面を開いたままでも同じ意味で使えるようにする。
pub fn game_key(s: &mut State, e: &Press) -> bool {
    let Some(k) = e.written() else { return false };
    let is = |set: &str| set.eq_ignore_ascii_case(&k);
    if s.page == Page::Edit && is(&s.config.keys.save_last) {
        save(s, false);
    } else if s.page == Page::Edit && is(&s.config.keys.copy_last) {
        copy(s, true);
    } else {
        return false;
    }
    true
}

/// 押されたキーを、ショートカットにする。
pub fn capture(s: &mut State, e: &Press) {
    let Some(action) = s.capturing else { return };
    let words = match &e.key {
        Key::Escape => {
            s.capturing = None;
            return rehook();
        }
        // 画面を開くキーだけは、なしにできない
        Key::Backspace if action != Action::Open => String::new(),
        _ => {
            let Some(words) = e.written() else { return };
            // 文字だけのキーを取ると、ゲームでもチャットでも使えなくなる
            let bare = !matches!(e.key, Key::Function(_)) && !(e.ctrl || e.alt || e.win);
            if bare {
                return s.say(tr("Add Ctrl, Alt or Win", "Ctrl・Alt・Win のどれかと組み合わせてください"), Tone::Bad);
            }
            // 録画側は、ゲームの外では登録を確かめるだけなので、重なりに気づけない
            if Action::ALL.into_iter().any(|a| a != action && s.draft.keys.get(a).eq_ignore_ascii_case(&words)) {
                let k = zanzo_pc::key_label(&words);
                return s.say(tf!("{k} is already used by Zanzo", "{k} は、Zanzo の別の操作に使っています"), Tone::Bad);
            }
            words
        }
    };
    s.draft.keys.set(action, words);
    s.capturing = None;
    RELEASED.store(false, Relaxed);
    apply(s);
}

/// 前面のプログラムを、録ることにする。
pub fn add_game(s: &mut State) {
    let Some(f) = s.front.clone() else { return };
    games::accept(&mut s.draft, &f.path, &f.name);
    apply(s);
}
/// 自動で見つかったゲームを、録らないことにする。
pub fn refuse_game(s: &mut State) {
    let Some(f) = s.front.clone() else { return };
    games::refuse(&mut s.draft, &f.path, &f.name);
    apply(s);
}
/// 利用者が決めたゲームを、一覧から外す。
pub fn forget_game(s: &mut State, exe: &str) {
    s.draft.games.retain(|g| g.exe != exe);
    apply(s);
}

/// 変えた順に1つずつ書く。追い越されると、古い内容で上書きしてしまう。
///
/// 中身は、録画側が最後に受け入れた設定。だめだったときは、ここへ戻す。
static ACCEPTED: Mutex<Option<Config>> = Mutex::new(None);
pub fn forget_accepted() {
    *ACCEPTED.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
static LATEST: AtomicUsize = AtomicUsize::new(0);

fn settle(s: &mut State, c: Config) {
    let old = std::mem::replace(&mut s.config, c.clone());
    let n = LATEST.fetch_add(1, Relaxed) + 1;
    paths::use_language(c.language);
    let work = move || {
        let mut accepted = ACCEPTED.lock().unwrap_or_else(|e| e.into_inner());
        let old = accepted.get_or_insert(old).clone();
        // 後の変更が待っているなら、そちらに全部入っている
        if LATEST.load(Relaxed) != n {
            return Ok(());
        }
        store(&c, &old).map_err(|e| (e, old))?;
        *accepted = Some(c);
        Ok(())
    };
    spawn(work, move |s, r| {
        let Err((e, old)) = r else { return };
        s.say(format!("{e:#}"), Tone::Bad);
        if LATEST.load(Relaxed) == n {
            s.draft = old.clone();
            paths::use_language(old.language);
            s.config = old;
        }
    });
}

/// 保存先を選んでもらう。
pub fn pick_folder(s: &mut State) {
    let now = s.config.clips.clone();
    spawn(move || pc::pick_folder(&now), |s, r| match r {
        Ok(Some(p)) => {
            s.draft.clips = p;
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
