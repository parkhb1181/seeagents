//! Exercise the session entry points and their background reader over real pipes.

use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

mod approval;
mod auth;
mod background;
mod interrupt;
mod restart;
mod robustness;

struct FakeClaude {
    dir: PathBuf,
    id: String,
    /// Held while the process may run (see `owned::test_gate`).
    slot: std::sync::Mutex<Option<crate::sessions::owned::test_gate::Slot>>,
}

impl FakeClaude {
    fn new(script: &str) -> Self {
        // No server or on-disk process registry is needed for these sessions.
        registry::mark_reconciled();
        let id = new_uuid();
        let dir = std::env::temp_dir().join(format!("seeagents-stream-{id}"));
        fs::create_dir(&dir).unwrap();
        let bin = dir.join("claude");
        fs::write(
            &bin,
            format!("#!/bin/sh\nset -eu\nPATH=/usr/bin:/bin\n: > fake-started\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            dir,
            id,
            slot: std::sync::Mutex::new(None),
        }
    }

    async fn start(&self, prompt: &str) {
        self.start_with_permissions(prompt, &perm::Picks::new())
            .await;
    }

    async fn start_with_permissions(&self, prompt: &str, picks: &perm::Picks) {
        let slot = crate::sessions::owned::test_gate::slot().await;
        *self.slot.lock().unwrap() = Some(slot);
        start_claude(
            &self.dir.join("claude"),
            &self.dir,
            &self.id,
            prompt,
            vec![],
            picks,
        )
        .await
        .unwrap();
        self.wait_started().await;
    }

    // A successful pipe write can precede the shell running its first line.
    // Measure protocol deadlines only once the fake executable is ready.
    async fn wait_started(&self) {
        let marker = self.dir.join("fake-started");
        tokio::time::timeout(Duration::from_secs(60), async {
            while !marker.is_file() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the fake CLI did not start");
    }

    async fn send(&self, prompt: &str) {
        let sent = send(
            Cli::Claude,
            &self.dir.join("claude"),
            Some(&self.dir),
            &self.id,
            prompt,
            vec![],
            false,
        )
        .await
        .unwrap();
        assert_eq!(sent.session_id, self.id);
    }

    /// Read one complete newline-terminated frame captured by the script.
    async fn read_json(&self, name: &str) -> Value {
        let path = self.dir.join(name);
        wait_for(name, || {
            fs::read(&path).is_ok_and(|bytes| bytes.ends_with(b"\n"))
        })
        .await;
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    async fn wait_exit(&self) {
        let k = key(ProviderKind::Claude, &self.id);
        wait_for("the child to exit and its reader to finish", || {
            !run_tracker().lock().unwrap().pids.contains_key(&k)
        })
        .await;
    }
}

impl Drop for FakeClaude {
    fn drop(&mut self) {
        // Also release a child waiting for another frame if an assertion failed.
        let k = key(ProviderKind::Claude, &self.id);
        let pid = run_tracker().lock().unwrap().pids.get(&k).copied();
        if let Some(pid) = pid {
            registry::signal(pid, true, "KILL");
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn wait_for(description: &str, mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {description}"));
}

#[tokio::test]
async fn a_scheduled_session_keeps_the_choice_it_was_started_with() {
    if crate::keep_awake::run_isolated() {
        return;
    }
    let fake =
        FakeClaude::new("IFS= read -r first\necho '{\"type\":\"result\",\"is_error\":false}'");
    let mut settings = crate::Settings::default();
    settings.sessions.claude_path = Some(fake.dir.join("claude").display().to_string());
    crate::settings::set_current(settings);
    let started = async |model: Value| {
        let schedule = serde_json::from_value(json!({
            "id": "s", "name": "S", "provider": "claude", "cwd": fake.dir, "prompt": "go",
            "model": model, "when": {"kind": "interval", "hours": 1}, "enabled": true,
            "created_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let kept = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = kept.clone();
        let keep: crate::schedules::Keep = Arc::new(move |patch| seen.lock().unwrap().push(patch));
        crate::schedules::launch(&schedule, &keep).await.unwrap();
        std::mem::take(&mut *kept.lock().unwrap())
    };
    let patches = started(json!("haiku")).await;
    let sessions = patches[0]["sessionMeta"].as_object().unwrap();
    let (session, choice) = sessions.iter().next().unwrap();
    assert!(session.starts_with("claude:"));
    assert_eq!(choice, &json!({"model": "haiku"}));
    // It ran with the defaults: nothing was chosen.
    assert!(started(Value::Null).await.is_empty());
    wait_for("both processes to end", || {
        run_tracker().lock().unwrap().pids.is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_scheduled_message_runs_with_the_speed_chosen_for_its_session() {
    if crate::keep_awake::run_isolated() {
        return;
    }
    let fake = FakeClaude::new(
        r#"
printf '%s\n' "$@" > args
while IFS= read -r line; do echo '{"type":"result","is_error":false}'; done
"#,
    );
    fake.start("first").await;
    wait_for("the first turn to end", || {
        crate::sessions::owned::owned_idle(ProviderKind::Claude, &fake.id)
    })
    .await;
    let args = fake.dir.join("args");
    let limit = "Continue where you left off before the usage limit stopped you.";
    // What is chosen for the session now, the schedule's own values, and what it runs with.
    let named = json!({"model": "haiku", "effort": "high", "fast": "fast"});
    let session = json!({"model": "sonnet", "effort": "low", "fast": ""});
    let by_hand = json!({"model": "opus"});
    for (prompt, chosen, own, model, effort, fast) in [
        ("go on", json!({}), &named, "haiku", "high", true),
        // Chosen in the composer after the banner scheduled it.
        (limit, session.clone(), &json!({}), "sonnet", "low", false),
        (limit, named.clone(), &json!({}), "haiku", "high", true),
        // Set by hand in Schedules, or saved in it by an earlier version.
        (limit, session.clone(), &by_hand, "opus", "low", false),
        (limit, session, &named, "haiku", "high", true),
    ] {
        let mut settings = crate::Settings::default();
        settings.sessions.claude_path = Some(fake.dir.join("claude").display().to_string());
        let meta = json!({ key(ProviderKind::Claude, &fake.id): chosen });
        settings.extra.insert("sessionMeta".into(), meta);
        crate::settings::set_current(settings);
        fs::remove_file(&args).unwrap();
        let mut schedule = json!({
            "id": "s", "name": "S", "provider": "claude", "cwd": fake.dir, "prompt": prompt,
            "resume": {"session_id": fake.id},
            "when": {"kind": "once", "at": "2026-01-01T00:00:00Z"}, "enabled": true,
            "created_at": "2026-01-01T00:00:00Z"
        });
        let values = own.as_object().unwrap().clone();
        schedule.as_object_mut().unwrap().extend(values);
        let schedule = serde_json::from_value(schedule).unwrap();
        let keep: crate::schedules::Keep = Arc::new(|_| {});
        crate::schedules::launch(&schedule, &keep).await.unwrap();
        wait_for("the process of the scheduled message", || {
            fs::read_to_string(&args).is_ok_and(|args| args.ends_with('\n'))
        })
        .await;
        wait_for("its turn to end", || {
            crate::sessions::owned::owned_idle(ProviderKind::Claude, &fake.id)
        })
        .await;
        let args = fs::read_to_string(&args).unwrap();
        let named = format!("--model\n{model}\n--effort\n{effort}\n");
        assert!(args.contains(&named), "{prompt} {own}: {args}");
        assert_eq!(args.contains(r#"{"fastMode":true}"#), fast, "{args}");
    }
}

#[tokio::test]
async fn new_claude_has_initial_permissions_before_the_first_prompt() {
    let fake = FakeClaude::new(
        r#"
printf '%s\n' "$@" > args
IFS= read -r first
printf '%s\n' "$first" > first.json
echo '{"type":"result","is_error":false}'
"#,
    );
    let picks = [("mode".into(), "plan".into())].into();
    fake.start_with_permissions("make a plan", &picks).await;
    let first = fake.read_json("first.json").await;
    assert_eq!(first["message"]["content"][0]["text"], "make a plan");
    assert!(
        fs::read_to_string(fake.dir.join("args"))
            .unwrap()
            .lines()
            .any(|arg| arg == "--permission-mode=plan")
    );
    assert_eq!(perm::get(ProviderKind::Claude, &fake.id), picks);
    fake.wait_exit().await;
}
