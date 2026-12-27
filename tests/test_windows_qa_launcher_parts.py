"""The Windows QA run compiles and runs the launcher's tests in parts, each inside its job's limit.

One job that built ragon and then compiled every launcher test could not end: the build took 102 of
its 150 minutes (tracker #2855). Every test of the launcher and the public page tests is in exactly
one part, and a part in which no test ran is red.
"""

from __future__ import annotations

import subprocess
import sys
import tomllib
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "windows-qa.yml"
SCRIPT = ROOT / "scripts" / "qa" / "windows_qa_launcher.py"
PUBLIC_PAGE = [
    ["-p", "ragon-web-server", "--lib", "--", "public_restart", "windows_access"],
    ["-p", "ragon-web-server", "--test", "public_windows"],
]


def _jobs() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]


def _runs(job: dict) -> str:
    return "\n".join(str(step.get("run", "")) for step in job["steps"])


def _parts() -> list[str]:
    return _jobs()["launcher-tests"]["strategy"]["matrix"]["part"]


def _launcher_targets() -> set[str]:
    """Every test target `cargo test -p ragon-launcher` would run without a feature."""
    manifest = tomllib.loads((ROOT / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8"))
    gated = {t["name"] for t in manifest.get("test", []) if t.get("required-features")}
    tests = ROOT / "ragon-rs" / "tests"
    names = {p.stem for p in tests.glob("*.rs")} | {p.parent.name for p in tests.glob("*/main.rs")}
    return {"--lib", "--doc"} | {f"--test {name}" for name in names - gated}


def _commands(part: str) -> list[list[str]]:
    sys.path.insert(0, str(SCRIPT.parent))
    try:
        import windows_qa_launcher
    finally:
        sys.path.pop(0)
    return windows_qa_launcher.commands(part)


def test_the_build_job_compiles_no_test() -> None:
    assert "cargo test" not in _runs(_jobs()["launcher"])


def test_the_parts_are_the_whole_matrix() -> None:
    parts = _parts()
    assert parts == [f"{n}/{len(parts)}" for n in range(1, len(parts) + 1)]
    job = _jobs()["launcher-tests"]
    assert job["strategy"]["fail-fast"] is False
    assert job["timeout-minutes"] == _jobs()["launcher"]["timeout-minutes"] == 150
    assert 'windows_qa_launcher.py "$env:PART"' in _runs(job)
    assert job["env"]["PART"] == "${{ matrix.part }}"


def test_every_launcher_test_and_public_page_test_is_in_exactly_one_part() -> None:
    launcher: list[str] = []
    other: list[list[str]] = []
    for part in _parts():
        for command in _commands(part):
            if command[:2] != ["-p", "ragon-launcher"]:
                other.append(command)
                continue
            words = iter(command[2:])
            launcher += [f"--test {next(words)}" if word == "--test" else word for word in words]
    assert sorted(launcher) == sorted(_launcher_targets())
    assert sorted(other) == sorted(PUBLIC_PAGE)


@pytest.mark.parametrize(
    ("output", "status", "code"),
    [
        ("test result: ok. 3 passed; 0 failed; 1 ignored", 0, 0),
        ("test result: FAILED. 2 passed; 1 failed; 0 ignored", 101, 1),
        ("test result: ok. 0 passed; 0 failed; 2 ignored", 0, 1),
        ("error: could not compile", 101, 1),
    ],
)
def test_a_red_or_empty_part_is_red(tmp_path: Path, output: str, status: int, code: int) -> None:
    cargo = tmp_path / "cargo"
    cargo.write_text(f"#!{sys.executable}\nimport sys\nprint({output!r})\nsys.exit({status})\n")
    cargo.chmod(0o755)
    if sys.platform == "win32":
        pytest.skip("the stand-in cargo is a POSIX script")
    done = subprocess.run(
        [sys.executable, str(SCRIPT), "1/1"],
        env={"PATH": str(tmp_path), "HOME": str(tmp_path)},
        capture_output=True,
        text=True,
    )
    assert done.returncode == code, done.stdout + done.stderr
    assert "TOTAL " in done.stdout
