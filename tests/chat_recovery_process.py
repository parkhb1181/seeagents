"""Run against a SeeAgents binary on Unix: python3 tests/chat_recovery_process.py /path/to/seeagents."""
import http.client
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid


def until(read, timeout=15, interval=0.05):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = read()
        if value:
            return value
        time.sleep(interval)
    raise AssertionError("Timed out waiting for fixture")


def exercise(binary, directory, mode):
    root = Path(directory)
    data = root / "data"
    fixture = root / "provider"
    fixture.write_text(
        "#!" + sys.executable + "\n"
        "import json,sys,time,pathlib\n"
        "if '--warm-up' in sys.argv: sys.exit()\n"
        "sys.stdin.readline()\n"
        "def answer(text):\n"
        " print(json.dumps({'type':'assistant','message':{'id':'test','content':text}}), flush=True)\n"
        "answer('First chunk ')\n"
        "while not pathlib.Path('next').exists(): time.sleep(.02)\n"
        "answer('First chunk and last chunk ')\n"
        "if pathlib.Path('finish').exists(): print(json.dumps({'type':'result','is_error':False}), flush=True)\n"
        "if pathlib.Path('offline').exists(): print(json.dumps({'type':'result','is_error':True,'result':'Connection lost'}), flush=True)\n"
        "for line in sys.stdin:\n"
        " if 'duplicate-check' in line:\n"
        "  with pathlib.Path('deliveries').open('a') as log: log.write('sent\\n')\n"
        "  print(json.dumps({'type':'result','is_error':False}), flush=True)\n"
    )
    fixture.chmod(0o700)
    # macOS can hold a new executable for half a minute at its first start.
    subprocess.run([fixture, "--warm-up"], check=True)

    def start():
        child = subprocess.Popen(
            [binary, "serve", "--port", "0", "--no-background", "--data-dir", str(data)],
            env={**os.environ, "HOME": str(root), "USERPROFILE": str(root),
                 "CODEX_HOME": str(root / "codex"), "CLAUDE_CONFIG_DIR": str(root / "claude")},
            cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        def ready():
            if child.poll() is not None:
                raise RuntimeError("Fixture server exited during startup")
            try:
                port = json.loads((data / "server.json").read_text())["port"]
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
                try:
                    conn.request("GET", "/api/health")
                    return port if json.load(conn.getresponse())["app"] == "seeagents" else None
                finally:
                    conn.close()
            except (OSError, ValueError):
                return None
        try:
            return child, until(ready)
        except BaseException:
            child.kill()
            child.wait()
            raise

    child, port = start()
    def request(method, path, body=None, stream=False):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        try:
            conn.request(method, "/api/" + path, json.dumps(body) if body is not None else None,
                         {"Authorization": "Bearer " + (data / "api-token").read_text().strip(),
                          "X-SeeAgents": "1", "Content-Type": "application/json"})
            result = conn.getresponse()
            assert 200 <= result.status < 300, (method, path, result.status)
            if stream:
                while True:
                    line = result.readline()
                    if not line:
                        raise AssertionError("Stream closed before first reply")
                    if line.startswith(b"data:") and json.loads(line[5:])["text"]:
                        return
            raw = result.read()
            return json.loads(raw) if raw else None
        finally:
            conn.close()

    try:
        if mode == "codex-interrupted":
            session = str(uuid.uuid4())
            turn = str(uuid.uuid4())
            folder = root / "codex" / "sessions" / "2026" / "12" / "07"
            folder.mkdir(parents=True, exist_ok=True)
            records = [
                ("session_meta", {"id": session, "cwd": str(root)}),
                ("turn_context", {"turn_id": turn}),
                ("event_msg", {"type": "user_message", "message": "Fixture question"}),
                ("event_msg", {"type": "agent_message", "message": "Checking now"}),
                ("response_item", {"type": "custom_tool_call", "name": "exec", "input": "test", "call_id": "call"}),
                ("response_item", {"type": "custom_tool_call_output", "output": "done", "call_id": "call"}),
                ("event_msg", {"type": "turn_aborted", "reason": "interrupted", "turn_id": turn}),
            ]
            (folder / f"rollout-2026-12-07T14-13-21-{session}.jsonl").write_text("".join(
                json.dumps({"timestamp": f"2026-12-07T05:13:{i:02}Z", "type": kind, "payload": payload}) + "\n"
                for i, (kind, payload) in enumerate(records)))
            route = f"sessions/codex/{session}/events"
            def check_history():
                page = request("GET", route)
                assert [e["kind"] for e in page["events"]].count("interrupted") == 1
                assert page["events"][-1]["turn_id"] == turn and page["events"][-1]["kind"] == "interrupted"
                assert not page.get("active_run")
            check_history()
            child.terminate()
            child.wait(timeout=20)
            child, port = start()
            check_history()
            return

        request("PATCH", "settings", {"sessions": {"claudePath": str(fixture)}})
        if mode == "commit":
            # A client that goes away while a hook runs must not leave everything staged.
            repo = root / "repo"
            repo.mkdir()
            def git(*args):
                return subprocess.run(["git", *args],
                                      cwd=repo, check=True, capture_output=True, text=True).stdout
            git("init", "-q")
            # In the repository: the server commits there too, and a CI runner has no identity.
            git("config", "user.name", "t")
            git("config", "user.email", "t@example.invalid")
            for name in ("a", "b"):
                (repo / name).write_text("base\n")
            git("add", ".")
            git("commit", "-qm", "base")
            (repo / "a").write_text("staged\n")
            git("add", "a")
            (repo / "b").write_text("not staged\n")
            (repo / ".git/info/exclude").write_text("next\nfinish\n")
            hook = repo / ".git/hooks/pre-commit"
            hook.parent.mkdir(exist_ok=True)
            hook.write_text("#!/bin/sh\ntouch .git/hook-started\nsleep 2\ntouch .git/hook-ended\nexit 1\n")
            hook.chmod(0o755)
            for name in ("next", "finish"):
                (repo / name).touch()
            session = request("POST", "sessions/new", {"provider": "claude", "cwd": str(repo), "prompt": "fixture"})["session_id"]
            until(lambda: any(row["id"] == session for rows in request("GET", "board")["groups"].values() for row in rows))
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            conn.request("POST", f"/api/sessions/claude/{session}/git/commit", json.dumps({"message": "refused"}),
                         {"Authorization": "Bearer " + (data / "api-token").read_text().strip(),
                          "X-SeeAgents": "1", "Content-Type": "application/json"})
            until(lambda: (repo / ".git/hook-started").exists())
            conn.close()
            until(lambda: (repo / ".git/hook-ended").exists())
            until(lambda: git("--no-optional-locks", "status", "--porcelain") == "M  a\n M b\n")
            return
        session = request("POST", "sessions/new", {"provider": "claude", "cwd": str(root), "prompt": "fixture"})["session_id"]
        route = "sessions/claude/" + session + "/live"
        def stored_version():
            try:
                with sqlite3.connect((data / "chat-recovery.sqlite3").as_uri() + "?mode=ro", uri=True) as db:
                    row = db.execute("SELECT version FROM latest_reply WHERE session=?", ("claude:" + session,)).fetchone()
                    return row and row[0]
            except sqlite3.OperationalError:
                return None

        if mode == "discovery":
            def listed():
                groups = request("GET", "board")["groups"]
                return [row for group in groups.values() for row in group
                        if row["provider"] == "claude" and row["id"] == session]
            rows = until(listed)
            assert len(rows) == 1 and rows[0]["managed"] and rows[0]["actively_running"]
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
            try:
                conn.request("GET", "/api/board", headers={"Authorization": "Bearer obsolete"})
                denial = conn.getresponse()
                assert denial.status == 401 and denial.getheader("X-SeeAgents-Auth") == "rejected"
                assert json.load(denial)["error"] == "unauthorized"
            finally:
                conn.close()
            return
        if mode == "crash":
            request("GET", route, stream=True)
        else:
            (root / ("offline" if mode == "offline" else "finish")).touch()
        first = until(stored_version)
        if mode == "silent":
            # Polling a healthy server cannot reset the provider-progress clock.
            initial = request("GET", route + "?snapshot=true")
            assert initial["running"] and not initial.get("turn_health")
            quiet = until(lambda: request("GET", route + "?snapshot=true").get("turn_health"), timeout=90, interval=1)
            assert quiet["last_progress_at"] > 0 and not quiet["provider_active"]
            assert request("GET", "health")["app"] == "seeagents"
        (root / "next").touch()
        until(lambda: (stored_version() or 0) > first)
        if mode != "crash":
            until(lambda: any(row["session_id"] == session and row["state"] == "idle" for row in request("GET", "owned")))
        if mode == "silent":
            final = request("GET", route + "?snapshot=true")
            assert final["done"] and not final.get("turn_health") and final["end_reason"] == "completed"
            return
        child.send_signal(signal.SIGKILL if mode == "crash" else signal.SIGTERM)
        child.wait(timeout=20)
        with sqlite3.connect((data / "chat-recovery.sqlite3").as_uri() + "?mode=ro", uri=True) as db:
            observed, = db.execute("SELECT observed FROM latest_reply WHERE session=?", ("claude:" + session,)).fetchone()
        child, port = start()
        restored = request("GET", route + "?snapshot=true")
        assert restored["recovered_at"] == observed // 1000
        assert restored["text"] == "First chunk and last chunk ", restored["text"]
        assert restored["done"] and not restored["running"]
        assert restored["end_reason"] == ("completed" if mode == "normal" else "interrupted")
        request("POST", route + "/ack", {"generation": restored["generation"], "version": restored["version"]})
        assert request("GET", route + "?snapshot=true")["text"] == ""
        if mode == "normal":
            # Reconnect can lose the HTTP acknowledgement after the provider accepted a send.
            thread = request("POST", "sessions/new", {"provider": "claude", "cwd": str(root), "prompt": "first"})["session_id"]
            until(lambda: any(row["session_id"] == thread and row["state"] == "idle" for row in request("GET", "owned")))
            prompt = {"provider": "claude", "session_id": thread, "prompt": "duplicate-check",
                      "receipt": {"id": str(uuid.uuid4()), "text": "duplicate-check", "at": int(time.time() * 1000)}}
            first_result = request("POST", "sessions/send", prompt)
            until(lambda: (root / "deliveries").exists())
            assert request("POST", "sessions/send", prompt) == first_result
            child.terminate()
            child.wait(timeout=20)
            child, port = start()
            assert request("POST", "sessions/send", prompt) == first_result
            assert (root / "deliveries").read_text().splitlines() == ["sent"]
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=20)


if __name__ == "__main__":
    binary = str(Path(sys.argv[1]).resolve())
    subprocess.run([binary, "--version"], check=True, stdout=subprocess.DEVNULL)
    for mode in (sys.argv[2:] or ("normal", "crash", "offline", "codex-interrupted", "commit")):
        with tempfile.TemporaryDirectory(prefix="seeagents-recovery-") as directory:
            exercise(binary, directory, mode)
        print("PASS", mode, flush=True)
