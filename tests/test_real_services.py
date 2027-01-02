"""Offline checks for the nightly real-service question runner."""

import json
import subprocess
import sys
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "real_services.py"


@contextmanager
def serve(responses):
    """Serve scripted replies on loopback, including truncated HTTP bodies."""
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            status, headers, body = responses[self.path]()
            self.send_response(status)
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://localhost:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def reply(status=200, body=b'{"value":7}', **headers):
    return lambda: (status, headers, body)


def plan(tmp_path, base, *names):
    source = tmp_path / "plan.json"
    source.write_text(json.dumps({
        "line": "next/1.2", "commit": "a" * 40, "sums": {"search": "b" * 64},
        "questions": [
            {
                "service": "search", "question": name, "url": f"{base}/{name}?key=secret-fixture",
                "fields": {"value": "int"},
            }
            for name in names
        ],
    }))
    return source


def command(source, result):
    return [sys.executable, str(SCRIPT), "--plan", str(source), "--output", str(result)]


def test_an_unknown_failure_counts_as_a_wrong_answer(tmp_path):
    responses = {
        "/ok?key=secret-fixture": reply(),
        "/refused?key=secret-fixture": reply(
            403, b'{"unresponsive_engines":[["engine","access denied"]]}'
        ),
        "/wrong?key=secret-fixture": reply(body=b'{"value":"secret-answer"}'),
        "/empty?key=secret-fixture": reply(body=b""),
        "/cut?key=secret-fixture": reply(body=b'{"x":', **{"Content-Length": "50"}),
        "/absent?key=secret-fixture": reply(body=b'{"other":7}'),
        "/unauthorized?key=secret-fixture": reply(401),
    }
    output = tmp_path / "real-services.json"
    with serve(responses) as base:
        source = plan(tmp_path, base, *(path.split("?")[0][1:] for path in responses))
        completed = subprocess.run(command(source, output), capture_output=True, timeout=10)
        assert completed.returncode == 1 and output.is_file(), "the night must write a red receipt"
    raw = output.read_text()
    assert "secret-" not in raw and base not in raw
    receipt = json.loads(raw)
    assert receipt["result"] == "wrong answer"
    rows = receipt["requests"]
    assert {row["question"]: row["kind"] for row in rows} == {
        "ok": "right answer", "refused": "outage", "wrong": "wrong answer",
        "empty": "unknown", "cut": "unknown", "absent": "wrong answer", "unauthorized": "unknown",
    }
    assert all(set(row) == {"service", "question", "kind", "start", "end", "attempt", "wait"} for row in rows)


@pytest.mark.parametrize(
    ("header", "waits"),
    [
        ("6", [6, 6, 6]),
        ("Thu, 01 Jan 1970 00:17:00 GMT", [20, 20, 20]),
        ("-1", [6, 18, 54]),
        ("9" * 100, [60, 60, 60]),
        ("tomorrow", [6, 18, 54]),
        (None, [6, 18, 54]),
    ],
)
def test_retry_schedule_and_receipt(tmp_path, header, waits):
    from scripts import real_services as night

    output = tmp_path / "real-services.json"
    headers = {} if header is None else {"retry-after": header}
    with serve({"/limited?key=secret-fixture": reply(429, **headers)}) as base:
        source = plan(tmp_path, base, "limited")
        slept = []
        result = night.run(source, output, clock=lambda: 1000, sleep=slept.append, chance=lambda: 1)
    assert result == "outage"
    assert slept == waits
    rows = json.loads(output.read_text())["requests"]
    assert [row["attempt"] for row in rows] == [1, 2, 3, 4]
    assert [row["wait"] for row in rows] == [*waits, 0]


def test_interrupted_night_and_competing_writer(tmp_path):
    entered = threading.Event()
    release = threading.Event()

    def second():
        entered.set()
        release.wait(10)
        return reply()()

    output = tmp_path / "real-services.json"
    responses = {"/first?key=secret-fixture": reply(), "/second?key=secret-fixture": second}
    with serve(responses) as base:
        source = plan(tmp_path, base, "first", "second")
        with subprocess.Popen(command(source, output), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
            try:
                assert entered.wait(10)
                interrupted = output.read_bytes()
                receipt = json.loads(interrupted)
                assert receipt["result"] == "unknown"
                assert receipt["end"] is None
                assert [row["question"] for row in receipt["requests"]] == ["first"]
                rival = subprocess.run(command(source, output), capture_output=True, timeout=10)
                assert rival.returncode == 2 and b"already running" in rival.stderr
                assert output.read_bytes() == interrupted
            finally:
                child.kill()
                child.wait(timeout=10)
                release.set()
        assert output.read_bytes() == interrupted
        assert subprocess.run(command(source, output), timeout=10).returncode == 0
    assert len(json.loads(output.read_text())["requests"]) == 2
