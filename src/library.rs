//! The sidebar's library pages: full-text search across past sessions, the files agents
//! wrote ("artifacts"), and the skills and plugins installed for each agent.
//!
//! Everything here only reads local files. The open/reveal actions accept a path only
//! when the latest artifacts or plugins listing returned it, so the API cannot be used
//! to open arbitrary files (and none of it is on the phone allow-list).

use crate::board::{
    Roots, codex_filename_id,
    history::{all_files, light},
    redact::{redact, summary},
    subagents::subagent_files,
    tokens::LogKind,
    transcript::{MessageKeys, message_key},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

/// Lines above this size (pasted files, images) are not searched.
pub(crate) const LINE_CAP: usize = 512 * 1024;

/// Read JSONL without ever storing more than one capped record. Poll the deadline
/// between buffer fills, including while discarding the rest of a large attachment.
pub(crate) fn transcript_lines<R: BufRead>(
    reader: R,
    cap: usize,
    expired: impl FnMut() -> bool,
) -> impl Iterator<Item = Vec<u8>> {
    transcript_records(reader, cap, expired).filter_map(Result::ok)
}

pub(crate) enum RecordError {
    Oversized,
    Unreadable,
}

pub(crate) fn transcript_records<R: BufRead>(
    reader: R,
    cap: usize,
    expired: impl FnMut() -> bool,
) -> impl Iterator<Item = Result<Vec<u8>, RecordError>> {
    records_at(reader, cap, expired).map(|(_, record)| record)
}

/// The same with the byte offset of every record.
fn records_at<R: BufRead>(
    mut reader: R,
    cap: usize,
    mut expired: impl FnMut() -> bool,
) -> impl Iterator<Item = (u64, Result<Vec<u8>, RecordError>)> {
    let mut done = false;
    let mut next = 0;
    std::iter::from_fn(move || {
        let start = next;
        let mut line = Vec::new();
        let mut oversized = false;
        loop {
            if done || expired() {
                return None;
            }
            let Ok(buf) = reader.fill_buf() else {
                done = true;
                return Some((start, Err(RecordError::Unreadable)));
            };
            if buf.is_empty() {
                done = true;
                if line.is_empty() && !oversized {
                    return None;
                }
                break;
            }
            let newline = buf.iter().position(|&b| b == b'\n');
            let n = newline.unwrap_or(buf.len());
            oversized |= n > cap - line.len();
            if !oversized {
                line.extend_from_slice(&buf[..n]);
            }
            let taken = n + usize::from(newline.is_some());
            reader.consume(taken);
            next += taken as u64;
            if newline.is_some() {
                break;
            }
        }
        let record = if oversized {
            Err(RecordError::Oversized)
        } else {
            Ok(line)
        };
        Some((start, record))
    })
}

pub(crate) fn provider_name(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Claude => "claude",
        LogKind::Codex => "codex",
    }
}

fn rfc3339(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()
}

/// The words of the user in a "user" text. The summary SeeAgents wrote when a
/// conversation was switched is none of theirs.
pub(crate) fn typed_text(text: &str) -> Option<String> {
    crate::sessions::visible_user_text(text)
        .filter(|text| crate::conversations::handed_over(text).is_none())
}

/// Text a person or the agent wrote in one transcript record (no tool payloads).
pub(crate) fn message_texts(v: &Value) -> Vec<(&'static str, String)> {
    let (role, content) = match v["type"].as_str() {
        Some("user") => ("user", &v["message"]["content"]),
        Some("assistant") => ("assistant", &v["message"]["content"]),
        Some("attachment") if crate::board::transcript::is_typed_mid_turn(v) => {
            ("user", &v["attachment"]["prompt"])
        }
        Some("response_item") if v["payload"]["type"] == "message" => {
            let role = match v["payload"]["role"].as_str() {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => return Vec::new(),
            };
            (role, &v["payload"]["content"])
        }
        _ => return Vec::new(),
    };
    let visible = |text: &str| {
        if role == "user" {
            typed_text(text)
        } else {
            Some(text.to_owned())
        }
    };
    let text = match content {
        Value::String(text) => visible(text).unwrap_or_default(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|p| visible(p["text"].as_str()?))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return Vec::new(),
    };
    if text.trim().is_empty() {
        Vec::new()
    } else {
        vec![(role, text)]
    }
}

// ── full-text search ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub provider: &'static str,
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated_at: String,
    /// `user` or `assistant`: who wrote the matching message.
    pub role: &'static str,
    /// The matching text around the first hit (redacted, one line).
    pub snippet: String,
    /// Matching messages in this session.
    pub matches: usize,
    /// The first of them by its key (`offset:index`) in the transcript, when it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    /// `true` when the time or file budget ran out before every session was read.
    pub partial: bool,
    /// More sessions match than `limit` lets through.
    pub more: bool,
    /// An index pass is due or running. Poll without requesting another pass.
    pub indexing: bool,
}

/// Around the first word's match: up to `width` characters, one line.
pub(crate) fn snippet_of(text: &str, first_word: &str, width: usize) -> String {
    // Redact the complete message before clipping; a cropped secret may not retain its key.
    let text = redact(text);
    let lower = text.to_lowercase();
    let at_byte = lower.find(first_word).unwrap_or(0);
    let mut bytes = 0;
    let at = text
        .chars()
        .take_while(|c| {
            bytes += c.to_lowercase().map(char::len_utf8).sum::<usize>();
            bytes <= at_byte
        })
        .count();
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(width / 3);
    let end = (start + width).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

/// Sessions whose messages contain every word of `query` (case-insensitive), newest
/// first, one hit per session. Reads at most `max_files` transcripts for ~`budget`.
/// `provider:`, `project:` and `date:` terms narrow the sessions read.
pub fn search_from(roots: &Roots, query: &str, limit: usize, budget: Duration) -> SearchPage {
    let parsed = crate::search_index::parse_query(query, chrono::Local::now());
    let words = parsed.words;
    let filters = parsed.filters;
    if (words.is_empty() && filters.is_empty()) || query.trim().chars().count() < 2 {
        return SearchPage {
            hits: Vec::new(),
            partial: false,
            more: false,
            indexing: false,
        };
    }
    let started = Instant::now();
    let limit = limit.clamp(1, 100);
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut seen = HashSet::new();
    let mut partial = false;
    for (kind, path, modified) in all_files(roots) {
        // One more than asked for tells whether there are more.
        if hits.len() > limit {
            break;
        }
        if started.elapsed() > budget {
            partial = true;
            break;
        }
        if !filters.provider_ok(provider_name(kind)) {
            continue;
        }
        let Some(info) = light(roots, kind, &path) else {
            continue;
        };
        if info.subagent || !seen.insert((provider_name(kind), info.id.clone())) {
            continue;
        }
        if !filters.project_ok(&info.cwd) || !filters.time_ok(modified) {
            continue;
        }
        if words.is_empty() {
            hits.push(SearchHit {
                provider: provider_name(kind),
                id: info.id,
                title: summary(&info.title, 120),
                cwd: crate::board::redact::redact(&info.cwd),
                updated_at: rfc3339(modified),
                role: "user",
                snippet: String::new(),
                matches: 0,
                message: None,
            });
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut first: Option<(&'static str, String, Option<String>)> = None;
        let mut count = 0usize;
        let mut keys = MessageKeys::default();
        for (offset, line) in records_at(BufReader::new(file), LINE_CAP, || {
            partial = started.elapsed() > budget;
            partial
        }) {
            let Ok(line) = line else {
                continue;
            };
            let Ok(line) = std::str::from_utf8(&line) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let at = keys.see(offset, &v);
            for (role, text) in message_texts(&v) {
                let t = text.to_lowercase();
                if words.iter().all(|w| t.contains(w.as_str())) {
                    count += 1;
                    if first.is_none() {
                        let key = message_key(at, &v, role);
                        first = Some((role, snippet_of(&text, &words[0], 160), key));
                    }
                }
            }
        }
        if let Some((role, snippet, message)) = first {
            hits.push(SearchHit {
                provider: provider_name(kind),
                id: info.id,
                title: summary(&info.title, 120),
                cwd: crate::board::redact::redact(&info.cwd),
                updated_at: rfc3339(modified),
                role,
                snippet,
                matches: count,
                message,
            });
        }
    }
    let more = hits.len() > limit;
    hits.truncate(limit);
    SearchPage {
        hits,
        partial,
        more,
        indexing: false,
    }
}

/// `GET /api/search`: from the search index once it is built (`crate::search_index`),
/// before that from a time-boxed scan of the transcripts.
pub fn search(query: &str, limit: usize, refresh: bool) -> SearchPage {
    // A poll needs no results until the pass finishes.
    if !refresh && crate::search_index::building() {
        return SearchPage {
            hits: Vec::new(),
            partial: true,
            more: false,
            indexing: true,
        };
    }
    let roots = Roots::from_settings(&crate::settings::current());
    if let Some(page) = crate::search_index::search(&roots, query, limit, refresh) {
        return page;
    }
    let indexing = crate::search_index::building();
    let mut page = search_from(&roots, query, limit, Duration::from_secs(4));
    page.indexing = indexing;
    page
}

// ── artifacts: files agents wrote ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Artifact {
    pub path: String,
    pub name: String,
    /// `created`, `edited` or `deleted` (the last thing an agent did to it).
    pub action: &'static str,
    pub exists: bool,
    pub provider: &'static str,
    pub session_id: String,
    pub session_title: String,
    pub cwd: String,
    /// RFC 3339 of that write (transcript timestamp, or the file's time).
    pub at: String,
}

type Change = (String, &'static str);

/// Paths named by a Codex patch, relative to the session working directory.
fn patch_paths(p: &Value, cwd: &str) -> Vec<Change> {
    let mut out = Vec::new();
    let arguments = p
        .get("arguments")
        .and_then(Value::as_str)
        .and_then(|a| serde_json::from_str::<Value>(a).ok());
    let patch = p
        .get("input")
        .or_else(|| arguments.as_ref()?.get("input"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut lines = patch.lines().peekable();
    while let Some(line) = lines.next() {
        let (rest, action) = if let Some(r) = line.strip_prefix("*** Add File: ") {
            (r, "created")
        } else if let Some(r) = line.strip_prefix("*** Update File: ") {
            if let Some(dest) = lines.peek().and_then(|l| l.strip_prefix("*** Move to: ")) {
                out.push((
                    Path::new(cwd).join(r.trim()).display().to_string(),
                    "deleted",
                ));
                lines.next();
                (dest, "created")
            } else {
                (r, "edited")
            }
        } else if let Some(r) = line.strip_prefix("*** Delete File: ") {
            (r, "deleted")
        } else {
            continue;
        };
        out.push((
            Path::new(cwd).join(rest.trim()).display().to_string(),
            action,
        ));
    }
    out
}

/// Successful apply_patch outputs in Codex transcripts are either text or a JSON
/// envelope carrying the process exit code and output.
fn patch_succeeded(output: &Value) -> bool {
    if let Some(code) = output
        .pointer("/metadata/exit_code")
        .or_else(|| output.get("exit_code"))
        .and_then(Value::as_i64)
    {
        return code == 0;
    }
    if let Some(items) = output.as_array() {
        return items
            .iter()
            .filter_map(|v| v.get("text"))
            .any(patch_succeeded);
    }
    let Some(s) = output
        .as_str()
        .or_else(|| output.get("output").and_then(Value::as_str))
    else {
        return false;
    };
    let s = s.trim_start();
    if s.starts_with(['{', '[']) {
        return serde_json::from_str::<Value>(s).is_ok_and(|v| patch_succeeded(&v));
    }
    s.starts_with("Success. Updated the following files:")
}

/// Keep proposed writes private until the matching tool result confirms success.
fn confirmed_writes(
    v: &Value,
    cwd: &str,
    pending: &mut HashMap<String, Vec<Change>>,
) -> Vec<Change> {
    let mut confirmed = Vec::new();
    match v["type"].as_str() {
        Some("assistant" | "user") => {
            let Some(parts) = v.pointer("/message/content").and_then(Value::as_array) else {
                return confirmed;
            };
            for p in parts {
                match p["type"].as_str() {
                    Some("tool_use") => {
                        let action = match p["name"].as_str() {
                            Some("Write") => "created",
                            Some("Edit" | "MultiEdit" | "NotebookEdit") => "edited",
                            _ => continue,
                        };
                        if let (Some(id), Some(path)) = (
                            p["id"].as_str(),
                            p.pointer("/input/file_path")
                                .or_else(|| p.pointer("/input/notebook_path"))
                                .and_then(Value::as_str),
                        ) {
                            pending.insert(id.to_owned(), vec![(path.to_owned(), action)]);
                        }
                    }
                    Some("tool_result") => {
                        if let Some(paths) =
                            p["tool_use_id"].as_str().and_then(|id| pending.remove(id))
                            && p["is_error"] != true
                        {
                            confirmed.extend(paths);
                        }
                    }
                    _ => {}
                }
            }
        }
        Some("response_item" | "event_msg") => {
            let p = &v["payload"];
            let Some(id) = p["call_id"].as_str() else {
                return confirmed;
            };
            match p["type"].as_str() {
                Some("custom_tool_call" | "function_call") if p["name"] == "apply_patch" => {
                    pending.insert(id.to_owned(), patch_paths(p, cwd));
                }
                Some("patch_apply_end" | "custom_tool_call_output" | "function_call_output") => {
                    if let Some(paths) = pending.remove(id)
                        && (p["success"] == true || patch_succeeded(&p["output"]))
                    {
                        confirmed.extend(paths);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    confirmed
}

/// Antigravity records results without call ids: each `GENERIC` step answers the
/// next tool call of the preceding `PLANNER_RESPONSE`, in order. A result with an
/// error, or none at all, keeps the write unconfirmed.
fn agy_confirmed_writes(
    v: &Value,
    pending: &mut std::collections::VecDeque<Option<Change>>,
) -> Vec<Change> {
    match v["type"].as_str() {
        Some("PLANNER_RESPONSE") => {
            pending.clear();
            for call in v["tool_calls"].as_array().into_iter().flatten() {
                let action = match call["name"].as_str() {
                    Some("write_file") => Some("created"),
                    Some("edit_file") => Some("edited"),
                    _ => None,
                };
                let args = crate::board::transcript::agy_args(call.get("args"));
                let path = args
                    .get("Path")
                    .and_then(Value::as_str)
                    .filter(|p| Path::new(p).is_absolute());
                pending.push_back(action.zip(path).map(|(a, p)| (p.to_owned(), a)));
            }
            Vec::new()
        }
        // A step still running reports again when it is done.
        Some("GENERIC") if matches!(v["status"].as_str(), Some("RUNNING" | "PENDING")) => {
            Vec::new()
        }
        Some("GENERIC") => {
            let failed = v["error"].as_str().is_some_and(|e| !e.is_empty());
            match pending.pop_front().flatten() {
                Some(change) if !failed => vec![change],
                _ => Vec::new(),
            }
        }
        Some("USER_INPUT") => {
            pending.clear();
            Vec::new()
        }
        _ => Vec::new(),
    }
}

#[derive(Default)]
struct ListedPaths {
    /// By [`file_key`].
    artifacts: HashSet<String>,
    extensions: HashSet<PathBuf>,
}

fn allowed() -> &'static Mutex<ListedPaths> {
    static A: OnceLock<Mutex<ListedPaths>> = OnceLock::new();
    A.get_or_init(Default::default)
}

/// One confirmed file change in a transcript.
struct FileWrite {
    instant: chrono::DateTime<chrono::Utc>,
    at: String,
    /// One spelling per file (see `file_writes`).
    path: String,
    action: &'static str,
}

/// The confirmed file changes in one transcript, in transcript order.
fn file_writes(path: &Path, modified: SystemTime, cwd: &str) -> Vec<FileWrite> {
    let mut out = Vec::new();
    let Ok(file) = File::open(path) else {
        return out;
    };
    let mut pending = HashMap::new();
    let mut agy_pending = std::collections::VecDeque::new();
    for line in transcript_lines(BufReader::new(file), LINE_CAP, || false) {
        // Only tool calls and their results can matter; skip parsing the rest.
        let mentions = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        if !(mentions(b"\"tool_use")
            || mentions(b"call_id")
            || mentions(b"PLANNER_RESPONSE")
            || mentions(b"GENERIC")
            || mentions(b"USER_INPUT"))
        {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let changes = if v.get("step_index").is_some() {
            agy_confirmed_writes(&v, &mut agy_pending)
        } else {
            confirmed_writes(&v, cwd, &mut pending)
        };
        if changes.is_empty() {
            continue;
        }
        let (instant, at) = v
            .get("timestamp")
            .or_else(|| v.get("created_at"))
            .and_then(Value::as_str)
            .and_then(|s| {
                chrono::DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|t| (t.to_utc(), s.to_owned()))
            })
            .unwrap_or_else(|| (chrono::DateTime::from(modified), rfc3339(modified)));
        for (p, action) in changes {
            // One spelling per file: Codex patches name `src/x.rs` under a
            // `C:\...` folder, Claude names the same file with backslashes.
            let p = Path::new(&p)
                .components()
                .collect::<PathBuf>()
                .display()
                .to_string();
            out.push(FileWrite {
                instant,
                at: at.clone(),
                path: p,
                action,
            });
        }
    }
    out
}

type WritesCache = Mutex<HashMap<PathBuf, (u64, SystemTime, String, Arc<Vec<FileWrite>>)>>;

/// `file_writes`, cached by (size, mtime, folder): reading every transcript of the
/// last weeks takes a minute on a large history, so only changed files are read again.
fn file_writes_cached(path: &Path, modified: SystemTime, cwd: &str) -> Arc<Vec<FileWrite>> {
    static CACHE: OnceLock<WritesCache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if let Ok(c) = cache.lock()
        && let Some((l, m, folder, writes)) = c.get(path)
        && (*l, *m, folder.as_str()) == (len, modified, cwd)
    {
        return writes.clone();
    }
    let writes = Arc::new(file_writes(path, modified, cwd));
    if let Ok(mut c) = cache.lock() {
        if c.len() > 20_000 {
            c.clear();
        }
        c.insert(
            path.to_path_buf(),
            (len, modified, cwd.to_owned(), writes.clone()),
        );
    }
    writes
}

/// What `GET /api/artifacts?page=true` answers.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ArtifactPage {
    pub items: Vec<Artifact>,
    /// Matching files before the limit.
    pub total: usize,
    /// More session records changed in the period than are read, so files may be missing.
    pub partial: bool,
}

/// Transcripts read for one listing, newest first: this many sessions, as many Claude
/// subagent records and as many Antigravity conversations.
const RECORDS_READ: usize = 400;

/// The last change of each file, by path.
/// One key per file: Windows tells no `C:\Repo` from `c:\repo`.
fn file_key(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    let path = path.to_lowercase().replace('/', r"\");
    match path.strip_prefix(r"\\?\") {
        Some(share) if share.starts_with(r"unc\") => format!(r"\\{}", &share[4..]),
        Some(plain) => plain.to_owned(),
        None => path,
    }
}

type Latest = HashMap<String, (chrono::DateTime<chrono::Utc>, Artifact)>;

/// Take over the changes that are newer than what is known of their file, as those of
/// the session given by provider, id, title and folder.
fn keep_latest(
    latest: &mut Latest,
    writes: &[FileWrite],
    (provider, id, title, cwd): (&'static str, &str, &str, &str),
) {
    let title = summary(title, 80);
    for write in writes {
        let file = file_key(&write.path);
        if latest.get(&file).is_some_and(|(t, _)| *t > write.instant) {
            continue;
        }
        let name = Path::new(&write.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| write.path.clone());
        let artifact = Artifact {
            exists: false,
            name,
            path: write.path.clone(),
            action: write.action,
            provider,
            session_id: id.to_owned(),
            session_title: title.clone(),
            cwd: cwd.to_owned(),
            at: write.at.clone(),
        };
        latest.insert(file, (write.instant, artifact));
    }
}

/// Files agents wrote in sessions changed within `days`, one row per path. The flag:
/// more records changed in the period than `cap` allows to read.
fn written_files(roots: &Roots, days: u64, cap: usize) -> (Latest, bool) {
    let since = SystemTime::now() - Duration::from_secs(days.clamp(1, 90) * 86_400);
    let mut latest = Latest::new();
    let mut partial = false;
    let files = all_files(roots);
    let mut codex_paths: Option<HashMap<String, &Path>> = None;
    for (read, (kind, path, modified)) in files.iter().enumerate() {
        if *modified < since {
            break;
        }
        if read >= cap {
            partial = true;
            break;
        }
        let Some(mut info) = light(roots, *kind, path) else {
            continue;
        };
        let writes = file_writes_cached(path, *modified, &info.cwd);
        if writes.is_empty() {
            continue;
        }
        // A Codex subagent has a rollout of its own: list its files under the session
        // that started it, as far up as the rollouts are still there.
        let mut seen = HashSet::new();
        while info.subagent && seen.insert(info.id.clone()) {
            let paths = codex_paths.get_or_insert_with(|| {
                let mut paths = HashMap::new();
                for (_, path, _) in files.iter().filter(|f| f.0 == LogKind::Codex) {
                    paths.entry(codex_filename_id(path)).or_insert(&**path);
                }
                paths
            });
            let Some(parent) = paths
                .get(&info.parent)
                .and_then(|path| light(roots, LogKind::Codex, path))
            else {
                break;
            };
            info = parent;
        }
        let session = (provider_name(*kind), &*info.id, &*info.title, &*info.cwd);
        keep_latest(&mut latest, &writes, session);
    }
    // Claude subagents write beside their session, whose own transcript can be older.
    let mut children: Vec<_> = files
        .iter()
        .filter(|f| f.0 == LogKind::Claude)
        .flat_map(|(_, session, _)| {
            subagent_files(session)
                .into_iter()
                .filter(|child| child.2 >= since)
                .map(move |(_, path, modified)| (path, modified, session))
        })
        .collect();
    children.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));
    partial |= children.len() > cap;
    for (path, modified, session) in children.into_iter().take(cap) {
        let writes = file_writes_cached(&path, modified, "");
        if !writes.is_empty()
            && let Some(info) = light(roots, LogKind::Claude, session)
        {
            let session = ("claude", &*info.id, &*info.title, &*info.cwd);
            keep_latest(&mut latest, &writes, session);
        }
    }
    let mut agy = crate::board::antigravity::transcripts_since(roots, since);
    agy.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));
    partial |= agy.len() > cap;
    let kept = crate::conversations::kept_titles(crate::board::antigravity::PROVIDER);
    for (path, modified, cwd) in agy.into_iter().take(cap) {
        // `brain/<id>/.system_generated/logs/transcript.jsonl`
        let Some(id) = path
            .ancestors()
            .nth(3)
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
        else {
            continue;
        };
        let writes = file_writes_cached(&path, modified, &cwd);
        if writes.is_empty() {
            continue;
        }
        let (id, title) = crate::board::antigravity::main_conversation(&path, &id);
        let title = kept.get(&id).cloned().unwrap_or(title);
        let provider = crate::board::antigravity::PROVIDER;
        keep_latest(&mut latest, &writes, (provider, &id, &title, &cwd));
    }
    (latest, partial)
}

/// The newest `limit` of the files whose path or session title contains `query`
/// (case-insensitive; empty: every file).
fn artifact_page(latest: Latest, query: &str, limit: usize) -> (Vec<Artifact>, usize) {
    let plain = |text: &str| {
        let text = text.to_lowercase();
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text
        }
    };
    let query = plain(query.trim());
    let mut list: Vec<_> = latest
        .into_values()
        .filter(|(_, a)| {
            query.is_empty()
                || plain(&a.path).contains(&query)
                || plain(&a.session_title).contains(&query)
        })
        .collect();
    let total = list.len();
    list.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    list.truncate(limit.clamp(1, 1000));
    let items = list
        .into_iter()
        .map(|(_, mut a)| {
            a.exists = Path::new(&a.path).is_file();
            a
        })
        .collect();
    (items, total)
}

/// `GET /api/artifacts`
pub fn artifacts(days: u64, query: &str, limit: usize) -> ArtifactPage {
    let roots = Roots::from_settings(&crate::settings::current());
    listed_artifacts(&roots, days, query, limit)
}

fn listed_artifacts(roots: &Roots, days: u64, query: &str, limit: usize) -> ArtifactPage {
    let (latest, partial) = written_files(roots, days, RECORDS_READ);
    // Every file found, not only the page: a search in one window must not take away
    // the files another window lists.
    if let Ok(mut allowed) = allowed().lock() {
        allowed.artifacts = latest.keys().cloned().collect();
    }
    let (items, total) = artifact_page(latest, query, limit);
    ArtifactPage {
        items,
        total,
        partial,
    }
}

// ── skills and plugins ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Extension {
    /// `claude`, `codex` or `antigravity`.
    pub agent: &'static str,
    /// `skill` or `plugin`.
    pub kind: &'static str,
    pub name: String,
    pub description: String,
    pub path: String,
    /// Plugins: whether Claude Code has it turned on (`enabledPlugins`); skills: always.
    pub enabled: bool,
    /// Installed by SeeAgents itself.
    pub ours: bool,
}

/// The text of a front matter value written as a YAML block: `value` is what follows the
/// key (`>`, `>-`, `|`, `|2-`, …) and the indented lines are taken from `lines`. `None`:
/// an ordinary value. Lists show it in a line or two, so blank lines and deeper
/// indentation are not kept.
pub(crate) fn yaml_block(
    value: &str,
    lines: &mut std::iter::Peekable<std::str::Lines>,
) -> Option<String> {
    let head = value.split(" #").next().unwrap_or_default().trim();
    let (join, marks) = match head.strip_prefix('>') {
        Some(marks) => (" ", marks),
        None => ("\n", head.strip_prefix('|')?),
    };
    if !marks.chars().all(|c| matches!(c, '+' | '-' | '1'..='9')) {
        return None;
    }
    let mut text = Vec::new();
    while let Some(line) =
        lines.next_if(|l| l.trim().is_empty() || l.starts_with(char::is_whitespace))
    {
        text.push(line.trim());
    }
    text.retain(|l| !l.is_empty());
    Some(text.join(join))
}

/// `name` and `description` from a SKILL.md front matter.
fn skill_meta(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines().peekable();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut desc) = (None, None);
    while let Some(line) = lines.next() {
        if line.trim() == "---" {
            break;
        }
        let unquote = |s: &str| {
            let t = s.trim();
            if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
                // YAML double-quoted: undo its escapes.
                t[1..t.len() - 1]
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\")
            } else {
                t.trim_matches('\'').to_owned()
            }
        };
        if let Some(v) = line.strip_prefix("name:") {
            name = Some(unquote(v));
        } else if let Some(v) = line.strip_prefix("description:") {
            desc = Some(yaml_block(v, &mut lines).unwrap_or_else(|| unquote(v)));
        }
    }
    (name, desc)
}

/// Skill folders (a SKILL.md inside) under `root`, two levels deep at most.
fn skills_in(root: &Path, agent: &'static str, out: &mut Vec<Extension>) {
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let file = p.join("SKILL.md");
            if let Ok(text) = std::fs::read_to_string(&file) {
                let (name, desc) = skill_meta(&text);
                let name = name.unwrap_or_else(|| e.file_name().to_string_lossy().into_owned());
                out.push(Extension {
                    agent,
                    kind: "skill",
                    ours: name.starts_with("seeagents"),
                    description: summary(&desc.unwrap_or_default(), 240),
                    name,
                    path: p.display().to_string(),
                    enabled: true,
                });
            } else if depth < 2 {
                stack.push((p, depth + 1));
            }
        }
    }
}

/// Claude Code plugins from `~/.claude/plugins/installed_plugins.json` (with their
/// `.claude-plugin/plugin.json`), turned on per `enabledPlugins` in settings.json.
fn claude_plugins(claude: &Path, out: &mut Vec<Extension>) {
    let enabled: HashMap<String, bool> = std::fs::read_to_string(claude.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("enabledPlugins").cloned())
        .and_then(|e| serde_json::from_value(e).ok())
        .unwrap_or_default();
    let Some(installed) = std::fs::read_to_string(claude.join("plugins/installed_plugins.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return;
    };
    let Some(map) = installed.get("plugins").and_then(|p| p.as_object()) else {
        return;
    };
    for (key, entries) in map {
        let entry = entries
            .as_array()
            .and_then(|a| a.first())
            .unwrap_or(entries);
        let path = entry
            .get("installPath")
            .and_then(|p| p.as_str())
            .unwrap_or_default()
            .to_owned();
        let manifest = std::fs::read_to_string(Path::new(&path).join(".claude-plugin/plugin.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let field = |k: &str| {
            manifest
                .as_ref()
                .and_then(|m| m.get(k))
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        };
        out.push(Extension {
            agent: "claude",
            kind: "plugin",
            name: field("name").unwrap_or_else(|| key.split('@').next().unwrap_or(key).to_owned()),
            description: summary(&field("description").unwrap_or_default(), 240),
            enabled: enabled.get(key).copied().unwrap_or(false),
            ours: false,
            path,
        });
    }
}

/// Everything under one home directory (tests pass a temporary one).
pub fn extensions_in(home: &Path) -> Vec<Extension> {
    let mut out = Vec::new();
    let claude = home.join(".claude");
    claude_plugins(&claude, &mut out);
    skills_in(&claude.join("skills"), "claude", &mut out);
    skills_in(&home.join(".codex/skills"), "codex", &mut out);
    skills_in(&home.join(".gemini/config/skills"), "antigravity", &mut out);
    let mut seen = HashSet::new();
    out.retain(|e| seen.insert((e.agent, e.kind, e.name.clone())));
    out.sort_by(|a, b| {
        (a.agent, a.kind, a.name.to_lowercase()).cmp(&(b.agent, b.kind, b.name.to_lowercase()))
    });
    out
}

/// `GET /api/extensions`
pub fn extensions() -> Vec<Extension> {
    let list = dirs::home_dir()
        .map(|home| extensions_in(&home))
        .unwrap_or_default();
    if let Ok(mut allowed) = allowed().lock() {
        allowed.extensions = list.iter().map(|e| PathBuf::from(&e.path)).collect();
    }
    list
}

// ── open / reveal ─────────────────────────────────────────────────────────────

/// Open a listed file with its default app, or show it in Finder / Explorer.
pub fn open_listed(path: &str, reveal: bool) -> Result<(), String> {
    let p = PathBuf::from(path);
    let listed = allowed()
        .lock()
        // Agents write files: a folder now at such a path (an app bundle) is not one.
        .map(|a| {
            (a.artifacts.contains(&file_key(path)) && p.is_file()) || a.extensions.contains(&p)
        })
        .unwrap_or(false);
    if !listed || !p.exists() {
        return Err("not_listed".into());
    }
    if !reveal {
        return open::that_detached(&p).map_err(|e| format!("open failed: {e}"));
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&p)
            .status();
        #[cfg(target_os = "windows")]
        let status = {
            use std::os::windows::process::CommandExt;
            // Explorer wants the quotes around the path only. A file name has none itself.
            std::process::Command::new("explorer")
                .raw_arg(format!("/select,\"{}\"", p.display()))
                .status()
        };
        status
            .map(|_| ())
            .map_err(|e| format!("reveal failed: {e}"))
    }
    // Elsewhere: open the containing folder (no binding is left unused on Linux).
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let dir = if p.is_dir() {
            p.clone()
        } else {
            p.parent().map(Path::to_path_buf).unwrap_or(p.clone())
        };
        open::that_detached(dir).map_err(|e| format!("open failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, lines: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(path, body).unwrap();
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("seeagents-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(dir: &Path) -> Roots {
        let claude = dir.join("claude");
        let codex = dir.join("codex");
        let work = dir.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("main.rs"), "fn main() {}").unwrap();
        write(
            &claude.join("-work/aaaa-1111.jsonl"),
            &[
                serde_json::json!({"type":"user","sessionId":"aaaa-1111","cwd": work.display().to_string(),
                    "timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"Fix the 로그인 page"}}),
                serde_json::json!({"type":"assistant","timestamp":"2026-01-01T00:01:00Z","message":{"role":"assistant","content":[
                    {"type":"text","text":"I changed the login handler so the token is refreshed."},
                    {"type":"tool_use","id":"write","name":"Write","input":{"file_path": work.join("main.rs").display().to_string(),"content":"x"}},
                    {"type":"tool_use","id":"edit","name":"Edit","input":{"file_path":"/gone/old.rs","old_string":"a","new_string":"b"}}
                ]}}),
                serde_json::json!({"type":"user","timestamp":"2026-01-01T10:01:00+09:00","message":{"content":[
                    {"type":"tool_result","tool_use_id":"write","content":"ok"},
                    {"type":"tool_result","tool_use_id":"edit","content":"ok"}
                ]}}),
            ],
        );
        write(
            &codex.join("2026/01/02/rollout-2026-01-02T00-00-00-bbbb-2222.jsonl"),
            &[
                serde_json::json!({"type":"session_meta","payload":{"id":"bbbb-2222","cwd": work.display().to_string()}}),
                serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":"Add dark mode"}]}}),
                serde_json::json!({"type":"response_item","timestamp":"2026-01-02T00:05:00Z","payload":{"type":"custom_tool_call","call_id":"patch","name":"apply_patch",
                    "input":"*** Begin Patch\n*** Add File: src/theme.css\n+body{}\n*** End Patch"}}),
                serde_json::json!({"type":"response_item","timestamp":"2026-01-01T03:05:01Z","payload":{
                    "type":"custom_tool_call_output","call_id":"patch","output":"Success. Updated the following files:\nA src/theme.css"}}),
            ],
        );
        Roots {
            claude_projects: Some(claude),
            codex_sessions: Some(codex),
            ..Roots::default()
        }
    }

    #[test]
    fn a_message_typed_while_claude_works_is_searchable() {
        let row = |origin: &str| {
            serde_json::json!({"type": "attachment", "attachment": {"type": "queued_command",
                "commandMode": "prompt", "origin": {"kind": origin}, "prompt": "also check the tests"}})
        };
        assert_eq!(
            message_texts(&row("human")),
            [("user", "also check the tests".to_owned())]
        );
        assert!(message_texts(&row("peer")).is_empty());
    }

    #[test]
    fn skips_oversized_records_and_checks_deadline_mid_record() {
        let bytes = b"1234567890\n12345\nok";
        let reader = || BufReader::with_capacity(2, &bytes[..]);
        let lines: Vec<_> = transcript_lines(reader(), 5, || false).collect();
        assert_eq!(lines, [b"12345".as_slice(), b"ok".as_slice()]);
        let mut polls = 0;
        assert!(
            transcript_lines(reader(), 5, || {
                polls += 1;
                polls == 3
            })
            .next()
            .is_none()
        );
        assert_eq!(polls, 3);
    }

    #[test]
    fn search_respects_roles_and_expanded_lowercase_matches() {
        let text = format!("{}findme", "İ".repeat(100));
        assert!(snippet_of(&text, "findme", 20).contains("findme"));
        for role in ["system", "developer"] {
            let record = serde_json::json!({"type":"response_item", "payload":{
                "type":"message", "role":role, "content":"internal"}});
            assert!(message_texts(&record).is_empty());
        }
    }

    #[test]
    fn patch_move_records_source_and_destination() {
        let p = serde_json::json!({"input":"*** Update File: old.rs\n*** Move to: new.rs\n*** Update File: keep.rs"});
        assert_eq!(
            patch_paths(&p, ""),
            vec![
                ("old.rs".into(), "deleted"),
                ("new.rs".into(), "created"),
                ("keep.rs".into(), "edited")
            ]
        );
    }

    #[test]
    fn failed_or_unconfirmed_calls_do_not_become_artifacts() {
        use serde_json::json;
        let mut pending = HashMap::new();
        let mut changes = Vec::new();
        for record in [
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Write","id":"a","input":{"file_path":"a"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","is_error":true}]}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"b","input":"*** Add File: b"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"b","output":{"metadata":{"exit_code":1},"output":"failed"}}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"c","input":"*** Add File: c"}}),
        ] {
            changes.extend(confirmed_writes(&record, "/work", &mut pending));
        }
        assert!(changes.is_empty());
        let success = json!({"type":"event_msg","payload":{"type":"patch_apply_end","call_id":"c","success":true}});
        assert_eq!(
            confirmed_writes(&success, "/work", &mut pending),
            vec![(
                Path::new("/work").join("c").display().to_string(),
                "created"
            )]
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn refreshing_artifacts_revokes_paths_missing_from_the_new_list() {
        let dir = tmp("artifacts-revoke");
        let roots = sample(&dir);
        let file = dir.join("work/main.rs");
        // Also a file the page itself leaves out.
        listed_artifacts(&roots, 1, "theme.css", 1);
        assert!(
            allowed()
                .lock()
                .unwrap()
                .artifacts
                .contains(&file_key(file.to_str().unwrap()))
        );
        listed_artifacts(&Roots::default(), 1, "", 50);
        assert!(file.is_file());
        assert_eq!(
            open_listed(file.to_str().unwrap(), false),
            Err("not_listed".into())
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_finds_message_text_not_tool_payloads() {
        let dir = tmp("search");
        let roots = sample(&dir);
        let page = search_from(&roots, "token refreshed", 10, Duration::from_secs(5));
        assert_eq!(page.hits.len(), 1);
        let h = &page.hits[0];
        assert_eq!(
            (h.provider, h.id.as_str(), h.role),
            ("claude", "aaaa-1111", "assistant")
        );
        assert!(h.snippet.contains("token is refreshed"), "{}", h.snippet);
        // Korean, mixed case, and Codex messages.
        assert_eq!(
            search_from(&roots, "로그인", 10, Duration::from_secs(5))
                .hits
                .len(),
            1
        );
        let dark = search_from(&roots, "DARK mode", 10, Duration::from_secs(5));
        assert_eq!(dark.hits[0].id, "bbbb-2222");
        // A word that only appears inside a tool call is not a message hit.
        assert!(
            search_from(&roots, "theme.css", 10, Duration::from_secs(5))
                .hits
                .is_empty()
        );
        assert!(
            search_from(&roots, " ", 10, Duration::from_secs(5))
                .hits
                .is_empty()
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn artifacts_list_files_agents_wrote() {
        let dir = tmp("artifacts");
        let roots = sample(&dir);
        let list = files(&roots, 90);
        let by: HashMap<&str, &Artifact> = list.iter().map(|a| (a.name.as_str(), a)).collect();
        assert_eq!(by["main.rs"].action, "created");
        assert!(by["main.rs"].exists);
        assert_eq!(by["old.rs"].action, "edited");
        assert!(!by["old.rs"].exists);
        let theme = by["theme.css"];
        assert_eq!(theme.provider, "codex");
        assert!(
            Path::new(&theme.path).ends_with("work/src/theme.css"),
            "{}",
            theme.path
        );
        #[cfg(windows)]
        assert!(!theme.path.contains('/'), "{}", theme.path);
        // 03:05Z is later than 10:01+09:00 on the same date.
        assert_eq!(list[0].name, "theme.css");
        fs::remove_dir_all(&dir).ok();
    }

    fn files(roots: &Roots, days: u64) -> Vec<Artifact> {
        artifact_page(written_files(roots, days, RECORDS_READ).0, "", 50).0
    }

    #[test]
    fn a_cut_list_says_so_and_a_search_covers_what_it_leaves_out() {
        let dir = tmp("artifacts-cut");
        let roots = sample(&dir);
        let page = |query: &str| {
            let (latest, partial) = written_files(&roots, 14, RECORDS_READ);
            assert!(!partial);
            let (items, total) = artifact_page(latest, query, 1);
            let names: Vec<_> = items.into_iter().map(|a| a.name).collect();
            (names, total)
        };
        assert_eq!(page(""), (vec!["theme.css".to_owned()], 3));
        assert_eq!(page(" OLD.rs "), (vec!["old.rs".to_owned()], 1));
        // By session title too.
        assert_eq!(page("로그인").1, 2);
        assert_eq!(page("nothing"), (vec![], 0));
        // Records past the cap are not read, and that is reported.
        let (latest, partial) = written_files(&roots, 14, 1);
        assert!(partial && latest.len() < 3);
        for name in ["agent-a.jsonl", "agent-b.jsonl"] {
            let path = dir.join("claude/-work/aaaa-1111/subagents").join(name);
            write(&path, &claude_write("/w/x.rs", "2026-01-03T00:00:00Z"));
        }
        assert!(!written_files(&roots, 14, 2).1);
        write(
            &dir.join("claude/-work/aaaa-1111/subagents/agent-c.jsonl"),
            &claude_write("/w/y.rs", "2026-01-03T00:00:00Z"),
        );
        assert!(written_files(&roots, 14, 2).1);
        fs::remove_dir_all(&dir).ok();
    }

    /// One confirmed Claude `Write` of `file` at `at`.
    fn claude_write(file: &str, at: &str) -> [Value; 2] {
        [
            serde_json::json!({"type":"assistant","timestamp":at,"message":{"content":[
                {"type":"tool_use","id":"w","name":"Write","input":{"file_path":file,"content":"x"}}]}}),
            serde_json::json!({"type":"user","timestamp":at,"message":{"content":[
                {"type":"tool_result","tool_use_id":"w","content":"ok"}]}}),
        ]
    }

    #[test]
    fn files_of_subagents_are_listed_under_their_parent_session() {
        use serde_json::json;
        let dir = tmp("artifacts-subagents");
        let (claude, codex) = (dir.join("claude"), dir.join("codex"));
        let session = claude.join("-work/main-1.jsonl");
        let mut rows = vec![
            json!({"type":"user","sessionId":"main-1","cwd":"/work","message":{"role":"user","content":"Build the parser"}}),
        ];
        rows.extend(claude_write("/work/both.rs", "2026-01-01T00:00:00Z"));
        write(&session, &rows);
        // The session itself was last written before the period; its subagent was not.
        let old = SystemTime::now() - Duration::from_secs(30 * 86_400);
        let file = fs::OpenOptions::new().write(true).open(&session).unwrap();
        file.set_modified(old).unwrap();
        let mut child = claude_write("/work/both.rs", "2026-01-02T00:00:00Z").to_vec();
        child.extend(claude_write("/work/child.rs", "2026-01-01T12:00:00Z"));
        write(
            &claude.join("-work/main-1/subagents/agent-a1.jsonl"),
            &child,
        );
        let rollout = |id: &str| codex.join(format!("rollout-2026-01-02T00-00-00-{id}.jsonl"));
        let (parent, sub) = (
            "0198f000-0000-7000-8000-000000000001",
            "0198f000-0000-7000-8000-000000000002",
        );
        write(
            &rollout(parent),
            &[
                json!({"type":"session_meta","payload":{"id":parent,"cwd":"/work"}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"Style the page"}}),
            ],
        );
        write(
            &rollout(sub),
            &[
                json!({"type":"session_meta","payload":{"id":sub,"cwd":"/work/sub","thread_source":"subagent","parent_thread_id":parent}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"Do the colors"}}),
                json!({"type":"response_item","timestamp":"2026-01-02T00:05:00Z","payload":{"type":"custom_tool_call","call_id":"p","name":"apply_patch",
                    "input":"*** Begin Patch\n*** Add File: theme.css\n+x\n*** End Patch"}}),
                json!({"type":"event_msg","timestamp":"2026-01-02T00:05:01Z","payload":{"type":"patch_apply_end","call_id":"p","success":true}}),
            ],
        );
        let roots = Roots {
            claude_projects: Some(claude),
            codex_sessions: Some(codex),
            ..Roots::default()
        };
        let list = files(&roots, 14);
        let rows: Vec<_> = list
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.session_id.as_str(),
                    a.session_title.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("theme.css", parent, "Style the page"),
                ("both.rs", "main-1", "Build the parser"),
                ("child.rs", "main-1", "Build the parser"),
            ]
        );
        assert!(Path::new(&list[0].path).ends_with("work/sub/theme.css"));
        assert_eq!(list[1].at, "2026-01-02T00:00:00Z");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn antigravity_writes_are_artifacts_once_their_result_succeeds() {
        let dir = tmp("artifacts-agy");
        let root = dir.join("antigravity");
        let work = dir.join("work");
        fs::create_dir_all(&work).unwrap();
        let made = work.join("made.rs");
        fs::write(&made, "x").unwrap();
        let quoted = |p: &Path| Value::String(Value::String(p.display().to_string()).to_string());
        let call =
            |name: &str, p: &Path| serde_json::json!({"name": name, "args": {"Path": quoted(p)}});
        write(
            &root.join("brain/agy-1/.system_generated/logs/transcript.jsonl"),
            &[
                serde_json::json!({"step_index":0,"type":"USER_INPUT","source":"USER_EXPLICIT",
                    "created_at":"2026-01-01T00:00:00Z","content":"<USER_REQUEST>go</USER_REQUEST>"}),
                serde_json::json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-01T00:01:00Z",
                    "tool_calls":[{"name":"update_focus","args":{}}, call("write_file", &made),
                        call("edit_file", &work.join("failed.rs"))]}),
                serde_json::json!({"step_index":2,"type":"GENERIC","created_at":"2026-01-01T00:01:01Z","status":"RUNNING","content":"progress"}),
                serde_json::json!({"step_index":2,"type":"GENERIC","created_at":"2026-01-01T00:01:01Z","status":"DONE","content":"OK"}),
                serde_json::json!({"step_index":3,"type":"GENERIC","created_at":"2026-01-01T00:01:02Z","content":"Created"}),
                serde_json::json!({"step_index":4,"type":"GENERIC","created_at":"2026-01-01T00:01:03Z","content":"","error":"no match"}),
                serde_json::json!({"step_index":5,"type":"PLANNER_RESPONSE","created_at":"2026-01-01T00:02:00Z",
                    "tool_calls":[call("edit_file", &work.join("unanswered.rs"))]}),
            ],
        );
        let roots = Roots {
            antigravity: vec![root],
            ..Roots::default()
        };
        let list = files(&roots, 90);
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["made.rs"], "{names:?}");
        assert_eq!(list[0].provider, "antigravity");
        assert_eq!(list[0].session_id, "agy-1");
        assert_eq!(list[0].action, "created");
        assert_eq!(list[0].at, "2026-01-01T00:01:02Z");
        assert!(list[0].exists);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn artifact_scans_are_cached_until_the_transcript_changes() {
        let dir = tmp("artifacts-cache");
        let path = dir.join("s.jsonl");
        let modified = SystemTime::now();
        let line = |id: &str, file: &str| {
            [
                serde_json::json!({"type":"assistant","timestamp":"2026-01-01T00:01:00Z","message":{"content":[
                    {"type":"tool_use","id":id,"name":"Write","input":{"file_path":file,"content":"x"}}]}}),
                serde_json::json!({"type":"user","timestamp":"2026-01-01T00:02:00Z","message":{"content":[
                    {"type":"tool_result","tool_use_id":id,"content":"ok"}]}}),
            ]
        };
        write(&path, &line("a", "/w/a.rs"));
        let first = file_writes_cached(&path, modified, "/w");
        assert_eq!(first.len(), 1);
        assert!(
            Arc::ptr_eq(&first, &file_writes_cached(&path, modified, "/w")),
            "an unchanged transcript is not read again"
        );
        let mut both = line("a", "/w/a.rs").to_vec();
        both.extend(line("b", "/w/b.rs"));
        write(&path, &both);
        let grown = file_writes_cached(&path, modified, "/w");
        assert_eq!(grown.len(), 2, "a grown transcript is read again");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extensions_list_skills_and_plugins() {
        let home = tmp("ext");
        let skill = |dir: PathBuf, name: &str, desc: &str| {
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: \"{desc}\"\n---\nbody"),
            )
            .unwrap();
        };
        skill(
            home.join(".claude/skills/seeagents-delegate"),
            "seeagents-delegate",
            r#"Hand work over \"quoted\""#,
        );
        skill(
            home.join(".claude/skills/synced/abc/review"),
            "review",
            "Review code",
        );
        skill(home.join(".codex/skills/notes"), "notes", "Take notes");
        let plug = home.join(".claude/plugins/cache/p1");
        fs::create_dir_all(plug.join(".claude-plugin")).unwrap();
        fs::write(
            plug.join(".claude-plugin/plugin.json"),
            r#"{"name":"diff","description":"Diff tools"}"#,
        )
        .unwrap();
        fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            serde_json::json!({"version":2,"plugins":{"diff@official":[{"installPath": plug.display().to_string()}]}}).to_string(),
        )
        .unwrap();
        fs::write(
            home.join(".claude/settings.json"),
            r#"{"enabledPlugins":{"diff@official":true}}"#,
        )
        .unwrap();
        let list = extensions_in(&home);
        let names: Vec<(&str, &str, &str)> = list
            .iter()
            .map(|e| (e.agent, e.kind, e.name.as_str()))
            .collect();
        assert!(names.contains(&("claude", "plugin", "diff")), "{names:?}");
        assert!(
            names.contains(&("claude", "skill", "review")),
            "nested synced skills: {names:?}"
        );
        assert!(names.contains(&("codex", "skill", "notes")));
        let ours = list
            .iter()
            .find(|e| e.name == "seeagents-delegate")
            .unwrap();
        assert!(ours.ours);
        assert_eq!(ours.description, "Hand work over \"quoted\"");
        assert!(list.iter().find(|e| e.name == "diff").unwrap().enabled);
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_description_written_as_a_yaml_block_is_read() {
        let read = |head: &str, body: &str| {
            let text = format!("---\ndescription: {head}\n{body}name: later\n---\nBody\n");
            let (name, desc) = skill_meta(&text);
            assert_eq!(name.as_deref(), Some("later"), "{text}");
            desc.unwrap()
        };
        let body = "  Review: the diff.\n\n  --- and\n    more\n";
        for head in [">", ">-", ">+", ">2-", "> # note"] {
            assert_eq!(read(head, body), "Review: the diff. --- and more", "{head}");
        }
        for head in ["|", "|-", "|+", "|-2"] {
            assert_eq!(
                read(head, body),
                "Review: the diff.\n--- and\nmore",
                "{head}"
            );
        }
        assert_eq!(read(">-", ""), "");
        assert_eq!(read("|x| of a", ""), "|x| of a");
        assert_eq!(read("Plain", ""), "Plain");
        let windows = "---\r\ndescription: >-\r\n  One\r\n  two\r\n---\r\n";
        assert_eq!(skill_meta(windows).1.as_deref(), Some("One two"));
    }

    #[test]
    fn only_listed_paths_open() {
        assert_eq!(open_listed("/etc/passwd", false), Err("not_listed".into()));
    }
}
