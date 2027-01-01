"""The first job says when no job builds a file the release must carry (scripts/release_asset_plan.py).

In 0.9.11 the release job's asset check refused the run after every build (run 51446428378): it
required the Windows sidecar archive, and no job of that commit built one. The plan reads the build
workflows of this checkout, so these tests also hold them to the names the release publishes.
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import release_asset_plan as plan  # noqa: E402

VERSION = "0.9.99"  # no pin stages it: every file is built by the run
INPUTS = {
    "allow_fewer_assets": False,
    "build_clients": True,
    "build_desk": True,
    "build_desktop": True,
    "build_mac_preview": True,
    "build_ragon": True,
    "build_windows": True,
    "desktop_runner": "ubuntu-24.04-arm",
    "mac_clients": "staged",
    "prerelease": False,
    "ragon_runner": "ubuntu-24.04-arm",
}
SIDECARS = f"ragon-sidecars-{VERSION}-windows-x86_64.zip"
BUILDER = "dreamference/runner/codex_branded_builder.py"
GNU, MAC, WIN = "unknown-linux-gnu", "apple-darwin", "pc-windows-msvc"
EVERYWHERE = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
LINUX_ONLY = (
    "ragon-automation-run-one",
    "ragon-automations",
    "ragon-delegate",
    "ragon-docs",
    "ragon-node-monitor",
    "ragon-signal",
)


def _published_0_9_11() -> set[str]:
    """The files v0.9.11 published, with this version in the names, without the two checksum files."""
    names = {f"dreamference-{VERSION}-py3-none-any.whl", f"dreamference-{VERSION}.tar.gz"}
    names |= {"fit.ps1", "fit.sh", "install.ps1", "install.sh", "plugins-mirror.tar.zst"}
    names |= {"THIRD-PARTY-LICENSE-codex-cli.txt", "THIRD-PARTY-NOTICE-codex-cli.txt"}
    names |= {f"ragon-{VERSION}-release-notes.json", f"ragon-engine-macos-arm64-{VERSION}.tar.gz"}
    names |= {
        f"ragon-engine-{VERSION}-windows-gfx1151.zip",
        "ragon-engine-windows-gfx1151.sha256sums",
    }
    names |= {f"ragon_{VERSION}_{arch}.deb" for arch in ("amd64", "arm64")}
    names |= {f"Ragon-{VERSION}-{arch}-preview.dmg" for arch in ("arm64", "x64")}
    names |= {f"Ragon-Setup-{VERSION}-{arch}.exe" for arch in ("arm64", "x64")}
    for machine in ("aarch64", "x86_64"):
        for system in (GNU, MAC, WIN):
            target = f"{machine}-{system}"
            names |= {f"{name}-{target}.gz" for name in EVERYWHERE}
            names.add(f"ragon-{target}.sha256sums")
            if target != f"aarch64-{WIN}":
                names.add(f"ragon-desk-{target}.tar.zst")
        names |= {f"{name}-{machine}-{GNU}.gz" for name in LINUX_ONLY}
        for name in ("codex-command-runner", "codex-windows-sandbox-setup"):
            names.add(f"{name}-{machine}-{WIN}.gz")
    return names


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    """The workflows and scripts the plan reads, to be changed by a test."""
    root = tmp_path / "checkout"
    shutil.copytree(ROOT / ".github", root / ".github")
    shutil.copytree(
        ROOT / "scripts", root / "scripts", ignore=shutil.ignore_patterns("__pycache__")
    )
    (root / BUILDER).parent.mkdir(parents=True)
    shutil.copy(ROOT / BUILDER, root / BUILDER)
    return root


@pytest.fixture
def previous(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A stand-in for ``gh``: the previous release, v0.9.98, with the names in the returned file."""
    listing = tmp_path / "published.txt"
    listing.write_text(
        "".join(f"{n}\n" for n in sorted(_published_0_9_11())).replace(VERSION, "0.9.98")
    )
    folder = tmp_path / "bin"
    folder.mkdir()
    gh = folder / "gh"
    gh.write_text(
        f'#!/bin/sh\ncase "$2" in list|--paginate) echo v0.9.98;; view) cat "{listing}";; esac\n'
    )
    gh.chmod(0o755)
    if sys.platform == "win32":
        # The release job's Ubuntu step says `python3`; on Windows that name is a Store alias.
        python3 = folder / "python3"
        python3.write_text(f'#!/bin/sh\nexec "{Path(sys.executable).as_posix()}" "$@"\n')
        python3.chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("GITHUB_REPOSITORY", "x/y")
    monkeypatch.setenv("GH_TOKEN", "")
    monkeypatch.setenv("INPUTS", json.dumps(INPUTS))
    return listing


def _edit(root: Path, path: str, old: str, new: str) -> None:
    text = (root / path).read_bytes().decode("utf-8")
    assert old in text, f"{path} has no {old!r}"
    (root / path).write_bytes(text.replace(old, new).encode("utf-8"))


def _run(root: Path, *more: str) -> int:
    return plan.main(["--version", VERSION, "--root", str(root), *more])


@pytest.mark.parametrize("machine", ["aarch64", "x86_64"])
@pytest.mark.parametrize("system", [GNU, MAC, WIN])
def test_the_release_plan_ships_the_profiler(machine, system):
    assert f"ragon-profile-{machine}-{system}.gz" in plan.planned_assets(ROOT, VERSION, INPUTS)


def test_the_plan_names_every_file_the_last_release_published():
    assert _published_0_9_11() - plan.planned_assets(ROOT, VERSION, INPUTS) == set()


def test_only_0_9_12_has_no_desktop_app_for_windows_on_arm():
    def arm_app(version: str) -> set[str]:
        app = {f"Ragon-Setup-{version}-arm64.exe", f"ragon-desktop-{version}-windows-arm64.files"}
        planned = plan.planned_assets(ROOT, version, INPUTS)
        assert {name.replace("arm64", "x64") for name in app} <= planned
        assert f"ragon-aarch64-{WIN}.gz" in planned
        return app & planned

    assert arm_app("0.9.12") == set()
    assert len(arm_app("0.9.13")) == 2


def _new_since_0_9_11() -> set[str]:
    """The files a release of this line carries and v0.9.11 did not, one by one."""
    names = {SIDECARS, "ragon-sidecars-windows-x86_64.sha256sums"}
    names |= {f"ragon-desktop-{VERSION}-windows-{arch}.files" for arch in ("arm64", "x64")}
    names.add(f"ragon-glm53-pair-aarch64-{GNU}.gz")  # staged: the DGX Spark advisor's program
    for machine in ("aarch64", "x86_64"):
        for name in ("ragon-rescue", "ragon-primary-watchdog", "ragon-name", "ragon-profile"):
            names |= {f"{name}-{machine}-{system}.gz" for system in (GNU, MAC, WIN)}
        # Linux had the automations runner already, and never gets the telemetry exporter.
        for name in ("ragon-automation-run-one", "ragon-telemetry-export"):
            names |= {f"{name}-{machine}-{system}.gz" for system in (MAC, WIN)}
    return names


def test_the_plan_adds_only_the_files_new_since_then():
    new = plan.planned_assets(ROOT, VERSION, INPUTS) - _published_0_9_11()
    assert sorted(new) == sorted(_new_since_0_9_11())


@pytest.mark.parametrize("ide", [False, True])
def test_the_plan_is_exactly_what_the_jobs_build(ide):
    built = _published_0_9_11() | _new_since_0_9_11()
    assert len(built) == 113
    if ide:
        built |= {f"ragon-vscode-{VERSION}.vsix", "ragon-vscode.sha256sums"}
    planned = plan.planned_assets(ROOT, VERSION, {**INPUTS, "build_ide_extension": ide})
    assert sorted(planned) == sorted(built)


def test_the_jobs_of_this_commit_build_every_required_file(previous, capsys):
    assert _run(ROOT, "--mode", "live") == 0, capsys.readouterr().out


def test_a_required_file_no_job_builds_stops_the_run_when_live(checkout, previous, capsys):
    """The 0.9.11 fault: the archive is required and nothing calls the workflow that builds it."""
    _edit(
        checkout,
        ".github/workflows/windows.yml",
        "uses: ./.github/workflows/windows-sidecars.yml",
        "",
    )
    assert _run(checkout, "--mode", "live") == 1
    out = capsys.readouterr().out
    assert out.count("::error::") == 1
    assert f"Missing against v0.9.98: {SIDECARS}." in out


@pytest.mark.parametrize("mode", [[], ["--mode", ""], ["--mode", "shadow"], ["--mode", "on"]])
def test_the_same_fault_is_a_warning_by_default(checkout, previous, capsys, mode):
    _edit(
        checkout,
        ".github/workflows/windows.yml",
        "uses: ./.github/workflows/windows-sidecars.yml",
        "",
    )
    assert _run(checkout, *mode) == 0
    out = capsys.readouterr().out
    assert "::warning::" in out and "::error::" not in out
    assert SIDECARS in out and "live would have stopped it" in out


def test_off_checks_nothing(checkout, previous, capsys):
    (checkout / ".github/workflows/release.yml").unlink()
    assert _run(checkout, "--mode", "off") == 0
    assert "::" not in capsys.readouterr().out


@pytest.mark.parametrize(
    ("path", "old", "gone"),
    [
        (
            ".github/workflows/release-build.yml",
            '> "dist/ragon-docs-$target.gz"',
            f"ragon-docs-aarch64-{GNU}.gz",
        ),
        ("scripts/package_ragon.sh", "ragon-code ragon-rescue)", f"ragon-rescue-x86_64-{GNU}.gz"),
        (".github/scripts/package_ragon.py", '"ragon-search", ', f"ragon-search-aarch64-{WIN}.gz"),
        (
            ".github/workflows/release-build.yml",
            "uses: ./.github/workflows/mac-engine.yml",
            f"ragon-engine-macos-arm64-{VERSION}.tar.gz",
        ),
        (
            ".github/workflows/desk-bundles.yml",
            f"- target: x86_64-{MAC}",
            f"ragon-desk-x86_64-{MAC}.tar.zst",
        ),
        (
            ".github/workflows/windows.yml",
            "./release/windows-app-files.ps1 -Folder",
            f"ragon-desktop-{VERSION}-windows-x64.files",
        ),
    ],
)
def test_a_file_its_job_stops_making_is_missed(checkout, previous, capsys, path, old, gone):
    _edit(checkout, path, old, "")
    assert _run(checkout, "--mode", "live") == 1
    assert gone in capsys.readouterr().out


def test_the_builders_own_switch_decides_where_a_command_is_built(checkout):
    switch = "BUILDS_NAME: Final[bool] = sys.platform."
    _edit(
        checkout,
        BUILDER,
        f'{switch}startswith(("linux", "darwin", "win32"))',
        f'{switch}startswith("linux")',
    )
    names = plan.planned_assets(checkout, VERSION, INPUTS)
    assert f"ragon-name-x86_64-{GNU}.gz" in names
    assert f"ragon-name-x86_64-{MAC}.gz" not in names


@pytest.mark.parametrize(
    ("path", "edit", "said"),
    [
        (
            "scripts/package_ragon.sh",
            ("for name in ragon-docs ", "for name in ragon-docs ragon-new "),
            "ragon-new",
        ),
        (
            ".github/scripts/package_ragon.py",
            ("WINDOWS_REQUIRED = (", "RENAMED = ("),
            "WINDOWS_REQUIRED",
        ),
    ],
)
def test_a_list_the_plan_cannot_read_is_said(checkout, previous, capsys, path, edit, said):
    """Not left out in silence, as the 16 files of bug #2906 were."""
    _edit(checkout, path, *edit)
    assert _run(checkout, "--mode", "live") == 1
    out = capsys.readouterr().out
    assert "could not be checked" in out and said in out


def test_a_comment_that_names_a_workflow_builds_nothing(checkout):
    use = "uses: ./.github/workflows/windows-sidecars.yml"
    _edit(checkout, ".github/workflows/windows.yml", use, f"# {use}")
    assert SIDECARS not in plan.planned_assets(checkout, VERSION, INPUTS)


def test_a_pre_release_without_windows_passes(previous, monkeypatch, capsys):
    inputs = {**INPUTS, "prerelease": True, "build_windows": False}
    monkeypatch.setenv("INPUTS", json.dumps(inputs))
    done = plan.main(["--version", "0.9.99-beta.1", "--mode", "live"])
    assert done == 0, capsys.readouterr().out
    names = plan.planned_assets(ROOT, "0.9.99-beta.1", inputs)
    assert "ragon_0.9.99.beta.1_arm64.deb" in names
    assert not [n for n in names if WIN in n or n.endswith((".ps1", ".exe"))]


def test_a_release_without_its_own_notes_passes(previous, capsys):
    assert _run(ROOT, "--skip-release-notes", "true", "--mode", "live") == 0, (
        capsys.readouterr().out
    )
    assert f"ragon-{VERSION}-release-notes.json" not in plan.planned_assets(
        ROOT, VERSION, INPUTS, True
    )


def test_allowed_fewer_files_are_named_and_pass(checkout, previous, monkeypatch, capsys):
    monkeypatch.setenv("INPUTS", json.dumps({**INPUTS, "allow_fewer_assets": True}))
    _edit(
        checkout,
        ".github/workflows/windows.yml",
        "uses: ./.github/workflows/windows-sidecars.yml",
        "",
    )
    assert _run(checkout, "--mode", "live") == 0
    assert f"Publishing with fewer assets than v0.9.98 (allowed by input): missing {SIDECARS}" in (
        capsys.readouterr().out
    )


def test_staged_mac_clients_are_the_files_of_the_pin(checkout):
    pin = json.loads((checkout / ".github/release-clients-macos.json").read_text())
    names = plan.planned_assets(checkout, pin["version"], INPUTS)
    mac = {n for n in names if n.endswith((f"{MAC}.gz", f"{MAC}.sha256sums", ".dmg"))}
    assert mac == set(pin["files"])
    built = plan.planned_assets(checkout, pin["version"], {**INPUTS, "mac_clients": "build"})
    assert f"ragon-primary-watchdog-aarch64-{MAC}.gz" in built


def test_the_check_is_the_release_jobs_own_step():
    text = (ROOT / ".github/workflows/release.yml").read_text()
    env, script = plan.check_step(text)
    steps = yaml.safe_load(text)["jobs"]["release"]["steps"]
    step = next(s for s in steps if s.get("name") == plan.CHECK_STEP)
    assert script == step["run"]
    assert env == step["env"]


@pytest.mark.parametrize(
    ("old", "new", "said"),
    [
        (f"- name: {plan.CHECK_STEP}", "- name: Renamed", "has no step"),
        ("${{ inputs.allow_fewer_assets }}", "${{ inputs.unheard_of }}", "inputs.unheard_of"),
    ],
)
def test_a_step_that_cannot_be_read_is_said(checkout, previous, capsys, old, new, said):
    _edit(checkout, ".github/workflows/release.yml", old, new)
    assert _run(checkout) == 0
    assert said in capsys.readouterr().out
    assert _run(checkout, "--mode", "live") == 1
    assert "::error::" in capsys.readouterr().out


def test_the_first_job_runs_it_in_shadow_before_any_build():
    jobs = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())["jobs"]
    steps = jobs["validate"]["steps"]
    at = next(i for i, s in enumerate(steps) if "release_asset_plan.py" in s.get("run", ""))
    notes = next(i for i, s in enumerate(steps) if s.get("id") == "release-notes")
    assert at > notes  # it needs that step's answer
    assert steps[at]["env"]["MODE"] == "${{ vars.RELEASE_ASSET_PLAN || 'shadow' }}"
    assert steps[at]["env"]["INPUTS"] == "${{ toJSON(inputs) }}"
    assert "continue-on-error" not in steps[at] and "if" not in steps[at]


def _may_link(folder: Path) -> bool:
    """Whether this account can make a symbolic link (an ordinary Windows user cannot)."""
    try:
        (folder / "probe").symlink_to(folder, target_is_directory=True)
    except (OSError, pytest.skip.Exception):  # conftest makes WinError 1314 a skip
        return False
    return True


def test_it_runs_as_a_program_with_the_standard_library_only(previous, tmp_path):
    script = ROOT / "scripts/release_asset_plan.py"
    if _may_link(tmp_path):
        commands = [[sys.executable, "-S", str(script), "--version", VERSION]]
    else:
        # The check step links the checkout as `source`, a right the child process cannot borrow
        # from the wrapper in conftest.py; the plan itself needs no link, and still runs bare.
        code = (
            "import json, sys; sys.path.insert(0, sys.argv[1]); import release_asset_plan as plan; "
            "names = plan.planned_assets(plan.ROOT, sys.argv[2], json.loads(sys.argv[3])); "
            "sys.exit(0 if names else 1)"
        )
        command = [
            sys.executable,
            "-S",
            "-c",
            code,
            str(script.parent),
            VERSION,
            json.dumps(INPUTS),
        ]
        # The program itself starts too; off, it stops before the step that needs a link.
        program = [sys.executable, "-S", str(script), "--version", VERSION, "--mode", "off"]
        commands = [command, program]
    for command in commands:
        done = subprocess.run(command, capture_output=True, text=True, check=False)
        assert done.returncode == 0 and "::" not in done.stdout, done.stdout + done.stderr


@pytest.mark.parametrize(
    ("x64", "engine_runner", "built"),
    [("github", "", False), ("github", '["self-hosted"]', True), ("box", "", True)],
)
def test_the_windows_engine_is_planned_only_when_its_job_runs(x64, engine_runner, built):
    """Bug #2937: with hosted runners only, windows.yml skips the engine job."""
    inputs = {**INPUTS, "windows_x64_runner": x64, "windows_engine_runner": engine_runner}
    planned = plan.planned_assets(ROOT, VERSION, inputs)
    engine = {
        f"ragon-engine-{VERSION}-windows-gfx1151.zip",
        "ragon-engine-windows-gfx1151.sha256sums",
    }
    assert planned & engine == (engine if built else set())
