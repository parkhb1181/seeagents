#!/usr/bin/env python3
"""JSON-RPC helpers for the test scenario appended to this fake executable."""
import json
import signal
import sys
import time
from pathlib import Path

assert sys.argv[1:] == ["acp"]
# Also exit if a test panics while the fake waits for a reply.
signal.alarm(30)
sid = Path.cwd().name


def recv():
    frame = json.loads(input())
    assert frame["jsonrpc"] == "2.0"
    return frame


def send(frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def result(request_id, data):
    send({"id": request_id, "result": data})


def record(name, data):
    # Publish only complete JSON to the test.
    tmp = Path(name + ".tmp")
    tmp.write_text(json.dumps(data))
    tmp.replace(name)


def wait_signal(name):
    while not Path(name).exists():
        time.sleep(0.005)


def initialize():
    request = recv()
    assert request["method"] == "initialize"
    result(request["id"], {"protocolVersion": 1})


def new_session():
    request = recv()
    assert request["method"] == "session/new"
    result(request["id"], {"sessionId": sid})
