"""runs/1723.sh passes as silence cases grow, while zero or skipped cases fail (#7320)."""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="runs/1723.sh is a Bash run script")

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
HEAD: Final[str] = "0123456789abcdef0123456789abcdef01234567"

STANDIN_PYTHON: Final[str] = """#!{python}
import os
import pathlib
import sys

REAL = {python!r}
SELF = pathlib.Path(__file__).resolve()
args = sys.argv[1:]

if args[:2] == ["-m", "venv"]:
    bindir = pathlib.Path(args[2]) / "bin"
    bindir.mkdir(parents=True, exist_ok=True)
    for name in ("python3", "python"):
        link = bindir / name
        link.write_text(SELF.read_text(encoding="utf-8"), encoding="utf-8")
        link.chmod(0o755)
    sys.exit(0)

if args[:2] == ["-m", "pip"]:
    sys.exit(0)

if args[:2] == ["-m", "pytest"]:
    rest = args[2:]
    filtered = ["--noconftest"]
    skip = False
    for item in rest:
        if skip:
            skip = False
            continue
        if item == "-n":
            skip = True
            continue
        filtered.append(item)
    os.execv(REAL, [REAL, "-m", "pytest", *filtered])

os.execv(REAL, [REAL, *args])
"""


def _run_1723(tmp_path: Path, name: str, test_body: str) -> subprocess.CompletedProcess[str]:
    """Execute a scratch copy of runs/1723.sh against `test_body` as test_node_silence.py."""
    case_dir = tmp_path / name
    repo = case_dir / "repo"
    (repo / "runs").mkdir(parents=True)
    (repo / "tests").mkdir(parents=True)
    shutil.copy2(ROOT / "runs/common.bash", repo / "runs/common.bash")
    shutil.copy2(ROOT / "runs/1723.sh", repo / "runs/1723.sh")
    (repo / "tests/test_node_silence.py").write_text(test_body, encoding="utf-8")

    kit = case_dir / "kit"
    kit.mkdir()
    (kit / "manifest.json").write_text(
        json.dumps({"head": HEAD, "platform": "linux"}), encoding="utf-8"
    )
    launcher = kit / "ragon"
    launcher.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    launcher.chmod(0o755)

    standin = case_dir / "python3"
    standin.write_text(STANDIN_PYTHON.format(python=sys.executable), encoding="utf-8")
    standin.chmod(0o755)

    env = {
        **os.environ,
        "HOME": str(case_dir),
        "TMPDIR": str(case_dir),
        "RUN_ISSUE": "1723",
        "RUN_PLATFORM": "linux",
        "RUN_HEAD": HEAD,
        "RUN_REPO": str(repo),
        "RUN_KIT": str(kit),
        "RUN_EVIDENCE": str(case_dir / "evidence"),
        "RUN_PYTHON": str(standin),
    }
    return subprocess.run(
        ["bash", str(repo / "runs/1723.sh")],
        capture_output=True,
        text=True,
        env=env,
        timeout=120,
        check=False,
    )


def test_the_silence_script_passes_with_added_cases_and_fails_on_zero_or_skipped(
    tmp_path: Path,
) -> None:
    """runs/1723.sh passes for today's and added cases, and fails on zero or skipped cases."""
    collected = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "--collect-only",
            "-q",
            "-p",
            "no:cacheprovider",
            str(ROOT / "tests/test_node_silence.py"),
        ],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert collected.returncode == 0, collected.stdout + collected.stderr
    count = sum(1 for line in collected.stdout.splitlines() if "::" in line)
    assert count >= 17

    def passing(total: int) -> str:
        return "".join(f"def test_case_{i}() -> None:\n    pass\n\n" for i in range(total))

    current = _run_1723(tmp_path, "current", passing(count))
    assert current.returncode == 0, current.stdout + current.stderr
    assert "RUN-RESULT issue=1723 result=PASS " in current.stdout

    added = _run_1723(tmp_path, "added", passing(count + 1))
    assert added.returncode == 0, added.stdout + added.stderr
    assert "RUN-RESULT issue=1723 result=PASS " in added.stdout

    zero = _run_1723(tmp_path, "zero", '"""No cases."""\n')
    assert zero.returncode == 1, zero.stdout + zero.stderr
    assert "RUN-RESULT issue=1723 result=FAIL " in zero.stdout

    skipped_body = (
        "import pytest\n\n"
        + passing(count - 1)
        + 'def test_skipped() -> None:\n    pytest.skip("missing")\n'
    )
    skipped = _run_1723(tmp_path, "skipped", skipped_body)
    assert skipped.returncode == 1, skipped.stdout + skipped.stderr
    assert "RUN-RESULT issue=1723 result=FAIL " in skipped.stdout
