//! 表示の言語。基本は英語。日本語は隣に並べて書き、片方だけ直し忘れないようにする。
//!
//! 利用者に見せる文だけを訳す。ログと、内部の技術的なエラーは英語だけ。

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static JA: AtomicBool = AtomicBool::new(false);

pub fn set_japanese(on: bool) {
    JA.store(on, Relaxed);
}
pub fn japanese() -> bool {
    JA.load(Relaxed)
}
pub fn tr(en: &'static str, ja: &'static str) -> &'static str {
    if japanese() { ja } else { en }
}

/// 値を差し込む文。`tf!("{n} clips", "{n}本")`
#[macro_export]
macro_rules! tf {
    ($en:literal, $ja:literal $(,)?) => {
        if $crate::lang::japanese() { format!($ja) } else { format!($en) }
    };
}
