<p align="center"><picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="extension/icons/icon-128.png">
  <img src="docs/images/logo.webp" width="160" alt="">
</picture></p>
<h1 align="center">EyeDM</h1>
<p align="center"><b>A fast, free download manager for macOS and Windows.</b><br>
Files in several parts at once, downloads that resume, videos straight from your browser, and torrents.</p>

<p align="center">
  <a href="https://github.com/hmzi67/eyeDM/releases/latest"><img src="https://img.shields.io/github/v/release/hmzi67/eyeDM?label=release&color=3f8fd0" alt="Latest release"></a>
  <a href="https://github.com/hmzi67/eyeDM/actions/workflows/release.yml"><img src="https://img.shields.io/github/actions/workflow/status/hmzi67/eyeDM/release.yml?branch=main&label=build" alt="Build status"></a>
  <a href="#install-on-a-mac"><img src="https://img.shields.io/badge/macOS-14%2B-0b162e?logo=apple&logoColor=white" alt="macOS 14 or later"></a>
  <a href="#install-on-windows"><img src="https://img.shields.io/badge/Windows-64--bit-0b162e" alt="64-bit Windows"></a>
  <img src="https://img.shields.io/badge/engine-Rust-3f8fd0?logo=rust&logoColor=white" alt="Engine written in Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-4fc9c0" alt="MIT licence"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#whats-new">What's new</a> ·
  <a href="#installation">Installation</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#limitations">Limitations</a> ·
  <a href="#for-developers">For developers</a>
</p>

<p align="center"><a href="docs/demo.mp4?raw=true"><picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/demo-still.webp">
  <img src="docs/images/demo.webp" width="720" alt="Demo: a video on a web page is sent to EyeDM with one click and downloads over eight connections">
</picture></a><br>
<a href="docs/demo.mp4?raw=true"><b>Download the demo with sound</b></a> (MP4, 31 seconds, 7.5 MB)</p>

## Overview

EyeDM takes over downloads from Chrome, Edge and Brave, fetches each file over several connections, and picks up
where it stopped after an interruption. It also saves videos and playlists, records live broadcasts and downloads
torrents, all in one list. It is a small native program with an engine in Rust: no Electron and no web view.

<p align="center"><img src="docs/images/main.png" width="720" alt="The main window on a Mac with sample downloads: two running in eight parts each, one paused, one failed, one waiting for the schedule, two done"></p>

<p align="center"><sub>The Mac app with sample downloads. The Windows app looks different.</sub></p>

## Features

**Downloads**

- **Several connections per file**, up to 32. When one part finishes early, it helps with another, and the
  progress bar shows every part.
- **Resume** after a pause, a lost connection, a crash or a restart, and with a new link when the old one has expired.
- **HTTP, HTTPS and FTP**, with Basic and Digest logins.
- **Many links at once:** paste a text, and EyeDM finds the addresses in it.
- **Links on a page:** give the address of a page, filter what it links to, and download what you tick.

**Torrents**

- **Magnet links and `.torrent` files** in the same list as every other download.
- **Choice of files:** see the names and sizes first, and tick only what you want.
- **Nothing more to install:** [aria2](https://aria2.github.io), which does the work, comes with the app.
- **Sending stops** when the download is complete, and is limited to 512 KB/s until then.

**Videos**

- **YouTube and other streaming sites**, with a choice of quality, through [yt-dlp](https://github.com/yt-dlp/yt-dlp).
- **Playlists and channels:** pick the videos you want and one quality for all of them.
- **Live recording** of broadcasts. Stop when you like, and the video is kept.

**Control and privacy**

- **Browser add-on** for Chrome, Edge and Brave that hands downloads to the app.
- **Queue, schedule and speed limit**, and shutting down the computer when everything is finished.
- **Rules of your own:** file types and a folder for each category, connections for single sites, and a proxy.
- **Private:** no account, no analytics, no server of its own. Saved logins are encrypted.

### Platforms

| | macOS | Windows |
|---|:---:|:---:|
| Everything listed above | ✅ | ✅ |
| Magnet links and `.torrent` files open in EyeDM from the browser or file manager | ✅ | Paste the link or open the file in EyeDM |
| Light and dark theme | ✅ | – |

## What's new

| Version | Added |
|---|---|
| **0.5.0** | Torrents from magnet links and `.torrent` files, with a choice of files |
| **0.4.0** | Playlists and channels, live recording, links on a page, FTP, Digest logins, less to fetch again after a crash |

Every build is on the [releases page](https://github.com/hmzi67/eyeDM/releases).

## Installation

| Your computer | File from the [latest release](https://github.com/hmzi67/eyeDM/releases/latest) |
|---|---|
| Mac with an M1 or later, macOS 14 or later | `EyeDM-mac-apple-silicon.zip` |
| Mac with Intel, macOS 14 or later | `EyeDM-mac-intel.zip` |
| Windows, 64-bit | `EyeDM-Setup.exe` |

`SHA256SUMS.txt` in the release has the checksums.

### Install on a Mac

**1. Install the app**

Download the file for your Mac and open it to unpack it. Then, in Terminal:

```sh
cd ~/Downloads/EyeDM-mac-*/
xattr -dr com.apple.quarantine .
./install.sh
```

This puts it in `~/Applications` and registers it with your browsers.

> [!NOTE]
> The app is not notarised by Apple, so macOS refuses a downloaded copy. The `xattr` line tells macOS that you trust
> this one; leave it out if you do not, and [build the app yourself](#build-on-a-mac).

**2. Add the browser add-on**

1. Open the browser's extensions page, such as `chrome://extensions`, and turn on **Developer mode**.
2. Choose **Load unpacked** and pick `~/Library/Application Support/EyeDM/extension`.
   In the file dialog, <kbd>⌘</kbd><kbd>⇧</kbd><kbd>G</kbd> lets you paste that path.

**3. For videos** (optional)

```sh
brew install yt-dlp ffmpeg
```

<details>
<summary>Updating, removing and the keychain question</summary>

- **Update:** quit EyeDM and install the new version in the same way. Reload the add-on on the extensions page.
- **Installed when it was still called Tidepull?** `install.sh` takes over your list and settings. Then remove
  the add-on in your browser and load it again from the folder above.
- **Remove:** `./install.sh --uninstall`. Your downloads and the list stay.
- **Keychain:** logins are encrypted with a key in the keychain. After an update, macOS asks
  once whether it may use that key; choose *Always Allow*.

</details>

### Install on Windows

1. Download `EyeDM-Setup.exe` and run it. It needs no administrator rights.
2. In EyeDM, open **Menu > Options > Browsers** and follow the steps there to add the browser add-on.
3. For videos in higher qualities, install [ffmpeg](https://ffmpeg.org/). For YouTube,
   [Node.js](https://nodejs.org/) helps too. Both are optional.

> [!NOTE]
> The installer is not signed, so Windows may show a "Windows protected your PC" warning; you can compare the file with
> `SHA256SUMS.txt`. Some antivirus programs also warn about `aria2c.exe`, the part for torrents. EyeDM has only been
> tried on Windows 11 and, by automatic checks, on Windows Server 2025.

## Usage

| To download | Do this |
|---|---|
| A file in the browser | Click it as usual. EyeDM asks for the name and folder, then starts. |
| One or many addresses | Choose **Add Download** (<kbd>⌘</kbd><kbd>N</kbd> on a Mac) and paste an address, or a text with several. |
| A torrent | Paste a magnet link like any address, or choose **Open Torrent File** in the File menu (Windows: **Torrent file** in the menu). Tick the files you want. |
| A video | Use the button that the add-on shows on a player, then pick a quality. |
| A playlist or channel | Choose **Videos of a List** in the File menu (Windows: **Videos of a playlist** in the menu). |
| The links on a page | Choose **Links on a Page** in the File menu (Windows: **Links of a page** in the menu). |
| A live broadcast | Add its address like a video's, and choose **Record**. |

- **Settings** (<kbd>⌘</kbd><kbd>,</kbd> on a Mac): folder, connections for each file, downloads at once, the speed limit,
  file types for each category, limits for single sites, the proxy, and the theme on a Mac.
- **An expired link** (on a Mac): right-click the download and choose **Get a New Link**. Start the file again in the
  browser or paste a new address, and EyeDM continues where it stopped.
- **Schedule and shutting down** (on a Mac): use the clock in the toolbar. EyeDM must be open and the Mac awake when the
  schedule begins. macOS asks once whether EyeDM may shut down the Mac.

<p align="center">
  <img src="docs/images/add.png" width="400" alt="The question before a download: its name, size and folder">
  <img src="docs/images/torrent.png" width="400" alt="The window of a torrent: its six files with their sizes, each with a tick box, the name and the folder">
</p>
<p align="center"><sub>Before a download starts: a file, and a torrent with a choice of its files.</sub></p>

## Limitations

> [!IMPORTANT]
> Only download and share what you have the right to.

- **Torrents:** while one downloads, parts of it are also sent to others, at up to 512 KB/s, and they can see your IP
  address. A proxy does not hide it. Sending stops when the download is complete.
  Torrents of version 2 alone are not supported. The firewall may ask whether `aria2c`, the part for torrents, may
  accept connections; without that, a download still works, but can be slower.
- **Video:** nothing with DRM, and nothing that needs a login.
- **Live broadcasts:** only HLS streams with picture and sound together and without encryption. Recording starts when you
  press Record, not at the beginning of the broadcast, and cannot be paused.
- **Playlists:** the first 500 videos.
- **Links on a page:** one page at a time, its first 5,000 links. Links that the page adds by script are not found.
- **FTP:** no encryption (FTPS) and not through a proxy. The browser add-on does not hand over FTP links.
- **Changed files:** if a server gives neither an ETag nor a Last-Modified date, EyeDM compares up to 12 small samples
  of the data it already has, and the last 4 KB before each point where it continues. A small change elsewhere in the
  file can go unnoticed. For important files, compare the checksum.
- **After a power cut**, about the last second or two of a download is fetched again, up to about five on a slow disk.
  If only the app crashes, a Mac normally loses nothing that was already written; Windows fetches the last second or
  two again.

## For developers

```mermaid
flowchart TB
  B[Browser add-on] -->|native messaging| H[dm-host]
  H --> A[Mac or Windows app]
  A --> E[dm-engine]
  E -->|several connections| S[(Web server)]
  E -->|videos| Y[yt-dlp and ffmpeg]
  E -->|torrents| T[aria2]
```

| Folder | Purpose |
|---|---|
| `crates/dm-engine` | Downloading, resuming, queues, limits and storage |
| `crates/dm-mac`, `mac` | The Mac app: a bridge to the engine, and the windows in Swift |
| `crates/dm-app` | The Windows app, drawn with the plain Win32 API |
| `crates/dm-api` | The interface between the engine and the apps |
| `crates/dm-host` | Passes downloads from the add-on to the app |
| `crates/dm-setup` | Installer and uninstaller for Windows |
| `crates/dm-testserver` | A local server that misbehaves on purpose, for tests |
| `extension` | The browser add-on, in plain JavaScript |

More to read: [how the browser part works](docs/BROWSER.md), [how videos work](docs/VIDEO.md),
[how torrents work](docs/TORRENTS.md), [tests and pull requests](CONTRIBUTING.md), [security](SECURITY.md).

Settings and unfinished downloads are kept in `~/Library/Application Support/EyeDM` on a Mac and in
`%LOCALAPPDATA%\EyeDM` on Windows, where cookies and logins are encrypted with Windows' own data protection.

### Build on a Mac

You need [Rust](https://rustup.rs/) and Xcode's command line tools with Swift 6 (`xcode-select --install`).

```sh
git clone https://github.com/hmzi67/eyeDM.git
cd eyeDM
scripts/build-aria2.sh   # for torrents, once
mac/build.sh             # makes dist/EyeDM.app
mac/install.sh
```

### Build on Windows

You need [Rust](https://rustup.rs/) 1.100 or later with the GNU toolchain. Visual Studio and a C compiler are
not needed.

```sh
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
```

This makes `target/release/eyedm.exe`. Start it with `--mock` to see the window with sample data.

## Credits and licence

EyeDM is based on [Tidepull](https://github.com/SarmadRazaq/tidepull) by SarmadRazaq and is under the
[MIT licence](LICENSE).

The libraries it uses are listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt)
(for the Mac: [mac/THIRD-PARTY-LICENSES.txt](mac/THIRD-PARTY-LICENSES.txt)). The Windows installer also carries an
unchanged `yt-dlp.exe`, a separate program under the GPL version 3 or later; see
[scripts/yt-dlp-licence.txt](scripts/yt-dlp-licence.txt). Both apps carry `aria2c`, a separate program under the GPL
version 2 or later; see [scripts/aria2-licence.txt](scripts/aria2-licence.txt). Its source is attached to each release.

EyeDM is not connected with any other download manager, with yt-dlp or aria2, or with the other projects of the same name.
