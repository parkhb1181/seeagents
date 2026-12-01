//! De-duplicated token ESTIMATES from transcripts, plus the incremental
//! whole-file scan that produces them (tool-call counts ride along).
//!
//! Claude Code writes one `assistant` line per content block, and every line of
//! the same API response repeats `message.usage`. Summing lines naively
//! over-counts several times over. Rules:
//! - key every usage by `(message.id, requestId)`;
//! - copies of one response can disagree (streaming snapshots, seen in subagent
//!   files), so keep the per-field MAX for a key;
//! - lines missing either id are skipped, never guessed;
//! - a parent's `toolUseResult` totals are NOT added on top of the subagent
//!   files (that would count the subagent twice).
//!
//! `input_tokens` in the JSONL can be a streaming placeholder, so every total
//! here is an estimate and is labelled as such.

use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_creation: u64,
    pub cache_read: u64,
    pub total: u64,
    /// Number of distinct API responses counted.
    pub requests: usize,
    /// Always true: derived from local logs, not from billing.
    pub estimated: bool,
}

impl TokenUsage {
    pub fn plus(self, other: TokenUsage) -> TokenUsage {
        TokenUsage {
            input: self.input + other.input,
            output: self.output + other.output,
            cache_creation: self.cache_creation + other.cache_creation,
            cache_read: self.cache_read + other.cache_read,
            total: self.total + other.total,
            requests: self.requests + other.requests,
            estimated: true,
        }
    }
}

/// `[input, output, cache_creation, cache_read]` per `(message.id, requestId)`.
#[derive(Debug, Clone, Default)]
pub struct ClaudeUsage {
    by_response: HashMap<(String, String), [u64; 4]>,
}

impl ClaudeUsage {
    /// Feed one transcript record. Non-assistant records and records without
    /// both ids are ignored.
    pub fn add_record(&mut self, record: &Value) {
        if record.get("type").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        let Some(message) = record.get("message") else {
            return;
        };
        let Some(usage) = message.get("usage").filter(|u| u.is_object()) else {
            return;
        };
        let message_id = message.get("id").and_then(Value::as_str).unwrap_or("");
        let request_id = record
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("");
        if message_id.is_empty() || request_id.is_empty() {
            return;
        }
        let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let seen = [
            field("input_tokens"),
            field("output_tokens"),
            field("cache_creation_input_tokens"),
            field("cache_read_input_tokens"),
        ];
        let slot = self
            .by_response
            .entry((message_id.to_owned(), request_id.to_owned()))
            .or_insert([0; 4]);
        for (kept, new) in slot.iter_mut().zip(seen) {
            *kept = (*kept).max(new);
        }
    }

    /// Merge another file's responses (same key keeps the per-field max).
    pub fn merge(&mut self, other: &ClaudeUsage) {
        for (key, seen) in &other.by_response {
            let slot = self.by_response.entry(key.clone()).or_insert([0; 4]);
            for (kept, new) in slot.iter_mut().zip(seen) {
                *kept = (*kept).max(*new);
            }
        }
    }

    pub fn total(&self) -> TokenUsage {
        let mut sum = [0u64; 4];
        for seen in self.by_response.values() {
            for (acc, v) in sum.iter_mut().zip(seen) {
                *acc += v;
            }
        }
        TokenUsage {
            input: sum[0],
            output: sum[1],
            cache_creation: sum[2],
            cache_read: sum[3],
            total: sum.iter().sum(),
            requests: self.by_response.len(),
            estimated: true,
        }
    }
}

/// Codex writes a cumulative `token_count` event; the last one is the session total.
/// `input_tokens` there includes cached input, so it is split to match the Claude shape.
pub fn codex_usage_from_record(record: &Value) -> Option<TokenUsage> {
    if record.get("type").and_then(Value::as_str) != Some("event_msg") {
        return None;
    }
    let payload = record.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("token_count") {
        return None;
    }
    let total = payload.get("info")?.get("total_token_usage")?;
    let field = |key: &str| total.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cached = field("cached_input_tokens");
    let input = field("input_tokens").saturating_sub(cached);
    let output = field("output_tokens");
    let cache_creation = field("cache_write_input_tokens");
    let reported = field("total_tokens");
    Some(TokenUsage {
        input,
        output,
        cache_creation,
        cache_read: cached,
        total: if reported > 0 {
            reported
        } else {
            input + output + cached + cache_creation
        },
        requests: 0,
        estimated: true,
    })
}

/// The context size in a Codex `token_count` event: the last request's input
/// (cached included) and the model's window.
pub fn codex_context_from_record(record: &Value) -> Option<ContextUse> {
    let info = record.get("payload")?.get("info")?;
    let used = info
        .pointer("/last_token_usage/input_tokens")
        .and_then(Value::as_u64)?;
    let window = info
        .get("model_context_window")
        .and_then(Value::as_u64)
        .filter(|w| *w > 0)?;
    Some(ContextUse { used, window })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogKind {
    Claude,
    Codex,
}

/// How full the conversation's context window is: the input of its latest model
/// request (cached input included) against the model's window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ContextUse {
    pub used: u64,
    pub window: u64,
}

/// Claude's usual window; a request already past it means the 1M window.
const CLAUDE_WINDOW: u64 = 200_000;
const CLAUDE_WINDOW_1M: u64 = 1_000_000;

fn claude_window(model: &str, used: u64) -> u64 {
    if model.contains("[1m]") || used > CLAUDE_WINDOW {
        CLAUDE_WINDOW_1M
    } else {
        CLAUDE_WINDOW
    }
}

/// Whole-file facts that the bounded head/tail window cannot provide.
#[derive(Debug, Clone, Default)]
pub struct FileStats {
    /// Latest context size (None right after a compaction, until the next request).
    pub context: Option<ContextUse>,
    pub claude_usage: ClaudeUsage,
    pub codex_usage: Option<TokenUsage>,
    pub codex_requests: usize,
    pub tool_calls: usize,
    pub first_timestamp: Option<String>,
    tool_ids: HashSet<String>,
    /// Bytes consumed so far (always ends on a line boundary).
    consumed: u64,
}

impl FileStats {
    pub fn usage(&self, kind: LogKind) -> TokenUsage {
        match kind {
            LogKind::Claude => self.claude_usage.total(),
            LogKind::Codex => {
                let mut usage = self.codex_usage.unwrap_or_default();
                usage.requests = self.codex_requests;
                usage.estimated = true;
                usage
            }
        }
    }

    fn add_line(&mut self, kind: LogKind, line: &[u8]) {
        // Cheap pre-filter: most lines (attachments, request blobs) are irrelevant and huge.
        let wanted: &[&[u8]] = match kind {
            LogKind::Claude => &[
                b"\"type\":\"assistant\"",
                b"\"type\": \"assistant\"",
                b"compact_boundary",
            ],
            LogKind::Codex => &[b"token_count", b"function_call", b"custom_tool_call"],
        };
        let need_timestamp = self.first_timestamp.is_none();
        if !need_timestamp && !wanted.iter().any(|w| contains(line, w)) {
            return;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        if need_timestamp {
            let stamp = record.get("timestamp").and_then(Value::as_str).or_else(|| {
                record
                    .get("payload")
                    .and_then(|p| p.get("timestamp"))
                    .and_then(Value::as_str)
            });
            if let Some(stamp) = stamp {
                self.first_timestamp = Some(stamp.to_owned());
            }
        }
        match kind {
            LogKind::Claude => {
                if record.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                    self.context = None;
                    return;
                }
                if record.get("type").and_then(Value::as_str) != Some("assistant") {
                    return;
                }
                self.claude_usage.add_record(&record);
                let sidechain = record.get("isSidechain").and_then(Value::as_bool) == Some(true);
                if let Some(message) = record.get("message").filter(|_| !sidechain)
                    && let Some(usage) = message.get("usage").filter(|u| u.is_object())
                {
                    let f = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let used = f("input_tokens")
                        + f("cache_creation_input_tokens")
                        + f("cache_read_input_tokens");
                    if used > 0 {
                        let model = message.get("model").and_then(Value::as_str).unwrap_or("");
                        self.context = Some(ContextUse {
                            used,
                            window: claude_window(model, used),
                        });
                    }
                }
                let blocks = record
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array);
                for block in blocks.into_iter().flatten() {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                        // The same tool_use block can be re-logged; count each id once.
                        if id.is_empty() || self.tool_ids.insert(id.to_owned()) {
                            self.tool_calls += 1;
                        }
                    }
                }
            }
            LogKind::Codex => {
                if let Some(usage) = codex_usage_from_record(&record) {
                    if let Some(c) = codex_context_from_record(&record) {
                        self.context = Some(c);
                    }
                    self.codex_usage = Some(usage);
                    self.codex_requests += 1;
                    return;
                }
                let payload_type = record
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(Value::as_str);
                if record.get("type").and_then(Value::as_str) == Some("response_item")
                    && matches!(payload_type, Some("function_call" | "custom_tool_call"))
                {
                    self.tool_calls += 1;
                }
            }
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Scan `path` from `stats.consumed` to the last complete line.
fn scan_into(stats: &mut FileStats, kind: LogKind, path: &Path) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size < stats.consumed {
        *stats = FileStats::default(); // Truncated or replaced: start over.
    }
    file.seek(SeekFrom::Start(stats.consumed))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 || line.last() != Some(&b'\n') {
            break; // EOF, or an unfinished record still being written.
        }
        stats.consumed += read as u64;
        stats.add_line(kind, &line);
    }
    Ok(())
}

/// Scan a whole transcript without any cache (used by tests and one-off callers).
pub fn scan_file(kind: LogKind, path: &Path) -> std::io::Result<FileStats> {
    let mut stats = FileStats::default();
    scan_into(&mut stats, kind, path)?;
    Ok(stats)
}

type CacheEntry = (u64, Option<SystemTime>, FileStats);

fn cache() -> &'static Mutex<HashMap<PathBuf, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cached scan: transcripts are append-only, so an unchanged file costs nothing
/// and a grown file is only read from where the previous scan stopped.
pub fn scan_file_cached(kind: LogKind, path: &Path) -> FileStats {
    let Ok(meta) = std::fs::metadata(path) else {
        return FileStats::default();
    };
    let signature = (meta.len(), meta.modified().ok());
    let previous = cache().lock().ok().and_then(|g| g.get(path).cloned());
    let mut stats = match previous {
        Some((len, modified, stats)) if (len, modified) == signature => return stats,
        Some((_, _, stats)) => stats,
        None => FileStats::default(),
    };
    if scan_into(&mut stats, kind, path).is_err() {
        return stats;
    }
    if let Ok(mut guard) = cache().lock() {
        if guard.len() > 4096 {
            guard.clear();
        }
        guard.insert(
            path.to_path_buf(),
            (signature.0, signature.1, stats.clone()),
        );
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assistant(message_id: &str, request_id: &str, usage: Value, block: Value) -> Value {
        let mut record = json!({
            "type": "assistant",
            "timestamp": "2033-05-18T03:30:00Z",
            "message": {"id": message_id, "usage": usage, "content": [block]},
        });
        if !request_id.is_empty() {
            record["requestId"] = json!(request_id);
        }
        record
    }

    fn usage(input: u64, output: u64, creation: u64, read: u64) -> Value {
        json!({"input_tokens": input, "output_tokens": output,
               "cache_creation_input_tokens": creation, "cache_read_input_tokens": read})
    }

    #[test]
    fn one_response_logged_per_content_block_counts_once() {
        let mut acc = ClaudeUsage::default();
        let text = json!({"type": "text", "text": "a"});
        // Three content blocks of the same response repeat the same usage.
        for _ in 0..3 {
            acc.add_record(&assistant(
                "msg_1",
                "req_1",
                usage(10, 200, 3000, 40000),
                text.clone(),
            ));
        }
        acc.add_record(&assistant(
            "msg_2",
            "req_2",
            usage(5, 50, 0, 43000),
            text.clone(),
        ));
        let total = acc.total();
        assert_eq!(total.requests, 2);
        assert_eq!(total.input, 15);
        assert_eq!(total.output, 250);
        assert_eq!(total.cache_creation, 3000);
        assert_eq!(total.cache_read, 83000);
        assert_eq!(total.total, 15 + 250 + 3000 + 83000);
        assert!(total.estimated);
    }

    #[test]
    fn differing_copies_keep_the_max_per_field() {
        let mut acc = ClaudeUsage::default();
        let text = json!({"type": "text", "text": "a"});
        // Streaming snapshots of one response: output grows, input placeholder changes.
        acc.add_record(&assistant(
            "msg_1",
            "req_1",
            usage(1, 8, 100, 900),
            text.clone(),
        ));
        acc.add_record(&assistant(
            "msg_1",
            "req_1",
            usage(12, 150, 100, 900),
            text.clone(),
        ));
        acc.add_record(&assistant(
            "msg_1",
            "req_1",
            usage(12, 90, 100, 900),
            text.clone(),
        ));
        let total = acc.total();
        assert_eq!((total.requests, total.input, total.output), (1, 12, 150));
        assert_eq!(total.total, 12 + 150 + 100 + 900);
    }

    #[test]
    fn records_missing_either_id_are_skipped() {
        let mut acc = ClaudeUsage::default();
        let text = json!({"type": "text", "text": "a"});
        acc.add_record(&assistant(
            "",
            "req_1",
            usage(1000, 1000, 0, 0),
            text.clone(),
        ));
        acc.add_record(&assistant(
            "msg_1",
            "",
            usage(1000, 1000, 0, 0),
            text.clone(),
        ));
        acc.add_record(
            &json!({"type": "assistant", "requestId": "req_2", "message": {"id": "msg_2"}}),
        );
        acc.add_record(&json!({"type": "user", "requestId": "r", "message": {"id": "m", "usage": usage(9, 9, 9, 9)}}));
        assert_eq!(
            acc.total(),
            TokenUsage {
                estimated: true,
                ..Default::default()
            }
        );
        acc.add_record(&assistant("msg_3", "req_3", usage(1, 2, 3, 4), text));
        assert_eq!(acc.total().total, 10);
    }

    #[test]
    fn same_message_id_under_different_requests_is_two_responses() {
        let mut acc = ClaudeUsage::default();
        let text = json!({"type": "text", "text": "a"});
        acc.add_record(&assistant(
            "msg_1",
            "req_1",
            usage(1, 1, 0, 0),
            text.clone(),
        ));
        acc.add_record(&assistant("msg_1", "req_2", usage(1, 1, 0, 0), text));
        assert_eq!(acc.total().requests, 2);
    }

    #[test]
    fn merging_files_never_double_counts_shared_responses() {
        let text = json!({"type": "text", "text": "a"});
        let mut parent = ClaudeUsage::default();
        parent.add_record(&assistant(
            "msg_p",
            "req_p",
            usage(10, 10, 0, 0),
            text.clone(),
        ));
        let mut child = ClaudeUsage::default();
        child.add_record(&assistant(
            "msg_c",
            "req_c",
            usage(5, 5, 0, 0),
            text.clone(),
        ));
        child.add_record(&assistant("msg_p", "req_p", usage(10, 30, 0, 0), text));
        parent.merge(&child);
        let total = parent.total();
        assert_eq!((total.requests, total.input, total.output), (2, 15, 35));
    }

    #[test]
    fn file_scan_dedupes_counts_tools_and_ignores_parent_tool_use_result() {
        let dir = std::env::temp_dir().join(format!("seeagents-tokens-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let tool = |id: &str| json!({"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}});
        let rows = vec![
            json!({"type": "user", "timestamp": "2033-05-18T03:29:00Z", "message": {"content": "start"}}),
            assistant(
                "msg_1",
                "req_1",
                usage(10, 100, 0, 0),
                json!({"type": "text", "text": "plan"}),
            ),
            assistant("msg_1", "req_1", usage(10, 100, 0, 0), tool("toolu_1")),
            assistant("msg_1", "req_1", usage(10, 100, 0, 0), tool("toolu_2")),
            // The same tool_use re-logged must not count twice.
            assistant("msg_1", "req_1", usage(10, 100, 0, 0), tool("toolu_2")),
            // The parent's record of a finished subagent carries totals that are already
            // in the subagent's own file: it must not be added.
            json!({"type": "user", "toolUseResult": {"agentId": "abc", "status": "completed",
                "totalTokens": 999999, "usage": usage(999999, 999999, 0, 0)},
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "done"}]}}),
            assistant(
                "msg_2",
                "req_2",
                usage(20, 5, 0, 0),
                json!({"type": "text", "text": "end"}),
            ),
        ];
        let mut data = String::new();
        for row in &rows {
            data.push_str(&row.to_string());
            data.push('\n');
        }
        std::fs::write(&path, &data).unwrap();

        let stats = scan_file(LogKind::Claude, &path).unwrap();
        let total = stats.usage(LogKind::Claude);
        assert_eq!(
            (total.requests, total.input, total.output, total.total),
            (2, 30, 105, 135)
        );
        assert_eq!(stats.tool_calls, 2);
        assert_eq!(
            stats.first_timestamp.as_deref(),
            Some("2033-05-18T03:29:00Z")
        );

        // Incremental: appended lines are added, an unfinished record is left for later.
        let cached = scan_file_cached(LogKind::Claude, &path);
        assert_eq!(cached.usage(LogKind::Claude).total, 135);
        let more = assistant("msg_3", "req_3", usage(1, 1, 1, 1), tool("toolu_3")).to_string();
        let partial = "{\"type\":\"assistant\",\"requestId\":\"req_4\",\"message\":{\"id\":\"msg_4\",\"usage\":{\"input_tokens\":5000";
        std::fs::write(&path, format!("{data}{more}\n{partial}")).unwrap();
        let cached = scan_file_cached(LogKind::Claude, &path);
        assert_eq!(cached.usage(LogKind::Claude).total, 139);
        assert_eq!(cached.usage(LogKind::Claude).requests, 3);
        assert_eq!(cached.tool_calls, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_uses_last_cumulative_token_count() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-codex-tokens-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout.jsonl");
        let count = |input: u64, cached: u64, output: u64| {
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {"input_tokens": input, "cached_input_tokens": cached,
                    "output_tokens": output, "reasoning_output_tokens": 1, "total_tokens": input + output},
                "last_token_usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}})
        };
        let rows = [
            json!({"type": "session_meta", "payload": {"id": "s", "timestamp": "2033-05-18T03:30:00Z"}}),
            count(100, 40, 10),
            json!({"type": "response_item", "payload": {"type": "function_call", "name": "exec_command", "call_id": "c1", "arguments": "{}"}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c1", "output": "ok"}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "c2", "input": "x"}}),
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
            count(300, 120, 30),
        ];
        let data: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(&path, data).unwrap();
        let stats = scan_file(LogKind::Codex, &path).unwrap();
        let total = stats.usage(LogKind::Codex);
        // Cumulative, so the last event wins rather than the sum of all events.
        assert_eq!(
            (total.input, total.cache_read, total.output, total.total),
            (180, 120, 30, 330)
        );
        assert_eq!(total.requests, 2);
        assert_eq!(stats.tool_calls, 2);
        assert_eq!(
            stats.first_timestamp.as_deref(),
            Some("2033-05-18T03:30:00Z")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn context_is_the_latest_request_and_resets_on_compaction() {
        let mut st = FileStats::default();
        let line = |v: Value| format!("{v}\n").into_bytes();
        let text = json!({"type": "text", "text": "a"});
        st.add_line(
            LogKind::Claude,
            &line(assistant(
                "m1",
                "r1",
                usage(5, 9, 1000, 50000),
                text.clone(),
            )),
        );
        st.add_line(
            LogKind::Claude,
            &line(assistant(
                "m2",
                "r2",
                usage(5, 9, 2000, 150000),
                text.clone(),
            )),
        );
        assert_eq!(
            st.context,
            Some(ContextUse {
                used: 152005,
                window: 200_000
            })
        );
        st.add_line(
            LogKind::Claude,
            &line(json!({"type": "system", "subtype": "compact_boundary"})),
        );
        assert_eq!(st.context, None);
        st.add_line(
            LogKind::Claude,
            &line(assistant("m3", "r3", usage(5, 9, 0, 250000), text)),
        );
        assert_eq!(st.context.map(|c| c.window), Some(1_000_000));
    }

    #[test]
    fn codex_context_from_token_count() {
        let mut st = FileStats::default();
        let rec = json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
            "total_token_usage": {"input_tokens": 900, "output_tokens": 10, "total_tokens": 910},
            "last_token_usage": {"input_tokens": 120000, "output_tokens": 10},
            "model_context_window": 258400}}});
        st.add_line(LogKind::Codex, format!("{rec}\n").as_bytes());
        assert_eq!(
            st.context,
            Some(ContextUse {
                used: 120000,
                window: 258400
            })
        );
    }
}
