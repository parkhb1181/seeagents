//! Full-text index of past conversations: SQLite FTS5 in `<data dir>/search.db`.
//!
//! What is indexed: the text people and agents wrote in Claude Code
//! (`~/.claude/projects`), Codex (`~/.codex/sessions`) and Antigravity
//! (`~/.gemini/antigravity`, `~/.gemini/antigravity-cli`) transcripts. Tool payloads,
//! injected instructions and attachments are left out, as in the scan it replaces.
//!
//! How: one background job (started with the server) walks the transcripts at low
//! priority. A file whose size and modification time are unchanged is skipped; a file
//! that changed is read again, replacing its old rows atomically. Until the first
//! pass has finished once, `GET /api/search` falls back to the time-boxed scan in
//! `library.rs`.
//!
//! The index holds message text as written, in a file only this user can read (0600,
//! like the transcripts it comes from). Snippets and titles are redacted when they
//! leave, following `privacy.redactSecrets` at that moment.

use crate::board::{
    Roots,
    antigravity::{self, IndexEntry},
    history::{files_in_root_order, light},
    redact::{redact, summary},
    tokens::LogKind,
    transcript::{CappedLine, MessageKeys, message_key, read_line_capped},
};
use crate::library::{LINE_CAP, SearchHit, SearchPage, message_texts, provider_name, snippet_of};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use rusqlite::functions::FunctionFlags;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, params, params_from_iter, types::Value as SqlValue,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const FILE_NAME: &str = "search.db";
/// Bumped when the layout or what is indexed changes: the index is then rebuilt.
const SCHEMA_VERSION: i64 = 9;
/// Pause after each transcript read, so a first pass over gigabytes of history never
/// competes with the app for the disk or a core.
const FILE_PAUSE: Duration = Duration::from_millis(2);
/// And after every this many bytes read.
const BYTES_PER_PAUSE: u64 = 8 * 1024 * 1024;
const BYTE_PAUSE: Duration = Duration::from_millis(15);

static PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
/// One full pass has finished (in this run or an earlier one): searches use the index.
static READY: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
/// A pass is due or running.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The server is shutting down: a pass in progress stops between files.
static STOP: AtomicBool = AtomicBool::new(false);
/// One pass at a time.
static WRITER: Mutex<()> = Mutex::new(());
static READERS: std::sync::RwLock<()> = std::sync::RwLock::new(());
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Where the index lives. Called when the server starts; nothing is read until the
/// background job runs.
pub fn init(data_dir: &Path, background: bool) {
    if let Ok(mut path) = PATH.lock() {
        *path = Some(data_dir.join(FILE_NAME));
    }
    READY.store(false, Ordering::Relaxed);
    RUNNING.store(false, Ordering::Relaxed);
    STOP.store(!background, Ordering::Relaxed);
    FAILED.store(false, Ordering::Relaxed);
    // An index finished by an earlier run is usable at once (and brought up to date
    // by the first pass).
    if let Some(conn) = open_read(&data_dir.join(FILE_NAME))
        && meta(&conn, "complete").as_deref() == Some("1")
        && conn
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .ok()
            == Some(SCHEMA_VERSION)
    {
        READY.store(true, Ordering::Relaxed);
    }
}

/// The index can be built or refreshed.
pub fn building() -> bool {
    current_path().is_some()
        && !STOP.load(Ordering::Relaxed)
        && !FAILED.load(Ordering::Relaxed)
        && (RUNNING.load(Ordering::Relaxed) || !READY.load(Ordering::Relaxed))
}

fn current_path() -> Option<PathBuf> {
    PATH.lock().ok().and_then(|p| p.clone())
}

struct StopOnDrop;
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        STOP.store(true, Ordering::Relaxed);
    }
}

/// The background job: a first pass shortly after start, then one a minute (or a few
/// seconds after a search asks for fresher results). Aborting the task stops a pass in
/// progress between two files.
pub fn spawn(lease: std::sync::Arc<crate::server::DataDirLease>) -> tokio::task::JoinHandle<()> {
    RUNNING.store(true, Ordering::Relaxed); // The startup pass is already scheduled.
    tokio::spawn(async move {
        let _stop = StopOnDrop;
        // Let the board, quotas and the window load first.
        tokio::time::sleep(Duration::from_secs(8)).await;
        loop {
            let settings = crate::settings::current();
            let roots = Roots::from_settings(&settings);
            let writer = std::sync::Arc::clone(&lease);
            let pass = tokio::task::spawn_blocking(move || {
                let _lease = writer;
                run_pass(&roots)
            })
            .await;
            match pass {
                Ok(Ok(stats)) if stats.read > 0 || stats.removed > 0 => {
                    tracing::info!(
                        read = stats.read,
                        removed = stats.removed,
                        "search index updated"
                    );
                }
                Ok(Err(error)) => tracing::warn!(%error, "search index pass failed"),
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(55)) => {}
                _ = WAKE.notified() => {}
            }
        }
    })
}

// ── storage ──────────────────────────────────────────────────────────────────

/// Create the file owner-only before SQLite opens it (its WAL and shared-memory
/// files take the same permissions).
fn create_private(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(windows)]
        crate::security::restrict_windows_acl(path, false)?;
        return Ok(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    #[cfg(windows)]
    crate::security::restrict_windows_acl(path, false)?;
    Ok(())
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS files(
    fid INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    skey TEXT NOT NULL,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS files_session ON files(skey) WHERE skey != '';
CREATE TABLE IF NOT EXISTS sessions(
    skey TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    id TEXT NOT NULL,
    title TEXT NOT NULL,
    cwd TEXT NOT NULL,
    cwd_folded TEXT NOT NULL,
    updated INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_updated ON sessions(updated);
CREATE TABLE IF NOT EXISTS rows(
    rid INTEGER PRIMARY KEY,
    fid INTEGER NOT NULL,
    skey TEXT NOT NULL,
    role INTEGER NOT NULL,
    folded TEXT,
    message TEXT
);
CREATE INDEX IF NOT EXISTS rows_fid ON rows(fid);
CREATE VIRTUAL TABLE IF NOT EXISTS msgs USING fts5(text, tokenize = 'trigram');
";

fn open_write(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    create_private(path).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        conn.execute_batch(
            "DROP TABLE IF EXISTS msgs; DROP TABLE IF EXISTS rows; DROP TABLE IF EXISTS files;
             DROP TABLE IF EXISTS sessions; DROP TABLE IF EXISTS meta;",
        )?;
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    } else {
        conn.execute_batch(SCHEMA)?;
    }
    Ok(conn)
}

fn open_read(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_secs(2));
    Some(conn)
}

fn meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT v FROM meta WHERE k = ?1", [key], |r| r.get(0))
        .ok()
}

fn millis(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn nanos(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn from_millis(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

// ── indexing ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Claude,
    Codex,
    Antigravity,
}

impl Source {
    fn provider(self) -> &'static str {
        match self {
            Source::Claude => provider_name(LogKind::Claude),
            Source::Codex => provider_name(LogKind::Codex),
            Source::Antigravity => antigravity::PROVIDER,
        }
    }
}

/// A transcript on disk, before it is read.
struct Candidate {
    source: Source,
    path: PathBuf,
    modified: SystemTime,
    /// Antigravity: what the conversation database knows.
    agy: Option<IndexEntry>,
}

fn candidates(roots: &Roots, stop: &dyn Fn() -> bool) -> Vec<Candidate> {
    let mut out = Vec::new();
    for (kind, path, modified) in files_in_root_order(roots, stop) {
        if stop() {
            return Vec::new();
        }
        out.push(Candidate {
            source: match kind {
                LogKind::Claude => Source::Claude,
                LogKind::Codex => Source::Codex,
            },
            path,
            modified,
            agy: None,
        });
    }
    for root in &roots.antigravity {
        if stop() {
            return Vec::new();
        }
        for entry in antigravity::index_entries(root, stop) {
            if stop() {
                return Vec::new();
            }
            out.push(Candidate {
                source: Source::Antigravity,
                path: entry.transcript.clone(),
                modified: entry.written,
                agy: Some(entry),
            });
        }
    }
    // Most recent first, preserving root order for ties. Incremental ordering
    // allows cancellation between entries instead of waiting on one large sort.
    let mut ordered = BTreeMap::new();
    for (index, candidate) in out.into_iter().enumerate() {
        if stop() {
            return Vec::new();
        }
        ordered.insert((std::cmp::Reverse(candidate.modified), index), candidate);
    }
    let mut ids = HashSet::new();
    let mut result = Vec::with_capacity(ordered.len());
    for candidate in ordered.into_values() {
        if stop() {
            return Vec::new();
        }
        if candidate
            .agy
            .as_ref()
            .is_none_or(|entry| ids.insert(entry.id.clone()))
        {
            result.push(candidate);
        }
    }
    result
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PassStats {
    /// New or changed transcripts read.
    pub read: usize,
    /// Transcripts that no longer exist (or whose agent was turned off), dropped.
    pub removed: usize,
}

/// One pass over every transcript. Returns early, unfinished, when the server stops.
pub fn run_pass(roots: &Roots) -> rusqlite::Result<PassStats> {
    let Some(path) = current_path() else {
        return Ok(PassStats::default());
    };
    let _one = WRITER.lock().unwrap_or_else(|p| p.into_inner());
    RUNNING.store(true, Ordering::Relaxed);
    let build = || {
        let mut conn = open_write(&path)?;
        let stats = index_into(&mut conn, roots, &|| STOP.load(Ordering::Relaxed), true)?;
        if !STOP.load(Ordering::Relaxed) {
            READY.store(true, Ordering::Relaxed);
        }
        Ok(stats)
    };
    let mut result = build();
    if result.as_ref().is_err_and(corrupt_index) {
        READY.store(false, Ordering::Relaxed);
        // No reader may retain an old WAL connection while the derived index is reset.
        let reset = {
            let _exclusive = READERS.write().unwrap_or_else(|e| e.into_inner());
            reset_index(&path)
        };
        result = reset.and_then(|_| build());
    }
    FAILED.store(result.is_err(), Ordering::Relaxed);
    if result.is_err() {
        READY.store(false, Ordering::Relaxed);
    }
    RUNNING.store(false, Ordering::Relaxed);
    result
}

fn corrupt_index(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(e, _) if matches!(e.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
}

fn reset_index(path: &Path) -> rusqlite::Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        let mut file = path.as_os_str().to_os_string();
        file.push(suffix);
        if let Err(e) = std::fs::remove_file(file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(e)));
        }
    }
    Ok(())
}

struct Known {
    fid: i64,
    skey: String,
    size: i64,
    mtime: i64,
}

/// What a transcript says about its session, from the light read of its head.
struct Header {
    skey: String,
    provider: &'static str,
    id: String,
    title: String,
    cwd: String,
    updated: SystemTime,
}

fn header_of(roots: &Roots, c: &Candidate) -> Option<Header> {
    match (&c.agy, c.source) {
        (Some(entry), _) => Some(Header {
            skey: format!("{}:{}", antigravity::PROVIDER, entry.id),
            provider: antigravity::PROVIDER,
            id: entry.id.clone(),
            title: if entry.title.is_empty() {
                antigravity::switched_title(&entry.transcript).unwrap_or_default()
            } else {
                entry.title.clone()
            },
            cwd: antigravity::index_cwd(entry)?,
            updated: entry.updated,
        }),
        (None, Source::Antigravity) => None,
        (None, source) => {
            let kind = if source == Source::Claude {
                LogKind::Claude
            } else {
                LogKind::Codex
            };
            let info = light(roots, kind, &c.path)?;
            if info.subagent {
                return None;
            }
            Some(Header {
                skey: format!("{}:{}", source.provider(), info.id),
                provider: source.provider(),
                id: info.id,
                title: info.title,
                cwd: info.cwd,
                updated: c.modified,
            })
        }
    }
}

/// Messages in one transcript record: (role, text). Role 0 = person, 1 = agent.
fn record_messages(source: Source, record: &Value) -> Vec<(u8, String)> {
    let keep = |role: &str, text: &str| -> Option<(u8, String)> {
        let text = if role == "user" {
            crate::library::typed_text(text)?
        } else {
            text.trim().to_owned()
        };
        if text.trim().is_empty() {
            return None;
        }
        Some((u8::from(role != "user"), text))
    };
    match source {
        Source::Antigravity => {
            let content = record.get("content").and_then(Value::as_str).unwrap_or("");
            match record.get("type").and_then(Value::as_str) {
                Some("USER_INPUT")
                    if record.get("source").and_then(Value::as_str) == Some("USER_EXPLICIT") =>
                {
                    keep("user", content).into_iter().collect()
                }
                Some("PLANNER_RESPONSE") => keep("assistant", content).into_iter().collect(),
                _ => Vec::new(),
            }
        }
        _ => message_texts(record)
            .into_iter()
            .map(|(role, text)| (u8::from(role != "user"), text))
            .collect(),
    }
}

/// A cheap look at the raw line before parsing it: only message records matter.
fn may_hold_message(line: &str) -> bool {
    line.contains("\"user\"")
        || line.contains("\"assistant\"")
        || line.contains("\"queued_command\"")
        || line.contains("USER_INPUT")
        || line.contains("PLANNER_RESPONSE")
}

/// Stream valid records from the snapshot length. A failed or interrupted read
/// returns false so its transaction can roll back without losing the previous index.
fn read_messages(
    source: Source,
    path: &Path,
    end: u64,
    stop: &dyn Fn() -> bool,
    mut emit: impl FnMut(u8, &str, Option<String>) -> rusqlite::Result<()>,
) -> rusqlite::Result<bool> {
    let Ok(file) = File::open(path) else {
        return Ok(false);
    };
    let mut reader = BufReader::with_capacity(256 * 1024, file.take(end));
    let mut since_pause = 0u64;
    let mut line = Vec::new();
    let mut next = 0u64;
    let mut keys = MessageKeys::default();
    loop {
        if stop() {
            return Ok(false);
        }
        let n = match read_line_capped(&mut reader, &mut line, LINE_CAP) {
            Ok(Some(CappedLine::Complete(n) | CappedLine::Oversized(n))) => n,
            // A closed transcript may end in valid JSON without a newline.
            // An interrupted JSON record will fail decoding and be retried on change.
            Ok(Some(CappedLine::Partial { read, over: false })) => read,
            Ok(None | Some(CappedLine::Partial { over: true, .. })) => return Ok(true),
            Err(_) => return Ok(false),
        };
        let offset = next;
        next += n as u64;
        since_pause += n as u64;
        if since_pause >= BYTES_PER_PAUSE {
            since_pause = 0;
            std::thread::sleep(BYTE_PAUSE);
        }
        if n > LINE_CAP {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        if !may_hold_message(text) && !(source == Source::Codex && MessageKeys::wants(text)) {
            keys.skip(text);
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        let at = keys.see(offset, &record);
        for (role, text) in record_messages(source, &record) {
            let key = message_key(at, &record, if role == 0 { "user" } else { "assistant" });
            emit(role, &text, key)?;
        }
    }
}

fn drop_file_rows(tx: &rusqlite::Transaction<'_>, fid: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM msgs WHERE rowid IN (SELECT rid FROM rows WHERE fid = ?1)",
        [fid],
    )?;
    tx.execute("DELETE FROM rows WHERE fid = ?1", [fid])?;
    Ok(())
}

/// Bring the index in line with the transcripts under `roots`, pruning files
/// no longer present only after a pass that saw every file.
fn index_into(
    conn: &mut Connection,
    roots: &Roots,
    stop: &dyn Fn() -> bool,
    pause: bool,
) -> rusqlite::Result<PassStats> {
    let root_key = roots_key(roots);
    if meta(conn, "roots").as_deref() != Some(root_key.as_str()) {
        // Do not serve entries from the old configuration during the transition.
        conn.execute("DELETE FROM meta WHERE k = 'roots'", [])?;
    }
    let mut stats = PassStats::default();
    let mut known: HashMap<String, Known> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT fid, path, skey, size, mtime FROM files")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                Known {
                    fid: r.get(0)?,
                    skey: r.get(2)?,
                    size: r.get(3)?,
                    mtime: r.get(4)?,
                },
            ))
        })?;
        for row in rows.flatten() {
            if stop() {
                return Ok(stats);
            }
            known.insert(row.0, row.1);
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut session_keys = HashSet::new();
    let mut finished = true;
    let mut agy_updates = Vec::new();
    for c in candidates(roots, stop) {
        if stop() {
            finished = false;
            break;
        }
        let key = c.path.to_string_lossy().into_owned();
        let Ok(meta) = std::fs::metadata(&c.path) else {
            seen.insert(key);
            continue;
        };
        let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        let mtime = nanos(meta.modified().unwrap_or(c.modified));
        let old = known.get(&key);
        if let Some(old) = old
            && old.size == size
            && old.mtime == mtime
            && !c
                .agy
                .as_ref()
                .is_some_and(|entry| entry.has_summary && old.skey.is_empty())
        {
            if !old.skey.is_empty() && !session_keys.insert(old.skey.clone()) {
                continue;
            }
            seen.insert(key);
            // The database row may still move (title, activity) without the file.
            if let Some(entry) = &c.agy
                && !old.skey.is_empty()
            {
                agy_updates.push((
                    old.skey.clone(),
                    entry.title.clone(),
                    // The inferred folder was stored when the file was indexed.
                    // Don't rescan unchanged logs merely to refresh the metadata.
                    if entry.cwd.is_empty() {
                        antigravity::owned_cwd(&entry.id).unwrap_or_default()
                    } else {
                        entry.cwd.clone()
                    },
                    millis(entry.updated),
                ));
            }
            continue;
        }
        let header = header_of(roots, &c);
        let skey = header.as_ref().map(|h| h.skey.clone()).unwrap_or_default();
        if !skey.is_empty() && session_keys.contains(&skey) {
            continue;
        }
        seen.insert(key.clone());
        // A file may have been rewritten, not just appended to. Replace its rows.
        let tx = conn.transaction()?;
        // Transfer ownership in the same transaction as the new messages, so readers
        // cannot observe both copies even if the indexing pass stops halfway.
        let displaced = tx
            .query_row(
                "SELECT fid, path FROM files WHERE skey != '' AND skey = ?1 AND path != ?2",
                params![skey, key],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((fid, _)) = &displaced {
            drop_file_rows(&tx, *fid)?;
            tx.execute("DELETE FROM files WHERE fid = ?1", [fid])?;
        }
        let fid = match old {
            Some(o) => {
                drop_file_rows(&tx, o.fid)?;
                tx.execute(
                    "UPDATE files SET skey = ?2, size = ?3, mtime = ?4 WHERE fid = ?1",
                    params![o.fid, skey, size, mtime],
                )?;
                o.fid
            }
            None => {
                tx.execute(
                    "INSERT INTO files(path, skey, size, mtime) VALUES (?1, ?2, ?3, ?4)",
                    params![key, skey, size, mtime],
                )?;
                tx.last_insert_rowid()
            }
        };
        if let Some(h) = &header {
            // Stream into this transaction, retaining only the first request for a
            // fallback title instead of accumulating all messages of a large session.
            let mut fallback = String::new();
            let complete = {
                let mut row = tx.prepare_cached(
                    "INSERT INTO rows(fid, skey, role, folded, message) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                let mut msg = tx.prepare_cached("INSERT INTO msgs(rowid, text) VALUES (?1, ?2)")?;
                read_messages(c.source, &c.path, meta.len(), stop, |role, text, key| {
                    if role == 0 && fallback.is_empty() && h.title.is_empty() {
                        fallback = crate::board::plain_request(&crate::board::redact::redact(text));
                    }
                    let folded = (!text.is_ascii())
                        .then(|| text.to_lowercase())
                        .filter(|s| *s != text.to_ascii_lowercase());
                    row.execute(params![fid, h.skey, role, folded, key])?;
                    msg.execute(params![tx.last_insert_rowid(), text])?;
                    Ok(())
                })?
            };
            if !complete {
                if stop() {
                    finished = false;
                    break;
                }
                continue;
            }
            let title = if h.title.is_empty() {
                fallback
            } else {
                h.title.clone()
            };
            tx.execute(
                "INSERT INTO sessions(skey, provider, id, title, cwd, updated, cwd_folded)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?8)
                 ON CONFLICT(skey) DO UPDATE SET
                    title = CASE WHEN excluded.title = '' OR (excluded.provider = 'antigravity' AND ?7 AND title != '') THEN title ELSE excluded.title END,
                    cwd = CASE WHEN excluded.cwd = '' THEN cwd ELSE excluded.cwd END,
                    cwd_folded = CASE WHEN excluded.cwd = '' THEN cwd_folded ELSE excluded.cwd_folded END,
                    updated = excluded.updated",
                params![h.skey, h.provider, h.id, title, h.cwd, millis(h.updated), h.title.is_empty(), h.cwd.to_lowercase()],
            )?;
        }
        tx.commit()?;
        if !skey.is_empty() {
            session_keys.insert(skey);
        }
        if let Some((_, path)) = displaced {
            known.remove(&path);
            stats.removed += 1;
        }
        stats.read += 1;
        if pause {
            std::thread::sleep(FILE_PAUSE);
        }
    }
    if finished && !stop() {
        let gone: Vec<(String, i64)> = known
            .iter()
            .filter(|(path, _)| !seen.contains(*path))
            .map(|(path, k)| (path.clone(), k.fid))
            .collect();
        let tx = conn.transaction()?;
        for (skey, title, cwd, updated) in agy_updates {
            tx.execute(
                "UPDATE sessions SET title = CASE WHEN ?2 = '' THEN title ELSE ?2 END,
                 cwd = CASE WHEN ?3 = '' THEN cwd ELSE ?3 END,
                 cwd_folded = CASE WHEN ?3 = '' THEN cwd_folded ELSE ?5 END,
                 updated = MAX(updated, ?4) WHERE skey = ?1
                 AND (updated < ?4 OR (?2 != '' AND title != ?2) OR (?3 != '' AND cwd != ?3))",
                params![skey, title, cwd, updated, cwd.to_lowercase()],
            )?;
        }
        for (_, fid) in &gone {
            drop_file_rows(&tx, *fid)?;
            tx.execute("DELETE FROM files WHERE fid = ?1", [fid])?;
        }
        tx.execute(
            "DELETE FROM sessions WHERE skey NOT IN (SELECT skey FROM files)",
            [],
        )?;
        tx.execute(
            "INSERT INTO meta(k, v) VALUES ('complete', '1')
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [],
        )?;
        tx.execute(
            "INSERT INTO meta(k, v) VALUES ('roots', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [root_key],
        )?;
        tx.execute(
            "INSERT INTO meta(k, v) VALUES ('indexed_at', ?1)
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            [chrono::Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        stats.removed += gone.len();
    }
    Ok(stats)
}

// ── query ────────────────────────────────────────────────────────────────────

/// The form names are compared in: lower case, and composed, so a decomposed Hangul folder
/// name (macOS) is found by typing it. Only for comparing; nothing is stored or opened so.
pub(crate) fn comparable(text: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(&text.to_lowercase())
        .into_owned()
}

/// `provider:`, `project:` and `date:` terms of a query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub provider: Option<&'static str>,
    /// Matched against the working folder, both as [`comparable`] has them.
    pub project: Option<String>,
    /// Milliseconds since the epoch: `from <= updated < to`.
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        *self == Filters::default()
    }

    pub fn provider_ok(&self, provider: &str) -> bool {
        self.provider.is_none_or(|p| p == provider)
    }

    pub fn project_ok(&self, cwd: &str) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| comparable(cwd).contains(p.as_str()))
    }

    pub fn time_ok(&self, t: SystemTime) -> bool {
        let ms = millis(t);
        self.from.is_none_or(|f| ms >= f) && self.to.is_none_or(|e| ms < e)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Lower-cased words every matching message contains.
    pub words: Vec<String>,
    pub filters: Filters,
}

fn provider_alias(v: &str) -> Option<&'static str> {
    match v.to_lowercase().as_str() {
        "claude" | "cc" => Some("claude"),
        "codex" | "openai" => Some("codex"),
        "antigravity" | "agy" | "gemini" => Some("antigravity"),
        _ => None,
    }
}

fn local_start(day: NaiveDate) -> Option<i64> {
    let at = day.and_hms_opt(0, 0, 0)?;
    let local = Local.from_local_datetime(&at).earliest()?;
    Some(local.timestamp_millis())
}

/// `2026-11-02` (that day) or `2026-11` (that month): its first and next-after days.
fn day_or_month(raw: &str) -> Option<(NaiveDate, NaiveDate)> {
    if let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some((day, day.succ_opt()?));
    }
    let first = NaiveDate::parse_from_str(&format!("{raw}-01"), "%Y-%m-%d").ok()?;
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)?
    };
    Some((first, next))
}

/// `date:` values: `today`, `yesterday`, `7d`, `2w`, `2026-11-02`, `2026-11`, and
/// ranges `A..B`, `A..`, `..B` of days or months (both ends included).
fn date_range(raw: &str, now: DateTime<Local>) -> Option<(Option<i64>, Option<i64>)> {
    let raw = raw.trim().to_lowercase();
    let today = now.date_naive();
    match raw.as_str() {
        "today" => return Some((local_start(today), local_start(today.succ_opt()?))),
        "yesterday" => return Some((local_start(today.pred_opt()?), local_start(today))),
        _ => {}
    }
    if let Some((n, unit)) = raw
        .strip_suffix('d')
        .map(|n| (n, 1))
        .or_else(|| raw.strip_suffix('w').map(|n| (n, 7)))
        && let Ok(n) = n.parse::<i64>()
        && (1..=3650).contains(&n)
    {
        let since = now - chrono::Duration::days(n * unit);
        return Some((Some(since.timestamp_millis()), None));
    }
    if let Some((a, b)) = raw.split_once("..") {
        let from = if a.is_empty() {
            None
        } else {
            Some(local_start(day_or_month(a)?.0)?)
        };
        let to = if b.is_empty() {
            None
        } else {
            Some(local_start(day_or_month(b)?.1)?)
        };
        if from.is_none() && to.is_none() {
            return None;
        }
        return Some((from, to));
    }
    let (first, next) = day_or_month(&raw)?;
    Some((local_start(first), local_start(next)))
}

/// Split a query into words and filters. A filter term that cannot be read is kept
/// as a word, so nothing typed is silently dropped.
pub fn parse_query(query: &str, now: DateTime<Local>) -> ParsedQuery {
    let mut out = ParsedQuery::default();
    let clean = query.replace('\0', "");
    for term in clean.split_whitespace() {
        let lower = term.to_lowercase();
        let filter = lower.split_once(':').and_then(|(k, v)| {
            if v.is_empty() {
                return None;
            }
            match k {
                "provider" | "agent" => provider_alias(v).map(|p| {
                    out.filters.provider = Some(p);
                }),
                "project" | "folder" | "repo" => {
                    out.filters.project = Some(comparable(v));
                    Some(())
                }
                "date" | "when" => date_range(v, now).map(|(from, to)| {
                    out.filters.from = from;
                    out.filters.to = to;
                }),
                _ => None,
            }
        });
        if filter.is_none() {
            out.words.push(lower);
        }
    }
    out
}

/// `"word"` for an FTS5 query (quotes inside doubled).
fn fts_phrase(word: &str) -> String {
    format!("\"{}\"", word.replace('"', "\"\""))
}

fn like_pattern(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn roots_key(roots: &Roots) -> String {
    serde_json::to_string(&(
        &roots.claude_projects,
        &roots.extra_claude_projects,
        &roots.codex_sessions,
        &roots.extra_codex_sessions,
        &roots.antigravity,
    ))
    .unwrap_or_default()
}

fn enabled_providers(roots: &Roots) -> Vec<&'static str> {
    let mut out = Vec::new();
    if roots.claude_projects.is_some() || !roots.extra_claude_projects.is_empty() {
        out.push("claude");
    }
    if roots.codex_sessions.is_some() || !roots.extra_codex_sessions.is_empty() {
        out.push("codex");
    }
    if !roots.antigravity.is_empty() {
        out.push("antigravity");
    }
    out
}

fn static_provider(p: &str) -> &'static str {
    match p {
        "codex" => "codex",
        "antigravity" => "antigravity",
        _ => "claude",
    }
}

fn rfc3339(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from(from_millis(ms)).to_rfc3339()
}

/// Search the index. `None` while it is not built yet (the caller scans instead).
pub fn search(roots: &Roots, query: &str, limit: usize, refresh: bool) -> Option<SearchPage> {
    let _reader = READERS.read().ok()?;
    if !READY.load(Ordering::Relaxed) {
        return None;
    }
    // Sample before opening the snapshot: a pass can finish during the query.
    let pending = RUNNING.load(Ordering::Relaxed);
    let refresh = refresh && !STOP.load(Ordering::Relaxed);
    let mut conn = open_read(&current_path()?)?;
    // All rows and snippets come from the same WAL snapshot during a writer pass.
    let tx = conn.transaction().ok()?;
    if meta(&tx, "roots").as_deref() != Some(roots_key(roots).as_str()) {
        READY.store(false, Ordering::Relaxed);
        if refresh {
            WAKE.notify_one();
        }
        return None;
    }
    let mut page = search_in(&tx, roots, query, limit, Local::now()).ok()?;
    tx.commit().ok()?;
    if refresh && !pending && !RUNNING.swap(true, Ordering::Relaxed) {
        WAKE.notify_one();
    }
    page.indexing = pending || refresh;
    Some(page)
}

fn search_in(
    conn: &Connection,
    roots: &Roots,
    query: &str,
    limit: usize,
    now: DateTime<Local>,
) -> rusqlite::Result<SearchPage> {
    let empty = SearchPage {
        hits: Vec::new(),
        partial: false,
        more: false,
        indexing: false,
    };
    let parsed = parse_query(query, now);
    let limit = limit.clamp(1, 100);
    let words = &parsed.words;
    let filters = &parsed.filters;
    if (words.is_empty() && filters.is_empty()) || query.trim().chars().count() < 2 {
        return Ok(empty);
    }
    let providers = enabled_providers(roots);
    if providers.is_empty() {
        return Ok(empty);
    }
    let mut args: Vec<SqlValue> = Vec::new();
    let mut session_where: Vec<String> = Vec::new();
    let marks = vec!["?"; providers.len()].join(", ");
    session_where.push(format!("s.provider IN ({marks})"));
    args.extend(providers.iter().map(|p| SqlValue::Text((*p).to_owned())));
    if let Some(p) = filters.provider {
        session_where.push("s.provider = ?".into());
        args.push(SqlValue::Text(p.to_owned()));
    }
    if let Some(project) = &filters.project {
        conn.create_scalar_function(
            "comparable",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(comparable(ctx.get_raw(0).as_str()?)),
        )?;
        session_where.push(
            "s.skey IN (SELECT skey FROM sessions WHERE comparable(cwd_folded) LIKE ? ESCAPE '\\')"
                .into(),
        );
        args.push(SqlValue::Text(like_pattern(project)));
    }
    if let Some(from) = filters.from {
        session_where.push("s.updated >= ?".into());
        args.push(SqlValue::Integer(from));
    }
    if let Some(to) = filters.to {
        session_where.push("s.updated < ?".into());
        args.push(SqlValue::Integer(to));
    }
    let mut hits = Vec::new();
    // One more than asked for tells whether there are more.
    let fetch = limit + 1;
    if words.is_empty() {
        // Filters only: the sessions they select, newest first.
        let sql = format!(
            "SELECT s.provider, s.id, s.title, s.cwd, s.updated FROM sessions s
             WHERE {} ORDER BY s.updated DESC LIMIT {fetch}",
            session_where.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args.iter()), |r| {
            Ok(SearchHit {
                provider: static_provider(&r.get::<_, String>(0)?),
                id: r.get(1)?,
                title: summary(&r.get::<_, String>(2)?, 120),
                cwd: redact(&r.get::<_, String>(3)?),
                updated_at: rfc3339(r.get(4)?),
                role: "user",
                snippet: String::new(),
                matches: 0,
                message: None,
            })
        })?;
        hits.extend(rows.flatten());
        let more = hits.len() > limit;
        hits.truncate(limit);
        return Ok(SearchPage {
            hits,
            more,
            ..empty
        });
    }
    let mut text_where: Vec<String> = Vec::new();
    let mut text_args: Vec<SqlValue> = Vec::new();
    // The trigram index finds words of three characters or more; shorter ones are
    // checked on the rows those select (or on every row when all words are short).
    let long: Vec<String> = words
        .iter()
        .filter(|w| w.chars().count() >= 3)
        .map(|w| fts_phrase(w))
        .collect();
    if !long.is_empty() {
        text_where.push("msgs MATCH ?".into());
        text_args.push(SqlValue::Text(long.join(" AND ")));
    }
    for w in words.iter().filter(|w| w.chars().count() < 3) {
        text_where.push("COALESCE(r.folded, msgs.text) LIKE ? ESCAPE '\\'".into());
        text_args.push(SqlValue::Text(like_pattern(w)));
    }
    let sql = format!(
        "SELECT s.provider, s.id, s.title, s.cwd, s.updated, COUNT(*), MIN(msgs.rowid)
         FROM msgs JOIN rows r ON r.rid = msgs.rowid JOIN sessions s ON s.skey = r.skey
         WHERE {} AND {}
         GROUP BY r.skey ORDER BY s.updated DESC LIMIT {fetch}",
        text_where.join(" AND "),
        session_where.join(" AND ")
    );
    let all: Vec<SqlValue> = text_args.into_iter().chain(args).collect();
    let mut stmt = conn.prepare(&sql)?;
    struct MatchRow {
        provider: String,
        id: String,
        title: String,
        cwd: String,
        updated: i64,
        count: i64,
        rid: i64,
    }
    let found = stmt
        .query_map(params_from_iter(all.iter()), |r| {
            Ok(MatchRow {
                provider: r.get(0)?,
                id: r.get(1)?,
                title: r.get(2)?,
                cwd: r.get(3)?,
                updated: r.get(4)?,
                count: r.get(5)?,
                rid: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = found.len() > limit;
    let mut first_msg = conn.prepare(
        "SELECT r.role, msgs.text, r.message FROM msgs JOIN rows r ON r.rid = msgs.rowid WHERE msgs.rowid = ?1",
    )?;
    for MatchRow {
        provider,
        id,
        title,
        cwd,
        updated,
        count,
        rid,
    } in found.into_iter().take(limit)
    {
        let (role, text, message): (i64, String, Option<String>) = first_msg
            .query_row([rid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap_or((0, String::new(), None));
        // Around the first long word: the one the index matched.
        let anchor = words
            .iter()
            .find(|w| w.chars().count() >= 3)
            .unwrap_or(&words[0]);
        hits.push(SearchHit {
            provider: static_provider(&provider),
            id,
            title: summary(&title, 120),
            cwd: redact(&cwd),
            updated_at: rfc3339(updated),
            role: if role == 0 { "user" } else { "assistant" },
            snippet: snippet_of(&text, anchor, 160),
            matches: usize::try_from(count).unwrap_or(0),
            message,
        });
    }
    Ok(SearchPage {
        hits,
        more,
        ..empty
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "seeagents-search-index-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_jsonl(path: &Path, records: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for r in records {
            writeln!(f, "{r}").unwrap();
        }
    }

    fn claude_user(text: &str) -> Value {
        json!({"type":"user","cwd":"/work/billing","sessionId":"x",
               "message":{"role":"user","content":text}})
    }

    fn claude_assistant(text: &str) -> Value {
        json!({"type":"assistant","message":{"role":"assistant",
               "content":[{"type":"text","text":text},
                          {"type":"tool_use","name":"Edit","input":{"file_path":"/work/theme.css"}}]}})
    }

    struct Fixture {
        dir: PathBuf,
        roots: Roots,
        conn: Connection,
    }

    impl Fixture {
        fn cleanup(self) {
            drop(self.conn);
            fs::remove_dir_all(self.dir).unwrap();
        }
    }

    fn fixture(name: &str) -> Fixture {
        let dir = tmp(name);
        let claude = dir.join("claude");
        let codex = dir.join("codex");
        let agy = dir.join("agy");
        write_jsonl(
            &claude.join("-work-billing/aaaa-1111.jsonl"),
            &[
                claude_user("로그인 토큰이 만료돼요"),
                claude_assistant("The token is refreshed now"),
            ],
        );
        write_jsonl(
            &codex.join("2026/11/02/rollout-2026-11-02T10-00-00-bbbb-2222.jsonl"),
            &[
                json!({"type":"session_meta","payload":{"id":"bbbb-2222","cwd":"/work/web"}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user",
                       "content":[{"type":"input_text","text":"<environment_context>secret env</environment_context>"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user",
                       "content":[{"type":"input_text","text":"Add dark mode to settings"}]}}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                       "content":[{"type":"output_text","text":"Dark mode is in"}]}}),
            ],
        );
        let id = "cccc3333";
        write_jsonl(
            &antigravity::transcript_path(&agy, id),
            &[
                json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":"Plan the quarterly roadmap"}),
                json!({"type":"PLANNER_RESPONSE","content":"Roadmap drafted with milestones","tool_calls":[{"name":"read_file","args":{"Path":dir.join("planning").join("roadmap.md")}}]}),
            ],
        );
        let roots = Roots {
            claude_projects: Some(claude),
            codex_sessions: Some(codex),
            antigravity: vec![agy],
            ..Roots::default()
        };
        let conn = open_write(&dir.join(FILE_NAME)).unwrap();
        Fixture { dir, roots, conn }
    }

    fn pass(f: &mut Fixture) -> PassStats {
        index_into(&mut f.conn, &f.roots, &|| false, false).unwrap()
    }

    fn find(f: &Fixture, q: &str) -> Vec<SearchHit> {
        search_in(&f.conn, &f.roots, q, 20, Local::now())
            .unwrap()
            .hits
    }

    #[test]
    fn cancelled_candidate_scan_does_not_return_partial_candidates() {
        let f = fixture("cancel-candidates");
        let checks = std::cell::Cell::new(0);
        let stop = || {
            checks.set(checks.get() + 1);
            false
        };
        assert_eq!(candidates(&f.roots, &stop).len(), 3);
        let total = checks.get();
        checks.set(0);
        assert!(
            candidates(&f.roots, &|| {
                checks.set(checks.get() + 1);
                checks.get() >= total - 1
            })
            .is_empty()
        );
        f.cleanup();
    }

    #[test]
    fn indexes_all_three_agents_and_finds_messages_only() {
        let mut f = fixture("three");
        assert_eq!(pass(&mut f).read, 3);
        let hits = find(&f, "token refreshed");
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (hits[0].provider, hits[0].id.as_str(), hits[0].role),
            ("claude", "aaaa-1111", "assistant")
        );
        assert!(hits[0].snippet.contains("token is refreshed"));
        // Korean substrings, short words, mixed case.
        assert_eq!(find(&f, "로그인").len(), 1);
        assert_eq!(find(&f, "토큰").len(), 1);
        let dark = find(&f, "DARK mode");
        assert_eq!((dark[0].id.as_str(), dark[0].matches), ("bbbb-2222", 2));
        // Antigravity, titled from its first request.
        let agy = find(&f, "roadmap");
        assert_eq!(agy[0].provider, "antigravity");
        assert_eq!(agy[0].title, "Plan the quarterly roadmap");
        assert_eq!(find(&f, "roadmap project:planning").len(), 1);
        assert!(find(&f, "roadmap.md").is_empty());
        // Tool payloads and injected context are not messages.
        assert!(find(&f, "theme.css").is_empty());
        assert!(find(&f, "secret env").is_empty());
        assert!(find(&f, " ").is_empty());
        f.cleanup();
    }

    #[test]
    fn ignores_unlisted_antigravity_orphans_without_a_user() {
        let mut f = fixture("orphan");
        write_jsonl(
            &antigravity::transcript_path(&f.dir.join("agy"), "child123"),
            &[json!({"type":"PLANNER_RESPONSE","content":"orphaned agent response"})],
        );
        pass(&mut f);
        assert!(find(&f, "orphaned agent").is_empty());
        f.cleanup();
    }

    #[test]
    fn filters_narrow_by_agent_folder_and_date() {
        let mut f = fixture("filters");
        pass(&mut f);
        assert_eq!(find(&f, "mode provider:codex").len(), 1);
        assert!(find(&f, "mode provider:claude").is_empty());
        assert_eq!(find(&f, "token project:billing").len(), 1);
        assert!(find(&f, "token project:web").is_empty());
        assert_eq!(find(&f, "token date:today").len(), 1);
        assert!(find(&f, "token date:2001-01-01..2001-02").is_empty());
        // Filters alone list the sessions they select.
        assert_eq!(find(&f, "provider:agy").len(), 1);
        // An agent turned off in settings is not searched.
        let mut roots = f.roots.clone();
        roots.codex_sessions = None;
        assert!(
            search_in(&f.conn, &roots, "dark", 10, Local::now())
                .unwrap()
                .hits
                .is_empty()
        );
        f.cleanup();
    }

    #[test]
    fn a_project_is_found_however_its_letters_are_composed() {
        let mut f = fixture("nfc");
        let (composed, split) = (
            "ÉTÉ한글",
            "E\u{301}TE\u{301}\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
        );
        for (id, name) in [("nfc-1", composed), ("nfd-1", split)] {
            let mut row = claude_user("almond receipt");
            row["cwd"] = json!(format!("/work/{name}_x"));
            write_jsonl(&f.dir.join(format!("claude/-w/{id}.jsonl")), &[row]);
        }
        pass(&mut f);
        for name in [composed, split] {
            let name = name.to_lowercase();
            assert_eq!(find(&f, &format!("project:{name}")).len(), 2);
            assert_eq!(find(&f, &format!("almond project:{name}_x")).len(), 2);
            assert!(find(&f, &format!("project:{name}%")).is_empty());
            // The scan used before the index is ready.
            let filters = parse_query(&format!("project:{name}"), Local::now()).filters;
            assert!(filters.project_ok(composed) && filters.project_ok(split));
        }
        f.cleanup();
    }

    #[cfg(unix)]
    #[test]
    fn open_search_tracks_the_pass_it_requests() {
        if crate::keep_awake::run_isolated() {
            return;
        }
        let mut f = fixture("open-search");
        pass(&mut f);
        init(&f.dir, false);
        assert!(!search(&f.roots, "almond", 20, true).unwrap().indexing);
        init(&f.dir, true);
        write_jsonl(
            &f.dir.join("claude/-work-billing/aaaa-1111.jsonl"),
            &[claude_user("almond receipt")],
        );
        let first = search(&f.roots, "almond", 20, true).unwrap();
        assert!(first.hits.is_empty());
        assert!(
            first.indexing,
            "a refresh is due even before the worker starts"
        );
        let waiting = crate::library::search("almond", 20, false);
        assert!(waiting.indexing && waiting.partial && waiting.hits.is_empty());
        assert_eq!(run_pass(&f.roots).unwrap().read, 1);
        let last = search(&f.roots, "almond", 20, false).unwrap();
        assert_eq!(last.hits.len(), 1);
        assert!(!last.indexing);
        assert!(!building());
        f.cleanup();
    }

    #[test]
    fn reindexes_only_changed_files_and_drops_deleted_files() {
        let mut f = fixture("incremental");
        pass(&mut f);
        // Nothing changed: nothing read.
        assert_eq!(pass(&mut f).read, 0);
        let file = f.dir.join("claude/-work-billing/aaaa-1111.jsonl");
        // Different size: mtime alone may not move within the clock's resolution.
        write_jsonl(&file, &[claude_assistant("Invoice export finished")]);
        assert_eq!(pass(&mut f).read, 1);
        let hits = find(&f, "token");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matches, 1, "old rows kept once, not duplicated");
        assert_eq!(find(&f, "토큰").len(), 1);
        assert_eq!(find(&f, "invoice export").len(), 1);
        fs::remove_file(&file).unwrap();
        write_jsonl(
            &file,
            &[claude_user("Updated transcript without old messages")],
        );
        assert_eq!(pass(&mut f).read, 1);
        assert!(find(&f, "invoice").is_empty());
        assert_eq!(find(&f, "updated transcript").len(), 1);
        fs::remove_file(&file).unwrap();
        assert_eq!(pass(&mut f).removed, 1);
        assert!(find(&f, "invoice").is_empty());
        f.cleanup();
    }

    #[test]
    fn snippets_follow_the_redaction_setting() {
        let mut f = fixture("redact");
        write_jsonl(
            &f.dir.join("claude/-work-billing/aaaa-1111.jsonl"),
            &[claude_user(
                "deploy with api_key=sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
            )],
        );
        pass(&mut f);
        let hit = &find(&f, "deploy with")[0];
        assert!(!hit.snippet.contains("abcdefghijklmnop"), "{}", hit.snippet);
        f.cleanup();
    }

    #[test]
    fn newest_copy_wins_and_text_blocks_match_as_one_message() {
        let mut f = fixture("copies");
        let old = f.dir.join("claude/-work-billing/aaaa-1111.jsonl");
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        pass(&mut f);
        let extra = f.dir.join("extra");
        let copy = extra.join("new/aaaa-1111.jsonl");
        let mut user = claude_user("alpha");
        user["cwd"] = "/work/latest".into();
        user["message"]["content"] =
            json!([{"type":"text","text":"alpha gamma"}, {"type":"text","text":"beta alpha"}]);
        write_jsonl(&copy, &[user]);
        f.roots.extra_claude_projects.push(extra);
        for _ in 0..2 {
            pass(&mut f);
            for query in ["alpha", "gamma beta", "alpha project:latest"] {
                let indexed = find(&f, query);
                let scanned =
                    crate::library::search_from(&f.roots, query, 20, Duration::from_secs(5));
                for hits in [indexed, scanned.hits] {
                    assert_eq!(hits.len(), 1);
                    assert_eq!((hits[0].matches, hits[0].cwd.as_str()), (1, "/work/latest"));
                }
            }
            assert!(find(&f, "provider:claude project:billing").is_empty());
        }
        fs::remove_file(copy).unwrap();
        pass(&mut f);
        assert_eq!(find(&f, "provider:claude project:billing").len(), 1);
        f.cleanup();
    }

    /// A hit names its message by the key the transcript view shows it under.
    #[test]
    fn a_hit_leads_to_its_message() {
        let mut f = fixture("message-key");
        let claude = f.dir.join("claude/-work-billing/aaaa-1111.jsonl");
        let tool = json!({"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}});
        write_jsonl(
            &claude,
            &[
                claude_user(&"x".repeat(LINE_CAP)),
                json!({"type":"assistant","message":{"role":"assistant",
                    "content":[tool, {"type":"text","text":"almond in the second place"}]}}),
                claude_user(
                    "<bash-input>ls</bash-input><bash-stdout>a</bash-stdout>\nwalnut after a command",
                ),
            ],
        );
        let codex = f
            .dir
            .join("codex/2026/11/02/rollout-2026-11-02T10-00-00-bbbb-2222.jsonl");
        let item = |role: &str, text: &str| {
            json!({"type":"response_item","payload":{"type":"message","role":role,
                "content":[{"type":"output_text","text":text}]}})
        };
        let said = |kind: &str, text: &str| json!({"type":"event_msg","payload":{"type":kind,"message":text}});
        let count = json!({"type":"event_msg","payload":{"type":"token_count"}});
        let call = json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command",
            "call_id":"c","arguments":"{\"cmd\":\"ls\"}"}});
        // The index parses this one too: it names a role.
        let call_for_user = json!({"type":"response_item","payload":{"type":"function_call",
            "name":"notify","call_id":"d","arguments":{"to":"user"}}});
        write_jsonl(
            &codex,
            &[
                item("user", "hazel first as an item"),
                said("user_message", "hazel first as an item"),
                said("agent_message", "pecan first as an event"),
                count,
                item("assistant", "pecan first as an event"),
                said("agent_message", "cashew before a call"),
                call,
                item("assistant", "cashew before a call"),
                said("agent_message", "macadamia for the oauth_callback"),
                item("assistant", "macadamia for the oauth_callback"),
                said("agent_message", "chestnut before a call for a user"),
                call_for_user,
                item("assistant", "chestnut before a call for a user"),
            ],
        );
        write_jsonl(
            &antigravity::transcript_path(&f.dir.join("agy"), "cccc3333"),
            &[json!({"type":"PLANNER_RESPONSE","step_index":2,"content":"Pistachio is planned"})],
        );
        pass(&mut f);
        for (provider, id, word) in [
            ("claude", "aaaa-1111", "로그인"),
            ("claude", "aaaa-1111", "almond"),
            ("claude", "aaaa-1111", "walnut"),
            ("codex", "bbbb-2222", "dark mode"),
            ("codex", "bbbb-2222", "hazel"),
            ("codex", "bbbb-2222", "pecan"),
            ("codex", "bbbb-2222", "cashew"),
            ("codex", "bbbb-2222", "macadamia"),
            ("codex", "bbbb-2222", "chestnut"),
            ("antigravity", "cccc3333", "pistachio"),
        ] {
            let page = crate::board::session_events_from(&f.roots, provider, id, None, 500);
            let events = page.unwrap().events;
            let shown: Vec<_> = events
                .iter()
                .filter(|e| e.text.to_lowercase().contains(word))
                .map(|e| e.key())
                .collect();
            let indexed = find(&f, word)[0].message.clone();
            // Shown twice only where a call came between the two records of it.
            assert_eq!(
                shown.len(),
                if ["cashew", "chestnut", "dark mode"].contains(&word) {
                    2
                } else {
                    1
                }
            );
            assert_eq!(
                indexed.as_ref(),
                shown.iter().find(|k| Some(*k) == indexed.as_ref()),
                "{word}"
            );
            assert!(indexed.is_some(), "{word}");
            // The scan before the index is ready reads Claude and Codex only.
            if provider != "antigravity" {
                let scanned =
                    crate::library::search_from(&f.roots, word, 20, Duration::from_secs(5));
                assert_eq!(scanned.hits[0].message, indexed, "{word}");
            }
        }
        f.cleanup();
    }

    #[test]
    fn says_when_more_sessions_match_than_are_returned() {
        let mut f = fixture("more");
        for id in ["m-1", "m-2"] {
            let file = f.dir.join(format!("claude/-w/{id}.jsonl"));
            write_jsonl(&file, &[claude_user("almond token")]);
        }
        pass(&mut f);
        for query in ["token", "provider:claude"] {
            for (limit, more) in [(2, true), (3, false), (20, false)] {
                let indexed = search_in(&f.conn, &f.roots, query, limit, Local::now()).unwrap();
                let scanned =
                    crate::library::search_from(&f.roots, query, limit, Duration::from_secs(5));
                for page in [indexed, scanned] {
                    let found = (page.hits.len(), page.more, page.partial);
                    assert_eq!(found, (limit.min(3), more, false), "{query} {limit}");
                }
            }
        }
        f.cleanup();
    }

    #[test]
    fn fallback_and_index_agree_on_filters() {
        let mut f = fixture("fallback");
        pass(&mut f);
        for q in [
            "provider:claude",
            "token project:billing",
            "token date:today",
            "dark provider:claude",
        ] {
            let scanned = crate::library::search_from(&f.roots, q, 20, Duration::from_secs(5));
            let indexed = find(&f, q);
            assert_eq!(
                scanned.hits.iter().map(|h| &h.id).collect::<Vec<_>>(),
                indexed.iter().map(|h| &h.id).collect::<Vec<_>>(),
                "{q}"
            );
        }
        f.cleanup();
    }

    #[test]
    fn short_unicode_search_and_duplicate_agy_copies() {
        let mut f = fixture("unicode");
        write_jsonl(
            &f.dir.join("claude/-work-ubung/unicode.jsonl"),
            &[
                json!({"type":"user","cwd":"/work/Übung","message":{"role":"user","content":"Über"}}),
            ],
        );
        let other = f.dir.join("agy-other");
        let original = antigravity::transcript_path(&f.roots.antigravity[0], "cccc3333");
        let copy = antigravity::transcript_path(&other, "cccc3333");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::copy(original, copy).unwrap();
        f.roots.antigravity.push(other);
        pass(&mut f);
        assert_eq!(find(&f, "üb project:übung").len(), 1);
        let hit = find(&f, "quarterly");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].matches, 1);
        assert_eq!(find(&f, "quar\0terly").len(), 1);
        f.cleanup();
    }

    #[test]
    fn date_terms() {
        let now = Local.with_ymd_and_hms(2026, 11, 15, 12, 0, 0).unwrap();
        let day = |y, m, d| local_start(NaiveDate::from_ymd_opt(y, m, d).unwrap());
        let q = parse_query("fix date:2026-11-02 provider:agy project:Web", now);
        assert_eq!(q.words, ["fix"]);
        assert_eq!(q.filters.provider, Some("antigravity"));
        assert_eq!(q.filters.project.as_deref(), Some("web"));
        assert_eq!(
            (q.filters.from, q.filters.to),
            (day(2026, 11, 2), day(2026, 11, 3))
        );
        let q = parse_query("date:2026-10..2026-11", now);
        assert_eq!(
            (q.filters.from, q.filters.to),
            (day(2026, 10, 1), day(2026, 12, 1))
        );
        let q = parse_query("date:..2026-12", now);
        assert_eq!((q.filters.from, q.filters.to), (None, day(2027, 1, 1)));
        let q = parse_query("date:7d", now);
        assert_eq!(
            q.filters.from,
            Some((now - chrono::Duration::days(7)).timestamp_millis())
        );
        // Unreadable filters stay words.
        let q = parse_query("date:soon provider:nobody http://x", now);
        assert_eq!(q.words, ["date:soon", "provider:nobody", "http://x"]);
        assert!(q.filters.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_index_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture("mode");
        let mode = fs::metadata(f.dir.join(FILE_NAME))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        f.cleanup();
    }
}
