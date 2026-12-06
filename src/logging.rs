//! Logs to the macOS unified log under the Swift app's subsystem, and to stderr:
//!
//!     log show --last 1h --info --predicate 'subsystem == "com.webmux.app"'
//!
//! `info` uses the default level (kept on disk, like Swift's `.notice`), `error` the error level.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use oslog::{Level, OsLog};

const SUBSYSTEM: &str = "com.webmux.app";

fn write(category: &str, level: Level, message: &str) {
    static LOGS: OnceLock<Mutex<HashMap<String, OsLog>>> = OnceLock::new();
    let logs = LOGS.get_or_init(Default::default);
    let mut logs = logs.lock().unwrap();
    let log = logs.entry(category.to_string()).or_insert_with(|| OsLog::new(SUBSYSTEM, category));
    log.with_level(level, message);
    eprintln!("[{category}] {message}");
}

pub fn info(category: &str, message: impl AsRef<str>) {
    write(category, Level::Default, message.as_ref());
}

pub fn error(category: &str, message: impl AsRef<str>) {
    write(category, Level::Error, message.as_ref());
}
