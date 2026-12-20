"""Row 142: the Linux cloud-task path with the real sandbox, real git and real namespaces.

`tests/test_cloud_node_jobs.py` answers `ip netns`, `podman` and `git` with in-memory stand-ins, so
a wrong `podman run` flag stays green. The box test below runs a job through `NodeJob` with the
shipped `Sandbox`, `subprocess_step` and `ip netns`; it needs root, podman, the task image and a
Linux box, so the release check turns it on with `RAGON_CLOUD_BOX_PROOF=1` (never a skip there).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys

import pytest

from dreamference.remote.cloud_job_consumer import subprocess_step
from dreamference.remote.cloud_node_job import NodeJob
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_sandbox import Sandbox

BOX = os.environ.get("RAGON_CLOUD_BOX_PROOF") == "1"


def _ip(*args: str) -> bool:
    return subprocess.run(["ip", *args], capture_output=True, check=False).returncode == 0


@pytest.mark.skipif(not BOX, reason="box proof: set RAGON_CLOUD_BOX_PROOF=1 on a root Linux box")
def test_a_cloud_job_runs_in_the_real_podman_sandbox(tmp_path):
    assert sys.platform.startswith("linux") and os.geteuid() == 0
    assert shutil.which("podman") and shutil.which("ip") and shutil.which("git")
    origin = tmp_path / "origin"
    subprocess.run(["git", "init", "-q", "-b", "main", str(origin)], check=True)
    (origin / "f").write_text("x\n")
    subprocess.run(["git", "-C", str(origin), "add", "f"], check=True)
    subprocess.run(
        ["git", "-C", str(origin), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "i"],
        check=True,
    )
    made: list[str] = []

    def make(name: str) -> bool:
        made.append(name)
        return _ip("netns", "add", name)

    def drop(name: str) -> None:
        _ip("netns", "delete", name)

    job = NodeJob(Isolation(str(tmp_path / "jobs"), make, drop), Sandbox(), subprocess_step)
    sent: list[dict] = []
    document = {
        "task_id": "task_box",
        "repo_url": "https://example.invalid/acme/repo.git",
        "branch": "main",
        "setup_script": "echo y >> f",
        "prompt": "noop",
        "report_secret": "s",
    }
    # The clone reads the local repository through git's own URL rewrite, the rest is unchanged.
    env = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": f"url.{origin}.insteadOf",
           "GIT_CONFIG_VALUE_0": document["repo_url"]}
    os.environ.update(env)
    try:
        outcome = job.run(document, lambda report: sent.append(report) or True)
    finally:
        for key in env:
            os.environ.pop(key, None)
    assert made, "no namespace was made"
    assert not _ip("netns", "exec", made[0], "true"), "the namespace was not removed"
    # The job got through clone, checkout and the setup script inside podman; `ragon exec` then
    # either ran (done) or failed on the node's own model, which is not this test's subject.
    assert outcome.error in (None, "ragon exec failed."), outcome.error
    assert sent and sent[0] == outcome.document()
