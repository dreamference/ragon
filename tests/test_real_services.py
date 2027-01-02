"""Offline checks for the nightly real-service question runner."""

import errno
import json
import socket
import subprocess
import sys
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import URLError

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

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def reply(status=200, body=b'{"value":7}', **headers):
    return lambda: (status, headers, body)


def plan(tmp_path, base, *names):
    source = tmp_path / "plan.json"
    source.write_text(
        json.dumps(
            {
                "line": "next/1.2",
                "commit": "a" * 40,
                "sums": {"search": "b" * 64},
                "questions": [
                    {
                        "service": "search",
                        "question": name,
                        "url": f"{base}/{name}?key=secret-fixture",
                        "fields": {"value": "int"},
                    }
                    for name in names
                ],
            }
        )
    )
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
        "/early-eof?key=secret-fixture": reply(**{"Content-Length": "50"}),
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
        "ok": "right answer",
        "refused": "outage",
        "wrong": "wrong answer",
        "empty": "unknown",
        "cut": "unknown",
        "early-eof": "unknown",
        "absent": "wrong answer",
        "unauthorized": "unknown",
    }
    assert all(
        set(row) == {"service", "question", "kind", "start", "end", "attempt", "wait"}
        for row in rows
    )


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
        with subprocess.Popen(
            command(source, output), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        ) as child:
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


@pytest.mark.parametrize(
    ("probe", "expected"), [(None, "unknown"), (200, "unknown"), (503, "outage"), (-1, "outage")]
)
def test_timeout_needs_an_independent_failed_plain_request(tmp_path, probe, expected):
    from scripts import real_services as night

    source = plan(tmp_path, "http://127.0.0.1", "one")
    config = json.loads(source.read_text())
    if probe is not None:
        config["questions"][0]["plain_url"] = "http://127.0.0.1/plain"
    source.write_text(json.dumps(config))

    def send(url, *_args):
        if url.endswith("/plain") and probe != -1:
            return probe, "", b""
        raise TimeoutError

    output = tmp_path / "receipt.json"
    night.run(source, output, send=send)
    assert json.loads(output.read_text())["requests"][0]["kind"] == expected


@pytest.mark.parametrize(
    ("probe", "expected"),
    [(None, "unknown"), (200, "unknown"), (404, "unknown"), (503, "outage"), (-1, "outage")],
)
@pytest.mark.parametrize(
    "failure",
    [
        socket.gaierror(socket.EAI_NONAME, "no name"),
        socket.gaierror(socket.EAI_AGAIN, "no answer about the name"),
        ConnectionRefusedError(errno.ECONNREFUSED, "refused"),
    ],
    ids=["no-name", "no-name-server", "refused"],
)
def test_no_name_and_a_refusal_need_an_independent_failed_plain_request(
    tmp_path, failure, probe, expected
):
    from scripts import real_services as night

    source = plan(tmp_path, "http://service.invalid", "one")
    config = json.loads(source.read_text())
    if probe is not None:
        config["questions"][0]["plain_url"] = "http://service.invalid/plain"
    source.write_text(json.dumps(config))

    def send(url, *_args):
        if url.endswith("/plain") and probe != -1:
            return probe, "", b""
        raise URLError(failure)

    output = tmp_path / "receipt.json"
    night.run(source, output, send=send)
    assert json.loads(output.read_text())["requests"][0]["kind"] == expected


@pytest.mark.parametrize(
    "failure",
    [
        ConnectionResetError(),
        OSError(errno.ENETUNREACH, "no route to the network"),
        OSError(errno.EHOSTUNREACH, "no route to the host"),
    ],
    ids=["reset", "no-network", "no-host"],
)
def test_another_connection_failure_stays_unknown(tmp_path, failure):
    from scripts import real_services as night

    source = plan(tmp_path, "http://service.invalid", "one")
    config = json.loads(source.read_text())
    config["questions"][0]["plain_url"] = "http://service.invalid/plain"
    source.write_text(json.dumps(config))

    def send(*_args):
        raise URLError(failure)

    output = tmp_path / "receipt.json"
    assert night.run(source, output, send=send) == "wrong answer"
    assert json.loads(output.read_text())["requests"][0]["kind"] == "unknown"


@pytest.mark.parametrize(("plain_answers", "expected"), [(False, "outage"), (True, "unknown")])
def test_the_command_tells_a_closed_service_from_our_own_fault(tmp_path, plain_answers, expected):
    with socket.socket() as closed, serve({"/plain": reply()}) as open_base:
        closed.bind(("127.0.0.1", 0))  # bound and not listening: a connection is refused
        refused = f"http://127.0.0.1:{closed.getsockname()[1]}"
        source = plan(tmp_path, refused, "one")
        config = json.loads(source.read_text())
        config["questions"][0]["plain_url"] = f"{open_base if plain_answers else refused}/plain"
        source.write_text(json.dumps(config))
        output = tmp_path / "receipt.json"
        completed = subprocess.run(command(source, output), capture_output=True, timeout=10)
    assert completed.returncode == 1
    assert json.loads(output.read_text())["requests"][0]["kind"] == expected


def test_a_limit_on_a_nonrepeatable_question_is_not_retried(tmp_path):
    from scripts import real_services as night

    source = plan(tmp_path, "http://127.0.0.1", "once")
    config = json.loads(source.read_text())
    config["questions"][0]["method"] = "POST"
    source.write_text(json.dumps(config))
    output = tmp_path / "receipt.json"
    assert night.run(source, output, send=lambda *_args: (502, "6", b"")) == "outage"
    assert len(json.loads(output.read_text())["requests"]) == 1


@pytest.mark.parametrize(
    "bad_plan",
    [
        "absent",
        "duplicate",
        "empty",
        "wrong-commit",
        "wrong-sum",
        "same-question",
        "wrong-url",
        "wrong-method",
        "wrong-fields",
        "wrong-values",
        "wrong-status",
        "wrong-repeat",
        "wrong-digest",
    ],
)
def test_bad_plan_cannot_leave_an_old_green_receipt(tmp_path, bad_plan):
    source = plan(tmp_path, "http://127.0.0.1", "one")
    config = json.loads(source.read_text())
    question = config["questions"][0]
    changes = {
        "wrong-url": {"url": "file:///fixture"},
        "wrong-method": {"method": "PUT"},
        "wrong-fields": {"fields": {"value": "bogus"}},
        "wrong-values": {"equals": []},
        "wrong-status": {"status": 7},
        "wrong-repeat": {"repeat": "no"},
        "wrong-digest": {"sha256": "bad"},
    }
    if bad_plan in changes:
        question.update(changes[bad_plan])
    if bad_plan == "empty":
        config["questions"].clear()
    if bad_plan == "wrong-commit":
        config["commit"] = "bad"
    if bad_plan == "wrong-sum":
        config["sums"] = {"search": "bad"}
    if bad_plan == "same-question":
        config["questions"].append(question)
    source.write_text(json.dumps(config))
    if bad_plan == "absent":
        source.unlink()
    if bad_plan == "duplicate":
        source.write_text('{"line":"first","line":"second"}')
    output = tmp_path / "receipt.json"
    output.write_text('{"result":"right answer"}')

    completed = subprocess.run(command(source, output), capture_output=True, timeout=10)
    assert completed.returncode == 2
    assert json.loads(output.read_text())["result"] == "unknown"


@pytest.mark.parametrize(
    ("status", "body", "extra", "expected"),
    [
        (200, b"recorded", {"sha256": "0" * 64}, "wrong answer"),
        (200, b"", {"sha256": "0" * 64}, "unknown"),
        (200, b'{"value":7}', {"equals": {"value": 8}}, "wrong answer"),
        (200, b'{"value":7}', {"equals": {"value": 7}}, "right answer"),
        (500, b'{"value":7}', {}, "wrong answer"),
        (
            200,
            b'{"value":7,"unresponsive_engines":[["engine","wrong format"]]}',
            {},
            "right answer",
        ),
        (
            200,
            b'{"results":[1],"unresponsive_engines":[["engine","forbidden"]]}',
            {},
            "wrong answer",
        ),
    ],
)
def test_answer_contract(status, body, extra, expected):
    from scripts import real_services as night

    assert night.classify(status, body, {"fields": {"value": "int"}, **extra}) == expected
