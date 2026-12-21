//! Removing an account sessions run on. In a process of its own: which account is selected
//! is kept once per process.

use seeagents::ServerOptions;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn account(id: &str, provider: &str, source: &str, email: &str) -> Value {
    json!({
        "id": id, "provider": provider, "source": source, "label": id,
        "email": email, "enabled": true,
        "credentials": { "access_token": "fixture", "external_account_id": "w" },
    })
}

fn write(path: &Path, body: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// Where the copy of an account's login is kept for its sessions.
fn copy(dir: &Path, provider: &str, id: &str) -> PathBuf {
    let hash = format!("{:x}", Sha256::digest(id.as_bytes()));
    match provider {
        "codex" => dir.join(format!("gpt-accounts/quota-{hash}/auth.json")),
        _ => dir.join(format!(
            "execution-accounts/agy-{hash}/.gemini/antigravity-cli/antigravity-oauth-token"
        )),
    }
}

#[tokio::test]
async fn sessions_go_back_to_the_cli_login_and_no_copy_stays() {
    let dir = std::env::temp_dir().join(format!("seeagents-removal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let accounts = json!([
        account("gpt", "codex", "o_auth", "gpt@example.invalid"),
        account("gpt-2", "codex", "o_auth", "gpt-2@example.invalid"),
        account("claude", "claude", "o_auth", "claude@example.invalid"),
        account("found", "antigravity", "local_auto", "agy@example.invalid"),
        account("added", "antigravity", "o_auth", "agy@example.invalid"),
    ]);
    write(
        &dir.join("store.json"),
        json!({ "accounts": accounts }).to_string(),
    );
    let codex = dir.join("gpt-accounts/selected.json");
    let claude = dir.join("execution-accounts/claude.json");
    write(
        &codex,
        json!({ "account_id": "gpt", "workspace": "w" }).to_string(),
    );
    write(&claude, "damaged");
    let copies = [
        copy(&dir, "codex", "gpt"),
        copy(&dir, "antigravity", "found"),
        copy(&dir, "antigravity", "added"),
    ];
    for file in &copies {
        write(file, "fixture");
    }

    let server = seeagents::run(ServerOptions {
        port: 0,
        data_dir: Some(dir.clone()),
        background_tasks: false,
        log_to_file: false,
        log_to_stdout: false,
        ..ServerOptions::default()
    })
    .await
    .expect("starts");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let delete = async |id: &str| {
        let answer = http
            .delete(format!("{}/api/accounts/{id}", server.url()))
            .bearer_auth(server.api_token())
            .header("X-SeeAgents", "1")
            .send()
            .await
            .unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    };
    let left = || {
        let store: Value =
            serde_json::from_slice(&std::fs::read(dir.join("store.json")).unwrap()).unwrap();
        let accounts = store["accounts"].as_array().unwrap().iter();
        accounts
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(delete("nobody").await.0, 404);
    // Not known whether sessions run on it: it stays.
    let (status, body) = delete("claude").await;
    assert_eq!(status, 409);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["message"], "quota_account_unreadable");
    assert!(left().contains(&"claude".to_owned()));

    // Another provider's damaged selection does not matter here.
    let selected = std::fs::read(&codex).unwrap();
    assert_eq!(delete("gpt-2").await.0, 200);
    assert_eq!(std::fs::read(&codex).unwrap(), selected);
    assert_eq!(delete("gpt").await.0, 200);
    assert_eq!(std::fs::read_to_string(&codex).unwrap(), "null");
    // The same login found on this computer goes along, with its copy.
    assert_eq!(delete("added").await.0, 200);
    assert_eq!(left(), ["claude"]);
    for file in &copies {
        assert!(!file.exists(), "{}", file.display());
    }
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}
