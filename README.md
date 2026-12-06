<p align="center">
  <img src="logo.svg" width="128" height="128" alt="WebMux logo">
</p>

<h1 align="center">WebMux</h1>

<p align="center">
  All your web apps in one native macOS window.<br>
  <em>~10 MB · No Electron · Persistent sessions</em>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-14%2B-blue?logo=apple" alt="macOS 14+">
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri" alt="Tauri 2">
  <img src="https://img.shields.io/badge/Rust-stable-orange?logo=rust" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT License"></a>
</p>

---

WebMux is a lightweight native alternative to [Ferdium](https://ferdium.org) / Franz / Rambox. It aggregates web services (WhatsApp, Telegram, Slack, etc.) into a single sidebar-driven window using the system WebKit engine — no bundled browser, no Electron overhead.

Each service runs in its own isolated webview with persistent cookies and storage, so you stay logged in across restarts.

<p align="center"><img src="screenshot.png" width="720" alt="WebMux screenshot"></p>

## Install

The quickest way is the install script. It downloads the latest release, quits the running copy, replaces `/Applications/WebMux.app` and relaunches it:

```bash
curl -fsSL https://raw.githubusercontent.com/Izikd/WebMux/main/install.sh | bash
```

From a clone, run `./install.sh` (latest), `./install.sh v0.3.0` (a specific release) or `./install.sh --list`. See `./install.sh --help` for all options.

Or download the latest `.zip` from [Releases](https://github.com/Izikd/WebMux/releases), extract `WebMux.app`, and drag it to `/Applications`.

> **Note:** WebMux is not notarized with Apple, so macOS will block the first launch of a manually downloaded copy (the install script doesn't hit this, because `curl` downloads aren't quarantined). To allow it:
> 1. Open the app (macOS will show a warning — click **Done**)
> 2. Go to **System Settings → Privacy & Security**
> 3. Click **Open Anyway** next to the WebMux message
>
> You only need to do this once. Alternatively, run `xattr -cr WebMux.app` in Terminal before opening.

## Build from Source

```bash
git clone git@github.com:Izikd/WebMux.git
cd WebMux
./build.sh install
```

Requires macOS 14 (Sonoma)+, Command Line Tools (no Xcode), [Rust](https://rustup.rs) and Node.js (for `npx`).

## Build Commands

| Command | Description |
|---|---|
| `./build.sh test` | Unit tests |
| `./build.sh bundle` | Release build + `.app` bundle in `target/release/bundle/macos/` |
| `./build.sh isolated` | Run the bundle on a copy of your data in `/tmp` (your real data is untouched) |
| `./build.sh install` | Bundle, quit the installed copy, replace `/Applications/WebMux.app`, launch |

## Usage

- **Add a service**: click **+** in the sidebar, search the built-in list or enter a name and URL, pick an icon
- **Edit or remove a service**: right-click its icon → **Edit…**
- **Refresh a service**: right-click → **Refresh** (restarts that service, keeps you logged in)
- **Reorder**: drag icons in the sidebar
- **Sessions persist**: each service has isolated cookies/storage, no need to re-login after restart
- Sign-in popups open inside WebMux; other links open in your default browser

## How It Works

Each service gets its own WebKit data store (`WKWebsiteDataStore(forIdentifier:)`) for full cookie/storage isolation. Web views stay alive when switching between services, so pages don't reload. Services are persisted as JSON in `~/Library/Application Support/WebMux/`.

<details>
<summary>Architecture</summary>

```
WebMux/
├── Cargo.toml, build.rs       # Rust crate; version from git describe
├── tauri.conf.json            # bundle id, name, signing
├── build.sh                   # bundle / test / isolated / install
├── src/
│   ├── main.rs                # window, sidebar, service web views, popups, downloads
│   ├── store.rs               # services.json
│   ├── favicon.rs             # icon discovery
│   ├── native.rs              # macOS glue (dialogs, camera/mic, save panel, …)
│   └── logging.rs             # unified log
└── ui/                        # sidebar, editor, settings, about (HTML/JS)
```

| Data | Location |
|---|---|
| Service list | `~/Library/Application Support/WebMux/services.json` |
| Cached favicons | `~/Library/Application Support/WebMux/favicons/` |
| Per-service cookies/storage | `~/Library/WebKit/com.webmux.app/WebsiteDataStore/<service id>` |
| Settings | UserDefaults domain `com.webmux.app` |
| Logs | `log show --last 1h --info --predicate 'subsystem == "com.webmux.app"'` |

</details>

## Upgrading from the Swift version

Up to v0.4.0 WebMux was a Swift/SwiftUI app. The current version is built with Tauri and uses the same services, logins and settings in place: install it and everything carries over. [FEATURES.md](FEATURES.md) lists how each feature moved over. The Swift code is at tag `swift-final`.

## Troubleshooting

**Keychain password prompt after an update or rebuild**: services like WhatsApp use WebCrypto keys stored in the macOS Keychain. When the app's code signature changes, macOS asks for permission again. To stop the prompts:

1. Open **Keychain Access**
2. Search for **WebCrypto** and open the entry whose account ends in `com.webmux.app`
3. In the **Access Control** tab, select **Allow all applications to access this item**, then **Save Changes**

**"WebMux is already running"**: only one copy can run at a time, because copies would share the same logins and website data. Quit the other copy (for example an older version) and open WebMux again.

**A service misbehaves**: right-click it → **Refresh**. For more detail, turn on **Settings → Troubleshooting → Debug logging for web pages** and read the log with
`log show --last 1h --style compact --predicate 'subsystem == "com.webmux.app"'`.

## Dependencies

- [Tauri](https://tauri.app) 2 and [wry](https://github.com/tauri-apps/wry): windows and WebKit web views
- [objc2](https://github.com/madsmtm/objc2): AppKit/WebKit calls that Tauri doesn't cover
- [ureq](https://github.com/algesten/ureq), [scraper](https://github.com/causal-agent/scraper), [image](https://github.com/image-rs/image): icon discovery
- [oslog](https://github.com/steven-joruk/oslog): macOS unified logging

## License

[MIT](LICENSE)
