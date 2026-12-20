"""Row 142 (product): a Linux node without podman must say the sandbox is not ready.

`NodeJob.run` refuses a job before any clone when `Sandbox.ready()` is False ("no sandbox here
means no task on the node's folders"). `ready()` returns True on Linux without looking for the
`podman` and `ip` the wrapped command needs, so such a node accepts a job, clones, then fails.
"""

from __future__ import annotations

from dreamference.remote.cloud_task_sandbox import Sandbox


def test_a_linux_node_without_podman_is_not_ready(tmp_path, monkeypatch):
    monkeypatch.setenv("PATH", str(tmp_path))  # an empty folder: no podman, no ip
    assert Sandbox("linux").ready() is False
