//! Allow / Deny from a phone's lock screen.
//!
//! A push about a waiting permission request may carry two action buttons. Only requests
//! that are explicitly recognized read-only tools get them. Shell commands, edits and
//! unknown tools are shown without buttons, so
//! the user opens the app and reads it first. Questions always need the app.
//!
//! The buttons work with a one-time ticket minted per phone and request, sealed inside the
//! push (only that phone can read it) and valid for [`TTL`]. The service worker answers
//! with an ordinary sealed request (`POST /api/phone/approve`, same clock and replay rules
//! as every phone request); the ticket binds it to exactly that request and phone.

use crate::approvals::Approval;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// How long a lock-screen answer stays valid after the push.
pub const TTL: Duration = Duration::from_secs(5 * 60);
/// Most tickets kept at once (old ones are dropped first).
const MAX_TICKETS: usize = 256;

struct Ticket {
    device: String,
    approval: String,
    expires: Instant,
}

fn tickets() -> &'static Mutex<HashMap<String, Ticket>> {
    static T: OnceLock<Mutex<HashMap<String, Ticket>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A fresh ticket for answering `approval` from `device`'s lock screen.
pub fn mint(device: &str, approval: &str) -> String {
    let ticket = crate::phone_crypto::b64(&crate::phone_crypto::random_bytes::<18>());
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    t.retain(|_, k| k.expires > now);
    if t.len() >= MAX_TICKETS
        && let Some(oldest) = t
            .iter()
            .min_by_key(|(_, k)| k.expires)
            .map(|(id, _)| id.clone())
    {
        t.remove(&oldest);
    }
    t.insert(
        ticket.clone(),
        Ticket {
            device: device.to_owned(),
            approval: approval.to_owned(),
            expires: now + TTL,
        },
    );
    ticket
}

/// Use a ticket once: `true` when it was minted for this device and request and has
/// not expired. A ticket is gone after the first try, right or wrong.
pub fn redeem(device: &str, ticket: &str, approval: &str) -> bool {
    let mut t = tickets().lock().unwrap_or_else(|e| e.into_inner());
    match t.remove(ticket) {
        Some(k) => k.device == device && k.approval == approval && k.expires > Instant::now(),
        None => false,
    }
}

/// Only explicit read-only tools get lock-screen buttons. Approval details are
/// display summaries, not executable syntax: never infer safety of a command,
/// edit, or unknown provider tool from its abbreviated text.
pub fn quick_ok(a: &Approval) -> bool {
    a.provider == "claude"
        && a.questions.is_none()
        // Search summaries omit either the pattern or the search directory.
        && a.tool == "Read"
        && !a.detail.is_empty()
        && a.detail.chars().count() <= 70
        && !a.detail.contains(['\n', '\r', '…', '⚠'])
        && !a.detail.contains("[REDACTED]")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(tool: &str, detail: &str) -> Approval {
        Approval {
            id: "a1".into(),
            source: "owned",
            provider: "claude".into(),
            session_id: "s".into(),
            tool: tool.into(),
            detail: detail.into(),
            project: None,
            created_at: chrono::Utc::now(),
            questions: None,
            allow_always: false,
            truncated: false,
        }
    }

    #[test]
    fn only_explicit_read_tools_get_buttons() {
        assert!(quick_ok(&ask("Read", "src/main.rs")));
        for tool in [
            "Glob",
            "Grep",
            "Bash",
            "Shell",
            "Edit",
            "Write",
            "Unknown",
            "apply_patch",
            "AskUserQuestion",
        ] {
            assert!(!quick_ok(&ask(tool, "src/main.rs")), "{tool}");
        }
        for detail in ["", "file…", "⚠ external", "file\nother", "[REDACTED]"] {
            assert!(!quick_ok(&ask("Read", detail)));
        }
        let mut q = ask("Read", "file");
        q.questions = Some(Vec::new());
        assert!(!quick_ok(&q));
    }

    #[test]
    fn tickets_are_single_use_and_bound_to_device_and_request() {
        let t = mint("p_1", "req-1");
        assert!(!redeem("p_2", &t, "req-1"), "another phone");
        assert!(!redeem("p_1", &t, "req-1"), "spent by the wrong try");
        let t = mint("p_1", "req-1");
        assert!(!redeem("p_1", &t, "req-2"), "another request");
        let t = mint("p_1", "req-1");
        assert!(redeem("p_1", &t, "req-1"));
        assert!(!redeem("p_1", &t, "req-1"), "once");
        let t = mint("p_1", "req-1");
        tickets().lock().unwrap().get_mut(&t).unwrap().expires = Instant::now();
        assert!(!redeem("p_1", &t, "req-1"), "expired");
    }
}
