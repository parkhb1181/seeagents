//! Entry points for the `seeagents` command line (everything except starting the
//! server, which is [`crate::run`]).

use crate::{board, delegate, mcp, platform, server, updater};
use std::process::ExitCode;

/// Run to the end, or drop the run (and the agents it started) when this process is told
/// to end: Ctrl+C, and on Unix also SIGTERM (a tool's time limit, an MCP host closing)
/// and SIGHUP (a closed terminal). `Err` is the exit code, 128 plus the signal.
pub(crate) async fn interruptible<T>(run: impl Future<Output = T>) -> Result<T, u8> {
    #[cfg(unix)]
    let (terminate, hang_up) = (signalled(libc::SIGTERM), signalled(libc::SIGHUP));
    #[cfg(not(unix))]
    let (terminate, hang_up) = (std::future::pending(), std::future::pending());
    tokio::select! {
        result = run => Ok(result),
        Ok(()) = tokio::signal::ctrl_c() => Err(130),
        () = terminate => Err(143),
        () = hang_up => Err(129),
    }
}

/// Completes when this process gets `signal`, which is listened for from this call on.
/// One the caller had ignored (`nohup`) stays ignored.
#[cfg(unix)]
fn signalled(signal: libc::c_int) -> impl Future<Output = ()> {
    use tokio::signal::unix::{SignalKind, signal as listen};
    // SAFETY: only reads the current action into a zeroed struct of its type.
    let ignored = unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
    };
    let listener = (!ignored)
        .then(|| listen(SignalKind::from_raw(signal)).ok())
        .flatten();
    async move {
        match listener {
            Some(mut listener) => {
                listener.recv().await;
            }
            None => std::future::pending().await,
        }
    }
}

/// Commands shared by the standalone executable and the desktop app's CLI link.
#[derive(Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Cook {
        full: bool,
        json: bool,
        refresh: bool,
        task: Option<&'a str>,
        lang: Option<&'a str>,
    },
    Usage {
        days: u64,
        json: bool,
    },
    Delegate(&'a [String]),
    ApproveHook,
    Open,
    Board {
        all: bool,
    },
    Update {
        check: bool,
    },
    Skill,
    Mcp,
    Version,
    Help,
    /// A usage error, with the command and the argument it is about.
    Invalid(String),
}

/// `--name=value` as name and value, for the options in `names` that take one.
/// Everything else stays whole.
fn split_value<'a>(arg: &'a str, names: &[&str]) -> (&'a str, Option<&'a str>) {
    match arg.split_once('=') {
        Some((name, value)) if names.contains(&name) => (name, Some(value)),
        _ => (arg, None),
    }
}

/// The value of an option: the part after `=`, else the next argument. Another option
/// in its place means that the value was left out.
fn value_of<'a>(
    name: &str,
    joined: Option<&'a str>,
    options: &mut impl Iterator<Item = &'a str>,
) -> Result<&'a str, String> {
    joined
        .or_else(|| options.next())
        .filter(|value| !value.starts_with('-'))
        .ok_or_else(|| format!("{name} requires a value"))
}

fn unknown(arg: &str) -> String {
    if arg.starts_with('-') {
        format!("unknown option `{arg}`")
    } else {
        format!("unexpected argument `{arg}`")
    }
}

/// Arguments that are not blank (an unset shell variable in quotes).
fn given(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .filter(|a| !a.trim().is_empty())
}

/// Was one of `names` given to a command that takes nothing else?
fn flag(args: &[String], names: &[&str]) -> Result<bool, String> {
    let mut found = false;
    for arg in given(args) {
        if !names.contains(&arg) {
            return Err(unknown(arg));
        }
        found = true;
    }
    Ok(found)
}

impl<'a> Command<'a> {
    /// Parse arguments after argv[0]. Each executable owns its default startup path.
    pub fn parse(args: &'a [String]) -> Option<Self> {
        let (name, args) = args.split_first()?;
        let help = args.iter().any(|a| a == "--help" || a == "-h");
        let command = match name.as_str() {
            "delegate" => Ok(Self::Delegate(args)),
            // Lenient: Claude Code takes exit code 2 of a permission hook as a refusal.
            "approve-hook" => Ok(Self::ApproveHook),
            "--help" | "-h" | "help" => Ok(Self::Help),
            "cook" | "status" | "refresh" | "usage" | "open" | "board" | "update" | "skill"
            | "--mcp" | "mcp" | "--version" | "-V" | "version" | "serve"
                if help =>
            {
                Ok(Self::Help)
            }
            "cook" | "status" | "refresh" => Self::parse_cook(name, args),
            "usage" => Self::parse_usage(args),
            "open" => flag(args, &[]).map(|_| Self::Open),
            "board" => flag(args, &["--all"]).map(|all| Self::Board { all }),
            "update" => flag(args, &["--check", "-c"]).map(|check| Self::Update { check }),
            "skill" => flag(args, &[]).map(|_| Self::Skill),
            "--mcp" | "mcp" => flag(args, &[]).map(|_| Self::Mcp),
            "--version" | "-V" | "version" => flag(args, &[]).map(|_| Self::Version),
            _ => return None,
        };
        Some(command.unwrap_or_else(|problem| Self::Invalid(format!("{name}: {problem}"))))
    }

    fn parse_cook(name: &str, args: &'a [String]) -> Result<Self, String> {
        let (mut task, mut lang, mut json) = (None, None, false);
        let mut refresh = name == "refresh";
        let mut options = args.iter().map(String::as_str);
        while let Some(arg) = options.next() {
            let (option, joined) = split_value(arg, &["--task", "--lang"]);
            match option {
                "--task" | "-t" => task = Some(value_of(option, joined, &mut options)?),
                "--lang" | "-l" => lang = Some(value_of(option, joined, &mut options)?),
                "--json" => json = true,
                "--ko" => lang = Some("ko"),
                "--refresh" | "-r" => refresh = true,
                _ if arg.trim().is_empty() => {}
                _ => return Err(unknown(arg)),
            }
        }
        Ok(Self::Cook {
            full: name == "status",
            json,
            refresh,
            task,
            lang,
        })
    }

    fn parse_usage(args: &[String]) -> Result<Self, String> {
        let (mut days, mut json) = (30, false);
        let mut options = given(args);
        while let Some(arg) = options.next() {
            match split_value(arg, &["--days"]) {
                ("--days", joined) => {
                    let value = joined
                        .or_else(|| options.next())
                        .ok_or("--days requires a value")?;
                    days = value
                        .parse()
                        .map_err(|_| format!("invalid --days value `{value}`"))?;
                    if !crate::usage::DAYS.contains(&days) {
                        let (first, last) = (crate::usage::DAYS.start(), crate::usage::DAYS.end());
                        return Err(format!("--days takes a number from {first} to {last}"));
                    }
                }
                ("--json", _) => json = true,
                _ => return Err(unknown(arg)),
            }
        }
        Ok(Self::Usage { days, json })
    }

    pub async fn run(self) -> ExitCode {
        match self {
            Self::Invalid(problem) => {
                eprintln!("seeagents {problem}");
                return ExitCode::from(2);
            }
            Self::Cook {
                full,
                json,
                refresh,
                task,
                lang,
            } => {
                let default_lang = std::env::var("SEEAGENTS_LANG").ok();
                let lang = lang.or(default_lang.as_deref()).unwrap_or("en");
                mcp::run_cli_cook(task.map(str::to_owned), full, refresh, lang, json).await;
            }
            Self::Usage { days, json } => {
                load_saved_settings().await;
                let rows = crate::usage::report(days);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
                    );
                } else {
                    for row in rows {
                        println!(
                            "{}\t{}\t{}\t{}\t{}",
                            row.day,
                            row.provider,
                            row.model,
                            row.project,
                            row.cost
                                .map(|c| format!("${c:.4}"))
                                .unwrap_or_else(|| "—".into())
                        );
                    }
                }
            }
            Self::Delegate(args) => return delegate(args).await,
            Self::ApproveHook => return approve_hook().await,
            Self::Open => {
                if let Err(message) = open_dashboard().await {
                    eprintln!("seeagents: {message}");
                    return ExitCode::FAILURE;
                }
            }
            Self::Board { all } => {
                // The board follows the saved roots and provider toggles.
                load_saved_settings().await;
                board_counts(all);
            }
            Self::Update { check } => update(check).await,
            Self::Skill => skill_guide(),
            Self::Mcp => {
                load_saved_settings().await;
                if let Err(code) = interruptible(mcp_stdio()).await {
                    // Pending runs have dropped. Tokio's blocking stdin read can otherwise
                    // keep the standalone runtime alive until the client closes its pipe.
                    std::process::exit(code.into());
                }
            }
            Self::Version => println!("{}", version_line()),
            Self::Help => println!(
                "seeagents [serve] [--port N] [--no-port-fallback] [--static-dir DIR] [--data-dir DIR] [--no-background]   (standalone build; the desktop app opens its window instead)\n\
                 seeagents cook | status | refresh [--lang ko|en|ja|zh-CN] [--refresh] [--json]   (--task T: filter Cook Order)\n\
                 seeagents usage [--days N] [--json]   (N: 1 to 120, default 30)\n\
                 seeagents delegate [--to auto|codex|claude|agy] [--write] [--fresh] [--cd DIR] [--max-chars N] [--timeout SECS] [--json] TASK...\n\
                 seeagents board [--all] | open | update [--check] | skill | --mcp | version"
            ),
        }
        ExitCode::SUCCESS
    }
}

/// Options of `seeagents [serve]`, for both executables. Words are ignored: whatever is
/// no command has always started the server.
pub fn server_options(args: &[String]) -> Result<crate::ServerOptions, String> {
    let env = |name: &str| std::env::var(name).ok();
    let mut opts = crate::ServerOptions::default();
    let mut port = None;
    let mut options = args.iter().map(String::as_str);
    while let Some(arg) = options.next() {
        let (option, joined) = split_value(arg, &["--port", "--static-dir", "--data-dir"]);
        match option {
            "--port" | "-p" => port = Some(value_of(option, joined, &mut options)?.to_owned()),
            "--static-dir" => {
                opts.static_dir = Some(value_of(option, joined, &mut options)?.into());
            }
            "--data-dir" => opts.data_dir = Some(value_of(option, joined, &mut options)?.into()),
            "--no-port-fallback" => opts.port_fallback = false,
            // Routes only: no account discovery, quota refresh, news or update checks.
            "--no-background" => opts.background_tasks = false,
            // The desktop app's login item passes it; the server has no window to hide.
            "--background" => {}
            _ if arg.starts_with('-') => return Err(unknown(arg)),
            _ => {}
        }
    }
    if let Some(raw) = port.or_else(|| env("SEEAGENTS_PORT")) {
        opts.port = raw
            .trim()
            .parse()
            .map_err(|_| format!("invalid port: {raw}"))?;
    }
    if opts.data_dir.is_none() {
        opts.data_dir = env("SEEAGENTS_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(Into::into);
    }
    Ok(opts)
}

/// The settings saved by the app (custom agent CLI paths, enabled providers) for the
/// commands that find and start agents themselves instead of asking the server.
/// No legacy migration and no settings written back (loading may still create the
/// data directory, or set a corrupt store file aside, like any store load).
async fn load_saved_settings() {
    let store = crate::store::Store::load_from(&crate::store::default_data_dir());
    crate::settings::set_current(store.settings().await);
}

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
    mcp::run_cli_cook(task, full, refresh, lang, false).await;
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

/// `seeagents open`: open the verified dashboard with a single-use ticket.
pub async fn open_dashboard() -> Result<(), String> {
    let token = api_token().ok_or("No SeeAgents API token; start the server first")?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let url = server::verified_local_server(&http, &token)
        .await
        .map_err(|_| "Could not verify the local SeeAgents server")?;
    let ticket = http
        .post(format!("{url}/api/auth/ticket"))
        .bearer_auth(&token)
        .header(crate::security::CLIENT_HEADER, "1")
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?
        .error_for_status()
        .map_err(|e| e.without_url().to_string())?
        .json::<serde_json::Value>()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let ticket = ticket["ticket"].as_str().ok_or("Missing browser ticket")?;
    platform::open_url(&format!("{url}/?ticket={ticket}"))
}

/// URL of this user's SeeAgents server for the default data directory, when one is
/// running: it has to prove it knows this user's API token (the token itself is not
/// sent). A server of another account, an older build or a `--data-dir` server on the
/// recorded or default port does not count.
pub async fn running_server() -> Option<String> {
    let token = api_token()?;
    let http = reqwest::Client::builder().no_proxy().build().ok()?;
    server::verified_local_server(&http, &token).await.ok()
}

const DELEGATE_HELP: &str = "Usage: seeagents delegate [OPTIONS] TASK...
Use - as the task to read it from stdin.

  -t, --to auto|codex|claude|agy  Choose an agent (default auto)
  -w, --write                     Allow file edits (required for agy)
      --fresh                     Start a new session instead of resuming one
  -C, --cd DIR                    Work in DIR (default current directory)
      --max-chars N               Limit answer length (500–100000, default 6000)
      --timeout SECS              Stop after SECS seconds (30–7200, default 1200)
      --json                      Print the result as JSON
  -h, --help                      Show this help before the task
      --                          Treat all remaining arguments as task text";

/// None requests help. Leave path resolution and stdin to the caller.
fn parse_delegate(args: &[String]) -> Result<Option<(delegate::DelegateReq, bool)>, String> {
    let mut req = delegate::DelegateReq {
        to: None,
        task: String::new(),
        cwd: ".".into(),
        write: false,
        fresh: false,
        max_chars: 6000,
        timeout: std::time::Duration::from_secs(1200),
    };
    let mut json = false;
    let mut words: Vec<&str> = Vec::new();
    let mut options = args.iter().map(String::as_str);
    while let Some(arg) = options.next() {
        let before_task =
            words.is_empty() || matches!(words.as_slice(), [word] if word.trim() == "-");
        let (option, joined) = split_value(arg, &["--to", "--cd", "--max-chars", "--timeout"]);
        let mut value = || {
            joined
                .or_else(|| options.next())
                .ok_or_else(|| format!("{option} requires a value"))
        };
        match option {
            "--help" | "-h" if before_task => return Ok(None),
            "help" if args.len() == 1 => return Ok(None),
            "--to" | "-t" => {
                let v = value()?;
                if v != "auto" {
                    req.to = Some(delegate::Target::parse(v).ok_or_else(|| {
                        format!("unknown agent `{v}` (auto, codex, claude, agy)")
                    })?);
                }
            }
            "--cd" | "-C" => req.cwd = value()?.into(),
            "--max-chars" => {
                req.max_chars = value()?
                    .parse::<usize>()
                    .map_err(|_| "invalid --max-chars value")?
                    .clamp(500, 100_000);
            }
            "--timeout" => {
                let secs = value()?
                    .parse::<u64>()
                    .map_err(|_| "invalid --timeout value")?
                    .clamp(30, 7200);
                req.timeout = std::time::Duration::from_secs(secs);
            }
            "--write" | "-w" => req.write = true,
            "--fresh" => req.fresh = true,
            "--json" => json = true,
            "--" => {
                words.extend(options);
                break;
            }
            _ if before_task && arg.trim().is_empty() => continue,
            _ if before_task && arg.starts_with('-') && arg != "-" => {
                return Err(format!("unknown option `{arg}`"));
            }
            _ => words.push(arg),
        }
    }
    req.task = words.join(" ");
    Ok(Some((req, json)))
}

pub async fn delegate(args: &[String]) -> ExitCode {
    let (mut req, json) = match parse_delegate(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            println!("{DELEGATE_HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("seeagents delegate: {e}");
            return ExitCode::from(2);
        }
    };
    load_saved_settings().await;
    req.cwd = absolute_dir(req.cwd);
    if req.task.trim() == "-" {
        use std::io::Read;
        req.task.clear();
        let _ = std::io::stdin().read_to_string(&mut req.task);
    }
    let result = match interruptible(delegate::run(req)).await {
        Ok(result) => result,
        Err(code) => return ExitCode::from(code),
    };
    match result {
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

/// `--cd` as one stable absolute path: delegated sessions are remembered per folder,
/// so `--cd .` from two projects must not share one key.
fn absolute_dir(raw: impl Into<std::path::PathBuf>) -> std::path::PathBuf {
    let path = raw.into();
    // Windows: no `\\?\` verbatim prefix (some agent CLIs reject it); `absolute`
    // already resolves `.` and `..` there.
    #[cfg(unix)]
    let resolved = std::fs::canonicalize(&path).or_else(|_| std::path::absolute(&path));
    #[cfg(not(unix))]
    let resolved = std::path::absolute(&path);
    resolved.unwrap_or(path)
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
        .redirect(reqwest::redirect::Policy::none())
        .timeout(crate::approvals::MAX_WAIT + std::time::Duration::from_secs(15))
        .build()
    else {
        return ExitCode::SUCCESS;
    };
    let Some(token) = api_token() else {
        return ExitCode::SUCCESS;
    };
    let Ok(url) = server::verified_local_server(&http, &token).await else {
        return ExitCode::SUCCESS;
    };
    let answer = http
        .post(format!("{url}/api/approvals/request"))
        .bearer_auth(&token)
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
    fn cook_status_and_refresh_forward_their_options() {
        for (args, full, refresh, task, lang) in [
            (vec!["cook"], false, false, None, None),
            (
                vec!["status", "--lang", "ja"],
                true,
                false,
                None,
                Some("ja"),
            ),
            (
                vec!["refresh", "-t", "coding"],
                false,
                true,
                Some("coding"),
                None,
            ),
            (
                vec!["status", "--task", "review", "-l", "en", "--ko", "-r"],
                true,
                true,
                Some("review"),
                Some("ko"),
            ),
        ] {
            let args: Vec<_> = args.into_iter().map(String::from).collect();
            assert_eq!(
                Command::parse(&args),
                Some(Command::Cook {
                    full,
                    json: false,
                    refresh,
                    task,
                    lang
                })
            );
        }
    }

    #[test]
    fn quota_cli_json_and_usage_days() {
        let status = ["status", "--json"].map(str::to_owned);
        assert_eq!(
            Command::parse(&status),
            Some(Command::Cook {
                full: true,
                json: true,
                refresh: false,
                task: None,
                lang: None
            })
        );
        let cook = ["cook", "--json", "--task", "coding"].map(str::to_owned);
        assert_eq!(
            Command::parse(&cook),
            Some(Command::Cook {
                full: false,
                json: true,
                refresh: false,
                task: Some("coding"),
                lang: None
            })
        );
        let usage = ["usage", "--days", "7", "--json"].map(str::to_owned);
        assert_eq!(
            Command::parse(&usage),
            Some(Command::Usage {
                days: 7,
                json: true
            })
        );
    }

    #[test]
    fn option_values_can_follow_an_equals_sign() {
        let parse = |line: &'static str| {
            let args: Vec<String> = delegate_args(line);
            format!("{:?}", Command::parse(&args))
        };
        for (joined, spaced) in [
            ("usage --days=7", "usage --days 7"),
            ("cook --task=coding", "cook --task coding"),
            ("status --lang=ja --json", "status --lang ja --json"),
        ] {
            assert_eq!(parse(joined), parse(spaced));
        }
        let input = "--to=codex --cd=a=b --max-chars=900 read --timeout=60 this";
        let (req, _) = parse_delegate(&delegate_args(input)).unwrap().unwrap();
        assert_eq!(req.to, Some(delegate::Target::Codex));
        assert_eq!(req.cwd, std::path::Path::new("a=b"));
        assert_eq!((req.max_chars, req.timeout.as_secs()), (900, 60));
        assert_eq!(req.task, "read this");
    }

    #[test]
    fn unknown_options_and_unreadable_values_are_named() {
        for (line, named) in [
            ("usage --days 7d", "`7d`"),
            ("usage --days=-1", "`-1`"),
            ("usage --days 0", "from 1 to 120"),
            ("usage --days 121", "from 1 to 120"),
            ("usage --days", "--days"),
            ("usage --day 7", "`--day`"),
            ("usage 7", "`7`"),
            ("cook --taks coding", "`--taks`"),
            ("cook --task --json", "--task"),
            ("cook --json=1", "`--json=1`"),
            ("status --lang", "--lang"),
            ("board --everything", "`--everything`"),
            ("update --chek", "`--chek`"),
            ("open --now", "`--now`"),
            ("skill -x", "`-x`"),
            ("version --json", "`--json`"),
            ("--mcp --port", "`--port`"),
        ] {
            let args = delegate_args(line);
            let Some(Command::Invalid(problem)) = Command::parse(&args) else {
                panic!("{line} was accepted");
            };
            let command = line.split(' ').next().unwrap();
            assert!(problem.starts_with(&format!("{command}: ")), "{problem}");
            assert!(problem.contains(named), "{problem}");
        }
        for line in ["cook --help", "update -h", "serve --help", "help cook"] {
            assert_eq!(Command::parse(&delegate_args(line)), Some(Command::Help));
        }
        for (line, command) in [
            ("board --all", Command::Board { all: true }),
            ("update -c", Command::Update { check: true }),
            ("approve-hook --any", Command::ApproveHook),
        ] {
            assert_eq!(Command::parse(&delegate_args(line)), Some(command));
        }
        // An empty variable in quotes is no argument.
        let blank = ["board".to_owned(), String::new()];
        assert_eq!(Command::parse(&blank), Some(Command::Board { all: false }));
    }

    #[test]
    fn server_options_name_what_they_cannot_read() {
        for line in [
            "serve --data-dir",
            "--data-dir --port 5000",
            "--static-dir",
            "serve -p",
            "--port 80a",
            "--prot 5000",
            "serve --no-fallback",
        ] {
            assert!(server_options(&delegate_args(line)).is_err(), "{line}");
        }
        for line in [
            "serve --data-dir /tmp/x --port 5000 --no-background",
            "--data-dir=/tmp/x --port=5000 --no-background --background",
        ] {
            let opts = server_options(&delegate_args(line)).unwrap();
            assert_eq!(opts.data_dir, Some("/tmp/x".into()));
            assert_eq!((opts.port, opts.background_tasks), (5000, false));
            assert!(opts.port_fallback);
        }
        assert!(server_options(&delegate_args("whatever")).is_ok());
    }

    #[test]
    fn recognizes_open_and_cli_aliases() {
        for (arg, command) in [
            ("open", Command::Open),
            ("--help", Command::Help),
            ("-h", Command::Help),
            ("help", Command::Help),
            ("--mcp", Command::Mcp),
            ("mcp", Command::Mcp),
            ("-V", Command::Version),
            ("--version", Command::Version),
            ("version", Command::Version),
        ] {
            assert_eq!(Command::parse(&[arg.to_owned()]), Some(command));
        }
    }

    #[test]
    fn leaves_server_and_desktop_startup_to_the_caller() {
        assert_eq!(Command::parse(&[]), None);
        for first in [
            "serve",
            "--port",
            "--background",
            "--popover",
            "-psn_0_123",
            "unknown",
        ] {
            assert_eq!(Command::parse(&[first.to_owned(), "cook".to_owned()]), None);
        }
    }

    fn delegate_args(input: &str) -> Vec<String> {
        input.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn delegate_help_only_before_the_task() {
        for input in [
            "--help",
            "-h",
            "help",
            "--write -h task",
            "--to claude --help",
            "- --help",
        ] {
            assert!(parse_delegate(&delegate_args(input)).unwrap().is_none());
        }
        for (input, task) in [
            ("explain the --help flag", "explain the --help flag"),
            ("explain -h --unknown", "explain -h --unknown"),
            ("- explain --timout 60", "- explain --timout 60"),
            ("help me", "help me"),
            ("--fresh help", "help"),
            ("-- --help -h --write --to", "--help -h --write --to"),
            ("--cd --help task", "task"),
        ] {
            let (req, _) = parse_delegate(&delegate_args(input)).unwrap().unwrap();
            assert_eq!(req.task, task);
            assert!(!req.write);
        }
    }

    #[test]
    fn delegate_blank_arguments_do_not_start_the_task() {
        for prefix in ["", "  ", "-"] {
            let mut args = vec![prefix.into(), " \t".into(), "--help".into()];
            assert!(parse_delegate(&args).unwrap().is_none());
            args[2] = "--timout".into();
            assert!(parse_delegate(&args).is_err());
        }
    }

    #[test]
    fn delegate_rejects_bad_options_and_values() {
        for input in [
            "--oops task",
            "- --timout 60",
            "-x",
            "--fresh --oops",
            "--to",
            "task -t",
            "--cd",
            "-C",
            "--max-chars",
            "--timeout",
            "--to other",
            "-t -h",
            "--max-chars x",
            "task --timeout -1",
            "--timeout --help",
        ] {
            assert!(parse_delegate(&delegate_args(input)).is_err(), "{input}");
        }
    }

    #[test]
    fn delegate_options_can_follow_words_and_stdin() {
        let input = "-t codex read -C src -w this --fresh --max-chars 42 --timeout 9999 --json";
        let (req, json) = parse_delegate(&delegate_args(input)).unwrap().unwrap();
        assert_eq!(req.task, "read this");
        assert_eq!(req.to, Some(delegate::Target::Codex));
        assert_eq!(req.cwd, std::path::Path::new("src"));
        assert!(req.write && req.fresh && json);
        assert_eq!((req.max_chars, req.timeout.as_secs()), (500, 7200));

        let input = "--to auto - --write --cd -h";
        let (req, json) = parse_delegate(&delegate_args(input)).unwrap().unwrap();
        assert_eq!(req.task, "-");
        assert_eq!(req.to, None);
        assert_eq!(req.cwd, std::path::Path::new("-h"));
        assert!(req.write && !req.fresh && !json);
        assert_eq!((req.max_chars, req.timeout.as_secs()), (6000, 1200));
    }

    #[test]
    fn delegate_folder_is_absolute_and_resolved() {
        let here = absolute_dir(".");
        assert!(here.is_absolute());
        assert_eq!(absolute_dir("./src/.."), here);
        let missing = absolute_dir("no-such-folder-here");
        assert!(missing.is_absolute());
    }

    #[test]
    fn hook_steps_aside_only_in_owned_processes() {
        assert!(hook_steps_aside(Some("1")));
        assert!(!hook_steps_aside(None));
        assert!(!hook_steps_aside(Some("0")));
    }
}
