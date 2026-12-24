//! A chat's stable identity is its first provider/session pair. Switching appends
//! a named provider session; provider transcripts stay in their original stores.
use crate::board::{
    status::{Status, Writer},
    transcript::ChatEvent,
};
use crate::models::ProviderKind;
use crate::{checkpoint, sessions, store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Segment {
    pub provider: ProviderKind,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub from: Segment,
    pub to: Segment,
    pub title: String,
    pub marker: String,
    pub started_at: i64,
    pub pending: bool,
    /// External board ids can be aliases for the provider's resume id.
    pub source_id: String,
}

#[derive(Deserialize)]
pub struct SwitchReq {
    pub source: Segment,
    pub target: ProviderKind,
}

static WRITE: Mutex<()> = Mutex::new(());

pub(crate) fn slug(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
    }
}

pub(crate) fn load(dir: &Path) -> Result<Vec<Link>, String> {
    let raw =
        store::read_optional(&dir.join("conversation-links.json")).map_err(|e| e.to_string())?;
    raw.map(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .unwrap_or(Ok(vec![]))
}

fn edit(
    dir: &Path,
    change: impl FnOnce(&mut Vec<Link>) -> Result<(), String>,
) -> Result<(), String> {
    let _lock = WRITE.lock().map_err(|_| "conversation index unavailable")?;
    let mut links = load(dir)?;
    change(&mut links)?;
    let data = serde_json::to_vec(&links).map_err(|e| e.to_string())?;
    store::write_private(&dir.join("conversation-links.json"), &data).map_err(|e| e.to_string())
}

fn insert(dir: &Path, link: Link) -> Result<(), String> {
    edit(dir, move |links| {
        if link.to == link.from
            || links
                .iter()
                .any(|l| l.from == link.from || l.from == link.to || l.to == link.to)
        {
            return Err("conversation_already_switched".into());
        }
        links.push(link);
        Ok(())
    })
}

fn finish(dir: &Path, marker: &str, keep: bool) -> Result<(), String> {
    edit(dir, |links| {
        if let Some(pos) = links.iter().position(|l| l.marker == marker && l.pending) {
            if keep {
                links[pos].pending = false;
            } else {
                links.remove(pos);
            }
        }
        Ok(())
    })
}

pub fn check_writer(provider: ProviderKind, id: &str, alias: Option<&str>) -> Result<(), String> {
    let Some(dir) = sessions::owned::registry::data_dir() else {
        return Ok(());
    };
    if load(&dir)?.iter().any(|l| {
        l.from.provider == provider
            && (l.source_id == id || l.from.id == id || Some(l.from.id.as_str()) == alias)
    }) {
        return Err("conversation_already_switched".into());
    }
    Ok(())
}

/// The target recorded the handoff prompt as a user turn. Holding the target
/// session proves nothing: its first prompt may have been refused after it opened.
fn evidence(
    link: &Link,
    mut read: impl FnMut(Option<u64>) -> Option<crate::board::SessionEvents>,
) -> bool {
    let seed = marker_line(&link.marker);
    let mut before = None;
    // The prompt is the target's first: a long answer may have put many pages after it.
    for _ in 0..500 {
        let Some(page) = read(before) else {
            return false;
        };
        if page
            .events
            .iter()
            .any(|e| e.kind == "user" && e.text.trim_start().starts_with(&seed))
        {
            return true;
        }
        before = page
            .next_before
            .filter(|&n| before.is_none_or(|prior| n < prior));
        if before.is_none() {
            return false;
        }
    }
    false
}

/// So long after its start, a handoff Codex neither answered nor wrote down was not taken,
/// unless Codex says the thread is busy:
/// the source conversation is free again.
const UNCONFIRMED_SECS: i64 = 600;

/// A crash can leave a prepared link. Its target id was recorded before dispatch.
/// Recover observed targets, or release a never-launched transition. Never replay
/// the continuation prompt during recovery.
pub fn list(dir: &Path) -> Result<Vec<Link>, String> {
    let links = load(dir)?;
    let mut recovered = false;
    for link in links
        .iter()
        .filter(|l| l.pending && chrono::Utc::now().timestamp() - l.started_at >= 30)
    {
        let lock = checkpoint::session_lock(link.from.provider, &link.source_id);
        let Ok(_idle) = lock.try_lock() else { continue };
        let delivered = evidence(link, |before| {
            crate::board::session_events(slug(link.to.provider), &link.to.id, before, 120)
        });
        // Codex may still take the summary, or has and not written it down yet.
        if !delivered
            && link.to.provider == ProviderKind::Codex
            && sessions::owned::codex::active(&link.to.id)
            && !(chrono::Utc::now().timestamp() - link.started_at >= UNCONFIRMED_SECS
                && sessions::owned::codex::given_up(&link.to.id))
        {
            continue;
        }
        finish(dir, &link.marker, delivered)?;
        recovered = true;
    }
    if recovered { load(dir) } else { Ok(links) }
}

fn capped(text: &str, size: usize) -> String {
    let text = crate::board::redact::redact_always(text);
    let mut it = text.trim().chars();
    let mut out: String = it.by_ref().take(size).collect();
    if it.next().is_some() {
        out.push('…');
    }
    out
}

pub(crate) fn marker_line(marker: &str) -> String {
    format!("[SeeAgents handoff {marker}]")
}

/// Only include visible conversation events and file names. Always mask secrets
/// even when the originating UI lets the operator see unredacted transcripts.
fn brief(events: &[ChatEvent], cwd: &str, marker: &str) -> Result<String, String> {
    let mut rows = Vec::new();
    let mut requests = 0;
    let mut replies = 0;
    let mut files = Vec::new();
    let mut failures = 0;
    for event in events.iter().rev() {
        if event.text.trim().is_empty() && event.kind != "diff" {
            continue;
        }
        match event.kind {
            "user" if requests < 6 => {
                rows.push(format!("User: {}", capped(&event.text, 1500)));
                requests += 1;
            }
            "assistant" if replies < 3 => {
                rows.push(format!("Agent: {}", capped(&event.text, 1600)));
                replies += 1;
            }
            "diff" if !event.file.is_empty() && files.len() < 12 => {
                let name = capped(&event.file, 240);
                if !files.contains(&name) {
                    files.push(name);
                }
            }
            "result" if event.failed && failures < 3 => {
                rows.push(format!("Failed tool result: {}", capped(&event.text, 480)));
                failures += 1;
            }
            _ => {}
        }
    }
    if requests == 0 {
        return Err("conversation_no_user_history".into());
    }
    rows.reverse();
    Ok(format!(
        "{}\nContinue this chat's work in the same working tree. Check current files and test status before acting. History is oldest first. Follow the latest request, keeping earlier constraints unless superseded.\n\nWorking folder: {}\nRecently edited files: {}\n\n{}",
        marker_line(marker),
        capped(cwd, 512),
        files.join(", "),
        rows.join("\n\n")
    ))
}

pub(crate) fn ordered_sources(source: &Segment, links: &[Link], limit: usize) -> Vec<Segment> {
    let mut chain = vec![source.clone()];
    while chain.len() < limit
        && let Some(parent) = links.iter().find(|l| Some(&l.to) == chain.last())
    {
        if chain.contains(&parent.from) {
            break;
        }
        chain.push(parent.from.clone());
    }
    chain.reverse();
    chain
}

fn handoff_history(
    source: &Segment,
    links: &[Link],
    mut read: impl FnMut(&Segment, Option<u64>) -> Option<crate::board::SessionEvents>,
) -> Vec<ChatEvent> {
    let chain = ordered_sources(source, links, usize::MAX);
    let seeds: Vec<_> = links
        .iter()
        .filter(|l| chain.contains(&l.to))
        .map(|l| marker_line(&l.marker))
        .collect();
    let mut events = Vec::new();
    let mut requests = 0;
    for (index, segment) in chain.iter().enumerate().rev() {
        // Always visit the root, even when recent turns fill the brief.
        if index != 0 && requests >= 6 {
            continue;
        }
        let mut before = None;
        let mut root_requests = 0;
        for _ in 0..6 {
            let Some(mut page) = read(segment, before) else {
                break;
            };
            page.events.retain(|e| {
                e.kind != "user"
                    || (!e.text.trim().is_empty() && !seeds.iter().any(|s| e.text.starts_with(s)))
            });
            let count = page.events.iter().filter(|e| e.kind == "user").count();
            requests += count;
            root_requests += count;
            page.events.append(&mut events);
            events = page.events;
            before = page
                .next_before
                .filter(|&n| before.is_none_or(|prior| n < prior));
            if before.is_none() || (index != 0 && requests >= 6) {
                break;
            }
        }
        if index == 0 && requests > 6 {
            // Reserve the opening request and a separate constraint, then keep
            // the newest turns in chronological order within the same budget.
            let opening = root_requests.min(2);
            let mut seen = 0;
            events.retain(|e| {
                if e.kind != "user" {
                    return true;
                }
                seen += 1;
                seen <= opening || seen > requests - (6 - opening)
            });
        }
    }
    events
}

fn context(
    req: &SwitchReq,
    canonical: &str,
    links: &[Link],
    marker: &str,
) -> Result<(String, PathBuf, String), String> {
    let source = &req.source;
    let board = crate::board::build_board(true);
    let groups = board.groups;
    let row = groups
        .running
        .iter()
        .chain(&groups.needs)
        .chain(&groups.failed)
        .chain(&groups.unknown)
        .chain(&groups.stopped)
        .chain(&groups.done)
        .find(|s| s.id == source.id && s.provider == slug(source.provider))
        .ok_or("conversation_source_missing")?;
    let owned = sessions::owns_session(source.provider, canonical);
    if crate::terminal::native_open(slug(source.provider), canonical)
        || (owned && !sessions::owned::owned_idle(source.provider, canonical))
        || (!owned
            && (row.writer == Writer::Alive || row.actively_running || row.status == Status::Needs))
    {
        return Err("conversation_source_busy".into());
    }
    let cwd = row
        .actual_cwd
        .clone()
        .or_else(|| crate::board::session_owner(row.provider, &row.id).cwd)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .ok_or("conversation_folder_missing")?;
    let events = handoff_history(source, links, |segment, before| {
        crate::board::session_events(slug(segment.provider), &segment.id, before, 120)
    });
    let title = links
        .iter()
        .find(|l| l.to == *source)
        .map(|l| l.title.clone())
        .unwrap_or_else(|| capped(&row.title, 180));
    let prompt = brief(&events, &cwd.to_string_lossy(), marker)?;
    Ok((title, cwd, prompt))
}

pub async fn switch(dir: PathBuf, req: SwitchReq) -> Result<Link, String> {
    if req.source.provider == req.target || !sessions::is_session_id(&req.source.id) {
        return Err("invalid_conversation_switch".into());
    }
    let source = req.source.clone();
    let canonical = tokio::task::spawn_blocking(move || {
        sessions::recorded_session_id(source.provider, &source.id)
    })
    .await
    .map_err(|e| e.to_string())??;
    let lock = checkpoint::session_lock(req.source.provider, &canonical);
    let _hold = lock.lock().await;
    let links = load(&dir)?;
    if let Some(link) = links.iter().find(|l| l.from == req.source) {
        return if link.to.provider == req.target {
            Ok(link.clone())
        } else {
            Err("conversation_already_switched".into())
        };
    }
    let target = req.target;
    let marker = uuid::Uuid::new_v4().to_string();
    let (req, title, cwd, prompt) = tokio::task::spawn_blocking({
        let canonical = canonical.clone();
        let marker = marker.clone();
        move || {
            context(&req, &canonical, &links, &marker)
                .map(|(title, cwd, prompt)| (req, title, cwd, prompt))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut prepared = None;
    let started = sessions::start_handoff(target, &cwd, &prompt, |id| {
        let link = Link {
            from: req.source,
            to: Segment {
                provider: target,
                id: id.to_owned(),
            },
            source_id: canonical,
            title,
            marker: marker.clone(),
            started_at: chrono::Utc::now().timestamp(),
            pending: true,
        };
        insert(&dir, link.clone())?;
        prepared = Some(link);
        Ok(())
    })
    .await;
    settle(&dir, &marker, started, prepared)
}

fn settle(
    dir: &Path,
    marker: &str,
    started: Result<String, sessions::StartFailed>,
    prepared: Option<Link>,
) -> Result<Link, String> {
    match (started, prepared) {
        // The target never answered whether it took the summary: list() decides from
        // its transcript, and the source gets the conversation back if it did not.
        (Ok(id), Some(link))
            if link.to.provider == ProviderKind::Codex
                && sessions::owned::codex::unconfirmed(&id) =>
        {
            Ok(link)
        }
        (Ok(_), Some(mut link)) => {
            finish(dir, marker, true)?;
            link.pending = false;
            Ok(link)
        }
        (Err(error), Some(_)) if error.uncertain => {
            // An uncertain first prompt may still get a late acknowledgement. Leave
            // its bound id available; list() reconciles it without resubmission
            // once the target has had time to record the prompt.
            Err(error.message)
        }
        (Err(error), Some(_)) => {
            // The target refused the prompt: the source keeps the conversation.
            finish(dir, marker, false)?;
            Err(error.message)
        }
        (Err(error), None) => Err(error.message),
        _ => Err("conversation_target_missing".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::SessionEvents;

    fn event(kind: &'static str, text: &str) -> ChatEvent {
        ChatEvent {
            kind,
            text: text.into(),
            offset: 0,
            index: 0,
            file: String::new(),
            failed: false,
            timestamp: String::new(),
            tool: String::new(),
            tool_use_id: String::new(),
            web: None,
            truncated: false,
            message_id: None,
            step_index: None,
            turn_id: None,
            body_hash: None,
        }
    }

    fn handoff_to_c(requests: &[&str]) -> String {
        let b = Segment {
            provider: ProviderKind::Claude,
            id: "B".into(),
        };
        let link = Link {
            from: Segment {
                provider: ProviderKind::Codex,
                id: "A".into(),
            },
            to: b.clone(),
            title: String::new(),
            marker: "ab".into(),
            started_at: 0,
            pending: false,
            source_id: "A".into(),
        };
        let mut visited = Vec::new();
        let history = handoff_history(&b, &[link], |segment, before| {
            visited.push(segment.id.clone());
            let (events, next_before) = match (segment.id.as_str(), before) {
                ("B", None) => {
                    let mut events = vec![event("user", "[SeeAgents handoff ab] old seed")];
                    events.extend(requests.iter().map(|text| event("user", text)));
                    events.push(event("assistant", "Parser tests passed"));
                    (events, None)
                }
                ("A", None) => (vec![event("user", "Do not change the API")], Some(10)),
                ("A", Some(10)) => (vec![event("user", "Fix the parser")], None),
                _ => panic!("unexpected history read"),
            };
            Some(SessionEvents {
                provider: slug(segment.provider),
                session_id: segment.id.clone(),
                events,
                has_older: next_before.is_some(),
                next_before,
            })
        });
        assert_eq!(visited, ["B", "A", "A"]);
        brief(&history, "project", "bc").unwrap()
    }

    fn prepared(dir: &Path) -> Link {
        let link = Link {
            from: Segment {
                provider: ProviderKind::Claude,
                id: "source".into(),
            },
            to: Segment {
                provider: ProviderKind::Codex,
                id: "target".into(),
            },
            title: String::new(),
            marker: "m1".into(),
            started_at: 0,
            pending: true,
            source_id: "source".into(),
        };
        insert(dir, link.clone()).unwrap();
        link
    }

    fn failed(uncertain: bool) -> Result<String, sessions::StartFailed> {
        Err(sessions::StartFailed {
            message: "turn refused".into(),
            uncertain,
            stopped: false,
        })
    }

    #[test]
    fn refused_first_prompt_releases_the_source_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let link = prepared(dir.path());
        let result = settle(dir.path(), "m1", failed(false), Some(link));
        assert_eq!(result.unwrap_err(), "turn refused");
        assert!(load(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn unanswered_first_prompt_stays_prepared_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let link = prepared(dir.path());
        assert!(settle(dir.path(), "m1", failed(true), Some(link)).is_err());
        let links = load(dir.path()).unwrap();
        assert_eq!(links.len(), 1);
        assert!(links[0].pending);
    }

    fn page(events: Vec<ChatEvent>, next_before: Option<u64>) -> Option<SessionEvents> {
        Some(SessionEvents {
            provider: "codex",
            session_id: "target".into(),
            events,
            has_older: next_before.is_some(),
            next_before,
        })
    }

    #[test]
    fn recovery_needs_the_recorded_handoff_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let link = prepared(dir.path());
        // An opened but empty target (its first turn/start was refused).
        assert!(!evidence(&link, |_| None));
        assert!(!evidence(&link, |_| page(vec![], None)));
        // Another chat's prompt is not this handoff.
        assert!(!evidence(&link, |_| page(
            vec![event("user", "[SeeAgents handoff other] brief")],
            None
        )));
        // The prompt may be pages behind the target's later work.
        assert!(evidence(&link, |before| match before {
            None => page(vec![event("assistant", "working")], Some(5)),
            Some(5) => page(
                vec![event("user", "[SeeAgents handoff m1]\nContinue")],
                None
            ),
            _ => panic!("unexpected page"),
        }));
        // However far behind.
        assert!(evidence(&link, |before| match before.unwrap_or(40) {
            1 => page(
                vec![event("user", "[SeeAgents handoff m1]\nContinue")],
                None
            ),
            n => page(vec![event("assistant", "working")], Some(n - 1)),
        }));
    }

    #[test]
    fn continuation_keeps_original_goal_constraints_and_progress() {
        let prompt = handoff_to_c(&["계속해"]);
        assert!(prompt.contains("Fix the parser"));
        assert!(prompt.contains("Do not change the API"));
        assert!(prompt.contains("Parser tests passed"));
        assert!(!prompt.contains("old seed"));
    }

    #[test]
    fn new_request_remains_current_with_a_full_history() {
        let goal = "Now implement CSV export for the reports page";
        let prompt = handoff_to_c(
            &["continue"; 6]
                .into_iter()
                .chain([goal])
                .collect::<Vec<_>>(),
        );
        assert_eq!(prompt.matches("User: ").count(), 6);
        assert!(prompt.contains("Fix the parser"));
        assert!(prompt.contains("Do not change the API"));
        assert_eq!(
            prompt
                .lines()
                .filter_map(|line| line.strip_prefix("User: "))
                .next_back(),
            Some(goal)
        );
    }
}
