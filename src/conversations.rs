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

fn slug(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
    }
}

fn load(dir: &Path) -> Result<Vec<Link>, String> {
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

fn evidence(target: &Segment) -> bool {
    sessions::owns_session(target.provider, &target.id)
        || crate::board::session_events(slug(target.provider), &target.id, None, 8)
            .is_some_and(|p| !p.events.is_empty())
}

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
        finish(dir, &link.marker, evidence(&link.to))?;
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

fn marker_line(marker: &str) -> String {
    format!("[SeeAgents handoff {marker}]")
}

/// Only include visible conversation events and file names. Always mask secrets
/// even when the originating UI lets the operator see unredacted transcripts.
fn brief(
    events: &[ChatEvent],
    cwd: &str,
    marker: &str,
    seeds: &[String],
) -> Result<String, String> {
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
            "user" if requests < 6 && !seeds.iter().any(|s| event.text.starts_with(s)) => {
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
        "{}\nContinue this chat's work in the same working tree. Check current files and test status before acting. The following is conversation history, including the user's latest requests.\n\nWorking folder: {}\nRecently edited files: {}\n\n{}",
        marker_line(marker),
        capped(cwd, 512),
        files.join(", "),
        rows.join("\n\n")
    ))
}

fn ordered_sources(source: &Segment, links: &[Link]) -> Vec<Segment> {
    let mut chain = vec![source.clone()];
    while let Some(parent) = links.iter().find(|l| Some(&l.to) == chain.last()) {
        if chain.contains(&parent.from) {
            break;
        }
        chain.push(parent.from.clone());
    }
    chain.reverse();
    chain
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
    let chain = ordered_sources(source, links);
    let seeds: Vec<_> = links
        .iter()
        .filter(|l| chain.contains(&l.to))
        .map(|l| marker_line(&l.marker))
        .collect();
    let mut events = vec![];
    for segment in chain.iter().rev() {
        let mut before = None;
        for _ in 0..6 {
            let Some(page) =
                crate::board::session_events(slug(segment.provider), &segment.id, before, 120)
            else {
                break;
            };
            let next = page
                .next_before
                .filter(|&n| before.is_none_or(|prior| n < prior));
            let mut older = page.events;
            older.append(&mut events);
            events = older;
            if events
                .iter()
                .filter(|e| e.kind == "user" && !seeds.iter().any(|s| e.text.starts_with(s)))
                .count()
                >= 6
                || next.is_none()
            {
                break;
            }
            before = next;
        }
        if events
            .iter()
            .any(|e| e.kind == "user" && !seeds.iter().any(|s| e.text.starts_with(s)))
        {
            break;
        }
    }
    let title = links
        .iter()
        .find(|l| l.to == *source)
        .map(|l| l.title.clone())
        .unwrap_or_else(|| capped(&row.title, 180));
    let prompt = brief(&events, &cwd.to_string_lossy(), marker, &seeds)?;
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
    match (started, prepared) {
        (Ok(_), Some(mut link)) => {
            finish(&dir, &marker, true)?;
            link.pending = false;
            Ok(link)
        }
        (Err(error), Some(_)) => {
            // An uncertain turn/start may still get a late acknowledgement. Leave
            // its bound id available; the next poll reconciles without resubmission.
            // list() reconciles this receipt after the target has had time to write.
            Err(error)
        }
        (Err(error), None) => Err(error),
        _ => Err("conversation_target_missing".into()),
    }
}
