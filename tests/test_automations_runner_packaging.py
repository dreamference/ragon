"""The runner of scheduled automations is in the Linux, Mac and Windows clients (tracker #1350)."""

import importlib.util
import re
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
RUNNER = "ragon-automation-run-one"


@pytest.mark.parametrize(
    ("system", "built"), [("linux", True), ("darwin", True), ("win32", True), ("freebsd14", False)]
)
def test_a_build_makes_the_runner_where_a_run_can_be_held_to_its_limits(system, built):
    script = (
        "import importlib, sys; import dreamference.runner.codex_branded_builder as builder\n"
        f"sys.platform = {system!r}; builder = importlib.reload(builder)\n"
        "print(builder.BUILDS_AUTOMATIONS_RUNNER, builder.BUILDS_AUTOMATIONS_CLI)"
    )
    done = subprocess.run(
        [sys.executable, "-c", script], cwd=ROOT, check=True, capture_output=True, text=True
    )
    assert done.stdout.split() == [str(built), str(system == "linux")]


def test_a_mac_build_fails_without_the_runner_and_signs_it():
    clients = (ROOT / ".github" / "workflows" / "build-clients.yml").read_text(encoding="utf-8")
    smoke = clients.split("- name: Smoke test\n")[1].split("\n      - ")[0]
    everywhere = smoke.split("if [[")[0]
    assert f'test -x "$RAGON_BIN/{RUNNER}"' in everywhere
    listed = re.search(r"for name in (ragon codex-code-mode-host ragon-search [^;]*);", clients)
    assert listed and RUNNER in listed.group(1).split()


def test_a_staged_mac_client_has_the_runner_from_the_version_that_brings_it():
    spec = importlib.util.spec_from_file_location("stage", ROOT / "scripts/mac_clients_stage.py")
    stage = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(stage)
    assert RUNNER not in stage.binaries("0.9.11.1")
    assert RUNNER in stage.binaries("0.9.12-beta.1") and RUNNER in stage.binaries("0.9.12")


def test_a_windows_client_is_not_packaged_without_the_runner(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location(
        "package", ROOT / ".github/scripts/package_ragon.py"
    )
    package = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(package)
    programs = tmp_path / "bin"
    programs.mkdir()
    for name in (*package.REQUIRED, *(name for name in package.WINDOWS_REQUIRED if name != RUNNER)):
        (programs / f"{name}.exe").write_bytes(b"program")
    monkeypatch.setattr(package, "IS_WINDOWS", True)
    monkeypatch.setattr(package, "EXE_SUFFIX", ".exe")
    builder = package.CodexBrandedBuilder
    monkeypatch.setattr(builder, "host_target", lambda: "x")
    monkeypatch.setattr(builder, "executable_path", lambda: str(programs / "ragon.exe"))
    monkeypatch.setattr(sys, "argv", ["package_ragon.py", str(tmp_path / "dist")])
    with pytest.raises(SystemExit, match=RUNNER):
        package.main()
    (programs / f"{RUNNER}.exe").write_bytes(b"program")
    package.main()
    assert f"{RUNNER}-x.gz" in (tmp_path / "dist" / "ragon-x.sha256sums").read_text(
        encoding="utf-8"
    )


def test_windows_installs_the_runner_with_install_ps1_and_with_scoop():
    installer = (ROOT / "install.ps1").read_text(encoding="utf-8")
    optional = re.search(r"\$Optional = @\(([^)]*)\)", installer)
    assert optional and f'"{RUNNER}"' in optional.group(1)
    spec = importlib.util.spec_from_file_location("scoop", ROOT / "scripts/scoop_manifest.py")
    scoop = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(scoop)
    names = (*scoop.REQUIRED, RUNNER)
    sums = "".join(
        f"{'0' * 64}  {name}-{target}.gz\n" for target in scoop.TARGETS.values() for name in names
    )
    for client in scoop.manifest("0.9.12", sums)["architecture"].values():
        assert any(f'-NewName "{RUNNER}.exe"' in line for line in client["pre_install"])
        assert client["bin"] == ["ragon.exe"]
