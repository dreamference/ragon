"""The Admin Storage page in a real browser: real `ragon web serve`, real files on the node.

Tracker #758. The page shows the size of known files per kind, and each clean-up, confirmed in its
dialog, removes exactly the cleanable files and the page shows the new figure. Nothing is a
stand-in: the built `ragon` serves the page and runs `storage.usage` and `storage.clean` against a
temporary HOME, and the accounts service is the real one. Gated like
tests/test_accounts_page_browser.py; "Remove unused images" is not pressed here (it would prune the
machine's real container images; ragon-rs/web/src/admin/native_runner.rs tests it).
"""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    pytestmark,
    stack,
)

DRIVER = Path(__file__).with_name("admin_storage_driver.js")
MB = 1_000_000


def _service_manager(tmp_path: Path, program: str, monkeypatch) -> None:
    """A `systemctl` that runs an Admin job itself.

    A Linux job is a `systemd --user` unit, and the real user manager neither reads a temporary HOME
    nor may be touched by a test.
    """
    bin_dir = tmp_path / "service-manager"
    bin_dir.mkdir()
    shim = bin_dir / "systemctl"
    shim.write_text(
        "#!/bin/sh\n"
        'case "$2" in\n'
        f'start) id=${{4#*@}}; exec "{program}" admin-exec --job "${{id%.service}}" ;;\n'
        "is-active|show) echo inactive ;;\n"
        "esac\n"
    )
    shim.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")


@pytest.fixture
def runner(request, monkeypatch) -> str:
    """Which program the web server runs Admin actions with, set before it starts.

    `ragon-admin` is a Linux install; Windows and macOS nodes carry no Python `ragon-admin` and run
    `ragon admin-exec`, the launcher's own runner.
    """
    if request.param == "ragon-admin" and sys.platform != "linux":
        pytest.skip("ragon-admin runs long Admin actions as systemd jobs: Linux only")
    program = (
        RAGON if request.param == "native" else str(Path(sys.executable).with_name("ragon-admin"))
    )
    assert Path(program).is_file(), f"no {request.param} Admin runner at {program!r}"
    monkeypatch.setenv("RAGON_ADMIN_BIN", program)
    if request.param == "ragon-admin":
        _service_manager(request.getfixturevalue("tmp_path"), program, monkeypatch)
    return request.param


@pytest.mark.parametrize("runner", ["ragon-admin", "native"], indirect=True)
def test_storage_page_shows_usage_and_cleans_only_the_cleanable_files(runner, stack) -> None:  # noqa: F811
    home = stack["store"].path.parent / "home"
    (home / ".config" / "dreamference").mkdir(parents=True)
    config = home / ".config" / "dreamference"
    (config / "node-id").write_text("00000000-0000-4000-8000-000000000001\n")
    (config / "node-advertise.json").write_text(json.dumps({"name": "box", "auth": "primary"}))
    logs = home / ".local" / "state" / "dreamference" / "logs"
    cache = home / ".cache" / "dreamference"
    cleanable = {cache / "tmp" / "part.bin": 3, logs / "app.log.1": 4, logs / "old.log.gz": 2}
    kept = {
        cache / "keep.bin": 2,
        logs / "app.log": 1,
        home / ".cache" / "huggingface" / "weights.bin": 9,
        home / ".local" / "share" / "dreamference" / "index" / "code.db": 6,
        home / ".ragon" / "sessions" / "turn.jsonl": 7,
    }
    for path, megabytes in (cleanable | kept).items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"x" * (megabytes * MB))

    env = dict(
        os.environ,
        BASE=stack["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run([NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=180)
    assert done.returncode == 0, done.stderr[-1500:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    assert "error" not in seen, seen

    def shown(reading):
        return {kind: reading[kind] for kind in ("Models", "Caches", "Logs", "Indexes", "Sessions")}

    before = {
        "Models": "9.0 MB",
        "Caches": "5.0 MB",
        "Logs": "7.0 MB",
        "Indexes": "6.0 MB",
        "Sessions": "7.0 MB",
    }
    assert shown(seen["before"]) == before
    assert shown(seen["afterCaches"]) == before | {"Caches": "2.0 MB"}
    assert shown(seen["afterLogs"]) == before | {"Caches": "2.0 MB", "Logs": "1.0 MB"}
    assert [path for path in cleanable if path.exists()] == []
    assert [path for path in kept if not path.exists()] == []
