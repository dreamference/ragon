"""Row 144: a Linux node without `podman` or `ip` must say the sandbox is not ready.

`NodeJob.run` refuses a job before any clone when `Sandbox.ready()` is False. `Sandbox.wrap`
runs `podman run` against an `ip netns` namespace, so `ready()` has to look for both programs on
the real PATH (no stand-in), or such a node accepts a job, clones, then fails.
"""

from __future__ import annotations

import os
import stat

import pytest

from dreamference.remote.cloud_task_sandbox import Sandbox


def _tool(folder, name: str) -> None:
    path = folder / name
    path.write_text("#!/bin/sh\nexit 0\n")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


@pytest.mark.parametrize("present", [(), ("podman",), ("ip",)])
def test_a_linux_node_missing_podman_or_ip_is_not_ready(tmp_path, monkeypatch, present):
    for name in present:
        _tool(tmp_path, name)
    monkeypatch.setenv("PATH", str(tmp_path))
    assert Sandbox("linux").ready() is False


def test_a_linux_node_with_podman_and_ip_is_ready(tmp_path, monkeypatch):
    _tool(tmp_path, "podman")
    _tool(tmp_path, "ip")
    monkeypatch.setenv("PATH", str(tmp_path) + os.pathsep + "/nonexistent")
    assert Sandbox("linux").ready() is True
