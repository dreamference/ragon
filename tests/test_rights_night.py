"""Exercise the protected workflow's commands with both services on loopback."""

import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import pytest
import yaml

from test_rights_image import CANARY, MEDIA, PACKAGES, ROOT, ROWS, TAG, Handler, registry  # noqa: F401

NIGHT = ROOT / "scripts/rights_night.py"
WORKFLOWS = ROOT / ".github/workflows"
STATES = {"in_progress", "queued", "waiting", "pending", "requested"}
MANIFEST = "application/vnd.oci.image.manifest.v1+json"


@pytest.fixture
def night(registry, tmp_path, monkeypatch):  # noqa: F811
    start, _, tags, _, puts, faults, reached, resume, dest, pin, _ = registry
    wrapper = tmp_path / "loopback.py"
    source = wrapper.read_text().replace(
        'assert self.host == "ghcr.io"',
        'assert self.host in {"api.github.com", "ghcr.io"}',
    ).replace('os.environ["FIXTURE_PORT"]', 'os.environ[self.host]')
    wrapper.write_text(source)
    template = json.loads(pin.read_bytes())
    template["model"]["engines"]["ragon"]["image_media_types"] = {
        "gb10": MEDIA, "strix-halo-linux": MANIFEST
    }
    pin.write_text(json.dumps(template))
    # The shared registry fixture normally serves both images as OCI indices.
    reply = Handler.reply
    def reply_by_platform(self, status, raw, media=MEDIA, **headers):
        if "/ragon-serve-hip/manifests/" in self.path and media == MEDIA:
            media = MANIFEST
        return reply(self, status, raw, media, **headers)
    monkeypatch.setattr(Handler, "reply", reply_by_platform)
    monkeypatch.setattr(Handler, "handle_manifest", _platform_handler(Handler.handle_manifest))
    # Discover the fixture port without sending another request.
    port = start.__closure__
    registry_port = next(c.cell_contents.server_port for c in port
                         if isinstance(c.cell_contents, ThreadingHTTPServer))
    calls = []
    state = {"active": False, "page": False, "fail": False}
    class Api(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            assert self.headers["Authorization"] == "Bearer " + CANARY
            url = urlsplit(self.path)
            query = parse_qs(url.query)
            page = int(query.get("page", ["1"])[0])
            calls.append((url.path.split("/")[-2], query["status"][0], page))
            self.send_response(503 if state["fail"] or page == 2 else 200)
            active = state["active"]
            if state["page"] and page == 1:
                self.send_header("Link", '<https://api.github.com' + self.path + '>; rel="next"')
            self.end_headers()
            self.wfile.write(json.dumps({"total_count": int(active), "workflow_runs":
                                         [{"id": 2}] if active else []}).encode())

    from socket import INADDR_LOOPBACK, inet_ntoa
    with ThreadingHTTPServer((inet_ntoa(INADDR_LOOPBACK.to_bytes(4, "big")), 0), Api) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        def run(mode="run", *, line="release/one", folder=dest, wait=True, **extra):
            env = dict(os.environ, GITHUB_REPOSITORY="dreamference/ragon", GITHUB_REF="refs/heads/"+line,
                       GITHUB_SHA="b"*40, GITHUB_RUN_ID="12", GITHUB_RUN_ATTEMPT="1",
                       GITHUB_ACTOR="fixture", GITHUB_TOKEN=CANARY, **extra)
            env.update({"api.github.com": str(server.server_port), "ghcr.io": str(registry_port)})
            args = [sys.executable, str(wrapper), str(NIGHT), mode, "--pin", str(pin),
                    "--receipt", str(folder/"night.json")]
            proc = subprocess.Popen(["bash", "-xc", 'set +x; exec "$@"', "fixture", *args],
                                    env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if not wait:
                return proc
            out, err = proc.communicate(timeout=20)
            raw = (folder/"night.json").read_bytes() if (folder/"night.json").exists() else b"null"
            assert CANARY.encode() not in out + err + raw
            return proc.returncode, out.decode(), json.loads(raw)
        try:
            yield run, state, calls, puts, tags, faults, reached, resume, pin, dest
        finally:
            resume.set()
            server.shutdown()
            thread.join()


def _platform_handler(original):
    def handle(self):
        if self.command == "PUT" and "/ragon-serve-hip/" in self.path:
            assert self.headers["Content-Type"] == MANIFEST
            self.headers.replace_header("Content-Type", MEDIA)
        return original(self)
    return handle


def test_try_defers_to_real_release_without_deadlock(night):
    run, state, calls, puts, *_ = night
    assert run("check")[0] == 0
    assert {s for _, s, _ in calls} == STATES
    for subject in ("active", "page", "fail"):
        state[subject] = True
        for mode in ("check", "run"):
            status, _, receipt = run(mode)
            assert status and {r["cause"] for r in receipt["rows"]} == {"deferred"}
        state[subject] = False
    assert any(page == 2 for _, _, page in calls)
    assert not puts


def test_release_starting_between_check_and_put_is_unharmed(night):
    run, state, _, puts, tags, faults, reached, resume, *_ = night
    original = {pkg: dict(values) for pkg, values in tags.items()}
    faults[PACKAGES[0], "PUT", TAG] = "pause"
    proc = run(wait=False)
    try:
        assert reached.wait(5)
        state["active"] = True
    finally:
        resume.set()
    proc.communicate(timeout=10)
    assert proc.returncode and tags == original and len(puts) == 1


def test_night_reports_each_denial_before_any_release(night):
    run, _, _, _, _, faults, *_ = night
    for pkg in PACKAGES:
        faults[pkg, "PUT", TAG] = (403, "DENIED")
        status, out, record = run()
        assert status and out.count("writable") == out.count("denied") == 1
        assert pkg + "/settings" in out
        assert {r["outcome"] for r in record["rows"]} == {"green", "red"}
        faults.clear()
    assert run(FIXTURE_ERROR="tls")[0] != 0


def test_receipt_binding_and_independent_lines(night, tmp_path):
    run, _, _, puts, tags, _, _, _, pin, dest = night
    other = tmp_path / "other"
    other.mkdir()
    proc = run(folder=other, line="release/two", wait=False)
    assert run()[0] == 0
    proc.communicate(timeout=10)
    assert proc.returncode == 0 and len(puts) == 4 and all(list(t) == [TAG] for t in tags.values())
    assert run("verify")[0] == 0 and run("verify", line="release/two")[0] != 0
    path = dest / "night.json"
    original = path.read_bytes()
    for change in ({"time": "2999-01-01T00:00:00+00:00"}, {"rows": []}):
        path.write_text(json.dumps(dict(json.loads(original), **change)))
        assert run("verify")[0] != 0
    path.write_bytes(original)
    pin.write_bytes(pin.read_bytes() + b" ")
    assert run("verify")[0] != 0


def test_workflow_question_covers_all_publish_callers(monkeypatch):
    flow = yaml.safe_load((WORKFLOWS/"release-rights.yml").read_text())
    assert (flow.get("on") or flow.get(True)) == {"workflow_dispatch": None}
    check, write = (flow["jobs"][k] for k in ("check", "try"))
    assert write["needs"] == "check" and write["environment"] == "release"
    assert write["concurrency"] == {"group": "release-rights-try-${{ github.ref }}",
                                    "cancel-in-progress": False}
    assert write["permissions"] == dict(check["permissions"], packages="write")
    assert set(check["permissions"].values()) == {"read"}
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    from rights_night import RELEASE_WORKFLOWS
    paths = list(WORKFLOWS.glob("*.yml"))
    needed = {"release.yml", "release-promote.yml", "resign-sources.yml"}
    while True:
        callers = {p.name for p in paths if any(j.get("uses","").split("/")[-1] in needed
                   for j in yaml.safe_load(p.read_text())["jobs"].values())}
        if callers <= needed:
            break
        needed |= callers
    assert set(RELEASE_WORKFLOWS) == needed


def test_http_session_never_creates_keylog(registry, tmp_path):  # noqa: F811
    start, finish, *_ = registry
    keylog = tmp_path / "session-keys"
    finish(start(SSLKEYLOGFILE=str(keylog)))
    assert not keylog.exists()


@pytest.mark.parametrize("value", ["[" * 1500 + "0" + "]" * 1500, "9" * 5000])
def test_inventory_parser_bounds_have_closed_errors(tmp_path, value):
    path = tmp_path / "inventory.toml"
    path.write_text("version = " + value)
    result = subprocess.run([sys.executable, ROOT/"scripts/rights_manifest.py", path],
                            capture_output=True)
    assert result.returncode == 2 and result.stderr == b"invalid TOML syntax\n"


def test_tag_lookup_accepts_alternative_manifest_types(registry, monkeypatch):  # noqa: F811
    start, finish, _, _, puts, *_ = registry
    original = Handler.handle_manifest

    def moved(self):
        if self.path.endswith("/" + TAG):
            if MANIFEST not in self.headers["Accept"]:
                return self.reply(404, b"")
            return self.reply(200, b"other bytes", MANIFEST)
        return original(self)

    monkeypatch.setattr(Handler, "handle_manifest", moved)
    assert finish(start(), expected="red")["cause"] == "digest-mismatch"
    assert not puts


def test_unwritable_receipt_refuses_before_registry_access(registry, tmp_path):  # noqa: F811
    start, _, _, _, puts, *_ = registry
    folder = tmp_path / "invalid-destination"
    folder.mkdir()
    (folder / (ROWS[0] + ".json")).mkdir()
    proc = start(0, "--receipts", str(folder))
    _, err = proc.communicate(timeout=5)
    assert proc.returncode == 2 and err == b"receipt unavailable\n" and not puts
