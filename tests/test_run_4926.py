"""`runs/4926.sh` counts, on each platform, the tests that are built there (package #4926)."""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in tools are shell scripts")

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4926.sh"

# What cargo and pytest answer on native Windows: the Unix-only modules hold no test there.
CARGO = r"""#!/bin/sh
case "$*" in
*"--test version_file"*|*version_file::tests*) n=0 ;;
*the_tree_keeps*) n=1 ;;
*a_bad_last_member*) n=1 ;;
*) n=0 ;;
esac
echo "test result: ok. $n passed; 0 failed"
"""
PYTEST = '#!/bin/sh\necho "1 skipped in 0.01s"\nexit 5\n'


def _run(tmp_path: Path, system: str) -> subprocess.CompletedProcess:
    repository, tools = tmp_path / "repository", tmp_path / "tools"
    for folder in (
        repository / "runs",
        repository / "ragon-rs" / "update-rollback",
        repository / "ragon-rs" / "node-package",
        tools,
    ):
        folder.mkdir(parents=True)
        (folder / "kept").write_text("")
    shutil.copy(SCRIPT, repository / "runs" / "4926.sh")
    (repository / "ragon-rs" / "Cargo.toml").write_text("")
    uname = f'#!/bin/sh\n[ "$1" = -m ] && echo x86_64 || echo {system}\n'
    for name, text in (("uname", uname), ("cargo", CARGO), ("python3", PYTEST)):
        (tools / name).write_text(text)
        (tools / name).chmod(0o755)
    environment = {"PATH": f"{tools}:/usr/bin:/bin", "HOME": str(tmp_path), "PARTS": "python crates"}
    environment["PYTHON"] = str(tools / "python3")
    git = ["git", "-C", str(repository), "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    for words in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "fixture"]):
        subprocess.run(git + words, check=True, env=environment)
    return subprocess.run(
        ["bash", str(repository / "runs" / "4926.sh")], capture_output=True, text=True, env=environment
    )


@pytest.mark.xfail(strict=True, reason="bug #4926: Linux and macOS cases count as failures on Windows")
def test_windows_counts_the_tests_that_are_built_there(tmp_path):
    ran = _run(tmp_path, "MINGW64_NT-10.0")
    assert "result=PASS" in ran.stdout and ran.returncode == 0, ran.stdout
    assert "n/a  #2454 VERSION" in ran.stdout, "what does not run is said"
    assert "ok   #3731 a failed unpacking takes back what it made: 1 tests" in ran.stdout


def test_linux_still_fails_when_its_tests_do_not_run(tmp_path):
    ran = _run(tmp_path, "Linux")
    assert "result=FAIL" in ran.stdout and ran.returncode == 1, ran.stdout
