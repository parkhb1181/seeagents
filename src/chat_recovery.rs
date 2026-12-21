//! Durable receipts for composer sends. Claim the id before calling a provider;
//! after an ambiguous interruption only a person may choose to send it again.
use crate::phone_crypto::{self, Envelope, Key};
use crate::sessions::owned::live::{SavedReply, Snapshot};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
pub struct Receipt {
    pub id: uuid::Uuid,
    pub at: i64,
    pub text: Option<String>,
    pub cursor: Option<Cursor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cursor {
    offset: i64,
    index: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_index: Option<u64>,
}

#[derive(Clone)]
pub struct Journal {
    path: PathBuf,
    key: Key,
    /// The key is not the one the saved replies were written with, nor kept.
    for_this_run: bool,
}

pub enum Claim {
    New,
    Previous(u16, Value),
    Unconfirmed,
}

type Result<T> = std::result::Result<T, String>;

/// Why a receipt is refused that came with something else before. One noted while the key
/// could not be read looks the same later: whether it ran is not known either.
pub const OTHER_REQUEST: &str = "message id already used for another request";

/// The `session` of a start that has no session yet.
pub const NEW_SESSION: &str = "new";

fn failure<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub fn key(token: &str, purpose: &[u8]) -> Key {
    let mut hash = Sha256::new();
    hash.update(purpose);
    hash.update(token);
    hash.finalize().into()
}

impl Journal {
    pub fn new(dir: &Path, token: &str) -> Self {
        Self {
            path: dir.join("chat-recovery.sqlite3"),
            key: key(token, b"seeagents-chat-journal-v1"),
            for_this_run: false,
        }
    }

    /// With a key for this run only: the real one could not be read or kept. A request made
    /// before is still known, and refused; the saved replies stay as they are.
    pub fn for_this_run(dir: &Path, token: &str) -> Self {
        Self {
            for_this_run: true,
            ..Self::new(dir, token)
        }
    }

    fn db(&self) -> Result<Connection> {
        let mut create = std::fs::OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            create.mode(0o600);
        }
        if let Err(e) = create.open(&self.path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(failure(e));
        }
        let conn = Connection::open(&self.path).map_err(failure)?;
        conn.busy_timeout(std::time::Duration::from_secs(3))
            .map_err(failure)?;
        conn.execute_batch(
            "PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS sends(
              id TEXT PRIMARY KEY, fingerprint BLOB NOT NULL, session TEXT NOT NULL,
              bubble TEXT, status INTEGER, response TEXT
            );
            CREATE TABLE IF NOT EXISTS latest_reply(
              session TEXT PRIMARY KEY, generation TEXT NOT NULL, version INTEGER NOT NULL,
              observed INTEGER NOT NULL, body TEXT
            );
            CREATE TABLE IF NOT EXISTS send_destinations(id TEXT PRIMARY KEY, target TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS by_target ON send_destinations(target);
            CREATE INDEX IF NOT EXISTS pending_session ON sends(session) WHERE bubble IS NOT NULL;
            ",
        )
        .map_err(failure)?;
        Ok(conn)
    }

    fn seal(&self, value: &Value) -> Result<String> {
        serde_json::to_string(&phone_crypto::seal_json(&self.key, value)).map_err(failure)
    }
    fn open(&self, raw: &str) -> Result<Value> {
        let envelope: Envelope = serde_json::from_str(raw).map_err(failure)?;
        phone_crypto::open_json(&self.key, &envelope)
            .ok_or_else(|| "chat recovery key mismatch".into())
    }

    pub fn save_reply(&self, session: &str, snap: &Snapshot, observed: i64) -> Result<()> {
        if self.for_this_run {
            return Ok(());
        }
        let db = self.db()?;
        let generation = snap.generation.to_string();
        let version = i64::try_from(snap.version).map_err(failure)?;
        if db.query_row("SELECT EXISTS(SELECT 1 FROM latest_reply WHERE session=?1 AND generation=?2 AND version>=?3)",
            params![session, generation, version], |r| r.get::<_, bool>(0)).map_err(failure)? {
            return Ok(());
        }
        let body = self.seal(&serde_json::to_value(SavedReply::from(snap)).map_err(failure)?)?;
        db.execute("INSERT INTO latest_reply(session,generation,version,observed,body) VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(session) DO UPDATE SET generation=excluded.generation, version=excluded.version,
            observed=excluded.observed, body=excluded.body
            WHERE (latest_reply.generation=excluded.generation AND latest_reply.version<excluded.version)
               OR (latest_reply.generation<>excluded.generation AND latest_reply.observed<excluded.observed)",
            params![session, generation, version, observed, body]).map_err(failure)?;
        Ok(())
    }

    pub fn restore_reply(&self, session: &str) -> Result<Option<Snapshot>> {
        if !self.path.is_file() {
            return Ok(None);
        }
        let db = self.db()?;
        let saved: Option<(String, i64)> = db
            .query_row(
                "SELECT body, observed FROM latest_reply WHERE session=?1 AND body IS NOT NULL",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(failure)?;
        saved
            .map(|(body, observed)| {
                let saved: SavedReply =
                    serde_json::from_value(self.open(&body)?).map_err(failure)?;
                let mut snapshot = Snapshot::from(saved);
                snapshot.recovered_at = Some(observed / 1000);
                Ok(snapshot)
            })
            .transpose()
    }

    pub fn acknowledge_reply(
        &self,
        session: &str,
        generation: uuid::Uuid,
        version: u64,
    ) -> Result<()> {
        if self.path.is_file() {
            self.db()?.execute("UPDATE latest_reply SET body=NULL WHERE session=?1 AND generation=?2 AND version=?3 AND body IS NOT NULL",
                params![session, generation.to_string(), i64::try_from(version).map_err(failure)?]).map_err(failure)?;
        }
        Ok(())
    }

    pub fn forget_reply(&self, session: &str) -> Result<()> {
        if self.path.is_file() {
            self.db()?
                .execute("DELETE FROM latest_reply WHERE session=?1", [session])
                .map_err(failure)?;
        }
        Ok(())
    }

    pub fn claim(
        &self,
        receipt: &Receipt,
        session: &str,
        request: &crate::sessions::SendSessionPromptReq,
    ) -> Result<Claim> {
        let id = receipt.id.to_string();
        let db = self.db()?;
        let bytes = serde_json::to_vec(request).map_err(failure)?;
        let fingerprint = key(&phone_crypto::b64(&self.key), &bytes);
        let bubble = self.seal(&serde_json::json!({
            "receipt":id, "at":receipt.at, "text":receipt.text.as_deref().unwrap_or(&request.prompt), "recordText":request.prompt,
            "cursor":receipt.cursor, "key":session
        }))?;
        if db.execute("INSERT INTO sends(id,fingerprint,session,bubble) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO NOTHING",
            params![id, &fingerprint[..], session, bubble]).map_err(failure)? == 1 {
            return Ok(Claim::New);
        }
        self.earlier(&db, &id, &fingerprint)
    }

    /// Reserve the start of a new session, so that asking again after a lost answer does
    /// not start a second one.
    pub fn claim_start(&self, id: uuid::Uuid, request: &impl Serialize) -> Result<Claim> {
        let id = id.to_string();
        let db = self.db()?;
        let bytes = serde_json::to_vec(request).map_err(failure)?;
        let fingerprint = key(&phone_crypto::b64(&self.key), &bytes);
        if db.execute("INSERT INTO sends(id,fingerprint,session,bubble) VALUES(?1,?2,?3,NULL) ON CONFLICT(id) DO NOTHING",
            params![id, &fingerprint[..], NEW_SESSION]).map_err(failure)? == 1 {
            return Ok(Claim::New);
        }
        self.earlier(&db, &id, &fingerprint)
    }

    /// A start that certainly did not happen: the same request may try again.
    pub fn release(&self, id: uuid::Uuid) -> Result<()> {
        self.db()?
            .execute(
                "DELETE FROM sends WHERE id=?1 AND status IS NULL",
                [id.to_string()],
            )
            .map_err(failure)?;
        Ok(())
    }

    fn earlier(&self, db: &Connection, id: &str, fingerprint: &Key) -> Result<Claim> {
        let (saved, code, result): (Vec<u8>, Option<u16>, Option<String>) = db
            .query_row(
                "SELECT fingerprint,status,response FROM sends WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(failure)?;
        if saved != fingerprint {
            return Err(OTHER_REQUEST.into());
        }
        match (code, result) {
            (Some(code), Some(result)) => Ok(Claim::Previous(code, self.open(&result)?)),
            _ => Ok(Claim::Unconfirmed),
        }
    }

    pub fn finish(&self, id: uuid::Uuid, session: &str, code: u16, response: &Value) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction().map_err(failure)?;
        let id = id.to_string();
        tx.execute(
            "UPDATE sends SET status=?2,response=?3 WHERE id=?1",
            params![id, code, self.seal(response)?],
        )
        .map_err(failure)?;
        tx.execute("INSERT OR REPLACE INTO send_destinations(id,target) SELECT id,?2 FROM sends WHERE id=?1 AND session<>?2",
            params![id, session]).map_err(failure)?;
        tx.commit().map_err(failure)?;
        Ok(())
    }

    pub fn pending(&self, session: &str) -> Result<Vec<Value>> {
        let db = self.db()?;
        let mut query = db.prepare("SELECT s.bubble,COALESCE(d.target,s.session) FROM sends s
            LEFT JOIN send_destinations d ON s.id=d.id WHERE (s.session=?1 OR d.target=?1) AND s.bubble IS NOT NULL ORDER BY s.rowid").map_err(failure)?;
        let mut result = Vec::new();
        for row in query
            .query_map([session], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(failure)?
        {
            let (bubble, target) = row.map_err(failure)?;
            // Written with an older key, say: the readable messages still come back.
            let mut item = match self.open(&bubble) {
                Ok(item) => item,
                Err(error) => {
                    tracing::warn!(%error, "a saved message could not be read");
                    continue;
                }
            };
            if item["key"] != target {
                item["cursor"] = Value::Null;
                item["key"] = target.into();
            }
            result.push(item);
        }
        Ok(result)
    }

    pub fn acknowledge(&self, id: uuid::Uuid) -> Result<()> {
        // Keep the receipt to prevent a replay while dropping the saved prompt.
        self.db()?
            .execute("UPDATE sends SET bubble=NULL WHERE id=?1", [id.to_string()])
            .map_err(failure)?;
        Ok(())
    }
}

/// Save provider output even when every chat window is closed. Receivers
/// coalesce deltas so disk I/O never blocks a provider's protocol reader.
pub(crate) struct ReplyCheckpoints {
    journal: Journal,
    sessions:
        std::sync::Mutex<std::collections::HashMap<String, tokio::sync::watch::Receiver<Snapshot>>>,
    writing: std::sync::Mutex<()>,
}

impl ReplyCheckpoints {
    pub(crate) fn new(journal: Journal) -> Self {
        Self {
            journal,
            sessions: Default::default(),
            writing: Default::default(),
        }
    }

    pub(crate) fn track(&self, provider: crate::models::ProviderKind, id: &str) {
        if !crate::sessions::is_session_id(id) {
            return;
        }
        let key = crate::sessions::owned::key(provider, id);
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.entry(key).or_insert_with(|| {
            let mut rx = crate::sessions::owned::live::subscribe(provider, id);
            rx.mark_changed();
            rx
        });
    }

    pub(crate) fn has_sessions(&self) -> bool {
        !self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    pub(crate) fn flush(&self) {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut batch = Vec::new();
        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.retain(|key, rx| {
                let Ok(changed) = rx.has_changed() else {
                    return false;
                };
                if changed {
                    let snap = rx.borrow_and_update();
                    if !snap.text.is_empty() {
                        batch.push((key.clone(), snap.clone()));
                    }
                    return true;
                }
                !rx.borrow().checkpoint_expired()
            });
        }
        for (key, snap) in batch {
            let observed = chrono::Utc::now().timestamp_micros();
            let snap = crate::server::public_live_snapshot(snap);
            if !snap.text.is_empty() && self.journal.save_reply(&key, &snap, observed).is_err() {
                if let Some(rx) = self
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&key)
                {
                    rx.mark_changed();
                }
                tracing::warn!("Local reply checkpoint unavailable");
            }
        }
    }

    pub(crate) fn forget(&self, key: &str) -> Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        self.journal.forget_reply(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_start_is_not_repeated_while_the_key_cannot_be_read() {
        let dir = std::env::temp_dir().join(format!("seeagents-keyless-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (id, request) = (uuid::Uuid::new_v4(), serde_json::json!({ "prompt": "hi" }));
        let journal = Journal::new(&dir, "real");
        assert!(matches!(journal.claim_start(id, &request), Ok(Claim::New)));
        let keyless = Journal::for_this_run(&dir, "other");
        assert!(keyless.claim_start(id, &request).is_err());
        let next = uuid::Uuid::new_v4();
        assert!(matches!(
            keyless.claim_start(next, &request),
            Ok(Claim::New)
        ));
        let done = json!({ "session_id": "s" });
        keyless.finish(next, NEW_SESSION, 200, &done).unwrap();
        // The key is back after a restart: known, but not what became of it.
        let Err(error) = journal.claim_start(next, &request) else {
            panic!("not started a second time");
        };
        assert_eq!(error, OTHER_REQUEST);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_new_session_is_started_once_for_one_receipt() {
        let dir = std::env::temp_dir().join(format!("seeagents-start-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let journal = Journal::new(&dir, "fixture key");
        let id = uuid::Uuid::new_v4();
        let ask = json!({"provider": "claude", "prompt": "hi"});
        assert!(matches!(journal.claim_start(id, &ask), Ok(Claim::New)));
        assert!(matches!(
            journal.claim_start(id, &ask),
            Ok(Claim::Unconfirmed)
        ));
        // Certainly not started: it may be tried again.
        journal.release(id).unwrap();
        assert!(matches!(journal.claim_start(id, &ask), Ok(Claim::New)));
        journal
            .finish(id, NEW_SESSION, 200, &json!({"session_id": "s"}))
            .unwrap();
        journal.release(id).unwrap();
        let Ok(Claim::Previous(200, body)) = journal.claim_start(id, &ask) else {
            panic!("the first answer is given again");
        };
        assert_eq!(body["session_id"], "s");
        assert!(
            journal
                .claim_start(id, &json!({"prompt": "other"}))
                .is_err()
        );
        assert!(journal.pending(NEW_SESSION).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn accepts_the_empty_transcript_cursor_sent_by_the_composer() {
        let cursor: Cursor = serde_json::from_value(json!({"offset": -1, "index": -1})).unwrap();
        assert_eq!(cursor.index, -1);
    }

    #[test]
    fn preserves_only_the_newest_rendered_reply_after_restart_until_acknowledged() {
        let dir = std::env::temp_dir().join(format!("seeagents-reply-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let open = || Journal::new(&dir, "fixture key");
        let key = "codex:fixture";
        let mut snap = Snapshot::default();
        snap.generation = uuid::Uuid::new_v4();
        snap.version = 3;
        snap.text = "private running reply".into();
        snap.running = true;
        open().save_reply(key, &snap, 100_000).unwrap();
        let old = snap.clone();
        snap.version += 1;
        snap.text.push_str(" with another paragraph");
        open().save_reply(key, &snap, 101_000).unwrap();
        open().save_reply(key, &old, 102_000).unwrap();
        open()
            .acknowledge_reply(key, old.generation, old.version)
            .unwrap();
        let recovered = open().restore_reply(key).unwrap().unwrap();
        assert_eq!(recovered.text, snap.text);
        assert_eq!(recovered.recovered_at, Some(101));
        assert!(recovered.done && !recovered.running && recovered.approvals.is_empty());
        assert_eq!(recovered.end_reason, Some("interrupted"));
        let bytes = std::fs::read(&open().path).unwrap();
        assert!(
            !bytes
                .windows(snap.text.len())
                .any(|w| w == snap.text.as_bytes())
        );
        open()
            .acknowledge_reply(key, snap.generation, snap.version)
            .unwrap();
        open().save_reply(key, &snap, 103_000).unwrap();
        assert!(open().restore_reply(key).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn claim_is_idempotent_across_restarts_and_forks() {
        let dir = std::env::temp_dir().join(format!("seeagents-receipts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let open = || Journal::new(&dir, "test token");
        let req = serde_json::from_value(
            json!({"provider":"codex","session_id":"original","prompt":"private prompt body"}),
        )
        .unwrap();
        let receipt = Receipt {
            id: uuid::Uuid::new_v4(),
            at: 1,
            text: None,
            cursor: None,
        };
        let origin = "codex:original";
        let target = "codex:branch";
        assert!(matches!(
            open().claim(&receipt, origin, &req).unwrap(),
            Claim::New
        ));
        assert!(matches!(
            open().claim(&receipt, origin, &req).unwrap(),
            Claim::Unconfirmed
        ));
        let response = json!({"ok":true,"session_id":"branch"});
        open().finish(receipt.id, target, 200, &response).unwrap();
        for session in [origin, target] {
            let rows = open().pending(session).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["key"], target);
            assert_eq!(rows[0]["text"], "private prompt body");
        }
        assert!(
            !String::from_utf8_lossy(&std::fs::read(open().path).unwrap())
                .contains("private prompt body")
        );
        open().acknowledge(receipt.id).unwrap();
        assert!(open().pending(target).unwrap().is_empty());
        assert!(
            matches!(open().claim(&receipt,origin,&req).unwrap(),Claim::Previous(200,v) if v==response)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
