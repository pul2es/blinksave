# Blinksave

A light Windows app that saves video and sound from links. The interface is written in Rust with [GPUI](https://www.gpui.rs); there is no browser inside.

- Paste a link, choose the quality, download. Playlists, subtitles and several downloads at once.
- Copy a link and come to the window: the field shows it, and a right click there adds it. The clipboard is only looked at for links; nothing of it is kept or sent.
- Posts with pictures from Instagram, X, Facebook, Bluesky, VK and ArtStation: choose which of the pictures and videos to save.
- MP4, MKV or WebM for video; M4A, MP3, Opus or WAV for sound.
- **Drag a saved file** from its card into another program, like a file from a folder.
- **Prepare for editing** (off at first): videos are saved as H.264 MP4 with an even frame rate and simple names, for programs such as DaVinci Resolve and After Effects. What fits already is not touched; the rest is converted. That takes longer, HDR becomes ordinary colours, and the files are often 2 to 4 times as large.

## Install

Windows 11, 64-bit. It should also run on Windows 10, but nobody has tried that yet.

1. Get `Blinksave-Setup.exe` from the [latest release](https://github.com/pul2es/blinksave/releases/latest) and start it. It installs for you only and needs no administrator.
2. Windows may warn of an unknown publisher, because the program has no paid signature. If you took it from the page above: `More info`, then `Run anyway`.
3. At its first start the app fetches its tools, about 185 MB: [yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://ffmpeg.org), [Deno](https://deno.com) and [gallery-dl](https://codeberg.org/mikf/gallery-dl), from their official releases. It checks them and keeps them up to date.

To use it without installing, unpack `blinksave-x64.zip` into a folder of its own.

New versions of the app are looked for here on GitHub and are put in only if their signature is right. Settings can turn that off.

## Videos and posts that need an account

Some sites show a video or a post only to people who are signed in. Sign in to the site in Firefox, and Blinksave uses that sign-in when a site refuses a guest. It does not save your cookies. A site may limit an account that downloads a lot. `Settings` can turn this off.

Save only what you have the right to save.

What was tried, what was not, and the known limits are in [docs/acceptance.md](docs/acceptance.md).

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
