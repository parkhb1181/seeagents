//! A dedicated OS thread can still record a stall when either event loop is stuck.
use crate::shell::Shell;
use seeagents::responsiveness::{Unresponsive, record};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Manager};

const INTERVAL: Duration = Duration::from_secs(5);
const STALL: Duration = Duration::from_secs(15);

struct Progress {
    native: Instant,
    native_pending: bool,
    renderer: Option<(String, Instant)>,
    renderer_pending: Option<u64>,
    sequence: u64,
}

impl Progress {
    fn new(now: Instant) -> Self {
        Self {
            native: now,
            native_pending: false,
            renderer: None,
            renderer_pending: None,
            sequence: 0,
        }
    }

    fn select(&mut self, label: Option<&str>, now: Instant) -> Option<u64> {
        if self.renderer.as_ref().map(|(l, _)| l.as_str()) != label {
            self.renderer = label.map(|l| (l.to_owned(), now));
            self.renderer_pending = None;
        }
        if label.is_none() || self.renderer_pending.is_some() {
            return None;
        }
        self.sequence += 1;
        self.renderer_pending = Some(self.sequence);
        Some(self.sequence)
    }

    fn renderer_answered(&mut self, sequence: u64, now: Instant) {
        if self.renderer_pending == Some(sequence) {
            if let Some((_, last)) = self.renderer.as_mut() {
                *last = now;
            }
            self.renderer_pending = None;
        }
    }

    fn stalled(&self, now: Instant, backend: Instant) -> Unresponsive {
        let native = now.saturating_duration_since(self.native) >= STALL;
        Unresponsive {
            native,
            // When the native loop stalls it cannot deliver the renderer callback either.
            renderer: !native
                && self
                    .renderer
                    .as_ref()
                    .is_some_and(|(_, last)| now.saturating_duration_since(*last) >= STALL),
            backend: now.saturating_duration_since(backend) >= STALL,
        }
    }
}

type Monitor = Arc<Mutex<Progress>>;

// WebKit may discard a queued callback when the renderer navigates or restarts.
pub fn page_loaded(app: &AppHandle, label: &str) {
    if let Some(monitor) = app.try_state::<Monitor>()
        && let Ok(mut p) = monitor.lock()
        && p.renderer
            .as_ref()
            .is_some_and(|(current, _)| current == label)
    {
        p.select(None, Instant::now());
    }
}

fn probe_windows(app: &AppHandle, monitor: &Monitor) {
    {
        let mut p = monitor.lock().unwrap();
        if p.native_pending {
            return;
        }
        p.native_pending = true;
    }
    let windows = app.clone();
    let monitor = Arc::clone(monitor);
    let _ = app.run_on_main_thread(move || {
        let focused = windows
            .webview_windows()
            .into_values()
            .find(|w| w.is_focused().unwrap_or(false) && w.is_visible().unwrap_or(false));
        let sequence = {
            let mut p = monitor.lock().unwrap();
            let now = Instant::now();
            p.native = now;
            p.native_pending = false;
            p.select(focused.as_ref().map(|w| w.label()), now)
        };
        if let (Some(window), Some(sequence)) = (focused, sequence) {
            let callback = Arc::clone(&monitor);
            if window
                .eval_with_callback("1", move |_| {
                    callback
                        .lock()
                        .unwrap()
                        .renderer_answered(sequence, Instant::now());
                })
                .is_err()
            {
                // Dispatch failed. Retry next time without moving the last-good timestamp.
                let mut p = monitor.lock().unwrap();
                if p.renderer_pending == Some(sequence) {
                    p.renderer_pending = None;
                }
            }
        }
    });
}

fn backend_responds(port: u16) -> bool {
    let timeout = Duration::from_secs(1);
    let Ok(mut stream) =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), timeout)
    else {
        return false;
    };
    let mut prefix = [0_u8; 12];
    stream.set_read_timeout(Some(timeout)).is_ok()
        && stream.set_write_timeout(Some(timeout)).is_ok()
        && write!(
            stream,
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .is_ok()
        && stream.read_exact(&mut prefix).is_ok()
        && &prefix == b"HTTP/1.1 200"
}

pub fn start(app: &AppHandle) {
    let app = app.clone();
    let monitor = Arc::new(Mutex::new(Progress::new(Instant::now())));
    app.manage(Arc::clone(&monitor));
    thread::spawn(move || {
        let shell = app.state::<Shell>();
        let mut backend = Instant::now();
        let mut last_tick = SystemTime::now();
        let mut previous = Unresponsive::default();
        loop {
            thread::sleep(INTERVAL);
            if shell.is_quitting() {
                return;
            }
            let now = Instant::now();
            if last_tick.elapsed().unwrap_or_default() > STALL {
                let mut p = monitor.lock().unwrap();
                p.native = now;
                if let Some((_, stamp)) = &mut p.renderer {
                    *stamp = now;
                }
                backend = now;
            }
            last_tick = SystemTime::now();
            if backend_responds(shell.port) {
                backend = Instant::now();
            }
            let current = monitor.lock().unwrap().stalled(Instant::now(), backend);
            if current != previous && record(&shell.data_dir, current).is_ok() {
                previous = current;
            }
            probe_windows(&app, &monitor);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_stalls_only_to_independently_observable_components() {
        let start = Instant::now();
        let later = start + STALL;
        let mut p = Progress::new(start);
        let pending = p.select(Some("main"), start).unwrap();
        assert!(p.select(Some("main"), later).is_none());
        assert_eq!(
            p.stalled(later, start),
            Unresponsive {
                native: true,
                renderer: false,
                backend: true
            }
        );
        p.native = later;
        assert!(p.stalled(later, later).renderer);
        let next = p.select(Some("session-2"), later).unwrap();
        p.renderer_answered(pending, later);
        assert_eq!(p.renderer_pending, Some(next));
        p.renderer_answered(next, later);
        assert_eq!(p.stalled(later, later), Unresponsive::default());
        p.select(None, later);
        p.native = later + STALL;
        assert_eq!(
            p.stalled(later + STALL, later + STALL),
            Unresponsive::default()
        );
    }
}
