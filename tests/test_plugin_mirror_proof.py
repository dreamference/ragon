"""T18 with a real Codex (RS6): scripts/plugin_mirror_proof.sh runs an unmodified codex against the mirror offline.

The run needs `RAGON_CONFORM_CODEX` (the pinned unmodified codex), unprivileged bwrap, zstd and git; without them
only the script-text checks run.
"""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from remote_conform import binary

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
    codex = binary("codex")
    done = subprocess.run(
        [str(SCRIPT), codex],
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
    """The mirror the proof builds lives in a scratch folder; `exec` would skip the cleanup trap."""
    tools = tmp_path / "tools"
    tools.mkdir()
    fake_python = tools / "python3"
    fake_python.write_text(
        "#!/bin/sh\n"
        'if [ "$2" = build ]; then\n'
        '  while [ $# -gt 0 ]; do [ "$1" = --out ] && out="$2"; shift; done\n'
        '  head -c 1000 /dev/zero > "$out/plugins-mirror.tar.zst"\n'
        "fi\n"
        "exit 0\n"
    )
    fake_bwrap = tools / "bwrap"
    fake_bwrap.write_text("#!/bin/sh\nexit 7\n")
    codex = tools / "codex"
    codex.write_text("#!/bin/sh\n")
    for tool in (fake_python, fake_bwrap, codex):
        tool.chmod(0o755)
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    done = subprocess.run(
        ["bash", str(SCRIPT), str(codex)],
        env={"PATH": f"{tools}:/usr/bin:/bin", "PYTHON": str(fake_python), "TMPDIR": str(scratch)},
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 7, done.stderr
    assert list(scratch.iterdir()) == []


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
