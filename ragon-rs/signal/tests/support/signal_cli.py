"""Local JSON-RPC stand-in for the Rust bridge tests."""

import json
import os
import sys
import threading
import time
from pathlib import Path

log, messages, edits = sys.argv[1:4]
can_edit = json.loads(edits)
LIST_IDENTITIES = "listIdentities"
lock = threading.Lock()
if log:
    Path(log).touch()  # That it was started at all is in the log too.


def send(value):
    """Write one complete JSON-RPC line to the bridge."""
    with lock:
        sys.stdout.write(json.dumps(value) + "\n")
        sys.stdout.flush()


def incoming():
    """Deliver queued envelopes after the bridge has started."""
    time.sleep(2)
    stamp = os.environ.get("SIGNAL_FIXTURE_STAMP")
    for message in json.loads(messages):
        if "pauseMs" in message:
            time.sleep(message["pauseMs"] / 1000)
            continue
        if stamp:
            # When the envelope is handed to the bridge, in epoch ms, for the latency test.
            Path(stamp).write_text(str(time.time_ns() // 1_000_000), encoding="utf-8")
        send(message)


threading.Thread(target=incoming, daemon=True).start()
for line in sys.stdin:
    call = json.loads(line)
    if log:
        with Path(log).open("a", encoding="utf-8") as requests:
            requests.write(line)
    reply = {"jsonrpc": "2.0", "id": call["id"]}
    if not can_edit and call.get("params", {}).get("editTimestamp") is not None:
        reply["error"] = {"code": -1, "message": "no edits"}
    elif "REFUSE-ME" in call.get("params", {}).get("message", ""):
        reply["error"] = {"code": -1, "message": "send failed"}
    elif call["method"] == LIST_IDENTITIES:
        reply["result"] = [
            {"uuid": "owner", "fingerprint": "fp-owner", "trustLevel": "TRUSTED_VERIFIED"},
            {"uuid": "stranger", "fingerprint": "fp-s", "trustLevel": "TRUSTED_UNVERIFIED"},
        ]
    else:
        reply["result"] = {"timestamp": call["id"]}
    send(reply)
