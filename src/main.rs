//! WebMux on Tauri 2: one window with an icon sidebar and one isolated WKWebView
//! per service. Uses the same files, UserDefaults keys, bundle identifier and
//! website data stores as the Swift app, so services and logins carry over.

mod favicon;
mod logging;
mod native;
mod store;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, MenuItemKind};
use tauri::webview::{DownloadEvent, NewWindowFeatures, NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::window::WindowBuilder;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder,
    Window, WindowEvent, Wry,
};
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

use store::{Service, Store};

const SIDEBAR_WIDTH: f64 = 52.0;
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                         (KHTML, like Gecko) Version/18.3 Safari/605.1.15";
const FRAME_KEY: &str = "mainWindowFrame";
const PRELOAD_KEY: &str = "preloadServices";
const DEBUG_PAGES_KEY: &str = "debugPages";
const GITHUB_URL: &str = "https://github.com/Izikd/WebMux";
const PRELOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// Sends plain cross-site link clicks to `window.open`, where the popup policy
/// opens them in the default browser (the Swift app did this in its navigation
/// delegate, which wry doesn't let us replace). Sign-in links keep navigating here.
const LINK_SCRIPT: &str = include_str!("../ui/links.js");
const BLOB_SCRIPT: &str = include_str!("../ui/blob-downloads.js");
const PAGE_DEBUG_SCRIPT: &str = include_str!("../ui/page-debug.js");

struct AppState {
    store: Mutex<Store>,
    selected: Mutex<Option<Uuid>>,
    refreshing: Mutex<HashSet<Uuid>>,
    /// Current web view label per service. A refresh creates a new label, since
    /// Tauri keeps a closed label reserved for a while.
    labels: Mutex<HashMap<Uuid, String>>,
    /// Signalled when a web view's first page load finishes (for staggered preload).
    first_load: Mutex<HashMap<String, Arc<Notify>>>,
    /// Icon being tried in the editor, shown in the sidebar until Save or Cancel.
    /// The saved icon file isn't touched until Save.
    previews: Mutex<HashMap<Uuid, String>>,
}

static LABEL_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn next_id() -> usize {
    LABEL_COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn data_dir() -> std::path::PathBuf {
    // CFFIXED_USER_HOME isolates the whole app (WebKit, UserDefaults) for testing; honour it here too.
    let home = std::env::var("CFFIXED_USER_HOME").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    std::path::Path::new(&home).join("Library/Application Support/WebMux")
}

fn changed(app: &AppHandle) {
    let _ = app.emit("state-changed", ());
}

// MARK: - Layout

fn main_window(app: &AppHandle) -> Option<Window> {
    app.get_window("main")
}

fn content_size(window: &Window) -> LogicalSize<f64> {
    let scale = window.scale_factor().unwrap_or(1.0);
    window.inner_size().map(|s| s.to_logical(scale)).unwrap_or(LogicalSize::new(1000.0, 700.0))
}

fn service_frame(window: &Window) -> (LogicalPosition<f64>, LogicalSize<f64>) {
    let size = content_size(window);
    (LogicalPosition::new(SIDEBAR_WIDTH + 1.0, 0.0), LogicalSize::new((size.width - SIDEBAR_WIDTH - 1.0).max(0.0), size.height))
}

fn layout(window: &Window) {
    let size = content_size(window);
    let (pos, svc_size) = service_frame(window);
    for webview in window.webviews() {
        if webview.label() == "sidebar" {
            let _ = webview.set_position(LogicalPosition::new(0.0, 0.0));
            let _ = webview.set_size(LogicalSize::new(SIDEBAR_WIDTH, size.height));
        } else {
            let _ = webview.set_position(pos);
            let _ = webview.set_size(svc_size);
        }
    }
}

// MARK: - Service web views

fn on_download(_webview: tauri::Webview, event: DownloadEvent) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            let suggested = destination.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            match native::save_panel(&suggested) {
                Some(path) => {
                    logging::info("Download", format!("{url} -> {}", path.display()));
                    *destination = path;
                    true
                }
                None => false,
            }
        }
        DownloadEvent::Finished { url, success, .. } => {
            logging::info("Download", format!("finished {url} success={success}"));
            true
        }
        _ => true,
    }
}

mod popup_policy {
    use url::Url;

    pub fn is_same_site(a: &str, b: &str) -> bool {
        a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
    }

    const SIGN_IN_HOSTS: &[&str] = &[
        "accounts.google.com", "login.microsoftonline.com", "login.live.com", "login.microsoft.com",
        "appleid.apple.com", "idmsa.apple.com", "login.yahoo.com", "id.atlassian.com",
    ];

    pub fn looks_like_sign_in(url: &Url) -> bool {
        let host = url.host_str().unwrap_or("").to_lowercase();
        if SIGN_IN_HOSTS.contains(&host.as_str()) {
            return true;
        }
        let path = url.path().to_lowercase();
        if ["/oauth", "/oauth2", "/authorize", "/saml", "/sso"].iter().any(|p| path.contains(p)) {
            return true;
        }
        if host == "github.com" && path.starts_with("/login") {
            return true;
        }
        let query: Vec<String> = url.query_pairs().map(|(k, _)| k.to_lowercase()).collect();
        let has = |k: &str| query.iter().any(|q| q == k);
        has("client_id") && (has("redirect_uri") || has("response_type"))
    }

    /// Opens inside WebMux: sign-in popups (they need `window.opener`) and same-site
    /// windows (they'd be logged out in the browser). Everything else goes to the browser.
    pub fn opens_in_app(url: &Url, opener: Option<&Url>, requested_size: bool) -> bool {
        if url.as_str().is_empty() || url.as_str() == "about:blank" {
            return true; // filled in by script afterwards (Google sign-in does this)
        }
        if requested_size || looks_like_sign_in(url) {
            return true;
        }
        match (opener.and_then(|o| o.host_str()), url.host_str()) {
            (Some(a), Some(b)) => is_same_site(a, b),
            _ => false,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        fn u(s: &str) -> Url {
            Url::parse(s).unwrap()
        }

        #[test]
        fn blob_names_get_extensions() {
            assert_eq!(crate::add_extension_if_needed("download", "image/jpeg"), "download.jpg");
            assert_eq!(crate::add_extension_if_needed("report.csv", "text/csv"), "report.csv");
            assert_eq!(crate::add_extension_if_needed("notes", "text/plain"), "notes.txt");
            assert_eq!(crate::add_extension_if_needed("blob", "application/x-unknown"), "blob");
        }

        #[test]
        fn policy_matches_swift() {
            let opener = u("https://web.telegram.org/a/");
            assert!(opens_in_app(&u("about:blank"), Some(&opener), false));
            assert!(opens_in_app(&u("https://accounts.google.com/o/oauth2/auth"), Some(&opener), false));
            assert!(opens_in_app(&u("https://telegram.org/faq"), Some(&opener), false));
            assert!(opens_in_app(&u("https://news.example.com/"), Some(&opener), true));
            assert!(!opens_in_app(&u("https://news.example.com/"), Some(&opener), false));
            assert!(opens_in_app(&u("https://x.com/i/oauth?client_id=1&redirect_uri=2"), Some(&opener), false));
        }
    }
}

/// Handles window.open / target=_blank for a service or popup web view.
fn new_window_handler(app: AppHandle) -> impl Fn(Url, NewWindowFeatures) -> NewWindowResponse<Wry> + Send + 'static {
    move |url, features| {
        let opener_url = unsafe { features.opener().webview.URL() }
            .and_then(|u| u.absoluteString())
            .and_then(|s| Url::parse(&s.to_string()).ok());
        let requested = features.size();
        if !popup_policy::opens_in_app(&url, opener_url.as_ref(), requested.is_some()) {
            native::open_in_browser(url.as_str());
            return NewWindowResponse::Deny;
        }

        let sign_in = popup_policy::looks_like_sign_in(&url) || url.as_str() == "about:blank";
        let (dw, dh) = if sign_in { (520.0, 680.0) } else { (1000.0, 760.0) };
        let (w, h) = requested
            .map(|s| (s.width.clamp(320.0, 1600.0), s.height.clamp(320.0, 1200.0)))
            .unwrap_or((dw, dh));

        let mut builder = WebviewWindowBuilder::new(&app, format!("popup-{}", next_id()), WebviewUrl::External("about:blank".parse().unwrap()))
            .window_features(features)
            .inner_size(w, h)
            .title("Loading…")
            .user_agent(SAFARI_UA)
            // No scripts or message handlers here: the popup shares its opener's
            // WebKit configuration, which already has them.
            .on_new_window(new_window_handler(app.clone()))
            .on_download(on_download)
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(if title.is_empty() { "WebMux" } else { &title });
            });
        // Centre over the main window, like the Swift app.
        if let Some(main) = main_window(&app) {
            let scale = main.scale_factor().unwrap_or(1.0);
            if let (Ok(pos), Ok(size)) = (main.outer_position(), main.outer_size()) {
                let (pos, size) = (pos.to_logical::<f64>(scale), size.to_logical::<f64>(scale));
                builder = builder.position(pos.x + (size.width - w) / 2.0, pos.y + (size.height - h) / 2.0);
            }
        }
        match builder.build() {
            Ok(window) => NewWindowResponse::Create { window },
            Err(e) => {
                logging::error("Popup", format!("failed to open {url}: {e}"));
                NewWindowResponse::Deny
            }
        }
    }
}

/// Creates the service's web view if it doesn't exist yet. Must run on the main thread.
fn ensure_webview(app: &AppHandle, service: &Service) -> Result<String, String> {
    let state = app.state::<AppState>();
    if let Some(label) = state.labels.lock().unwrap().get(&service.id) {
        if app.get_webview(label).is_some() {
            return Ok(label.clone());
        }
    }
    let window = main_window(app).ok_or("no main window")?;
    let url: Url = service.url.parse().map_err(|e| format!("bad URL {}: {e}", service.url))?;
    let label = format!("svc-{}-{}", service.id.simple(), next_id());
    let notify = Arc::new(Notify::new());
    state.first_load.lock().unwrap().insert(label.clone(), notify.clone());

    let app_for_load = app.clone();
    let debug_pages = native::prefs::bool(DEBUG_PAGES_KEY, false);
    let mut builder = WebviewBuilder::new(&label, WebviewUrl::External(url))
        // Same store as the Swift app: WKWebsiteDataStore(forIdentifier: service.id).
        .profile_identifier(*service.id.as_bytes())
        .user_agent(SAFARI_UA)
        .initialization_script(LINK_SCRIPT)
        .initialization_script_for_all_frames(BLOB_SCRIPT)
        .on_new_window(new_window_handler(app.clone()))
        .on_download(on_download)
        .on_page_load(move |webview, payload| {
            if matches!(payload.event(), PageLoadEvent::Finished) {
                if let Some(n) = app_for_load.state::<AppState>().first_load.lock().unwrap().remove(webview.label()) {
                    n.notify_one();
                }
            }
        });
    if debug_pages {
        let name = serde_json::to_string(&service.name).unwrap();
        builder = builder.initialization_script(PAGE_DEBUG_SCRIPT.replace("const SERVICE = __SERVICE__;", &format!("const SERVICE = {name};")));
    }
    let (pos, size) = service_frame(&window);
    let webview = window.add_child(builder, pos, size).map_err(|e| e.to_string())?;
    let handlers: &'static [&'static str] = if debug_pages { &["blobDownload", "webmuxDebug"] } else { &["blobDownload"] };
    webview
        .with_webview(move |platform| native::add_script_handlers(platform.controller(), handlers))
        .map_err(|e| e.to_string())?;
    if *state.selected.lock().unwrap() != Some(service.id) {
        let _ = webview.hide();
    }
    state.labels.lock().unwrap().insert(service.id, label.clone());
    Ok(label)
}

fn close_webview(app: &AppHandle, id: &Uuid) {
    let state = app.state::<AppState>();
    let label = state.labels.lock().unwrap().remove(id);
    if let Some(label) = label {
        if let Some(n) = state.first_load.lock().unwrap().remove(&label) {
            n.notify_one(); // don't leave a preload waiting on a removed view
        }
        if let Some(webview) = app.get_webview(&label) {
            let _ = webview.close();
        }
    }
}

fn show_service(app: &AppHandle, id: Uuid) -> Result<(), String> {
    let state = app.state::<AppState>();
    let service = state.store.lock().unwrap().get(&id).cloned().ok_or("unknown service")?;
    *state.selected.lock().unwrap() = Some(id);
    let label = ensure_webview(app, &service)?;
    let window = main_window(app).ok_or("no main window")?;
    for webview in window.webviews() {
        if webview.label() == label {
            let _ = webview.show();
            let _ = webview.set_focus();
        } else if webview.label() != "sidebar" {
            let _ = webview.hide();
        }
    }
    changed(app);
    Ok(())
}

/// Restarts one service like quitting and relaunching would: stops its service
/// workers, clears its memory cache, then loads it in a brand-new web view.
/// Cookies and storage are kept. (A plain reload left Telegram stale.)
fn refresh(app: &AppHandle, id: Uuid) {
    let state = app.state::<AppState>();
    if !state.refreshing.lock().unwrap().insert(id) {
        return;
    }
    changed(app);
    let app = app.clone();
    native::clear_service_workers(*id.as_bytes(), move || {
        close_webview(&app, &id);
        let state = app.state::<AppState>();
        let service = state.store.lock().unwrap().get(&id).cloned();
        if let Some(service) = service {
            if let Err(e) = ensure_webview(&app, &service) {
                logging::error("WebViewManager", format!("refresh: {e}"));
            }
            if *state.selected.lock().unwrap() == Some(id) {
                let _ = show_service(&app, id);
            }
        }
        state.refreshing.lock().unwrap().remove(&id);
        changed(&app);
    });
}

/// Loads services one at a time, starting the next when the previous finishes
/// loading or after 15 s, to avoid a launch storm. Selected service first.
fn start_preload(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let ids: Vec<Uuid> = {
            let state = app.state::<AppState>();
            let selected = *state.selected.lock().unwrap();
            let services = state.store.lock().unwrap().services.clone();
            let mut ids: Vec<Uuid> = services.iter().map(|s| s.id).filter(|id| Some(*id) == selected).collect();
            ids.extend(services.iter().map(|s| s.id).filter(|id| Some(*id) != selected));
            ids
        };
        for id in ids {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let app2 = app.clone();
            let _ = app.run_on_main_thread(move || {
                let state = app2.state::<AppState>();
                let service = state.store.lock().unwrap().get(&id).cloned();
                let notify = service.and_then(|s| ensure_webview(&app2, &s).ok()).and_then(|label| {
                    state.first_load.lock().unwrap().get(&label).cloned()
                });
                let _ = tx.send(notify);
            });
            if let Ok(Some(notify)) = rx.await {
                let _ = tokio::time::timeout(PRELOAD_TIMEOUT, notify.notified()).await;
            }
        }
    });
}

/// Fetches icons for services that have none, like the Swift app does at launch.
fn fetch_missing_icons(app: AppHandle) {
    std::thread::spawn(move || {
        let missing: Vec<Service> = {
            let state = app.state::<AppState>();
            let store = state.store.lock().unwrap();
            store.services.iter().filter(|s| s.favicon_path.is_none()).cloned().collect()
        };
        for service in missing {
            let Some(best) = favicon::find_icons(&service.url).into_iter().next() else { continue };
            let state = app.state::<AppState>();
            let mut store = state.store.lock().unwrap();
            let _ = write_icon(&mut store, &service.id, &best.png_base64, &best.source_url);
            drop(store);
            changed(&app);
        }
    });
}

fn write_icon(store: &mut Store, id: &Uuid, png_base64: &str, source_url: &str) -> Result<(), String> {
    let data = base64::engine::general_purpose::STANDARD.decode(png_base64).map_err(|e| e.to_string())?;
    let path = store.favicon_file(id);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
    if let Some(s) = store.get_mut(id) {
        s.favicon_path = Some(path.to_string_lossy().to_string());
        s.favicon_source_url = Some(source_url.to_string());
    }
    store.save();
    Ok(())
}

/// Deletes the service's website data. WebKit refuses while the store is still in
/// use, including about a second after its last web view goes away, so retry.
fn remove_website_data(app: AppHandle, id: Uuid) {
    tauri::async_runtime::spawn(async move {
        let mut delay = Duration::from_millis(500);
        for attempt in 1..=6 {
            tokio::time::sleep(delay).await;
            match app.remove_profile(*id.as_bytes()).await {
                Ok(()) => {
                    logging::info("ServiceStore", format!("Removed website data for {id}"));
                    return;
                }
                Err(e) => logging::info("ServiceStore", format!("Website data removal attempt {attempt} failed: {e}")),
            }
            delay *= 2;
        }
        logging::error("ServiceStore", format!("Giving up removing website data for {id}"));
    });
}

/// Removes website data stores and icon files left behind by services that no
/// longer exist (e.g. removed by older versions). Safe: those stores have no web views.
fn remove_orphaned_data(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let (known, icons) = {
            let state = app.state::<AppState>();
            let store = state.store.lock().unwrap();
            // Only trust the list if it was read from an existing services.json.
            if !store.loaded_from_file {
                return;
            }
            let known: HashSet<Uuid> = store.services.iter().map(|s| s.id).collect();
            (known, store.orphaned_icon_files())
        };
        match app.fetch_profile_identifiers().await {
            Ok(ids) => {
                for bytes in ids {
                    let id = Uuid::from_bytes(bytes);
                    if known.contains(&id) {
                        continue;
                    }
                    match app.remove_profile(bytes).await {
                        Ok(()) => logging::info("ServiceStore", format!("Removed orphaned website data {id}")),
                        Err(e) => logging::error("ServiceStore", format!("Could not remove orphaned website data {id}: {e}")),
                    }
                }
            }
            Err(e) => logging::error("ServiceStore", format!("Could not list website data stores: {e}")),
        }
        for file in icons {
            let _ = std::fs::remove_file(&file);
        }
    });
}

/// Adds a file extension from the MIME type when a blob download's name has none.
fn add_extension_if_needed(name: &str, mime: &str) -> String {
    if name.contains('.') {
        return name.to_string();
    }
    let ext = [
        ("pdf", "pdf"), ("png", "png"), ("jpeg", "jpg"), ("jpg", "jpg"), ("gif", "gif"), ("webp", "webp"),
        ("zip", "zip"), ("mp4", "mp4"), ("webm", "webm"), ("mp3", "mp3"), ("wav", "wav"), ("ogg", "ogg"),
        ("svg", "svg"), ("json", "json"), ("html", "html"), ("text", "txt"),
    ]
    .iter()
    .find(|(key, _)| mime.contains(key))
    .map(|(_, ext)| *ext);
    match ext {
        Some(ext) => format!("{name}.{ext}"),
        None => name.to_string(),
    }
}

/// Messages from service pages (main thread). Only the two names registered in
/// `ensure_webview` arrive here.
fn on_script_message(name: &str, fields: HashMap<String, String>) {
    let get = |k: &str| fields.get(k).map(String::as_str).unwrap_or("");
    match name {
        "blobDownload" => {
            let Ok(data) = base64::engine::general_purpose::STANDARD.decode(get("base64")) else { return };
            let filename = add_extension_if_needed(if get("filename").is_empty() { "download" } else { get("filename") }, get("mime"));
            if let Some(path) = native::save_panel(&filename) {
                match std::fs::write(&path, data) {
                    Ok(()) => logging::info("Download", format!("blob saved to {}", path.display())),
                    Err(e) => {
                        logging::error("Download", format!("couldn't save {}: {e}", path.display()));
                        native::alert("Couldn't Save the Download", &e.to_string(), &["OK"]);
                    }
                }
            }
        }
        "webmuxDebug" => {
            let (service, kind) = (get("service"), get("kind"));
            let line = format!("[{service}] {kind}: {}", get("msg"));
            if kind.contains("error") || kind == "unhandledrejection" {
                logging::error("PageDebug", line);
            } else {
                logging::info("PageDebug", line);
            }
        }
        _ => {}
    }
}

// MARK: - Commands: sidebar

#[derive(Serialize)]
struct ServiceDto {
    id: Uuid,
    name: String,
    url: String,
    icon: Option<String>,
    #[serde(rename = "faviconSourceURL")]
    favicon_source_url: Option<String>,
}

fn dto(s: &Service) -> ServiceDto {
    dto_with_preview(s, None)
}

fn dto_with_preview(s: &Service, preview: Option<&String>) -> ServiceDto {
    let icon = match preview {
        Some(png) => Some(format!("data:image/png;base64,{png}")),
        None => s.favicon_path.as_ref().and_then(|p| std::fs::read(p).ok()).map(|data| {
            format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(data))
        }),
    };
    ServiceDto { id: s.id, name: s.name.clone(), url: s.url.clone(), icon, favicon_source_url: s.favicon_source_url.clone() }
}

#[derive(Serialize)]
struct SidebarState {
    services: Vec<ServiceDto>,
    selected: Option<Uuid>,
    refreshing: Vec<Uuid>,
}

#[tauri::command]
fn get_sidebar(state: State<'_, AppState>) -> SidebarState {
    let previews = state.previews.lock().unwrap();
    SidebarState {
        services: state.store.lock().unwrap().services.iter().map(|s| dto_with_preview(s, previews.get(&s.id))).collect(),
        selected: *state.selected.lock().unwrap(),
        refreshing: state.refreshing.lock().unwrap().iter().copied().collect(),
    }
}

#[tauri::command]
fn select_service(app: AppHandle, id: Uuid) -> Result<(), String> {
    show_service(&app, id)
}

#[tauri::command]
fn reorder_services(app: AppHandle, state: State<'_, AppState>, ids: Vec<Uuid>) {
    state.store.lock().unwrap().reorder(&ids);
    changed(&app);
}

#[tauri::command]
fn service_menu(app: AppHandle, id: Uuid) -> Result<(), String> {
    let window = main_window(&app).ok_or("no main window")?;
    let refresh = MenuItem::with_id(&app, format!("refresh:{id}"), "Refresh", true, None::<&str>).map_err(|e| e.to_string())?;
    let edit = MenuItem::with_id(&app, format!("edit:{id}"), "Edit…", true, None::<&str>).map_err(|e| e.to_string())?;
    let menu = Menu::with_items(&app, &[&refresh, &edit]).map_err(|e| e.to_string())?;
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

fn open_aux_window(app: &AppHandle, label: &str, page: &str, title: &str, size: (f64, f64), init: String) -> Option<tauri::WebviewWindow> {
    if let Some(existing) = app.get_webview_window(label) {
        let _ = existing.set_focus();
        return None;
    }
    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title)
        .inner_size(size.0, size.1)
        .resizable(false)
        .minimizable(false)
        .initialization_script(init);
    if let Some(main) = main_window(app) {
        let scale = main.scale_factor().unwrap_or(1.0);
        if let (Ok(pos), Ok(s)) = (main.outer_position(), main.outer_size()) {
            let (pos, s) = (pos.to_logical::<f64>(scale), s.to_logical::<f64>(scale));
            builder = builder.position(pos.x + (s.width - size.0) / 2.0, pos.y + 80.0);
        }
    }
    match builder.build() {
        Ok(w) => Some(w),
        Err(e) => {
            logging::error("Window", format!("{label}: {e}"));
            None
        }
    }
}

#[tauri::command]
fn open_editor(app: AppHandle, id: Option<Uuid>) {
    // One editor at a time; reopening for another service replaces it.
    for (label, w) in app.webview_windows() {
        if label.starts_with("editor-") {
            let _ = w.close();
        }
    }
    let title = if id.is_some() { "Edit Service" } else { "Add Service" };
    let init = format!("window.__WEBMUX_EDIT_ID__ = {};", serde_json::to_string(&id).unwrap());
    if let Some(editor) = open_aux_window(&app, &format!("editor-{}", next_id()), "editor.html", title, (460.0, 620.0), init) {
        // However the editor closes (Save, Cancel, red button), drop its icon preview.
        let app = app.clone();
        editor.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                app.state::<AppState>().previews.lock().unwrap().clear();
                changed(&app);
            }
        });
    }
}

/// Shows an icon picked in the editor in the sidebar without saving it (None = stop).
#[tauri::command]
fn preview_icon(app: AppHandle, state: State<'_, AppState>, id: Uuid, png_base64: Option<String>) {
    let mut previews = state.previews.lock().unwrap();
    match png_base64 {
        Some(png) => previews.insert(id, png),
        None => previews.remove(&id),
    };
    drop(previews);
    changed(&app);
}

#[tauri::command]
fn open_settings(app: AppHandle) {
    open_aux_window(&app, "settings", "settings.html", "Settings", (440.0, 400.0), String::new());
}

fn open_about(app: &AppHandle) {
    open_aux_window(app, "about", "about.html", "About WebMux", (300.0, 400.0), String::new());
}

#[derive(Serialize)]
struct About {
    version: &'static str,
    build_date: &'static str,
    runtime: String,
}

#[tauri::command]
fn get_about() -> About {
    About {
        version: env!("WEBMUX_VERSION"),
        build_date: env!("WEBMUX_BUILD_DATE"),
        runtime: format!("Rust · Tauri {} · macOS {}", tauri::VERSION, native::os_version()),
    }
}

#[tauri::command]
fn open_github() {
    native::open_in_browser(GITHUB_URL);
}

#[tauri::command]
fn close_window(window: tauri::WebviewWindow) {
    let _ = window.close();
}

// MARK: - Commands: editor

#[tauri::command]
fn get_service(state: State<'_, AppState>, id: Uuid) -> Option<ServiceDto> {
    state.store.lock().unwrap().get(&id).map(dto)
}

#[tauri::command]
async fn fetch_icons(url: String) -> Result<Vec<favicon::IconOption>, String> {
    let url = favicon::normalize_url(&url).ok_or("Enter a valid URL")?;
    tauri::async_runtime::spawn_blocking(move || favicon::find_icons(&url)).await.map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct IconChoice {
    png_base64: String,
    source_url: String,
}

#[derive(Deserialize)]
struct ServiceInput {
    id: Option<Uuid>,
    name: String,
    url: String,
    icon: Option<IconChoice>,
}

#[tauri::command]
fn save_service(app: AppHandle, window: tauri::WebviewWindow, input: ServiceInput) -> Result<(), String> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let url = favicon::normalize_url(&input.url).ok_or("Enter a valid URL")?;
    let state = app.state::<AppState>();
    let mut url_changed = None;
    {
        let mut store = state.store.lock().unwrap();
        let id = match input.id {
            Some(id) => {
                let s = store.get_mut(&id).ok_or("This service no longer exists")?;
                if s.url != url {
                    url_changed = Some(id);
                }
                s.name = name;
                s.url = url;
                id
            }
            None => {
                let id = Uuid::new_v4();
                store.services.push(Service { id, name, url, favicon_path: None, favicon_source_url: None });
                id
            }
        };
        store.save();
        if let Some(icon) = input.icon {
            write_icon(&mut store, &id, &icon.png_base64, &icon.source_url)?;
        }
    }
    // A changed URL only takes effect in a new web view.
    if let Some(id) = url_changed {
        if state.labels.lock().unwrap().contains_key(&id) {
            refresh(&app, id);
        }
    }
    changed(&app);
    let _ = window.close();
    Ok(())
}

#[tauri::command]
fn remove_service(app: AppHandle, window: tauri::WebviewWindow, id: Uuid) {
    let state = app.state::<AppState>();
    close_webview(&app, &id);
    let next = {
        let mut store = state.store.lock().unwrap();
        store.remove(&id);
        store.services.first().map(|s| s.id)
    };
    let was_selected = *state.selected.lock().unwrap() == Some(id);
    if was_selected {
        *state.selected.lock().unwrap() = None;
        if let Some(next) = next {
            let _ = show_service(&app, next);
        }
    }
    remove_website_data(app.clone(), id);
    changed(&app);
    let _ = window.close();
}

// MARK: - Commands: settings

#[derive(Serialize)]
struct Settings {
    preload: bool,
    has_media_decisions: bool,
    debug_pages: bool,
}

#[tauri::command]
fn get_settings() -> Settings {
    Settings {
        preload: native::prefs::bool(PRELOAD_KEY, true),
        has_media_decisions: native::has_media_decisions(),
        debug_pages: native::prefs::bool(DEBUG_PAGES_KEY, false),
    }
}

/// Applies to services loaded after the change (Refresh one, or Restart WebMux).
#[tauri::command]
fn set_debug_pages(value: bool) {
    native::prefs::set_bool(DEBUG_PAGES_KEY, value);
}

#[tauri::command]
fn restart_app(app: AppHandle) {
    if !native::relaunch_helper() {
        logging::error("App", "Not running from an .app bundle; quitting without reopening");
    }
    app.exit(0);
}

#[tauri::command]
fn set_preload(value: bool) {
    native::prefs::set_bool(PRELOAD_KEY, value);
}

#[tauri::command]
fn reset_media_decisions() {
    native::reset_media_decisions();
}

// MARK: - App

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() {
        // Replace the standard About panel with WebMux's own window (version from git).
        if let Some(first) = app_menu.items()?.into_iter().next() {
            app_menu.remove(&first)?;
        }
        app_menu.insert(&MenuItem::with_id(app, "about", "About WebMux", true, None::<&str>)?, 0)?;
        let settings = MenuItem::with_id(app, "settings", "Settings…", true, Some("CmdOrCtrl+,"))?;
        app_menu.insert(&settings, 2)?;
    }
    Ok(menu)
}

fn report_load_failure(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(f) = state.store.lock().unwrap().load_failure.take() else { return };
    let name = f.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let info = if f.moved_to_backup {
        format!("WebMux couldn't read your saved services file, so it started with an empty list. The original file was kept as \"{name}\".\n\n{}", f.error)
    } else {
        format!("WebMux couldn't read your saved services file and couldn't back it up, so it started with an empty list. To protect the original file, changes won't be saved until you restart WebMux.\n\n{}", f.error)
    };
    if native::alert("Couldn't Load Your Services", &info, &["OK", "Show in Finder"]) == 1 {
        native::show_in_finder(&f.file);
    }
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_sidebar, select_service, reorder_services, service_menu, open_editor, open_settings, close_window,
            get_service, fetch_icons, save_service, remove_service, get_settings, set_preload, reset_media_decisions,
            preview_icon, get_about, open_github, set_debug_pages, restart_app,
        ])
        .menu(build_menu)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if id == "settings" {
                open_settings(app.clone());
            } else if id == "about" {
                open_about(app);
            } else if let Some(svc) = id.strip_prefix("refresh:").and_then(|s| Uuid::parse_str(s).ok()) {
                refresh(app, svc);
            } else if let Some(svc) = id.strip_prefix("edit:").and_then(|s| Uuid::parse_str(s).ok()) {
                open_editor(app.clone(), Some(svc));
            }
        })
        .setup(|app| {
            if native::other_instance_running() {
                native::alert(
                    "WebMux is already running",
                    "Another copy of WebMux (possibly the previous version) is open. Quit it first: both would use the same logins and website data.",
                    &["Quit"],
                );
                std::process::exit(0);
            }

            let store = Store::load(data_dir());
            logging::info("ServiceStore", format!("{} services from {}", store.services.len(), store.dir.display()));
            let first = store.services.first().map(|s| s.id);
            app.manage(AppState {
                store: Mutex::new(store),
                selected: Mutex::new(first),
                refreshing: Mutex::new(HashSet::new()),
                labels: Mutex::new(HashMap::new()),
                first_load: Mutex::new(HashMap::new()),
                previews: Mutex::new(HashMap::new()),
            });
            native::set_script_callback(on_script_message);

            // A single window: each service's session must only be open once.
            let window = WindowBuilder::new(app, "main")
                .title("WebMux")
                .inner_size(1000.0, 700.0)
                .min_inner_size(500.0, 300.0)
                .visible(false)
                .build()?;
            let ns_window = window.ns_window()?;
            native::set_main_window(ns_window);
            native::restore_window_frame(ns_window, FRAME_KEY);

            let size = content_size(&window);
            let sidebar = window.add_child(
                WebviewBuilder::new("sidebar", WebviewUrl::App("index.html".into())).disable_drag_drop_handler(),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(SIDEBAR_WIDTH, size.height),
            )?;
            window.show()?;

            let w = window.clone();
            let nw = ns_window as usize; // raw pointers aren't Send
            window.on_window_event(move |event| match event {
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    layout(&w);
                    native::save_window_frame(nw as *mut _, FRAME_KEY);
                }
                WindowEvent::Moved(_) => native::save_window_frame(nw as *mut _, FRAME_KEY),
                WindowEvent::CloseRequested { api, .. } => {
                    // Keep services running; the Dock icon brings the window back.
                    native::save_window_frame(nw as *mut _, FRAME_KEY);
                    api.prevent_close();
                    let _ = w.hide();
                }
                _ => {}
            });

            let handle = app.handle().clone();
            sidebar.with_webview(move |platform| {
                native::install_ui_delegate_methods(platform.inner());
                report_load_failure(&handle);
                if native::prefs::bool(PRELOAD_KEY, true) {
                    start_preload(handle.clone());
                }
                remove_orphaned_data(handle.clone());
                fetch_missing_icons(handle);
            })?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building WebMux")
        .run(|app, event| match event {
            RunEvent::Reopen { .. } => {
                if let Some(w) = main_window(app) {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            RunEvent::ExitRequested { .. } => {
                if let Some(w) = main_window(app) {
                    if let Ok(ns_window) = w.ns_window() {
                        native::save_window_frame(ns_window, FRAME_KEY);
                    }
                }
            }
            _ => {}
        });
}
