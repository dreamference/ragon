"""The release check's env-gated suites fail when unarmed or skipped (fake-tests audit rows 48-49)."""

import os
import subprocess
import sys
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
        assert [p for t in suite.targets if not list(ROOT.glob(t)) for p in [t]] == []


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
    assert "vars.RELEASE_CHECK_NODE_RUNNER" in job["runs-on"]
    assert any("release_check_suites.py" in s.get("run", "") for s in job["steps"])
    assert not any(s.get("continue-on-error") for s in job["steps"])
    assert data["jobs"]["not-armed"]["steps"][0]["run"].rstrip().endswith("exit 1")


def test_the_release_and_the_dry_run_call_the_suites_and_need_them_to_pass() -> None:
    release = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())["jobs"]
    dry = yaml.safe_load((ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text())[
        "jobs"
    ]
    for jobs in (release, dry):
        assert jobs["suites"]["uses"] == "./.github/workflows/release-check-suites.yml"
    assert "suites" in release["release"]["needs"]
    assert "needs.suites.result == 'success'" in release["release"]["if"]
    # build_ragon=false uploads no ragon-binaries artifact: the suites are skipped, not failed,
    # and a skipped result must not block the release.
    # A draft may name a run by hand instead (the next tests).
    assert release["suites"]["if"] == "${{ inputs.build_ragon && inputs.suites_hand_run == '' }}"
    assert "needs.suites.result == 'skipped'" in release["release"]["if"]
    assert "suites" in dry["report"]["needs"]
    assert "needs.suites.result == 'success'" in dry["report"]["env"]["PASSED"]


def _hand_run_step() -> dict:
    release = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())
    return next(
        s
        for s in release["jobs"]["validate"]["steps"]
        if s.get("name") == "Check the hand run of the release check suites"
    )


def _git(repo: Path, *args: str) -> str:
    identity = ("-c", "user.name=t", "-c", "user.email=t@example.invalid")
    done = subprocess.run(
        ["git", *identity, *args], cwd=repo, check=True, capture_output=True, text=True
    )
    return done.stdout.strip()


def _commit(repo: Path, name: str, text: str) -> str:
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", name)
    return _git(repo, "rev-parse", "HEAD")


def _hand_run(repo: Path, tested: str, head: str, draft: str = "true") -> tuple[int, str]:
    env = {**os.environ, "TESTED": tested, "GITHUB_SHA": head, "DRAFT": draft}
    done = subprocess.run(
        ["bash", "-e", "-c", _hand_run_step()["run"]],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    return done.returncode, done.stdout


def test_the_hand_run_input_is_off_by_default_and_only_validate_lets_it_through() -> None:
    release = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())
    assert release[True]["workflow_dispatch"]["inputs"]["suites_hand_run"]["default"] == ""
    assert _hand_run_step()["if"] == "${{ inputs.suites_hand_run != '' }}"
    for job in ("suites", "release"):
        assert "validate" in release["jobs"][job]["needs"]
    assert "!failure()" in release["jobs"]["release"]["if"]


@pytest.mark.skipif(sys.platform == "win32", reason="the step runs in bash on ubuntu")
def test_a_hand_run_counts_only_for_a_draft_of_the_tested_product(tmp_path: Path) -> None:
    _git(tmp_path, "init", "-q")
    tested = _commit(tmp_path, "product.py", "1")
    _commit(tmp_path, ".github/workflows/release.yml", "2")
    _commit(tmp_path, "tests/test_release_dry_run.py", "2")
    head = _commit(tmp_path, "tests/test_release_check_suites.py", "3")

    code, out = _hand_run(tmp_path, tested, head)
    assert code == 0 and "::warning::" in out
    code, out = _hand_run(tmp_path, tested, head, draft="false")
    assert code == 1 and "for a draft" in out
    for bad in (tested[:12], "HEAD", "yes"):
        code, out = _hand_run(tmp_path, bad, head)
        assert code == 1 and "not a full commit id" in out

    for name in ("product.py", ".github/workflows/release-build.yml", "tests/test_other.py"):
        changed = _commit(tmp_path, name, "4")
        code, out = _hand_run(tmp_path, tested, changed)
        assert code == 1 and name in out
        _git(tmp_path, "reset", "-q", "--hard", head)

    # A directory in the place of an allowed file is not the allowed file.
    (tmp_path / "tests" / "test_release_dry_run.py").unlink()
    below = _commit(tmp_path, "tests/test_release_dry_run.py/product.py", "4")
    code, out = _hand_run(tmp_path, tested, below)
    assert code == 1 and "test_release_dry_run.py/product.py" in out
    _git(tmp_path, "reset", "-q", "--hard", head)

    # An annotated tag resolves to the commit, but its id is not a commit's; nor is an unknown id.
    _git(tmp_path, "tag", "-a", "-m", "t", "marked", tested)
    for other in (_git(tmp_path, "rev-parse", "marked"), "0" * 40):
        code, out = _hand_run(tmp_path, other, head)
        assert code == 1 and "names no commit" in out

    _git(tmp_path, "checkout", "-q", "--orphan", "other")
    stranger = _commit(tmp_path, "product.py", "1")
    code, out = _hand_run(tmp_path, stranger, head)
    assert code == 1 and "is not part of" in out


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
    code, out = _suite_run(tmp_path, monkeypatch, "def test_a():\n    assert False\n", capsys)
    assert code == 1 and "FAIL (1 failed" in out


def test_only_refuses_names_that_are_not_suites(capsys) -> None:
    known = rcs.SUITES[0].name
    assert rcs.main(["--only", known, "typo"]) == 2
    err = capsys.readouterr()
    assert "typo" in err.err and "RELEASE_CHECK_SUITE" not in err.out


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
        assert runs == ["python3 scripts/release_check_suites.py"]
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


def _workflow_steps() -> list[dict]:
    data = yaml.safe_load((ROOT / ".github" / "workflows" / "release-check-suites.yml").read_text())
    return data["jobs"]["suites"]["steps"]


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
