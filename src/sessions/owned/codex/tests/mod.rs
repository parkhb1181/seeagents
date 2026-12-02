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
mod queue;
mod termination;
mod timeout;

const LIMIT: Duration = Duration::from_secs(5);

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
