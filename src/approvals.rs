//! Permission requests answered from SeeAgents (phone or desktop) — docs/MOBILE.md stage 4.
//!
//! Claude Code runs `seeagents approve-hook` for every `PermissionRequest` (installed
//! only when `phoneApprovals` is on). The hook posts the request here and waits. When
//! the user is at the computer (input idle under two minutes) nothing waits: the hook
//! returns at once and Claude Code shows its own prompt as usual. When the user is
//! away, the request is listed for paired phones (and the desktop UI) until someone
//! answers or it times out; then Claude Code asks in its own window.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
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
    answer: Option<oneshot::Sender<Decision>>,
    created: Instant,
}

fn table() -> &'static Mutex<HashMap<String, Pending>> {
    static T: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One line describing what the tool wants to do.
fn detail_of(tool: &str, input: &serde_json::Value) -> String {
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
pub async fn request(req: HookRequest, has_phone: bool) -> (Decision, Option<Approval>) {
    if !has_phone {
        return (Decision::None, None);
    }
    if !req.force_wait {
        let away = idle_seconds()
            .await
            .is_some_and(|s| s >= AWAY_AFTER.as_secs());
        if !away {
            return (Decision::None, None);
        }
    }
    // The phone shows the whole command. Anything too long to read on a phone is not
    // offered there at all: Claude Code asks in its own window instead.
    let raw = detail_of(&req.tool_name, &req.tool_input);
    if raw.chars().count() > MAX_DETAIL {
        return (Decision::None, None);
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
    let decision = tokio::time::timeout(MAX_WAIT, rx)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Decision::None);
    (decision, Some(approval))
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

/// Answer one request. `false` when it is unknown or already answered.
pub fn answer(id: &str, decision: Decision) -> bool {
    let sender = table()
        .lock()
        .ok()
        .and_then(|mut t| t.get_mut(id).and_then(|p| p.answer.take()));
    match sender {
        Some(tx) => tx.send(decision).is_ok(),
        None => false,
    }
}

/// What the hook prints for Claude Code.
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
        assert!(answer(&id, Decision::Deny));
        assert!(!answer(&id, Decision::Allow), "only once");
        let (decision, _) = waiting.await.unwrap();
        assert_eq!(decision, Decision::Deny);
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
        assert!(!answer(&id, Decision::Deny));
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
        assert_eq!(request(req, false).await.0, Decision::None);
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
        let (decision, listed) = request(req, true).await;
        assert_eq!(decision, Decision::None);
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
