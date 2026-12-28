//! 録画側そのものが落ちたときに、起こし直す。
//!
//! 録画側は、始まるとすぐ、同じ実行ファイルを見張りとして起こす。見張りは終わるのを待つだけで、何も持たない。

use crate::log;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use zanzo_core::lang::tr;

/// 見張りとして動かす印と、起こし直されたことを伝える印。
pub const WATCH: &str = "--watch";
pub const AGAIN: &str = "--again";
/// これより早く落ちたら、起こしてもまた落ちる見込みが高い。
const SOON: Duration = Duration::from_secs(30);
/// Rust の内部エラーで終わったときの値。
pub const PANIC: u32 = 101;

/// 自分の見張りを起こす。できなくても、録画は続ける。
pub fn begin() {
    let r = std::env::current_exe().and_then(|exe| Command::new(exe).args([WATCH, &std::process::id().to_string()]).creation_flags(CREATE_NO_WINDOW.0).spawn());
    if let Err(e) = r {
        log(&format!("watch: {e}"));
    }
}

/// 落ちたときの終了値か。利用者がタスクマネージャーで止めた（1）、サインアウトした、などは含めない。
fn is_crash(code: u32) -> bool {
    const CTRL_C: u32 = 0xc000_013a;
    code == PANIC || code >= 0xc000_0000 && code != CTRL_C
}

/// 見張りの本体。
pub fn run(pid: u32) {
    let started = Instant::now();
    let mut code = 0;
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        WaitForSingleObject(p, INFINITE);
        GetExitCodeProcess(p, &mut code).ok();
        CloseHandle(p).ok();
    }
    if !is_crash(code) {
        return;
    }
    log(&format!("the recorder crashed ({code:#x})"));
    if started.elapsed() < SOON {
        return crate::app::message(tr("Zanzo keeps crashing, so it was not started again. Your saved clips are safe.", "Zanzo が続けて落ちたので、起動し直すのをやめました。保存したクリップは残っています。"));
    }
    std::thread::sleep(Duration::from_secs(1));
    let r = std::env::current_exe().and_then(|exe| Command::new(exe).arg(AGAIN).env_remove("ZANZO_FAULT").spawn());
    if let Err(e) = r {
        log(&format!("could not start again: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_crashes_are_restarted() {
        assert!(is_crash(PANIC) && is_crash(0xc000_0005) && is_crash(0xc000_0409));
        assert!(!is_crash(0) && !is_crash(1) && !is_crash(0x4001_0004) && !is_crash(0xc000_013a));
    }
}
