//! Token use and API-equivalent cost from local session logs: per day, model and project.
//!
//! Claude: each assistant response's `usage` (deduplicated by message id + request id,
//! like the board). Codex: the growth of its cumulative `token_count` between records.
//! Antigravity: the counts on each model response of its transcripts (app and `agy`).
//! Cost is what the same tokens would cost on the Anthropic API (list prices, cache write
//! = 1.25× input); subscriptions are billed differently, so this is a size estimate, not a
//! bill. Codex and Gemini models get no price (not guessed).

use crate::board::{Roots, history::all_files, tokens::LogKind};
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::Path,
    time::SystemTime,
};

const LINE_CAP: usize = 4 * 1024 * 1024;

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
}

/// $ per million tokens: input, output, cache write (5 min), cache read.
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
        ("opus-5-5", 4.0, 20.0, 0.20),
        ("opus-5", 5.0, 25.0, 0.50),
        ("opus-4-8", 5.0, 25.0, 0.50),
        ("opus-4-7", 5.0, 25.0, 0.50),
        ("opus-4-6", 5.0, 25.0, 0.50),
        ("opus-4-5", 5.0, 25.0, 0.50),
        ("opus-4-1", 15.0, 75.0, 1.50),
        ("opus-4", 15.0, 75.0, 1.50),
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

fn cost_of(model: &str, t: [u64; 4]) -> Option<f64> {
    let p = price(model)?;
    Some(t.iter().zip(p).map(|(n, per)| *n as f64 * per / 1e6).sum())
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

fn add(acc: &mut HashMap<Key, [u64; 4]>, key: Key, t: [u64; 4]) {
    let slot = acc.entry(key).or_insert([0; 4]);
    for (a, b) in slot.iter_mut().zip(t) {
        *a += b;
    }
}

fn scan(kind: LogKind, path: &Path, modified: SystemTime, acc: &mut HashMap<Key, [u64; 4]>) {
    let Ok(file) = File::open(path) else { return };
    let mut cwd = String::new();
    // Claude: (message id, request id) → (day, model, max per field).
    let mut responses: HashMap<(String, String), (String, String, [u64; 4])> = HashMap::new();
    // Codex: running model and the last cumulative totals.
    let mut codex_model = String::from("codex");
    let mut last = [0u64; 4];
    for line in crate::library::transcript_lines(BufReader::new(file), LINE_CAP, || false) {
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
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
                let seen = [
                    f("input_tokens"),
                    f("output_tokens"),
                    f("cache_creation_input_tokens"),
                    f("cache_read_input_tokens"),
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
                    .or_insert_with(|| (local_day(ts, modified), model, [0; 4]));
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
                let now = [u.input, u.output, u.cache_creation, u.cache_read];
                // Cumulative: count the growth (a reset starts over).
                let delta: [u64; 4] = if now.iter().zip(last).any(|(n, l)| *n < l) {
                    now
                } else {
                    [
                        now[0] - last[0],
                        now[1] - last[1],
                        now[2] - last[2],
                        now[3] - last[3],
                    ]
                };
                last = now;
                if delta.iter().any(|d| *d > 0) {
                    add(
                        acc,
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
    for (day, model, t) in responses.into_values() {
        add(acc, (day, "claude", model, project.clone()), t);
    }
}

type FileUsage = Vec<(Key, [u64; 4])>;
type UsageCache =
    std::sync::Mutex<HashMap<(std::path::PathBuf, String), (u64, SystemTime, FileUsage)>>;

/// One Antigravity transcript: each model response (`PLANNER_RESPONSE`) carries its own
/// token counts; `input_tokens` excludes the cached part, like Claude's.
fn scan_agy(path: &Path, modified: SystemTime, cwd: &str, acc: &mut HashMap<Key, [u64; 4]>) {
    let Ok(file) = File::open(path) else { return };
    for line in crate::library::transcript_lines(BufReader::new(file), LINE_CAP, || false) {
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let f = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let t = [
            f("input_tokens"),
            f("output_tokens"),
            0,
            f("cache_read_tokens"),
        ];
        if t.iter().all(|n| *n == 0) {
            continue;
        }
        let model = v
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("antigravity");
        let ts = v.get("created_at").and_then(Value::as_str).unwrap_or("");
        add(
            acc,
            (
                local_day(ts, modified),
                "antigravity",
                model.to_owned(),
                cwd.to_owned(),
            ),
            t,
        );
    }
}

/// Which reader a transcript needs.
#[derive(Clone, Copy)]
enum Source<'a> {
    Log(LogKind),
    /// Antigravity, with the conversation's working folder.
    Agy(&'a str),
}

/// One file's usage, cached by (size, mtime, Antigravity cwd): the Antigravity
/// database can learn the workspace even when the transcript itself is unchanged.
fn scan_cached(source: Source<'_>, path: &Path, modified: SystemTime) -> FileUsage {
    use std::sync::OnceLock;
    static CACHE: OnceLock<UsageCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let cache_key = (
        path.to_path_buf(),
        match source {
            Source::Log(_) => String::new(),
            Source::Agy(cwd) => cwd.to_owned(),
        },
    );
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if let Ok(c) = cache.lock()
        && let Some((l, m, rows)) = c.get(&cache_key)
        && *l == len
        && *m == modified
    {
        return rows.clone();
    }
    let mut acc = HashMap::new();
    match source {
        Source::Log(kind) => scan(kind, path, modified, &mut acc),
        Source::Agy(cwd) => scan_agy(path, modified, cwd, &mut acc),
    }
    let rows: FileUsage = acc.into_iter().collect();
    if let Ok(mut c) = cache.lock() {
        if c.len() > 20_000 {
            c.clear();
        }
        c.insert(cache_key, (len, modified, rows.clone()));
    }
    rows
}

/// Usage over the last `days` days, newest day first.
pub fn report_from(roots: &Roots, days: u64) -> Vec<UsageRow> {
    let days = days.clamp(1, 120);
    let today = Local::now().date_naive();
    let first_day = today - chrono::Days::new(days - 1);
    let first_day_label = first_day.to_string();
    let last_day_label = today.to_string();
    let mut acc: HashMap<Key, [u64; 4]> = HashMap::new();
    for (kind, path, modified) in all_files(roots) {
        if DateTime::<Local>::from(modified).date_naive() < first_day {
            break;
        }
        for (key, t) in scan_cached(Source::Log(kind), &path, modified) {
            if key.0 >= first_day_label && key.0 <= last_day_label {
                add(&mut acc, key, t);
            }
        }
    }
    let since = first_day
        .and_hms_opt(0, 0, 0)
        .and_then(|d| d.and_local_timezone(Local).earliest())
        .map_or(SystemTime::UNIX_EPOCH, SystemTime::from);
    for (path, modified, cwd) in crate::board::antigravity::transcripts_since(roots, since) {
        for (key, t) in scan_cached(Source::Agy(&cwd), &path, modified) {
            if key.0 >= first_day_label && key.0 <= last_day_label {
                add(&mut acc, key, t);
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
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(name, _)| name)
        .collect();
    let mut rows: Vec<UsageRow> = acc
        .into_iter()
        .map(|((day, provider, model, project), t)| UsageRow {
            cost: cost_of(&model, t),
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
        })
        .collect();
    rows.sort_by(|a, b| b.day.cmp(&a.day).then(b.input.cmp(&a.input)));
    rows
}

/// `GET /api/usage?days=`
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
        assert_eq!(price("claude-sonnet-4-5-20250929").map(|p| p[0]), Some(3.0));
        assert_eq!(price("claude-opus-4-20250514").map(|p| p[1]), Some(75.0));
        assert_eq!(price("claude-opus-4-5-20251101").map(|p| p[1]), Some(25.0));
        assert_eq!(price("gpt-5.2-codex"), None, "not guessed");
        let c = cost_of("claude-opus-5-5", [1_000_000, 100_000, 0, 2_000_000]).unwrap();
        assert!((c - (4.0 + 2.0 + 0.4)).abs() < 1e-9, "{c}");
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

    #[test]
    fn counts_antigravity_model_responses() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-usage-agy-{}", uuid::Uuid::new_v4()));
        let root = dir.join("antigravity");
        let path = crate::board::antigravity::transcript_path(&root, "c1");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let now = Utc::now().to_rfc3339();
        let resp = |input: u64, out: u64, cached: u64| {
            serde_json::json!({"type":"PLANNER_RESPONSE","created_at":now,"model":"gemini-x-high",
                "input_tokens":input,"output_tokens":out,"cache_read_tokens":cached})
        };
        let user = serde_json::json!({"type":"USER_INPUT","created_at":now,"content":"hi"});
        let mut old = resp(999, 0, 0);
        old["created_at"] =
            serde_json::json!((Utc::now() - chrono::Duration::days(10)).to_rfc3339());
        fs::write(
            &path,
            format!(
                "{user}\n{old}\n{}\n{}\n",
                resp(1000, 50, 0),
                resp(200, 30, 900)
            ),
        )
        .unwrap();
        // The same conversation can exist under both the app and CLI roots.
        let cli_root = dir.join("antigravity-cli");
        let copy = crate::board::antigravity::transcript_path(&cli_root, "c1");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::copy(&path, &copy).unwrap();
        let roots = Roots {
            antigravity: vec![root.clone(), cli_root],
            ..Roots::default()
        };
        let rows = report_from(&roots, 7);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(
            (
                r.provider,
                r.model.as_str(),
                r.input,
                r.output,
                r.cache_read
            ),
            ("antigravity", "gemini-x-high", 1200, 80, 900)
        );
        assert!(r.cost.is_none(), "Gemini prices are not guessed");
        assert_eq!(r.project, "?");
        // The summaries DB may learn the workspace without changing either log.
        let db = rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap();
        db.execute_batch("CREATE TABLE conversation_summaries (
            conversation_id TEXT, title TEXT, status TEXT, not_fully_idle INTEGER, killed INTEGER,
            workspace_uris TEXT, parent_conversation_id TEXT, last_modified_time TEXT);
            INSERT INTO conversation_summaries VALUES ('c1', '', '', 0, 0, 'file:///work/demo', '', '');"
        ).unwrap();
        assert_eq!(report_from(&roots, 7)[0].project, "demo");
        drop(db);
        fs::remove_dir_all(&dir).ok();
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
        let roots = Roots {
            claude_projects: Some(dir.join("claude")),
            codex_sessions: Some(dir.join("codex")),
            ..Roots::default()
        };
        let rows = report_from(&roots, 7);
        let c = rows.iter().find(|r| r.provider == "claude").unwrap();
        assert_eq!(
            (c.input, c.output, c.cache_read, c.project.as_str()),
            (100, 50, 10, "app")
        );
        assert!(c.cost.is_some());
        let x = rows.iter().find(|r| r.provider == "codex").unwrap();
        assert_eq!(
            (x.input, x.output, x.model.as_str(), x.project.as_str()),
            (1500, 300, "gpt-5.2-codex", "api")
        );
        assert!(x.cost.is_none());
        fs::remove_dir_all(&dir).ok();
    }
}
