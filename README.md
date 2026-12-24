<p align="center"><picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="extension/icons/icon-128.png">
  <img src="docs/images/logo.webp" width="160" alt="">
</picture></p>
<h1 align="center">EyeDM</h1>
<p align="center">A free download manager for Windows and macOS, written in Rust.</p>

EyeDM downloads a file in several parts at once, picks up where it stopped after an interruption,
and takes over downloads from Chrome, Edge and Brave. It is a small native program, with no
Electron and no web view.

<p align="center"><img src="docs/images/main.png" width="720" alt="The main window on a Mac with sample downloads: two running in eight parts each, one paused, one failed, two done"></p>

The pictures show the Mac app. On Windows the program looks different and is still called Tidepull,
its name until now; so are some folders on a Mac.

## Features

- **Several connections per file**, up to 32. When one part finishes early, it helps with another.
- **Resume** after a pause, a lost connection, a crash or a restart.
- **Expired links:** *Get a new link* continues the same file from a fresh address.
- **Browser add-on** for Chrome, Edge and Brave that hands downloads to the app.
- **Videos** from YouTube and other streaming sites, with a choice of quality, through
  [yt-dlp](https://github.com/yt-dlp/yt-dlp).
- **Queues, a schedule, speed limits, categories** and lists of links.
- **Shut down the PC when finished**, with a 60-second countdown you can cancel.
- **Private:** no account, no analytics, no server of its own.

<p align="center"><img src="docs/images/add.png" width="480" alt="The question before a download: its name, size and folder"></p>

## Install

1. Download `Tidepull-Setup.exe` from the [latest release](https://github.com/SarmadRazaq/tidepull/releases/latest)
   and run it. It needs no administrator rights.
2. Add the browser add-on, which is not in the Chrome Web Store: in Tidepull, open
   **Menu > Options > Browsers** and follow the steps there.

The installer is not signed, so Windows may show a "Windows protected your PC" warning. You can compare
the file with `SHA256SUMS.txt` in the release, or build it yourself.

Tidepull needs 64-bit Windows and has only been tried on Windows 11. For videos in higher qualities, install
[ffmpeg](https://ffmpeg.org/); for YouTube, [Node.js](https://nodejs.org/) helps too.

## On a Mac

There is no ready-made download; build it with [Rust](https://rustup.rs/) and Xcode's command line tools
(Swift 6), on macOS 14 or later:

```sh
mac/build.sh     # makes dist/EyeDM.app
mac/install.sh   # puts it in ~/Applications and registers it with Chrome, Edge and Brave
```

Then add the add-on as `mac/install.sh` says at its end. `mac/install.sh --uninstall` removes both again.
The app is signed for your own Mac only, so a copy of it will be refused on another one.

For videos: `brew install yt-dlp ffmpeg`. Logins are encrypted with a key in the keychain; after you build a
new version, macOS asks once whether it may use that key (choose *Always Allow*).

The Mac version downloads, resumes and queues with the same engine. It does not yet have the schedule,
*Get a new link*, shutting down when finished, a proxy setting, per-site limits, themes and the choice of own categories.

## Limits

- No FTP, no torrents and no site grabber.
- Basic logins only; Digest is not supported. Some proxies refuse plain `http://`.
- No DRM-protected video and no live streams. Only download what you may save.
- If a server gives no version information (ETag or Last-Modified), EyeDM may not notice that a file
  changed between two sessions. Compare checksums for important files.
- After a crash, up to about 5 seconds of data is downloaded again.

## Build

You need [Rust](https://rustup.rs/) 1.100 or later with the GNU toolchain. Visual Studio and a C compiler are
not needed.

```sh
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
```

This makes `target/release/tidepull.exe`. Start it with `--mock` to see the window with sample data.
[CONTRIBUTING.md](CONTRIBUTING.md) covers the tests and the installer.

## How it is put together

| Folder | Purpose |
|---|---|
| `crates/dm-engine` | Downloading, resuming, queues, limits and storage |
| `crates/dm-app` | The windows, drawn with the plain Win32 API |
| `crates/dm-api` | The interface between the two |
| `crates/dm-host` | Passes downloads from the add-on to the app ([docs/BROWSER.md](docs/BROWSER.md)) |
| `crates/dm-mac`, `mac` | The Mac app: a bridge to the engine, and the windows in Swift |
| `crates/dm-setup` | Installer and uninstaller |
| `crates/dm-testserver` | A local server that misbehaves on purpose, for tests |
| `extension` | The browser add-on, in plain JavaScript |

Videos are described in [docs/VIDEO.md](docs/VIDEO.md). Settings and unfinished downloads are kept in
`%LOCALAPPDATA%\Tidepull`; cookies and logins there are encrypted with Windows' own data protection.
On a Mac the folder is `~/Library/Application Support/Tidepull`.

## Licence

[MIT](LICENSE). The libraries it uses are listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt)
(for the Mac: [mac/THIRD-PARTY-LICENSES.txt](mac/THIRD-PARTY-LICENSES.txt)). The installer
also carries an unchanged `yt-dlp.exe`, a separate program under the GPL version 3 or later; see
[scripts/yt-dlp-licence.txt](scripts/yt-dlp-licence.txt).

EyeDM is not connected with any other download manager, with yt-dlp, or with the other projects of
the same name.
