//! Dev servers an agent started: TCP ports listening on this computer, with the folder
//! the listening process runs in, so a session can show `localhost:5173` for its project.
//!
//! macOS / Linux ask `lsof`, Windows `netstat -ano`; the process folder comes from
//! `sysinfo`. Loopback only (not on the phone allow-list: a phone opens only the ports
//! allowed on this computer, `crate::previews`).

use serde::Serialize;
/// The cached listing and when it was taken.
type Cached<T> = Mutex<Option<(Instant, T)>>;

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Listening {
    pub port: u16,
    pub pid: u32,
    pub command: String,
    /// Working folder of the listening process ("" when unknown).
    pub cwd: String,
    /// Reachable only from this computer (bound to loopback).
    pub local_only: bool,
}

/// `lsof -Fpcn` output: `p<pid>`, `c<command>`, then one `n<addr>:<port>` per socket.
#[cfg(any(not(windows), test))]
pub fn parse_lsof(text: &str) -> Vec<(u32, String, String, u16)> {
    let mut out = Vec::new();
    let (mut pid, mut cmd) = (0u32, String::new());
    for line in text.lines() {
        let (tag, rest) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = rest.parse().unwrap_or(0),
            "c" => cmd = rest.to_owned(),
            "n" => {
                if let Some((addr, port)) = rest.rsplit_once(':')
                    && let Ok(port) = port.parse::<u16>()
                    && pid != 0
                {
                    out.push((pid, cmd.clone(), addr.to_owned(), port));
                }
            }
            _ => {}
        }
    }
    out
}

/// `netstat -ano -p TCP` rows in state LISTENING: (pid, local address, port).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_netstat(text: &str) -> Vec<(u32, String, u16)> {
    text.lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if cols.len() < 5
                || !cols[0].eq_ignore_ascii_case("TCP")
                || !cols[3].eq_ignore_ascii_case("LISTENING")
            {
                return None;
            }
            let (addr, port) = cols[1].rsplit_once(':')?;
            Some((cols[4].parse().ok()?, addr.to_owned(), port.parse().ok()?))
        })
        .collect()
}

/// The agents themselves and SeeAgents listen for their own reasons.
fn is_agent(command: &str) -> bool {
    let c = command.to_ascii_lowercase();
    let c = c.strip_suffix(".exe").unwrap_or(&c);
    [
        "claude",
        "codex",
        "seeagents",
        "antigravity",
        "language_server",
    ]
    .iter()
    .any(|a| c == *a || c.starts_with(&format!("{a} ")) || c.starts_with(&format!("{a}-")))
}

fn loopback(addr: &str) -> bool {
    let a = addr.trim_matches(['[', ']']);
    a.starts_with("127.") || a == "::1" || a == "localhost"
}

/// One look at the listening ports.
#[derive(Clone, Default)]
struct Probe {
    listed: Vec<Listening>,
    /// Ports of SeeAgents (this one or another) and of the agents.
    agents: HashSet<u16>,
}

fn probe() -> Probe {
    let mut rows: Vec<(u32, String, String, u16)> = Vec::new();
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("lsof")
            .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"])
            .output();
        if let Ok(o) = out {
            rows = parse_lsof(&String::from_utf8_lossy(&o.stdout));
        }
    }
    #[cfg(windows)]
    {
        use crate::platform::Hidden;
        let out = std::process::Command::new("netstat")
            .hidden()
            // `-p TCP` would leave out IPv6, where Vite listens by default.
            .arg("-ano")
            .output();
        if let Ok(o) = out {
            rows = parse_netstat(&String::from_utf8_lossy(&o.stdout))
                .into_iter()
                .map(|(pid, addr, port)| (pid, String::new(), addr, port))
                .collect();
        }
    }
    let me = std::process::id();
    let mut sys = sysinfo::System::new();
    let pids: Vec<sysinfo::Pid> = rows.iter().map(|r| sysinfo::Pid::from_u32(r.0)).collect();
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&pids),
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cwd(sysinfo::UpdateKind::Always),
    );
    let mut by_port: HashMap<(u32, u16), Listening> = HashMap::new();
    let mut agents = HashSet::new();
    for (pid, cmd, addr, port) in rows {
        // Not dev servers: our own sockets, the agents' own (IDE bridges, MCP), and
        // ephemeral ports the system hands out.
        if pid == me {
            agents.insert(port);
            continue;
        }
        let proc_ = sys.process(sysinfo::Pid::from_u32(pid));
        let cwd = proc_
            .and_then(|p| p.cwd())
            .map(|c| c.display().to_string())
            .unwrap_or_default();
        let command = if cmd.is_empty() {
            proc_
                .map(|p| p.name().to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            cmd
        };
        if is_agent(&command) {
            agents.insert(port);
            continue;
        }
        if port >= 49152 {
            continue;
        }
        let e = by_port.entry((pid, port)).or_insert(Listening {
            port,
            pid,
            command,
            cwd,
            local_only: true,
        });
        // Listening on any address as well → not loopback-only.
        e.local_only &= loopback(&addr);
    }
    let mut list: Vec<Listening> = by_port.into_values().collect();
    list.sort_by_key(|l| (l.port, l.pid));
    Probe {
        listed: list,
        agents,
    }
}

fn cached_probe() -> Probe {
    static CACHE: OnceLock<Cached<Probe>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    cached_listening(lock, probe)
}

/// Listening ports, cached for a few seconds.
pub fn listening() -> Vec<Listening> {
    cached_probe().listed
}

/// Whether SeeAgents or an agent listens on `port`, cached for a few seconds. `None` when
/// that cannot be told, e.g. on Linux without `lsof`.
#[cfg_attr(test, allow(dead_code))]
pub fn is_agent_port(port: u16) -> Option<bool> {
    agent_port(&cached_probe(), port)
}

/// The server that asks listens itself: a look that did not find it saw nothing.
fn agent_port(probe: &Probe, port: u16) -> Option<bool> {
    (!probe.agents.is_empty()).then(|| probe.agents.contains(&port))
}

fn cached_listening<T: Clone>(cache: &Cached<T>, probe: impl FnOnce() -> T) -> T {
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((at, list)) = guard.as_ref()
        && at.elapsed() < Duration::from_secs(4)
    {
        return list.clone();
    }
    let fresh = probe();
    *guard = Some((Instant::now(), fresh.clone()));
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_not_taken_for_free_when_nothing_could_be_seen() {
        assert_eq!(agent_port(&Probe::default(), 4801), None);
        let seen = Probe {
            agents: HashSet::from([4747]),
            ..Probe::default()
        };
        assert_eq!(agent_port(&seen, 4747), Some(true));
        assert_eq!(agent_port(&seen, 4801), Some(false));
    }

    #[test]
    fn concurrent_requests_share_one_probe() {
        let cache = Cached::<Vec<Listening>>::default();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    cached_listening(&cache, || {
                        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(10));
                        Vec::new()
                    });
                });
            }
        });
        assert_eq!(calls.into_inner(), 1);
    }

    #[test]
    fn parses_lsof_field_output() {
        let text = "p501\ncnode\nn*:5173\nn127.0.0.1:24678\np777\ncpython3\nn[::1]:8000\n";
        assert_eq!(
            parse_lsof(text),
            vec![
                (501, "node".into(), "*".into(), 5173),
                (501, "node".into(), "127.0.0.1".into(), 24678),
                (777, "python3".into(), "[::1]".into(), 8000),
            ]
        );
        assert!(
            loopback("127.0.0.1") && loopback("[::1]") && !loopback("*") && !loopback("0.0.0.0")
        );
    }

    #[test]
    fn parses_netstat_listening_rows() {
        let text = "  Proto  Local Address   Foreign Address  State   PID\n  TCP    0.0.0.0:3000    0.0.0.0:0        LISTENING  4242\n  TCP    127.0.0.1:9229  0.0.0.0:0        LISTENING  4243\n  TCP    10.0.0.2:5000   10.0.0.9:443     ESTABLISHED 1\n";
        assert_eq!(
            parse_netstat(text),
            vec![
                (4242, "0.0.0.0".into(), 3000),
                (4243, "127.0.0.1".into(), 9229)
            ]
        );
    }

    #[test]
    fn finds_a_real_listener_with_its_folder() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Our own process is skipped on purpose; a child process stands in for a dev server
        // (on a fixed-range port: ephemeral ones are left out).
        let Ok(mut child) = std::process::Command::new("python3")
            .args(["-c", "import socket,time,random\ns=socket.socket()\nfor p in random.sample(range(30000,45000),200):\n  try:\n    s.bind(('127.0.0.1',p));break\n  except OSError: pass\ns.listen();print(s.getsockname()[1],flush=True);time.sleep(20)"])
            .current_dir(std::env::temp_dir())
            .stdout(std::process::Stdio::piped())
            .spawn()
        else {
            return; // no python3 on this machine
        };
        let mut line = String::new();
        use std::io::BufRead;
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        // Windows' `python3` can be the Microsoft Store alias, which prints nothing.
        let Ok(child_port) = line.trim().parse::<u16>() else {
            let _ = child.kill();
            return; // no working python3 on this machine
        };
        let Probe {
            listed: found,
            agents,
        } = probe();
        let _ = child.kill();
        assert!(
            found.is_empty() || agents.contains(&port) && !agents.contains(&child_port),
            "a preview never opens our own ports"
        );
        assert!(
            found.iter().all(|l| l.port != port),
            "own ports are not listed"
        );
        if cfg!(windows) || found.is_empty() {
            return; // lsof not available
        }
        let hit = found
            .iter()
            .find(|l| l.port == child_port)
            .expect("child listener");
        assert!(hit.local_only);
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .display()
            .to_string();
        assert!(
            hit.cwd.is_empty() || hit.cwd.starts_with(tmp.trim_end_matches('/')),
            "{} vs {tmp}",
            hit.cwd
        );
    }
}
