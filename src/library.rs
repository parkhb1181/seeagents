//! The sidebar's library pages: full-text search across past sessions, the files agents
//! wrote ("artifacts"), and the skills and plugins installed for each agent.
//!
//! Everything here only reads local files. The open/reveal actions accept a path only
//! when the latest artifacts or plugins listing returned it, so the API cannot be used
//! to open arbitrary files (and none of it is on the phone allow-list).

use crate::board::{
    Roots,
    history::{all_files, light},
    redact::{redact, summary},
    tokens::LogKind,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

/// Lines above this size (pasted files, images) are not searched.
const LINE_CAP: usize = 512 * 1024;

fn provider_name(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Claude => "claude",
        LogKind::Codex => "codex",
    }
}

fn rfc3339(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()
}

/// Text a person or the agent wrote in one transcript record (no tool payloads).
fn message_texts(v: &Value) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let push_content =
        |out: &mut Vec<(&'static str, String)>, role: &'static str, c: &Value| match c {
            Value::String(s) => out.push((role, s.clone())),
            Value::Array(parts) => {
                for p in parts {
                    let ty = p.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    if matches!(ty, "text" | "input_text" | "output_text")
                        && let Some(t) = p.get("text").and_then(|t| t.as_str())
                    {
                        out.push((role, t.to_owned()));
                    }
                }
            }
            _ => {}
        };
    match v.get("type").and_then(|t| t.as_str()) {
        Some("user") | Some("assistant") => {
            let role = if v["type"] == "user" {
                "user"
            } else {
                "assistant"
            };
            if let Some(c) = v.get("message").and_then(|m| m.get("content")) {
                push_content(&mut out, role, c);
            }
        }
        Some("response_item") => {
            let p = &v["payload"];
            if p.get("type").and_then(|t| t.as_str()) == Some("message") {
                let role = if p.get("role").and_then(|r| r.as_str()) == Some("user") {
                    "user"
                } else {
                    "assistant"
                };
                if let Some(c) = p.get("content") {
                    push_content(&mut out, role, c);
                }
            }
        }
        _ => {}
    }
    out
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
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    /// `true` when the time or file budget ran out before every session was read.
    pub partial: bool,
}

/// Around the first word's match: up to `width` characters, one line.
fn snippet_of(text: &str, first_word: &str, width: usize) -> String {
    let lower = text.to_lowercase();
    let flat: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let at_byte = lower.find(first_word).unwrap_or(0);
    // `to_lowercase` can change byte lengths; work in characters from here on.
    let at = lower[..at_byte.min(lower.len())].chars().count();
    let chars: Vec<char> = flat.chars().collect();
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
    redact(&s)
}

/// Sessions whose messages contain every word of `query` (case-insensitive), newest
/// first, one hit per session. Reads at most `max_files` transcripts for ~`budget`.
pub fn search_from(roots: &Roots, query: &str, limit: usize, budget: Duration) -> SearchPage {
    let words: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || query.chars().count() < 2 {
        return SearchPage {
            hits: Vec::new(),
            partial: false,
        };
    }
    let started = Instant::now();
    let limit = limit.clamp(1, 100);
    let mut hits = Vec::new();
    let mut seen = HashSet::new();
    let mut partial = false;
    for (kind, path, modified) in all_files(roots) {
        if hits.len() >= limit {
            break;
        }
        if started.elapsed() > budget {
            partial = true;
            break;
        }
        let Some(info) = light(roots, kind, &path) else {
            continue;
        };
        if info.subagent || !seen.insert((provider_name(kind), info.id.clone())) {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut first: Option<(&'static str, String)> = None;
        let mut count = 0usize;
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.len() > LINE_CAP {
                continue;
            }
            let lower = line.to_lowercase();
            if !words.iter().all(|w| lower.contains(w.as_str())) {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            for (role, text) in message_texts(&v) {
                let t = text.to_lowercase();
                if words.iter().all(|w| t.contains(w.as_str())) {
                    count += 1;
                    if first.is_none() {
                        first = Some((role, snippet_of(&text, &words[0], 160)));
                    }
                }
            }
        }
        if let Some((role, snippet)) = first {
            hits.push(SearchHit {
                provider: provider_name(kind),
                id: info.id,
                title: summary(&info.title, 120),
                cwd: info.cwd,
                updated_at: rfc3339(modified),
                role,
                snippet,
                matches: count,
            });
        }
    }
    SearchPage { hits, partial }
}

/// `GET /api/search`
pub fn search(query: &str, limit: usize) -> SearchPage {
    let roots = Roots::from_settings(&crate::settings::current());
    search_from(&roots, query, limit, Duration::from_secs(4))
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

/// Paths a record writes: Claude's Write/Edit/MultiEdit/NotebookEdit tool calls and
/// Codex `apply_patch` (paths relative to `cwd`).
fn written_paths(v: &Value, cwd: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    if v.get("type").and_then(|t| t.as_str()) == Some("assistant")
        && let Some(parts) = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
    {
        for p in parts {
            if p.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                continue;
            }
            let action = match p.get("name").and_then(|n| n.as_str()) {
                Some("Write") => "created",
                Some("Edit") | Some("MultiEdit") | Some("NotebookEdit") => "edited",
                _ => continue,
            };
            let input = &p["input"];
            if let Some(path) = input
                .get("file_path")
                .or_else(|| input.get("notebook_path"))
                .and_then(|f| f.as_str())
            {
                out.push((path.to_owned(), action));
            }
        }
    }
    if v.get("type").and_then(|t| t.as_str()) == Some("response_item") {
        let p = &v["payload"];
        let name = p.get("name").and_then(|n| n.as_str());
        if name == Some("apply_patch") {
            let patch = p
                .get("input")
                .and_then(|i| i.as_str())
                .map(str::to_owned)
                .or_else(|| {
                    p.get("arguments")
                        .and_then(|a| a.as_str())
                        .and_then(|a| serde_json::from_str::<Value>(a).ok())
                        .and_then(|a| a.get("input").and_then(|i| i.as_str()).map(str::to_owned))
                })
                .unwrap_or_default();
            for line in patch.lines() {
                let (rest, action) = if let Some(r) = line.strip_prefix("*** Add File: ") {
                    (r, "created")
                } else if let Some(r) = line.strip_prefix("*** Update File: ") {
                    (r, "edited")
                } else if let Some(r) = line.strip_prefix("*** Delete File: ") {
                    (r, "deleted")
                } else {
                    continue;
                };
                let rel = Path::new(rest.trim());
                let full = if rel.is_absolute() || cwd.is_empty() {
                    rel.to_path_buf()
                } else {
                    Path::new(cwd).join(rel)
                };
                out.push((full.display().to_string(), action));
            }
        }
    }
    out
}

fn allowed() -> &'static Mutex<HashSet<PathBuf>> {
    static A: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashSet::new()))
}

fn allow_paths<'a>(paths: impl Iterator<Item = &'a str>) {
    if let Ok(mut a) = allowed().lock() {
        if a.len() > 20_000 {
            a.clear();
        }
        a.extend(paths.map(PathBuf::from));
    }
}

/// Files agents wrote in sessions changed within `days`, newest first, one row per path.
pub fn artifacts_from(roots: &Roots, days: u64, limit: usize) -> Vec<Artifact> {
    let since = SystemTime::now() - Duration::from_secs(days.clamp(1, 90) * 86_400);
    let limit = limit.clamp(1, 1000);
    let mut latest: HashMap<String, Artifact> = HashMap::new();
    for (files, (kind, path, modified)) in all_files(roots).into_iter().enumerate() {
        if modified < since || files >= 400 {
            break;
        }
        let Some(info) = light(roots, kind, &path) else {
            continue;
        };
        let Ok(file) = File::open(&path) else {
            continue;
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.len() > LINE_CAP
                || !(line.contains("\"tool_use\"") || line.contains("apply_patch"))
            {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let at = v
                .get("timestamp")
                .and_then(|t| t.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| rfc3339(modified));
            for (p, action) in written_paths(&v, &info.cwd) {
                let newer = latest.get(&p).is_none_or(|a| a.at <= at);
                if !newer {
                    continue;
                }
                let name = Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.clone());
                latest.insert(
                    p.clone(),
                    Artifact {
                        exists: false,
                        name,
                        path: p,
                        action,
                        provider: provider_name(kind),
                        session_id: info.id.clone(),
                        session_title: summary(&info.title, 80),
                        cwd: info.cwd.clone(),
                        at: at.clone(),
                    },
                );
            }
        }
    }
    let mut list: Vec<Artifact> = latest.into_values().collect();
    list.sort_by(|a, b| b.at.cmp(&a.at));
    list.truncate(limit);
    for a in &mut list {
        a.exists = Path::new(&a.path).is_file();
    }
    list
}

/// `GET /api/artifacts`
pub fn artifacts(days: u64, limit: usize) -> Vec<Artifact> {
    let roots = Roots::from_settings(&crate::settings::current());
    let list = artifacts_from(&roots, days, limit);
    allow_paths(list.iter().filter(|a| a.exists).map(|a| a.path.as_str()));
    list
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

/// `name` and `description` from a SKILL.md front matter.
fn skill_meta(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut desc) = (None, None);
    for line in lines {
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
            desc = Some(unquote(v));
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
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let list = extensions_in(&home);
    allow_paths(list.iter().map(|e| e.path.as_str()));
    list
}

// ── open / reveal ─────────────────────────────────────────────────────────────

/// Open a listed file with its default app, or show it in Finder / Explorer.
pub fn open_listed(path: &str, reveal: bool) -> Result<(), String> {
    let p = PathBuf::from(path);
    let listed = allowed().lock().map(|a| a.contains(&p)).unwrap_or(false);
    if !listed || !p.exists() {
        return Err("not_listed".into());
    }
    if !reveal {
        return open::that_detached(&p).map_err(|e| format!("open failed: {e}"));
    }
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(&p)
        .status();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("explorer")
        .arg(format!("/select,{}", p.display()))
        .status();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let status = {
        let dir = if p.is_dir() {
            p.clone()
        } else {
            p.parent().map(Path::to_path_buf).unwrap_or(p.clone())
        };
        return open::that_detached(dir).map_err(|e| format!("open failed: {e}"));
    };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    status
        .map(|_| ())
        .map_err(|e| format!("reveal failed: {e}"))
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
                    {"type":"tool_use","name":"Write","input":{"file_path": work.join("main.rs").display().to_string(),"content":"x"}},
                    {"type":"tool_use","name":"Edit","input":{"file_path":"/gone/old.rs","old_string":"a","new_string":"b"}}
                ]}}),
            ],
        );
        write(
            &codex.join("2026/01/02/rollout-2026-01-02T00-00-00-bbbb-2222.jsonl"),
            &[
                serde_json::json!({"type":"session_meta","payload":{"id":"bbbb-2222","cwd": work.display().to_string()}}),
                serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":"Add dark mode"}]}}),
                serde_json::json!({"type":"response_item","timestamp":"2026-01-02T00:05:00Z","payload":{"type":"custom_tool_call","name":"apply_patch",
                    "input":"*** Begin Patch\n*** Add File: src/theme.css\n+body{}\n*** End Patch"}}),
            ],
        );
        Roots {
            claude_projects: Some(claude),
            codex_sessions: Some(codex),
            ..Roots::default()
        }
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
        let list = artifacts_from(&roots, 3650, 50);
        let by: HashMap<&str, &Artifact> = list.iter().map(|a| (a.name.as_str(), a)).collect();
        assert_eq!(by["main.rs"].action, "created");
        assert!(by["main.rs"].exists);
        assert_eq!(by["old.rs"].action, "edited");
        assert!(!by["old.rs"].exists);
        let theme = by["theme.css"];
        assert_eq!(theme.provider, "codex");
        assert!(theme.path.ends_with("work/src/theme.css"), "{}", theme.path);
        assert!(list.windows(2).all(|w| w[0].at >= w[1].at), "newest first");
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
    fn only_listed_paths_open() {
        assert_eq!(open_listed("/etc/passwd", false), Err("not_listed".into()));
    }
}
