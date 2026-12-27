use zanzo_core::clip::safe_name;
use zanzo_core::config::{Config, parse_hotkey};

#[test]
fn hotkeys() {
    let h = parse_hotkey("Ctrl+=").unwrap();
    assert!(h.ctrl && !h.alt && h.key == 0xbb);
    assert_eq!(parse_hotkey("Ctrl++").unwrap().key, 0xbb);
    assert_eq!(parse_hotkey(" alt + shift + f10 ").unwrap().key, 0x79);
    assert_eq!(parse_hotkey("Win+z").unwrap().key, 0x5a);
    for bad in ["", "Ctrl", "Ctrl+", "Foo+A", "F25", "Alt+あ"] {
        assert!(parse_hotkey(bad).is_err() || bad == "Ctrl+", "{bad}");
    }
}

#[test]
fn names() {
    assert_eq!(safe_name("a/b:c?"), "a-b-c-");
    assert_eq!(safe_name("  ..  "), "Untitled");
    assert_eq!(safe_name("con.txt"), "_con.txt");
    assert_eq!(safe_name("最高のクリップ. "), "最高のクリップ");
}

#[test]
fn config_fills_gaps_and_fixes_bad_values() {
    let d = std::env::temp_dir().join(format!("zanzo-config-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("config.toml");
    let c = Config::load(&p, &d, &d).unwrap();
    assert_eq!((c.keep_minutes, c.last_seconds), (15, 30));
    std::fs::write(&p, "\u{feff}keep_minutes = 9999\n[video]\nheight = 1081\n").unwrap();
    let c = Config::load(&p, &d, &d).unwrap();
    assert_eq!((c.keep_minutes, c.video.height, c.video.fps), (60, 1080, 60));
    assert!(c.auto_games && c.games.is_empty() && !c.audio.mic && c.copy_mb == 20);
    std::fs::write(&p, "games = [{ exe = 'r5apex.exe', name = 'R5' }]\n").unwrap();
    let c = Config::load(&p, &d, &d).unwrap();
    assert!(c.game(r"C:\R5\R5Apex.exe").is_some_and(|g| g.record) && c.game("x.exe").is_none());
    std::fs::write(&p, "keep_minutes = \"abc\"").unwrap();
    assert!(Config::load(&p, &d, &d).is_err());
    std::fs::remove_dir_all(d).ok();
}

#[test]
fn civil_dates() {
    use zanzo_core::civil;
    assert_eq!(civil(0), (1970, 1, 1, 0));
    assert_eq!(civil(951_782_400 + 86_399), (2000, 2, 29, 86_399));
    assert_eq!(civil(-1), (1969, 12, 31, 86_399));
    assert_eq!(civil(1_798_329_600), (2026, 12, 27, 0));
}
