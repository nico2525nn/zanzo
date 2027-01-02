use anyhow::{Context, Result, ensure};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{IDCANCEL, IDOK};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};
use windows_registry::CURRENT_USER;
use zanzo_core::config::Language;
use zanzo_core::lang::tr;
use zanzo_core::protocol::Request;
use zanzo_core::tf;
use zanzo_pc::{link, paths};

/// 名前と中身を並べたものを、zstd で縮めてある（`pack.sh`）。
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload"));
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Zanzo";
/// 外すときに使う、このプログラム自身の写し。中身は持たない版。
const REMOVER: &str = "uninstall.exe";

pub fn main() {
    paths::use_language(Language::Auto);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let quiet = has("--quiet");
    let r = if has("--uninstall") || PAYLOAD.is_empty() { uninstall(quiet) } else { install(quiet) };
    if let Err(e) = r {
        if !quiet {
            tell(tr("Zanzo Setup could not finish", "最後まで進めませんでした"), &format!("{e:#}"), None);
        }
        std::process::exit(1);
    }
}

fn place() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?).join(r"Programs\Zanzo"))
}
fn shortcut() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("APPDATA").context("APPDATA is not set")?).join(r"Microsoft\Windows\Start Menu\Programs\Zanzo.lnk"))
}

fn unpack() -> Result<Vec<(String, Vec<u8>)>> {
    let mut all = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(PAYLOAD).map_err(|e| anyhow::anyhow!("{e}"))?.read_to_end(&mut all)?;
    let mut b = &all[..];
    let mut take = |n: usize| -> Result<Vec<u8>> {
        ensure!(b.len() >= n, "damaged installer");
        let (a, rest) = b.split_at(n);
        b = rest;
        Ok(a.to_vec())
    };
    let mut files = Vec::new();
    loop {
        let n = usize::from(take(1)?[0]);
        if n == 0 {
            return Ok(files);
        }
        let name = String::from_utf8(take(n)?)?;
        let size = u64::from_le_bytes(take(8)?.try_into().expect("8")) as usize;
        files.push((name, take(size)?));
    }
}

fn install(quiet: bool) -> Result<()> {
    let to = place()?;
    let update = to.join("zanzo.exe").exists();
    let version = env!("CARGO_PKG_VERSION");
    // 更新のときは、自動で始めるかどうかを今のまま引き継ぐ
    let mut startup = !update || CURRENT_USER.open(RUN).and_then(|k| k.get_string("Zanzo")).is_ok();
    if !quiet {
        let (title, button) = if update {
            (tf!("Update Zanzo to {version}?", "Zanzo を {version} に更新しますか？"), tr("Update", "更新"))
        } else {
            (tr("Install Zanzo?", "Zanzo を入れますか？").to_string(), tr("Install", "入れる"))
        };
        let text = tr(
            "Zanzo keeps the last minutes of your game, ready to clip.\n\nIt records the game's own sound. Recordings stay on this PC.",
            "ゲームの直前の数分から数十分を残して、いつでも切り抜けるようにします。\n\n録るのはゲームの音だけです。録画はこの PC の外へは出ません。",
        );
        match ask(&title, text, button, Some((tr("Start with Windows", "Windows の起動時に始める"), startup))) {
            None => return Ok(()),
            Some(on) => startup = on,
        }
    }
    let files = unpack()?;
    fs::create_dir_all(&to)?;
    // 動いている Zanzo を止める前に、書けるものは全部書いておく
    let part = |name: &str| to.join(format!("{name}.new"));
    let clean = || files.iter().for_each(|(name, _)| {
        fs::remove_file(part(name)).ok();
    });
    for (name, data) in &files {
        fs::write(part(name), data).inspect_err(|_| clean()).with_context(|| format!("{}: {}", tr("Cannot write to", "書けません"), to.display()))?;
    }
    let was_running = running(&to).is_ok_and(|p| !p.is_empty());
    if let Err(e) = stop(&to).and_then(|()| swap(&to, &files)) {
        // 新旧が混ざったままにしない。前の版に戻して、動かし直す
        clean();
        if was_running && running(&to).is_ok_and(|p| p.is_empty()) {
            start(&to.join("zanzo.exe")).ok();
        }
        return Err(e);
    }
    let exe = to.join("zanzo.exe");
    // 先に動かす。この後の登録ができなくても、録画は止まったままにならない
    start(&exe)?;
    register(&to, files.iter().map(|f| f.1.len()).sum::<usize>())?;
    let run = CURRENT_USER.create(RUN)?;
    if startup {
        run.set_string("Zanzo", format!("\"{}\"", exe.display()))?;
    } else {
        run.remove_value("Zanzo").ok();
    }
    link_to(&exe, &shortcut()?)?;
    if !quiet {
        let c = paths::config().unwrap_or_default();
        let (n, open) = (c.last_seconds, zanzo_pc::key_label(&c.keys.overlay));
        let save = zanzo_pc::key_label(&c.keys.save_last);
        let text = tf!(
            "Steam, Epic and Riot games are recorded automatically. For any other game, open Zanzo in it once and choose Record.\nOnly the game's sound is recorded, not calls or music. You can change this in Settings.\n\n{save}   save the last {n} seconds (in a game)\n{open}   open Zanzo to pick, save or copy any part",
            "Steam・Epic・Riot のゲームは自動で録画します。他のゲームは、その中で一度 Zanzo を開いて「録画する」を選んでください。\n録るのはゲームの音だけで、通話や音楽は入りません。設定で変えられます。\n\n{save}   直前{n}秒を保存（ゲーム中）\n{open}   画面を開いて、好きな所を保存・コピー"
        );
        tell(tr("Zanzo is running", "Zanzo が動いています"), &text, None);
    }
    Ok(())
}

fn uninstall(quiet: bool) -> Result<()> {
    let to = place()?;
    let mut settings = false;
    if !quiet {
        let text = tr("Your saved clips are kept. The replay buffer will be deleted.", "保存したクリップは残ります。貯めている録画は消えます。");
        match ask(tr("Uninstall Zanzo?", "Zanzo を外しますか？"), text, tr("Uninstall", "外す"), Some((tr("Also delete my settings", "設定も消す"), false))) {
            None => return Ok(()),
            Some(on) => settings = on,
        }
    }
    // 設定が壊れていても、録画を残したまま「外した」とは言わない
    let home = paths::home()?;
    let mut buffers = zanzo_pc::buffers::used();
    buffers.push(paths::config().map_or_else(|_| home.join("buffer"), |c| c.buffer));
    stop(&to)?;
    let mut left = Vec::new();
    for b in buffers {
        // 利用者が選んだ場所には、他のファイルもあるかもしれない。Zanzo が作ったものだけを消す
        if zanzo_core::ring::purge(&b) {
            fs::remove_dir(&b).ok();
        } else {
            left.push(b);
        }
    }
    for f in ["zanzo.exe", "zanzo-ui.exe", "zanzo-cli.exe", "LICENSE.txt", "THIRD-PARTY.txt"] {
        let p = to.join(f);
        if !retry(|| fs::remove_file(&p).is_ok() || !p.exists()) {
            left.push(p);
        }
    }
    if !left.is_empty() {
        let list: Vec<_> = left.iter().map(|p| p.display().to_string()).collect();
        // 「アプリ」の登録は残す。後でもう一度外せる
        anyhow::bail!("{}\n{}", tr("Some files are in use. Close them and uninstall again.", "使用中のファイルがあります。閉じてから、もう一度外してください。"), list.join("\n"));
    }
    CURRENT_USER.create(RUN).and_then(|k| k.remove_value("Zanzo")).ok();
    fs::remove_file(shortcut()?).ok();
    for f in ["zanzo.log", "zanzo.old.log", "ui.log", "ui.old.log", "buffers.txt", "ranges.txt", "clips.lock"] {
        fs::remove_file(home.join(f)).ok();
    }
    // コピーのために作った動画。元のクリップではない
    fs::remove_dir_all(home.join("copied")).ok();
    // clips.db は、保存したクリップと同じく残す。入れ直せば、また一覧に並ぶ
    if settings {
        fs::remove_file(home.join("config.toml")).ok();
    }
    fs::remove_dir(&home).ok();
    CURRENT_USER.remove_tree(APPS).ok();
    if !quiet {
        tell(tr("Zanzo is uninstalled", "Zanzo を外しました"), "", None);
    }
    // 動いている自分は消せないので、終わった後に消してもらう
    let me = to.join(REMOVER);
    if std::env::current_exe().is_ok_and(|p| p == me) {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .env("ZANZO_ME", &me)
            .env("ZANZO_DIR", &to)
            .raw_arg(r#"/d /v:off /c ping -n 3 127.0.0.1 >nul & del "%ZANZO_ME%" & rmdir "%ZANZO_DIR%""#)
            .creation_flags(CREATE_NO_WINDOW.0)
            .current_dir(std::env::temp_dir())
            .spawn()?;
    } else {
        fs::remove_file(me).ok();
        fs::remove_dir(&to).ok();
    }
    Ok(())
}

/// 全部を新しい版にする。1つでもだめなら、全部を元に戻す。
fn swap(to: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    let mut done = Vec::new();
    let r = files.iter().try_for_each(|(name, _)| {
        let (now, new, old) = (to.join(name), to.join(format!("{name}.new")), to.join(format!("{name}.old")));
        // 前の更新が途中で終わっていれば、残っているのは前の版だけ
        if now.exists() {
            fs::remove_file(&old).ok();
            replace(&now, &old)?;
        }
        done.push((now.clone(), old));
        replace(&new, &now)
    });
    for (now, old) in &done {
        // 戻せなかったら、前の版を消さずに残す
        if r.is_ok() || !old.exists() || replace(old, now).is_ok() {
            fs::remove_file(old).ok();
        }
    }
    r
}

/// 動いている Zanzo を終わらせる。書きかけの保存は待つ。
fn stop(from: &Path) -> Result<()> {
    // 頼み方は版によって違うかもしれないので、入っている版の道具で頼む。固まっていて返事が来ないこともあるので、待たない
    use std::os::windows::process::CommandExt;
    let cli = std::process::Command::new(from.join("zanzo-cli.exe")).arg("quit").creation_flags(CREATE_NO_WINDOW.0).spawn();
    if cli.is_err() {
        std::thread::spawn(|| link::ask(&Request::Quit));
    }
    let started = Instant::now();
    loop {
        let left = running(from)?;
        if left.is_empty() {
            return Ok(());
        }
        // 取り込みなどで長くかかることがある。それでも終わらなければ止める
        if started.elapsed() > Duration::from_secs(20) {
            for pid in left {
                unsafe {
                    if let Ok(p) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
                        TerminateProcess(p, 1).ok();
                        WaitForSingleObject(p, 3000);
                        CloseHandle(p).ok();
                    }
                }
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// この場所から動いているプロセス。自分は除く。
fn running(from: &Path) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        while more {
            if e.th32ProcessID != std::process::id()
                && let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID)
            {
                let mut b = [0u16; 1024];
                let mut n = b.len() as u32;
                if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok()
                    && Path::new(&String::from_utf16_lossy(&b[..n as usize])).parent().is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(from))
                {
                    out.push(e.th32ProcessID);
                }
                CloseHandle(p).ok();
            }
            more = Process32NextW(all, &mut e).is_ok();
        }
        CloseHandle(all).ok();
    }
    Ok(out)
}

/// 終わった直後のファイルは、ウイルス対策などがまだつかんでいることがある。5秒まで待つ。
fn retry(mut f: impl FnMut() -> bool) -> bool {
    (0..50).any(|_| f() || { std::thread::sleep(Duration::from_millis(100)); false })
}
fn replace(from: &Path, to: &Path) -> Result<()> {
    let mut last = None;
    if retry(|| fs::rename(from, to).map_err(|e| last = Some(e)).is_ok()) {
        return Ok(());
    }
    Err(last.expect("tried")).with_context(|| format!("{}: {}", tr("Cannot replace", "置き換えられません"), to.display()))
}

/// Windows の「設定 → アプリ」に載せる。
fn register(to: &Path, bytes: usize) -> Result<()> {
    let k = CURRENT_USER.create(APPS)?;
    let remover = to.join(REMOVER);
    k.set_string("DisplayName", "Zanzo")?;
    k.set_string("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    k.set_string("Publisher", "Zanzo")?;
    k.set_string("DisplayIcon", to.join("zanzo.exe").display().to_string())?;
    k.set_string("InstallLocation", to.display().to_string())?;
    k.set_string("UninstallString", format!("\"{}\" --uninstall", remover.display()))?;
    k.set_string("QuietUninstallString", format!("\"{}\" --uninstall --quiet", remover.display()))?;
    k.set_u32("EstimatedSize", (bytes / 1024) as u32)?;
    k.set_u32("NoModify", 1)?;
    k.set_u32("NoRepair", 1)?;
    Ok(())
}

fn link_to(exe: &Path, at: &Path) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok();
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)?;
        l.SetPath(&HSTRING::from(exe))?;
        l.SetWorkingDirectory(&HSTRING::from(exe.parent().context("parent")?))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)?;
    }
    Ok(())
}

fn start(exe: &Path) -> Result<()> {
    std::process::Command::new(exe).current_dir(exe.parent().context("parent")?).spawn()?;
    Ok(())
}

/// ボタンを押せば `Some(印を付けたか)`、やめれば `None`。
fn ask(title: &str, text: &str, button: &str, check: Option<(&str, bool)>) -> Option<bool> {
    dialog(title, text, Some(button), check)
}
fn tell(title: &str, text: &str, button: Option<&str>) {
    dialog(title, text, button, None);
}

fn dialog(title: &str, text: &str, button: Option<&str>, check: Option<(&str, bool)>) -> Option<bool> {
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    let label = button.map(HSTRING::from);
    let mark = check.map(|c| HSTRING::from(c.0));
    let buttons = label.as_ref().map(|l| [TASKDIALOG_BUTTON { nButtonID: IDOK.0, pszButtonText: PCWSTR(l.as_ptr()) }]);
    let mut c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT,
        pszWindowTitle: w!("Zanzo"),
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        nDefaultButton: IDOK.0,
        ..Default::default()
    };
    if let Some(b) = &buttons {
        c.cButtons = 1;
        c.pButtons = b.as_ptr();
        c.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    } else {
        c.dwCommonButtons = TDCBF_OK_BUTTON;
    }
    if let (Some(m), Some((_, on))) = (&mark, check) {
        c.pszVerificationText = PCWSTR(m.as_ptr());
        if on {
            c.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT | TDF_VERIFICATION_FLAG_CHECKED;
        }
    }
    let (mut pressed, mut checked) = (IDCANCEL.0, BOOL(0));
    unsafe { TaskDialogIndirect(&c, Some(&mut pressed), None, Some(&mut checked)) }.ok()?;
    (pressed == IDOK.0).then_some(checked.as_bool())
}
