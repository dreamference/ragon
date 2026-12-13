"""The release's Windows node engine job: it packs the signed-off engine staged on the self-hosted box.

The workflow is read, never run: the staged files exist only on the Windows runner.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-engine-windows.json"
PACKAGER = ROOT / "scripts" / "package_windows_engine.ps1"
HEX64 = re.compile(r"^[0-9a-f]{64}$")
SIGNED_OFF_EXE = "9d0c9e5434b96bfae67c0de71e659a8ad06001d0103ead449f0bb260a0ae4a6e"


def job() -> dict:
    data = yaml.safe_load((ROOT / ".github" / "workflows" / "windows.yml").read_text())
    return data["jobs"]["engine"]


def script() -> str:
    return next(s for s in job()["steps"] if s.get("name") == "Package the signed-off engine")[
        "run"
    ]


def test_only_a_release_build_on_the_self_hosted_runner_packs_the_engine():
    condition = job()["if"]
    assert "inputs.version != ''" in condition
    assert "inputs.windows_x64_runner != 'github'" in condition
    assert "vars.WINDOWS_X64_RUNNER" in job()["runs-on"]


def test_the_zip_is_named_as_install_ps1_and_node_update_expect():
    assert "ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip" in script()
    upload = job()["steps"][-1]
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["if-no-files-found"] == "error"


def test_the_packager_runs_on_the_staged_files_alone_and_starts_the_exe():
    text = script()
    assert "./scripts/package_windows_engine.ps1 -BuildDir $in" in text
    assert "-RuntimeDirs @()" in text
    assert "-VerifyArgs '--help' -VerifyExit 2" in text
    checkout = job()["steps"][0]["with"]["sparse-checkout"]
    assert "scripts/package_windows_engine.ps1" in checkout
    assert ".github/release-engine-windows.json" in checkout


def test_the_staged_files_and_the_zip_are_checked_against_the_pin():
    text = script()
    assert "which the pin does not name" in text
    assert "$want.Count" in text
    assert "ragon-engine-windows-gfx1151.sha256sums" in text


def test_the_pin_names_the_signed_off_exe_and_its_dll_closure():
    pin = json.loads(PIN.read_text())
    assert set(pin) == {"version", "engine_commit", "input_dir", "proven_zip_sha256", "files"}
    assert re.fullmatch(r"[0-9a-f]{40}", pin["engine_commit"])
    assert HEX64.match(pin["proven_zip_sha256"])
    files = pin["files"]
    assert files["ragon-serve.exe"] == SIGNED_OFF_EXE
    assert len([name for name in files if name.lower().endswith(".dll")]) == 15
    assert all(HEX64.match(value) for value in files.values())
    # A tracked path: no user profile and no host name.
    assert re.fullmatch(r"C:\\ragon-release\\engine-[0-9a-f]{12}", pin["input_dir"])
    assert pin["input_dir"].endswith(pin["engine_commit"][:12])


def test_the_packager_fails_on_a_missing_dll_and_a_loader_error():
    text = PACKAGER.read_text()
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
    dry_run = (ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text()
    assert 'echo "version=$base-dev.$GITHUB_RUN_NUMBER"' in dry_run
