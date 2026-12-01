//! What an owned session is doing right now, before its transcript file has it: the
//! last message SeeAgents sent and the reply text streaming in. The pane draws the
//! conversation from the transcript, which is only written (and re-read) in steps;
//! this feed lets it show the sent message and the reply as they happen.
//!
//! One `watch` channel per session key (`provider:id`): writers replace the snapshot,
//! the SSE route (`GET /api/sessions/{provider}/{id}/live`) sends the newest one.

use super::key;
use crate::models::ProviderKind;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct UserMsg {
    pub text: String,
    /// Unix milliseconds.
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    /// Bumped on every change.
    pub version: u64,
    /// A turn is running.
    pub running: bool,
    /// The last message SeeAgents sent to this session.
    pub user: Option<UserMsg>,
    /// The reply message streaming now (or the last one, with `done`).
    pub text: String,
    /// The turn that produced `text` has ended.
    pub done: bool,
    /// Counts the reply messages: a new one replaces `text`.
    pub segment: u64,
    /// Approvals and questions this session waits on, answered in SeeAgents.
    pub approvals: Vec<crate::approvals::Approval>,
    /// Which provider message `text` belongs to (Codex item, Antigravity step).
    #[serde(skip)]
    seg_id: Option<String>,
}

/// One live change read from an agent's output.
#[derive(Debug, PartialEq)]
pub enum Ev {
    /// A new reply message begins (Claude text block): `text` starts over.
    Segment,
    /// More text of the message `seg` (`None`: the current one).
    Append { seg: Option<String>, text: String },
    /// The whole text so far of message `seg`.
    Replace { seg: Option<String>, text: String },
    /// The turn ended.
    End,
}

impl Snapshot {
    pub(super) fn apply(&mut self, ev: Ev) {
        match ev {
            Ev::Segment => self.new_segment(None),
            Ev::Append { seg, text } => {
                self.enter(seg);
                self.text.push_str(&text);
            }
            Ev::Replace { seg, text } => {
                self.enter(seg);
                self.text = text;
            }
            Ev::End => {
                self.running = false;
                self.done = true;
            }
        }
        self.version += 1;
    }

    /// Text arrives: the turn runs, and a different message starts its own segment.
    fn enter(&mut self, seg: Option<String>) {
        if self.done {
            // A turn queued behind the last one has begun.
            self.new_segment(seg.clone());
        } else if seg.is_some() && seg != self.seg_id {
            self.new_segment(seg.clone());
        }
        self.running = true;
        self.done = false;
    }

    fn new_segment(&mut self, seg: Option<String>) {
        self.text.clear();
        self.segment += 1;
        self.seg_id = seg;
        self.done = false;
    }

    fn sent(&mut self, prompt: &str, at: i64) {
        self.user = Some(UserMsg {
            text: prompt.to_owned(),
            at,
        });
        // A message queued behind a running turn leaves the streaming reply alone.
        if !self.running {
            self.new_segment(None);
        }
        self.running = true;
        self.version += 1;
    }
}

static LIVE: LazyLock<Mutex<HashMap<String, watch::Sender<Snapshot>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn with(provider: ProviderKind, id: &str, f: impl FnOnce(&mut Snapshot)) {
    let Ok(mut map) = LIVE.lock() else { return };
    let tx = map
        .entry(key(provider, id))
        .or_insert_with(|| watch::channel(Snapshot::default()).0);
    tx.send_modify(f);
}

/// What the session now waits on (`approvals::open_owned` and friends). `k`: `provider:id`.
pub fn set_approvals(k: &str, list: Vec<crate::approvals::Approval>) {
    let Ok(mut map) = LIVE.lock() else { return };
    if list.is_empty() && !map.contains_key(k) {
        return;
    }
    let tx = map
        .entry(k.to_owned())
        .or_insert_with(|| watch::channel(Snapshot::default()).0);
    tx.send_modify(|s| {
        s.approvals = list;
        s.version += 1;
    });
}

/// SeeAgents wrote `prompt` to the session.
pub fn sent(provider: ProviderKind, id: &str, prompt: &str) {
    let at = chrono::Utc::now().timestamp_millis();
    with(provider, id, |s| s.sent(prompt, at));
}

pub fn apply(provider: ProviderKind, id: &str, ev: Ev) {
    with(provider, id, |s| s.apply(ev));
}

/// The process holding the session ended: nothing runs in it any more.
pub fn ended(provider: ProviderKind, id: &str) {
    with(provider, id, |s| {
        if s.running {
            s.apply(Ev::End);
        }
    });
}

/// The session's snapshots, starting with the current one (empty when nothing was
/// seen yet, so a pane can wait on a session before its first message).
pub fn subscribe(provider: ProviderKind, id: &str) -> watch::Receiver<Snapshot> {
    let mut map = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    // Let go of quiet sessions nobody watches, so the map stays small.
    map.retain(|_, tx| {
        let s = tx.borrow();
        tx.receiver_count() > 0 || s.running || !s.approvals.is_empty()
    });
    map.entry(key(provider, id))
        .or_insert_with(|| watch::channel(Snapshot::default()).0)
        .subscribe()
}

// ---- reading the agents' output (pure) ----

/// Claude `stream-json` with `--include-partial-messages`.
pub fn claude_event(v: &Value) -> Option<Ev> {
    match v.get("type").and_then(Value::as_str)? {
        "stream_event" => {
            let e = v.get("event")?;
            match e.get("type").and_then(Value::as_str)? {
                "content_block_start"
                    if e.pointer("/content_block/type").and_then(Value::as_str) == Some("text") =>
                {
                    Some(Ev::Segment)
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
        "result" => Some(Ev::End),
        _ => None,
    }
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
            let seg = s.get("step_index").map(|i| i.to_string());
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

/// Codex app-server notification: `item/agentMessage/delta` (the thread comes from
/// `thread_of`; turn ends are handled with the busy flag).
pub fn codex_event(method: &str, params: &Value) -> Option<Ev> {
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
        s.apply(claude_event(&json!({"type":"result","is_error":false})).unwrap());
        assert_eq!(s.text, "done");
        assert!(!s.running && s.done);
        assert_eq!(s.segment, 2);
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
}
