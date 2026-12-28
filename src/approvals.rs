//! Permission requests answered from SeeAgents (phone or desktop) (docs/REMOTE-PROTOCOL.md).
//!
//! Claude Code runs `seeagents approve-hook` for every `PermissionRequest` (installed
//! only when `phoneApprovals` is on). The hook posts the request here and waits. When
//! the user is at the computer (input idle under two minutes) nothing waits: the hook
//! returns at once and Claude Code shows its own prompt as usual. When the user is
//! away, the request is listed for paired phones (and the desktop UI) until someone
//! answers or it times out; then Claude Code asks in its own window.
//!
//! Questions work the same way: a `PreToolUse` hook for `AskUserQuestion` lists the
//! question with its choices, and the phone's pick goes back as `updatedInput.answers`
//! (question text → chosen label; several labels joined with ", " for multi-select).
//!
//! Sessions SeeAgents runs itself (`sessions::owned`) ask through their own channel
//! instead (Claude's stream-json control requests, Codex app-server requests): those
//! are listed here as `source: "owned"`, wait without a time limit, and are answered
//! by a responder that writes straight back to the process (`open_owned`).

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// Longest wait for an answer from a phone.
pub const MAX_WAIT: Duration = Duration::from_secs(10 * 60);
/// Longest command or input shown for a phone answer (longer ones are not offered).
pub const MAX_DETAIL: usize = 2000;
/// Input idle time after which the user counts as away from the computer.
pub const AWAY_AFTER: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Approval {
    pub id: String,
    /// `hook` (Claude Code's approval hook) | `owned` (a session SeeAgents runs).
    pub source: &'static str,
    pub provider: String,
    pub session_id: String,
    pub tool: String,
    /// The command or file the tool wants (redacted, short).
    #[serde(serialize_with = "serialize_detail")]
    pub detail: String,
    pub project: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// For `AskUserQuestion`: the questions and their choices, to answer with buttons.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_questions"
    )]
    pub questions: Option<Vec<Question>>,
    /// The provider explicitly offers a session-scoped approval for this request.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_always: bool,
    /// `detail` is only the beginning: nobody can allow what is not shown in full.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    #[serde(rename = "multiSelect")]
    pub multi_select: bool,
    /// Any typed answer is taken too, not only the choices.
    pub other: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

// Live snapshots can outlast a privacy setting change. Recheck when serializing
// as well as when returning cards to the notification and board consumers.
fn serialize_detail<S: serde::Serializer>(detail: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&crate::board::redact::redact(detail))
}

fn serialize_questions<S: serde::Serializer>(
    qs: &Option<Vec<Question>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    qs.as_deref().map(display_questions).serialize(serializer)
}

fn display_questions(originals: &[Question]) -> Vec<Question> {
    display_questions_with(originals, crate::board::redact::redact)
}

/// The questions as shown, with `redact` applied to their text.
pub(crate) fn display_questions_with(
    originals: &[Question],
    redact: impl Fn(&str) -> String,
) -> Vec<Question> {
    let mut shown = originals.to_vec();
    for (raw, q) in originals.iter().zip(&mut shown) {
        q.question = redact(&raw.question);
        q.header = redact(&raw.header);
        for (option, visible) in raw.options.iter().zip(&mut q.options) {
            visible.label = redact(&option.label);
            visible.description = redact(&option.description);
        }
        // Existing clients submit the displayed label. Disambiguate positions
        // when redaction can turn distinct choices into the same label.
        if raw
            .options
            .iter()
            .zip(&q.options)
            .any(|(a, b)| a.label != b.label)
        {
            for (i, option) in q.options.iter_mut().enumerate() {
                option.label = format!("{}. {}", i + 1, option.label);
            }
        }
    }
    if originals
        .iter()
        .zip(&shown)
        .any(|(a, b)| a.question != b.question)
    {
        for (i, q) in shown.iter_mut().enumerate() {
            q.question = format!("{}. {}", i + 1, q.question);
        }
    }
    shown
}

impl Approval {
    fn for_display(&self) -> Self {
        Self {
            detail: crate::board::redact::redact(&self.detail),
            questions: self.questions.as_deref().map(display_questions),
            ..self.clone()
        }
    }
}

/// The tool Claude Code uses to ask the user a multiple-choice question.
pub const ASK_TOOL: &str = "AskUserQuestion";

/// An answer: the decision, plus the chosen labels when it answers a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub decision: Decision,
    pub answers: Option<BTreeMap<String, String>>,
}

impl Reply {
    pub const NONE: Reply = Reply {
        decision: Decision::None,
        answers: None,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    #[serde(rename = "allow_always")]
    AllowAlways,
    Deny,
    /// Nobody answered (or the user is at the computer): let the agent ask itself.
    None,
}

#[derive(Debug, Deserialize)]
pub struct HookRequest {
    #[serde(default = "claude")]
    pub provider: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: serde_json::Value,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Tests skip the idle check.
    #[serde(default)]
    pub force_wait: bool,
}

fn claude() -> String {
    "claude".into()
}

/// Hands an answer to whoever waits for it; `false` when nobody does any more.
pub type Responder = Box<
    dyn FnOnce(Reply) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send,
>;

struct Pending {
    auto_eligible: bool,
    approval: Approval,
    answer: Option<Responder>,
    created: Instant,
}

/// Source of approvals from sessions SeeAgents runs itself.
pub const OWNED: &str = "owned";

fn table() -> &'static Mutex<HashMap<String, Pending>> {
    static T: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One line describing what the tool wants to do.
pub(crate) fn detail_of(tool: &str, input: &serde_json::Value) -> String {
    if tool == ASK_TOOL {
        return questions_of(input)
            .unwrap_or_default()
            .iter()
            .map(|q| q.question.clone())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let pick = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    // File changes show what would be written, not only where: nobody should approve
    // an edit from a phone without seeing it. (Too long → not offered, see MAX_DETAIL.)
    let path = pick("file_path")
        .or_else(|| pick("path"))
        .unwrap_or_default();
    if let Some(content) = pick("content") {
        return format!("{path}\n{content}");
    }
    let replace_all = |edit: &serde_json::Value| {
        if edit.get("replace_all").and_then(|v| v.as_bool()) == Some(true) {
            "\nreplace_all: true"
        } else {
            ""
        }
    };
    if let (Some(old), Some(new)) = (pick("old_string"), pick("new_string")) {
        return format!(
            "{path}{}\n- {}\n+ {}",
            replace_all(input),
            old.replace('\n', "\n- "),
            new.replace('\n', "\n+ ")
        );
    }
    if let Some(edits) = input.get("edits").and_then(|e| e.as_array()) {
        let mut out = path;
        for e in edits {
            let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "{}\n- {}\n+ {}",
                replace_all(e),
                s("old_string").replace('\n', "\n- "),
                s("new_string").replace('\n', "\n+ ")
            ));
        }
        return out;
    }
    pick("command")
        .or_else(|| pick("file_path"))
        .or_else(|| pick("path"))
        .or_else(|| pick("url"))
        .or_else(|| pick("pattern"))
        .or_else(|| pick("description"))
        .unwrap_or_else(|| {
            if input.is_null() {
                tool.to_owned()
            } else {
                input.to_string()
            }
        })
}

/// The questions of an `AskUserQuestion` call; `None` unless every question has a text
/// and at least two choices (anything else is left to Claude Code's own window).
fn questions_of(input: &serde_json::Value) -> Option<Vec<Question>> {
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
    let list = input.get("questions")?.as_array()?;
    if list.is_empty() || list.len() > 4 {
        return None;
    }
    list.iter()
        .map(|q| {
            let options = q
                .get("options")?
                .as_array()?
                .iter()
                .map(|o| {
                    Some(QuestionOption {
                        label: s(o, "label").filter(|l| !l.trim().is_empty())?,
                        description: s(o, "description").unwrap_or_default(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            (2..=8).contains(&options.len()).then_some(())?;
            Some(Question {
                question: s(q, "question").filter(|t| !t.trim().is_empty())?,
                header: s(q, "header").unwrap_or_default(),
                options,
                multi_select: q
                    .get("multiSelect")
                    .and_then(|m| m.as_bool())
                    .unwrap_or(false),
                other: false,
            })
        })
        .collect()
}

/// Validate the displayed choices, then give the agent the original protocol text.
fn original_answers(
    raw: &[Question],
    answers: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    if answers.len() != raw.len() {
        return None;
    }
    // As shown now; then as shown before `privacy.redactSecrets` was switched while
    // the card was open (on, then off).
    let masks: [fn(&str) -> String; 5] = [
        crate::board::redact::redact,
        crate::board::redact::redact_always,
        crate::board::redact::mask_emails,
        |s| crate::board::redact::mask_emails(&crate::board::redact::redact_always(s)),
        str::to_owned,
    ];
    masks
        .into_iter()
        .find_map(|mask| answers_as_shown(raw, &display_questions_with(raw, mask), answers))
}

fn answers_as_shown(
    raw: &[Question],
    display: &[Question],
    answers: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for (original, shown) in raw.iter().zip(display) {
        let answer = answers.get(&shown.question)?;
        let parts = if shown.multi_select {
            split_choices(answer, shown)?
        } else {
            vec![answer.as_str()]
        };
        let picked: Option<Vec<_>> = parts
            .into_iter()
            .map(|s| {
                shown
                    .options
                    .iter()
                    .position(|option| option.label == s)
                    .map(|i| original.options[i].label.as_str())
                    .or_else(|| (shown.other && !s.trim().is_empty()).then_some(s))
            })
            .collect();
        result.insert(original.question.clone(), picked?.join(", "));
    }
    Some(result)
}

/// Split a multi-select answer (labels joined with ", ") back into its labels. A label
/// may itself contain ", ", so the answer is matched against the labels rather than
/// split on the separator; with `other`, unmatched text is taken as the typed answer.
fn split_choices<'a>(answer: &'a str, shown: &Question) -> Option<Vec<&'a str>> {
    for option in &shown.options {
        let Some(rest) = answer.strip_prefix(option.label.as_str()) else {
            continue;
        };
        let label = &answer[..option.label.len()];
        if rest.is_empty() {
            return Some(vec![label]);
        }
        if let Some(rest) = rest.strip_prefix(", ")
            && let Some(mut tail) = split_choices(rest, shown)
        {
            tail.insert(0, label);
            return Some(tail);
        }
    }
    shown.other.then(|| vec![answer])
}

fn project_of(cwd: Option<&str>) -> Option<String> {
    cwd.and_then(|c| c.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(60).collect())
}

/// Seconds since the last keyboard or mouse input; `None` when the desktop cannot report it.
pub async fn idle_seconds() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::process::Command::new("/usr/sbin/ioreg")
                .args(["-c", "IOHIDSystem", "-d", "4"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
        let ns: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
        Some(ns / 1_000_000_000)
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct LastInputInfo {
            size: u32,
            time: u32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetTickCount() -> u32;
        }
        let mut info = LastInputInfo {
            size: size_of::<LastInputInfo>() as u32,
            time: 0,
        };
        // Both values are millisecond ticks modulo 2^32 for the current session.
        unsafe {
            (GetLastInputInfo(&mut info) != 0)
                .then(|| u64::from(GetTickCount().wrapping_sub(info.time)) / 1000)
        }
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let mut cmd = if wayland {
            let mut cmd = tokio::process::Command::new("gdbus");
            cmd.args([
                "call",
                "--session",
                "--dest",
                "org.gnome.Mutter.IdleMonitor",
                "--object-path",
                "/org/gnome/Mutter/IdleMonitor/Core",
                "--method",
                "org.gnome.Mutter.IdleMonitor.GetIdletime",
            ]);
            cmd
        } else {
            tokio::process::Command::new("xprintidle")
        };
        let out = tokio::time::timeout(Duration::from_secs(2), cmd.kill_on_drop(true).output())
            .await
            .ok()?
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let value = std::str::from_utf8(&out.stdout).ok()?.trim();
        let millis = if wayland {
            value.strip_prefix("(uint64 ")?.strip_suffix(",)")?
        } else {
            value
        };
        Some(millis.parse::<u64>().ok()? / 1000)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

/// Handle a hook request: list it and wait for an answer, or return `None` at once
/// when the user is at the computer (or no phone is paired).
pub async fn request(req: HookRequest, has_phone: bool) -> (Reply, Option<Approval>) {
    if !has_phone {
        return (Reply::NONE, None);
    }
    if !req.force_wait {
        let away = idle_seconds()
            .await
            .is_some_and(|s| s >= AWAY_AFTER.as_secs());
        if !away {
            return (Reply::NONE, None);
        }
    }
    // The phone shows the whole command. Anything too long to read on a phone is not
    // offered there at all: Claude Code asks in its own window instead.
    let questions = if req.tool_name == ASK_TOOL {
        match questions_of(&req.tool_input) {
            Some(q) => Some(q),
            None => return (Reply::NONE, None),
        }
    } else {
        None
    };
    let raw = detail_of(&req.tool_name, &req.tool_input);
    let long = questions.as_ref().map_or(raw.chars().count(), |q| {
        serde_json::to_string(q).map_or(usize::MAX, |t| t.chars().count())
    });
    if long > MAX_DETAIL * 2 || (questions.is_none() && raw.chars().count() > MAX_DETAIL) {
        return (Reply::NONE, None);
    }
    let detail = crate::board::redact::redact(&raw);
    let approval = Approval {
        id: uuid::Uuid::new_v4().to_string(),
        source: "hook",
        provider: req.provider.chars().take(20).collect(),
        session_id: req.session_id.chars().take(120).collect(),
        tool: crate::board::redact::summary(&req.tool_name, 60),
        detail,
        project: project_of(req.cwd.as_deref()),
        created_at: chrono::Utc::now(),
        questions,
        allow_always: false,
        truncated: false,
    };
    let (tx, rx) = oneshot::channel();
    // Removed from the list however this ends — answered, timed out, or the hook gave up
    // (its HTTP request dropped this future): nobody may answer a request no one waits for.
    let _listed = Listed(approval.id.clone());
    if let Ok(mut t) = table().lock() {
        // Owned asks have no time limit: they end with their turn or process.
        t.retain(|_, p| p.approval.source == OWNED || p.created.elapsed() < MAX_WAIT * 2);
        t.insert(
            approval.id.clone(),
            Pending {
                auto_eligible: false,
                approval: approval.clone(),
                answer: Some(Box::new(move |r| {
                    Box::pin(async move { tx.send(r).is_ok() })
                })),
                created: Instant::now(),
            },
        );
    }
    let reply = tokio::time::timeout(MAX_WAIT, rx)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Reply::NONE);
    (reply, Some(approval.for_display()))
}

/// Takes a request off the list when its waiter ends.
struct Listed(String);

impl Drop for Listed {
    fn drop(&mut self) {
        if let Ok(mut t) = table().lock() {
            t.remove(&self.0);
        }
    }
}

/// Check a retained push without copying or rendering every approval card.
pub(crate) fn is_pending(id: &str) -> bool {
    table().lock().is_ok_and(|t| t.contains_key(id))
}

/// Requests waiting for an answer, oldest first.
pub fn pending() -> Vec<Approval> {
    let mut list: Vec<Approval> = table()
        .lock()
        .map(|t| t.values().map(|p| p.approval.for_display()).collect())
        .unwrap_or_default();
    list.sort_by_key(|a| a.created_at);
    list
}

/// Delivery outcome: invalid/withdrawn requests are distinct from pipe failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerResult {
    Delivered,
    NotFound,
    DeliveryFailed,
}

/// Answer once, waiting for the receiver to confirm actual delivery.
pub async fn answer_result(id: &str, reply: Reply) -> AnswerResult {
    // Finish delivery and cleanup even if the HTTP caller disconnects.
    let id = id.to_owned();
    tokio::spawn(async move { answer_if_current(&id, reply, None).await })
        .await
        .unwrap_or(AnswerResult::DeliveryFailed)
}

async fn answer_if_current(
    id: &str,
    mut reply: Reply,
    auto: Option<(crate::models::ProviderKind, &str, u64)>,
) -> AnswerResult {
    // A session set to run without asking does not depend on what is shown.
    let by_user = auto.is_none();
    let mut claim = || {
        table().lock().ok().and_then(|mut t| {
            let p = t.get_mut(id)?;
            let owned = p.approval.source == OWNED;
            let fits = match (&p.approval.questions, reply.decision, &mut reply.answers) {
                (_, Decision::None, _) if owned => false,
                (_, Decision::Allow | Decision::AllowAlways, _)
                    if by_user && p.approval.truncated =>
                {
                    false
                }
                (None, Decision::AllowAlways, None) => owned && p.approval.allow_always,
                (_, Decision::AllowAlways, _) => false,
                (Some(q), Decision::Allow, Some(a)) => {
                    *a = original_answers(q, a)?;
                    true
                }
                (Some(_), Decision::Allow, None) => false,
                (None, _, Some(_)) => false,
                _ => true,
            };
            if !fits {
                return None;
            }
            let provider = match p.approval.provider.as_str() {
                "claude" => "claude",
                "codex" => "codex",
                "antigravity" => "antigravity",
                _ => "other",
            };
            Some((
                p.answer.take(),
                owned,
                provider,
                p.approval.questions.is_some(),
            ))
        })
    };
    let taken = match auto {
        Some((kind, session, revision)) => {
            crate::sessions::perm::with_auto_allow(kind, session, |current| {
                (current == revision).then(&mut claim).flatten()
            })
            .flatten()
        }
        None => claim(),
    };
    match taken {
        Some((Some(tx), owned, provider, question)) => {
            if tx(reply).await {
                if owned {
                    close_owned(id);
                }
                AnswerResult::Delivered
            } else {
                tracing::warn!(provider, question, "approval reply delivery failed");
                AnswerResult::DeliveryFailed
            }
        }
        Some((None, true, _, _)) => AnswerResult::DeliveryFailed,
        _ => AnswerResult::NotFound,
    }
}

#[cfg(test)]
pub async fn answer(id: &str, reply: Reply) -> bool {
    answer_result(id, reply).await == AnswerResult::Delivered
}

/// What an owned session asks: the tool, its input and, for a question, the questions.
pub struct Ask<'a> {
    pub provider: &'a str,
    pub session_id: &'a str,
    pub tool: &'a str,
    /// What to show: `None` derives it from `input` as for the hook.
    pub detail: Option<String>,
    pub input: &'a serde_json::Value,
    pub questions: Option<Vec<Question>>,
    pub allow_always: bool,
    pub cwd: Option<&'a str>,
}

/// Longest detail kept for an owned ask (the in-pane card scrolls; nothing else can
/// answer it, so a longer one is still listed, cut with a mark, and can only be denied).
const OWNED_DETAIL: usize = 100_000;

/// List an ask from a session SeeAgents runs. `respond` writes the answer back to the
/// process; it runs once, from `answer`. Returns the approval id.
pub fn open_owned(ask: Ask<'_>, respond: Responder) -> String {
    let questions = match ask.questions {
        Some(q) => Some(q),
        None if ask.tool == ASK_TOOL => questions_of(ask.input).map(|qs| {
            qs.into_iter()
                .map(|q| Question { other: true, ..q })
                .collect()
        }),
        None => None,
    };
    if ask.tool == ASK_TOOL && questions.is_none() {
        tracing::warn!(provider = "claude", "unsupported question form");
    }
    let raw = ask.detail.unwrap_or_else(|| match &questions {
        Some(q) => q
            .iter()
            .map(|q| q.question.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        None => detail_of(ask.tool, ask.input),
    });
    let mut detail = crate::board::redact::redact(&raw);
    let truncated = questions.is_none() && detail.chars().count() > OWNED_DETAIL;
    if truncated {
        detail = detail.chars().take(OWNED_DETAIL).collect::<String>() + "\n…";
    }
    let approval = Approval {
        id: uuid::Uuid::new_v4().to_string(),
        source: OWNED,
        provider: ask.provider.chars().take(20).collect(),
        session_id: ask.session_id.to_owned(),
        tool: crate::board::redact::summary(ask.tool, 60),
        detail,
        project: project_of(ask.cwd),
        created_at: chrono::Utc::now(),
        allow_always: ask.allow_always && questions.is_none() && ask.tool != ASK_TOOL && !truncated,
        truncated,
        questions,
    };
    let id = approval.id.clone();
    let (provider, session) = (approval.provider.clone(), approval.session_id.clone());
    if let Ok(mut t) = table().lock() {
        t.insert(
            id.clone(),
            Pending {
                auto_eligible: approval.questions.is_none()
                    && crate::board::status::call_gate(ask.tool)
                        != crate::board::status::CallGate::Question,
                approval,
                answer: Some(respond),
                created: Instant::now(),
            },
        );
    }
    owned_changed(&provider, &session);
    auto_allow_session(&provider, &session);
    id
}

/// Only ordinary owned permission requests can be answered on the user's behalf.
pub fn auto_allow_session(provider: &str, session: &str) {
    use crate::models::ProviderKind;
    let kind = match provider {
        "claude" => ProviderKind::Claude,
        "antigravity" => ProviderKind::Antigravity,
        _ => return,
    };
    let Some(revision) = crate::sessions::perm::with_auto_allow(kind, session, |r| r) else {
        return;
    };
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let asks: Vec<String> = table()
        .lock()
        .map(|t| {
            t.values()
                .filter(|p| {
                    p.approval.source == OWNED
                        && p.approval.provider == provider
                        && p.approval.session_id == session
                        && p.auto_eligible
                        && p.answer.is_some()
                })
                .map(|p| p.approval.id.clone())
                .collect()
        })
        .unwrap_or_default();
    for id in asks {
        let session = session.to_owned();
        rt.spawn(async move {
            let result = answer_if_current(
                &id,
                Reply {
                    decision: Decision::Allow,
                    answers: None,
                },
                Some((kind, &session, revision)),
            )
            .await;
            if result == AnswerResult::Delivered {
                tracing::info!(provider = ?kind, "auto-allowed permission request");
            } else if result == AnswerResult::DeliveryFailed {
                tracing::debug!(provider = ?kind, "permission response delivery unconfirmed");
            }
        });
    }
}

/// Take one owned ask off the list unanswered (the agent withdrew it).
pub fn close_owned(id: &str) {
    let gone = table().lock().ok().and_then(|mut t| {
        let owned = t.get(id).is_some_and(|p| p.approval.source == OWNED);
        owned.then(|| t.remove(id)).flatten()
    });
    if let Some(p) = gone {
        owned_changed(&p.approval.provider, &p.approval.session_id);
    }
}

/// Take every owned ask of a session off the list (its turn or process ended).
/// `session_id`: `None` for every session of `provider` (a shared server ended).
pub fn clear_owned(provider: &str, session_id: Option<&str>) {
    let gone: Vec<Approval> = table()
        .lock()
        .map(|mut t| {
            let ids: Vec<String> = t
                .values()
                .filter(|p| {
                    p.approval.source == OWNED
                        && p.approval.provider == provider
                        && session_id.is_none_or(|s| p.approval.session_id == s)
                })
                .map(|p| p.approval.id.clone())
                .collect();
            ids.iter()
                .filter_map(|id| t.remove(id).map(|p| p.approval))
                .collect()
        })
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    for a in gone {
        if seen.insert(a.session_id.clone()) {
            owned_changed(&a.provider, &a.session_id);
        }
    }
}

/// Owned asks of one session, oldest first.
pub fn owned_for(provider: &str, session_id: &str) -> Vec<Approval> {
    pending()
        .into_iter()
        .filter(|a| a.source == OWNED && a.provider == provider && a.session_id == session_id)
        .collect()
}

/// Whether an owned session waits for an answer (it is never let go meanwhile).
pub fn waiting(provider: &str, session_id: &str) -> bool {
    table().lock().is_ok_and(|t| {
        t.values().any(|p| {
            p.approval.source == OWNED
                && p.approval.provider == provider
                && p.approval.session_id == session_id
        })
    })
}

/// Tell the session's live view (the pane) what it now waits for.
fn owned_changed(provider: &str, session_id: &str) {
    // A later mutation may publish first. Read the current table and publish
    // under the same lock so an older snapshot cannot arrive last.
    static PUBLISH: Mutex<()> = Mutex::new(());
    let _publish = PUBLISH.lock().unwrap_or_else(|e| e.into_inner());
    crate::sessions::owned::live::set_approvals(
        &format!("{provider}:{session_id}"),
        owned_for(provider, session_id),
    );
}

/// What the hook prints for Claude Code: `event` is the hook's `hook_event_name` and
/// `input` the tool input it received (needed to hand answers back).
pub fn hook_output_for(event: &str, input: &serde_json::Value, reply: &Reply) -> Option<String> {
    if event != "PreToolUse" {
        if let Some(answers) = &reply.answers
            && reply.decision == Decision::Allow
        {
            let mut updated = input.clone();
            updated["answers"] = serde_json::to_value(answers).ok()?;
            return Some(
                serde_json::json!({ "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": { "behavior": "allow", "updatedInput": updated }
                }})
                .to_string(),
            );
        }
        return hook_output(reply.decision);
    }
    match (reply.decision, &reply.answers) {
        (Decision::Allow, Some(answers)) => {
            let mut updated = input.clone();
            updated["answers"] = serde_json::to_value(answers).ok()?;
            Some(
                serde_json::json!({ "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                    "updatedInput": updated
                }})
                .to_string(),
            )
        }
        (Decision::Deny, _) => Some(
            serde_json::json!({ "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": "The user declined to answer from SeeAgents"
            }})
            .to_string(),
        ),
        _ => None,
    }
}

/// What the hook prints for a `PermissionRequest` decision.
pub fn hook_output(decision: Decision) -> Option<String> {
    let behavior = match decision {
        Decision::Allow => "allow",
        Decision::Deny => "deny",
        Decision::None | Decision::AllowAlways => return None,
    };
    let mut d = serde_json::json!({ "behavior": behavior });
    if decision == Decision::Deny {
        d["message"] = serde_json::Value::String("Denied from SeeAgents".into());
    }
    Some(
        serde_json::json!({
            "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": d }
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow() -> Reply {
        Reply {
            decision: Decision::Allow,
            answers: None,
        }
    }
    fn deny() -> Reply {
        Reply {
            decision: Decision::Deny,
            answers: None,
        }
    }

    fn ask_input() -> serde_json::Value {
        serde_json::json!({ "questions": [
            { "question": "Which color?", "header": "Color", "multiSelect": false,
              "options": [{ "label": "Red", "description": "warm" }, { "label": "Blue", "description": "cool" }] },
            { "question": "Which parts?", "header": "Parts", "multiSelect": true,
              "options": [{ "label": "A", "description": "" }, { "label": "B", "description": "" }, { "label": "C", "description": "" }] }
        ]})
    }

    #[tokio::test]
    async fn questions_are_answered_only_with_their_own_choices() {
        let req = HookRequest {
            provider: "claude".into(),
            session_id: "q1".into(),
            tool_name: ASK_TOOL.into(),
            tool_input: ask_input(),
            cwd: None,
            force_wait: true,
        };
        let waiting = tokio::spawn(request(req, true));
        let mut listed = None;
        for _ in 0..50 {
            if let Some(a) = pending().into_iter().find(|a| a.session_id == "q1") {
                listed = Some(a);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let a = listed.expect("listed");
        let qs = a.questions.clone().expect("questions");
        assert_eq!(qs.len(), 2);
        assert!(qs[1].multi_select);
        assert_eq!(a.detail, "Which color?\nWhich parts?");
        assert!(!a.allow_always);
        assert!(
            !answer(
                &a.id,
                Reply {
                    decision: Decision::AllowAlways,
                    answers: None
                }
            )
            .await
        );
        let with = |pairs: &[(&str, &str)]| Reply {
            decision: Decision::Allow,
            answers: Some(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        };
        assert!(!answer(&a.id, allow()).await, "an allow without answers");
        assert!(
            !answer(&a.id, with(&[("Which color?", "Red")])).await,
            "every question"
        );
        assert!(
            !answer(
                &a.id,
                with(&[("Which color?", "Green"), ("Which parts?", "A")])
            )
            .await,
            "own choices"
        );
        assert!(
            !answer(
                &a.id,
                with(&[("Which color?", "Red, Blue"), ("Which parts?", "A")])
            )
            .await,
            "one pick"
        );
        let good = with(&[("Which color?", "Blue"), ("Which parts?", "A, C")]);
        assert!(answer(&a.id, good.clone()).await);
        let (reply, _) = waiting.await.unwrap();
        assert_eq!(reply, good);
        let out: serde_json::Value =
            serde_json::from_str(&hook_output_for("PreToolUse", &ask_input(), &reply).unwrap())
                .unwrap();
        let h = &out["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PreToolUse");
        assert_eq!(h["permissionDecision"], "allow");
        assert_eq!(h["updatedInput"]["questions"], ask_input()["questions"]);
        assert_eq!(h["updatedInput"]["answers"]["Which parts?"], "A, C");
    }

    #[test]
    fn odd_questions_and_unanswered_ones_stay_in_the_terminal() {
        assert!(questions_of(&serde_json::json!({ "questions": [] })).is_none());
        assert!(
            questions_of(&serde_json::json!({ "questions": [
                { "question": "Only one?", "options": [{ "label": "Yes" }] }
            ]}))
            .is_none(),
            "a single choice"
        );
        assert!(hook_output_for("PreToolUse", &ask_input(), &Reply::NONE).is_none());
        let deny: serde_json::Value =
            serde_json::from_str(&hook_output_for("PreToolUse", &ask_input(), &deny()).unwrap())
                .unwrap();
        assert_eq!(deny["hookSpecificOutput"]["permissionDecision"], "deny");
        // A plain permission request keeps its old shape.
        let p: serde_json::Value = serde_json::from_str(
            &hook_output_for("PermissionRequest", &serde_json::Value::Null, &allow()).unwrap(),
        )
        .unwrap();
        assert_eq!(p["hookSpecificOutput"]["decision"]["behavior"], "allow");
    }

    #[tokio::test]
    async fn waits_for_an_answer_and_lists_it_meanwhile() {
        let req = HookRequest {
            provider: "claude".into(),
            session_id: "s1".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({ "command": "rm -rf dist" }),
            cwd: Some("/w/app".into()),
            force_wait: true,
        };
        let waiting = tokio::spawn(request(req, true));
        let mut id = None;
        for _ in 0..50 {
            if let Some(a) = pending().into_iter().find(|a| a.session_id == "s1") {
                id = Some(a.id.clone());
                assert_eq!(
                    (a.tool.as_str(), a.detail.as_str()),
                    ("Bash", "rm -rf dist")
                );
                assert_eq!(a.project.as_deref(), Some("app"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let id = id.expect("listed");
        assert!(answer(&id, deny()).await);
        assert!(!answer(&id, allow()).await, "only once");
        let (reply, _) = waiting.await.unwrap();
        assert_eq!(reply.decision, Decision::Deny);
        assert!(pending().iter().all(|a| a.id != id));
    }

    #[tokio::test]
    async fn a_waiter_that_gives_up_leaves_the_list() {
        let req = HookRequest {
            provider: "claude".into(),
            session_id: "s4".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({ "command": "ls" }),
            cwd: None,
            force_wait: true,
        };
        let waiting = tokio::spawn(request(req, true));
        let mut id = None;
        for _ in 0..50 {
            if let Some(a) = pending().into_iter().find(|a| a.session_id == "s4") {
                id = Some(a.id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let id = id.expect("listed");
        waiting.abort();
        let _ = waiting.await;
        assert!(pending().iter().all(|a| a.id != id), "gone with its waiter");
        assert!(!answer(&id, deny()).await);
    }

    #[tokio::test]
    async fn no_phone_means_no_wait() {
        let req = HookRequest {
            provider: "claude".into(),
            session_id: "s2".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::Value::Null,
            cwd: None,
            force_wait: true,
        };
        assert_eq!(request(req, false).await.0, Reply::NONE);
    }

    #[tokio::test]
    async fn long_commands_are_never_offered_to_the_phone() {
        let req = HookRequest {
            provider: "claude".into(),
            session_id: "s3".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({ "command": format!("echo ok; {}", "x".repeat(MAX_DETAIL)) }),
            cwd: None,
            force_wait: true,
        };
        let (reply, listed) = request(req, true).await;
        assert_eq!(reply, Reply::NONE);
        assert!(listed.is_none());
    }

    #[tokio::test]
    async fn owned_asks_are_answered_once_and_cleared_with_their_session() {
        use std::sync::{Arc, Mutex as M};
        let got: Arc<M<Vec<Reply>>> = Arc::default();
        let responder = |got: &Arc<M<Vec<Reply>>>| -> Responder {
            let got = got.clone();
            Box::new(move |r| {
                Box::pin(async move {
                    got.lock().unwrap().push(r);
                    true
                })
            })
        };
        let input = serde_json::json!({ "command": "touch b.txt" });
        let ask = |session: &'static str| Ask {
            provider: "claude",
            session_id: session,
            tool: "Bash",
            detail: None,
            input: &input,
            questions: None,
            allow_always: false,
            cwd: Some("/w/app"),
        };
        let id = open_owned(ask("own-1"), responder(&got));
        let a = owned_for("claude", "own-1").pop().expect("listed");
        assert_eq!((a.source, a.detail.as_str()), (OWNED, "touch b.txt"));
        assert_eq!(a.project.as_deref(), Some("app"));
        assert!(waiting("claude", "own-1"));
        assert!(!answer(&id, Reply::NONE).await, "nobody may answer 'none'");
        assert!(
            !answer(
                &id,
                Reply {
                    decision: Decision::AllowAlways,
                    answers: None
                }
            )
            .await,
            "the provider did not offer a session approval"
        );
        assert!(answer(&id, deny()).await);
        assert!(!answer(&id, allow()).await, "only once");
        assert_eq!(*got.lock().unwrap(), vec![deny()]);
        assert!(!waiting("claude", "own-1"));

        // Cleared with its turn or process: the responder never runs.
        let a2 = open_owned(ask("own-2"), responder(&got));
        let a3 = open_owned(ask("own-2"), responder(&got));
        clear_owned("claude", Some("own-2"));
        assert!(!answer(&a2, allow()).await && !answer(&a3, allow()).await);
        assert_eq!(got.lock().unwrap().len(), 1);

        // Withdrawn by the agent.
        let a4 = open_owned(ask("own-3"), responder(&got));
        close_owned(&a4);
        assert!(owned_for("claude", "own-3").is_empty());
    }

    #[tokio::test]
    async fn a_request_too_long_to_show_can_only_be_denied() {
        let open = |command: String| {
            open_owned(
                Ask {
                    provider: "claude",
                    session_id: "owned-too-long",
                    tool: "Bash",
                    detail: None,
                    input: &serde_json::json!({ "command": command }),
                    questions: None,
                    allow_always: true,
                    cwd: None,
                },
                Box::new(|_| Box::pin(async { true })),
            )
        };
        let allow = || Reply {
            decision: Decision::Allow,
            answers: None,
        };
        // Longer than a phone notice shows, but shown in full in its pane.
        let shown = open("echo ok; ".repeat(2000) + "rm -rf ~");
        let listed = owned_for("claude", "owned-too-long").pop().unwrap();
        assert!(!listed.truncated && listed.detail.ends_with("rm -rf ~"));
        assert_eq!(
            answer_result(&shown, allow()).await,
            AnswerResult::Delivered
        );
        let cut = open("a b ".repeat(OWNED_DETAIL));
        let listed = owned_for("claude", "owned-too-long").pop().unwrap();
        assert!(listed.truncated && !listed.allow_always);
        assert_eq!(answer_result(&cut, allow()).await, AnswerResult::NotFound);
        assert_eq!(answer_result(&cut, deny()).await, AnswerResult::Delivered);
    }

    #[tokio::test]
    async fn answer_waits_for_delivery_and_reports_failure() {
        let (started, waiting) = oneshot::channel();
        let (finish, result) = oneshot::channel();
        let id = open_owned(
            Ask {
                provider: "claude",
                session_id: "owned-write-failure",
                tool: "Read",
                detail: None,
                input: &serde_json::Value::Null,
                questions: None,
                allow_always: false,
                cwd: None,
            },
            Box::new(move |_| {
                Box::pin(async move {
                    let _ = started.send(());
                    result.await.unwrap_or(false)
                })
            }),
        );
        let answering = id.clone();
        let task = tokio::spawn(async move { answer_result(&answering, deny()).await });
        waiting.await.unwrap();
        assert!(!task.is_finished());
        assert!(
            owned_for("claude", "owned-write-failure")
                .iter()
                .any(|a| a.id == id)
        );
        finish.send(false).unwrap();
        assert_eq!(task.await.unwrap(), AnswerResult::DeliveryFailed);
        assert!(
            owned_for("claude", "owned-write-failure")
                .iter()
                .any(|a| a.id == id)
        );
        assert_eq!(
            answer_result(&id, deny()).await,
            AnswerResult::DeliveryFailed
        );
        clear_owned("claude", Some("owned-write-failure"));
    }

    #[tokio::test]
    async fn skipping_a_session_answers_its_permission_asks_but_not_its_questions() {
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = |got: std::sync::Arc<std::sync::Mutex<Vec<Decision>>>| -> Responder {
            Box::new(move |r: Reply| {
                got.lock().unwrap().push(r.decision);
                Box::pin(async { true })
            })
        };
        let input = serde_json::json!({ "command": "ls" });
        let base = "q".repeat(120);
        let session = format!("{base}1");
        let other = format!("{base}2");
        let q_input = ask_input();
        for (id, tool, args) in [
            (&session, "Bash", &input),
            (&session, "ExitPlanMode", &input),
            (&session, ASK_TOOL, &q_input),
            (&base, "Bash", &input),
            (&other, "Bash", &input),
        ] {
            open_owned(
                Ask {
                    provider: "claude",
                    session_id: id,
                    tool,
                    input: args,
                    questions: None,
                    detail: None,
                    allow_always: true,
                    cwd: None,
                },
                sink(got.clone()),
            );
        }
        let mode = |value: &str| {
            crate::sessions::perm::set(
                crate::models::ProviderKind::Claude,
                &session,
                [("mode".to_owned(), value.to_owned())].into(),
            )
            .unwrap();
        };
        mode("bypassPermissions");
        mode("manual");
        // A queued auto-answer must leave the responder available after revocation.
        tokio::task::yield_now().await;
        assert!(got.lock().unwrap().is_empty());
        mode("bypassPermissions");
        for _ in 0..50 {
            if !got.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(*got.lock().unwrap(), vec![Decision::Allow]);
        let left = owned_for("claude", &session);
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|a| a.questions.is_some()));
        assert!(left.iter().any(|a| a.tool == "ExitPlanMode"));
        assert_eq!(owned_for("claude", &base).len(), 1);
        assert_eq!(owned_for("claude", &other).len(), 1);
        for id in [&base, &session, &other] {
            clear_owned("claude", Some(id));
        }
    }

    #[tokio::test]
    async fn owned_questions_take_typed_answers() {
        let input = ask_input();
        let id = open_owned(
            Ask {
                provider: "claude",
                session_id: "own-q",
                tool: ASK_TOOL,
                detail: None,
                input: &input,
                questions: None,
                allow_always: true,
                cwd: None,
            },
            Box::new(|_| Box::pin(async { true })),
        );
        let a = owned_for("claude", "own-q").pop().unwrap();
        assert!(a.questions.as_ref().unwrap().iter().all(|q| q.other));
        assert_eq!(a.detail, "Which color?\nWhich parts?");
        assert!(!a.allow_always);
        assert!(
            !answer(
                &id,
                Reply {
                    decision: Decision::AllowAlways,
                    answers: None
                }
            )
            .await
        );
        let typed = Reply {
            decision: Decision::Allow,
            answers: Some(
                [("Which color?", "Green"), ("Which parts?", "A, my own")]
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        };
        assert!(!answer(&id, allow()).await, "answers needed");
        assert!(answer(&id, typed).await);
    }

    #[test]
    fn masked_question_fields_keep_distinct_answers() {
        let markers = ["fixture-alpha", "fixture-beta"];
        let hidden = |s: &str| format!("password={s}");
        let raw: Vec<Question> = markers
            .iter()
            .map(|m| Question {
                question: hidden(m),
                header: hidden(m),
                multi_select: false,
                other: false,
                options: markers
                    .iter()
                    .map(|v| QuestionOption {
                        label: hidden(v),
                        description: hidden(v),
                    })
                    .collect(),
            })
            .collect();
        let shown = display_questions(&raw);
        let json = serde_json::to_string(&shown).unwrap();
        assert!(markers.iter().all(|m| !json.contains(m)));
        assert_eq!(display_questions(&shown), shown);
        assert_ne!(shown[0].question, shown[1].question);
        assert_ne!(shown[0].options[0].label, shown[0].options[1].label);
        let selected = shown
            .iter()
            .map(|q| (q.question.clone(), q.options[1].label.clone()))
            .collect();
        let answers = original_answers(&raw, &selected).unwrap();
        for q in &raw {
            assert_eq!(answers[&q.question], q.options[1].label);
        }
        // A card shown before `privacy.redactSecrets` was switched still answers.
        for mask in [crate::board::redact::redact_always, str::to_owned] {
            let earlier = display_questions_with(&raw, mask);
            let selected = earlier
                .iter()
                .map(|q| (q.question.clone(), q.options[1].label.clone()))
                .collect();
            let answers = original_answers(&raw, &selected).unwrap();
            for q in &raw {
                assert_eq!(answers[&q.question], q.options[1].label);
            }
        }
    }

    #[test]
    fn multi_select_labels_may_contain_the_separator() {
        let raw = vec![Question {
            question: "Which?".into(),
            header: String::new(),
            multi_select: true,
            other: false,
            options: ["Red, green", "Red", "Blue"]
                .iter()
                .map(|l| QuestionOption {
                    label: (*l).into(),
                    description: String::new(),
                })
                .collect(),
        }];
        let ask = |answer: &str| {
            original_answers(
                &raw,
                &[("Which?".to_owned(), answer.to_owned())]
                    .into_iter()
                    .collect(),
            )
            .map(|a| a["Which?"].clone())
        };
        for answer in ["Red, green", "Red, green, Blue", "Red, Blue", "Red"] {
            assert_eq!(ask(answer).as_deref(), Some(answer));
        }
        for wrong in ["Red, ", "Green", "", "Red, green, Purple"] {
            assert_eq!(ask(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn file_changes_show_their_content() {
        let write = detail_of(
            "Write",
            &serde_json::json!({ "file_path": "/w/a.sh", "content": "rm -rf ~" }),
        );
        assert_eq!(write, "/w/a.sh\nrm -rf ~");
        let edit = detail_of(
            "Edit",
            &serde_json::json!({ "file_path": "/w/b.rs", "old_string": "a", "new_string": "b" }),
        );
        assert_eq!(edit, "/w/b.rs\n- a\n+ b");
        let multi = detail_of(
            "MultiEdit",
            &serde_json::json!({ "file_path": "/w/c.rs", "edits": [{ "old_string": "x", "new_string": "y" }] }),
        );
        assert_eq!(multi, "/w/c.rs\n- x\n+ y");
        let replace =
            serde_json::json!({"old_string": "x", "new_string": "y", "replace_all": true});
        assert!(detail_of("Edit", &replace).contains("replace_all: true"));
        assert_eq!(
            detail_of(
                "MultiEdit",
                &serde_json::json!({"edits": [replace, {"old_string":"a","new_string":"b"}]})
            ),
            "\nreplace_all: true\n- x\n+ y\n- a\n+ b"
        );
    }

    #[test]
    fn hook_output_shapes() {
        assert!(hook_output(Decision::None).is_none());
        let allow: serde_json::Value =
            serde_json::from_str(&hook_output(Decision::Allow).unwrap()).unwrap();
        assert_eq!(allow["hookSpecificOutput"]["decision"]["behavior"], "allow");
        let deny: serde_json::Value =
            serde_json::from_str(&hook_output(Decision::Deny).unwrap()).unwrap();
        assert_eq!(
            deny["hookSpecificOutput"]["hookEventName"],
            "PermissionRequest"
        );
        assert_eq!(deny["hookSpecificOutput"]["decision"]["behavior"], "deny");
    }
}
