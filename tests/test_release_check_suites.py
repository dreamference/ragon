"""The release check's env-gated suites fail when unarmed or skipped (fake-tests audit rows 48-49)."""

import gzip
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import threading
import urllib.request
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import release_check_suites as rcs  # noqa: E402

JUNIT = '<testsuites><testsuite tests="{t}" skipped="{s}" failures="{f}" errors="0"/></testsuites>'


def _counts(tmp_path: Path, t: int, s: int, f: int) -> tuple[int, int, int]:
    path = tmp_path / "j.xml"
    path.write_text(JUNIT.format(t=t, s=s, f=f))
    return rcs.junit_counts(path)


def test_every_documented_switch_belongs_to_a_suite() -> None:
    needed = {k for s in rcs.SUITES for k in (*s.needs, *s.sets)}
    assert {
        "RAGON_CONFORM_RAGON",
        "RAGON_SIDECAR_LIVE",
        "RAGON_KEYCLOAK_CONTAINER_TESTS",
        "RAGON_FORGE_CONTAINER_TESTS",
        "RAGON_T9_BINARY",
        "RAGON_E2E_RAGON",
        "RAGON_E2E_REQUIRE",
        "RAGON_TEST_MAKENSIS",
        "RAGON_SIDECAR_WEB_URL",
        "RAGON_SIDECAR_FORGE_SSH",
    } <= needed
    for suite in rcs.SUITES:
        assert [
            p for t in suite.targets if not list(ROOT.glob(t.partition("::")[0])) for p in [t]
        ] == []


def test_an_unarmed_suite_fails_instead_of_passing(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "desktop-parity")
    assert rcs.unarmed(suite, {}) == ["RAGON_T9_BINARY"]
    assert rcs.unarmed(suite, {"RAGON_T9_BINARY": str(tmp_path / "absent")}) == ["RAGON_T9_BINARY"]
    binary = tmp_path / "ragon"
    binary.write_text("")
    assert rcs.unarmed(suite, {"RAGON_T9_BINARY": str(binary)}) == []
    assert "not armed" in (rcs.verdict(suite, ["RAGON_T9_BINARY"], None, None) or "")


def test_a_skip_a_failure_or_an_empty_run_is_not_a_pass(tmp_path: Path) -> None:
    suite = rcs.SUITES[0]
    assert rcs.verdict(suite, [], _counts(tmp_path, 21, 0, 0), 0) is None
    assert "skipped" in rcs.verdict(suite, [], _counts(tmp_path, 21, 1, 0), 0)
    assert "failed" in rcs.verdict(suite, [], _counts(tmp_path, 21, 0, 2), 1)
    assert "no tests" in rcs.verdict(suite, [], _counts(tmp_path, 0, 0, 0), 0)


def test_the_script_exits_nonzero_on_a_node_that_arms_nothing() -> None:
    env = {"PATH": "/usr/bin:/bin"}
    done = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts" / "release_check_suites.py"),
            "--only",
            "windows-installer",
            "desktop-parity",
        ],
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    assert done.returncode == 1
    assert (
        "FAIL (not armed: RAGON_TEST_MAKENSIS" in done.stdout
        and "FAIL (not armed: RAGON_T9_BINARY" in done.stdout
    )


def test_the_workflow_runs_the_script_on_a_node_and_never_for_a_pull_request() -> None:
    text = (ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text()
    data = yaml.safe_load(text)
    assert "pull_request" not in data[True]
    job = data["jobs"]["suites"]
    assert "vars.RELEASE_CHECK_SUITES_RUNNER" in job["runs-on"]
    assert any("release_check_suites.py" in s.get("run", "") for s in job["steps"])
    assert not any(s.get("continue-on-error") for s in job["steps"])
    not_armed = data["jobs"]["not-armed"]
    assert not_armed["steps"][0]["run"].rstrip().endswith("exit 1")
    # It must run exactly when the suites job is skipped for lack of a runner; a gate that never
    # starts leaves the called workflow skipped, which release.yml lets publish.
    assert not_armed["if"] == "${{ vars.RELEASE_CHECK_SUITES_RUNNER == '' }}"
    assert "vars.RELEASE_CHECK_SUITES_RUNNER != ''" in job["if"]


def test_the_release_and_the_dry_run_call_the_suites_and_need_them_to_pass() -> None:
    release = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())["jobs"]
    dry = yaml.safe_load((ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text())[
        "jobs"
    ]
    for jobs in (release, dry):
        assert jobs["suites"]["uses"] == "./.github/workflows/release-check-suites.yml"
    assert "suites" in release["release"]["needs"]
    assert "needs.suites.result == 'success'" in release["release"]["if"]
    assert "if" not in release["suites"]
    assert "needs.suites.result == 'skipped'" not in release["release"]["if"]
    assert "suites" in dry["report"]["needs"]
    assert "needs.suites.result == 'success'" in dry["report"]["env"]["PASSED"]


def test_live_image_refusals_are_by_design_but_any_other_skip_fails(tmp_path: Path) -> None:
    sidecars = next(s for s in rcs.SUITES if s.name == "sidecars")
    body = '<testsuite tests="3" skipped="{n}" failures="0" errors="0"><testcase name="a"/>{cases}</testsuite>'
    by_design = f'<testcase name="b"><skipped message="{rcs.LIVE_IMAGE_SKIP}"/></testcase>'
    other = (
        '<testcase name="c"><skipped message='
        '"live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box"/></testcase>'
    )
    path = tmp_path / "j.xml"
    path.write_text(body.format(n=1, cases=by_design))
    assert rcs.junit_counts(path, sidecars.allowed_skips)[1] == 0
    path.write_text(body.format(n=2, cases=by_design + other))
    assert rcs.junit_counts(path, sidecars.allowed_skips)[1] == 1
    assert rcs.junit_counts(path)[1] == 2
    assert "RAGON_SIDECAR_LIVE_SEARCH_OK" in sidecars.needs


@pytest.mark.parametrize(
    ("version", "switch", "skip", "failures", "passes"),
    [
        ("0.9.11", "0", "live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box", 0, True),
        ("0.9.11", "0", "live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box", 1, False),
        ("0.9.11", "0", "no such node", 0, False),
        ("0.9.11", "", "live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box", 0, False),
        ("0.9.11", "1", "stopped after a refusal: gmx", 0, False),
        ("0.9.12", "0", "live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box", 0, False),
    ],
)
def test_only_0_9_11_may_leave_its_live_searches_off_and_names_them(  # noqa: PLR0913
    monkeypatch, capsys, version: str, switch: str, skip: str, failures: int, passes: bool
) -> None:
    sidecars = next(s for s in rcs.SUITES if s.name == "sidecars")
    environ = {**dict.fromkeys(sidecars.needs, "1"), "RAGON_CANDIDATE_VERSION": version}
    environ["RAGON_SIDECAR_LIVE_SEARCH_OK"] = switch

    def pytest_run(cmd, **_):
        report = next(a.split("=", 1)[1] for a in cmd if a.startswith("--junitxml="))
        Path(report).write_text(
            f'<testsuite tests="2" skipped="1" failures="{failures}" errors="0"><testcase name="a"/>'
            f'<testcase name="live_general"><skipped message="{skip}"/></testcase></testsuite>'
        )
        return subprocess.CompletedProcess(cmd, 1 if failures else 0)

    monkeypatch.setattr(rcs.subprocess, "run", pytest_run)
    assert (rcs.run(sidecars, environ) is None) is passes
    if passes:
        assert "NOT RUN, 1 live searches: live_general" in capsys.readouterr().out


def test_the_sidecars_suite_is_not_armed_until_the_run_says_it_is_on_the_node() -> None:
    sidecars = next(s for s in rcs.SUITES if s.name == "sidecars")
    environ = dict.fromkeys(sidecars.needs, "1")
    assert rcs.unarmed(sidecars, environ) == []
    environ.pop("RAGON_SIDECAR_ON_NODE", None)
    assert rcs.unarmed(sidecars, environ) == ["RAGON_SIDECAR_ON_NODE"]


def test_the_sidecars_suite_asks_for_the_switches_its_files_read() -> None:
    sidecars = next(s for s in rcs.SUITES if s.name == "sidecars")
    files = [*sidecars.targets, "tests/sidecar_conformance.py"]
    source = "".join((ROOT / name).read_text(encoding="utf-8") for name in files)
    read = set(re.findall(r"""environ(?:\.get\(|\[)\s*["'](RAGON_\w+)""", source))
    cases = (ROOT / "tests" / "data" / "sidecar_conformance" / "cases.json").read_text("utf-8")
    read.add(json.loads(cases)["web"]["env"])
    # Where a run keeps its search pacing, its name, and ports other than the recorded ones: all
    # have a default.
    optional = {"RAGON_SIDECAR_PACER_STATE", "RAGON_SIDECAR_RUN_ID", "RAGON_SIDECAR_PORTS"}
    assert optional < read
    assert set(sidecars.needs) == read - optional


def _fake_binary(tmp_path: Path, printed: str) -> str:
    if sys.platform == "win32":  # CreateProcess runs a .cmd, not a shell script
        binary = tmp_path / "ragon.cmd"
        binary.write_text(f"@echo ragon {printed}\r\n")
        return str(binary)
    binary = tmp_path / "ragon"
    binary.write_text(f"#!/bin/sh\necho 'ragon {printed}'\n")
    binary.chmod(0o755)
    return str(binary)


def test_a_binary_that_cannot_run_is_not_the_candidate(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "desktop-parity")
    junk = tmp_path / "ragon"
    junk.write_text("not an executable\n")
    junk.chmod(0o644)
    env = {"RAGON_T9_BINARY": str(junk), "RAGON_CANDIDATE_VERSION": "0.9.11"}
    assert "not runnable" in rcs.identity_error(suite, env)


def test_a_binary_that_is_not_the_candidate_fails_before_pytest(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "desktop-parity")
    env = {"RAGON_T9_BINARY": _fake_binary(tmp_path, "0.9.9")}
    assert "RAGON_CANDIDATE_VERSION" in rcs.identity_error(suite, env)
    assert "not the candidate 0.9.11" in rcs.identity_error(
        suite, {**env, "RAGON_CANDIDATE_VERSION": "0.9.11"}
    )
    ok = {
        "RAGON_T9_BINARY": _fake_binary(tmp_path, "0.9.8+1"),
        "RAGON_CANDIDATE_VERSION": "0.9.8.1",
    }
    assert rcs.identity_error(suite, ok) is None


def test_the_workflow_unpacks_the_candidate_from_the_build_artifacts() -> None:
    data = yaml.safe_load((ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text())
    steps = data["jobs"]["suites"]["steps"]
    download = next(s for s in steps if s.get("uses", "").startswith("actions/download-artifact@"))
    assert download["with"]["name"] == "ragon-binaries"
    text = (ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text()
    assert "RAGON_CANDIDATE_VERSION=$VERSION" in text and "RAGON_CONFORM_RAGON=" in text
    for name in ("release.yml", "release-dry-run.yml"):
        job = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text())["jobs"]["suites"]
        assert job["with"]["version"] and job["permissions"]["actions"] == "read"


def _suite_run(tmp_path: Path, monkeypatch, body: str, capsys) -> tuple[int, str]:
    """Run main() end to end (pytest, junit, verdict) on one stand-in suite file."""
    target = tmp_path / "test_standin.py"
    target.write_text(body)
    # Else pytest walks down from the temp folder, where other tests' files come and go.
    (tmp_path / "pytest.ini").write_text("[pytest]\n")
    monkeypatch.setattr(rcs, "SUITES", (rcs.Suite("standin", (str(target),)),))
    code = rcs.main([])
    return code, capsys.readouterr().out


def test_main_runs_each_suite_and_its_exit_follows_the_verdicts(
    tmp_path: Path, monkeypatch, capsys
) -> None:
    code, out = _suite_run(tmp_path, monkeypatch, "def test_a():\n    assert True\n", capsys)
    assert (code, "RELEASE_CHECK_SUITE standin: PASS" in out) == (0, True)
    code, out = _suite_run(
        tmp_path, monkeypatch, "import pytest\n\ndef test_a():\n    pytest.skip('no')\n", capsys
    )
    assert code == 1 and "FAIL (1 of 1 tests skipped)" in out
    code, out = _suite_run(
        tmp_path,
        monkeypatch,
        "import pytest\n\n@pytest.mark.xfail\ndef test_a():\n    assert False\n",
        capsys,
    )
    assert code == 1 and "FAIL (1 of 1 tests skipped)" in out
    code, out = _suite_run(tmp_path, monkeypatch, "def test_a():\n    assert False\n", capsys)
    assert code == 1 and "FAIL (1 failed" in out


def test_an_expected_failure_is_not_a_pass(tmp_path: Path, monkeypatch, capsys) -> None:
    body = "import pytest\n\n@pytest.mark.xfail(reason='known')\ndef test_a():\n    assert False\n"
    code, out = _suite_run(tmp_path, monkeypatch, body, capsys)
    assert code == 1 and "FAIL (1 of 1 tests skipped)" in out


def test_only_refuses_names_that_are_not_suites(capsys) -> None:
    known = rcs.SUITES[0].name
    assert rcs.main(["--only", known, "typo"]) == 2
    err = capsys.readouterr()
    assert "typo" in err.err and "RELEASE_CHECK_SUITE" not in err.out


def test_web_signin_gate_requires_the_example_from_the_release_build(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "web-signin")
    assert suite.targets == ("tests/test_web_signin_real.py",)
    assert suite.explicit_only and not suite.allowed_skips
    switch = "RAGON_WEB_SIGNIN_NODE"
    assert rcs.unarmed(suite, {switch: str(tmp_path / "missing")}) == [switch]

    workflow = yaml.safe_load((ROOT / ".github/workflows/release-build.yml").read_text())
    step = next(
        s for s in workflow["jobs"]["ragon"]["steps"] if "--only web-signin" in s.get("run", "")
    )
    build = "cargo build --release -p ragon-web-server --example signin_node"
    export = 'export RAGON_WEB_SIGNIN_NODE="$CARGO_TARGET_DIR/release/examples/signin_node"'
    assert (
        step["run"].index(build)
        < step["run"].index(export)
        < step["run"].index("--only web-signin")
    )
    assert not step.get("continue-on-error")


def test_main_fails_when_no_suite_is_chosen_and_the_entry_point_exits_with_it() -> None:
    assert rcs.main(["--only", "no-such-suite"]) == 2
    done = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts" / "release_check_suites.py"),
            "--only",
            "no-such-suite",
        ],
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    assert done.returncode == 2


def test_the_call_sites_run_the_whole_script_and_keep_its_exit() -> None:
    """Removing a call of the script, or softening its exit, must fail here."""
    for name in ("release-check-suites.yml",):
        data = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text())
        runs = [
            s["run"].strip()
            for s in data["jobs"]["suites"]["steps"]
            if "release_check_suites.py" in s.get("run", "")
        ]
        assert runs == [
            "python3 scripts/release_check_suites.py",
            "python3 scripts/release_check_suites.py --only web-candidate",
        ]
    for name in ("release.yml", "release-dry-run.yml"):
        jobs = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text())["jobs"]
        assert jobs["suites"]["uses"] == "./.github/workflows/release-check-suites.yml"
        assert "continue-on-error" not in jobs["suites"]
    probe = (ROOT / "scripts" / "node_gate_probes" / "G12.sh").read_text()
    assert (
        'python3 "$here/../release_check_suites.py" --only sidecars >&2\n' in probe
        and "|| true" not in probe
    )
    source = (ROOT / "scripts" / "release_check_suites.py").read_text()
    assert (
        "reason = run(suite, dict(os.environ))" in source
        and "sys.exit(main(sys.argv[1:]))" in source
    )


def test_the_launcher_accounts_suite_is_in_the_gate_requires_the_candidate_and_fails_on_skips(
    tmp_path: Path,
) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "launcher-accounts")
    assert suite.targets == ("tests/test_accounts_cli_binary.py",)
    assert rcs.unarmed(suite, {}) == ["RAGON_E2E_RAGON"]
    assert suite.sets["RAGON_E2E_REQUIRE"] == "1"
    assert "RAGON_E2E_RAGON" in rcs.CANDIDATE_BINARIES
    assert "skipped" in (rcs.verdict(suite, [], _counts(tmp_path, 4, 4, 0), 0) or "")


def test_the_cloud_attempts_suite_requires_the_candidate_and_fails_on_skips(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "cloud-attempts")
    assert suite.targets == ("tests/test_cloud_attempt_picker_tui.py",)
    assert rcs.unarmed(suite, {}) == ["RAGON_E2E_RAGON"]
    assert suite.sets["RAGON_E2E_REQUIRE"] == "1"
    assert "skipped" in (rcs.verdict(suite, [], _counts(tmp_path, 2, 2, 0), 0) or "")


def _workflow_steps() -> list[dict]:
    data = yaml.safe_load((ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text())
    return data["jobs"]["suites"]["steps"]


def test_the_plugin_mirror_suite_uses_the_shipped_archive() -> None:
    steps = _workflow_steps()
    suite = next(
        step for step in steps if step.get("run") == "python3 scripts/release_check_suites.py"
    )
    candidate = next(step for step in steps if step.get("with", {}).get("name") == "ragon-binaries")
    assert steps.index(candidate) < steps.index(suite)
    assert candidate["with"]["run-id"] == "${{ inputs.run_id || github.run_id }}"
    archive = suite["env"].get("RAGON_CONFORM_PLUGIN_ARCHIVE")
    assert archive == candidate["with"]["path"] + "/plugins-mirror.tar.zst"


def _github_env_block(run: str) -> str:
    """The lines of the `{ ... } >> "$GITHUB_ENV"` group; fails when the redirect is missing."""
    closing = '} >> "$GITHUB_ENV"'
    assert "{" in run and closing in run, "the env writes lack their GITHUB_ENV redirect"
    return run.split("{", 1)[1].split(closing, 1)[0]


def test_the_browser_suite_is_armed_by_the_workflow_with_the_candidate_and_a_runner_dir() -> None:
    steps = _workflow_steps()
    names = [s.get("name", "") for s in steps]
    unpack = next(s for s in steps if s.get("name") == "Unpack the candidate")
    block = _github_env_block(unpack["run"])
    assert 'echo "RAGON_E2E_RAGON=$RUNNER_TEMP/candidate/ragon"' in block
    runner = next(s for s in steps if "RAGON_E2E_PLAYWRIGHT_DIR=" in s.get("run", ""))
    run = runner["run"]
    assert "npm ci" in run and "playwright install" in run
    # the dir and the absolute browser cache both reach the gate through GITHUB_ENV
    env_block = _github_env_block(run)
    assert 'echo "RAGON_E2E_PLAYWRIGHT_DIR=$PWD"' in env_block
    assert 'echo "PLAYWRIGHT_BROWSERS_PATH=$PLAYWRIGHT_BROWSERS_PATH"' in env_block
    # the install runs with that absolute path, never under the per-test HOME cache
    export = 'export PLAYWRIGHT_BROWSERS_PATH="$RUNNER_TEMP/ms-playwright"'
    assert export in run and run.index(export) < run.index("playwright install")
    assert runner["working-directory"] == "desktop/electron"
    assert (ROOT / "desktop" / "electron" / "package-lock.json").is_file()
    # both are exported before the suites run, or the suite meets an unarmed switch
    gate = names.index("Env-gated suites, switched on")
    assert steps.index(unpack) < gate and steps.index(runner) < gate


def test_the_release_requires_the_real_engine_web_proof_of_its_own_candidate(
    tmp_path: Path,
) -> None:
    """#6895: no release without Ask in a browser, on the candidate this run built and a real engine."""
    steps = _workflow_steps()
    found = [s for s in steps if "--only web-candidate" in s.get("run", "")]
    assert len(found) == 1, "the release check does not run the web-candidate suite"
    (step,) = found
    # The prepared candidate remains required even if an earlier check failed.
    assert set(step) == {"name", "if", "run"}
    assert step["if"] == "${{ !cancelled() && steps.ready.outcome == 'success' }}"
    unpack = next(s for s in steps if s.get("name") == "Unpack the candidate")
    block = _github_env_block(unpack["run"])
    assert 'echo "RAGON_E2E_RAGON=$RUNNER_TEMP/candidate/ragon"' in block
    assert 'echo "RAGON_CANDIDATE_VERSION=$VERSION"' in block
    later = steps[steps.index(unpack) + 1 : steps.index(step)]
    assert later and not any(
        f"{name}=" in s.get("run", "") or name in s.get("env", {})
        for s in later
        for name in ("RAGON_E2E_RAGON", "RAGON_CANDIDATE_VERSION")
    )
    jobs = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text()
    )["jobs"]
    assert "continue-on-error" not in jobs["suites"]
    assert jobs["required-suites"]["needs"] == ["suites"]
    # the step's own command, on a machine with the candidate and a browser but no engine: a failure
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAGON_")}
    env |= {
        "RAGON_E2E_RAGON": _fake_binary(tmp_path, "1.2.3"),
        "RAGON_CANDIDATE_VERSION": "1.2.3",
        "RAGON_E2E_PLAYWRIGHT_DIR": str(tmp_path),
    }
    command = [sys.executable, *step["run"].split()[1:]]
    done = subprocess.run(
        command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=120, check=False
    )
    assert done.returncode == 1, done.stdout + done.stderr
    assert (
        "web-candidate: FAIL (not armed: RAGON_ASK_ENGINE_PORT, RAGON_ASK_CONF_ARGS" in done.stdout
    )


def test_the_browser_suite_needs_both_switches_and_the_binary_is_checked_as_the_candidate(
    tmp_path: Path, monkeypatch, capsys
) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "keycloak-browser")
    assert {"RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"} <= set(suite.needs)
    assert "RAGON_E2E_RAGON" in rcs.CANDIDATE_BINARIES
    armed = {
        "RAGON_E2E_RAGON": _fake_binary(tmp_path, "1.2.3"),
        "RAGON_E2E_PLAYWRIGHT_DIR": str(tmp_path),
    }
    assert rcs.unarmed(suite, armed) == []
    # the binary is a file switch: a path that is no file is not armed
    assert rcs.unarmed(suite, {**armed, "RAGON_E2E_RAGON": str(tmp_path / "none")}) == [
        "RAGON_E2E_RAGON"
    ]
    # no runner directory: the suite fails loudly in the gate, never a silent skip
    gone = {k: v for k, v in armed.items() if k != "RAGON_E2E_PLAYWRIGHT_DIR"}
    assert rcs.unarmed(suite, gone) == ["RAGON_E2E_PLAYWRIGHT_DIR"]
    assert rcs.run(suite, {**gone, "RAGON_CANDIDATE_VERSION": "1.2.3"}) is not None
    # a binary that is not the candidate's version fails before pytest
    assert "not the candidate" in (
        rcs.identity_error(suite, {**armed, "RAGON_CANDIDATE_VERSION": "9.9.9"}) or ""
    )
    assert rcs.identity_error(suite, {**armed, "RAGON_CANDIDATE_VERSION": "1.2.3"}) is None


def test_the_plugin_mirror_proof_with_a_real_codex_is_in_the_gate(tmp_path: Path) -> None:
    """Nothing armed it, so the one case that runs a real client was skipped in every release."""
    suite = next(s for s in rcs.SUITES if s.name == "plugin-mirror")
    assert suite.targets == ("tests/test_plugin_mirror_proof.py",) and suite.needs == (
        "RAGON_CONFORM_CODEX",
    )
    assert rcs.unarmed(suite, {}) == ["RAGON_CONFORM_CODEX"]
    assert rcs.unarmed(suite, {"RAGON_CONFORM_CODEX": str(tmp_path / "absent")}) == [
        "RAGON_CONFORM_CODEX"
    ]
    codex = tmp_path / "codex"
    codex.write_text("")
    assert rcs.unarmed(suite, {"RAGON_CONFORM_CODEX": str(codex)}) == []


def test_default_gate_requires_live_remote_reachability(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """The default release command refuses to pass without the live suite armed."""
    monkeypatch.delenv("RAGON_REMOTE_REACHABILITY_BIN_DIR", raising=False)
    run = rcs.run
    monkeypatch.setattr(
        rcs,
        "run",
        lambda suite, env: run(suite, env) if suite.name == "remote-reachability" else None,
    )
    assert rcs.main([]) == 1
    assert (
        "RELEASE_CHECK_SUITE remote-reachability: FAIL (not armed: RAGON_REMOTE_REACHABILITY_BIN_DIR"
        in capsys.readouterr().out
    )
    [suite] = [s for s in rcs.SUITES if s.name == "remote-reachability"]
    assert suite.targets == ("tests/test_remote_reachability_live.py",)


def test_workflow_arms_live_reachability_before_running_suites() -> None:
    """Extract both pinned binaries before the release command reads the exported path."""
    from dreamference.remote.remote_settings import NETBIRD_VERSION, SERVER_IMAGE

    steps = _workflow_steps()
    [extract] = [s for s in steps if "RAGON_REMOTE_REACHABILITY_BIN_DIR=" in s.get("run", "")]
    [suites, _web] = [s for s in steps if "release_check_suites.py" in s.get("run", "")]
    assert steps.index(extract) < steps.index(suites)
    assert extract["env"]["NETBIRD_SERVER_IMAGE"] == SERVER_IMAGE
    client, digest = extract["env"]["NETBIRD_CLIENT_IMAGE"].split("@")
    assert client == f"netbirdio/netbird:{NETBIRD_VERSION}"
    assert digest.startswith("sha256:") and len(bytes.fromhex(digest.removeprefix("sha256:"))) == 32


@pytest.mark.skipif(sys.platform != "linux", reason="the job runs on a Linux node")
@pytest.mark.parametrize(
    ("version", "damaged", "armed"),
    [("0.0.1", False, True), ("0.0.1", True, False), ("0.0.2", False, False)],
)
def test_the_workflow_arms_the_suites_with_a_checked_codex_of_the_pinned_tag(
    tmp_path: Path, version: str, damaged: bool, armed: bool
) -> None:
    """The step as written, with only the download replaced: a good, a damaged and a wrong archive."""
    from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG

    steps = _workflow_steps()
    [step] = [s for s in steps if "RAGON_CONFORM_CODEX=" in s.get("run", "")]
    [suites, _web] = [s for s in steps if "release_check_suites.py" in s.get("run", "")]
    assert steps.index(step) < steps.index(suites)
    assert step["env"]["CODEX_TAG"] == CODEX_RELEASE_TAG

    name = f"codex-{os.uname().machine}-unknown-linux-musl"
    codex = tmp_path / name
    codex.write_text(f"#!/bin/sh\necho codex-cli {version}\n")
    codex.chmod(0o755)
    archive = tmp_path / "served.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(codex, name)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if damaged:
        archive.write_bytes(archive.read_bytes() + b"x")
    tools = tmp_path / "tools"
    tools.mkdir()
    curl = tools / "curl"
    curl.write_text(
        f'#!/bin/sh\necho "$@" > {tmp_path}/asked\n'
        f'while [ "$1" != -o ]; do shift; done\ncp {archive} "$2"\n'
    )
    curl.chmod(0o755)
    environment = tmp_path / "github-env"
    environment.touch()
    done = subprocess.run(
        ["bash", "-c", step["run"]],
        env={
            "PATH": f"{tools}:/usr/bin:/bin",
            "RUNNER_TEMP": str(tmp_path / "runner"),
            "GITHUB_ENV": str(environment),
            "CODEX_TAG": "rust-v0.0.1",
            "SHA256_AARCH64": digest,
            "SHA256_X86_64": digest,
        },
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    asked = (tmp_path / "asked").read_text()
    assert f"https://github.com/openai/codex/releases/download/rust-v0.0.1/{name}.tar.gz" in asked
    assert (done.returncode == 0) is armed, done.stdout + done.stderr
    written = environment.read_text()
    if not armed:
        assert written == ""
        return
    key, _, path = written.strip().partition("=")
    suite = next(s for s in rcs.SUITES if s.name == "plugin-mirror")
    assert suite.needs == (key,) and rcs.unarmed(suite, {key: path}) == []


def test_the_workflow_fetches_every_submodule_a_suite_reads_before_it_runs_the_suites() -> None:
    declared = {name for suite in rcs.SUITES for name in suite.submodules}
    assert "codex" in declared
    path = ROOT / ".github" / "workflows" / "release-check-suites.yml"
    runs = [
        step.get("run", "") for step in yaml.safe_load(path.read_text())["jobs"]["suites"]["steps"]
    ]
    suites = next(n for n, run in enumerate(runs) if "release_check_suites.py" in run)
    for name in declared:
        fetch = re.compile(rf"^git submodule update --init (?:--depth 1 )?(?:\S+ )*{name}\b", re.M)
        assert any(fetch.search(run) for run in runs[:suites]), f"{name} is never fetched"


def test_a_suite_whose_file_reads_the_codex_sources_declares_the_submodule() -> None:
    reads = re.compile(r'"codex" / "codex-rs"|codex/codex-rs|`codex` submodule')
    for suite in rcs.SUITES:
        files = [path for target in suite.targets for path in ROOT.glob(target.partition("::")[0])]
        if any(reads.search(path.read_text(encoding="utf-8")) for path in files):
            assert "codex" in suite.submodules, suite.name


def test_a_suite_does_not_start_without_its_submodule(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    suite = rcs.Suite("probe", ("tests/none.py",), submodules=("codex",))
    monkeypatch.setattr(rcs, "ROOT", tmp_path)
    (tmp_path / "codex").mkdir()  # what a checkout without submodules leaves
    assert "submodule not fetched: codex" in (rcs.run(suite, {}) or "")
    (tmp_path / "codex" / "codex-rs").mkdir()
    assert rcs.run(suite, {}) == "no test files matched"


MACHINE = ROOT / ".github" / "scripts" / "release_check_machine.sh"
linux_only = pytest.mark.skipif(sys.platform != "linux", reason="runs a Linux machine's script")


def _step(name: str) -> str:
    return next(s["run"] for s in _workflow_steps() if s.get("name") == name)


def test_remote_conform_is_not_armed_without_the_reference_codex_and_a_primary_of_its_own(
    tmp_path: Path,
) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "remote-conform")
    ragon, codex = _fake_binary(tmp_path, "1.2.3"), tmp_path / "codex"
    codex.write_text("")
    armed = {"RAGON_CONFORM_RAGON": ragon, "RAGON_CONFORM_CODEX": str(codex)}
    assert rcs.unarmed(suite, armed) == ["RAGON_CONFORM_HERMETIC_PRIMARY"]
    armed["RAGON_CONFORM_HERMETIC_PRIMARY"] = "1"
    assert rcs.unarmed(suite, armed) == []
    gone = {**armed, "RAGON_CONFORM_CODEX": str(tmp_path / "none")}
    assert rcs.unarmed(suite, gone) == ["RAGON_CONFORM_CODEX"]
    # the reference is another program: its version is never compared with the candidate's
    assert "RAGON_CONFORM_CODEX" not in rcs.CANDIDATE_BINARIES
    for name in ("RAGON_CONFORM_CODEX", "RAGON_CONFORM_HERMETIC_PRIMARY"):
        assert name in (rcs.__doc__ or "")
        assert name in (ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text()


def test_the_workflow_checks_the_machine_first_and_everything_before_the_first_suite() -> None:
    names = [s.get("name", "") for s in _workflow_steps()]
    order = [
        "What the machine must bring, all of it named",
        "Codex submodule",
        "Unpack the candidate",
        "Browser test runner for the keycloak-browser suite",
        "The candidate's node on this machine",
        "Every switch and tool, before the first suite",
        "Env-gated suites, switched on",
        "Check packaged Admin entry on the disposable primaries",
        "Ask in the candidate's web page on the real engine",
        "Stop the candidate's node",
    ]
    assert [n for n in names if n in order] == order
    # the pinned Codex and nothing else: the parity suite skips a test without it
    assert _step("Codex submodule").strip() == "git submodule update --init --depth 1 codex"
    assert _step(order[0]).strip().endswith("release_check_machine.sh check machine")
    assert _step(order[5]).strip().endswith("release_check_machine.sh check")


def test_the_workflow_fetches_the_packaged_app_of_the_same_run() -> None:
    downloads = [
        s["with"]
        for s in _workflow_steps()
        if s.get("uses", "").startswith("actions/download-artifact@")
    ]
    assert len({d["run-id"] for d in downloads}) == 1
    assert downloads[1]["name"].startswith("desktop-bundles-")
    unpack = _step("Unpack the candidate")
    assert 'dpkg-deb -x "${debs[0]}" "$RUNNER_TEMP/app"' in unpack
    app = 'echo "RAGON_GATE_APP=$RUNNER_TEMP/app/usr/lib/ragon/Ragon"'
    assert app in _github_env_block(unpack.split("dpkg-deb -x", 1)[1])


@linux_only
def test_every_program_of_the_candidate_is_checked_against_the_builds_own_list(
    tmp_path: Path,
) -> None:
    target = f"{platform.machine()}-unknown-linux-gnu"
    tools = tmp_path / "bin"
    tools.mkdir()
    (tools / "dpkg-deb").write_text("#!/bin/sh\nexit 0\n")
    (tools / "dpkg-deb").chmod(0o755)
    download = tmp_path / "candidate-dl"
    download.mkdir()
    (tmp_path / "app-dl" / "arm64").mkdir(parents=True)
    (tmp_path / "app-dl" / "arm64" / "ragon.deb").write_text("")
    names = [f"{name}-{target}.gz" for name in ("ragon", "ragon-search")]

    def unpack(changed: dict[str, bytes]) -> tuple[int, str]:
        for path in download.iterdir():
            path.unlink()
        for name in names:
            (download / name).write_bytes(gzip.compress(name.encode()))
        sums = "".join(
            f"{hashlib.sha256((download / n).read_bytes()).hexdigest()}  {n}\n" for n in names
        )
        (download / f"ragon-{target}.sha256sums").write_text(sums)
        for name, content in changed.items():
            (download / name).write_bytes(content)
        done = subprocess.run(
            ["bash", "-c", _step("Unpack the candidate")],
            env={
                "PATH": f"{tools}:/usr/bin:/bin",
                "RUNNER_TEMP": str(tmp_path),
                "GITHUB_ENV": str(tmp_path / "env"),
                "VERSION": "1.2.3",
            },
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        return done.returncode, done.stdout

    assert unpack({})[0] == 0
    assert (tmp_path / "candidate" / "ragon-search").read_text() == names[1]
    other = gzip.compress(b"other")
    # a changed program, one the list does not name, and no usable list at all
    code, out = unpack({names[1]: other})
    assert code == 1 and "::error::ragon-binaries does not match" in out
    code, out = unpack({f"ragon-docs-{target}.gz": other})
    assert code == 1 and "does not list ragon-docs" in out
    code, out = unpack({f"ragon-{target}.sha256sums": b""})
    assert code == 1 and "::error::ragon-binaries does not match" in out


@linux_only
def test_the_machine_check_names_everything_that_is_missing_at_once(tmp_path: Path) -> None:
    """A bare machine: one run names each tool and each variable, not only the first."""
    tools = tmp_path / "bin"
    tools.mkdir()
    for name in ("bash", "env", "readlink", "dirname", "cat", "awk", "sort"):
        (tools / name).symlink_to(shutil.which(name) or name)
    (tools / "python3").symlink_to(sys.executable)
    env = {"PATH": str(tools), "HOME": str(tmp_path)}

    def check(*args: str) -> tuple[int, str]:
        done = subprocess.run(
            [str(tools / "bash"), str(MACHINE), "check", *args],
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        return done.returncode, done.stdout

    code, out = check("machine")
    assert code == 1
    assert "::error::missing on this machine: /etc/ragon-release-check-machine (" in out
    for tool in ("docker", "strace", "xvfb-run", "bwrap", "makensis", "certutil"):
        assert f"::error::missing on this machine: tool {tool}\n" in out
    owed = {k for s in rcs.SUITES if not s.explicit_only for k in s.needs}
    made = {
        "RAGON_CONFORM_RAGON",
        "RAGON_T9_BINARY",
        "RAGON_E2E_RAGON",
        "RAGON_E2E_PLAYWRIGHT_DIR",
        "RAGON_IMAGE_SECRET",
        "RAGON_SIDECAR_PIDS",
        "RAGON_REMOTE_REACHABILITY_BIN_DIR",
    }
    assert {k for k in owed if f"variable {k} (" in out} == owed - made
    code, out = check()
    assert code == 1
    owed |= {"RAGON_CANDIDATE_VERSION", "RAGON_GATE_APP", "PLAYWRIGHT_BROWSERS_PATH"}
    assert {k for k in owed if f"variable {k} (" in out} == owed


def _provisioned_machine(tmp_path: Path, marker: str = "/etc/passwd") -> Path:
    """A copy of the machine script that takes MARKER, a file every Linux box has as root's own, as its marker."""
    folder = tmp_path / "checkout" / ".github" / "scripts"
    folder.mkdir(parents=True, exist_ok=True)
    text = MACHINE.read_text(encoding="utf-8")
    line = "MARKER=/etc/ragon-release-check-machine\n"
    assert text.count(line) == 1
    text = text.replace(line, f"MARKER={marker}\n")
    # a build host may run the tests in a user namespace, where root's files belong to the overflow user
    owner = "[[ $owner == 0 ||"
    assert text.count(owner) == 1
    text = text.replace(owner, f"[[ $owner == {Path('/etc/passwd').stat().st_uid} ||")
    copy = folder / MACHINE.name
    copy.write_text(text, encoding="utf-8")
    return copy


@linux_only
@pytest.mark.parametrize("command", ["setup", "start", "stop", "admin", "admin-inside"])
def test_the_machine_script_refuses_a_machine_that_was_not_created_for_it(
    tmp_path: Path, command: str
) -> None:
    """No marker, a plain user's, a link to root's, no plain file: refused, and nothing is touched."""
    own = tmp_path / "own"
    own.write_text("made by hand\n")
    link = tmp_path / "link"
    link.symlink_to("/etc/passwd")
    for marker in (tmp_path / "none", own, link, "/dev/null", "/tmp"):
        home = tmp_path / "home"
        home.mkdir(exist_ok=True)
        done = subprocess.run(
            ["bash", str(_provisioned_machine(tmp_path, str(marker))), command, "company"],
            env={"PATH": "/usr/bin:/bin", "HOME": str(home), "RUNNER_TEMP": str(home)},
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        assert done.returncode == 1, (marker, done.stdout, done.stderr)
        assert f"{command} refused: no {marker} of root's" in done.stderr
        assert list(home.iterdir()) == []


@linux_only
def test_the_marker_is_read_and_never_written_by_the_script() -> None:
    lines = [n for n in MACHINE.read_text(encoding="utf-8").splitlines() if not n.startswith("#")]
    text = "\n".join(lines)
    assert text.count("ragon-release-check-machine") == 1
    assert not re.search(r">+\s*\"?\$\{?MARKER|(?:tee|touch|install|cp|mv)\b.*MARKER", text)
    # the refusal comes before the command itself
    assert text.index('provisioned "$command" ||') < text.index('setup) setup "$@"')


STARTED = ["the app tells its version", "the app has started"]
TO_THE_BUTTON = [*STARTED, "the account state is shown", "the Admin button is there"]
TO_THE_PRIMARY = [
    *STARTED,
    "the person is signed in",
    "the Admin button is there",
    "Admin is pressed",
    "Admin shows the primary",
]
TO_THE_BROWSER = [
    *STARTED,
    "the account state is shown",
    "the Admin button is there",
    "Admin is pressed",
    "Admin says it is opened in the browser on the node",
]
NO_TARGET = (
    "Error: \x1b[2mexpect(\x1b[22m\x1b[31mlocator\x1b[39m\x1b[2m).\x1b[22mtoHaveValue\x1b[2m(\x1b[22m"
    "\x1b[32mexpected\x1b[39m\x1b[2m)\x1b[22m failed\n\n"
    'Locator:  locator(\'[data-admin-control="target-node"]\')\nExpected: \x1b[32m"node-1"\x1b[39m\n'
    "Timeout:  30000ms\nError: element(s) not found\n\nCall log:\n  - waiting for locator"
    "\n\n\n\x1b[0m \x1b[90m 125 |\x1b[39m   }\n> 126 |     await last(); // not closed\n      |     ^\n"
)
NO_BUTTON = (
    "Error: \x1b[2mexpect(\x1b[22m\x1b[31mlocator\x1b[39m\x1b[2m).\x1b[22mtoBeVisible\x1b[2m(\x1b[22m"
    "\x1b[2m)\x1b[22m failed\n\nLocator: getByRole('button', { name: 'Admin', exact: true })\n"
    "Expected: visible\nTimeout: 60000ms\nError: element(s) not found\n\nCall log:\n  - waiting for it"
)
NO_SENTENCE = (
    "Error: \x1b[2mexpect(\x1b[22m\x1b[31mlocator\x1b[39m\x1b[2m).\x1b[22mtoHaveText\x1b[2m(\x1b[22m"
    "\x1b[32mexpected\x1b[39m\x1b[2m)\x1b[22m failed\n\n"
    "Locator: locator('[data-admin-state=\"browser-only\"]')\n"
    'Expected: \x1b[32m"Admin of this node is opened in the browser on the node itself."\x1b[39m\n'
    "Timeout: 30000ms\nError: element(s) not found\n\nCall log:\n  - waiting for locator"
)
TIME_LIMIT = "\x1b[31mTest timeout of 240000ms exceeded.\x1b[39m"


def _report(case: str, steps: list[str], *errors: str, status: str = "failed") -> dict:
    """Playwright's JSON report of one Admin case that stopped in the last of STEPS."""
    done: list[dict] = [{"title": title, "duration": 900} for title in steps]
    if NO_TARGET in errors:
        done[-1]["duration"] = 30_010
    if NO_SENTENCE in errors:
        done[-1]["duration"] = 30_010
    if NO_BUTTON in errors:
        done[-1]["duration"] = 60_010
    if status == "timedOut" and done:
        done[-1]["duration"] = -1  # what Playwright writes for a step that never ended
    elif errors and done:
        done[-1]["error"] = {"message": errors[0]}
    where = {"file": "e2e/admin-entry.e2e.ts", "line": 122, "column": 9}
    result = {
        "status": status,
        "errors": [{"message": text, "location": where} for text in errors],
        "steps": done,
    }
    test = {
        "timeout": 240_000,
        "expectedStatus": "passed",
        "results": [result],
        "status": "expected" if status == "passed" else "unexpected",
    }
    spec = {
        "title": f"packaged Admin opens the primary after {case}",
        "file": "admin-entry.e2e.ts",
        "tests": [test],
    }
    return {"suites": [{"title": "admin-entry.e2e.ts", "specs": [spec]}], "errors": []}


def _admin_case(tmp_path: Path, case: str, report: dict | str | None, ended: int) -> tuple:
    """Run the machine script's `admin CASE` with a stand-in for its namespace that leaves REPORT."""
    tools = tmp_path / "bin"
    tools.mkdir(exist_ok=True)
    made = tmp_path / "made.json"
    made.write_text(report if isinstance(report, str) else json.dumps(report))
    target = tmp_path / "release-check" / f"admin-{case}" / "report.json"
    copy = "" if report is None else f"cp {made} {target}"
    (tools / "bwrap").write_text(
        f'#!/bin/sh\nprintf "%s\\n" "$@" > "$RUNNER_TEMP/namespace-args"\n{copy}\nexit {ended}\n'
    )
    (tools / "bwrap").chmod(0o755)
    script = _provisioned_machine(tmp_path)
    shutil.copy(MACHINE.with_name("release_check_admin_verdict.py"), script.parent)
    done = subprocess.run(
        ["bash", str(script), "admin", case],
        env={
            "PATH": f"{tools}:/usr/bin:/bin",
            "HOME": str(tmp_path),
            "RUNNER_TEMP": str(tmp_path),
            "RAGON_E2E_RAGON": _fake_binary(tmp_path, "1.2.3"),
            "RAGON_GATE_APP": "/bin/true",
            "RAGON_GATE_VERSION": "1.2.3",
            "PLAYWRIGHT_BROWSERS_PATH": str(tmp_path),
        },
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    return done.returncode, done.stdout


class AdminDoorPathTooLongError(AssertionError):
    """The Admin primary's home makes the door socket exceed Linux's path limit."""


@linux_only
def test_admin_primary_home_fits_the_door_socket(tmp_path: Path) -> None:
    from dreamference.node.cluster_door import WEB_SOCKET

    runner = tmp_path / ("runner-" + "x" * 44)
    runner.mkdir()
    report = _report("local", TO_THE_BROWSER, status="passed")
    code, out = _admin_case(runner, "local", report, 0)
    assert code == 0, out
    args = (runner / "namespace-args").read_text().splitlines()
    command = args[args.index("admin-inside") + 1 :]
    case, kind, base, *home = command
    assert (case, kind) == ("local", "local")
    outer_home = Path(base) / "primary"
    inner_home = Path(home[0]) if home else outer_home
    socket_path = inner_home / WEB_SOCKET.removeprefix("~/")
    if len(os.fsencode(socket_path)) > 107:
        raise AdminDoorPathTooLongError(f"{socket_path} exceeds the 107-byte Unix socket limit")
    assert outer_home.is_dir()
    bound = [
        i
        for i in range(len(args))
        if args[i : i + 3] == ["--bind", str(outer_home), str(inner_home)]
    ]
    assert bound
    # the namespace's own /tmp must be mounted first, or it hides the bind
    assert bound[0] > args.index("/tmp")
    # and the inside half must take the home it is given: record the one its first program gets
    python = runner / "venv" / "bin" / "python3"
    python.parent.mkdir(parents=True)
    python.write_text('#!/bin/sh\nprintf "%s" "$HOME" > "$RUNNER_TEMP/primary-home"\nexit 1\n')
    python.chmod(0o755)
    given = runner / "given-home"
    subprocess.run(
        ["bash", str(_provisioned_machine(runner)), "admin-inside", case, kind, base, str(given)],
        env={
            "PATH": "/usr/bin:/bin",
            "HOME": str(runner),
            "RUNNER_TEMP": str(runner),
            "RAGON_E2E_RAGON": _fake_binary(runner, "1.2.3"),
        },
        capture_output=True,
        check=False,
        timeout=60,
    )
    assert (runner / "primary-home").read_text() == str(given)


def _gate_address(gate: subprocess.Popen[str]) -> str:
    """Wait for the gate to report the address it bound."""
    assert gate.stdout is not None
    log = []
    watchdog = threading.Timer(30, gate.kill)
    watchdog.start()
    try:
        for line in gate.stdout:
            log.append(line)
            if match := re.search(r" model gate: on (127\.0\.0\.1:[0-9]+) in front of ", line):
                return match[1]
    finally:
        watchdog.cancel()
    pytest.fail("The gate did not announce its address:\n" + "".join(log)[-2000:])


@linux_only
@pytest.mark.parametrize("kind", ["accounts", "local"])
def test_the_disposable_primary_of_an_admin_case_starts(tmp_path: Path, kind: str) -> None:
    """The primary the script writes is one the gate's own service starts from, with nothing missing."""
    env = {"PATH": "/usr/bin:/bin", "HOME": str(tmp_path), "PYTHONPATH": str(ROOT)}
    helper = MACHINE.with_name("release_check_primary.py")
    made = subprocess.run(
        [sys.executable, str(helper), kind, str(tmp_path / "creds")],
        env=env,
        capture_output=True,
        text=True,
        check=False,
        # Creating the store, staging the gate's files and writing its TLS assets need
        # disk time on a busy runner. Bound setup by the Admin case's own outer limit.
        timeout=400,
    )
    assert made.returncode == 0, made.stderr
    state = tmp_path / ".local" / "state" / "dreamference" / "model-gate"
    # As the machine script starts it: isolated, so only what was copied beside the service is there.
    command = [sys.executable, "-I", "-S", str(state / "model_gate_service.py")]
    command += ["--listen", "127.0.0.1:0", "--upstream", "127.0.0.1:9", "--state", str(state)]
    with subprocess.Popen(
        command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    ) as gate:
        try:
            address = _gate_address(gate)
            with urllib.request.urlopen(f"http://{address}/ragon/v1/info", timeout=30) as reply:
                info = json.load(reply)
            assert info is not None
            assert info["accounts"] is (kind == "accounts")
        finally:
            gate.kill()


@linux_only
def test_an_admin_case_fails_only_at_its_last_check_and_names_the_error(tmp_path: Path) -> None:
    code, out = _admin_case(tmp_path, "company", _report("company", TO_THE_PRIMARY, NO_TARGET), 1)
    assert code == 10, out
    assert "FAIL at the step 'Admin shows the primary': admin-entry.e2e.ts:122: " in out
    assert "target-node" in out and "element(s) not found" in out
    missing = _report("local", TO_THE_BUTTON, NO_BUTTON)
    code, out = _admin_case(tmp_path, "local", missing, 1)
    assert code == 10, out
    assert "FAIL at the step 'the Admin button is there': admin-entry.e2e.ts:122: " in out
    assert "name: 'Admin'" in out and "element(s) not found" in out
    # the last check of local is the app's sentence about the browser (#845, #3818)
    silent = _report("local", TO_THE_BROWSER, NO_SENTENCE)
    code, out = _admin_case(tmp_path, "local", silent, 1)
    assert code == 10, out
    step = "Admin says it is opened in the browser on the node"
    assert f"FAIL at the step '{step}': admin-entry.e2e.ts:122: " in out
    assert "browser-only" in out and "element(s) not found" in out
    # a pass is a pass of both the test and the run
    whole = _report("company", TO_THE_PRIMARY, status="passed")
    assert _admin_case(tmp_path, "company", whole, 0)[0] == 0
    assert _admin_case(tmp_path, "company", whole, 1)[0] == 3
    # a node without accounts passes by the app's sentence, not by a target node (#845)
    browser = _report("local", TO_THE_BROWSER, status="passed")
    assert _admin_case(tmp_path, "local", browser, 0)[0] == 0
    assert (
        _admin_case(tmp_path, "local", _report("local", TO_THE_PRIMARY, status="passed"), 0)[0] == 3
    )


def _closed_while_waiting(note: str, waited: int) -> dict:
    """Playwright words a window that closes under the last check like a missing element."""
    report = _report("company", TO_THE_PRIMARY, NO_TARGET + note)
    result = report["suites"][0]["specs"][0]["tests"][0]["results"][0]
    result["steps"][-1]["duration"] = waited
    return report


def _short_wait(report: dict) -> dict:
    report["suites"][0]["specs"][0]["tests"][0]["results"][0]["steps"][-1]["duration"] = 1012
    return report


def _skipped() -> dict:
    report = _report("company", [], status="skipped")
    report["suites"][0]["specs"][0]["tests"][0].update(expectedStatus="skipped", status="skipped")
    return report


NOT_RUN: dict[str, tuple[str, dict | str | None]] = {
    "no report": ("company", None),
    "half a report": ("company", '{"suites": ['),
    "a report of something else": ("company", "[]"),
    "no test found": ("company", {"suites": [], "errors": [{"message": "Error: No tests found"}]}),
    "the file did not load": (
        "company",
        {**_report("company", TO_THE_PRIMARY, NO_TARGET), "errors": [{"message": "SyntaxError"}]},
    ),
    "another case's report": ("company", _report("restart", TO_THE_PRIMARY, NO_TARGET)),
    "skipped": ("company", _skipped()),
    "no credentials file": ("company", _report("company", [], "Error: ENOENT: creds/pass")),
    "version probe": ("company", _report("company", STARTED[:1], "Error: spawnSync ETIMEDOUT")),
    "crash before the window": (
        "company",
        _report("company", STARTED, "Error: the app named no DevTools endpoint"),
    ),
    "crash before the window, local": (
        "local",
        _report("local", STARTED, "Error: the app named no DevTools endpoint"),
    ),
    "company browser": ("company", _report("company", STARTED, "Error: browserType.launch: x")),
    "bad credentials": (
        "company",
        _report("company", STARTED, "TimeoutError: page.waitForResponse: Timeout 30000ms exceeded"),
    ),
    "not signed in": (
        "company",
        _report(
            "company", TO_THE_PRIMARY[:3], "Error: expect(locator).toHaveCount(expected) failed"
        ),
    ),
    "no account state": (
        "local",
        _report("local", TO_THE_BUTTON[:3], "Error: expect(received).toEqual(expected)"),
    ),
    "time limit at the start": (
        "local",
        _report("local", STARTED, TIME_LIMIT, status="timedOut"),
    ),
    "time limit at the account state": (
        "local",
        _report("local", TO_THE_BUTTON[:3], TIME_LIMIT, status="timedOut"),
    ),
    "time limit at the click": (
        "local",
        _report("local", [*TO_THE_BUTTON, "Admin is pressed"], TIME_LIMIT, status="timedOut"),
    ),
    "time limit at the button": (
        "local",
        _report("local", TO_THE_BUTTON, TIME_LIMIT, status="timedOut"),
    ),
    "a hidden button": (
        "local",
        _report(
            "local",
            TO_THE_BUTTON,
            NO_BUTTON.replace("Error: element(s) not found", "Received: hidden"),
        ),
    ),
    "company with local's error": ("company", _report("company", TO_THE_PRIMARY[:4], NO_BUTTON)),
    "company without a button": (
        "company",
        _report("company", TO_THE_PRIMARY[:4], TIME_LIMIT, status="timedOut"),
    ),
    "time limit at the last check": (
        "company",
        _report("company", TO_THE_PRIMARY, TIME_LIMIT, status="timedOut"),
    ),
    "two errors": (
        "company",
        _report("company", TO_THE_PRIMARY, NO_TARGET, "Error: EBUSY: rmdir"),
    ),
    "two errors, local": (
        "local",
        _report("local", TO_THE_BUTTON, NO_BUTTON, "Error: EBUSY: rmdir"),
    ),
    "the window closed at the last check": (
        "company",
        _report(
            "company", TO_THE_PRIMARY, "Error: Target page, context or browser has been closed"
        ),
    ),
    "the window closed while the last check waited": (
        "company",
        _closed_while_waiting("\n  - Target page, context or browser has been closed", 30_010),
    ),
    "the last check did not wait its time": ("company", _closed_while_waiting("", 1012)),
    "the window closed at the button": (
        "local",
        _report("local", TO_THE_BUTTON, "Error: locator.waitFor: Target page has been closed"),
    ),
    "another node": (
        "company",
        _report(
            "company",
            TO_THE_PRIMARY,
            NO_TARGET.replace("Error: element(s) not found", 'Received: "node-2"'),
        ),
    ),
    "local with company's error": ("local", _report("local", TO_THE_PRIMARY, NO_TARGET)),
    "the sentence not waited for": (
        "local",
        _short_wait(_report("local", TO_THE_BROWSER, NO_SENTENCE)),
    ),
    "company at local's last step": ("company", _report("company", TO_THE_BROWSER, NO_SENTENCE)),
}


@linux_only
@pytest.mark.parametrize("name", NOT_RUN)
def test_an_admin_case_that_stopped_anywhere_else_did_not_run_and_fails_the_step(
    tmp_path: Path, name: str
) -> None:
    """Exit 1 of the run is what the test runner gives for each of these: only the report tells."""
    case, report = NOT_RUN[name]
    code, out = _admin_case(tmp_path, case, report, 1)
    assert code == 3 and "DID NOT RUN" in out, out
    codes = {"restart": 0, "cli": 0, "company": 10, "local": 10, case: code}
    failed, lines, _ = _admin_step(tmp_path, "0.9.11", **codes)
    assert failed == 1 and f"::error::ADMIN_CASE {case}: DID NOT RUN" in lines


@linux_only
@pytest.mark.parametrize("ended", [0, 2, 3, 10, 124, 137, 143])
def test_the_known_failure_counts_only_when_the_test_runner_ended_by_itself(
    tmp_path: Path, ended: int
) -> None:
    """A complete report of the known failure, but a run ended by a time limit or a kill."""
    known = {
        "company": _report("company", TO_THE_PRIMARY, NO_TARGET),
        "local": _report("local", TO_THE_BUTTON, NO_BUTTON),
    }
    for case, report in known.items():
        code, out = _admin_case(tmp_path, case, report, ended)
        assert code == 3 and "DID NOT RUN" in out, out
        codes = {"restart": 0, "cli": 0, "company": 10, "local": 10, case: code}
        assert _admin_step(tmp_path, "0.9.11", **codes)[0] == 1


def test_the_verdict_reads_the_steps_the_case_names() -> None:
    e2e = ROOT / "desktop" / "electron" / "e2e" / "admin-entry.e2e.ts"
    named = re.findall(r'test\.step\("([^"]+)"', e2e.read_text(encoding="utf-8"))
    assert set(named) == {*TO_THE_PRIMARY, *TO_THE_BUTTON, *TO_THE_BROWSER} and len(named) == len(
        set(named)
    )
    reader = MACHINE.with_name("release_check_admin_verdict.py").read_text(encoding="utf-8")
    assert all(f'"{name}"' in reader for name in named)


def test_the_set_up_script_pins_its_downloads_and_leaves_live_searches_off() -> None:
    text = MACHINE.read_text(encoding="utf-8")
    assert len(re.findall(r"^(?:NODE|CODEX)_SHA=[0-9a-f]{64}$", text, re.M)) == 2
    assert text.count('fetch "https://') == 2 and text.count("curl -fsSL") == 1
    assert "live=0" in text
    # packages of the npm registry come by the lockfile's checksums, without their scripts
    assert "npm ci --ignore-scripts" in text and "npx --yes" not in text
    assert 'echo "RAGON_SIDECAR_LIVE_SEARCH_OK=$live"' in text and "live=1" in text
    # it registers no runner
    assert "config.sh" not in text and "registration" not in text


def _admin_step(tmp_path: Path, version: str, **exits: int) -> tuple[int, list[str], list[str]]:
    """Run the Admin step with a stand-in machine script: its exit, its report lines, the cases run."""
    folder = tmp_path / ".github" / "scripts"
    folder.mkdir(parents=True, exist_ok=True)
    ran = tmp_path / "ran"
    ran.write_text("")
    codes = " ".join(f"{name}) exit {code} ;;" for name, code in exits.items())
    (folder / "release_check_machine.sh").write_text(
        f'[ "$1" = admin ] || exit 9\necho "$2" >>"{ran}"\ncase "$2" in {codes} esac\n'
    )
    done = subprocess.run(
        ["bash", "-e", "-c", _step("Check packaged Admin entry on the disposable primaries")],
        cwd=tmp_path,
        env={"PATH": "/usr/bin:/bin", "RAGON_GATE_VERSION": version},
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    return done.returncode, done.stdout.splitlines(), ran.read_text().split()


@linux_only
def test_the_admin_step_reports_the_two_known_cases_of_0_9_11_and_fails_on_anything_else(
    tmp_path: Path,
) -> None:
    good = {"restart": 0, "cli": 0, "company": 0, "local": 0}
    known = {**good, "company": 10, "local": 10}
    code, out, ran = _admin_step(tmp_path, "0.9.11", **known)
    assert (code, ran) == (0, list(good))
    assert out == [
        "ADMIN_CASE restart: PASS",
        "ADMIN_CASE cli: PASS",
        "::warning::ADMIN_CASE company: FAIL (known, not passing in 0.9.11)",
        "::warning::ADMIN_CASE local: FAIL (known, not passing in 0.9.11)",
    ]
    code, out, _ = _admin_step(tmp_path, "0.9.11", **good)
    assert code == 0
    assert [("unexpected" in line) for line in out] == [False, False, True, True]
    # a required case fails the step, and the cases after it still run
    for name in ("restart", "cli"):
        code, out, ran = _admin_step(tmp_path, "0.9.11", **{**known, name: 10})
        assert (code, ran) == (1, list(good))
        assert f"::error::ADMIN_CASE {name}: FAIL" in out
    # a case that did not run is no known failure, nor is the machine script's own exit 1
    for name, bad in [(name, bad) for name in good for bad in (1, 3)]:
        code, out, _ = _admin_step(tmp_path, "0.9.11", **{**known, name: bad})
        assert code == 1 and f"::error::ADMIN_CASE {name}: DID NOT RUN" in out
    # any other release requires all four
    for name in ("company", "local"):
        assert _admin_step(tmp_path, "0.9.12", **{**good, name: 10})[0] == 1
    assert _admin_step(tmp_path, "0.9.12", **good)[0] == 0


def test_the_forge_suite_runs_the_backup_round_trip() -> None:
    # No push to a release line starts forge-container.yml, so this suite is what runs it (#150).
    suite = next(s for s in rcs.SUITES if s.name == "forge-private")
    assert "tests/test_forge_backup.py" in suite.targets
    assert suite.sets == {"RAGON_FORGE_CONTAINER_TESTS": "1"}


@linux_only
def test_the_release_check_says_the_amd64_admin_cases_do_not_run(tmp_path: Path) -> None:
    # Bug #3826: the check's machine is arm64 only, so the amd64 app's Admin entry is not proved.
    wf = yaml.safe_load((ROOT / ".github/workflows/release-check-suites.yml").read_text())
    admin = _step("Check packaged Admin entry on the disposable primaries")
    cases = re.search(r"for entry in (.+); do", admin).group(1).split()
    job = wf["jobs"]["required-suites"]
    assert job["if"] == "${{ always() }}"
    step = next(s for s in job["steps"] if s.get("name", "").startswith("Say which packaged"))
    assert step["if"] == "always()"  # also after the step that fails the job
    summary = tmp_path / "summary.md"
    env = {**os.environ, "GITHUB_STEP_SUMMARY": str(summary)}
    proc = subprocess.run(
        ["bash", "-euo", "pipefail", "-c", step["run"]], env=env, capture_output=True, text=True
    )
    assert proc.returncode == 0, proc.stderr
    for case in cases:
        line = f"ADMIN_CASE {case} (x86_64): NOT RUN"
        assert f"::warning::{line}" in proc.stdout
        assert line in summary.read_text()
