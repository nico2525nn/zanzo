//! 録画側と画面側の会話。1行に1つの JSON。内部用で、互換性は約束しない。

use serde::{Deserialize, Serialize};

pub const PIPE: &str = r"\\.\pipe\zanzo";

/// 画面側・コマンドラインから録画側へ。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    /// 画面のプロセスとしてつながる。以後 [`Event`] が届く。
    Watch { pid: u32 },
    Status,
    /// 今の区間を閉じ、直前までを読めるようにする。
    Flush,
    SaveLast,
    /// 直前を、保存しないでコピーする。
    CopyLast,
    Mark,
    OpenOverlay,
    /// 設定を読み直す。使えないキーが返る。
    Reload,
    /// 新しいキーを押してもらう間、今のキーを手放す。戻し忘れても、しばらくすれば元に戻る。
    ReleaseKeys,
    /// 画面からの保存などの結果を、音で知らせる。
    Report { ok: bool },
    /// 画面のプロセスが終わる。返事の後は [`Event::Toggle`] を送らない。
    Leave { pid: u32 },
    Quit,
}

/// 録画側から。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum Event {
    Status(Status),
    Flushed,
    Reloaded { bad_keys: Vec<String> },
    /// オーバーレイを開閉する。`game` は前面にあったウィンドウ。
    Toggle { game: isize },
    Saved { id: String, file: String },
    Failed { why: String },
    Ok,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub recording: bool,
    pub game: String,
    pub video: Health,
    pub audio: Health,
    pub mic: Health,
    pub width: u32,
    pub height: u32,
    pub encoder: String,
    /// 録画を始めてから、ゲームから届いたコマ。
    pub seen: u64,
    /// そのうち録ったコマ。
    pub frames: u64,
    /// 間に合わず捨てたコマ。
    pub dropped: u64,
    /// 録画を始めてからの秒数。
    pub seconds: f64,
    pub buffered_seconds: f64,
    pub buffer_bytes: u64,
    pub restarts: u32,
    /// 音声の位置と実時間のずれ（ミリ秒）。
    pub audio_drift_ms: f64,
    pub trouble: Option<String>,
    /// 録画中のデータの場所。
    pub buffer: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    #[default]
    Off,
    Good,
    /// 止まったので作り直している。
    Restarting,
}
