"""Exercise the CLI against an isolated registry, including process death."""

import base64
import hashlib
import json
import os
import socket
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/rights_image.py"
MEDIA = "application/vnd.oci.image.index.v1+json"
CANARY = "fixture-secret-canary"
SIGNED = "https://redirect.invalid/private?signature=" + CANARY
SERVER_TEXT = "private-registry-diagnostic"
TAG = "a" * 12
PACKAGES = ["ragon-serve", "ragon-serve-hip"]
ROWS = ["image-write-gb10", "image-write-hip"]


def digest(body):
    return "sha256:" + hashlib.sha256(body).hexdigest()


# Keep HTTP framing and every production request. Only the socket destination
# changes. Refuse any other host before even attempting a name lookup.
WRAPPER = """
import http.client, os, runpy, socket, sys, ssl, time
def connect(self):
    assert self.host == "ghcr.io"
    failures = {"tls": ssl.SSLError, "dns": socket.gaierror, "timeout": TimeoutError}
    if failure := os.getenv("FIXTURE_ERROR"):
        message = "private-registry-diagnostic https://redirect.invalid/private?signature="
        raise failures[failure](message + os.environ["GITHUB_TOKEN"])
    self.sock = socket.socket()
    self.sock.settimeout(4)
    self.sock.connect((socket.inet_ntoa(socket.INADDR_LOOPBACK.to_bytes(4, "big")), int(os.environ["FIXTURE_PORT"])))
http.client.HTTPSConnection.connect = connect
http.client.HTTPConnection.debuglevel = 1
sys.path.insert(0, os.path.dirname(sys.argv[1]))
sys.argv = sys.argv[1:]
if "FIXTURE_DELAYS" in os.environ:
    def sleep(seconds):
        with open(os.environ["FIXTURE_DELAYS"], "a") as log:
            print(seconds, file=log)
    time.sleep = sleep
runpy.run_path(sys.argv[0], run_name="__main__")
"""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, raw, media=MEDIA, **headers):
        self.send_response(status)
        self.send_header("Content-Type", media)
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("X-Diagnostic", CANARY)
        for name, value in headers.items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)

    def session(self):
        expected = base64.b64encode(("fixture:" + CANARY).encode()).decode()
        assert self.headers["Authorization"] == "Basic " + expected
        if "pull,push" in unquote(self.path) and "scope-denied" in self.faults:
            return self.reply(403, b'{"errors":[{"code":"insufficient_scope"}]}')
        if "session" in self.faults:
            status, content, *rest = self.faults["session"]
            return self.reply(status, content, **(rest[0] if rest else {}))
        return self.reply(200, json.dumps({"token": CANARY}).encode())

    def handle_manifest(self):
        if self.path.startswith("/token?"):
            return self.session()
        assert self.headers["Authorization"] == "Bearer " + CANARY
        _, _, _, pkg, _, ref = self.path.split("/")
        method = self.command
        self.calls.append((pkg, method, ref))
        raw = self.blobs[pkg] if ref == digest(self.blobs[pkg]) else self.tags[pkg][ref]
        key = (pkg, method, ref)
        if method == "PUT":
            body = self.rfile.read(int(self.headers["Content-Length"]))
            assert ref == TAG and self.headers["Content-Type"] == MEDIA and body == raw
            self.puts.append((pkg, ref, body))
        fault = self.faults.get(key)
        if fault:
            return self.fault_reply(key, fault, raw, body if method == "PUT" else None)
        if method == "PUT":
            self.tags[pkg][ref] = body
            return self.reply(201, b"")
        return self.reply(200, raw)

    def fault_reply(self, key, fault, raw, body):
        pkg, _, ref = key
        if fault == "pause" or fault == "lost":
            self.tags[pkg][ref] = body
        if fault == "pause":
            del self.faults[key]
            self.reached.set()
            assert self.resume.wait(10)
            return self.reply(201, b"")
        if fault == "lost":
            self.close_connection = True
            return None
        if fault == "control-fails":
            self.faults[pkg, "GET", digest(self.blobs[pkg])] = (503, "")
            return self.reply(403, b'{"errors":[{"code":"DENIED"}]}')
        if fault == "corrupt-readback":
            self.tags[pkg][ref] = b"changed"
            return self.reply(201, b"")
        return self.read_fault(fault, raw)

    def read_fault(self, fault, raw):
        if fault == "wrong-digest":
            return self.reply(200, b"wrong")
        if fault == "malformed":
            return self.reply(403, SERVER_TEXT.encode(), **{"Retry-After": SERVER_TEXT})
        if fault == "wrong-media":
            return self.reply(200, raw, "application/octet-stream")
        status, code = fault
        payload = {"errors": [{"code": code, "message": SERVER_TEXT}]}
        return self.reply(
            status, json.dumps(payload).encode(), Location=SIGNED, **{"Retry-After": "0"}
        )

    def do_GET(self):
        self.handle_manifest()

    def do_PUT(self):
        self.handle_manifest()


@pytest.fixture
def registry(tmp_path):
    blobs = {pkg: json.dumps({"package": pkg}).encode() for pkg in PACKAGES}
    tags = {pkg: {TAG: raw} for pkg, raw in blobs.items()}
    puts, calls, faults = [], [], {}
    reached, resume = threading.Event(), threading.Event()

    handler = type(
        "Registry",
        (Handler,),
        {
            "blobs": blobs,
            "tags": tags,
            "puts": puts,
            "calls": calls,
            "faults": faults,
            "reached": reached,
            "resume": resume,
        },
    )
    server = ThreadingHTTPServer(
        (socket.inet_ntoa(socket.INADDR_LOOPBACK.to_bytes(4, "big")), 0), handler
    )
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
    thread.start()
    images = {
        platform: f"ghcr.io/dreamference/{pkg}@{digest(blobs[pkg])}"
        for platform, pkg in zip(("gb10", "strix-halo-linux"), PACKAGES, strict=True)
    }
    pin = tmp_path / "pins.json"
    pin.write_text(
        json.dumps(
            {"model": {"engines": {"ragon": {"images": images, "engine_commit": TAG + "b" * 28}}}}
        )
    )
    dest = tmp_path / "receipts"
    dest.mkdir()

    wrapper = tmp_path / "loopback.py"
    wrapper.write_text(WRAPPER)

    def start(index=0, *extra, traced=False, **settings):
        env = {
            **{
                name: os.environ[name]
                for name in ("PATH", "PYTHONPATH", "COVERAGE_PROCESS_START", "TMPDIR")
                if name in os.environ
            },
            "GITHUB_TOKEN": CANARY,
            "GITHUB_ACTOR": "fixture",
            "FIXTURE_PORT": str(server.server_port),
            **settings,
        }
        args = [
            sys.executable,
            str(wrapper),
            str(SCRIPT),
            "--row",
            ROWS[index],
            "--pin",
            str(pin),
            "--media-type",
            MEDIA,
            "--receipts",
            str(dest),
            *extra,
        ]
        if traced:
            args = ["bash", "-xc", 'exec "$@"', "fixture", *args]
        return subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def finish(process, index=0, expected="green"):
        out, err = process.communicate(timeout=10)
        path = dest / (ROWS[index] + ".json")
        assert path.is_file(), f"image probe exited {process.returncode} without a row receipt"
        receipt = path.read_bytes()
        for data in (out, err, receipt):
            assert all(value.encode() not in data for value in (CANARY, SIGNED, SERVER_TEXT))
        assert not out and not err
        record = json.loads(receipt)
        assert record["outcome"] == expected
        assert process.returncode == {"green": 0, "red": 1, "missing": 2}[expected]
        return record

    try:
        yield start, finish, tags, blobs, puts, faults, reached, resume, dest, pin, calls
    finally:
        resume.set()
        server.shutdown()
        thread.join()
        server.server_close()


def test_removed_grant_is_red_even_when_other_package_passes(registry):
    start, finish, _, _, puts, faults, *_ = registry
    finish(start(1), 1)
    faults[PACKAGES[1], "PUT", TAG] = (403, "DENIED")
    finish(start())
    record = finish(start(1), 1, "red")
    assert record["cause"] == "denied"
    assert [entry[0] for entry in puts] == [PACKAGES[1], *PACKAGES]


@pytest.mark.parametrize(
    "status,code",
    [(403, "UNKNOWN"), (404, "DENIED"), (429, "DENIED"), (503, "DENIED"), (307, "DENIED")],
)
def test_uncertain_reply_is_missing(registry, status, code):
    start, finish, _, _, _, faults, *_ = registry
    faults[PACKAGES[0], "PUT", TAG] = status, code
    finish(start(), expected="missing")


def test_lost_ack_reconciles_then_retries_once(registry):
    start, finish, _, _, puts, faults, *_, calls = registry
    faults[PACKAGES[0], "PUT", TAG] = "lost"
    finish(start(), expected="missing")
    assert len(puts) == 2
    methods = [(method, ref) for _, method, ref in calls]
    first = methods.index(("PUT", TAG))
    assert methods.index(("PUT", TAG), first + 1) > methods.index(("GET", TAG), first + 1)


def test_wrong_tag_never_put(registry):
    start, finish, tags, _, puts, *_ = registry
    tags[PACKAGES[0]][TAG] = b"different"
    finish(start(), expected="red")
    assert not puts


def test_recovery_and_overlapping_probes(registry):
    start, finish, tags, blobs, _, faults, reached, resume, dest, *_ = registry
    key = PACKAGES[0], "PUT", TAG
    faults[key] = "pause"
    interrupted = start()
    try:
        assert reached.wait(5)
        interrupted.kill()
        interrupted.communicate(timeout=3)
    finally:
        resume.set()
    finish(start())
    reached.clear()
    resume.clear()
    faults[key] = "pause"
    first = start()
    try:
        assert reached.wait(5)
        finish(start())
    finally:
        resume.set()
    finish(first)
    assert tags[PACKAGES[0]] == {TAG: blobs[PACKAGES[0]]}
    assert [file.name for file in dest.iterdir()] == [ROWS[0] + ".json"]


def test_foreign_pin_and_media_refused(registry):
    start, finish, _, blobs, puts, faults, _, _, _, pin, calls = registry
    faults[PACKAGES[0], "GET", digest(blobs[PACKAGES[0]])] = "wrong-media"
    finish(start(), expected="missing")
    calls.clear()
    pin.write_text(pin.read_text().replace("ghcr.io", "foreign.invalid"))
    finish(start(), expected="missing")
    assert not calls and not puts


def test_control_read_and_structured_denial_required(registry):
    start, finish, _, blobs, _, faults, *_ = registry
    key = PACKAGES[0], "PUT", TAG
    faults[key] = "malformed"
    finish(start(), expected="missing")
    faults[key] = "control-fails"
    finish(start(), expected="missing")
    faults.clear()
    faults[PACKAGES[0], "GET", TAG] = (401, "invalid_token")
    finish(start(), expected="red")
    faults.clear()
    faults[PACKAGES[0], "GET", digest(blobs[PACKAGES[0]])] = "wrong-digest"
    finish(start(), expected="missing")
    faults.clear()
    faults[key] = "corrupt-readback"
    finish(start(), expected="red")


def test_session_and_transport_outages(registry, tmp_path):
    start, finish, _, _, puts, faults, *_ = registry
    finish(start(GITHUB_TOKEN=""), expected="missing")
    traced = start(traced=True, FIXTURE_ERROR="tls")
    out, err = traced.communicate(timeout=10)
    assert traced.returncode == 2 and b"+ exec" in err
    for secret in (CANARY, SIGNED, SERVER_TEXT):
        assert secret.encode() not in out + err
    for failure in ("tls", "dns", "timeout"):
        finish(start(FIXTURE_ERROR=failure), expected="missing")
    faults["session"] = 200, b'{"token": ""}'
    finish(start(), expected="missing")
    faults["session"] = 200, SERVER_TEXT.encode()
    finish(start(), expected="missing")
    faults["session"] = 200, b"x" * (4 * 1024 * 1024 + 1)
    finish(start(), expected="missing")
    faults.clear()
    faults["scope-denied"] = True
    finish(start(), expected="red")
    faults.clear()
    faults["session"] = 401, b'{"errors":[{"code":"invalid_token"}]}'
    finish(start(), expected="missing")
    assert not puts


def test_retry_after_is_bounded(registry, tmp_path):
    start, finish, _, _, _, faults, *_ = registry
    log = tmp_path / "delay"
    for after, expected in (("100", 5), ("Wed, 01 Jan 2042 00:00:00 GMT", 5), ("unknown", 0)):
        faults["session"] = (503, b"", {"Retry-After": after})
        finish(start(FIXTURE_DELAYS=str(log)), expected="missing")
        assert [float(line) for line in log.read_text().splitlines()] == [expected]
        log.unlink()


def test_refused_inputs_and_receipt_failure(registry, tmp_path):
    start, _, _, _, _, _, _, _, dest, *_ = registry
    for extra in (
        ("--manifest", str(tmp_path / "absent")),
        ("--bad", CANARY),
        ("--receipts", str(dest / "absent")),
    ):
        process = start(0, *extra)
        out, err = process.communicate(timeout=5)
        assert process.returncode == 2 and CANARY.encode() not in out + err
    assert not list(dest.iterdir())


@pytest.mark.parametrize("status", [200, 202])
def test_only_201_confirms_a_put(registry, status):
    start, finish, _, _, puts, faults, *_ = registry
    faults[PACKAGES[0], "PUT", TAG] = status, "UNKNOWN"
    finish(start(), expected="missing")
    assert len(puts) == 2
