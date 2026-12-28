//! 設定や録画データの置き場所。

#[cfg(windows)]
use zanzo_core::lang::tr;
use anyhow::{Context, Result};
use std::path::PathBuf;
use zanzo_core::clip::Shelf;
use zanzo_core::config::{Config, Language};

/// 設定やログのフォルダ。`ZANZO_HOME` で変えられる（試験用）。
pub fn home() -> Result<PathBuf> {
    match std::env::var_os("ZANZO_HOME").filter(|p| !p.is_empty()) {
        Some(p) => Ok(p.into()),
        None => Ok(PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?).join("Zanzo")),
    }
}
pub fn config_file() -> Result<PathBuf> {
    Ok(home()?.join("config.toml"))
}
pub fn config() -> Result<Config> {
    let home = home()?;
    let videos = if std::env::var_os("ZANZO_HOME").is_some() { home.clone() } else { videos()? };
    let c = Config::load(&config_file()?, &videos, &home);
    use_language(c.as_ref().map_or(Language::Auto, |c| c.language));
    c
}
/// 設定ファイルが読めないときに使う、既定の設定。ファイルには触らない。
pub fn default_config() -> Result<Config> {
    let home = home()?;
    Ok(Config::default().placed(&videos().unwrap_or_else(|_| home.clone()), &home))
}
/// クリップの置き場所。
pub fn shelf(c: &Config) -> Result<Shelf> {
    Ok(Shelf { clips: c.clips.clone(), data: home()? })
}
pub fn use_language(l: Language) {
    zanzo_core::lang::set_japanese(l == Language::Ja || l == Language::Auto && system_japanese());
}

#[cfg(windows)]
fn system_japanese() -> bool {
    // 下位10ビットが言語。0x11 が日本語
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() & 0x3ff == 0x11 }
}
#[cfg(not(windows))]
fn system_japanese() -> bool {
    std::env::var("LANG").is_ok_and(|l| l.starts_with("ja"))
}

#[cfg(windows)]
fn videos() -> Result<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s?.into())
    }
}
#[cfg(not(windows))]
fn videos() -> Result<PathBuf> {
    home()
}

/// Steam の場所。
#[cfg(windows)]
pub fn steam() -> Result<PathBuf> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buf = [0u16; 1024];
    let mut n = size_of_val(&buf) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Valve\Steam"), w!("SteamPath"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut n))
            .ok()
            .context(tr("Steam was not found", "Steam が見つかりません"))?;
    }
    Ok(String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]).replace('/', "\\").into())
}
#[cfg(not(windows))]
pub fn steam() -> Result<PathBuf> {
    Ok(home()?.join("steam"))
}

/// その時刻（1970年からのミリ秒、0 なら今）の、この PC の時差（秒）。
#[cfg(windows)]
pub fn utc_offset(epoch_ms: i64) -> i64 {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
    let ms = if epoch_ms == 0 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
    } else {
        epoch_ms
    };
    let ticks = |f: &FILETIME| (i64::from(f.dwHighDateTime) << 32) | i64::from(f.dwLowDateTime);
    // 秒未満は往復で消えるので、先に落としておく
    let t = (ms / 1000 + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut local, mut back) = (SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default());
    let r = unsafe {
        FileTimeToSystemTime(&ft, &mut utc)
            .and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local))
            .and_then(|()| SystemTimeToFileTime(&local, &mut back))
    };
    if r.is_ok() { (ticks(&back) - t) / 10_000_000 } else { 0 }
}
#[cfg(not(windows))]
pub fn utc_offset(_: i64) -> i64 {
    9 * 3600
}
