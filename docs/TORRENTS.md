# Torrents

The engine runs `aria2c`, a separate program that comes with the app, as one ordinary entry of the
list (`dm-engine/src/torrent.rs`; `metainfo.rs` reads `.torrent` data itself). Types: `dm-api`, `*Torrent*`.

## Limits, on purpose
- Parts are sent to others while a download runs, at most 512 KB/s, and not after its end. Whoever takes
  part sees the user's IP address. The window says both.
- A proxy is used for trackers, never for other peers. The window says that it does not hide the address.
- No looking for peers before the user asked: a copied magnet link only opens "Add a link".
- Only what aria2 1.37.0 can do: version 1 and hybrid torrents. Version 2 alone is `Unsupported`.
- On Windows, magnet links and `.torrent` files are not registered; they are pasted or opened in the menu.
  On a Mac the app offers itself for both; the user decides in the Finder or the browser.

## Asking
`ProbeTorrent` with a magnet link looks for the torrent's description until it is found or `CancelProbe`
comes. The answer has the names and sizes of the files, and the description as bytes, so that adding does
not look for it again. `AddTorrent` names the files to get and always saves under a free name.

## Files
In `downloads/<id>`: `meta.torrent`, which stays to download again; `files.json`, what was finished: all that
EyeDM may ever delete in a finished folder; and `torrent/` with the data while it runs. `dht.dat` in the data
folder has peers of earlier downloads. What was finished goes to the target folder in one step.

## The program
- Beside our own program (`aria2c`, on Windows `tools\aria2c.exe`); on a Mac also Homebrew's.
- Magnet links, names and passwords go through its standard input, never the command line.
- It ends with the app, and its `.aria2` file lets it go on. After a crash it checks what it has.
- Mac: `scripts/build-aria2.sh` builds it from source. Windows: `scripts/get-aria2.sh` gets the project's own
  file. Licence and checksums: `scripts/aria2-licence.txt`; the source is attached to every release.

## Tests
`cargo test -p dm-engine --test torrent` uses a pretended aria2c. With the real one, and only this computer:

```sh
EYEDM_ARIA2C="$PWD/tools/aria2c" cargo test -p dm-engine --test torrent -- --ignored
```
