use seeagents::cli;
use std::process::ExitCode;

pub fn requested(args: &[String]) -> bool {
    matches!(
        args.first().and_then(|a| a.split('=').next()),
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
            "--port=5000",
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
}
