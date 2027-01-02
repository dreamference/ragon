"""Recorded engine responses, exercised through the unchanged node search service."""

import json
import os
import selectors
import socket
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

import pytest

import sidecar_conformance as sc

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "search_standin.py"


def read(base, path):
    with urllib.request.urlopen(base + path, timeout=5) as response:
        return json.load(response)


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
            ("/search/?s=", "conformance"),
            ("/search/?s=", "ragon"),
            ("/search/?s=", "lisbon"),
            ("/news?q=", "lisbon"),
            ("/api/v2/search?type=hashtags&q=", "lisbon"),
            ("/search/score/all?qs=thumbs&p=0&q=", "lisbon"),
            ("/search/score/all?qs=thumbs&p=0&q=", "a+red+bicycle"),
        ]:
            with urllib.request.urlopen(address + route + query, timeout=5) as response:
                assert response.status == 200 and response.read()

        with pytest.raises(urllib.error.HTTPError) as refused:
            read(address, "/search/?s=unrecorded")
        with refused.value as error:
            assert error.code == 404
            assert b"unrecorded" in error.read()
        for case in sc.load()["sidecars"]["search"]["cases"]:
            sc.require_recorded_search("search", case)
        images = sc.load()["sidecars"]["image"]["cases"][1]
        sc.require_recorded_search("image", images)
        changed = dict(images, body={"queries": ["unrecorded"], "count": 2})
        with pytest.raises(AssertionError, match="unrecorded"):
            sc.require_recorded_search("image", changed)


@pytest.fixture
def searxng(tmp_path):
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
        "--setenv",
        "GRANIAN_HOST",
        "127.0.0.1",
        "--setenv",
        "GRANIAN_PORT",
        str(port),
        "--setenv",
        "PYTHONPATH",
        "/usr/local/searxng",
        "/usr/local/searxng/.venv/bin/python",
        "/proof/scripts/search_standin.py",
        "node",
        "--settings",
        "/work/settings.yml",
        "--engine-port",
        "18889",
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
            with selectors.DefaultSelector() as ready:
                ready.register(node.stdout, selectors.EVENT_READ)
                log = b""
                while b"Started worker-" not in log:
                    assert ready.select(10), log.decode(errors="replace")
                    chunk = os.read(node.stdout.fileno(), 4096)
                    assert chunk, log.decode(errors="replace")
                    log += chunk
            yield f"http://localhost:{port}"
        finally:
            node.terminate()
            node.wait(timeout=10)


def test_node_search_uses_the_recorded_engines(searxng):
    for case in sc.load()["sidecars"]["search"]["cases"]:
        status, body, headers = sc.recorded_search_request(searxng, "search", case, {})
        assert sc.case_errors(case, status, body, headers) == [], case["name"]
        if sc._reaches_engines(case):
            assert body["results"] and not body["unresponsive_engines"], (case["name"], body)
    body = read(searxng, "/search?q=unrecorded&format=json")
    assert not body["results"]
    assert body["unresponsive_engines"]


def test_release_machine_selects_the_standin_explicitly():
    script = (ROOT / ".github/scripts/release_check_machine.sh").read_text()
    assert "--recorded-search" in script and "search_standin.py" in script
