"""Recorded engine responses, exercised through the unchanged node search service."""

import json
import os
import re
import selectors
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest
import sidecar_conformance as sc
import yaml

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "search_standin.py"


# What the stock image sets for every program in it (`docker image inspect`, `Config.Env`).
IMAGE_CERTIFICATES = {
    "SSL_CERT_DIR": "/etc/ssl/certs",
    "SSL_CERT_FILE": "/etc/ssl/certs/ca-certificates.crt",
}
ADDRESS = re.compile(r"\b\d+\.\d+\.\d+\.\d+\b")
NAME = re.compile(r"\b(?:[a-z0-9-]+\.)+[a-z][a-z0-9-]*\b", re.IGNORECASE)
# The dotted names of a start that are no hosts: the service's modules and its files.
NO_HOST = re.compile(r"searx\..*|.*\.(?:crt|d|pem|py|toml|yml)")


def foreign_hosts(log):
    """Every host a node's log names besides the loopback; an unknown dotted name counts as one."""
    names = {name for name in NAME.findall(log) if not NO_HOST.fullmatch(name)}
    return sorted(names | set(ADDRESS.findall(log)) - {sc.LOOPBACK})


def test_the_log_check_names_every_outside_host():
    start = (
        "SearXNG 2026.12.25-9d6818d9a\nRunning hooks in /etc/ca-certificates/update.d...\n"
        "[INFO] Listening at: http://[::]:8080\nasked https://127.0.0.1:18889/news\n"
        "WARNING:searx.botdetection.config: missing config file: /etc/searxng/limiter.toml\n"
    )
    assert foreign_hosts(start) == []
    outside = "fetching https://cdn.example.invalid/rules.json: no host rules.example, 192.0.2.7\n"
    assert {"cdn.example.invalid", "rules.example", "192.0.2.7"} <= set(
        foreign_hosts(start + outside)
    )


def read(base, path):
    with urllib.request.urlopen(base + path, timeout=5) as response:
        return json.load(response)


@pytest.mark.parametrize("module", ["test_search_standin.py", "test_real_services.py"])
def test_these_tests_need_no_localhost_name(module):
    """A network namespace may have no such name: bind and ask the address."""
    name = "local" + "host"
    source = (ROOT / "tests" / module).read_text()
    assert not re.findall(rf"[\"/]{name}\b", source)


def test_each_recorded_search_is_answered_without_the_outside(tmp_path):
    settings = tmp_path / "settings.yml"
    completed = subprocess.run(
        [sys.executable, str(SCRIPT), "settings", "--output", str(settings)],
        capture_output=True,
        timeout=10,
    )
    assert completed.returncode == 0 and settings.is_file(), (
        "the recorded engines need their own settings"
    )
    from scripts import search_standin as recorded

    with recorded.serve(port=0) as address:
        for route, query in [
            ("/api/v1/search/?s=", "conformance"),
            ("/api/v1/search/?s=", "ragon"),
            ("/api/v1/search/?s=", "lisbon"),
            ("/news?q=", "lisbon"),
            ("/api/v2/search?type=hashtags&q=", "lisbon"),
            ("/search/score/all?qs=thumbs&p=0&q=", "lisbon"),
            ("/search/score/all?qs=thumbs&p=0&q=", "a+red+bicycle"),
        ]:
            with urllib.request.urlopen(address + route + query, timeout=5) as response:
                assert response.status == 200 and response.read()

        with pytest.raises(urllib.error.HTTPError) as refused:
            read(address, "/api/v1/search/?s=unrecorded")
        with refused.value as error:
            assert error.code == 404
            assert b"unrecorded" in error.read()
        for case in sc.load()["sidecars"]["search"]["cases"]:
            sc.require_recorded_search("search", case)
        images = sc.load()["sidecars"]["image"]["cases"][1]
        sc.require_recorded_search("image", images)
        changed = dict(images, name="unrecorded", body={"queries": ["unrecorded"], "count": 2})
        with pytest.raises(AssertionError, match="unrecorded"):
            sc.require_recorded_search("image", changed)


def wait_for_port(port):
    """The worker says that it started a moment before its port takes a connection."""
    deadline = time.monotonic() + 10
    while True:
        try:
            socket.create_connection((sc.LOOPBACK, port), timeout=1).close()
            return
        except ConnectionRefusedError:
            assert time.monotonic() < deadline, "the node never listened"
            time.sleep(0.05)


@pytest.fixture
def started(tmp_path, monkeypatch):
    """Start a program through the stand-in's `node` command; its environment and its settings."""
    from scripts import search_standin as recorded

    def start():
        settings, seen = tmp_path / "settings.yml", tmp_path / "environment.json"
        program = "import json, os, sys; json.dump(dict(os.environ), open(sys.argv[1], 'w'))"
        node = ["node", "--settings", str(settings), "--engine-port", "0", "--"]
        child = [sys.executable, "-c", program, str(seen)]
        monkeypatch.setattr(sys, "argv", [str(SCRIPT), *node, *child])
        assert recorded.main() == 0
        return json.loads(seen.read_text()), yaml.safe_load(settings.read_text())

    return start


@pytest.mark.parametrize("names", [(), ("SSL_CERT_FILE",), tuple(IMAGE_CERTIFICATES)])
def test_the_certificate_files_of_the_image_do_not_reach_the_node(started, monkeypatch, names):
    for name in IMAGE_CERTIFICATES:
        monkeypatch.delenv(name, raising=False)
    for name in names:
        monkeypatch.setenv(name, IMAGE_CERTIFICATES[name])
    monkeypatch.setenv("UNRELATED_SETTING", "kept")
    environment, settings = started()
    assert not set(IMAGE_CERTIFICATES) & set(environment), (
        "they override outgoing.verify, so the node refuses its own engines"
    )
    assert environment["UNRELATED_SETTING"] == "kept"
    assert environment["SEARXNG_SETTINGS_PATH"].endswith("settings.yml")
    assert settings["outgoing"]["verify"].endswith("loopback.pem")


def wait_for_worker(pipe):
    with selectors.DefaultSelector() as ready:
        ready.register(pipe, selectors.EVENT_READ)
        log = b""
        while b"Started worker-" not in log:
            assert ready.select(10), log.decode(errors="replace")
            chunk = os.read(pipe.fileno(), 4096)
            assert chunk, log.decode(errors="replace")
            log += chunk
    return log


def test_the_node_loads_no_plugin_that_fetches_at_its_start(started):
    _, settings = started()
    # SearXNG starts every plugin that is listed, whatever its `active` says. Without a list of
    # ours it takes the stock one, and that has the tracker rules from three outside hosts.
    listed = settings.get("plugins", {"searx.plugins.tracker_url_remover.SXNGPlugin": {}})
    assert not [name for name in listed if "tracker_url_remover" in name or "tor_check" in name]
    assert "searx.plugins.calculator.SXNGPlugin" in listed, "the other stock plugins stay"


@pytest.fixture
def searxng_node(tmp_path):
    """Use a local export of the stock image, in the test runner's network namespace."""
    rootfs = os.environ.get("RAGON_SEARCH_STANDIN_ROOTFS")
    if not rootfs:
        pytest.skip("set RAGON_SEARCH_STANDIN_ROOTFS to an exported stock SearXNG image")
    with socket.socket() as sock:
        sock.bind(("localhost", 0))
        port = sock.getsockname()[1]
    command = [
        "bwrap",
        "--ro-bind",
        rootfs,
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--ro-bind",
        str(ROOT),
        "/proof",
        "--bind",
        str(tmp_path),
        "/work",
        "--chdir",
        "/usr/local/searxng",
        "--die-with-parent",
        "--unshare-pid",
        "--setenv",
        "TMPDIR",
        "/work",
        "--setenv",
        "GRANIAN_HOST",
        sc.LOOPBACK,
        "--setenv",
        "GRANIAN_PORT",
        str(port),
        "--setenv",
        "PYTHONPATH",
        "/usr/local/searxng",
        *(part for name, value in IMAGE_CERTIFICATES.items() for part in ("--setenv", name, value)),
        "/usr/local/searxng/.venv/bin/python",
        "/proof/scripts/search_standin.py",
        "node",
        "--settings",
        "/work/settings.yml",
        "--engine-port",
        "0",
        "--",
        "/usr/local/searxng/.venv/bin/granian",
        "--interface",
        "wsgi",
        "searx.webapp:app",
    ]
    with subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, bufsize=0
    ) as node:
        try:
            assert node.stdout is not None
            os.set_blocking(node.stdout.fileno(), False)
            log = [wait_for_worker(node.stdout)]
            wait_for_port(port)

            def read_log():
                log.append(node.stdout.read() or b"")
                return b"".join(log).decode(errors="replace")

            yield f"http://{sc.LOOPBACK}:{port}", read_log
            sys.stderr.write(read_log())
        finally:
            node.terminate()
            node.wait(timeout=10)


@pytest.fixture
def searxng(searxng_node):
    return searxng_node[0]


def test_node_names_no_host_outside_the_machine(searxng_node):
    """Run without a network (`runs/7274-wave-a2.sh`): a request to the outside then fails loudly."""
    address, read_log = searxng_node
    for case in sc.load()["sidecars"]["search"]["cases"]:
        sc.request_full(address, case)
    log = read_log()
    assert "Started worker-" in log
    assert foreign_hosts(log) == []


def test_node_search_uses_the_recorded_engines(searxng):
    for case in sc.load()["sidecars"]["search"]["cases"]:
        status, body, headers = sc.recorded_search_request(searxng, "search", case, {})
        assert sc.case_errors(case, status, body, headers) == [], case["name"]
    body = read(searxng, "/search?q=unrecorded&format=json")
    assert not body["results"]
    assert body["unresponsive_engines"]


def test_release_machine_selects_the_standin_explicitly():
    script = (ROOT / ".github/scripts/release_check_machine.sh").read_text()
    assert "--recorded-search" in script and "search_standin.py" in script


@pytest.mark.parametrize("value", [None, "", "recroded"])
def test_a_live_node_requires_an_explicit_valid_search_setting(monkeypatch, value):
    if value is None:
        monkeypatch.delenv(sc.SEARCH_SETTING, raising=False)
    else:
        monkeypatch.setenv(sc.SEARCH_SETTING, value)
    with pytest.raises(AssertionError, match=sc.SEARCH_SETTING):
        sc.search_mode()


@pytest.mark.parametrize("value", ["0", "1", "recorded"])
def test_the_search_setting_preserves_explicit_legacy_modes(monkeypatch, value):
    monkeypatch.setenv(sc.SEARCH_SETTING, value)
    assert sc.search_mode() == value


def test_image_service_uses_the_node_recording(searxng, tmp_path):
    from dreamference.chat import image_search_service as image

    client = image.SearxngClient(searxng)
    candidates = client.search_images("a red bicycle")
    assert len(candidates) == 1
    assert candidates[0]["title"] == "Recorded bicycle image"
    store = image.ImageStore(str(tmp_path))
    file_id = store.persist(
        candidates[0]["image_url"], b"P6\n1 1\n255\n\xff\x00\x00", "Recorded bicycle image", None
    )

    class Handler(image._Handler):
        service = image.ImageSearchService(store, client, None, None)
        expected = "fixture-only"

    case = sc.load()["sidecars"]["image"]["cases"][1]
    with ThreadingHTTPServer((sc.LOOPBACK, 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            status, body, headers = sc.recorded_search_request(
                f"http://{sc.LOOPBACK}:{server.server_port}",
                "image",
                case,
                {image.AUTH_HEADER: Handler.expected},
            )
            assert sc.case_errors(case, status, body, headers) == []
            assert body["response"] == f"![Recorded bicycle image](/images/{file_id}.jpg)"
        finally:
            server.shutdown()
            thread.join()
