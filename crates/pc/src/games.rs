//! 前面のプログラムが、録画するゲームかを見分ける。
//!
//! Steam・Epic・Riot のゲームは、ファイルの場所と、各ストアが残す記録で分かる。ゲームの中は見ない。
//! それ以外は、利用者が一度だけ加える。

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zanzo_core::config::{Config, Game};

/// 録るなら、その名前。利用者の選択が、自動の判別より先。
pub fn find(c: &Config, path: &str) -> Option<String> {
    match c.game(path) {
        Some(g) => g.record.then(|| g.name.clone()),
        None if c.auto_games => known(path),
        None => None,
    }
}

/// ストアのゲームなら、その名前。毎秒呼ばれるので、直前の答えを覚えておく。
pub fn known(path: &str) -> Option<String> {
    static LAST: Mutex<Option<(String, Option<String>, Instant)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, name, at)) = &*last
        && p == path
        && at.elapsed() < Duration::from_secs(60)
    {
        return name.clone();
    }
    let name = if helper(path) { None } else { riot(path).or_else(|| steam(path)).or_else(|| epic(path)) };
    *last = Some((path.into(), name.clone(), Instant::now()));
    name
}

/// 設定に書く名前。別のアプリも同じ実行ファイルで動くもの（Java など）は、場所ごと覚える。
pub fn key(path: &str) -> String {
    let exe = file(path);
    let shared = ["java.exe", "javaw.exe", "python.exe", "pythonw.exe", "electron.exe", "nw.exe", "dosbox.exe"];
    if shared.iter().any(|s| exe.eq_ignore_ascii_case(s)) { path.into() } else { exe.into() }
}

/// 加えるときの、クリップのフォルダにもなる名前。実行ファイル名では分からないものは、窓の題名から取る。
pub fn call(path: &str, title: &str) -> String {
    let stem = file(path).rsplit_once('.').map_or(file(path), |x| x.0);
    // 「Minecraft* 1.21.4 - Singleplayer」から「Minecraft」
    let words = title.split(|c: char| c.is_ascii_digit() || c == '-' || c == '*').next().unwrap_or("").trim();
    if key(path).contains('\\') && !words.is_empty() { words.into() } else { stem.into() }
}

fn file(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// ゲームに付いてくる、ゲームでないもの。起動画面、落ちたときの報告、導入など。
fn helper(path: &str) -> bool {
    let exe = file(path).to_ascii_lowercase();
    ["launcher", "crash", "unins", "setup", "install", "redist", "anticheat", "start_protected_game", "updater"].iter().any(|w| exe.contains(w))
}

fn riot(path: &str) -> Option<String> {
    // ランチャーの LeagueClientUx.exe などは含めない
    let games = [("valorant-win64-shipping.exe", "VALORANT"), ("league of legends.exe", "League of Legends"), ("lor.exe", "Legends of Runeterra")];
    games.iter().find(|g| file(path).eq_ignore_ascii_case(g.0)).map(|g| g.1.into())
}

/// Steam の分類が「ソフトウェア」などなら、ゲームではない。分からなければゲームとみなす。
fn steam_tool(id: u32) -> bool {
    let Ok(cache) = crate::paths::steam().map(|p| p.join("appcache")) else { return false };
    // 新しい Steam は小さく分けた256個、少し前までは1つのファイル
    let files = std::fs::read_dir(cache.join("appinfo")).into_iter().flatten().flatten().map(|f| f.path());
    let kind = files.chain([cache.join("appinfo.vdf")]).find_map(|f| steam_kind(&std::fs::read(f).ok()?, id));
    kind.is_some_and(|k| ["application", "tool", "config", "driver", "video", "music"].contains(&&*k))
}

/// Steam の記録から、番号 `id` の分類を取る。公開されていない形式なので、確かに読めたときだけ答える。
///
/// `02 キー 番号 / 00 キー / 01 キー 名前\0 / 01 キー 分類\0 …` と並ぶ。キーは4バイト。
fn steam_kind(b: &[u8], id: u32) -> Option<String> {
    let id = id.to_le_bytes();
    (5..b.len().saturating_sub(9)).filter(|&i| b[i..i + 4] == id && b[i - 5] == 2 && b[i + 4] == 0).find_map(|i| {
        let (mut rest, mut first) = (&b[i + 9..], true);
        while rest.first() == Some(&1) && rest.len() > 5 {
            let end = rest[5..].iter().position(|c| *c == 0)? + 5;
            let word = String::from_utf8_lossy(&rest[5..end]).to_lowercase();
            // 最初は名前。「Tool」という名前のゲームと取り違えない
            if !first && ["game", "demo", "beta", "mod", "application", "tool", "config", "driver", "video", "music"].contains(&&*word) {
                return Some(word);
            }
            (rest, first) = (&rest[end + 1..], false);
        }
        None
    })
}

fn steam(path: &str) -> Option<String> {
    let (library, dir) = steam_place(path)?;
    for f in std::fs::read_dir(library).into_iter().flatten().flatten() {
        let name = f.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("appmanifest_")
            && name.ends_with(".acf")
            && let Ok(text) = std::fs::read_to_string(f.path())
            && value(&text, "installdir").is_some_and(|d| d.to_lowercase() == dir.to_lowercase())
        {
            let id = value(&text, "appid").and_then(|v| v.parse().ok()).unwrap_or(0);
            return (!steam_tool(id)).then(|| clean(value(&text, "name").unwrap_or(dir)));
        }
    }
    None
}

/// `D:\Lib\steamapps\common\Game\bin\game.exe` から、`D:\Lib\steamapps` と `Game`。
fn steam_place(path: &str) -> Option<(&str, &str)> {
    const MARK: &str = "\\steamapps\\common\\";
    let at = path.to_ascii_lowercase().find(MARK)?;
    let (dir, _) = path[at + MARK.len()..].split_once('\\')?;
    Some((&path[..at + "\\steamapps".len()], dir))
}

/// Steam の記録（`"name"  "Apex Legends"` が並ぶ）から値を取る。
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| {
        let mut p = l.trim().split('"');
        (p.nth(1)?.eq_ignore_ascii_case(key)).then(|| p.nth(1)).flatten()
    })
}

fn epic(path: &str) -> Option<String> {
    let dir = Path::new(&std::env::var_os("ProgramData")?).join("Epic\\EpicGamesLauncher\\Data\\Manifests");
    let files = std::fs::read_dir(dir).ok()?.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "item"));
    files.filter_map(|f| std::fs::read_to_string(f.path()).ok()).find_map(|t| epic_item(&t, path))
}

fn epic_item(text: &str, path: &str) -> Option<String> {
    let j: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let plain = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let home = plain(j["InstallLocation"].as_str()?);
    if home.is_empty() || !plain(path).strip_prefix(&home)?.starts_with('\\') {
        return None;
    }
    // Unreal Engine などの道具も同じ所に並ぶ
    let game = j["AppCategories"].as_array().is_none_or(|c| c.iter().any(|c| c == "games"));
    game.then(|| j["DisplayName"].as_str().map(clean)).flatten()
}

fn clean(name: &str) -> String {
    name.replace(['™', '®', '©'], "").trim().into()
}

/// 自動で見つかるゲームを、録らないことにする。
pub fn refuse(c: &mut Config, path: &str, name: &str) {
    forget(c, path);
    c.games.push(Game { exe: key(path), name: name.into(), record: false });
}
/// 録ることにする。
pub fn accept(c: &mut Config, path: &str, name: &str) {
    forget(c, path);
    if find(c, path).is_none() {
        c.games.push(Game { exe: key(path), name: name.into(), record: true });
    }
}
fn forget(c: &mut Config, path: &str) {
    while let Some(g) = c.game(path).cloned() {
        c.games.retain(|x| *x != g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_games_are_found_by_their_folder() {
        let p = r"E:\steamapps\steamapps\common\Apex Legends\r5apex_dx12.exe";
        assert_eq!(steam_place(p), Some((r"E:\steamapps\steamapps", "Apex Legends")));
        assert_eq!(steam_place(r"C:\Program Files (x86)\Steam\steam.exe"), None);
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"1238860\"\n\t\"name\"\t\t\"Battlefield 4™ \"\n\t\"installdir\"\t\t\"Battlefield 4\"\n}";
        assert_eq!((value(text, "appid"), value(text, "installdir"), value(text, "size")), (Some("1238860"), Some("Battlefield 4"), None));
        assert_eq!(clean(value(text, "name").unwrap()), "Battlefield 4");
    }

    #[test]
    fn steam_knows_which_are_tools() {
        let app = |id: u32, name: &str, kind: &str| {
            let mut b = b"\0\0\0\0\0\x02\x01\0\0\0".to_vec();
            b.extend(id.to_le_bytes());
            b.extend(b"\0\x02\0\0\0");
            for (k, v) in [(3u8, name), (4, kind)] {
                b.extend([1, k, 0, 0, 0]);
                b.extend(v.as_bytes());
                b.push(0);
            }
            b
        };
        let b = [app(2250040, "Crosshair V2", "Application"), app(1172470, "Tool", "Game")].concat();
        assert_eq!((steam_kind(&b, 2250040).as_deref(), steam_kind(&b, 1172470).as_deref(), steam_kind(&b, 5)), (Some("application"), Some("game"), None));
        // 手元に本物の記録があれば、それでも試す
        for f in std::env::var_os("ZANZO_APPINFO").and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
            let b = std::fs::read(f.path()).unwrap();
            [2250040, 1172470, 228980, 2807960].iter().for_each(|&id| if let Some(k) = steam_kind(&b, id) { println!("{id} {k}") });
        }
    }

    #[test]
    fn epic_games_are_found_but_not_its_tools() {
        let item = |kind: &str| format!(r#"{{"DisplayName":"Rocket League®","InstallLocation":"D:/Epic/rocketleague","AppCategories":["public","{kind}","applications"]}}"#);
        assert_eq!(epic_item(&item("games"), r"D:\Epic\RocketLeague\Binaries\Win64\RocketLeague.exe").as_deref(), Some("Rocket League"));
        assert_eq!(epic_item(&item("games"), r"D:\Epic\rocketleague2\x.exe"), None);
        assert_eq!(epic_item(&item("engines"), r"D:\Epic\rocketleague\x.exe"), None);
    }

    #[test]
    fn launchers_are_not_games() {
        let game = r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe";
        assert_eq!(known(game).as_deref(), Some("VALORANT"));
        assert_eq!(known(r"C:\Riot Games\League of Legends\LeagueClientUx.exe"), None);
        assert!(helper(r"E:\x\UnityCrashHandler64.exe") && helper(r"E:\x\start_protected_game.exe") && !helper(r"E:\x\bf6.exe"));
    }

    #[test]
    fn the_users_choice_comes_first() {
        let lol = r"C:\Riot Games\League of Legends\Game\League of Legends.exe";
        let mc = r"C:\Prism\java\bin\javaw.exe";
        let mut c = Config::default();
        assert_eq!(find(&c, lol).as_deref(), Some("League of Legends"));
        refuse(&mut c, lol, "League of Legends");
        assert_eq!(find(&c, lol), None);
        accept(&mut c, lol, "League of Legends");
        assert_eq!((find(&c, lol).as_deref(), c.games.len()), (Some("League of Legends"), 0));
        assert_eq!(find(&c, mc), None);
        accept(&mut c, mc, &call(mc, "Minecraft* 1.21.4 - Singleplayer"));
        assert_eq!(find(&c, mc).as_deref(), Some("Minecraft"));
        // 同じ Java で動く、別のもの
        assert_eq!(find(&c, r"C:\Other\javaw.exe"), None);
        c.auto_games = false;
        assert_eq!(find(&c, lol), None);
        assert_eq!(call(r"C:\R5\r5apex.exe", "R5Reloaded"), "r5apex");
    }
}
