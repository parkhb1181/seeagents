//! Real terminals inside the app: a PTY running the user's shell, streamed over a
//! WebSocket to xterm.js.
//!
//! Browsers cannot put the API token on a WebSocket, so the page first asks for a
//! single-use ticket over the normal (token-checked) API, then opens
//! `/api/terminal/ws?ticket=…` within 30 seconds. A ticket names a terminal id and a
//! folder: the folder the board has for a session, or a real directory the page picked.
//!
//! Terminals outlive their socket. Each id keeps its shell running in the background
//! with the last [`SCROLLBACK`] bytes of output, so a page that switches panes or
//! reloads attaches again and sees where it was. A terminal ends only when its shell
//! exits, the page closes it ([`close`]) or the server stops ([`close_all`]).
//! Never on the phone allow-list.

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use portable_pty::{
    Child, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem, SlavePty,
};
use serde::Deserialize;
use std::{
    collections::{HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Notify, broadcast, mpsc},
    task::JoinSet,
};

const TICKET_TTL: Duration = Duration::from_secs(30);
/// Terminals running at once. More than the panes: a hidden terminal keeps its shell.
const MAX_TERMINALS: usize = 64;
/// The web UI words this one itself (`web/src/lib/apiError.ts`).
const FULL: &str = "too many terminals open";
const MAX_TICKETS: usize = 64;
const INPUT_QUEUE: usize = 32;
const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Output kept per terminal and replayed to a page that attaches again.
pub const SCROLLBACK: usize = 256 * 1024;

struct Ticket {
    term: String,
    cwd: PathBuf,
    expires: Instant,
    claimed: bool,
}

fn tickets() -> &'static Mutex<HashMap<String, Ticket>> {
    static T: OnceLock<Mutex<HashMap<String, Ticket>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Terminal ids are plain tokens chosen by the page (`term-…`) or derived from a
/// session (`s-…`, see [`session_term_id`]).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The id of a session's own terminal (the drawer under its conversation).
pub fn session_term_id(provider: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{provider}:{id}").as_bytes());
    format!("s-{digest:x}")
}

/// A native agent PTY is a separate namespace: its input must never reach a shell.
pub fn native_id(provider: &str, id: &str) -> String {
    format!("native-{provider}-{}", session_term_id(provider, id))
}

pub(crate) fn has_native_codex() -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|key| key.starts_with("native-codex-"))
}

pub fn native_open(provider: &str, id: &str) -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&native_id(provider, id))
}

/// Restore only an existing CLI. A native ticket cannot spawn a process on attach.
pub(crate) fn native_ticket(provider: &str, id: &str) -> Option<(String, String)> {
    let term = native_id(provider, id);
    Some((issue(term.clone(), live_cwd(&term)?), term))
}

/// The folder terminal `term` was opened in, while it runs.
fn live_cwd(term: &str) -> Option<PathBuf> {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.get(term).map(|t| t.cwd.clone())
}

/// A ticket for the session's own terminal: the one running, in the folder it was opened
/// in even when the session has moved since, or a new one in `cwd`, the session's folder.
pub(crate) fn session_ticket(provider: &str, id: &str, cwd: &str) -> Option<(String, String)> {
    let term = session_term_id(provider, id);
    let cwd = live_cwd(&term).or_else(|| checked_dir(cwd))?;
    Some((issue(term.clone(), cwd), term))
}

pub fn open_native(id: &str, cwd: &Path, command: CommandBuilder) -> Result<(), String> {
    open_with_shell(id, cwd, move |pty, _| {
        pty.spawn_command(command).map_err(|e| e.to_string())
    })
    .map(|_| ())
}

/// A ticket for terminal `term` in `cwd` (single use, 30 s). An open terminal with
/// that id is attached again; otherwise a new shell starts in `cwd`.
pub fn issue(term: String, cwd: PathBuf) -> String {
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
            term,
            cwd,
            expires: now + TICKET_TTL,
            claimed: false,
        },
    );
    ticket
}

/// Reserve a ticket for one upgrade. Keep it until the socket attaches so
/// closing the tab between reservation and upgrade also cancels the attach.
pub fn redeem(ticket: &str) -> Option<String> {
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    let v = t.get_mut(ticket)?;
    if v.claimed || v.expires <= Instant::now() {
        return None;
    }
    v.claimed = true;
    Some(ticket.to_owned())
}

fn attach(ticket: &str) -> Result<Arc<Term>, String> {
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    let ticket = t
        .remove(ticket)
        .filter(|v| v.claimed && v.expires > Instant::now())
        .ok_or_else(|| "terminal ticket expired or closed".to_string())?;
    // Lock order: tickets, then registry. Closing the tab cannot race creation.
    if ticket.term.starts_with("native-") {
        return registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ticket.term)
            .filter(|t| t.cwd == ticket.cwd)
            .cloned()
            .ok_or_else(|| "Native CLI has exited".into());
    }
    open(&ticket.term, &ticket.cwd)
}

/// A folder the page may open a terminal in: an existing directory, given as an
/// absolute path. Returned canonical (symlinks resolved), without the Windows
/// `\\?\` prefix: the shell and Explorer do not take it as a working folder
/// and fall back to `C:\Windows` / the default folder.
pub fn checked_dir(cwd: &str) -> Option<PathBuf> {
    let p = Path::new(cwd);
    if cwd.len() > 4096 || !p.is_absolute() || cwd.chars().any(char::is_control) {
        return None;
    }
    let real = std::fs::canonicalize(p).ok()?;
    real.is_dir()
        .then(|| crate::sessions::workdirs::without_verbatim_prefix(real))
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
    terminal_env(&mut cmd);
    // "Resume here" types the bare name of the session's CLI.
    let path = cmd.get_env("PATH").unwrap_or_default().to_owned();
    let settings = crate::settings::current();
    cmd.env(
        "PATH",
        crate::platform::path_with_clis(&path, |name| settings.find_cli(name)),
    );
    slave.spawn_command(cmd).map_err(|e| e.to_string())
}

/// What a shell or a native CLI needs to know about the terminal it runs in.
pub(crate) fn terminal_env(cmd: &mut CommandBuilder) {
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some((key, value)) = crate::platform::agy_no_update() {
        cmd.env(key, value);
    }
    if crate::settings::current().privacy.keeps_artifacts() {
        cmd.env("CLAUDE_CODE_DISABLE_ARTIFACT", "1");
    }
    // An app started from the Finder or the Dock has no locale, and the shell then takes
    // every character outside ASCII for single bytes. A locale the person set stays.
    #[cfg(unix)]
    if ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .all(|key| cmd.get_env(key).is_none_or(|v| v.is_empty()))
    {
        cmd.env("LANG", "en_US.UTF-8");
    }
}

/// Every terminal holds three descriptors, every phone connection one or two, and macOS starts apps with a limit of 256.
#[cfg(unix)]
pub(crate) fn allow_open_files() {
    const WANTED: libc::rlim_t = 1024;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: both calls only use the struct they are given.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < WANTED {
                limit.rlim_cur = WANTED.min(limit.rlim_max);
                libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
            }
        }
    });
}

/// Keep the terminal shell and its descendants in the same Windows Job Object.
#[cfg(windows)]
fn terminal_job(child: &dyn Child) -> io::Result<std::os::windows::io::OwnedHandle> {
    let process = child
        .as_raw_handle()
        .ok_or_else(|| io::Error::other("missing shell process handle"))?;
    process_job(process)
}

// Attach before the suspended child can start a descendant.
#[cfg(windows)]
pub(crate) fn resume_in_job(
    child: &tokio::process::Child,
) -> io::Result<std::os::windows::io::OwnedHandle> {
    let process = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("missing process handle"))?;
    resume_handle_in_job(process)
}

#[cfg(windows)]
fn resume_handle_in_job(
    process: std::os::windows::io::RawHandle,
) -> io::Result<std::os::windows::io::OwnedHandle> {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: std::os::windows::io::RawHandle) -> i32;
    }
    let job = process_job(process)?;
    // SAFETY: the caller's child owns this handle for the duration of the call.
    let status = unsafe { NtResumeProcess(process) };
    if status < 0 {
        return Err(io::Error::other(format!(
            "NtResumeProcess failed: {status:#x}"
        )));
    }
    Ok(job)
}

/// Ends everything the child started when dropped: on Windows a `.cmd` wrapper is not the
/// program that runs.
#[cfg(windows)]
pub(crate) type ChildTree = std::os::windows::io::OwnedHandle;
#[cfg(not(windows))]
pub(crate) struct ChildTree;

/// Start `cmd` without a window, as a tree of its own on Windows.
pub(crate) fn spawn_tree(
    cmd: &mut std::process::Command,
) -> io::Result<(std::process::Child, ChildTree)> {
    #[cfg(windows)]
    {
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        cmd.creation_flags(
            windows_sys::Win32::System::Threading::CREATE_SUSPENDED | crate::platform::NO_WINDOW,
        );
        let mut child = cmd.spawn()?;
        match resume_handle_in_job(AsRawHandle::as_raw_handle(&child)) {
            Ok(tree) => Ok((child, tree)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }
    #[cfg(not(windows))]
    Ok((cmd.spawn()?, ChildTree))
}

#[cfg(windows)]
fn process_job(
    process: std::os::windows::io::RawHandle,
) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::{os::windows::io::FromRawHandle, ptr};
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: the returned Job Object handle is owned here; the process handle
    // remains valid while the child is borrowed. Closing the job kills its members.
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owned = std::os::windows::io::OwnedHandle::from_raw_handle(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
            || AssignProcessToJobObject(job, process) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(owned)
    }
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

#[derive(Clone)]
enum Out {
    Data(Arc<[u8]>),
    End,
}

struct Screen {
    ring: VecDeque<u8>,
    ended: bool,
    /// A page has sent the shell input. Until then a query in the ring (ConPTY's
    /// startup `ESC[6n`, which it blocks on) may still be waiting for its reply.
    answered: bool,
}

/// A shell that keeps running between page visits.
struct Term {
    cwd: PathBuf,
    input: Mutex<Option<mpsc::Sender<String>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    screen: Mutex<Screen>,
    out: broadcast::Sender<Out>,
    stop: Notify,
    finished: tokio::sync::watch::Sender<bool>,
}

impl Term {
    fn kill(&self) {
        self.stop.notify_one();
    }
}

fn registry() -> &'static Mutex<HashMap<String, Arc<Term>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<Term>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

// Includes terminals removed from the tab registry whose OS cleanup is still pending.
#[cfg(not(test))]
fn completion_list() -> &'static Mutex<Vec<tokio::sync::watch::Receiver<bool>>> {
    static LIVE: OnceLock<Mutex<Vec<tokio::sync::watch::Receiver<bool>>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(Vec::new()))
}

/// `bytes` without the terminal queries that make a terminal type a reply back
/// (DSR/CPR `CSI … n`, device attributes `CSI … c`, mode reports `CSI … $p`).
/// Replayed history goes through this: an answer to an old query would reach the
/// shell as input, and Windows cmd reads the cursor report `ESC[1;1R` as F3, which
/// types the previous command back in.
fn strip_queries(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            // CSI: parameter bytes 0x30–0x3f, intermediates 0x20–0x2f, then a final byte.
            let mut j = i + 2;
            while j < bytes.len() && (0x30..=0x3f).contains(&bytes[j]) {
                j += 1;
            }
            let params = j;
            while j < bytes.len() && (0x20..=0x2f).contains(&bytes[j]) {
                j += 1;
            }
            if let Some(&last) = bytes.get(j)
                && (0x40..=0x7e).contains(&last)
            {
                let query = match last {
                    b'n' | b'c' => params == j,
                    b'p' => &bytes[params..j] == b"$",
                    _ => false,
                };
                if !query {
                    out.extend_from_slice(&bytes[i..=j]);
                }
                i = j + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// What a newly attached page is sent first, and whether it is old history. Until
/// a page has answered, the ring goes out as it is so the shell's pending startup
/// query still gets its reply; afterwards the queries are stripped.
fn replay_of(screen: &Screen) -> (Vec<u8>, bool) {
    let ring: Vec<u8> = screen.ring.iter().copied().collect();
    if screen.answered {
        (strip_queries(&ring), true)
    } else {
        (ring, false)
    }
}

/// Tells the page that the next binary frame is replayed history, so it does not
/// pass on the replies xterm.js makes while drawing it.
const REPLAY_MARK: &str = r#"{"t":"replay"}"#;

fn push_ring(ring: &mut VecDeque<u8>, bytes: &[u8]) {
    if bytes.len() >= SCROLLBACK {
        ring.clear();
        ring.extend(&bytes[bytes.len() - SCROLLBACK..]);
        return;
    }
    let over = (ring.len() + bytes.len()).saturating_sub(SCROLLBACK);
    ring.drain(..over);
    ring.extend(bytes);
}

/// End terminal `id` (the page closed its tab or drawer). False when none was open.
pub fn close(id: &str) -> bool {
    let mut tickets = tickets().lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|_, t| t.term != id);
    let term = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    drop(tickets);
    match term {
        Some(t) => {
            t.kill();
            true
        }
        None => false,
    }
}

/// End every terminal (the server is stopping).
#[cfg(not(test))]
pub fn close_all() -> Vec<tokio::sync::watch::Receiver<bool>> {
    let mut tickets = tickets().lock().unwrap_or_else(|e| e.into_inner());
    tickets.clear();
    let all: Vec<_> = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, t)| t)
        .collect();
    drop(tickets);
    for term in all {
        term.kill();
    }
    let mut live = completion_list().lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *live)
}

/// How many terminals are open.
pub(crate) fn open_count() -> usize {
    registry().lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Ids of the terminals running now.
#[cfg(all(test, unix))]
pub fn open_ids() -> Vec<String> {
    let mut ids: Vec<_> = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    ids.sort();
    ids
}

/// The running terminal `id`, or a new shell in `cwd` under that id.
fn open(id: &str, cwd: &Path) -> Result<Arc<Term>, String> {
    open_with_shell(id, cwd, spawn_shell)
}

fn open_with_shell(
    id: &str,
    cwd: &Path,
    spawn: impl FnOnce(&dyn SlavePty, &Path) -> Result<Box<dyn Child + Send + Sync>, String>,
) -> Result<Arc<Term>, String> {
    // Serialize creation and close so parallel attaches cannot oversubscribe
    // the limit or create a second shell for the same id.
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = reg.get(id) {
        return if t.cwd == cwd {
            Ok(t.clone())
        } else {
            Err("terminal folder changed".into())
        };
    }
    if reg.len() >= MAX_TERMINALS {
        return Err(FULL.into());
    }
    #[cfg(unix)]
    allow_open_files();
    let pty = NativePtySystem::default()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("terminal failed: {e}"))?;
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(64);
    let (in_tx, in_rx) = mpsc::channel::<String>(INPUT_QUEUE);
    let pumps =
        pump_io(&*pty.master, out_tx, in_rx).map_err(|e| format!("terminal failed: {e}"))?;
    let child = spawn(&*pty.slave, cwd).map_err(|e| format!("shell failed: {e}"))?;
    #[cfg(windows)]
    let job = match terminal_job(&*child) {
        Ok(job) => job,
        Err(e) => {
            let mut child = child;
            let _ = child.kill();
            return Err(format!("Could not contain shell process: {e}"));
        }
    };
    drop(pty.slave);
    let (out, _) = broadcast::channel(1024);
    let term = Arc::new(Term {
        cwd: cwd.to_path_buf(),
        input: Mutex::new(Some(in_tx)),
        master: Mutex::new(Some(pty.master)),
        screen: Mutex::new(Screen {
            ring: VecDeque::new(),
            ended: false,
            answered: false,
        }),
        out,
        stop: Notify::new(),
        finished: tokio::sync::watch::channel(false).0,
    });
    #[cfg(not(test))]
    {
        let mut live = completion_list().lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|done| !*done.borrow());
        live.push(term.finished.subscribe());
    }
    reg.insert(id.to_string(), term.clone());
    drop(reg);
    tokio::spawn(run(
        id.to_string(),
        term.clone(),
        ShellChild(child),
        out_rx,
        pumps,
        #[cfg(windows)]
        job,
    ));
    Ok(term)
}

/// How long a dropped [`ShellChild`] waits for its killed shell to be reaped.
const REAP_LIMIT: Duration = Duration::from_secs(2);

/// Fallback for a runtime that drops the terminal task before it reaches its
/// normal blocking cleanup. The guard owns the actual child, not a stale PID.
struct ShellChild(Box<dyn Child + Send + Sync>);

impl Drop for ShellChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.process_id() {
            // portable-pty calls setsid before exec. Jobs may have their own
            // process groups but still belong to this shell's session.
            let sid = sysinfo::Pid::from_u32(pid);
            let mut processes = sysinfo::System::new();
            processes.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::All,
                true,
                sysinfo::ProcessRefreshKind::nothing(),
            );
            for process in processes.processes().values() {
                if process.session_id() == Some(sid) {
                    process.kill();
                }
            }
        }
        if matches!(self.0.try_wait(), Ok(None)) && self.0.kill().is_ok() {
            // Never `wait()` without a limit. On macOS a killed session leader stays
            // in exit until its PTY output is read or the master closes, for as long
            // as anything holds the slave open. [`run`] closes the master first, but
            // a dropped task may still have it open here.
            let deadline = Instant::now() + REAP_LIMIT;
            while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Own the shell: keep its output, hand it to attached pages, clean up when it ends.
async fn run(
    id: String,
    term: Arc<Term>,
    mut child: ShellChild,
    mut out_rx: mpsc::Receiver<Vec<u8>>,
    #[cfg_attr(windows, allow(unused_mut))] mut pumps: JoinSet<()>,
    #[cfg(windows)] job: std::os::windows::io::OwnedHandle,
) {
    let keep = |bytes: &[u8]| {
        let mut screen = term.screen.lock().unwrap_or_else(|e| e.into_inner());
        push_ring(&mut screen.ring, bytes);
        let _ = term.out.send(Out::Data(Arc::from(bytes)));
    };
    {
        let exited = shell_exited(&mut *child.0);
        tokio::pin!(exited);
        loop {
            tokio::select! {
                bytes = out_rx.recv() => match bytes {
                    Some(b) => keep(&b),
                    None => break,
                },
                _ = &mut exited => break,
                _ = term.stop.notified() => break,
            }
        }
    }
    // Stop producers before draining the bounded queue.
    out_rx.close();
    for _ in 0..64 {
        let Ok(b) = out_rx.try_recv() else { break };
        keep(&b);
    }
    {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        if reg.get(&id).is_some_and(|t| Arc::ptr_eq(t, &term)) {
            reg.remove(&id);
        }
    }
    drop(out_rx);
    term.input.lock().unwrap_or_else(|e| e.into_inner()).take();
    // The pumps hold duplicates of the master, so wait until they are closed too.
    // Windows pumps block until the pseudoconsole closes and cannot be aborted.
    #[cfg(unix)]
    pumps.shutdown().await;
    drop(pumps);
    let master = term.master.lock().unwrap_or_else(|e| e.into_inner()).take();
    // Terminating a shell and closing a Windows pseudoconsole can block.
    let _ = tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        drop(job);
        // Nothing reads the PTY any more, and on macOS the shell cannot finish
        // exiting with unread output while the master is open.
        #[cfg(unix)]
        drop(master);
        drop(child);
        #[cfg(windows)]
        drop(master);
    })
    .await;
    {
        let mut screen = term.screen.lock().unwrap_or_else(|e| e.into_inner());
        screen.ended = true;
        let _ = term.out.send(Out::End);
    }
    term.finished.send_replace(true);
}

/// Close code for a page too slow to keep up: it attaches again and gets the
/// scrollback (`TerminalPanel.tsx` reconnects on it instead of showing "closed").
pub const LAGGED_CLOSE: u16 = 4000;
/// Close code when [`MAX_TERMINALS`] run already: the page says what to do about it.
const FULL_CLOSE: u16 = 4001;

/// Attach `socket` to terminal `id` (starting it in `cwd` when it is not running):
/// replay its scrollback, then stream until the page or the shell goes away. The
/// shell keeps running when only the page goes away.
pub async fn serve(mut socket: WebSocket, ticket: String) {
    let term = match tokio::task::spawn_blocking(move || attach(&ticket))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(t) => t,
        Err(e) => {
            let refusal = if e == FULL {
                Message::Close(Some(CloseFrame {
                    code: FULL_CLOSE,
                    reason: FULL.into(),
                }))
            } else {
                Message::Text(format!("\r\n[{e}]\r\n").into())
            };
            let _ = socket.send(refusal).await;
            return;
        }
    };
    // Snapshot and subscription under one lock: nothing is missed or sent twice.
    let ((replay, history), mut rx, ended) = {
        let screen = term.screen.lock().unwrap_or_else(|e| e.into_inner());
        (replay_of(&screen), term.out.subscribe(), screen.ended)
    };
    use futures_util::{SinkExt, StreamExt};
    let (mut sink, mut stream) = socket.split();
    if !replay.is_empty() {
        if history && sink.send(Message::Text(REPLAY_MARK.into())).await.is_err() {
            return;
        }
        if sink.send(Message::Binary(replay.into())).await.is_err() {
            return;
        }
    }
    if ended {
        let _ = sink
            .send(Message::Text("\r\n[process exited]\r\n".into()))
            .await;
        return;
    }
    let input_full = tokio::select! {
        exited = async {
            loop {
                match rx.recv().await {
                    Ok(Out::Data(b)) => {
                        if sink.send(Message::Binary(b.to_vec().into())).await.is_err() {
                            return false;
                        }
                    }
                    Ok(Out::End) | Err(broadcast::error::RecvError::Closed) => return true,
                    // Too slow to keep up: the page attaches again and gets the scrollback.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = sink
                            .send(Message::Close(Some(CloseFrame {
                                code: LAGGED_CLOSE,
                                reason: "lagged".into(),
                            })))
                            .await;
                        return false;
                    }
                }
            }
        } => {
            if exited {
                let _ = sink.send(Message::Text("\r\n[process exited]\r\n".into())).await;
            }
            false
        },
        full = async {
            while let Some(Ok(msg)) = stream.next().await {
                match msg {
                    Message::Text(text) => match serde_json::from_str::<In>(&text) {
                        Ok(In::In { d }) => {
                            if d.len() > MAX_INPUT_BYTES {
                                return true;
                            }
                            let input = term.input.lock().unwrap_or_else(|e| e.into_inner());
                            let Some(input) = input.as_ref() else { return false; };
                            match input.try_send(d) {
                                Ok(()) => {
                                    term.screen.lock().unwrap_or_else(|e| e.into_inner()).answered = true;
                                }
                                Err(mpsc::error::TrySendError::Full(_)) => return true,
                                Err(mpsc::error::TrySendError::Closed(_)) => return false,
                            }
                        }
                        Ok(In::Resize { cols, rows }) => {
                            if let Some(m) = term.master.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                                let _ = m.resize(PtySize {
                                    rows: rows.clamp(2, 500),
                                    cols: cols.clamp(2, 500),
                                    pixel_width: 0, pixel_height: 0,
                                });
                            }
                        }
                        Err(_) => {}
                    },
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            false
        } => full,
    };
    if input_full {
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            sink.send(Message::Text("\r\n[terminal input buffer full]\r\n".into())),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TICKET_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn a_fresh_ticket_works_even_when_many_are_unused() {
        let _guard = TICKET_TEST.lock().unwrap();
        let issued: Vec<_> = (0..MAX_TICKETS + 5)
            .map(|_| issue("term-a".into(), PathBuf::from("/tmp")))
            .collect();
        assert_eq!(
            redeem(issued.last().unwrap()),
            Some(issued.last().unwrap().clone())
        );
    }

    #[test]
    fn tickets_work_once() {
        let _guard = TICKET_TEST.lock().unwrap();
        let id = format!("term-test-{}", uuid::Uuid::new_v4().simple());
        let t = issue(id.clone(), PathBuf::from("/tmp"));
        assert_eq!(t.len(), 64);
        assert_eq!(redeem(&t), Some(t.clone()));
        assert_eq!(redeem(&t), None, "single use");
        assert_eq!(redeem("nope"), None);
        close(&id);
        assert!(
            attach(&t).is_err(),
            "closed tab cannot attach a reserved ticket"
        );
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

    /// An app started from the Finder or the Dock has no locale in its environment.
    #[cfg(unix)]
    #[test]
    fn a_terminal_without_a_locale_gets_a_utf8_one() {
        let locale = |set: &[(&str, &str)]| {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.env_clear();
            for (key, value) in set {
                cmd.env(key, value);
            }
            terminal_env(&mut cmd);
            ["LC_ALL", "LC_CTYPE", "LANG"]
                .map(|key| cmd.get_env(key).map(|v| v.to_str().unwrap().to_owned()))
        };
        let utf8 = Some("en_US.UTF-8".to_owned());
        assert_eq!(locale(&[]), [None, None, utf8.clone()]);
        assert_eq!(
            locale(&[("LC_ALL", ""), ("LANG", "")]),
            [Some(String::new()), None, utf8]
        );
        // Whatever the person set stays the only thing set.
        for (i, key) in ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().enumerate() {
            let mut expected = [None, None, None];
            expected[i] = Some("C".to_owned());
            assert_eq!(locale(&[(key, "C")]), expected);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn more_terminals_than_panes_can_run() {
        let _gate = crate::sessions::owned::test_gate::slot().await;
        let ids: Vec<_> = (0..=crate::settings::MAX_PANES)
            .map(|_| format!("term-test-{}", uuid::Uuid::new_v4().simple()))
            .collect();
        let opened: Vec<_> = ids
            .iter()
            .map(|id| {
                let mut cmd = CommandBuilder::new("/bin/cat");
                cmd.env_clear();
                open_native(id, &std::env::temp_dir(), cmd)
            })
            .collect();
        for id in &ids {
            close(id);
        }
        assert_eq!(opened, vec![Ok(()); ids.len()]);
        // There are descriptors for as many as may run.
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit only writes the struct it is given.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        assert!(limit.rlim_cur >= limit.rlim_max.min(1024));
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

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_the_terminal_ends_background_job_groups() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let dir = std::env::temp_dir().join(format!("seeagents-term-job-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let pair = NativePtySystem::default()
            .openpty(PtySize::default())
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.cwd(&dir);
        cmd.args([
            "-mc",
            "(trap '' HUP; touch ready; sleep 2; touch survived) & wait",
        ]);
        let child = ShellChild(pair.slave.spawn_command(cmd).unwrap());
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        drop(child);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!dir.join("survived").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// On macOS a killed session leader waits for its PTY output to drain, without
    /// limit while something still holds the slave open.
    #[cfg(unix)]
    #[test]
    fn dropping_the_shell_does_not_wait_for_unread_output() {
        let ready =
            std::env::temp_dir().join(format!("seeagents-term-unread-{}", uuid::Uuid::new_v4()));
        let pair = NativePtySystem::default()
            .openpty(PtySize::default())
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.cwd(std::env::temp_dir());
        cmd.args(["-c", "echo unread; : > \"$0\"; exec sleep 60"]);
        cmd.arg(&ready);
        let child = ShellChild(pair.slave.spawn_command(cmd).unwrap());
        let start = Instant::now();
        while !ready.exists() {
            assert!(start.elapsed() < Duration::from_secs(5), "shell started");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_file(ready).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(child);
            let _ = done_tx.send(());
        });
        // Both ends of the PTY stay open here, and nothing reads the master.
        done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(pair);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_ends_a_flooding_terminal_whose_tty_is_still_open() {
        let id = format!("term-test-{}", uuid::Uuid::new_v4().simple());
        let _gate = crate::sessions::owned::test_gate::slot().await;
        let tty_file =
            std::env::temp_dir().join(format!("seeagents-term-tty-{}", uuid::Uuid::new_v4()));
        let term = open_with_shell(&id, &std::env::temp_dir(), |slave, cwd| {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.env_clear();
            cmd.cwd(cwd);
            cmd.args(["-c", "tty > \"$0.tmp\"; mv \"$0.tmp\" \"$0\"; exec yes"]);
            cmd.arg(&tty_file);
            slave.spawn_command(cmd).map_err(|e| e.to_string())
        })
        .unwrap();
        let mut done = term.finished.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !tty_file.exists() || term.screen.lock().unwrap().ring.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        // Stands in for a descendant that left the shell's session but kept its tty.
        let tty = std::fs::read_to_string(&tty_file).unwrap();
        let slave = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOCTTY)
                .open(tty.trim())
                .unwrap()
        };
        std::fs::remove_file(tty_file).unwrap();
        assert!(close(&id));
        let ended = tokio::time::timeout(Duration::from_secs(10), done.wait_for(|v| *v))
            .await
            .is_ok();
        drop(slave);
        assert!(ended, "the terminal ends while its tty is still open");
    }

    #[test]
    fn scrollback_keeps_only_the_newest_bytes() {
        let mut ring = VecDeque::new();
        push_ring(&mut ring, &vec![b'a'; SCROLLBACK - 10]);
        push_ring(&mut ring, b"0123456789abcdef");
        assert_eq!(ring.len(), SCROLLBACK);
        assert_eq!(ring.back(), Some(&b'f'));
        push_ring(&mut ring, &vec![b'z'; SCROLLBACK + 5]);
        assert_eq!(ring.len(), SCROLLBACK);
        assert!(ring.iter().all(|&b| b == b'z'));
    }

    #[test]
    fn replayed_history_cannot_ask_the_page_for_replies() {
        let raw = b"\x1b[6nC:\\>\x1b[?25h\x1b[c\x1b[0c\x1b[>c\x1b[5n\x1b[?6n\x1b[?2004$p\x1b[1;1Hdir\x1b[0m\x1b[";
        assert_eq!(
            strip_queries(raw),
            b"C:\\>\x1b[?25h\x1b[1;1Hdir\x1b[0m\x1b[".to_vec(),
            "queries go; other sequences and a cut-off tail stay"
        );
        assert_eq!(
            strip_queries(b"plain \x1b]0;t\x07 text\x1b[2J"),
            b"plain \x1b]0;t\x07 text\x1b[2J".to_vec()
        );

        let mut screen = Screen {
            ring: VecDeque::new(),
            ended: false,
            answered: false,
        };
        push_ring(&mut screen.ring, b"\x1b[6n");
        assert_eq!(
            replay_of(&screen),
            (b"\x1b[6n".to_vec(), false),
            "the first page still answers ConPTY's startup query"
        );
        screen.answered = true;
        push_ring(&mut screen.ring, b"C:\\>");
        assert_eq!(replay_of(&screen), (b"C:\\>".to_vec(), true));
    }

    #[test]
    fn ids_and_folders_are_checked() {
        assert!(valid_id("term-abc_1"));
        assert!(!valid_id(""));
        assert!(!valid_id("../x"));
        assert!(!valid_id(&"a".repeat(201)));
        assert_ne!(
            session_term_id("claude", "a/b c"),
            session_term_id("claude", "a_b_c")
        );
        assert!(valid_id(&session_term_id("codex", &"x".repeat(300))));
        let tmp = std::env::temp_dir();
        let dir = checked_dir(tmp.to_str().unwrap()).unwrap();
        assert!(
            !dir.to_string_lossy().starts_with(r"\\?\"),
            "no verbatim prefix for the shell: {}",
            dir.display()
        );
        // The board and the transcript fallback can spell one folder differently; a
        // session terminal must get the same folder either way or its running shell
        // is refused as "terminal folder changed".
        let spellings = [
            format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR),
            dir.join(".").display().to_string(),
            #[cfg(windows)]
            format!(r"\\?\{}", dir.display()),
            #[cfg(windows)]
            dir.display().to_string().to_uppercase(),
            #[cfg(windows)]
            dir.display().to_string().replace('\\', "/"),
        ];
        for spelling in spellings {
            assert_eq!(checked_dir(&spelling).as_ref(), Some(&dir), "{spelling}");
        }
        assert!(checked_dir("relative/path").is_none());
        assert!(checked_dir("/definitely/not/here/seeagents").is_none());
        let file = tmp.join(format!("seeagents-term-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "x").unwrap();
        assert!(
            checked_dir(file.to_str().unwrap()).is_none(),
            "a file is not a folder"
        );
        std::fs::remove_file(file).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_session_shell_is_attached_again_after_its_session_moved() {
        let _gate = crate::sessions::owned::test_gate::slot().await;
        let session = uuid::Uuid::new_v4().to_string();
        let id = session_term_id("claude", &session);
        let (first, moved) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let first_dir = checked_dir(first.path().to_str().unwrap()).unwrap();
        let shell = |slave: &dyn SlavePty, cwd: &Path| {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.arg("-i");
            cmd.env_clear();
            cmd.cwd(cwd);
            slave.spawn_command(cmd).map_err(|e| e.to_string())
        };
        let term = open_with_shell(&id, &first_dir, shell).unwrap();
        let moved_to = moved.path().to_str().unwrap().to_owned();
        let attached = |cwd: &str| {
            let _guard = TICKET_TEST.lock().unwrap();
            let (ticket, _) = session_ticket("claude", &session, cwd).unwrap();
            attach(&redeem(&ticket).unwrap())
        };
        let again = attached(&moved_to).map(|again| Arc::ptr_eq(&term, &again));
        assert_eq!(again, Ok(true));
        // The folder the session is in now can be gone while its shell works on.
        drop(moved);
        let again = attached(&moved_to).map(|again| Arc::ptr_eq(&term, &again));
        assert_eq!(again, Ok(true));
        // A live shell is still not handed out for another folder.
        assert!(open(&id, Path::new("/")).is_err());
        assert!(close(&id));
        assert!(session_ticket("claude", &session, &moved_to).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_outlives_its_page_and_ends_on_close() {
        let id = format!("term-test-{}", uuid::Uuid::new_v4().simple());
        let _gate = crate::sessions::owned::test_gate::slot().await;
        let fake_shell = |slave: &dyn SlavePty, cwd: &Path| {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.arg("-i");
            cmd.env_clear();
            cmd.cwd(cwd);
            slave.spawn_command(cmd).map_err(|e| e.to_string())
        };
        let term = open_with_shell(&id, &std::env::temp_dir(), fake_shell).unwrap();
        let again = open(&id, &std::env::temp_dir()).unwrap();
        assert!(open(&id, Path::new("/")).is_err());
        assert!(
            Arc::ptr_eq(&term, &again),
            "the same id attaches to the same shell"
        );
        term.input
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .try_send("echo seeagents-$((40+2))\r".into())
            .unwrap();
        let mut seen = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let screen = term.screen.lock().unwrap();
            let text = String::from_utf8_lossy(&screen.ring.iter().copied().collect::<Vec<u8>>())
                .into_owned();
            if text.contains("seeagents-42") {
                seen = true;
                break;
            }
        }
        assert!(seen, "output is kept for the next page");
        assert!(open_ids().contains(&id));
        let mut rx = term.out.subscribe();
        assert!(close(&id));
        assert!(!close(&id));
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(Out::End) | Err(broadcast::error::RecvError::Closed) = rx.recv().await {
                    return;
                }
            }
        })
        .await;
        assert!(ended.is_ok());
        assert!(term.screen.lock().unwrap().ended);
        let mut done = term.finished.subscribe();
        tokio::time::timeout(Duration::from_secs(5), done.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        assert!(!open_ids().contains(&id));
        let reopened = open_with_shell(&id, &std::env::temp_dir(), fake_shell).unwrap();
        assert!(!Arc::ptr_eq(&term, &reopened));
        let mut rx = reopened.out.subscribe();
        reopened
            .input
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .try_send("exit\r".into())
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(rx.recv().await, Ok(Out::End)) {}
        })
        .await
        .unwrap();
        assert!(!open_ids().contains(&id));
    }
}
