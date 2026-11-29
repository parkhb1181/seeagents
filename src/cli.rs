//! Entry points for the `seeagents` command line (everything except starting the
//! server, which is [`crate::run`]).

use crate::{board, mcp, platform, server, updater};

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

/// `seeagents open`: open the dashboard in the default browser.
pub fn open_dashboard() -> Result<(), String> {
    platform::open_url(&server_url())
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
