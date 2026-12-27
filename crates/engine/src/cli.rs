//! コマンドラインから Zanzo を操作する。

use zanzo_core::protocol::Request;
use zanzo_pc::{link, paths};

const HELP: &str = "zanzo-cli <command>
  status          print the recorder's state as JSON
  save            save the last seconds as a clip
  copy            copy the last seconds without saving them
  mark            add a marker
  open            open or close the screen
  reload          reread the settings
  quit            quit Zanzo
  clips           list saved clips
  steam [--import] [part of a name]
                  count or import Steam clips (never changes Steam's files)";

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("status") => Request::Status,
        Some("save") => Request::SaveLast,
        Some("copy") => Request::CopyLast,
        Some("mark") => Request::Mark,
        Some("open") => Request::OpenOverlay,
        Some("reload") => Request::Reload,
        Some("quit") => Request::Quit,
        Some("clips") => {
            for c in zanzo_core::clip::list(&paths::shelf(&paths::config()?)?)? {
                println!("{}\t{:.1}s\t{}", c.id, zanzo_core::to_secs(c.to() - c.from()), c.path().display());
            }
            return Ok(());
        }
        Some("steam") => return steam(&args[1..]),
        _ => {
            println!("{HELP}");
            return Ok(());
        }
    };
    println!("{}", serde_json::to_string_pretty(&link::ask(&r)?)?);
    Ok(())
}

fn steam(args: &[String]) -> anyhow::Result<()> {
    let go = args.iter().any(|a| a == "--import");
    let only = args.iter().find(|a| !a.starts_with("--"));
    let t = zanzo_pc::steam(&paths::config()?, go, only.map(String::as_str), |t| {
        println!("{}/{}", t.done, t.found);
        true
    })?;
    for f in &t.failed {
        println!("failed: {f}");
    }
    let what = if go { "imported" } else { "ready to import" };
    println!(
        "{} clips ({:.1} GB) {what}: {} with audio fixed, {} without audio, {} failed, {} already imported",
        t.done - t.failed.len(),
        t.bytes as f64 / 1e9,
        t.fixed,
        t.lost,
        t.failed.len(),
        t.already
    );
    Ok(())
}
