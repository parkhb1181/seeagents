//! Phones reach this computer directly: the relay (relay/, as a library) runs inside
//! SeeAgents for this computer alone, on a loopback port, and Tailscale Funnel gives that
//! port a public HTTPS address. The phone needs only the QR; messages stay sealed end to
//! end exactly as with a separate relay (docs/REMOTE-PROTOCOL.md).
//!
//! Funnel runs in the foreground (`tailscale funnel <port>`): its address ends with the
//! process, so nothing stays published after SeeAgents quits, and the user's own
//! `tailscale serve` settings are never written.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::platform::{self, Hidden};
use crate::remote::Remote;
use crate::sessions::owned::registry;

/// The only ports Funnel publishes.
const FUNNEL_PORTS: [u16; 3] = [443, 8443, 10000];
const DIR: &str = "phone-direct";
const PID_FILE: &str = "tailscale.json";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
/// How often setup steps the user does in Tailscale are looked for.
const POLL: Duration = Duration::from_secs(3);
/// How often a published address is checked.
const RECHECK: Duration = Duration::from_secs(30);
/// How long a published address may stay unseen from the internet before phones are let
/// try anyway: this network may not allow the check at all.
const UNSEEN: Duration = Duration::from_secs(180);
/// How long Tailscale may take to publish once nothing is left to approve.
const PUBLISH: Duration = Duration::from_secs(90);
/// How long a tunnel has to end by itself.
const END: Duration = Duration::from_secs(5);
/// Contact for the push services (RFC 8292 `sub`); Apple refuses a made-up one.
const PUSH_CONTACT: &str = "https://github.com/parkhb1181/seeagents";

/// Where turning it on has got to, and what the user has to do next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    #[default]
    Off,
    Starting,
    /// Tailscale is not on this computer.
    NotInstalled,
    /// Tailscale is there, but signed out or switched off.
    NotRunning,
    /// The user's tailnet does not allow Funnel yet; Tailscale's page to allow it.
    NeedsApproval {
        approve_url: String,
    },
    /// Every port (or the one paired phones know) is taken by another serve setting.
    PortBusy,
    Failed {
        detail: String,
    },
    /// Published, but not yet open from the internet (a new name takes a while to spread).
    Opening,
    /// `confirmed`: seen from the internet. Otherwise this network did not let us look.
    Ready {
        confirmed: bool,
    },
}

/// A running `tailscale funnel`. It is ended with everything it started: on macOS the
/// command is a shell script, and ending only that would leave the address published.
pub(crate) struct Tunnel(u32);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let pid = self.0;
        registry::signal(pid, cfg!(unix), "TERM");
        // The note of it stays until the next start has seen it gone.
        std::thread::spawn(move || {
            if !end(pid) {
                tracing::warn!("a phone tunnel did not end");
            }
        });
    }
}

fn running(pid: u32) -> bool {
    if cfg!(unix) {
        // The whole group: the program itself can outlive the script that started it.
        registry::signal(pid, true, "0")
    } else {
        registry::alive(pid)
    }
}

/// Wait for a tunnel that was told to end, and end it by force if it does not.
fn end(pid: u32) -> bool {
    let gone = |limit: Duration| {
        let until = std::time::Instant::now() + limit;
        while running(pid) {
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    };
    gone(END) || {
        registry::signal(pid, cfg!(unix), "KILL");
        gone(Duration::from_secs(2))
    }
}

/// What the relay inside this app needs.
pub(crate) struct Host {
    pub desktop_id: String,
    pub desktop_secret: String,
    /// SeeAgents' data folder; `None` keeps everything in memory (tests).
    pub data_dir: Option<PathBuf>,
    pub web_dist: Option<PathBuf>,
    /// Which turning-on this is; an earlier one may no longer change anything.
    pub run: u64,
}

impl Host {
    fn dir(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join(DIR))
    }
}

/// The relay, served until this is dropped.
struct Served {
    addr: SocketAddr,
    _stop: oneshot::Sender<()>,
}

async fn serve_relay(host: &Host) -> Result<Served, String> {
    #[cfg(unix)]
    crate::terminal::allow_open_files();
    use seeagents_relay::push::{VapidKeys, WebPushSender};
    use seeagents_relay::store::{Check, Store};
    use sha2::{Digest, Sha256};

    let dir = host.dir();
    if let Some(dir) = &dir {
        crate::store::create_private_dir(dir).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        crate::security::restrict_windows_acl(dir, true).map_err(|e| e.to_string())?;
    }
    let store = Store::open(dir.clone()).map_err(|e| e.to_string())?;
    // This computer is registered before anyone can connect, so nobody else can take its id.
    let hash: String = Sha256::digest(host.desktop_secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let known = match store.check(&host.desktop_id, &hash) {
        Check::Unknown => store.register(&host.desktop_id, &hash),
        known => known,
    };
    if known != Check::Match {
        return Err("phone relay data could not be saved or read".into());
    }
    let keys = VapidKeys::load_or_create(None, dir.as_deref())?;
    let public = keys.public_key.clone();
    let settings = seeagents_relay::Settings {
        static_dir: host.web_dist.clone(),
        // Only Tailscale (or a program on this computer) connects to the loopback port.
        trust_proxy: true,
        only_desktop: Some(host.desktop_id.clone()),
        // Strangers share the app's file descriptors with everything else it does.
        max_connections: 64,
        ..Default::default()
    };
    let pusher = Arc::new(WebPushSender::new(keys, PUSH_CONTACT.into()));
    let relay = seeagents_relay::Relay::new(settings, store, public, pusher);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let served = seeagents_relay::serve(listener, relay, async move {
            let _ = stopped.await;
        })
        .await;
        if let Err(error) = served {
            tracing::warn!(kind = ?error.kind(), "phone relay in this app ended with an error");
        }
    });
    Ok(Served { addr, _stop: stop })
}

/// The Tailscale command, wherever its installers put it.
#[cfg_attr(test, allow(dead_code))] // tests bring their own
pub(crate) fn find_tailscale() -> Option<PathBuf> {
    let bundled = if cfg!(target_os = "macos") {
        Some(PathBuf::from(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ))
    } else if cfg!(windows) {
        std::env::var_os("ProgramFiles")
            .map(|dir| PathBuf::from(dir).join("Tailscale").join("tailscale.exe"))
    } else {
        None
    };
    platform::find_cli_binary("tailscale").or_else(|| bundled.filter(|p| p.is_file()))
}

/// Bring up the Tailscale app, where the user signs in.
pub(crate) fn open_app() -> bool {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.args(["-a", "Tailscale"]);
        c
    } else if cfg!(windows) {
        let Some(dir) = std::env::var_os("ProgramFiles") else {
            return false;
        };
        let app = PathBuf::from(dir)
            .join("Tailscale")
            .join("tailscale-ipn.exe");
        // It stays running: do not wait for it.
        return std::process::Command::new(app).hidden().spawn().is_ok();
    } else {
        return false;
    };
    command.status().is_ok_and(|s| s.success())
}

fn command(tailscale: &Path, args: &[&str]) -> Command {
    let mut std = std::process::Command::new(tailscale);
    std.hidden()
        .args(args)
        // The macOS app's program is a command line only when told so.
        .env("TAILSCALE_BE_CLI", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut cmd = Command::from(std);
    crate::sessions::prepare_process_tree(&mut cmd);
    cmd
}

async fn json(tailscale: &Path, args: &[&str]) -> Option<Value> {
    let out = tokio::time::timeout(COMMAND_TIMEOUT, command(tailscale, args).output())
        .await
        .ok()?
        .ok()?;
    // `status` fails while signed out, and still says so in its JSON.
    serde_json::from_slice(&out.stdout).ok()
}

/// This computer's name in the tailnet (`mac.tail1234.ts.net`) while Tailscale is up.
async fn tailnet_name(tailscale: &Path) -> Option<String> {
    let status = json(tailscale, &["status", "--json", "--peers=false"]).await?;
    name_in(&status)
}

fn name_in(status: &Value) -> Option<String> {
    if status["BackendState"] != "Running" {
        return None;
    }
    let name = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
    (plain && name.ends_with(".ts.net")).then(|| name.to_ascii_lowercase())
}

/// Every serve setting: the kept ones, and those of commands still running.
fn serve_configs(serve: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(serve).chain(
        serve["Foreground"]
            .as_object()
            .into_iter()
            .flat_map(|sessions| sessions.values()),
    )
}

/// The public port to use. Paired phones keep their key under one address, so a port used
/// before is the only choice from then on.
fn pick_port(serve: &Value, before: Option<u16>) -> Option<u16> {
    let taken = |port: u16| {
        serve_configs(serve).any(|config| config["TCP"].get(port.to_string()).is_some())
    };
    match before {
        Some(port) => (!taken(port)).then_some(port),
        None => FUNNEL_PORTS.into_iter().find(|port| !taken(*port)),
    }
}

/// Whether Tailscale publishes `host:port` from our loopback port.
fn published(serve: &Value, host: &str, port: u16, local: u16) -> bool {
    let key = format!("{host}:{port}");
    let target = format!("http://127.0.0.1:{local}");
    serve_configs(serve).any(|config| {
        config["AllowFunnel"][&key] == true
            && config["Web"][&key]["Handlers"]["/"]["Proxy"] == target.as_str()
    })
}

fn origin(host: &str, port: u16) -> String {
    match port {
        443 => format!("https://{host}"),
        port => format!("https://{host}:{port}"),
    }
}

/// Whether the address opens from the internet, as a phone will see it. This computer's
/// own resolver answers with its address inside the tailnet, so a public one is asked.
#[cfg(not(test))]
async fn reachable(_tailscale: &Path, name: &str, port: u16) -> bool {
    async fn look(name: &str, port: u16) -> Option<bool> {
        let limit = Duration::from_secs(8);
        let dns: Value = reqwest::Client::builder()
            .timeout(limit)
            .build()
            .ok()?
            .get(format!(
                "https://cloudflare-dns.com/dns-query?name={name}&type=A"
            ))
            .header("Accept", "application/dns-json")
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let at = public_addresses(&dns, port);
        if at.is_empty() {
            return None;
        }
        let answer = reqwest::Client::builder()
            .timeout(limit)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(name, &at)
            .build()
            .ok()?
            .get(format!("{}/healthz", origin(name, port)))
            .send()
            .await
            .ok()?;
        Some(answer.status().is_success())
    }
    look(name, port).await == Some(true)
}

/// Tests say so with a file beside their stand-in for the command.
#[cfg(test)]
async fn reachable(tailscale: &Path, _name: &str, _port: u16) -> bool {
    tailscale.with_file_name("reachable").exists()
}

/// The addresses in a DNS answer (JSON), without this tailnet's own.
fn public_addresses(dns: &Value, port: u16) -> Vec<SocketAddr> {
    dns["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|answer| answer["type"] == 1)
        .filter_map(|answer| answer["data"].as_str()?.parse::<std::net::Ipv4Addr>().ok())
        .filter(|ip| {
            let [a, b, ..] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || (a == 100 && (64..128).contains(&b)))
        })
        .map(|ip| SocketAddr::from((ip, port)))
        .collect()
}

/// Tailscale's own page in a line the command printed. Nothing else is ever offered to open.
fn approval_link(line: &str) -> Option<String> {
    line.split_whitespace().find_map(|word| {
        let url = url::Url::parse(word).ok()?;
        (url.scheme() == "https"
            && url.host_str() == Some("login.tailscale.com")
            && url.username().is_empty()
            && url.password().is_none())
        .then(|| url.to_string())
    })
}

#[derive(Serialize, Deserialize)]
struct Left {
    pid: u32,
    started: u64,
}

/// End the tunnel of a SeeAgents that was killed: it would keep the port taken, and the
/// address public.
pub(crate) fn end_left_over(data_dir: &Path) {
    let file = data_dir.join(DIR).join(PID_FILE);
    let left = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Left>(&bytes).ok());
    if let Some(left) = left
        && registry::start_time(left.pid) == Some(left.started)
    {
        tracing::info!("ending a phone tunnel left by an earlier run");
        registry::signal(left.pid, cfg!(unix), "TERM");
        if !end(left.pid) {
            tracing::warn!("it did not end");
            return;
        }
    }
    let _ = std::fs::remove_file(file);
}

fn note_tunnel(dir: &Path, pid: u32) {
    let Some(started) = registry::start_time(pid) else {
        return;
    };
    let noted = serde_json::to_vec(&Left { pid, started })
        .map_err(std::io::Error::from)
        .and_then(|bytes| crate::store::write_private(&dir.join(PID_FILE), &bytes));
    if noted.is_err() {
        tracing::warn!("could not note the phone tunnel");
    }
}

fn forward_lines(from: impl AsyncRead + Unpin + Send + 'static, to: mpsc::Sender<String>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(from).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if to.send(line).await.is_err() {
                return;
            }
        }
    });
}

/// Keep this computer reachable until the task is stopped.
pub(crate) async fn run(remote: Weak<Remote>, host: Host, find: fn() -> Option<PathBuf>) {
    if let Some(dir) = host.data_dir.clone() {
        let _ = tokio::task::spawn_blocking(move || end_left_over(&dir)).await;
    }
    let mut backoff = Duration::from_secs(2);
    let served = loop {
        match serve_relay(&host).await {
            Ok(served) => break served,
            Err(detail) => {
                tracing::warn!("the phone relay in this app could not start");
                let Some(me) = remote.upgrade() else { return };
                me.set_direct_state(host.run, State::Failed { detail });
                drop(me);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    };
    let mut backoff = Duration::from_secs(2);
    loop {
        let Some(me) = remote.upgrade() else { return };
        let Some(tailscale) = find() else {
            me.set_direct_state(host.run, State::NotInstalled);
            drop(me);
            tokio::time::sleep(POLL).await;
            continue;
        };
        let Some(name) = tailnet_name(&tailscale).await else {
            me.set_direct_state(host.run, State::NotRunning);
            drop(me);
            tokio::time::sleep(POLL).await;
            continue;
        };
        let Some(serve) = json(&tailscale, &["serve", "status", "--json"]).await else {
            // Which ports are free is not known: ask again.
            me.set_direct_state(
                host.run,
                State::Failed {
                    detail: "tailscale serve status".into(),
                },
            );
            drop(me);
            tokio::time::sleep(POLL).await;
            continue;
        };
        let Some(port) = pick_port(&serve, me.direct_port()) else {
            me.set_direct_state(host.run, State::PortBusy);
            drop(me);
            tokio::time::sleep(POLL).await;
            continue;
        };
        drop(me);
        let started = tokio::time::Instant::now();
        let Some(end) = tunnel(&remote, &host, &tailscale, &name, port, served.addr).await else {
            return;
        };
        if started.elapsed() > Duration::from_secs(120) {
            backoff = Duration::from_secs(2);
        }
        let Some(me) = remote.upgrade() else { return };
        me.set_direct_state(host.run, end);
        drop(me);
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// One `tailscale funnel`, from start to end. `None`: phone access is gone.
async fn tunnel(
    remote: &Weak<Remote>,
    host: &Host,
    tailscale: &Path,
    name: &str,
    port: u16,
    local: SocketAddr,
) -> Option<State> {
    let https = format!("--https={port}");
    let target = format!("http://{local}");
    let mut child = match command(tailscale, &["funnel", &https, &target]).spawn() {
        Ok(child) => child,
        Err(e) => {
            return Some(State::Failed {
                detail: e.to_string(),
            });
        }
    };
    let pid = child.id()?;
    // Held by `remote`, which ends it at once when phone access is turned off.
    let me = remote.upgrade()?;
    me.hold_tunnel(host.run, Tunnel(pid))?;
    me.set_direct_state(host.run, State::Starting);
    drop(me);
    if let Some(dir) = host.dir() {
        let _ = tokio::task::spawn_blocking(move || note_tunnel(&dir, pid)).await;
    }
    let (tx, mut lines) = mpsc::channel(16);
    if let Some(out) = child.stdout.take() {
        forward_lines(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        forward_lines(err, tx.clone());
    }
    drop(tx);
    let mut last = String::new();
    let mut asked = false;
    let mut published_at = None;
    let mut confirmed = false;
    let mut settled = false;
    let mut missed = false;
    let started = tokio::time::Instant::now();
    let mut look = tokio::time::interval(Duration::from_secs(1));
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let end = loop {
        tokio::select! {
            Some(line) = lines.recv() => {
                if let Some(approve_url) = approval_link(&line) {
                    asked = true;
                    remote.upgrade()?.set_direct_state(host.run, State::NeedsApproval { approve_url });
                } else if !line.trim().is_empty() {
                    last = line.trim().chars().take(300).collect();
                }
            }
            _ = child.wait() => {
                drop(remote.upgrade()?.take_tunnel(host.run));
                // What it said last is why it ended.
                while let Ok(Some(line)) = tokio::time::timeout(Duration::from_millis(200), lines.recv()).await {
                    if !line.trim().is_empty() {
                        last = line.trim().chars().take(300).collect();
                    }
                }
                return Some(if published_at.is_some() { State::Starting } else { State::Failed { detail: last } });
            }
            _ = look.tick() => {
                let serve = json(tailscale, &["serve", "status", "--json"]).await.unwrap_or_default();
                let up = published(&serve, name, port, local.port());
                if up && published_at.is_none() {
                    published_at = Some(tokio::time::Instant::now());
                    // Phones that know the address may come back at once; a QR waits.
                    remote.upgrade()?.direct_published(host.run, origin(name, port), port, local);
                }
                if let Some(at) = published_at && up && !confirmed {
                    confirmed = reachable(tailscale, name, port).await;
                    settled = confirmed || at.elapsed() > UNSEEN;
                    if settled {
                        remote.upgrade()?.set_direct_state(host.run, State::Ready { confirmed });
                        look = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
                        tracing::info!(confirmed, "phones can reach this computer directly");
                    }
                }
                if published_at.is_none() {
                    if !asked && started.elapsed() > PUBLISH {
                        break State::Failed { detail: last };
                    }
                } else if !up || settled && tailnet_name(tailscale).await.as_deref() != Some(name) {
                    // Signed out, switched off or renamed: start over. One late answer (the
                    // computer just woke up) does not cut off the phones.
                    if missed {
                        break State::Starting;
                    }
                    missed = true;
                } else {
                    missed = false;
                }
            }
        }
    };
    drop(remote.upgrade()?.take_tunnel(host.run));
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_name_is_used_only_while_tailscale_is_up() {
        let status =
            |state: &str, name: &str| json!({"BackendState": state, "Self": {"DNSName": name}});
        assert_eq!(
            name_in(&status("Running", "Mac.tail12.ts.net.")).as_deref(),
            Some("mac.tail12.ts.net")
        );
        assert_eq!(name_in(&status("NeedsLogin", "mac.tail12.ts.net.")), None);
        assert_eq!(name_in(&status("Running", "")), None);
        assert_eq!(name_in(&status("Running", "evil.example/#.ts.net")), None);
    }

    #[test]
    fn a_port_in_use_is_left_alone_and_a_known_port_never_changes() {
        let serve = json!({
            "TCP": {"443": {"HTTPS": true}},
            "Foreground": {"a": {"TCP": {"8443": {"HTTPS": true}}}}
        });
        assert_eq!(pick_port(&json!({}), None), Some(443));
        assert_eq!(pick_port(&serve, None), Some(10000));
        assert_eq!(pick_port(&serve, Some(443)), None);
        assert_eq!(pick_port(&json!({}), Some(8443)), Some(8443));
    }

    #[test]
    fn ready_means_our_port_is_public() {
        let config = |proxy: &str, funnel: bool| {
            json!({"Foreground": {"a": {
                "Web": {"m.t.ts.net:443": {"Handlers": {"/": {"Proxy": proxy}}}},
                "AllowFunnel": {"m.t.ts.net:443": funnel}
            }}})
        };
        let ours = "http://127.0.0.1:5000";
        assert!(published(&config(ours, true), "m.t.ts.net", 443, 5000));
        assert!(!published(&config(ours, false), "m.t.ts.net", 443, 5000));
        assert!(!published(
            &config("http://127.0.0.1:6000", true),
            "m.t.ts.net",
            443,
            5000
        ));
    }

    #[test]
    fn only_tailscales_own_page_is_offered() {
        assert_eq!(
            approval_link("To enable, visit: https://login.tailscale.com/f/funnel?node=n1")
                .as_deref(),
            Some("https://login.tailscale.com/f/funnel?node=n1")
        );
        assert_eq!(
            approval_link("https://login.tailscale.com.evil.example/f"),
            None
        );
        assert_eq!(approval_link("http://login.tailscale.com/f"), None);
        assert_eq!(approval_link("https://mac.tail12.ts.net/"), None);
    }

    #[test]
    fn origins_match_what_a_browser_calls_them() {
        assert_eq!(origin("m.t.ts.net", 443), "https://m.t.ts.net");
        assert_eq!(origin("m.t.ts.net", 8443), "https://m.t.ts.net:8443");
    }

    #[test]
    fn only_public_addresses_count_as_seen_from_the_internet() {
        let dns = serde_json::json!({"Status": 0, "Answer": [
            {"type": 5, "data": "ingress.example."},
            {"type": 1, "data": "100.78.1.2"},
            {"type": 1, "data": "192.168.0.4"},
            {"type": 1, "data": "203.0.113.7"},
        ]});
        assert_eq!(
            public_addresses(&dns, 8443),
            ["203.0.113.7:8443".parse().unwrap()]
        );
        assert!(public_addresses(&serde_json::json!({"Status": 3}), 443).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_tunnel_that_ignores_the_request_is_ended_by_force() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; while :; do sleep 0.1; done"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        // As the app does: the leader is reaped while the group is watched.
        let reaper = std::thread::spawn(move || child.wait());
        std::thread::sleep(Duration::from_millis(500)); // the trap is set
        registry::signal(pid, true, "TERM");
        assert!(running(pid));
        assert!(end(pid));
        reaper.join().unwrap().unwrap();
    }
}
