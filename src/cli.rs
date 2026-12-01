//! Entry points for the `seeagents` command line (everything except starting the
//! server, which is [`crate::run`]).

use crate::{board, delegate, mcp, platform, server, updater};
use std::process::ExitCode;

/// `seeagents --mcp`: the stdio MCP server.
pub async fn mcp_stdio() {
    mcp::run_mcp_stdio().await;
}

/// `seeagents skill`: print the CLI guide for agents.
pub fn skill_guide() {
    mcp::print_skill_guide();
}

/// `seeagents cook | status | refresh`.
pub async fn cook(task: Option<String>, full: bool, refresh: bool, lang: &str) {
    mcp::run_cli_cook(task, full, refresh, lang).await;
}

/// `seeagents board [--all]`: counts only, never titles or transcript text.
pub fn board_counts(include_old_done: bool) {
    board::print_counts(include_old_done);
}

/// `seeagents update [--check]`.
pub async fn update(check_only: bool) {
    updater::run_cli_update(check_only).await;
}

/// `seeagents version`.
pub fn version_line() -> String {
    format!(
        "seeagents {} ({})",
        updater::CURRENT_VERSION,
        updater::CURRENT_COMMIT
    )
}

/// URL of the server running on this machine (the port it recorded, else the default).
pub fn server_url() -> String {
    server::local_server_url()
}

/// This user's API token (`<data dir>/api-token`), for requests to the local server.
pub fn api_token() -> Option<String> {
    server::local_api_token()
}

/// `reqwest` builder with this user's API token, when there is one.
pub(crate) fn with_token(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match api_token() {
        Some(token) => builder.bearer_auth(token),
        None => builder,
    }
}

/// `seeagents open`: open the dashboard in the default browser, signed in with a
/// single-use ticket (the browser URL never carries the long-lived token).
pub async fn open_dashboard() -> Result<(), String> {
    let url = server_url();
    let ticket = match reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    {
        Ok(http) => match with_token(http.post(format!("{url}/api/auth/ticket")))
            .header(crate::security::CLIENT_HEADER, "1")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v["ticket"].as_str().map(str::to_owned)),
            _ => None,
        },
        Err(_) => None,
    };
    match ticket {
        Some(ticket) => platform::open_url(&format!("{url}/?ticket={ticket}")),
        None => platform::open_url(&url),
    }
}

/// Is a SeeAgents server already answering at `url`?
pub async fn is_running(url: &str) -> bool {
    let Ok(http) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_millis(800))
        .build()
    else {
        return false;
    };
    match http.get(format!("{url}/api/health")).send().await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<serde_json::Value>()
            .await
            .is_ok_and(|body| body.get("app").and_then(|v| v.as_str()) == Some("seeagents")),
        _ => false,
    }
}

/// `seeagents delegate [options] TASK...`: run one task on another company's agent
/// and print only its (capped) final answer. `-` as the task reads it from stdin.
pub async fn delegate(args: &[String]) -> ExitCode {
    let mut to = None;
    let mut write = false;
    let mut fresh = false;
    let mut json = false;
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let mut max_chars = 6000usize;
    let mut timeout = 1200u64;
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1);
        match a {
            "--to" | "-t" if next.is_some() => {
                let v = next.unwrap();
                if v != "auto" {
                    match delegate::Target::parse(v) {
                        Some(t) => to = Some(t),
                        None => {
                            eprintln!(
                                "seeagents delegate: unknown agent `{v}` (auto, codex, claude, agy)"
                            );
                            return ExitCode::from(2);
                        }
                    }
                }
                i += 2;
            }
            "--cd" | "-C" if next.is_some() => {
                cwd = next.unwrap().into();
                i += 2;
            }
            "--max-chars" if next.is_some() => {
                max_chars = next
                    .unwrap()
                    .parse()
                    .unwrap_or(max_chars)
                    .clamp(500, 100_000);
                i += 2;
            }
            "--timeout" if next.is_some() => {
                timeout = next.unwrap().parse().unwrap_or(timeout).clamp(30, 7200);
                i += 2;
            }
            "--write" | "-w" => {
                write = true;
                i += 1;
            }
            "--fresh" => {
                fresh = true;
                i += 1;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            "--" => {
                words.extend(args[i + 1..].iter().cloned());
                break;
            }
            _ => {
                words.push(args[i].clone());
                i += 1;
            }
        }
    }
    let mut task = words.join(" ");
    if task.trim() == "-" {
        use std::io::Read;
        task.clear();
        let _ = std::io::stdin().read_to_string(&mut task);
    }
    let req = delegate::DelegateReq {
        to,
        task,
        cwd,
        write,
        fresh,
        max_chars,
        timeout: std::time::Duration::from_secs(timeout),
    };
    match delegate::run(req).await {
        Ok(result) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result).unwrap_or_default()
                );
            } else {
                println!("{}", delegate::format_result(&result));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("seeagents delegate: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `seeagents approve-hook`: Claude Code `PermissionRequest` hook. Reads the hook input
/// on stdin, asks the running SeeAgents (which waits for a phone only while the user
/// is away), and prints Claude Code's decision. Prints nothing (= ask as usual) when
/// SeeAgents is not running, nobody answered, or anything goes wrong.
pub async fn approve_hook() -> ExitCode {
    use std::io::Read;
    // A session SeeAgents runs asks through its own channel (stream-json control
    // requests): listing it here too would ask twice.
    if hook_steps_aside(
        std::env::var(crate::sessions::owned::registry::OWNED_ENV)
            .ok()
            .as_deref(),
    ) {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        return ExitCode::SUCCESS;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return ExitCode::SUCCESS;
    }
    let Ok(mut req) = serde_json::from_str::<serde_json::Value>(&input) else {
        return ExitCode::SUCCESS;
    };
    if let Some(obj) = req.as_object_mut() {
        obj.insert(
            "provider".into(),
            serde_json::Value::String("claude".into()),
        );
        obj.remove("force_wait");
    }
    let Ok(http) = reqwest::Client::builder()
        .no_proxy()
        .timeout(crate::approvals::MAX_WAIT + std::time::Duration::from_secs(15))
        .build()
    else {
        return ExitCode::SUCCESS;
    };
    let answer = with_token(http.post(format!("{}/api/approvals/request", server_url())))
        .header(crate::security::CLIENT_HEADER, "1")
        .json(&req)
        .send()
        .await;
    let reply = match answer {
        Ok(resp) if resp.status().is_success() => resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .map(|v| crate::approvals::Reply {
                decision: serde_json::from_value(v["decision"].clone())
                    .unwrap_or(crate::approvals::Decision::None),
                answers: serde_json::from_value(v["answers"].clone()).ok().flatten(),
            })
            .unwrap_or(crate::approvals::Reply::NONE),
        _ => crate::approvals::Reply::NONE,
    };
    let event = req["hook_event_name"]
        .as_str()
        .unwrap_or("PermissionRequest");
    if let Some(out) = crate::approvals::hook_output_for(event, &req["tool_input"], &reply) {
        println!("{out}");
    }
    ExitCode::SUCCESS
}

/// The hook steps aside inside a process SeeAgents runs itself (`SEEAGENTS_OWNED=1`).
fn hook_steps_aside(owned_env: Option<&str>) -> bool {
    owned_env == Some("1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_steps_aside_only_in_owned_processes() {
        assert!(hook_steps_aside(Some("1")));
        assert!(!hook_steps_aside(None));
        assert!(!hook_steps_aside(Some("0")));
    }
}
