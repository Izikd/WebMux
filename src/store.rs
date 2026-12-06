//! Service list persistence. Reads and writes the same
//! `~/Library/Application Support/WebMux/services.json` as the Swift app,
//! in the same format, so either app can open the other's file.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Service {
    /// Swift's `UUID` encodes as an uppercase string; keep it that way.
    #[serde(serialize_with = "uuid_upper", deserialize_with = "uuid_any")]
    pub id: Uuid,
    pub name: String,
    pub url: String,
    #[serde(rename = "faviconPath", default, skip_serializing_if = "Option::is_none")]
    pub favicon_path: Option<String>,
    #[serde(rename = "faviconSourceURL", default, skip_serializing_if = "Option::is_none")]
    pub favicon_source_url: Option<String>,
}

fn uuid_upper<S: Serializer>(id: &Uuid, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&id.hyphenated().to_string().to_uppercase())
}

fn uuid_any<'de, D: Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
    let s = String::deserialize(d)?;
    Uuid::parse_str(&s).map_err(serde::de::Error::custom)
}

/// Why services.json couldn't be read, shown to the user once at launch.
pub struct LoadFailure {
    /// The backup if the file was moved aside, otherwise the original file.
    pub file: PathBuf,
    pub moved_to_backup: bool,
    pub error: String,
}

pub struct Store {
    pub services: Vec<Service>,
    pub dir: PathBuf,
    /// Set when services.json existed but couldn't be read or backed up:
    /// never overwrite it this session.
    read_only: bool,
    /// True only when the list was read from an existing services.json. After a load
    /// failure (or a missing file) the list is empty and every stored session would
    /// look orphaned, so cleanup must not run.
    pub loaded_from_file: bool,
    pub load_failure: Option<LoadFailure>,
}

impl Store {
    pub fn load(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        let mut store = Store { services: vec![], dir, read_only: false, loaded_from_file: false, load_failure: None };
        let file = store.file();

        if !file.exists() {
            store.save();
            return store;
        }
        let parsed = fs::read(&file)
            .map_err(|e| e.to_string())
            .and_then(|data| serde_json::from_slice::<Vec<Service>>(&data).map_err(|e| e.to_string()));
        match parsed {
            Ok(services) => {
                store.services = services;
                store.loaded_from_file = true;
            }
            Err(error) => {
                crate::logging::error("ServiceStore", format!("Failed to load services.json: {error}"));
                let stamp = timestamp();
                let backup = store.dir.join(format!("services.json.corrupt-{stamp}"));
                match fs::rename(&file, &backup) {
                    Ok(()) => {
                        store.load_failure = Some(LoadFailure { file: backup, moved_to_backup: true, error })
                    }
                    Err(_) => {
                        store.read_only = true;
                        store.load_failure = Some(LoadFailure { file, moved_to_backup: false, error });
                    }
                }
            }
        }
        store
    }

    fn file(&self) -> PathBuf {
        self.dir.join("services.json")
    }

    pub fn favicon_dir(&self) -> PathBuf {
        let dir = self.dir.join("favicons");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn favicon_file(&self, id: &Uuid) -> PathBuf {
        self.favicon_dir().join(format!("{}.png", id.hyphenated().to_string().to_uppercase()))
    }

    pub fn save(&self) {
        if self.read_only {
            return;
        }
        let result = serde_json::to_vec(&self.services)
            .map_err(|e| e.to_string())
            .and_then(|data| write_atomic(&self.file(), &data).map_err(|e| e.to_string()));
        if let Err(e) = result {
            crate::logging::error("ServiceStore", format!("Failed to save services.json: {e}"));
        }
    }

    pub fn get(&self, id: &Uuid) -> Option<&Service> {
        self.services.iter().find(|s| &s.id == id)
    }

    pub fn get_mut(&mut self, id: &Uuid) -> Option<&mut Service> {
        self.services.iter_mut().find(|s| &s.id == id)
    }

    /// Removes the service and its icon files. Website data is removed separately.
    pub fn remove(&mut self, id: &Uuid) {
        self.services.retain(|s| &s.id != id);
        self.save();
        let icon = self.favicon_file(id);
        let _ = fs::remove_file(&icon);
        let _ = fs::remove_file(icon.with_extension("preview.png"));
    }

    /// Puts services in the given order; unknown IDs are ignored and missing ones kept at the end.
    pub fn reorder(&mut self, ids: &[Uuid]) {
        let mut ordered: Vec<Service> = ids.iter().filter_map(|id| self.get(id).cloned()).collect();
        for s in &self.services {
            if !ids.contains(&s.id) {
                ordered.push(s.clone());
            }
        }
        self.services = ordered;
        self.save();
    }

    /// Icon files ("<uuid>.png" or "<uuid>.preview.png") whose service no longer exists.
    pub fn orphaned_icon_files(&self) -> Vec<PathBuf> {
        let known: std::collections::HashSet<Uuid> = self.services.iter().map(|s| s.id).collect();
        let Ok(entries) = fs::read_dir(self.favicon_dir()) else { return vec![] };
        entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "png"))
            .filter(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                let stem = name.split('.').next().unwrap_or("");
                Uuid::parse_str(stem).is_ok_and(|id| !known.contains(&id))
            })
            .collect()
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

fn timestamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y%m%d-%H%M%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "backup".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_swift_format() {
        let swift = r#"[{"id":"3781B177-0B30-4947-A653-9A8C83680281","name":"WhatsApp","url":"https:\/\/web.whatsapp.com","faviconPath":"\/Users\/x\/Library\/Application Support\/WebMux\/favicons\/3781B177-0B30-4947-A653-9A8C83680281.png","faviconSourceURL":"https:\/\/web.whatsapp.com\/favicon.ico"},{"id":"D6514D8F-CC8E-40D6-A856-97F6998D43AF","name":"Telegram","url":"https:\/\/web.telegram.org\/"}]"#;
        let services: Vec<Service> = serde_json::from_str(swift).unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].url, "https://web.whatsapp.com");
        assert!(services[1].favicon_path.is_none());
        let out = serde_json::to_string(&services).unwrap();
        assert!(out.contains(r#""id":"3781B177-0B30-4947-A653-9A8C83680281""#));
        assert!(!out.contains("faviconPath\":null"));
        let again: Vec<Service> = serde_json::from_str(&out).unwrap();
        assert_eq!(again[0].favicon_source_url, services[0].favicon_source_url);
    }

    #[test]
    fn finds_only_orphaned_icons() {
        let dir = std::env::temp_dir().join(format!("webmux-store-test-{}", Uuid::new_v4()));
        let mut store = Store::load(dir.clone());
        assert!(!store.loaded_from_file);
        let keep = Uuid::new_v4();
        store.services.push(Service { id: keep, name: "A".into(), url: "https://a.example".into(), favicon_path: None, favicon_source_url: None });
        let orphan = Uuid::new_v4();
        let icons = store.favicon_dir();
        for name in [
            format!("{}.png", keep.hyphenated().to_string().to_uppercase()),
            format!("{}.png", orphan.hyphenated().to_string().to_uppercase()),
            format!("{}.preview.png", orphan.hyphenated().to_string().to_uppercase()),
            "notes.png".to_string(),
        ] {
            fs::write(icons.join(name), b"x").unwrap();
        }
        let mut found: Vec<String> = store.orphaned_icon_files().iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        found.sort();
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|f| f.starts_with(&orphan.hyphenated().to_string().to_uppercase())));
        store.save();
        assert!(Store::load(dir.clone()).loaded_from_file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_file_is_backed_up_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("webmux-store-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("services.json"), b"{not json").unwrap();
        let store = Store::load(dir.clone());
        let failure = store.load_failure.as_ref().unwrap();
        assert!(failure.moved_to_backup);
        assert_eq!(fs::read(&failure.file).unwrap(), b"{not json");
        assert!(store.services.is_empty());
        assert!(!store.loaded_from_file);
        fs::remove_dir_all(dir).unwrap();
    }
}
