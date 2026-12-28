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

use super::transcript::{CappedLine, MAX_RECORD_BYTES, read_large_metadata, read_line_capped};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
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
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_creation: self.cache_creation.saturating_add(other.cache_creation),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            total: self.total.saturating_add(other.total),
            requests: self.requests.saturating_add(other.requests),
            estimated: true,
        }
    }
}

/// `[input, output, cache_creation, cache_read]` per `(message.id, requestId)`.
#[derive(Debug, Clone, Default)]
pub struct ClaudeUsage {
    sums: [u64; 4],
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
        self.record_max((message_id.to_owned(), request_id.to_owned()), seen);
    }

    fn record_max(&mut self, key: (String, String), seen: [u64; 4]) {
        let slot = self.by_response.entry(key).or_default();
        for ((kept, new), sum) in slot.iter_mut().zip(seen).zip(&mut self.sums) {
            if new > *kept {
                *sum = sum.saturating_add(new - *kept);
                *kept = new;
            }
        }
    }

    pub fn merge(&mut self, other: &ClaudeUsage) {
        for (key, seen) in &other.by_response {
            self.record_max(key.clone(), *seen);
        }
    }

    pub fn total(&self) -> TokenUsage {
        let sum = self.sums;
        TokenUsage {
            input: sum[0],
            output: sum[1],
            cache_creation: sum[2],
            cache_read: sum[3],
            total: sum.into_iter().fold(0, u64::saturating_add),
            requests: self.by_response.len(),
            estimated: true,
        }
    }
}

/// Codex writes a cumulative `token_count` event; the last one is the session total.
/// `input_tokens` there includes what was read from and written to the cache, so it is
/// split to match the Claude shape.
pub fn codex_usage_from_record(record: &Value) -> Option<TokenUsage> {
    if record.get("type").and_then(Value::as_str) != Some("event_msg") {
        return None;
    }
    let payload = record.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("token_count") {
        return None;
    }
    let total = payload.get("info")?.get("total_token_usage")?.as_object()?;
    let field = |key: &str| total.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cached = field("cached_input_tokens");
    let cache_creation = field("cache_write_input_tokens");
    let input = field("input_tokens")
        .saturating_sub(cached)
        .saturating_sub(cache_creation);
    let output = field("output_tokens");
    let reported = field("total_tokens");
    Some(TokenUsage {
        input,
        output,
        cache_creation,
        cache_read: cached,
        total: if reported > 0 {
            reported
        } else {
            input
                .saturating_add(output)
                .saturating_add(cached)
                .saturating_add(cache_creation)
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
/// request (cached input included) against the model's window (0 when unknown).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ContextUse {
    pub used: u64,
    pub window: u64,
}

/// Claude's usual window; a request already past it means the 1M window.
pub(crate) const CLAUDE_WINDOW: u64 = 200_000;
const CLAUDE_WINDOW_1M: u64 = 1_000_000;

/// The window Claude Code gives a model. The transcript's model id drops the
/// `[1m]` suffix, so the window comes from the model family: Fable, Sonnet 5+,
/// Haiku 5.5+ and Opus 4.7+ run with 1M by default; Opus/Sonnet 4.6 only when
/// the configured model asks for `[1m]`; everything else has 200k. A request
/// already past 200k is always the 1M window.
fn claude_window(model: &str, used: u64) -> u64 {
    if model.contains("[1m]") || used > CLAUDE_WINDOW {
        return CLAUDE_WINDOW_1M;
    }
    let one_m = match claude_family(model) {
        Some(ClaudeFamily::Default1m) => std::env::var_os("CLAUDE_CODE_DISABLE_1M_CONTEXT")
            .is_none_or(|v| v.is_empty() || v == "0"),
        Some(ClaudeFamily::Optional1m) => configured_model_is_1m(),
        None => false,
    };
    if one_m {
        CLAUDE_WINDOW_1M
    } else {
        CLAUDE_WINDOW
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ClaudeFamily {
    /// 1M unless `CLAUDE_CODE_DISABLE_1M_CONTEXT` is set.
    Default1m,
    /// 1M only through the `[1m]` variant.
    Optional1m,
}

/// `claude-opus-4-7-20260101` -> family "opus", version (4, 7).
fn claude_family(model: &str) -> Option<ClaudeFamily> {
    let model = model.to_ascii_lowercase();
    let mut parts = model.split(['-', '.', '@']);
    let family = parts.find(|p| matches!(*p, "fable" | "opus" | "sonnet" | "haiku"))?;
    let mut numbers = parts
        .map_while(|p| p.parse::<u32>().ok())
        .filter(|n| *n < 100);
    let major = numbers.next();
    let minor = numbers.next().unwrap_or(0);
    let version = (major?, minor);
    match family {
        "fable" => Some(ClaudeFamily::Default1m),
        "sonnet" if version >= (5, 0) => Some(ClaudeFamily::Default1m),
        "haiku" if version >= (5, 5) => Some(ClaudeFamily::Default1m),
        "opus" if version >= (4, 7) => Some(ClaudeFamily::Default1m),
        "opus" | "sonnet" if version == (4, 6) => Some(ClaudeFamily::Optional1m),
        _ => None,
    }
}

/// Whether Claude Code's configured model (`model` in its settings.json, e.g.
/// `opus[1m]`) asks for the 1M window. Re-read at most once a minute.
fn configured_model_is_1m() -> bool {
    static CACHE: OnceLock<Mutex<Option<(std::time::Instant, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut cached = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, value)) = *cached
        && at.elapsed() < std::time::Duration::from_secs(60)
    {
        return value;
    }
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")));
    let value = dir
        .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get("model")?.as_str().map(|m| m.contains("[1m]")))
        .unwrap_or(false);
    *cached = Some((std::time::Instant::now(), value));
    value
}

/// Whole-file facts that the bounded head/tail window cannot provide.
#[derive(Debug, Clone, Default)]
pub struct FileStats {
    /// Latest context size (None right after a compaction, until the next request).
    pub context: Option<ContextUse>,
    pub claude_usage: Arc<ClaudeUsage>,
    pub codex_usage: Option<TokenUsage>,
    pub codex_requests: usize,
    codex_previous: Option<TokenUsage>,
    claude_model_window: Option<(String, u64)>,
    pub tool_calls: usize,
    pub first_timestamp: Option<String>,
    tool_ids: HashSet<String>,
    /// Pull requests the session opened, oldest first.
    pub prs: Vec<String>,
    /// Codex calls that open one; the address is in their output.
    pr_calls: HashSet<String>,
    /// Bytes consumed so far (on a line boundary unless `in_long_line`).
    consumed: u64,
    /// `consumed` stopped inside an unfinished record longer than
    /// [`MAX_RECORD_BYTES`]: skip to its newline instead of reading it again.
    in_long_line: bool,
    long_line_start: u64,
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
                b"\"pr-link\"",
            ],
            LogKind::Codex => &[
                b"token_count",
                b"function_call",
                b"custom_tool_call",
                b"compacted", // `compacted` records and `context_compacted` events
            ],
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
                // Claude Code notes every pull request a session opened, again and again.
                if record.get("type").and_then(Value::as_str) == Some("pr-link") {
                    if let Some(url) = record.get("prUrl").and_then(Value::as_str) {
                        self.add_pr(url);
                    }
                    return;
                }
                if record.get("type").and_then(Value::as_str) != Some("assistant") {
                    return;
                }
                Arc::make_mut(&mut self.claude_usage).add_record(&record);
                let sidechain = record.get("isSidechain").and_then(Value::as_bool) == Some(true);
                if let Some(message) = record.get("message").filter(|_| !sidechain)
                    && let Some(usage) = message.get("usage").filter(|u| u.is_object())
                {
                    let f = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let used = f("input_tokens")
                        .saturating_add(f("cache_creation_input_tokens"))
                        .saturating_add(f("cache_read_input_tokens"));
                    if used > 0 {
                        let model = message.get("model").and_then(Value::as_str).unwrap_or("");
                        let mut window = claude_window(model, used);
                        if let Some((previous_model, previous_window)) = &self.claude_model_window
                            && previous_model == model
                        {
                            window = window.max(*previous_window);
                        }
                        self.claude_model_window = Some((model.to_owned(), window));
                        self.context = Some(ContextUse { used, window });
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
                    if self.codex_previous == Some(usage) {
                        return;
                    }
                    let delta = match self.codex_previous {
                        Some(previous) if usage.total >= previous.total => TokenUsage {
                            input: usage.input.saturating_sub(previous.input),
                            output: usage.output.saturating_sub(previous.output),
                            cache_creation: usage
                                .cache_creation
                                .saturating_sub(previous.cache_creation),
                            cache_read: usage.cache_read.saturating_sub(previous.cache_read),
                            total: usage.total.saturating_sub(previous.total),
                            ..usage
                        },
                        _ => usage,
                    };
                    self.codex_previous = Some(usage);
                    self.codex_usage = Some(self.codex_usage.unwrap_or_default().plus(delta));
                    self.codex_requests += 1;
                    return;
                }
                let payload_type = record
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(Value::as_str);
                let record_type = record.get("type").and_then(Value::as_str);
                if record_type == Some("compacted") || payload_type == Some("context_compacted") {
                    // The pre-compaction size no longer applies; the next count sets it.
                    self.context = None;
                    return;
                }
                if record.get("type").and_then(Value::as_str) == Some("response_item")
                    && matches!(payload_type, Some("function_call" | "custom_tool_call"))
                {
                    self.tool_calls += 1;
                }
                self.codex_pr(&record["payload"], payload_type);
            }
        }
    }

    fn add_pr(&mut self, url: &str) {
        if let Some(url) = pull_request_url(url)
            && self.prs.len() < MAX_PRS
            && !self.prs.contains(&url)
        {
            self.prs.push(url);
        }
    }

    fn codex_pr(&mut self, payload: &Value, kind: Option<&str>) {
        let Some(call) = payload.get("call_id").and_then(Value::as_str) else {
            return;
        };
        match kind {
            Some("function_call" | "custom_tool_call") => {
                let input = payload.get("arguments").or_else(|| payload.get("input"));
                if input.is_some_and(|i| i.to_string().contains("gh pr create")) {
                    self.pr_calls.insert(call.to_owned());
                }
            }
            Some("function_call_output" | "custom_tool_call_output")
                if self.pr_calls.remove(call) =>
            {
                // Text, or a list of texts; a text can itself be JSON with the output inside.
                let output = match payload.get("output") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(parts)) => {
                        let texts = parts.iter().filter_map(|p| p.get("text")?.as_str());
                        texts.collect::<Vec<_>>().join("\n")
                    }
                    _ => return,
                };
                // `gh` prints the address last, on a line of its own; for one that was there
                // before, it fails and says so.
                if output.contains("already exists") {
                    return;
                }
                let output = output.replace("\\r", "\n").replace("\\n", "\n");
                let output = output.replace('"', "\n");
                let mut lines = output.lines().rev().map(str::trim);
                let made = lines.find(|l| {
                    l.starts_with("https://") && pull_request_url(l).is_some_and(|url| url == *l)
                });
                if let Some(url) = made {
                    self.add_pr(url);
                }
            }
            _ => {}
        }
    }
}

/// More than anyone reads in one list.
const MAX_PRS: usize = 50;

/// `https://host/owner/repo/pull/12` at the start of `text`, without what follows it.
pub(crate) fn pull_request_url(text: &str) -> Option<String> {
    let rest = text.strip_prefix("https://")?;
    let mut parts = rest.splitn(5, '/');
    let mut part = || parts.next().filter(|p| !p.is_empty() && p.len() <= 100);
    let (host, owner, repo) = (part()?, part()?, part()?);
    let plain = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    if ![host, owner, repo].into_iter().all(plain) || part()? != "pull" {
        return None;
    }
    let tail = parts.next()?;
    let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
    let number: u32 = tail[..digits].parse().ok().filter(|n| *n > 0)?;
    Some(format!("https://{host}/{owner}/{repo}/pull/{number}"))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(haystack, needle).is_some()
}

// The display parser deliberately caps huge lines. Usage only needs small
// metadata fields; Serde skips unknown fields without materializing their contents.
#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct UsageRecord {
    #[serde(
        rename = "type",
        deserialize_with = "super::transcript::null_as_default"
    )]
    kind: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    subtype: String,
    timestamp: Option<String>,
    #[serde(
        rename = "requestId",
        deserialize_with = "super::transcript::null_as_default"
    )]
    request_id: String,
    #[serde(
        rename = "isSidechain",
        deserialize_with = "super::transcript::null_as_default"
    )]
    sidechain: bool,
    message: Option<UsageMessage>,
    payload: Option<UsagePayload>,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct UsageMessage {
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    id: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    model: String,
    usage: Option<Value>,
    #[serde(deserialize_with = "usage_content")]
    content: Vec<UsageBlock>,
}

fn usage_content<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<UsageBlock>, D::Error> {
    struct Content;
    impl<'de> serde::de::Visitor<'de> for Content {
        type Value = Vec<UsageBlock>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a message string or content array")
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut blocks = Vec::new();
            while let Some(block) = seq.next_element()? {
                blocks.push(block);
            }
            Ok(blocks)
        }
    }
    d.deserialize_any(Content)
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct UsageBlock {
    #[serde(
        rename = "type",
        deserialize_with = "super::transcript::null_as_default"
    )]
    kind: String,
    #[serde(deserialize_with = "super::transcript::null_as_default")]
    id: String,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct UsagePayload {
    #[serde(
        rename = "type",
        deserialize_with = "super::transcript::null_as_default"
    )]
    kind: String,
    timestamp: Option<String>,
    info: Option<Value>,
}

fn scan_oversized(
    stats: &mut FileStats,
    kind: LogKind,
    reader: &mut BufReader<File>,
    start: u64,
    end: u64,
) -> std::io::Result<()> {
    reader.seek(SeekFrom::Start(start))?;
    let record = read_large_metadata::<UsageRecord>(reader, end - start)?;
    if let Some(record) = record
        && let Ok(line) = serde_json::to_vec(&record)
    {
        stats.add_line(kind, &line);
    }
    reader.seek(SeekFrom::Start(end))?;
    Ok(())
}

/// Scan from `stats.consumed` through the last complete line in the snapshot.
fn scan_into(
    stats: &mut FileStats,
    kind: LogKind,
    mut file: File,
    size: u64,
) -> std::io::Result<()> {
    if size < stats.consumed {
        *stats = FileStats::default(); // Truncated or replaced: start over.
    }
    file.seek(SeekFrom::Start(stats.consumed))?;
    // A writer can append faster than the scanner. Leave those bytes for the next poll.
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut line = Vec::new();
    while let Some(found) = read_line_capped(
        &mut reader.by_ref().take(size - stats.consumed),
        &mut line,
        MAX_RECORD_BYTES,
    )? {
        match found {
            CappedLine::Complete(read) => {
                stats.consumed += read as u64;
                if std::mem::take(&mut stats.in_long_line) {
                    let (start, end) = (stats.long_line_start, stats.consumed);
                    scan_oversized(stats, kind, &mut reader, start, end)?;
                } else {
                    stats.add_line(kind, &line);
                }
            }
            CappedLine::Oversized(read) => {
                let start = if stats.in_long_line {
                    stats.long_line_start
                } else {
                    stats.consumed
                };
                stats.consumed += read as u64;
                stats.in_long_line = false;
                let end = stats.consumed;
                scan_oversized(stats, kind, &mut reader, start, end)?;
            }
            CappedLine::Partial { read, over } => {
                // An unfinished record is read again next poll, unless it is
                // already too long to keep: then its bytes are passed for good.
                if over || stats.in_long_line {
                    if !stats.in_long_line {
                        stats.long_line_start = stats.consumed;
                    }
                    stats.consumed += read as u64;
                    stats.in_long_line = true;
                }
                break;
            }
        }
    }
    Ok(())
}

/// Scan a whole transcript without any cache (used by tests and one-off callers).
pub fn scan_file(kind: LogKind, path: &Path) -> std::io::Result<FileStats> {
    let mut stats = FileStats::default();
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    scan_into(&mut stats, kind, file, size)?;
    Ok(stats)
}

type CacheEntry = (
    u64,
    Option<SystemTime>,
    Option<(u64, u64)>,
    Vec<u8>,
    Arc<FileStats>,
);

/// Which file this is (device and inode): a log replaced at the same path by a
/// longer one is not the old file grown. `None` where it cannot be told.
pub(super) fn file_identity(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// The last bytes before `end` (empty when they cannot be read). A file that only
/// grew past `end` still holds them; one rewritten in place or replaced, which
/// `file_identity` cannot tell on Windows, almost never does.
pub(super) fn bytes_before(mut file: &File, end: u64) -> Vec<u8> {
    let start = end.saturating_sub(256);
    let mut bytes = vec![0; (end - start) as usize];
    if file
        .seek(SeekFrom::Start(start))
        .and_then(|_| file.read_exact(&mut bytes))
        .is_err()
    {
        bytes.clear();
    }
    bytes
}

pub(super) fn cache() -> &'static Mutex<HashMap<PathBuf, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cached scan: transcripts are append-only, so an unchanged file costs nothing
/// and a grown file is only read from where the previous scan stopped.
pub fn scan_file_cached(kind: LogKind, path: &Path) -> Arc<FileStats> {
    // Most files did not change: a look at the metadata is cheaper than opening them.
    if let Ok(meta) = std::fs::metadata(path)
        && let Ok(guard) = cache().lock()
        && let Some((len, modified, id, _, stats)) = guard.get(path)
        && (*len, *modified, *id) == (meta.len(), meta.modified().ok(), file_identity(&meta))
    {
        return stats.clone();
    }
    let Ok(file) = File::open(path) else {
        return Arc::default();
    };
    let Ok(meta) = file.metadata() else {
        return Arc::default();
    };
    scan_file_cached_at(kind, path, file, &meta)
}

pub(super) fn scan_file_cached_at(
    kind: LogKind,
    path: &Path,
    file: File,
    meta: &std::fs::Metadata,
) -> Arc<FileStats> {
    let signature = (meta.len(), meta.modified().ok());
    let identity = file_identity(meta);
    let previous = cache().lock().ok().and_then(|g| g.get(path).cloned());
    let mut stats = match previous {
        Some((len, modified, id, _, stats)) if id == identity && (len, modified) == signature => {
            return stats;
        }
        Some((len, _, id, tail, stats))
            if id == identity && len < signature.0 && bytes_before(&file, len) == tail =>
        {
            stats
        }
        // Shrunk, replaced or rewritten, including a previously unfinished suffix.
        _ => Arc::default(),
    };
    let tail = bytes_before(&file, signature.0);
    if scan_into(Arc::make_mut(&mut stats), kind, file, signature.0).is_err() {
        return stats;
    }
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= super::MAX_CACHED_FILES && !guard.contains_key(path) {
            return stats;
        }
        guard.insert(
            path.to_path_buf(),
            (signature.0, signature.1, identity, tail, stats.clone()),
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
    fn a_pull_request_address_ends_with_its_number() {
        let ok = |s: &str| pull_request_url(s);
        let url = "https://github.com/team/app/pull/12";
        assert_eq!(ok(url).as_deref(), Some(url));
        assert_eq!(ok(&format!("{url}#issue-1")).as_deref(), Some(url));
        assert_eq!(ok(&format!("{url}\\nDone")).as_deref(), Some(url));
        for bad in [
            "http://github.com/team/app/pull/12",
            "https://github.com/team/app/pull/0",
            "https://github.com/team/app/pull/new",
            "https://github.com/team/app/issues/12",
            "https://a@github.com/team/app/pull/12",
            "https://github.com/team/app",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
    }

    #[test]
    fn pull_requests_a_session_opened_are_listed_once() {
        let url = |n: u32| format!("https://github.com/team/app/pull/{n}");
        let link = |n: u32| json!({"type": "pr-link", "prNumber": n, "prUrl": url(n)}).to_string();
        let mut claude = FileStats::default();
        for line in [link(4), link(9), link(4)] {
            claude.add_line(LogKind::Claude, line.as_bytes());
        }
        // Only talked about: not its own.
        let said = assistant(
            "m",
            "r",
            usage(1, 1, 0, 0),
            json!({"type": "text", "text": url(7)}),
        );
        claude.add_line(LogKind::Claude, said.to_string().as_bytes());
        assert_eq!(claude.prs, [url(4), url(9)]);

        let mut codex = FileStats::default();
        let item =
            |payload: Value| json!({"type": "response_item", "payload": payload}).to_string();
        for line in [
            item(
                json!({"type": "function_call", "call_id": "a", "arguments": "{\"cmd\":\"gh pr create --fill\"}"}),
            ),
            item(
                json!({"type": "function_call", "call_id": "b", "arguments": "{\"cmd\":\"gh pr view 3\"}"}),
            ),
            item(json!({"type": "function_call_output", "call_id": "b", "output": url(3)})),
            item(json!({"type": "function_call_output", "call_id": "a",
                "output": format!("see https://github.com/team/app/pull/new/x\n{}\n", url(5))})),
        ] {
            codex.add_line(LogKind::Codex, line.as_bytes());
        }
        assert_eq!(codex.prs, [url(5)]);
        // As the `exec` tool records it: a script, and its output in parts.
        let made = format!("Creating pull request\n{}\n", url(6));
        let failed = format!(
            "a pull request for branch \"x\" already exists:\n{}\n",
            url(7)
        );
        let found = format!("docs/a.md: run gh pr create, see {} for one\n", url(8));
        let inside = json!({"chunk_id": "1", "output": format!("{}\r\n", url(9))}).to_string();
        for (n, said) in [made, failed, found, inside].into_iter().enumerate() {
            let input = r#"text(await tools.exec_command({cmd:"gh pr create --fill"}))"#;
            let call = json!({"type": "custom_tool_call", "call_id": n.to_string(), "name": "exec", "input": input});
            let parts = json!([
                {"type": "input_text", "text": "Script completed\nWall time 1.0 seconds\nOutput:\n"},
                {"type": "input_text", "text": said},
            ]);
            let result = json!({"type": "custom_tool_call_output", "call_id": n.to_string(), "output": parts});
            codex.add_line(LogKind::Codex, item(call).as_bytes());
            codex.add_line(LogKind::Codex, item(result).as_bytes());
        }
        assert_eq!(codex.prs, [url(5), url(6), url(9)]);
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
        // Another test may empty the shared cache between the two looks.
        assert!((0..100).any(|_| Arc::ptr_eq(
            &scan_file_cached(LogKind::Claude, &path),
            &scan_file_cached(LogKind::Claude, &path)
        )));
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
    fn codex_input_leaves_out_what_was_read_from_and_written_to_the_cache() {
        let row = json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{
            "input_tokens":100,"cached_input_tokens":40,"cache_write_input_tokens":60,"output_tokens":10}}}});
        let usage = codex_usage_from_record(&row).unwrap();
        assert_eq!(
            (usage.input, usage.cache_read, usage.cache_creation),
            (0, 40, 60)
        );
        assert_eq!((usage.output, usage.total), (10, 110));
    }

    #[test]
    fn growing_codex_scan_resumes_at_the_split_character_once() {
        use std::io::Write;
        let kind = LogKind::Codex;
        let path = std::env::temp_dir().join(format!("seeagents-growing-{}", uuid::Uuid::new_v4()));
        let mut writer = File::create_new(&path).unwrap();
        let empty = scan_file_cached(kind, &path);
        assert_eq!(
            (empty.consumed, empty.tool_calls, empty.codex_requests),
            (0, 0, 0)
        );

        let count = br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":12}}}}"#;
        writer.write_all(count).unwrap();
        writer.write_all(b"\n{broken token_count}\n").unwrap();
        writer.write_all(b"{\"function_call\":\"\xff\"}\n").unwrap();
        let last_complete = writer.metadata().unwrap().len();
        let call = r#"{"type":"response_item","payload":{"type":"function_call","name":"검색"}}"#;
        let split = call.find('검').unwrap() + 1;
        writer.write_all(&call.as_bytes()[..split]).unwrap();

        let mut stats = scan_file_cached(kind, &path);
        assert_eq!(stats.consumed, last_complete);
        assert_eq!(
            (
                stats.usage(kind).total,
                stats.codex_requests,
                stats.tool_calls
            ),
            (12, 1, 0)
        );

        // Append after a scanner sampled the length but before it reads its last line.
        let reader = File::open(&path).unwrap();
        let before_append = reader.metadata().unwrap().len();
        writer.write_all(&call.as_bytes()[split..]).unwrap();
        writer.write_all(b"\n").unwrap();
        scan_into(Arc::make_mut(&mut stats), kind, reader, before_append).unwrap();
        assert_eq!((stats.consumed, stats.tool_calls), (last_complete, 0));

        for _ in 0..2 {
            let resumed = scan_file_cached(kind, &path);
            assert_eq!(resumed.consumed, writer.metadata().unwrap().len());
            assert_eq!(
                (
                    resumed.usage(kind).total,
                    resumed.codex_requests,
                    resumed.tool_calls
                ),
                (12, 1, 1)
            );
        }
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_unfinished_oversized_record_is_passed_once_and_not_buffered() {
        use std::io::Write;
        let kind = LogKind::Codex;
        let path = std::env::temp_dir().join(format!("seeagents-huge-{}", uuid::Uuid::new_v4()));
        let mut writer = File::create_new(&path).unwrap();
        let call = r#"{"type":"response_item","payload":{"type":"function_call"}}"#;
        writeln!(writer, "{call}").unwrap();
        // A record still being written that is already over the cap.
        writer
            .write_all(
                br#"{"type":"response_item","payload":{"type":"function_call","arguments":""#,
            )
            .unwrap();
        writer.write_all(&vec![b'x'; MAX_RECORD_BYTES]).unwrap();
        let first = scan_file_cached(kind, &path);
        let size = writer.metadata().unwrap().len();
        assert_eq!((first.tool_calls, first.consumed), (1, size));
        assert!(first.in_long_line);

        // It keeps growing: only the new bytes are scanned until completion; then metadata is counted once.
        writer.write_all(&[b'x'; 1024]).unwrap();
        writer.write_all(b"\"}}\n").unwrap();
        writeln!(writer, "{call}").unwrap();
        for _ in 0..2 {
            let next = scan_file_cached(kind, &path);
            assert_eq!(next.tool_calls, 3);
            assert_eq!(next.consumed, writer.metadata().unwrap().len());
            assert!(!next.in_long_line);
        }
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn shrinking_an_unfinished_file_replaces_cached_counts() {
        let path = std::env::temp_dir().join(format!("seeagents-rewrite-{}", uuid::Uuid::new_v4()));
        let call = r#"{"type":"response_item","payload":{"type":"function_call"}}"#;
        std::fs::write(&path, format!("{call}\n{{{}", "x".repeat(1024))).unwrap();
        let old = scan_file_cached(LogKind::Codex, &path);
        assert_eq!(old.tool_calls, 1);
        // The replacement is longer than the consumed prefix, shorter than the previous file.
        let new = br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":9}}}}
"#;
        assert!(new.len() as u64 > old.consumed);
        std::fs::write(&path, new).unwrap();
        let fresh = scan_file_cached(LogKind::Codex, &path);
        assert_eq!(
            (fresh.tool_calls, fresh.usage(LogKind::Codex).total),
            (0, 9)
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn null_metadata_fields_read_as_missing() {
        let record: UsageRecord = serde_json::from_str(
            r#"{"type":"assistant","subtype":null,"requestId":null,"isSidechain":null,
                "message":{"id":null,"model":null,"content":[{"type":"tool_use","id":null}],
                           "usage":{"input_tokens":3}}}"#,
        )
        .expect("null fields must not drop the record");
        assert_eq!(record.kind, "assistant");
        assert_eq!(record.message.unwrap().content.len(), 1);
    }

    /// A log rewritten in place with longer content (same file, so no identity
    /// change on any platform) is scanned from its start.
    #[test]
    fn a_longer_in_place_rewrite_is_not_read_as_growth() {
        let path = std::env::temp_dir().join(format!("seeagents-inplace-{}", uuid::Uuid::new_v4()));
        let call = r#"{"type":"response_item","payload":{"type":"function_call"}}"#;
        std::fs::write(&path, format!("{call}\n")).unwrap();
        assert_eq!(scan_file_cached(LogKind::Codex, &path).tool_calls, 1);
        std::fs::write(&path, format!("{}\n{call}\n", " ".repeat(call.len()))).unwrap();
        let fresh = scan_file_cached(LogKind::Codex, &path);
        assert_eq!(fresh.tool_calls, 1);
        std::fs::remove_file(path).unwrap();
    }

    /// A log replaced (renamed over) by a longer one is scanned from its start.
    #[cfg(unix)]
    #[test]
    fn a_longer_replacement_is_not_read_as_growth() {
        let path = std::env::temp_dir().join(format!("seeagents-replace-{}", uuid::Uuid::new_v4()));
        let call = r#"{"type":"response_item","payload":{"type":"function_call"}}"#;
        std::fs::write(&path, format!("{call}\n")).unwrap();
        assert_eq!(scan_file_cached(LogKind::Codex, &path).tool_calls, 1);
        let next = path.with_extension("next");
        std::fs::write(&next, format!("{}\n{call}\n", " ".repeat(call.len()))).unwrap();
        std::fs::rename(&next, &path).unwrap();
        let fresh = scan_file_cached(LogKind::Codex, &path);
        // Continuing at the old end would count the call a second time.
        assert_eq!(fresh.tool_calls, 1);
        assert_eq!(fresh.consumed, std::fs::metadata(&path).unwrap().len());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn whole_file_scan_counts_large_record_and_calls_in_the_middle() {
        use std::io::{BufWriter, Write};
        let path = std::env::temp_dir().join(format!("seeagents-long-{}", uuid::Uuid::new_v4()));
        let mut writer = BufWriter::new(File::create_new(&path).unwrap());
        writeln!(writer, r#"{{"timestamp":"2033-05-18T03:30:00Z"}}"#).unwrap();
        let call = r#"{"type":"response_item","payload":{"type":"function_call"}}"#;
        for _ in 0..25_000 {
            writeln!(writer, "{call}").unwrap();
        }
        writeln!(
            writer,
            r#"{{"type":"response_item","payload":{{"type":"function_call","arguments":"{}"}}}}"#,
            "x".repeat(3 * 1024 * 1024)
        )
        .unwrap();
        writer.write_all(b"{incomplete").unwrap();
        writer.flush().unwrap();
        drop(writer);

        let stats = scan_file(LogKind::Codex, &path).unwrap();
        assert_eq!(stats.tool_calls, 25_001);
        assert_eq!(
            stats.consumed + b"{incomplete".len() as u64,
            std::fs::metadata(&path).unwrap().len()
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn unrepresentable_token_sums_saturate_and_invalid_totals_are_ignored() {
        let mut stats = FileStats::default();
        for id in ["m1", "m2"] {
            let row = assistant(
                id,
                "r",
                usage(u64::MAX, 1, 2, 3),
                json!({"type":"text","text":"test"}),
            );
            stats.add_line(LogKind::Claude, row.to_string().as_bytes());
        }
        let usage = stats.usage(LogKind::Claude);
        assert_eq!(
            (usage.requests, usage.input, usage.total),
            (2, u64::MAX, u64::MAX)
        );
        assert_eq!(stats.context.unwrap().used, u64::MAX);
        assert_eq!(usage.plus(usage).total, u64::MAX);

        let count = |total: Value| json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":total}}});
        stats.add_line(
            LogKind::Codex,
            count(json!({"input_tokens":u64::MAX,"output_tokens":2}))
                .to_string()
                .as_bytes(),
        );
        stats.add_line(LogKind::Codex, count(Value::Null).to_string().as_bytes());
        let usage = stats.usage(LogKind::Codex);
        assert_eq!(
            (usage.requests, usage.input, usage.total),
            (1, u64::MAX, u64::MAX)
        );
    }

    #[test]
    fn codex_compaction_clears_the_context_until_the_next_count() {
        let count = json!({"type":"event_msg","payload":{"type":"token_count","info":{
            "total_token_usage":{"total_tokens":900},
            "last_token_usage":{"input_tokens":200000,"total_tokens":200000},
            "model_context_window":272000}}});
        for marker in [
            json!({"type":"compacted","payload":{"message":""}}),
            json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
        ] {
            let mut st = FileStats::default();
            st.add_line(LogKind::Codex, count.to_string().as_bytes());
            assert!(st.context.is_some());
            st.add_line(LogKind::Codex, marker.to_string().as_bytes());
            assert_eq!(st.context, None, "{marker}");
            assert_eq!(st.usage(LogKind::Codex).total, 900);
        }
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
            }),
            "a model without a known 1M default has 200k"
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

    #[test]
    fn cumulative_reset_and_duplicate_are_counted_once() {
        let mut state = FileStats::default();
        for total in [100, 100, 20] {
            let row = json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":total,"total_tokens":total}}}});
            state.add_line(LogKind::Codex, row.to_string().as_bytes());
        }
        let usage = state.usage(LogKind::Codex);
        assert_eq!((usage.requests, usage.input, usage.total), (2, 120, 120));
    }

    #[test]
    fn claude_windows_follow_the_model_family() {
        use ClaudeFamily::*;
        for (model, family) in [
            ("claude-fable-5-2", Some(Default1m)),
            ("claude-sonnet-5-5", Some(Default1m)),
            ("claude-sonnet-5", Some(Default1m)),
            ("claude-haiku-5-5", Some(Default1m)),
            ("claude-opus-5-5", Some(Default1m)),
            ("claude-opus-5-6", Some(Default1m)),
            ("claude-sonnet-5-6", Some(Default1m)),
            ("claude-opus-4-7-20260101", Some(Default1m)),
            ("claude-opus-4-6", Some(Optional1m)),
            ("claude-sonnet-4-6", Some(Optional1m)),
            ("claude-sonnet-4-5-20250929", None),
            ("claude-haiku-4-5", None),
            ("claude-3-5-sonnet-20241022", None),
            ("<synthetic>", None),
            ("", None),
        ] {
            assert_eq!(claude_family(model), family, "{model}");
        }
        assert_eq!(claude_window("claude-sonnet-4-5", 1000), CLAUDE_WINDOW);
        assert_eq!(claude_window("claude-opus-4-6[1m]", 1000), CLAUDE_WINDOW_1M);
        assert_eq!(claude_window("claude-haiku-4-5", 250_000), CLAUDE_WINDOW_1M);
    }

    #[test]
    fn claude_inferred_window_survives_compaction_for_same_model() {
        let mut state = FileStats::default();
        for (id, used) in [("a", 250_000), ("b", 130_000)] {
            let mut row = assistant(
                id,
                "r",
                usage(used, 0, 0, 0),
                json!({"type":"text","text":"x"}),
            );
            row["message"]["model"] = json!("claude-test");
            state.add_line(LogKind::Claude, row.to_string().as_bytes());
            assert_eq!(state.context.unwrap().window, 1_000_000);
            state.add_line(
                LogKind::Claude,
                br#"{"type":"system","subtype":"compact_boundary"}"#,
            );
            assert_eq!(state.context, None);
        }
    }

    #[test]
    fn oversized_claude_record_preserves_usage_after_large_content() {
        let path =
            std::env::temp_dir().join(format!("seeagents-use-large-{}", uuid::Uuid::new_v4()));
        let row = assistant(
            "a",
            "r",
            usage(75, 25, 0, 0),
            json!({"type":"text","text":"x".repeat(MAX_RECORD_BYTES + 1)}),
        );
        std::fs::write(&path, format!("{row}\n")).unwrap();
        let stats = scan_file(LogKind::Claude, &path).unwrap();
        assert_eq!(stats.usage(LogKind::Claude).total, 100);
        std::fs::remove_file(path).unwrap();
    }
}
