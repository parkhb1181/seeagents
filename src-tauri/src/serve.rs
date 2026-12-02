use seeagents::{ServerOptions, cli};
use std::{path::PathBuf, process::ExitCode};

/// The value after an option. An option given without one (at the end, or followed by
/// another option) is a usage error, not "use the default data directory".
fn value_after(args: &[String], names: &[&str]) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| names.contains(&a.as_str())) else {
        return Ok(None);
    };
    match args.get(i + 1) {
        Some(value) if !value.starts_with('-') => Ok(Some(value.clone())),
        _ => Err(format!("{} needs a value", args[i])),
    }
}

fn server_options(args: &[String]) -> Result<ServerOptions, String> {
    let mut opts = ServerOptions::default();
    let port =
        value_after(args, &["--port", "-p"])?.or_else(|| std::env::var("SEEAGENTS_PORT").ok());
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
    opts.static_dir = value_after(args, &["--static-dir"])?.map(PathBuf::from);
    opts.data_dir = value_after(args, &["--data-dir"])?
        .or_else(|| {
            std::env::var("SEEAGENTS_DATA_DIR")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .map(PathBuf::from);
    Ok(opts)
}

pub fn requested(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some(
            "serve"
                | "--port"
                | "-p"
                | "--no-port-fallback"
                | "--static-dir"
                | "--data-dir"
                | "--no-background"
        )
    )
}

pub async fn run(args: &[String]) -> ExitCode {
    let opts = match server_options(args) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn only_explicit_server_invocations_bypass_the_gui() {
        for first in [
            "serve",
            "--port",
            "-p",
            "--data-dir",
            "--static-dir",
            "--no-port-fallback",
            "--no-background",
        ] {
            assert!(requested(&args(&[first])));
        }
        for args in [
            args(&[]),
            args(&["--background"]),
            args(&["--popover"]),
            args(&["cook", "--data-dir"]),
        ] {
            assert!(!requested(&args));
        }
    }

    #[test]
    fn options_without_a_value_are_usage_errors() {
        for list in [
            &["serve", "--data-dir"][..],
            &["--data-dir", "--port", "5000"],
            &["--static-dir"],
            &["serve", "-p"],
        ] {
            assert!(server_options(&args(list)).is_err(), "{list:?}");
        }
        let opts =
            server_options(&args(&["serve", "--data-dir", "/tmp/x", "--port", "5000"])).unwrap();
        assert_eq!(opts.data_dir, Some(PathBuf::from("/tmp/x")));
        assert_eq!(opts.port, 5000);
    }
}
