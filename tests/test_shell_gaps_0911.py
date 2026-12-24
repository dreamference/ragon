"""Branches of three 0.9.11 shell scripts that no other test ran.

scripts/build_netbird_server.sh (target table, pins, the cc wrapper), scripts/cloud_proof/t16.sh
(outage skips, cleanup verdicts) and scripts/plugin_mirror_proof.sh (build, verify, namespace).
Every run uses a temp directory and stub commands first on PATH: no network, no ssh, no sandbox.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
NETBIRD = ROOT / "scripts" / "build_netbird_server.sh"
T16 = ROOT / "scripts" / "cloud_proof" / "t16.sh"
MIRROR = ROOT / "scripts" / "plugin_mirror_proof.sh"

pytestmark = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("bash") is None, reason="POSIX bash scripts"
)


def stub(path: Path, body: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o755)
    return path


def sh(args: list[str], env: dict[str, str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        args, capture_output=True, text=True, timeout=60, cwd=cwd, env=env, check=False
    )


# ---- build_netbird_server.sh ---------------------------------------------------------------


def _pins() -> dict[str, str]:
    text = NETBIRD.read_text()
    out = {}
    for key in ("NETBIRD_TAG", "NETBIRD_COMMIT", "GO_VERSION", "ZIG_VERSION"):
        line = next(x for x in text.splitlines() if x.startswith(key + "="))
        out[key] = line.split("=", 1)[1].strip('"')
    return out


@pytest.fixture
def netbird(tmp_path: Path):
    """Stub go, zig and git on PATH; the git stub records its call and 'clones' an empty tree."""
    if shutil.which("realpath") is None:
        pytest.skip("the NetBird build script needs realpath")
    pins = _pins()
    bin_ = tmp_path / "bin"
    log = tmp_path / "calls"
    stub(
        bin_ / "go",
        f'''case "$1" in
  env) echo "${{FAKE_GO:-{pins["GO_VERSION"]}}}";;
  build) echo "go build GOOS=$GOOS GOARCH=$GOARCH CGO=$CGO_ENABLED CC=$CC" >> "{log}"
         while [ $# -gt 0 ]; do [ "$1" = -o ] && out="$2"; shift; done
         printf binary > "$out";;
esac
''',
    )
    stub(bin_ / "zig", f'echo "${{FAKE_ZIG:-{pins["ZIG_VERSION"]}}}"\n')
    stub(
        bin_ / "git",
        f'''case "$*" in
  *clone*) echo "git $*" >> "{log}"; for last; do :; done; mkdir -p "$last/combined";;
  *rev-parse*) echo "${{FAKE_COMMIT:-{pins["NETBIRD_COMMIT"]}}}";;
esac
''',
    )
    env = {
        **os.environ,
        "PATH": f"{bin_}{os.pathsep}{os.environ.get('PATH', os.defpath)}",
        "GO": str(bin_ / "go"),
        "ZIG": str(bin_ / "zig"),
        "TMPDIR": str(tmp_path),
    }
    return env, log, tmp_path / "out", pins


def test_netbird_build_refuses_an_unsupported_target_before_touching_anything(netbird, tmp_path):
    env, log, out, _ = netbird
    done = sh(["bash", str(NETBIRD), "plan9", "amd64", str(out)], env, tmp_path)
    assert done.returncode == 2 and "unsupported target: plan9/amd64" in done.stderr
    assert not log.exists() and not out.exists()


def test_netbird_build_needs_a_go_and_a_zig(netbird, tmp_path):
    env, _, out, _ = netbird
    no_go = sh(
        ["bash", str(NETBIRD), "linux", "amd64", str(out)], {**env, "GO": "no-such-go"}, tmp_path
    )
    assert no_go.returncode == 2 and "no go: set GO" in no_go.stderr
    no_zig = sh(
        ["bash", str(NETBIRD), "linux", "amd64", str(out)], {**env, "ZIG": "no-such-zig"}, tmp_path
    )
    assert no_zig.returncode == 2 and "no zig: set ZIG" in no_zig.stderr


@pytest.mark.parametrize(
    ("fake", "message"),
    [("FAKE_GO", "need go1.26.10"), ("FAKE_ZIG", "need zig 0.15.1")],
)
def test_netbird_build_refuses_a_toolchain_that_is_not_the_pinned_one(
    netbird, tmp_path, fake, message
):
    env, log, out, _ = netbird
    done = sh(["bash", str(NETBIRD), "linux", "amd64", str(out)], {**env, fake: "9.9.9"}, tmp_path)
    assert done.returncode == 2 and message in done.stderr
    assert not log.exists()  # nothing was cloned


def test_netbird_build_fails_when_the_tag_moved(netbird, tmp_path):
    env, log, out, pins = netbird
    done = sh(
        ["bash", str(NETBIRD), "linux", "amd64", str(out)],
        {**env, "FAKE_COMMIT": "0" * 40},
        tmp_path,
    )
    assert done.returncode == 3
    assert (
        f"tag {pins['NETBIRD_TAG']} is {'0' * 40}, pinned {pins['NETBIRD_COMMIT']}" in done.stderr
    )
    assert "go build" not in log.read_text()


@pytest.mark.parametrize(
    ("goos", "goarch", "target", "suffix"),
    [
        ("windows", "amd64", "x86_64-windows-gnu", ".exe"),
        ("linux", "arm64", "aarch64-linux-gnu.2.35", ""),
        ("darwin", "arm64", "aarch64-macos", ""),
    ],
)
def test_netbird_build_names_the_binary_by_target_and_prints_its_sha256(
    netbird, tmp_path, goos, goarch, target, suffix
):
    env, log, out, pins = netbird
    done = sh(["bash", str(NETBIRD), goos, goarch, str(out)], env, tmp_path)
    assert done.returncode == 0, done.stderr
    built = out / f"netbird-server-{goos}-{goarch}{suffix}"
    assert built.read_bytes() == b"binary"
    path, digest = done.stdout.splitlines()[-1].split()
    import hashlib

    assert path == str(built) and digest == hashlib.sha256(b"binary").hexdigest()
    calls = log.read_text()
    assert f"--branch {pins['NETBIRD_TAG']}" in calls and "--depth 1" in calls
    assert f"GOOS={goos} GOARCH={goarch} CGO=1" in calls
    assert not list(tmp_path.glob("tmp.*"))  # the work directory is removed on exit


def test_netbird_build_prints_the_sha256_on_a_machine_without_sha256sum(netbird, tmp_path):
    """MacOS has shasum and no sha256sum."""
    env, _, out, _ = netbird
    if shutil.which("shasum") is None:
        pytest.skip("this machine has no shasum")
    tools = tmp_path / "tools"
    tools.mkdir()
    for entry in os.get_exec_path(env):
        for tool in Path(entry).glob("*"):
            link = tools / tool.name
            if tool.name != "sha256sum" and not link.is_symlink():
                link.symlink_to(tool.absolute())
    env["PATH"] = f"{tmp_path / 'bin'}:{tools}"
    done = sh(["bash", str(NETBIRD), "linux", "arm64", str(out)], env, tmp_path)
    assert done.returncode == 0, done.stderr
    import hashlib

    path, digest = done.stdout.splitlines()[-1].split()
    assert path == str(out / "netbird-server-linux-arm64")
    assert digest == hashlib.sha256(b"binary").hexdigest()


# ---- t16.sh ---------------------------------------------------------------------------------


@pytest.fixture
def t16_env(tmp_path: Path):
    """A stub ssh that logs each call and answers `systemctl is-active` from T16_TIMER."""
    bin_ = tmp_path / "bin"
    log = tmp_path / "ssh.log"
    stub(
        bin_ / "ssh",
        f'''echo "ssh $*" >> "{log}"
case "$*" in *is-active*) echo "${{T16_TIMER:-inactive}}";; esac
exit 0
''',
    )
    return {**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}"}, log


def t16(tmp_path: Path, env: dict[str, str], *extra: str) -> subprocess.CompletedProcess[str]:
    args = [
        "bash",
        str(T16),
        "--primary",
        "node-a.example",
        "--secondary",
        "node-b.example",
        *extra,
    ]
    return sh(args, env, tmp_path)


def test_t16_refuses_the_same_node_twice(tmp_path, t16_env):
    env, _ = t16_env
    done = sh(
        ["bash", str(T16), "--primary", "x", "--secondary", "x", "--phase", "cleanup"],
        env,
        tmp_path,
    )
    assert done.returncode == 2 and "the two nodes must differ" in done.stderr
    assert not (tmp_path / "t16-results").exists()


def test_t16_outage_without_a_setup_fails_naming_the_missing_phase(tmp_path, t16_env):
    env, _ = t16_env
    done = t16(tmp_path, env, "--phase", "outage", "--out", str(tmp_path / "o"))
    assert done.returncode == 1
    assert "T16 FAIL outage no environment: run --phase setup first" in done.stdout


def test_t16_outage_skips_each_half_that_lacks_both_commands(tmp_path, t16_env):
    env, log = t16_env
    out = tmp_path / "o"
    out.mkdir()
    (out / "state.env").write_text("T16_ENV=env_x\nT16_SECONDARY_NODE=node_b\n")
    done = t16(
        tmp_path, env, "--phase", "outage", "--out", str(out), "--repo", "r", "--dry-run",
        "--primary-down", "stop-it",  # no --primary-up: S24 stays skipped
        "--secondary-down", "away", "--secondary-up", "back",
    )  # fmt: skip
    assert done.returncode == 0, done.stderr
    record = (out / "results.txt").read_text()
    assert "T16 DRY s24 no --primary-down/--primary-up" in record
    assert "s25-finished-after-return" in record and " s25 no " not in record
    assert "[dry-run] secondary: away" in done.stderr and "[dry-run] secondary: back" in done.stderr
    assert "stop-it" not in done.stderr and not log.exists()


@pytest.mark.parametrize(
    ("timer", "verdict", "code"), [("inactive", "PASS", 0), ("active", "FAIL", 1)]
)
def test_t16_cleanup_removes_the_environment_and_checks_both_consumer_timers(
    tmp_path, t16_env, timer, verdict, code
):
    env, log = t16_env
    out = tmp_path / "o"
    out.mkdir()
    (out / "state.env").write_text("T16_ENV=env_x\n")
    done = t16(tmp_path, {**env, "T16_TIMER": timer}, "--phase", "cleanup", "--out", str(out))
    record = (out / "results.txt").read_text()
    assert done.returncode == code, done.stderr
    assert "T16 PASS environment-removed" in record
    for role in ("primary", "secondary"):
        assert f"T16 {verdict} consumer-timer-off-{role}" in record
    calls = log.read_text().replace("\\ ", " ")
    assert "environments remove" in calls and "env_x" in calls
    assert calls.count("ragon-admin cloud off --json") == 2
    assert "node-a.example" not in record and "node-b.example" not in record  # roles, not hosts


# ---- plugin_mirror_proof.sh -----------------------------------------------------------------


@pytest.fixture
def mirror(tmp_path: Path):
    """A repo-shaped tree around a copy of the script, with stub python, bwrap and codex."""
    repo = tmp_path / "repo"
    (repo / "scripts").mkdir(parents=True)
    (repo / ".github").mkdir()
    (repo / ".github" / "release-plugins-mirror.json").write_text("{}")
    shutil.copy(MIRROR, repo / "scripts" / "plugin_mirror_proof.sh")
    log = tmp_path / "calls"
    stub(
        tmp_path / "bin" / "python3",
        f'''echo "python $*" >> "{log}"
case "$*" in
  *" build "*) while [ $# -gt 0 ]; do [ "$1" = --out ] && : > "$2/plugins-mirror.tar.zst"; shift; done;;
  *" verify "*) [ -z "${{FAKE_VERIFY_FAIL:-}}" ] || {{ echo "bad archive" >&2; exit 4; }};;
esac
''',
    )
    stub(tmp_path / "bin" / "bwrap", f'echo "bwrap $*" >> "{log}"\n')
    codex = stub(tmp_path / "cdx" / "codex", "exit 0\n")
    env = {
        **os.environ,
        "PATH": f"{tmp_path / 'bin'}:/usr/bin:/bin",
        "PYTHON": str(tmp_path / "bin" / "python3"),
    }
    return repo / "scripts" / "plugin_mirror_proof.sh", env, log, codex


def test_mirror_proof_needs_a_codex_binary(mirror, tmp_path):
    script, env, log, _ = mirror
    done = sh(["bash", str(script)], env, tmp_path)
    assert done.returncode != 0 and "usage: plugin_mirror_proof.sh CODEX_BINARY" in done.stderr
    assert not log.exists()


def test_mirror_proof_builds_then_verifies_then_runs_in_a_loopback_only_namespace(mirror, tmp_path):
    script, env, log, codex = mirror
    done = sh(["bash", str(script), str(codex)], env, tmp_path)
    assert done.returncode == 0, done.stderr
    calls = log.read_text().splitlines()
    assert [c.split()[0] + " " + c.split()[2] for c in calls if c.startswith("python")] == [
        "python build", "python verify",
    ]  # fmt: skip
    assert "--pins" in calls[0] and "release-plugins-mirror.json" in calls[0]
    bwrap = calls[-1]
    assert bwrap.startswith("bwrap --unshare-net --ro-bind / /")
    assert f"--ro-bind {codex.parent} {codex.parent}" in bwrap
    assert (
        f"--codex {codex}" in bwrap and "--archive" in bwrap and "plugins-mirror.tar.zst" in bwrap
    )
    assert not list(tmp_path.glob("tmp.*"))  # the work directory is removed on exit


def test_mirror_proof_given_an_archive_skips_the_build(mirror, tmp_path):
    script, env, log, codex = mirror
    archive = tmp_path / "given" / "m.tar.zst"
    archive.parent.mkdir()
    archive.write_bytes(b"x")
    done = sh(["bash", str(script), str(codex), str(archive)], env, tmp_path)
    assert done.returncode == 0, done.stderr
    calls = log.read_text()
    assert " build " not in calls and f"verify {archive}" in calls
    assert (
        f"--archive {archive}" in calls and f"--ro-bind {archive.parent} {archive.parent}" in calls
    )


def test_mirror_proof_does_not_start_the_codex_when_the_archive_fails_verification(
    mirror, tmp_path
):
    script, env, log, codex = mirror
    done = sh(["bash", str(script), str(codex)], {**env, "FAKE_VERIFY_FAIL": "1"}, tmp_path)
    assert done.returncode == 4 and "bad archive" in done.stderr
    assert "bwrap" not in log.read_text()
