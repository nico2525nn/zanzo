# Zanzo

[日本語](README.ja.md)

Keeps the last 15 minutes of your game. Press a key, pick the part you want, save it, and you're back in the game.

Named after 残像 (*zanzō*), the afterimage left behind by something fast. A replacement for Steam's Game Recording that stays in sync, tells you when something is wrong, and gets out of the way.

![Zanzo](docs/screen.jpg)

**[Download](https://github.com/nico2525nn/zanzo/releases)** · Early version, tested only on Windows 11 with an NVIDIA GPU. Can cost about 5% FPS when the GPU is maxed out.

| Key | |
|---|---|
| Alt+= | Save the last 30 seconds (in a game) |
| Alt+F12 | Open Zanzo, or go back to the game |

In Zanzo: drag the light blue handles, press Enter to save, Esc to go back. `Space` plays, `I` / `O` set the start and end, `←` `→` move a second, `,` `.` move a frame, the wheel zooms in on whatever is under the mouse, down to single frames, and Shift+wheel scrolls. Push a handle against the edge and the view widens.

- **Records by itself**: Steam, Epic and Riot games are recorded as soon as you play. For any other game, open Zanzo in it once and choose Record. The tray icon turns light blue while recording.
- **Copies at a size you can paste**: Ctrl+C or the copy button works without saving, and shows its progress. If the clip is over the limit (20 MB at first, Discord's free limit), the GPU makes it smaller, as HEVC, which some older devices cannot play. Ctrl+Shift+C or the arrow beside the button copies it untouched, right away.
- **Only the game's sound**, not your calls or music. You can change this in Settings.
- **Your voice, kept apart**: turn on the microphone in Settings, then choose for each clip whether your voice is in it, even after saving. A file without your voice has none of it.
- **Light.** About 0.6% of a Ryzen 5 3600, 80 MB of memory and a few percent of the GPU's video encoder while recording. The screen is a separate 1.5 MB program that opens in about 0.05 seconds and quits when you don't need it.
- **Looks after itself.** If the picture, the sound or Zanzo itself stops, it starts again and tells you. It never plays the "saved" sound for a clip that is missing something.
- **Clips stay editable.** Cut a saved clip again, shorter or longer. Nothing is re-encoded.
- **Your files.** Clips are ordinary MP4 files. Nothing is uploaded. Steam's files are only ever read.
- **English and Japanese.**

The installer is 2.7 MB. It is not signed, so Windows will warn you.

## Build

From Linux, with Rust, mingw-w64, zstd and Python 3:

```sh
rustup target add x86_64-pc-windows-gnu
sh tools/package/pack.sh      # target/dist/ZanzoSetup.exe
cargo test -p zanzo-core      # needs ffmpeg and SQLite (libsqlite3-dev)
```

[Design notes](docs/SPEC.md) are in Japanese. MIT.

<sub>Picture in the screenshot: Big Buck Bunny, © Blender Foundation, CC BY 3.0</sub>
