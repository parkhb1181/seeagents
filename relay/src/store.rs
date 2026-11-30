//! The little the relay keeps on disk.
//!
//! - `desktops.json`: desktop_id → `{ hash: sha256(desktop_secret) hex, devices: [device_id…], last_seen: unix s }`
//! - `push.json`: `"<desktop_id>/<device_id>"` → one PushSubscription
//!
//! Files are written atomically (temp file + rename) with mode 0600.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DESKTOPS_FILE: &str = "desktops.json";
const PUSH_FILE: &str = "push.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesktopEntry {
    pub hash: String,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub last_seen: u64,
}

/// `desktops.json` from the first version held only the hash string.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredDesktop {
    Entry(DesktopEntry),
    Hash(String),
}

/// Result of presenting a secret for a desktop id.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    Match,
    Mismatch,
    Unknown,
}

pub struct Store {
    dir: Option<PathBuf>,
    desktops: Mutex<HashMap<String, DesktopEntry>>,
    push: Mutex<HashMap<String, Value>>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn push_key(desktop: &str, device: &str) -> String {
    format!("{desktop}/{device}")
}

impl Store {
    /// Opens the store in `dir` (created if missing), or keeps everything in memory when `None`.
    pub fn open(dir: Option<PathBuf>) -> std::io::Result<Self> {
        let (desktops, push) = match &dir {
            Some(d) => {
                std::fs::create_dir_all(d)?;
                let raw: HashMap<String, StoredDesktop> = load(&d.join(DESKTOPS_FILE))?;
                let desktops = raw
                    .into_iter()
                    .map(|(id, v)| {
                        let entry = match v {
                            StoredDesktop::Entry(e) => e,
                            StoredDesktop::Hash(hash) => DesktopEntry {
                                hash,
                                devices: Vec::new(),
                                last_seen: now_secs(),
                            },
                        };
                        (id, entry)
                    })
                    .collect();
                let mut push: HashMap<String, Value> = load(&d.join(PUSH_FILE))?;
                // Entries keyed by a bare device id (first version) are not bound to a desktop.
                push.retain(|k, _| k.contains('/'));
                (desktops, push)
            }
            None => (HashMap::new(), HashMap::new()),
        };
        Ok(Self {
            dir,
            desktops: Mutex::new(desktops),
            push: Mutex::new(push),
        })
    }

    /// Compares `hash` with the registered one in constant time.
    pub fn check(&self, desktop: &str, hash: &str) -> Check {
        use subtle::ConstantTimeEq;
        match self.desktops.lock().unwrap().get(desktop) {
            None => Check::Unknown,
            Some(e) if bool::from(e.hash.as_bytes().ct_eq(hash.as_bytes())) => Check::Match,
            Some(_) => Check::Mismatch,
        }
    }

    /// Registers `hash` if the id is still free; if someone registered it meanwhile, compares.
    pub fn register(&self, desktop: &str, hash: &str) -> Check {
        {
            let mut map = self.desktops.lock().unwrap();
            if !map.contains_key(desktop) {
                map.insert(
                    desktop.to_string(),
                    DesktopEntry {
                        hash: hash.to_string(),
                        devices: Vec::new(),
                        last_seen: now_secs(),
                    },
                );
                self.persist(DESKTOPS_FILE, &*map);
                return Check::Match;
            }
        }
        self.check(desktop, hash)
    }

    pub fn touch(&self, desktop: &str) {
        let mut map = self.desktops.lock().unwrap();
        if let Some(e) = map.get_mut(desktop) {
            e.last_seen = now_secs();
            self.persist(DESKTOPS_FILE, &*map);
        }
    }

    /// Replaces the desktop's paired-device list and drops push subscriptions of removed devices.
    pub fn set_devices(&self, desktop: &str, devices: Vec<String>) {
        {
            let mut map = self.desktops.lock().unwrap();
            let Some(e) = map.get_mut(desktop) else {
                return;
            };
            if e.devices == devices {
                return;
            }
            e.devices = devices.clone();
            self.persist(DESKTOPS_FILE, &*map);
        }
        let prefix = format!("{desktop}/");
        let mut push = self.push.lock().unwrap();
        let before = push.len();
        push.retain(|k, _| match k.strip_prefix(&prefix) {
            Some(device) => devices.iter().any(|d| d == device),
            None => true,
        });
        if push.len() != before {
            self.persist(PUSH_FILE, &*push);
        }
    }

    /// Whether `device` is in `desktop`'s paired-device list.
    pub fn has_device(&self, desktop: &str, device: &str) -> bool {
        self.desktops
            .lock()
            .unwrap()
            .get(desktop)
            .is_some_and(|e| e.devices.iter().any(|d| d == device))
    }

    /// Forgets desktops not seen for `ttl` (unless `keep` says they are connected right now),
    /// together with their push subscriptions. Returns how many were removed.
    pub fn expire(&self, ttl: Duration, keep: impl Fn(&str) -> bool) -> usize {
        let cutoff = now_secs().saturating_sub(ttl.as_secs());
        let removed: Vec<String> = {
            let mut map = self.desktops.lock().unwrap();
            let old: Vec<String> = map
                .iter()
                .filter(|(id, e)| e.last_seen < cutoff && !keep(id))
                .map(|(id, _)| id.clone())
                .collect();
            if old.is_empty() {
                return 0;
            }
            for id in &old {
                map.remove(id);
            }
            self.persist(DESKTOPS_FILE, &*map);
            old
        };
        let mut push = self.push.lock().unwrap();
        push.retain(|k, _| !removed.iter().any(|d| k.starts_with(&format!("{d}/"))));
        self.persist(PUSH_FILE, &*push);
        removed.len()
    }

    pub fn set_push(&self, desktop: &str, device: &str, subscription: Value) {
        let mut map = self.push.lock().unwrap();
        map.insert(push_key(desktop, device), subscription);
        self.persist(PUSH_FILE, &*map);
    }

    pub fn push(&self, desktop: &str, device: &str) -> Option<Value> {
        self.push
            .lock()
            .unwrap()
            .get(&push_key(desktop, device))
            .cloned()
    }

    /// Drops the subscription, but only if it is still `expected` (a phone may have
    /// re-subscribed while the push was in flight).
    pub fn remove_push(&self, desktop: &str, device: &str, expected: &Value) {
        let key = push_key(desktop, device);
        let mut map = self.push.lock().unwrap();
        if map.get(&key) == Some(expected) {
            map.remove(&key);
            self.persist(PUSH_FILE, &*map);
        }
    }

    fn persist<T: Serialize>(&self, name: &str, value: &T) {
        let Some(dir) = &self.dir else { return };
        if let Err(e) = write_atomic(&dir.join(name), value) {
            tracing::error!("could not write {name}: {e}");
        }
    }
}

fn load<T: DeserializeOwned + Default>(path: &Path) -> std::io::Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// Writes `value` as JSON to `path` through a 0600 temp file in the same directory and a rename.
pub fn write_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}
