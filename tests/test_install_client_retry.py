"""Retry a real client installer after its process dies with verified assets staged."""

import os
import select
import signal
import subprocess
from pathlib import Path

import pytest

from tests.test_release_install import INSTALL_SH, binaries

pytestmark = pytest.mark.skipif(os.name != "posix", reason="install.sh is a POSIX installer")


def _paused_install(command, env):
    read_fd, write_fd = os.pipe()
    try:
        process = subprocess.Popen(
            command,
            env={**env, "STAGE_PIPE": str(write_fd)},
            pass_fds=(write_fd,),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
    finally:
        os.close(write_fd)
    try:
        with os.fdopen(read_fd) as ready:
            assert select.select([ready], [], [], 15)[0], "installer did not reach unpacking"
            stage = ready.readline().strip()
            assert stage, "installer exited before unpacking"
        return process, Path(stage)
    except (AssertionError, OSError):
        process.kill()
        stdout, stderr = process.communicate(timeout=10)
        pytest.fail(f"Could not pause installer at the verified asset: {stdout!r} {stderr!r}")


@pytest.mark.xfail(strict=True, reason="bug #5668: retry leaves abandoned client staging")
def test_retry_reclaims_abandoned_stage_but_keeps_live_stage(tmp_path):
    stage_dir = tmp_path / "tmp"
    stage_dir.mkdir()
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    (bundle / "VERSION").write_text("this-fixture\n", encoding="utf-8")
    for name, data in binaries(signed=False, target="aarch64-apple-darwin").items():
        (bundle / name).write_bytes(data)
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    uname = fake_bin / "uname"
    uname.write_text('#!/bin/sh\ncase "$1" in -m) echo arm64;; *) echo Darwin;; esac\n')
    gzip = fake_bin / "gzip"
    gzip.write_text(
        "#!/bin/bash\n"
        "if [[ -n ${STAGE_PIPE:-} && $2 == */ragon-aarch64-apple-darwin.gz ]]; then\n"
        '    kill -STOP "$PPID" || exit 1\n'
        '    printf "%s\\n" "${2%/*}" >&"$STAGE_PIPE"\n'
        "fi\n"
        'exec /usr/bin/gzip "$@"\n'
    )
    mktemp = fake_bin / "mktemp"
    mktemp.write_text(
        "#!/bin/sh\n"
        'if [ "$#" = 1 ] && [ "$1" = -d ]; then set -- -d "$TMPDIR/tmp.XXXXXXXX"; fi\n'
        'exec /usr/bin/mktemp "$@"\n'
    )
    for tool in (uname, gzip, mktemp):
        tool.chmod(0o755)
    env = {
        "HOME": str(tmp_path),
        "TMPDIR": str(stage_dir),
        "PATH": f"{fake_bin}:/usr/bin:/bin:/usr/sbin:/sbin",
        "RAGON_INSTALL_DIR": str(tmp_path / "client"),
    }
    command = ["bash", str(INSTALL_SH), "--role", "client", "--from", str(bundle), "--no-app"]
    abandoned, stale_stage = _paused_install(command, env)
    abandoned.kill()
    abandoned.communicate(timeout=10)
    assert abandoned.returncode == -signal.SIGKILL and stale_stage.is_dir()
    unrelated = stage_dir / "unrelated"
    unrelated.mkdir()
    unmarked = stale_stage.with_suffix(".unmarked")
    unmarked.mkdir()
    live, live_stage = _paused_install(command, env)
    try:
        result = subprocess.run(
            command, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30
        )
        assert result.returncode == 0, result.stdout + result.stderr
        assert (tmp_path / "client/bin/ragon").is_file()
        assert live_stage.is_dir() and unrelated.is_dir() and unmarked.is_dir()
        assert not stale_stage.exists(), f"Retry left abandoned staging at {stale_stage}"
        live.send_signal(signal.SIGCONT)
        stdout, stderr = live.communicate(timeout=15)
        assert live.returncode == 0, (stdout, stderr)
        assert not live_stage.exists()
    finally:
        if live.poll() is None:
            live.kill()
            live.communicate(timeout=10)
