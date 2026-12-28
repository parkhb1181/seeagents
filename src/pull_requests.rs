//! What GitHub says about the pull requests a session opened, for the card on its sidebar
//! row. Asked through the user's own `gh`, only when the card is opened.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Serialize;

use crate::board::tokens::pull_request_url;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub url: String,
    /// `None`: GitHub could not be asked (no `gh`, not signed in, no access, offline).
    #[serde(flatten)]
    pub known: Option<Known>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Known {
    pub title: String,
    /// `open` | `draft` | `merged` | `closed`
    pub state: &'static str,
    pub additions: u64,
    pub deletions: u64,
}

const MAX: usize = 50;
const AT_ONCE: usize = 4;

/// How long an answer is used again. What is merged or closed hardly changes.
fn keep(known: &Known) -> Duration {
    match known.state {
        "open" | "draft" => Duration::from_secs(30),
        _ => Duration::from_secs(600),
    }
}

fn parse(raw: &[u8]) -> Option<Known> {
    let v: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let state = match v["state"].as_str()? {
        "MERGED" => "merged",
        "CLOSED" => "closed",
        "OPEN" if v["isDraft"] == true => "draft",
        "OPEN" => "open",
        _ => return None,
    };
    Some(Known {
        title: crate::board::redact::summary(v["title"].as_str().unwrap_or(""), 160),
        state,
        additions: v["additions"].as_u64().unwrap_or(0),
        deletions: v["deletions"].as_u64().unwrap_or(0),
    })
}

/// In the order asked for, without addresses that are no pull request.
pub async fn summaries(urls: &[String]) -> Vec<Summary> {
    let bin = crate::platform::find_cli_binary("gh");
    summaries_at(bin.as_deref(), urls).await
}

async fn summaries_at(bin: Option<&Path>, urls: &[String]) -> Vec<Summary> {
    static SEEN: OnceLock<Mutex<HashMap<String, (Instant, Known)>>> = OnceLock::new();
    let seen = || SEEN.get_or_init(Mutex::default).lock().unwrap();
    // Anywhere outside a repository: the address says which one.
    let dir = std::env::temp_dir();
    let mut asked: Vec<String> = Vec::new();
    for url in urls.iter().filter_map(|url| pull_request_url(url)) {
        if asked.len() < MAX && !asked.contains(&url) {
            asked.push(url);
        }
    }
    futures_util::stream::iter(asked)
        .map(|url| {
            let dir = &dir;
            async move {
                let kept = seen()
                    .get(&url)
                    .filter(|(at, known)| at.elapsed() < keep(known))
                    .map(|(_, known)| known.clone());
                if kept.is_some() {
                    return Summary { url, known: kept };
                }
                let fields = "title,state,isDraft,additions,deletions";
                let known = match bin {
                    Some(bin) => {
                        crate::review::gh_at(bin, dir, &["pr", "view", &url, "--json", fields])
                            .await
                            .ok()
                            .and_then(|raw| parse(&raw))
                    }
                    None => None,
                };
                if let Some(known) = &known {
                    let mut seen = seen();
                    if seen.len() > 1000 {
                        seen.clear();
                    }
                    seen.insert(url.clone(), (Instant::now(), known.clone()));
                }
                Summary { url, known }
            }
        })
        .buffered(AT_ONCE)
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_told_from_an_open_one() {
        let known = |raw: &str| parse(raw.as_bytes()).map(|k| k.state);
        assert_eq!(
            known(r#"{"state":"OPEN","isDraft":true,"title":"x"}"#),
            Some("draft")
        );
        assert_eq!(
            known(r#"{"state":"OPEN","isDraft":false,"title":"x"}"#),
            Some("open")
        );
        assert_eq!(known(r#"{"state":"MERGED"}"#), Some("merged"));
        assert_eq!(known("{}"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn answers_keep_their_order_and_one_that_fails_stays_listed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("gh");
        std::fs::write(
            &bin,
            "#!/bin/sh\necho \"$3\" >> \"$(dirname \"$0\")/asked\"\ncase \"$3\" in */pull/1) sleep 0.2; echo '{\"title\":\"First\",\"state\":\"MERGED\",\"additions\":12,\"deletions\":3}';; *) echo no access >&2; exit 1;; esac\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = format!("https://github.com/t{}/r", std::process::id());
        let urls = [
            format!("{repo}/pull/1"),
            "https://example.com/not/one".into(),
            format!("{repo}/pull/2"),
            format!("{repo}/pull/1#discussion"),
        ];
        let got = summaries_at(Some(&bin), &urls).await;
        assert_eq!(got.len(), 2);
        let first = got[0].known.clone().unwrap();
        assert_eq!((first.title.as_str(), first.additions), ("First", 12));
        assert_eq!(got[1].url, format!("{repo}/pull/2"));
        assert_eq!(got[1].known, None);
        // A merged one is not asked about again.
        summaries_at(Some(&bin), &urls).await;
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        assert_eq!(asked.matches("/pull/1").count(), 1);
    }
}
