# Browser integration

Browser add-on (Manifest V3; Chrome, Edge, Brave) <-> `eyedm-host.exe` (native messaging)
<-> running `eyedm.exe`, which shows its "New download" window in front.

- Host name `com.eyedm.host`. Add-on ID `clpjlmjhljigfionkipgjlipjngpiggg` (fixed by `key` in
  `extension/manifest.json`). `allowed_origins` lists only that ID.
- Installed layout: `%LOCALAPPDATA%\Programs\EyeDM\` with `EyeDM.exe`,
  `eyedm-host.exe`, `com.eyedm.host.json`, `extension\`, `Uninstall.exe`. The host
  starts `EyeDM.exe` from its own folder and never from anywhere else.
- Registration, HKCU, default value = path of the host's JSON file:
  `Software\Google\Chrome\NativeMessagingHosts\com.eyedm.host`,
  `Software\Microsoft\Edge\NativeMessagingHosts\...`,
  `Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\...` and `Software\Chromium\...`.

- On a Mac, the app writes the same JSON file into `NativeMessagingHosts` of each browser's
  folder in `~/Library/Application Support` at every start (`dm-mac/src/browsers.rs`), and copies the add-on
  to `EyeDM/extension` there. The host is `EyeDM.app/Contents/MacOS/eyedm-host` and
  starts that app only.

## Messages (JSON, UTF-8, at most 1 MB)

Request, add-on to host:

    {"v":1,"type":"ping"}
    {"v":1,"type":"open"}                      show the main window
    {"v":1,"type":"add","items":[ITEM, ...]}   1 to 500 items
    {"v":1,"type":"video","page":PAGE}         a player on a page; opens the "Download a video" window

ITEM: `url` (required, http/https), `referer`, `user_agent`, `file_name`, `mime`, `size`,
`cookies`: [{"url":"https://host/","header":"a=b; c=d"}] (at most 10).
All but `url` are optional. `file_name`, `mime` and `size` are hints only.

PAGE: `url` (required, http/https), `title` (at most 300 characters, a hint only), `streams` (at most 5
addresses, http/https), `user_agent`. Replies as for `add`.

Reply: `{"v":1,"ok":true,"version":"0.5.0"}` or `{"v":1,"ok":false,"error":CODE}`, CODE one of
`bad_request`, `not_installed`, `no_answer`, `closing`, `refused`.
`ok` to `add` means the running app has taken the items; only then may the add-on cancel the
browser's own download. On any other outcome the browser's download must simply go on.

The host forwards the JSON to the app by WM_COPYDATA with its own dwData magic (0x54494242),
starting the app with `--minimized` if needed. On a Mac it uses the socket
`browser.sock` in the data folder, which only the same user can open: length (4 bytes, little endian),
JSON, and one byte back. Nothing from a message ever goes on a command
line, to a log or to a file in the clear.

## Rules

- Pages are untrusted. A content script's message may only ask for its own page's links or media.
  Never let a page start a download without the app's window asking the user.
- Cookies: only for the item's own addresses, without the SameSite ones the browser would hold back
  from the page that asked (the app asks the server before the user has clicked anything), never logged, stored only DPAPI-encrypted with the
  unfinished download and removed when it is complete or deleted. Never cookies of private
  windows unless the user allowed the add-on there.
- No remote code, no analytics, no contact with any server.
- Videos of streaming sites, whose player has no plain file, go by the `video` message; see
  [VIDEO.md](VIDEO.md). The add-on shows no button for live broadcasts and playlists, whose address
  goes into the app. Not supported: DRM-protected media and videos that need a login.

## Details of the host and app

- One invalid item or cookie refuses the whole message with `bad_request`, so the add-on checks
  and drops bad ones first. Limits: address 16 KB, cookie header 32 KB, user agent 1 KB.
- A referer that is not http/https is dropped, and so is a title that is too long or has control
  characters. The other limits of a page are checked like those of an item.
- An `add` with the address of a YouTube video opens the "Download a video" window too. Among
  several items such addresses are left out, and the window says so.
- There is one such window per page address and set of streams; for YouTube, per video.
- `refused` also means that more than 2,000 items are waiting, or that all items are of sites that
  check for a real browser (Cloudflare's `cf-mitigated: challenge`). EyeDM never works around that
  check: it remembers the site until it ends, and the browser downloads the file itself.
- The host answers every message within 10 seconds, with `no_answer` if the app has not taken it
  by then. The add-on waits 12.
- Whatever the app has taken and the user has not decided about when the app ends (Exit, setup,
  signing out) goes into the list as a stopped download, unless an unfinished one with the same
  address is there already. Undecided windows are not saved.
- Referers follow the browsers' default: the full address for the same site, only the site for
  others, nothing from https to http.
- `eyedm-host.dev.json` beside the host, for tests only: `data_dir`, and `quiet` for
  `--no-shell --no-clipboard`.
