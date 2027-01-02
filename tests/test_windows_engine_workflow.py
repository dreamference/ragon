"""The release's Windows node engine job: it packs the signed-off engine staged on the self-hosted box.

The workflow is read, never run: the staged files exist only on the Windows runner.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-engine-windows.json"
PACKAGER = ROOT / "scripts" / "package_windows_engine.ps1"
HEX64 = re.compile(r"^[0-9a-f]{64}$")
SIGNED_OFF_EXE = "42c84547bf86dee1a1cdd64e4c39ae35a249918be8da5a9ac3a49d1e2f557aee"
# The engine of 0.9.11 refuses the model under the release runner's service account (tracker #2400).
REFUSED_ENGINE = "7014eb5d68c24d7551055a6594c162b21624be55"


def job() -> dict:
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    return data["jobs"]["engine"]


def script() -> str:
    return next(s for s in job()["steps"] if s.get("name") == "Package the signed-off engine")[
        "run"
    ]


def step(uses: str, steps: list[dict] | None = None) -> dict:
    return next(s for s in (steps or job()["steps"]) if s.get("uses", "").startswith(uses))


def test_only_a_release_build_on_the_self_hosted_runner_packs_the_engine():
    condition = job()["if"]
    assert "inputs.version != ''" in condition
    assert "inputs.windows_x64_runner != 'github'" in condition
    assert "vars.WINDOWS_X64_RUNNER" in job()["runs-on"]


def test_the_engine_can_be_packed_on_another_self_hosted_box_while_x64_builds_on_github():
    condition = job()["if"]
    assert "inputs.windows_engine_runner != ''" in condition
    assert job()["runs-on"].startswith("${{ fromJSON(inputs.windows_engine_runner || ")
    for name in ("release.yml", "release-build.yml"):
        text = (Path(__file__).resolve().parents[1] / ".github" / "workflows" / name).read_text()
        assert "windows_engine_runner: ${{ inputs.windows_engine_runner }}" in text, name


def test_manual_engine_proof_uses_the_pin_and_runs_only_the_engine():
    workflow = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    triggers = workflow[True]  # PyYAML's YAML 1.1 loader reads the key "on" as True.
    assert set(triggers) == {"push", "workflow_dispatch", "workflow_call"}
    assert triggers["push"]["branches"] == ["windows/**"]
    assert triggers["workflow_dispatch"]["inputs"]["engine_proof"] == {
        "description": "Check only the pinned Windows node engine",
        "type": "boolean",
        "default": False,
    }
    assert "engine_proof" not in triggers["workflow_call"]["inputs"]

    jobs = workflow["jobs"]
    engine = jobs["engine"]
    assert "inputs.version != '' || inputs.engine_proof" in engine["if"]
    assert not engine.get("needs")
    for name in ("tools", "ragon", "checks", "sidecars", "supervisor-drills", "fit-check"):
        assert "!inputs.engine_proof" in jobs[name]["if"], name
    assert jobs["desktop"]["needs"] == "ragon"
    assert "if" not in jobs["desktop"]

    resolver = next(step for step in engine["steps"] if step.get("id") == "engine-version")
    assert resolver["if"] == "${{ inputs.engine_proof }}"
    assert "Get-Content -Raw .github/release-engine-windows.json" in resolver["run"]
    assert '"version=$($pin.version)" >> $env:GITHUB_OUTPUT' in resolver["run"]
    for name in ("Package the signed-off engine", "The zip serves a completion"):
        step = next(step for step in engine["steps"] if step.get("name") == name)
        assert step["env"]["RAGON_VERSION"] == (
            "${{ inputs.version || steps.engine-version.outputs.version }}"
        )


@pytest.mark.skipif(sys.platform != "linux", reason="Linux hosted receipt fixtures")
def test_hosted_windows_engine_proof_receipts():
    done = subprocess.run(
        ["bash", str(ROOT / "runs" / "test-ci-result.bash")],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr


def test_the_zip_is_named_as_install_ps1_and_node_update_expect():
    assert "ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip" in script()
    upload = step("actions/upload-artifact@")
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["if-no-files-found"] == "error"


def test_the_packager_runs_on_the_staged_files_alone_and_starts_the_exe():
    text = script()
    assert "./scripts/package_windows_engine.ps1 -BuildDir $in" in text
    assert "-RuntimeDirs @()" in text
    assert "-VerifyArgs '--help' -VerifyExit 0" in text
    checkout = step("actions/checkout@")["with"]["sparse-checkout"]
    assert "scripts/package_windows_engine.ps1" in checkout
    assert ".github/release-engine-windows.json" in checkout


def test_the_zip_that_ships_must_serve_a_completion_before_it_is_uploaded():
    steps = job()["steps"]
    names = [s.get("name") or s.get("uses", "").partition("@")[0] for s in steps]
    serves = names.index("The zip serves a completion")
    assert names.index("Package the signed-off engine") < serves
    assert names.index("actions/setup-python") < serves < names.index("actions/upload-artifact")
    check = steps[serves]
    assert "if" not in check and "continue-on-error" not in check
    assert check["working-directory"] == "engine-pin"
    assert (
        "python scripts/ci/windows_engine_zip_check.py "
        '"dist/ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip" $pin.check_model_dir'
    ) in check["run"]
    assert check["run"].rstrip().endswith("exit $LASTEXITCODE")
    sparse = step("actions/checkout@")["with"]["sparse-checkout"].split()
    assert "scripts/ci/windows_engine_zip_check.py" in sparse
    # The check ends a hung server itself, before the runner ends the job.
    source = (ROOT / "scripts" / "ci" / "windows_engine_zip_check.py").read_text(encoding="utf-8")
    limit = re.search(r"^LIMIT_S: Final\[float\] = ([\d.]+)$", source, re.M)
    assert limit is not None
    assert float(limit.group(1)) / 60 + 10 < job()["timeout-minutes"]


def test_the_staged_files_and_the_zip_are_checked_against_the_pin():
    text = script()
    assert "which the pin does not name" in text
    assert "$want.Count" in text
    assert "ragon-engine-windows-gfx1151.sha256sums" in text


def test_the_pin_names_the_signed_off_exe_and_its_dll_closure():
    pin = json.loads(PIN.read_text(encoding="utf-8"))
    assert set(pin) == {
        "version",
        "engine_commit",
        "input_dir",
        "check_model_dir",
        "proven_zip_sha256",
        "files",
    }
    assert re.fullmatch(r"[0-9a-f]{40}", pin["engine_commit"])
    assert HEX64.match(pin["proven_zip_sha256"])
    files = pin["files"]
    assert files["ragon-serve.exe"] == SIGNED_OFF_EXE
    assert len([name for name in files if name.lower().endswith(".dll")]) == 18
    assert all(HEX64.match(value) for value in files.values())
    # A tracked path: no user profile and no host name.
    assert re.fullmatch(r"C:\\ragon-release\\engine-[0-9a-f]{12}", pin["input_dir"])
    assert pin["input_dir"].endswith(pin["engine_commit"][:12])
    assert re.fullmatch(r"C:\\ragon-release\\[\w.-]+", pin["check_model_dir"])


def check_the_pinned_engine_can_answer(path: Path) -> None:
    """Fail for a pin file of a release from 0.9.12 on that still names the engine of 0.9.11.

    A commit id has no order, so only that engine is refused by name; any other is judged by its answer.
    """
    pin = json.loads(path.read_text(encoding="utf-8"))
    release = tuple(int(part) for part in pin["version"].split("."))
    assert release < (0, 9, 12) or pin["engine_commit"] != REFUSED_ENGINE, "a refused engine"


def pin_copy(folder: Path, version: str, engine_commit: str) -> Path:
    """Write the checked-in pin file with another release and engine into a folder."""
    pin = json.loads(PIN.read_text(encoding="utf-8"))
    pin.update(version=version, engine_commit=engine_commit)
    copy = folder / PIN.name
    copy.write_text(json.dumps(pin, indent=2), encoding="utf-8")
    return copy


def test_the_pin_does_not_carry_the_refused_engine_into_a_new_release(tmp_path):
    check_the_pinned_engine_can_answer(PIN)
    # The same reading must refuse a bad file, or the line above proves nothing.
    with pytest.raises(AssertionError, match="a refused engine"):
        check_the_pinned_engine_can_answer(pin_copy(tmp_path, "0.9.12", REFUSED_ENGINE))


@pytest.mark.parametrize("version", ["0.9.12", "0.9.12.1", "0.10.0"])
def test_a_new_release_with_the_refused_engine_is_refused(version, tmp_path):
    with pytest.raises(AssertionError, match="a refused engine"):
        check_the_pinned_engine_can_answer(pin_copy(tmp_path, version, REFUSED_ENGINE))
    check_the_pinned_engine_can_answer(pin_copy(tmp_path, version, "a" * 40))


def test_the_packager_fails_on_a_missing_dll_and_a_loader_error():
    text = PACKAGER.read_text(encoding="utf-8")
    assert "DLLs found neither in the build" in text
    assert "with PATH reduced to System32" in text
    assert "ENGINE-MANIFEST.txt" in text


def test_a_release_must_match_the_pinned_version_and_a_dry_run_is_let_through():
    # release-dry-run.yml builds setup.py's X.Y.Z-dev.<run>, never the release's number.
    text = script()
    dev = text.index("-match '-dev\\.'")
    mismatch = text.index("pins the engine of $($pin.version), not $base")
    assert dev < mismatch
    assert "} elseif ($pin.version -ne $base) {" in text
    dry_run = (ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text(encoding="utf-8")
    assert 'echo "version=$base-dev.$GITHUB_RUN_NUMBER"' in dry_run


BOX_JOBS = {
    "windows.yml": ("tools", "ragon", "engine"),
    "windows-qa.yml": ("python", "launcher", "launcher-tests", "desktop"),
}
CLEAR = "Clear a sparse checkout left in the work tree"


def test_every_job_on_the_reused_box_work_tree_clears_a_sparse_checkout_before_its_own():
    # actions/checkout leaves core.sparseCheckout set after a non-cone sparse checkout, and the
    # self-hosted runner reuses one work tree for every job: the next job saw .github and scripts only.
    for name, jobs in BOX_JOBS.items():
        data = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))
        for key in jobs:
            steps = data["jobs"][key]["steps"]
            names = [s.get("name") for s in steps]
            first_checkout = next(
                i for i, s in enumerate(steps) if s.get("uses", "").startswith("actions/checkout@")
            )
            assert CLEAR in names[:first_checkout], f"{name}:{key}"
            run = steps[names.index(CLEAR)]["run"]
            assert "git config --local --unset-all core.sparseCheckout" in run
            assert "exit 1" in run
            # pwsh returns $LASTEXITCODE: `git config --get` of an unset key would fail the step.
            assert run.rstrip().endswith("exit 0"), f"{name}:{key}"


def test_the_engine_checkout_stays_out_of_the_shared_work_tree_and_is_removed():
    checkout = step("actions/checkout@")
    assert checkout["with"]["path"] == "engine-pin"
    package = next(s for s in job()["steps"] if s.get("name") == "Package the signed-off engine")
    assert package["working-directory"] == "engine-pin"
    assert step("actions/upload-artifact@")["with"]["path"] == "engine-pin/dist/*"
    last = job()["steps"][-1]
    assert last["if"] == "${{ always() }}"
    assert "Remove-Item -Recurse -Force -ErrorAction SilentlyContinue engine-pin" in last["run"]
    assert last["run"].rstrip().endswith("exit 0")


def supervisor_drills() -> dict:
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    return data["jobs"]["supervisor-drills"]


def check_the_supervisor_drills(drills: dict) -> None:
    """Fail unless one step of the job runs each Windows drill that needs an administrator."""
    # The self-hosted runner is no administrator, so never the runner a variable names.
    assert drills["runs-on"] == "windows-latest"
    assert drills["if"] == "${{ !inputs.engine_proof }}"
    # Found by the test program it runs: other steps come before and after it (tracker #4246).
    steps = [s for s in drills["steps"] if re.search(r"--test drills\b", s.get("run", ""))]
    assert len(steps) == 1, "one step runs the supervisor drills"
    assert "if" not in steps[0] and not steps[0].get("continue-on-error")
    run = steps[0]["run"]
    named = re.findall(r"(?<!\S)(?:registered::)?an?_\w+", run)
    source = (ROOT / "ragon-rs" / "supervisor" / "tests" / "drills.rs").read_text(encoding="utf-8")
    registered = source.split("\nmod registered {", 1)[1].split("\n}\n", 1)[0]
    ignored = re.findall(r"#\[ignore = [^\n]*\n\s*fn (\w+)\(\)", registered)
    assert ignored and "fn a_started_server_comes_back_after_a_kill_and_answers()" in source
    assert sorted(named) == sorted(
        ["a_started_server_comes_back_after_a_kill_and_answers"]
        + [f"registered::{name}" for name in ignored]
    )
    assert "--include-ignored" in run and 'grep -q "^test result: ok. 1 passed"' in run


def test_the_supervisor_drills_run_as_an_administrator_and_exist():
    """Tracker #285 and #287: ignored drills are run by name, and a name that matches nothing passes."""
    check_the_supervisor_drills(supervisor_drills())


@pytest.mark.parametrize(
    "broken",
    ["one drill gone", "no such step", "other runner", "job skipped", "step skipped", "no count"],
)
def test_supervisor_drills_that_do_not_all_run_are_refused(broken):
    """Tracker #4246: finding the step by what it runs lets nothing through that was red before."""
    drills = supervisor_drills()
    step = next(s for s in drills["steps"] if "--test drills" in s.get("run", ""))
    if broken == "one drill gone":
        name = "registered::a_job_of_the_service_reads_none_of_its_keys"
        assert name in step["run"]
        step["run"] = step["run"].replace(name, "")
    elif broken == "no such step":
        drills["steps"].remove(step)
    elif broken == "other runner":
        drills["runs-on"] = "${{ vars.WINDOWS_RUNNER }}"
    elif broken == "job skipped":
        drills["if"] = "false"
    elif broken == "step skipped":
        step["if"] = "false"
    else:
        step["run"] = step["run"].replace("grep -q", "true")
    with pytest.raises(AssertionError):
        check_the_supervisor_drills(drills)


def test_the_guarded_services_are_tested_with_the_real_service_manager():
    """Trackers #1253 and #217: the ignored tests run, and a run without them is red."""
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    steps = data["jobs"]["supervisor-drills"]["steps"]
    run = next(step["run"] for step in steps if "update-rollback" in step.get("run", ""))
    for name in ("services", "windows_rollback", "firewall"):
        source = ROOT / "ragon-rs/update-rollback/tests" / f"{name}.rs"
        tests = source.read_text(encoding="utf-8").count("#[test]")
        assert re.search(
            rf"--test {name} -- --include-ignored .*\n"
            rf' *grep -q "\^test result: ok\. {tests} passed"',
            run,
        )


def test_the_ragon_job_runs_the_chat_crates_tests_of_the_hooks_secret():
    """A Windows-only test that no Linux job compiles; cargo is green for a filter that names none."""
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    steps = data["jobs"]["ragon"]["steps"]
    run = next(s for s in steps if s.get("name") == "Launcher tests")["run"]
    lines = [line.strip() for line in run.splitlines()]
    command = lines.index("cargo test --release -p ragon-chat --lib hooks::tests::")
    assert lines[command + 1] == "if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
    hooks = (ROOT / "ragon-rs" / "chat" / "src" / "hooks.rs").read_text(encoding="utf-8")
    tests = hooks.partition("\nmod tests {")[2]
    assert "fn windows_listener_rejects_a_secret_other_accounts_can_read_or_write()" in tests


ADVISOR = "ragon-advisor-packed.exe"
FIRST_WITH_ADVISOR = (0, 9, 12)
PWSH = shutil.which("pwsh") or "pwsh"  # with RAGON_REQUIRE_PWSH, as in CI, a missing one fails
needs_pwsh = pytest.mark.skipif(
    sys.platform == "win32"
    or (shutil.which("pwsh") is None and not os.environ.get("RAGON_REQUIRE_PWSH")),
    reason="needs PowerShell on Linux or macOS: shell scripts and a folder stand in for Windows",
)


def test_the_pin_of_a_release_with_the_advisor_names_its_program():
    pin = json.loads(PIN.read_text(encoding="utf-8"))
    version = tuple(int(part) for part in pin["version"].split("."))
    assert version < FIRST_WITH_ADVISOR or ADVISOR in pin["files"]


def program(*dlls: str) -> bytes:
    """The smallest file with the import table that the packager reads: a PE32+ of one section."""
    names, table = b"", b""
    start = 0x1000 + 20 * (len(dlls) + 1)
    for dll in dlls:
        table += struct.pack("<5I", 0, 0, 0, start + len(names), 0)
        names += dll.encode() + b"\0"
    body = table + bytes(20) + names
    optional = struct.pack("<H", 0x20B).ljust(112, b"\0") + bytes(8) + struct.pack("<2I", 0x1000, 1)
    optional = optional.ljust(240, b"\0")
    section = b".idata\0\0" + struct.pack("<4I", len(body), 0x1000, len(body), 0x200) + bytes(16)
    coff = struct.pack("<2H3I2H", 0x8664, 1, 0, 0, 0, len(optional), 0)
    header = (
        b"MZ".ljust(0x3C, b"\0") + struct.pack("<I", 0x40) + b"PE\0\0" + coff + optional + section
    )
    return header.ljust(0x200, b"\0") + body


class Runner:
    """The release job's packing step on stand-in files; the programs are packed, not started."""

    def __init__(self, folder: Path) -> None:
        self.folder, self.staged = folder, folder / "staged"
        self.staged.mkdir()
        (folder / ".github").mkdir()
        (folder / "scripts").mkdir()
        (folder / "windows" / "System32").mkdir(parents=True)
        (folder / "scripts" / PACKAGER.name).write_text(
            "param($BuildDir, $Version, $Commit, $OutDir, $RuntimeDirs, $VerifyArgs, $VerifyExit,"
            " [switch]$WithoutAdvisor, $PinnedVersion)\n"
            f"& '{PACKAGER}' -BuildDir $BuildDir -Version $Version -Commit $Commit -OutDir $OutDir"
            " -RuntimeDirs $RuntimeDirs -WithoutAdvisor:$WithoutAdvisor -PinnedVersion $PinnedVersion\n",
            encoding="utf-8",
        )
        self.stage("ragon-serve.exe", program("engine.dll"))
        self.stage("engine.dll", program())
        self.stage(ADVISOR, program("engine.dll", "link.dll"))
        self.stage("link.dll", program("crypto.dll"))
        self.stage("crypto.dll", program())

    def stage(self, name: str, data: bytes) -> None:
        (self.staged / name).write_bytes(data)

    def hashes(self) -> dict[str, str]:
        return {
            path.name: hashlib.sha256(path.read_bytes()).hexdigest()
            for path in self.staged.iterdir()
        }

    def run(
        self, version: str, pinned: str, files: dict[str, str] | None = None
    ) -> tuple[int, str]:
        """Args: files: What the pin names; what is staged now when None."""
        pin = {
            "version": pinned,
            "engine_commit": "0" * 40,
            "input_dir": str(self.staged),
            "proven_zip_sha256": "0" * 64,
            "files": self.hashes() if files is None else files,
        }
        (self.folder / ".github" / PIN.name).write_text(json.dumps(pin), encoding="utf-8")
        temp = self.folder / "temp"
        temp.mkdir(exist_ok=True)
        environment = {
            **os.environ,
            "RAGON_VERSION": version,
            "RUNNER_TEMP": str(temp),
            "SystemRoot": str(self.folder / "windows"),
        }
        (self.folder / "step.ps1").write_text(script(), encoding="utf-8")
        done = subprocess.run(
            [PWSH, "-NoProfile", "-NonInteractive", "-File", "step.ps1"],
            cwd=self.folder, env=environment, capture_output=True, text=True, timeout=120, check=False,
        )  # fmt: skip
        return done.returncode, done.stdout + done.stderr

    def zipped(self, version: str) -> set[str]:
        path = self.folder / "dist" / f"ragon-engine-{version}-windows-gfx1151.zip"
        with zipfile.ZipFile(path) as opened:
            return set(opened.namelist())


def no_archive(folder: Path) -> bool:
    return not (folder / "dist").exists() and not list(folder.rglob("*.zip"))


@needs_pwsh
@pytest.mark.xfail(strict=True, reason="bug #6816: engine ZIP omits the Microsoft CRT notice")
def test_engine_zip_ships_the_microsoft_notice_for_pinned_runtime(tmp_path, monkeypatch):
    runner = Runner(tmp_path)
    name = "msvcp140.dll"
    runtime = program()
    runner.stage("engine.dll", program(name))
    runner.stage(name, runtime)
    redist = tmp_path / "redist"
    crt = redist / "x64" / "Microsoft.VC143.CRT"
    crt.mkdir(parents=True)
    (crt / name).write_bytes(runtime)
    monkeypatch.setenv("VCToolsRedistDir", str(redist))

    code, said = runner.run("0.9.12", "0.9.12")

    assert code == 0, said
    assert name in runner.zipped("0.9.12")
    path = tmp_path / "dist/ragon-engine-0.9.12-windows-gfx1151.zip"
    with zipfile.ZipFile(path) as archive:
        notice = "MICROSOFT-VC-RUNTIME-LICENSE.txt"
        assert notice in archive.namelist()
        assert b"https://aka.ms/vs/17/redistribution" in archive.read(notice)
        assert notice.encode() in archive.read("ENGINE-MANIFEST.txt")


@needs_pwsh
@pytest.mark.xfail(strict=True, reason="bug #6816: engine ships CRT outside the toolset redist")
@pytest.mark.parametrize("old_source", ["staged", "windows/System32"])
def test_engine_packager_takes_runtime_from_toolset_redist(tmp_path, old_source):
    runner = Runner(tmp_path)
    name = "msvcp140.dll"
    runner.stage("engine.dll", program(name))
    (tmp_path / old_source / name).write_bytes(program())
    redist = tmp_path / "redist"
    crt = redist / "x64" / "Microsoft.VC143.CRT"
    crt.mkdir(parents=True)
    runtime = program("api-ms-win-crt-runtime-l1-1-0.dll")
    (crt / name).write_bytes(runtime)
    output = tmp_path / "dist"

    done = subprocess.run(
        [
            PWSH, "-NoProfile", "-NonInteractive", "-File", str(PACKAGER),
            "-BuildDir", str(runner.staged), "-Version", "0.9.12", "-OutDir", str(output),
        ],
        env={
            **os.environ,
            "SystemRoot": str(tmp_path / "windows"),
            "VCToolsRedistDir": str(redist),
        },
        capture_output=True, text=True, timeout=120, check=False,
    )  # fmt: skip

    assert done.returncode == 0, done.stdout + done.stderr
    with zipfile.ZipFile(output / "ragon-engine-0.9.12-windows-gfx1151.zip") as archive:
        assert archive.read(name) == runtime


@needs_pwsh
def test_the_zip_has_the_advisors_program_and_the_dlls_that_only_it_loads(tmp_path):
    """Tracker #3152: setup of a Windows pair starts this program from the installed node."""
    runner = Runner(tmp_path)
    code, said = runner.run("0.9.12", "0.9.12")
    assert code == 0, said
    assert runner.zipped("0.9.12") == {
        "ragon-serve.exe", "engine.dll", ADVISOR, "link.dll", "crypto.dll", "ENGINE-MANIFEST.txt",
    }  # fmt: skip


@needs_pwsh
@pytest.mark.parametrize("version", ["0.9.12", "0.9.12-rc.1", "0.9.12-dev.7"])
def test_a_package_without_the_advisors_program_is_refused(tmp_path, version):
    runner = Runner(tmp_path)
    for name in (ADVISOR, "link.dll", "crypto.dll"):
        (runner.staged / name).unlink()
    code, said = runner.run(version, "0.9.12")
    assert code != 0 and f"does not name {ADVISOR}" in said, said
    assert not (tmp_path / "dist").exists()


@needs_pwsh
def test_a_dry_run_still_packs_the_engine_of_an_older_release_and_warns(tmp_path):
    runner = Runner(tmp_path)
    for name in (ADVISOR, "link.dll", "crypto.dll"):
        (runner.staged / name).unlink()
    code, said = runner.run("0.9.12-dev.7", "0.9.11")
    assert code == 0 and f"::warning::the engine pinned for 0.9.11 has no {ADVISOR}" in said, said
    assert ADVISOR not in runner.zipped("0.9.12-dev.7")


@needs_pwsh
def test_a_dll_that_only_the_advisors_program_loads_must_be_staged(tmp_path):
    runner = Runner(tmp_path)
    (runner.staged / "crypto.dll").unlink()
    code, said = runner.run("0.9.12", "0.9.12")
    assert code != 0 and "crypto.dll (imported by link.dll)" in said, said


@needs_pwsh
@pytest.mark.parametrize("name", [ADVISOR, "link.dll"])
def test_a_staged_file_that_is_not_the_pinned_one_stops_the_build(tmp_path, name):
    """Tracker #3152: the Advisor's program and its DLLs are held to the pin like the engine."""
    runner = Runner(tmp_path)
    files = runner.hashes()
    runner.stage(name, (runner.staged / name).read_bytes() + b"other")
    code, said = runner.run("0.9.12", "0.9.12", files)
    assert code != 0 and f"::error::{name} is " in said and f"the pin is {files[name]}" in said, (
        said
    )
    assert not (tmp_path / "dist").exists()


@needs_pwsh
@pytest.mark.parametrize("version", ["0.9.12", "0.9.12-rc.1", "0.9.12-dev.7"])
@pytest.mark.parametrize("missing", [[ADVISOR], ["link.dll"], [ADVISOR, "link.dll", "crypto.dll"]])
def test_pinned_files_that_are_not_staged_are_named_and_stop_the_build(tmp_path, missing, version):
    """Tracker #3152: a file count alone does not say that the Advisor's program is the one missing."""
    runner = Runner(tmp_path)
    files = runner.hashes()
    for name in missing:
        (runner.staged / name).unlink()
    code, said = runner.run(version, "0.9.12", files)
    error = next(line for line in said.splitlines() if line.startswith("::error::"))
    assert code != 0 and "which the pin names" in error, said
    assert {name for name in files if name in error} == set(missing), said
    assert no_archive(tmp_path)


@needs_pwsh
def test_a_missing_program_is_named_also_when_another_staged_file_is_the_wrong_one(tmp_path):
    runner = Runner(tmp_path)
    files = runner.hashes()
    (runner.staged / ADVISOR).unlink()
    runner.stage("engine.dll", program("other.dll"))
    code, said = runner.run("0.9.12", "0.9.12", files)
    assert code != 0 and ADVISOR in said, said
    assert no_archive(tmp_path)


@needs_pwsh
@pytest.mark.parametrize("version", ["0.9.12", "0.9.12-rc.1"])
def test_a_release_on_the_pin_of_an_engine_before_the_advisor_names_both_faults(tmp_path, version):
    """Tracker #3152: the new version number alone would not make this pin a complete one."""
    runner = Runner(tmp_path)
    for name in (ADVISOR, "link.dll", "crypto.dll"):
        (runner.staged / name).unlink()
    code, said = runner.run(version, "0.9.11")
    assert code != 0 and "pins the engine of 0.9.11, not 0.9.12" in said, said
    assert f"does not name {ADVISOR}" in said, said
    assert no_archive(tmp_path)


@needs_pwsh
def test_a_pin_of_another_release_that_names_the_program_is_refused_for_its_version(tmp_path):
    code, said = Runner(tmp_path).run("0.9.13", "0.9.12")
    assert code != 0 and "pins the engine of 0.9.12, not 0.9.13" in said, said
    assert "does not name" not in said, said
    assert no_archive(tmp_path)


@needs_pwsh
def test_the_packager_itself_refuses_a_build_without_the_advisors_program(tmp_path):
    runner = Runner(tmp_path)
    (runner.staged / ADVISOR).unlink()
    done = subprocess.run(
        [PWSH, "-NoProfile", "-File", str(PACKAGER), "-BuildDir", str(runner.staged),
         "-Version", "0.9.12", "-OutDir", str(tmp_path / "out")],
        env={**os.environ, "SystemRoot": str(tmp_path / "windows")},
        capture_output=True, text=True, timeout=120, check=False,
    )  # fmt: skip
    assert done.returncode != 0 and ADVISOR in done.stdout + done.stderr
    assert not list(tmp_path.glob("out/*.zip"))


@needs_pwsh
def test_only_a_dry_run_may_do_without_the_advisors_program(tmp_path):
    runner = Runner(tmp_path)
    for name in (ADVISOR, "link.dll", "crypto.dll"):
        (runner.staged / name).unlink()
    code, said = runner.run("0.9.11", "0.9.11")
    assert code != 0 and f"does not name {ADVISOR}" in said, said


@needs_pwsh
@pytest.mark.parametrize(("ends", "accepted"), [(1, True), (0, False), (53, False)])
def test_the_packager_starts_a_program_without_the_boxs_own_settings(tmp_path, ends, accepted):
    """Shell scripts stand in for the programs, which only Windows can start."""
    text = PACKAGER.read_text(encoding="utf-8")
    start = text[text.index("function Test-Program") : text.index("if ($VerifyArgs -ne '') {")]
    stand_in = tmp_path / ADVISOR
    stand_in.write_text(
        f'#!/bin/sh\n[ -z "$HIP_PATH$RAGON_ADVISOR_WINDOWS_PAIR" ] || exit 9\nexit {ends}\n'
    )
    stand_in.chmod(0o755)
    (tmp_path / "start.ps1").write_text(
        f"$ErrorActionPreference = 'Stop'\n$stage = '{tmp_path}'\n$system = '/nowhere'\n{start}\n"
        f"Test-Program '{ADVISOR}' '' 1\n",
        encoding="utf-8",
    )
    done = subprocess.run(
        [PWSH, "-NoProfile", "-File", str(tmp_path / "start.ps1")],
        env={**os.environ, "HIP_PATH": "x", "RAGON_ADVISOR_WINDOWS_PAIR": "1"},
        capture_output=True, text=True, timeout=120, check=False,
    )  # fmt: skip
    assert (done.returncode == 0) is accepted, done.stdout + done.stderr


GRAPHICS_MEMORY = "ragon-graphics-memory.exe"


@needs_pwsh
@pytest.mark.parametrize("entry", ["packager", "workflow"])
def test_packaging_fails_without_the_graphics_memory_program(tmp_path, entry):
    runner = Runner(tmp_path)
    if entry == "workflow":
        code, said = runner.run("0.9.13-rc.1", "0.9.13")
        assert code != 0 and f"does not name {GRAPHICS_MEMORY}" in said, said
    else:
        done = subprocess.run(
            [
                PWSH, "-NoProfile", "-NonInteractive", "-File", str(PACKAGER),
                "-BuildDir", str(runner.staged), "-Version", "0.9.13",
                "-OutDir", str(tmp_path / "dist"),
            ],
            env={**os.environ, "SystemRoot": str(tmp_path / "windows")},
            capture_output=True, text=True, timeout=120, check=False,
        )  # fmt: skip
        said = done.stdout + done.stderr
        assert done.returncode != 0 and GRAPHICS_MEMORY in said, said
    assert no_archive(tmp_path)


@needs_pwsh
def test_a_dry_run_can_pack_an_older_engine_without_the_graphics_memory_program(tmp_path):
    runner = Runner(tmp_path)
    code, said = runner.run("0.9.13-dev.7", "0.9.12")
    assert code == 0, said
    assert GRAPHICS_MEMORY not in runner.zipped("0.9.13-dev.7")


@needs_pwsh
@pytest.mark.parametrize("version", ["0.9.12", "0.9.13"])
def test_the_zip_has_the_program_that_sets_the_graphics_memory(tmp_path, version):
    """Tracker #4440. No import table names it, so the packager has to."""
    runner = Runner(tmp_path)
    runner.stage(GRAPHICS_MEMORY, program())
    code, said = runner.run(version, version)
    assert code == 0, said
    assert GRAPHICS_MEMORY in runner.zipped(version)


def test_the_node_starts_the_graphics_memory_program_from_the_installed_engine():
    node = (ROOT / "ragon-rs/supervisor/src/memory_setup_windows.rs").read_text(encoding="utf-8")
    assert rf"\Ragon\current\engine\{GRAPHICS_MEMORY}" in node


_GH_EXPR_TOKEN = re.compile(
    r"\s*(?:(&&|\|\||==|!=|!|\(|\)|,)|'([^']*)'|([A-Za-z_][A-Za-z0-9_.-]*))"
)


def _tokenize_if(expr: str) -> list[tuple[str, str]]:
    body = expr.strip()
    if body.startswith("${{") and body.endswith("}}"):
        body = body[3:-2].strip()
    tokens: list[tuple[str, str]] = []
    pos = 0
    while pos < len(body):
        match = _GH_EXPR_TOKEN.match(body, pos)
        assert match is not None, f"unparsed expression at {body[pos:]!r}"
        op, string, ident = match.groups()
        if op is not None:
            tokens.append(("OP", op))
        elif string is not None:
            tokens.append(("STR", string))
        elif ident is not None:
            tokens.append(("ID", ident))
        pos = match.end()
    return tokens


def _if_call(name: str, args: list[object], dep_results: list[str]) -> object:
    handlers = {
        "always": lambda: True,
        "cancelled": lambda: False,
        "failure": lambda: "failure" in dep_results,
        "success": lambda: all(r == "success" for r in dep_results),
        "contains": lambda: str(args[1]).lower() in str(args[0]).lower(),
        "startsWith": lambda: str(args[0]).lower().startswith(str(args[1]).lower()),
    }
    return handlers[name]()


def _if_atom(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    kind, value = tokens[idx]
    idx += 1
    if kind == "STR":
        return value, idx
    if (kind, value) == ("OP", "("):
        inner, idx = _if_or(tokens, idx, context, dep_results)
        assert tokens[idx] == ("OP", ")")
        return inner, idx + 1
    if idx < len(tokens) and tokens[idx] == ("OP", "("):
        idx += 1
        args: list[object] = []
        while tokens[idx] != ("OP", ")"):
            arg, idx = _if_or(tokens, idx, context, dep_results)
            args.append(arg)
            if tokens[idx] == ("OP", ","):
                idx += 1
        return _if_call(value, args, dep_results), idx + 1
    if value in ("true", "false"):
        return value == "true", idx
    return context.get(value, ""), idx


def _if_unary(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    if idx < len(tokens) and tokens[idx] == ("OP", "!"):
        val, next_idx = _if_unary(tokens, idx + 1, context, dep_results)
        return not bool(val), next_idx
    return _if_atom(tokens, idx, context, dep_results)


def _if_eq(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _if_unary(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx][0] == "OP" and tokens[idx][1] in ("==", "!="):
        op = tokens[idx][1]
        rhs, idx = _if_unary(tokens, idx + 1, context, dep_results)
        eq = (
            val.lower() == rhs.lower()
            if isinstance(val, str) and isinstance(rhs, str)
            else val == rhs
        )
        val = eq if op == "==" else not eq
    return val, idx


def _if_and(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _if_eq(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx] == ("OP", "&&"):
        rhs, idx = _if_eq(tokens, idx + 1, context, dep_results)
        val = rhs if bool(val) else val
    return val, idx


def _if_or(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _if_and(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx] == ("OP", "||"):
        rhs, idx = _if_and(tokens, idx + 1, context, dep_results)
        val = val if bool(val) else rhs
    return val, idx


def _windows_job_runs(
    spec: dict,
    dep_outcomes: dict[str, str],
    inputs: dict[str, object],
    variables: dict[str, str],
    event_name: str,
) -> bool:
    dep_results = list(dep_outcomes.values())
    raw = str(spec.get("if", ""))
    if not raw:
        return all(r == "success" for r in dep_results)
    status_funcs = ("always()", "failure()", "cancelled()", "success()")
    if (
        dep_results
        and not any(fn in raw for fn in status_funcs)
        and not all(r == "success" for r in dep_results)
    ):
        return False
    context: dict[str, object] = {
        "github.event_name": event_name,
        **{f"inputs.{k}": v for k, v in inputs.items()},
        **{f"vars.{k}": v for k, v in variables.items()},
        **{f"needs.{d}.result": outcome for d, outcome in dep_outcomes.items()},
    }
    tokens = _tokenize_if(raw)
    val, end = _if_or(tokens, 0, context, dep_results)
    assert end == len(tokens)
    return bool(val)


def _windows_runnable_jobs(
    inputs: dict[str, object], variables: dict[str, str], event_name: str = "workflow_dispatch"
) -> dict[str, dict]:
    workflow = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    all_jobs: dict[str, dict] = workflow["jobs"]
    outcomes: dict[str, str] = {}
    runnable: dict[str, dict] = {}
    while len(outcomes) < len(all_jobs):
        for name, spec in all_jobs.items():
            if name in outcomes:
                continue
            needs = spec.get("needs", [])
            deps = [needs] if isinstance(needs, str) else list(needs)
            if any(d not in outcomes for d in deps):
                continue
            dep_map = {d: outcomes[d] for d in deps}
            if _windows_job_runs(spec, dep_map, inputs, variables, event_name):
                runnable[name] = spec
                outcomes[name] = "success"
            else:
                outcomes[name] = "skipped"
    return runnable


def _job_fails_naming_runner(spec: dict) -> bool:
    ubuntu_bash = spec.get("runs-on") == "ubuntu-latest"
    for s in spec.get("steps", []):
        run_text = s.get("run", "")
        if not run_text:
            continue
        if ubuntu_bash and s.get("shell", "bash") == "bash":
            done = subprocess.run(
                ["bash", "-euo", "pipefail", "-c", run_text],
                capture_output=True,
                text=True,
                check=False,
            )
            if done.returncode != 0 and "windows_engine_runner" in (done.stdout + done.stderr):
                return True
        elif "windows_engine_runner" in run_text and ("exit 1" in run_text or "throw" in run_text):
            return True
    return False


@pytest.mark.skipif(sys.platform == "win32", reason="runs the ubuntu job's bash steps")
def test_engine_proof_without_a_runner_fails_with_a_message():
    cases = [
        (
            {"engine_proof": True, "windows_x64_runner": "github", "windows_engine_runner": ""},
            {"WINDOWS_X64_RUNNER": '["self-hosted","windows","x64"]'},
        ),
        (
            {"engine_proof": True, "windows_x64_runner": "box", "windows_engine_runner": ""},
            {"WINDOWS_X64_RUNNER": ""},
        ),
    ]
    for overrides, variables in cases:
        inputs = {"display_version": "", "sign": False, "version": "", **overrides}
        active = _windows_runnable_jobs(inputs, variables)
        assert active, "every job was skipped"
        assert "engine" not in active and "tools" not in active and "ragon" not in active
        assert any(_job_fails_naming_runner(spec) for spec in active.values()), active
