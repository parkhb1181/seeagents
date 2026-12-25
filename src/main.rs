//! `seeagents` command line: a thin wrapper over the `seeagents` library.
//!
//! ```text
//! seeagents [serve] [--port N] [--no-port-fallback] [--static-dir DIR] [--data-dir DIR] [--no-background]
//! seeagents cook | status | refresh [--task T] [--lang ko|en|ja|zh-CN] [--refresh]
//! seeagents board [--all]      counts only (diagnostic)
//! seeagents open               open the dashboard in the browser
//! seeagents update [--check]
//! seeagents skill              print the CLI guide for agents
//! seeagents --mcp              stdio MCP server
//! seeagents version
//! ```

use seeagents::cli;
use std::process::ExitCode;

async fn serve(args: &[String]) -> ExitCode {
    let opts = match cli::server_options(args) {
        Ok(opts) => opts,
        Err(message) => {
            eprintln!("seeagents: {message}");
            return ExitCode::from(2);
        }
    };
    // One server per data directory is enough: point at the one that is already up.
    if opts.data_dir.is_none()
        && opts.port == seeagents::DEFAULT_PORT
        && let Some(existing) = cli::running_server().await
    {
        println!("seeagents is already running at {existing}");
        return ExitCode::SUCCESS;
    }
    let server = match seeagents::run(opts).await {
        Ok(server) => server,
        Err(error) => {
            eprintln!("seeagents: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("seeagents running at {}", server.url());
    match shutdown_signal().await {
        Ok(()) => server.shutdown().await,
        // No Ctrl+C handler available (some service environments): just keep serving.
        Err(_) => server.wait().await,
    }
    ExitCode::SUCCESS
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli::Command::parse(&args) {
        Some(command) => command.run().await,
        // No command, `serve`, server flags and unknown words historically start the server.
        None => serve(&args).await,
    }
}
