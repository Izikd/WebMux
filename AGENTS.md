# AGENTS.md — WebMux

## Project Overview

WebMux is a native macOS (14+) desktop app that aggregates web services into a single
sidebar-driven window. It is a lightweight alternative to Ferdium/Franz, built with
Tauri 2 / Rust on the system WebKit engine (WKWebView). The app is ~10 MB.

Until tag `swift-final` it was a Swift 6 / SwiftUI app. The Tauri app is a drop-in
replacement: same bundle id, files, settings and website data stores (see FEATURES.md).

## Tech Stack

- **Language:** Rust (2021 edition), plus HTML/CSS/JS for WebMux's own UI
- **Framework:** Tauri 2 with the `unstable` feature (several webviews in one window)
- **Web engine:** WKWebView through wry; extra WebKit/AppKit glue through `objc2`
- **Session isolation:** `profile_identifier(service.id)` = `WKWebsiteDataStore(forIdentifier:)`, macOS 14+
- **Build:** Cargo + Tauri CLI (`npx @tauri-apps/cli@2`), wrapped by `build.sh`. No Xcode.

## Project Structure

```
WebMux/
├── Cargo.toml / build.rs       # crate; build.rs embeds version (git describe) and build date
├── tauri.conf.json             # bundle id com.webmux.app, name WebMux, signing "WebMux Dev"
├── Info.plist                  # merged into the bundle (camera/mic strings, ATS)
├── capabilities/sidebar.json   # which webviews may call app commands
├── build.sh                    # bundle / test / isolated / install
├── src/
│   ├── main.rs                 # window, sidebar, service webviews, popups, downloads, commands
│   ├── store.rs                # services.json (Swift-compatible format)
│   ├── favicon.rs              # icon discovery for the editor
│   ├── native.rs               # objc2 glue: JS dialogs, window.close, camera/mic, save panel,
│   │                           #   script message handlers, window frame, UserDefaults, relaunch
│   └── logging.rs              # unified log, subsystem com.webmux.app
└── ui/                         # index.html (sidebar), editor.html, settings.html, about.html,
                                # links.js, blob-downloads.js, page-debug.js; test.html and
                                # popup.html are a manual test page (add a service with URL
                                # tauri://localhost/test.html?svc=A)
```

## Key Patterns

### Compatibility with the Swift app's data
Don't change these without a migration: bundle id `com.webmux.app` (it locates website data in
`~/Library/WebKit/com.webmux.app/` and the WebCrypto keychain item), the `services.json` format
(uppercase UUIDs, `faviconPath`, `faviconSourceURL`), and the UserDefaults keys
`mainWindowFrame`, `preloadServices`, `mediaPermissions`, `debugPages`.

### Threads
AppKit/WebKit calls in `native.rs` must run on the main thread. Sync Tauri commands run there;
otherwise use `with_webview` or `run_on_main_thread`.

### Web view lifecycle
Each service gets a child webview of the main window, created lazily (or by the staggered
preload) and kept alive; switching shows one and hides the rest. Labels are
`svc-<uuid>-<n>`, new on every Refresh, because Tauri keeps a closed label reserved for a while.

### What wry doesn't do (filled in by native.rs)
Methods are added to wry's UI delegate class (`class_addMethod`) for JS alert/confirm/prompt and
`webViewDidClose`, and its camera/mic method is replaced. This must happen before service
webviews are created: WebKit checks the delegate's methods when it is assigned. wry's navigation
delegate can't be replaced, so `ui/links.js` sends cross-site link clicks through `window.open`
and the popup policy.

### Trust boundary
Service pages and popups get no Tauri IPC (`capabilities/sidebar.json` lists only WebMux's own
pages). Service pages reach the app only through the WKScriptMessageHandler names
`blobDownload` and `webmuxDebug`, added per service webview. Don't add them to popups: a popup
shares its opener's content controller, and adding a name twice throws.

## Build & Run

```bash
./build.sh test       # unit tests
./build.sh bundle     # release .app in target/release/bundle/macos/
./build.sh isolated   # run the bundle on an APFS clone of your real data (CFFIXED_USER_HOME)
./build.sh install    # quit the installed app, replace /Applications/WebMux.app, launch
```

Needs Command Line Tools, Rust (`~/.cargo/bin`, the script adds it to PATH) and Node (`npx`).
Releases: push a `v*` tag; `.github/workflows/release.yml` publishes `WebMux-<tag>.zip` for `install.sh`.

## Common Modifications

- **Changing the user agent:** `SAFARI_UA` in `src/main.rs`.
- **Popup / external link rules:** `popup_policy` in `src/main.rs` and the copy in `ui/links.js`.
- **Built-in service list:** `catalog` in `ui/editor.html`.
- **New command for WebMux's own pages:** add it to `generate_handler!` in `main.rs`; the
  window or webview must be listed in `capabilities/sidebar.json`.

## Constraints

- macOS 14+ only (for `WKWebsiteDataStore(forIdentifier:)`)
- Only one copy may run at a time (the app checks for another `com.webmux.app` process,
  except when `CFFIXED_USER_HOME` is set)
- Local builds are signed with the self-signed "WebMux Dev" certificate; releases are ad-hoc signed
