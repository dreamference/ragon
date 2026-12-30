"""Release-asset parity for the Linux node, and the AMD Linux release check script.

Text checks and one fake-runner run: nothing here builds, downloads, starts a model or touches a GPU.
The node's binaries are named in install.sh, staged by scripts/package_ragon.sh (the build-clients
Linux leg), and archived by release-build.yml. These tests fail when a name is in one and not the
others, so the x86_64 and aarch64 archives cannot drift apart.
"""

import os
import re
import stat
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SH = ROOT / "install.sh"
PACKAGE_SH = ROOT / "scripts" / "package_ragon.sh"
BUILD_CLIENTS = ROOT / ".github" / "workflows" / "build-clients.yml"
RELEASE_BUILD = ROOT / ".github" / "workflows" / "release-build.yml"
PLATFORM_WORKFLOW = ROOT / ".github" / "workflows" / "amd-linux-platform.yml"
RELEASE_CHECK = ROOT / "scripts" / "amd_linux_release_check.sh"
IDS = ROOT / "scripts" / "amd_linux_release_check.ids"

# What `install.sh --role node` installs on Linux (the brief's list; a new node binary is added here
# and to every archive list below in the same change).
NODE_BINARIES = {
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-docs",
    "ragon-delegate",
    "ragon-node-monitor",
    "ragon-signal",
    "ragon-automation-run-one",
    "ragon-automations",
    "ragon-rescue",
    "ragon-primary-watchdog",
    "ragon-name",
    "ragon-profile",
}


def _words(text: str) -> set[str]:
    return set(text.split())


def _install_node_names() -> set[str]:
    """The names install.sh fetches for a node: REQUIRED, OPTIONAL, and its Linux-only extras."""
    text = INSTALL_SH.read_text(encoding="utf-8")
    required = re.search(r'^REQUIRED="([^"]*)"', text, re.M)
    optional = re.search(r'^OPTIONAL="([^"]*)"', text, re.M)
    linux_extra = re.search(r'OPTIONAL="\$OPTIONAL ([^"]*)"', text)
    assert required and optional and linux_extra, "install.sh no longer lists its binaries this way"
    return _words(required.group(1)) | _words(optional.group(1)) | _words(linux_extra.group(1))


def test_install_sh_node_binaries_are_the_expected_set():
    assert _install_node_names() == NODE_BINARIES


def test_package_script_stages_every_node_binary():
    text = PACKAGE_SH.read_text(encoding="utf-8")
    fixed = re.search(r"^names=\(([^)]*)\)", text, re.M)
    gated = re.search(r"^for name in ([a-z][^;]*);", text, re.M)
    assert fixed and gated, "package_ragon.sh no longer lists its archives this way"
    staged = _words(fixed.group(1)) | _words(gated.group(1))
    # The exporter is built where the supervisor in Rust runs; on Linux the script skips it.
    assert staged == NODE_BINARIES | {"ragon-telemetry-export"}


def test_build_clients_linux_target_packages_with_package_script():
    text = BUILD_CLIENTS.read_text(encoding="utf-8")
    # The matrix is a plain target list (a release leaves out the Mac clients it stages).
    assert re.search(r"target: .*inputs\.targets \|\| '\[\"x86_64-unknown-linux-gnu\",", text)
    assert 'scripts/package_ragon.sh "${{ matrix.target }}" "$RAGON_BIN" dist' in text


def test_release_build_archives_every_node_binary_for_either_linux_arch():
    text = RELEASE_BUILD.read_text(encoding="utf-8")
    # The Linux archives are named by $(uname -m), so the x86_64 and aarch64 runs stage the same list.
    assert 'target="$(uname -m)-unknown-linux-gnu"' in text
    gzipped = set(re.findall(r'dist/([a-z0-9-]+)-\$target\.gz"', text))
    assert gzipped == NODE_BINARIES
    summed = re.search(
        r'sha256sum "ragon-\$target\.gz"(.*?)> "ragon-\$target\.sha256sums"', text, re.S
    )
    assert summed, "release-build.yml no longer writes the Linux checksum file this way"
    sums = set(re.findall(r'"([a-z0-9-]+)-\$target\.gz"', summed.group(1))) | {"ragon"}
    assert sums == NODE_BINARIES


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="scripts/amd_linux_release_check.sh is a Linux bash script",
)
def test_release_check_script_is_valid_bash():
    result = subprocess.run(
        ["bash", "-n", str(RELEASE_CHECK)], capture_output=True, text=True, check=False
    )
    assert result.returncode == 0, result.stderr


def test_release_check_ids_are_64_token_ids():
    ids = [
        int(x)
        for x in IDS.read_text(encoding="utf-8").replace("\n", "").replace(" ", "").split(",")
        if x
    ]
    assert len(ids) == 64
    assert all(i >= 0 for i in ids)


def test_platform_workflow_is_push_only_and_discovers_tests_by_name():
    text = PLATFORM_WORKFLOW.read_text(encoding="utf-8")
    assert not re.search(r"^  pull_request", text, re.M), (
        "a pull_request trigger is public-repo unsafe"
    )
    assert "tests/test_*amd*.py tests/test_*strix*.py" in text


def _run_check(*args: str, env: dict | None = None) -> subprocess.CompletedProcess:
    if sys.platform == "win32":
        pytest.skip("scripts/amd_linux_release_check.sh is a Linux bash script")
    full_env = {**os.environ, **(env or {})}
    return subprocess.run(
        ["bash", str(RELEASE_CHECK), *args],
        capture_output=True,
        text=True,
        check=False,
        env=full_env,
    )


def test_unknown_argument_is_refused_with_status_2():
    result = _run_check("--bogus")
    assert result.returncode == 2
    assert "unknown argument --bogus" in result.stdout


def test_host_and_workdir_are_required():
    result = _run_check("--host", "box")
    assert result.returncode == 2
    assert "--host and --workdir are required" in result.stdout


def test_missing_expected_ids_file_is_refused(tmp_path):
    result = _run_check(
        "--host",
        "box",
        "--workdir",
        "/w",
        "--bare",
        str(tmp_path),
        "--expect",
        str(tmp_path / "none.ids"),
    )
    assert result.returncode == 2
    assert "no expected ids" in result.stdout


def _mock_runner(path: Path, seen: Path) -> None:
    """Stands in for ssh: decodes the remote argv and compares --expect-ids with the reference."""
    path.write_text(
        "#!/bin/bash\n"
        f'printf "%s\\n" "$2" > "{seen}"\n'
        'eval "set -- ${2#bash -s -- }"\n'
        'while [ $# -gt 0 ]; do [ "$1" = --expect-ids ] && got="$2"; shift; done\n'
        'if [ "$got" = "$REFERENCE_IDS" ]; then echo \'AMD_LINUX_RELEASE_CHECK PASS\'; exit 0; fi\n'
        "echo 'AMD_LINUX_RELEASE_CHECK FAIL smoke ids differ from the reference'; exit 1\n",
        encoding="utf-8",
    )
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def test_wrong_ids_fail_non_zero_and_the_reference_passes(tmp_path):
    """The local wrapper sends the expected ids to the remote check; a wrong id must fail it."""
    reference = ",".join(
        IDS.read_text(encoding="utf-8").replace("\n", "").replace(" ", "").split(",")
    )
    runner, seen = tmp_path / "fake-ssh", tmp_path / "seen.txt"
    _mock_runner(runner, seen)
    env = {"AMD_LINUX_SSH": str(runner), "REFERENCE_IDS": reference}
    args = ("--host", "box", "--workdir", "/w", "--bare", str(tmp_path))

    wrong = tmp_path / "wrong.ids"
    wrong.write_text("1,2,3", encoding="utf-8")
    bad = _run_check(*args, "--expect", str(wrong), env=env)
    assert bad.returncode != 0
    assert "differ from the reference" in bad.stdout
    assert "1\\,2\\,3" in seen.read_text(encoding="utf-8")

    good = _run_check(*args, "--expect", str(IDS), env=env)
    assert good.returncode == 0, good.stdout
    assert "PASS" in good.stdout
