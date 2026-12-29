//! A chat's stable identity is its first provider/session pair. Switching appends
//! a named provider session; provider transcripts stay in their original stores.
use crate::board::{
    status::{Status, Writer},
    transcript::ChatEvent,
};
use crate::models::ProviderKind;
use crate::{checkpoint, sessions, store};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    /// `to` is a rewind or branch of the session `from` was switched to. Never in the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub branch: bool,
}

/// `session` started as a copy of the beginning of `of`, by a rewind or a branch.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Branch {
    session: Segment,
    of: Segment,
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

const LINKS: &str = "conversation-links.json";
/// A file of its own: an earlier version rewrites the links without what it does not know,
/// and allows one link from a session only.
const BRANCHES: &str = "conversation-branches.json";

fn read<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> Result<Vec<T>, String> {
    let raw = store::read_optional(&dir.join(name)).map_err(|e| e.to_string())?;
    raw.map(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .unwrap_or(Ok(vec![]))
}

fn write<T: Serialize>(dir: &Path, name: &str, rows: &[T]) -> Result<(), String> {
    let data = serde_json::to_vec(rows).map_err(|e| e.to_string())?;
    store::write_private(&dir.join(name), &data).map_err(|e| e.to_string())
}

/// The switches alone.
pub(crate) fn load(dir: &Path) -> Result<Vec<Link>, String> {
    read(dir, LINKS)
}

/// Without a readable file branches only lose their earlier part: the switches still count.
fn branches(dir: &Path) -> Vec<Branch> {
    read(dir, BRANCHES).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the branches of switched conversations are unreadable");
        vec![]
    })
}

/// The switches, and for every branch of a session a conversation was switched to the same
/// link into the branch: it starts with the same summary, after the same earlier part.
pub(crate) fn load_all(dir: &Path) -> Result<Vec<Link>, String> {
    let mut links = load(dir)?;
    let branches = branches(dir);
    let into = |s: &Segment| links.iter().find(|l| l.to == *s);
    let branched: Vec<_> = branches
        .iter()
        .filter(|b| into(&b.session).is_none())
        .filter_map(|b| {
            let mut of = &b.of;
            for _ in &branches {
                if into(of).is_some() {
                    break;
                }
                of = &branches.iter().find(|b| b.session == *of)?.of;
            }
            Some(Link {
                to: b.session.clone(),
                branch: true,
                ..into(of)?.clone()
            })
        })
        .collect();
    // First, so that a page still open from before the update goes by the switches.
    links.splice(0..0, branched);
    Ok(links)
}

/// Keep that the session `id` is a branch of `of` (or `alias`, its id on the board), when
/// that one goes on from an earlier part.
pub(crate) fn branched(
    dir: &Path,
    of: &Segment,
    alias: Option<&str>,
    id: &str,
) -> Result<(), String> {
    let _lock = WRITE.lock().map_err(|_| "conversation index unavailable")?;
    let links = load(dir)?;
    let mut branches: Vec<Branch> = read(dir, BRANCHES)?;
    let provider = of.provider;
    let segment = |id: &str| Segment {
        provider,
        id: id.to_owned(),
    };
    let known =
        |s: &Segment| links.iter().any(|l| l.to == *s) || branches.iter().any(|b| b.session == *s);
    let of = [Some(of.id.as_str()), alias].into_iter().flatten();
    let session = segment(id);
    let Some(of) = of.map(segment).find(known) else {
        return Ok(());
    };
    if of == session || known(&session) {
        return Ok(());
    }
    branches.push(Branch { session, of });
    write(dir, BRANCHES, &branches)
}

fn edit(
    dir: &Path,
    change: impl FnOnce(&mut Vec<Link>) -> Result<(), String>,
) -> Result<(), String> {
    let _lock = WRITE.lock().map_err(|_| "conversation index unavailable")?;
    let mut links = load(dir)?;
    change(&mut links)?;
    write(dir, LINKS, &links)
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

/// The session `gone` is in the trash or its log was cleaned up: the part before it goes
/// on with the part after it or with a branch of it, or is the end of the conversation again.
pub(crate) fn release(dir: &Path, gone: &Segment) -> Result<(), String> {
    let _lock = WRITE.lock().map_err(|_| "conversation index unavailable")?;
    let mut links = load(dir)?;
    let mut branches = branches(dir);
    let none = branches.is_empty();
    let continued = links.iter().any(|l| l.from == *gone);
    // Whose branches the other branches of `gone` are from now on.
    let mut heir = None;
    if let Some(at) = links.iter().position(|l| l.to == *gone) {
        if continued {
            let before = links.remove(at);
            for after in links.iter_mut().filter(|l| l.from == *gone) {
                after.from = before.from.clone();
                after.source_id = before.source_id.clone();
                heir = Some(after.to.clone());
            }
        } else if let Some(first) = branches.iter().position(|b| b.of == *gone) {
            links[at].to = branches.remove(first).session;
            heir = Some(links[at].to.clone());
        } else {
            links.remove(at);
        }
        write(dir, LINKS, &links)?;
    } else if !continued && let Some(own) = branches.iter().position(|b| b.session == *gone) {
        heir = Some(branches.remove(own).of);
    }
    let Some(heir) = heir.filter(|_| !none) else {
        return Ok(());
    };
    for branch in branches.iter_mut().filter(|b| b.of == *gone) {
        branch.of = heir.clone();
    }
    write(dir, BRANCHES, &branches)
}

/// How often a part whose log is not found is looked for in every session folder.
const LOOK_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 600 });

/// The log of a part that was taken over long ago is certainly gone, as after the CLI's
/// own clean-up. A folder that cannot be reached now says nothing.
fn cleaned_up(link: &Link) -> bool {
    static LOOKED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    if link.pending || chrono::Utc::now().timestamp() - link.started_at < UNCONFIRMED_SECS {
        return false;
    }
    {
        let mut looked = LOOKED.lock().unwrap_or_else(|e| e.into_inner());
        let looked = looked.get_or_insert_default();
        if looked
            .get(&link.to.id)
            .is_some_and(|at| at.elapsed() < LOOK_AGAIN)
        {
            return false;
        }
        looked.insert(link.to.id.clone(), Instant::now());
    }
    let (provider, id) = (slug(link.to.provider), &link.to.id);
    !sessions::owns_session(link.to.provider, id)
        && crate::board::transcript_path(provider, id).is_none()
        && crate::board::session_gone(provider, id)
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
/// the continuation prompt during recovery. A part that is certainly gone is left out.
pub fn list(dir: &Path) -> Result<Vec<Link>, String> {
    for link in load(dir)?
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
    }
    for link in load_all(dir)?.iter().filter(|l| cleaned_up(l)) {
        release(dir, &link.to)?;
    }
    load_all(dir)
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

/// How every marker line starts, also one that was cut short.
pub(crate) const MARKER: &str = "[SeeAgents handoff ";

pub(crate) fn marker_line(marker: &str) -> String {
    format!("{MARKER}{marker}]")
}

/// The marker of the summary a switched conversation starts with, and what follows it.
pub(crate) fn handed_over(text: &str) -> Option<(&str, &str)> {
    let (marker, rest) = text.trim_start().strip_prefix(MARKER)?.split_once(']')?;
    marker
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        .then(|| (marker, rest.trim_start()))
}

/// The title of the conversation, kept with the link whose summary has this marker.
pub(crate) fn kept_title(marker: &str) -> Option<String> {
    title_where(|l| l.marker == marker)
}

/// The same by the session it goes on in, before that wrote the summary down.
pub(crate) fn title_of(provider: &str, id: &str) -> Option<String> {
    title_where(|l| slug(l.to.provider) == provider && l.to.id == id)
}

/// The same for every session of a provider a conversation goes on in, by id.
pub(crate) fn kept_titles(provider: &str) -> HashMap<String, String> {
    all_links()
        .into_iter()
        .filter(|l| slug(l.to.provider) == provider)
        .filter_map(|l| Some((l.to.id.clone(), title_in(&l)?)))
        .collect()
}

fn title_where(which: impl Fn(&Link) -> bool) -> Option<String> {
    title_in(all_links().iter().find(|l| which(l))?)
}

fn all_links() -> Vec<Link> {
    sessions::owned::registry::data_dir()
        .and_then(|dir| load_all(&dir).ok())
        .unwrap_or_default()
}

pub(crate) fn title_in(link: &Link) -> Option<String> {
    Some(crate::board::format_title(&link.title)).filter(|t| !t.is_empty())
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

/// The first two requests of `segment` that lie before `oldest`, read from its beginning.
fn opening_requests(
    segment: &Segment,
    oldest: u64,
    read: &mut impl FnMut(&Segment, Option<u64>) -> Option<crate::board::SessionEvents>,
) -> Vec<ChatEvent> {
    // Pages are read backwards from a place in the file: from ever further in, until
    // there are two requests before it.
    let mut end = 64 * 1024;
    loop {
        let end_here = oldest.min(end);
        let mut found: Vec<ChatEvent> = Vec::new();
        let mut before = Some(end_here);
        while let Some(at) = before {
            let Some(page) = read(segment, Some(at)) else {
                break;
            };
            let mut users: Vec<_> = page
                .events
                .into_iter()
                .filter(|e| e.kind == "user" && !e.text.trim().is_empty())
                .collect();
            users.append(&mut found);
            users.truncate(2);
            found = users;
            before = page.next_before.filter(|&n| n < at);
        }
        if found.len() == 2 || end_here == oldest {
            return found;
        }
        end *= 8;
    }
}

fn handoff_history(
    source: &Segment,
    links: &[Link],
    mut read: impl FnMut(&Segment, Option<u64>) -> Option<crate::board::SessionEvents>,
) -> Vec<ChatEvent> {
    let chain = ordered_sources(source, links, usize::MAX);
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
                    || (!e.text.trim().is_empty() && (index == 0 || handed_over(&e.text).is_none()))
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
        if index == 0
            && let Some(oldest) = before
        {
            // A long conversation: the pages above did not reach its first requests.
            let early = opening_requests(segment, oldest, &mut read);
            root_requests += early.len();
            requests += early.len();
            events.splice(0..0, early);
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

/// The title a conversation goes by on the board, which knows the user's own names and the
/// kept title; the kept one alone while the board has only the name of the agent.
fn title_now(provider: &str, shown: &str, incoming: Option<&Link>) -> String {
    let nameless = shown.trim().is_empty() || shown == crate::board::agent_name(provider);
    match incoming.and_then(title_in).filter(|_| nameless) {
        Some(kept) => kept,
        None => capped(shown, 180),
    }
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
    let incoming = links.iter().find(|l| l.to == *source);
    let title = title_now(row.provider, &row.title, incoming);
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
    let links = load_all(&dir)?;
    if let Some(link) = links.iter().find(|l| !l.branch && l.from == req.source) {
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
            branch: false,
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
            plan: None,
            note: String::new(),
            mid_turn: false,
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
            branch: false,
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
                plan_marks: Vec::new(),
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
            branch: false,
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

    /// Switched again, it keeps the name it goes by now: the user's own, or the kept title,
    /// never one an agent made up.
    #[cfg(unix)]
    #[test]
    fn a_second_switch_takes_the_title_of_that_moment() {
        use ProviderKind::{Antigravity, Claude, Codex};
        use serde_json::json;
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let data = crate::store::default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        let _ = sessions::owned::registry::init(&data);
        let work = home.join("work");
        std::fs::create_dir(&work).unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        let log = |path: PathBuf, rows: &[serde_json::Value]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
            std::fs::write(path, text).unwrap();
        };
        let said = |id: &str| match id {
            // What such a log starts with does not lead to the link.
            "unread" | "agy" | "agy-renamed" => "Something else".to_owned(),
            _ => format!("[SeeAgents handoff m-{id}]\nold"),
        };
        for id in ["kept", "renamed", "unread"] {
            let event =
                |payload| json!({"type": "event_msg", "timestamp": now, "payload": payload});
            log(
                home.join(format!(
                    ".codex/sessions/2026/12/25/rollout-2026-12-25T10-00-00-{id}.jsonl"
                )),
                &[
                    json!({"type": "session_meta", "timestamp": now,
                        "payload": {"id": id, "cwd": work}}),
                    event(json!({"type": "user_message", "message": said(id)})),
                    event(json!({"type": "user_message", "message": "Go on"})),
                    event(json!({"type": "agent_message", "message": "Done"})),
                    event(json!({"type": "task_complete"})),
                ],
            );
        }
        log(
            home.join(".codex/session_index.jsonl"),
            &["kept", "renamed", "unread"].map(|id| json!({"id": id, "thread_name": "Made up"})),
        );
        let user = |text: String| {
            json!({"type": "user", "cwd": work, "sessionId": "cli", "timestamp": now,
                "message": {"role": "user", "content": text}})
        };
        log(
            home.join(".claude/projects/p/cli.jsonl"),
            &[
                user(said("cli")),
                user("Go on".into()),
                json!({"type": "assistant", "timestamp": now, "message": {"role": "assistant",
                    "stop_reason": "end_turn", "content": [{"type": "text", "text": "Done"}]}}),
                json!({"type": "ai-title", "aiTitle": "Made up"}),
                json!({"type": "custom-title", "customTitle": "CLI name"}),
            ],
        );
        for id in ["agy", "agy-renamed"] {
            log(
                home.join(format!(
                    ".gemini/antigravity-cli/brain/{id}/.system_generated/logs/transcript.jsonl"
                )),
                &[
                    json!({"type": "USER_INPUT", "source": "USER_EXPLICIT", "step_index": 0,
                        "created_at": now, "content": said(id)}),
                    json!({"type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE",
                        "step_index": 1, "created_at": now, "content": "Done"}),
                ],
            );
        }
        let db = home.join(".gemini/antigravity-cli/conversation_summaries.db");
        let db = rusqlite::Connection::open(db).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text, status text,
                 not_fully_idle numeric, killed numeric, workspace_uris text,
                 parent_conversation_id text, last_modified_time datetime);",
        )
        .unwrap();
        for id in ["agy", "agy-renamed"] {
            let folder = json!([format!("file://{}", work.display())]).to_string();
            db.execute(
                "INSERT INTO conversation_summaries
                     VALUES (?1, 'Made up', '', 0, 0, ?2, '', '2026-12-25 10:00:00+00:00')",
                [id, &folder],
            )
            .unwrap();
        }
        drop(db);
        crate::settings::set_current(
            serde_json::from_value(json!({"sessionMeta": {
                "codex:renamed": {"title": "New name"},
                "antigravity:agy-renamed": {"title": "New name"},
            }}))
            .unwrap(),
        );
        let expected = [
            (Codex, "kept", "Old title"),
            (Codex, "renamed", "New name"),
            (Codex, "unread", "Old title"),
            (Claude, "cli", "CLI name"),
            (Antigravity, "agy", "Old title"),
            (Antigravity, "agy-renamed", "New name"),
        ];
        let links: Vec<_> = expected
            .iter()
            .map(|(provider, id, _)| Link {
                from: Segment {
                    provider: *provider,
                    id: format!("{id}-before"),
                },
                to: Segment {
                    provider: *provider,
                    id: (*id).into(),
                },
                title: "Old title".into(),
                marker: format!("m-{id}"),
                started_at: 0,
                pending: false,
                source_id: format!("{id}-before"),
                branch: false,
            })
            .collect();
        write(&data, LINKS, &links).unwrap();
        let titles = expected.map(|(provider, id, _)| {
            let req = SwitchReq {
                source: Segment {
                    provider,
                    id: id.into(),
                },
                target: Claude,
            };
            let title = context(&req, id, &links, "next").map(|(title, ..)| title);
            (provider, id, title.unwrap_or_else(|e| e))
        });
        let titles = titles.each_ref().map(|(p, id, t)| (*p, *id, t.as_str()));
        assert_eq!(titles, expected);
        // Nothing but the name of the agent is known: no title either.
        assert_eq!(title_now("codex", "Codex", Some(&links[0])), "Old title");
        assert_eq!(title_now("codex", "Codex", None), "Codex");
    }

    /// A rewind or branch of B, to which A was switched, is a second way on from A.
    #[test]
    fn a_branch_of_a_switched_conversation_keeps_its_earlier_part() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let segment = |provider, id: &str| Segment {
            provider,
            id: id.into(),
        };
        let (a, b) = (
            segment(ProviderKind::Claude, "source"),
            segment(ProviderKind::Codex, "target"),
        );
        let codex = |id: &str| segment(ProviderKind::Codex, id);
        prepared(dir);
        finish(dir, "m1", true).unwrap();
        let file = std::fs::read(dir.join(LINKS)).unwrap();
        // The board may know the session by another id than its log.
        branched(dir, &codex("recorded"), Some("target"), "r1").unwrap();
        branched(dir, &codex("r1"), None, "r2").unwrap();
        // A session that was never switched to has no earlier part.
        branched(dir, &a, None, "own").unwrap();

        let sources = |of: &str| ordered_sources(&codex(of), &load_all(dir).unwrap(), 9);
        assert_eq!(sources("r1"), [a.clone(), codex("r1")]);
        assert_eq!(sources("r2"), [a.clone(), codex("r2")]);
        assert_eq!(sources("target"), [a.clone(), b.clone()]);
        // Earlier versions read and rewrite the links as they were.
        assert_eq!(std::fs::read(dir.join(LINKS)).unwrap(), file);
        assert!(!String::from_utf8(file).unwrap().contains("branch"));

        // Switched again, a branch hands on what was really said.
        let mut read = Vec::new();
        let history = handoff_history(&codex("r1"), &load_all(dir).unwrap(), |s, _| {
            read.push(s.id.clone());
            page(
                match s.id.as_str() {
                    "source" => vec![event("user", "Fix the parser")],
                    _ => vec![
                        event("user", "[SeeAgents handoff m1]\nold summary"),
                        event("user", "Go on"),
                    ],
                },
                None,
            )
        });
        assert_eq!(read, ["r1", "source"]);
        let said: Vec<_> = history.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(said, ["Fix the parser", "Go on"]);

        // With the session itself in the trash, its first branch goes on in its place.
        release(dir, &b).unwrap();
        assert_eq!(load(dir).unwrap()[0].to, codex("r1"));
        assert_eq!(sources("r2"), [a.clone(), codex("r2")]);
        let mut on = load(dir).unwrap()[0].clone();
        (on.from, on.to, on.marker) =
            (codex("r2"), segment(ProviderKind::Claude, "c"), "m2".into());
        on.source_id = "r2".into();
        insert(dir, on).unwrap();
        // A branch that was switched itself still leads to the first part.
        let c = segment(ProviderKind::Claude, "c");
        let links = load_all(dir).unwrap();
        assert_eq!(
            ordered_sources(&c, &links, 9),
            [a.clone(), codex("r2"), c.clone()]
        );
        release(dir, &c).unwrap();
        release(dir, &codex("r2")).unwrap();
        release(dir, &codex("r1")).unwrap();
        assert!(load_all(dir).unwrap().is_empty() && branches(dir).is_empty());
    }

    fn page(events: Vec<ChatEvent>, next_before: Option<u64>) -> Option<SessionEvents> {
        Some(SessionEvents {
            provider: "codex",
            session_id: "target".into(),
            events,
            has_older: next_before.is_some(),
            plan_marks: Vec::new(),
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
    fn a_long_conversation_still_hands_over_its_first_requests() {
        let source = Segment {
            provider: ProviderKind::Codex,
            id: "long".into(),
        };
        let rows: Vec<(u64, &str, String)> = (0..2000u64)
            .map(|n| match n {
                3 => (n * 1000, "user", "Fix the parser".to_owned()),
                9 => (n * 1000, "user", "Do not change the API".to_owned()),
                n if n > 1990 => (n * 1000, "user", format!("go on {n}")),
                n => (n * 1000, "tool", "ran".to_owned()),
            })
            .collect();
        let history = handoff_history(&source, &[], |_, before| {
            let end = rows.partition_point(|r| before.is_none_or(|b| r.0 < b));
            let start = end.saturating_sub(120);
            let events = rows[start..end]
                .iter()
                .map(|(offset, kind, text)| ChatEvent {
                    offset: *offset,
                    ..event(if *kind == "user" { "user" } else { "tool" }, text)
                })
                .collect();
            page(events, (start > 0).then(|| rows[start].0))
        });
        let requests: Vec<_> = history
            .iter()
            .filter(|e| e.kind == "user")
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(
            requests,
            [
                "Fix the parser",
                "Do not change the API",
                "go on 1996",
                "go on 1997",
                "go on 1998",
                "go on 1999"
            ]
        );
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
