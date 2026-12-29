"""Tests of the built program run it only when it was built from this checkout (tracker #1915)."""

from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

from scripts.engine_hand_run import checkout_key

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in is a shell script")

ROOT = Path(__file__).parents[1]
NAMED = ("RAGON_BIN", "RAGON_E2E_RAGON", "RAGON_RELEASE_GATE", "RAGON_E2E_REQUIRE")
# A test that starts the program at once, in each way the files choose one: the install folder and the PATH.
QUICK = [
    "tests/test_exec_server_airgap_binary.py",
    "tests/test_node_silence.py",
    "tests/test_ragon_queue_place_built.py",
]

# The release build's remote-control step gives these the program by name.
EXECUTOR = ["tests/test_exec_server_sign_in.py", "tests/test_model_gate_exec_registry.py"]


def install(home: Path, key: str | None) -> Path:
    """An installed `ragon` that only notes that it was started, with the build key of its build."""
    program = home / ".local/share/dreamference/ragon/bin/ragon"
    program.parent.mkdir(parents=True)
    program.write_text(f'#!/bin/sh\necho "$@" >> {home}/started\nexit 1\n', encoding="utf-8")
    program.chmod(0o755)
    if key is not None:
        (program.parents[1] / "build-key").write_text(key, encoding="utf-8")
    link = home / ".local/bin/ragon"
    link.parent.mkdir()
    link.symlink_to(program)
    return program


def outcome(home: Path, *tests: str, stop: bool = True, **env: str) -> str:
    """The end of a pytest run on a machine whose account has this home folder."""
    kept = {name: value for name, value in os.environ.items() if name not in NAMED}
    kept |= {"HOME": str(home), "PATH": f"{home}/.local/bin:{os.environ['PATH']}"} | env
    command = [sys.executable, "-m", "pytest", "-q", "-rs", "-p", "no:cacheprovider", *tests]
    if stop:
        command.append("-x")
    return subprocess.run(
        command, cwd=ROOT, env=kept, capture_output=True, text=True, check=False, timeout=240
    ).stdout


@pytest.mark.parametrize("key", ["064c6b8c737f-000000000000", None], ids=["another", "none"])
def test_an_installed_ragon_of_another_build_is_skipped_by_name(
    tmp_path: Path, key: str | None
) -> None:
    program = install(tmp_path, key)
    output = outcome(tmp_path, *QUICK)
    assert re.search(r"^\d+ skipped", output.splitlines()[-1]), output
    assert f"{program} was not built from this checkout" in output
    assert (key or "none") in output and "RAGON_BIN" in output
    assert not (tmp_path / "started").exists()


@pytest.mark.parametrize("how", ["same build", "named", "release gate"])
def test_the_program_of_this_checkout_and_a_named_one_are_run(tmp_path: Path, how: str) -> None:
    program = install(tmp_path, checkout_key() if how == "same build" else None)
    env = {"named": {"RAGON_BIN": str(program)}, "release gate": {"RAGON_RELEASE_GATE": "1"}}
    output = outcome(tmp_path, QUICK[0], **env.get(how, {}))
    assert (tmp_path / "started").exists(), output
    assert "was not built from this checkout" not in output


def test_the_executor_tests_start_the_installed_ragon_they_are_given(tmp_path: Path) -> None:
    """The release build's step names the program in its install folder, which the guard refuses."""
    program = install(tmp_path, None)
    env = {"RAGON_TEST_EXEC_REGISTRY_BINARY": str(program)}
    # The stand-in ends at once, so most of these fail later: only how each one starts it is judged.
    output = outcome(tmp_path, *EXECUTOR, stop=False, **env)
    assert "a test tried to run the installed" not in output
    started = (tmp_path / "started").read_text(encoding="utf-8").splitlines()
    assert len(started) == 22, output  # 18 cases, one of which starts it twice and one four times
    # The mark also lifts the ban on the model server's ports: the tests without it start nothing.
    output = outcome(tmp_path, "-m", "not installed_binary", *EXECUTOR, **env)
    assert re.search(r"^\d+ passed", output.splitlines()[-1]), output
    assert (tmp_path / "started").read_text(encoding="utf-8").splitlines() == started


def test_every_test_that_falls_back_to_the_installed_ragon_asks_for_its_build() -> None:
    falls_back = re.compile(r'which\("ragon"\)|^RAGON\b.*?executable_path\(\)', re.M | re.S)
    # Takes the installed one only under the release gate, which builds it first.
    own = {Path(__file__).name, "test_ragon_cloud_attempts.py"}
    asked = []
    for path in sorted(Path(__file__).parent.glob("test_*.py")):
        text = path.read_text(encoding="utf-8")
        if path.name in own or "installed_binary" not in text or not falls_back.search(text):
            continue
        assert re.search(r"(built_here|other_build)\((RAGON|shutil\.which\(\"ragon\"\))\)", text), (
            path.name
        )
        asked.append(path.name)
    assert len(asked) >= 14, asked
