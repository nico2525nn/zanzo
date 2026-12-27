//! 入れる・更新する・外す。今の利用者だけに入れるので、管理者権限は要らない。
//!
//! ```text
//! ZanzoSetup.exe               たずねてから入れる
//! ZanzoSetup.exe --quiet       何も聞かずに入れる
//! ZanzoSetup.exe --uninstall   外す（Windows の「アプリ」からも呼ばれる）
//! ```

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod setup;

#[cfg(windows)]
fn main() {
    setup::main();
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Zanzo runs on Windows only");
}
