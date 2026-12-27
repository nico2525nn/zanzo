//! 録画側・画面側・コマンドラインが共に使う、この PC にまつわること。
//!
//! Windows 以外では開発用に `ZANZO_HOME` の下だけで動く。

pub mod buffers;
pub mod games;
pub mod link;
pub mod paths;
pub mod share;
#[cfg(windows)]
pub mod window;

use anyhow::Result;
use zanzo_core::clip::{Clip, New};
use zanzo_core::config::{Config, EQUALS};
use zanzo_core::steam::{self, Drift, Tally};

/// `2026-12-27 15-03-25`（この PC の時刻）。保存するときの名前に使う。
pub fn stamp(epoch_ms: i64) -> String {
    let (y, mo, d, s) = zanzo_core::civil(epoch_ms / 1000 + paths::utc_offset(epoch_ms));
    format!("{y:04}-{mo:02}-{d:02} {:02}-{:02}-{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// キーボードの「=」の位置のキー。日本語配列では「^」で、番号も違う。
pub fn equals_key() -> u32 {
    #[cfg(windows)]
    return match unsafe { windows::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(0x0d, windows::Win32::UI::Input::KeyboardAndMouse::MAPVK_VSC_TO_VK) } {
        0 => EQUALS,
        k => k,
    };
    #[cfg(not(windows))]
    EQUALS
}
/// 設定に書いてあるキーを、このキーボードに刻まれている文字で表す。
pub fn key_label(k: &str) -> String {
    match k.strip_suffix('=') {
        Some(rest) if equals_key() == 0xde => format!("{rest}^"),
        _ => k.into(),
    }
}

/// クリップを作り、設定された「保存した後に実行するもの」を起こす。それが失敗しても、保存はできている。
pub fn keep(c: &Config, new: New) -> Result<Clip> {
    let clip = Clip::create(&paths::shelf(c)?, new)?;
    if let Some((program, args)) = c.after_save.split_first() {
        let file = clip.path().display().to_string();
        let args = args.iter().map(|a| a.replace("{file}", &file));
        if let Err(e) = std::process::Command::new(program).args(args).spawn() {
            log("zanzo", &format!("after_save: {program}: {e}"));
        }
    }
    Ok(clip)
}

/// Steam のクリップを調べる（`go` なら取り込む）。`step` が `false` を返したら途中でやめる。
pub fn steam(c: &Config, go: bool, only: Option<&str>, step: impl FnMut(&Tally) -> bool) -> Result<Tally> {
    let place = paths::steam()?;
    let drift = Drift::read(&place, paths::utc_offset(0));
    steam::run(&place, &paths::shelf(c)?, &drift, go, only, step)
}

/// `<name>.log` に1行書く。大きくなりすぎたら古い分を捨てる。
pub fn log(name: &str, s: &str) {
    use std::io::Write;
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock();
    let Ok(home) = paths::home() else { return };
    let path = home.join(format!("{name}.log"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        std::fs::rename(&path, home.join(format!("{name}.old.log"))).ok();
    }
    std::fs::create_dir_all(&home).ok();
    if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(path) {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        writeln!(f, "{} {s}", stamp(ms)).ok();
    }
}
