"""T18 with a real Codex (RS6): scripts/plugin_mirror_proof.sh runs an unmodified codex against the mirror offline.

The run needs `RAGON_CONFORM_CODEX` (the pinned unmodified codex), unprivileged bwrap, zstd and git; without them
only the archive handoff and script-text checks run.
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from remote_conform import binary
from test_plugin_copy import ARCHIVE, CopyRig, copy_rig, write_json  # noqa: F401

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT = REPO_ROOT / "scripts" / "plugin_mirror_proof.sh"


def test_the_proof_runs_the_codex_in_a_loopback_only_namespace():
    text = SCRIPT.read_text()
    assert "--unshare-net" in text
    assert "plugin_mirror.py" in text and " verify " in text
    assert "plugin_mirror_proof.py" in text


def test_the_proof_driver_sets_the_primary_as_the_only_catalogue_host():
    text = (REPO_ROOT / "scripts" / "plugin_mirror_proof.py").read_text()
    assert "chatgpt_base_url" in text
    assert "plugin/install" in text and "plugin/list" in text
    assert "external route present" in text


@pytest.mark.installed_binary
@pytest.mark.skipif(
    shutil.which("bwrap") is None or shutil.which("zstd") is None or shutil.which("git") is None,
    reason="bwrap, zstd and git are required",
)
def test_unmodified_codex_lists_and_installs_from_the_mirror_without_a_vendor_route():
    archive = os.environ.get("RAGON_CONFORM_PLUGIN_ARCHIVE")
    if not archive:
        pytest.skip("set RAGON_CONFORM_PLUGIN_ARCHIVE to the built archive")
    codex = binary("codex")
    done = subprocess.run(
        [str(SCRIPT), codex, archive],
        env={"PATH": "/usr/bin:/bin:/usr/local/bin", "PYTHON": sys.executable},
        capture_output=True,
        text=True,
        timeout=900,
        check=False,
    )
    assert done.returncode == 0, done.stdout[-1500:] + done.stderr[-1500:]
    assert "T18 real-codex proof: PASS" in done.stdout
    assert "external route present: False" in done.stdout


def test_the_proof_removes_its_scratch_folder_when_it_ends(tmp_path):
    """The shell wrapper cleans its scratch space when the proof driver fails."""
    tools = tmp_path / "tools"
    tools.mkdir()
    fake_python = tools / "python3"
    fake_python.write_text("#!/bin/sh\nexit 0\n")
    fake_bwrap = tools / "bwrap"
    fake_bwrap.write_text("#!/bin/sh\nexit 7\n")
    codex = tools / "codex"
    codex.write_text("#!/bin/sh\n")
    for tool in (fake_python, fake_bwrap, codex):
        tool.chmod(0o755)
    archive = tmp_path / ARCHIVE
    archive.touch()
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    done = subprocess.run(
        ["bash", str(SCRIPT), str(codex), str(archive)],
        env={"PATH": f"{tools}:/usr/bin:/bin", "PYTHON": str(fake_python), "TMPDIR": str(scratch)},
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 7, done.stderr
    assert list(scratch.iterdir()) == []


def test_the_suite_gets_the_exact_archive_installed_for_shipping(rig: CopyRig) -> None:
    tmp_path = rig.root
    made = rig.run("make")
    assert made.returncode == 0, made.stdout + made.stderr
    receipt = write_json(tmp_path / "run.json", {"head_branch": "main", "conclusion": "success"})
    out = tmp_path / "dist"
    build = rig.run("install", "--run-receipt", str(receipt), "--out", str(out))
    assert build.returncode == 0, build.stdout + build.stderr
    archive = out / ARCHIVE
    runner = tmp_path / "bwrap"
    runner.write_text(
        '#!/bin/sh\n[ "$1" = --unshare-net ] || exit 5\n'
        'while [ "$#" -gt 1 ]; do\n'
        '  if [ "$1" = --archive ]; then cp -- "$2" "$OBSERVED"; exit; fi\n'
        "  shift\ndone\nexit 6\n"
    )
    runner.chmod(0o755)
    binary_path = tmp_path / "example-client"
    binary_path.touch()
    observed = tmp_path / "observed"
    done = subprocess.run(
        ["bash", str(SCRIPT), str(binary_path), str(archive)],
        env=dict(
            rig.env,
            PATH=f"{tmp_path}:{rig.env['PATH']}",
            PYTHON=sys.executable,
            OBSERVED=str(observed),
        ),
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert observed.read_bytes() == archive.read_bytes() == rig.archive.read_bytes()
    rig.offline()


@pytest.mark.parametrize("supply_archive", [False, True], ids=["legacy", "damaged"])
def test_proof_refuses_without_trying_to_build(tmp_path: Path, supply_archive: bool) -> None:
    python = tmp_path / "python"
    python.write_text(
        '#!/bin/sh\nif [ "$2" = build ]; then touch "$BUILD_ATTEMPT"; exit 19; fi\n'
        'exec "$REAL_PYTHON" "$@"\n'
    )
    python.chmod(0o755)
    archive = tmp_path / ARCHIVE
    archive.write_bytes(b"partial mirror")
    build_attempt = tmp_path / "build-attempt"
    done = subprocess.run(
        [
            "bash",
            str(SCRIPT),
            str(tmp_path / "example-client"),
            *([str(archive)] if supply_archive else []),
        ],
        env=dict(
            os.environ,
            PYTHON=str(python),
            REAL_PYTHON=sys.executable,
            BUILD_ATTEMPT=str(build_attempt),
        ),
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    assert not build_attempt.exists(), "proof tried to build a copy"
    assert done.returncode != 0 and "own copy" in done.stderr.lower(), done


def _proof_module():
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "plugin_mirror_proof_under_test", REPO_ROOT / "scripts" / "plugin_mirror_proof.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_a_silent_app_server_ends_the_wait_instead_of_holding_the_proof():
    import time

    proof = _proof_module()
    proof.RPC_WAIT_S = 0.4
    silent = subprocess.Popen(
        [sys.executable, "-c", "import time; time.sleep(8)"],
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        start = time.monotonic()
        assert proof.read_answer(silent, 2) is None
        assert time.monotonic() - start < 4
    finally:
        silent.kill()
        silent.wait()


def test_answers_read_in_turn_from_one_app_server_keep_their_order():
    proof = _proof_module()
    proof.RPC_WAIT_S = 5
    talker = subprocess.Popen(
        [
            sys.executable,
            "-c",
            "print('{\"id\": 1}'); print('{\"id\": 2}'); print('{\"id\": 3}', flush=True)",
        ],
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert [proof.read_answer(talker, n) for n in (2, 3)] == [{"id": 2}, {"id": 3}]
    finally:
        talker.kill()
        talker.wait()
