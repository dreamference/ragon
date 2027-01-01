"""The CI steps that refuse a skipped test are green only for tests that ran (trackers #4124, #4312)."""

import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
AUTOMATIONS_CRATES = ("automations", "automations-runner", "automations-sched")
ACCOUNTED_IGNORES = {
    ("automations", "lock_holder_process"),
    ("automations-runner", "scheduled_cron_edits_its_worktree_through_the_real_app_server"),
    ("automations-sched", "windows_service_registration_records_one_run"),
}
# scripts/known_bugs_rust.py runs these and expects them to fail.
BUG_MARK = re.compile(r'#\[ignore = "bug #[0-9]+"\]')

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the steps run on Linux only")


def _run(folder: Path, workflow: str, job: str, name: str, *, pytest_exit: int = 0) -> int:
    """The step's own script with GitHub's options for a step that names no shell; pytest is a stand-in."""
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))["jobs"]
    [step] = [step for step in jobs[job]["steps"] if step.get("name") == name]
    assert "shell" not in step
    python = folder / "python"
    python.write_text(
        '#!/bin/sh\ncase "$*" in\n'
        "    *test_adapter_binary*) cat said; exit " + str(pytest_exit) + " ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    python.chmod(0o755)
    return subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        cwd=folder,
        env={"PATH": f"{folder}:/usr/bin:/bin"},
        capture_output=True,
        timeout=30,
        check=False,
    ).returncode


def test_the_forge_guard_is_green_only_for_a_log_it_read(tmp_path: Path) -> None:
    guard = ("forge-container.yml", "forge-container", "No skipped container test")
    assert _run(tmp_path, *guard) != 0, "no log"
    log = tmp_path / "pytest.log"
    log.write_text("3 passed, 1 skipped in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *guard) != 0
    log.write_text("4 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *guard) == 0


ADAPTERS = ("release-build.yml", "ragon", "Test adapters against the built ragon")


def test_the_adapter_step_is_green_only_without_a_skip(tmp_path: Path) -> None:
    said = tmp_path / "said"
    said.write_text("4 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS) == 0
    said.write_text("3 passed, 1 skipped in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS) != 0


@pytest.mark.xfail(strict=True, reason="bug #4551: an unreadable adapter log passes the release step")
def test_the_adapter_step_refuses_a_log_that_disappears(tmp_path: Path) -> None:
    (tmp_path / "said").write_text("4 passed in 2.00s\n", encoding="utf-8")
    tee = tmp_path / "tee"
    tee.write_text(
        '#!/bin/sh\nPATH=/usr/bin:/bin tee "$@" && rm -- "$@"\n',
        encoding="utf-8",
    )
    tee.chmod(0o755)
    assert _run(tmp_path, *ADAPTERS) != 0, "the release step accepted a missing adapter log"


def test_a_failed_adapter_test_fails_its_step(tmp_path: Path) -> None:
    """`pytest | tee` ends with tee's answer unless the step sets pipefail (tracker #4312)."""
    (tmp_path / "said").write_text("1 failed, 3 passed in 2.00s\n", encoding="utf-8")
    assert _run(tmp_path, *ADAPTERS, pytest_exit=1) != 0


def _run_windows_automations(
    folder: Path,
    outputs: dict[str, str],
    *,
    fail_crate: str = "",
) -> tuple[int, list[str]]:
    """Run windows.yml's 'Test scheduled automations' step against a stand-in cargo."""
    jobs = yaml.safe_load((WORKFLOWS / "windows.yml").read_text(encoding="utf-8"))["jobs"]
    [step] = [
        item for item in jobs["tools"]["steps"] if item.get("name") == "Test scheduled automations"
    ]
    assert step.get("shell") == "bash"
    checkout = folder / "checkout"
    bin_dir = folder / "bin"
    out_dir = folder / "out"
    temp_dir = folder / "temp"
    called = folder / "called"
    for path in (bin_dir, out_dir, temp_dir):
        path.mkdir(parents=True, exist_ok=True)
    launcher_manifest = checkout / "ragon-rs" / "Cargo.toml"
    launcher_manifest.parent.mkdir(parents=True, exist_ok=True)
    launcher_manifest.write_text("[package]\nname = 'ragon-launcher'\n", encoding="utf-8")
    for crate in AUTOMATIONS_CRATES:
        manifest = checkout / "ragon-rs" / crate / "Cargo.toml"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text(f"[package]\nname = 'ragon-{crate}'\n", encoding="utf-8")
        (out_dir / crate).write_text(outputs[crate], encoding="utf-8")
    cargo = bin_dir / "cargo"
    cargo.write_text(
        "#!/bin/sh\n"
        'crate=""\n'
        'for arg in "$@"; do\n'
        '    case "$arg" in\n'
        "        ragon-rs/automations/Cargo.toml) crate=automations ;;\n"
        "        ragon-rs/automations-runner/Cargo.toml) crate=automations-runner ;;\n"
        "        ragon-rs/automations-sched/Cargo.toml) crate=automations-sched ;;\n"
        "    esac\n"
        "done\n"
        'printf "%s\\n" "$crate" >> "$CALLED_FILE"\n'
        'cat "$OUT_DIR/$crate"\n'
        'if [ "$crate" = "$FAIL_CRATE" ]; then exit 101; fi\n'
        "exit 0\n",
        encoding="utf-8",
    )
    cargo.chmod(0o755)
    done = subprocess.run(
        ["bash", "-eo", "pipefail", "-c", step["run"]],
        cwd=checkout,
        env={
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "RUNNER_TEMP": str(temp_dir),
            "CALLED_FILE": str(called),
            "OUT_DIR": str(out_dir),
            "FAIL_CRATE": fail_crate,
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert launcher_manifest.is_file()
    assert not (checkout / "ragon-rs" / "Cargo.toml.launcher").exists()
    seen = called.read_text(encoding="utf-8").splitlines() if called.is_file() else []
    return done.returncode, seen


def test_the_windows_automations_step_refuses_an_unaccounted_ignored_test(tmp_path: Path) -> None:
    clean = {
        "automations": (
            "test a_second_process_waits_for_the_lock_and_a_killed_holder_leaves_none ... ok\r\n"
            "test lock_holder_process ... ignored, started by parent\r\n"
        ),
        "automations-runner": (
            "test a_scheduled_desk_task_produces_its_file_and_its_undo_snapshot ... ok\r\n"
            "test scheduled_cron_edits_its_worktree_through_the_real_app_server ... ignored\r\n"
        ),
        "automations-sched": (
            "test due_runs_fire_once ... ok\r\n"
            "test windows_service_registration_records_one_run ... ignored, needs admin\r\n"
        ),
    }
    code, seen = _run_windows_automations(tmp_path / "clean", clean)
    assert (code, tuple(seen)) == (0, AUTOMATIONS_CRATES)

    skipped_undo = {
        **clean,
        "automations-runner": (
            clean["automations-runner"]
            + "test a_saturated_task_history_cannot_start_a_desk_run ... ignored, "
            "Undo is not available on Windows yet (issue 1076)\r\n"
        ),
    }
    assert _run_windows_automations(tmp_path / "skipped-undo", skipped_undo)[0] != 0

    line = "test extra_case ... ignored"
    for number, (said, green) in enumerate(
        (
            (f"{line}, bug #5390", True),
            ("test extra_case - should panic ... ignored, bug #5390", True),
            (f"{line}, bug", False),
            (f"{line}, slow bug #5390", False),
            (f"{line}, temporary skip ... ignored, bug #5390", False),
        )
    ):
        marked = {**clean, "automations-sched": f"{clean['automations-sched']}{said}\n"}
        code = _run_windows_automations(tmp_path / f"bug-mark-{number}", marked)[0]
        assert (code == 0) is green, said

    bare_ignore = {
        **clean,
        "automations-sched": clean["automations-sched"] + "test extra_case ... ignored\n",
    }
    assert _run_windows_automations(tmp_path / "bare-ignore", bare_ignore)[0] != 0

    assert (
        _run_windows_automations(tmp_path / "failed", clean, fail_crate="automations-runner")[0]
        != 0
    )

    missing_lock_parent = {**clean, "automations": "test another_case ... ok\n"}
    assert _run_windows_automations(tmp_path / "no-lock-parent", missing_lock_parent)[0] != 0

    zero_ok = {**clean, "automations-sched": "running 0 tests\n"}
    assert _run_windows_automations(tmp_path / "zero-ok", zero_ok)[0] != 0


def test_a_bug_mark_is_read_in_the_source_as_in_the_log() -> None:
    assert BUG_MARK.fullmatch('#[ignore = "bug #5390"]')
    for reason in ("bug", "slow bug #5390", "bug #5390 later", "bug #\uff15\uff13\uff19\uff10"):
        assert BUG_MARK.search(f'#[ignore = "{reason}"]') is None, reason


def test_windows_automations_sources_and_checks_cover_every_ignored_test() -> None:
    found: set[tuple[str, str]] = set()
    attr_re = re.compile(r"#\[[^\]]*\bignore\b[^\]]*\]")
    fn_re = re.compile(r"\bfn\s+([A-Za-z0-9_]+)\s*\(")
    for crate in AUTOMATIONS_CRATES:
        for source in sorted((ROOT / "ragon-rs" / crate).rglob("*.rs")):
            text = BUG_MARK.sub("", source.read_text(encoding="utf-8"))
            for match in attr_re.finditer(text):
                fn_match = fn_re.search(text, match.end())
                assert fn_match is not None, f"unattached ignore attribute in {source}"
                found.add((crate, fn_match.group(1)))
    assert found == ACCOUNTED_IGNORES

    checks = yaml.safe_load((WORKFLOWS / "windows.yml").read_text(encoding="utf-8"))["jobs"][
        "checks"
    ]["steps"]
    by_name = {step.get("name"): step.get("run", "") for step in checks}
    scheduled = by_name["Scheduled automations run on Windows"]
    assert "--test scheduled_app_server -- --ignored" in scheduled
    assert "test result: ok. 1 passed; 0 failed; 0 ignored;" in scheduled
    service = by_name["Scheduler service registration"]
    assert '$name = "windows_service_registration_records_one_run"' in service
    assert "--test scheduler -- --ignored --exact $name" in service
    assert 'if ($said -notcontains "test $name ... ok")' in service
