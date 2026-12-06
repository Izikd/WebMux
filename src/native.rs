//! macOS glue for what Tauri/wry don't cover. Everything here must run on the
//! main thread; callers get there through Tauri's `with_webview` /
//! `run_on_main_thread`, or are AppKit/WebKit callbacks already on it.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Once, OnceLock};

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSControlStateValueOn, NSModalResponseOK, NSRunningApplication,
    NSSavePanel, NSScreen, NSTextField, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSBundle, NSDate, NSDictionary, NSNumber, NSObjectProtocol, NSPoint, NSProcessInfo,
    NSRect, NSSet, NSSize, NSString, NSURL, NSUUID, NSUserDefaults,
};
use objc2_web_kit::{
    WKFrameInfo, WKMediaCaptureType, WKPermissionDecision, WKScriptMessage, WKScriptMessageHandler, WKSecurityOrigin,
    WKUserContentController, WKWebView, WKWebsiteDataStore, WKWebsiteDataTypeMemoryCache,
    WKWebsiteDataTypeServiceWorkerRegistrations,
};

use crate::logging;

fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("must run on the main thread")
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

// MARK: - Preferences (same UserDefaults domain and keys as the Swift app)

pub mod prefs {
    use super::*;

    fn defaults() -> Retained<NSUserDefaults> {
        NSUserDefaults::standardUserDefaults()
    }

    pub fn bool(key: &str, default: bool) -> bool {
        let d = defaults();
        if d.objectForKey(&ns(key)).is_some() {
            d.boolForKey(&ns(key))
        } else {
            default
        }
    }

    pub fn set_bool(key: &str, value: bool) {
        defaults().setBool_forKey(value, &ns(key));
    }

    pub fn string(key: &str) -> Option<String> {
        defaults().stringForKey(&ns(key)).map(|s| s.to_string())
    }

    pub fn set_string(key: &str, value: &str) {
        unsafe { defaults().setObject_forKey(Some(&ns(value)), &ns(key)) };
    }

    /// `[String: Bool]` dictionary, as written by Swift's `UserDefaults.set(_:forKey:)`.
    pub fn bool_map(key: &str) -> HashMap<String, bool> {
        let mut out = HashMap::new();
        let Some(dict) = defaults().dictionaryForKey(&ns(key)) else { return out };
        for k in dict.allKeys().iter() {
            if let Some(v) = dict.objectForKey(&k) {
                if let Some(n) = v.downcast_ref::<NSNumber>() {
                    out.insert(k.to_string(), n.boolValue());
                }
            }
        }
        out
    }

    pub fn set_bool_map(key: &str, map: &HashMap<String, bool>) {
        let keys: Vec<Retained<NSString>> = map.keys().map(|k| ns(k)).collect();
        let values: Vec<Retained<NSNumber>> = map.values().map(|v| NSNumber::new_bool(*v)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let value_refs: Vec<&NSNumber> = values.iter().map(|v| &**v).collect();
        let dict = NSDictionary::from_slices(&key_refs, &value_refs);
        unsafe { defaults().setObject_forKey(Some(&dict), &ns(key)) };
    }

    pub fn remove(key: &str) {
        defaults().removeObjectForKey(&ns(key));
    }
}

// MARK: - Alerts and panels

/// Shows an app-modal alert; returns the index of the clicked button.
pub fn alert(message: &str, info: &str, buttons: &[&str]) -> usize {
    let alert = NSAlert::new(mtm());
    alert.setMessageText(&ns(message));
    alert.setInformativeText(&ns(info));
    for b in buttons {
        alert.addButtonWithTitle(&ns(b));
    }
    (alert.runModal() - NSAlertFirstButtonReturn).max(0) as usize
}

/// Save panel for a download. Returns the chosen path, or None if cancelled.
pub fn save_panel(suggested_name: &str) -> Option<PathBuf> {
    let panel = NSSavePanel::savePanel(mtm());
    panel.setNameFieldStringValue(&ns(if suggested_name.is_empty() { "download" } else { suggested_name }));
    panel.setCanCreateDirectories(true);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    panel.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
}

pub fn open_in_browser(url: &str) {
    if let Some(url) = NSURL::URLWithString(&ns(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub fn show_in_finder(path: &Path) {
    let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
}

pub fn os_version() -> String {
    NSProcessInfo::processInfo().operatingSystemVersionString().to_string()
}

/// Quits and opens the app again, like Cmd+Q and reopening. Unlike Refresh this also
/// restarts WebKit's shared networking process. A detached helper waits for this
/// process to exit first, so the single-instance check doesn't stop the new one.
pub fn relaunch_helper() -> bool {
    let bundle = NSBundle::mainBundle().bundlePath().to_string();
    if !bundle.ends_with(".app") {
        return false; // not running from a bundle (cargo run): nothing to reopen
    }
    let pid = std::process::id().to_string();
    std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.2; done; /usr/bin/open \"$2\"",
            "webmux-restart",
            &pid,
            &bundle,
        ])
        .spawn()
        .is_ok()
}

// MARK: - Script messages from service pages

/// Receives `window.webkit.messageHandlers.<name>.postMessage({...})` from service
/// pages. Service pages have no Tauri IPC; these named handlers are their only
/// channel to the app, and they only accept flat string dictionaries.
type ScriptCallback = Box<dyn Fn(&str, HashMap<String, String>) + Send + Sync>;
static SCRIPT_CALLBACK: OnceLock<ScriptCallback> = OnceLock::new();

pub fn set_script_callback(f: impl Fn(&str, HashMap<String, String>) + Send + Sync + 'static) {
    let _ = SCRIPT_CALLBACK.set(Box::new(f));
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WebMuxScriptMessageHandler"]
    struct ScriptHandler;

    unsafe impl NSObjectProtocol for ScriptHandler {}

    unsafe impl WKScriptMessageHandler for ScriptHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let name = unsafe { message.name() }.to_string();
            let body = unsafe { message.body() };
            let mut fields = HashMap::new();
            if let Ok(dict) = body.downcast::<NSDictionary>() {
                // Keys of a JS object are always strings.
                let dict: Retained<NSDictionary<NSString, AnyObject>> = unsafe { Retained::cast_unchecked(dict) };
                for key in dict.allKeys().iter() {
                    if let Some(value) = dict.objectForKey(&key) {
                        if let Some(text) = value.downcast_ref::<NSString>() {
                            fields.insert(key.to_string(), text.to_string());
                        }
                    }
                }
            }
            if let Some(callback) = SCRIPT_CALLBACK.get() {
                callback(&name, fields);
            }
        }
    }
);

/// Registers the named script message handlers on a web view's content controller.
/// Each name may be added only once per controller (popups share their opener's).
pub fn add_script_handlers(controller: *mut c_void, names: &[&str]) {
    let mtm = mtm();
    let handler: Retained<ScriptHandler> = unsafe { msg_send![mtm.alloc::<ScriptHandler>(), init] };
    let controller = unsafe { &*(controller as *const WKUserContentController) };
    for name in names {
        unsafe { controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &ns(name)) };
    }
}

// MARK: - Single instance

/// True if another process with our bundle identifier is running (for example the
/// Swift WebMux). Both would open the same website data stores, which isn't safe.
pub fn other_instance_running() -> bool {
    // Test runs with an isolated home (CFFIXED_USER_HOME) don't share any data.
    if std::env::var_os("CFFIXED_USER_HOME").is_some() {
        return false;
    }
    let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier() else { return false };
    let me = NSRunningApplication::currentApplication().processIdentifier();
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    apps.iter().any(|app| app.processIdentifier() != me)
}

// MARK: - Window frame (same "mainWindowFrame" string as Swift's NSStringFromRect)

/// Pointer to the main NSWindow, so `window.close()` from a page never closes it.
static MAIN_WINDOW: AtomicUsize = AtomicUsize::new(0);

pub fn set_main_window(ns_window: *mut c_void) {
    MAIN_WINDOW.store(ns_window as usize, Ordering::Relaxed);
}

fn rect_to_string(r: NSRect) -> String {
    format!("{{{{{}, {}}}, {{{}, {}}}}}", r.origin.x, r.origin.y, r.size.width, r.size.height)
}

fn rect_from_string(s: &str) -> Option<NSRect> {
    let nums: Vec<f64> = s
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'))
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    match nums[..] {
        [x, y, w, h] => Some(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))),
        _ => None,
    }
}

pub fn restore_window_frame(ns_window: *mut c_void, key: &str) {
    let Some(frame) = prefs::string(key).and_then(|s| rect_from_string(&s)) else { return };
    if frame.size.width < 300.0 || frame.size.height < 200.0 {
        return;
    }
    let on_screen = NSScreen::screens(mtm()).iter().any(|screen| {
        let v = screen.visibleFrame();
        frame.origin.x < v.origin.x + v.size.width
            && v.origin.x < frame.origin.x + frame.size.width
            && frame.origin.y < v.origin.y + v.size.height
            && v.origin.y < frame.origin.y + frame.size.height
    });
    if on_screen {
        let window = unsafe { &*(ns_window as *const NSWindow) };
        window.setFrame_display(frame, true);
    }
}

pub fn save_window_frame(ns_window: *mut c_void, key: &str) {
    let window = unsafe { &*(ns_window as *const NSWindow) };
    // Don't store a full-screen or minimized frame as the normal window size.
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) || window.isMiniaturized() || !window.isVisible() {
        return;
    }
    prefs::set_string(key, &rect_to_string(window.frame()));
}

// MARK: - Website data

/// Stops a service's background scripts (service workers) and clears its memory
/// cache, keeping cookies and storage. Calls `done` on the main thread.
pub fn clear_service_workers(profile: [u8; 16], done: impl Fn() + 'static) {
    let uuid = NSUUID::from_bytes(profile);
    let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm()) };
    let types = unsafe {
        NSSet::from_slice(&[WKWebsiteDataTypeServiceWorkerRegistrations, WKWebsiteDataTypeMemoryCache])
    };
    let block = RcBlock::new(done);
    unsafe { store.removeDataOfTypes_modifiedSince_completionHandler(&types, &NSDate::distantPast(), &block) };
}

// MARK: - WKUIDelegate methods wry doesn't implement

/// Adds JavaScript alert/confirm/prompt and `window.close()` handling to wry's UI
/// delegate class, and replaces its camera/microphone handler with one that
/// remembers choices like the Swift app. Applies to web views created afterwards,
/// because WebKit checks which methods the delegate has when it is assigned.
pub fn install_ui_delegate_methods(wk_webview: *mut c_void) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let webview = &*(wk_webview as *const WKWebView);
        let Some(delegate) = webview.UIDelegate() else {
            logging::error("Native", "web view has no UI delegate; JS dialogs stay unsupported");
            return;
        };
        let class = (*(Retained::as_ptr(&delegate) as *const AnyObject)).class() as *const AnyClass as *mut AnyClass;
        let add = |sel: Sel, imp: Imp, types: &std::ffi::CStr| {
            if !objc2::ffi::class_addMethod(class, sel, imp, types.as_ptr()).as_bool() {
                logging::error("Native", format!("{sel} already implemented by wry; leaving it"));
            }
        };
        add(
            sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:),
            std::mem::transmute::<_, Imp>(js_alert as unsafe extern "C-unwind" fn(_, _, _, _, _, _)),
            c"v@:@@@@?",
        );
        add(
            sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
            std::mem::transmute::<_, Imp>(js_confirm as unsafe extern "C-unwind" fn(_, _, _, _, _, _)),
            c"v@:@@@@?",
        );
        add(
            sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
            std::mem::transmute::<_, Imp>(js_prompt as unsafe extern "C-unwind" fn(_, _, _, _, _, _, _)),
            c"v@:@@@@@?",
        );
        add(
            sel!(webViewDidClose:),
            std::mem::transmute::<_, Imp>(did_close as unsafe extern "C-unwind" fn(_, _, _)),
            c"v@:@",
        );
        objc2::ffi::class_replaceMethod(
            class,
            sel!(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:),
            std::mem::transmute::<_, Imp>(media_permission as unsafe extern "C-unwind" fn(_, _, _, _, _, _, _)),
            c"v@:@@@q@?".as_ptr(),
        );
    });
}

/// Titles the dialog with the requesting frame's host, like Safari.
unsafe fn dialog(frame: *mut WKFrameInfo, message: *mut NSString) -> Retained<NSAlert> {
    let alert = NSAlert::new(mtm());
    let host = frame.as_ref().map(|f| f.securityOrigin().host().to_string()).unwrap_or_default();
    alert.setMessageText(&ns(&if host.is_empty() { "This page says:".into() } else { format!("{host} says:") }));
    if let Some(m) = message.as_ref() {
        alert.setInformativeText(m);
    }
    alert.addButtonWithTitle(&ns("OK"));
    alert
}

unsafe extern "C-unwind" fn js_alert(
    _this: *mut AnyObject,
    _cmd: Sel,
    _webview: *mut WKWebView,
    message: *mut NSString,
    frame: *mut WKFrameInfo,
    handler: *mut Block<dyn Fn()>,
) {
    dialog(frame, message).runModal();
    (*handler).call(());
}

unsafe extern "C-unwind" fn js_confirm(
    _this: *mut AnyObject,
    _cmd: Sel,
    _webview: *mut WKWebView,
    message: *mut NSString,
    frame: *mut WKFrameInfo,
    handler: *mut Block<dyn Fn(Bool)>,
) {
    let alert = dialog(frame, message);
    alert.addButtonWithTitle(&ns("Cancel"));
    let ok = alert.runModal() == NSAlertFirstButtonReturn;
    (*handler).call((Bool::new(ok),));
}

unsafe extern "C-unwind" fn js_prompt(
    _this: *mut AnyObject,
    _cmd: Sel,
    _webview: *mut WKWebView,
    prompt: *mut NSString,
    default_text: *mut NSString,
    frame: *mut WKFrameInfo,
    handler: *mut Block<dyn Fn(*mut NSString)>,
) {
    let alert = dialog(frame, prompt);
    alert.addButtonWithTitle(&ns("Cancel"));
    let initial = default_text.as_ref().map(|s| s.to_string()).unwrap_or_default();
    let field = NSTextField::textFieldWithString(&ns(&initial), mtm());
    field.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 24.0)));
    alert.setAccessoryView(Some(&field));
    alert.window().setInitialFirstResponder(Some(&field));
    if alert.runModal() == NSAlertFirstButtonReturn {
        let value = field.stringValue();
        (*handler).call((Retained::as_ptr(&value) as *mut NSString,));
    } else {
        (*handler).call((std::ptr::null_mut(),));
    }
}

/// The page called `window.close()`: close its popup window (never the main window).
unsafe extern "C-unwind" fn did_close(_this: *mut AnyObject, _cmd: Sel, webview: *mut WKWebView) {
    let Some(webview) = webview.as_ref() else { return };
    let Some(window) = webview.window() else { return };
    if Retained::as_ptr(&window) as usize != MAIN_WINDOW.load(Ordering::Relaxed) {
        window.performClose(None);
    }
}

const MEDIA_KEY: &str = "mediaPermissions";

unsafe extern "C-unwind" fn media_permission(
    _this: *mut AnyObject,
    _cmd: Sel,
    _webview: *mut WKWebView,
    origin: *mut WKSecurityOrigin,
    _frame: *mut WKFrameInfo,
    kind: WKMediaCaptureType,
    handler: *mut Block<dyn Fn(WKPermissionDecision)>,
) {
    let origin = &*origin;
    let host = origin.host().to_string();
    let site_key = format!("{}://{}:{}", origin.protocol(), host, origin.port());
    let devices: &[&str] = match kind {
        WKMediaCaptureType::Camera => &["camera"],
        WKMediaCaptureType::Microphone => &["microphone"],
        _ => &["camera", "microphone"],
    };
    let keys: Vec<String> = devices.iter().map(|d| format!("{site_key}|{d}")).collect();

    let mut saved = prefs::bool_map(MEDIA_KEY);
    let remembered: Vec<Option<bool>> = keys.iter().map(|k| saved.get(k).copied()).collect();
    if let Some(Some(first)) = remembered.first() {
        if remembered.iter().all(|v| *v == Some(*first)) {
            let decision = if *first { WKPermissionDecision::Grant } else { WKPermissionDecision::Deny };
            (*handler).call((decision,));
            return;
        }
    }

    let alert = NSAlert::new(mtm());
    let site = if host.is_empty() { "This page".to_string() } else { host };
    alert.setMessageText(&ns(&format!("Allow {site} to use your {}?", devices.join(" and "))));
    alert.addButtonWithTitle(&ns("Allow"));
    alert.addButtonWithTitle(&ns("Don't Allow"));
    alert.setShowsSuppressionButton(true);
    if let Some(b) = alert.suppressionButton() {
        b.setTitle(&ns("Remember my choice for this site"));
    }
    let granted = alert.runModal() == NSAlertFirstButtonReturn;
    if alert.suppressionButton().is_some_and(|b| b.state() == NSControlStateValueOn) {
        for k in keys {
            saved.insert(k, granted);
        }
        prefs::set_bool_map(MEDIA_KEY, &saved);
    }
    let decision = if granted { WKPermissionDecision::Grant } else { WKPermissionDecision::Deny };
    (*handler).call((decision,));
}

pub fn has_media_decisions() -> bool {
    !prefs::bool_map(MEDIA_KEY).is_empty()
}

pub fn reset_media_decisions() {
    prefs::remove(MEDIA_KEY);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_string_round_trips() {
        let r = rect_from_string("{{641, 368}, {1512, 913}}").unwrap();
        assert_eq!((r.origin.x, r.origin.y, r.size.width, r.size.height), (641.0, 368.0, 1512.0, 913.0));
        assert_eq!(rect_to_string(r), "{{641, 368}, {1512, 913}}");
        assert!(rect_from_string("{{-1440, 20.5}, {800, 600}}").is_some());
        assert!(rect_from_string("garbage").is_none());
    }
}
