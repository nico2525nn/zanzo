//! 名前付きパイプの待ち受け。画面側とコマンドラインがここへ話しかける。

use zanzo_core::lang::tr;
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::core::HSTRING;
use zanzo_core::protocol::{Event, Request};
use zanzo_pc::link::name;

fn instance(first: bool) -> Result<HANDLE> {
    let mode = if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX };
    let h = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name()),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            4096,
            4096,
            0,
            None,
        )
    };
    if h.is_invalid() { Err(windows::core::Error::from_thread().into()) } else { Ok(h) }
}

/// 待ち受けの名前を取った印。
pub struct Claim(usize);

/// 名前を取る。すでに動いていれば失敗する（二重起動の検出も兼ねる）。ここから [`serve`] までに届いた頼みは、待たせておく。
pub fn claim() -> Result<Claim> {
    Ok(Claim(instance(true).context(tr("Zanzo is already running", "Zanzo はもう動いています"))?.0 as usize))
}

/// 受け付けを始める。`answer` は返事を返す。`Watch` のときは `None` を返し、つながった口を自分で持つ。
pub fn serve(Claim(first): Claim, answer: impl Fn(Request, &File) -> Option<Event> + Send + Sync + 'static) -> Result<()> {
    let answer = std::sync::Arc::new(answer);
    std::thread::Builder::new().name("pipe".into()).stack_size(128 << 10).spawn(move || {
        let mut next = Some(first);
        loop {
            let Some(h) = next.take().or_else(|| instance(false).ok().map(|h| h.0 as usize)) else {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            };
            let handle = HANDLE(h as _);
            let connected = unsafe { ConnectNamedPipe(handle, None) };
            let file = unsafe { File::from_raw_handle(handle.0) };
            if connected.is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) {
                continue;
            }
            let answer = answer.clone();
            let _ = std::thread::Builder::new().name("client".into()).stack_size(256 << 10).spawn(move || {
                let Ok(reader) = file.try_clone() else { return };
                let mut reader = BufReader::with_capacity(512, reader);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0 && n < 65_536) {
                    let reply = match serde_json::from_str(&line) {
                        Ok(r) => match answer(r, &file) {
                            Some(e) => e,
                            // 以後はこちらから送るだけ
                            None => return,
                        },
                        Err(e) => Event::Failed { why: e.to_string() },
                    };
                    if send(&file, &reply).is_err() {
                        return;
                    }
                    line.clear();
                }
            });
        }
    })?;
    Ok(())
}

pub fn send(mut to: &File, e: &Event) -> std::io::Result<()> {
    let mut s = serde_json::to_vec(e)?;
    s.push(b'\n');
    to.write_all(&s)
}
