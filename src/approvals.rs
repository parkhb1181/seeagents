//! Permission requests answered from SeeAgents (phone or desktop) — docs/MOBILE.md stage 4.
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

#[derive(Debug, Clone, Serialize)]
pub struct Approval {
    pub id: String,
    pub provider: String,
    pub session_id: String,
    pub tool: String,
    /// The command or file the tool wants (redacted, short).
    pub detail: String,
    pub project: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// For `AskUserQuestion`: the questions and their choices, to answer with buttons.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<Question>>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    #[serde(rename = "multiSelect")]
    pub multi_select: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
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

struct Pending {
    approval: Approval,
    answer: Option<oneshot::Sender<Reply>>,
    created: Instant,
}

fn table() -> &'static Mutex<HashMap<String, Pending>> {
    static T: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One line describing what the tool wants to do.
fn detail_of(tool: &str, input: &serde_json::Value) -> String {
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
    if let (Some(old), Some(new)) = (pick("old_string"), pick("new_string")) {
        return format!(
            "{path}\n- {}\n+ {}",
            old.replace('\n', "\n- "),
            new.replace('\n', "\n+ ")
        );
    }
    if let Some(edits) = input.get("edits").and_then(|e| e.as_array()) {
        let mut out = path;
        for e in edits {
            let s = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "\n- {}\n+ {}",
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
            })
        })
        .collect()
}

/// Whether `answers` answers every question with its own choices (several, joined by
/// ", ", only where the question allows it).
fn answers_fit(questions: &[Question], answers: &BTreeMap<String, String>) -> bool {
    answers.len() == questions.len()
        && questions.iter().all(|q| {
            let Some(picked) = answers.get(&q.question) else {
                return false;
            };
            let labels: Vec<&str> = if q.multi_select {
                picked.split(", ").collect()
            } else {
                vec![picked.as_str()]
            };
            !labels.is_empty()
                && labels
                    .iter()
                    .all(|l| q.options.iter().any(|o| o.label == *l))
        })
}

fn project_of(cwd: Option<&str>) -> Option<String> {
    cwd.and_then(|c| c.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(60).collect())
}

/// Seconds since the last keyboard or mouse input (macOS); `None` when unknown.
pub async fn idle_seconds() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let out = tokio::process::Command::new("/usr/sbin/ioreg")
            .args(["-c", "IOHIDSystem", "-d", "4"])
            .output()
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
        let ns: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
        Some(ns / 1_000_000_000)
    }
    #[cfg(not(target_os = "macos"))]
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
        provider: req.provider.chars().take(20).collect(),
        session_id: req.session_id.chars().take(120).collect(),
        tool: crate::board::redact::summary(&req.tool_name, 60),
        detail,
        project: project_of(req.cwd.as_deref()),
        created_at: chrono::Utc::now(),
        questions,
    };
    let (tx, rx) = oneshot::channel();
    // Removed from the list however this ends — answered, timed out, or the hook gave up
    // (its HTTP request dropped this future): nobody may answer a request no one waits for.
    let _listed = Listed(approval.id.clone());
    if let Ok(mut t) = table().lock() {
        t.retain(|_, p| p.created.elapsed() < MAX_WAIT * 2);
        t.insert(
            approval.id.clone(),
            Pending {
                approval: approval.clone(),
                answer: Some(tx),
                created: Instant::now(),
            },
        );
    }
    let reply = tokio::time::timeout(MAX_WAIT, rx)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Reply::NONE);
    (reply, Some(approval))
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

/// Requests waiting for an answer, oldest first.
pub fn pending() -> Vec<Approval> {
    let mut list: Vec<Approval> = table()
        .lock()
        .map(|t| t.values().map(|p| p.approval.clone()).collect())
        .unwrap_or_default();
    list.sort_by_key(|a| a.created_at);
    list
}

/// Answer one request. `false` when it is unknown, already answered, or the answers do
/// not fit its questions (a question can only be answered with its own choices).
pub fn answer(id: &str, reply: Reply) -> bool {
    let sender = table().lock().ok().and_then(|mut t| {
        let p = t.get_mut(id)?;
        let fits = match (&p.approval.questions, reply.decision, &reply.answers) {
            (Some(q), Decision::Allow, Some(a)) => answers_fit(q, a),
            (Some(_), Decision::Allow, None) => false,
            (None, _, Some(_)) => false,
            _ => true,
        };
        if fits { p.answer.take() } else { None }
    });
    match sender {
        Some(tx) => tx.send(reply).is_ok(),
        None => false,
    }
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
        Decision::None => return None,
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
        let with = |pairs: &[(&str, &str)]| Reply {
            decision: Decision::Allow,
            answers: Some(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        };
        assert!(!answer(&a.id, allow()), "an allow without answers");
        assert!(
            !answer(&a.id, with(&[("Which color?", "Red")])),
            "every question"
        );
        assert!(
            !answer(
                &a.id,
                with(&[("Which color?", "Green"), ("Which parts?", "A")])
            ),
            "own choices"
        );
        assert!(
            !answer(
                &a.id,
                with(&[("Which color?", "Red, Blue"), ("Which parts?", "A")])
            ),
            "one pick"
        );
        let good = with(&[("Which color?", "Blue"), ("Which parts?", "A, C")]);
        assert!(answer(&a.id, good.clone()));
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
        assert!(answer(&id, deny()));
        assert!(!answer(&id, allow()), "only once");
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
        assert!(!answer(&id, deny()));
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
