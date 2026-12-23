"""The release check's env-gated suites fail when unarmed or skipped (fake-tests audit rows 48-49)."""

import gzip
import hashlib
import json
import platform
import re
import shutil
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
    assert release["suites"]["if"] == "${{ inputs.build_ragon }}"
    assert "needs.suites.result == 'skipped'" in release["release"]["if"]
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
    # Where a run keeps its search pacing, and its name: both have a default.
    optional = {"RAGON_SIDECAR_PACER_STATE", "RAGON_SIDECAR_RUN_ID"}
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


def test_an_expected_failure_is_not_a_pass(tmp_path: Path, monkeypatch, capsys) -> None:
    body = "import pytest\n\n@pytest.mark.xfail(reason='known')\ndef test_a():\n    assert False\n"
    code, out = _suite_run(tmp_path, monkeypatch, body, capsys)
    assert code == 1 and "FAIL (1 of 1 tests skipped)" in out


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
    owed = {k for s in rcs.SUITES for k in s.needs}
    made = {
        "RAGON_CONFORM_RAGON",
        "RAGON_T9_BINARY",
        "RAGON_E2E_RAGON",
        "RAGON_E2E_PLAYWRIGHT_DIR",
        "RAGON_IMAGE_SECRET",
        "RAGON_SIDECAR_PIDS",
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
    copy = folder / MACHINE.name
    copy.write_text(text.replace(line, f"MARKER={marker}\n"), encoding="utf-8")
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


@linux_only
def test_an_admin_case_that_never_started_did_not_run(tmp_path: Path) -> None:
    """A namespace that cannot be made exits 1, as a failed case does: it must not read as one."""
    tools = tmp_path / "bin"
    tools.mkdir()
    fake = tools / "bwrap"
    env = {
        "PATH": f"{tools}:/usr/bin:/bin",
        "HOME": str(tmp_path),
        "RUNNER_TEMP": str(tmp_path),
        "RAGON_E2E_RAGON": _fake_binary(tmp_path, "1.2.3"),
        "RAGON_GATE_APP": "/bin/true",
        "RAGON_GATE_VERSION": "1.2.3",
        "PLAYWRIGHT_BROWSERS_PATH": str(tmp_path),
    }
    verdict = tmp_path / "release-check" / "admin-company" / "verdict"
    for body, code in (("", 3), (f"echo FAIL >{verdict}", 1), (f"echo PASS >{verdict}", 0)):
        fake.write_text(f"#!/bin/sh\n{body}\nexit 1\n")
        fake.chmod(0o755)
        done = subprocess.run(
            ["bash", str(_provisioned_machine(tmp_path)), "admin", "company"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        assert done.returncode == code, done.stdout + done.stderr


def test_the_set_up_script_pins_its_downloads_and_leaves_live_searches_off() -> None:
    text = MACHINE.read_text(encoding="utf-8")
    assert len(re.findall(r"^(?:NODE|CODEX)_SHA=[0-9a-f]{64}$", text, re.M)) == 2
    assert text.count('fetch "https://') == 2 and text.count("curl -fsSL") == 1
    assert "live=0" in text
    # packages of the npm registry come by the lockfile's checksums, without their scripts
    assert "npm ci --ignore-scripts" in text and "npx --yes" not in text
    assert '((live)) && echo "RAGON_SIDECAR_LIVE_SEARCH_OK=1"' in text
    # it registers no runner
    assert "config.sh" not in text and "registration" not in text
