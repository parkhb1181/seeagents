//! Drive the ordinary app-server connection over stdio. Only the test controls
//! the two named pipes: one scripts server output, the other captures client input.
use super::*;
use futures_util::FutureExt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use tokio::io::{AsyncWriteExt, Lines};
use tokio::net::unix::pipe;

mod approval;
mod compaction;
mod queue;
mod termination;
mod timeout;

/// Only how long a broken test takes to fail: a busy computer needs more than a few seconds.
const LIMIT: Duration = Duration::from_secs(60);

struct FakeServer {
    bin: PathBuf,
    commands: Option<pipe::Sender>,
    received: Lines<BufReader<pipe::Receiver>>,
}

/// The production connection is process-wide: one scenario at a time.
static SERVER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// Tear the connection down on the same runtime even when an assertion fails,
// before allowing the next scenario to start.
async fn with_server(test: impl AsyncFnOnce(&mut FakeServer)) {
    let _serial = SERVER.lock().await;
    let _slot = crate::sessions::owned::test_gate::slot().await;
    let mut server = FakeServer::new().await;
    let result = std::panic::AssertUnwindSafe(test(&mut server))
        .catch_unwind()
        .await;
    if let Err(panic) = result {
        shutdown().await;
        std::panic::resume_unwind(panic);
    }
    server.exit().await;
}

impl FakeServer {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("seeagents-codex-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let bin = dir.join("fake-server");
        fs::write(&bin, include_str!("server.sh")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let commands = dir.join("commands");
        let received = dir.join("received");
        assert!(
            std::process::Command::new("mkfifo")
                .args([&commands, &received])
                .status()
                .unwrap()
                .success()
        );

        // Hold the other ends open until the child has opened its own ends.
        let pipes = pipe::OpenOptions::new();
        let bootstrap_reader = pipes.open_receiver(&commands).unwrap();
        let commands = pipes.open_sender(&commands).unwrap();
        let reader = pipes.open_receiver(&received).unwrap();
        let bootstrap_writer = pipes.open_sender(&received).unwrap();

        let mut server = Self {
            bin: bin.clone(),
            commands: Some(commands),
            received: BufReader::new(reader).lines(),
        };
        registry::mark_reconciled();
        let handshake = async {
            let init = server.recv().await;
            assert_eq!(init["method"], "initialize");
            server.emit(json!({ "id": init["id"], "result": {} })).await;
            assert_eq!(server.recv().await["method"], "initialized");
        };
        let initialize = async { ensure(&bin).await.expect("start the fake app-server") };
        tokio::join!(initialize, handshake);
        drop((bootstrap_reader, bootstrap_writer));
        server
    }

    async fn write(&mut self, line: &str) {
        self.commands
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .await
            .unwrap();
    }

    async fn emit(&mut self, frame: Value) {
        self.write(&line(frame)).await;
    }

    async fn recv(&mut self) -> Value {
        self.write("recv\n").await;
        let line = tokio::time::timeout(LIMIT, self.received.next_line())
            .await
            .expect("client frame timed out")
            .unwrap()
            .expect("fake server exited");
        serde_json::from_str(&line).unwrap()
    }

    /// A reply to this sentinel proves that the reader handled all prior frames.
    /// An unexpected outgoing frame (including a duplicate send) fails the check.
    async fn barrier(&mut self) {
        self.emit(json!({ "id": "barrier", "method": "test/barrier", "params": {} }))
            .await;
        let reply = self.recv().await;
        assert_eq!(reply["id"], "barrier", "unexpected frame: {reply}");
        assert!(reply["error"].is_object());
    }

    async fn exit(&mut self) {
        self.commands.take();
        tokio::time::timeout(LIMIT, async {
            while CONN.lock().await.is_some()
                || registry::get(CODEX_SERVER).is_some_and(|r| r.pid.is_some())
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fake server did not exit");
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.commands.take();
        let _ = fs::remove_dir_all(self.bin.parent().unwrap());
    }
}

#[tokio::test]
async fn new_thread_has_both_permission_axes_before_first_turn() {
    with_server(async |server| {
        let id = uuid::Uuid::new_v4().to_string();
        let picks = [
            ("approval".into(), "untrusted".into()),
            ("sandbox".into(), "read-only".into()),
        ]
        .into();
        let choice = crate::sessions::codex_choice(&None, &None, &None, &picks);
        let bin = server.bin.clone();
        let cwd = bin.parent().unwrap();
        let create = start(&bin, cwd, "inspect", &choice, &picks);
        let protocol = async {
            let thread = server.recv().await;
            assert_eq!(thread["method"], "thread/start");
            assert_eq!(thread["params"]["approvalPolicy"], "untrusted");
            assert_eq!(thread["params"]["sandbox"], "read-only");
            server
                .emit(json!({"id": thread["id"], "result": {"thread": {"id": id}}}))
                .await;
            let turn = server.recv().await;
            assert_eq!(turn["method"], "turn/start");
            assert_eq!(turn["params"]["approvalPolicy"], "untrusted");
            assert_eq!(
                turn["params"]["sandboxPolicy"],
                sandbox_policy("read-only").unwrap()
            );
            assert_eq!(crate::sessions::perm::get(CODEX, &id), picks);
            server
                .emit(json!({"id": turn["id"], "result": {"turn": {"id": "first"}}}))
                .await;
        };
        let (created, ()) = tokio::join!(create, protocol);
        assert_eq!(created.unwrap(), id);
    })
    .await;
}

/// A handoff target opened by `thread/start` stays held after its first
/// `turn/start` fails: only the failure kind tells the caller whether to keep it.
async fn failed_handoff_start(
    server: &mut FakeServer,
    reply: impl AsyncFnOnce(&mut FakeServer, Value),
) -> (StartFailed, Option<String>) {
    let id = uuid::Uuid::new_v4().to_string();
    let picks = crate::sessions::perm::Picks::new();
    let choice = Choice::default();
    let bin = server.bin.clone();
    let cwd = bin.parent().unwrap().to_path_buf();
    let mut bound = None;
    let create = start_bound(&bin, &cwd, "handoff", &choice, &picks, |id| {
        bound = Some(id.to_owned());
        Ok(())
    });
    let protocol = async {
        let thread = server.recv().await;
        assert_eq!(thread["method"], "thread/start");
        server
            .emit(json!({"id": thread["id"], "result": {"thread": {"id": id}}}))
            .await;
        let turn = server.recv().await;
        assert_eq!(turn["method"], "turn/start");
        reply(server, turn).await;
    };
    let (created, ()) = tokio::join!(create, protocol);
    (created.unwrap_err(), bound)
}

#[tokio::test]
async fn refused_handoff_turn_is_a_certain_failure() {
    with_server(async |server| {
        let (error, bound) = failed_handoff_start(server, async |server, turn| {
            server
                .emit(json!({"id": turn["id"], "error": {"code": -32600, "message": "refused"}}))
                .await;
        })
        .await;
        let id = bound.expect("the target was bound before its first turn");
        assert!(!error.uncertain, "{error:?}");
        // Holding the empty thread is no evidence that the handoff was delivered.
        assert!(holds(&id));
        assert!(!crate::sessions::owned::is_busy(CODEX, &id));
    })
    .await;
}

#[tokio::test]
async fn handoff_turn_lost_with_the_server_is_uncertain() {
    with_server(async |server| {
        let (error, bound) = failed_handoff_start(server, async |server, _| {
            server.exit().await;
        })
        .await;
        assert!(bound.is_some());
        assert!(error.uncertain, "{error:?}");
        assert!(error.message.contains("app-server exited"), "{error:?}");
    })
    .await;
}
