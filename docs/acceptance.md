# What was tried before 0.1.0

On one computer: Windows 11 Pro 26200, 64-bit, an NVIDIA graphics card, a fast line. All media are
open films of the Blender Foundation, and no sign-in was used. The app had its own data folder
each time (`BLINKSAVE_DATA`, debug and release builds know it).

## Downloads

| Tried | How | Outcome |
|---|---|---|
| First start with nothing there | Empty data folder, a link given at once | The tools (163 MB) came in 10 to 20 s, then the waiting link was read |
| Video | *Big Buck Bunny*, 480p MP4 and best quality | Saved. The best quality has VP9, which gives an MKV |
| Subtitles | *Sintel* with English | `.mp4` with an `.en.srt` beside it |
| Audio only | *Tears of Steel* as M4A | Saved as the site has it (AAC, 12 MB), without changing it |
| Playlist | 5 of 17 videos ticked | 4 saved, 1 was refused by the site; `Retry 1` saved it. The app now asks once more by itself |
| Pause and resume | *Big Buck Bunny*, 4K, 1.5 GB | Went on from the same byte count |
| Close during a download | The same | The process ended in less than 0.5 s, and no yt-dlp, ffmpeg or Deno was left |
| Open again | The same | The row was `Paused`, and `Resume` finished the file |

## Faults on the way

The real engine and the real yt-dlp against local servers that misbehave on purpose. Saved files
were compared with the source by their decoded pictures and sound.

| Tried | Outcome |
|---|---|
| Line cut for 1 s to for ever, with pauses, kills and closing, in 124 random runs | All 298 saved files were identical to the source |
| Sign-in pages in the middle, error answers, servers that tell no size, in 200 random runs | No damaged file was saved |
| 140 kills aimed at the start of a program | No program and no temporary folder left |

## Updates of the app

Debug builds of four versions, a local server and a key pair made for this only.

| Tried | Outcome |
|---|---|
| 0.1.0 to 0.1.1 with `Restart to update` | The new window opened about 1 s later |
| The same during a download | The app waited, saved the file and then restarted. The button said `Restart now` meanwhile |
| A version that ends at once | The old one was back within a second, said so, and does not offer that version by itself again |
| A version that hangs before its first frame, put in at the next start | The old one was back after 90 s |
| An installed copy updates itself | "Installed apps" shows the new version. Another copy of the app does not change it |
| The window cannot open, or the engine ends (both forced in a trial build) | A message says so and names `crash.txt`, then the app ends |

## Installer

The files of `scripts/release.ps1` with a trial key; installed and removed without questions.

- It installs for the current user only, with a start menu entry and, if chosen, a desktop icon.
  Both carry the same app ID as the window.
- After uninstalling nothing was left: no folder, registry key or shortcut.
- An uninstall without questions (`/VERYSILENT`) keeps the settings and the history in
  `%APPDATA%\Blinksave`. That is on purpose, as nobody was asked.

## Security

- **DLLs beside the program.** Copies of the 80 or so DLLs that the app loads from Windows were put into
  its folder. Without protection it loaded 22 of them from there; now it loads four:
  `CRYPTBASE.DLL`, `icu.dll`, `UMPDC.dll` and `Microsoft.Internal.WarpPal.dll`. Windows loads
  these before the program can say anything. The installed app has a folder of its own, so this
  concerns only a copy that is started among other downloads.
- **Cookies during live recordings.** For a live stream that needs the Firefox sign-in, yt-dlp
  gives the cookie to ffmpeg on its command line, which other programs of the same user can read
  while it records. The settings say so. It was not tried with a real account.
- **Opening saved files.** A harmless script was put into the history as if it had been saved.
  `Open` showed it in its folder and did not run it. Only video, sound and subtitles are opened.

## Speed and size

The release build, window 980x720.

| | Measured | Goal |
|---|---|---|
| Start until the first frame | 190 to 255 ms, five starts | under 400 ms |
| Memory at rest | 70 MB in use, 92 to 112 MB private | under 130 MB |
| Processor at rest, visible and minimised | 0.00 % and 0.08 % | under 0.5 % of a core |
| Processor with 3 downloads, visible and minimised | 0.8 to 2.6 % and 0.6 to 0.8 % of a core | |

The processor time is that of the app itself; yt-dlp and ffmpeg come on top. The window was open
behind others, or minimised. Closing the app right after its start, 24 times, left no program
behind.

## Limits

- Windows loads four DLLs from the folder of the program before the app can prevent it, see above.
- Deno keeps its cache in Blinksave's own folder, and uninstalling removes it.
- A site that always breaks off a piece of a stream exactly between two packets looks like a site
  with a gap of its own. Such a video is saved with the gap.
- If a server names no length and breaks off the very last piece of a stream just where a frame
  ends, the video can be saved without its last moments, 2 s at most in the trials.
- A sign-in page of a public network that lasts longer than about 13 s ends the download with a
  reason. `Retry` goes on with the good pieces.
- When another program makes the window repaint many times at once, as some screenshot tools do, a
  single picture can be plain grey. In 43,000 looks at the screen during usual scrolling it never
  was.

## Not tried

- A disk that is really full, and a power loss.
- YouTube going silent in the middle of a download, and the check for bots that follows.
- The app killed in the middle of its own update by hand. Automatic tests do it at some points.
- A live page that is open, but whose stream needs a sign-in.
- **The notification on the screen.** Notifications are off for all apps on this computer. The app
  does hand one to Windows when the last download ends behind another window. How it looks, its
  icon, and that a click brings the window forward have not been seen.
- **The progress in the taskbar.** The taskbar hides itself on this computer, so it was not seen.
- Sign-in with Firefox, videos with an age limit, and recordings of real live streams.
- Dragging rows past the edge of the list with a real mouse.
- Windows 10, other graphics cards, more than one screen, and a slow line.
- A screen reader.
- The question of the uninstaller whether to keep the settings and the history.
- An update from GitHub itself, as there is no release yet.
