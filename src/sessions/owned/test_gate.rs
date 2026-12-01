//! The one way tests that run fake owned processes keep out of each other's way
//! (and out of the way of the server tests in the same binary).
//!
//! Owned processes share process-wide state: the registry, the `sessions.ownedMax`
//! cap and its reservations, the run tracker, and `stop_all`, which every server
//! test's shutdown runs. So every fake process is started under a [`Slot`]:
//! - at most [`SLOTS`] at once, which keeps the cap from letting go of another
//!   test's idle session (each slot may count twice for a moment: a process being
//!   replaced still counts until its reader sees it end);
//! - `stop_all` waits until no slot is held, and none is handed out while it runs,
//!   so a shutdown never ends, forgets or refuses (`CLOSING`) a test's process.

use std::sync::Mutex;
use tokio::sync::{Notify, Semaphore, SemaphorePermit};

/// Fake processes at once, across every test of the binary. Two per slot stays
/// under the default cap of 8.
const SLOTS: usize = 3;

static PERMITS: Semaphore = Semaphore::const_new(SLOTS);

struct State {
    /// Slots handed out.
    held: usize,
    /// `stop_all` is running.
    closing: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    held: 0,
    closing: false,
});
static CHANGED: Notify = Notify::const_new();

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wait until `take` succeeds on the state, re-checking on every change.
async fn wait_for<T>(mut take: impl FnMut(&mut State) -> Option<T>) -> T {
    loop {
        let changed = CHANGED.notified();
        let mut changed = std::pin::pin!(changed);
        changed.as_mut().enable();
        if let Some(out) = take(&mut state()) {
            return out;
        }
        changed.await;
    }
}

/// Held while one fake process may run.
pub(crate) struct Slot {
    _permit: SemaphorePermit<'static>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        state().held -= 1;
        CHANGED.notify_waiters();
    }
}

/// Room for one fake process. A test never waits on a shutdown that waits on it:
/// one waiting to begin does not hold back new slots.
pub(crate) async fn slot() -> Slot {
    let permit = PERMITS.acquire().await.expect("never closed");
    wait_for(|s| {
        (!s.closing).then(|| {
            s.held += 1;
        })
    })
    .await;
    Slot { _permit: permit }
}

/// Held by `stop_all` while it runs.
pub(crate) struct Closing;

impl Drop for Closing {
    fn drop(&mut self) {
        state().closing = false;
        CHANGED.notify_waiters();
    }
}

pub(crate) async fn closing() -> Closing {
    wait_for(|s| {
        (s.held == 0 && !s.closing).then(|| {
            s.closing = true;
            Closing
        })
    })
    .await
}
