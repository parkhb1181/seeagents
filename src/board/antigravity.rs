//! Antigravity (Google's agent app and `agy` CLI) conversations on the board.
//!
//! Discovery is read-only over `~/.gemini/antigravity`: the conversation list comes from
//! `conversation_summaries.db` (opened read-only), the steps from
//! `brain/<id>/.system_generated/logs/transcript.jsonl`. When the database cannot be
//! read, the brain folders are scanned instead. Every string that leaves is redacted.

use super::redact::{redact, summary};
use super::status::{NeedsSource, RECENT_SECONDS, Status, Writer};
use super::subagents::{SubagentSummary, iso, parse_timestamp, seconds_between};
use super::tokens::TokenUsage;
use super::transcript::{
    AGY_NOISE_TOOLS, CappedLine, EVENT_LIMIT, EventLine, MAX_RECORD_BYTES, agy_args, agy_questions,
    agy_result_text, feed, json_events, read_last_events, read_line_capped,
};
use super::{
    BoardSession, LimitInfo, NeedsInfo, Roots, StatusCounts, SubagentDetail, doing_line,
    folder_name, is_safe_id, plain_request, request_lines,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

pub const PROVIDER: &str = "antigravity";
const IDLE: &str = "CASCADE_RUN_STATUS_IDLE";
/// Records kept for the card feed (events are built from these only).
const TAIL_RECORDS: usize = 48;
/// Distinct paths remembered for working-folder inference.
const MAX_PATHS: usize = 400;

/// One row of `conversation_summaries`.
#[derive(Debug, Clone, Default)]
struct Summary {
    id: String,
    title: String,
    status: String,
    not_fully_idle: bool,
    killed: bool,
    workspace_uris: String,
    parent: String,
    modified: Option<SystemTime>,
}

impl Summary {
    fn busy(&self) -> bool {
        (!self.status.is_empty() && self.status != IDLE) || self.not_fully_idle
    }
}

/// `brain/<id>/.system_generated/logs/transcript.jsonl`
pub fn transcript_path(root: &Path, id: &str) -> PathBuf {
    root.join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

/// Transcript of a conversation, when the id is safe and the file exists.
pub fn transcript_of(roots: &Roots, id: &str) -> Option<PathBuf> {
    if !is_safe_id(id) {
        return None;
    }
    roots
        .antigravity
        .iter()
        .map(|root| transcript_path(root, id))
        .find(|path| path.is_file())
}

/// The board merges app and CLI copies with the same id. Only their exported
/// transcripts belong to this action; the native databases and artifacts stay put.
pub(super) fn trash_transcripts(roots: &Roots, id: &str) -> Result<Vec<PathBuf>, String> {
    if !is_safe_id(id) {
        return Err("invalid session id".into());
    }
    let mut targets = Vec::new();
    for root in &roots.antigravity {
        let path = transcript_path(root, id);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
            Ok(metadata) if !metadata.is_file() => return Err("invalid transcript file".into()),
            Ok(_) => {}
        }
        let actual = path.canonicalize().map_err(|e| e.to_string())?;
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if actual != transcript_path(&root, id) {
            return Err("session transcript path was redirected".into());
        }
        if !targets.contains(&actual) {
            targets.push(actual);
        }
    }
    if targets.is_empty() {
        return Err("session transcript not found".into());
    }
    Ok(targets)
}

fn db_bool(value: rusqlite::types::ValueRef<'_>) -> bool {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Integer(n) => n != 0,
        ValueRef::Real(f) => f != 0.0,
        ValueRef::Text(t) => matches!(t, b"1" | b"true" | b"TRUE" | b"True"),
        _ => false,
    }
}

/// `2026-11-30 23:50:14.166579+00:00` (Go's datetime text) or RFC 3339.
fn db_time(raw: &str) -> Option<SystemTime> {
    let raw = raw.trim();
    chrono::DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f%:z")
        .ok()
        .and_then(|d| super::subagents::system_time(d.with_timezone(&chrono::Utc)))
        .or_else(|| parse_timestamp(raw))
        .filter(|t| *t > SystemTime::UNIX_EPOCH)
}

/// Every summary row, or `None` when the database cannot be read. The app writes the
/// database concurrently in WAL mode: a plain read-only open sees the newest rows;
/// `immutable` (never touches the WAL) is the fallback when that open fails.
fn read_summaries(db: &Path, stop: &dyn Fn() -> bool, id: Option<&str>) -> Option<Vec<Summary>> {
    use rusqlite::{Connection, OpenFlags};
    if stop() || !db.is_file() {
        return None;
    }
    let mut uri = url::Url::from_file_path(db).ok()?;
    for query in ["mode=ro", "mode=ro&immutable=1"] {
        uri.set_query(Some(query));
        let Ok(conn) = Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
        let Ok(mut stmt) = conn.prepare(
            "SELECT conversation_id, title, status, not_fully_idle, killed, workspace_uris, \
             parent_conversation_id, last_modified_time FROM conversation_summaries \
             WHERE (?1 IS NULL OR conversation_id = ?1)",
        ) else {
            continue;
        };
        let rows = stmt.query_map([id], |row| {
            let text = |i: usize| -> String {
                row.get::<_, Option<String>>(i)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            Ok(Summary {
                id: text(0),
                title: text(1),
                status: text(2),
                not_fully_idle: row.get_ref(3).map(db_bool).unwrap_or(false),
                killed: row.get_ref(4).map(db_bool).unwrap_or(false),
                workspace_uris: text(5),
                parent: text(6),
                modified: db_time(&text(7)),
            })
        });
        if let Ok(rows) = rows {
            return Some(
                rows.flatten()
                    .take_while(|_| !stop())
                    .filter(|s| is_safe_id(&s.id))
                    .collect(),
            );
        }
    }
    None
}

/// Conversation folders that have a transcript: (id, transcript, mtime).
fn brain_transcripts(root: &Path, stop: &dyn Fn() -> bool) -> Vec<(String, PathBuf, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(root.join("brain")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take_while(|_| !stop())
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.to_owned();
            if !is_safe_id(&id) {
                return None;
            }
            let path = transcript_path(root, &id);
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some((id, path, modified))
        })
        .collect()
}

// ------------------------------------------------------------
// Transcript scan (incremental: transcripts are append-only)
// ------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Scan {
    /// Bytes consumed (at a line start unless `in_long_line`).
    offset: u64,
    /// `offset` stopped inside an unfinished record longer than `MAX_RECORD_BYTES`.
    in_long_line: bool,
    long_line_start: u64,
    request: String,
    request_lines: Vec<String>,
    /// A human typed something (`USER_INPUT` from `USER_EXPLICIT`); child agents never do.
    has_user: bool,
    model: String,
    first_ts: String,
    /// `created_at` of the last USER_INPUT.
    turn_at: Option<chrono::DateTime<chrono::Utc>>,
    input: u64,
    output: u64,
    cache_read: u64,
    requests: usize,
    tool_calls: usize,
    last_tool: String,
    /// Type of the last USER_INPUT / PLANNER_RESPONSE / GENERIC / ERROR_MESSAGE.
    last_kind: String,
    /// Text of an `ask_question` that has not been answered yet.
    question: Option<String>,
    /// Absolute paths seen in tool arguments: (count, came from a file tool).
    paths: HashMap<String, (usize, bool)>,
    tail: VecDeque<(u64, Option<Vec<EventLine>>)>,
    logged_limit: Option<LimitInfo>,
    /// Card feed built from `tail` (redacted once per change, not on every poll).
    lines: Vec<EventLine>,
}

// Huge planner records may have megabytes of tool arguments or text but
// their usage and tool names can still be counted without storing the body.
#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct LargeStep {
    #[serde(
        rename = "type",
        deserialize_with = "super::transcript::null_as_default"
    )]
    kind: String,
    step_index: Option<u64>,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    source: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    model: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    created_at: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    input_tokens: u64,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    output_tokens: u64,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    cache_read_tokens: u64,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    tool_calls: Vec<LargeCall>,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct LargeCall {
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    name: String,
}

fn u64_field(record: &Value, key: &str) -> u64 {
    record.get(key).and_then(Value::as_u64).unwrap_or(0)
}

impl Scan {
    fn note_path(&mut self, raw: &str, file_tool: bool) {
        let path = raw
            .trim()
            .trim_matches(['"', '\'', '`', '(', ')', ';', ','])
            .trim_end_matches('/');
        if !Path::new(path).is_absolute()
            || path.len() < 2
            || Path::new(path)
                .components()
                .any(|c| c.as_os_str() == ".gemini")
        {
            return;
        }
        if !self.paths.contains_key(path) && self.paths.len() >= MAX_PATHS {
            return;
        }
        let slot = self.paths.entry(path.to_owned()).or_insert((0, file_tool));
        slot.0 += 1;
        slot.1 |= file_tool;
    }

    fn apply(&mut self, offset: u64, record: &Value) {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        if self.first_ts.is_empty()
            && let Some(ts) = record.get("created_at").and_then(Value::as_str)
        {
            self.first_ts = ts.to_owned();
        }
        match kind {
            "USER_INPUT" => {
                let raw = record.get("content").and_then(Value::as_str).unwrap_or("");
                if record.get("source").and_then(Value::as_str) == Some("USER_EXPLICIT") {
                    self.has_user = true;
                }
                if self.request.is_empty()
                    && let Some(visible) = crate::sessions::visible_user_text(raw)
                {
                    // Redact the whole prompt first: split into lines, a multi-line
                    // secret loses the field name that marks it.
                    let visible = redact(&visible);
                    self.request = summary(&plain_request(&visible), 160);
                    self.request_lines = request_lines(&visible);
                }
                self.question = None;
                self.turn_at = record["created_at"]
                    .as_str()
                    .and_then(|at| at.parse().ok())
                    .or(self.turn_at);
            }
            "PLANNER_RESPONSE" => {
                if let Some(model) = record.get("model").and_then(Value::as_str)
                    && !model.is_empty()
                {
                    model.clone_into(&mut self.model);
                }
                self.input = self.input.saturating_add(u64_field(record, "input_tokens"));
                self.output = self
                    .output
                    .saturating_add(u64_field(record, "output_tokens"));
                self.cache_read = self
                    .cache_read
                    .saturating_add(u64_field(record, "cache_read_tokens"));
                self.requests += 1;
                self.question = None;
                for call in record
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    if name.is_empty() || AGY_NOISE_TOOLS.contains(&name) {
                        continue;
                    }
                    self.tool_calls += 1;
                    name.clone_into(&mut self.last_tool);
                    let args = agy_args(call.get("args"));
                    if let Some(path) = args.get("Path").and_then(Value::as_str) {
                        self.note_path(path, true);
                    }
                    if let Some(line) = args.get("CommandLine").and_then(Value::as_str) {
                        for word in line.split_whitespace() {
                            self.note_path(word, false);
                        }
                    }
                    if name == "ask_question" {
                        self.question = Some(agy_questions(&args));
                    }
                }
            }
            "GENERIC" => {
                let content = record.get("content").and_then(Value::as_str).unwrap_or("");
                // The person's answer comes back as the `ask_question` result ("A1: ...").
                if agy_result_text(content).starts_with("A1:") {
                    self.question = None;
                }
            }
            "ERROR_MESSAGE" => {
                self.question = None;
                self.logged_limit = record["error"].as_str().and_then(|text| {
                    quota_limit(
                        text,
                        parse_timestamp(record["created_at"].as_str().unwrap_or("")),
                    )
                });
            }
            _ => {}
        }
        if matches!(
            kind,
            "USER_INPUT" | "PLANNER_RESPONSE" | "GENERIC" | "ERROR_MESSAGE"
        ) {
            kind.clone_into(&mut self.last_kind);
            if self.tail.len() >= TAIL_RECORDS {
                self.tail.pop_front();
            }
            if kind != "ERROR_MESSAGE" {
                self.logged_limit = None;
            }
            self.tail.push_back((offset, None));
        }
    }

    fn apply_large(
        &mut self,
        reader: &mut BufReader<File>,
        start: u64,
        end: u64,
    ) -> std::io::Result<()> {
        reader.seek(SeekFrom::Start(start))?;
        if let Some(record) =
            super::transcript::read_large_metadata::<LargeStep>(reader, end - start)?
            && let Ok(value) = serde_json::to_value(record)
        {
            self.apply(start, &value);
            // The metadata representation is already small. Do not read the
            // large record a second time merely to populate its compact feed.
            if let Some((offset, lines)) = self.tail.back_mut()
                && *offset == start
            {
                *lines = Some(feed(&json_events(&[(start, value)]), 6));
            }
        }
        reader.seek(SeekFrom::Start(end))?;
        Ok(())
    }

    /// Read complete lines up to the length observed at the start of this poll.
    fn advance(&mut self, path: &Path, length: u64) -> std::io::Result<()> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::with_capacity(256 * 1024, file);
        let mut line = Vec::new();
        while let Some(found) = read_line_capped(
            &mut reader.by_ref().take(length - self.offset),
            &mut line,
            MAX_RECORD_BYTES,
        )? {
            match found {
                CappedLine::Complete(n) => {
                    let start = self.offset;
                    self.offset += n as u64;
                    if std::mem::take(&mut self.in_long_line) {
                        self.apply_large(&mut reader, self.long_line_start, self.offset)?;
                        continue;
                    }
                    if let Ok(record) = serde_json::from_slice::<Value>(&line)
                        && record.is_object()
                    {
                        self.apply(start, &record);
                    }
                }
                CappedLine::Oversized(n) => {
                    let start = if self.in_long_line {
                        self.long_line_start
                    } else {
                        self.offset
                    };
                    self.offset += n as u64;
                    self.in_long_line = false;
                    self.apply_large(&mut reader, start, self.offset)?;
                }
                CappedLine::Partial { read, over } => {
                    // An unfinished last line is left for the next poll, unless it is
                    // already too long to keep.
                    if over || self.in_long_line {
                        if !self.in_long_line {
                            self.long_line_start = self.offset;
                        }
                        self.offset += read as u64;
                        self.in_long_line = true;
                    }
                    break;
                }
            }
        }
        // Only retained tail records need the expensive redaction and feed conversion.
        for (offset, lines) in &mut self.tail {
            if lines.is_some() {
                continue;
            }
            reader.seek(SeekFrom::Start(*offset))?;
            let mut record = Vec::new();
            let found = read_line_capped(
                &mut reader.by_ref().take(length - *offset),
                &mut record,
                MAX_RECORD_BYTES,
            )?;
            let value = match found {
                Some(CappedLine::Complete(_)) => serde_json::from_slice::<Value>(&record).ok(),
                Some(CappedLine::Oversized(n)) => {
                    reader.seek(SeekFrom::Start(*offset))?;
                    super::transcript::read_large_metadata::<LargeStep>(&mut reader, n as u64)?
                        .and_then(|v| serde_json::to_value(v).ok())
                }
                _ => None,
            };
            *lines = Some(
                value
                    .map(|v| feed(&json_events(&[(*offset, v)]), 6))
                    .unwrap_or_default(),
            );
        }
        Ok(())
    }

    fn tokens(&self) -> TokenUsage {
        TokenUsage {
            input: self.input,
            output: self.output,
            cache_creation: 0,
            cache_read: self.cache_read,
            total: self
                .input
                .saturating_add(self.output)
                .saturating_add(self.cache_read),
            requests: self.requests,
            estimated: true,
        }
    }
}

type ScanCache = HashMap<
    PathBuf,
    (
        u64,
        Option<SystemTime>,
        Option<(u64, u64)>,
        Vec<u8>,
        Arc<Scan>,
    ),
>;

fn scan_cache() -> &'static Mutex<ScanCache> {
    static CACHE: OnceLock<Mutex<ScanCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_cache() {
    if let Ok(mut guard) = scan_cache().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = git_root_cache().lock() {
        guard.clear();
    }
}

/// The transcript's scan, continued from where the last one stopped when the file
/// only grew (a rewrite that keeps growing is scanned again from its start).
fn scan(path: &Path) -> Option<Arc<Scan>> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let signature = (meta.len(), meta.modified().ok());
    let identity = super::tokens::file_identity(&meta);
    let cached = scan_cache().lock().ok().and_then(|g| g.get(path).cloned());
    let mut state = match cached {
        Some((len, modified, id, _, state)) if id == identity && (len, modified) == signature => {
            return Some(state);
        }
        Some((len, _, id, tail, state))
            if id == identity
                && len < signature.0
                && super::tokens::bytes_before(&file, len) == tail =>
        {
            Scan::clone(&state)
        }
        _ => Scan::default(),
    };
    let tail = super::tokens::bytes_before(&file, signature.0);
    drop(file);
    state.advance(path, signature.0).ok()?;
    state.lines = state
        .tail
        .iter()
        .rev()
        .flat_map(|(_, lines)| lines.iter().flatten().rev())
        .take(6)
        .cloned()
        .collect();
    state.lines.reverse();
    let state = Arc::new(state);
    if let Ok(mut guard) = scan_cache().lock() {
        if guard.len() >= super::MAX_CACHED_FILES && !guard.contains_key(path) {
            return Some(state);
        }
        guard.insert(
            path.to_path_buf(),
            (signature.0, signature.1, identity, tail, Arc::clone(&state)),
        );
    }
    Some(state)
}

// ------------------------------------------------------------
// Working folder
// ------------------------------------------------------------

fn git_root_cache() -> &'static Mutex<HashMap<PathBuf, Option<PathBuf>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<PathBuf>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Nearest folder at or above `path` that holds `.git` (the home folder itself and
/// the filesystem root never count).
fn git_root(path: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir();
    let mut found = None;
    let mut visited = Vec::new();
    for dir in path.ancestors() {
        if let Some(hit) = git_root_cache()
            .lock()
            .ok()
            .and_then(|g| g.get(dir).cloned())
        {
            found = hit;
            break;
        }
        visited.push(dir.to_path_buf());
        if dir.parent().is_none() || home.as_deref() == Some(dir) {
            break;
        }
        if dir.join(".git").exists() {
            found = Some(dir.to_path_buf());
            break;
        }
    }
    if let Ok(mut guard) = git_root_cache().lock() {
        for dir in visited {
            if guard.len() >= 8192 {
                guard.extract_if(|_, _| true).next();
            }
            guard.insert(dir, found.clone());
        }
    }
    found
}

/// First `file://` folder of the `workspace_uris` column (a JSON list or a
/// comma/space separated string).
fn workspace_dir(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let items: Vec<String> = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => raw.split([',', ' ', '\n']).map(str::to_owned).collect(),
    };
    items.iter().find_map(|item| {
        let uri = url::Url::parse(item.trim()).ok()?;
        (uri.scheme() == "file")
            .then(|| uri.to_file_path().ok())
            .flatten()
            .map(|p| p.to_string_lossy().into_owned())
    })
}

/// Best guess of the working folder: the git repository most tool paths fall in,
/// else the folder most edited/read files live in.
fn infer_cwd(paths: &HashMap<String, (usize, bool)>) -> Option<String> {
    let mut repos: HashMap<PathBuf, usize> = HashMap::new();
    let mut parents: HashMap<PathBuf, usize> = HashMap::new();
    for (path, (count, file_tool)) in paths {
        let path = Path::new(path);
        if let Some(root) = git_root(path) {
            *repos.entry(root).or_default() += count;
        } else if *file_tool && let Some(parent) = path.parent().filter(|p| p.parent().is_some()) {
            *parents.entry(parent.to_path_buf()).or_default() += count;
        }
    }
    let best = |map: HashMap<PathBuf, usize>| {
        map.into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(p, _)| p.to_string_lossy().into_owned())
    };
    best(repos).or_else(|| best(parents))
}

// ------------------------------------------------------------
// Board
// ------------------------------------------------------------

struct Conversation {
    summary: Option<Summary>,
    id: String,
    path: PathBuf,
    /// Last write to the transcript.
    written: SystemTime,
}

/// Top-level conversations with a transcript, plus child agents by parent id.
fn conversations(
    root: &Path,
    stop: &dyn Fn() -> bool,
) -> (Vec<Conversation>, HashMap<String, Vec<Conversation>>) {
    let files = brain_transcripts(root, stop);
    let mut by_id: HashMap<String, (PathBuf, SystemTime)> = files
        .into_iter()
        .map(|(id, path, modified)| (id, (path, modified)))
        .collect();
    let mut top = Vec::new();
    let mut children: HashMap<String, Vec<Conversation>> = HashMap::new();
    let summaries =
        read_summaries(&root.join("conversation_summaries.db"), stop, None).unwrap_or_default();
    let mut listed: HashSet<String> = HashSet::new();
    for summary in summaries {
        let Some((path, written)) = by_id.get(&summary.id).cloned() else {
            continue;
        };
        listed.insert(summary.id.clone());
        let parent = summary.parent.clone();
        let conversation = Conversation {
            id: summary.id.clone(),
            path,
            written,
            summary: Some(summary),
        };
        if parent.is_empty() {
            top.push(conversation);
        } else {
            children.entry(parent).or_default().push(conversation);
        }
    }
    // Not (yet) in the database, or no database at all: transcripts on their own.
    by_id.retain(|id, _| !listed.contains(id));
    for (id, (path, written)) in by_id {
        top.push(Conversation {
            summary: None,
            id,
            path,
            written,
        });
    }
    (top, children)
}

fn activity(conversation: &Conversation) -> SystemTime {
    conversation
        .summary
        .as_ref()
        .and_then(|s| s.modified)
        .map_or(conversation.written, |m| m.max(conversation.written))
}

/// Working right now: the app says the run is not idle and the transcript moved
/// recently. Without a database row only a very recent write counts.
fn is_busy(conversation: &Conversation, now: SystemTime, stale_seconds: f64) -> bool {
    let quiet = seconds_between(now, conversation.written);
    match &conversation.summary {
        Some(summary) => summary.busy() && quiet <= stale_seconds,
        None => quiet <= RECENT_SECONDS,
    }
}

fn classify(conversation: &Conversation, scan: &Scan, busy: bool) -> Status {
    let killed = conversation.summary.as_ref().is_some_and(|s| s.killed);
    if killed {
        Status::Failed
    } else if scan.question.is_some() {
        Status::Needs
    } else if busy {
        Status::Running
    } else if scan.last_kind == "ERROR_MESSAGE" {
        Status::Failed
    } else {
        Status::Done
    }
}

/// An idle conversation SeeAgents holds: how its last turn ended, the same way as a
/// managed Claude or Codex session, with the transcript's own failure (`logged`: an
/// ERROR_MESSAGE record, a killed run) over a turn the runtime saw complete.
fn owned_end(turn_failed: bool, end_reason: Option<&str>, logged: bool) -> Status {
    match super::status::managed_end(turn_failed, end_reason) {
        Some(Status::Done) | None if logged => Status::Failed,
        Some(status) => status,
        None => Status::Done,
    }
}

/// Only explicit Antigravity quota notices; capacity failures and ordinary
/// token/turn limits are not subscription quotas. Prefer a recorded reset time
/// over guessing a window from a model name.
fn quota_limit(text: &str, at: Option<SystemTime>) -> Option<LimitInfo> {
    let text = text.trim_start_matches(['⚠', ' ']).trim_start();
    if !text.starts_with("Individual quota reached")
        && !text.starts_with("You have exhausted your quota on this model")
    {
        return None;
    }
    static RESET: OnceLock<regex::Regex> = OnceLock::new();
    let reset_at = at.and_then(|at| {
        let captures = RESET
            .get_or_init(|| {
                regex::Regex::new(r"(?i)resets in\s+(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?")
                    .expect("valid regex")
            })
            .captures(text)?;
        let number = |i| {
            captures
                .get(i)
                .and_then(|m| m.as_str().parse::<u64>().ok())
                .unwrap_or(0)
        };
        let seconds = number(1)
            .saturating_mul(3600)
            .saturating_add(number(2).saturating_mul(60))
            .saturating_add(number(3));
        (seconds > 0 && seconds <= 31 * 86400)
            .then(|| at.checked_add(std::time::Duration::from_secs(seconds)))
            .flatten()
            .map(iso)
    });
    Some(LimitInfo { reset_at })
}

/// One board card per top-level Antigravity conversation inside the board's age
/// window. Returns the cards with their prompt lines (for title disambiguation),
/// and the number of child agents counted.
pub(super) fn board_sessions(
    roots: &Roots,
    now: SystemTime,
) -> (Vec<(BoardSession, Vec<String>)>, usize) {
    let mut scanned = HashSet::new();
    let thresholds = roots.thresholds;
    // App and CLI conversations together; ids are unique UUIDs, the first copy wins.
    let mut top = Vec::new();
    let mut children: HashMap<String, Vec<Conversation>> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for root in &roots.antigravity {
        let (t, c) = conversations(root, &|| false);
        top.extend(t.into_iter().filter(|conv| seen.insert(conv.id.clone())));
        for (parent, kids) in c {
            let children = children.entry(parent).or_default();
            for child in kids {
                if !children.iter().any(|c| c.id == child.id) {
                    children.push(child);
                }
            }
        }
    }
    let kept_titles = crate::conversations::kept_titles(PROVIDER);
    let mut out = Vec::new();
    let mut total_children = 0;
    for conversation in top {
        let kept = roots
            .keep
            .contains(&format!("{PROVIDER}:{}", conversation.id));
        let kids = children.remove(&conversation.id).unwrap_or_default();
        let last = kids
            .iter()
            .map(activity)
            .fold(activity(&conversation), SystemTime::max);
        if seconds_between(now, last) > thresholds.expire_seconds && !kept {
            continue;
        }
        scanned.insert(conversation.path.clone());
        let Some(scan) = scan(&conversation.path) else {
            continue;
        };
        // Folders found without a database row: only what a person started.
        if conversation.summary.is_none() && !scan.has_user {
            continue;
        }

        let mut subagent_counts = StatusCounts::default();
        let mut subagents = Vec::new();
        let mut child_running = false;
        for child in &kids {
            if seconds_between(now, activity(child)) > thresholds.expire_seconds {
                continue;
            }
            scanned.insert(child.path.clone());
            let busy = is_busy(child, now, thresholds.stale_seconds);
            if let Some(child_scan) = self::scan(&child.path).filter(|s| !s.last_kind.is_empty()) {
                let status = classify(child, &child_scan, busy);
                child_running |= status.is_live();
                subagent_counts.add(status);
                subagents.push(child_summary(child, &child_scan, status, now));
            }
        }
        subagents.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

        // A turn SeeAgents itself is running is working however long the command
        // stays silent; without this the card turns "done" and loses its stop button.
        let owned = crate::sessions::owned::owns(
            crate::models::ProviderKind::Antigravity,
            &conversation.id,
        );
        let owned_turn = owned
            && !crate::sessions::owned::owned_idle(
                crate::models::ProviderKind::Antigravity,
                &conversation.id,
            );
        let own_busy = is_busy(&conversation, now, thresholds.stale_seconds);
        let limit = if !owned_turn && !child_running {
            let logged = scan.logged_limit.clone();
            logged.or_else(|| {
                crate::sessions::owned::acp::quota_error(&conversation.id)
                    .filter(|(_, at)| at.is_none_or(|at| at >= conversation.written))
                    .and_then(|(text, at)| quota_limit(&text, at))
            })
        } else {
            None
        };
        let root_status = if limit.is_some() {
            Status::Failed
        } else if owned {
            // Actual owned pending questions are overlaid by apply_owned_asks.
            if owned_turn {
                Status::Running
            } else {
                owned_end(
                    crate::sessions::owned::acp::turn_failed(&conversation.id),
                    crate::sessions::owned::live::end_reason(
                        crate::models::ProviderKind::Antigravity,
                        &conversation.id,
                    ),
                    conversation.summary.as_ref().is_some_and(|s| s.killed)
                        || scan.last_kind == "ERROR_MESSAGE",
                )
            }
        } else {
            classify(&conversation, &scan, own_busy)
        };
        let status = if child_running && !root_status.is_live() {
            Status::Running
        } else {
            root_status
        };
        let age = seconds_between(now, last);
        total_children += subagents.len();

        let lines = scan.lines.clone();
        let cwd = conversation
            .summary
            .as_ref()
            .and_then(|s| workspace_dir(&s.workspace_uris))
            .or_else(|| owned_cwd(&conversation.id))
            .or_else(|| infer_cwd(&scan.paths))
            .unwrap_or_default();
        // The database does not say whether the user or the agent made its title.
        let named = super::renamed_title(roots, PROVIDER, &conversation.id)
            .or_else(|| kept_titles.get(&conversation.id).cloned())
            .or_else(|| super::handed_title(&scan.request))
            .or_else(|| {
                conversation
                    .summary
                    .as_ref()
                    .map(|s| super::format_title(&s.title))
                    .filter(|s| !s.is_empty())
            });
        let prompt_lines = if named.is_some() {
            Vec::new()
        } else {
            scan.request_lines.clone()
        };
        let title = named.unwrap_or_else(|| super::prompt_title(&scan.request));
        let started = parse_timestamp(&scan.first_ts);
        let end = if status.is_live() { now } else { last };
        let needs = (status == Status::Needs).then(|| NeedsInfo {
            source: NeedsSource::QuestionEvent,
            kind: "question",
            tool: Some("ask_question".to_owned()),
            command: scan
                .question
                .as_deref()
                .map(|q| summary(q.lines().next().unwrap_or(""), 200))
                .filter(|q| !q.is_empty()),
        });
        let own_tokens = scan.tokens();
        let tokens = subagents
            .iter()
            .fold(own_tokens, |sum, child| sum.plus(child.tokens));
        let session = BoardSession {
            id: conversation.id.clone(),
            provider: PROVIDER,
            title,
            project: folder_name(&cwd).map(|f| redact(&f)),
            cwd: Some(redact(&cwd)).filter(|c| !c.is_empty()),
            actual_cwd: Some(cwd.clone()).filter(|c| !c.is_empty()),
            model: Some(scan.model.clone()).filter(|m| !m.is_empty()),
            effort: None,
            status,
            root_status,
            actively_running: root_status == Status::Running,
            writer: Writer::Unknown,
            writer_app: None,
            queue_unavailable: false,
            reported_status: conversation
                .summary
                .as_ref()
                .map(|s| s.status.clone())
                .filter(|s| !s.is_empty()),
            needs,
            doing: doing_line(&lines),
            researching: status == Status::Running
                && matches!(scan.last_tool.as_str(), "search_web" | "webview_browser"),
            events: lines,
            started_at: started.map(iso),
            updated_at: iso(last),
            turn_at: scan.turn_at.filter(|_| scan.last_kind != "USER_INPUT"),
            age_seconds: age as u64,
            elapsed_seconds: seconds_between(end, started.unwrap_or(last)) as u64,
            tool_calls: subagents.iter().fold(scan.tool_calls, |sum, child| {
                sum.saturating_add(child.tool_calls)
            }),
            tokens,
            own_tokens,
            context: crate::sessions::owned::acp::context(&conversation.id),
            subagents,
            subagent_counts,
            orphan_subagent: false,
            non_interactive: false,
            managed: crate::sessions::owns_session(
                crate::models::ProviderKind::Antigravity,
                &conversation.id,
            ),
            limit,
            // Its log does not say which command opened one.
            prs: Vec::new(),
        };
        out.push((session, prompt_lines));
    }
    super::retain_scanned(scan_cache(), &scanned);
    (out, total_children)
}

/// The launch folder of a conversation managed by SeeAgents, even before agy
/// has written workspace_uris or used a file tool.
pub(crate) fn owned_cwd(id: &str) -> Option<String> {
    crate::sessions::owned::registry::get(&format!("{PROVIDER}:{id}"))
        .and_then(|record| record.cwd)
        .filter(|cwd| !cwd.is_empty())
}

/// Native title for the legacy session summary/detail API.
pub(crate) fn native_title(path: &Path, id: &str) -> Option<String> {
    let root = path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "brain"))?
        .parent()?;
    read_summaries(&root.join("conversation_summaries.db"), &|| false, Some(id))?
        .into_iter()
        .map(|s| super::format_title(&s.title))
        .find(|s| !s.is_empty())
}

/// Id and title of the conversation a child agent's transcript belongs to: its own when
/// it is no child agent's.
pub(crate) fn main_conversation(path: &Path, id: &str) -> (String, String) {
    let db = path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "brain"))
        .and_then(Path::parent)
        .map(|root| root.join("conversation_summaries.db"));
    let row = |id: &str| {
        read_summaries(db.as_ref()?, &|| false, Some(id))?
            .into_iter()
            .next()
    };
    let (mut id, mut title) = (id.to_owned(), String::new());
    let mut next = row(&id);
    // Bounded: a damaged database could name a circle of parents.
    for _ in 0..8 {
        let Some(summary) = next else { break };
        title = super::format_title(&summary.title);
        id = summary.id;
        next = (!summary.parent.is_empty())
            .then(|| row(&summary.parent))
            .flatten();
    }
    (id, title)
}

pub(super) fn export_metadata(roots: &Roots, path: &Path, id: &str) -> Option<super::Parsed> {
    let scan = scan(path)?;
    Some(super::Parsed {
        request: scan.request.clone(),
        model: scan.model.clone(),
        timestamp: scan.first_ts.clone(),
        cwd: conversation_cwd(roots, id).unwrap_or_default(),
        ..Default::default()
    })
}

/// Working folder of a conversation (`Some("")` = known conversation, folder unknown).
pub(super) fn conversation_cwd(roots: &Roots, id: &str) -> Option<String> {
    let path = transcript_of(roots, id)?;
    let root = roots
        .antigravity
        .iter()
        .find(|root| transcript_path(root, id) == path)?;
    let from_db = read_summaries(&root.join("conversation_summaries.db"), &|| false, Some(id))
        .unwrap_or_default()
        .into_iter()
        .next()
        .and_then(|s| workspace_dir(&s.workspace_uris));
    Some(
        from_db
            .or_else(|| owned_cwd(id))
            .or_else(|| scan(&path).and_then(|s| infer_cwd(&s.paths)))
            .unwrap_or_default(),
    )
}

/// One top-level conversation for the search index (`crate::search_index`).
pub(crate) struct IndexEntry {
    pub id: String,
    pub transcript: PathBuf,
    /// Last write to the transcript.
    pub written: SystemTime,
    /// Last activity (database row or transcript).
    pub updated: SystemTime,
    /// The title kept when the conversation was switched to this one, else the app's;
    /// empty when there is neither.
    pub title: String,
    /// The workspace folder from the database; empty when unknown.
    pub cwd: String,
    pub has_summary: bool,
}

/// Top-level conversations with a transcript under one Antigravity root (child agents
/// are part of their parent's run and are not listed).
pub(crate) fn index_entries(root: &Path, stop: &dyn Fn() -> bool) -> Vec<IndexEntry> {
    let (top, _) = conversations(root, stop);
    let mut kept = crate::conversations::kept_titles(PROVIDER);
    top.into_iter()
        .take_while(|_| !stop())
        .map(|c| {
            let updated = activity(&c);
            let (title, cwd) = c
                .summary
                .as_ref()
                .map(|s| {
                    (
                        Some(s.title.clone())
                            .filter(|t| !t.trim_start().starts_with(crate::conversations::MARKER))
                            .unwrap_or_default(),
                        workspace_dir(&s.workspace_uris).unwrap_or_default(),
                    )
                })
                .unwrap_or_default();
            let title = kept.remove(&c.id).unwrap_or(title);
            IndexEntry {
                id: c.id,
                transcript: c.path,
                written: c.written,
                updated,
                title,
                cwd,
                has_summary: c.summary.is_some(),
            }
        })
        .collect()
}

/// The title of a conversation that starts with the summary of a switched one.
pub(crate) fn switched_title(transcript: &Path) -> Option<String> {
    let request = &scan(transcript)?.request;
    crate::conversations::handed_over(request)?;
    Some(super::prompt_title(request))
}

/// History uses the same database title and fallback as the board. A database
/// row with a known workspace/title needs no additional transcript read.
pub(super) fn history_items(roots: &Roots) -> Vec<super::history::HistoryItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in &roots.antigravity {
        for entry in index_entries(root, &|| false) {
            if !seen.insert(entry.id.clone()) {
                continue;
            }
            let Some(cwd) = index_cwd(&entry) else {
                continue;
            };
            let title = super::renamed_title(roots, PROVIDER, &entry.id)
                .or_else(|| {
                    let title = super::format_title(&entry.title);
                    (!title.is_empty()).then_some(title)
                })
                .unwrap_or_else(|| {
                    scan(&entry.transcript)
                        .map_or_else(String::new, |s| super::prompt_title(&s.request))
                });
            out.push(super::history::HistoryItem {
                provider: PROVIDER,
                id: entry.id,
                title,
                folder: folder_name(&cwd),
                cwd,
                updated_at: iso(entry.updated),
            });
        }
    }
    out
}

/// For new or changed transcripts only, match the board's rule for orphaned
/// folders and infer the workspace from tool paths when no database row names it.
pub(crate) fn index_cwd(entry: &IndexEntry) -> Option<String> {
    if entry.has_summary && !entry.cwd.is_empty() {
        return Some(entry.cwd.clone());
    }
    let parsed = scan(&entry.transcript);
    if !entry.has_summary && !parsed.as_ref().is_some_and(|s| s.has_user) {
        return None;
    }
    Some(
        owned_cwd(&entry.id)
            .or_else(|| parsed.and_then(|s| infer_cwd(&s.paths)))
            .unwrap_or_default(),
    )
}

/// Every transcript written at or after `since` (app and CLI, each id once) with its
/// working folder (empty when unknown): what token use is counted from.
pub(crate) fn transcripts_since(
    roots: &Roots,
    since: SystemTime,
) -> Vec<(PathBuf, SystemTime, String)> {
    let mut out: HashMap<String, (PathBuf, SystemTime, String)> = HashMap::new();
    for root in &roots.antigravity {
        let files: Vec<_> = brain_transcripts(root, &|| false)
            .into_iter()
            .filter(|(_, _, modified)| *modified >= since)
            .collect();
        if files.is_empty() {
            continue;
        }
        let folders: HashMap<String, String> =
            read_summaries(&root.join("conversation_summaries.db"), &|| false, None)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|s| Some((s.id.clone(), workspace_dir(&s.workspace_uris)?)))
                .collect();
        for (id, path, modified) in files {
            // The app and CLI may both have a copy. Prefer the freshest transcript,
            // counting it once, and retain any known folder from the other copy.
            let cwd = folders
                .get(&id)
                .cloned()
                .or_else(|| owned_cwd(&id))
                .or_else(|| scan(&path).and_then(|s| infer_cwd(&s.paths)))
                .unwrap_or_default();
            let entry = out
                .entry(id)
                .or_insert_with(|| (path.clone(), modified, cwd.clone()));
            if modified > entry.1 {
                *entry = (
                    path,
                    modified,
                    if cwd.is_empty() { entry.2.clone() } else { cwd },
                );
            } else if entry.2.is_empty() {
                entry.2 = cwd;
            }
        }
    }
    out.into_values().collect()
}

/// A child agent's card: what its own transcript says.
fn child_summary(
    child: &Conversation,
    scan: &Scan,
    status: Status,
    now: SystemTime,
) -> SubagentSummary {
    let last = activity(child);
    let started = parse_timestamp(&scan.first_ts);
    let end = if status.is_live() { now } else { last };
    let title = child
        .summary
        .as_ref()
        .map(|s| s.title.trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| scan.request.clone());
    SubagentSummary {
        agent_id: child.id.clone(),
        agent_type: "subagent".to_owned(),
        description: summary(title.trim_start_matches('#').trim_start(), 160),
        status,
        actively_running: status == Status::Running,
        finished: !status.is_live(),
        depth: 1,
        parent_agent_id: None,
        model: Some(scan.model.clone()).filter(|m| !m.is_empty()),
        started_at: started.map(iso),
        updated_at: iso(last),
        elapsed_seconds: seconds_between(end, started.unwrap_or(last)) as u64,
        tool_calls: scan.tool_calls,
        tokens: scan.tokens(),
        now_doing: doing_line(&scan.lines),
        researching: status == Status::Running
            && matches!(scan.last_tool.as_str(), "search_web" | "webview_browser"),
    }
}

/// `GET /api/sessions/antigravity/{id}/subagents/{agent}`: a child agent of `session_id`.
pub(super) fn subagent_detail(
    roots: &Roots,
    session_id: &str,
    agent_id: &str,
    now: SystemTime,
) -> Option<SubagentDetail> {
    let child = roots.antigravity.iter().find_map(|root| {
        let (_, mut children) = conversations(root, &|| false);
        children
            .remove(session_id)?
            .into_iter()
            .find(|c| c.id == agent_id)
    })?;
    let scan = scan(&child.path)?;
    let status = classify(
        &child,
        &scan,
        is_busy(&child, now, roots.thresholds.stale_seconds),
    );
    let (events, has_older) = read_last_events(&child.path, true, EVENT_LIMIT).ok()?;
    Some(SubagentDetail {
        provider: PROVIDER,
        session_id: session_id.to_owned(),
        agent_id: agent_id.to_owned(),
        summary: Some(child_summary(&child, &scan, status, now)),
        events,
        has_older,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_idle_held_conversation_ends_like_a_managed_claude_or_codex_one() {
        // A stop, or a refusal / max_tokens with no ERROR_MESSAGE record, is not done.
        assert_eq!(
            owned_end(false, Some("interrupted"), false),
            Status::Stopped
        );
        assert_eq!(owned_end(true, Some("interrupted"), false), Status::Failed);
        assert_eq!(owned_end(false, Some("completed"), false), Status::Done);
        assert_eq!(owned_end(false, None, false), Status::Done);
        // The transcript's own failure still shows.
        assert_eq!(owned_end(false, Some("completed"), true), Status::Failed);
        assert_eq!(owned_end(false, None, true), Status::Failed);
        assert_eq!(owned_end(false, Some("interrupted"), true), Status::Stopped);
    }

    #[test]
    fn agy_quota_notices_use_the_recorded_reset_time() {
        let at = parse_timestamp("2026-11-30T12:00:00Z").unwrap();
        assert_eq!(
            quota_limit("⚠ Individual quota reached. Resets in 2h30m0s.", Some(at))
                .unwrap()
                .reset_at,
            Some(iso(at + std::time::Duration::from_secs(9000)))
        );
        assert_eq!(
            quota_limit("You have exhausted your quota on this model.", Some(at))
                .unwrap()
                .reset_at,
            None
        );
        assert!(quota_limit("You have exhausted your capacity on this model.", Some(at)).is_none());
    }
    use crate::board::process::ProcessSnapshot;
    use crate::board::{BoardSnapshot, build_board_from};
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn trash_removes_only_the_selected_transcripts_and_restoring_brings_the_card_back() {
        let (base, mut roots) = temp_root("trash");
        let app = roots.antigravity[0].clone();
        let cli = base.join("antigravity-cli");
        roots.antigravity.push(cli.clone());
        let rows = [user(1, "selected session")];
        let a = write_transcript(&app, "selected", &rows, 30);
        let b = write_transcript(&cli, "selected", &rows, 30);
        let other = write_transcript(&app, "other", &[user(1, "other session")], 30);
        create_db(&app, &[("selected", "Selected", IDLE, "", false)]);
        let artifact = app.join("brain/selected/plan.md");
        std::fs::write(&artifact, "keep").unwrap();
        let trash = base.join("trash");
        let listed = || history_items(&roots).iter().any(|s| s.id == "selected");
        assert!(listed());
        let moved = super::super::trash_session_from(&roots, PROVIDER, "selected", &trash).unwrap();
        assert_eq!(moved.len(), 2);
        assert_ne!(moved[0], moved[1]);
        assert!(!a.exists() && !b.exists() && !listed());
        assert!(
            other.is_file()
                && artifact.is_file()
                && app.join("conversation_summaries.db").is_file()
        );
        assert!(
            board_sessions(&roots, SystemTime::now())
                .0
                .iter()
                .all(|(s, _)| s.id != "selected")
        );
        assert!(super::super::trash_session_from(&roots, PROVIDER, "selected", &trash).is_err());
        std::fs::rename(&moved[0], &a).unwrap();
        assert!(listed());
        assert!(
            board_sessions(&roots, SystemTime::now())
                .0
                .iter()
                .any(|(s, _)| s.id == "selected")
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn trash_rejects_redirected_paths_before_moving_any_copy() {
        let (base, mut roots) = temp_root("trash-link");
        let app = roots.antigravity[0].clone();
        let cli = base.join("cli");
        let a = write_transcript(&app, "selected", &[user(1, "keep")], 5);
        let other = write_transcript(&cli, "other", &[user(1, "keep")], 5);
        std::os::unix::fs::symlink(cli.join("brain/other"), cli.join("brain/selected")).unwrap();
        roots.antigravity.push(cli);
        for id in ["selected", "../other"] {
            assert!(
                super::super::trash_session_from(&roots, PROVIDER, id, &base.join("trash"))
                    .is_err()
            );
        }
        assert!(a.is_file() && other.is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    fn write_transcript(root: &Path, id: &str, rows: &[Value], age_seconds: u64) -> PathBuf {
        let path = transcript_path(root, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(&path, data).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age_seconds))
            .unwrap();
        path
    }

    fn create_db(root: &Path, rows: &[(&str, &str, &str, &str, bool)]) {
        std::fs::create_dir_all(root).unwrap();
        let conn = rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '',
             step_count integer NOT NULL DEFAULT 0, last_modified_time datetime NOT NULL,
             workspace_uris text NOT NULL, status text NOT NULL DEFAULT '',
             agent_name text NOT NULL DEFAULT '', parent_conversation_id text NOT NULL DEFAULT '',
             not_fully_idle numeric NOT NULL DEFAULT false, killed numeric NOT NULL DEFAULT false,
             PRIMARY KEY (conversation_id));",
        )
        .unwrap();
        let now = chrono::Utc::now()
            .format("%Y-%m-%d %H:%M:%S%.6f+00:00")
            .to_string();
        for (id, title, status, parent, killed) in rows {
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, last_modified_time,
                 workspace_uris, status, parent_conversation_id, killed) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6)",
                rusqlite::params![id, title, now, status, parent, killed],
            )
            .unwrap();
        }
    }

    #[test]
    fn a_child_agent_belongs_to_the_conversation_that_started_it() {
        let dir = tempfile::tempdir().unwrap();
        create_db(
            dir.path(),
            &[
                ("top", "Build it", "", "", false),
                ("mid", "Part", "", "top", false),
                ("leaf", "Detail", "", "mid", false),
                ("lost", "Orphan", "", "gone", false),
                ("loop", "Circle", "", "loop", false),
            ],
        );
        let of = |id: &str| main_conversation(&transcript_path(dir.path(), id), id);
        for (id, main, title) in [
            ("top", "top", "Build it"),
            ("leaf", "top", "Build it"),
            ("lost", "lost", "Orphan"),
            ("loop", "loop", "Circle"),
            ("unknown", "unknown", ""),
        ] {
            assert_eq!(of(id), (main.to_owned(), title.to_owned()));
        }
    }

    fn user(step: u64, text: &str) -> Value {
        json!({"step_index": step, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
            "created_at": "2026-11-30T23:00:00Z", "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>")})
    }

    fn planner(step: u64, calls: Value, content: Option<&str>) -> Value {
        let mut row = json!({"step_index": step, "source": "MODEL", "type": "PLANNER_RESPONSE",
            "status": "DONE", "created_at": "2026-11-30T23:00:05Z", "model": "gemini-test-model",
            "input_tokens": 100, "cache_read_tokens": 1000, "output_tokens": 10, "tool_calls": calls});
        if let Some(text) = content {
            row["content"] = json!(text);
        }
        row
    }

    fn generic(step: u64, content: &str, status: &str) -> Value {
        json!({"step_index": step, "source": "MODEL", "type": "GENERIC", "status": status,
            "created_at": "2026-11-30T23:00:06Z",
            "content": format!("Created At: 2026-12-01T08:00:06+09:00\nCompleted At: 2026-12-01T08:00:07+09:00\n{content}")})
    }

    fn all(board: &BoardSnapshot) -> Vec<&BoardSession> {
        let g = &board.groups;
        g.running
            .iter()
            .chain(&g.needs)
            .chain(&g.failed)
            .chain(&g.unknown)
            .chain(&g.stopped)
            .chain(&g.done)
            .collect()
    }

    fn temp_root(tag: &str) -> (PathBuf, Roots) {
        let base =
            std::env::temp_dir().join(format!("seeagents-agy-{tag}-{}", uuid::Uuid::new_v4()));
        let root = base.join("antigravity");
        let roots = Roots {
            antigravity: vec![root],
            ..Roots::default()
        };
        (base, roots)
    }

    #[test]
    fn recent_child_keeps_an_expired_parent_visible() {
        let (base, roots) = temp_root("old-parent");
        let root = &roots.antigravity[0];
        create_db(
            root,
            &[
                ("parent", "", IDLE, "", false),
                ("child", "", "CASCADE_RUN_STATUS_RUNNING", "parent", false),
            ],
        );
        rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap()
            .execute("UPDATE conversation_summaries SET last_modified_time = '2001-01-01 00:00:00+00:00'", []).unwrap();
        write_transcript(root, "parent", &[user(0, "parent")], 200_000);
        write_transcript(root, "child", &[user(0, "child")], 0);
        let (sessions, _) = board_sessions(&roots, SystemTime::now());
        let row = &sessions[0].0;
        assert_eq!(row.id, "parent");
        assert_eq!(row.status, Status::Running);
        assert_eq!(row.updated_at, row.subagents[0].updated_at);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn lists_conversations_with_status_title_cwd_and_tokens() {
        let (base, roots) = temp_root("board");
        let root = roots.antigravity[0].clone();
        let repo = base.join("work").join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let file = repo.join("src").join("main.rs");
        let file = file.to_string_lossy();
        let repo_s = repo.to_string_lossy();

        create_db(
            &root,
            &[
                (
                    "conv-run",
                    "Running task",
                    "CASCADE_RUN_STATUS_RUNNING",
                    "",
                    false,
                ),
                ("conv-ask", "", IDLE, "", false),
                ("conv-done", "Finished task", IDLE, "", false),
                ("conv-err", "Broken task", IDLE, "", false),
                ("conv-kill", "Killed task", IDLE, "", true),
                (
                    "conv-child",
                    "",
                    "CASCADE_RUN_STATUS_RUNNING",
                    "conv-done",
                    false,
                ),
            ],
        );
        let read = json!([
            {"name": "update_focus", "args": {"focus": "\"x\""}},
            {"name": "read_file", "args": {"Path": serde_json::to_string(&file).unwrap()}},
            {"name": "run_command", "args": {"CommandLine": serde_json::to_string(&format!("git -C {repo_s} status")).unwrap()}}
        ]);
        write_transcript(
            &root,
            "conv-run",
            &[
                user(0, "Fix the build. Then test."),
                planner(1, read.clone(), None),
            ],
            0,
        );
        write_transcript(
            &root,
            "conv-ask",
            &[
                user(0, "Pick a design"),
                planner(
                    1,
                    json!([{"name": "ask_question", "args": {"questions":
                    "[{\"question\":\"Which layout?\",\"options\":[\"A\",\"B\"]}]"}}]),
                    None,
                ),
            ],
            0,
        );
        write_transcript(
            &root,
            "conv-done",
            &[
                user(0, "Explain"),
                planner(1, read, None),
                generic(2, "file text", "DONE"),
                planner(3, json!([]), Some("All done.")),
            ],
            0,
        );
        write_transcript(
            &root,
            "conv-err",
            &[
                user(0, "Do it"),
                json!({"step_index": 1, "source": "SYSTEM", "type": "ERROR_MESSAGE", "status": "DONE",
                    "created_at": "2026-11-30T23:00:09Z", "error": "API error: timed out"}),
                json!({"step_index": 2, "source": "SYSTEM", "type": "CHECKPOINT", "status": "DONE",
                    "created_at": "2026-11-30T23:00:10Z"}),
            ],
            0,
        );
        write_transcript(&root, "conv-kill", &[user(0, "Stop me")], 0);
        write_transcript(
            &root,
            "conv-child",
            &[
                json!({"step_index": 0, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
                "created_at": "2026-11-30T23:00:00Z", "content": "child"}),
                json!({"step_index": 1, "source":"MODEL", "type":"PLANNER_RESPONSE", "status":"DONE",
                    "created_at":"2026-11-30T23:00:01Z", "model":"gemini-test-model", "content":"Child result",
                    "input_tokens":5, "output_tokens":2}),
            ],
            0,
        );
        // A folder the database does not know yet, started by a person.
        write_transcript(&root, "conv-new", &[user(0, "Brand new")], 600);

        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            true,
        );
        let find = |id: &str| *all(&board).iter().find(|s| s.id == id).unwrap();
        assert!(all(&board).iter().all(|s| s.provider == PROVIDER));
        assert!(
            all(&board).iter().all(|s| s.id != "conv-child"),
            "child agents are not cards"
        );

        let run = find("conv-run");
        assert_eq!(run.status, Status::Running);
        assert!(run.actively_running);
        assert_eq!(run.title, "Running task");
        let history =
            super::super::history::history_from(&roots, "Running task", Some(PROVIDER), 10);
        assert_eq!(history.total, 1);
        assert_eq!(history.items[0].title, run.title);

        assert_eq!(run.cwd.as_deref(), Some(repo_s.as_ref()));
        assert_eq!(run.project.as_deref(), Some("repo"));
        assert_eq!(run.model.as_deref(), Some("gemini-test-model"));
        assert_eq!(run.tool_calls, 2, "progress-UI calls are not counted");
        assert_eq!(run.tokens.input, 100);
        assert_eq!(run.tokens.cache_read, 1000);
        assert_eq!(run.tokens.output, 10);
        assert_eq!(run.tokens.total, 1110);
        assert_eq!(run.tokens.requests, 1);
        assert_eq!(run.writer, Writer::Unknown);
        assert_eq!(
            run.events.last().unwrap().kind,
            "command",
            "the card shows the last command"
        );
        assert!(run.events.last().unwrap().text.starts_with("$ git -C "));

        let ask = find("conv-ask");
        assert_eq!(ask.status, Status::Needs);
        assert!(!ask.actively_running);
        assert_eq!(
            ask.title, "Pick a design",
            "falls back to the first request"
        );
        let needs = ask.needs.as_ref().unwrap();
        assert_eq!(needs.kind, "question");
        assert_eq!(needs.command.as_deref(), Some("Which layout?"));

        let done = find("conv-done");
        assert_eq!(
            done.status,
            Status::Running,
            "a working child agent keeps it running"
        );
        assert_eq!(done.subagent_counts.running, 1);
        assert!(!done.actively_running);
        assert_eq!(done.doing, "All done.");
        assert_eq!(done.own_tokens.requests, 2);
        assert_eq!(done.tokens.requests, 3);
        // The child agent is listed on its parent's card and opens on its own.
        assert_eq!(done.subagents.len(), 1);
        assert_eq!(done.subagents[0].agent_id, "conv-child");
        assert_eq!(done.subagents[0].status, Status::Running);
        assert!(done.subagents[0].actively_running);
        let detail = crate::board::subagent_events_from(
            &roots,
            PROVIDER,
            "conv-done",
            "conv-child",
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
        )
        .unwrap();
        assert_eq!(detail.provider, PROVIDER);
        assert_eq!(detail.summary.unwrap().agent_id, "conv-child");
        assert!(
            detail
                .events
                .iter()
                .any(|event| event.text == "Child result")
        );
        assert!(
            subagent_detail(&roots, "conv-run", "conv-child", SystemTime::now()).is_none(),
            "only a child of the session asked about"
        );

        assert_eq!(find("conv-err").status, Status::Failed);
        assert_eq!(find("conv-kill").status, Status::Failed);
        let fresh = find("conv-new");
        assert_eq!(fresh.status, Status::Done);
        assert_eq!(fresh.title, "Brand new");
        assert_eq!(board.total_subagents, 1);

        // An hour of inactivity keeps completed cards in the recent list.
        let board = build_board_from(
            &roots,
            SystemTime::now() + Duration::from_secs(3600),
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        assert!(all(&board).iter().any(|s| s.id == "conv-new"));
        assert_eq!(board.hidden_done, 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn falls_back_to_brain_folders_without_a_database() {
        let (base, roots) = temp_root("nodb");
        let root = roots.antigravity[0].clone();
        write_transcript(&root, "conv-a", &[user(0, "Hello there")], 0);
        write_transcript(
            &root,
            "conv-child",
            &[
                json!({"step_index": 0, "source": "SYSTEM", "type": "SYSTEM_MESSAGE",
                "status": "DONE", "created_at": "2026-11-30T23:00:00Z", "content": "x"}),
            ],
            0,
        );
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            true,
        );
        let ids: Vec<&str> = all(&board).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["conv-a"]);
        assert_eq!(all(&board)[0].status, Status::Running, "just written");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn scan_continues_after_appends() {
        let (base, roots) = temp_root("append");
        let root = roots.antigravity[0].clone();
        let path = write_transcript(&root, "conv-a", &[user(0, "First")], 0);
        let first = scan(&path).unwrap();
        assert_eq!(first.requests, 0);
        let mut more = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(more, "{}", planner(1, json!([]), Some("Answer"))).unwrap();
        write!(more, "{{\"step_index\": 2, \"type\": \"GEN").unwrap();
        drop(more);
        let second = scan(&path).unwrap();
        assert_eq!(second.requests, 1);
        assert_eq!(second.request, "First");
        assert_eq!(second.last_kind, "PLANNER_RESPONSE");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn scan_skips_corrupt_rows_and_retries_a_split_utf8_record() {
        let (base, roots) = temp_root("split");
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[], 0);
        let empty = scan(&path).unwrap();
        assert_eq!(empty.offset, 0);
        assert!(!empty.has_user);
        assert!(empty.lines.is_empty());

        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let bad = b"{bad json}\n{\"type\":\"ERROR_MESSAGE\",\"content\":\"\xe2\x82\"}\n";
        writer.write_all(bad).unwrap();
        let row = format!("{}\n", user(0, "질문"));
        let split = row.find('질').unwrap() + 1;
        writer.write_all(&row.as_bytes()[..split]).unwrap();
        let partial = scan(&path).unwrap();
        assert_eq!(partial.offset, bad.len() as u64);
        assert!(!partial.has_user);
        assert!(partial.last_kind.is_empty());

        writer.write_all(&row.as_bytes()[split..]).unwrap();
        let complete = scan(&path).unwrap();
        assert_eq!(complete.offset, (bad.len() + row.len()) as u64);
        assert_eq!(complete.request, "질문");
        assert!(complete.has_user);
        assert_eq!(complete.tail.len(), 1);
        assert_eq!(complete.tail[0].0, bad.len() as u64);
        drop(writer);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn scan_leaves_bytes_appended_after_the_length_check_for_the_next_poll() {
        let (base, roots) = temp_root("growing");
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[user(0, "First")], 0);
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let first_end = writer.metadata().unwrap().len();
        let row = format!("{}\n", planner(1, json!([]), Some("Answer")));
        writer.write_all(&row.as_bytes()[..8]).unwrap();
        let poll_end = writer.metadata().unwrap().len();
        writer.write_all(&row.as_bytes()[8..]).unwrap();
        let mut state = Scan::default();
        state.advance(&path, poll_end).unwrap();
        assert_eq!(state.offset, first_end);
        assert_eq!(state.last_kind, "USER_INPUT");
        let end = writer.metadata().unwrap().len();
        state.advance(&path, end).unwrap();
        state.advance(&path, end).unwrap();
        assert_eq!(state.offset, end);
        assert_eq!(state.last_kind, "PLANNER_RESPONSE");
        assert_eq!(state.tokens().total, 1110);
        assert_eq!(state.requests, 1);
        drop(writer);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn scan_counts_large_records_and_retains_only_the_recent_tail() {
        let (base, roots) = temp_root("large");
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[], 0);
        let mut writer = std::io::BufWriter::new(File::create(&path).unwrap());
        let padding = "x".repeat(3 * 1024 * 1024);
        writeln!(
            writer,
            "{{\"padding\":\"{padding}\",\"type\":\"PLANNER_RESPONSE\",\"input_tokens\":9}}"
        )
        .unwrap();
        const ROWS: usize = 30_000;
        for step in 0..ROWS {
            writeln!(
                writer,
                "{{\"type\":\"PLANNER_RESPONSE\",\"step_index\":{step},\"output_tokens\":2}}"
            )
            .unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        let state = scan(&path).unwrap();
        assert_eq!(state.offset, std::fs::metadata(&path).unwrap().len());
        assert_eq!(state.requests, ROWS + 1);
        assert_eq!(state.tokens().total, 9 + 2 * ROWS as u64);
        assert_eq!(state.tail.len(), TAIL_RECORDS);
        assert!(
            state
                .tail
                .iter()
                .all(|(_, lines)| lines.as_ref().is_some_and(|l| l.len() <= 6))
        );
        assert!(state.tail.front().unwrap().0 < state.tail.back().unwrap().0);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn scan_rebuilds_after_a_file_with_a_partial_tail_shrinks() {
        let (base, roots) = temp_root("shrink");
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[user(0, "Old")], 0);
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writer.write_all(&[b' '; 512]).unwrap();
        drop(writer);
        assert_eq!(scan(&path).unwrap().request, "Old");
        std::fs::write(&path, format!("{}\n", user(0, "New request"))).unwrap();
        let state = scan(&path).unwrap();
        assert_eq!(state.request, "New request");
        assert_eq!(state.tail.len(), 1);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn large_step_tolerates_null_fields() {
        let step: LargeStep = serde_json::from_str(
            r#"{"type":"PLANNER_RESPONSE","source":null,"model":null,"created_at":null,
                "input_tokens":5,"output_tokens":null,"tool_calls":[{"name":null}]}"#,
        )
        .expect("null fields must not drop the record");
        assert_eq!((step.input_tokens, step.tool_calls.len()), (5, 1));
    }

    #[test]
    fn a_longer_rewrite_is_scanned_from_its_start() {
        let (base, roots) = temp_root("rewrite");
        let root = roots.antigravity[0].clone();
        let answer = planner(1, json!([]), Some("Answer"));
        let path = write_transcript(&root, "conv-a", &[user(0, "First"), answer.clone()], 0);
        assert_eq!(scan(&path).unwrap().requests, 1);
        // Rewritten in place (same file, so no identity change) and longer.
        std::fs::write(
            &path,
            format!(
                "{}\n{answer}\n{}\n",
                user(0, "Rewritten first request"),
                planner(2, json!([]), Some("More"))
            ),
        )
        .unwrap();
        let state = scan(&path).unwrap();
        assert_eq!(state.request, "Rewritten first request");
        assert_eq!(state.requests, 2, "not 3: the old rows are not kept");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn scan_saturates_corrupt_token_counts() {
        let (base, roots) = temp_root("overflow");
        let row = json!({"type": "PLANNER_RESPONSE", "input_tokens": u64::MAX,
            "output_tokens": u64::MAX, "cache_read_tokens": u64::MAX});
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[row.clone(), row], 0);
        let usage = scan(&path).unwrap().tokens();
        assert_eq!(usage.requests, 2);
        assert_eq!(
            (usage.input, usage.output, usage.cache_read, usage.total),
            (u64::MAX, u64::MAX, u64::MAX, u64::MAX)
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn prompt_lines_are_cut_from_the_redacted_prompt() {
        let mut scan = Scan::default();
        let prompt = "Deploy\nprivate_key: \"line-one-of-the-key\nsecond-line-of-the-key\"";
        scan.apply(0, &user(0, prompt));
        assert_eq!(scan.request, "Deploy");
        assert!(
            scan.request_lines
                .iter()
                .all(|l| !l.contains("second-line-of-the-key")),
            "{:?}",
            scan.request_lines
        );
    }

    #[test]
    fn a_silent_owned_turn_stays_running() {
        let quiet = Conversation {
            id: "conv-a".to_owned(),
            path: PathBuf::from("conv-a.jsonl"),
            written: SystemTime::UNIX_EPOCH,
            summary: None,
        };
        let scan = Scan {
            last_kind: "PLANNER_RESPONSE".to_owned(),
            ..Scan::default()
        };
        // The database row went stale, no child runs: only the owned turn says busy.
        assert_eq!(classify(&quiet, &scan, true), Status::Running);
        assert_eq!(classify(&quiet, &scan, false), Status::Done);
    }

    #[test]
    fn workspace_uris_and_db_times_parse() {
        #[cfg(not(windows))]
        {
            assert_eq!(
                workspace_dir("file:///Users/x/my%20repo").as_deref(),
                Some("/Users/x/my repo")
            );
            assert_eq!(workspace_dir("[\"file:///a/b\"]").as_deref(), Some("/a/b"));
        }
        #[cfg(windows)]
        {
            assert_eq!(
                workspace_dir("file:///C:/Users/x/my%20repo").as_deref(),
                Some(r"C:\Users\x\my repo")
            );
            let mut scan = Scan::default();
            scan.note_path(r"C:\work\repo\main.rs", true);
            scan.note_path(r"\\server\share\main.rs", true);
            assert_eq!(scan.paths.len(), 2);
        }
        assert_eq!(workspace_dir(""), None);
        assert!(db_time("2026-11-30 23:50:14.166579+00:00").is_some());
        assert!(db_time("0001-01-01 00:00:00+00:00").is_none());
    }
    #[test]
    fn oversized_planner_counts_tokens_and_does_not_keep_body() {
        let (base, roots) = temp_root("oversized-usage");
        let row = json!({"type":"PLANNER_RESPONSE","step_index":1,"input_tokens":42,"output_tokens":7,"text":"x".repeat(MAX_RECORD_BYTES+1)});
        let path = write_transcript(&roots.antigravity[0], "conv-a", &[row], 0);
        let current = scan(&path).unwrap();
        assert_eq!(current.tokens().total, 49);
        assert_eq!(current.requests, 1);
        assert!(current.lines.iter().all(|line| line.text.len() < 1024));
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn error_clears_unanswered_question() {
        let mut scan = Scan {
            question: Some("pending".into()),
            ..Scan::default()
        };
        scan.apply(
            1,
            &json!({"type":"ERROR_MESSAGE","step_index":1,"error":"synthetic failure"}),
        );
        let conv = Conversation {
            id: "test".into(),
            path: PathBuf::new(),
            written: SystemTime::now(),
            summary: None,
        };
        assert!(scan.question.is_none());
        assert_eq!(classify(&conv, &scan, false), Status::Failed);
    }
}
