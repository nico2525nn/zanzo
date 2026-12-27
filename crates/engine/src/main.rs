//! 常駐する録画側。画面の部品は持たない。

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("Zanzo runs on Windows only");
}

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod clock;
#[cfg(windows)]
mod encode;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod recorder;
#[cfg(windows)]
mod shrink;

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--shrink") {
        if let Err(e) = shrink::run(&args[1..]) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = app::run() {
        log(&format!("startup: {e:#}"));
        app::message(&format!("{e:#}"));
        std::process::exit(1);
    }
}

/// 開発用の詳しい記録を取るか。
#[cfg(windows)]
pub fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZANZO_TRACE").is_some())
}

/// 検査用。効くかどうかを比べている作り方を使うか（`ZANZO_TRY=a,b`）。配る版では常に偽。
#[cfg(windows)]
pub fn trying(name: &str) -> bool {
    cfg!(feature = "faults") && std::env::var("ZANZO_TRY").is_ok_and(|v| v.split(',').any(|x| x == name))
}

/// 検査用。`ZANZO_TRY=name=5` の数。
#[cfg(windows)]
pub fn trying_value(name: &str) -> Option<i64> {
    let v = cfg!(feature = "faults").then(|| std::env::var("ZANZO_TRY").ok())??;
    v.split(',').find_map(|x| x.strip_prefix(name)?.strip_prefix('=')?.parse().ok())
}

/// 検査用。今、わざと壊す時間か。配る版では常に偽。
#[cfg(windows)]
pub fn fault(name: &str) -> bool {
    if !cfg!(feature = "faults") {
        return false;
    }
    static PLAN: std::sync::OnceLock<Option<(String, f64, f64, std::time::Instant)>> = std::sync::OnceLock::new();
    let plan = PLAN.get_or_init(|| {
        let v = std::env::var("ZANZO_FAULT").ok()?;
        let (name, rest) = v.split_once('@')?;
        let (at, len) = rest.split_once('+')?;
        Some((name.into(), at.parse().ok()?, len.parse().ok()?, std::time::Instant::now()))
    });
    plan.as_ref().is_some_and(|(n, at, len, t)| n == name && (*at..at + len).contains(&t.elapsed().as_secs_f64()))
}

/// ログに1行書く。
#[cfg(windows)]
pub fn log(s: &str) {
    zanzo_pc::log("zanzo", s);
}
