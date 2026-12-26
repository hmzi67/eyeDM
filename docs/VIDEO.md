# Videos from streaming sites

The site's player gets its video in pieces, so there is no file to hand over. The add-on sends the
page's address, the app asks for a quality, and the engine runs `yt-dlp.exe`, then itself `ffmpeg.exe` to
join picture and sound (`join.rs`; yt-dlp never gets ffmpeg), as one ordinary entry of the list. Types: `dm-api`, `Video*`.

Measured on 2026-12-23 with yt-dlp 2026.12.12: qualities known after about 5 s; stop, resume and
join work. `yt-dlp.exe` starts itself a second time: killing only the first process leaves the other
writing, and the next start then damages the file. So the whole tree must end together.

## Limits, on purpose
- No DRM: formats with `has_drm` are dropped, nothing is worked around, and the add-on shows no
  button for protected media or on services that only have such media.
- Live: only HLS with picture and sound in one playlist, not encrypted, no cookies. A page is one video; its playlist only when asked for (`ProbeVideoList`).
- No cookies or logins go to yt-dlp. Videos that need them give `SignIn`.

## Add-on -> host -> app
`{"v":1,"type":"video","page":{"url","title","streams":[...],"user_agent"}}`; `url` required, at most
5 streams, all http/https, 16 KB each; title 300 characters. Replies as for `add`. The host treats it as `add`.
- The button shows on a player whose source is a blob/MediaSource or a playlist; plain files keep `add`.
- `url` is the page of that very video. YouTube: only watch, shorts, embed and youtu.be, rebuilt to
  `https://www.youtube.com/watch?v=ID`; previews in lists use their own link or show no button.
  Player in a frame: the frame's address. Else the page's address.
- `streams`: .m3u8/.mpd requests of the same tab and frame, seen by webRequest since the page loaded.

## App
"Download a video" window, in front like "New download": title, length, quality list with sizes, Save as,
category, Start / Later / Cancel. "Looking for qualities..." with Cancel meanwhile. Plain words for each
`VideoError`; `Outdated` offers the update. Options has the tool's state and an "Update" button.
Undecided windows at exit: lost is acceptable, nothing was cancelled in the browser.

## Playlists
- `ProbeVideoList` asks yt-dlp once (`--flat-playlist --yes-playlist`), not for each video, so formats
  and sizes are unknown. 500 videos at most, then `cut`. Lists in a list (a channel's tabs) are
  followed one level. Left out: anything but http/https, live, private and deleted ones, repeats. A
  page that is one video gives a list of one.
- `AddVideoList`: all or none, in order. The wish (`VideoRec.wish`) stays on record until the first
  run asks for the formats; then it is a video like any other. `UpTo(h)`: the best that is not higher,
  else the lowest. A page without a picture gives its sound; "sound only" fails if there is no
  sound on its own. The name gets its extension then too.
- Start now = into the main queue, which is set going: as many at once as `max_active` allows. Others
  that wait in that queue start too; stopped and failed ones do not. After a restart of the app the
  rest waits until the queue is started, as in any queue.
- An EyeDM from before this loads such an entry, takes the wish for a format that is gone, and looks
  for the same height itself (1080p for "best").

## Broadcasts
- yt-dlp hands every live stream to ffmpeg, which it does not get from us (tried with 2026.12.12:
  "m3u8 download detected but ffmpeg could not be found"). So it only names the playlist, as for plain
  files, and `video/live.rs` fetches the pieces: from the last three on, one after the other, read
  again every half piece length. Quality keys end in `|live`; `VideoRec.live` keeps it.
- Refused: `is_upcoming`, `post_live`, and what has no such playlist -> `Live`; DRM and SAMPLE-AES ->
  `Protected`; AES-128, byte ranges and master playlists -> `Failed`.
- Whole pieces go into `video/v.flive.ts` (or `.mp4`), which exists only once the first one is there, is a
  film by its first bytes, and is flushed. **While that file exists nothing is recorded again**: a run only
  finishes it. `join.rs` packs it as MP4; without ffmpeg, room or luck the stream is kept as it is,
  named after what it is (`film.ts`).
- Ends and is kept: Stop, StopAll or the end of a queue's time (`VideoRec.over`), ENDLIST, a disk with less than
  100 MB left, encryption or another film header in the middle, and retries used up. 403/404/410 or a long
  silence: yt-dlp is asked anew; the same broadcast goes on in the same file, else that was the end.
- EyeDM ends or crashes: the file stays, and the next start finishes it by itself. It does not go on
  recording. With nothing recorded, Stop is an ordinary stop and Resume begins anew.
- Pieces that cannot be had after three tries leave a gap. So does a speed limit below the broadcast's
  own rate.
- An EyeDM from before this does not know `live`; it cannot finish such an entry and may drop its data.

## Engine
- Programs: `yt-dlp.exe` from `tools\` beside EyeDM.exe only. `ffmpeg.exe`: `tools\`, then
  absolute PATH folders, links resolved. Node for YouTube's scripts: `%ProgramFiles%\nodejs\node.exe`
  if present. Never the current folder. A path for each can be given for tests.
- Mac: `ffmpeg` is beside our program; `yt-dlp` is a link in the data folder's `tools/`, then Homebrew's and PATH.
  The app carries yt-dlp's folder build as an archive (the single file takes up to 40 s to start) and unpacks it
  into `tools/yt-dlp-VERSION/` when the first video needs it, or when the app has a newer one. That build cannot
  update itself, so "Update" fetches the project's newest archive and compares its checksum (`mac/bundled.rs`).
- `scripts/build-ffmpeg.sh` builds ffmpeg with only the readers and writers of `join.rs`, no network, no
  conversion: 8 MB. A new container or codec in `join.rs` has to be added there too.
- A job object with kill-on-close holds the tree, the process put in it before it runs. Stop, delete,
  exit and a crash of EyeDM end all of it, and the next start waits until it is gone. No windows.
- Formats that are plain files (http/https, no cookies, no fragments, no DRM, only everyday headers) are
  fetched by the engine itself, picture and sound at once, each over several connections and with the
  usual splitting, so yt-dlp starts only once, for the question. Each file is a download of its own in
  `video/part-N`; `video.rs` adds them up. Requests are no longer than the site likes
  (`http_chunk_size`), as YouTube slows down longer ones.
- Where those files are is kept in memory only (`Env::direct`), never written: it is as good as a login.
  After a restart, or when the site refuses it (403/404/410), yt-dlp is asked once more; a second refusal
  without progress, or a server that cannot continue, leaves the video to yt-dlp from the start.
- Everything else (playlists, sites with cookies) is fetched by yt-dlp, as before, with one plain bar.
- Address, title, proxy login and the like never on the command line or in a log: yt-dlp reads them
  from stdin (`--config-locations -` or `--batch-file -`; check quoting with hostile addresses).
- Always: `--ignore-config --no-plugin-dirs --no-playlist --no-cache-dir --no-update`, no exec, UTF-8,
  progress by `--progress-template`; a clean environment without PYTHON* and the like.
- Works in the download's own temp folder; the finished file goes to its place by the engine's usual
  careful move (no overwriting, numbered names). Page and streams in the state sealed by DPAPI.
- Choices: one per height, best first. Up to 1080p prefer H.264 + AAC in MP4, above that the best in
  MP4 or MKV; plain https before playlists; then sound only (M4A). Without ffmpeg only formats that need
  no joining. Default: the best up to 1080p.
- Resume: the same format ids; if they are gone, start again at the same height.
- Status: Connecting, Downloading (bytes over all parts, never going back), Assembling, Complete. The
  usual retries, queues, schedule, speed limit (`-r`), proxy.
