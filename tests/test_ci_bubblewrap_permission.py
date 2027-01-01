"""A CI step that runs bubblewrap gives the permission to bubblewrap alone (tracker #4269).

Ubuntu refuses a program without an AppArmor profile the user namespace bubblewrap needs. Turning the
rule off with sysctl does it for the whole runner and every later step. Each step runs here on a
stand-in runner that refuses bwrap until its profile is loaded.
"""

import contextlib
import os
import signal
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

CODE_INDEX = (
    "release-build.yml",
    "ragon",
    "Install the code indexers and their sandbox",
    "ragon-admin code setup",
)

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
    (
        "release-build.yml",
        "desktop",
        "The sandbox the launcher runs under",
        ("bwrap",),
        None,
    ),
    (
        "release-build.yml",
        "ragon",
        "Test model load stops the code index",
        ("bwrap",),
        "tests/test_code_index.py::test_model_load_stops_a_running_code_index",
    ),
    (
        "release-dry-run.yml",
        "codex-tests",
        "User service manager and bubblewrap",
        ("bwrap",),
        "sudo loginctl enable-linger",
    ),
    (
        "unrun-tests.yml",
        "built-ragon",
        "b-file-01 ragon docs add / reindex / remove (tracker 23)",
        ("bwrap",),
        "npx vitest run src/real-ragon.test.ts",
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
    folders = (
        programs,
        work / "scripts/ci",
        work / "scripts/qa",
        work / "ragon-docs-rs",
        work / "desktop/electron",
        home / ".cargo/bin",
        export,
        tmp_path / "jdk/bin",
    )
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
    probe_pid = tmp_path / "probe.pid"
    refuse_probe_signal = probe_pid.exists()
    save_pid = f'echo "$$" >"{probe_pid}"; ' if refuse_probe_signal else ""
    program = f'''{record}
if [ "$1" = --help ]; then {save_pid}echo usage; exit; fi
test -e "{loaded}/{{0}}"'''
    # What the kernel says confines a running program: the image's profile (`_image`), ours once it
    # is loaded, or none. An empty answer is a label that cannot be read.
    kernel = f'''case "$1" in
    /proc/*/attr/apparmor/current) read -r n <"${{1%/attr/*}}/comm" ;;
    *) exec /usr/bin/cat "$@" ;;
esac
if [ -e "{tmp_path}/image-$n" ]; then exec /usr/bin/cat "{tmp_path}/image-$n"; fi
if [ -e "{loaded}/$n" ]; then echo "ragon-$n (unconfined)"; else echo unconfined; fi'''
    # What the runner says of its rule; None is a runner that cannot be read.
    read = "exit 255" if rule is None else f'[ "$*" = "-n {RULE}" ] && echo {rule}'
    stubs = {
        programs / "sysctl": f"{record}\n{read}",
        programs / "bwrap": program.format("bwrap"),
        programs / "unshare": program.format("unshare"),
        programs / "cat": kernel,
        programs / "sudo": f"""{record}
case "$1" in
    tee) cat >"{apparmor}/$(basename "$2")" ;;
    apparmor_parser) {load if profile_loads else "exit 1"} ;;
esac""",
        programs / "python": python,
        programs / "pip": record,
        programs / "curl": record,
        programs / "sha256sum": "cat >/dev/null",
        home / ".cargo/bin/rustup": record,
        tmp_path / "jdk/bin/java": record,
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
        # The index crate's own tests run before the step installs bubblewrap.
        home
        / ".cargo/bin/cargo": f'{record}\ncase "$*" in *"--test index") ;; *) bwrap a-test ;; esac',
        programs / "npm": record,
        programs / "npx": f"{record}\nbwrap a-test",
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
            "RAGON_DIR": str(programs),
            "GITHUB_ENV": str(tmp_path / "github-env"),
            "RUNNER_TEMP": str(tmp_path),
            "APPARMOR_DIR": str(apparmor),
            **({"BASH_FUNC_kill%%": "() { return 1; }"} if refuse_probe_signal else {}),
            "JAVA_HOME_17_X64": str(tmp_path / "jdk"),
        },
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    return done, log.read_text(encoding="utf-8")


def _image(tmp_path: Path, program: str, label: str, *, starts: bool) -> None:
    """The image's own profile confines the program, as the kernel tells it."""
    (tmp_path / f"image-{program}").write_text(label, encoding="utf-8")
    if starts:
        (tmp_path / "loaded").mkdir(exist_ok=True)
        (tmp_path / "loaded" / program).touch()


@linux_only
def test_the_probe_exits_when_sigterm_is_refused(tmp_path: Path) -> None:
    _image(tmp_path, "bwrap", "bwrap (enforce)\n", starts=True)
    workflow, job, name, _ = STEPS[0]
    probe_pid = tmp_path / "probe.pid"
    probe_pid.touch()
    try:
        done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
        if done.returncode != 0:
            pytest.fail(log + done.stdout + done.stderr)
        pid = int(probe_pid.read_text(encoding="utf-8"))
        assert not Path(f"/proc/{pid}").exists(), "the help probe stayed blocked after the step"
    finally:
        saved_pid = probe_pid.read_text(encoding="utf-8").strip()
        if saved_pid and Path(f"/proc/{saved_pid}").exists():
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(saved_pid), signal.SIGKILL)


@linux_only
@pytest.mark.parametrize(("workflow", "job", "name", "does"), STEPS)
def test_the_step_lets_bubblewrap_and_nothing_else_make_a_user_namespace(
    tmp_path: Path, workflow: str, job: str, name: str, does: str
) -> None:
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert f"{RULE}=0" not in log, "the step turns the rule off for the whole runner"
    assert done.returncode == 0, log + done.stderr
    # The profile is loaded and tried out before what the step is there for.
    assert (
        log.index(f"sudo apparmor_parser -r {tmp_path}/apparmor.d/ragon-bwrap")
        < log.rindex("bwrap --ro-bind")
        < log.index(f"sysctl -n {RULE}")
        < log.index(does)
    )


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
    apparmor = tmp_path / "apparmor.d"
    apparmor.mkdir()
    _image(tmp_path, "bwrap", "bwrap (enforce)\n", starts=True)
    (apparmor / "bwrap-userns-restrict").write_text(
        "profile bwrap /usr/bin/bwrap flags=(attach_disconnected) {\n}\n", encoding="utf-8"
    )
    # The real folder has subfolders too.
    (apparmor / "abstractions").mkdir()
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode == 0, log + done.stdout + done.stderr
    assert "ragon-bwrap" not in log
    assert does is None or does in log


@linux_only
@pytest.mark.parametrize(("workflow", "job", "name", "does"), [*STEPS, CODE_INDEX])
def test_the_step_reuses_the_images_bubblewrap_profile(
    tmp_path: Path, workflow: str, job: str, name: str, does: str
) -> None:
    _image(tmp_path, "bwrap", "bwrap (enforce)\n", starts=True)
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)

    assert done.returncode == 0, log + done.stdout + done.stderr
    assert does in log
    assert "ragon-bwrap" not in log


# Profiles that name a program and do not attach to it when a step starts it.
NOT_ATTACHED = {
    # Ubuntu 26.04's sbuild profiles have this one.
    "rule": "profile sbuild /usr/bin/sbuild {{\n  /usr/bin/{0} ix,\n}}\n",
    "rule over two lines": "profile sbuild /usr/bin/sbuild {{\n  /usr/bin/{0}\n    ix,\n}}\n",
    "rule with a comment": "profile sbuild /usr/bin/sbuild {{\n  /usr/bin/{0} # {{\n    ix,\n}}\n",
    "child profile": "profile sbuild /usr/bin/sbuild {{\n  profile child /usr/bin/{0} {{\n  }}\n}}\n",
    "hat": "profile sbuild /usr/bin/sbuild {{\n  ^/usr/bin/{0} {{\n  }}\n}}\n",
}
# Headers of a profile that does.
ATTACHED = {
    "named": "profile {0} /usr/bin/{0} flags=(attach_disconnected,mediate_deleted) {{",
    "xattrs": "profile {0} /usr/bin/{0} xattrs=(user.a=b) flags=(complain) {{",
    "path only": "/usr/bin/{0} (complain) {{ # the image's own",
    "no space": "/usr/bin/{0}{{",
    "brace on the next line": "profile {0} /usr/bin/{0} flags=(unconfined) # the image's own\n{{",
    "no name": "profile /usr/bin/{0} flags=(unconfined) {{",
    "quoted path": 'profile {0} "/usr/bin/{0}" flags=(unconfined) {{',
    "alternatives": "profile tools /usr/bin/{{bwrap,unshare}} {{",
    "glob": "profile tools /usr/bin/*{0}* {{",
    "variable": "@{{TOOL}}=/usr/bin/{0}\nprofile tools @{{TOOL}} {{",
    "quoted name": 'profile "the tools" /usr/bin/{0} {{',
    "path on the next line": "profile tools\n  /usr/bin/{0} {{",
}


@linux_only
@pytest.mark.parametrize("form", NOT_ATTACHED)
@pytest.mark.parametrize("case", SHARED)
def test_a_profile_that_only_names_the_program_is_not_its_own(
    tmp_path: Path, case: tuple, form: str
) -> None:
    workflow, job, name, programs, does = case
    profiles = tmp_path / "apparmor.d"
    profiles.mkdir()
    for program in programs:
        text = NOT_ATTACHED[form].format(program)
        (profiles / f"sbuild-{program}").write_text(text, encoding="utf-8")
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode == 0, log + done.stdout + done.stderr
    loaded = [line.split("/")[-1] for line in log.splitlines() if "apparmor_parser" in line]
    assert loaded == [f"ragon-{program}" for program in programs]
    assert does is None or does in log


@linux_only
@pytest.mark.parametrize("starts", [True, False], ids=["starts", "refused"])
@pytest.mark.parametrize("form", ATTACHED)
def test_a_profile_of_the_image_stays_the_only_one(tmp_path: Path, form: str, starts: bool) -> None:
    workflow, job, name, programs, _ = SHARED[0]
    profiles = tmp_path / "apparmor.d"
    profiles.mkdir()
    for program in programs:
        text = ATTACHED[form].format(program) + "\n  userns,\n}\n"
        (profiles / f"image-{program}").write_text(text, encoding="utf-8")
        _image(tmp_path, program, "tools (enforce)\n", starts=starts)
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert "sudo tee" not in log
    assert "apparmor_parser" not in log
    assert (done.returncode == 0) == starts, log + done.stdout + done.stderr
    assert starts or "tools (enforce)" in done.stderr


@linux_only
@pytest.mark.parametrize("case", SHARED)
def test_a_label_that_cannot_be_read_ends_the_step(tmp_path: Path, case: tuple) -> None:
    workflow, job, name, _, does = case
    _image(tmp_path, "bwrap", "", starts=True)
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode != 0, log
    assert "sudo tee" not in log
    assert "apparmor_parser" not in log
    assert "bwrap --ro-bind" not in log
    assert does is None or does not in log
    assert "::error::" in done.stdout + done.stderr


@linux_only
def test_a_loaded_profile_that_does_not_confine_the_program_ends_the_step(tmp_path: Path) -> None:
    workflow, job, name, *_ = SHARED[0]
    _image(tmp_path, "bwrap", "unconfined\n", starts=False)
    done, log = _run(tmp_path, workflow, job, name, profile_loads=True)
    assert done.returncode != 0, log
    assert "runs as unconfined, not under ragon-bwrap" in done.stderr
    assert "sysctl" not in log


def test_no_step_adds_a_bubblewrap_profile_without_asking_whether_it_needs_one() -> None:
    """One duplicate on a runner breaks every later step of the same job (tracker #4472)."""
    unasked = {
        (path.name, job, step.get("name"))
        for path in sorted(WORKFLOWS.glob("*.y*ml"))
        for job, step in _steps(path)
        if "/etc/apparmor.d/ragon-bwrap" in step.get("run", "")
        and "if ! sandboxed; then" not in step["run"]
    }
    assert unasked == set()


def test_no_step_turns_the_rule_off_for_the_whole_runner() -> None:
    off = {
        (path.name, job, step.get("name"))
        for path in sorted(WORKFLOWS.glob("*.y*ml"))
        for job, step in _steps(path)
        if f"{RULE}=0" in step.get("run", "")
    }
    assert off == set()
