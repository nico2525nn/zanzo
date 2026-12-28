//! 設定（`config.toml`）。画面からも手でも変えられる。

use crate::lang::tr;
use crate::{SECOND, Ticks, tf};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: Language,
    /// さかのぼれる長さ（分）。
    pub keep_minutes: u32,
    /// 直前の何秒を保存するか。
    pub last_seconds: u32,
    /// 切り直しのために前後に残す余白（秒）。
    pub margin_seconds: u32,
    /// コピーするクリップの大きさの上限（MB）。超えるときは小さくする。0 なら、いつもそのまま。
    pub copy_mb: u32,
    /// クリップの保存先。
    pub clips: PathBuf,
    /// 録画中のデータの置き場所。空なら既定の場所。
    pub buffer: PathBuf,
    /// Steam・Epic・Riot のゲームを、自動で録る。
    pub auto_games: bool,
    /// 自分で加えたゲームと、録らないことにしたゲーム。
    pub games: Vec<Game>,
    pub keys: Keys,
    pub video: Video,
    pub audio: Audio,
    pub overlay: Overlay,
    /// 保存した後に実行するもの。`{file}` が MP4 の場所に置き換わる。
    pub after_save: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    /// 実行ファイル名。同じ名前の別物があるときは、場所も含めて全部。
    pub exe: String,
    pub name: String,
    #[serde(default = "yes")]
    pub record: bool,
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    pub save_last: String,
    pub overlay: String,
    pub mark: String,
    /// 保存しないで、直前をコピーする。
    pub copy_last: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    pub height: u32,
    pub fps: u32,
    /// 上限（Mbps）。動きが少なければ、これより減る。
    pub max_mbps: u32,
    /// 小さいほど高画質（12〜40）。16〜32 の間で、平均の大きさが変わる。
    pub quality: u32,
    pub codec: Codec,
}

/// 表示の言語。`Auto` は、Windows が日本語なら日本語、それ以外は英語。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    En,
    Ja,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    pub enabled: bool,
    /// ゲームの音だけを録る。通話や音楽は入らない。
    pub only_game: bool,
    /// 自分の声も録る。別に取っておき、入れるかどうかはクリップごとに選ぶ。
    pub mic: bool,
    /// 保存やコピーに、自分の声を入れるか。最後に選んだほう。
    pub voice: bool,
    pub kbps: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    /// 閉じてから画面のプロセスを終えるまで（秒）。0 なら閉じたらすぐ終える。
    pub idle_seconds: u32,
    /// 保存音の大きさ（0〜100）。
    pub volume: u32,
}

/// キーに割り当てる仕事。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Save,
    Copy,
    Open,
    Mark,
}

impl Action {
    pub const ALL: [Self; 4] = [Self::Save, Self::Copy, Self::Open, Self::Mark];
}

impl Keys {
    pub fn get(&self, a: Action) -> &str {
        match a {
            Action::Save => &self.save_last,
            Action::Copy => &self.copy_last,
            Action::Open => &self.overlay,
            Action::Mark => &self.mark,
        }
    }
    pub fn set(&mut self, a: Action, key: String) {
        *match a {
            Action::Save => &mut self.save_last,
            Action::Copy => &mut self.copy_last,
            Action::Open => &mut self.overlay,
            Action::Mark => &mut self.mark,
        } = key;
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: Language::Auto,
            keep_minutes: 15,
            last_seconds: 30,
            margin_seconds: 10,
            // Discord の無料の上限（2026年8月から）
            copy_mb: 20,
            clips: PathBuf::new(),
            buffer: PathBuf::new(),
            auto_games: true,
            games: Vec::new(),
            keys: Keys::default(),
            video: Video::default(),
            audio: Audio::default(),
            overlay: Overlay::default(),
            after_save: Vec::new(),
        }
    }
}
impl Default for Keys {
    fn default() -> Self {
        // Alt+= は、ゲームが前面にある間だけ効く。画面のほうは、NVIDIA のオーバーレイと重ならないもの
        Self { save_last: "Alt+=".into(), copy_last: String::new(), overlay: "Alt+F12".into(), mark: String::new() }
    }
}
impl Default for Video {
    fn default() -> Self {
        Self { height: 1080, fps: 60, max_mbps: 16, quality: 24, codec: Codec::H264 }
    }
}
impl Default for Audio {
    fn default() -> Self {
        Self { enabled: true, only_game: true, mic: false, voice: true, kbps: 160 }
    }
}
impl Default for Overlay {
    fn default() -> Self {
        Self { idle_seconds: 10, volume: 35 }
    }
}

impl Config {
    /// 読む。無ければ既定値で作る。
    pub fn load(path: &Path, videos: &Path, data: &Path) -> Result<Self> {
        let c: Self = match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(s.trim_start_matches('\u{feff}')).with_context(|| format!("{}: {}", tr("Cannot read the settings", "設定を読めません"), path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Self::default();
                c.save(path)?;
                c
            }
            Err(e) => return Err(e.into()),
        };
        Ok(c.placed(videos, data))
    }

    /// 決めていない置き場所を、既定の場所にする。
    pub fn placed(mut self, videos: &Path, data: &Path) -> Self {
        let c = &mut self;
        if c.clips.as_os_str().is_empty() {
            c.clips = videos.join("Zanzo");
        }
        if c.buffer.as_os_str().is_empty() {
            c.buffer = data.join("buffer");
        }
        self.checked()
    }

    /// 範囲外の値を直す。
    fn checked(mut self) -> Self {
        self.keep_minutes = self.keep_minutes.clamp(1, 60);
        self.last_seconds = self.last_seconds.clamp(5, 300).min(self.keep_minutes * 60);
        self.margin_seconds = self.margin_seconds.min(60);
        self.video.fps = self.video.fps.clamp(15, 120);
        self.video.height = (self.video.height.clamp(360, 2160)) & !1;
        self.video.max_mbps = self.video.max_mbps.clamp(1, 100);
        self.video.quality = self.video.quality.clamp(12, 40);
        self.overlay.volume = self.overlay.volume.min(100);
        self
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        // 録画側と画面側が同時に書いても、互いの途中のファイルを取り合わない
        let part = path.with_extension(format!("{}.part", std::process::id()));
        // 置き換えた直後に電源が切れても、空のファイルが残らないようにする
        let written = std::fs::File::create(&part).and_then(|mut f| {
            std::io::Write::write_all(&mut f, toml::to_string_pretty(self).map_err(std::io::Error::other)?.as_bytes())?;
            f.sync_all()
        });
        written.and_then(|()| crate::replace(&part, path)).inspect_err(|_| {
            std::fs::remove_file(&part).ok();
        })?;
        Ok(())
    }

    pub fn keep(&self) -> Ticks {
        Ticks::from(self.keep_minutes) * 60 * SECOND
    }
    /// 実行ファイルの場所から、設定にあるゲームを探す。
    pub fn game(&self, path: &str) -> Option<&Game> {
        let exe = path.rsplit('\\').next().unwrap_or(path);
        self.games.iter().find(|g| g.exe.eq_ignore_ascii_case(exe) || g.exe.eq_ignore_ascii_case(path))
    }
}

/// `Ctrl+Shift+F9` のような書き方のキー。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows の仮想キーコード。
    pub key: u32,
}
/// 英語配列の「=」。日本語配列では同じ場所の「^」に読み替える。
pub const EQUALS: u32 = 0xbb;

pub fn parse_hotkey(s: &str) -> Result<Hotkey> {
    let mut h = Hotkey { ctrl: false, alt: false, shift: false, win: false, key: 0 };
    let s = s.trim();
    // "Ctrl++" や "Ctrl+=" の最後の記号を区切りと取り違えない
    let (mods, last) = match s.strip_suffix('+') {
        Some(rest) => (rest.trim_end_matches('+'), "+"),
        None => s.rsplit_once('+').unwrap_or(("", s)),
    };
    for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => h.ctrl = true,
            "alt" => h.alt = true,
            "shift" => h.shift = true,
            "win" => h.win = true,
            _ => anyhow::bail!(tf!("\"{m}\" cannot be used as a key", "「{m}」はキーとして使えません")),
        }
    }
    let last = last.trim().to_ascii_uppercase();
    h.key = match last.as_str() {
        "SPACE" => 0x20,
        "HOME" => 0x24,
        "END" => 0x23,
        "INSERT" => 0x2d,
        "DELETE" => 0x2e,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "PAUSE" => 0x13,
        "PRINTSCREEN" => 0x2c,
        "=" | "+" | "EQUAL" => EQUALS,
        "-" => 0xbd,
        "," => 0xbc,
        "." => 0xbe,
        k => match (k.len(), k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok())) {
            (1, _) if k.as_bytes()[0].is_ascii_alphanumeric() => u32::from(k.as_bytes()[0]),
            (_, Some(n @ 1..=24)) => 0x6f + n,
            _ => anyhow::bail!(tf!("\"{last}\" cannot be used as a key", "「{last}」はキーとして使えません")),
        },
    };
    Ok(h)
}
