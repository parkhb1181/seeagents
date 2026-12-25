//! Claude Code subagents.
//!
//! On disk: `<projects>/<proj>/<sessionId>/subagents/agent-<agentId>.jsonl`
//! next to `agent-<agentId>.meta.json` (`agentType`, `description`, `spawnDepth`,
//! `finished`, `parentAgentId`, `stoppedByUser`, `model`, ...).

use super::redact::summary;
use super::status::{
    NEEDS_QUIET_REGISTRY_SECONDS, Probe, Reported, STALE_SECONDS, Status, TailState, Writer,
    classify, tail_state_after_gap,
};
use super::tokens::{ClaudeUsage, LogKind, TokenUsage, scan_file_cached_at};
use super::transcript::{bounded_records_with_gap, feed, json_events};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{File, Metadata},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Debug, Clone, Serialize)]
pub struct SubagentSummary {
    pub agent_id: String,
    /// e.g. "general-purpose", "Explore"; "subagent" when the meta file is missing.
    pub agent_type: String,
    pub description: String,
    pub status: Status,
    /// Unlike the board status, excludes completed or stale tentative runs.
    pub actively_running: bool,
    /// `finished` flag from the meta file (absent in older logs = false).
    pub finished: bool,
    pub depth: u32,
    pub parent_agent_id: Option<String>,
    pub model: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: String,
    pub elapsed_seconds: u64,
    pub tool_calls: usize,
    /// De-duplicated estimate for this subagent's own transcript.
    pub tokens: TokenUsage,
    /// One redacted line describing the last event.
    pub now_doing: String,
    /// Working and the call in flight looks something up.
    pub researching: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentMeta {
    pub agent_type: Option<String>,
    pub description: Option<String>,
    pub depth: u32,
    pub finished: bool,
    pub stopped_by_user: bool,
    pub parent_agent_id: Option<String>,
    pub model: Option<String>,
}

pub fn parse_meta(doc: &Value) -> SubagentMeta {
    let text = |key: &str| {
        doc.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    SubagentMeta {
        agent_type: text("agentType"),
        description: text("description"),
        depth: doc.get("spawnDepth").and_then(Value::as_u64).unwrap_or(1) as u32,
        finished: doc
            .get("finished")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        stopped_by_user: doc
            .get("stoppedByUser")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        parent_agent_id: text("parentAgentId"),
        model: text("model"),
    }
}

pub fn iso(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn seconds_between(later: SystemTime, earlier: SystemTime) -> f64 {
    later
        .duration_since(earlier)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn parse_timestamp(raw: &str) -> Option<SystemTime> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .and_then(|d| system_time(d.with_timezone(&Utc)))
}

/// `None` before the Unix epoch: `SystemTime::from` panics on Windows for anything
/// before 1601 (Go's zero time `0001-01-01` turns up in real data).
pub fn system_time(time: DateTime<Utc>) -> Option<SystemTime> {
    let secs = u64::try_from(time.timestamp()).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(
        secs,
        time.timestamp_subsec_nanos(),
    ))
}

/// `<proj>/<sessionId>.jsonl` -> `<proj>/<sessionId>/subagents`
pub fn subagents_dir(session_file: &Path) -> PathBuf {
    session_file.with_extension("").join("subagents")
}

fn agent_id_of(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    if path.extension()?.to_str()? != "jsonl" {
        return None;
    }
    stem.strip_prefix("agent-")
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// Transcript files of every subagent of a session.
pub fn subagent_files(session_file: &Path) -> Vec<(String, PathBuf, SystemTime)> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(subagents_dir(session_file)) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(agent_id) = agent_id_of(&path) else {
            continue;
        };
        let Ok(modified) = entry.metadata().and_then(|m| {
            if m.is_file() && m.len() > 0 {
                m.modified()
            } else {
                Err(std::io::ErrorKind::InvalidData.into())
            }
        }) else {
            continue;
        };
        files.push((agent_id, path, modified));
    }
    files
}

fn read_meta(transcript: &Path) -> Option<SubagentMeta> {
    let meta_path = transcript.with_extension("meta.json");
    if std::fs::metadata(&meta_path).ok()?.len() > 1024 * 1024 {
        return None;
    }
    let raw = std::fs::read_to_string(meta_path).ok()?;
    serde_json::from_str::<Value>(&raw)
        .ok()
        .map(|doc| parse_meta(&doc))
}

/// What is known about the session that owns a subagent.
#[derive(Debug, Clone, Copy)]
pub struct ParentCtx {
    pub writer: Writer,
    /// Registry status of the parent session's process, when it has a live entry.
    pub reported: Option<Reported>,
    /// `sessions.staleMinutes` in seconds.
    pub stale_seconds: f64,
}

impl From<Writer> for ParentCtx {
    fn from(writer: Writer) -> Self {
        Self {
            writer,
            reported: None,
            stale_seconds: STALE_SECONDS,
        }
    }
}

/// Status of a subagent: the meta file is authoritative when it says finished or
/// stopped; otherwise the shared native rules apply. A live PARENT process only
/// vouches for a subagent that wrote recently (it does not keep an abandoned one alive).
///
/// A subagent has no registry entry of its own, so the parent's is borrowed where it
/// is unambiguous: a `busy` parent means nobody is being asked anything, and a
/// `waiting` parent with a permission-gated call outstanding here means this
/// subagent is the one waiting.
pub fn subagent_status(
    meta: &SubagentMeta,
    age_seconds: f64,
    parent: impl Into<ParentCtx>,
    tail: &TailState,
) -> Status {
    let parent = parent.into();
    if meta.finished {
        return Status::Done;
    }
    if meta.stopped_by_user {
        return Status::Stopped;
    }
    let writer = match parent.writer {
        Writer::Alive if age_seconds > parent.stale_seconds => Writer::Absent,
        other => other,
    };
    let probe = Probe {
        age_seconds,
        writer,
        tail,
        reported: None,
        stale_seconds: parent.stale_seconds,
    };
    let asks = tail.pending_tool_call && (tail.pending_gated || tail.pending_question);
    match parent.reported {
        Some(Reported::Busy) => match classify(&probe) {
            Status::Needs => Status::Running,
            other => other,
        },
        Some(Reported::Waiting)
            if writer == Writer::Alive && asks && age_seconds >= NEEDS_QUIET_REGISTRY_SECONDS =>
        {
            Status::Needs
        }
        _ => classify(&probe),
    }
}

/// What the head/tail window of a subagent transcript says (all redacted).
#[derive(Debug, Clone)]
pub(super) struct TailView {
    tail: TailState,
    model: Option<String>,
    now_doing: String,
}

type TailCache = HashMap<PathBuf, (u64, Option<SystemTime>, TailView)>;

pub(super) fn tail_cache() -> &'static Mutex<TailCache> {
    static CACHE: OnceLock<Mutex<TailCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Forget cached (redacted) tail views, e.g. after the redaction setting changed.
pub fn clear_cache() {
    if let Ok(mut guard) = tail_cache().lock() {
        guard.clear();
    }
}

fn tail_view_cached(transcript: &Path, file: &mut File, meta: &Metadata) -> Option<TailView> {
    let cache = tail_cache();

    let signature = (meta.len(), meta.modified().ok());
    if let Some((len, modified, view)) = cache.lock().ok().and_then(|g| g.get(transcript).cloned())
        && (len, modified) == signature
    {
        return Some(view);
    }
    let (items, gap) = bounded_records_with_gap(file, meta.len()).ok()?;
    let events = json_events(&items);
    let view = TailView {
        tail: tail_state_after_gap(&items, gap),
        model: items.iter().rev().find_map(|(_, r)| {
            r.get("message")
                .and_then(|m| m.get("model"))
                .and_then(Value::as_str)
                .filter(|m| !m.starts_with('<'))
                .map(str::to_owned)
        }),
        now_doing: feed(&events, 1)
            .pop()
            .map(|line| line.text)
            .unwrap_or_default(),
    };
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= super::MAX_CACHED_FILES && !guard.contains_key(transcript) {
            return Some(view);
        }
        guard.insert(
            transcript.to_path_buf(),
            (signature.0, signature.1, view.clone()),
        );
    }
    Some(view)
}

/// Summarize one subagent transcript. Also returns its usage map so the
/// session total can merge it without double counting.
pub fn summarize_claude_subagent(
    transcript: &Path,
    now: SystemTime,
    parent: impl Into<ParentCtx>,
) -> Option<(SubagentSummary, std::sync::Arc<ClaudeUsage>)> {
    let file = File::open(transcript).ok()?;
    let snapshot = file.metadata().ok()?;
    summarize_at(transcript, now, parent.into(), file, &snapshot)
}

// The timestamps, activity and usage on a card must describe the same prefix,
// even when the writer appends a final response between the two scans.
fn summarize_at(
    transcript: &Path,
    now: SystemTime,
    parent: ParentCtx,
    mut file: File,
    snapshot: &Metadata,
) -> Option<(SubagentSummary, std::sync::Arc<ClaudeUsage>)> {
    let agent_id = agent_id_of(transcript)?;
    let modified = snapshot.modified().ok()?;
    let meta = read_meta(transcript).unwrap_or_default();
    let tail_view = tail_view_cached(transcript, &mut file, snapshot)?;
    let tail = &tail_view.tail;
    let stats = scan_file_cached_at(LogKind::Claude, transcript, file, snapshot);

    let age = seconds_between(now, modified);
    let status = subagent_status(&meta, age, parent, tail);
    let started = stats.first_timestamp.as_deref().and_then(parse_timestamp);
    let end = if status.is_live() { now } else { modified };
    let model = meta.model.clone().or_else(|| tail_view.model.clone());
    let now_doing = tail_view.now_doing.clone();

    let summary_row = SubagentSummary {
        agent_id,
        agent_type: meta
            .agent_type
            .clone()
            .unwrap_or_else(|| "subagent".to_owned()),
        description: summary(meta.description.as_deref().unwrap_or(""), 160),
        status,
        actively_running: !meta.finished
            && age <= parent.stale_seconds
            && super::status::actively_running(
                status,
                &Probe {
                    age_seconds: age,
                    writer: parent.writer,
                    tail,
                    reported: None,
                    stale_seconds: parent.stale_seconds,
                },
            ),
        finished: meta.finished,
        depth: meta.depth,
        parent_agent_id: meta.parent_agent_id.clone(),
        model,
        started_at: started.map(iso),
        updated_at: iso(modified),
        elapsed_seconds: seconds_between(end, started.unwrap_or(modified)) as u64,
        tool_calls: stats.tool_calls,
        tokens: stats.usage(LogKind::Claude),
        researching: status == Status::Running && tail_view.tail.researching,
        now_doing,
    };
    Some((summary_row, stats.claude_usage.clone()))
}

/// Every subagent of a Claude session, oldest first.
#[cfg(test)]
pub fn list_claude_subagents(
    session_file: &Path,
    now: SystemTime,
    parent: impl Into<ParentCtx>,
) -> Vec<(SubagentSummary, std::sync::Arc<ClaudeUsage>)> {
    let parent = parent.into();
    let mut files = subagent_files(session_file);
    files.sort_by_key(|child| child.2);
    files
        .into_iter()
        .filter_map(|(_, path, _)| summarize_claude_subagent(&path, now, parent))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;

    fn write_jsonl(path: &Path, rows: &[Value], age_seconds: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(path, data).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age_seconds))
            .unwrap();
    }

    fn usage(output: u64) -> Value {
        json!({"input_tokens": 10, "output_tokens": output,
               "cache_creation_input_tokens": 0, "cache_read_input_tokens": 100})
    }

    fn child_rows(agent: &str, finished_turn: bool) -> Vec<Value> {
        let mut rows = vec![
            json!({"type":"user","isSidechain":true,"agentId":agent,"sessionId":"sess","timestamp":"2033-05-18T03:30:00Z",
                   "message":{"role":"user","content":"조사해 주세요"}}),
            json!({"type":"assistant","isSidechain":true,"agentId":agent,"sessionId":"sess","requestId":"req_1",
                   "timestamp":"2033-05-18T03:30:05Z",
                   "message":{"id":"msg_1","model":"claude-sonnet-5-5","stop_reason":"tool_use","usage":usage(40),
                              "content":[{"type":"tool_use","id":"toolu_1","name":"Grep","input":{"pattern":"TODO"}}]}}),
            // Second copy of the same response with a larger usage snapshot.
            json!({"type":"assistant","isSidechain":true,"agentId":agent,"sessionId":"sess","requestId":"req_1",
                   "message":{"id":"msg_1","model":"claude-sonnet-5-5","stop_reason":"tool_use","usage":usage(70),
                              "content":[{"type":"tool_use","id":"toolu_2","name":"Bash","input":{"command":"cargo test --token abcdef"}}]}}),
            json!({"type":"user","isSidechain":true,"agentId":agent,"sessionId":"sess",
                   "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"3 matches"}]}}),
        ];
        if finished_turn {
            rows.push(json!({"type":"user","isSidechain":true,"agentId":agent,
                   "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"ok"}]}}));
            rows.push(
                json!({"type":"assistant","isSidechain":true,"agentId":agent,"requestId":"req_2",
                   "message":{"id":"msg_2","stop_reason":"end_turn","usage":usage(5),
                              "content":[{"type":"text","text":"조사 완료: 문제 없음"}]}}),
            );
        }
        rows
    }

    #[test]
    fn timestamps_before_the_epoch_are_none_not_a_panic() {
        assert!(parse_timestamp("0001-01-01T00:00:00Z").is_none());
        assert!(parse_timestamp("1969-12-31T23:59:59Z").is_none());
        assert_eq!(
            parse_timestamp("1970-01-01T00:00:01.5Z"),
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1500))
        );
    }

    #[test]
    fn meta_parsing_defaults() {
        let meta = parse_meta(
            &json!({"agentType":"Explore","description":" 로그 조사 ","spawnDepth":2,
            "finished":true,"parentAgentId":"abc","toolUseId":"toolu_x","requestShape":{}}),
        );
        assert_eq!(meta.agent_type.as_deref(), Some("Explore"));
        assert_eq!(meta.description.as_deref(), Some("로그 조사"));
        assert_eq!(
            (meta.depth, meta.finished, meta.stopped_by_user),
            (2, true, false)
        );
        assert_eq!(meta.parent_agent_id.as_deref(), Some("abc"));
        let empty = parse_meta(&json!({}));
        assert_eq!((empty.depth, empty.finished), (1, false));
        assert_eq!(empty.agent_type, None);
    }

    #[test]
    fn growing_subagent_summary_publishes_only_complete_records() {
        let root = std::env::temp_dir().join(format!("seeagents-sub-{}", uuid::Uuid::new_v4()));
        let path = root.join("agent-child.jsonl");
        write_jsonl(&path, &[], 0);
        let summarize = || {
            // Observe each snapshot after the active-write grace period.
            let now =
                std::fs::metadata(&path).unwrap().modified().unwrap() + Duration::from_secs(300);
            summarize_claude_subagent(&path, now, Writer::Alive)
                .unwrap()
                .0
        };
        let empty = summarize();
        assert!(empty.now_doing.is_empty());
        assert_eq!(empty.model, None);
        assert_eq!((empty.tokens.requests, empty.tool_calls), (0, 0));

        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let rows = child_rows("child", true);
        for row in &rows[..4] {
            writeln!(writer, "{row}").unwrap();
        }
        writer
            .write_all(b"{broken\n{\"type\":\"user\",\"message\":{\"content\":\"\xff\"}}\n")
            .unwrap();
        let pending = summarize();
        assert_eq!(pending.status, Status::Running);
        assert_eq!(pending.now_doing, "3 matches");
        assert_eq!((pending.tool_calls, pending.tokens.requests), (2, 1));

        writeln!(writer, "{}", rows[4]).unwrap();
        let answer = rows[5].to_string();
        let cut = answer.find('조').unwrap() + 1;
        writer.write_all(&answer.as_bytes()[..cut]).unwrap();
        let unfinished = summarize();
        assert_eq!(unfinished.status, Status::Running);
        assert_eq!(unfinished.now_doing, "ok");
        assert_eq!(unfinished.tokens.total, 180);
        writer.write_all(&answer.as_bytes()[cut..]).unwrap();

        // Finish the line after the summary captured the length. Both parsers
        // must use the old length even though the descriptor can read the newline.
        let reader = File::open(&path).unwrap();
        let snapshot = reader.metadata().unwrap();
        writer.write_all(b"\n").unwrap();
        let now = snapshot.modified().unwrap() + Duration::from_secs(300);
        let (old, _) = summarize_at(&path, now, Writer::Alive.into(), reader, &snapshot).unwrap();
        assert_eq!(old.status, Status::Running);
        assert_eq!(old.now_doing, "ok");
        assert_eq!((old.tokens.requests, old.tokens.total), (1, 180));
        for _ in 0..2 {
            let complete = summarize();
            assert_eq!(complete.status, Status::Done);
            assert_eq!(complete.now_doing, "조사 완료: 문제 없음");
            assert_eq!(
                (
                    complete.tool_calls,
                    complete.tokens.requests,
                    complete.tokens.total
                ),
                (2, 2, 295)
            );
        }
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn large_subagent_summary_counts_usage_outside_its_display_window() {
        let root = std::env::temp_dir().join(format!("seeagents-sub-{}", uuid::Uuid::new_v4()));
        let path = root.join("agent-child.jsonl");
        let rows = child_rows("child", true);
        write_jsonl(&path, &rows[..1], 0);
        let mut writer = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap(),
        );
        for _ in 0..30_000 {
            writer.write_all(b"{\"type\":\"metadata\"}\n").unwrap();
        }
        // These usage and tool records lie outside both the head and the tail.
        for row in &rows[1..3] {
            writeln!(writer, "{row}").unwrap();
        }
        writeln!(
            writer,
            "{{\"attachment\":\"{}\"}}",
            "x".repeat(3 * 1024 * 1024)
        )
        .unwrap();
        for row in &rows[3..] {
            writeln!(writer, "{row}").unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        let now = std::fs::metadata(&path).unwrap().modified().unwrap() + Duration::from_secs(300);
        let (summary, usage) = summarize_claude_subagent(&path, now, Writer::Absent).unwrap();
        assert_eq!(summary.status, Status::Done);
        assert_eq!(summary.now_doing, "조사 완료: 문제 없음");
        assert_eq!(summary.started_at.as_deref(), Some("2033-05-18T03:30:00Z"));
        assert_eq!(
            (
                summary.tool_calls,
                summary.tokens.requests,
                summary.tokens.total
            ),
            (2, 2, 295)
        );
        assert_eq!(usage.total(), summary.tokens);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn status_prefers_meta_then_recency() {
        let unfinished = TailState::default();
        let done_meta = SubagentMeta {
            finished: true,
            ..Default::default()
        };
        let open_meta = SubagentMeta::default();
        let stopped_meta = SubagentMeta {
            stopped_by_user: true,
            ..Default::default()
        };
        // finished flag wins even right after the last write.
        assert_eq!(
            subagent_status(&done_meta, 1.0, Writer::Alive, &unfinished),
            Status::Done
        );
        assert_eq!(
            subagent_status(&stopped_meta, 1.0, Writer::Alive, &unfinished),
            Status::Stopped
        );
        assert_eq!(
            subagent_status(&open_meta, 10.0, Writer::Absent, &unfinished),
            Status::Running
        );
        assert_eq!(
            subagent_status(&open_meta, 600.0, Writer::Alive, &unfinished),
            Status::Running
        );
        // A live parent does not keep an abandoned subagent alive forever.
        assert_eq!(
            subagent_status(&open_meta, STALE_SECONDS + 1.0, Writer::Alive, &unfinished),
            Status::Stopped
        );
        assert_eq!(
            subagent_status(
                &open_meta,
                STALE_SECONDS + 1.0,
                Writer::Unknown,
                &unfinished
            ),
            Status::Unknown
        );
        let answered = TailState {
            final_response: true,
            ..Default::default()
        };
        assert_eq!(
            subagent_status(&open_meta, 600.0, Writer::Absent, &answered),
            Status::Done
        );
    }

    #[test]
    fn parent_registry_status_decides_whether_a_subagent_is_waiting() {
        let open_meta = SubagentMeta::default();
        let pending = TailState {
            pending_tool_call: true,
            pending_gated: true,
            ..Default::default()
        };
        let parent = |reported: Option<&str>| ParentCtx {
            writer: Writer::Alive,
            reported: reported.map(Reported::parse),
            stale_seconds: STALE_SECONDS,
        };
        // An ordinary quiet tool waits only on an explicit input signal.
        assert_eq!(
            subagent_status(&open_meta, 10.0, parent(None), &pending),
            Status::Running
        );
        assert_eq!(
            subagent_status(&open_meta, 60.0, parent(None), &pending),
            Status::Running
        );
        // A busy parent is not asking anything, however long the subagent's tool runs.
        assert_eq!(
            subagent_status(&open_meta, 600.0, parent(Some("busy")), &pending),
            Status::Running
        );
        // A waiting parent + a gated call here: this subagent is the one waiting.
        assert_eq!(
            subagent_status(&open_meta, 5.0, parent(Some("waiting")), &pending),
            Status::Needs
        );
        let reading = TailState {
            pending_tool_call: true,
            ..Default::default()
        };
        assert_eq!(
            subagent_status(&open_meta, 5.0, parent(Some("waiting")), &reading),
            Status::Running
        );
        // The stale threshold follows the settings.
        let quick = ParentCtx {
            writer: Writer::Absent,
            reported: None,
            stale_seconds: 300.0,
        };
        assert_eq!(
            subagent_status(&open_meta, 301.0, quick, &TailState::default()),
            Status::Stopped
        );
    }

    #[test]
    fn lists_subagents_with_meta_tokens_tools_and_last_event() {
        let root = std::env::temp_dir().join(format!("seeagents-sub-{}", uuid::Uuid::new_v4()));
        let session = root.join("proj").join("sess.jsonl");
        write_jsonl(
            &session,
            &[json!({"type":"user","sessionId":"sess","message":{"content":"부모 요청"}})],
            400,
        );
        let dir = subagents_dir(&session);
        assert!(dir.ends_with(Path::new("proj/sess/subagents")));

        write_jsonl(&dir.join("agent-aaa.jsonl"), &child_rows("aaa", false), 400);
        std::fs::write(
            dir.join("agent-aaa.meta.json"),
            json!({"agentType":"general-purpose","description":"TODO 조사 someone@example.com","spawnDepth":1,
                   "toolUseId":"toolu_p","isBuiltIn":true}).to_string(),
        )
        .unwrap();
        write_jsonl(&dir.join("agent-bbb.jsonl"), &child_rows("bbb", true), 300);
        std::fs::write(
            dir.join("agent-bbb.meta.json"),
            json!({"agentType":"Explore","description":"두 번째","spawnDepth":2,"finished":true,"parentAgentId":"aaa"}).to_string(),
        )
        .unwrap();
        // No meta file at all, and unrelated files are ignored.
        write_jsonl(&dir.join("agent-ccc.jsonl"), &child_rows("ccc", true), 200);
        std::fs::write(dir.join("agent-ccc.prefix.json"), "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();

        let now = SystemTime::now();
        let listed = list_claude_subagents(&session, now, Writer::Absent);
        let ids: Vec<_> = listed.iter().map(|(s, _)| s.agent_id.as_str()).collect();
        assert_eq!(ids, ["aaa", "bbb", "ccc"]);

        let (first, first_usage) = &listed[0];
        assert_eq!(first.agent_type, "general-purpose");
        assert_eq!(first.description, "TODO 조사 [REDACTED]");
        assert_eq!((first.depth, first.finished), (1, false));
        // 400s old, no final answer, parent gone but not yet stale: still running.
        assert_eq!(first.status, Status::Unknown);
        assert!(!first.actively_running);
        assert_eq!(first.tool_calls, 2);
        // One response logged twice: max per field, counted once.
        assert_eq!(
            (
                first.tokens.requests,
                first.tokens.output,
                first.tokens.total
            ),
            (1, 70, 180)
        );
        assert_eq!(first_usage.total().total, 180);
        assert_eq!(first.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(first.started_at.as_deref(), Some("2033-05-18T03:30:00Z"));
        // Last event is the tool result; secrets in commands never reach the card line.
        assert_eq!(first.now_doing, "3 matches");
        assert!(!format!("{first:?}").contains("abcdef"));

        let (second, _) = &listed[1];
        assert_eq!(
            (second.agent_type.as_str(), second.depth, second.finished),
            ("Explore", 2, true)
        );
        assert_eq!(second.status, Status::Done);
        assert!(!second.actively_running);
        assert_eq!(second.parent_agent_id.as_deref(), Some("aaa"));
        assert_eq!(second.now_doing, "조사 완료: 문제 없음");
        assert_eq!(second.tokens.requests, 2);
        assert_eq!(second.tokens.total, 180 + 115);

        let (third, _) = &listed[2];
        assert_eq!(third.agent_type, "subagent");
        assert_eq!(third.status, Status::Done); // end_turn without a meta file
        assert!(!third.actively_running);

        // With a live parent the unfinished tool still runs.
        let live = list_claude_subagents(&session, now, Writer::Alive);
        assert_eq!(live[0].0.status, Status::Running);

        assert!(!subagent_files(&session).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
