"""A test that needs a tool macOS 12.3 does not ship skips with a reason there (bug #1541).

The cases run again in a child pytest whose PATH holds every program of this machine but those.
"""

import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
ABSENT = ("sha256sum", "jq", "realpath", "lockf", "flock", "cmake")
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the cases run POSIX shells")

CASES = [
    "tests/test_adapter_signing.py::test_the_workflow_run_blocks_sign_and_publish_a_fixture_manifest",
    "tests/test_adapter_signing.py::test_a_workflow_run_whose_signature_is_swapped_for_a_strangers_stops_the_publish_step",
    "tests/test_adapter_signing.py::test_a_push_to_main_signs_the_manifest_it_adds",
    "tests/test_adapter_signing.py::test_negative_controls_catch_broken_actions_conditions_outputs_and_step_env",
    "tests/test_adapter_signing.py::test_negative_controls_catch_broken_signature_checks_in_sign_and_publish",
    "tests/test_release_dry_run.py::test_dry_run_hashes_nested_assets_without_colliding_names",
    "tests/test_release_dry_run.py::test_post_draft_open_vsx_dispatch_verifies_run_release_state_and_signed_sums",
    "tests/test_forge_native.py::test_stage_lays_out_the_forge_with_busybox_as_sh_and_awk",
    "tests/test_shell_gaps_0911.py",
    "tests/test_node_pairing.py::test_node_push_installer_retries_failure_and_skips_a_completed_install",
    "tests/test_swe_bench_night_script.py::test_each_round_of_a_pinned_night_checks_the_build",
    "tests/test_swe_bench_night_script.py::test_the_night_holds_the_engines_gpu_lock_from_its_first_serve_until_production_is_back",
    "tests/test_install_mac_node.py::test_undo_waits_for_no_one_and_keeps_its_receipt_until_off_is_confirmed",
    "tests/test_box_proofs.py::test_a_hold_until_its_owner_ends_has_no_expiry",
    "tests/test_engine_chat_workflow.py::test_a_complete_hand_run_becomes_the_record",
    "tests/test_homebrew_release.py",
    "tests/test_scoop_manifest.py",
]


def programs(folder: Path, hidden: tuple[str, ...]) -> str:
    """A folder linking every program on PATH except the hidden ones."""
    folder.mkdir()
    for source in os.environ.get("PATH", os.defpath).split(os.pathsep):
        for program in Path(source).glob("*") if source else ():
            link = folder / program.name
            if program.name not in hidden and not link.is_symlink():
                link.symlink_to(program.absolute())
    return str(folder)


def run_cases(path: str, cases: list[str]) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "PATH": path}
    env.pop("PYTEST_ADDOPTS", None)
    return subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-rs", "-p", "no:cacheprovider", *cases],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=900,
        check=False,
    )


def test_cases_do_not_fail_where_a_tool_is_absent(tmp_path: Path) -> None:
    done = run_cases(programs(tmp_path / "programs", ABSENT), CASES)
    assert done.returncode == 0, (done.stdout + done.stderr)[-6000:]


def test_release_scripts_get_a_jq_that_is_outside_the_default_path(tmp_path: Path) -> None:
    """Both suites give their script a PATH of their own; a Mac keeps jq outside it."""
    jq = shutil.which("jq")
    if jq is None:
        pytest.skip("needs jq")
    path = programs(tmp_path / "programs", ("jq",))
    used = tmp_path / "used"
    wrapper = tmp_path / "programs" / "jq"
    wrapper.write_text(
        f'#!/bin/sh\nprintf "used\\n" >> {shlex.quote(str(used))}\nexec {shlex.quote(jq)} "$@"\n'
    )
    wrapper.chmod(0o755)
    for suite in ("tests/test_homebrew_release.py", "tests/test_scoop_manifest.py"):
        used.unlink(missing_ok=True)
        done = run_cases(path, [suite])
        assert done.returncode == 0, (done.stdout + done.stderr)[-6000:]
        assert used.exists(), f"{suite} ran its script without this jq"
