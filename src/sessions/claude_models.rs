//! Claude's models for the pickers, as Claude Code itself names them.
//!
//! `opus` stands for whatever version Claude Code runs under that name today, so the
//! version has to come from it: an `initialize` request on stdin is answered with the
//! models and what each name resolves to. No model is asked and no session is written.
//!
//! Cached for an hour; a failed look keeps the last list and is tried again after ten
//! minutes.

use super::ModelChoice;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::Stdio,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const FRESH_FOR: Duration = Duration::from_secs(3600);
const RETRY_AFTER: Duration = Duration::from_secs(600);
const RUN_FOR: Duration = Duration::from_secs(10);
const REQUEST: &str =
    r#"{"type":"control_request","request_id":"models","request":{"subtype":"initialize"}}"#;

#[derive(Debug, Clone, Default)]
pub struct Known {
    pub models: Vec<ModelChoice>,
    /// The model of a session that names none, as it is listed in `models`.
    pub default: Option<String>,
}

type Program = (std::path::PathBuf, Option<std::time::SystemTime>);

fn program(bin: &Path) -> Program {
    let changed = std::fs::metadata(bin).and_then(|m| m.modified()).ok();
    (bin.to_path_buf(), changed)
}

#[derive(Default)]
struct Cache {
    known: Known,
    /// The program `known` is from, and its state then: another one, or an update, may
    /// have other models.
    of: Option<Program>,
    next_look: Option<Instant>,
    looking: bool,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `label` with the version `id` names (`claude-opus-5-6`), unless it has one: Claude Code
/// says "Opus 5.6" or only "Opus", depending on how it was started.
fn versioned(label: &str, id: &str) -> String {
    let family = label.split_whitespace().next().unwrap_or(label);
    let rest = label[family.len()..].trim_start();
    // "(1M context)" is no version.
    if rest.starts_with(|c: char| c.is_ascii_digit()) {
        return label.to_owned();
    }
    let version: Vec<&str> = id
        .split_once(&format!("claude-{}-", family.to_ascii_lowercase()))
        .map_or("", |(_, rest)| rest)
        .split(['-', '@', '['])
        // A date (`20251001`) is no part of it.
        .take_while(|part| {
            (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
        })
        .collect();
    if version.is_empty() {
        return label.to_owned();
    }
    format!("{family} {} {rest}", version.join("."))
        .trim_end()
        .to_owned()
}

/// The models in the answer to `initialize`; `None` for any other line.
fn parse(line: &str) -> Option<Known> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "control_response" {
        return None;
    }
    let mut known = Known::default();
    let mut runs = Vec::new();
    let mut default = None;
    for m in v["response"]["response"]["models"].as_array()? {
        let (Some(id), Some(label)) = (m["value"].as_str(), m["displayName"].as_str()) else {
            continue;
        };
        let resolved = m["resolvedModel"].as_str().unwrap_or(id);
        // One the launch would not pass on is no choice.
        if super::clean_choice(Some(id)).is_none() {
            continue;
        }
        if id == "default" {
            default = Some(resolved.to_owned());
            continue;
        }
        runs.push(resolved.to_owned());
        let efforts = m["supportedEffortLevels"].as_array();
        known.models.push(ModelChoice {
            id: id.to_owned(),
            label: versioned(label, resolved),
            efforts: efforts
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect(),
            fast: Vec::new(),
        });
    }
    known.default = default.map(|id| {
        let listed = runs.iter().position(|runs| *runs == id);
        listed.map_or(id, |at| known.models[at].id.clone())
    });
    (!known.models.is_empty()).then_some(known)
}

/// Ask `bin`, ended after `RUN_FOR`.
fn ask(bin: &Path) -> Option<Known> {
    let mut child = crate::platform::cli_command(bin)
        .into_std()
        .args(["-p", "--verbose", "--no-session-persistence"])
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        // Nothing of the user's starts for this: no hooks, no MCP servers.
        .args(["--settings", r#"{"disableAllHooks":true}"#])
        .arg("--strict-mcp-config")
        .current_dir(std::env::temp_dir())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove(super::owned::registry::OWNED_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    #[cfg(windows)]
    let _job = crate::terminal::job_of(&child);
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (send, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = BufReader::new(stdout).lines().map_while(Result::ok);
        let _ = send.send(lines.filter_map(|line| parse(&line)).next());
    });
    let sent = writeln!(stdin, "{REQUEST}").and_then(|()| stdin.flush());
    let known = sent
        .ok()
        .and_then(|()| answer.recv_timeout(RUN_FOR).ok())
        .flatten();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    known
}

fn look(bin: &Path) {
    let of = program(bin);
    let found = ask(bin);
    let mut c = cache();
    if c.of.as_ref() != Some(&of) {
        c.known = Known::default();
        c.of = Some(of);
    }
    c.looking = false;
    let wait = if found.is_some() {
        FRESH_FOR
    } else {
        RETRY_AFTER
    };
    c.next_look = Some(Instant::now() + wait);
    if let Some(found) = found {
        c.known = found;
    }
}

/// Blocking: the first calls wait for Claude Code, later ones answer from the cache and
/// look again behind.
pub fn known(bin: Option<&Path>) -> Known {
    let Some(bin) = bin else {
        return Known::default();
    };
    // Several views ask at once when the app opens: all of them wait for the one look.
    static FIRST: Mutex<()> = Mutex::new(());
    let this = Some(program(bin));
    if cache().of != this {
        let _one = FIRST.lock().unwrap_or_else(|e| e.into_inner());
        if cache().of != this {
            look(bin);
        }
    }
    let mut c = cache();
    if !c.looking && c.next_look.is_some_and(|at| Instant::now() >= at) {
        c.looking = true;
        let bin = bin.to_path_buf();
        std::thread::spawn(move || look(&bin));
    }
    c.known.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[
        {"value":"default","resolvedModel":"claude-opus-5-6","displayName":"Default (recommended)"},
        {"value":"opus","resolvedModel":"claude-opus-5-6","displayName":"Opus 5.6","supportedEffortLevels":["low","max"]},
        {"value":"claude-opus-5-5","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"}]}}}"#;

    #[test]
    fn the_default_is_named_as_the_list_names_it() {
        let known = parse(&ANSWER.replace('\n', "")).unwrap();
        assert_eq!(known.default.as_deref(), Some("opus"));
        let labels: Vec<_> = known.models.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Opus 5.6", "Opus 5.5"]);
        assert_eq!(known.models[0].efforts, ["low", "max"]);
        assert!(parse(r#"{"type":"system"}"#).is_none());
    }

    #[test]
    fn a_name_without_a_version_gets_the_one_it_runs() {
        assert_eq!(versioned("Opus", "claude-opus-5-6"), "Opus 5.6");
        assert_eq!(versioned("Opus 5.6", "claude-opus-5-6"), "Opus 5.6");
        assert_eq!(versioned("Haiku", "claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(versioned("Sonnet", "claude-sonnet-5"), "Sonnet 5");
        assert_eq!(
            versioned("Opus (1M context)", "claude-opus-5-6[1m]"),
            "Opus 5.6 (1M context)"
        );
        assert_eq!(versioned("Opus", "my-gateway-model"), "Opus");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_that_never_ends_is_ended_once_it_answered() {
        use std::os::unix::fs::PermissionsExt;
        let _slot = super::super::owned::test_gate::slot().await;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("claude");
        let answer = ANSWER.replace('\n', "");
        std::fs::write(
            &bin,
            format!("#!/bin/sh\nread -r line\necho '{{\"type\":\"system\"}}'\necho '{answer}'\nread -r rest\nexec sleep 60\n"),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        let known = tokio::task::spawn_blocking(move || ask(&bin))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(known.models.len(), 2);
        assert!(started.elapsed() < RUN_FOR);
    }
}
