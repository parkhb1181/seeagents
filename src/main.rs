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

use seeagents::{ServerOptions, cli};
use std::{path::PathBuf, process::ExitCode};

fn value_after(args: &[String], names: &[&str]) -> Option<String> {
    args.iter()
        .position(|a| names.contains(&a.as_str()))
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn server_options(args: &[String]) -> Result<ServerOptions, String> {
    let mut opts = ServerOptions::default();
    let port =
        value_after(args, &["--port", "-p"]).or_else(|| std::env::var("SEEAGENTS_PORT").ok());
    if let Some(raw) = port {
        opts.port = raw
            .trim()
            .parse()
            .map_err(|_| format!("invalid port: {raw}"))?;
    }
    if args.iter().any(|a| a == "--no-port-fallback") {
        opts.port_fallback = false;
    }
    // Routes only: no account discovery, quota refresh, news or update checks.
    if args.iter().any(|a| a == "--no-background") {
        opts.background_tasks = false;
    }
    opts.static_dir = value_after(args, &["--static-dir"]).map(PathBuf::from);
    opts.data_dir = value_after(args, &["--data-dir"])
        .or_else(|| {
            std::env::var("SEEAGENTS_DATA_DIR")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .map(PathBuf::from);
    Ok(opts)
}

async fn serve(args: &[String]) -> ExitCode {
    let opts = match server_options(args) {
        Ok(opts) => opts,
        Err(message) => {
            eprintln!("seeagents: {message}");
            return ExitCode::from(2);
        }
    };
    // One server per data directory is enough: point at the one that is already up.
    if opts.data_dir.is_none() && opts.port == seeagents::DEFAULT_PORT {
        let existing = cli::server_url();
        if cli::is_running(&existing).await {
            println!("seeagents is already running at {existing}");
            return ExitCode::SUCCESS;
        }
    }
    let server = match seeagents::run(opts).await {
        Ok(server) => server,
        Err(error) => {
            eprintln!("seeagents: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("seeagents running at {}", server.url());
    match tokio::signal::ctrl_c().await {
        Ok(()) => server.shutdown().await,
        // No Ctrl+C handler available (some service environments): just keep serving.
        Err(_) => server.wait().await,
    }
    ExitCode::SUCCESS
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = args.first().map(String::as_str) else {
        return serve(&args).await;
    };
    match first {
        "--mcp" | "mcp" => cli::mcp_stdio().await,
        "skill" => cli::skill_guide(),
        "cook" | "status" | "refresh" => {
            let mut task = None;
            let mut refresh = first == "refresh";
            let full = first == "status";
            let mut lang = std::env::var("SEEAGENTS_LANG").unwrap_or_else(|_| "en".to_owned());
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--task" | "-t" if i + 1 < args.len() => {
                        task = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--lang" | "-l" if i + 1 < args.len() => {
                        lang = args[i + 1].clone();
                        i += 2;
                    }
                    "--ko" => {
                        lang = "ko".into();
                        i += 1;
                    }
                    "--refresh" | "-r" => {
                        refresh = true;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            cli::cook(task, full, refresh, &lang).await;
        }
        "delegate" => return cli::delegate(&args[1..]).await,
        "approve-hook" => return cli::approve_hook().await,
        "open" => {
            if let Err(message) = cli::open_dashboard().await {
                eprintln!("seeagents: {message}");
                return ExitCode::FAILURE;
            }
        }
        // Diagnostic: numbers only, never titles or transcript text.
        "board" => cli::board_counts(args.iter().any(|a| a == "--all")),
        "update" => cli::update(args.iter().any(|a| a == "--check" || a == "-c")).await,
        "--version" | "-V" | "version" => println!("{}", cli::version_line()),
        "--help" | "-h" | "help" => println!(
            "seeagents [serve] [--port N] [--no-port-fallback] [--static-dir DIR] [--data-dir DIR] [--no-background]\n\
             seeagents cook | status | refresh [--task T] [--lang ko|en|ja|zh-CN]\n\
             seeagents delegate [--to auto|codex|claude|agy] [--write] [--fresh] [--cd DIR] [--max-chars N] [--timeout SECS] [--json] TASK...\n\
             seeagents board [--all] | open | update [--check] | skill | --mcp | version"
        ),
        // `serve`, flags, or anything unknown: start the server (the historical default).
        _ => return serve(&args).await,
    }
    ExitCode::SUCCESS
}
