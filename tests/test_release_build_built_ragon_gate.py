"""The release build runs the built-`ragon` tests; a skip or a missing module there is a failure.

Tracker #3852 (the advisor cases), #3853 (the fixtures on Windows) and #3855 (tests no step ran).
"""

import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
STEP = "Built ragon tests of the model's input, settings and print mode"
ADVISOR = "tests/test_advisor_stream_real_app_server.py"
FILES = (
    "tests/test_browser_turns_built.py",
    "tests/test_ragon_old_outputs_built.py",
    "tests/test_home_settings.py",
    "tests/test_ragon_compat_offline.py",
    "tests/test_ragon_vendor_egress_built.py",
)


def _steps() -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    assert isinstance(steps, list)
    return steps


def _index(name: str) -> int:
    found = [i for i, step in enumerate(_steps()) if step.get("name") == name]
    assert len(found) == 1, f"expected one step named {name!r}, found {len(found)}"
    return found[0]


def test_one_step_runs_the_files_under_the_gate_and_cannot_be_skipped() -> None:
    assert _index("Build ragon") < _index(STEP) < _index("Package")
    step = _steps()[_index(STEP)]
    assert "if" not in step and "continue-on-error" not in step
    assert "RAGON_RELEASE_GATE=1" in step["run"]
    assert all(name in step["run"] for name in FILES)


@pytest.mark.parametrize(
    "summary, status, passes",
    [
        ("20 passed in 9.10s", 0, True),
        ("20 passed, 2 warnings in 9.10s", 0, True),
        ("19 passed, 1 skipped in 9.10s", 0, False),
        ("19 passed, 1 xfailed in 9.10s", 0, False),
        ("20 skipped in 0.10s", 0, False),
        ("19 passed, 1 failed in 9.10s", 1, False),
    ],
)
def test_the_step_passes_only_when_every_test_ran(
    tmp_path: Path, summary: str, status: int, passes: bool
) -> None:
    """The step's own script against a stand-in python that prints the given pytest summary."""
    if sys.platform == "win32":
        pytest.skip(
            "the stand-in python is a POSIX shell script on a POSIX PATH (the step runs on Linux)"
        )
    python = tmp_path / "bin" / "python"
    python.parent.mkdir()
    python.write_text(
        '#!/bin/sh\n[ "$1" = -c ] && { echo /bin/sh; exit 0; }\n'
        f"echo '{summary}'\nexit {status}\n"
    )
    python.chmod(0o755)
    done = subprocess.run(
        ["bash", "-eo", "pipefail", "-c", _steps()[_index(STEP)]["run"]],
        cwd=tmp_path,
        env={"PATH": f"{python.parent}:/usr/bin:/bin", "RUNNER_TEMP": str(tmp_path)},
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert (done.returncode == 0) == passes, done.stdout + done.stderr


def test_the_advisor_step_counts_the_cases_the_file_has() -> None:
    listed = subprocess.run(
        [sys.executable, "-m", "pytest", "--collect-only", "-q", "-p", "no:cacheprovider", ADVISOR],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
    )
    cases = sum(line.startswith(f"{ADVISOR}::") for line in listed.stdout.splitlines())
    run = _steps()[_index("Advisor words against the built ragon")]["run"]
    [counted] = re.findall(r"grep -q '\^(\d+) passed in '", run)
    assert cases and int(counted) == cases, f"the file has {cases} cases, the step wants {counted}"


@pytest.mark.parametrize("missing", ["pexpect", "pyte"])
def test_a_missing_terminal_module_fails_under_the_gate_and_skips_without(
    monkeypatch: pytest.MonkeyPatch, missing: str
) -> None:
    from tests.test_advisor_stream_real_app_server import terminal_module

    monkeypatch.setitem(sys.modules, missing, None)  # the import then raises ImportError
    monkeypatch.delenv("RAGON_RELEASE_GATE", raising=False)
    with pytest.raises(pytest.skip.Exception):
        terminal_module(missing)
    monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
    with pytest.raises(pytest.fail.Exception, match=missing):
        terminal_module(missing)


@pytest.mark.parametrize("module", ["old_outputs_built", "advisor_stream_real_app_server"])
def test_the_scratch_fixtures_skip_on_windows_before_they_reach_for_pwd(
    monkeypatch: pytest.MonkeyPatch, module: str
) -> None:
    names = {
        "old_outputs_built": ("tests.test_ragon_old_outputs_built", "account"),
        "advisor_stream_real_app_server": ("tests.test_advisor_stream_real_app_server", "base"),
    }
    name, fixture = names[module]
    source = __import__(name, fromlist=[fixture])
    body = getattr(source, fixture).__wrapped__
    monkeypatch.setitem(sys.modules, "pwd", None)  # as on Windows, which has no such module
    monkeypatch.setattr(sys, "platform", "win32")
    with pytest.raises(pytest.skip.Exception, match="POSIX"):
        value = body(None) if fixture == "account" else next(body())
        pytest.fail(f"made {value}")


def test_the_shell_cases_skip_on_windows_before_they_write_a_stand_in(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Tracker #3968: Windows QA collects this file; a `#!/bin/sh` python does not run there."""
    monkeypatch.setattr(sys, "platform", "win32")
    with pytest.raises(pytest.skip.Exception, match="POSIX"):
        test_the_step_passes_only_when_every_test_ran(tmp_path, "20 passed in 9.10s", 0, True)
    assert not list(tmp_path.iterdir())
