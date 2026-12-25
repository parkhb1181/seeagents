//! One idle-system-sleep hold per server or standalone delegation.
use std::io;

fn should_hold(enabled: bool, running: usize) -> bool {
    enabled && running > 0
}

trait Backend {
    type Hold;
    fn acquire(&mut self) -> io::Result<Self::Hold>;
    fn alive(&self, hold: &mut Self::Hold) -> bool;
    fn release(&mut self, hold: Self::Hold);
}

struct Controller<B: Backend> {
    backend: B,
    hold: Option<B::Hold>,
    warned: bool,
}

impl<B: Backend> Controller<B> {
    fn new(backend: B) -> Self {
        Self {
            backend,
            hold: None,
            warned: false,
        }
    }

    fn update(&mut self, enabled: bool, running: usize) {
        if !should_hold(enabled, running) {
            self.release();
        } else if !self.hold.as_mut().is_some_and(|h| self.backend.alive(h)) {
            self.release();
            match self.backend.acquire() {
                Ok(hold) => self.hold = Some(hold),
                Err(error) if !self.warned => {
                    self.warned = true;
                    tracing::warn!(%error, "could not prevent idle system sleep");
                }
                Err(_) => {}
            }
        }
    }

    fn release(&mut self) {
        if let Some(hold) = self.hold.take() {
            self.backend.release(hold);
        }
    }
}

impl<B: Backend> Drop for Controller<B> {
    fn drop(&mut self) {
        self.release();
    }
}

struct System;

/// A standalone CLI or MCP process has no server monitoring its run tracker.
pub(crate) fn delegation(enabled: bool) -> impl Drop {
    let mut controller = Controller::new(System);
    controller.update(
        enabled && crate::sessions::owned::registry::data_dir().is_none(),
        1,
    );
    controller
}

pub(crate) fn monitor() -> impl FnMut() {
    let mut controller = Controller::new(System);
    move || {
        let enabled = cfg!(any(target_os = "macos", windows))
            && crate::settings::current().sessions.keep_awake;
        let running = if enabled {
            crate::sessions::working_turns()
        } else {
            0
        };
        controller.update(enabled, running);
    }
}

#[cfg(all(test, target_os = "macos"))]
thread_local! {
    pub(crate) static LAST_HOLD: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_os = "macos")]
impl Backend for System {
    type Hold = std::process::Child;

    fn acquire(&mut self) -> io::Result<Self::Hold> {
        let child = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .spawn()?;
        #[cfg(test)]
        LAST_HOLD.set(Some(child.id()));
        Ok(child)
    }

    fn alive(&self, child: &mut Self::Hold) -> bool {
        matches!(child.try_wait(), Ok(None))
    }

    fn release(&mut self, mut child: Self::Hold) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
impl Backend for System {
    type Hold = (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>);

    fn acquire(&mut self) -> io::Result<Self::Hold> {
        use std::sync::mpsc;
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        // Execution state belongs to the calling thread, not a Tokio task.
        let (ready, started) = mpsc::sync_channel(0);
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
                return;
            }
            if ready.send(()).is_ok() {
                let _ = stopped.recv();
            }
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        })?;
        started
            .recv()
            .map_err(|_| io::Error::other("SetThreadExecutionState failed"))?;
        Ok((stop, thread))
    }

    fn alive(&self, hold: &mut Self::Hold) -> bool {
        !hold.1.is_finished()
    }

    fn release(&mut self, (stop, thread): Self::Hold) {
        drop(stop);
        let _ = thread.join();
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Backend for System {
    type Hold = ();
    fn acquire(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn alive(&self, _: &mut ()) -> bool {
        true
    }
    fn release(&mut self, _: ()) {}
}

/// Isolate the process-wide settings, server registry and working turn count.
#[cfg(all(test, unix))]
pub(crate) fn run_isolated() -> bool {
    run_isolated_with(|_| {})
}

/// `run_isolated`, with an empty temporary folder as the home folder, also for the CLIs.
#[cfg(all(test, unix))]
pub(crate) fn run_in_empty_home() -> bool {
    let home = tempfile::tempdir().unwrap();
    run_isolated_with(|test| {
        test.env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("CLAUDE_CONFIG_DIR", home.path().join(".claude"))
            .env("CODEX_HOME", home.path().join(".codex"))
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .env("SEEAGENTS_DATA_DIR", home.path().join("data"));
        // Where Node version managers keep their tools, outside that home.
        for var in [
            "NVM_DIR",
            "FNM_DIR",
            "VOLTA_HOME",
            "ASDF_DATA_DIR",
            "MISE_DATA_DIR",
            "PNPM_HOME",
            "XDG_DATA_HOME",
        ] {
            test.env_remove(var);
        }
    })
}

#[cfg(all(test, unix))]
fn run_isolated_with(prepare: impl FnOnce(&mut std::process::Command)) -> bool {
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var("SEEAGENTS_HOLD_TEST").as_deref() == Ok(name) {
        return false;
    }
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    test.args(["--exact", name])
        .env("SEEAGENTS_HOLD_TEST", name);
    prepare(&mut test);
    assert!(test.status().unwrap().success());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Fake {
        acquired: usize,
        released: Rc<Cell<usize>>,
        fail: bool,
    }

    impl Backend for Fake {
        type Hold = bool;

        fn acquire(&mut self) -> io::Result<bool> {
            if self.fail {
                return Err(io::Error::other("unavailable"));
            }
            self.acquired += 1;
            Ok(true)
        }

        fn alive(&self, hold: &mut bool) -> bool {
            *hold
        }

        fn release(&mut self, _: bool) {
            self.released.set(self.released.get() + 1);
        }
    }

    #[test]
    fn one_hold_until_the_last_turn_setting_off_or_shutdown() {
        let mut c = Controller::new(Fake::default());
        let released = c.backend.released.clone();
        c.update(false, 1);
        c.update(true, 0);
        assert_eq!(c.backend.acquired, 0);
        for n in [1, 2, 1] {
            c.update(true, n);
        }
        assert_eq!(c.backend.acquired, 1);
        assert_eq!(released.get(), 0);
        c.update(true, 0);
        c.update(true, 0);
        assert_eq!(released.get(), 1);
        c.update(true, 1);
        c.update(false, 1);
        assert_eq!(released.get(), 2);
        c.update(true, 1);
        drop(c);
        assert_eq!(released.get(), 3);
    }

    #[test]
    fn retries_after_failure_and_replaces_a_dead_hold() {
        let mut c = Controller::new(Fake::default());
        c.backend.fail = true;
        c.update(true, 1);
        c.update(true, 1);
        assert!(c.warned && c.hold.is_none());
        c.backend.fail = false;
        c.update(true, 1);
        assert_eq!(c.hold, Some(true));
        c.hold = Some(false);
        c.update(true, 1);
        assert_eq!(c.backend.acquired, 2);
        assert_eq!(c.backend.released.get(), 1);
        assert_eq!(c.hold, Some(true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn caffeinate_is_reaped_on_release() {
        let mut c = Controller::new(System);
        c.update(true, 1);
        let pid = c.hold.as_ref().unwrap().id() as libc::pid_t;
        c.update(false, 1);
        // Signal zero checks existence without sending a signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }
}
