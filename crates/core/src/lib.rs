//! Zanzo の中心部分。画面にも Windows にも依存しない。
//!
//! 時刻はすべて [`Ticks`]（100ns 単位の符号付き64bit）で扱う。

pub mod align;
pub mod clip;
pub mod config;
pub mod db;
pub mod lang;
pub mod media;
pub mod mp4;
pub mod picture;
pub mod progress;
pub mod protocol;
pub mod ring;
pub mod shrink;
pub mod steam;

/// 100ns 単位の時刻または長さ。
pub type Ticks = i64;
/// 1秒。
pub const SECOND: Ticks = 10_000_000;

/// 名前を変える（あれば置き換える）。書いた直後や閉じた直後は、ウイルス対策がつかんでいることがあるので、少し粘る。
pub fn replace(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    patient(|| std::fs::rename(from, to))
}

/// 他のプロセスにつかまれて失敗したら、1秒ほどやり直す。
pub fn patient<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..10 {
        match f() {
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => std::thread::sleep(std::time::Duration::from_millis(100)),
            r => return r,
        }
    }
    f()
}

/// 秒を [`Ticks`] にする。
pub fn secs(s: f64) -> Ticks {
    (s * SECOND as f64).round() as Ticks
}

/// [`Ticks`] を秒にする。
pub fn to_secs(t: Ticks) -> f64 {
    t as f64 / SECOND as f64
}

/// 1970年からの秒を、年・月・日と、その日の0時からの秒に分ける。
pub fn civil(t: i64) -> (i64, i64, i64, i64) {
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1, t.rem_euclid(86_400))
}
