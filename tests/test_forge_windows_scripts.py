"""The forge/windows helper scripts that no other test runs.

reproduce.sh must fail when two builds differ, forge-check.sh must refuse bad arguments and hand
the drill to the Python fixture, and the fixture must refuse an unknown mode.
"""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
NATIVE = ROOT / "forge/windows/forgejo"
CHECKS = ROOT / "forge/windows/tests"


def _reproduce(tmp_path, sums):
    """Run reproduce.sh beside a stub build.sh that writes the given sum per work folder."""
    shutil.copy(NATIVE / "reproduce.sh", tmp_path / "reproduce.sh")
    stub = tmp_path / "build.sh"
    stub.write_text(
        "#!/usr/bin/env bash\n"
        'target=$1; work=$2; out=$3; mkdir -p "$out"\n'
        'case "$work" in\n'
        f"  */one) s={sums[0]} ;;\n"
        f"  *) s={sums[1]} ;;\n"
        "esac\n"
        'echo "$s  forgejo-$target.exe" >"$out/forgejo-$target.exe.sha256"\n'
    )
    stub.chmod(0o755)
    return subprocess.run(
        [
            "bash",
            str(tmp_path / "reproduce.sh"),
            "windows-amd64",
            str(tmp_path / "w"),
            str(tmp_path / "o"),
        ],
        capture_output=True,
        text=True,
    )


def test_reproduce_passes_when_both_builds_have_the_same_sum(tmp_path):
    result = _reproduce(tmp_path, ("aaa", "aaa"))
    assert result.returncode == 0, result.stderr
    assert "reproducible: forgejo-windows-amd64.exe aaa" in result.stdout
    assert (tmp_path / "o/one/forgejo-windows-amd64.exe.sha256").is_file()
    assert (tmp_path / "o/two/forgejo-windows-amd64.exe.sha256").is_file()


def test_reproduce_fails_naming_both_sums_when_the_builds_differ(tmp_path):
    result = _reproduce(tmp_path, ("aaa", "bbb"))
    assert result.returncode == 1
    assert "not reproducible: aaa vs bbb" in result.stderr
    assert "reproducible:" not in result.stdout


def test_reproduce_requires_all_three_arguments():
    result = subprocess.run(
        ["bash", str(NATIVE / "reproduce.sh"), "windows-amd64"], capture_output=True, text=True
    )
    assert result.returncode != 0
    assert "work dir" in result.stderr


def test_forge_check_rejects_a_bad_mode_or_argument_count():
    script = str(CHECKS / "forge-check.sh")
    for args in (["bogus", "dir"], ["export"], ["export", "a", "b"], []):
        result = subprocess.run(["bash", script, *args], capture_output=True, text=True)
        assert result.returncode == 2, args
        assert "usage: forge-check.sh {export|restore} BUNDLE" in result.stderr


def test_forge_check_hands_export_and_restore_to_the_python_fixture():
    for mode in ("export", "restore"):
        result = subprocess.run(
            ["bash", str(CHECKS / "forge-check.sh"), mode, "somewhere"],
            env={**os.environ, "PYTHON": "echo"},
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        # git-bash prints a drive path as /c/dir/file; compare the same spelling everywhere.
        fixture = str(CHECKS / "linux_fixture.py").replace("\\", "/")
        fixture = re.sub(r"^([A-Za-z]):", lambda m: "/" + m[1].lower(), fixture)
        assert result.stdout.split() == [fixture, mode, "somewhere"]


def test_forge_check_repository_phase_needs_the_proof_url_and_token():
    env = {k: v for k, v in os.environ.items() if not k.startswith("FORGE_PROOF")}
    result = subprocess.run(
        ["bash", str(CHECKS / "forge-check.sh"), "repository", "export", "/tmp"],
        env=env,
        capture_output=True,
        text=True,
    )
    assert result.returncode != 0
    assert "FORGE_PROOF_URL" in result.stderr


def test_the_linux_fixture_refuses_an_unknown_mode(tmp_path):
    result = subprocess.run(
        [sys.executable, str(CHECKS / "linux_fixture.py"), "bogus", str(tmp_path / "b")],
        capture_output=True,
        text=True,
    )
    assert result.returncode != 0
    assert "Expected export or restore" in result.stderr
    assert not (tmp_path / "b").exists()


def test_the_linux_fixture_free_port_returns_a_bindable_port(claim, monkeypatch):
    import importlib.util
    import socket

    spec = importlib.util.spec_from_file_location("linux_fixture", CHECKS / "linux_fixture.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    reserved = claim()

    class TestSocket(socket.socket):
        def bind(self, address):
            assert address == ("localhost", 0)
            super().bind((address[0], reserved))

    monkeypatch.setattr(module, "socket", SimpleNamespace(socket=TestSocket))
    port = module.free_port()
    assert 0 < port < 65536
    assert port == reserved
    with socket.socket() as sock:
        sock.bind(("localhost", port))
