"""What the sandbox of the built `ragon` refuses: real commands under `ragon sandbox`.

The binary under test is `RAGON_BIN`, else the installed one, with a throwaway HOME and CODEX_HOME.
The folders live under /var/tmp, because the workspace-write sandbox lets commands write to /tmp.
With `RAGON_RELEASE_GATE=1` a missing binary fails the run instead of skipping it.
"""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
SECRET = "sandbox-test-secret"
WORKSPACE_WRITE = ("-c", 'sandbox_mode="workspace-write"')

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(sys.platform != "linux", reason="the Linux sandbox"),
    pytest.mark.skipif(not GATE and not Path(RAGON).is_file(), reason=f"no ragon at {RAGON}"),
]


@pytest.fixture
def box():
    """A workspace with a `.git` folder, and a folder outside it holding a secret."""
    root = Path(tempfile.mkdtemp(prefix="ragon-sandbox-test.", dir="/var/tmp"))
    for name in ("home", "codex", "workspace/.git", "outside"):
        (root / name).mkdir(parents=True)
    (root / "outside" / "secret").write_text(SECRET)
    yield root
    shutil.rmtree(root, ignore_errors=True)


def sandbox(box: Path, script: str, *config: str) -> subprocess.CompletedProcess:
    """`sh -c script` in the workspace, under `ragon sandbox`."""
    env = {"PATH": "/usr/bin:/bin", "HOME": str(box / "home"), "CODEX_HOME": str(box / "codex")}
    return subprocess.run(
        [RAGON, "sandbox", *config, "--", "sh", "-c", script],
        cwd=box / "workspace",
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def test_workspace_write_writes_inside_the_workspace_only(box):
    inside = sandbox(box, "echo ok > made", *WORKSPACE_WRITE)
    assert inside.returncode == 0, inside.stderr  # the control: the sandbox does run commands
    assert (box / "workspace" / "made").read_text() == "ok\n"

    outside = sandbox(box, "echo no > ../outside/made", *WORKSPACE_WRITE)
    assert outside.returncode != 0
    assert not (box / "outside" / "made").exists()


def test_workspace_write_keeps_git_metadata_read_only(box):
    done = sandbox(box, "echo no > .git/hook", *WORKSPACE_WRITE)
    assert done.returncode != 0
    assert not (box / "workspace" / ".git" / "hook").exists()


def test_a_denied_path_cannot_be_read(box):
    (box / "codex" / "config.toml").write_text(
        'default_permissions = "guarded"\n'
        "[permissions.guarded.filesystem]\n"
        '":root" = "read"\n'
        '":workspace_roots" = "write"\n'
        f'"{box / "outside"}" = "deny"\n'
    )
    control = sandbox(box, "cat /etc/passwd > copy")
    assert control.returncode == 0, control.stderr

    done = sandbox(box, "cat ../outside/secret")
    assert done.returncode != 0
    assert SECRET not in done.stdout + done.stderr
