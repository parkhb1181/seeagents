//! A real terminal in a session's folder, inside the app: a PTY running the user's shell,
//! streamed over a WebSocket to xterm.js.
//!
//! Browsers cannot put the API token on a WebSocket, so the page first asks for a
//! single-use ticket over the normal (token-checked) API, then opens
//! `/api/terminal/ws?ticket=…` within 30 seconds. The folder is the one the board has
//! for the session. Never on the phone allow-list.

use axum::extract::ws::{Message, WebSocket};
use portable_pty::{
    Child, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem, SlavePty,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::JoinSet};

const TICKET_TTL: Duration = Duration::from_secs(30);
const MAX_TERMINALS: usize = 8;
const MAX_TICKETS: usize = 64;
const INPUT_QUEUE: usize = 32;
const MAX_INPUT_BYTES: usize = 256 * 1024;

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
    // Full: drop the ticket closest to expiry, so the one returned now always works.
    if t.len() >= MAX_TICKETS
        && let Some(oldest) = t
            .iter()
            .min_by_key(|(_, v)| v.expires)
            .map(|(k, _)| k.clone())
    {
        t.remove(&oldest);
    }
    t.insert(
        ticket.clone(),
        Ticket {
            cwd,
            expires: now + TICKET_TTL,
        },
    );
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

#[cfg(unix)]
fn login_shell(cwd: &Path, shell: &str) -> CommandBuilder {
    // portable-pty silently chooses HOME when cwd disappears. Enter the requested
    // directory in the child itself before starting the interactive login shell.
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.args(["-c", r#"cd "$1" && exec "$2" -l"#, "seeagents-terminal"]);
    cmd.arg(cwd);
    cmd.arg(shell);
    cmd
}

fn spawn_shell(slave: &dyn SlavePty, cwd: &Path) -> Result<Box<dyn Child + Send + Sync>, String> {
    let cwd = std::path::absolute(cwd).map_err(|e| e.to_string())?;
    if !cwd.is_dir() {
        return Err("session directory unavailable".into());
    }
    #[cfg(unix)]
    let mut cmd = login_shell(&cwd, &CommandBuilder::new_default_prog().get_shell());
    #[cfg(windows)]
    let _directory = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS opens a directory. Exclude FILE_SHARE_DELETE
        // so it cannot be moved or deleted before CreateProcess enters it.
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x02000000)
            .share_mode(3)
            .open(&cwd)
            .map_err(|e| e.to_string())?;
        if !directory.metadata().map_err(|e| e.to_string())?.is_dir() {
            return Err("session directory unavailable".into());
        }
        directory
    };
    #[cfg(windows)]
    let mut cmd =
        CommandBuilder::new(std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()));
    cmd.cwd(cwd);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    slave.spawn_command(cmd).map_err(|e| e.to_string())
}

// Reads and writes are independent so a full PTY input buffer cannot prevent a
// WebSocket close or a shell exit from tearing down the terminal.
#[cfg(unix)]
fn pump_io(
    master: &dyn MasterPty,
    output: mpsc::Sender<Vec<u8>>,
    mut input: mpsc::Receiver<String>,
) -> io::Result<JoinSet<()>> {
    use std::os::fd::BorrowedFd;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let raw = master
        .as_raw_fd()
        .ok_or_else(|| io::Error::other("missing PTY descriptor"))?;
    // SAFETY: master owns this descriptor until both independent duplicates are made.
    let fd = unsafe { BorrowedFd::borrow_raw(raw) };
    let mut reader = tokio::process::ChildStdout::from_std(fd.try_clone_to_owned()?.into())?;
    let mut writer = tokio::process::ChildStdin::from_std(fd.try_clone_to_owned()?.into())?;
    let mut pumps = JoinSet::new();
    pumps.spawn(async move {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf).await {
            if n == 0 || output.send(buf[..n].to_vec()).await.is_err() {
                break;
            }
        }
    });
    pumps.spawn(async move {
        while let Some(d) = input.recv().await {
            if writer.write_all(d.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    Ok(pumps)
}

#[cfg(windows)]
fn pump_io(
    master: &dyn MasterPty,
    output: mpsc::Sender<Vec<u8>>,
    mut input: mpsc::Receiver<String>,
) -> io::Result<JoinSet<()>> {
    use std::io::{Read, Write};
    let mut reader = master.try_clone_reader().map_err(io::Error::other)?;
    let mut writer = master.take_writer().map_err(io::Error::other)?;
    let mut pumps = JoinSet::new();
    pumps.spawn_blocking(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            // ClosePseudoConsole on older Windows waits for its output pipe to be
            // drained. Continue reading until it closes, even after socket teardown.
            if !output.is_closed() {
                let _ = output.blocking_send(buf[..n].to_vec());
            }
        }
    });
    pumps.spawn_blocking(move || {
        while let Some(d) = input.blocking_recv() {
            if writer.write_all(d.as_bytes()).is_err() {
                break;
            }
        }
    });
    Ok(pumps)
}

async fn shell_exited(child: &mut (dyn Child + Send + Sync)) {
    let mut check_exit = tokio::time::interval(Duration::from_millis(100));
    loop {
        check_exit.tick().await;
        if !matches!(child.try_wait(), Ok(None)) {
            // A descendant can keep the PTY open. Give the reader a chance to
            // deliver the shell's last output, then close.
            tokio::time::sleep(Duration::from_millis(100)).await;
            return;
        }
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
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    let (in_tx, in_rx) = mpsc::channel::<String>(INPUT_QUEUE);
    let pumps = match pump_io(&*pty.master, out_tx, in_rx) {
        Ok(pumps) => pumps,
        Err(e) => {
            let _ = socket
                .send(Message::Text(
                    format!("\r\n[terminal failed: {e}]\r\n").into(),
                ))
                .await;
            return;
        }
    };
    let mut child = match spawn_shell(&*pty.slave, &cwd) {
        Ok(c) => c,
        Err(e) => {
            let _ = socket
                .send(Message::Text(format!("\r\n[shell failed: {e}]\r\n").into()))
                .await;
            return;
        }
    };
    drop(pty.slave);
    let mut master = pty.master;
    use futures_util::{SinkExt, StreamExt};
    let (mut sink, mut stream) = socket.split();
    let input_full = tokio::select! {
        _ = async {
            while let Some(bytes) = out_rx.recv().await {
                if sink.send(Message::Binary(bytes.into())).await.is_err() { break; }
            }
        } => false,
        full = async {
            let master = &mut master;
            while let Some(Ok(msg)) = stream.next().await {
                match msg {
                    Message::Text(text) => match serde_json::from_str::<In>(&text) {
                        Ok(In::In { d }) => {
                            if d.len() > MAX_INPUT_BYTES {
                                return true;
                            }
                            match in_tx.try_send(d) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(_)) => return true,
                                // The shell is gone: an ordinary end, not a full buffer.
                                Err(mpsc::error::TrySendError::Closed(_)) => return false,
                            }
                        }
                        Ok(In::Resize { cols, rows }) => {
                            let _ = master.resize(PtySize {
                                rows: rows.clamp(2, 500),
                                cols: cols.clamp(2, 500),
                                pixel_width: 0, pixel_height: 0,
                            });
                        }
                        Err(_) => {}
                    },
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            false
        } => full,
        _ = in_tx.closed() => false,
        _ = shell_exited(&mut *child) => false,
    };
    drop(out_rx);
    drop(in_tx);
    drop(pumps);
    // Terminating a shell and closing a Windows pseudoconsole can block.
    let cleanup = tokio::task::spawn_blocking(move || {
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(master);
    });
    if input_full {
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            sink.send(Message::Text("\r\n[terminal input buffer full]\r\n".into())),
        )
        .await;
    }
    let _ = cleanup.await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_ticket_works_even_when_many_are_unused() {
        let issued: Vec<_> = (0..MAX_TICKETS + 5)
            .map(|_| issue(PathBuf::from("/tmp")))
            .collect();
        assert_eq!(redeem(issued.last().unwrap()), Some(PathBuf::from("/tmp")));
    }

    #[test]
    fn tickets_work_once() {
        let t = issue(PathBuf::from("/tmp"));
        assert_eq!(t.len(), 64);
        assert_eq!(redeem(&t), Some(PathBuf::from("/tmp")));
        assert_eq!(redeem(&t), None, "single use");
        assert_eq!(redeem("nope"), None);
    }

    #[cfg(unix)]
    #[test]
    fn login_requires_the_requested_directory_at_exec() {
        let cwd =
            std::env::temp_dir().join(format!("seeagents terminal '$ {}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&cwd).unwrap();
        let cmd = login_shell(&cwd, "/usr/bin/true");
        let args = cmd.get_argv();
        let run = || {
            std::process::Command::new(&args[0])
                .args(&args[1..])
                .env_clear()
                .output()
                .unwrap()
                .status
        };
        assert!(run().success());
        std::fs::remove_dir(cwd).unwrap();
        assert!(!run().success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_exit_and_blocked_pty_io_do_not_require_eof() {
        let pair = NativePtySystem::default()
            .openpty(PtySize::default())
            .unwrap();
        // Keep the slave descriptor open to model a quiet descendant. Nothing
        // consumes input after stty exits, and raw mode disables echo and buffering.
        let mut cmd = CommandBuilder::new("/bin/stty");
        cmd.args(["raw", "-echo"]);
        cmd.env_clear();
        cmd.cwd(std::env::temp_dir());
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        let (out_tx, out_rx) = mpsc::channel(1);
        let (in_tx, in_rx) = mpsc::channel(INPUT_QUEUE);
        let mut pumps = pump_io(&*pair.master, out_tx, in_rx).unwrap();
        let limit = Duration::from_secs(3);
        tokio::time::timeout(limit, shell_exited(&mut *child))
            .await
            .unwrap();
        assert!(child.wait().unwrap().success());
        // macOS hangs up the PTY when its session leader exits (reads see EOF and
        // writes fail), so a writer blocked on a full PTY can only be modelled on Linux.
        #[cfg(target_os = "linux")]
        {
            for _ in 0..INPUT_QUEUE {
                in_tx.try_send("x".repeat(MAX_INPUT_BYTES)).unwrap();
            }
            tokio::task::yield_now().await;
            assert!(in_tx.capacity() < INPUT_QUEUE);
            assert!(!out_rx.is_closed(), "the slave is still open");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = in_tx.try_send("x".repeat(MAX_INPUT_BYTES));
        tokio::time::timeout(limit, pumps.shutdown()).await.unwrap();
        assert!(out_rx.is_closed());
    }
}
