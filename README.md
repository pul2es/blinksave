# Blinksave

A light Windows app that saves video and sound from links. The interface is written in Rust with [GPUI](https://www.gpui.rs); there is no browser inside.

It uses [yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://ffmpeg.org) and [Deno](https://deno.com) as separate programs. The app fetches them from their official releases, checks them and keeps them up to date.

- **Prepare for editing** (off at first): videos are saved as H.264 MP4 with an even frame rate and simple names, for programs such as DaVinci Resolve and After Effects. What fits already is not touched; the rest is converted, which takes longer and makes larger files.
- **WAV** for sound, 48 kHz and 16 bit.
- **Drag a saved file** from its card into another program, like a file from a folder.

**In the making:** there is no release yet.

## Build

Windows 10 or 11, 64-bit, Rust 1.95 or newer, and the [Visual C++ build tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the Windows SDK:

```
cargo run --release -p blinksave
```

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you choose, except:

- `crates/gpui-windows` is a changed copy of [gpui-pre-windows](https://crates.io/crates/gpui-pre-windows), under [Apache-2.0](crates/gpui-windows/LICENSE-APACHE) only. Its [CHANGES.md](crates/gpui-windows/CHANGES.md) lists what was changed.
- `scale.rs`, `fading.rs`, `gliding.rs` and `lively.rs` in `crates/app/src` come from Blinkpage's changed copy of [gpui-markdown-editor](https://github.com/taulit/gpui-markdown-editor), under [Apache-2.0](crates/app/LICENSE-gpui-markdown-editor) only. See [CHANGES.md](crates/app/CHANGES.md).
- The typeface [Commissioner](crates/app/assets/fonts/LICENSE-COMMISSIONER.txt) is under the SIL Open Font License 1.1, and the [Phosphor icons](crates/app/assets/icons/LICENSE-PHOSPHOR.txt) are under MIT.

The licences of everything inside the program are in [THIRD-PARTY.txt](crates/app/assets/THIRD-PARTY.txt), which the app also shows.
