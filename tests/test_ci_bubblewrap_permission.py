"""A CI step that runs bubblewrap gives the permission to bubblewrap alone (tracker #4269).

Ubuntu refuses a program without an AppArmor profile the user namespace bubblewrap needs. Turning the
rule off with sysctl does it for the whole runner and every later step. Each step runs here on a
stand-in runner that refuses bwrap until its profile is loaded.
"""

import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
RULE = "kernel.apparmor_restrict_unprivileged_userns"

# Workflow, job, step, and the words of the command the step is there for.
STEPS = [
    (
        "build-clients.yml",
        "build",
        "Bubblewrap confines workspace writes and protected reads",
        "cargo test --release -p ragon-launcher --test sandbox_workspace_write",
    ),
    (
        "release-build.yml",
        "ragon",
        "Egress audit (TUI and web, under strace)",
        "ci_egress_audit.sh",
    ),
    (
        "release-build.yml",
        "ragon",
        "Test Linux node install and uninstall",
        "python -m pytest -q tests/test_node_uninstall.py",
    ),
    (
        "release-build.yml",
        "ragon",
        "Egress audit of the local file index",
        "ragon-admin audit egress --docs",
    ),
]

# These still turn the rule off: the tests from here on also start `unshare` or Chromium, or run on an
# image that has a profile for bwrap of its own. Take a line out with its step's repair; add none.
STILL_OFF = {
    ("release-build.yml", "test", "Install the programs the remote tests run"),
    ("release-build.yml", "ragon", "Enable bubblewrap for sandbox tests"),
    ("release-build.yml", "ragon", "Workspace-write sandbox against the built ragon"),
    ("release-build.yml", "ragon", "Check /airgapped on cuts network in the Linux sandbox"),
    (
        "release-build.yml",
        "ragon",
        "Check /airgapped on masks host control sockets in the sandbox",
    ),
    (
        "unrun-tests.yml",
        "built-ragon",
        "a-cli-01 Codex suite on the patched tree (ragon-admin codex test)",
    ),
    (
        "unrun-tests.yml",
        "built-ragon",
        "b-node-04 ragon-admin node run through serve-job (tracker 35)",
    ),
}

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="the steps run on Linux only")


def _steps(workflow: Path) -> list[tuple[str, dict]]:
    jobs = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]
    return [(name, step) for name, job in jobs.items() for step in job.get("steps", [])]


def _run(
    tmp_path: Path,
    workflow: str,
    job: str,
    name: str,
    *,
    profile_loads: bool,
    rule: str | None = "1",
) -> tuple[subprocess.CompletedProcess, str]:
    """The step's own script; what would change the machine or needs the build only logs itself."""
    [script] = [
        step["run"]
        for of, step in _steps(WORKFLOWS / workflow)
        if of == job and step.get("name") == name
    ]
    programs, work, home = tmp_path / "programs", tmp_path / "work", tmp_path / "home"
    log, profile, loaded = (tmp_path / part for part in ("log", "profile", "loaded"))
    for folder in (programs, work / "scripts", home):
        folder.mkdir(parents=True)
    record = f'echo "$(basename "$0") $*" >>"{log}"'
    load = f'grep -q "^profile ragon-bwrap /usr/bin/bwrap " "{profile}" && touch "{loaded}"'
    python = f"""{record}
case "$*" in
    *CodexBrandedBuilder.*|*"CodexBrandedBuilder as B; print"*) echo "{programs}/ragon" ;;
    *CodexBrandedBuilder*) echo 'export RAGON_EXPORT="{work}"' ;;
    *pytest*tests/*) bwrap a-test ;;
esac"""
    answer = "\n".join(
        ("Docs egress audit: pass", "Processes started: systemd-run (1), bwrap (1), ragon-docs (1)")
    )
    # What the runner says of its rule; None is a runner that cannot be read.
    read = "exit 255" if rule is None else f'[ "$*" = "-n {RULE}" ] && echo {rule}'
    stubs = {
        programs / "sysctl": f"{record}\n{read}",
        programs / "bwrap": f'{record}\ntest -e "{loaded}"',
        programs / "sudo": f"""{record}
case "$1" in
    tee) cat >"{profile}" ;;
    apparmor_parser) {load if profile_loads else "exit 1"} ;;
esac""",
        programs / "python": python,
        programs / "pip": record,
        programs / "ragon": record,
        programs / "ragon-docs": record,
        programs / "ragon-admin": f"{record}\necho '{answer}'",
        programs / "cargo": f"{record}\nbwrap a-test",
        programs / "strace": f"""{record}
while [ "$1" != -o ]; do shift; done
echo '1 execve("/usr/bin/bwrap", ["bwrap"], 0x0) = 0' >"$2"
bwrap traced""",
        work / "scripts" / "ci_egress_audit.sh": f"{record}\nbwrap a-test",
    }
    for path, body in stubs.items():
        path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        path.chmod(0o755)
    done = subprocess.run(
        ["bash", "-e", "-c", script],
        cwd=work,
        env={
            "PATH": f"{programs}:/usr/bin:/bin",
            "HOME": str(home),
            "RAGON_BIN": str(programs),
            "RUNNER_TEMP": str(tmp_path),
        },
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    return done, log.read_text(encoding="utf-8")


@linux_only
@pytest.mark.parametrize(("workflow", "job", "name", "does"), STEPS)
def test_the_step_lets_bubblewrap_and_nothing_else_make_a_user_namespace(
    tmp_path: Path, workflow: str, job: str, name: str, does: str
) -> None:
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert f"{RULE}=0" not in log, "the step turns the rule off for the whole runner"
    assert done.returncode == 0, log + done.stderr
    # The profile is loaded and tried out before what the step is there for.
    order = [
        "sudo apparmor_parser -r /etc/apparmor.d/ragon-bwrap",
        "bwrap --ro-bind",
        f"sysctl -n {RULE}",
        does,
    ]
    assert [log.index(words) for words in order] == sorted(log.index(words) for words in order)


@linux_only
@pytest.mark.parametrize(("workflow", "job", "name", "does"), STEPS)
def test_a_profile_that_does_not_load_ends_the_step(
    tmp_path: Path, workflow: str, job: str, name: str, does: str
) -> None:
    done, log = _run(tmp_path, workflow, job, name, profile_loads=False)
    assert done.returncode != 0
    assert does not in log


@linux_only
@pytest.mark.parametrize("rule", ["0", None], ids=["disabled", "unreadable"])
@pytest.mark.parametrize(("workflow", "job", "name", "does"), STEPS)
def test_a_runner_without_the_rule_ends_the_step(
    tmp_path: Path, workflow: str, job: str, name: str, does: str, rule: str | None
) -> None:
    # The profile loads and bwrap starts on such a runner too: only the rule itself tells (#4269).
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True, rule=rule)
    assert done.returncode != 0, log
    assert does not in log
    assert "::error::" in done.stdout + done.stderr


def test_no_other_step_turns_the_rule_off_for_the_whole_runner() -> None:
    off = {
        (path.name, job, step.get("name"))
        for path in sorted(WORKFLOWS.glob("*.y*ml"))
        for job, step in _steps(path)
        if f"{RULE}=0" in step.get("run", "")
    }
    assert off == STILL_OFF
