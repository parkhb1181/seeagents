//! The project folders a Claude desktop-app session really worked in.
//!
//! A session the Claude app starts without a folder runs in a throwaway
//! "scratch workspace" and reaches the user's projects by absolute path. Resumed
//! or forked there, the new process sees only the scratch folder and asks for the
//! project to be connected again. So, for such a session, SeeAgents reads which
//! folders its tools touched and hands them over with `--add-dir`.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, Metadata},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::SystemTime,
};

/// Most folders handed to one session.
const MAX_DIRS: usize = 8;

/// Folders handed to a session before, by id: a fork of a compacted conversation
/// only copies what follows the summary, so its own log may name no folder at all.
static REMEMBERED: LazyLock<Mutex<HashMap<String, Vec<PathBuf>>>> =
    LazyLock::new(|| Mutex::new(load()));
// Older versions remembered paths found in arbitrary tool text without a successful
// file operation. Only inherit folders recorded with the stricter evidence below.
const REMEMBER_FILE: &str = "confirmed-session-dirs.json";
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
    cwd.is_absolute()
        && !cwd.components().any(|p| p == Component::ParentDir)
        && cwd
            .ancestors()
            .skip(1)
            .any(|p| p.ends_with("Claude/scratch-workspaces"))
}

/// The board and auto-compaction both use the user's enabled project roots.
pub(crate) fn transcript(id: &str) -> Option<PathBuf> {
    transcript_from(
        &crate::board::Roots::from_settings(&crate::settings::current()),
        id,
    )
}

fn transcript_from(roots: &crate::board::Roots, id: &str) -> Option<PathBuf> {
    if !super::is_session_id(id) {
        return None;
    }
    let name = format!("{id}.jsonl");
    roots
        .claude_projects
        .iter()
        .chain(&roots.extra_claude_projects)
        .find_map(|root| {
            std::fs::read_dir(root)
                .ok()?
                .flatten()
                .map(|e| e.path().join(&name))
                .filter(|p| p.is_file())
                .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        })
}

pub fn transcript_cwd(id: &str) -> Option<PathBuf> {
    with_scan(&transcript(id)?, |scan| scan.cwd.clone()).flatten()
}

/// Only the current candidates for a new process; running processes retain the
/// folders they were started with.
pub fn claude_extra_dirs(id: &str, cwd: Option<&Path>) -> Vec<PathBuf> {
    if !cwd.is_some_and(is_scratch) {
        return Vec::new();
    }
    let Some(policy) = ProjectFolders::from_home() else {
        return Vec::new();
    };
    let found = transcript(id)
        .and_then(|file| with_scan(&file, |scan| scan.counts.clone()))
        .unwrap_or_default();
    let mut counts = found;
    for dir in remembered(id) {
        // Older Windows caches stored the plain drive spelling. Only accept
        // it when it still denotes the identical canonical path.
        if let Ok(canonical) = dir.canonicalize()
            && (dir == canonical || dir == without_verbatim_prefix(canonical.clone()))
        {
            counts.entry(canonical).or_default();
        }
    }
    rank(counts, &policy)
}

struct ProjectFolders {
    home: PathBuf,
    excluded: Vec<PathBuf>,
}

impl ProjectFolders {
    fn from_home() -> Option<Self> {
        let home = dirs::home_dir()?.canonicalize().ok()?;
        let mut excluded: Vec<_> = [".claude", ".codex", ".gemini", "Library"]
            .iter()
            .map(|d| home.join(d))
            .collect();
        excluded.extend(["/tmp", "/private", "/var"].iter().map(PathBuf::from));
        if let Ok(temp) = std::env::temp_dir().canonicalize() {
            excluded.push(temp);
        }
        Some(Self { home, excluded })
    }

    fn allows(&self, p: &Path) -> bool {
        p != self.home
            && p.starts_with(&self.home)
            && !is_scratch(p)
            && !self.excluded.iter().any(|d| p.starts_with(d))
    }

    fn project_root(&self, path: &Path) -> Option<PathBuf> {
        if is_scratch(path) || self.excluded.iter().any(|p| path.starts_with(p)) {
            return None;
        }
        let path = path.canonicalize().ok()?;
        if !self.allows(&path) {
            return None;
        }
        let dir = if path.is_dir() {
            path.as_path()
        } else if path.is_file() {
            path.parent()?
        } else {
            return None;
        };
        let root = dir
            .ancestors()
            .take_while(|p| *p != self.home)
            .find(|p| p.join(".git").exists())
            .unwrap_or(dir);
        self.allows(root).then(|| root.to_owned())
    }
}

fn rank(mut counts: HashMap<PathBuf, usize>, policy: &ProjectFolders) -> Vec<PathBuf> {
    // Recheck canonical identity before handing any cached path to the CLI.
    counts.retain(|p, _| p.is_dir() && policy.allows(p) && p.canonicalize().is_ok_and(|c| c == *p));
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .iter()
        .filter(|(p, _)| {
            p.join(".git").exists()
                || !ranked
                    .iter()
                    .any(|(child, _)| child != p && child.starts_with(p))
        })
        .take(MAX_DIRS)
        .map(|(p, _)| p.clone())
        .collect()
}

/// A canonical path as other programs take it. On Windows `canonicalize` gives
/// `\\?\C:\…`, which `cmd.exe` (the `.cmd` wrappers of agent CLIs) refuses as a
/// working folder; a plain drive path loses the prefix. Elsewhere unchanged.
pub(crate) fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\"))
            && rest.as_bytes().get(1) == Some(&b':')
            && rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        {
            return PathBuf::from(rest);
        }
    }
    path
}

#[derive(Default)]
struct Scan {
    /// Only complete records advance this cursor.
    offset: u64,
    len: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    // A compacted or replaced transcript may already have grown past the old end.
    anchor_len: usize,
    anchor: [u8; 32],
    cwd: Option<PathBuf>,
    pending: HashMap<String, PathBuf>,
    counts: HashMap<PathBuf, usize>,
}

fn with_scan<T>(path: &Path, read: impl FnOnce(&Scan) -> T) -> Option<T> {
    type Scans = HashMap<PathBuf, Arc<Mutex<Scan>>>;
    static SCANS: LazyLock<Mutex<Scans>> = LazyLock::new(Mutex::default);
    let entry = {
        let mut scans = SCANS.lock().ok()?;
        if scans.len() >= REMEMBER_MAX && !scans.contains_key(path) {
            scans.clear();
        }
        scans.entry(path.to_owned()).or_default().clone()
    };
    let mut scan = entry.lock().ok()?;
    scan.update(File::open(path).ok()?, ProjectFolders::from_home().as_ref())
        .ok()?;
    Some(read(&scan))
}

impl Scan {
    fn update(&mut self, mut file: File, policy: Option<&ProjectFolders>) -> io::Result<()> {
        let meta = file.metadata()?;
        let len = meta.len();
        if self.offset > 0
            && self.len == len
            && self.created == meta.created().ok()
            && self.modified.is_some()
            && self.modified == meta.modified().ok()
        {
            return Ok(());
        }
        if self.offset > 0 && !self.is_append(&mut file, &meta)? {
            *self = Self::default();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new((&mut file).take(len.saturating_sub(self.offset)));
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? > 0 {
            let record = serde_json::from_slice::<Value>(&line);
            if line.last() != Some(&b'\n') && record.is_err() {
                break;
            }
            if let Ok(v) = record {
                self.accept(&v, policy);
            }
            self.offset += line.len() as u64;
            line.clear();
        }
        // Fingerprint the processed end without retaining any transcript text.
        self.anchor_len = self.offset.min(96) as usize;
        self.anchor = self.fingerprint(&mut file)?;
        self.len = len;
        self.created = meta.created().ok();
        self.modified = meta.modified().ok();
        Ok(())
    }

    fn is_append(&self, file: &mut File, meta: &Metadata) -> io::Result<bool> {
        if meta.len() <= self.len || self.created != meta.created().ok() {
            return Ok(false);
        }
        Ok(self.fingerprint(file)? == self.anchor)
    }

    fn fingerprint(&self, file: &mut File) -> io::Result<[u8; 32]> {
        file.seek(SeekFrom::Start(self.offset - self.anchor_len as u64))?;
        let mut bytes = [0; 96];
        file.read_exact(&mut bytes[..self.anchor_len])?;
        Ok(Sha256::digest(&bytes[..self.anchor_len]).into())
    }

    fn accept(&mut self, v: &Value, policy: Option<&ProjectFolders>) {
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if let Some(cwd) = v.get("cwd").and_then(Value::as_str).map(Path::new)
            && cwd.is_absolute()
            && cwd.parent().is_some()
            && !cwd.components().any(|c| c == Component::ParentDir)
        {
            self.cwd = Some(cwd.to_owned());
        }
        if self.cwd.as_deref().is_some_and(|cwd| !is_scratch(cwd)) {
            return;
        }
        let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
            return;
        };
        let role = v.get("type").and_then(Value::as_str);
        for b in blocks {
            match (role, b.get("type").and_then(Value::as_str)) {
                (Some("assistant"), Some("tool_use")) => {
                    let field = match b.get("name").and_then(Value::as_str) {
                        Some("Read" | "Write" | "Edit" | "MultiEdit") => "file_path",
                        Some("NotebookRead" | "NotebookEdit") => "notebook_path",
                        Some("Glob" | "Grep") => "path",
                        _ => continue,
                    };
                    if let Some(id) = b.get("id").and_then(Value::as_str)
                        && let Some(path) = b
                            .get("input")
                            .and_then(|input| input.get(field))
                            .and_then(Value::as_str)
                            .map(Path::new)
                        && path.is_absolute()
                    {
                        self.pending.insert(id.to_owned(), path.to_owned());
                    }
                }
                (Some("user"), Some("tool_result")) => {
                    if let Some(id) = b.get("tool_use_id").and_then(Value::as_str)
                        && let Some(path) = self.pending.remove(id)
                        && b.get("is_error").is_none_or(|e| e.as_bool() == Some(false))
                        && let Some(root) = policy.and_then(|p| p.project_root(&path))
                    {
                        *self.counts.entry(root).or_default() += 1;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};

    struct Fixture(ProjectFolders);
    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            fs::create_dir(&home).unwrap();
            let home = home.canonicalize().unwrap();
            Self(ProjectFolders {
                excluded: vec![home.join(".claude")],
                home,
            })
        }
        fn root(&self, name: &str) -> PathBuf {
            let root = self.0.home.join(name);
            fs::create_dir_all(root.join(".git")).unwrap();
            root
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.home);
        }
    }

    fn call(id: &str, tool: &str, args: Value) -> Value {
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":tool,"input":args}]}})
    }
    fn result(id: &str, error: bool) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"is_error":error}]}})
    }

    #[test]
    fn only_successful_structured_file_operations_grant_a_directory() {
        let f = Fixture::new();
        let project = f.root("My Project");
        let mentioned = f.root("Other Project");
        let path = project.join("my file");
        fs::write(&path, "").unwrap();
        let other = mentioned.join("other file");
        fs::write(&other, "").unwrap();
        let mut scan = Scan::default();
        for v in [
            call(
                "written",
                "Write",
                json!({"file_path":path,"content":other}),
            ),
            call("denied", "Read", json!({"file_path":other})),
            call("pending", "Edit", json!({"file_path":other})),
            call("agent", "Agent", json!({"file_path":other,"prompt":other})),
            result("written", false),
            result("denied", true),
            result("agent", false),
        ] {
            scan.accept(&v, Some(&f.0));
        }
        assert_eq!(scan.counts, HashMap::from([(project, 1)]));
    }

    #[test]
    fn expired_directories_do_not_displace_new_nested_repositories() {
        let f = Fixture::new();
        let parent = f.root("projects/app");
        let nested = f.root("projects/app/inner");
        let mut counts: HashMap<_, _> = (0..MAX_DIRS)
            .map(|i| (f.0.home.join(format!("deleted{i}")), 0))
            .collect();
        counts.extend([
            (parent.clone(), 6),
            (nested.clone(), 1),
            (parent.parent().unwrap().to_owned(), 8),
        ]);
        assert_eq!(rank(counts, &f.0), vec![parent, nested]);
    }

    #[cfg(windows)]
    #[test]
    fn fork_keeps_the_canonical_directory_when_the_cli_needs_a_drive_path() {
        let f = Fixture::new();
        let project = f.root("project");
        let dirs = rank(HashMap::from([(project.clone(), 1)]), &f.0);
        assert_eq!(dirs, vec![project.clone()]);
        let cli_path = without_verbatim_prefix(dirs[0].clone());
        assert_eq!(cli_path.canonicalize().unwrap(), project);
        assert_eq!(rank(HashMap::from([(dirs[0].clone(), 0)]), &f.0), dirs);
    }

    #[test]
    fn configured_transcript_restores_the_last_structural_cwd_even_when_missing() {
        let f = Fixture::new();
        let extra = f.0.home.join("extra");
        let project = extra.join("project");
        fs::create_dir_all(&project).unwrap();
        let file = project.join("session.jsonl");
        let cwd = f.0.home.join("Claude/scratch-workspaces/removed");
        let bad = without_verbatim_prefix(cwd.clone())
            .join("..")
            .join("outside");
        assert!(bad.components().any(|c| c == Component::ParentDir));
        let mut log = File::create(&file).unwrap();
        writeln!(log, "{}", json!({"type":"user","cwd":cwd})).unwrap();
        writeln!(
            log,
            "{}",
            json!({"type":"assistant","message":{"cwd":f.0.home}})
        )
        .unwrap();
        writeln!(log, "{}", json!({"type":"user","cwd":bad})).unwrap();
        let roots = crate::board::Roots {
            claude_projects: Some(f.0.home.join("absent")),
            extra_claude_projects: vec![extra],
            ..Default::default()
        };
        assert_eq!(transcript_from(&roots, "session"), Some(file.clone()));
        assert_eq!(transcript_from(&roots, "../session"), None);
        let mut scan = Scan::default();
        scan.update(File::open(file).unwrap(), None).unwrap();
        assert_eq!(scan.cwd.as_ref(), Some(&cwd));
        assert!(is_scratch(&cwd));
        assert!(!is_scratch(&bad));
        assert!(!cwd.exists());
    }

    #[test]
    fn completed_results_are_consumed_once_across_partial_appends_and_rewrites() {
        let f = Fixture::new();
        let project = f.root("repo");
        let file = f.0.home.join("log");
        let mut writer = File::create(&file).unwrap();
        writeln!(writer, "{}", call("done", "Glob", json!({"path":project}))).unwrap();
        let mut scan = Scan::default();
        scan.update(File::open(&file).unwrap(), Some(&f.0)).unwrap();
        let first_offset = scan.offset;
        let line = result("done", false).to_string();
        writer.write_all(&line.as_bytes()[..10]).unwrap();
        scan.update(File::open(&file).unwrap(), Some(&f.0)).unwrap();
        assert_eq!(scan.offset, first_offset);
        writeln!(writer, "{}", &line[10..]).unwrap();
        scan.update(File::open(&file).unwrap(), Some(&f.0)).unwrap();
        scan.update(File::open(&file).unwrap(), Some(&f.0)).unwrap();
        assert_eq!(scan.counts.get(&project), Some(&1));
        fs::write(&file, "{}\n").unwrap();
        scan.update(File::open(&file).unwrap(), Some(&f.0)).unwrap();
        assert!(scan.counts.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cannot_admit_an_excluded_project() {
        let f = Fixture::new();
        let private = f.root(".claude/private");
        let alias = f.0.home.join("alias");
        std::os::unix::fs::symlink(&private, &alias).unwrap();
        assert!(f.0.project_root(&alias).is_none());
        assert!(rank(HashMap::from([(alias, 1)]), &f.0).is_empty());
    }
}
