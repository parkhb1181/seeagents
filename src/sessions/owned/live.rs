//! What an owned session is doing right now, before its transcript file has it: the
//! last message SeeAgents sent and the reply text streaming in. The pane draws the
//! conversation from the transcript, which is only written (and re-read) in steps;
//! this feed lets it show the sent message and the reply as they happen.
//!
//! One `watch` channel per session key (`provider:id`): writers replace the snapshot,
//! the SSE route (`GET /api/sessions/{provider}/{id}/live`) sends the newest one.

use super::key;
use crate::board::redact;
use crate::models::ProviderKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserMsg {
    pub text: String,
    /// Unix milliseconds.
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    /// Original checkpoint time in Unix milliseconds, present only on journal replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovered_at: Option<i64>,
    /// Unique to this watch channel, including after eviction or a server restart.
    pub generation: uuid::Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<&'static str>,
    #[serde(skip)]
    claude_message: Option<String>,
    #[serde(skip)]
    ignore_claude_block: bool,
    /// Recently replaced, provider-addressable messages (not local ACP counters).
    #[serde(skip)]
    retired_segments: VecDeque<String>,
    /// Bumped on every change.
    pub version: u64,
    /// A turn is running.
    pub running: bool,
    /// Claude can report this even before we receive the approval request.
    #[serde(skip)]
    requires_action: bool,
    /// Present only while no new provider progress has been observed for a minute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_health: Option<TurnHealth>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub running_tools: Vec<RunningTool>,
    /// The step list of the turn (Codex): its record does not always hold it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<crate::board::plan::Step>>,
    #[serde(skip)]
    progress: Option<(Instant, i64)>,
    #[serde(skip)]
    next_probe: Option<Instant>,
    /// The last message SeeAgents sent to this session.
    pub user: Option<UserMsg>,
    /// The reply message streaming now (or the last one, with `done`).
    pub text: String,
    /// The turn that produced `text` has ended.
    pub done: bool,
    /// The provider finished a message or reported idle; the file may now have
    /// its final record even while the turn controller awaits an acknowledgement.
    pub awaiting_record: bool,
    /// The provider supplied the complete text of this message, even if its turn continues.
    #[serde(skip)]
    pub(crate) message_complete: bool,
    /// Counts the reply messages: a new one replaces `text`.
    pub segment: u64,
    /// Approvals and questions this session waits on, answered in SeeAgents.
    pub approvals: Vec<crate::approvals::Approval>,
    /// The conversation is being summarised (compacted) now.
    pub compacting: bool,
    /// The last summary SeeAgents saw finish.
    pub compacted: Option<Compacted>,
    /// What the agent thinks the user may say next; gone once a message is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// Claude's background tasks (a build, a dev server) running in its process now.
    #[serde(skip_serializing_if = "no_tasks")]
    pub background_tasks: usize,
    /// Which provider message `text` belongs to (Codex item, Antigravity step).
    #[serde(rename = "message_id", skip_serializing_if = "local_segment")]
    seg_id: Option<String>,
    #[serde(skip)]
    sent_generation: u64,
    #[serde(skip)]
    compact_generation: Option<u64>,
    #[serde(skip)]
    quiet_since: Option<std::time::Instant>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TurnHealth {
    pub last_progress_at: i64,
    pub provider_active: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunningTool {
    pub item_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_seconds: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum ToolUpdate {
    Start(String),
    Message(String),
    Elapsed(u64),
    End,
}

fn tool_line(text: &str, limit: usize) -> String {
    redact::summary(
        &text.replace(['\n', '\t', '\u{2028}', '\u{2029}'], " "),
        limit,
    )
}

/// A longer one is not a short next step to offer above the message box.
const MAX_SUGGESTION: usize = 500;

const SILENCE: Duration = Duration::from_secs(60);
const RECHECK: Duration = Duration::from_secs(120);

impl Snapshot {
    fn observed(&mut self) {
        self.turn_health = None;
        self.next_probe = None;
        self.progress = self
            .running
            .then(|| (Instant::now(), chrono::Utc::now().timestamp_millis()));
    }

    fn check_silence(&mut self, now: Instant) -> bool {
        let Some((seen, last_progress_at)) = self.progress else {
            return false;
        };
        if !self.running
            || !self.approvals.is_empty()
            || now.duration_since(seen) < SILENCE
            || self.next_probe.is_some_and(|next| now < next)
        {
            return false;
        }
        self.next_probe = Some(now + RECHECK);
        if self.turn_health.is_none() {
            self.turn_health = Some(TurnHealth {
                last_progress_at,
                provider_active: false,
            });
            self.version += 1;
        }
        true
    }
}

/// Tool or reasoning activity without reply text. Avoid waking stream consumers
/// for each token, unless it clears an outstanding health notice.
pub(super) fn progress(provider: ProviderKind, id: &str) {
    let Ok(map) = LIVE.lock() else { return };
    if let Some(tx) = map.get(&key(provider, id)) {
        tx.send_if_modified(|s| {
            if !s.running {
                return false;
            }
            let notify = s.turn_health.is_some();
            s.observed();
            s.version += u64::from(notify);
            notify
        });
    }
}

pub(crate) async fn monitor_turns() {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        probe_quiet(Instant::now(), |_| true).await;
    }
}

/// Whether the provider said that a turn without news for long is still going on.
pub(super) fn provider_active(provider: ProviderKind, id: &str) -> bool {
    LIVE.lock().is_ok_and(|map| {
        map.get(&key(provider, id)).is_some_and(|tx| {
            let health = &tx.borrow().turn_health;
            health.as_ref().is_some_and(|h| h.provider_active)
        })
    })
}

/// Ask about every turn that has been quiet for long at `now`.
pub(super) async fn probe_quiet(now: Instant, only: impl Fn(&str) -> bool) {
    use futures_util::stream::{self, StreamExt};
    {
        let probes = {
            let Ok(map) = LIVE.lock() else { return };
            let mut probes = Vec::new();
            for (k, tx) in map.iter().filter(|(k, _)| only(k)) {
                tx.send_if_modified(|s| {
                    let version = s.version;
                    if s.check_silence(now)
                        && let Some(thread) = k.strip_prefix("codex:")
                    {
                        probes.push((
                            thread.to_owned(),
                            s.turn_id.clone(),
                            s.generation,
                            s.progress,
                        ));
                    }
                    s.version != version
                });
            }
            probes
        };
        stream::iter(probes)
            .for_each_concurrent(4, |(id, turn, generation, progress)| async move {
                let active = super::codex::check_quiet_turn(&id, turn.as_deref()).await;
                let Ok(map) = LIVE.lock() else { return };
                if let Some(tx) = map.get(&key(ProviderKind::Codex, &id)) {
                    tx.send_if_modified(|s| {
                        if s.generation != generation || s.progress != progress {
                            return false;
                        }
                        let Some(health) = &mut s.turn_health else {
                            return false;
                        };
                        if health.provider_active == active {
                            return false;
                        }
                        health.provider_active = active;
                        s.version += 1;
                        true
                    });
                }
            })
            .await;
    }
}

/// Only reply content is recoverable. Approvals, running state and process controls
/// belong to the live process and must never be replayed after it exits.
#[derive(Serialize, Deserialize)]
pub(crate) struct SavedReply {
    generation: uuid::Uuid,
    version: u64,
    segment: u64,
    turn_id: Option<String>,
    message_id: Option<String>,
    user: Option<UserMsg>,
    text: String,
    completed: bool,
    #[serde(default)]
    message_complete: bool,
}

impl From<&Snapshot> for SavedReply {
    fn from(s: &Snapshot) -> Self {
        Self {
            generation: s.generation,
            version: s.version,
            segment: s.segment,
            turn_id: s.turn_id.clone(),
            message_id: s.seg_id.clone(),
            user: s.user.clone(),
            text: s.text.clone(),
            completed: s.done && s.end_reason == Some("completed"),
            message_complete: s.message_complete,
        }
    }
}

impl From<SavedReply> for Snapshot {
    fn from(r: SavedReply) -> Self {
        Self {
            generation: r.generation,
            version: r.version,
            segment: r.segment,
            turn_id: r.turn_id,
            seg_id: r.message_id,
            user: r.user,
            text: r.text,
            message_complete: r.message_complete,
            done: true,
            end_reason: Some(if r.completed {
                "completed"
            } else {
                "interrupted"
            }),
            ..Self::default()
        }
    }
}

// ACP can omit messageId; those local segment boundaries have no file identifier.
fn no_tasks(tasks: &usize) -> bool {
    *tasks == 0
}

fn local_segment(id: &Option<String>) -> bool {
    id.as_ref().is_none_or(|s| s.starts_with("local-acp:"))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Compacted {
    /// Unix milliseconds.
    pub at: i64,
    /// SeeAgents started it on its own (idle), not the user.
    pub auto: bool,
    /// Context tokens before and after, when the agent says.
    pub before: Option<u64>,
    pub after: Option<u64>,
}

/// One live change read from an agent's output.
#[derive(Debug, PartialEq)]
pub enum Ev {
    /// A new reply message begins (Claude text block): `text` starts over.
    Segment(Option<u64>),
    ClaudeMessage(String),
    Turn(String),
    Tool {
        turn: Option<String>,
        id: String,
        update: ToolUpdate,
    },
    Plan {
        turn: Option<String>,
        steps: Vec<crate::board::plan::Step>,
    },
    Interrupted,
    CheckRecord,
    /// More text of the message `seg` (`None`: the current one).
    Append {
        seg: Option<String>,
        text: String,
    },
    /// The whole text so far of message `seg`.
    Replace {
        seg: Option<String>,
        text: String,
    },
    /// An authoritative provider message (the complete item can repair missed deltas).
    FinalText {
        seg: Option<String>,
        text: String,
    },
    /// The turn ended.
    End,
    /// A turn runs, maybe one the agent started on its own (a background task woke it).
    Running,
    RequiresAction,
    /// A predicted next message (Claude `--prompt-suggestions`), after the turn's result.
    Suggest(String),
    /// The agent began to summarise the conversation (Codex, asked to or on its own).
    Compacting,
    /// The conversation was summarised.
    Compacted {
        before: Option<u64>,
        after: Option<u64>,
    },
}

impl Snapshot {
    pub(crate) fn checkpoint_expired(&self) -> bool {
        self.quiet_since
            .is_some_and(|at| at.elapsed() >= KEEP_QUIET)
    }

    pub(super) fn apply(&mut self, ev: Ev) {
        match ev {
            Ev::Segment(index) => {
                // Claude writes each content block as its own record (and its own
                // `assistant` frame), so a text block is block 0 of its record even
                // when it is block 1 of the API message (after thinking). Name the
                // segment as the transcript and `FinalText` do, or the live copy never
                // matches its record and the reply shows twice.
                let id = self
                    .claude_message
                    .as_ref()
                    .zip(index)
                    .map(|(m, _)| format!("{m}:0"));
                self.ignore_claude_block = self.stale_segment(&id);
                if !self.ignore_claude_block {
                    self.new_segment(id);
                }
            }
            Ev::ClaudeMessage(id) => self.claude_message = Some(id),
            Ev::Turn(id) => {
                if self.done || self.turn_id.as_ref().is_some_and(|turn| turn != &id) {
                    self.running_tools.clear();
                    self.new_segment(None);
                }
                if self.turn_id.as_ref() != Some(&id) {
                    self.plan = None;
                }
                self.turn_id = Some(id);
                self.running = true;
            }
            Ev::Tool { turn, id, update } => {
                if !self.running || turn != self.turn_id || id.is_empty() {
                    return;
                }
                let active = self.running_tools.iter_mut().find(|t| t.item_id == id);
                match (update, active) {
                    (ToolUpdate::Start(name), None) => self.running_tools.push(RunningTool {
                        item_id: id,
                        name,
                        message: None,
                        elapsed_seconds: None,
                    }),
                    (ToolUpdate::Message(text), Some(tool)) => {
                        if !text.is_empty() {
                            tool.message = Some(text);
                        }
                    }
                    (ToolUpdate::Elapsed(seconds), Some(tool)) => {
                        tool.elapsed_seconds = Some(seconds)
                    }
                    (ToolUpdate::End, Some(_)) => self.running_tools.retain(|t| t.item_id != id),
                    _ => return,
                }
            }
            Ev::Plan { turn, steps } => {
                if turn.is_some() && self.turn_id.is_some() && turn != self.turn_id {
                    return;
                }
                self.plan = Some(steps);
            }
            Ev::Append { seg, text } => {
                if self.stale_segment(&seg) || (seg.is_none() && self.ignore_claude_block) {
                    return;
                }
                self.enter(seg);
                self.text.push_str(&text);
            }
            Ev::Replace { seg, text } => {
                if self.stale_segment(&seg) {
                    return;
                }
                self.enter(seg);
                self.text = text;
            }
            Ev::Suggest(text) => self.suggestion = Some(text),
            Ev::CheckRecord => self.awaiting_record = true,
            Ev::FinalText { seg, text } => {
                // A final frame may repair its own completed message, but never
                // resurrect a message replaced by a later segment or prompt.
                if self.retired(&seg) {
                    return;
                }
                if !self.done {
                    self.enter(seg);
                    self.text = text;
                } else if seg.is_none() || seg == self.seg_id {
                    self.text = text;
                } else {
                    return;
                }
                self.message_complete = true;
                self.awaiting_record = true;
            }
            Ev::End | Ev::Interrupted => {
                self.running_tools.clear();
                self.requires_action = false;
                self.end_reason = Some(
                    if ev == Ev::Interrupted || self.end_reason == Some("interrupted") {
                        "interrupted"
                    } else {
                        "completed"
                    },
                );
                self.running = false;
                self.done = true;
                self.compacting = false;
            }
            Ev::Running | Ev::RequiresAction => {
                self.requires_action = ev == Ev::RequiresAction;
                if !self.running {
                    self.new_segment(None);
                    self.running = true;
                }
            }
            Ev::Compacting => {
                // Asked for by us: `compacting` noted it, and who asked.
                if self.running && !self.compacting {
                    self.compacting = true;
                    self.compacted = Some(Compacted::default());
                }
            }
            Ev::Compacted { before, after } => {
                let auto = self.compacted.as_ref().is_some_and(|c| c.at == 0 && c.auto);
                self.compacting = false;
                self.compacted = Some(Compacted {
                    at: chrono::Utc::now().timestamp_millis(),
                    auto,
                    before,
                    after,
                });
            }
        }
        self.version += 1;
        self.observed();
    }

    /// Text arrives: the turn runs, and a different message starts its own segment.
    fn enter(&mut self, seg: Option<String>) {
        self.awaiting_record = false;
        self.message_complete = false;
        if self.done || (seg.is_some() && seg != self.seg_id) {
            self.new_segment(seg);
        }
        self.running = true;
        self.done = false;
    }

    fn retired(&self, seg: &Option<String>) -> bool {
        !local_segment(seg)
            && seg
                .as_ref()
                .is_some_and(|id| self.retired_segments.contains(id))
    }

    fn stale_segment(&self, seg: &Option<String>) -> bool {
        self.retired(seg) || (self.done && !local_segment(seg) && *seg == self.seg_id)
    }

    fn new_segment(&mut self, seg: Option<String>) {
        if seg != self.seg_id
            && !local_segment(&self.seg_id)
            && let Some(id) = self.seg_id.take()
        {
            if self.retired_segments.len() >= 128 {
                self.retired_segments.pop_front();
            }
            self.retired_segments.push_back(id);
        }
        self.suggestion = None;
        self.ignore_claude_block = false;
        self.awaiting_record = false;
        self.message_complete = false;
        self.end_reason = None;
        self.text.clear();
        self.segment += 1;
        self.seg_id = seg;
        self.done = false;
    }

    /// ACP dispatches one prompt at a time. Unlike a steer/queued send, the
    /// actual RPC start is a hard reply boundary, even if the session stayed busy.
    fn begin_prompt(&mut self, prompt: &str, at: i64, rpc: u64) {
        self.forget_summary();
        self.sent_generation += 1;
        self.user = Some(UserMsg {
            text: prompt.to_owned(),
            at,
        });
        self.new_segment(None);
        // RPC IDs restart when a process is opened again. Give each dispatch
        // a unique identity even when the watch channel survives a reload.
        self.turn_id = Some(format!("acp:{rpc}:{}", uuid::Uuid::new_v4()));
        self.running = true;
        self.version += 1;
    }

    /// The conversation goes on: its last summary is no news any more. One still running
    /// keeps who asked for it.
    fn forget_summary(&mut self) {
        if !self.compacting {
            self.compacted = None;
        }
    }

    fn sent(&mut self, prompt: &str, at: i64) {
        self.forget_summary();
        self.suggestion = None;
        self.sent_generation += 1;
        self.user = Some(UserMsg {
            text: prompt.to_owned(),
            at,
        });
        // A message queued behind a running turn leaves the streaming reply alone.
        if !self.running {
            self.new_segment(None);
            self.turn_id = None;
            self.claude_message = None;
        }
        self.running = true;
        self.version += 1;
    }
}

const KEEP_QUIET: std::time::Duration = std::time::Duration::from_secs(3600);
const MAX_QUIET: usize = 256;

static LIVE: LazyLock<Mutex<HashMap<String, watch::Sender<Snapshot>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn waiting(key: &str) -> bool {
    LIVE.lock().is_ok_and(|map| {
        map.get(key).is_some_and(|tx| {
            let s = tx.borrow();
            s.requires_action
                || s.approvals
                    .iter()
                    .any(|a| a.tool != "request_user_input_async")
        })
    })
}

fn new_channel() -> watch::Sender<Snapshot> {
    watch::channel(Snapshot {
        generation: uuid::Uuid::new_v4(),
        quiet_since: Some(std::time::Instant::now()),
        ..Snapshot::default()
    })
    .0
}

fn with(provider: ProviderKind, id: &str, f: impl FnOnce(&mut Snapshot)) {
    let Ok(mut map) = LIVE.lock() else { return };
    let tx = map.entry(key(provider, id)).or_insert_with(new_channel);
    tx.send_if_modified(|s| {
        let version = s.version;
        f(s);
        if s.version == version {
            return false;
        }
        s.quiet_since = (!s.running && s.approvals.is_empty()).then(std::time::Instant::now);
        true
    });
}

/// What the session now waits on (`approvals::open_owned` and friends). `k`: `provider:id`.
/// The list is read again under this lock: two changes reported at once must not
/// leave the older list in the snapshot (an ask Claude waits on would vanish).
pub fn set_approvals(k: &str, list: Vec<crate::approvals::Approval>) {
    let Ok(mut map) = LIVE.lock() else { return };
    let list = match k.split_once(':') {
        Some((provider, id)) => crate::approvals::owned_for(provider, id),
        None => list,
    };
    if list.is_empty() && !map.contains_key(k) {
        return;
    }
    let tx = map.entry(k.to_owned()).or_insert_with(new_channel);
    tx.send_modify(|s| {
        if s.approvals != list {
            s.observed();
        }
        s.approvals = list;
        s.quiet_since = (!s.running && s.approvals.is_empty()).then(std::time::Instant::now);
        s.version += 1;
    });
}

/// SeeAgents asked the session to summarise itself (`auto`: on its own, idle).
pub fn compacting(provider: ProviderKind, id: &str, auto: bool) {
    with(provider, id, |s| {
        s.compact_generation = Some(s.sent_generation);
        s.compacting = true;
        s.running = true;
        s.observed();
        s.done = false;
        // Remembers who asked until the summary arrives (`at` 0 = still pending).
        s.compacted = Some(Compacted {
            at: 0,
            auto,
            before: None,
            after: None,
        });
        s.version += 1;
    });
}

/// SeeAgents wrote `prompt` to the session.
pub fn sent(provider: ProviderKind, id: &str, prompt: &str) {
    sent_at(provider, id, prompt, chrono::Utc::now().timestamp_millis());
}

/// `prompt`, already shown, goes out as a turn of its own: the one it was meant to join has
/// ended, and the view with it. Without this nobody would check on the new turn.
pub(super) fn still_sending(provider: ProviderKind, id: &str, prompt: &str) {
    with(provider, id, |s| {
        if !s.running {
            s.sent(prompt, chrono::Utc::now().timestamp_millis());
            s.observed();
        }
    });
}

pub(super) fn sent_at(provider: ProviderKind, id: &str, prompt: &str, at: i64) {
    with(provider, id, |s| {
        super::compact::forget(&key(provider, id));
        let was_running = s.running;
        s.sent(prompt, at);
        if !was_running {
            s.observed();
        }
    });
}

pub(super) fn begin_prompt(provider: ProviderKind, id: &str, prompt: &str, at: i64, rpc: u64) {
    with(provider, id, |s| {
        super::compact::forget(&key(provider, id));
        s.begin_prompt(prompt, at, rpc);
        s.observed();
    });
}

pub fn apply(provider: ProviderKind, id: &str, ev: Ev) {
    with(provider, id, |s| {
        if matches!(ev, Ev::Compacted { .. })
            && s.compact_generation
                .take()
                .is_none_or(|g| g == s.sent_generation)
        {
            super::compact::mark(&key(provider, id));
        }
        s.apply(ev);
    });
}

/// `tasks` background tasks run in the session's process.
pub(super) fn background(provider: ProviderKind, id: &str, tasks: usize) {
    let known = |map: &HashMap<_, _>| map.contains_key(&key(provider, id));
    // Nobody looks at the session and there is nothing to tell.
    if tasks == 0 && !LIVE.lock().is_ok_and(|map| known(&map)) {
        return;
    }
    with(provider, id, |s| {
        if s.background_tasks != tasks {
            s.background_tasks = tasks;
            s.version += 1;
        }
    });
}

/// The process holding the session ended: nothing runs in it any more.
pub fn ended(provider: ProviderKind, id: &str) {
    with(provider, id, |s| {
        if s.running {
            s.apply(Ev::Interrupted);
        }
    });
}

/// Latest terminal outcome, without opening a subscription or cloning reply text.
pub(crate) fn end_reason(provider: ProviderKind, id: &str) -> Option<&'static str> {
    let channels = LIVE.lock().ok()?;
    let snap = channels.get(&key(provider, id))?.borrow();
    snap.end_reason.filter(|_| snap.done)
}

/// The session's snapshots, starting with the current one (empty when nothing was
/// seen yet, so a pane can wait on a session before its first message).
pub fn subscribe(provider: ProviderKind, id: &str) -> watch::Receiver<Snapshot> {
    let mut map = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let k = key(provider, id);
    map.entry(k).or_insert_with(new_channel).subscribe()
}

pub(super) fn sweep() {
    let mut map = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    prune(&mut map, std::time::Instant::now());
}

fn prune(map: &mut HashMap<String, watch::Sender<Snapshot>>, now: std::time::Instant) {
    let mut quiet = Vec::new();
    map.retain(|k, tx| {
        if tx.receiver_count() == 0
            && let Some(at) = tx.borrow().quiet_since
        {
            if now.saturating_duration_since(at) >= KEEP_QUIET {
                return false;
            }
            quiet.push((at, k.clone()));
        }
        true
    });
    if quiet.len() > MAX_QUIET {
        quiet.sort_unstable();
        for (_, k) in quiet.drain(..quiet.len() - MAX_QUIET) {
            map.remove(&k);
        }
    }
}

// ---- reading the agents' output (pure) ----

/// Claude `stream-json` with `--include-partial-messages`. Only root frames count:
/// a subagent's output (`parent_tool_use_id`) is not the reply. Turns start and end
/// with `session_state_changed` (`CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS`); a `result`
/// alone does not end one (a message sent mid-turn folds into it, and a background
/// task can wake Claude after it), so `stream` decides that when the state is missing.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-turn-opening.ts,
/// src/main/claude/structured/turns/claude-session-state-turn-over.ts
pub fn claude_event(v: &Value) -> Option<Ev> {
    if !claude_root(v) {
        return None;
    }
    match v.get("type").and_then(Value::as_str)? {
        "tool_progress" => {
            let seconds = v["elapsed_time_seconds"].as_f64()?;
            (seconds >= 0.0).then_some(Ev::Tool {
                turn: None,
                id: v["tool_use_id"].as_str()?.to_owned(),
                update: ToolUpdate::Elapsed(seconds as u64),
            })
        }
        "stream_event" => {
            let e = v.get("event")?;
            match e.get("type").and_then(Value::as_str)? {
                "message_start" => e
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(|id| Ev::ClaudeMessage(id.to_owned())),
                "content_block_start" if e["content_block"]["type"] == "tool_use" => {
                    claude_tool(&e["content_block"])
                }
                "content_block_start"
                    if e.pointer("/content_block/type").and_then(Value::as_str) == Some("text") =>
                {
                    Some(Ev::Segment(e["index"].as_u64()))
                }
                "content_block_delta"
                    if e.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta") =>
                {
                    let text = e.pointer("/delta/text").and_then(Value::as_str)?;
                    Some(Ev::Append {
                        seg: None,
                        text: text.to_owned(),
                    })
                }
                _ => None,
            }
        }
        "assistant" => {
            let message = v.get("message")?;
            if let Some(text) = message["content"].as_str() {
                return Some(Ev::FinalText {
                    seg: message["id"].as_str().map(|m| format!("{m}:0")),
                    text: text.to_owned(),
                });
            }
            let (i, block) = message["content"]
                .as_array()?
                .iter()
                .enumerate()
                .rev()
                .find(|(_, b)| b["type"] == "text")?;
            Some(Ev::FinalText {
                seg: message["id"].as_str().map(|m| format!("{m}:{i}")),
                text: block["text"].as_str()?.to_owned(),
            })
        }
        "prompt_suggestion" => {
            let text = v.get("suggestion").and_then(Value::as_str)?.trim();
            (!text.is_empty() && text.chars().count() <= MAX_SUGGESTION)
                .then(|| Ev::Suggest(text.to_owned()))
        }
        "system" => match v.get("subtype").and_then(Value::as_str)? {
            "compact_boundary" => {
                let m = v.get("compact_metadata");
                let n = |k: &str| m.and_then(|m| m.get(k)).and_then(Value::as_u64);
                Some(Ev::Compacted {
                    before: n("pre_tokens"),
                    after: n("post_tokens"),
                })
            }
            "session_state_changed" => match v.get("state").and_then(Value::as_str)? {
                "idle" => Some(Ev::End),
                "requires_action" => Some(Ev::RequiresAction),
                _ => Some(Ev::Running),
            },
            _ => None,
        },
        _ => None,
    }
}

/// A single Claude message can contain several tool blocks alongside reply text.
pub(super) fn claude_tool(block: &Value) -> Option<Ev> {
    let (id, update) = match block["type"].as_str()? {
        "tool_use" => (
            &block["id"],
            ToolUpdate::Start(tool_line(block["name"].as_str()?, 64)),
        ),
        "tool_result" => (&block["tool_use_id"], ToolUpdate::End),
        _ => return None,
    };
    Some(Ev::Tool {
        turn: None,
        id: id.as_str()?.to_owned(),
        update,
    })
}

/// A frame of the main conversation, not of a subagent. An omitted parent counts as
/// root (older builds).
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-turn-opening.ts (isRootClaudeFrame)
pub fn claude_root(v: &Value) -> bool {
    !v.get("parent_tool_use_id").is_some_and(Value::is_string)
}

/// Antigravity `step_update` of the agent's answer step: `text_delta` adds to it (what
/// `agy` 1.x sends); a whole `text` replaces it.
pub fn agy_event(v: &Value) -> Option<Ev> {
    match v.get("event").and_then(Value::as_str)? {
        "step_update" => {
            let s = v.get("step_update")?;
            if s.get("step_type").and_then(Value::as_str) != Some("agent_response") {
                return None;
            }
            let seg = s["step_index"].as_u64().map(|i| format!("step:{i}"));
            if let Some(d) = s.get("text_delta").and_then(Value::as_str) {
                return Some(Ev::Append {
                    seg,
                    text: d.to_owned(),
                });
            }
            let text = s.get("text").and_then(Value::as_str)?;
            Some(Ev::Replace {
                seg,
                text: text.to_owned(),
            })
        }
        "result" => Some(Ev::End),
        _ => None,
    }
}

/// The thread comes from `thread_of`. Turn ends are handled with the busy flag.
pub fn codex_event(method: &str, params: &Value) -> Option<Ev> {
    let tool = |id: &Value, update| {
        Some(Ev::Tool {
            turn: Some(params["turnId"].as_str()?.to_owned()),
            id: id.as_str()?.to_owned(),
            update,
        })
    };
    let item = &params["item"];
    if method == "item/mcpToolCall/progress" {
        let text = tool_line(params["message"].as_str()?, 160);
        return tool(&params["itemId"], ToolUpdate::Message(text));
    }
    if item["type"] == "mcpToolCall" {
        return tool(
            &item["id"],
            match method {
                "item/started" => ToolUpdate::Start(tool_line(item["tool"].as_str()?, 64)),
                "item/completed" => ToolUpdate::End,
                _ => return None,
            },
        );
    }
    if method == "turn/plan/updated" {
        return Some(Ev::Plan {
            turn: params["turnId"].as_str().map(str::to_owned),
            steps: crate::board::plan::steps(&params["plan"]),
        });
    }
    // An item inside a turn; older versions say `thread/compacted`.
    let summary = item["type"] == "contextCompaction";
    if summary && method == "item/started" {
        return Some(Ev::Compacting);
    }
    if method == "thread/compacted" || summary && method == "item/completed" {
        return Some(Ev::Compacted {
            before: None,
            after: None,
        });
    }
    if method == "item/completed" && params.pointer("/item/type")?.as_str()? == "agentMessage" {
        return Some(Ev::FinalText {
            seg: params
                .pointer("/item/id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            text: params.pointer("/item/text")?.as_str()?.to_owned(),
        });
    }
    if method != "item/agentMessage/delta" {
        return None;
    }
    let text = params.get("delta").and_then(Value::as_str)?;
    let seg = params
        .get("itemId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(Ev::Append {
        seg,
        text: text.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_step_list_belongs_to_its_turn() {
        let mut s = Snapshot::default();
        s.apply(Ev::Turn("one".into()));
        let params = json!({"threadId":"t","turnId":"one","plan":[
            {"step":"Read","status":"completed"},{"step":"Fix","status":"inProgress"},{"step":"Test","status":"pending"}]});
        s.apply(codex_event("turn/plan/updated", &params).unwrap());
        let shown = serde_json::to_value(&s).unwrap();
        assert_eq!(
            shown["plan"],
            json!([{"text":"Read","status":"done"},{"text":"Fix","status":"running"},{"text":"Test","status":"pending"}])
        );
        s.apply(Ev::End);
        assert!(s.plan.is_some());
        s.apply(Ev::Turn("two".into()));
        assert!(s.plan.is_none());
        s.apply(codex_event("turn/plan/updated", &params).unwrap());
        assert!(s.plan.is_none());
    }

    #[test]
    fn quiet_turn_ignores_polls_and_incoming_queue_until_provider_progress() {
        let id = "turn-health-quiet";
        let p = ProviderKind::Claude;
        sent(p, id, "first");
        let rx = subscribe(p, id);
        let seen = rx.borrow().progress.unwrap().0;
        with(p, id, |s| {
            assert!(!s.check_silence(seen + SILENCE - Duration::from_millis(1)));
            assert!(s.check_silence(seen + SILENCE));
            assert!(!s.check_silence(seen + SILENCE + Duration::from_secs(1)));
        });
        sent(p, id, "queued");
        assert!(rx.borrow().turn_health.is_some());
        progress(p, id);
        assert!(rx.borrow().turn_health.is_none());
        ended(p, id);
        assert!(!rx.borrow().running);
        with(p, id, |s| {
            assert!(!s.check_silence(seen + SILENCE + RECHECK))
        });
    }

    #[test]
    fn a_suggested_next_message_lasts_until_the_next_turn() {
        let mut s = Snapshot::default();
        s.sent("fix it", 1);
        let next = |text: &str| json!({"type": "prompt_suggestion", "suggestion": text});
        // It may come before Claude reports idle.
        s.apply(claude_event(&next(" run the tests ")).unwrap());
        s.apply(Ev::End);
        assert_eq!(s.suggestion.as_deref(), Some("run the tests"));
        s.sent("run the tests", 2);
        assert_eq!(s.suggestion, None);
        assert_eq!(claude_event(&next("  ")), None);
        assert_eq!(claude_event(&next(&"x".repeat(MAX_SUGGESTION + 1))), None);
    }

    #[test]
    fn completed_codex_message_releases_the_last_word_while_tools_continue() {
        let mut s = Snapshot::default();
        let message = "[Orca 공식 문서](https://orca.dev/docs/agents/codex)";
        let segment = Some("m1".to_owned());
        let public = |snap: &Snapshot| {
            let mut copy = snap.clone();
            crate::server::redact_live_text(&mut copy);
            copy.text
        };
        s.apply(Ev::Append {
            seg: segment.clone(),
            text: message.into(),
        });
        s.apply(Ev::CheckRecord);
        assert_eq!(public(&s), "[Orca 공식 ");
        let final_frame =
            serde_json::json!({"item":{"id":"m1", "type":"agentMessage", "text":message}});
        s.apply(codex_event("item/completed", &final_frame).unwrap());
        assert!(s.running && !s.done);
        assert_eq!(public(&s), message);
        assert_eq!(public(&Snapshot::from(SavedReply::from(&s))), message);
        s.apply(Ev::Append {
            seg: Some("m2".into()),
            text: "secret token=fi".into(),
        });
        assert_eq!(public(&s), "secret ");
        s.apply(Ev::FinalText {
            seg: Some("m2".into()),
            text: "secret token=fixture1234".into(),
        });
        assert_eq!(public(&s), "secret token=[REDACTED]");
    }

    fn run(evs: Vec<Ev>) -> Snapshot {
        let mut s = Snapshot::default();
        for e in evs {
            s.apply(e);
        }
        s
    }

    #[test]
    fn claude_deltas_build_the_reply() {
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"1\n2"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"\n3"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{"}}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"1\n2\n3"}]}}"#,
        ];
        let mut s = Snapshot::default();
        for l in lines {
            if let Some(e) = claude_event(&serde_json::from_str(l).unwrap()) {
                s.apply(e);
            }
        }
        assert_eq!(s.text, "1\n2\n3");
        assert!(s.running && !s.done);
        assert_eq!(s.segment, 1);
        // A second text block starts over; the result ends the turn and keeps the text.
        s.apply(claude_event(&json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text"}}})).unwrap());
        s.apply(Ev::Append {
            seg: None,
            text: "done".into(),
        });
        assert_eq!(
            claude_event(&json!({"type":"result","is_error":false})),
            None,
            "a result alone does not end the turn"
        );
        s.apply(
            claude_event(
                &json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
            )
            .unwrap(),
        );
        assert_eq!(s.text, "done");
        assert!(!s.running && s.done);
        assert_eq!(s.segment, 2);
    }

    #[test]
    fn claude_text_after_thinking_keeps_the_record_id() {
        // Thinking is API block 0, the text block 1; the transcript record (and the
        // `assistant` frame) holds the text alone, as block 0.
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
            r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"thinking","thinking":"hm"}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Answer"}}}"#,
        ];
        let mut s = Snapshot::default();
        for l in lines {
            if let Some(e) = claude_event(&serde_json::from_str(l).unwrap()) {
                s.apply(e);
            }
        }
        assert_eq!(s.seg_id.as_deref(), Some("msg_1:0"));
        let segment = s.segment;
        s.apply(
            claude_event(&json!({"type":"assistant","message":{"id":"msg_1",
                "content":[{"type":"text","text":"Answer"}]}}))
            .unwrap(),
        );
        // The final frame completes the same segment, not a second copy of it.
        assert_eq!(s.segment, segment);
        assert_eq!(s.text, "Answer");
        assert_eq!(s.seg_id.as_deref(), Some("msg_1:0"));
    }

    #[test]
    fn subagent_frames_are_not_the_reply() {
        let sub = json!({"type":"stream_event","parent_tool_use_id":"toolu_1",
            "event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"sub"}}});
        assert_eq!(claude_event(&sub), None);
        let root = json!({"type":"stream_event","parent_tool_use_id":null,
            "event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}}});
        assert!(claude_event(&root).is_some());
        assert!(claude_root(&json!({"type":"result"})));
        assert!(!claude_root(
            &json!({"type":"result","parent_tool_use_id":""})
        ));
    }

    #[test]
    fn a_turn_claude_starts_itself_shows_as_running() {
        let state = |s: &str| json!({"type":"system","subtype":"session_state_changed","state":s});
        let mut s = run(vec![
            Ev::Append {
                seg: None,
                text: "old".into(),
            },
            Ev::End,
        ]);
        // A background task finished and woke Claude: no message of ours.
        s.apply(claude_event(&state("running")).unwrap());
        assert!(s.running && !s.done && s.text.is_empty());
        let seg = s.segment;
        s.apply(claude_event(&state("requires_action")).unwrap());
        assert!(s.requires_action);
        assert_eq!(s.segment, seg, "still the same turn");
        s.apply(claude_event(&state("running")).unwrap());
        assert!(!s.requires_action);
        s.apply(claude_event(&state("idle")).unwrap());
        assert!(!s.running && s.done);
    }

    #[test]
    fn agy_step_deltas_add_up() {
        // As `agy` sends them (captured): the user step, then deltas of the answer step.
        let lines = [
            r#"{"event":"step_update","step_update":{"conversation_id":"c","step_index":28,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c","step_index":30,"state":"ACTIVE","step_type":"agent_response","text_delta":"1\n2\n3"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c","step_index":30,"state":"ACTIVE","step_type":"agent_response","text_delta":"\n4\n"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c","step_index":30,"state":"DONE","step_type":"agent_response","text_delta":"5","duration_seconds":4.9}}"#,
            r#"{"event":"result","result":{"conversation_id":"c","status":"SUCCESS","response":"1\n2\n3\n4\n5"}}"#,
        ];
        let mut s = Snapshot::default();
        for l in lines {
            if let Some(e) = agy_event(&serde_json::from_str(l).unwrap()) {
                s.apply(e);
            }
        }
        assert_eq!(s.text, "1\n2\n3\n4\n5");
        assert!(s.done && !s.running);
        assert_eq!(s.segment, 1);
    }

    #[test]
    fn agy_steps_replace_their_text() {
        let step = |i: u64, state: &str, text: &str| json!({"event":"step_update","step_update":{"conversation_id":"c","step_index":i,"state":state,"step_type":"agent_response","text":text}});
        let mut s = Snapshot::default();
        for v in [
            step(3, "ACTIVE", "Hel"),
            step(3, "ACTIVE", "Hello wor"),
            step(3, "DONE", "Hello world"),
        ] {
            s.apply(agy_event(&v).unwrap());
        }
        assert_eq!(s.text, "Hello world");
        s.apply(agy_event(&step(5, "ACTIVE", "Next")).unwrap());
        assert_eq!(s.text, "Next");
        assert_eq!(s.segment, 2);
        let other = json!({"event":"step_update","step_update":{"step_index":4,"step_type":"tool_call","text":"ls"}});
        assert_eq!(agy_event(&other), None);
        s.apply(agy_event(&json!({"event":"result","result":{}})).unwrap());
        assert!(s.done && !s.running && s.text == "Next");
    }

    #[test]
    fn mcp_progress_belongs_to_one_running_item_and_turn() {
        let item = |method, id| {
            let params = json!({"threadId":"thread", "turnId":"one",
                "item":{"type":"mcpToolCall","id":id,"tool":"lookup"}});
            codex_event(method, &params).unwrap()
        };
        let progress = |turn, id, message: &str| {
            codex_event(
                "item/mcpToolCall/progress",
                &json!({"threadId":"thread","turnId":turn,"itemId":id,"message":message}),
            )
            .unwrap()
        };
        let mut s = run(vec![
            Ev::Turn("one".into()),
            item("item/started", "a"),
            item("item/started", "b"),
        ]);
        assert!(s.check_silence(Instant::now() + SILENCE));
        let quiet = s.clone();
        s.apply(progress("other", "a", "foreign"));
        s.apply(progress("one", "unknown", "not running"));
        assert_eq!(s, quiet);
        s.apply(progress("one", "a", "starting"));
        assert!(s.turn_health.is_none());
        s.apply(progress(
            "one",
            "a",
            "\x1b[32mPage\x1b[0m\n2\tpassword=hunter2\x07",
        ));
        assert_eq!(
            s.running_tools[0].message.as_deref(),
            Some("Page 2 password=[REDACTED]")
        );
        assert!(s.running_tools[1].message.is_none());
        s.apply(progress(
            "one",
            "b",
            &format!("{} sk-abcdefghijklmnopqr", "가".repeat(150)),
        ));
        let text = s.running_tools[1].message.as_deref().unwrap();
        assert_eq!(text.chars().count(), 160);
        assert!(!text.contains("sk-"));
        assert!(
            Snapshot::from(SavedReply::from(&s))
                .running_tools
                .is_empty()
        );
        s.apply(item("item/completed", "a"));
        let remaining = s.clone();
        s.apply(progress("one", "a", "late"));
        assert_eq!(s, remaining);
        assert_eq!(s.running_tools.len(), 1);
        assert_eq!(s.running_tools[0].item_id, "b");
        s.apply(Ev::Turn("two".into()));
        s.apply(progress("one", "b", "late"));
        assert!(s.running_tools.is_empty());
    }

    #[test]
    fn codex_deltas_follow_their_item() {
        let d = |item: &str, text: &str| {
            codex_event(
                "item/agentMessage/delta",
                &json!({"threadId":"t","turnId":"u","itemId":item,"delta":text}),
            )
            .unwrap()
        };
        let s = run(vec![d("a", "Hi"), d("a", " there"), d("b", "Second")]);
        assert_eq!(s.text, "Second");
        assert_eq!(s.segment, 2);
        let s = run(vec![d("a", "Hi"), d("a", " there")]);
        assert_eq!(s.text, "Hi there");
        assert_eq!(
            codex_event("item/commandExecution/outputDelta", &json!({"delta":"x"})),
            None
        );
    }

    #[test]
    fn a_sent_message_starts_a_turn_unless_one_runs() {
        let mut s = run(vec![
            Ev::Append {
                seg: None,
                text: "old".into(),
            },
            Ev::End,
        ]);
        s.sent("next", 1);
        assert_eq!(s.text, "");
        assert!(s.running && !s.done);
        assert_eq!(s.user.as_ref().unwrap().text, "next");
        // Queued while running: the streaming reply stays.
        s.apply(Ev::Append {
            seg: None,
            text: "abc".into(),
        });
        s.sent("queued", 2);
        assert_eq!(s.text, "abc");
        // Text after an end belongs to the queued turn.
        s.apply(Ev::End);
        s.apply(Ev::Append {
            seg: None,
            text: "new".into(),
        });
        assert_eq!(s.text, "new");
        assert!(s.running && !s.done);
    }

    #[test]
    fn late_claude_frames_do_not_resurrect_the_previous_reply() {
        let mut s = Snapshot::default();
        let begin = |id: &str| Ev::ClaudeMessage(id.into());
        let delta = |text: &str| Ev::Append {
            seg: None,
            text: text.into(),
        };
        let final_text = |id: &str, text: &str| Ev::FinalText {
            seg: Some(format!("{id}:0")),
            text: text.into(),
        };
        s.sent("first", 1);
        s.apply(begin("msg1"));
        s.apply(Ev::Segment(Some(0)));
        s.apply(delta("Old answer"));
        s.apply(Ev::End);
        s.sent("second", 2);
        let segment = s.segment;
        s.apply(final_text("msg1", "Old answer"));
        s.apply(begin("msg1"));
        s.apply(Ev::Segment(Some(0)));
        s.apply(delta("Old answer"));
        assert!(s.text.is_empty() && s.running && !s.done);
        assert_eq!(s.segment, segment);
        s.apply(begin("msg2"));
        s.apply(Ev::Segment(Some(0)));
        // Identical text from a *new* message is valid.
        s.apply(delta("Old answer"));
        s.apply(final_text("msg2", "Old answer plus new text"));
        assert_eq!(s.text, "Old answer plus new text");
    }

    #[test]
    fn legacy_agy_old_step_snapshot_does_not_reopen_the_next_turn() {
        let step = |index: u64, text: &str| {
            agy_event(&json!({"event":"step_update",
            "step_update":{"step_type":"agent_response","step_index":index,"text":text}}))
            .unwrap()
        };
        let mut s = Snapshot::default();
        s.sent("first", 1);
        s.apply(step(10, "Old answer"));
        s.apply(Ev::End);
        s.sent("second", 2);
        s.apply(step(10, "Old answer"));
        assert!(s.running && s.text.is_empty());
        s.apply(step(12, "New answer"));
        assert_eq!(s.text, "New answer");
    }

    #[test]
    fn codex_new_turn_resets_and_rejects_late_old_items() {
        let mut s = Snapshot::default();
        let delta = |id: &str, text: &str| Ev::Append {
            seg: Some(id.into()),
            text: text.into(),
        };
        s.apply(Ev::Turn("turn1".into()));
        s.apply(delta("item1", "Old answer"));
        // Even if the previous completion has not arrived, a new turn is a boundary.
        s.apply(Ev::Turn("turn2".into()));
        s.apply(delta("item1", "Old answer"));
        s.apply(Ev::FinalText {
            seg: Some("item1".into()),
            text: "Old answer".into(),
        });
        assert!(s.running && s.text.is_empty());
        s.apply(delta("item2", "New answer"));
        assert_eq!(s.text, "New answer");
    }

    #[test]
    fn completed_item_repairs_missing_deltas_and_keeps_its_identity_on_exit() {
        let p = ProviderKind::Codex;
        let id = "fixture-final-item";
        let rx = subscribe(p, id);
        apply(p, id, Ev::Turn("turn1".into()));
        for (method, params) in [
            (
                "item/agentMessage/delta",
                json!({"itemId":"item1","delta":"first"}),
            ),
            (
                "item/completed",
                json!({"item":{"id":"item1","type":"agentMessage","text":"first and last"}}),
            ),
        ] {
            apply(p, id, codex_event(method, &params).unwrap());
        }
        ended(p, id);
        let snap = rx.borrow();
        assert_eq!(snap.text, "first and last");
        assert_eq!(snap.turn_id.as_deref(), Some("turn1"));
        assert_eq!(snap.seg_id.as_deref(), Some("item1"));
        assert_eq!(snap.end_reason, Some("interrupted"));
        assert_ne!(
            snap.generation,
            subscribe(p, "a-different-channel").borrow().generation
        );
    }

    #[test]
    fn versions_grow_and_subscribers_see_changes() {
        let id = "live-test-session";
        let rx = subscribe(ProviderKind::Claude, id);
        let v0 = rx.borrow().version;
        sent(ProviderKind::Claude, id, "hi");
        apply(
            ProviderKind::Claude,
            id,
            Ev::Append {
                seg: None,
                text: "yo".into(),
            },
        );
        let s = rx.borrow().clone();
        assert!(s.version >= v0 + 2);
        assert_eq!(s.text, "yo");
        ended(ProviderKind::Claude, id);
        assert!(rx.borrow().done);
    }

    #[test]
    fn compaction_note() {
        let v = json!({"type":"system","subtype":"compact_boundary",
            "compact_metadata":{"trigger":"manual","pre_tokens":38333,"post_tokens":18475}});
        let mut s = Snapshot {
            compacting: true,
            compacted: Some(Compacted {
                at: 0,
                auto: true,
                before: None,
                after: None,
            }),
            ..Snapshot::default()
        };
        s.apply(claude_event(&v).unwrap());
        let c = s.compacted.clone().unwrap();
        assert!(!s.compacting && c.auto && c.at > 0);
        assert_eq!((c.before, c.after), (Some(38333), Some(18475)));
        assert_eq!(
            codex_event("thread/compacted", &json!({"threadId":"t"})),
            Some(Ev::Compacted {
                before: None,
                after: None
            })
        );
    }

    /// The note of an earlier summary goes once a message is sent; one still running keeps
    /// who asked for it.
    #[test]
    fn a_finished_summary_is_told_until_the_next_message() {
        let done = Ev::Compacted {
            before: None,
            after: None,
        };
        let compacted = |running: bool| Snapshot {
            running,
            compacting: running,
            compacted: Some(Compacted {
                at: i64::from(!running),
                auto: true,
                ..Compacted::default()
            }),
            ..Snapshot::default()
        };
        for rpc in [None, Some(1)] {
            let send = |s: &mut Snapshot| match rpc {
                Some(rpc) => s.begin_prompt("next", 2, rpc),
                None => s.sent("next", 2),
            };
            let mut s = compacted(false);
            send(&mut s);
            assert_eq!(s.compacted, None);
            let mut s = compacted(true);
            send(&mut s);
            s.apply(Ev::Compacted {
                before: None,
                after: None,
            });
            assert!(s.compacted.is_some_and(|c| c.auto && c.at > 0));
        }
        let mut s = compacted(true);
        s.apply(done);
        s.apply(Ev::End);
        assert!(s.compacted.is_some(), "told while nothing else happens");
    }

    #[test]
    fn a_pane_coming_back_still_gets_the_last_reply() {
        let p = ProviderKind::Claude;
        let id = "live-test-reconnect";
        sent(p, id, "hello");
        apply(
            p,
            id,
            Ev::Append {
                seg: None,
                text: "the reply".into(),
            },
        );
        ended(p, id);
        // Nobody watched while the turn ended; the session is quiet now.
        drop(subscribe(p, "live-test-other-pane"));
        let rx = subscribe(p, id);
        let s = rx.borrow();
        assert!(s.done && !s.running);
        assert_eq!(s.text, "the reply");
    }

    #[test]
    fn sweep_bounds_unwatched_snapshots_and_expires_them() {
        let now = std::time::Instant::now();
        let mut map = HashMap::new();
        for i in 0..=MAX_QUIET {
            let mut s = Snapshot::default();
            s.sent("queued", 0);
            s.apply(Ev::End);
            s.quiet_since = Some(now - std::time::Duration::from_millis(i as u64));
            map.insert(i.to_string(), watch::channel(s).0);
        }
        prune(&mut map, now);
        assert_eq!(map.len(), MAX_QUIET);
        assert!(!map.contains_key(&MAX_QUIET.to_string()));
        let _watching = map["0"].subscribe();
        prune(&mut map, now + KEEP_QUIET);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("0"));
    }

    fn open_ask(provider: &str, id: &str, tool: &str) -> String {
        let input = json!({"file_path": "a.txt"});
        crate::approvals::open_owned(
            crate::approvals::Ask {
                provider,
                session_id: id,
                tool,
                detail: None,
                input: &input,
                questions: None,
                allow_always: false,
                cwd: None,
            },
            Box::new(|_| Box::pin(async { true })),
        )
    }

    #[test]
    fn only_blocking_questions_pause_work() {
        let (k, id) = ("codex:live-test-async", "live-test-async");
        let background = open_ask("codex", id, "request_user_input_async");
        let blocking = open_ask("codex", id, "request_user_input");
        assert!(waiting(k));
        crate::approvals::close_owned(&blocking);
        assert!(!waiting(k));
        crate::approvals::close_owned(&background);
    }

    #[test]
    fn approvals_shown_are_the_current_ones() {
        // A stale list handed in late never replaces what the table holds now.
        let (k, id) = ("claude:live-test-approvals", "live-test-approvals");
        let rx = subscribe(ProviderKind::Claude, id);
        assert!(!waiting(k));
        let ask = open_ask("claude", id, "Read");
        let stale = crate::approvals::owned_for("claude", id);
        assert_eq!(rx.borrow().approvals, stale);
        assert!(waiting(k));
        crate::approvals::close_owned(&ask);
        set_approvals(k, stale);
        assert!(rx.borrow().approvals.is_empty());
        assert!(!waiting(k));
    }
}
