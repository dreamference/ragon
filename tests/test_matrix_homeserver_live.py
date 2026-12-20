"""`ragon-admin matrix` against the real, pinned tuwunel image (opt-in Docker integration).

`tests/test_matrix_homeserver.py` replaces `_run` and `_http` with a scripted machine that ignores
every `TUWUNEL_*` variable. This file runs the shipped `docker run` argv (`run_command`, only the
network and volume options swapped for a loopback port) with the real pinned image, then registers
through the real registration-token flow (`register`) and checks a wrong token is refused. It is
skipped unless `RAGON_MATRIX_LIVE=1` and `docker` is installed.
"""

import os
import secrets
import shutil
import subprocess

import pytest

from dreamference.chat import matrix_homeserver as mh
from dreamference.chat.matrix_homeserver import MatrixHomeserver

pytestmark = pytest.mark.matrix_container


def _loopback_argv(name: str, port: int) -> list[str]:
    argv = MatrixHomeserver.run_command("matrix.test", push=False)
    out: list[str] = []
    skip = 0
    for index, word in enumerate(argv):
        if skip:
            skip -= 1
        elif word in ("--network", "--ip", "--restart", "-v"):
            skip = 1
        elif word == "--name":
            out += [word, name]
            skip = 1
        elif word == argv[-1] and index == len(argv) - 1:
            out += ["-p", f"127.0.0.1:{port}:{mh.MATRIX_PORT}", word]
        else:
            out.append(word)
    return out


def test_matrix_guard_refuses_other_containers_and_run_options(
    request, matrix_container, monkeypatch
):
    from conftest import _throwaway_matrix

    name, port = matrix_container
    run = _loopback_argv(name, port)
    remove = ["docker", "rm", "-f", name]
    monkeypatch.delenv("RAGON_MATRIX_LIVE", raising=False)
    assert not _throwaway_matrix(request, run)
    monkeypatch.setenv("RAGON_MATRIX_LIVE", "1")
    assert _throwaway_matrix(request, run)
    assert _throwaway_matrix(request, remove)
    for argv in (
        [*remove, "unrelated"],
        ["docker", "rm", "-f", "unrelated", name],
        ["docker", "rm", "-f", name + "1"],
        [*run[:-1], "unrelated-image"],
        [*run[:-1], "--volume", "unrelated:/data", run[-1]],
        [*run, "extra-command"],
    ):
        assert not _throwaway_matrix(request, argv)


@pytest.mark.skipif(
    os.environ.get("RAGON_MATRIX_LIVE") != "1" or shutil.which("docker") is None,
    reason="requires Docker and RAGON_MATRIX_LIVE=1",
)
def test_the_shipped_tuwunel_environment_lets_the_real_homeserver_register_with_the_token(
    monkeypatch: pytest.MonkeyPatch,
    matrix_container,
) -> None:
    name, port = matrix_container
    token = secrets.token_hex(16)
    monkeypatch.setattr(mh, "PROXY_URL", f"http://127.0.0.1:{port}")
    created = subprocess.run(
        _loopback_argv(name, port),
        capture_output=True,
        text=True,
        timeout=600,
        env={**os.environ, mh.TOKEN_ENV: token},
        check=False,
    )
    assert created.returncode == 0, created.stderr[:500]
    try:
        assert MatrixHomeserver.wait_until_answering(90), "the homeserver never answered"
        answer = MatrixHomeserver.register("alice", "correct-horse-battery-1", token)
        assert answer is not None and answer["user_id"] == "@alice:matrix.test"
        assert MatrixHomeserver.register("mallory", "correct-horse-battery-2", "wrong") is None
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True, check=False)
