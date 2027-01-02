"""Proofs for the copy tool using a local HTTP server and a fixed clock."""

import hashlib
import io
import ipaddress
import json
import os
import re
import socket
import subprocess
import sys
import tarfile
import threading
from collections import deque
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/outside_copies.py"
NOW = datetime(2026, 1, 1, tzinfo=UTC)
BODY = b"pinned archive\n"
SUM = hashlib.sha256(BODY).hexdigest()


def loopback_only(host, *args, **kwargs):
    if host != "localhost":
        try:
            local = ipaddress.ip_address(host).is_loopback
        except ValueError:
            local = False
        assert local, f"test attempted an outside lookup for {host!r}"
    return REAL_GETADDRINFO(host, *args, **kwargs)


REAL_GETADDRINFO = socket.getaddrinfo


@pytest.fixture(autouse=True)
def no_outside_network(monkeypatch):
    monkeypatch.setattr(socket, "getaddrinfo", loopback_only)
    monkeypatch.setenv("no_proxy", "*")


class FixtureServer(ThreadingHTTPServer):
    """Serve queued replies or hold one request until the test releases it."""

    def __init__(self) -> None:
        super().__init__(("localhost", 0), Handler)
        self.replies: deque[tuple[int, str | None, bytes]] = deque()
        self.requests: list[str] = []
        self.routes: dict[str, tuple[int, dict[str, str], bytes]] = {}
        self.arrived = threading.Event()
        self.release = threading.Event()
        self.challenges: dict[str, str] = {}
        self.url = f"http://localhost:{self.server_port}/archive"


class Handler(BaseHTTPRequestHandler):
    """Receive real HTTP requests, without request logging."""

    def do_GET(self) -> None:
        assert isinstance(self.server, FixtureServer)
        server = self.server
        server.requests.append(self.path)
        if self.path == "/hold":
            server.arrived.set()
            server.release.wait(10)
        headers = {}
        if self.path in server.challenges and self.headers.get("Authorization") != "Bearer fixture":
            status, headers, body = 401, {"WWW-Authenticate": server.challenges[self.path]}, b""
        elif self.path in server.routes:
            status, headers, body = server.routes[self.path]
        else:
            status, retry_after, body = (
                server.replies.popleft() if server.replies else (200, None, BODY)
            )
            if retry_after is not None:
                headers["Retry-After"] = retry_after
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            return

    def log_message(self, _format: str, *args: object) -> None:
        return


@pytest.fixture
def server():
    with FixtureServer() as instance:
        thread = threading.Thread(target=instance.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        try:
            yield instance
        finally:
            instance.release.set()
            instance.shutdown()
            thread.join()


def entry(url, name="archive", *, sha256=SUM, redistributable=True, kind="file"):
    return f"""
[[copy]]
name = {json.dumps(name)}
source = {json.dumps(url)}
version = "1.2.3"
platform = "any"
sha256 = {json.dumps(sha256)}
pin = "fixtures.toml:1"
licence = "MIT"
redistributable = {str(redistributable).lower()}
max_age_days = 30
pieces = ["F29"]
kind = {json.dumps(kind)}
"""


@pytest.fixture
def store(tmp_path, server):
    manifest = tmp_path / "manifest.toml"
    manifest.write_text(entry(server.url), encoding="utf-8")
    directory = tmp_path / "copies"
    directory.mkdir()
    return manifest, directory


def cli_args(store, *args):
    manifest, _ = store
    return [str(SCRIPT), "--manifest", str(manifest), *map(str, args)]


def isolated_command(args, now=NOW):
    # Inject a clock and the loopback guard at the process boundary.
    launcher = (
        "import runpy, socket, sys, time; "
        "socket.getaddrinfo = runpy.run_path(sys.argv[1])['loopback_only']; "
        "time.time = lambda now=float(sys.argv[2]): now; "
        "sys.argv = sys.argv[3:]; runpy.run_path(sys.argv[0], run_name='__main__')"
    )
    return [sys.executable, "-c", launcher, __file__, str(now.timestamp()), *args]


def command(store, *args, now=NOW):
    return isolated_command(cli_args(store, *args), now)


def run(store, *args, now=NOW):
    return subprocess.run(
        command(store, *args, now=now), capture_output=True, text=True, timeout=15
    )


def passed(result):
    assert result.returncode == 0, result.stderr


def refused(result, reason):
    assert result.returncode == 1, result.stderr
    assert reason in result.stderr


def test_an_old_a_damaged_and_an_unlisted_copy_are_refused(store, server):
    _, directory = store
    passed(run(store, "take", "archive", directory))
    saved = directory / "archive.copy"
    data = saved.read_bytes()
    os.utime(saved, (0, 0))
    passed(run(store, "check", directory, "--present-only", now=NOW + timedelta(days=30)))
    refused(
        run(store, "check", directory, "--present-only", now=NOW + timedelta(days=30, seconds=1)),
        "old",
    )
    refused(
        run(store, "check", directory, "--present-only", now=NOW - timedelta(seconds=1)), "future"
    )
    saved.write_bytes(data.replace(BODY, b"damaged archive\n"))
    refused(run(store, "check", directory, "--present-only"), "sum")
    saved.write_bytes(data.replace(b"2026-01-01", b"2025-12-31"))
    refused(run(store, "check", directory, "--present-only"), "sum")
    saved.write_bytes(data)
    saved.rename(directory / "unlisted.copy")
    refused(run(store, "check", directory, "--present-only"), "unlisted")
    assert server.requests == ["/archive"]


def test_list_and_default_inventory(store, server):
    result = run(store, "list")
    passed(result)
    assert json.loads(result.stdout)[0]["name"] == "archive"
    result = subprocess.run(
        isolated_command([str(SCRIPT), "list"]), capture_output=True, text=True, timeout=15
    )
    passed(result)
    inventory = {row["name"]: row for row in json.loads(result.stdout)}
    assert inventory["searxng-image"]["sha256"] == "unpinned"
    assert inventory["speech-image"]["sha256"] == "unpinned"
    assert inventory["vscode-editor"]["redistributable"] is False
    assert inventory["codex-linux-arm64"]["sha256"] != "unpinned"
    assert inventory["gradle"]["version"] == "9.9.3"
    assert not server.requests


def listed_copies():
    result = subprocess.run(
        isolated_command([str(SCRIPT), "list"]), capture_output=True, text=True, timeout=15
    )
    passed(result)
    return json.loads(result.stdout)


def test_release_archives_are_listed():
    from scripts import mac_sidecars_bundle as sidecars

    sources = {row["source"]: row for row in listed_copies()}
    cpython = json.loads(sidecars.CPYTHON_PIN.read_text())["archives"][sidecars.TARGET]
    assert sources[sidecars.SEARXNG_URL]["sha256"] == sidecars.SEARXNG_SHA256
    assert sources[cpython["url"]]["sha256"] == cpython["sha256"]
    workflow = (ROOT / ".github/workflows/release-build.yml").read_text()
    for machine, driver in (("linux-aarch64", "linux-aarch64"), ("linux-x86_64", "linux64")):
        case = workflow.split(f"firefox_arch={machine} driver_arch={driver}")[1]
        browser_sum, driver_sum = re.findall(r"(?:firefox|driver)_sha=([a-f0-9]{64})", case)[:2]
        firefox = f"https://archive.mozilla.org/pub/firefox/releases/153.9.0esr/{machine}/en-US"
        gecko = "https://github.com/mozilla/geckodriver/releases/download/v0.37.1"
        assert sources[f"{firefox}/firefox-153.9.0esr.tar.xz"]["sha256"] == browser_sum
        assert sources[f"{gecko}/geckodriver-v0.37.1-{driver}.tar.gz"]["sha256"] == driver_sum
    gradle = "https://services.gradle.org/distributions/gradle-8.10.2-bin.zip"
    assert (
        sources[gradle]["sha256"]
        == re.search(r'echo "([0-9a-f]{64})', workflow.split(gradle)[1])[1]
    )


def workflow_sources(step):
    """Expand the download URL forms used by the release build, without running its shell."""
    sources = set()
    for url in re.findall(r"https://[^\s\"']+", step):
        if "$CODEX_TAG" in url:
            tag = re.search(r"CODEX_TAG: (\S+)", step)[1]
            for arch in re.findall(r"^\s+(\w+)\) digest=", step, re.M):
                name = re.search(r'name="([^"]+)"', step)[1].replace("$(uname -m)", arch)
                sources.add(url.replace("$CODEX_TAG", tag).replace("$name", name))
        elif "$firefox_arch" in url or "$driver_arch" in url:
            for browser, driver in re.findall(r"firefox_arch=(\S+) driver_arch=(\S+)", step):
                sources.add(url.replace("$firefox_arch", browser).replace("$driver_arch", driver))
        else:
            sources.add(url)
    return sources


def missing_workflow_pins(path, listed):
    # Literal digests have no exemptions. Resolve pins within their own workflow step.
    missing = set()
    for step in re.split(r"(?m)^ +-(?= (?:name|uses|run):)", path.read_text()):
        pins = re.findall(r"(?<![a-fA-F0-9])[a-fA-F0-9]{64}(?![a-fA-F0-9])", step)
        if not pins:
            continue
        sources = workflow_sources(step)
        matched = {row["sha256"] for row in listed if row["source"] in sources}
        for repo, tag, digest in re.findall(
            r"(?<!\S)(?:docker\.io/)?([\w-]+/[\w.-]+):([\w.-]+)@sha256:([a-f0-9]{64})", step
        ):
            source = f"https://registry-1.docker.io/v2/{repo}"
            if any(
                (row["source"], row["version"], row["sha256"]) == (source, tag, digest)
                for row in listed
            ):
                matched.add(digest)
        missing.update(pin.lower() for pin in pins if pin.lower() not in matched)
    return missing


def test_every_release_build_digest_has_a_copy(tmp_path):
    workflow = ROOT / ".github/workflows/release-build.yml"
    listed = listed_copies()
    assert not missing_workflow_pins(workflow, listed)
    modified = tmp_path / "release-build.yml"
    # Even a new URL reusing another download's digest needs its own inventory row.
    for digest in (SUM, listed[0]["sha256"]):
        modified.write_text(
            workflow.read_text()
            + "      - name: Fetch another archive\n        run: |\n"
            + "          curl -o new https://example.invalid/new\n"
            + f'          echo "{digest}  new" | sha256sum -c -\n'
        )
        assert missing_workflow_pins(modified, listed) == {digest}


def test_bad_sources_and_unsafe_destinations_refuse_before_fetch(store, server, tmp_path):
    manifest, directory = store
    for name in ("../archive", "/archive", "ARCHIVE", "other"):
        refused(run(store, "take", name, directory), "name")
    refused(run(store, "check", directory, "--present-only"), "empty")
    link = tmp_path / "alias"
    link.symlink_to(directory, target_is_directory=True)
    refused(run(store, "take", "archive", link), "link")
    refused(run(store, "check", link, "--present-only"), "link")

    manifest.write_text(entry(server.url, sha256="unpinned"), encoding="utf-8")
    refused(run(store, "take", "archive", directory), "unpinned")
    manifest.write_text(entry(server.url) + entry(server.url, "Archive"), encoding="utf-8")
    refused(run(store, "list"), "duplicate")
    manifest.write_text(entry(server.url), encoding="utf-8")
    (directory / "archive.copy").symlink_to(manifest)
    refused(run(store, "check", directory, "--present-only"), "link")
    refused(run(store, "take", "archive", directory), "link")
    (directory / "archive.copy").unlink()
    (directory / ".staging").symlink_to(tmp_path, target_is_directory=True)
    refused(run(store, "take", "archive", directory), "link")
    assert not server.requests


def test_private_copy_requires_a_private_destination(store, server):
    manifest, directory = store
    manifest.write_text(entry(server.url, redistributable=False), encoding="utf-8")
    refused(run(store, "take", "archive", directory), "private")
    public = directory / ".public"
    public.touch()
    refused(run(store, "take", "archive", directory), "private")
    assert not list(directory.glob("*.copy"))
    assert not server.requests
    public.unlink()
    private = directory / ".private"
    private.touch()
    passed(run(store, "take", "archive", directory))
    passed(run(store, "check", directory, "--present-only"))
    public.touch()
    refused(run(store, "check", directory, "--present-only"), "visibility")
    private.unlink()
    refused(run(store, "check", directory, "--present-only"), "private")
    assert server.requests == ["/archive"]


def test_wrong_answer_keeps_the_last_copy_and_is_not_retried(store, server):
    _, directory = store
    passed(run(store, "take", "archive", directory))
    before = (directory / "archive.copy").read_bytes()
    server.replies.extend([(200, None, b"wrong"), (404, None, b"missing")])
    refused(run(store, "take", "archive", directory), "sum")
    refused(run(store, "take", "archive", directory), "404")
    assert (directory / "archive.copy").read_bytes() == before
    assert server.requests == ["/archive"] * 3


def test_retry_limit_and_wait_rule(store, server):
    # Call the same CLI entry point in-process so waiting and randomness can use a fixed clock.
    import runpy
    from unittest.mock import patch

    _, directory = store
    server.replies.extend([(429, "120", b""), (502, None, b""), (503, "bad", b"")])
    args = cli_args(store, "take", "archive", directory)
    with (
        patch.object(sys, "argv", args),
        patch("time.sleep") as sleep,
        patch("time.time", return_value=NOW.timestamp()),
        patch("random.uniform", side_effect=lambda _low, high: high),
        pytest.raises(SystemExit) as result,
    ):
        runpy.run_path(str(SCRIPT), run_name="__main__")
    assert result.value.code == 0
    assert [call.args[0] for call in sleep.call_args_list] == [60, 18, 54]
    server.replies.extend([(504, None, b"")] * 5)
    with (
        patch.object(sys, "argv", args),
        patch("time.sleep") as sleep,
        patch("time.time", return_value=NOW.timestamp()),
        patch("random.uniform", return_value=0),
        pytest.raises(SystemExit) as result,
    ):
        runpy.run_path(str(SCRIPT), run_name="__main__")
    assert result.value.code == 1
    assert [call.args[0] for call in sleep.call_args_list] == [5, 15, 45]
    assert server.requests == ["/archive"] * 8
    assert len(server.replies) == 1
    passed(run(store, "check", directory, "--present-only"))


def test_interrupted_writer_and_second_writer_share_only_whole_copies(store, server):
    manifest, directory = store
    passed(run(store, "take", "archive", directory))
    original = (directory / "archive.copy").read_bytes()
    manifest.write_text(entry(server.url.replace("/archive", "/hold")), encoding="utf-8")
    with subprocess.Popen(command(store, "take", "archive", directory)) as first:
        try:
            assert server.arrived.wait(10)
            assert (directory / "archive.copy").read_bytes() == original
            pending = list((directory / ".staging").glob("*/copy"))
            assert len(pending) == 1
            header = pending[0].read_bytes()
            assert header.endswith(b"\n") and json.loads(header)["name"] == "archive"
            passed(run(store, "check", directory, "--present-only"))
            manifest.write_text(entry(server.url), encoding="utf-8")
            passed(run(store, "take", "archive", directory, now=NOW + timedelta(seconds=1)))
            first.kill()
            assert first.wait(timeout=10) != 0
        finally:
            if first.poll() is None:
                first.kill()
            server.release.set()

    passed(run(store, "check", directory, "--present-only", now=NOW + timedelta(seconds=1)))
    passed(run(store, "take", "archive", directory, now=NOW + timedelta(seconds=2)))
    passed(run(store, "check", directory, "--present-only", now=NOW + timedelta(seconds=2)))
    assert server.requests == ["/archive", "/hold", "/archive", "/archive"]


def envelope(head, payload):
    body = head + b"\n" + payload
    return body + hashlib.sha256(body).hexdigest().encode()


@pytest.mark.parametrize(
    ("text", "reason"),
    [
        ("other = []", "inventory"),
        ("copy = []", "inventory"),
        (entry("whatever").replace("1.2.3", ""), "inventory text"),
        (entry("whatever", "Archive"), "unsafe name"),
        (entry("whatever", sha256="fake"), "invalid SHA-256"),
        (entry("whatever").replace("= true", '= "true"'), "redistribution flag"),
        (entry("whatever").replace("= 30", "= 0"), "invalid age"),
        (entry("whatever").replace('["F29"]', "[1]"), "invalid piece"),
        (entry("whatever") + "max_age_days = 7", "overwrite"),
    ],
)
def test_manifest_refuses_bad_rows(store, server, text, reason):
    manifest, directory = store
    manifest.write_text(text, encoding="utf-8")
    refused(run(store, "take", "archive", directory), reason)
    assert not server.requests


def test_directory_and_record_shape_refusals(store, server, tmp_path):
    manifest, directory = store
    refused(run(store, "take", "archive", manifest), "expected a directory")
    passed(run(store, "take", "archive", directory))
    saved = directory / "archive.copy"
    data = saved.read_bytes()
    head, _, _ = data.partition(b"\n")
    for blob, reason in (
        (b"partial", "invalid copy record"),
        (head + b"\n", "missing copy sum"),
        (envelope(head, b"wrong"), "payload sum differs"),
        (envelope(head.replace(b"1.2.3", b"2.3.4"), BODY), "record differs"),
        (envelope(head.replace(b"+00:00", b"+01:00"), BODY), "record differs"),
        (envelope(head.replace(b'"format":1', b'"format":1,"format":1'), BODY), "duplicate"),
    ):
        saved.write_bytes(blob)
        refused(run(store, "check", directory, "--present-only"), reason)
    saved.write_bytes(data)
    other = tmp_path / "hardlink"
    os.link(saved, other)
    refused(run(store, "check", directory, "--present-only"), "without links")
    other.unlink()
    alias = directory / "Archive.copy"
    saved.rename(alias)
    refused(run(store, "take", "archive", directory), "conflicts")
    refused(run(store, "check", directory, "--present-only"), "unlisted")
    alias.unlink()
    (directory / ".staging").rmdir()
    (directory / ".staging").touch()
    refused(run(store, "check", directory, "--present-only"), "expected a directory")
    assert server.requests == ["/archive"]


def test_private_copy_cannot_be_nested_under_a_public_marker(store, server):
    manifest, directory = store
    manifest.write_text(entry(server.url, redistributable=False), encoding="utf-8")
    (directory / ".private").touch()
    (directory.parent / ".public").touch()
    refused(run(store, "take", "archive", directory), "inside a public directory")
    assert not server.requests


@pytest.mark.parametrize(
    "url",
    ["http://example.invalid/anything", "https://name@example.invalid/file", "file:///missing"],
)
def test_source_url_policy(store, server, url):
    manifest, directory = store
    manifest.write_text(entry(url), encoding="utf-8")
    refused(run(store, "take", "archive", directory), "must use HTTPS")
    assert not server.requests


def test_redirect_policy_and_retry_after_dates(store, server):
    import runpy
    from unittest.mock import patch

    _, directory = store
    server.routes["/archive"] = (302, {"Location": "http://example.invalid"}, b"")
    refused(run(store, "take", "archive", directory), "must use HTTPS")
    server.routes["/archive"] = (302, {"Location": server.url.replace("/archive", "/asset")}, b"")
    server.replies.extend(
        [
            (429, "Thu, 01 Jan 2026 00:00:11 GMT", b""),
            (503, "100", b""),
            (502, "0002", b""),
        ]
    )
    args = cli_args(store, "take", "archive", directory)
    with (
        patch.object(sys, "argv", args),
        patch("time.sleep") as sleep,
        patch("time.time", return_value=NOW.timestamp()),
        pytest.raises(SystemExit) as result,
    ):
        runpy.run_path(str(SCRIPT), run_name="__main__")
    assert result.value.code == 0
    assert [call.args[0] for call in sleep.call_args_list] == [11, 60, 2]
    assert server.requests == ["/archive"] + ["/archive", "/asset"] * 4


def test_pypi_metadata_can_only_select_a_wheel_by_hash(store, server):
    manifest, directory = store
    index = server.url.replace("/archive", "/index")
    manifest.write_text(entry(index, kind="pypi-wheel"), encoding="utf-8")
    row = {"packagetype": "bdist_wheel", "digests": {"sha256": SUM}, "url": server.url}
    wrong = {**row, "digests": {"sha256": "0" * 64}, "url": server.url + "-wrong"}
    server.routes["/index"] = (200, {}, json.dumps({"urls": [wrong]}).encode())
    refused(run(store, "take", "archive", directory), "no unique wheel")
    server.routes["/index"] = (200, {}, json.dumps({"urls": [row, wrong]}).encode())
    passed(run(store, "take", "archive", directory))
    passed(run(store, "check", directory, "--present-only"))
    assert server.requests == ["/index", "/index", "/archive"]


def oci_content(server, *, auth=False):
    """Serve a real OCI index, manifest and layer with a digest over each raw byte string."""

    def blob(body, endpoint, media_type):
        digest = hashlib.sha256(body).hexdigest()
        server.routes[f"/v2/example/{endpoint}/sha256:{digest}"] = (200, {}, body)
        return {"mediaType": media_type, "digest": f"sha256:{digest}", "size": len(body)}

    config = blob(b"{}", "blobs", "application/vnd.oci.image.config.v1+json")
    layer = blob(BODY, "blobs", "application/vnd.oci.image.layer.v1.tar")
    child = {"schemaVersion": 2, "config": config, "layers": [layer, layer]}
    manifest = blob(
        json.dumps(child).encode(), "manifests", "application/vnd.oci.image.manifest.v1+json"
    )
    index = {"schemaVersion": 2, "manifests": [manifest]}
    root = blob(json.dumps(index).encode(), "manifests", "application/vnd.oci.image.index.v1+json")
    if auth:
        url = server.url.replace("/archive", "/token")
        path = f"/v2/example/manifests/{root['digest']}"
        server.challenges[path] = f'Bearer realm="{url}",service="example"'
        server.routes["/token?service=example"] = (200, {}, b'{"token":"fixture"}')
    return root["digest"].split(":")[1], layer["digest"]


def test_oci_index_and_every_blob_are_proved_offline(store, server):
    manifest, directory = store
    root, layer = oci_content(server, auth=True)
    url = server.url.replace("/archive", "/v2/example")
    manifest.write_text(entry(url, sha256=root, kind="oci"), encoding="utf-8")
    passed(run(store, "take", "archive", directory))
    assert len(server.requests) == 6
    passed(run(store, "check", directory, "--present-only"))
    assert len(server.requests) == 6
    copy = directory / "archive.copy"
    head, _, payload = copy.read_bytes().partition(b"\n")
    with tarfile.open(fileobj=io.BytesIO(payload[:-64])) as archive:
        assert set(archive.getnames()) >= {"oci-layout", "index.json"}
    copy.write_bytes(envelope(head, payload[:-64].replace(BODY, b"x" * len(BODY))))
    refused(run(store, "check", directory, "--present-only"), "OCI sum differs")
    server.routes[f"/v2/example/blobs/{layer}"] = (200, {}, b"wrong")
    refused(run(store, "take", "archive", directory), "OCI sum differs")


def test_cli_refuses_repeated_manifest(store, server):
    manifest, _ = store
    result = run(store, "--manifest", manifest, "list")
    assert result.returncode == 2
    assert "supplied once" in result.stderr
    assert not server.requests


def test_cargo_inventory_checks_lock_path_and_conflicting_pins(store, server):
    manifest, directory = store
    root = manifest.parent
    config_dir = root / ".github"
    config_dir.mkdir()
    manifest = config_dir / "outside.toml"
    record = """
[[cargo_lock]]
path = "Cargo.lock"
licence = "Per crate"
max_age_days = 30
pieces = ["F29"]
"""
    text = entry(server.url) + record
    manifest.write_text(text.replace("Cargo.lock", "../Cargo.lock"), encoding="utf-8")
    store = manifest, directory
    refused(run(store, "list"), "invalid Cargo lock path")
    lock_text = f"""
[[package]]
name = "sample"
version = "1.2.3"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{SUM}"
"""
    (root / "Cargo.lock").write_text(lock_text, encoding="utf-8")
    manifest.write_text(text, encoding="utf-8")
    result = run(store, "list")
    passed(result)
    crate = json.loads(result.stdout)[1]
    assert crate["sha256"] == SUM and crate["name"] == "crate-sample-1-2-3"
    assert crate["pin"] == "Cargo.lock"
    assert crate["redistributable"] is False
    (root / "Other.lock").write_text(lock_text.replace(SUM, "0" * 64), encoding="utf-8")
    manifest.write_text(text + record.replace("Cargo.lock", "Other.lock"), encoding="utf-8")
    refused(run(store, "list"), "conflicting Cargo pins")
    (root / "Cargo.lock").write_text(lock_text.replace("sample", "../sample"), encoding="utf-8")
    refused(run(store, "list"), "invalid Cargo package name")
    assert not server.requests


def test_oci_manifest_auth_and_format_refusals(store, server):
    manifest, directory = store
    url = server.url.replace("/archive", "/v2/example")
    for body, reason in (
        (b"[]", "expected a JSON object"),
        (b'{"schemaVersion":1}', "schema version 2"),
        (b'{"schemaVersion":2,"manifests":[{"digest":"wrong"}]}', "invalid OCI content digest"),
    ):
        digest = hashlib.sha256(body).hexdigest()
        manifest.write_text(entry(url, sha256=digest, kind="oci"), encoding="utf-8")
        path = f"/v2/example/manifests/sha256:{digest}"
        server.routes[path] = (401, {"WWW-Authenticate": "Basic"}, b"")
        refused(run(store, "take", "archive", directory), "unsupported OCI registry authentication")
        server.routes[path] = (200, {}, body)
        refused(run(store, "take", "archive", directory), reason)
    assert not list(directory.glob("*.copy"))


def test_check_requires_every_named_copy(store, server):
    manifest, directory = store
    manifest.write_text(entry(server.url, "a") + entry(server.url, "b"))
    passed(run(store, "take", "a", directory))
    refused(run(store, "check", directory), "--present-only")
    result = run(store, "check", directory, "--present-only")
    passed(result)
    assert "only present copies" in result.stdout.lower()
    passed(run(store, "check", directory, "a"))
    refused(run(store, "check", directory, "a", "--present-only"), "--present-only")
    for folder, missing in (
        (directory, ["b", "unknown"]),
        (directory / "absent", ["a", "b", "unknown"]),
    ):
        result = run(store, "check", folder, "a", "b", "unknown")
        assert result.returncode == 1
        assert [line.split(": ")[:2] for line in result.stderr.splitlines()] == [
            ["own copy missing, old or damaged", name] for name in missing
        ]
    assert server.requests == ["/archive"]


def test_refusals_use_release_cause(store, server):
    _, directory = store
    passed(run(store, "take", "archive", directory))
    prefix = "own copy missing, old or damaged: archive"
    server.replies.append((404, None, b"missing"))
    response = run(store, "take", "archive", directory)
    refused(response, "404")
    assert response.stderr.startswith(prefix + ":")
    (directory / "archive.copy").write_bytes(b"damaged")
    for selection in (["archive"], ["--present-only"]):
        response = run(store, "check", directory, *selection)
        refused(response, "invalid copy record")
        assert response.stderr.startswith(prefix + ":")


def test_other_pinned_release_downloads_are_listed():
    listed = listed_copies()
    files = {row["source"]: row for row in listed if row["kind"] == "file"}
    pins = ROOT / "ragon-rs/desk-env/pins"
    for runtime in ("node", "cpython"):
        data = json.loads((pins / f"{runtime}.json").read_text())
        for archive in data["archives"].values():
            assert files[archive["url"]]["sha256"] == archive["sha256"]
    wheels = {
        (row["source"], row["platform"], row["sha256"])
        for row in listed
        if row["kind"] == "pypi-wheel"
    }
    for lock in pins.glob("python-*.txt"):
        platform = lock.stem.removeprefix("python-")
        for line in lock.read_text().splitlines():
            if line and not line.startswith("#"):
                package, version, digest = re.fullmatch(
                    r"(\S+)==(\S+) --hash=sha256:([a-f0-9]{64}) # license: .+", line
                ).groups()
                assert (
                    f"https://pypi.org/pypi/{package}/{version}/json",
                    platform,
                    digest,
                ) in wheels
    for path, pattern in (
        (
            ".github/workflows/windows.yml",
            r'Invoke-WebRequest -Uri "(https://[^"]+/nsis-bundle-[^"]+)"',
        ),
        (".github/workflows/unrun-tests.yml", r"VSCODE_URL: (https://\S+)"),
        ("ide/jetbrains/signer.lock", r"SIGNER_URL=(https://\S+)"),
    ):
        text = (ROOT / path).read_text()
        match = re.search(pattern, text)
        assert files[match[1]]["sha256"] == re.search(r"[a-f0-9]{64}", text[match.end() :])[0]
