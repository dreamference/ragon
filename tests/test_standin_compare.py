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
    headers: tuple[tuple[str, str], ...] = ()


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
                    for header_name, header_value in reply.headers:
                        self.send_header(header_name, header_value)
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


def test_real_duplicate_field_nan_or_unworded_denial_is_unknown(cli, serve):
    for reply in (
        Reply(b'{"hit":1,"hit":2}'),
        Reply(b'{"hit":NaN}'),
        answer({"hit": 9}, 401),
        answer({"hit": 9}, 403),
    ):
        arrange(cli, serve, reply, answer({"hit": 9}))
        assert cli.run()[0] == 1
        assert cli.receipt()["result"] == UNKNOWN
        check_request(cli.receipt(), "search", UNKNOWN, UNKNOWN, [])


def test_standin_duplicate_field_or_nan_names_root_difference(cli, serve):
    for reply in (Reply(b'{"hit":1,"hit":2}'), Reply(b'{"hit":NaN}')):
        arrange(cli, serve, answer({"hit": 9}), reply)
        assert cli.run()[0] == 1
        assert cli.receipt()["result"] == WRONG
        check_request(cli.receipt(), "search", WRONG, DIFFERS, ["$"])


def test_standin_without_question_or_without_entry_keeps_row_unknown(cli, serve):
    real, _ = serve({SEARCH: answer({"hit": 9})})
    standin, _ = serve({SEARCH: answer({"hit": 7})})
    cli.write([question(real)], search=standin, picture=standin)
    assert cli.run()[0] == 1
    receipt = cli.receipt()
    assert receipt["result"] == UNKNOWN
    check_request(receipt, "search", RIGHT, RIGHT, [])
    assert row(receipt, "picture") == {"service": "picture", "result": UNKNOWN, "requests": []}

    cli.write([question(real)])
    assert cli.run()[0] == 1
    assert cli.receipt()["result"] == UNKNOWN
    check_request(cli.receipt(), "search", UNKNOWN, UNKNOWN, [])


def test_standin_origin_that_is_real_service_or_non_origin_refuses_and_clears_old_green(cli, serve):
    arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    assert cli.run()[0] == 0
    assert cli.receipt()["result"] == RIGHT

    real, real_seen = serve({SEARCH: answer({"hit": 9})})
    for bad in (
        real,
        f"{real}/extra",
        f"{real}?q=1",
        f"{real}#frag",
        f"http://plan-one@{LOOPBACK}:9",
        f"ftp://{LOOPBACK}:9",
    ):
        cli.write([question(real)], search=bad)
        assert cli.run()[0] == 2
        assert cli.receipt()["result"] == UNKNOWN
    assert not real_seen


def test_redirects_are_not_followed_and_unexpected_equal_status_is_not_green(cli, serve):
    other, other_seen = serve({SEARCH: answer({"hit": 9})})
    redirect = Reply(b'{"hit":9}', 302, headers=(("Location", other + SEARCH),))
    real, real_seen = serve({SEARCH: redirect})
    standin, standin_seen = serve({SEARCH: redirect})
    cli.write([question(real)], search=standin)
    assert cli.run()[0] == 1
    assert not other_seen
    assert real_seen == standin_seen == [("GET", SEARCH, None)]
    assert cli.receipt()["result"] == WRONG
    check_request(cli.receipt(), "search", WRONG, UNKNOWN, [])


def test_field_names_carrying_secrets_addresses_or_sent_values_are_hidden(cli, serve, tmp_path):
    secret_key = "token=mock-secret-canary"
    address_key = "https://alpha.example.invalid/p"
    query_key = "mock_query_key"
    body_key = "mock_body_key"
    path = f"{SEARCH}?filter={query_key}"
    payload = {"items": [body_key]}
    real, _ = serve(
        {
            path: answer(
                {
                    secret_key: 1,
                    address_key: 2,
                    query_key: 3,
                    body_key: 4,
                    "title": "mock-real-canary",
                }
            )
        }
    )
    standin, _ = serve({path: answer({"title": "Moss"})})
    cli.write([question(real, path, method="POST", body=payload)], search=standin)
    code, stdout, stderr = cli.run()
    assert code == 1
    receipt = cli.receipt()
    check_request(receipt, "search", WRONG, DIFFERS, ["?"])
    artifacts = [
        file.read_bytes() for file in tmp_path.rglob("*") if file.is_file() and file != cli.plan
    ]
    for leaked in (
        secret_key.encode(),
        address_key.encode(),
        query_key.encode(),
        body_key.encode(),
        b"alpha.example.invalid",
        b"mock-real-canary",
    ):
        assert all(leaked not in blob for blob in (stdout, stderr, *artifacts))


def test_network_error_or_bad_plan_discloses_no_secret_or_address(cli, tmp_path):
    with socket.socket() as real_reserved, socket.socket() as standin_reserved:
        real_reserved.bind((LOOPBACK, 0))
        standin_reserved.bind((LOOPBACK, 0))
        bad_url = f"http://{LOOPBACK}:{real_reserved.getsockname()[1]}/lookup?token=mock-net-canary"
        bad_standin = f"http://{LOOPBACK}:{standin_reserved.getsockname()[1]}"
        cli.write(
            [question(bad_url[: bad_url.index("/lookup")], "/lookup?token=mock-net-canary")],
            search=bad_standin,
        )
        code, stdout, stderr = cli.run()
    assert code == 1
    cli.plan.write_text('{"secret":"mock-plan-canary","url":"https://alpha.example.invalid"}')
    code_bad, stdout_bad, stderr_bad = cli.run()
    assert code_bad == 2
    artifacts = [
        file.read_bytes() for file in tmp_path.rglob("*") if file.is_file() and file != cli.plan
    ]
    for leaked in (
        b"mock-net-canary",
        b"mock-plan-canary",
        b"alpha.example.invalid",
        LOOPBACK.encode(),
    ):
        assert all(
            leaked not in blob for blob in (stdout, stderr, stdout_bad, stderr_bad, *artifacts)
        )


def test_repeated_flags_unknown_flags_or_output_matching_plan_refuse(cli, serve):
    real_seen, standin_seen = arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    plan_before = cli.plan.read_bytes()
    for extra in (
        ("--service", "search", "--service", "picture"),
        ("--plan", str(cli.plan)),
        ("--output", str(cli.output)),
        ("--serv", "search"),
        ("--unknown",),
    ):
        assert cli.run(*extra)[0] == 2
    code = subprocess.run(
        [sys.executable, str(SCRIPT), "--plan", str(cli.plan), "--output", str(cli.plan)],
        capture_output=True,
        timeout=DEADLINE,
    ).returncode
    assert code == 2
    assert cli.plan.read_bytes() == plan_before
    assert not real_seen and not standin_seen


def test_publish_failure_removes_old_green_and_leaves_no_green(cli, serve):
    arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    assert cli.run()[0] == 0
    assert cli.receipt()["result"] == RIGHT

    code = (
        "import sys\n"
        f"sys.path.insert(0, {str(SCRIPT.parent)!r})\n"
        "import real_services, standin_compare\n"
        "def fail(*_args):\n"
        "    raise OSError('disk full canary')\n"
        "real_services.publish = fail\n"
        f"sys.argv = ['standin_compare.py', '--plan', {str(cli.plan)!r}, '--output', {str(cli.output)!r}]\n"
        "sys.exit(standin_compare.main())\n"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code],
        capture_output=True,
        timeout=DEADLINE,
        env={k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")},
    )
    assert proc.returncode == 2
    assert b"canary" not in proc.stdout and b"canary" not in proc.stderr
    assert not cli.output.exists()


def test_clock_set_back_keeps_service_and_receipt_unknown(cli, serve):
    arrange(cli, serve, answer({"hit": 9}), answer({"hit": 7}))
    code = (
        "import pathlib, sys, time\n"
        f"sys.path.insert(0, {str(SCRIPT.parent)!r})\n"
        "import standin_compare\n"
        "times = iter([200.0, 199.0])\n"
        "standin_compare.time.time = lambda: next(times, 199.0)\n"
        f"sys.argv = ['standin_compare.py', '--plan', {str(cli.plan)!r}, '--output', {str(cli.output)!r}]\n"
        "sys.exit(standin_compare.main())\n"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code],
        capture_output=True,
        timeout=DEADLINE,
        env={k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")},
    )
    assert proc.returncode == 1
    receipt = cli.receipt()
    assert receipt["result"] == UNKNOWN
    assert row(receipt, "search")["result"] == UNKNOWN
