"""What the sandbox of the built `ragon` refuses, in real commands and scripted patches.

The commands run under `ragon sandbox`; the patches come from a `ragon exec` turn whose model is scripted.

The binary under test is `RAGON_BIN`, else the installed one, with a throwaway HOME and CODEX_HOME.
The folders live under /var/tmp, because the workspace-write sandbox lets commands write to /tmp.
With `RAGON_RELEASE_GATE=1` a missing binary fails the run instead of skipping it.
"""

import os
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest
from ragon_stand_in import RUN, StandInModel, ragon_home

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


def patch_turn(box: Path, patch: str, file_limit: int | None = None) -> tuple[Path, str]:
    """One `ragon exec` turn in workspace-write whose model applies `patch`.

    Args:
        box: The test's own folder.
        patch: The lines between the patch's begin and end marks.
        file_limit: The size no file may be written beyond, as on a full disk.

    Returns:
        The project folder, and what the model was told.
    """
    import resource  # POSIX only, and Windows collects this file too

    def limit_files() -> None:
        # Ignored, so the write that is too long fails instead of ending the program.
        signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
        resource.setrlimit(resource.RLIMIT_FSIZE, (file_limit, file_limit))

    config = 'sandbox_mode = "workspace-write"\napproval_policy = "never"\n'
    project, _, env = ragon_home(box, config)
    # The sandbox lets a command write its TMPDIR, so that folder must not hold `outside`.
    env["TMPDIR"] = str(box / "tmp")
    (box / "tmp").mkdir()
    command = f"apply_patch <<'PATCH'\n*** Begin Patch\n{patch}*** End Patch\nPATCH"
    with StandInModel() as model:
        env["DREAMFERENCE_VLLM_HOST"] = model.url
        done = subprocess.run(
            [RAGON, "exec", "--skip-git-repo-check", f"{RUN} {command}"],
            cwd=project,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
            restore_signals=file_limit is None,
            preexec_fn=limit_files if file_limit else None,
        )
        assert done.returncode == 0, done.stderr
        [told] = model.tool_outputs()
    return project, told


def test_a_patch_keeps_the_line_endings_of_a_crlf_file(box):
    target = box / "project" / "crlf.txt"
    target.parent.mkdir()
    target.write_bytes(b"one\r\ntwo\r\nthree\r\n")
    _, told = patch_turn(box, "*** Update File: crlf.txt\n@@\n one\n-two\n+2\n+2.5\n three\n")
    assert target.read_bytes() == b"one\r\n2\r\n2.5\r\nthree\r\n", told


def test_a_patch_that_moves_a_file_keeps_its_mode(box):
    source = box / "project" / "run.sh"
    source.parent.mkdir()
    source.write_bytes(b"#!/bin/sh\necho old\n")
    source.chmod(0o750)
    move = "*** Update File: run.sh\n*** Move to: bin/go.sh\n@@\n #!/bin/sh\n-echo old\n+echo new\n"
    project, told = patch_turn(box, move)
    moved = project / "bin" / "go.sh"
    assert moved.is_file(), told
    assert moved.read_bytes() == b"#!/bin/sh\necho new\n"
    assert moved.stat().st_mode & 0o777 == 0o750
    assert not source.exists()


def test_a_patch_whose_write_fails_leaves_the_file_as_it_was(box):
    limit = 16 * 1024 * 1024
    first, full = box / "project" / "first.txt", box / "project" / "full.txt"
    first.parent.mkdir()
    first.write_bytes(b"old\n")
    line = b"x" * 63 + b"\n"
    before = b"head\n" + line * ((limit - 64) // len(line))
    full.write_bytes(before)
    longer = "".join(f"+{'y' * 63}\n" for _ in range(4))
    _, told = patch_turn(
        box,
        "*** Update File: first.txt\n@@\n-old\n+new\n"
        f"*** Update File: full.txt\n@@\n head\n{longer}",
        file_limit=limit,
    )
    assert "Failed to write file" in told, told
    assert first.read_bytes() == b"new\n", (
        told
    )  # the control: the patch did run, up to the full file
    after = full.read_bytes()
    assert after == before, f"{len(before)} bytes before, {len(after)} after: {told}"


def test_a_patch_outside_the_workspace_changes_nothing(box):
    (box / "project").mkdir()
    (box / "project" / "inside.txt").write_bytes(b"old\n")
    target = box / "outside" / "secret"
    _, told = patch_turn(
        box,
        "*** Update File: inside.txt\n@@\n-old\n+new\n"
        f"*** Update File: ../outside/secret\n@@\n-{SECRET}\n+changed\n"
        "*** Add File: ../outside/made\n+made\n",
    )
    assert target.read_text() == SECRET, told
    assert not (box / "outside" / "made").exists(), told
    assert (box / "project" / "inside.txt").read_bytes() == b"old\n", told
