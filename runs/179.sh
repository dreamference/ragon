#!/usr/bin/env bash
# est_minutes=3 needs=model platform=spark scope=platform-specific kit=none
# covers: Completed and cancelled streams reaching the ordinary Spark writer on a quiet node.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 179 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
[[ $RUN_PLATFORM == spark && $(uname -sm) == 'Linux aarch64' ]] || exit 1

writer="${XDG_STATE_HOME:-$HOME/.local/state}/dreamference/logs/telemetry"
python3 - "${RUN_MODEL_PORT:-8000}" "$writer" "$RUN_EVIDENCE" <<'PY'
import http.client
import json
import sys
import time
from pathlib import Path

port, writer, evidence = sys.argv[1:]
writer, evidence = Path(writer), Path(evidence)
assert (writer / "engine.sock").is_socket(), "The node writer has no engine socket"

# Start at EOF. Never copy or read the old telemetry records into evidence.
def offsets():
    return {path: path.stat().st_size for path in (writer / "traces").glob("*.jsonl")}


def request(method, route, payload=None):
    connection = http.client.HTTPConnection("localhost", int(port), timeout=45)
    connection.request(method, route, json.dumps(payload) if payload else None,
                       headers={"Content-Type": "application/json"})
    return connection, connection.getresponse()


def check_span(outcome, before):
    deadline = time.monotonic() + 15
    while True:
        rows = []
        for path in sorted(offsets()):
            with path.open("rb") as stream:
                stream.seek(before.get(path, 0))
                for line in stream:
                    if line.endswith(b"\n"):
                        row = json.loads(line)
                        if (row.get("component"), row.get("operation")) == ("engine", "engine.request"):
                            rows.append(row)
        if time.monotonic() >= deadline or len(rows) > 1:
            break
        time.sleep(0.25)
    assert [row.get("outcome") for row in rows] == [outcome], (
        f"Expected exactly one {outcome} span, saw {[row.get('outcome') for row in rows]}"
    )
    span_id = rows[0]["span_id"]
    assert isinstance(span_id, str) and span_id, "Missing span ID"
    return span_id


connection, response = request("GET", "/v1/models")
try:
    assert response.status == 200
    model = json.load(response)["data"][0]["id"]
finally:
    connection.close()

spans = {}
for outcome, limit in (("ok", 128), ("cancelled", 512)):
    before = offsets()
    connection, response = request("POST", "/v1/chat/completions", {
        "model": model, "stream": True, "max_tokens": limit,
        "messages": [{"role": "user", "content": "List the integers from one to two hundred, one per line."}],
    })
    try:
        assert response.status == 200 and response.headers["Content-Type"].startswith("text/event-stream")
        delta = False
        for line in response:
            if not line.startswith(b"data: "):
                continue
            if line.strip() == b"data: [DONE]":
                assert outcome == "ok" and delta, "Completion ended before the required text or cancellation"
                break
            chunks = json.loads(line[6:])["choices"]
            delta |= any(chunk.get("delta", {}).get("content") for chunk in chunks)
            if delta and outcome == "cancelled":
                break
        else:
            raise AssertionError("Stream closed without the required event")
    finally:
        response.close()
        connection.close()
    spans[outcome] = check_span(outcome, before)
assert len(set(spans.values())) == 2, "Repeated span ID"
(evidence / "writer.json").write_text(json.dumps(spans) + "\n")
PY
finish_run
