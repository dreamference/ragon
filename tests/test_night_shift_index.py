"""Unit tests for the night run's code-index refresh."""

import subprocess
import sys
from pathlib import Path, PureWindowsPath
from unittest import mock

import pytest

from dreamference.night_shift import night_shift_index as module
from dreamference.night_shift.night_shift_index import NightShiftIndex


def test_summarise_nothing_to_index() -> None:
    assert NightShiftIndex.summarise("") == "nothing to index"
    assert NightShiftIndex.summarise("skipped: x: y\nno separator") == "nothing to index"


def test_summarise_counts_and_problems() -> None:
    output = "a-b-c-repo1: ok\na-b-c-repo2: ok\na-b-c-repo3: failed: boom\n"
    assert NightShiftIndex.summarise(output) == "2 ok, 1 failed (repo3 failed: boom)"


def test_summarise_limits_problems_to_three() -> None:
    output = "".join(f"u-v-w-r{i}: failed\n" for i in range(5))
    result = NightShiftIndex.summarise(output)
    assert result.startswith("5 failed (")
    assert result.count(";") == 2


def test_executable_missing(tmp_path: Path) -> None:
    with mock.patch.object(module, "INSTALL_DIR", str(tmp_path)):
        assert NightShiftIndex.executable() is None


@pytest.mark.skipif(
    sys.platform == "win32", reason="the test builds a POSIX path with the os name patched"
)
def test_executable_found(tmp_path: Path) -> None:
    binary = tmp_path / "bin" / "ragon-code"
    binary.parent.mkdir()
    binary.write_text("#!/bin/sh\n")
    binary.chmod(0o755)
    with (
        mock.patch.object(module, "INSTALL_DIR", str(tmp_path)),
        mock.patch.object(module.os, "name", "posix"),
    ):
        assert NightShiftIndex.executable() == str(binary)
        binary.chmod(0o644)
        assert NightShiftIndex.executable() is None


def _process(output: str, code: int) -> mock.Mock:
    process = mock.Mock()
    process.communicate.return_value = (output, None)
    process.returncode = code
    return process


def test_refresh_start_failure() -> None:
    with mock.patch.object(module.subprocess, "Popen", side_effect=OSError("gone")):
        result = NightShiftIndex.refresh("node-a", Path("/example.invalid"), 5)
    assert result == "not refreshed: gone"


def test_refresh_success_sets_night_env() -> None:
    with mock.patch.object(
        module.subprocess, "Popen", return_value=_process("a-b-c-r: ok", 0)
    ) as popen:
        result = NightShiftIndex.refresh("node-a", Path("/example.invalid"), 5)
    assert result == "1 ok"
    assert popen.call_args.kwargs["env"][module.NIGHT_RUN_ENV] == "1"


def test_refresh_nonzero_exit_reports_last_line() -> None:
    with mock.patch.object(module.subprocess, "Popen", return_value=_process("a\nlast\n", 3)):
        result = NightShiftIndex.refresh("node-a", Path("/example.invalid"), 5)
    assert result == "not refreshed (exit 3): last"
    with mock.patch.object(module.subprocess, "Popen", return_value=_process("", 1)):
        assert NightShiftIndex.refresh("node-a", Path("/example.invalid"), 5).endswith("no output")


def test_refresh_with_a_failed_unit_keeps_the_summary() -> None:
    # The command exits 1 when a unit failed and repeats that unit on its closing error line.
    output = "a-b-c-r1: ok\na-b-c-r2: failed: offline\nragon-code: a-b-c-r2: failed: offline\n"
    with mock.patch.object(module.subprocess, "Popen", return_value=_process(output, 1)):
        result = NightShiftIndex.refresh("node-a", Path("/example.invalid"), 5)
    assert result == "1 ok, 1 failed (r2 failed: offline)"


def test_refresh_timeout_stops_process() -> None:
    process = _process("", 0)
    process.communicate.side_effect = subprocess.TimeoutExpired("node-a", 120)
    with (
        mock.patch.object(module.subprocess, "Popen", return_value=process),
        mock.patch.object(NightShiftIndex, "_stop") as stop,
    ):
        result = NightShiftIndex.refresh("node-a", Path("/example.invalid"), 120)
    stop.assert_called_once_with(process)
    assert result.startswith("stopped after 2 min")


def test_stop_kills_group_then_stops_slice() -> None:
    process = mock.Mock(pid=42)
    with (
        mock.patch.object(module.os, "killpg", create=True) as killpg,
        mock.patch.object(module.subprocess, "run") as run,
    ):
        NightShiftIndex._stop(process)
    killpg.assert_called_once_with(42, module.signal.SIGTERM)
    assert run.call_args.args[0][-1] == module.INDEX_SLICE


def test_stop_without_killpg_names_the_systems_taskkill(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delattr(module.os, "killpg", raising=False)
    process = mock.Mock(pid=42)
    with mock.patch.object(module.subprocess, "run") as run:
        NightShiftIndex._stop(process)
    program, *arguments = run.call_args.args[0]
    # By its full path: Windows looks for a bare name in the working folder first.
    assert PureWindowsPath(program).is_absolute()
    assert PureWindowsPath(program).parts[-2:] == ("System32", "taskkill.exe")
    assert arguments == ["/F", "/T", "/PID", "42"]
    process.kill.assert_called_once_with()
