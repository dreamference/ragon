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

# Steps that ask scripts/ci/userns_profiles.sh: workflow, job, step, the programs that get a profile,
# and the words of the command the step is there for (None: the step only prepares later ones).
SHARED = [
    (
        "release-build.yml",
        "test",
        "Install the programs the remote tests run",
        ("bwrap", "unshare"),
        None,
    ),
    (
        "release-build.yml",
        "ragon",
        "Enable bubblewrap for sandbox tests",
        ("bwrap", "unshare"),
        None,
    ),
    (
        "release-build.yml",
        "ragon",
        "Workspace-write sandbox against the built ragon",
        ("bwrap",),
        "cargo test --release -p ragon-launcher --test sandbox_workspace_write",
    ),
    (
        "release-build.yml",
        "ragon",
        "Check /airgapped on cuts network in the Linux sandbox",
        ("bwrap",),
        "post_build_airgapped_sandbox_network.sh",
    ),
    (
        "release-build.yml",
        "ragon",
        "Check /airgapped on masks host control sockets in the sandbox",
        ("bwrap",),
        "post_build_sandbox_host_sockets.sh",
    ),
    (
        "unrun-tests.yml",
        "built-ragon",
        "a-cli-01 Codex suite on the patched tree (ragon-admin codex test)",
        ("bwrap", "unshare"),
        "ragon-admin codex test",
    ),
    (
        "unrun-tests.yml",
        "built-ragon",
        "b-node-04 ragon-admin node run through serve-job (tracker 35)",
        ("bwrap",),
        "python -m pytest tests/test_node_run_through_serve_job.py",
    ),
]
SCRIPT = "scripts/ci/userns_profiles.sh"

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
    log, apparmor, loaded = (tmp_path / part for part in ("log", "apparmor.d", "loaded"))
    log.touch()
    export = home / ".cache/dreamference/ragon-codex/src/codex-rs"
    folders = (programs, work / "scripts/ci", work / "scripts/qa", home / ".cargo/bin", export)
    for folder in (*folders, apparmor, loaded):
        folder.mkdir(parents=True, exist_ok=True)
    if (ROOT / SCRIPT).exists():
        (work / SCRIPT).write_text((ROOT / SCRIPT).read_text(encoding="utf-8"), encoding="utf-8")
    record = f'echo "$(basename "$0") $*" >>"{log}"'
    load = (
        'n="$(basename "$3")"; n="${n#ragon-}"; '
        f'grep -q "^profile ragon-$n /usr/bin/$n " "{apparmor}/ragon-$n" && touch "{loaded}/$n"'
    )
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
        programs / "bwrap": f'{record}\ntest -e "{loaded}/bwrap"',
        programs / "unshare": f'{record}\ntest -e "{loaded}/unshare"',
        programs / "sudo": f"""{record}
case "$1" in
    tee) cat >"{apparmor}/$(basename "$2")" ;;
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
        work / "scripts/qa/post_build_airgapped_sandbox_network.sh": record,
        work / "scripts/qa/post_build_sandbox_host_sockets.sh": record,
        home / ".cargo/bin/cargo": f"{record}\nbwrap a-test",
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
            "APPARMOR_DIR": str(apparmor),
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


@linux_only
@pytest.mark.parametrize("case", SHARED)
def test_the_shared_step_gives_each_of_its_programs_a_profile_and_reads_the_rule(
    tmp_path: Path, case: tuple
) -> None:
    workflow, job, name, programs, does = case
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert f"{RULE}=0" not in log, "the step turns the rule off for the whole runner"
    assert done.returncode == 0, log + done.stdout + done.stderr
    loaded = [line.split("/")[-1] for line in log.splitlines() if "apparmor_parser" in line]
    assert loaded == [f"ragon-{program}" for program in programs]
    order = [f"sudo apparmor_parser -r {tmp_path}/apparmor.d/ragon-{programs[-1]}"]
    order += [f"sysctl -n {RULE}"] + ([does] if does else [])
    assert [log.index(words) for words in order] == sorted(log.index(words) for words in order)


@linux_only
@pytest.mark.parametrize("case", SHARED)
def test_a_shared_step_whose_profile_does_not_load_ends(tmp_path: Path, case: tuple) -> None:
    workflow, job, name, _, does = case
    done, log = _run(tmp_path, workflow, job, name, profile_loads=False)
    assert done.returncode != 0, log
    assert does is None or does not in log


@linux_only
@pytest.mark.parametrize("rule", ["0", None], ids=["disabled", "unreadable"])
@pytest.mark.parametrize("case", SHARED)
def test_a_shared_step_on_a_runner_without_the_rule_ends(
    tmp_path: Path, case: tuple, rule: str | None
) -> None:
    workflow, job, name, _, does = case
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True, rule=rule)
    assert done.returncode != 0, log
    assert does is None or does not in log
    assert "::error::" in done.stdout + done.stderr


@linux_only
@pytest.mark.parametrize("case", SHARED)
def test_a_program_the_image_has_a_profile_for_gets_no_second_one(
    tmp_path: Path, case: tuple
) -> None:
    workflow, job, name, _, does = case
    # AppArmor attaches neither of two profiles for one path (Ubuntu 26.04 brings one for bwrap).
    apparmor, loaded = tmp_path / "apparmor.d", tmp_path / "loaded"
    for folder in (apparmor, loaded):
        folder.mkdir()
    (apparmor / "bwrap-userns-restrict").write_text(
        "profile bwrap /usr/bin/bwrap flags=(attach_disconnected) {\n}\n", encoding="utf-8"
    )
    (loaded / "bwrap").touch()
    # The real folder has subfolders too.
    (apparmor / "abstractions").mkdir()
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode == 0, log + done.stdout + done.stderr
    assert "ragon-bwrap" not in log
    assert does is None or does in log


@linux_only
@pytest.mark.parametrize("case", SHARED)
def test_a_rule_that_names_the_program_is_not_its_profile(tmp_path: Path, case: tuple) -> None:
    workflow, job, name, programs, does = case
    # Ubuntu 26.04 lets its sbuild profiles start unshare; none of them attaches to unshare itself.
    profiles = tmp_path / "apparmor.d"
    profiles.mkdir()
    (profiles / "sbuild").write_text(
        "profile sbuild /usr/bin/sbuild flags=(attach_disconnected mediate_deleted) {\n"
        "  /usr/bin/unshare ix,\n  /usr/bin/bwrap ix, # {\n  userns,\n}\n",
        encoding="utf-8",
    )
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode == 0, log + done.stdout + done.stderr
    loaded = [line.split("/")[-1] for line in log.splitlines() if "apparmor_parser" in line]
    assert loaded == [f"ragon-{program}" for program in programs]
    assert does is None or does in log


@linux_only
@pytest.mark.parametrize(
    "header",
    [
        "profile {0} /usr/bin/{0} flags=(attach_disconnected,mediate_deleted) {{",
        "profile {0} /usr/bin/{0} xattrs=(user.a=b) flags=(attach_disconnected mediate_deleted) {{",
        "/usr/bin/{0} (complain) {{ # the image's own",
        "/usr/bin/{0}{{",
        "profile /usr/bin/{0} flags=(unconfined) {{",
        'profile {0} "/usr/bin/{0}" flags=(unconfined) {{',
        '"/usr/bin/{0}" {{',
        "profile {0} /usr/bin/{0}\n{{",
        "profile {0} /usr/bin/{0} flags=(unconfined) # the image's own\n{{",
    ],
)
def test_every_form_of_an_image_profile_header_counts(tmp_path: Path, header: str) -> None:
    workflow, job, name, programs, _ = SHARED[0]
    apparmor, loaded = tmp_path / "apparmor.d", tmp_path / "loaded"
    for folder in (apparmor, loaded):
        folder.mkdir()
    for program in programs:
        (apparmor / f"image-{program}").write_text(
            header.format(program) + "\n  userns,\n}\n", encoding="utf-8"
        )
        (loaded / program).touch()
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode == 0, log + done.stdout + done.stderr
    assert "sudo tee" not in log
    assert "apparmor_parser" not in log


@linux_only
@pytest.mark.parametrize("with_match", [False, True])
@pytest.mark.parametrize("case", SHARED)
def test_incomplete_profile_scan_ends_step(tmp_path: Path, case: tuple, with_match: bool) -> None:
    workflow, job, name, _, does = case
    profiles = tmp_path / "apparmor.d"
    profiles.mkdir()
    # A dangling link gives real grep a read error even when the tests run as root.
    (profiles / "unreadable").symlink_to(profiles / "missing")
    if with_match:
        (profiles / "image-profile").write_text("/usr/bin/bwrap {\n}\n", encoding="utf-8")
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode != 0, log
    assert "sudo tee" not in log
    assert "apparmor_parser" not in log
    assert "bwrap --ro-bind" not in log
    assert does is None or does not in log
    assert "::error::" in done.stdout + done.stderr


def test_no_step_turns_the_rule_off_for_the_whole_runner() -> None:
    off = {
        (path.name, job, step.get("name"))
        for path in sorted(WORKFLOWS.glob("*.y*ml"))
        for job, step in _steps(path)
        if f"{RULE}=0" in step.get("run", "")
    }
    assert off == set()
