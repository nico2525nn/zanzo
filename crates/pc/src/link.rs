//! 録画側とつながるパイプ。

use zanzo_core::lang::tr;
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use zanzo_core::protocol::{Event, PIPE, Request};

/// 試験のときだけ、別の名前で動かせる。
pub fn name() -> String {
    match std::env::var("ZANZO_PIPE") {
        Ok(s) if !s.is_empty() => format!("{PIPE}-{s}"),
        _ => format!("{PIPE}{}", session()),
    }
}
/// サインインの番号。利用者を切り替えて使う PC でも、それぞれで動く。
#[cfg(windows)]
fn session() -> u32 {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut id = 0;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut id) }.ok();
    id
}
#[cfg(not(windows))]
fn session() -> u32 {
    0
}

/// 録画側からの知らせ。1行ずつ届く。
pub struct Line(BufReader<File>);

impl Line {
    pub fn open(r: &Request) -> Result<Self> {
        // 他の接続と重なった直後は、次の待ち受けができるまで一瞬「使用中」になる
        const BUSY: i32 = 231;
        let started = std::time::Instant::now();
        let mut f = loop {
            match File::options().read(true).write(true).open(name()) {
                Err(e) if e.raw_os_error() == Some(BUSY) && started.elapsed().as_secs() < 2 => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                r => break r.context(tr("The Zanzo recorder is not running", "Zanzo の録画側が動いていません"))?,
            }
        };
        let mut s = serde_json::to_vec(r)?;
        s.push(b'\n');
        f.write_all(&s)?;
        Ok(Self(BufReader::with_capacity(4096, f)))
    }
    pub fn next(&mut self) -> Result<Event> {
        let mut line = String::new();
        anyhow::ensure!(self.0.read_line(&mut line)? > 0, "the recorder has quit");
        Ok(serde_json::from_str(&line)?)
    }
}

/// 1つ頼んで、返事を1つ受け取る。断られたら `Err`。
pub fn ask(r: &Request) -> Result<Event> {
    match Line::open(r)?.next()? {
        Event::Failed { why } => anyhow::bail!(why),
        e => Ok(e),
    }
}
