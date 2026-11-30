//! A real terminal in a session's folder, inside the app: a PTY running the user's shell,
//! streamed over a WebSocket to xterm.js.
//!
//! Browsers cannot put the API token on a WebSocket, so the page first asks for a
//! single-use ticket over the normal (token-checked) API, then opens
//! `/api/terminal/ws?ticket=…` within 30 seconds. The folder is the one the board has
//! for the session. Never on the phone allow-list.

use axum::extract::ws::{Message, WebSocket};
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const TICKET_TTL: Duration = Duration::from_secs(30);
const MAX_TERMINALS: usize = 8;

struct Ticket {
    cwd: PathBuf,
    expires: Instant,
}

fn tickets() -> &'static Mutex<HashMap<String, Ticket>> {
    static T: OnceLock<Mutex<HashMap<String, Ticket>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn open_count() -> &'static Mutex<usize> {
    static N: OnceLock<Mutex<usize>> = OnceLock::new();
    N.get_or_init(|| Mutex::new(0))
}

/// A ticket for a terminal in `cwd` (single use, 30 s).
pub fn issue(cwd: PathBuf) -> String {
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let ticket: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    t.retain(|_, v| v.expires > now);
    if t.len() < 64 {
        t.insert(
            ticket.clone(),
            Ticket {
                cwd,
                expires: now + TICKET_TTL,
            },
        );
    }
    ticket
}

/// The folder for a ticket, once.
pub fn redeem(ticket: &str) -> Option<PathBuf> {
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    let v = t.remove(ticket)?;
    (v.expires > Instant::now()).then_some(v.cwd)
}

/// Keystrokes and size changes from the page.
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum In {
    In { d: String },
    Resize { cols: u16, rows: u16 },
}

fn shell() -> CommandBuilder {
    #[cfg(windows)]
    {
        CommandBuilder::new(std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()))
    }
    #[cfg(not(windows))]
    {
        let sh = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut c = CommandBuilder::new(sh);
        c.arg("-l");
        c
    }
}

/// Run a shell in `cwd` and pipe it to `socket` until either side closes.
pub async fn serve(mut socket: WebSocket, cwd: PathBuf) {
    let full = {
        let mut n = open_count().lock().unwrap_or_else(|e| e.into_inner());
        let full = *n >= MAX_TERMINALS;
        if !full {
            *n += 1;
        }
        full
    };
    if full {
        let _ = socket
            .send(Message::Text("\r\n[too many terminals open]\r\n".into()))
            .await;
        return;
    }
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            let mut n = open_count().lock().unwrap_or_else(|e| e.into_inner());
            *n = n.saturating_sub(1);
        }
    }
    let _slot = Slot;

    let pty = match NativePtySystem::default().openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    }) {
        Ok(p) => p,
        Err(e) => {
            let _ = socket
                .send(Message::Text(
                    format!("\r\n[terminal failed: {e}]\r\n").into(),
                ))
                .await;
            return;
        }
    };
    let mut cmd = shell();
    cmd.cwd(&cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let mut child = match pty.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => {
            let _ = socket
                .send(Message::Text(format!("\r\n[shell failed: {e}]\r\n").into()))
                .await;
            return;
        }
    };
    drop(pty.slave);
    let master = pty.master;
    let mut reader = match master.try_clone_reader() {
        Ok(r) => r,
        Err(_) => return,
    };
    let mut writer = match master.take_writer() {
        Ok(w) => w,
        Err(_) => return,
    };

    // PTY output → page (a blocking reader on its own thread).
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            out = out_rx.recv() => match out {
                Some(bytes) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() { break; }
                }
                None => break, // the shell exited
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<In>(&text) {
                    Ok(In::In { d }) => {
                        if writer.write_all(d.as_bytes()).is_err() { break; }
                    }
                    Ok(In::Resize { cols, rows }) => {
                        let _ = master.resize(PtySize {
                            rows: rows.clamp(2, 500),
                            cols: cols.clamp(2, 500),
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    }
                    Err(_) => {}
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_work_once() {
        let t = issue(PathBuf::from("/tmp"));
        assert_eq!(t.len(), 64);
        assert_eq!(redeem(&t), Some(PathBuf::from("/tmp")));
        assert_eq!(redeem(&t), None, "single use");
        assert_eq!(redeem("nope"), None);
    }
}
