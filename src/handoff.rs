//! Continuing on another account: a session stopped at a usage limit goes on in a new
//! session of the same agent, in the same folder, on the next account the advisor
//! recommends whose profile is signed in (`profiles`). The new session cannot read the
//! old transcript, so its first message carries a short summary: the latest requests
//! and the start of the last reply, with secrets masked.
//!
//! By hand from the limit banner, or by itself (`sessions.autoContinueOtherAccount`,
//! off by default) for sessions SeeAgents runs. Same provider only.
//! Follows Orca (stablyai/orca, MIT): src/main/native-chat/agent-session-wire/recovery/structured-agent-session-usage-limit-continue.ts

use crate::board::redact::redact_always;
use crate::board::transcript::ChatEvent;
use crate::models::{AccountRecord, BurnRecommendation, NewsSnapshot, ProviderKind};
use crate::profiles::{Continuation, VAULT_DISABLED};
use crate::provider_login;
use crate::store::Store;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// Below this many percent left an account is not picked.
const MIN_LEFT: f64 = 3.0;
const REQUESTS: usize = 3;
const REQUEST_CHARS: usize = 600;
const REPLY_CHARS: usize = 1500;

#[derive(Debug, Deserialize)]
pub struct HandoffReq {
    pub provider: ProviderKind,
    pub session_id: String,
    /// A ready account of the same provider; none: the advisor's next one.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HandoffResp {
    pub ok: bool,
    pub session_id: Option<String>,
    pub account_id: String,
    pub account_label: String,
    pub cwd: String,
}

/// Old session → the one that continues it (one handoff per session).
static DONE: LazyLock<tokio::sync::Mutex<BTreeMap<String, Continuation>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(BTreeMap::new()));

fn cut(text: &str, limit: usize) -> String {
    let t = redact_always(text);
    let t = t.trim();
    if t.chars().count() <= limit {
        return t.to_owned();
    }
    let mut s: String = t.chars().take(limit.saturating_sub(1)).collect();
    s.push('…');
    s
}

/// The first message of the continuing session.
pub fn summary_prompt(events: &[ChatEvent], cwd: &str) -> String {
    let mut requests: Vec<&str> = events
        .iter()
        .rev()
        .filter(|e| e.kind == "user" && !e.text.trim().is_empty())
        .take(REQUESTS)
        .map(|e| e.text.as_str())
        .collect();
    requests.reverse();
    let reply = events
        .iter()
        .rev()
        .find(|e| e.kind == "assistant" && !e.text.trim().is_empty())
        .map(|e| e.text.as_str());
    let mut out = String::from(
        "This continues a session that stopped at a usage limit on another account. \
         Its transcript is not available here, so here is a short summary of it.\n\n",
    );
    out.push_str(&format!("Folder: {}\n\n", redact_always(cwd)));
    if !requests.is_empty() {
        out.push_str("Latest requests (oldest first):\n");
        for r in requests {
            out.push_str(&format!(
                "- {}\n",
                cut(r, REQUEST_CHARS).replace('\n', "\n  ")
            ));
        }
        out.push('\n');
    }
    if let Some(r) = reply {
        out.push_str("Start of the last reply:\n");
        out.push_str(&cut(r, REPLY_CHARS));
        out.push_str("\n\n");
    }
    out.push_str(
        "Check the current state of the folder (git status, recent changes) and continue \
         the work from where it stopped. Ask if anything is unclear.",
    );
    out
}

/// The account the user picked, or every one that may be picked without asking. With an
/// account chosen in Account limits (`saved`) that is only this one, as a session on
/// another is refused, and none when its saved login has to be reconnected.
fn candidates(
    dash: crate::models::DashboardResponse,
    picked: Option<&str>,
    saved: Option<&str>,
) -> Vec<BurnRecommendation> {
    let refused = dash
        .accounts
        .iter()
        .any(|a| a.needs_reconnect && saved == Some(a.id.as_str()));
    dash.recommendations
        .into_iter()
        .filter(|r| match (picked, saved) {
            (Some(id), _) => id == r.account_id,
            (None, Some(id)) => id == r.account_id && !refused,
            (None, None) => true,
        })
        .collect()
}

/// A session of the chain that stopped at a limit: the login it ran on, and when it stopped.
struct Stop {
    ids: HashSet<String>,
    email: Option<String>,
    at: Option<DateTime<Utc>>,
}

impl Stop {
    /// `marker`: `offset:index:timestamp` of the last event (`Continuation::source_marker`).
    fn new(ids: HashSet<String>, email: Option<String>, marker: Option<&str>) -> Self {
        let at = marker
            .and_then(|m| m.splitn(3, ':').nth(2))
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc));
        Self { ids, email, at }
    }

    fn ran_on(&self, a: &AccountRecord) -> bool {
        self.ids.contains(&a.id)
            || matches!((&self.email, &a.email), (Some(x), Some(y)) if x.eq_ignore_ascii_case(y))
    }
}

/// Whether a successful check after `stopped` measured quota. The limit of one model
/// counts too, as a new session could stop at it again, but not for an account the user
/// `named`. Extra usage and the limit of other apps do not stop a session while the plan
/// has quota.
fn has_quota_since(a: &AccountRecord, stopped: Option<DateTime<Utc>>, named: bool) -> bool {
    let mut left = a
        .windows
        .iter()
        .filter(|w| !["claude-extra-usage", "seven_day_oauth_apps"].contains(&w.id.as_str()))
        .filter(|w| !named || crate::advisor::primary_window(w))
        .filter_map(|w| w.remaining_percent)
        .peekable();
    matches!((a.last_synced_at, stopped), (Some(checked), Some(at)) if checked > at)
        && left.peek().is_some()
        && left.all(|x| x >= MIN_LEFT)
}

/// The accounts that hit a limit in this chain, until a newer check says otherwise. That
/// of the session being continued (the first of `stops`) always, unless the user `named`
/// the account to use: this is about another account.
fn exhausted(stops: &[Stop], accounts: &[AccountRecord], named: bool) -> HashSet<String> {
    accounts
        .iter()
        .filter(|a| {
            stops
                .iter()
                .enumerate()
                .any(|(i, s)| s.ran_on(a) && (i == 0 && !named || !has_quota_since(a, s.at, named)))
        })
        .map(|a| a.id.clone())
        .collect()
}

/// The account to continue on: the advisor's order, ready profiles only, not one that
/// hit the limit (`exhausted`), and not itself out of quota.
pub fn pick(
    recs: &[BurnRecommendation],
    provider: ProviderKind,
    states: &BTreeMap<String, &str>,
    exclude_ids: &HashSet<String>,
) -> Result<String, &'static str> {
    let low = |v: Option<f64>| v.is_some_and(|x| x < MIN_LEFT);
    let mut ranked: Vec<&BurnRecommendation> = recs.iter().collect();
    ranked.sort_by_key(|r| r.rank);
    let mut reason = "no_ready_account";
    for r in ranked
        .into_iter()
        .filter(|r| r.provider == provider)
        .filter(|r| !exclude_ids.contains(&r.account_id))
        .filter(|r| !low(r.session_remaining) && !low(r.weekly_remaining))
    {
        match states.get(&r.account_id).copied() {
            Some("ready") => return Ok(r.account_id.clone()),
            Some(VAULT_DISABLED) => reason = VAULT_DISABLED,
            _ => {}
        }
    }
    Err(reason)
}

/// Identify the original login only from metadata bound to the session.
fn current_login(
    provider: ProviderKind,
    session: &str,
) -> Result<(HashSet<String>, Option<String>), String> {
    let (id, email) = crate::profiles::session_login(provider, session)?;
    Ok((id.into_iter().collect(), email))
}

/// How the last event of a transcript is noted (`Continuation::source_marker`).
fn marker_of(e: &ChatEvent) -> String {
    format!("{}:{}:{}", e.offset, e.index, e.timestamp)
}

/// Whether the session can still be opened.
fn exists(provider: ProviderKind, id: &str) -> bool {
    crate::sessions::owns_session(provider, id)
        || crate::board::transcript_path(provider_name(provider), id).is_some()
}

/// Whether the work of `session` went on in another session, which is still there, and
/// nothing happened in this one since.
pub async fn continued(provider: ProviderKind, session: &str) -> bool {
    if !crate::profiles::supported(provider) {
        return false;
    }
    // Also waits for a handoff that is under way.
    let known = DONE.lock().await.get(session).cloned();
    let id = session.to_owned();
    tokio::task::spawn_blocking(move || {
        let link = known.or_else(|| crate::profiles::continuations().ok()?.remove(&id));
        link.is_some_and(|link| {
            let page = crate::board::session_events(provider_name(provider), &id, None, 200);
            let last = page.as_ref().and_then(|p| p.events.last());
            went_on(&link, last, |next| exists(provider, next))
        })
    })
    .await
    .unwrap_or(false)
}

/// `last`: the last event of the continued session now.
fn went_on(link: &Continuation, last: Option<&ChatEvent>, exists: impl Fn(&str) -> bool) -> bool {
    link.source_marker.is_some() && last.map(marker_of) == link.source_marker && exists(&link.next)
}

/// The work went on elsewhere: what the limit banner scheduled for `session` is not sent.
async fn withdraw_scheduled(provider: ProviderKind, session: String) {
    let withdrawn =
        tokio::task::spawn_blocking(move || crate::schedules::withdraw_limit(provider, &session));
    if let Ok(Err(error)) = withdrawn.await {
        // Refused at its time (`continued`).
        tracing::warn!(%error, "could not withdraw the scheduled continuation");
    }
}

/// The model, effort and speed chosen for a session (`meta`, its entry in `sessionMeta`)
/// that a new one of the provider can use on `account`: not a model whose own limit is
/// used up there.
fn carried(
    meta: Option<&serde_json::Value>,
    offered: &crate::sessions::ProviderModels,
    account: &AccountRecord,
) -> [Option<String>; 3] {
    let chosen = |name: &str| {
        let value = meta?.get(name)?.as_str()?.trim();
        (!value.is_empty()).then(|| value.to_owned())
    };
    let used_up = |model: &str| {
        // A limit names the family: "Opus Weekly" also counts `claude-opus-5-5`.
        let model = model.strip_prefix("claude-").unwrap_or(model);
        let model = model.split(['-', '[']).next().unwrap_or(model);
        account.windows.iter().any(|w| {
            !crate::advisor::primary_window(w)
                && w.label.to_ascii_lowercase().contains(model)
                && w.remaining_percent.is_some_and(|left| left < MIN_LEFT)
        })
    };
    [
        chosen("model").filter(|m| offered.models.iter().any(|x| x.id == *m) && !used_up(m)),
        chosen("effort").filter(|e| offered.efforts.contains(e)),
        chosen("fast").filter(|f| offered.fast.iter().any(|x| x.id == *f)),
    ]
}

/// `keep` saves the model, effort and speed of the new session.
pub async fn handoff(
    store: &Store,
    req: HandoffReq,
    keep: &crate::schedules::Keep,
) -> Result<HandoffResp, String> {
    if !crate::profiles::supported(req.provider) {
        return Err(format!(
            "{} sessions cannot continue on another account yet",
            req.provider.display_name()
        ));
    }
    let key = req.session_id.clone();
    // Serialize manual and automatic handoffs, including launch.
    let mut done = DONE.lock().await;
    let provider = req.provider;
    let (provider_s, id) = (provider_name(provider), req.session_id.clone());
    let (events, cwd, marker) = tokio::task::spawn_blocking(move || {
        if crate::sessions::owns_session(provider, &id)
            && !crate::sessions::owned::owned_idle(provider, &id)
        {
            return Err("The session is still running");
        }
        let board = crate::board::build_board(true);
        let _limit = board
            .groups
            .failed
            .iter()
            .find(|s| s.provider == provider_s && s.id == id)
            .and_then(|s| s.limit.as_ref())
            .ok_or("The session is not stopped at a usage limit")?;
        let cwd = crate::board::session_owner(provider_s, &id)
            .cwd
            .ok_or("The session's folder is not known")?;
        let page = crate::board::session_events(provider_s, &id, None, 200)
            .ok_or("The session transcript is not available")?;
        let marker = page
            .events
            .last()
            .map(marker_of)
            .ok_or("The session transcript is not available")?;
        let mut cursor = page.next_before;
        let mut events = page.events;
        for _ in 0..9 {
            if events
                .iter()
                .filter(|e| e.kind == "user" && !e.text.trim().is_empty())
                .count()
                >= REQUESTS
            {
                break;
            }
            let Some(before) = cursor else { break };
            let Some(mut older) = crate::board::session_events(provider_s, &id, Some(before), 200)
            else {
                break;
            };
            cursor = older.next_before.filter(|n| *n < before);
            older.events.append(&mut events);
            events = older.events;
        }
        if !events
            .iter()
            .any(|e| e.kind == "user" && !e.text.trim().is_empty())
        {
            return Err("No recent user request found in the transcript");
        }
        Ok((events, cwd, marker))
    })
    .await
    .map_err(|e| e.to_string())??;
    let links = tokio::task::spawn_blocking(crate::profiles::continuations)
        .await
        .map_err(|e| e.to_string())??;
    for (source, link) in links {
        done.entry(source).or_insert(link);
    }
    let persisted = store.snapshot().await;
    if let Some(link) = done.get(&key)
        && link.source_marker.as_deref() == Some(marker.as_str())
    {
        if req.account.as_ref().is_some_and(|a| a != &link.account) {
            return Err("This limit was already handed off to another account".into());
        }
        check_account(store, req.provider, Some(&link.account)).await?;
        let next = link.next.clone();
        let still_exists = tokio::task::spawn_blocking(move || exists(provider, &next))
            .await
            .map_err(|e| e.to_string())?;
        if still_exists {
            withdraw_scheduled(provider, key).await;
            return Ok(HandoffResp {
                ok: true,
                session_id: Some(link.next.clone()),
                account_id: link.account.clone(),
                account_label: persisted
                    .accounts
                    .iter()
                    .find(|a| a.id == link.account)
                    .map(|a| a.label.clone())
                    .unwrap_or_else(|| link.account.clone()),
                cwd: link.cwd.clone(),
            });
        }
    }
    let accounts = persisted.accounts.clone();
    let (provider, session) = (req.provider, req.session_id.clone());
    let (states, (exclude_ids, exclude_email)) = tokio::task::spawn_blocking({
        let accounts = accounts.clone();
        let registered = persisted.account_profiles.clone();
        move || {
            let enabled: Vec<_> = accounts.iter().filter(|a| a.enabled).cloned().collect();
            let states = crate::profiles::views(&enabled, &registered)
                .into_iter()
                .map(|p| (p.account_id, p.state))
                .collect();
            Ok::<_, String>((states, current_login(provider, &session)?))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if exclude_ids.is_empty() && exclude_email.is_none() && req.account.is_none() {
        return Err(
            "The original login cannot be identified. Choose the destination account manually."
                .into(),
        );
    }
    // Do not bounce between exhausted accounts in a continuation chain.
    let mut stops = vec![Stop::new(exclude_ids, exclude_email.clone(), Some(&marker))];
    let mut ancestor = key.clone();
    let mut visited = HashSet::new();
    while visited.insert(ancestor.clone()) {
        let Some((parent, link)) = done.iter().find(|(_, link)| link.next == ancestor) else {
            break;
        };
        let (provider, parent_id) = (req.provider, parent.clone());
        let (ran_on, _) = tokio::task::spawn_blocking(move || current_login(provider, &parent_id))
            .await
            .map_err(|e| e.to_string())??;
        let stopped = link.source_marker.as_deref();
        stops.push(Stop::new(ran_on, link.source_email.clone(), stopped));
        ancestor = parent.clone();
    }
    let dash = crate::advisor::build_dashboard(&persisted, NewsSnapshot::default(), "en");
    let saved = provider_login::saved_login_of(provider_login::Run::Session, req.provider);
    let account_id = pick(
        &candidates(dash, req.account.as_deref(), saved.as_deref()),
        req.provider,
        &states,
        &exhausted(&stops, &accounts, req.account.is_some()),
    )?;
    let account = accounts
        .iter()
        .find(|a| a.id == account_id && a.provider == req.provider)
        .ok_or("Unknown account")?;
    check_account(store, req.provider, Some(&account_id)).await?;

    let session = crate::sessions::owned::key(provider, &key);
    let offered = tokio::task::spawn_blocking(crate::sessions::offered_claude_models)
        .await
        .map_err(|e| e.to_string())?;
    let settings = crate::settings::current();
    let meta = settings.extra.get("sessionMeta");
    let [model, effort, fast] = carried(meta.and_then(|m| m.get(&session)), &offered, account);
    let prompt = summary_prompt(&events, &cwd);
    let mut permission = crate::sessions::permission_state(provider, &key)?.picks;
    permission
        .entry("mode".to_owned())
        .or_insert_with(|| "plan".to_owned());
    let started = crate::sessions::start_new_session(crate::sessions::StartNewSessionReq {
        provider: req.provider,
        cwd: Some(cwd.clone()),
        prompt,
        model: model.clone(),
        effort: effort.clone(),
        fast: fast.clone(),
        worktree: None,
        worktree_base: None,
        permission: Some(permission),
        account: Some(account.id.clone()),
    })
    .await?;
    withdraw_scheduled(provider, key.clone()).await;
    if let Some(next) = started.session_id.as_ref() {
        crate::schedules::keep_choice(keep, provider, next, [&model, &effort, &fast]);
        let link = Continuation {
            next: next.clone(),
            account: account.id.clone(),
            source_email: exclude_email,
            source_marker: Some(marker),
            cwd: started.cwd.clone(),
        };
        let (source, record) = (key.clone(), link.clone());
        if let Err(e) = tokio::task::spawn_blocking(move || {
            crate::profiles::record_continuation(&source, record)
        })
        .await
        .map_err(|e| e.to_string())?
        {
            tracing::warn!(error = %e, "could not persist account continuation");
        }
        done.insert(key, link);
    }
    Ok(HandoffResp {
        ok: true,
        session_id: started.session_id,
        account_id: account.id.clone(),
        account_label: account.label.clone(),
        cwd: started.cwd,
    })
}

fn provider_name(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    }
}

// A successful handoff has no deadline. Failures can retry after a cooldown.
type Attempts = BTreeMap<String, (String, Option<Instant>)>;

/// Sessions SeeAgents runs that newly stopped at a limit, from a board JSON.
fn newly_limited(
    board: &serde_json::Value,
    attempts: &mut Attempts,
    now: Instant,
    was_owned: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current = HashSet::new();
    let Some(failed) = board.pointer("/groups/failed").and_then(|v| v.as_array()) else {
        return out;
    };
    for s in failed {
        let limited = s.get("limit").is_some_and(|l| !l.is_null());
        let managed = s.get("managed").and_then(|v| v.as_bool()) == Some(true);
        let provider = s.get("provider").and_then(|v| v.as_str());
        let Some(id) = s.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        if !limited || provider != Some("claude") || (!managed && !was_owned(id)) {
            continue;
        }
        let marker = s.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
        if current.insert(id.to_owned())
            && !attempts.get(id).is_some_and(|(last, retry)| {
                last == marker && retry.is_none_or(|until| now < until)
            })
        {
            out.push((id.to_owned(), marker.to_owned()));
        }
    }
    attempts.retain(|id, _| current.contains(id));
    out
}

/// With `sessions.autoContinueOtherAccount` on, continue owned sessions that stop at
/// a limit on the next ready account, once per failure. Old transcripts without
/// an owned registry record from this run are left to the user.
pub fn spawn_watcher(
    store: Arc<Store>,
    keep: crate::schedules::Keep,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempts = Attempts::new();
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let Some(body) = crate::server::cached_board().await else {
                continue;
            };
            let Ok(board) = serde_json::from_slice::<serde_json::Value>(&body) else {
                continue;
            };
            if !crate::settings::current()
                .sessions
                .auto_continue_other_account
            {
                continue;
            }
            let fresh = newly_limited(&board, &mut attempts, Instant::now(), |id| {
                crate::sessions::owned::registry::get(&format!("claude:{id}")).is_some()
            });
            for (id, marker) in fresh {
                let req = HandoffReq {
                    provider: ProviderKind::Claude,
                    session_id: id.clone(),
                    account: None,
                };
                match handoff(&store, req, &keep).await {
                    Ok(r) => {
                        attempts.insert(id.clone(), (marker, None));
                        tracing::info!(session = %id, next = ?r.session_id, "continued on another account")
                    }
                    Err(e) => {
                        attempts.insert(
                            id.clone(),
                            (marker, Some(Instant::now() + Duration::from_secs(60))),
                        );
                        tracing::warn!(session = %id, error = %e, "could not continue on another account")
                    }
                }
            }
        }
    })
}

// ---- API helpers (thin handlers in `server`) ----

/// `GET /api/profiles`: every account's profile, accounts the dashboard shows only.
pub async fn profile_views(store: &Store) -> Vec<crate::profiles::ProfileView> {
    let snapshot = store.snapshot().await;
    tokio::task::spawn_blocking(move || {
        crate::profiles::views(&snapshot.accounts, &snapshot.account_profiles)
    })
    .await
    .unwrap_or_default()
}

async fn account(store: &Store, id: &str) -> Result<AccountRecord, String> {
    store
        .snapshot()
        .await
        .accounts
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| "Unknown account".to_owned())
}

/// `POST /api/profiles/{id}`: make (or refresh) the profile and say how to sign in.
pub async fn create_profile(
    store: &Store,
    id: &str,
) -> Result<crate::profiles::ProfileView, String> {
    let acc = account(store, id).await?;
    let view = tokio::task::spawn_blocking(move || crate::profiles::create(&acc))
        .await
        .map_err(|e| e.to_string())??;
    store
        .set_account_profile(id, crate::profiles::folder_name(id))
        .await?;
    Ok(view)
}

/// A new session may run on `account` only when its profile is signed in to it.
pub async fn check_account(
    store: &Store,
    provider: ProviderKind,
    id: Option<&str>,
) -> Result<(), String> {
    let Some(id) = id.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let acc = account(store, id).await?;
    if acc.provider != provider {
        return Err("That account is for another agent".into());
    }
    let registered = store.snapshot().await.account_profiles;
    tokio::task::spawn_blocking(move || crate::profiles::ready_dir(&acc, &registered).map(|_| ()))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &'static str, text: &str) -> ChatEvent {
        ChatEvent {
            offset: 0,
            index: 0,
            kind,
            text: text.into(),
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

    fn rec(rank: usize, id: &str, email: &str, left: Option<f64>) -> BurnRecommendation {
        BurnRecommendation {
            rank,
            account_id: id.into(),
            provider: ProviderKind::Claude,
            provider_name: "Claude".into(),
            label: id.into(),
            email: Some(email.into()),
            tier_label: String::new(),
            native_app_note: String::new(),
            task_tags: vec![],
            score: 0.0,
            urgency: "low".into(),
            headline: String::new(),
            action_tip: String::new(),
            reasons: vec![],
            session_remaining: left,
            weekly_remaining: Some(50.0),
            remaining_weekly_tokens: None,
            total_available_tokens: None,
            remaining_weekly_value_usd: None,
            total_available_value_usd: None,
            banked_count: 0,
            earliest_banked_expiry_hours: None,
            renewal_days_left: None,
        }
    }

    #[test]
    fn summary_has_the_latest_requests_and_reply_without_secrets() {
        let long = "y".repeat(5000);
        let events = vec![
            ev("user", "obsolete-request-marker"),
            ev("assistant", "old reply"),
            ev("user", "second"),
            ev(
                "user",
                "use key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA please",
            ),
            ev("command", "ls"),
            ev("user", "fourth"),
            ev("assistant", &long),
        ];
        let p = summary_prompt(&events, "/work/app");
        assert!(
            !p.contains("obsolete-request-marker"),
            "only the last three requests"
        );
        assert!(p.contains("second") && p.contains("fourth"));
        assert!(!p.contains("sk-ant-api03-AAAA"), "secrets are masked: {p}");
        assert!(p.contains("/work/app"));
        assert!(p.chars().count() < 4000);
        assert!(!p.contains("old reply"));
    }

    #[test]
    fn picks_the_best_ready_account_that_is_not_the_one_that_ran_out() {
        let recs = vec![
            rec(1, "a", "me@x.com", Some(80.0)),
            rec(2, "b", "b@x.com", Some(1.0)),
            rec(3, "c", "c@x.com", Some(40.0)),
            rec(4, "d", "d@x.com", None),
        ];
        let mut ready = BTreeMap::from(["a", "b", "c", "d"].map(|id| (id.to_owned(), "ready")));
        let none = HashSet::new();
        // `a` hit the limit, `b` is empty → `c`.
        let hit = HashSet::from(["a".to_owned()]);
        assert_eq!(
            pick(&recs, ProviderKind::Claude, &ready, &hit).unwrap(),
            "c"
        );
        let both = HashSet::from(["a".to_owned(), "c".to_owned()]);
        assert_eq!(
            pick(&recs, ProviderKind::Claude, &ready, &both).unwrap(),
            "d"
        );
        ready.insert("c".into(), VAULT_DISABLED);
        let choose =
            |states: &BTreeMap<String, &str>| pick(&recs, ProviderKind::Claude, states, &hit);
        assert_eq!(choose(&ready).unwrap(), "d");
        ready.remove("d");
        assert_eq!(choose(&ready), Err(VAULT_DISABLED));
        ready.remove("c");
        assert_eq!(choose(&ready), Err("no_ready_account"));
        assert_eq!(
            pick(&recs, ProviderKind::Codex, &ready, &none),
            Err("no_ready_account")
        );
    }

    #[test]
    fn an_account_that_hit_a_limit_is_back_once_a_newer_check_measures_quota() {
        // S1 stopped on x at 10:00; S2, which continued it on y, at 15:10.
        let marker = |time: &str| format!("120:0:2026-12-25T{time}:00.000Z");
        let ids = |id: &str| HashSet::from([id.to_owned()]);
        let stops = [
            Stop::new(ids("y"), None, Some(&marker("15:10"))),
            Stop::new(ids("x"), None, Some(&marker("10:00"))),
        ];
        let account = |id: &str, checked: &str, windows: &[(&str, f64)]| -> AccountRecord {
            let windows = windows.iter().map(
                |(id, left)| serde_json::json!({"id": id, "label": id, "remaining_percent": left}),
            );
            serde_json::from_value(serde_json::json!({
                "id": id, "email": format!("{id}@x.org"), "provider": "claude",
                "source": "o_auth", "label": id, "enabled": true,
                "last_synced_at": format!("2026-12-25T{checked}:00Z"),
                "windows": windows.collect::<Vec<_>>(),
            }))
            .unwrap()
        };
        let left = |five, week| [("five_hour", five), ("seven_day", week)];
        let excluded = |stops: &[Stop], a: &AccountRecord, named: bool| {
            exhausted(stops, std::slice::from_ref(a), named).contains(&a.id)
        };
        let out = |stops: &[Stop], a: &AccountRecord| excluded(stops, a, false);
        let named_out = |stops: &[Stop], a: &AccountRecord| excluded(stops, a, true);
        // Its 5 hours are over. The reading of y is from before it stopped.
        assert!(!out(&stops, &account("x", "15:05", &left(100.0, 60.0))));
        assert!(out(&stops, &account("y", "15:05", &left(4.0, 60.0))));
        assert!(named_out(&stops, &account("y", "15:05", &left(4.0, 60.0))));
        assert!(!out(&stops, &account("other", "09:00", &left(4.0, 60.0))));
        // The session being continued goes to another account, unless the user names its own.
        let back = account("y", "20:15", &left(100.0, 40.0));
        assert!(out(&stops, &back));
        assert!(!named_out(&stops, &back));
        // Nothing newer says that the quota is back.
        for x in [
            account("x", "09:59", &left(100.0, 60.0)),
            account("x", "10:00", &left(100.0, 60.0)),
            account("x", "10:05", &left(2.0, 60.0)),
            account("x", "10:05", &left(100.0, 2.0)),
            account("x", "10:05", &[]),
        ] {
            assert!(out(&stops, &x), "{:?} {:?}", x.last_synced_at, x.windows);
            assert!(
                named_out(&stops, &x),
                "{:?} {:?}",
                x.last_synced_at,
                x.windows
            );
        }
        // The used up limit of one model does not keep the user from naming the account.
        for model in ["seven_day_opus", "seven_day_sonnet", "claude-limit-0"] {
            let windows = [("five_hour", 100.0), ("seven_day", 60.0), (model, 0.0)];
            let x = account("x", "15:05", &windows);
            assert!(out(&stops, &x), "{model}");
            assert!(!named_out(&stops, &x), "{model}");
            let y = account("y", "20:15", &windows);
            assert!(!named_out(&stops, &y), "{model}");
            // Alone it says nothing about the plan.
            assert!(named_out(&stops, &account("x", "15:05", &[(model, 60.0)])));
        }
        // Used up extra usage is no limit while the plan has quota.
        let extra = [("seven_day", 60.0), ("claude-extra-usage", 0.0)];
        assert!(!out(&stops, &account("x", "15:05", &extra)));
        assert!(!named_out(&stops, &account("x", "15:05", &extra)));
        // Back on x, which then stopped again: the later stop counts.
        let again = [
            Stop::new(ids("x"), None, Some(&marker("15:30"))),
            Stop::new(ids("x"), None, Some(&marker("10:00"))),
        ];
        let x = account("x", "15:05", &left(100.0, 60.0));
        assert!(out(&again, &x) && named_out(&again, &x));
        // Also when x stopped both earlier in the chain and last.
        let x = account("x", "20:15", &left(100.0, 60.0));
        assert!(out(&again, &x) && !named_out(&again, &x));

        // Known by email, or stopped at an unknown time.
        let x = account("x", "15:05", &left(100.0, 60.0));
        for (marker, excluded) in [
            (Some(marker("10:00")), false),
            (Some(marker("15:10")), true),
            (Some("120:0:".to_owned()), true),
            (None, true),
        ] {
            let by_id = Stop::new(ids("x"), None, marker.as_deref());
            let by_email = Stop::new(HashSet::new(), Some("X@x.org".into()), marker.as_deref());
            for stop in [by_id, by_email] {
                assert_eq!(
                    named_out(std::slice::from_ref(&stop), &x),
                    excluded,
                    "{marker:?}"
                );
                assert!(out(std::slice::from_ref(&stop), &x), "{marker:?}");
                let last = Stop::new(ids("y"), None, None);
                assert_eq!(out(&[last, stop], &x), excluded, "{marker:?}");
            }
        }
    }

    #[test]
    fn a_continuation_carries_the_choices_the_account_can_use() {
        let account = |label: &str, left: f64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": "a", "provider": "claude", "source": "o_auth", "label": "a", "enabled": true,
                "windows": [
                    {"id": "seven_day", "label": "Weekly (7d)", "remaining_percent": 60.0},
                    {"id": "seven_day_opus", "label": label, "remaining_percent": left}
                ],
            }))
            .unwrap()
        };
        let mut offered = crate::sessions::claude_models();
        offered.models[0].id = "claude-opus-5-5".into();
        let take = |meta: serde_json::Value, account: &AccountRecord| {
            carried(Some(&meta), &offered, account).map(|v| v.unwrap_or_default())
        };
        let chosen = serde_json::json!({"model": "opus", "effort": "high", "fast": "fast"});
        let free = account("Opus Weekly", 40.0);
        assert_eq!(take(chosen.clone(), &free), ["opus", "high", "fast"]);
        // Its own limit is used up there; that of another model does not matter.
        let spent = account("Opus Weekly", 1.0);
        assert_eq!(take(chosen.clone(), &spent), ["", "high", "fast"]);
        let older = serde_json::json!({"model": "claude-opus-5-5"});
        assert_eq!(take(older.clone(), &free), ["claude-opus-5-5", "", ""]);
        assert_eq!(take(older, &spent), ["", "", ""]);
        let other = account("Sonnet Weekly", 1.0);
        assert_eq!(take(chosen, &other), ["opus", "high", "fast"]);
        // Defaults and what Claude does not have.
        let odd = serde_json::json!({"model": "", "effort": "huge", "fast": "priority"});
        assert_eq!(take(odd, &free), ["", "", ""]);
        assert_eq!(carried(None, &offered, &free), [None, None, None]);
    }

    #[test]
    fn a_session_counts_as_continued_until_something_happens_in_it() {
        let stopped = ev("assistant", "limit");
        let mut link = Continuation {
            next: "next".into(),
            account: "a".into(),
            source_email: None,
            source_marker: Some(marker_of(&stopped)),
            cwd: "/work".into(),
        };
        assert!(went_on(&link, Some(&stopped), |next| next == "next"));
        // The new session is gone.
        assert!(!went_on(&link, Some(&stopped), |_| false));
        // The user went on here after all: a limit it stops at now is another one.
        let later = ChatEvent {
            offset: 900,
            ..ev("assistant", "limit again")
        };
        assert!(!went_on(&link, Some(&later), |_| true));
        // Written by a version that did not note where the session stopped.
        link.source_marker = None;
        assert!(!went_on(&link, Some(&stopped), |_| true));
        assert!(!went_on(&link, None, |_| true));
    }

    #[test]
    fn the_account_chosen_in_account_limits_is_the_only_automatic_candidate() {
        let mut store = crate::models::PersistedStore::default();
        for (id, left, needs_reconnect) in [
            ("refused", 95.0, true),
            ("works", 40.0, false),
            ("spent", 1.0, false),
        ] {
            store.accounts.push(
                serde_json::from_value(serde_json::json!({
                    "id": id, "provider": "claude", "source": "o_auth", "label": id,
                    "enabled": true, "needs_reconnect": needs_reconnect,
                    "windows": [{"id": "w", "label": "Weekly", "remaining_percent": left}]
                }))
                .unwrap(),
            );
        }
        let ids = |picked, saved| {
            let dash = crate::advisor::build_dashboard(&store, NewsSnapshot::default(), "en");
            assert_eq!(dash.recommendations.len(), 2, "its quota is still current");
            let found = candidates(dash, picked, saved);
            found.into_iter().map(|r| r.account_id).collect::<Vec<_>>()
        };
        // None chosen: each profile has a login of its own.
        assert_eq!(ids(None, None), ["refused", "works"]);
        // A session on any other account would be refused.
        assert_eq!(ids(None, Some("works")), ["works"]);
        assert!(ids(None, Some("refused")).is_empty());
        // The user's own pick is left as it is.
        assert_eq!(ids(Some("refused"), Some("refused")), ["refused"]);
        assert_eq!(ids(Some("works"), Some("refused")), ["works"]);

        let ready = ["refused", "works", "spent"].map(|id| (id.to_owned(), "ready"));
        let ready = BTreeMap::from(ready);
        let next = |saved, hit: &str| {
            let dash = crate::advisor::build_dashboard(&store, NewsSnapshot::default(), "en");
            let found = candidates(dash, None, Some(saved));
            let hit = HashSet::from([hit.to_owned()]);
            pick(&found, ProviderKind::Claude, &ready, &hit)
        };
        assert_eq!(next("works", "spent").as_deref(), Ok("works"));
        for (saved, hit) in [("refused", "works"), ("spent", "works"), ("works", "works")] {
            assert_eq!(next(saved, hit), Err("no_ready_account"), "{saved} {hit}");
        }
    }

    #[test]
    fn the_watcher_sees_each_owned_limited_claude_session_once() {
        let board = serde_json::json!({"groups": {"failed": [
            {"id": "s1", "provider": "claude", "cwd": "/a", "managed": true, "limit": {"reset_at": null}},
            {"id": "s2", "provider": "claude", "cwd": "/a", "managed": false, "limit": {"reset_at": null}},
            {"id": "s3", "provider": "codex", "cwd": "/a", "managed": true, "limit": {"reset_at": null}},
            {"id": "s4", "provider": "claude", "cwd": "/a", "managed": true}
        ]}});
        let mut seen = Attempts::new();
        let now = Instant::now();
        assert_eq!(
            newly_limited(&board, &mut seen, now, |_| false),
            vec![("s1".to_string(), String::new())]
        );
        seen.insert(
            "s1".into(),
            (String::new(), Some(now + Duration::from_secs(60))),
        );
        assert!(newly_limited(&board, &mut seen, now, |_| false).is_empty());
        assert_eq!(
            newly_limited(&board, &mut seen, now + Duration::from_secs(60), |_| false).len(),
            1
        );
        seen.insert("s1".into(), (String::new(), None));
        assert!(newly_limited(&board, &mut seen, now, |_| false).is_empty());
        let no_failures = serde_json::json!({"groups": {"failed": []}});
        assert!(newly_limited(&no_failures, &mut seen, now, |_| false).is_empty());
        assert_eq!(newly_limited(&board, &mut seen, now, |_| false).len(), 1);
    }
}
