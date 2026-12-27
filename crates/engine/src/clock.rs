//! QPC を 100ns 単位で読む。

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use zanzo_core::Ticks;

pub fn now() -> Ticks {
    static FREQUENCY: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let f = *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f) }.ok();
        f.max(1)
    });
    let mut c = 0;
    unsafe { QueryPerformanceCounter(&mut c) }.ok();
    (i128::from(c) * 10_000_000 / i128::from(f)) as Ticks
}

/// 時刻 0 にあたる実時間（1970年からのミリ秒）。
pub fn epoch_ms() -> i64 {
    let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    wall - now() / 10_000
}
