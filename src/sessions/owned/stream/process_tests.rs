//! Exercise the session entry points and their background reader over real pipes.

use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

mod approval;
mod auth;
mod interrupt;
mod restart;
mod robustness;

struct FakeClaude {
    dir: PathBuf,
    id: String,
    /// Held while the process may run (see `SLOTS`).
    slot: std::sync::Mutex<Option<tokio::sync::OwnedSemaphorePermit>>,
}

/// Sessions of these tests: the server tests' shutdown (`close_all`) running in the
/// same binary leaves them alone.
static KEPT: LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

pub(super) fn kept(k: &str) -> bool {
    KEPT.lock().unwrap().contains(k)
}

/// Fake processes at once across these tests: they share the global owned-session
/// cap (`sessions.ownedMax`) with each other and with the replacements they start.
static SLOTS: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(3)));

impl FakeClaude {
    fn new(script: &str) -> Self {
        // No server or on-disk process registry is needed for these sessions.
        registry::mark_reconciled();
        let id = new_uuid();
        KEPT.lock().unwrap().insert(key(ProviderKind::Claude, &id));
        let dir = std::env::temp_dir().join(format!("seeagents-stream-{id}"));
        fs::create_dir(&dir).unwrap();
        let bin = dir.join("claude");
        fs::write(
            &bin,
            format!("#!/bin/sh\nset -eu\nPATH=/usr/bin:/bin\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            dir,
            id,
            slot: std::sync::Mutex::new(None),
        }
    }

    async fn start(&self, prompt: &str) {
        let permit = SLOTS.clone().acquire_owned().await.unwrap();
        *self.slot.lock().unwrap() = Some(permit);
        start_claude(
            &self.dir.join("claude"),
            &self.dir,
            &self.id,
            prompt,
            vec![],
        )
        .await
        .unwrap();
    }

    async fn send(&self, prompt: &str) {
        let sent = send(
            Cli::Claude,
            &self.dir.join("claude"),
            Some(&self.dir),
            &self.id,
            prompt,
            vec![],
            false,
        )
        .await
        .unwrap();
        assert_eq!(sent.session_id, self.id);
    }

    /// Read one complete newline-terminated frame captured by the script.
    async fn read_json(&self, name: &str) -> Value {
        let path = self.dir.join(name);
        wait_for(name, || {
            fs::read(&path).is_ok_and(|bytes| bytes.ends_with(b"\n"))
        })
        .await;
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    async fn wait_exit(&self) {
        let k = key(ProviderKind::Claude, &self.id);
        wait_for("the child to exit and its reader to finish", || {
            !run_tracker().lock().unwrap().pids.contains_key(&k)
        })
        .await;
    }
}

impl Drop for FakeClaude {
    fn drop(&mut self) {
        // Also release a child waiting for another frame if an assertion failed.
        let k = key(ProviderKind::Claude, &self.id);
        // The run tracker, not the registry: a server test's shutdown clears that.
        let pid = run_tracker().lock().unwrap().pids.get(&k).copied();
        if let Some(pid) = pid {
            registry::signal(pid, true, "KILL");
        }
        KEPT.lock().unwrap().remove(&k);
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn wait_for(description: &str, mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {description}"));
}
