"""Every asset an installer fetches is built by a workflow the release runs and required by release.yml.

The installers' own tests (test_install_node_ps1.py, test_release_install.py) fake the release's asset
list, so a release could ship without the file an installer demands and every one stayed green
(fake-tests audit row 4: ragon_<version>_amd64.deb). These tests read the real workflows.
"""

import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"


def _load(name: str) -> dict:
    return yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))


def _on(workflow: dict) -> dict:
    return workflow.get("on") or workflow[True]


def _release_build_jobs() -> dict:
    return _load("release-build.yml")["jobs"]


def _reachable_workflows() -> set[str]:
    """release.yml -> release-build.yml -> the workflows its jobs call, transitively."""
    seen: set[str] = set()
    todo = ["release.yml"]
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        for job in _load(name)["jobs"].values():
            uses = job.get("uses", "")
            if uses.startswith("./.github/workflows/"):
                todo.append(uses.rsplit("/", 1)[1])
    return seen


def _uploaded_artifact_names(workflow: str) -> list[str]:
    names = []
    for job in _load(workflow)["jobs"].values():
        for step in job.get("steps", []):
            if str(step.get("uses", "")).startswith("actions/upload-artifact"):
                names.append(str(step["with"]["name"]))
    return names


def _asset_check_flags() -> str:
    """The release job's step that runs release_asset_check.py, as written."""
    text = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")
    start = text.index("- name: Check the assets against the previous release")
    return text[start : text.index("- name: Attest build provenance", start)]


def test_the_release_check_requires_the_native_windows_engine():
    flags = _asset_check_flags()
    branch = flags[flags.index('"$PRERELEASE" == "true" && "$BUILD_WINDOWS" != "true"') :]
    without, _, with_windows = branch.partition("else")
    assert "--without-windows" in without
    assert (
        '--require "ragon-engine-${VERSION}-windows-gfx1151.zip"' in with_windows.split("fi", 1)[0]
    )


def test_the_desktop_job_builds_a_deb_for_each_architecture_install_sh_looks_for():
    desktop = _release_build_jobs()["desktop"]
    assert "ragon-clients" in desktop["needs"]
    matrix = str(desktop["strategy"]["matrix"]["include"])
    assert "amd64" in matrix and "arm64" in matrix
    assert "ubuntu-24.04" in matrix and "ragon-client-x86_64-unknown-linux-gnu" in matrix
    # The x86-64 client artifact is really uploaded under that name, with the binaries the job unpacks.
    assert "ragon-client-${{ matrix.target }}" in _uploaded_artifact_names("build-clients.yml")
    assert "x86_64-unknown-linux-gnu" in (WORKFLOWS / "build-clients.yml").read_text(
        encoding="utf-8"
    )
    names = [
        s["with"]["name"]
        for s in desktop["steps"]
        if str(s.get("uses", "")).startswith("actions/upload-artifact")
    ]
    assert names == ["desktop-bundles-${{ matrix.arch }}"], (
        "two legs may not upload under one artifact name"
    )
    flags = _asset_check_flags()
    assert '--require "ragon_${VERSION}_${arch}.deb"' in flags
    assert "arm64 amd64" in flags
    # install.sh and `ragon update` look for exactly these names.
    assert 'deb_arch="amd64"' in (ROOT / "install.sh").read_text(encoding="utf-8")
    assert "ragon_" in (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")


@pytest.mark.parametrize(
    "version,name",
    [
        ("0.9.11", "ragon_0.9.11_amd64.deb"),
        ("0.9.11-beta.1", "ragon_0.9.11.beta.1_amd64.deb"),
        ("0.9.11-beta.1", "ragon_0.9.11~beta.1_amd64.deb"),
    ],
)
def test_a_required_deb_is_found_under_the_prerelease_spelling(tmp_path, version, name):
    import sys

    (tmp_path / "art").mkdir()
    (tmp_path / "art" / name).write_text("x")
    (tmp_path / "prev.txt").write_text("")
    base = [
        sys.executable,
        str(ROOT / "scripts" / "release_asset_check.py"),
        "--version",
        version,
        "--previous-version",
        "0.9.10",
        "--previous-assets",
        str(tmp_path / "prev.txt"),
        "--files",
        str(tmp_path / "art"),
    ]
    ok = subprocess.run(
        [*base, "--require", f"ragon_{version}_amd64.deb"], capture_output=True, text=True
    )
    assert ok.returncode == 0, ok.stdout
    bad = subprocess.run(
        [*base, "--require", f"ragon_{version}_arm64.deb"], capture_output=True, text=True
    )
    assert bad.returncode == 1 and "arm64" in bad.stdout


def _deb_flags(desktop: str, ragon: str, clients: str, runner: str) -> list[str]:
    """Run the gate's deb block under bash with the step's env set; return the flags it builds."""
    flags = _asset_check_flags()
    start = flags.index("debs=()")
    end = flags.index('flags+=(--require "ragon-engine-macos', start)
    env = {
        "PATH": os.environ["PATH"],
        "VERSION": "0.9.11",
        "BUILD_DESKTOP": desktop,
        "BUILD_RAGON": ragon,
        "BUILD_CLIENTS": clients,
        "DESKTOP_RUNNER": runner,
    }
    script = "flags=()\n" + flags[start:end] + '\nprintf "%s\\n" "${flags[@]}"\n'
    out = subprocess.run(
        ["bash", "-c", script], capture_output=True, text=True, check=True, env=env
    ).stdout
    return out.split()


def _run_the_gate(tmp_path, built: list[str], flags: list[str]) -> subprocess.CompletedProcess:
    """The release_asset_check.py call of the gate, with v0.9.10.1's arm64 and amd64 debs as the previous release."""
    prev = tmp_path / "previous.txt"
    prev.write_text("ragon_0.9.10.1_arm64.deb\nragon_0.9.10.1_amd64.deb\n", encoding="utf-8")
    files = tmp_path / "artifacts"
    files.mkdir()
    for name in built:
        (files / name).write_text("x", encoding="utf-8")
    return subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts" / "release_asset_check.py"),
            "--version",
            "0.9.11",
            "--previous-version",
            "0.9.10.1",
            "--previous-assets",
            str(prev),
            "--files",
            str(files),
            *flags,
        ],
        capture_output=True,
        text=True,
    )


ARM, X86 = "ubuntu-24.04-arm", "ubuntu-24.04"
ARM_DEB, X86_DEB = "ragon_0.9.11_arm64.deb", "ragon_0.9.11_amd64.deb"


@pytest.mark.parametrize(
    "desktop,ragon,clients,runner,built",
    [
        ("true", "true", "false", ARM, [ARM_DEB]),
        ("true", "true", "true", ARM, [ARM_DEB, X86_DEB]),
        ("true", "true", "false", X86, [X86_DEB]),
        ("true", "true", "true", X86, [X86_DEB]),
        ("false", "true", "true", ARM, []),
        ("true", "false", "true", X86, []),
    ],
)
def test_the_gate_passes_exactly_the_debs_the_matrix_builds(
    tmp_path, desktop, ragon, clients, runner, built
):
    """Require each built deb even when the previous release shipped both architectures."""
    flags = _deb_flags(desktop, ragon, clients, runner)
    required = [f for f in flags if f.endswith(".deb")]
    assert sorted(required) == sorted(built)
    # Each architecture's update rollback program (ragon-rescue) is required beside its deb.
    machines = ["aarch64" if "arm64" in deb else "x86_64" for deb in built]
    rescues = [f"ragon-rescue-{machine}-unknown-linux-gnu.gz" for machine in machines]
    assert sorted(f for f in flags if f.startswith("ragon-rescue-")) == sorted(rescues)
    (tmp_path / "ok").mkdir()
    ok = _run_the_gate(tmp_path / "ok", built + rescues, flags)
    assert ok.returncode == 0, ok.stdout
    if built:
        (tmp_path / "bad").mkdir()
        bad = _run_the_gate(tmp_path / "bad", built[1:] + rescues, flags)
        assert bad.returncode == 1 and built[0] in bad.stdout
        (tmp_path / "worse").mkdir()
        worse = _run_the_gate(tmp_path / "worse", built + rescues[1:], flags)
        assert worse.returncode == 1 and rescues[0] in worse.stdout


def test_the_runner_choice_reaches_the_gate_only_through_env():
    """desktop_runner is a choice, not a boolean: no run: block interpolates it (tests/test_release_dry_run.py)."""
    text = _asset_check_flags()
    assert "${{ inputs.desktop_runner }}" not in text.replace(
        "DESKTOP_RUNNER: ${{ inputs.desktop_runner }}", ""
    )
    assert '[[ "$DESKTOP_RUNNER" == *-arm ]]' in text


def test_the_desktop_matrix_takes_its_architecture_from_the_runner_and_never_builds_amd64_twice():
    desktop = _release_build_jobs()["desktop"]
    assert "inputs.build_desktop && inputs.build_ragon" in desktop["if"]
    include = desktop["strategy"]["matrix"]["include"]
    # No leg is hard-wired to arm64: the primary leg's arch is derived from desktop_runner ...
    assert '"arch":"arm64"' not in include
    assert "endsWith(inputs.desktop_runner, '-arm')" in include
    # ... and the x86-64 client leg is only added beside an arm64 primary leg.
    extra = include[include.index("(inputs.build_clients") :]
    assert extra.startswith("(inputs.build_clients && endsWith(inputs.desktop_runner, '-arm'))")
    assert include.count('"arch":"amd64","runner":"ubuntu-24.04"') == 1


# Who makes each file the release demands: the workflow, the artifact its job uploads, and the file
# (the workflow itself or the script it runs) with the text that names the asset.
PRODUCERS = {
    "ragon-engine-${VERSION}-windows-gfx1151.zip": (
        "windows.yml",
        "ragon-engine-windows-gfx1151",
        ".github/workflows/windows.yml",
        "ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip",
    ),
    "ragon-sidecars-${VERSION}-windows-x86_64.zip": (
        "windows-sidecars.yml",
        "ragon-sidecars-windows-x86_64",
        ".github/workflows/windows-sidecars.yml",
        '$name = "ragon-sidecars-$version-windows-x86_64.zip"',
    ),
    "ragon-rescue-x86_64-pc-windows-msvc.gz": (
        "windows.yml",
        "ragon-windows-${{ matrix.target }}",
        ".github/scripts/package_ragon.py",
        '"ragon-rescue"',
    ),
    "ragon-desktop-${VERSION}-windows-$arch.files": (
        "windows.yml",
        "desktop-windows-${{ matrix.arch }}",
        ".github/workflows/windows.yml",
        "ragon-desktop-$env:RAGON_VERSION-windows-${{ matrix.arch }}.files",
    ),
    "ragon-rescue-aarch64-apple-darwin.gz": (
        "build-clients.yml",
        "ragon-client-${{ matrix.target }}",
        "scripts/package_ragon.sh",
        "names=(ragon codex-code-mode-host ragon-search ragon-fetch ragon-code ragon-rescue)",
    ),
    "ragon-rescue-x86_64-apple-darwin.gz": (
        "build-clients.yml",
        "ragon-client-${{ matrix.target }}",
        "scripts/package_ragon.sh",
        "names=(ragon codex-code-mode-host ragon-search ragon-fetch ragon-code ragon-rescue)",
    ),
    "ragon-telemetry-export-x86_64-pc-windows-msvc.gz": (
        "windows.yml",
        "ragon-windows-${{ matrix.target }}",
        ".github/scripts/package_ragon.py",
        '"ragon-telemetry-export"',
    ),
    "ragon-telemetry-export-aarch64-apple-darwin.gz": (
        "build-clients.yml",
        "ragon-client-${{ matrix.target }}",
        "scripts/package_ragon.sh",
        "ragon-primary-watchdog ragon-telemetry-export",
    ),
    "ragon-telemetry-export-x86_64-apple-darwin.gz": (
        "build-clients.yml",
        "ragon-client-${{ matrix.target }}",
        "scripts/package_ragon.sh",
        "ragon-primary-watchdog ragon-telemetry-export",
    ),
    "ragon-rescue-${machine}-unknown-linux-gnu.gz": (
        "release-build.yml",
        "ragon-binaries",
        ".github/workflows/release-build.yml",
        'gzip -9 -c "$bin/ragon-rescue" > "dist/ragon-rescue-$target.gz"',
    ),
    "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz": (  # staged: built on our own DGX Spark
        "release.yml",
        "advisor-program-spark",
        "scripts/advisor_spark_stage.py",
        'ASSET: Final[str] = "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz"',
    ),
    "ragon_${VERSION}_${arch}.deb": (
        "release-build.yml",
        "desktop-bundles-${{ matrix.arch }}",
        ".github/workflows/release-build.yml",
        "desktop/electron/out/make/deb/*/*.deb",
    ),
    "ragon-engine-macos-arm64-${VERSION}.tar.gz": (
        "mac-engine.yml",
        "ragon-engine-macos-arm64",
        "scripts/mac_engine_tarball.py",
        'ASSET_PREFIX = "ragon-engine-macos-arm64-"',
    ),
}


def test_every_file_the_release_demands_is_made_by_one_of_its_jobs():
    """Bug #1446: 0.9.11 demanded an archive no workflow builds, so the asset check could not pass."""
    demanded = set(re.findall(r'--require "([^"]+)"', _asset_check_flags()))
    assert demanded, "the asset check demands nothing"
    unmade = sorted(demanded - set(PRODUCERS))
    assert not unmade, f"release.yml demands files no job of the release makes: {unmade}"
    reachable = _reachable_workflows()
    for name in sorted(demanded):
        workflow, artifact, source, text = PRODUCERS[name]
        assert workflow in reachable, f"{name}: the release does not run {workflow}"
        assert artifact in _uploaded_artifact_names(workflow), (
            f"{name}: {workflow} uploads no {artifact}"
        )
        run = (WORKFLOWS / workflow).read_text(encoding="utf-8")
        assert source.endswith(workflow) or source in run, (
            f"{name}: {workflow} does not run {source}"
        )
        assert text in (ROOT / source).read_text(encoding="utf-8"), f"{name}: not named in {source}"
