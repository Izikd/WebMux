# Swift WebMux → Tauri WebMux: feature transition

Status key:

- **Ported**: works the same way; any difference is noted.
- **Changed**: available, but works differently.
- **Not ported**: missing from the Tauri app.

"Verified" means checked by a unit test or by the isolated run on a copy of real data
(`./build.sh isolated`). Everything else was ported from the Swift code but still needs a manual check in the app.

## Data carried over (no migration step)

| Feature | Status | How | Verified |
|---|---|---|---|
| Service list, order, names, URLs | Ported | Same `~/Library/Application Support/WebMux/services.json`, same JSON format (uppercase UUIDs, `faviconPath`, `faviconSourceURL`). Either app can read the other's file. | Unit test; isolated run loaded all 6 services |
| Service icons | Ported | Same `favicons/<ID>.png` files, read from the stored `faviconPath` | Isolated run |
| Logins, cookies, storage per service | Ported | Same bundle id `com.webmux.app`, so the same `~/Library/WebKit/com.webmux.app/WebsiteDataStore/<id>`. Each service uses `WKWebsiteDataStore(forIdentifier: service.id)` as before. | Isolated run: Google Messages opened its conversations page and Claude opened `/new`, both already signed in |
| WhatsApp encryption key (WebCrypto) | Ported | WebKit's keychain item is named after the bundle id (`com.apple.WebKit.WebCrypto.master+com.webmux.app`), which is unchanged. macOS may ask once to allow access, as after a Swift rebuild. | Keychain item confirmed to exist; prompt not observed |
| Window size and position | Ported | Same UserDefaults key `mainWindowFrame`, same `{{x, y}, {w, h}}` format. Full-screen and minimized frames are still not saved, and a frame that's off every screen is ignored. | Unit test for the format |
| "Preload all services" setting | Ported | Same key `preloadServices`, on by default | Isolated run preloaded all 6 |
| Remembered camera/microphone choices | Ported | Same key `mediaPermissions`, same `scheme://host:port\|device` entries | Not yet |
| Font override settings (`fontEnabled`, `fontFamily`, `fontSize`) | Not ported (not needed for now) | The values stay in UserDefaults, but the Tauri app ignores them. Override is currently off on this Mac. | n/a |
| "Debug logging for web pages" setting | Ported | Same key `debugPages` | Isolated run: page lines from all services reached the unified log under `PageDebug` |

## Main window and sidebar

| Feature | Status | Notes |
|---|---|---|
| Single main window | Changed | Closing the window now hides it and keeps services running. Clicking the Dock icon shows it again; Cmd+Q quits. |
| Icon sidebar (52 px) with selection highlight and name tooltip | Ported | HTML instead of SwiftUI. Missing icons show a globe. |
| Drag to reorder services | Ported | HTML drag and drop; the new order is saved to `services.json` |
| Right-click menu: Refresh, Edit… | Ported | Native macOS menu |
| Settings (gear) and Add (+) buttons | Ported | They open separate windows instead of sheets |
| Settings… in the app menu (Cmd+,) | Ported | New in the Tauri app |
| First service selected at launch | Ported | |
| Alert when `services.json` can't be read (backup, read-only mode, Show in Finder) | Ported | Same wording and behaviour. Unit test covers the backup. |
| About window with git version and build date | Ported | Own window opened from "About WebMux" in the app menu. Shows the same content; the Runtime row now says Rust · Tauri · macOS. The version comes from `git describe` (or the release tag) and the date from the build. |
| Standard Edit menu (copy, paste, undo) | Ported | Tauri's default menu |

## Web views

| Feature | Status | Notes |
|---|---|---|
| One isolated web view per service, kept alive while switching | Ported | |
| Preload services one at a time at launch (selected first, next after load finishes or 15 s) | Ported | |
| Safari 18.3 user agent | Ported | Same string |
| Refresh: stop background scripts (service workers), clear memory cache, reload in a new web view, keep logins | Ported | Same WebKit calls. The spinner shows while the old data is cleared, as before. |
| JavaScript `alert` / `confirm` / `prompt`, titled "host says:" | Changed | Added through native code, because wry has none. They appear as app-modal dialogs instead of sheets on the window. |
| `window.close()` closes the popup | Ported | Native code; it never closes the main window |
| File upload (`<input type=file>`) | Changed | wry's built-in picker, shown as a standalone panel instead of a sheet |
| Camera / microphone prompt with "Remember my choice for this site" | Ported | Native code replaces wry's handler, which would otherwise ask twice for camera plus microphone |
| Camera / microphone usage descriptions, plain-HTTP loads allowed | Ported | Same `Info.plist` keys |

## Popups and links

| Feature | Status | Notes |
|---|---|---|
| Sign-in popups open in the app with a working `window.opener` | Ported | Same rules: known sign-in hosts, OAuth paths and query parameters, `about:blank`, an explicit size, or same-site. The popup shares the service's session. Unit test covers the rules. |
| Popup window size (sign-in 520×680, other 1000×760, page-requested size clamped) centred over the main window | Ported | |
| Popup title follows the page title | Ported | |
| Other new windows (`target=_blank`, `window.open`) open in the default browser | Ported | |
| Plain link clicks to another site open in the default browser | Changed | wry doesn't let the app replace its navigation handling, so an injected script (`ui/links.js`) routes these clicks through the popup rules. It handles plain left clicks in the main frame. Sign-in links and same-site links still open in the app. Links inside iframes, and links whose clicks the page handles itself, are no longer sent to the browser. |

## Downloads

| Feature | Status | Notes |
|---|---|---|
| HTTP downloads (attachment, or a file type WebKit can't display) with a save dialog | Ported | wry starts the download, then the app shows a save panel |
| `<a download href="blob:…">` | Ported | Same script as the Swift app (`ui/blob-downloads.js`), in all frames. It sends the file to the app through a dedicated WebKit message handler, then a save panel opens. |
| `window.open("blob:…")` downloads | Ported | Same script |
| Adding a file extension from the MIME type for blob downloads | Ported | Same table. Unit test covers it. |

## Service editor

| Feature | Status | Notes |
|---|---|---|
| Add and edit a service (name, URL, `https://` added when missing) | Ported | Unit test covers URL normalisation |
| Built-in list of known services with search | Ported | Same 37 entries |
| Fetch Icons: HTML `<link>` icons, web app manifest icons, `/favicon.ico` | Ported | Own Rust code instead of the FaviconFinder library, covering the same sources |
| Icon scoring and pre-selecting the saved icon | Ported | Same scoring. Unit test covers it. |
| Icons resized to 64×64 PNG | Ported | |
| Live icon preview in the sidebar before Save | Ported | The preview is held in memory; the saved icon file isn't touched until Save. Cancel, or closing the editor any other way, restores the saved icon. |
| An edited URL applies immediately | Ported | The service reloads in a new web view |
| Remove service: confirmation, then delete its icons and website data (retried while WebKit still holds the data) | Ported | |
| Fetch missing icons at launch | Ported | |

## Settings window

| Feature | Status | Notes |
|---|---|---|
| Preload all services at launch | Ported | |
| Reset remembered camera/microphone choices | Ported | |
| Font override (family picker, size, live preview) | Not ported (not needed for now) | |
| Troubleshooting: debug logging for web pages | Ported | Applies to services loaded after the change (Refresh one, or restart) |
| Troubleshooting: Restart WebMux | Ported | Quits and reopens the app. A helper waits for the old process to exit, so the single-instance check doesn't block the new one. |

## Housekeeping and safety

| Feature | Status | Notes |
|---|---|---|
| Delete website data and icons left by removed services at launch | Ported | Same safeguard as Swift: runs only when the list was read from an existing `services.json`, never after a load failure or with a missing file. Unit tests cover the icon matching and the safeguard flag. Isolated run: a planted orphan data store was removed and the 6 real ones were kept. |
| Refuse to run alongside another copy | Ported | Applies to any process with the same bundle id. The guard is skipped when `CFFIXED_USER_HOME` is set, for isolated test runs. |
| One-time backup before the switch | Ported | `./build.sh install` makes an APFS-clone backup in `~/Library/Application Support/WebMux-backup-before-tauri` |
| App logs in the unified log (`log show --predicate 'subsystem == "com.webmux.app"'`) | Ported | Same subsystem and categories (`ServiceStore`, `PageDebug`, …). Lines also go to stderr. |

## Build, signing, release

| Feature | Status | Notes |
|---|---|---|
| Build without Xcode | Changed | No SDK selection or linker workarounds needed. Needs Rust (in `~/.cargo`) and Node (`npx`). |
| `./build.sh install` replaces `/Applications/WebMux.app` and launches it | Ported | It also quits the running WebMux and takes the backup |
| Signing with the "WebMux Dev" certificate and the same entitlements | Ported | The keychain still trusts each build by its code hash, so the keychain prompt after a rebuild remains |
| GitHub release workflow (`release.yml`) | Ported | On a `v*` tag it builds with Tauri, signs ad-hoc and publishes `WebMux-<tag>.zip`, the same asset name as before. The build step was rehearsed locally. |
| `install.sh` for releases | Ported | Unchanged: the release asset and app layout are the same |
| Version and build date from git | Ported | `./build.sh bundle` uses `git describe`; releases use the tag |
| App size | Changed | 10 MB bundle (Swift: 6.7 MB) |

## Uncommitted work from the Swift version

| Feature | Status | Notes |
|---|---|---|
| Page debug logging (`PageDebug.swift`) | Ported | Same script (`ui/page-debug.js`) and log category, with a Settings toggle |
| Restart WebMux (`AppRelaunch.swift`) | Ported | Settings → Troubleshooting |
