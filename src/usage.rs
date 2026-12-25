//! Token use and API-equivalent cost from local session logs: per day, model and project.
//!
//! Claude: each assistant response's `usage` (deduplicated by message id + request id,
//! like the board). Codex: the growth of its cumulative `token_count` between records.
//! Antigravity: the token counts of each `PLANNER_RESPONSE` in its transcripts.
//! Cost is what the same tokens would cost on the provider's API at list prices;
//! subscriptions are billed differently, so this is a size estimate, not a bill.
//! `price_source` says where a price came from: `list` (a published price below),
//! `estimate` (a model newer than the table, priced like its closest listed relative)
//! or `custom` (the user's `prices` setting, which always wins).

use crate::board::{
    Roots,
    history::{all_files, light},
    subagents::subagent_files,
    tokens::LogKind,
};
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::Path,
    sync::Arc,
    time::SystemTime,
};

const LINE_CAP: usize = 4 * 1024 * 1024;

/// How many days a report can cover.
pub const DAYS: std::ops::RangeInclusive<u64> = 1..=120;

#[derive(Default, Serialize)]
pub struct UsageReport {
    pub rows: Vec<UsageRow>,
    pub skipped: Skipped,
}

#[derive(Default, Serialize, Debug, PartialEq)]
pub struct Skipped {
    oversized: usize,
    unparsable: usize,
    unreadable_files: usize,
}

impl Skipped {
    fn merge(&mut self, other: &Self) {
        self.oversized += other.oversized;
        self.unparsable += other.unparsable;
        self.unreadable_files += other.unreadable_files;
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UsageRow {
    /// Local date `YYYY-MM-DD`.
    pub day: String,
    pub provider: &'static str,
    pub model: String,
    pub project: String,
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    /// USD at API list prices, when the model's price is known.
    pub cost: Option<f64>,
    /// `list` | `estimate` | `custom`; `None` when there is no price.
    pub price_source: Option<&'static str>,
}

/// Input, output, cache write and cache read tokens, then how many of the cache
/// writes are kept for an hour (a part of the third number, not more tokens).
type Tokens = [u64; 5];

/// $ per million tokens: input, output, cache write (5 min; see `cost_with` for an
/// hour), cache read.
pub fn price(model: &str) -> Option<[f64; 4]> {
    let m = model.to_ascii_lowercase();
    let m = m
        .trim_start_matches("anthropic.")
        .trim_start_matches("claude-");
    // (prefix, input, output, cache read); cache write = 1.25 × input.
    const TABLE: &[(&str, f64, f64, f64)] = &[
        ("fable-5-2", 8.0, 40.0, 0.20),
        ("mythos-5-2", 8.0, 40.0, 0.20),
        ("fable-5-1", 10.0, 50.0, 1.0),
        ("mythos-5-1", 10.0, 50.0, 1.0),
        ("fable-5", 10.0, 50.0, 1.0),
        ("opus-5-6", 4.0, 20.0, 0.20),
        ("opus-5-5", 4.0, 20.0, 0.20),
        ("opus-5", 5.0, 25.0, 0.50),
        ("opus-4-8", 5.0, 25.0, 0.50),
        ("opus-4-7", 5.0, 25.0, 0.50),
        ("opus-4-6", 5.0, 25.0, 0.50),
        ("opus-4-5", 5.0, 25.0, 0.50),
        ("opus-4-1", 15.0, 75.0, 1.50),
        ("opus-4", 15.0, 75.0, 1.50),
        ("sonnet-5-6", 2.0, 10.0, 0.10),
        ("sonnet-5-5", 2.0, 10.0, 0.10),
        ("sonnet-5", 2.0, 10.0, 0.20),
        ("sonnet-4-6", 3.0, 15.0, 0.30),
        ("sonnet-4-5", 3.0, 15.0, 0.30),
        ("sonnet-4", 3.0, 15.0, 0.30),
        ("3-7-sonnet", 3.0, 15.0, 0.30),
        ("haiku-5-5", 0.10, 0.50, 0.01),
        ("haiku-4-5", 1.0, 5.0, 0.10),
        ("3-5-haiku", 0.80, 4.0, 0.08),
    ];
    TABLE
        .iter()
        .find(|(p, ..)| m.starts_with(p))
        .map(|(_, i, o, r)| [*i, *o, *i * 1.25, *r])
}

/// `model` is `prefix` or `prefix` followed by a `-`/`_` suffix (`gpt-5` is not `gpt-5.2`).
fn family(model: &str, prefix: &str) -> bool {
    model
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', ':', '@']))
}

/// OpenAI and Google prices, $ per million tokens: (prefix, input, output, cache read).
/// GPT-6 cache write uses 30m rate; other writes use input. Storage, tool charges,
/// long-context and service-tier surcharges are excluded.
/// Sources: https://developers.openai.com/api/docs/pricing and
/// https://ai.google.dev/gemini-api/docs/pricing (standard text, <=200k Gemini prompts).
const OTHER_TABLE: &[(&str, f64, f64, f64)] = &[
    ("gpt-6.3-astra", 8.0, 40.0, 0.40),
    ("gpt-6.2-astra", 8.0, 40.0, 0.40),
    ("gpt-6.2-sol", 2.0, 10.0, 0.10),
    ("gpt-6.1-sol", 2.0, 10.0, 0.10),
    ("gpt-6.1-terra", 1.0, 5.0, 0.05),
    ("gpt-6-astra", 10.0, 50.0, 1.0),
    ("gpt-6-luna", 0.10, 0.50, 0.01),
    ("gpt-5.3-codex", 1.75, 14.0, 0.175),
    ("gpt-5.2-codex", 1.75, 14.0, 0.175),
    ("gpt-5.2", 1.75, 14.0, 0.175),
    ("gpt-5.1-codex-mini", 0.25, 2.0, 0.025),
    ("gpt-5.1-codex-max", 1.25, 10.0, 0.125),
    ("gpt-5.1-codex", 1.25, 10.0, 0.125),
    ("gpt-5.1", 1.25, 10.0, 0.125),
    ("gpt-5-codex-mini", 0.25, 2.0, 0.025),
    ("gpt-5-codex", 1.25, 10.0, 0.125),
    ("gpt-5-mini", 0.25, 2.0, 0.025),
    ("gpt-5-nano", 0.05, 0.40, 0.005),
    ("gpt-5", 1.25, 10.0, 0.125),
    ("codex-mini-latest", 1.50, 6.0, 0.375),
    ("o4-mini", 1.10, 4.40, 0.275),
    ("o3", 2.0, 8.0, 0.50),
    ("gemini-4-carbon", 4.0, 20.0, 0.20),
    ("gemini-4-argon", 4.0, 20.0, 0.20),
    ("gemini-4-neon", 3.0, 15.0, 0.15),
    ("gemini-4-hydrogen", 1.50, 7.50, 0.075),
    ("gemini-3.1-pro", 2.0, 12.0, 0.20),
    ("gemini-3-pro", 2.0, 12.0, 0.20),
    ("gemini-3-flash", 0.50, 3.0, 0.05),
    ("gemini-2.5-pro", 1.25, 10.0, 0.125),
    ("gemini-2.5-flash-lite", 0.10, 0.40, 0.01),
    ("gemini-2.5-flash", 0.30, 2.50, 0.03),
];

/// Newer models of a listed family, priced like its newest listed model (an estimate,
/// marked as such): (family prefix, listed model used).
const ESTIMATE_FAMILIES: &[(&str, &str)] = &[
    ("gpt-5", "gpt-5.3-codex"),
    ("gpt-6", "gpt-6.2-sol"),
    ("gemini", "gemini-4-neon"),
];

/// A user price (`prices` setting): the longest matching prefix wins.
fn custom_price(model: &str, overrides: &[crate::settings::PriceOverride]) -> Option<[f64; 4]> {
    overrides
        .iter()
        .filter(|o| model.starts_with(&o.model.trim().to_ascii_lowercase()))
        .max_by_key(|o| o.model.trim().len())
        .map(|o| {
            [
                o.input,
                o.output,
                o.cache_write.unwrap_or(o.input),
                o.cache_read.unwrap_or(o.input),
            ]
        })
}

/// Price of a model and where it came from (`custom` | `list` | `estimate`).
pub fn price_for(
    model: &str,
    overrides: &[crate::settings::PriceOverride],
) -> Option<([f64; 4], &'static str)> {
    let m = model.trim().to_ascii_lowercase();
    let normalized = m
        .trim_start_matches("openai/")
        .trim_start_matches("google/")
        .trim_start_matches("anthropic/");
    if let Some(p) = custom_price(&m, overrides).or_else(|| custom_price(normalized, overrides)) {
        return Some((p, "custom"));
    }
    if let Some(p) = price(normalized) {
        return Some((p, "list"));
    }
    let m = normalized;
    let listed = |prefix: &str| {
        OTHER_TABLE
            .iter()
            .find(|(p, ..)| *p == prefix)
            .map(|(_, i, o, r)| {
                [
                    *i,
                    *o,
                    if prefix.starts_with("gpt-6") {
                        *i * 1.25
                    } else {
                        *i
                    },
                    *r,
                ]
            })
    };
    if let Some((prefix, ..)) = OTHER_TABLE.iter().find(|(p, ..)| family(m, p)) {
        let suffix = m.strip_prefix(prefix).unwrap_or_default();
        // Unknown variants may have different prices. Only known identifiers and
        // versioned/date snapshots (including Gemini preview) count as list prices.
        let known = suffix.is_empty()
            || (prefix.starts_with("gemini-")
                && matches!(suffix, "-low" | "-medium" | "-high" | "-xhigh"))
            || suffix == "-preview"
            || suffix
                .strip_prefix('-')
                .is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok());
        return listed(prefix).map(|p| (p, if known { "list" } else { "estimate" }));
    }
    ESTIMATE_FAMILIES
        .iter()
        .find(|(fam, _)| m.starts_with(fam))
        .and_then(|(_, base)| listed(base))
        .map(|p| (p, "estimate"))
}

/// Cache writes kept for an hour cost twice the input price. A price the user set
/// (`custom`) covers every cache write.
fn cost_with((price, source): ([f64; 4], &str), t: Tokens) -> f64 {
    let [input, output, write, read, hour] = t.map(|n| n as f64);
    let hour_price = if source == "custom" {
        price[2]
    } else {
        price[0] * 2.0
    };
    (input * price[0]
        + output * price[1]
        + (write - hour) * price[2]
        + hour * hour_price
        + read * price[3])
        / 1e6
}

#[cfg(test)]
fn cost_of(model: &str, t: Tokens) -> Option<f64> {
    price(model).map(|p| cost_with((p, "list"), t))
}

fn local_day(ts: &str, fallback: SystemTime) -> String {
    DateTime::parse_from_rfc3339(ts)
        .map(|t| t.with_timezone(&Local))
        .unwrap_or_else(|_| DateTime::<Utc>::from(fallback).with_timezone(&Local))
        .format("%Y-%m-%d")
        .to_string()
}

fn folder(cwd: &str) -> String {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("?")
        .chars()
        .take(60)
        .collect()
}

type Key = (String, &'static str, String, String);

/// Which agent wrote a log file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Src {
    Log(LogKind),
    Antigravity,
}

/// Antigravity transcripts name no folder; their rows are grouped under this project.
const AGY_PROJECT: &str = "(Antigravity)";

fn add(acc: &mut HashMap<Key, Tokens>, key: Key, t: Tokens) {
    let slot = acc.entry(key).or_insert([0; 5]);
    for (a, b) in slot.iter_mut().zip(t) {
        *a = a.saturating_add(b);
    }
}

fn scan(src: Src, path: &Path, modified: SystemTime, usage: &mut FileUsage) {
    use crate::library::{RecordError, transcript_records};
    let Ok(file) = File::open(path) else {
        usage.skipped.unreadable_files += 1;
        return;
    };
    let records = transcript_records(BufReader::new(file), LINE_CAP, || false).filter_map(|line| {
        match line {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => return Some(value),
                Err(_) => usage.skipped.unparsable += 1,
            },
            Err(RecordError::Oversized) => usage.skipped.oversized += 1,
            Err(RecordError::Unreadable) => usage.skipped.unreadable_files += 1,
        }
        None
    });
    let kind = match src {
        Src::Log(kind) => kind,
        Src::Antigravity => return scan_agy(records, modified, &mut usage.rows),
    };
    let mut cwd = String::new();
    // Claude: (message id, request id) → (day, model, max per field).
    let mut responses: HashMap<(String, String), (String, String, Tokens)> = HashMap::new();
    // Codex: running model and the last cumulative totals.
    let mut codex_model = String::from("codex");
    let mut last: Tokens = [0; 5];
    for v in records {
        if cwd.is_empty() {
            if let Some(c) = v.get("cwd").and_then(Value::as_str) {
                cwd = c.to_owned();
            } else if let Some(c) = v.pointer("/payload/cwd").and_then(Value::as_str) {
                cwd = c.to_owned();
            }
        }
        let ts = v.get("timestamp").and_then(Value::as_str).unwrap_or("");
        match kind {
            LogKind::Claude => {
                if v.get("type").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                let msg = &v["message"];
                let Some(u) = msg.get("usage").filter(|u| u.is_object()) else {
                    continue;
                };
                let f = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let writes = f("cache_creation_input_tokens");
                let hour = u
                    .pointer("/cache_creation/ephemeral_1h_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let seen = [
                    f("input_tokens"),
                    f("output_tokens"),
                    writes,
                    f("cache_read_input_tokens"),
                    hour.min(writes),
                ];
                let id = (
                    msg.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    v.get("requestId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                );
                if id.0.is_empty() {
                    continue;
                }
                let model = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("claude")
                    .to_owned();
                if model == "<synthetic>" {
                    continue;
                }
                let e = responses
                    .entry(id)
                    .or_insert_with(|| (local_day(ts, modified), model, [0; 5]));
                for (a, b) in e.2.iter_mut().zip(seen) {
                    *a = (*a).max(b);
                }
            }
            LogKind::Codex => {
                if v.get("type").and_then(Value::as_str) == Some("turn_context")
                    && let Some(m) = v.pointer("/payload/model").and_then(Value::as_str)
                {
                    codex_model = m.to_owned();
                }
                let Some(u) = crate::board::tokens::codex_usage_from_record(&v) else {
                    continue;
                };
                let now = [u.input, u.output, u.cache_creation, u.cache_read, 0];
                // Cumulative: count the growth (a reset starts over).
                let delta: Tokens = if now.iter().zip(last).any(|(n, l)| *n < l) {
                    now
                } else {
                    std::array::from_fn(|i| now[i] - last[i])
                };
                last = now;
                if delta.iter().any(|d| *d > 0) {
                    add(
                        &mut usage.rows,
                        (
                            local_day(ts, modified),
                            "codex",
                            codex_model.clone(),
                            cwd.clone(),
                        ),
                        delta,
                    );
                }
            }
        }
    }
    let project = cwd;
    usage.responses = responses
        .into_iter()
        .map(|(id, (day, model, tokens))| (id, ((day, "claude", model, project.clone()), tokens)))
        .collect();
}

/// Antigravity: every `PLANNER_RESPONSE` is one request with its own token counts.
fn scan_agy(
    records: impl Iterator<Item = Value>,
    modified: SystemTime,
    acc: &mut HashMap<Key, Tokens>,
) {
    for v in records {
        if v.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let f = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let t = [
            f("input_tokens"),
            f("output_tokens"),
            0,
            f("cache_read_tokens"),
            0,
        ];
        if t.iter().all(|n| *n == 0) {
            continue;
        }
        let model = v
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("antigravity")
            .to_owned();
        let ts = v.get("created_at").and_then(Value::as_str).unwrap_or("");
        add(
            acc,
            (
                local_day(ts, modified),
                "antigravity",
                model,
                AGY_PROJECT.to_owned(),
            ),
            t,
        );
    }
}

/// Antigravity transcripts (`<root>/brain/<id>/.system_generated/logs/transcript.jsonl`)
/// written on or after `since`.
fn agy_files(
    roots: &Roots,
    since: chrono::NaiveDate,
) -> Vec<(std::path::PathBuf, SystemTime, String)> {
    let start = since.and_hms_opt(0, 0, 0).unwrap();
    // Allow for a local midnight transition (the date check below is authoritative).
    let cutoff = chrono::TimeZone::from_local_datetime(&Local, &start)
        .earliest()
        .map(SystemTime::from)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    crate::board::antigravity::transcripts_since(roots, cutoff)
}

type ResponseId = (String, String);
#[derive(Default)]
struct FileUsage {
    skipped: Skipped,
    responses: HashMap<ResponseId, (Key, Tokens)>,
    rows: HashMap<Key, Tokens>,
}
type UsageCache = std::sync::Mutex<HashMap<std::path::PathBuf, (u64, SystemTime, Arc<FileUsage>)>>;

/// One file's usage, cached by (size, mtime): only changed transcripts are read again.
fn scan_cached(kind: Src, path: &Path, modified: SystemTime) -> Arc<FileUsage> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<UsageCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if let Ok(c) = cache.lock()
        && let Some((l, m, rows)) = c.get(path)
        && *l == len
        && *m == modified
    {
        return rows.clone();
    }
    let mut usage = FileUsage::default();
    scan(kind, path, modified, &mut usage);
    let rows = Arc::new(usage);
    if rows.skipped.unreadable_files > 0 {
        return rows;
    }
    if let Ok(mut c) = cache.lock() {
        if c.len() > 20_000 {
            c.clear();
        }
        c.insert(path.to_path_buf(), (len, modified, rows.clone()));
    }
    rows
}

/// Usage over the last `days` days, newest day first.
pub fn report_from(roots: &Roots, days: u64) -> Vec<UsageRow> {
    report_priced(roots, days, &crate::settings::current().prices).rows
}

fn report_priced(
    roots: &Roots,
    days: u64,
    overrides: &[crate::settings::PriceOverride],
) -> UsageReport {
    let mut skipped = Skipped::default();
    let days = days.clamp(*DAYS.start(), *DAYS.end());
    let today = Local::now().date_naive();
    let first_day = today - chrono::Days::new(days - 1);
    let first_day_label = first_day.to_string();
    let last_day_label = today.to_string();
    let mut acc: HashMap<Key, Tokens> = HashMap::new();
    let mut logs = all_files(roots);
    let mut children = Vec::new();
    for (_, path, _) in logs.iter().filter(|(kind, _, _)| *kind == LogKind::Claude) {
        children.extend(
            subagent_files(path)
                .into_iter()
                .map(|(_, path, modified)| (LogKind::Claude, path, modified)),
        );
    }
    logs.extend(children);
    logs.sort_by_key(|(_, _, modified)| std::cmp::Reverse(*modified));
    let mut codex_sessions = HashSet::new();
    let mut responses = HashMap::new();
    let in_range = |key: &Key| key.0 >= first_day_label && key.0 <= last_day_label;
    for (kind, path, modified) in logs
        .into_iter()
        .take_while(|(_, _, modified)| DateTime::<Local>::from(*modified).date_naive() >= first_day)
    {
        if kind == LogKind::Codex
            && let Some(header) = light(roots, kind, &path)
            && !codex_sessions.insert(header.id)
        {
            continue;
        }
        let usage = scan_cached(Src::Log(kind), &path, modified);
        skipped.merge(&usage.skipped);
        for (id, (key, tokens)) in &usage.responses {
            // Older records may lack the request ID; keep unrelated projects distinct.
            let project = id.1.is_empty().then(|| key.3.clone());
            let (_, maxima) = responses
                .entry((id.clone(), project))
                .or_insert_with(|| (key.clone(), [0; 5]));
            for (max, count) in maxima.iter_mut().zip(tokens) {
                *max = (*max).max(*count);
            }
        }
        for (key, tokens) in &usage.rows {
            if in_range(key) {
                add(&mut acc, key.clone(), *tokens);
            }
        }
    }
    for (key, tokens) in responses.into_values() {
        if in_range(&key) {
            add(&mut acc, key, tokens);
        }
    }
    for (path, modified, cwd) in agy_files(roots, first_day) {
        let usage = scan_cached(Src::Antigravity, &path, modified);
        skipped.merge(&usage.skipped);
        for (key, tokens) in &usage.rows {
            if in_range(key) {
                let mut key = key.clone();
                if !cwd.is_empty() {
                    key.3 = cwd.clone();
                }
                add(&mut acc, key, *tokens);
            }
        }
    }
    // Keep familiar short names unless they would merge distinct project paths in the UI.
    let mut projects: HashMap<String, HashSet<&str>> = HashMap::new();
    for (_, _, _, path) in acc.keys() {
        projects.entry(folder(path)).or_default().insert(path);
    }
    let ambiguous: HashSet<_> = projects
        .into_iter()
        .filter(|(name, paths)| paths.len() > 1 && name != AGY_PROJECT)
        .map(|(name, _)| name)
        .collect();
    let mut rows: Vec<UsageRow> = acc
        .into_iter()
        .map(|((day, provider, model, project), t)| {
            let price = price_for(&model, overrides);
            UsageRow {
                cost: price.map(|p| cost_with(p, t)),
                price_source: price.map(|(_, source)| source),
                day,
                provider,
                model,
                project: {
                    let short = folder(&project);
                    if ambiguous.contains(&short) {
                        project
                    } else {
                        short
                    }
                },
                input: t[0],
                output: t[1],
                cache_write: t[2],
                cache_read: t[3],
            }
        })
        .collect();
    rows.sort_by(|a, b| b.day.cmp(&a.day).then(b.input.cmp(&a.input)));
    UsageReport { rows, skipped }
}

pub fn detailed_report(days: u64) -> UsageReport {
    let settings = crate::settings::current();
    report_priced(&Roots::from_settings(&settings), days, &settings.prices)
}

pub fn report(days: u64) -> Vec<UsageRow> {
    report_from(&Roots::from_settings(&crate::settings::current()), days)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn prices_known_models_only() {
        assert_eq!(price("claude-opus-5-5"), Some([4.0, 20.0, 5.0, 0.20]));
        assert_eq!(price("claude-opus-5-6"), Some([4.0, 20.0, 5.0, 0.20]));
        assert_eq!(price("claude-sonnet-5-6"), Some([2.0, 10.0, 2.5, 0.10]));
        assert_eq!(price("claude-sonnet-4-5-20250929").map(|p| p[0]), Some(3.0));
        assert_eq!(price("claude-opus-4-20250514").map(|p| p[1]), Some(75.0));
        assert_eq!(price("claude-opus-4-5-20251101").map(|p| p[1]), Some(25.0));
        assert_eq!(price("gpt-5.2-codex"), None, "not guessed");
        let c = cost_of("claude-opus-5-5", [1_000_000, 100_000, 0, 2_000_000, 0]).unwrap();
        assert!((c - (4.0 + 2.0 + 0.4)).abs() < 1e-9, "{c}");
    }

    #[test]
    fn openai_gemini_estimates_and_user_prices() {
        use crate::settings::PriceOverride;
        let none: &[PriceOverride] = &[];
        assert_eq!(
            price_for("gpt-5.2-codex", none),
            Some(([1.75, 14.0, 1.75, 0.175], "list"))
        );
        assert_eq!(price_for("gpt-5-codex", none).map(|p| p.0[0]), Some(1.25));
        // A newer model of a listed family: priced like its newest listed model.
        assert_eq!(
            price_for("gpt-5.3-codex-spark", none),
            Some(([1.75, 14.0, 1.75, 0.175], "estimate"))
        );
        assert_eq!(
            price_for("gemini-4-neon-high", none),
            Some(([3.0, 15.0, 3.0, 0.15], "list"))
        );
        assert_eq!(
            price_for("gemini-2.5-flash", none).map(|p| p.0[1]),
            Some(2.5)
        );
        assert_eq!(
            price_for("claude-opus-5-5", none).map(|p| p.1),
            Some("list")
        );
        assert_eq!(
            price_for("gpt-6.3-astra", none),
            Some(([8.0, 40.0, 10.0, 0.40], "list"))
        );
        assert_eq!(
            price_for("gpt-6.2-sol", none),
            Some(([2.0, 10.0, 2.5, 0.1], "list"))
        );
        assert_eq!(
            price_for("gemini-4-unknown", none).map(|p| p.1),
            Some("estimate")
        );
        assert_eq!(price_for("llama-4", none), None, "not guessed");
        let mine = [
            PriceOverride {
                model: "gpt-5".into(),
                input: 1.0,
                output: 2.0,
                cache_write: None,
                cache_read: Some(0.1),
            },
            PriceOverride {
                model: "GPT-5.3".into(),
                input: 3.0,
                output: 4.0,
                cache_write: None,
                cache_read: None,
            },
        ];
        assert_eq!(
            price_for("gpt-5.3-codex", &mine),
            Some(([3.0, 4.0, 3.0, 3.0], "custom")),
            "the longest prefix wins"
        );
        assert_eq!(
            price_for("gpt-5-codex", &mine),
            Some(([1.0, 2.0, 1.0, 0.1], "custom"))
        );
    }

    #[test]
    fn usage_counts_skips_and_preserves_good_records_across_cached_scans() {
        let dir = std::env::temp_dir().join(format!("seeagents-usage-{}", uuid::Uuid::new_v4()));
        let path = dir.join("claude/-w/s1.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let good = r#"{"type":"assistant","message":{"id":"a","usage":{"input_tokens":42}}}"#;
        let big = "x".repeat(LINE_CAP + 1);
        fs::write(&path, format!("broken\n{big}\n{good}\n{big}")).unwrap();
        let roots = Roots {
            claude_projects: Some(dir.join("claude")),
            ..Roots::default()
        };
        for _ in 0..2 {
            let report = report_priced(&roots, 7, &[]);
            assert_eq!(report.rows.len(), 1);
            assert_eq!(report.rows[0].input, 42);
            assert_eq!(report.skipped.oversized, 2);
            assert_eq!(report.skipped.unparsable, 1);
            assert_eq!(report.skipped.unreadable_files, 0);
        }
        // Simulate a file disappearing between discovery and open.
        let missing = scan_cached(Src::Antigravity, &dir.join("missing"), SystemTime::now());
        assert_eq!(missing.skipped.unreadable_files, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn antigravity_transcripts_are_counted() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-usage-agy-{}", uuid::Uuid::new_v4()));
        let path = crate::board::antigravity::transcript_path(&dir, "c1");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let now = Utc::now().to_rfc3339();
        let resp = |input: u64| {
            serde_json::json!({"type":"PLANNER_RESPONSE","created_at":now,"model":"gemini-3-pro-preview",
                "input_tokens":input,"output_tokens":10,"cache_read_tokens":100})
        };
        let user = serde_json::json!({"type":"USER_INPUT","content":"hi"});
        fs::write(&path, format!("{user}\n{}\n{}\n", resp(1000), resp(500))).unwrap();
        let roots = Roots {
            antigravity: vec![dir.clone()],
            ..Roots::default()
        };
        let rows = report_priced(&roots, 7, &[]).rows;
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(
            (
                r.provider,
                r.input,
                r.output,
                r.cache_read,
                r.project.as_str()
            ),
            ("antigravity", 1500, 20, 200, AGY_PROJECT)
        );
        assert_eq!(r.price_source, Some("list"));
        let expected = (1500.0 * 2.0 + 20.0 * 12.0 + 200.0 * 0.2) / 1e6;
        assert!((r.cost.unwrap() - expected).abs() < 1e-12);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn same_named_projects_and_local_calendar_days_stay_separate() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-usage-days-{}", uuid::Uuid::new_v4()));
        let root = dir.join("claude");
        let today = Local::now();
        let yesterday = today - chrono::Days::new(1);
        let response = |cwd: &str, ts: DateTime<Local>, id: &str| {
            serde_json::json!({
                "type":"assistant","cwd":cwd,"timestamp":ts.to_rfc3339(),
                "message":{"id":id,"model":"claude","usage":{"input_tokens":1}}
            })
        };
        for prefix in ["a", "b"] {
            let cwd = format!("/work/{prefix}/api");
            let path = root.join(prefix).join("one.jsonl");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                format!(
                    "{}\n{}\n",
                    response(&cwd, yesterday, "old"),
                    response(&cwd, today, "new")
                ),
            )
            .unwrap();
            let old_file = path.with_file_name("old.jsonl");
            fs::write(&old_file, response(&cwd, yesterday, "older").to_string()).unwrap();
            fs::File::options()
                .write(true)
                .open(old_file)
                .unwrap()
                .set_modified(yesterday.into())
                .unwrap();
        }
        let roots = Roots {
            claude_projects: Some(root),
            ..Roots::default()
        };
        let rows = report_from(&roots, 1);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.input == 1));
        assert_ne!(rows[0].project, rows[1].project);
        assert_eq!(
            report_from(&roots, 2).iter().map(|r| r.input).sum::<u64>(),
            6
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Cache writes kept for an hour cost twice the input price, the others 1.25 times.
    #[test]
    fn one_hour_cache_writes_have_their_own_price() {
        let dir = std::env::temp_dir().join(format!("seeagents-usage-1h-{}", uuid::Uuid::new_v4()));
        let path = dir.join("claude/-w/s1.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let now = Utc::now().to_rfc3339();
        let row = |id: &str, usage: Value| {
            serde_json::json!({"type":"assistant","cwd":"/w/app","timestamp":now,"requestId":"r",
                "message":{"id":id,"model":"claude-opus-5-6","usage":usage}})
        };
        let mixed = serde_json::json!({"cache_creation_input_tokens":1_000_000,
            "cache_creation":{"ephemeral_5m_input_tokens":400_000,"ephemeral_1h_input_tokens":600_000}});
        let plain = serde_json::json!({"cache_creation_input_tokens":1_000_000});
        // More than the total cannot be right: it never adds tokens.
        let over = serde_json::json!({"cache_creation_input_tokens":100_000,
            "cache_creation":{"ephemeral_1h_input_tokens":900_000}});
        // The same response twice, once without the split, counts once.
        let rows = [
            row("a", mixed.clone()),
            row("a", plain.clone()),
            row("b", plain),
            row("c", over),
        ];
        fs::write(&path, rows.map(|r| r.to_string()).join("\n")).unwrap();
        let roots = Roots {
            claude_projects: Some(dir.join("claude")),
            ..Roots::default()
        };
        let mine = |cache_write| crate::settings::PriceOverride {
            model: "claude-opus".into(),
            input: 1.0,
            output: 1.0,
            cache_write,
            cache_read: None,
        };
        for (prices, cost) in [
            (vec![], 1.4 * 5.0 + 0.7 * 8.0),
            (vec![mine(Some(3.0))], 2.1 * 3.0),
            (vec![mine(None)], 2.1),
        ] {
            let rows = report_priced(&roots, 7, &prices).rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].cache_write, 2_100_000);
            let got = rows[0].cost.unwrap();
            assert!((got - cost).abs() < 1e-9, "{got} is not {cost}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Codex reports what it wrote to the cache as a part of the input.
    #[test]
    fn codex_cache_writes_are_paid_once() {
        let dir = std::env::temp_dir().join(format!("seeagents-usage-cw-{}", uuid::Uuid::new_v4()));
        let path = dir.join("codex/2026/01/01/rollout-w.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let rows = [
            serde_json::json!({"type":"session_meta","payload":{"id":"w1","cwd":"/w/api"}}),
            serde_json::json!({"type":"turn_context","payload":{"model":"gpt-6.2-sol"}}),
            serde_json::json!({"type":"event_msg","timestamp":Utc::now().to_rfc3339(),
                "payload":{"type":"token_count","info":{"total_token_usage":{
                    "input_tokens":1_000_000,"cached_input_tokens":400_000,
                    "cache_write_input_tokens":600_000,"output_tokens":100_000,
                    "total_tokens":1_100_000}}}}),
        ];
        fs::write(&path, rows.map(|r| r.to_string()).join("\n")).unwrap();
        let roots = Roots {
            codex_sessions: Some(dir.join("codex")),
            ..Roots::default()
        };
        let rows = report_priced(&roots, 7, &[]).rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].input, rows[0].cache_read, rows[0].cache_write),
            (0, 400_000, 600_000)
        );
        let (got, want) = (rows[0].cost.unwrap(), 0.4 * 0.10 + 0.6 * 2.5 + 0.1 * 10.0);
        assert!((got - want).abs() < 1e-9, "{got} is not {want}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn counts_duplicate_antigravity_transcript_once() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-usage-agy-{}", uuid::Uuid::new_v4()));
        let roots = Roots {
            antigravity: vec![dir.join("app"), dir.join("cli")],
            ..Roots::default()
        };
        for root in &roots.antigravity {
            let path = crate::board::antigravity::transcript_path(root, "a123");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, serde_json::json!({"type":"PLANNER_RESPONSE","input_tokens":100,"output_tokens":10,"created_at":Utc::now().to_rfc3339()}).to_string()).unwrap();
        }
        let rows = report_from(&roots, 1);
        assert_eq!(rows.iter().map(|r| r.input).sum::<u64>(), 100);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn counts_claude_responses_once_and_codex_growth() {
        let dir = std::env::temp_dir().join(format!("seeagents-usage-{}", uuid::Uuid::new_v4()));
        let claude = dir.join("claude/-w/s1.jsonl");
        fs::create_dir_all(claude.parent().unwrap()).unwrap();
        let now = Utc::now().to_rfc3339();
        let resp = |input: u64, out: u64| {
            serde_json::json!({"type":"assistant","cwd":"/w/app","timestamp":now,"requestId":"r1",
                "message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":input,"output_tokens":out,"cache_read_input_tokens":10}}})
        };
        // The same response streamed twice (growing): counted once, at its maximum.
        fs::write(&claude, format!("{}\n{}\n", resp(100, 5), resp(100, 50))).unwrap();
        let codex = dir.join("codex/2026/01/01/rollout-x.jsonl");
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        let tc = |input: u64, out: u64| {
            serde_json::json!({"type":"event_msg","timestamp":now,"payload":{"type":"token_count","info":{"total_token_usage":
                {"input_tokens":input,"cached_input_tokens":0,"output_tokens":out,"total_tokens":input+out}}}})
        };
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":"c1","cwd":"/w/api"}});
        let ctx = serde_json::json!({"type":"turn_context","payload":{"model":"gpt-5.2-codex"}});
        fs::write(
            &codex,
            format!("{meta}\n{ctx}\n{}\n{}\n", tc(1000, 100), tc(1500, 300)),
        )
        .unwrap();
        let copied = dir.join("extra/-w/s1.jsonl");
        fs::create_dir_all(copied.parent().unwrap()).unwrap();
        fs::write(&copied, resp(100, 75).to_string()).unwrap();
        let parent = claude.with_file_name("quiet.jsonl");
        fs::write(&parent, "{}").unwrap();
        fs::File::options()
            .write(true)
            .open(&parent)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let child = crate::board::subagents::subagents_dir(&parent).join("agent-child.jsonl");
        fs::create_dir_all(child.parent().unwrap()).unwrap();
        let mut distinct = resp(7, 2);
        distinct["message"]["id"] = "child".into();
        fs::write(&child, format!("{}\n{distinct}", resp(100, 50))).unwrap();
        let codex_copy = dir.join("codex-copy/session.jsonl");
        fs::create_dir_all(codex_copy.parent().unwrap()).unwrap();
        fs::copy(&codex, codex_copy).unwrap();
        let roots = Roots {
            claude_projects: Some(dir.join("claude")),
            extra_claude_projects: vec![dir.join("extra")],
            extra_codex_sessions: vec![dir.join("codex-copy")],
            codex_sessions: Some(dir.join("codex")),
            ..Roots::default()
        };
        let rows = report_from(&roots, 7);
        let c = rows.iter().find(|r| r.provider == "claude").unwrap();
        assert_eq!(
            (c.input, c.output, c.cache_read, c.project.as_str()),
            (107, 77, 20, "app")
        );
        assert!(c.cost.is_some());
        let x = rows.iter().find(|r| r.provider == "codex").unwrap();
        assert_eq!(
            (x.input, x.output, x.model.as_str(), x.project.as_str()),
            (1500, 300, "gpt-5.2-codex", "api")
        );
        assert_eq!(x.price_source, Some("list"), "gpt-5.2-codex is listed");
        fs::remove_dir_all(&dir).ok();
    }
}
