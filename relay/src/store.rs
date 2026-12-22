//! The little the relay keeps on disk.
//!
//! - `desktops.json`: desktop_id → `{ hash: sha256(desktop_secret) hex, devices: [{ id, auth }…], last_seen: unix s }`
//!   where `auth` is `hex(sha256(device token))`, as the desktop announced it
//! - `push.json`: `"<desktop_id>/<device_id>"` → one PushSubscription
//!
//! Files are written atomically (temp file + rename) with mode 0600.

use std::collections::{HashMap, HashSet};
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
    #[serde(default, deserialize_with = "devices_compat")]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub last_seen: u64,
}

/// A paired device as announced by its desktop. `auth: None` (old desktops) is never accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub auth: Option<String>,
}

/// Device lists from the previous version were bare id strings.
fn devices_compat<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Device>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Any {
        Full(Device),
        Id(String),
    }
    let list = Vec::<Any>::deserialize(d)?;
    Ok(list
        .into_iter()
        .map(|a| match a {
            Any::Full(dev) => dev,
            Any::Id(id) => Device { id, auth: None },
        })
        .collect())
}

/// Result of presenting a device token.
#[derive(Debug, PartialEq, Eq)]
pub enum DeviceAuth {
    Ok,
    /// The device is not in that desktop's list (or the desktop is unknown).
    Unknown,
    /// Wrong or missing token, or the desktop announced no auth for the device.
    Bad,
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
    /// New, but it could not be written.
    Unsaved,
}

pub struct Store {
    dir: Option<PathBuf>,
    desktops: Mutex<HashMap<String, DesktopEntry>>,
    push: Mutex<HashMap<String, Value>>,
    /// Files whose last write failed.
    unwritten: Mutex<HashSet<&'static str>>,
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

/// Outcome of [`Store::set_push`].
#[derive(Debug, PartialEq, Eq)]
pub enum PushSaved {
    Yes,
    /// The device was unpaired in the meantime.
    UnknownDevice,
    /// Kept in memory only: it would be gone after a restart.
    Failed,
}

impl Store {
    /// Opens the store in `dir` (created if missing), or keeps everything in memory when `None`.
    pub fn open(dir: Option<PathBuf>) -> std::io::Result<Self> {
        let mut unwritten = HashSet::new();
        let (desktops, push) = match &dir {
            Some(d) => {
                std::fs::create_dir_all(d)?;
                let raw: HashMap<String, StoredDesktop> = load(&d.join(DESKTOPS_FILE))?;
                let desktops: HashMap<String, DesktopEntry> = raw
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
                // Only those of paired devices: a stop between the two files leaves one behind,
                // and the first version kept some bound to no desktop.
                let before = push.len();
                push.retain(|k, _| {
                    k.split_once('/').is_some_and(|(desktop, device)| {
                        desktops
                            .get(desktop)
                            .is_some_and(|e| e.devices.iter().any(|d| d.id == device))
                    })
                });
                if push.len() != before {
                    unwritten.insert(PUSH_FILE);
                }
                (desktops, push)
            }
            None => (HashMap::new(), HashMap::new()),
        };
        Ok(Self {
            dir,
            desktops: Mutex::new(desktops),
            push: Mutex::new(push),
            unwritten: Mutex::new(unwritten),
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
    /// One that could not be written is not registered: it would be gone after a restart, and
    /// its id free for anyone.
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
                if !self.persist(DESKTOPS_FILE, &*map) {
                    map.remove(desktop);
                    return Check::Unsaved;
                }
                return Check::Match;
            }
        }
        self.check(desktop, hash)
    }

    /// Marks every desktop in `online` as seen now, with one write.
    pub fn touch_all(&self, online: &HashSet<String>) {
        if online.is_empty() {
            return;
        }
        let now = now_secs();
        let mut map = self.desktops.lock().unwrap();
        for (_, e) in map.iter_mut().filter(|(id, _)| online.contains(*id)) {
            e.last_seen = now;
        }
        self.persist(DESKTOPS_FILE, &*map);
    }

    pub fn touch(&self, desktop: &str) {
        let mut map = self.desktops.lock().unwrap();
        if let Some(e) = map.get_mut(desktop) {
            e.last_seen = now_secs();
            self.persist(DESKTOPS_FILE, &*map);
        }
    }

    /// Replaces the desktop's paired-device list and drops push subscriptions of removed devices.
    /// It holds at once, also when it could not be written; that is tried again (`write_again`),
    /// and the desktop sends its list whenever it connects.
    pub fn set_devices(&self, desktop: &str, devices: Vec<Device>) {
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
            Some(device) => devices.iter().any(|d| d.id == device),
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
            .is_some_and(|e| e.devices.iter().any(|d| d.id == device))
    }

    /// Checks `token` for (desktop, device): `hex(sha256(token))` against the announced `auth`,
    /// compared in constant time.
    pub fn auth_device(&self, desktop: &str, device: &str, token: Option<&str>) -> DeviceAuth {
        use sha2::{Digest, Sha256};
        use subtle::ConstantTimeEq;
        let map = self.desktops.lock().unwrap();
        let Some(dev) = map
            .get(desktop)
            .and_then(|e| e.devices.iter().find(|d| d.id == device))
        else {
            return DeviceAuth::Unknown;
        };
        let (Some(expected), Some(token)) = (dev.auth.as_deref(), token) else {
            return DeviceAuth::Bad;
        };
        let got = hex::encode(Sha256::digest(token.as_bytes()));
        if bool::from(got.as_bytes().ct_eq(expected.as_bytes())) {
            DeviceAuth::Ok
        } else {
            DeviceAuth::Bad
        }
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

    /// Stores the subscription if the device is still paired and it could be written.
    pub fn set_push(&self, desktop: &str, device: &str, subscription: Value) -> PushSaved {
        // A restart drops the subscription of a device it does not know, so a device list
        // still unwritten goes first.
        let unwritten = self.unwritten.lock().unwrap().contains(DESKTOPS_FILE);
        let devices_saved =
            !unwritten || self.persist(DESKTOPS_FILE, &*self.desktops.lock().unwrap());
        let mut map = self.push.lock().unwrap();
        // Checked under the push lock: an unpairing that comes later cleans this entry up.
        if !self.has_device(desktop, device) {
            return PushSaved::UnknownDevice;
        }
        map.insert(push_key(desktop, device), subscription);
        if self.persist(PUSH_FILE, &*map) && devices_saved {
            PushSaved::Yes
        } else {
            PushSaved::Failed
        }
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

    /// Write what could not be written before.
    pub fn write_again(&self) {
        // Each stays noted until it is written (`persist`): others look at it meanwhile.
        let names = self.unwritten.lock().unwrap().clone();
        if names.contains(DESKTOPS_FILE) {
            self.persist(DESKTOPS_FILE, &*self.desktops.lock().unwrap());
        }
        if names.contains(PUSH_FILE) {
            self.persist(PUSH_FILE, &*self.push.lock().unwrap());
        }
    }

    /// Whether the value is safe on disk (always true for an in-memory store).
    fn persist<T: Serialize>(&self, name: &'static str, value: &T) -> bool {
        let Some(dir) = &self.dir else { return true };
        match write_atomic(&dir.join(name), value) {
            Ok(()) => {
                self.unwritten.lock().unwrap().remove(name);
                true
            }
            Err(e) => {
                self.unwritten.lock().unwrap().insert(name);
                tracing::error!("could not write {name}: {e}");
                false
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn paired(dir: Option<PathBuf>) -> Store {
        let store = Store::open(dir).unwrap();
        store.register("d", "hash");
        store.set_devices(
            "d",
            vec![Device {
                id: "p".into(),
                auth: None,
            }],
        );
        store
    }

    #[test]
    fn a_failed_write_refuses_a_registration_and_is_made_up_for_later() {
        let dir = std::env::temp_dir().join(format!("relay-again-{}", std::process::id()));
        let store = paired(Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(store.register("new", "hash"), Check::Unsaved);
        assert_eq!(store.check("new", "hash"), Check::Unknown);
        // The phone was unpaired: true here at once, and on disk as soon as that works.
        store.set_devices("d", Vec::new());
        assert!(!store.has_device("d", "p"));
        std::fs::create_dir_all(&dir).unwrap();
        store.write_again();
        let reopened = Store::open(Some(dir.clone())).unwrap();
        assert_eq!(reopened.check("d", "hash"), Check::Match);
        assert!(!reopened.has_device("d", "p"));
        // Stopped after the devices were written and before the subscriptions were.
        std::fs::write(dir.join(PUSH_FILE), r#"{"d/p":{"endpoint":"x"}}"#).unwrap();
        let reopened = Store::open(Some(dir.clone())).unwrap();
        assert_eq!(reopened.push("d", "p"), None);
        reopened.write_again();
        assert_eq!(std::fs::read_to_string(dir.join(PUSH_FILE)).unwrap(), "{}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_subscription_is_only_confirmed_once_its_device_is_written() {
        let dir = std::env::temp_dir().join(format!("relay-order-{}", std::process::id()));
        let store = paired(Some(dir.clone()));
        // The new phone's pairing cannot be written: a folder is in the way.
        let file = dir.join(DESKTOPS_FILE);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in-the-way")).unwrap();
        let mut devices = store.desktops.lock().unwrap()["d"].devices.clone();
        devices[0].id = "new".into();
        store.set_devices("d", devices);
        assert_eq!(
            store.set_push("d", "new", Value::Bool(true)),
            PushSaved::Failed
        );
        std::fs::remove_dir_all(&file).unwrap();
        assert_eq!(
            store.set_push("d", "new", Value::Bool(true)),
            PushSaved::Yes
        );
        let reopened = Store::open(Some(dir.clone())).unwrap();
        assert_eq!(reopened.push("d", "new"), Some(Value::Bool(true)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_subscription_of_an_unpaired_device_is_not_stored() {
        let store = paired(None);
        assert_eq!(store.set_push("d", "p", Value::Bool(true)), PushSaved::Yes);
        store.set_devices("d", Vec::new());
        assert_eq!(store.push("d", "p"), None);
        assert_eq!(
            store.set_push("d", "p", Value::Bool(true)),
            PushSaved::UnknownDevice
        );
        assert_eq!(store.push("d", "p"), None);
    }

    #[test]
    fn a_subscription_that_could_not_be_written_is_reported() {
        let dir = std::env::temp_dir().join(format!("relay-store-{}", std::process::id()));
        let store = paired(Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            store.set_push("d", "p", Value::Bool(true)),
            PushSaved::Failed
        );
    }

    #[test]
    fn a_connected_desktop_is_kept_after_a_crash() {
        let store = paired(None);
        store
            .desktops
            .lock()
            .unwrap()
            .get_mut("d")
            .unwrap()
            .last_seen = 0;
        store.touch_all(&HashSet::from(["d".to_string()]));
        assert_eq!(store.expire(Duration::from_secs(60), |_| false), 0);
    }
}
