//! クリップを「保存しないで」コピーする。上限に収まらなければ、小さくしてから。

use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use zanzo_core::config::Config;
use zanzo_core::lang::tr;
use std::sync::Arc;
use zanzo_core::media::Media;
use zanzo_core::progress::{Progress, during};

/// 急いで作るか。
#[derive(Clone, Copy, PartialEq)]
pub enum Pace {
    /// 画面の前で待っている。
    Hurry,
    /// ゲームの途中。邪魔をしない代わりに、3倍ほどかかる（優先度を下げると、GPU の圧縮まで遅くなる。実測）。
    Gentle,
}
use zanzo_core::{Ticks, mp4, tf};

/// コピーした動画の置き場所。貼り付けが終わるまで要るので、すぐには消さない。
fn place() -> Result<PathBuf> {
    let dir = crate::paths::home()?.join("copied");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 古いものを消す。最近の3つと、1時間以内のものは残す。
fn tidy(dir: &Path) {
    let mut all: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    all.sort_by_key(|x| std::cmp::Reverse(x.0));
    for (_, p) in all.into_iter().skip(3).filter(|(t, _)| t.elapsed().is_ok_and(|e| e > Duration::from_secs(3600))) {
        std::fs::remove_file(p).ok();
    }
}

/// この長さを、上限に収めても見られるか。これより粗くすると、見られたものではない。
pub fn can_shrink(limit: u64, length: Ticks) -> bool {
    limit as f64 * 8.0 / zanzo_core::to_secs(length) > 350_000.0
}

/// `[from, to)` を、上限に収まる1つの MP4 にする。`name` は拡張子なし。
pub fn make(c: &Config, all: &Media, (from, to): (Ticks, Ticks), voice: bool, name: &str, pace: Pace, p: &Arc<Progress>) -> Result<PathBuf> {
    let dir = place()?;
    tidy(&dir);
    let shown = all.slice(from, to)?.pick(voice);
    let limit = u64::from(c.copy_mb) * 1_000_000;
    let size = mp4::written_size(&shown)?;
    let fits = limit == 0 || size <= limit;
    let mb = c.copy_mb;
    ensure!(fits || can_shrink(limit, shown.duration()), "{}", tf!("Too long to fit in {mb} MB. Choose a shorter part.", "長すぎて {mb} MB に収まりません。もう少し短く選んでください。"));
    let out = reserve(&dir, &zanzo_core::clip::safe_name(name))?;
    let r = if fits {
        p.expect(size);
        during(p, || write(&shown, &out))
    } else {
        // 復号はキーフレームから始まる。その手前からの映像と音を渡し、どこから見せるかを伝える
        let key = shown.video.start().unwrap_or(shown.start).min(shown.start);
        let source = out.with_extension("part");
        let r = all.slice(key, shown.end).map(|m| m.pick(voice)).and_then(|raw| {
            write(&raw, &source)?;
            shrink(&source, &out, shown.start - raw.start, shown.duration(), limit, pace, p)
        });
        std::fs::remove_file(&source).ok();
        r
    };
    r.inspect_err(|_| {
        std::fs::remove_file(&out).ok();
    })?;
    Ok(out)
}

fn write(m: &Media, path: &Path) -> Result<()> {
    let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
    mp4::write(m, &mut w)?;
    Ok(std::io::Write::flush(&mut w)?)
}

/// まだ使っていない名前を、空のファイルで取っておく。前に渡したファイルは、まだ送っている途中かもしれない。
fn reserve(dir: &Path, name: &str) -> Result<PathBuf> {
    let mut n = 1;
    loop {
        let path = dir.join(if n == 1 { format!("{name}.mp4") } else { format!("{name} ({n}).mp4") });
        match std::fs::File::create_new(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    }
}

/// GPU での作り直しは、別のプロセスに頼む。録画中のプロセスを太らせず、失敗しても巻き込まない。
fn shrink(from: &Path, to: &Path, skip: Ticks, length: Ticks, limit: u64, pace: Pace, p: &Arc<Progress>) -> Result<()> {
    let exe = std::env::current_exe()?.with_file_name("zanzo.exe");
    let mut cmd = Command::new(exe);
    cmd.arg("--shrink").arg(from).arg(to).args([skip.to_string(), length.to_string(), limit.to_string()]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // BELOW_NORMAL か NORMAL。指定しないと、頼んだ側の優先度を引き継ぐ
        cmd.creation_flags(if pace == Pace::Gentle { 0x4000 } else { 0x20 });
    }
    #[cfg(not(windows))]
    let _ = pace;
    let failed = || tr("Could not make the clip smaller", "クリップを小さくできませんでした");
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context(failed())?;
    p.expect(length as u64);
    // どこまで済んだかを、1行ずつ書いてくる
    if let Some(out) = child.stdout.take() {
        let p = p.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for n in std::io::BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| l.parse().ok()) {
                p.reach(n);
            }
        });
    }
    // GPU のドライバーが固まることがある。待ち続けない
    let until = std::time::Instant::now() + Duration::from_secs(60) + Duration::from_secs_f64(zanzo_core::to_secs(length));
    while child.try_wait()?.is_none() {
        if p.is_stopped() || std::time::Instant::now() > until {
            child.kill().ok();
            child.wait().ok();
            anyhow::bail!(failed());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let o = child.wait_with_output()?;
    let why = String::from_utf8_lossy(&o.stderr);
    ensure!(o.status.success(), "{}: {}", tr("Could not make the clip smaller", "クリップを小さくできませんでした"), why.trim());
    Ok(())
}

/// ファイルをクリップボードに置く。Discord やフォルダーに、そのまま貼れる。
#[cfg(windows)]
pub fn copy(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::UI::Shell::DROPFILES;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE};
    const CF_HDROP: u32 = 15;
    ensure!(path.exists(), "{}", tr("The clip file is missing", "クリップのファイルがありません"));
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    unsafe {
        // 持ち主の窓がないと、置いたものを受け取ってもらえないことがある
        let owner: HWND = CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)?;
        let put = || -> Result<()> {
            // 他のプログラムが使っている一瞬は、開けない
            let mut open = OpenClipboard(Some(owner));
            for _ in 0..50 {
                if open.is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
                open = OpenClipboard(Some(owner));
            }
            open.context(tr("The clipboard is busy", "クリップボードを使えません"))?;
            let r = (|| {
                EmptyClipboard()?;
                let m = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPFILES>() + name.len() * 2)?;
                let p = GlobalLock(m).cast::<u8>();
                p.cast::<DROPFILES>().write_unaligned(head);
                std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), p.add(size_of::<DROPFILES>()), name.len() * 2);
                GlobalUnlock(m).ok();
                // 渡せたら、持ち主は Windows になる
                SetClipboardData(CF_HDROP, Some(HANDLE(m.0))).map(drop).inspect_err(|_| {
                    GlobalFree(Some(m)).ok();
                })
            })();
            CloseClipboard().ok();
            Ok(r?)
        };
        let r = put();
        DestroyWindow(owner).ok();
        r
    }
}
#[cfg(not(windows))]
pub fn copy(_: &Path) -> Result<()> {
    anyhow::bail!("{}", tr("Windows only", "Windows でだけ使えます"))
}
