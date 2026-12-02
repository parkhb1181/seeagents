//! Antigravity's models for the pickers, from `agy models`.
//!
//! `agy models` prints `slug\tname` lines (after a "Fetching available models..."
//! line). A slug ending in a reasoning level (`gemini-4-neon-high`) is one level of
//! a model (`gemini-4-neon`): the picker shows the model with its levels, and the
//! slug sent back is the model and the level joined again.
//!
//! The list comes over the network, so it is cached (10 minutes; a failed refresh
//! keeps the last list) and the command is given 15 seconds.

use super::{ModelChoice, ProviderModels};
use std::io::Read;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const FRESH_FOR: Duration = Duration::from_secs(600);
const RUN_FOR: Duration = Duration::from_secs(15);

/// `(model, level)` of a slug that ends in a reasoning level.
pub fn split_level(slug: &str) -> Option<(&str, &str)> {
    LEVELS.iter().find_map(|level| {
        slug.strip_suffix(level)
            .and_then(|base| base.strip_suffix('-'))
            .filter(|base| !base.is_empty())
            .map(|base| (base, *level))
    })
}

/// A model's name without the level its slug carries ("Gemini 4 Neon (High)").
fn base_name(name: &str, level: &str) -> String {
    let trimmed = name.trim();
    match trimmed.rsplit_once(" (") {
        Some((base, tail)) if tail.trim_end_matches(')').eq_ignore_ascii_case(level) => {
            base.trim().to_owned()
        }
        _ => trimmed.to_owned(),
    }
}

/// The picker list from `agy models` output, in its order; levels low to max.
pub fn parse(out: &str) -> Vec<ModelChoice> {
    let mut models: Vec<ModelChoice> = Vec::new();
    for line in out.lines() {
        let Some((slug, name)) = line.split_once('\t') else {
            continue;
        };
        let slug = slug.trim();
        let ok = !slug.is_empty()
            && slug
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c));
        if !ok {
            continue;
        }
        let (id, level, label) = match split_level(slug) {
            Some((base, level)) => (base, Some(level), base_name(name, level)),
            None => (slug, None, name.trim().to_owned()),
        };
        let label = if label.is_empty() {
            id.to_owned()
        } else {
            label
        };
        match models.iter_mut().find(|m| m.id == id) {
            Some(m) => {
                if let Some(l) = level
                    && !m.efforts.iter().any(|e| e == l)
                {
                    m.efforts.push(l.to_owned());
                }
            }
            None => models.push(ModelChoice {
                id: id.to_owned(),
                label,
                efforts: level.map(|l| vec![l.to_owned()]).unwrap_or_default(),
                fast: Vec::new(),
            }),
        }
    }
    for m in &mut models {
        m.efforts
            .sort_by_key(|e| LEVELS.iter().position(|l| l == e).unwrap_or(LEVELS.len()));
    }
    models
}

/// The slug to send for a model and level picked apart: joined again when the model
/// is listed with that level (or the list is not known), else the model as given.
/// A model listed only by its levels, picked without one, gets `medium` (else its
/// lowest level): agy knows no slug for the model alone.
pub fn slug(model: &str, level: Option<&str>, known: &[ModelChoice]) -> (String, bool) {
    let group = known.iter().find(|m| m.id == model);
    let fallback = group.and_then(|m| {
        m.efforts
            .iter()
            .find(|e| *e == "medium")
            .or(m.efforts.first())
            .map(String::as_str)
    });
    let Some(level) = level.filter(|l| LEVELS.contains(l)).or(fallback) else {
        return (model.to_owned(), false);
    };
    if split_level(model).is_some() {
        return (model.to_owned(), false);
    }
    let joins = match known.iter().find(|m| m.id == model) {
        Some(m) => m.efforts.iter().any(|e| e == level),
        None => known.is_empty(),
    };
    if joins {
        (format!("{model}-{level}"), true)
    } else {
        (model.to_owned(), false)
    }
}

struct Cache {
    at: Option<Instant>,
    models: Vec<ModelChoice>,
    refreshing: bool,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
    Mutex::new(Cache {
        at: None,
        models: Vec::new(),
        refreshing: false,
    })
});

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the cache holds now (empty before the first list arrived).
pub fn known() -> Vec<ModelChoice> {
    cache().models.clone()
}

/// `agy models`, ended after `RUN_FOR`.
fn run(bin: &Path) -> Option<String> {
    let mut child = std::process::Command::new(bin)
        .arg("models")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if start.elapsed() < RUN_FOR => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn refresh(bin: &Path) {
    let models = run(bin).map(|out| parse(&out)).unwrap_or_default();
    let mut c = cache();
    c.refreshing = false;
    // A failed or empty refresh keeps the last list; it is asked again later.
    if !models.is_empty() {
        c.models = models;
        c.at = Some(Instant::now());
    } else if c.at.is_none() {
        // First try failed: try again on a later request, not on every one at once.
        c.at = Some(Instant::now() - FRESH_FOR + Duration::from_secs(60));
    }
}

/// Antigravity's picker list. Blocking: called from `spawn_blocking`. The first call
/// waits for `agy models`; later ones answer from the cache and refresh it behind.
pub fn provider_models(bin: Option<&Path>) -> ProviderModels {
    let empty = |models| ProviderModels {
        models,
        efforts: Vec::new(),
        fast: Vec::new(),
        default_model: None,
        default_effort: None,
    };
    let Some(bin) = bin else {
        return empty(Vec::new());
    };
    let (first, stale) = {
        let mut c = cache();
        let first = c.at.is_none() && !c.refreshing;
        let stale = c.at.is_some_and(|at| at.elapsed() >= FRESH_FOR) && !c.refreshing;
        if first || stale {
            c.refreshing = true;
        }
        (first, stale)
    };
    if first {
        refresh(bin);
    } else if stale {
        let bin = bin.to_path_buf();
        std::thread::spawn(move || refresh(&bin));
    }
    empty(known())
}

#[cfg(test)]
mod tests {
    use super::*;

    // `agy models` 1.5.21, cut down.
    const OUT: &str = "Fetching available models...\n\
gemini-4-neon-low\tGemini 4 Neon (Low)\n\
gemini-4-neon-high\tGemini 4 Neon (High)\n\
gemini-4-neon-medium\tGemini 4 Neon (Medium)\n\
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
gemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
bad slug\tNope\n";

    #[test]
    fn levels_are_grouped_under_their_model() {
        let m = parse(OUT);
        let ids: Vec<&str> = m.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-pro-orchestrator-neon",
                "gemini-pro-orchestrator",
                "claude-opus-5-5"
            ]
        );
        assert_eq!(m[0].label, "Gemini 4 Neon");
        assert_eq!(m[0].efforts, ["low", "medium", "high", "xhigh"]);
        // A slug without a level is a model of its own, its name kept whole.
        assert!(m[2].efforts.is_empty());
        assert_eq!(m[3].label, "Orchestrator (Carbon)");
        assert_eq!(m[4].efforts, ["high"]);
        assert!(parse("Fetching available models...\n").is_empty());
    }

    #[test]
    fn a_pick_becomes_the_listed_slug_again() {
        let m = parse(OUT);
        assert_eq!(
            slug("gemini-4-neon", Some("high"), &m),
            ("gemini-4-neon-high".into(), true)
        );
        // A level the model is not listed with, or a model without levels: as given.
        assert_eq!(
            slug("gemini-4-carbon", Some("xhigh"), &m),
            ("gemini-4-carbon".into(), false)
        );
        assert_eq!(
            slug("gemini-pro-orchestrator", Some("high"), &m),
            ("gemini-pro-orchestrator".into(), false)
        );
        assert_eq!(
            slug("gemini-4-neon-low", Some("high"), &m),
            ("gemini-4-neon-low".into(), false)
        );
        // No level picked: agy has no slug for the model alone.
        assert_eq!(
            slug("gemini-4-neon", None, &m),
            ("gemini-4-neon-medium".into(), true)
        );
        assert_eq!(
            slug("claude-opus-5-5", None, &m),
            ("claude-opus-5-5-high".into(), true)
        );
        assert_eq!(slug("unknown", None, &m), ("unknown".into(), false));
        // No list yet: joined, as the picker only offers listed levels.
        assert_eq!(
            slug("gemini-4-neon", Some("low"), &[]),
            ("gemini-4-neon-low".into(), true)
        );
        assert_eq!(
            split_level("gemini-4-neon-xhigh"),
            Some(("gemini-4-neon", "xhigh"))
        );
        assert_eq!(split_level("high"), None);
    }
}
