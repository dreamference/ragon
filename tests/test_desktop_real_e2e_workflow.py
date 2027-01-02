"""Audit rows 47 and 114: Release runs the packaged desktop app against the real ragon.

The stand-in specs (desktop/electron/e2e/stand-in.ts) answer any unknown JSON-RPC method with an empty
list and ignore unknown flags. The workflow must run the `real-*.e2e.ts` specs on what `npm run make`
built, with the sandbox profile and a display, and fail when they do not run in full.
"""

import hashlib
import importlib.util
import json
import os
import re
import ssl
import subprocess
import sys
import time
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
E2E = ROOT / "desktop" / "electron" / "e2e"
STEP = "Packaged app against the real ragon"
APPROVAL_STEP = "Packaged command approval gate (shellApprovalDeny)"
REVIEW_STEP = "Packaged command review settings (desktop_review_settings)"
MCP_STEP = "Packaged MCP server sign-in (desktop_mcp_signin)"


def desktop_steps() -> list[dict]:
    jobs = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
    )["jobs"]
    return jobs["desktop"]["steps"]


def names(steps: list[dict]) -> list[str]:
    return [step.get("name", "") for step in steps]


def test_the_packaged_app_runs_after_make_and_before_the_deb_check():
    order = names(desktop_steps())
    assert STEP in order
    assert (
        order.index("Build the app")
        < order.index(STEP)
        < order.index(APPROVAL_STEP)
        < order.index("ragon-app answers after an install")
    )


def test_the_step_runs_the_real_spec_on_the_made_package_under_the_sandbox_profile_and_demands_every_spec():
    step = next(s for s in desktop_steps() if s.get("name") == STEP)
    script = step["run"]
    assert step["working-directory"] == "desktop/electron"
    assert (
        "RAGON_REAL_E2E=1 xvfb-run -a npx playwright test -c e2e/playwright.config.ts "
        r"'real-(?!gate-approval\.).*\.e2e\.ts$'"
    ) in script
    # The package's own sandbox profile is installed, and the app is not run with --no-sandbox.
    assert "install-sandbox-profile.sh" in script and "--no-sandbox" not in script
    # The bundled ragon is the one the build made (resources/ragon), checked before the specs start.
    assert "resources/ragon" in script
    # The command review spec has its own opt-in (RAGON_REVIEW_E2E_APP), which this step does not set.
    assert "RAGON_REVIEW_E2E_APP" not in script and "RAGON_REVIEW_E2E_APP" not in step.get(
        "env", {}
    )
    # Every spec of every real-*.e2e.ts file must pass, counted from the files; a skip is a failure.
    # The command review and real-node specs have their own opt-in and the approval specs their own step.
    count = re.search(r"^\s*(expected=.*)$", script, re.M)
    assert count, script
    counted = subprocess.run(
        ["bash", "-c", f'{count[1]}; echo "$expected"'],
        cwd=E2E.parent,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    own_step = (
        "real-command-review.e2e.ts",
        "real-gate-approval.e2e.ts",
        "real-node.e2e.ts",
    )
    specs = [s for s in E2E.glob("real-*.e2e.ts") if s.name not in own_step]
    assert E2E / "real-work-stop-revert.e2e.ts" in specs
    assert int(counted) == sum(
        len(re.findall(r"^\s*test\(", spec.read_text(encoding="utf-8"), re.M)) for spec in specs
    )
    # A case that is there only with a switch of its own does not count: this step would wait for it.
    switched = re.compile(r"^if \(process\.env\.\w+ === [^\n]*\{\n(?:(?!\}).*\n)*?\s*test\(", re.M)
    assert [s.name for s in specs if switched.search(s.read_text(encoding="utf-8"))] == []
    # The guard is a command, not the words of an echo: a grep that fails the step on a skip or a failure.
    assert re.search(
        r"^\s*if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real\.log; then .*exit 1",
        script,
        re.M,
    ), script
    assert re.search(
        r'^\s*grep -Eq "\^ \+\$expected passed\(\[\[:space:\]\]\|\$\)" e2e-real\.log \|\| .*exit 1',
        script,
        re.M,
    ), script


def test_the_stand_in_run_leaves_the_packaged_app_specs_to_their_own_step():
    # Otherwise the earlier "Electron e2e specs" step reports them skipped and its skip guard fails the job.
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    step = next(s for s in desktop_steps() if s.get("name") == "Electron e2e specs")
    for variable, spec in (
        ('RAGON_REAL_E2E === "1"', r"real-(?!command-review\.|node\.).*"),
        ('RAGON_E2E_REAL_NODE === "1"', "real-node"),
        ("RAGON_E2E_DEB", "os-menu"),
    ):
        line = f"...(process.env.{variable} ? [] : [/{spec}\\.e2e\\.ts$/]),"
        assert line in config, spec
        name = variable.split()[0]
        assert name not in step.get("env", {}) and name not in step["run"]


def test_the_approval_gate_selects_its_packaged_spec_and_requires_every_case():
    step = next(s for s in desktop_steps() if s.get("name") == APPROVAL_STEP)
    script = step["run"]
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    assert re.search(
        r"^RAGON_REAL_E2E=1 xvfb-run -a npx playwright test "
        r"-c e2e/playwright\.config\.ts real-gate-approval 2>&1 \| tee e2e-real-approval\.log$",
        script,
        re.M,
    )
    spec = (E2E / "real-gate-approval.e2e.ts").read_text(encoding="utf-8")
    expected = len(re.findall(r"^\s*test\(", spec, re.M))
    assert expected > 0
    assert re.search(
        rf"^grep -Eq '\^ \+{expected} passed' e2e-real-approval\.log \|\| .*exit 1",
        script,
        re.M,
    )
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-approval\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_command_review_step_runs_its_packaged_spec_and_requires_both_switch_states():
    steps = desktop_steps()
    order = names(steps)
    # After the step that installs the package's sandbox profile.
    assert order.index(STEP) < order.index(REVIEW_STEP)
    step = steps[order.index(REVIEW_STEP)]
    script = step["run"]
    assert "if" not in step and not step.get("continue-on-error")
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    assert re.search(
        r'^RAGON_REVIEW_E2E_APP="\$app" xvfb-run -a npx playwright test '
        r"-c e2e/playwright\.config\.ts real-command-review 2>&1 \| tee e2e-real-review\.log$",
        script,
        re.M,
    )
    spec = (E2E / "real-command-review.e2e.ts").read_text(encoding="utf-8")
    assert "for (const enabled of [true, false])" in spec
    assert len(re.findall(r"^\s*test\(", spec, re.M)) == 1
    assert re.search(r"^grep -Eq '\^ \+2 passed' e2e-real-review\.log \|\| .*exit 1", script, re.M)
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-review\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_mcp_sign_in_step_runs_its_packaged_spec_and_requires_every_case():
    steps = desktop_steps()
    order = names(steps)
    # After the step that installs the package's sandbox profile.
    assert order.index(STEP) < order.index(MCP_STEP)
    step = steps[order.index(MCP_STEP)]
    script = step["run"]
    assert "if" not in step and not step.get("continue-on-error")
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    # The spec signs in with a browser of its own, which this step installs.
    assert script.index("npx playwright install --with-deps chromium") < script.index(
        "playwright test"
    )
    assert re.search(
        r'^RAGON_MCP_SIGNIN_E2E=1 RAGON_GATE_APP="\$app" xvfb-run -a npx playwright test '
        r"-c e2e/playwright\.config\.ts 2>&1 \| tee e2e-real-mcp\.log$",
        script,
        re.M,
    )
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    assert r'testMatch: process.env.RAGON_MCP_SIGNIN_E2E === "1" ? /mcp-signin\.e2e\.ts$/' in config
    expected = len(
        re.findall(r"^\s*test\(", (E2E / "mcp-signin.e2e.ts").read_text(encoding="utf-8"), re.M)
    )
    assert expected > 0
    assert re.search(
        rf"^grep -Eq '\^ \+{expected} passed' e2e-real-mcp\.log \|\| .*exit 1", script, re.M
    )
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-mcp\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_approval_spec_runs_only_in_its_own_packaged_step():
    # Keep the original packaged smoke cases and the approval cases on separate pass guards.
    step = next(s for s in desktop_steps() if s.get("name") == STEP)
    selector = re.search(r"playwright test -c e2e/playwright\.config\.ts '([^']+)'", step["run"])[1]
    spec = E2E / "real-gate-approval.e2e.ts"
    assert spec.is_file() and not re.search(selector, spec.name)
    assert re.search(selector, "real-app.e2e.ts")
    # Stand-in runs (RAGON_REAL_E2E unset) ignore it, so the skip guard of "Electron e2e specs" holds.
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    ignored = re.search(r'RAGON_REAL_E2E === "1" \? \[\] : \[/(.+?)/\]', config)[1]
    assert re.search(ignored, spec.name) and re.search(ignored, "real-app.e2e.ts")
    assert re.search(
        r"^test\.skip\(process\.env\.RAGON_REAL_E2E !== \"1\"",
        spec.read_text(encoding="utf-8"),
        re.M,
    )
    # Both new tracked files added by #292 carry explicit @dreamference/desktop CODEOWNERS lines.
    codeowners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    assert re.search(
        r"^/desktop/electron/e2e/real-gate-approval\.e2e\.ts\s+@dreamference/desktop\s*$",
        codeowners,
        re.M,
    )
    assert re.search(
        r"^/desktop/electron/src/real-stub\.test\.ts\s+@dreamference/desktop\s*$",
        codeowners,
        re.M,
    )


def test_the_fuse_spec_names_every_fuse_forge_flips():
    flipped = set(
        re.findall(
            r"\[FuseV1Options\.(\w+)\]",
            (ROOT / "desktop" / "electron" / "forge.config.js").read_text(encoding="utf-8"),
        )
    )
    spec = (E2E / "real-app.e2e.ts").read_text(encoding="utf-8")
    assert flipped and all(f'{name}: state("{name}")' in spec for name in flipped), flipped


def test_no_real_node_case_is_parked_so_the_real_node_run_skips_nothing():
    spec = (E2E / "real-node.e2e.ts").read_text(encoding="utf-8")
    # A parked case names itself; the file's own opt-in guards pass a condition instead.
    assert not re.findall(r"""^\s*test\.(?:fixme|skip)\(\s*["'`].*$""", spec, re.M)
    assert len(re.findall(r"^\s*test\(", spec, re.M)) == 3


@pytest.mark.skipif(sys.platform != "linux", reason="the scratch HOME isolates Linux only")
def test_the_real_node_gate_is_reached_over_https_as_a_node_with_accounts_is(tmp_path):
    # The shipped launcher signs in to a node with accounts over HTTPS only.
    env = {**os.environ, "HOME": str(tmp_path), "PYTHONPATH": str(ROOT)}
    gate = subprocess.Popen(
        [sys.executable, str(E2E / "real" / "gate.py"), str(tmp_path)],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        port = json.loads(gate.stdout.readline())["port"]
        # Where a client on the node looks; every generation of the certificate keeps a copy too.
        ca = tmp_path / ".local" / "share" / "dreamference" / "tls" / "ca.pem"
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=str(ca))),
        )
        with opener.open(f"https://127.0.0.1:{port}/ragon/v1/info", timeout=30) as answer:
            assert json.load(answer)["accounts"] is True
    finally:
        gate.stdin.close()
        gate.kill()
        gate.wait(timeout=30)


def release_jobs() -> dict:
    workflow = ROOT / ".github" / "workflows" / "release-build.yml"
    return yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]


def spec_cases(name: str) -> int:
    return len(re.findall(r"^\s*test\(", (E2E / name).read_text(encoding="utf-8"), re.M))


RELEASE = ROOT / ".github" / "workflows" / "release.yml"
GATE_SCRIPT = ROOT / "scripts" / "desktop_ask_release_gate.py"
ASK_HEAD = "a" * 40
MOVED_HEAD = "b" * 40
PROVEN = b"the package the proof ran on"
REBUILT = b"the same commit, built again"
REHEARSAL = {
    "head_repository": {"full_name": "o/r"},
    "repository": {"full_name": "o/r"},
    "event": "workflow_dispatch",
    "path": ".github/workflows/release.yml",
    "head_sha": ASK_HEAD,
    "conclusion": "success",
}


def ask_receipt(**changed: str) -> str:
    fields = {
        "issue": "6896",
        "version": "1.2.3",
        "head": ASK_HEAD,
        "run": "77",
        "arch": "amd64",
        "sha256": hashlib.sha256(PROVEN).hexdigest(),
    }
    result = changed.pop("result", "PASS")
    words = [f"{key}={value}" for key, value in {**fields, **changed}.items()]
    return " ".join(["DESKTOP_ASK_RELEASE_RECEIPT", result, *words])


def workflow_steps(job: str) -> list[dict]:
    return yaml.safe_load(RELEASE.read_text(encoding="utf-8"))["jobs"][job]["steps"]


def ask_step(job: str, command: str) -> dict:
    """The one step of release.yml's `job` that runs `command` of the gate script."""
    steps = [
        step
        for step in workflow_steps(job)
        if re.search(rf"desktop_ask_release_gate\.py {command}\b", step.get("run", ""))
    ]
    assert len(steps) == 1, (
        f"release.yml's job {job} has no step for the desktop Ask proof ({command})"
    )
    (step,) = steps
    assert step["if"] == "${{ !inputs.draft }}" and "continue-on-error" not in step
    return step


def outgoing(tmp_path: Path, amd64: bytes, version: str = "1.2.3") -> dict[str, Path]:
    """The release job's working directory: its checkout in `source`, the packages in `artifacts`."""
    (tmp_path / "source").symlink_to(ROOT, target_is_directory=True)
    made = {}
    for arch, content in (("amd64", amd64), ("arm64", b"arm64 rebuilt")):
        made[arch] = tmp_path / "artifacts" / "deb" / arch / f"ragon_{version}_{arch}.deb"
        made[arch].parent.mkdir(parents=True)
        made[arch].write_bytes(content)
    return made


def run_step(
    step: dict, cwd: Path, receipt: str, *, head: str = ASK_HEAD, version: str = "1.2.3", **env: str
) -> subprocess.CompletedProcess[str]:
    """The step's own command, as the runner starts it, with the receipt in the variable it names."""
    variable = "${{ vars.DESKTOP_ASK_RELEASE_RECEIPT }}"
    assert step["env"]["DESKTOP_ASK_RELEASE_RECEIPT"] == variable
    return subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        cwd=cwd,
        env={
            "PATH": os.environ["PATH"],
            "HOME": str(cwd),
            "TMPDIR": str(cwd),
            "GITHUB_SHA": head,
            "GITHUB_REPOSITORY": "o/r",
            "VERSION": version,
            "DESKTOP_ASK_RELEASE_RECEIPT": receipt,
            **env,
        },
        capture_output=True,
        text=True,
        check=False,
    )


def publication_is_refused(tmp_path: Path, receipt: str, **run: str) -> None:
    """Neither the first job nor the last check before publication lets this receipt pass."""
    outgoing(tmp_path, PROVEN)
    for job, cwd in (("validate", ROOT), ("release", tmp_path)):
        done = run_step(ask_step(job, "check"), cwd, receipt, **run)
        assert done.returncode == 1 and "::error::" in done.stdout, (job, done)


def case_valid(tmp_path: Path) -> None:
    outgoing(tmp_path, PROVEN)
    for job, cwd in (("validate", ROOT), ("release", tmp_path)):
        done = run_step(ask_step(job, "check"), cwd, ask_receipt())
        assert done.returncode == 0, (job, done)
    order = names(workflow_steps("release"))
    final = order.index(ask_step("release", "check")["name"])
    # Nothing that writes an outgoing file comes after the check, and the swap comes before every sum.
    assert final < order.index("Publish GitHub release")
    assert order.index("Write and sign SHA256SUMS") < final
    assert order.index(ask_step("release", "take")["name"]) < order.index(
        "Check the builds' checksums"
    )
    assert str(GATE_SCRIPT.relative_to(ROOT)) in json.dumps(workflow_steps("release")[0])


def case_same_head_wrong_digest(tmp_path: Path) -> None:
    outgoing(tmp_path, REBUILT)
    done = run_step(ask_step("release", "check"), tmp_path, ask_receipt())
    assert done.returncode == 1 and "sha256" in done.stdout, done


def case_ref_moved_after_the_dispatch_was_selected(tmp_path: Path) -> None:
    ask_step("release", "check")
    green = release_on_green()
    repo = green.FakeRepo()
    command, reason = repo.decide(green.load())
    assert command is not None and "main" in command, reason
    # `--ref main` starts at whatever main is by then: the run's own commit is what the check compares.
    publication_is_refused(tmp_path, ask_receipt(), head=MOVED_HEAD)


def case_published_prerelease(tmp_path: Path) -> None:
    # The `if` of both checks names the draft only (ask_step), so a pre-release runs them.
    version = "1.2.3-beta.4"
    outgoing(tmp_path, PROVEN, "1.2.3.beta.4")
    step = ask_step("release", "check")
    good = run_step(step, tmp_path, ask_receipt(version=version), version=version)
    assert good.returncode == 0, good
    for receipt in ("", ask_receipt()):
        assert run_step(step, tmp_path, receipt, version=version).returncode == 1
        early = run_step(ask_step("validate", "check"), ROOT, receipt, version=version)
        assert early.returncode == 1


def fake_gh(
    tmp_path: Path, run: dict, packages: dict[str, bytes], *, rehearsal: bool = True
) -> str:
    """A `gh` for the take step: one workflow run and its packages. Returns the PATH that finds it.

    Every Release run keeps its build's `desktop-bundles-*`; only a rehearsal keeps the candidate too.
    """
    store = tmp_path / "run"
    for name, content in packages.items():
        folders = [f"desktop-bundles-{name.rsplit('_', 1)[1][:-4]}/deb"]
        if rehearsal:
            folders.append("release-candidate/artifacts/deb")
        for folder in folders:
            package = store / folder / name
            package.parent.mkdir(parents=True, exist_ok=True)
            package.write_bytes(content)
    (tmp_path / "run.json").write_text(json.dumps(run), encoding="utf-8")
    gh = tmp_path / "bin" / "gh"
    gh.parent.mkdir()
    gh.write_text(
        "#!/usr/bin/env bash\nset -eu\n"
        'if [[ "$1 $2" == "api repos/o/r/actions/runs/77" ]]; then cat "$HOME/run.json"; exit; fi\n'
        '[[ "$1 $2 $3" == "run download 77" ]]\n'
        "shift 3; into=. found=()\n"
        'while (($#)); do case "$1" in\n'
        "  --dir) into=$2 ;;\n"
        '  --name) found+=("$HOME/run/$2/.") ;;\n'
        '  --pattern) found+=("$HOME"/run/$2) ;;\n'
        "esac; shift 2; done\n"
        '[[ -e "${found[0]}" ]] || { echo "no artifact matches any of the names" >&2; exit 1; }\n'
        'mkdir -p "$into"; cp -r "${found[@]}" "$into"\n',
        encoding="utf-8",
    )
    gh.chmod(0o755)
    return f"{gh.parent}:{os.environ['PATH']}"


def case_the_proven_package_goes_out(tmp_path: Path) -> None:
    made = outgoing(tmp_path, REBUILT)
    packages = {"ragon_1.2.3_amd64.deb": PROVEN, "ragon_1.2.3_arm64.deb": b"arm64 rehearsed"}
    path = fake_gh(tmp_path, REHEARSAL, packages)
    # Twice: a step that runs again after an interruption ends in the same files.
    for _ in range(2):
        done = run_step(ask_step("release", "take"), tmp_path, ask_receipt(), PATH=path)
        assert done.returncode == 0, done
        assert [made["amd64"].read_bytes(), made["arm64"].read_bytes()] == list(packages.values())
    assert run_step(ask_step("release", "check"), tmp_path, ask_receipt()).returncode == 0


def case_an_untrusted_or_replaced_rehearsal(tmp_path: Path) -> None:
    good = {"ragon_1.2.3_amd64.deb": PROVEN, "ragon_1.2.3_arm64.deb": b"arm64 rehearsed"}
    bad: list[tuple[dict, dict[str, bytes]]] = [
        ({"conclusion": "cancelled"}, good),
        ({"conclusion": None}, good),
        ({"head_sha": MOVED_HEAD}, good),
        ({"event": "pull_request"}, good),
        ({"path": ".github/workflows/other.yml"}, good),
        ({"head_repository": {"full_name": "fork/r"}}, good),
        ({}, {**good, "ragon_1.2.3_amd64.deb": REBUILT}),
        ({}, {"ragon_1.2.3_amd64.deb": PROVEN}),
    ]
    # Last, a green Release run that was no rehearsal: everything fits, but it kept no candidate.
    runs = [*((*run, True) for run in bad), ({}, good, False)]
    for number, (changed, packages, rehearsal) in enumerate(runs):
        cwd = tmp_path / str(number)
        cwd.mkdir()
        made = outgoing(cwd, REBUILT)
        path = fake_gh(cwd, {**REHEARSAL, **changed}, packages, rehearsal=rehearsal)
        done = run_step(ask_step("release", "take"), cwd, ask_receipt(), PATH=path)
        assert done.returncode == 1 and "::error::" in done.stdout, (changed, rehearsal, done)
        assert rehearsal or "release-candidate" in done.stdout, done
        # Refused before the first write: no outgoing set with one package of each run.
        assert (
            made["amd64"].read_bytes() == REBUILT and made["arm64"].read_bytes() == b"arm64 rebuilt"
        )
        # So the last check before publication refuses too.
        assert run_step(ask_step("release", "check"), cwd, ask_receipt()).returncode == 1


def record(
    tmp_path: Path, proof: str, *, head: str = ASK_HEAD
) -> tuple[list[str], dict[str, str], Path]:
    """The command that runs a proof on a package and records the receipt, with a stand-in proof."""
    ask_step("release", "check")
    package = tmp_path / "ragon_1.2.3_amd64.deb"
    package.write_bytes(PROVEN)
    script = tmp_path / "proof.sh"
    script.write_text(proof, encoding="utf-8")
    receipt = tmp_path / "receipt"
    command = [sys.executable, str(GATE_SCRIPT), "record", "--version", "1.2.3", "--run", "77"]
    command += ["--deb", str(package), "--out", str(receipt), "--", "bash", str(script)]
    return command, {**os.environ, "RUN_HEAD": head, "TMPDIR": str(tmp_path)}, receipt


PASS_LINE = "echo RUN-RESULT issue=6896 result={} platform=linux-x86_64 head={} needs=model\n"


def case_interrupted_rehearsal(tmp_path: Path) -> None:
    # Stopped after the PASS line and before the proof's own exit: the old receipt is gone, none is new.
    reached = tmp_path / "reached"
    stop = PASS_LINE.format("PASS", ASK_HEAD) + f"touch '{reached}'\nread -r _\n"
    command, env, receipt = record(tmp_path, stop)
    receipt.write_text(ask_receipt(head=MOVED_HEAD), encoding="utf-8")
    running = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        until = time.monotonic() + 30
        while not reached.exists() and time.monotonic() < until:
            time.sleep(0.05)
        assert reached.exists()
    finally:
        running.kill()
        running.wait(timeout=30)
        assert running.stdin is not None
        running.stdin.close()
    assert not receipt.exists()
    # Every proof that does not end in exit 0 with its own PASS line leaves none either.
    for proof in (
        PASS_LINE.format("PASS", ASK_HEAD) + "exit 1\n",
        PASS_LINE.format("FAIL", ASK_HEAD),
        PASS_LINE.format("PASS", MOVED_HEAD),
        PASS_LINE.format("PASS", ASK_HEAD) + "echo more\n",
        "true\n",
    ):
        command, env, receipt = record(tmp_path, proof)
        assert subprocess.run(command, env=env, capture_output=True, check=False).returncode == 1
        assert not receipt.exists(), proof
    # The next whole proof records it.
    command, env, receipt = record(tmp_path, PASS_LINE.format("PASS", ASK_HEAD))
    subprocess.run(command, env=env, check=True, capture_output=True)
    assert receipt.read_text(encoding="utf-8") == ask_receipt() + "\n"


def case_package_replaced_during_the_proof(tmp_path: Path) -> None:
    # The second actor writes over the package between the proof's start and the receipt.
    package = tmp_path / "ragon_1.2.3_amd64.deb"
    swap = f"printf other > '{package}'\nsha256sum \"$RAGON_RELEASE_DEB\" > '{tmp_path}/tested'\n"
    command, env, receipt = record(tmp_path, swap + PASS_LINE.format("PASS", ASK_HEAD))
    subprocess.run(command, env=env, check=True, capture_output=True)
    assert package.read_bytes() == b"other"
    tested = (tmp_path / "tested").read_text(encoding="utf-8").split()[0]
    assert (
        tested == hashlib.sha256(PROVEN).hexdigest() and f"sha256={tested}" in receipt.read_text()
    )


def case_unproven_draft_has_no_publication_path(tmp_path: Path) -> None:
    ask_step("release", "check")
    steps = workflow_steps("release")
    text = RELEASE.read_text(encoding="utf-8")
    # No step makes a draft in the product repository, and the one that publishes leaves a draft run out.
    assert "--draft" not in "\n".join(step.get("run", "") for step in steps)
    writers = [
        step for step in steps if re.search(r"gh release (create|edit|upload)", step.get("run", ""))
    ]
    assert [step["name"] for step in writers] == ["Publish GitHub release"]
    assert writers[0]["if"] == "${{ !inputs.draft }}"
    assert len(re.findall(r"gh release (?:create|edit|upload)", text)) == 1
    # The rehearsal keeps its candidate as a file of its own run.
    (kept,) = [step for step in steps if "upload-artifact" in step.get("uses", "")]
    assert kept["if"] == "${{ inputs.draft }}" and "artifacts" in kept["with"]["path"]
    assert kept["with"]["name"] == "release-candidate"


def release_on_green() -> Any:
    """tests/test_release_on_green.py: its fake GitHub, and the script as its fixture loads it."""
    spec = importlib.util.spec_from_file_location(
        "green_tests", ROOT / "tests" / "test_release_on_green.py"
    )
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def case_automatic_dispatch_without_current_evidence(tmp_path: Path) -> None:
    ask_step("validate", "check")
    green = release_on_green()
    script = green.load()
    current = ask_receipt(version="0.9.3", head=green.HEAD)
    for receipt in (
        None,
        "",
        ask_receipt(version="0.9.2", head=green.HEAD),
        ask_receipt(version="0.9.3", head=MOVED_HEAD),
        ask_receipt(version="0.9.3", head=green.HEAD, result="FAIL"),
    ):
        repo = green.FakeRepo()
        repo.receipt = receipt
        command, reason = repo.decide(script)
        assert command is None and "desktop Ask proof" in reason, (receipt, reason)
    repo = green.FakeRepo()
    repo.receipt = current
    command, reason = repo.decide(script)
    assert command is not None, reason
    workflow = (ROOT / ".github" / "workflows" / "release-on-green.yml").read_text(encoding="utf-8")
    steps = yaml.safe_load(workflow)["jobs"]["decide"]["steps"]
    (decide,) = [step for step in steps if "release_on_green.py" in step.get("run", "")]
    assert decide["env"]["DESKTOP_ASK_RELEASE_RECEIPT"] == "${{ vars.DESKTOP_ASK_RELEASE_RECEIPT }}"


def case_rehearsals_and_dry_runs_build_without_it(tmp_path: Path) -> None:
    for job, command in (("validate", "check"), ("release", "take"), ("release", "check")):
        ask_step(job, command)  # each is left out of a draft run
    for name in ("release-build.yml", "release-dry-run.yml"):
        text = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")
        # Nor does a build wait for a model runner, which nobody has.
        assert "DESKTOP_ASK_RELEASE_RECEIPT" not in text and "RAGON_CANDIDATE_MODEL" not in text


@pytest.mark.parametrize(
    "case",
    [
        case_valid,
        pytest.param(lambda tmp: publication_is_refused(tmp, ""), id="missing"),
        pytest.param(
            lambda tmp: publication_is_refused(tmp, ask_receipt(result="FAIL")), id="fail"
        ),
        pytest.param(
            lambda tmp: publication_is_refused(tmp, ask_receipt(issue="6897")), id="wrong_issue"
        ),
        pytest.param(
            lambda tmp: publication_is_refused(tmp, ask_receipt(head=MOVED_HEAD)), id="wrong_head"
        ),
        pytest.param(
            lambda tmp: publication_is_refused(tmp, ask_receipt(version="1.2.4")),
            id="wrong_version",
        ),
        case_same_head_wrong_digest,
        case_the_proven_package_goes_out,
        case_an_untrusted_or_replaced_rehearsal,
        case_interrupted_rehearsal,
        case_package_replaced_during_the_proof,
        case_unproven_draft_has_no_publication_path,
        case_published_prerelease,
        case_automatic_dispatch_without_current_evidence,
        case_ref_moved_after_the_dispatch_was_selected,
        case_rehearsals_and_dry_runs_build_without_it,
    ],
)
def test_a_release_needs_the_desktop_ask_receipt_of_its_commit(
    case: Callable[[Path], None], tmp_path: Path
) -> None:
    # Tracker #6896: no hosted runner has the model. runs/6896.sh proves Ask on the package of a
    # rehearsal, and that package is the one a release sends out.
    case(tmp_path)


def test_the_mac_release_job_runs_the_approval_spec_in_a_step_of_its_own():
    steps = release_jobs()["desktop-stop-revert-mac"]["steps"]
    (step,) = [s for s in steps if "real-gate-approval" in s.get("run", "")]
    script = step["run"]
    assert "real-work-stop-revert" not in script
    assert re.search(r"RAGON_GATE_APP=\S+ npm run e2e -- \S+ real-gate-approval\.e2e\.ts ", script)
    passed = int(re.search(r"^grep -Eq '\^ \+(\d+) passed", script, re.M)[1])
    assert passed == spec_cases("real-gate-approval.e2e.ts") == 3
    guard = re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(([^)]*)\)' approvals\.log; then exit 1; fi$", script, re.M
    )
    assert set(guard[1].split("|")) == {"skipped", "failed", "flaky", "did not run"}


@pytest.mark.parametrize("script", ["1311.sh", "1321.sh"])
def test_the_stop_and_revert_receipts_find_their_release_steps(script):
    # These run scripts look the release steps up by job and name, in the source and in the hosted run.
    checks = re.findall(
        r"release-build\.yml#(desktop-stop-revert-\w+)#([^|]+)\|([^\"]+)",
        (ROOT / "runs" / script).read_text(encoding="utf-8"),
    )
    assert checks
    jobs = release_jobs()
    for job, name, literal in checks:
        runs = [s["run"] for s in jobs[job]["steps"] if s.get("name") == name]
        assert len(runs) == 1, f"{job} has no step {name!r}"
        assert literal in runs[0], (job, name, literal)


def test_the_approval_spec_gives_its_scratch_home_the_windows_sandbox():
    # Without it every command of the spec runs with no sandbox on Windows and Read only blocks nothing.
    spec = (E2E / "real-gate-approval.e2e.ts").read_text(encoding="utf-8")
    launches = [rest.split("return app;")[0] for rest in spec.split("launchOverCdp(")[1:]]
    assert len(launches) == 1
    assert "withWindowsSandbox(home);" in launches[0]


def guard_result(script: str, log: str, lines: str, tmp_path: Path) -> int:
    """The exit code of a step's own checks of its Playwright log, for a log with these lines."""
    checks = script[script.index(f"| tee {log}") :].partition("\n")[2]
    assert checks.strip()
    (tmp_path / log).write_text(lines, encoding="utf-8")
    return subprocess.run(
        ["bash", "-euo", "pipefail", "-c", checks], cwd=tmp_path, check=False
    ).returncode


def test_the_windows_release_job_sets_the_sandbox_up_and_runs_the_approval_spec(tmp_path):
    job = release_jobs()["desktop-stop-revert-windows"]
    steps = job["steps"]
    approvals = [s for s in steps if "real-gate-approval" in s.get("run", "")]
    assert len(approvals) == 1, "the Windows release job runs no approval spec"
    (setup,) = [s for s in steps if "sandbox setup --elevated" in s.get("run", "")]
    order = names(steps)
    assert (
        order.index("Install the release app")
        < order.index("Run real Stop and Revert from the installed app")
        < steps.index(setup)
        < steps.index(approvals[0])
    )
    # The installed launcher, for the account the specs run as, with the home the specs then read.
    script = setup["run"]
    assert setup["shell"] == "pwsh" and approvals[0]["shell"] == "bash"
    assert "Programs\\Ragon\\App\\resources\\ragon.exe" in script
    called = re.search(
        r"^ *& \$ragon sandbox setup --elevated --user \$user --codex-home \$env:CODEX_HOME\n"
        r" *if \(\$LASTEXITCODE -ne 0\) \{ throw ",
        script,
        re.M,
    )
    assert called, script
    assert "WindowsIdentity]::GetCurrent().Name" in script[: called.start()]
    source = setup["env"]["CODEX_HOME"]
    assert source and approvals[0]["env"]["CODEX_HOME"] == source
    assert "CODEX_HOME" not in job["env"]
    checked = script[called.end() :]
    for file in (r".sandbox\setup_marker.json", r".sandbox-secrets\sandbox_users.json"):
        assert file in checked
    assert re.search(r"if \(!\(Test-Path [^\n]*\) \{ throw ", checked)
    # The passwords file is never printed, and nothing of this job is uploaded: its log is the proof.
    assert not re.search(r"Get-Content|\btype\b|\bcat\b", script)
    assert not [s for s in steps if "upload-artifact" in s.get("uses", "")]

    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    assert re.search(r"^\s*retries: 0,$", config, re.M)
    assert spec_cases("real-gate-approval.e2e.ts") == 3
    jobs = release_jobs()
    for name in ("desktop-stop-revert-mac", "desktop-stop-revert-windows"):
        for step in jobs[name]["steps"]:
            assert "if" not in step and "continue-on-error" not in step, (name, step.get("name"))
        (step,) = [s for s in jobs[name]["steps"] if "real-gate-approval" in s.get("run", "")]
        assert "set -euo pipefail" in step["run"]
        for lines, passes in (
            ("  3 passed (40s)\n", True),
            ("  2 passed (40s)\n", False),
            ("  4 passed (40s)\n", False),
            ("", False),
            *(
                (f"  1 {word}\n  3 passed (40s)\n", False)
                for word in ("skipped", "failed", "flaky", "did not run")
            ),
        ):
            result = guard_result(step["run"], "approvals.log", lines, tmp_path)
            assert (result == 0) is passes, (name, lines)
        # The job stays one that required-jobs asks for on its platform.
        assert name in jobs["required-jobs"]["needs"]
        platform = name.rsplit("-", 1)[1].upper()
        (required,) = [
            s
            for s in jobs["required-jobs"]["steps"]
            if s.get("name") == "Require the packaged Stop and Revert checks"
        ]
        assert required["env"][f"{platform}_RESULT"] == f"${{{{ needs.{name}.result }}}}"

    script = (ROOT / "runs" / "6896.ps1").read_text(encoding="utf-8")
    passed = re.search(
        r"^ +Invoke-PackagedSpec 'real-gate-approval\\.e2e\\.ts\$' \S+ (\d+)$", script, re.M
    )
    assert int(passed[1]) == spec_cases("real-gate-approval.e2e.ts")
