//! A session's live feed (the reply as it is written) for a paired phone.
//!
//! The desktop UI follows `GET /api/sessions/{provider}/{id}/live` (Server-Sent Events).
//! A phone cannot hold that open through the relay, whose requests are short, so it asks
//! with an ordinary sealed request instead: `GET /api/sessions/{p}/{id}/live` starts (or
//! renews) a watch for that phone, and the snapshots travel on the phone's encrypted
//! event channel as `live` events, sealed for that phone only. A watch ends after
//! [`TTL`] without a renewal, when the phone asks for another session (one per phone), or
//! with `?stop=1`. The same redaction applies as on the desktop feed.

use crate::models::ProviderKind;
use crate::remote::PhoneEvent;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::broadcast, task::JoinHandle};

/// A watch the phone does not renew within this long ends.
pub const TTL: Duration = Duration::from_secs(45);
/// At most this many frames a second (the relay carries them all).
const FRAME_GAP: Duration = Duration::from_millis(250);
/// The longest reply text sent; the transcript has the rest once it is written.
const MAX_TEXT: usize = 96 * 1024;

/// A phone's watch: the session it follows (`provider`, `id`) and its task.
type Watch = (String, String, JoinHandle<()>);

fn watches() -> &'static Mutex<HashMap<String, Watch>> {
    static W: OnceLock<Mutex<HashMap<String, Watch>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn provider_of(raw: &str) -> Option<ProviderKind> {
    match raw {
        "claude" => Some(ProviderKind::Claude),
        "codex" => Some(ProviderKind::Codex),
        "antigravity" => Some(ProviderKind::Antigravity),
        _ => None,
    }
}

/// Stop `device`'s watch, if any.
pub fn stop(device: &str) {
    if let Some(task) = watches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(device)
    {
        task.2.abort();
    }
}

/// End every watch `keep(device, provider, id)` refuses (a session no longer shared
/// with phones in local session mode).
pub fn retain(keep: impl Fn(&str, &str, &str) -> bool) {
    watches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|device, (provider, id, task)| {
            let kept = keep(device, provider, id);
            if !kept {
                task.abort();
            }
            kept
        });
}

/// Start (or renew) `device`'s watch of one session; the current snapshot goes out at
/// once. Replaces a watch of another session.
pub fn watch(
    events: broadcast::Sender<PhoneEvent>,
    device: &str,
    provider: ProviderKind,
    provider_name: &str,
    id: &str,
    subscription: String,
) -> Value {
    let mut rx = crate::sessions::owned::live::subscribe(provider, id);
    let device_owned = device.to_owned();
    let provider_name = provider_name.to_owned();
    let id = id.to_owned();
    let watched = (provider_name.clone(), id.clone());
    let frame = move |seq: u64, mut snap: crate::sessions::owned::live::Snapshot| {
        let privacy = crate::settings::current().privacy;
        if privacy.redact_secrets {
            crate::server::redact_live_text(&mut snap);
        }
        let mut data = json!({ "provider": provider_name, "id": id, "subscription": subscription, "seq": seq, "snap": snap });
        if !privacy.redact_secrets
            && !snap.message_complete
            && ((snap.running && !snap.done) || snap.end_reason == Some("interrupted"))
        {
            data["partial"] = Value::Bool(true);
        }
        cap_text(&mut data);
        data
    };
    let send = move |data| {
        let _ = events.send(PhoneEvent {
            kind: "live",
            data,
            push: false,
            device: Some(device_owned.clone()),
        });
    };
    // The RPC and event channel carry the same initial frame. Either can win.
    let mut first = frame(1, rx.borrow_and_update().clone());
    send(first.clone());
    protect_frame(&mut first, crate::settings::current().privacy);
    let task = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + TTL;
        let mut seq = 1;
        loop {
            tokio::select! {
                changed = rx.changed() => if changed.is_err() { return },
                _ = tokio::time::sleep_until(deadline) => return,
            }
            tokio::time::sleep(FRAME_GAP).await;
            seq += 1;
            send(frame(seq, rx.borrow_and_update().clone()));
        }
    });
    let mut watches = watches().lock().unwrap_or_else(|e| e.into_inner());
    watches.retain(|_, (_, _, task)| !task.is_finished());
    if let Some(old) = watches.insert(device.to_owned(), (watched.0, watched.1, task)) {
        old.2.abort();
    }
    first
}

/// Recheck the serialized display fields, leaving session, tool and approval IDs intact.
pub(crate) fn protect_frame(data: &mut Value, privacy: crate::settings::PrivacySettings) {
    use crate::board::redact::phone_text;
    let partial = data
        .as_object_mut()
        .and_then(|o| o.remove("partial"))
        .is_some();
    if !privacy.redact_secrets && !privacy.mask {
        return;
    }
    let snap = &mut data["snap"];
    if partial && let Value::String(text) = &mut snap["text"] {
        crate::server::hold_partial_word(text);
    }
    let protect = |obj: &mut Value, fields: &[&str]| {
        for field in fields {
            if let Some(Value::String(text)) = obj.get_mut(*field) {
                phone_text(text, privacy);
            }
        }
    };
    protect(snap, &["text", "suggestion"]);
    protect(&mut snap["user"], &["text"]);
    if let Some(steps) = snap.get_mut("plan").and_then(Value::as_array_mut) {
        for step in steps {
            protect(step, &["text"]);
        }
    }
    if let Some(tools) = snap.get_mut("running_tools").and_then(Value::as_array_mut) {
        for tool in tools {
            protect(tool, &["name", "message"]);
        }
    }
    if let Some(approvals) = snap.get_mut("approvals").and_then(Value::as_array_mut) {
        for approval in approvals {
            protect(approval, &["tool", "detail", "project"]);
            if let Some(qs) = approval.get_mut("questions")
                && let Ok(raw) =
                    serde_json::from_value::<Vec<crate::approvals::Question>>(qs.take())
            {
                *qs = json!(crate::approvals::display_questions_with(&raw, |s| {
                    let mut text = s.to_owned();
                    phone_text(&mut text, privacy);
                    text
                }));
            }
        }
    }
}

/// Keep the start of a very long reply (it only grows at the end) and say it was cut.
fn cap_text(data: &mut Value) {
    let Some(text) = data["snap"]["text"].as_str() else {
        return;
    };
    if text.len() <= MAX_TEXT {
        return;
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = text[..end].to_owned();
    data["snap"]["text"] = Value::String(cut);
    data["cut"] = Value::Bool(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn steps_are_masked_when_they_leave_not_only_when_they_came() {
        let secret = format!("sk-ant-api03-{}", "Ab1".repeat(20));
        let step = crate::board::plan::Step {
            id: None,
            text: format!("Use {secret} for a@example.com"),
            status: "running",
        };
        let mut snap = crate::sessions::owned::live::Snapshot::default();
        snap.plan = Some(vec![step]);
        crate::server::redact_live_text(&mut snap);
        assert!(!snap.plan.as_ref().unwrap()[0].text.contains(&secret));
        let mut frame = json!({ "snap": { "plan": [{ "text": "Mail a@example.com" }] } });
        let privacy = crate::settings::PrivacySettings {
            mask: true,
            ..Default::default()
        };
        protect_frame(&mut frame, privacy);
        assert!(
            !frame["snap"]["plan"][0]["text"]
                .as_str()
                .unwrap()
                .contains("a@example.com")
        );
    }

    #[test]
    fn long_replies_are_cut_on_a_char_boundary() {
        let mut data = json!({ "snap": { "text": "가".repeat(MAX_TEXT) } });
        cap_text(&mut data);
        let text = data["snap"]["text"].as_str().unwrap();
        assert!(text.len() <= MAX_TEXT);
        assert_eq!(data["cut"], true);
        let mut short = json!({ "snap": { "text": "hi" } });
        cap_text(&mut short);
        assert!(short.get("cut").is_none());
    }

    #[tokio::test]
    async fn a_watch_sends_the_current_snapshot_to_its_phone_only() {
        let (tx, mut rx) = broadcast::channel(8);
        let first = watch(
            tx,
            "p_live_test",
            ProviderKind::Claude,
            "claude",
            "live-test-1",
            "watch-1".into(),
        );
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("a frame")
            .expect("open");
        assert_eq!(first, ev.data);
        assert_eq!(ev.data["subscription"], "watch-1");
        assert_eq!(ev.data["seq"], 1);
        assert_eq!(ev.kind, "live");
        assert_eq!(ev.device.as_deref(), Some("p_live_test"));
        assert_eq!(ev.data["id"], "live-test-1");
        crate::sessions::owned::live::apply(
            ProviderKind::Claude,
            "live-test-1",
            crate::sessions::owned::live::Ev::Append {
                seg: None,
                text: "streamed reply ".into(),
            },
        );
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.data["snap"]["text"], "streamed reply ");
        assert_eq!(ev.data["seq"], 2);
        assert_eq!(ev.data["snap"]["running"], true);
        crate::sessions::owned::live::ended(ProviderKind::Claude, "live-test-1");
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.data["snap"]["done"], true);
        stop("p_live_test");
        assert!(!watches().lock().unwrap().contains_key("p_live_test"));
    }

    #[tokio::test]
    async fn retain_ends_only_the_watches_of_refused_sessions() {
        let (tx, mut rx) = broadcast::channel(8);
        let p = ProviderKind::Claude;
        watch(
            tx.clone(),
            "p_retain_a",
            p,
            "claude",
            "retain-a",
            "w-a".into(),
        );
        watch(tx, "p_retain_b", p, "claude", "retain-b", "w-b".into());
        while rx.try_recv().is_ok() {}
        // Other tests' watches run in parallel: refuse only this test's `retain-a`.
        retain(|device, _, id| device != "p_retain_a" || id != "retain-a");
        {
            let w = watches().lock().unwrap();
            assert!(!w.contains_key("p_retain_a") && w.contains_key("p_retain_b"));
        }
        // The ended watch sends nothing more about its session.
        crate::sessions::owned::live::apply(
            p,
            "retain-a",
            crate::sessions::owned::live::Ev::Append {
                seg: None,
                text: "secret".into(),
            },
        );
        tokio::time::sleep(FRAME_GAP * 2).await;
        while let Ok(ev) = rx.try_recv() {
            assert_ne!(ev.data["id"], "retain-a");
        }
        stop("p_retain_b");
    }

    #[tokio::test]
    async fn phone_watch_does_not_replay_an_old_reply_in_the_new_turn() {
        use crate::sessions::owned::live::{self, Ev};
        let (tx, mut rx) = broadcast::channel(8);
        let p = ProviderKind::Antigravity;
        let id = "phone-live-next-turn-fixture";
        live::sent(p, id, "first");
        live::apply(
            p,
            id,
            Ev::Append {
                seg: Some("old".into()),
                text: "Previous answer".into(),
            },
        );
        live::apply(p, id, Ev::End);
        let first = watch(
            tx,
            "p_live_turn_test",
            p,
            "antigravity",
            id,
            "watch-turn".into(),
        );
        assert_eq!(first["snap"]["text"], "Previous answer");
        rx.recv().await.unwrap();
        live::sent(p, id, "second");
        live::apply(
            p,
            id,
            Ev::Append {
                seg: Some("old".into()),
                text: "Previous answer".into(),
            },
        );
        let next = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.data["snap"]["user"]["text"], "second");
        assert_eq!(next.data["snap"]["text"], "");
        assert_eq!(next.data["snap"]["running"], true);
        live::apply(
            p,
            id,
            Ev::Append {
                seg: Some("new".into()),
                text: "New answer ".into(),
            },
        );
        let next = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.data["snap"]["text"], "New answer ");
        stop("p_live_turn_test");
    }
}
