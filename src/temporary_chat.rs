//! Each request is a non-persistent CLI turn. The open chat supplies its context.
use crate::{models::ProviderKind, platform, settings};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, sync::Semaphore};

static ACTIVE: Semaphore = Semaphore::const_new(4);

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Role {
    User,
    Assistant,
}

#[derive(Deserialize, Serialize)]
struct Message {
    role: Role,
    text: String,
}

#[derive(Deserialize)]
pub(crate) struct Chat {
    provider: ProviderKind,
    messages: Vec<Message>,
}

fn prompt(messages: &[Message]) -> Option<String> {
    let last = messages.last()?;
    if last.role != Role::User
        || messages.iter().enumerate().any(|(index, m)| {
            m.text.trim().is_empty() || (m.role == Role::User) != (index % 2 == 0)
        })
    {
        return None;
    }
    if messages.len() == 1 {
        return Some(last.text.clone());
    }
    let context = serde_json::to_string(&messages[..messages.len() - 1]).ok()?;
    Some(format!(
        "Earlier messages in this temporary chat (JSON):\n{context}\n\nCurrent user message:\n{}",
        last.text
    ))
}

pub(crate) async fn reply(Json(chat): Json<Chat>) -> Response {
    let error =
        |status: StatusCode, code: &str| (status, Json(json!({"error":code}))).into_response();
    let Some(input) = prompt(&chat.messages) else {
        return error(StatusCode::BAD_REQUEST, "invalid_chat");
    };
    let name = match chat.provider {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => {
            return error(StatusCode::BAD_REQUEST, "temporary_unsupported");
        }
    };
    let settings = settings::current();
    if !settings.provider_enabled(chat.provider) {
        return error(StatusCode::BAD_REQUEST, "temporary_unsupported");
    }
    let Some(bin) = settings
        .cli_override(name)
        .or_else(|| platform::find_cli_binary(name))
    else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "temporary_cli_missing");
    };
    let Ok(_slot) = ACTIVE.try_acquire() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "temporary_busy");
    };
    let _account = crate::provider_login::reading(chat.provider).await;
    let mut cmd = platform::cli_command(&bin);
    let auth = match chat.provider {
        ProviderKind::Codex => crate::gpt_accounts::configure_native(&mut cmd).await,
        _ => crate::provider_login::configure(&mut cmd, chat.provider).await,
    };
    if auth.is_err() {
        return error(StatusCode::BAD_REQUEST, "temporary_account");
    }
    if chat.provider == ProviderKind::Codex {
        cmd.args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "-",
        ]);
    } else {
        cmd.env_remove("CLAUDECODE")
            .env("CLAUDE_CODE_DISABLE_ARTIFACT", "1")
            .args([
                "--print",
                "--no-session-persistence",
                "--output-format",
                "text",
                "--tools",
                "",
                "--strict-mcp-config",
            ]);
    }
    let Ok(dir) = tempfile::tempdir() else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "temporary_failed");
    };
    let child = cmd
        .current_dir(dir.path())
        .env("PATH", platform::enriched_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "temporary_cli_missing");
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let run = async {
        tokio::try_join!(
            async move { stdin.write_all(input.as_bytes()).await },
            child.wait(),
            crate::sessions::read_capped(stdout, 4 * 1024 * 1024)
        )
    };
    match tokio::time::timeout(Duration::from_secs(300), run).await {
        Ok(Ok(((), status, (bytes, false)))) if status.success() => {
            let text = String::from_utf8_lossy(&bytes);
            if text.trim().is_empty() {
                return error(StatusCode::BAD_GATEWAY, "temporary_failed");
            }
            (
                [("cache-control", "no-store")],
                Json(json!({"text":text.trim_end()})),
            )
                .into_response()
        }
        Err(_) => error(StatusCode::GATEWAY_TIMEOUT, "temporary_timeout"),
        _ => error(StatusCode::BAD_GATEWAY, "temporary_failed"),
    }
}
