//! The project folders a Claude desktop-app session really worked in.
//!
//! A session the Claude app starts without a folder runs in a throwaway
//! "scratch workspace" and reaches the user's projects by absolute path. Resumed
//! or forked there, the new process sees only the scratch folder and asks for the
//! project to be connected again. So, for such a session, SeeAgents reads which
//! folders its tools touched and hands them over with `--add-dir`.

use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

/// Most folders handed to one session.
const MAX_DIRS: usize = 8;

/// Folders handed to a session before, by id: a fork of a compacted conversation
/// only copies what follows the summary, so its own log may name no folder at all.
static REMEMBERED: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Vec<PathBuf>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(load()));
const REMEMBER_FILE: &str = "session-dirs.json";
const REMEMBER_MAX: usize = 200;

fn remember_path() -> Option<PathBuf> {
    super::owned::registry::data_dir().map(|d| d.join(REMEMBER_FILE))
}

fn load() -> HashMap<String, Vec<PathBuf>> {
    remember_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Keep the folders given to session `id` (a fork's new id, or the session itself).
pub fn remember(id: &str, dirs: &[PathBuf]) {
    if dirs.is_empty() {
        return;
    }
    let Ok(mut map) = REMEMBERED.lock() else {
        return;
    };
    if map.get(id).is_some_and(|d| d == dirs) {
        return;
    }
    if map.len() >= REMEMBER_MAX && !map.contains_key(id) {
        let drop: Vec<String> = map.keys().take(map.len() / 4).cloned().collect();
        for k in drop {
            map.remove(&k);
        }
    }
    map.insert(id.to_owned(), dirs.to_vec());
    if let (Some(path), Ok(text)) = (remember_path(), serde_json::to_string(&*map)) {
        let _ = crate::store::write_private(&path, text.as_bytes());
    }
}

fn remembered(id: &str) -> Vec<PathBuf> {
    REMEMBERED
        .lock()
        .ok()
        .and_then(|m| m.get(id).cloned())
        .unwrap_or_default()
}

/// `cwd` is a Claude app scratch workspace (or its scratchpad), not a project.
pub fn is_scratch(cwd: &Path) -> bool {
    let s = cwd.to_string_lossy();
    s.contains("/Claude/scratch-workspaces/") || s.contains("\\Claude\\scratch-workspaces\\")
}

/// The transcript of Claude session `id` under `~/.claude/projects`.
pub(crate) fn transcript(id: &str) -> Option<PathBuf> {
    let root = dirs::home_dir()?.join(".claude").join("projects");
    let name = format!("{id}.jsonl");
    std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

/// The working folder recorded in Claude session `id`'s transcript (the latest).
pub fn transcript_cwd(id: &str) -> Option<PathBuf> {
    let file = transcript(id)?;
    let f = std::fs::File::open(file).ok()?;
    let mut last = None;
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Some(i) = line.find("\"cwd\":\"") {
            let rest = &line[i + 7..];
            if let Some(end) = rest.find('"') {
                let dir = PathBuf::from(rest[..end].replace("\\\\", "\\"));
                // A run that landed in `/` (no folder known) is never the answer.
                if dir.parent().is_some() && dir.is_dir() {
                    last = Some(dir);
                }
            }
        }
    }
    last
}

/// Folders (project roots) session `id` worked in, most used first. Empty unless
/// the session lives in a scratch workspace.
pub fn claude_extra_dirs(id: &str, cwd: Option<&Path>) -> Vec<PathBuf> {
    let Some(cwd) = cwd.filter(|c| is_scratch(c)) else {
        return Vec::new();
    };
    let before = remembered(id);
    let found = discover(id, cwd);
    let mut all = before;
    for d in found {
        if !all.contains(&d) && all.len() < MAX_DIRS {
            all.push(d);
        }
    }
    all.retain(|d| d.is_dir());
    all
}

/// Project roots named in session `id`'s own tool calls, most used first.
fn discover(id: &str, cwd: &Path) -> Vec<PathBuf> {
    let Some(file) = transcript(id) else {
        return Vec::new();
    };
    let Ok(f) = std::fs::File::open(file) else {
        return Vec::new();
    };
    let home = dirs::home_dir();
    let mut counts: HashMap<PathBuf, usize> = HashMap::new();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("\"tool_use\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            if let Some(input) = b.get("input") {
                let roots: std::collections::HashSet<PathBuf> = paths_in(input)
                    .iter()
                    .filter_map(|p| project_root(p, cwd, home.as_deref()))
                    .collect();
                for root in roots {
                    *counts.entry(root).or_default() += 1;
                }
            }
        }
    }
    rank(counts)
}

/// Most used first; a folder that merely holds other found projects (`~/project`)
/// is dropped in favour of them.
fn rank(counts: HashMap<PathBuf, usize>) -> Vec<PathBuf> {
    let keys: Vec<PathBuf> = counts.keys().cloned().collect();
    let mut v: Vec<_> = counts
        .into_iter()
        .filter(|(p, _)| !keys.iter().any(|k| k != p && k.starts_with(p)))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(MAX_DIRS).map(|(p, _)| p).collect()
}

/// Absolute paths in a tool input: every word of every string in it that starts
/// with `/` (path fields, `cd`/`git -C` in commands, paths named in agent prompts).
fn paths_in(input: &Value) -> Vec<PathBuf> {
    fn walk(v: &Value, out: &mut Vec<PathBuf>) {
        match v {
            Value::String(s) => {
                for w in s.split(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '"' | '\'' | '`' | '=' | '(' | ')' | ',' | ';' | '&' | '|'
                        )
                }) {
                    let w = w.trim_end_matches([':', '.']);
                    if w.len() > 1 && w.starts_with('/') {
                        out.push(PathBuf::from(w));
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, &mut out);
    out
}

/// The project a path belongs to: the nearest folder with `.git`, else the folder
/// itself. None for the scratch folder, temp folders and tool state.
fn project_root(path: &Path, scratch: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let skip = |p: &Path| {
        let s = p.to_string_lossy();
        p.parent().is_none()
            || p.starts_with(scratch)
            || is_scratch(p)
            || s.starts_with("/tmp")
            || s.starts_with("/private")
            || s.starts_with("/var")
            || home.is_some_and(|h| {
                p == h
                    || !p.starts_with(h)
                    || [".claude", ".codex", ".gemini", "Library"]
                        .iter()
                        .any(|d| p.starts_with(h.join(d)))
            })
    };
    if skip(path) {
        return None;
    }
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        return None;
    };
    if !dir.is_dir() {
        return None;
    }
    let root = dir
        .ancestors()
        .take_while(|a| home.is_none_or(|h| *a != h) && a.parent().is_some())
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
        .unwrap_or(dir);
    (!skip(&root)).then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scratch_detected() {
        assert!(is_scratch(Path::new(
            "/Users/a/Library/Application Support/Claude/scratch-workspaces/x/y"
        )));
        assert!(!is_scratch(Path::new("/Users/a/project/app")));
    }

    #[test]
    fn paths_from_fields_and_cd() {
        let p = paths_in(&json!({"file_path": "/a/b.rs", "path": "rel/x"}));
        assert_eq!(p, vec![PathBuf::from("/a/b.rs")]);
        let p = paths_in(&json!({"command": "cd '/w/app' && git -C /w/lib status; cd sub"}));
        assert_eq!(p, vec![PathBuf::from("/w/app"), PathBuf::from("/w/lib")]);
        let p = paths_in(&json!({"prompt": "Check /w/one, then /w/two."}));
        assert_eq!(p, vec![PathBuf::from("/w/one"), PathBuf::from("/w/two")]);
    }

    #[test]
    fn root_is_the_git_folder() {
        let base = std::env::temp_dir().join(format!("wd-{}", std::process::id()));
        let proj = base.join("proj");
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::write(proj.join("src/a.rs"), "").unwrap();
        // temp folders are skipped as sources, so call the inner walk directly.
        let dir = proj.join("src");
        let root = dir
            .ancestors()
            .find(|a| a.join(".git").exists())
            .map(Path::to_path_buf);
        assert_eq!(root, Some(proj.clone()));
        assert_eq!(
            project_root(&proj.join("src/a.rs"), Path::new("/scratch"), None),
            None,
            "temp folders never count"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn ranks_by_use() {
        let mut c = HashMap::new();
        c.insert(PathBuf::from("/b"), 1);
        c.insert(PathBuf::from("/a"), 5);
        c.insert(PathBuf::from("/b/x"), 2);
        assert_eq!(rank(c), vec![PathBuf::from("/a"), PathBuf::from("/b/x")]);
    }
}
