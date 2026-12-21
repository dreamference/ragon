"""`ragon-admin node run / fetch` driven through the real `serve-job` over an SSH stand-in (audit row 137).

Only the transport is a stand-in: a `ssh` program first on PATH that hands the request it was given
to `NodeServe.serve` (as sshd does through the forced command, in `SSH_ORIGINAL_COMMAND`) in a
separate process with its own home. Everything else is the shipped code on both sides: the client's
`git push` of `refs/jobs/<id>` into the node's bare job repository through `git-receive-pack`, the
base64 `job-submit` request, the job run in a real `bwrap` worktree, and the result branch brought
back through `git-upload-pack`. The server process replaces only what the node's own load policy
reads (other jobs on this machine) and the `systemd-run` unit launch, which a thread stands in for.
"""

import os
import shutil
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

from dreamference.node import NodeJobSender, NodePairing

REPO_ROOT = Path(__file__).resolve().parent.parent

SERVER = textwrap.dedent(
    """
    import os, sys, threading
    from dreamference.node import NodeJob
    from dreamference.node.node_serve import NodeServe
    from dreamference.night_shift.night_shift_host import NightShiftHost
    from dreamference.night_shift.night_shift_queue import NightShiftQueue

    NodeJob.USE_UNIT = False
    NightShiftHost.heavy_jobs = classmethod(lambda cls: [])
    NightShiftHost.mem_available_bytes = classmethod(lambda cls: 64 * 1024**3)
    NightShiftQueue.runner_active = classmethod(lambda cls: False)
    real_submit = NodeJob.submit.__func__

    def submit(cls, request, admin):
        record = real_submit(cls, request, admin)
        threading.Thread(target=NodeJob.execute, args=(record["id"],), daemon=True).start()
        return record

    NodeJob.submit = classmethod(submit)
    raise SystemExit(NodeServe.serve(os.environ.get("SSH_ORIGINAL_COMMAND"), None))
    """
)

SHIM = """#!/bin/sh
# The last word ssh is given is the request sshd would put in SSH_ORIGINAL_COMMAND.
for last; do :; done
SSH_ORIGINAL_COMMAND="$last" HOME="$SERVER_HOME" CODEX_HOME="$SERVER_HOME/.ragon" \\
  PYTHONPATH="$REPO_ROOT" exec "$SERVER_PYTHON" "$SERVER_SCRIPT"
"""


@pytest.fixture
def node_over_ssh_stand_in(tmp_path, monkeypatch):
    if not shutil.which("bwrap") or not shutil.which("git"):
        pytest.skip("bwrap and git are needed")
    probe = subprocess.run(
        [
            "bwrap",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "true",
        ],
        capture_output=True,
    )
    if probe.returncode != 0:
        pytest.skip("this machine does not allow bubblewrap user namespaces")
    server_home = tmp_path / "server-home"
    server_home.mkdir()
    (tmp_path / "server.py").write_text(SERVER)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "ssh").write_text(SHIM)
    (bin_dir / "ssh").chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("SERVER_HOME", str(server_home))
    monkeypatch.setenv("REPO_ROOT", str(REPO_ROOT))
    monkeypatch.setenv("SERVER_PYTHON", sys.executable)
    monkeypatch.setenv("SERVER_SCRIPT", str(tmp_path / "server.py"))
    record = {
        "node": "7777-eeee",
        "name": "member-1",
        "address": "127.0.0.1",
        "address_fixed": True,
        "user": "owner",
        "ssh_port": 22,
    }
    NodePairing._save(record)
    repo = tmp_path / "work"
    repo.mkdir()

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], capture_output=True, text=True, check=True
        ).stdout

    git("init", "-q", "-b", "main")
    git("config", "user.email", "t@example.org")
    git("config", "user.name", "T")
    (repo / "data.txt").write_text("one\n")
    git("add", "-A")
    git("commit", "-q", "-m", "init")
    return repo, git, server_home


@pytest.mark.loopback_ssh
def test_node_run_sends_the_commit_runs_the_job_in_the_real_sandbox_and_fetches_its_branch(
    node_over_ssh_stand_in, capfd
):
    repo, git, server_home = node_over_ssh_stand_in
    code = NodeJobSender.run(
        "member-1",
        ["bash", "-c", "echo hello-from-the-job; echo two >> data.txt"],
        cwd=str(repo),
    )
    shown = capfd.readouterr().out
    assert code == 0, shown
    assert "hello-from-the-job" in shown
    bare = list((server_home / ".ragon" / "jobs" / "repos").glob("*.git"))
    assert len(bare) == 1, "git-receive-pack through serve-job made the node's job repository"
    branches = git("branch", "--list", "job/*").split()
    assert len(branches) == 1, shown
    assert git("show", f"{branches[0]}:data.txt") == "one\ntwo\n"


@pytest.mark.loopback_ssh
def test_node_run_returns_the_jobs_own_exit_code(node_over_ssh_stand_in, capfd):
    repo, _git, _home = node_over_ssh_stand_in
    assert NodeJobSender.run("member-1", ["bash", "-c", "exit 7"], cwd=str(repo)) == 7
    capfd.readouterr()
