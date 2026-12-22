use super::*;
use crate::sessions::owned::test_gate::{self, Slot};
use std::fs;
use std::os::unix::fs::PermissionsExt;

pub(super) struct FakeAgy {
    pub(super) id: String,
    pub(super) dir: PathBuf,
    bin: PathBuf,
    /// Held while the process may run (see `owned::test_gate`).
    pub(super) slot: std::sync::Mutex<Option<Slot>>,
}

impl FakeAgy {
    pub(super) fn new(scenario: &str) -> Self {
        Self::script("initialize()\nnew_session()", scenario)
    }

    pub(super) fn on_open(scenario: &str) -> Self {
        Self::script("initialize()", scenario)
    }

    pub(super) fn on_initialize(scenario: &str) -> Self {
        Self::script("", scenario)
    }

    fn script(handshake: &str, scenario: &str) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(&id);
        fs::create_dir(&dir).unwrap();
        let bin = dir.join("agy");
        let helpers = include_str!("fake_agy.py");
        fs::write(
            &bin,
            format!("{helpers}\n{handshake}\n{scenario}\nwait_signal('close')\n"),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            id,
            dir,
            bin,
            slot: std::sync::Mutex::new(None),
        }
    }

    pub(super) async fn start(&self, prompt: &str) -> Result<String, String> {
        self.start_with_permissions(prompt, &Default::default())
            .await
    }

    pub(super) async fn start_with_permissions(
        &self,
        prompt: &str,
        picks: &crate::sessions::perm::Picks,
    ) -> Result<String, String> {
        if self.slot.lock().unwrap().is_none() {
            let slot = test_gate::slot().await;
            *self.slot.lock().unwrap() = Some(slot);
        }
        // Unit-test processes have no previous ownership journal to reconcile.
        registry::mark_reconciled();
        let choice = crate::sessions::acp_choice(&None, &None, picks);
        start(&self.bin, &self.dir, prompt, &choice, picks).await
    }

    pub(super) async fn send(&self, prompt: &str) -> Result<(), String> {
        self.send_with(prompt, &Choice::default()).await
    }

    pub(super) async fn send_with(&self, prompt: &str, choice: &Choice) -> Result<(), String> {
        send(&self.bin, Some(&self.dir), &self.id, prompt, choice).await
    }

    pub(super) fn signal(&self, name: &str) {
        fs::write(self.dir.join(name), []).unwrap();
    }

    pub(super) async fn record(&self, name: &str) -> Value {
        let path = self.dir.join(name);
        wait_until(|| path.exists()).await;
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    pub(super) async fn close(&self) {
        self.signal("close");
        let cwd = self.dir.to_str();
        wait_until(|| {
            !registry::list()
                .iter()
                .any(|r| r.cwd.as_deref() == cwd && r.state.live())
        })
        .await;
        self.slot.lock().unwrap().take();
    }
}

impl Drop for FakeAgy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub(super) async fn wait_until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for fake ACP session");
}
