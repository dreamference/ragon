"""Compare the recorded requests through the night command and loopback HTTP."""

import json
import os
import socket
import subprocess
import sys
import threading
from contextlib import ExitStack, suppress
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "standin_compare.py"
LOOPBACK = str(IPv4Address(socket.INADDR_LOOPBACK))
SEARCH = "/lookup"
IMAGE = "/image"
DEADLINE = 10
RIGHT = "right answer"
WRONG = "wrong answer"
DIFFERS = "stand-in differs"
OUTAGE = "outage"
UNKNOWN = "unknown"


@dataclass(frozen=True)
class Reply:
    body: bytes
    status: int = 200
    extra_bytes: int = 0


def answer(body, status=200):
    return Reply(json.dumps(body).encode(), status)


@pytest.fixture
def serve():
    """Start a local HTTP peer and observe its actual requests."""
    with ExitStack() as cleanup:

        def start(replies, *, arrive=None, release=None):
            seen = []

            class Handler(BaseHTTPRequestHandler):
                def respond(self):
                    body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                    seen.append((self.command, self.path, json.loads(body) if body else None))
                    if arrive is not None:
                        arrive.set()
                        release.wait(DEADLINE * 2)
                    reply = replies.get(self.path, answer({"unrecorded": True}, 404))
                    self.send_response(reply.status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(reply.body) + reply.extra_bytes))
                    self.send_header("Retry-After", "0")
                    self.end_headers()
                    # The interrupted-writer test ends its own client.
                    with suppress(BrokenPipeError, ConnectionResetError):
                        self.wfile.write(reply.body)

                do_GET = do_POST = respond  # noqa: N815

                def log_message(self, *_):
                    pass

            server = cleanup.enter_context(ThreadingHTTPServer((LOOPBACK, 0), Handler))
            worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
            worker.start()
            cleanup.callback(worker.join, DEADLINE)
            cleanup.callback(server.shutdown)
            if release is not None:
                cleanup.callback(release.set)
            return f"http://{LOOPBACK}:{server.server_port}", seen

        yield start


def question(real, path=SEARCH, *, kind="search", name="sample", **options):
    return {"service": kind, "question": name, "url": real + path, "fields": {}, **options}


@pytest.fixture
def cli(tmp_path):
    """Invoke the shipped command with a plan and receipt owned by this test."""

    class Command:
        plan = tmp_path / "plan.json"
        output = tmp_path / "standin-compare.json"

        def write(self, questions, **standins):
            self.plan.write_text(
                json.dumps(
                    {
                        "line": "example-line",
                        "commit": "a" * 40,
                        "sums": {"sample": "b" * 64},
                        "questions": questions,
                        "standins": standins,
                    }
                )
            )

        def start(self, *args, default_output=False):
            argv = [sys.executable, str(SCRIPT), "--plan", str(self.plan)]
            if not default_output:
                argv += ["--output", str(self.output)]
            process = subprocess.Popen(
                [*argv, *args],
                cwd=tmp_path,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env={
                    key: value
                    for key, value in os.environ.items()
                    if not key.lower().endswith("_proxy")
                },
            )
            if not SCRIPT.is_file():
                process.communicate(timeout=DEADLINE)
                pytest.fail("F36 command scripts/standin_compare.py is absent at the test base")
            return process

        def run(self, *args, default_output=False):
            with self.start(*args, default_output=default_output) as process:
                try:
                    stdout, stderr = process.communicate(timeout=DEADLINE)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()
                    pytest.fail("comparison command did not finish")
                return process.returncode, stdout, stderr

        def receipt(self):
            return json.loads(self.output.read_text())

    return Command()


def arrange(cli, serve, real, standin):
    real_url, real_seen = serve({SEARCH: real})
    standin_url, standin_seen = serve({SEARCH: standin})
    cli.write([question(real_url)], search=standin_url)
    return real_seen, standin_seen


def row(receipt, kind):
    rows = [item for item in receipt["services"] if item["service"] == kind]
    assert len(rows) == 1, f"expected one night row for {kind}"
    return rows[0]


def check_request(receipt, kind, expected, comparison, fields, name="sample"):
    service_row = row(receipt, kind)
    assert service_row["result"] == expected
    requests = [item for item in service_row["requests"] if item["question"] == name]
    assert len(requests) == 1, f"expected one result for {kind}/{name}"
    result = requests[0]
    assert (result["kind"], result["comparison"], result["fields"]) == (
        expected,
        comparison,
        fields,
    )
    return result


def test_a_field_the_real_service_no_longer_sends_is_red(cli, serve):
    real_reply = answer({"title": "Fern"})
    old_reply = answer({"title": "Moss", "summary": "Old field"})
    real, standin = arrange(cli, serve, real_reply, old_reply)
    assert cli.run("--service", "search")[0] == 1
    assert real == standin == [("GET", SEARCH, None)]
    receipt = cli.receipt()
    assert receipt["result"] == WRONG
    check_request(receipt, "search", WRONG, DIFFERS, ["summary"])


@pytest.mark.parametrize(
    ("real", "standin", "field"),
    [
        pytest.param(
            answer({"title": "Fern", "score": 9}),
            answer({"title": "Moss"}),
            "score",
            id="missing-from-standin",
        ),
        pytest.param(answer({"score": True}), answer({"score": 1}), "score", id="type-changed"),
        pytest.param(
            answer({"score": 9}), answer({"score": 8}, 201), "$status", id="status-changed"
        ),
        pytest.param(
            answer({"hit": {"title": "Fern"}}), answer({"hit": {}}), "hit.title", id="nested-field"
        ),
        pytest.param(
            answer({"hits": [{"title": "Fern"}]}), answer({"hits": []}), "hits[0]", id="empty-list"
        ),
        pytest.param(answer({"hit": None}), answer({"hit": {}}), "hit", id="null-field"),
        pytest.param(
            answer({"hits": [{"title": "Fern"}, {"title": "Pine"}]}),
            answer({"hits": [{"title": "Moss"}, {"title": 7}]}),
            "hits[1].title",
            id="later-list-entry",
        ),
        pytest.param(answer({"hit": True}), Reply(b"not JSON"), "$", id="standin-not-json"),
    ],
)
def test_a_shape_or_status_difference_names_the_field(cli, serve, real, standin, field):
    arrange(cli, serve, real, standin)
    assert cli.run()[0] == 1
    receipt = cli.receipt()
    assert receipt["result"] == WRONG
    check_request(receipt, "search", WRONG, DIFFERS, [field])


def test_both_peers_receive_the_same_request_and_values_may_differ(cli, serve):
    path = SEARCH + "?filter=mock-query-canary"
    payload = {"query": "mock-body-canary"}
    real, real_seen = serve({path: answer({"hits": [{"title": "mock-real-canary", "score": 9}]})})
    standin, standin_seen = serve({path: answer({"hits": [{"score": 1, "title": "Moss"}]})})
    cli.write([question(real, path, method="POST", body=payload)], search=standin)
    code, stdout, stderr = cli.run("--service", "search", default_output=True)
    assert code == 0
    check_private([stdout, stderr, cli.output.read_bytes()])
    assert real_seen == standin_seen == [("POST", path, payload)]
    receipt = cli.receipt()
    assert receipt["result"] == RIGHT
    assert receipt["line"] == "example-line"
    assert receipt["commit"] == "a" * 40
    assert receipt["sums"] == {"sample": "b" * 64}
    assert receipt["end"] >= receipt["start"]
    check_request(receipt, "search", RIGHT, RIGHT, [])


def test_all_kinds_can_agree_using_separate_standin_origins(cli, serve):
    real, _ = serve({SEARCH: answer({"title": "Fern"}), IMAGE: answer({"width": 9}, 201)})
    search, search_seen = serve({SEARCH: answer({"title": "Moss"})})
    picture, picture_seen = serve({IMAGE: answer({"width": 7}, 201)})
    cli.write(
        [question(real), question(real, IMAGE, kind="picture", status=201)],
        search=search,
        picture=picture,
    )
    assert cli.run()[0] == 0
    assert search_seen == [("GET", SEARCH, None)]
    assert picture_seen == [("GET", IMAGE, None)]
    receipt = cli.receipt()
    assert receipt["result"] == RIGHT
    check_request(receipt, "search", RIGHT, RIGHT, [])
    check_request(receipt, "picture", RIGHT, RIGHT, [])


def test_all_kinds_keep_rows_and_a_right_product_does_not_clear_a_difference(cli, serve):
    real, real_seen = serve({SEARCH: answer({"title": "Fern"}), IMAGE: answer({"width": 9})})
    mirror, mirror_seen = serve({SEARCH: answer({"title": "Moss"}), IMAGE: answer({"width": "9"})})
    cli.write(
        [
            question(real, fields={"title": "str"}),
            question(real, IMAGE, kind="picture", fields={"width": "int"}, equals={"width": 9}),
        ],
        search=mirror,
        picture=mirror,
    )

    assert cli.run("--service", "search")[0] == 0
    assert [item["service"] for item in cli.receipt()["services"]] == ["search"]
    assert cli.run()[0] == 1
    assert real_seen == mirror_seen == [("GET", SEARCH, None)] * 2 + [("GET", IMAGE, None)]
    receipt = cli.receipt()
    assert receipt["result"] == WRONG
    check_request(receipt, "search", RIGHT, RIGHT, [])
    check_request(receipt, "picture", WRONG, DIFFERS, ["width"])


@pytest.mark.parametrize(
    "real",
    [
        pytest.param(Reply(b"mock-error-canary"), id="non-json"),
        pytest.param(Reply(b'{"hit":9,"text":"mock-error-canary"}', extra_bytes=9), id="cut-body"),
    ],
)
def test_an_unreadable_real_answer_cannot_count_as_agreement(cli, serve, real):
    arrange(cli, serve, real, answer({"hit": 9, "text": "Moss"}))
    assert cli.run()[0] == 1
    assert cli.receipt()["result"] == UNKNOWN
    check_request(cli.receipt(), "search", UNKNOWN, UNKNOWN, [])


@pytest.mark.parametrize("status", [429, 503], ids=["limit", "outage"])
def test_a_real_limit_or_outage_is_never_a_standin_difference(cli, serve, status):
    real, _ = arrange(cli, serve, answer({"message": "Unavailable"}, status), answer({"hit": 9}))
    assert cli.run()[0] == 1
    receipt = cli.receipt()
    assert receipt["result"] == OUTAGE
    result = check_request(receipt, "search", OUTAGE, UNKNOWN, [])
    assert result["waits"] == [0, 0, 0]
    assert real == [("GET", SEARCH, None)] * 4


def test_a_standin_that_does_not_start_cannot_give_a_green_row(cli, serve):
    real, _ = serve({SEARCH: answer({"title": "Fern"})})
    with socket.socket() as reserved:
        reserved.bind((LOOPBACK, 0))  # Keep a TCP port reserved without listening on it.
        cli.write([question(real)], search=f"http://{LOOPBACK}:{reserved.getsockname()[1]}")
        assert cli.run()[0] == 1
    assert cli.receipt()["result"] == UNKNOWN
    check_request(cli.receipt(), "search", UNKNOWN, UNKNOWN, [])


def test_a_plan_without_any_recorded_request_cannot_give_green(cli):
    cli.write([])
    assert cli.run()[0] == 2
    assert not cli.output.exists() or cli.receipt()["result"] == UNKNOWN


def test_a_named_request_cannot_be_covered_by_another_green_request(cli, serve):
    real, _ = serve({SEARCH: answer({"title": "Fern"}), IMAGE: Reply(b"cut{")})
    standin, _ = serve({SEARCH: answer({"title": "Moss"}), IMAGE: answer({"width": 7})})
    cli.write([question(real), question(real, IMAGE, name="second")], search=standin)
    assert cli.run()[0] == 1
    receipt = cli.receipt()
    assert receipt["result"] == UNKNOWN
    service = row(receipt, "search")
    assert {item["question"]: item["comparison"] for item in service["requests"]} == {
        "sample": RIGHT,
        "second": UNKNOWN,
    }


def test_an_unrecorded_service_selection_does_not_run_another_service(cli, serve):
    real, standin = arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    assert cli.run("--service", "picture")[0] == 1
    assert not real and not standin
    assert cli.receipt()["result"] == UNKNOWN


@pytest.mark.parametrize("invalid", [False, True], ids=["difference", "parse-error"])
def test_values_in_requests_and_answers_do_not_reach_output_or_files(cli, serve, tmp_path, invalid):
    path = SEARCH + "?filter=mock-query-canary"
    payload = {"query": "mock-body-canary"}
    real_reply = (
        Reply(b'{"title":"mock-real-canary"') if invalid else answer({"title": "mock-real-canary"})
    )
    real, _ = serve({path: real_reply})
    mirror, _ = serve({path: answer({"score": 9})})
    cli.write([question(real, path, method="POST", body=payload)], search=mirror)
    code, stdout, stderr = cli.run()
    assert code == 1
    artifacts = [
        file.read_bytes() for file in tmp_path.rglob("*") if file.is_file() and file != cli.plan
    ]
    check_private([stdout, stderr, *artifacts])
    assert cli.receipt()["result"] == (UNKNOWN if invalid else WRONG)


def check_private(contents):
    for content in contents:
        for value in (b"mock-query-canary", b"mock-body-canary", b"mock-real-canary"):
            if value in content:
                pytest.fail("comparison output disclosed a request or answer value")


def test_an_interrupted_writer_leaves_unknown_and_can_be_retried(cli, serve):
    arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    assert cli.run()[0] == 0
    entered, release = threading.Event(), threading.Event()
    real, _ = serve({SEARCH: answer({"hit": 9})}, arrive=entered, release=release)
    standin, _ = serve({SEARCH: answer({"hit": 7})})
    cli.write([question(real)], search=standin)

    with cli.start() as writer:
        try:
            assert entered.wait(DEADLINE), "writer did not send the real request"
            assert cli.receipt()["result"] == UNKNOWN
            assert cli.receipt()["end"] is None
        finally:
            writer.kill()
            writer.communicate(timeout=DEADLINE)
            release.set()

    assert cli.receipt()["result"] == UNKNOWN
    assert cli.run()[0] == 0
    assert cli.receipt()["result"] == RIGHT


def test_a_second_writer_refuses_while_the_first_owns_the_receipt(cli, serve):
    entered, release = threading.Event(), threading.Event()
    real, real_seen = serve({SEARCH: answer({"hit": 9})}, arrive=entered, release=release)
    standin, _ = serve({SEARCH: answer({"hit": 7})})
    cli.write([question(real)], search=standin)
    with cli.start() as writer:
        try:
            assert entered.wait(DEADLINE), "first writer did not send the real request"
            pending = cli.output.read_bytes()
            assert cli.run()[0] == 2
            assert cli.output.read_bytes() == pending
        finally:
            release.set()
            try:
                writer.communicate(timeout=DEADLINE)
            except subprocess.TimeoutExpired:
                writer.kill()
                writer.communicate()
                pytest.fail("first writer did not finish")

    assert writer.returncode == 0
    assert real_seen == [("GET", SEARCH, None)]
    assert cli.receipt()["result"] == RIGHT
