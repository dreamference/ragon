"""The release check's env-gated suites fail when unarmed or skipped (fake-tests audit rows 48-49)."""

import subprocess
import sys
from pathlib import Path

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
        "RAGON_CONFORM_RAGON", "RAGON_SIDECAR_LIVE", "RAGON_KEYCLOAK_CONTAINER_TESTS",
        "RAGON_FORGE_CONTAINER_TESTS", "RAGON_T9_BINARY", "RAGON_TEST_MAKENSIS",
        "RAGON_SIDECAR_WEB_URL", "RAGON_SIDECAR_FORGE_SSH",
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
        [sys.executable, str(ROOT / "scripts" / "release_check_suites.py"), "--only", "windows-installer", "desktop-parity"],
        env=env, capture_output=True, text=True, check=False, timeout=60,
    )
    assert done.returncode == 1
    assert "FAIL (not armed: RAGON_TEST_MAKENSIS" in done.stdout and "FAIL (not armed: RAGON_T9_BINARY" in done.stdout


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
    dry = yaml.safe_load((ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text())["jobs"]
    for jobs in (release, dry):
        assert jobs["suites"]["uses"] == "./.github/workflows/release-check-suites.yml"
    assert "suites" in release["release"]["needs"]
    assert "needs.suites.result == 'success'" in release["release"]["if"]
    assert "suites" in dry["report"]["needs"]
    assert "needs.suites.result == 'success'" in dry["report"]["env"]["PASSED"]


def test_live_image_refusals_are_by_design_but_any_other_skip_fails(tmp_path: Path) -> None:
    sidecars = next(s for s in rcs.SUITES if s.name == "sidecars")
    body = '<testsuite tests="3" skipped="{n}" failures="0" errors="0"><testcase name="a"/>{cases}</testsuite>'
    by_design = f'<testcase name="b"><skipped message="{rcs.LIVE_IMAGE_SKIP}"/></testcase>'
    other = '<testcase name="c"><skipped message="live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box"/></testcase>'
    path = tmp_path / "j.xml"
    path.write_text(body.format(n=1, cases=by_design))
    assert rcs.junit_counts(path, sidecars.allowed_skips)[1] == 0
    path.write_text(body.format(n=2, cases=by_design + other))
    assert rcs.junit_counts(path, sidecars.allowed_skips)[1] == 1
    assert rcs.junit_counts(path)[1] == 2
    assert "RAGON_SIDECAR_LIVE_SEARCH_OK" in sidecars.needs


def _fake_binary(tmp_path: Path, printed: str) -> str:
    binary = tmp_path / "ragon"
    binary.write_text(f"#!/bin/sh\necho 'ragon {printed}'\n")
    binary.chmod(0o755)
    return str(binary)


def test_a_binary_that_is_not_the_candidate_fails_before_pytest(tmp_path: Path) -> None:
    suite = next(s for s in rcs.SUITES if s.name == "desktop-parity")
    env = {"RAGON_T9_BINARY": _fake_binary(tmp_path, "0.9.9")}
    assert "RAGON_CANDIDATE_VERSION" in rcs.identity_error(suite, env)
    assert "not the candidate 0.9.11" in rcs.identity_error(suite, {**env, "RAGON_CANDIDATE_VERSION": "0.9.11"})
    ok = {"RAGON_T9_BINARY": _fake_binary(tmp_path, "0.9.8+1"), "RAGON_CANDIDATE_VERSION": "0.9.8.1"}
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
