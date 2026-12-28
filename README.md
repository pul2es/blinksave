# Blinksave

A light Windows app that saves video and sound from links. The interface is written in Rust with [GPUI](https://www.gpui.rs); there is no browser inside.

It uses [yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://ffmpeg.org) and [Deno](https://deno.com) as separate programs. The app fetches them from their official releases, checks them and keeps them up to date.

**In the making:** there is no release yet.

## Build

Windows 10 or 11, 64-bit, and Rust 1.95 or newer:

```
cargo run --release -p blinksave
```

## Licence

MIT or Apache-2.0, as you choose.
