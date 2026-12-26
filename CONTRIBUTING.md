# Contributing

Bug reports and pull requests are welcome. For a larger change, please open an issue first.

In a bug report, give the EyeDM and Windows versions, what you did and what happened. Leave out
private addresses, cookies and logins.

## Before a pull request

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

On a Mac, only these exist; run also `mac/build.sh`:

```sh
cargo clippy -p dm-api -p dm-engine -p dm-host -p dm-mac --all-targets
cargo test -p dm-api -p dm-engine -p dm-host -p dm-mac
```

`dm-mac` uses `format.rs`, `hint.rs`, `model.rs` and `urls.rs` of `dm-app`, so keep those free of Win32 calls.

The tests use a local server and temporary folders. The installer's tests need a few GB of free space and
can take many minutes while an antivirus program looks at each new file.

Add a test for a bug you fix. Anything that starts the app in a test must pass `--no-shell`, so that it
cannot open files or shut down the PC.

For the add-on, in `extension-tests` with Node.js 22 or later:

```sh
node --test rules.test.js
npx playwright install chromium
node browser.test.js
```

The browser tests start a Chromium of their own and leave your browsers alone.

## Dependencies

EyeDM builds with the `x86_64-pc-windows-gnu` toolchain and without a C compiler. Newer versions of `windows-sys`,
`schannel` and `native-tls` use raw-dylib imports, which need extra tools with that toolchain. That is why their
versions are pinned in `Cargo.toml`, and why `scripts/build-release.sh` refuses crates such as `windows-link`,
`getrandom`, `cc`, `ring` and `openssl-sys`. The Mac's own dependencies (rustls with `ring`) are outside that check.

After changing `Cargo.lock`, run `node scripts/third-party-licences.mjs`.

## The installer

Put the `yt-dlp.exe` named in `scripts/yt-dlp-licence.txt` into a folder `tools`, then run this in Git Bash (the first line gets
`aria2c.exe`, for torrents). `ffmpeg.exe` is built on Linux with mingw-w64 by `scripts/build-ffmpeg.sh windows`; or
take it from `ffmpeg-windows` on the page of a [build](https://github.com/hmzi67/eyeDM/actions).

```sh
bash scripts/get-aria2.sh
bash scripts/build-release.sh
```

It makes `dist/EyeDM-Setup.exe` and tries it out in a scratch folder.

## Releases

Each push to `main` publishes one: `.github/workflows/release.yml` builds the app for both kinds of Mac and the Windows
installer. Pushes that only change documentation do not. If a build or a test fails, nothing is published.

For a new version number, change it in `Cargo.toml` and `extension/manifest.json`, and run `cargo check` so that
`Cargo.lock` follows.
