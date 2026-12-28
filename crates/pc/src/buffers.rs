//! 録画データを置いたことのある場所。場所を変えても、前の場所の録画を残したままにしない。

use crate::paths;
use anyhow::Result;
use std::path::{Path, PathBuf};
use zanzo_core::{Ticks, ring};

fn file() -> Result<PathBuf> {
    Ok(paths::home()?.join("buffers.txt"))
}

/// これまでに使った場所。
pub fn used() -> Vec<PathBuf> {
    let text = file().and_then(|f| Ok(std::fs::read_to_string(f)?)).unwrap_or_default();
    text.lines().filter(|l| !l.is_empty()).map(Into::into).collect()
}

/// 期限を過ぎた録画を消す。録画していない間も、時々呼ぶ。
pub fn sweep(keep: Ticks) {
    used().iter().for_each(|p| {
        ring::expire(p, keep);
    });
}

/// `now` を使い始める。他の場所の、期限を過ぎた録画を消す。
pub fn begin(now: &Path, keep: Ticks) -> Result<()> {
    let before = used();
    let mut left: Vec<PathBuf> = before.iter().filter(|p| *p != now && !ring::expire(p, keep)).cloned().collect();
    left.push(now.into());
    if left != before {
        let text: String = left.iter().map(|p| format!("{}\n", p.display())).collect();
        std::fs::write(file()?, text)?;
    }
    Ok(())
}
