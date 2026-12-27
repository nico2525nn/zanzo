//! 窓について、録画側と画面側が同じ答えを出すための判定。ゲームの中は見ない。

use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId};
use windows::core::PWSTR;

pub fn process(w: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    pid
}

/// 窓を持つプロセスの、実行ファイルの場所。
pub fn owner(w: HWND) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process(w)).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        CloseHandle(p).ok();
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

pub fn title(w: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetWindowTextW(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn monitor(w: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) }
}
pub fn bounds(m: HMONITOR) -> Option<RECT> {
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(m, &mut i) }.as_bool().then_some(i.rcMonitor)
}

/// 画面いっぱいに出ているか。
pub fn full(w: HWND) -> bool {
    let mut r = RECT::default();
    unsafe { GetWindowRect(w, &mut r) }.is_ok()
        && bounds(monitor(w)).is_some_and(|s| r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom)
}

/// 録る大きさがあるか。起動中の小さな窓（スプラッシュ）は録らない。
pub fn big(w: HWND) -> bool {
    let mut r = RECT::default();
    unsafe { GetClientRect(w, &mut r) }.is_ok() && r.right >= 640 && r.bottom >= 360
}
