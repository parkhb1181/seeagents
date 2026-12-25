//! Every past Claude Code / Codex / Antigravity session on this computer, not only the ones the
//! board shows from the last 30 days. Read lightly: only the first records of a
//! transcript (id, folder, first request), memoized on (size, mtime), so the full
//! history can be listed and searched without parsing whole transcripts. Claude
//! title metadata is scanned once and then incrementally as the file grows.

use super::redact::{redact, summary};
use super::{
    LogKind, Parsed, Roots, apply_record, folder_name, handed_title, jsonl_files_until,
    provider_title, renamed_title, transcript_title,
};
use crate::search_index::comparable;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

/// How far into a transcript the light read goes looking for the first request.
const HEAD_BUDGET: u64 = 4 * 1024 * 1024;
/// Records above this size (embedded instructions, pasted files) are skipped.
const RECORD_CAP: usize = 1024 * 1024;
pub const HISTORY_LIMIT: usize = 200;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    pub provider: &'static str,
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub folder: Option<String>,
    /// RFC 3339, last write to the transcript.
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryPage {
    pub items: Vec<HistoryItem>,
    /// Matching sessions in all (before `limit`).
    pub total: usize,
}

#[derive(Clone)]
pub(crate) struct Light {
    pub(crate) id: String,
    pub(crate) cwd: String,
    pub(crate) title: String,
    /// `title` is that of the switched conversation this one goes on with.
    kept: bool,
    /// Codex subagent rollouts are not sessions of their own.
    pub(crate) subagent: bool,
    /// Codex: the session that started this subagent.
    pub(crate) parent: String,
    non_interactive: bool,
}

type LightCache = HashMap<PathBuf, (u64, Option<SystemTime>, Option<(u64, u64)>, Option<Light>)>;

fn light_cache() -> &'static Mutex<LightCache> {
    static CACHE: OnceLock<Mutex<LightCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_cache() {
    if let Ok(mut guard) = light_cache().lock() {
        guard.clear();
    }
}

/// Id, folder and first request from the head of a transcript.
fn read_light(kind: LogKind, path: &Path) -> Option<Light> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(path).ok()?;
    // The budget bounds the bytes read, not only the records kept: one giant line
    // must not be read through to its end.
    let mut parsed = Parsed::default();
    if kind == LogKind::Codex
        && let Some((first, bytes)) = super::read_first_record_with_len(path, 8 * 1024 * 1024)
    {
        apply_record(&mut parsed, kind, &first);
        file.seek(SeekFrom::Start(bytes)).ok()?;
    }
    let mut reader = BufReader::with_capacity(128 * 1024, std::io::Read::take(file, HEAD_BUDGET));
    let mut consumed: u64 = 0;
    let mut line = Vec::new();
    while consumed < HEAD_BUDGET {
        // Records over the cap are stepped over without being buffered.
        let read = match super::transcript::read_line_capped(&mut reader, &mut line, RECORD_CAP) {
            Ok(Some(
                super::transcript::CappedLine::Complete(read)
                | super::transcript::CappedLine::Partial { read, over: false },
            )) => read,
            Ok(Some(super::transcript::CappedLine::Oversized(read))) => {
                consumed += read as u64;
                continue;
            }
            _ => break,
        };
        consumed += read as u64;
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        apply_record(&mut parsed, kind, &record);
        if !parsed.request.is_empty() && !parsed.cwd.is_empty() {
            break;
        }
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    match kind {
        // The file name is what `claude --resume` takes.
        LogKind::Claude => parsed.id = stem.to_owned(),
        LogKind::Codex if parsed.id.is_empty() => parsed.id = stem.to_owned(),
        LogKind::Codex => {}
    }
    if parsed.id.is_empty() {
        return None;
    }
    if parsed.request.is_empty() {
        (parsed.request, parsed.request_lines) = super::first_request(path, kind);
    }
    // Claude sidechain-only files (no user request or title at all) aren't resumable.
    if kind == LogKind::Claude && parsed.request.is_empty() {
        let titles = super::titles::claude_titles(path);
        if titles.custom.is_empty() && titles.ai.is_empty() && titles.summary.is_empty() {
            return None;
        }
    }
    let kept = handed_title(&parsed.request);
    Some(Light {
        kept: kept.is_some(),
        title: kept.unwrap_or_else(|| transcript_title(&parsed)),
        id: parsed.id,
        cwd: parsed.cwd,
        subagent: parsed.codex_subagent,
        parent: parsed.codex_parent,
        non_interactive: parsed.non_interactive,
    })
}

pub(crate) fn light(roots: &Roots, kind: LogKind, path: &Path) -> Option<Light> {
    let mut light = cached_light(kind, path)?;
    let kept = light.kept.then(|| light.title.clone());
    if let Some(title) = provider_title(roots, kind, path, &light.id, kept) {
        light.title = title;
    }
    Some(light)
}

fn cached_light(kind: LogKind, path: &Path) -> Option<Light> {
    let meta = std::fs::metadata(path).ok()?;
    let signature = (
        meta.len(),
        meta.modified().ok(),
        super::tokens::file_identity(&meta),
    );
    if let Some((len, modified, identity, cached)) =
        light_cache().lock().ok().and_then(|g| g.get(path).cloned())
        && (len, modified, identity) == signature
    {
        return cached;
    }
    let read = read_light(kind, path);
    if let Ok(mut guard) = light_cache().lock() {
        if guard.len() >= 20_000 && !guard.contains_key(path) {
            return read;
        }
        guard.insert(
            path.to_path_buf(),
            (signature.0, signature.1, signature.2, read.clone()),
        );
    }
    read
}

/// Every session file under the roots, newest first.
pub(crate) fn files_in_root_order(
    roots: &Roots,
    stop: &dyn Fn() -> bool,
) -> Vec<(LogKind, PathBuf, SystemTime)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in roots.claude_dirs() {
        let mut files = Vec::new();
        // `<projects>/<proj>/<sessionId>.jsonl` only; subagent files live deeper.
        jsonl_files_until(root, 2, &mut files, stop);
        // Of two copies of a session the newest counts, as on the board.
        files.sort_by_key(|f| std::cmp::Reverse(f.1));
        for (path, modified) in files {
            if stop() {
                return Vec::new();
            }
            if seen.insert(path.clone()) {
                out.push((LogKind::Claude, path, modified));
            }
        }
    }
    for root in roots.codex_dirs() {
        let mut files = Vec::new();
        jsonl_files_until(root, 5, &mut files, stop);
        files.sort_by_key(|f| std::cmp::Reverse(f.1));
        for (path, modified) in files {
            if stop() {
                return Vec::new();
            }
            if seen.insert(path.clone()) {
                out.push((LogKind::Codex, path, modified));
            }
        }
    }

    if !stop() {
        super::retain_scanned(light_cache(), &seen);
        // Not in a board scan: that skips the files past its age window, and finding
        // a title again reads the whole file.
        super::retain_scanned(super::titles::cache(), &seen);
        // Locating pinned Codex sessions can read IDs well outside the board age window.
        super::retain_scanned(&super::CODEX_IDS, &seen);
    }
    out
}

pub(crate) fn all_files(roots: &Roots) -> Vec<(LogKind, PathBuf, SystemTime)> {
    let mut out = files_in_root_order(roots, &|| false);
    out.sort_by_key(|(_, _, modified)| std::cmp::Reverse(*modified));
    out
}

fn matches(item: &HistoryItem, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let hay = comparable(&format!(
        "{} {} {} {} {}",
        item.title,
        item.folder.as_deref().unwrap_or(""),
        item.cwd,
        item.id,
        item.provider
    ));
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Past sessions matching every word of `query` (title, folder, path, id, provider),
/// newest first. `provider` narrows to one provider.
pub fn history_from(
    roots: &Roots,
    query: &str,
    provider: Option<&str>,
    limit: usize,
) -> HistoryPage {
    history_in_window(roots, query, provider, limit, None, false, &|_| true)
}

fn history_in_window(
    roots: &Roots,
    query: &str,
    provider: Option<&str>,
    limit: usize,
    older_than: Option<chrono::DateTime<chrono::Utc>>,
    hide_agent_runs: bool,
    include_folder: &dyn Fn(&HistoryItem) -> bool,
) -> HistoryPage {
    let words: Vec<String> = query
        .split_whitespace()
        .map(comparable)
        .filter(|w| !w.is_empty())
        .collect();
    let limit = limit.clamp(1, HISTORY_LIMIT);
    let mut items = Vec::new();
    let mut total = 0usize;
    let mut ids = HashSet::new();
    let mut consider = |mut item: HistoryItem| {
        if older_than.is_some_and(|cutoff| {
            roots
                .keep
                .contains(&format!("{}:{}", item.provider, item.id))
                || chrono::DateTime::parse_from_rfc3339(&item.updated_at)
                    .is_ok_and(|at| at >= cutoff)
        }) {
            return;
        }
        item.cwd = redact(&item.cwd);
        item.folder = item.folder.map(|f| redact(&f));
        if !include_folder(&item) || !matches(&item, &words) {
            return;
        }
        total += 1;
        let insert =
            items.partition_point(|existing: &HistoryItem| existing.updated_at >= item.updated_at);
        if insert < limit {
            items.insert(insert, item);
            if items.len() > limit {
                items.pop();
            }
        }
    };
    for (kind, path, modified) in files_in_root_order(roots, &|| false) {
        let name = match kind {
            LogKind::Claude => "claude",
            LogKind::Codex => "codex",
        };
        if provider.is_some_and(|p| p != name) {
            continue;
        }
        let Some(light) = light(roots, kind, &path) else {
            continue;
        };
        if light.subagent
            || (hide_agent_runs && light.non_interactive)
            || !ids.insert((name, light.id.clone()))
        {
            continue;
        }
        consider(HistoryItem {
            provider: name,
            folder: folder_name(&light.cwd),
            title: renamed_title(roots, name, &light.id)
                .unwrap_or_else(|| summary(&light.title, 120)),
            cwd: light.cwd,
            id: light.id,
            updated_at: chrono::DateTime::<chrono::Utc>::from(modified).to_rfc3339(),
        });
    }
    if provider.is_none_or(|p| p == super::antigravity::PROVIDER) {
        for item in super::antigravity::history_items(roots) {
            consider(item);
        }
    }
    HistoryPage { items, total }
}

/// `GET /api/history`
pub fn history(query: &str, provider: Option<&str>, limit: usize, past: bool) -> HistoryPage {
    history_filtered(query, provider, limit, past, None, &[], false)
}

/// Apply sidebar folder filters before the history page limit.
pub fn history_filtered(
    query: &str,
    provider: Option<&str>,
    limit: usize,
    past: bool,
    folder: Option<&str>,
    excluded: &[String],
    hide_agent_runs: bool,
) -> HistoryPage {
    let settings = crate::settings::current();
    let roots = Roots::from_settings(&settings);
    let cutoff = past.then(|| {
        chrono::Utc::now() - chrono::Duration::days(i64::from(super::status::RECENT_SESSION_DAYS))
    });
    let excluded: HashSet<_> = excluded.iter().map(String::as_str).collect();
    history_in_window(
        &roots,
        query,
        provider,
        limit,
        cutoff,
        hide_agent_runs,
        &|item| {
            if folder.is_none() && excluded.is_empty() {
                return true;
            }
            let key = if item.cwd.is_empty() {
                format!(
                    "unknown:{}",
                    item.folder.as_deref().unwrap_or(item.provider)
                )
            } else {
                format!("project:{}", item.cwd)
            };
            if let Some(folder) = folder {
                return folder == key;
            }
            !excluded.contains(key.as_str())
        },
    )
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

    #[test]
    fn large_codex_metadata_does_not_hide_the_first_prompt() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-large-history-{}", uuid::Uuid::new_v4()));
        write(
            &dir.join("rollout.jsonl"),
            &[
                serde_json::json!({"type":"session_meta","payload":{"id":"large-meta","cwd":"/work/example","instructions":"x".repeat(HEAD_BUDGET as usize + 1024)}}),
                serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"First real prompt"}}),
            ],
        );
        let roots = Roots {
            codex_sessions: Some(dir.clone()),
            ..Roots::default()
        };
        let result = history_from(&roots, "real prompt", None, 20);
        assert_eq!(result.total, 1);
        assert_eq!(result.items[0].id, "large-meta");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn past_view_filters_before_limiting_and_a_new_write_returns_the_session_to_recent() {
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("seeagents-month-{}", uuid::Uuid::new_v4()));
        let roots = Roots {
            claude_projects: Some(dir.clone()),
            desktop_titles: false,
            ..Roots::default()
        };
        let now = SystemTime::now();
        let cutoff = now - Duration::from_secs(30 * 86400);
        for (id, age) in [("boundary", 30), ("past", 31), ("recent", 29)] {
            let path = dir.join("project").join(format!("{id}.jsonl"));
            write(
                &path,
                &[serde_json::json!({"type":"user","cwd":"/demo","message":{"content":"hello"}})],
            );
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(now - Duration::from_secs(age * 86400))
                .unwrap();
        }
        let list = || history_in_window(&roots, "", None, 1, Some(cutoff.into()), false, &|_| true);
        let page = list();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, "past");
        File::options()
            .write(true)
            .open(dir.join("project/past.jsonl"))
            .unwrap()
            .set_modified(now)
            .unwrap();
        assert_eq!(list().total, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_folder_is_found_however_its_letters_are_composed() {
        let dir = std::env::temp_dir().join(format!("seeagents-nfc-{}", uuid::Uuid::new_v4()));
        let (composed, split) = (
            "프로젝트",
            "\u{1111}\u{1173}\u{1105}\u{1169}\u{110c}\u{1166}\u{11a8}\u{1110}\u{1173}",
        );
        for (id, name) in [("nfc", composed), ("nfd", split)] {
            write(
                &dir.join(format!("p/{id}.jsonl")),
                &[
                    serde_json::json!({"type":"user","cwd":format!("/work/{name}"),
                    "message":{"content":"hello"}}),
                ],
            );
        }
        let roots = Roots {
            claude_projects: Some(dir.clone()),
            desktop_titles: false,
            ..Roots::default()
        };
        for query in [composed, split] {
            assert_eq!(history_from(&roots, query, None, 20).total, 2);
        }
        let all = history_from(&roots, "", None, 20).items;
        let stored = all.iter().find(|i| i.id == "nfd").unwrap();
        assert_eq!(
            stored.cwd,
            format!("/work/{split}"),
            "shown as it is stored"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lists_old_sessions_and_searches_them() {
        let dir = std::env::temp_dir().join(format!("seeagents-history-{}", uuid::Uuid::new_v4()));
        let claude = dir.join("claude");
        let codex = dir.join("codex");
        write(
            &claude.join("-proj-alpha/aaaa-1111.jsonl"),
            &[
                serde_json::json!({"type":"user","sessionId":"aaaa-1111","cwd":"/work/alpha",
                "timestamp":"2020-01-01T00:00:00Z","message":{"role":"user","content":"Fix the login page"}}),
            ],
        );
        write(
            &codex.join("2020/01/02/rollout-2020-01-02T00-00-00-bbbb-2222.jsonl"),
            &[
                serde_json::json!({"type":"session_meta","payload":{"id":"bbbb-2222","cwd":"/work/beta","source":"exec"}}),
                serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":"Add dark mode"}]}}),
            ],
        );
        write(
            &codex.join("2020/01/03/rollout-2020-01-03T00-00-00-cccc-3333.jsonl"),
            &[
                serde_json::json!({"type":"session_meta","payload":{"id":"cccc-3333","cwd":"/work/beta",
                "thread_source":"subagent","source":{"subagent":{"parent_thread_id":"bbbb-2222"}}}}),
            ],
        );
        let roots = Roots {
            claude_projects: Some(claude),
            codex_sessions: Some(codex),
            ..Roots::default()
        };

        let all = history_from(&roots, "", None, 50);
        let ids: Vec<&str> = all.items.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"aaaa-1111"), "{ids:?}");
        assert!(ids.contains(&"bbbb-2222"), "{ids:?}");
        assert!(
            !ids.contains(&"cccc-3333"),
            "subagent rollouts are not sessions: {ids:?}"
        );

        let filtered = history_in_window(&roots, "", None, 1, None, true, &|_| true);
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.items[0].id, "aaaa-1111");

        let hit = history_from(&roots, "LOGIN alpha", None, 50);
        assert_eq!(hit.total, 1);
        assert_eq!(hit.items[0].provider, "claude");
        assert_eq!(hit.items[0].folder.as_deref(), Some("alpha"));

        let codex_only = history_from(&roots, "", Some("codex"), 50);
        assert!(codex_only.items.iter().all(|i| i.provider == "codex"));

        fs::remove_dir_all(&dir).ok();
    }
}
