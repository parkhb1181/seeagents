//! The same process-level CLI contract is run by the backend and desktop packages.

use std::{fs, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

async fn invoke(args: &[&str], input: &[u8]) -> std::process::Output {
    // Each test uses a different command, and each test binary has its own PID.
    let home =
        std::env::temp_dir().join(format!("seeagents-cli-{}-{}", std::process::id(), args[0]));
    fs::create_dir(&home).unwrap();
    let binary = env!(concat!("CARGO_BIN_EXE_", env!("CARGO_PKG_NAME")));
    #[cfg(unix)]
    let program = {
        let link = home.join("seeagents");
        std::os::unix::fs::symlink(binary, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let program = binary;

    let mut child = Command::new(program)
        .args(args)
        .current_dir(&home)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        // A CLI launched by an agent can inherit profile paths outside the test home.
        .env_remove("CODEX_HOME")
        .env_remove("CODEX_SQLITE_HOME")
        .env_remove("SEEAGENTS_PRIMARY_CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("SEEAGENTS_DATA_DIR", &home)
        .env("PATH", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    if !input.is_empty() {
        child.stdin.take().unwrap().write_all(input).await.unwrap();
    }
    // wait_with_output closes stdin and drains both output pipes.
    let result = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output()).await;
    // On Windows a file the CLI just closed can stay locked for a moment (OS error 32):
    // clean up with a few retries, and never fail the test over a leftover temp folder.
    for _ in 0..20 {
        if fs::remove_dir_all(&home).is_ok() || !home.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    result.expect("CLI command did not exit").unwrap()
}

#[tokio::test]
async fn help_reaches_stdout() {
    let output = invoke(&["--help"], b"").await;
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("seeagents cook | status | refresh"));
    assert!(help.contains("seeagents delegate"));
}

#[tokio::test]
async fn delegate_usage_error_preserves_stderr_and_exit_code() {
    let output = invoke(&["delegate", "--to", "unknown"], b"").await;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("unknown agent `unknown`")
    );
}

#[tokio::test]
async fn an_unknown_option_ends_a_command_with_one_line_and_code_2() {
    let output = invoke(&["board", "--everything"], b"").await;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "seeagents board: unknown option `--everything`\n"
    );
}

#[tokio::test]
async fn mcp_ping_round_trips_over_stdio() {
    let output = invoke(
        &["--mcp"],
        b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n",
    )
    .await;
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        response,
        serde_json::json!({"jsonrpc": "2.0", "id": 7, "result": {}})
    );
}

#[tokio::test]
async fn quota_and_usage_json_are_machine_readable_in_an_empty_home() {
    // On Windows the home folder comes from the user profile, not USERPROFILE, so
    // `usage` would scan the real transcripts there instead of an empty home.
    let commands: &[&str] = if cfg!(windows) {
        &["status", "cook"]
    } else {
        &["status", "cook", "usage"]
    };
    for &command in commands {
        let output = invoke(&[command, "--json"], b"").await;
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if command == "usage" {
            assert_eq!(json, serde_json::json!([]));
        } else {
            assert_eq!(json["accounts"], serde_json::json!([]));
            assert_eq!(json["recommendations"], serde_json::json!([]));
            assert_eq!(json["summary"]["total_accounts"], 0);
        }
    }
}
