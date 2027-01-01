"""Admin `update.run` drives the real `ragon update` (tracker #98, a-install-13).

The older tests in test_admin_x14_3.py replace UPDATE_RUNNER and RELEASE_CHECK, so the action's
call to `ragon update` was never exercised. Here neither is replaced:

* test 1 uses a recording stand-in for the `ragon` program and proves the action starts
  `ragon update` (and fails if it stops), keeping the previous binary;
* test 2 runs the action against the real built `ragon` (a launcher built with the
  `standin-release` cargo feature, path in RAGON_STANDIN_BINARY) and a loopback signed release
  signed with a synthetic key; the dashboard shows the new version and the previous binary is kept.

Test 2 is skipped without the binary. Selected on purpose, a missing binary fails it:

    RAGON_STANDIN_REQUIRED=1 RAGON_STANDIN_BINARY=<ragon> pytest tests/test_admin_update_real_binary.py

The child processes get an environment the test makes: a PATH with only its own tools, no
credentials, and a dead proxy for everything but loopback. Every key is made in tmp_path.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_power_actions import UPDATE_STATUS_FILE, AdminUpdatePowerActions
from dreamference.node.node_identity import NodeIdentity

LOCAL_NODE = "11111111-1111-4111-8111-111111111111"
NEW_VERSION = "9.9.9"
# Nothing listens on the discard port: a request that is not to loopback fails there.
DEAD_PROXY = "http://127.0.0.1:9"
# Read by `ragon update` in a `standin-release` build only, so its name is in no other binary.
STANDIN_API_NAME = b"RAGON_STANDIN_RELEASE_API"
REPO = "test/ragon"
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
PROGRAMS = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch")

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins and ssh-keygen")


def _run(action: str) -> dict[str, Any]:
    return AdminRunner.run({"action": action, "inputs": {}}, platform="linux", airgapped=False)


@pytest.fixture
def update_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: LOCAL_NODE))
    monkeypatch.setattr(AdminLocalReads, "known_node_ids", staticmethod(lambda: [LOCAL_NODE]))
    for name in ("RELEASE_CHECK", "UPDATE_RUNNER", "SERVICE_RESTART", "POWER_CALL"):
        monkeypatch.setattr(AdminUpdatePowerActions, name, None)
    return home


class LoopbackRelease:
    """A stand-in for GitHub's release API on 127.0.0.1, serving one release."""

    def __init__(self, assets: dict[str, bytes], tag: str) -> None:
        self.assets = assets
        self.tag = tag
        self.requests: list[str] = []
        release = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args: Any) -> None:
                pass

            def do_GET(self) -> None:
                release.requests.append(self.path)
                if self.path.endswith("/releases/latest"):
                    self._send(200, release.document(self.server.server_address[1]).encode())
                elif "/releases/assets/" in self.path:
                    index = int(self.path.rsplit("/", 1)[1])
                    self._send(200, list(release.assets.values())[index])
                else:
                    self._send(404, b'{"message": "Not Found"}')

            def _send(self, code: int, body: bytes) -> None:
                self.send_response(code)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(
            target=lambda: self.server.serve_forever(poll_interval=0.02), daemon=True
        ).start()

    def document(self, port: int) -> str:
        base = f"http://127.0.0.1:{port}/repos/{REPO}/releases"
        return json.dumps(
            {
                "tag_name": self.tag,
                "draft": False,
                "assets": [
                    {"url": f"{base}/assets/{i}", "id": i, "name": name, "size": len(body)}
                    for i, (name, body) in enumerate(self.assets.items())
                ],
            }
        )

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def _signed_release_assets(work: Path) -> tuple[dict[str, bytes], Path]:
    """The release's files, SHA256SUMS signed by a synthetic key; returns them and the .pub path."""
    key = work / "release-key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "standin", "-f", str(key)],
        check=True,
    )
    assets: dict[str, bytes] = {}
    for target in TARGETS:
        sums: list[str] = []
        for name in PROGRAMS:
            body = gzip.compress(f"#!/bin/sh\necho 'ragon {NEW_VERSION}'\n".encode())
            assets[f"{name}-{target}.gz"] = body
            sums.append(f"{hashlib.sha256(body).hexdigest()}  {name}-{target}.gz")
        assets[f"ragon-{target}.sha256sums"] = ("\n".join(sums) + "\n").encode()
    listing = "".join(
        f"{hashlib.sha256(body).hexdigest()}  {name}\n" for name, body in sorted(assets.items())
    )
    sums_file = work / "SHA256SUMS"
    sums_file.write_text(listing)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", "ragon-release", str(sums_file)],
        check=True,
        capture_output=True,
    )
    assets["SHA256SUMS"] = sums_file.read_bytes()
    assets["SHA256SUMS.sig"] = Path(f"{sums_file}.sig").read_bytes()
    return assets, key.with_suffix(".pub")


@pytest.fixture
def release(tmp_path: Path) -> Iterator[tuple[LoopbackRelease, Path]]:
    work = tmp_path / "release-work"
    work.mkdir()
    assets, public = _signed_release_assets(work)
    server = LoopbackRelease(assets, f"v{NEW_VERSION}")
    yield server, public
    server.close()


def _isolate_environment(monkeypatch: pytest.MonkeyPatch, home: Path, tools: Path) -> None:
    """Leave the child processes only what the test gives them.

    No PATH-found `ragon-admin` or `gh`, no inherited token or proxy, and no route to anything but
    loopback.
    """
    tools.mkdir()
    for name in ("sh", "ssh-keygen"):
        found = shutil.which(name)
        assert found, f"{name} is needed"
        (tools / name).symlink_to(found)
    for name in list(os.environ):
        monkeypatch.delenv(name)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("PATH", str(tools))
    for name in ("http_proxy", "https_proxy", "all_proxy"):
        monkeypatch.setenv(name, DEAD_PROXY)
        monkeypatch.setenv(name.upper(), DEAD_PROXY)
    monkeypatch.setenv("NO_PROXY", "127.0.0.1")
    monkeypatch.setenv("no_proxy", "127.0.0.1")


def test_the_isolated_environment_reaches_no_installed_tool_and_no_credential(
    update_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("GH_TOKEN", "synthetic-token")
    _isolate_environment(monkeypatch, update_home, tmp_path / "tools")
    child = subprocess.run(
        ["sh", "-c", 'command -v ragon-admin gh; echo "token=${GH_TOKEN:-none} $https_proxy"'],
        capture_output=True,
        text=True,
        check=True,
    )
    assert child.stdout == f"token=none {DEAD_PROXY}\n"


def test_update_run_invokes_ragon_update_and_keeps_the_previous_binary(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    binary = update_home / "ragon"
    log = update_home / "calls.log"
    binary.write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  --version) echo 'ragon 0.9.10';;\n"
        f'  update) echo "update" >> "{log}"\n'
        f"    printf '#!/bin/sh\\necho \"ragon 0.9.11\"\\n' > \"$0\"; echo 'Updated.';;\n"
        "esac\n"
    )
    binary.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(binary))
    )

    assert _run("dashboard.summary")["fields"]["version"] == "0.9.10"

    result = _run("update.run")

    assert _run("dashboard.summary")["fields"]["version"] == "0.9.11"
    assert result["ok"] is True, result
    assert result["fields"]["previousVersion"] == "0.9.10"
    assert result["fields"]["version"] == "0.9.11"
    assert result["fields"]["changed"] is True
    assert log.read_text().splitlines() == ["update"]
    kept = update_home / ".ragon.rollback"
    assert "0.9.10" in kept.read_text()


def test_a_warning_of_a_successful_update_is_answered_and_kept(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """#6908: the desktop app stayed behind, so a later look at the update must still say so."""
    warning = (
        "⚠️  The desktop app could not be looked for, so it was not updated: quit Ragon, then run"
        " `ragon update` in a terminal on the machine itself"
    )
    binary = update_home / "ragon"
    binary.write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  --version) echo 'ragon 0.9.10';;\n"
        "  update) printf '#!/bin/sh\\necho \"ragon 0.9.11\"\\n' > \"$0\"\n"
        f"    cat <<'SAID'\n{warning}\nRagon 0.9.11 installed\nSAID\n"
        "    ;;\n"
        "esac\n"
    )
    binary.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(binary))
    )

    result = _run("update.run")

    assert result["ok"] is True, result
    assert warning in result["summary"]
    status = AdminUpdatePowerActions._read_state_json(UPDATE_STATUS_FILE)
    assert (status["ok"], status["state"], status["version"]) == (True, "ok", "0.9.11")
    assert warning in status["detail"]
    problems = _run("dashboard.summary")["fields"]["problems"]
    assert "update-failed" not in [problem["kind"] for problem in problems]


def test_update_run_against_the_real_built_ragon_and_a_loopback_signed_release(
    update_home: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    release: tuple[LoopbackRelease, Path],
) -> None:
    built = os.environ.get("RAGON_STANDIN_BINARY", "")
    if not built or not Path(built).is_file():
        missing = "RAGON_STANDIN_BINARY: a ragon built with the standin-release feature"
        if os.environ.get("RAGON_STANDIN_REQUIRED"):
            pytest.fail(missing)
        pytest.skip(missing)
    assert STANDIN_API_NAME in Path(built).read_bytes(), "built without standin-release"
    if platform.machine() not in ("x86_64", "aarch64", "arm64"):
        pytest.skip("the release stand-in carries x86_64 and aarch64 Linux targets")
    server, public = release
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    binary = bin_dir / "ragon"
    shutil.copy2(built, binary)
    binary.chmod(0o755)
    original = binary.read_bytes()
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(binary))
    )
    _isolate_environment(monkeypatch, update_home, tmp_path / "tools")
    monkeypatch.setenv("RAGON_RELEASE_REPO", REPO)
    monkeypatch.setenv("RAGON_STANDIN_RELEASE_API", server.url)
    monkeypatch.setenv("RAGON_STANDIN_RELEASE_KEYS", str(public))

    result = _run("update.run")

    assert result["ok"] is True, result
    assert _run("dashboard.summary")["fields"]["version"] == NEW_VERSION
    assert result["fields"]["version"] == NEW_VERSION
    assert result["fields"]["previousVersion"] != NEW_VERSION
    assert result["fields"]["changed"] is True
    assert any(path.endswith(f"/repos/{REPO}/releases/latest") for path in server.requests)
    kept = bin_dir / ".ragon.rollback"
    assert kept.read_bytes() == original
