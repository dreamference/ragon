"""Drive node jobs through the forced SSH command with real Git and bubblewrap.

The SSH stand-in passes the command unchanged to NodeServe.serve in a process with its own
home. A worker thread substitutes for the user unit and runs the real job executor. For
cancellation, the systemctl stand-in delivers the stop to a waiting disposable job.
"""

import json
import os
import shutil
import subprocess
import sys
import textwrap
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node import NodeJobSender, NodePairing

REPO_ROOT = Path(__file__).resolve().parent.parent

SERVER = textwrap.dedent(
    """
    import os, sys
    from concurrent.futures import ThreadPoolExecutor
    from pathlib import Path
    from dreamference.node import NodeJob
    from dreamference.node.node_serve import NodeServe
    from dreamference.night_shift.night_shift_host import NightShiftHost
    from dreamference.night_shift.night_shift_queue import NightShiftQueue

    request = os.environ["SSH_ORIGINAL_COMMAND"]
    NodeJob.USE_UNIT = request.startswith("job-cancel ")
    NodeJob.node_airgap_level = classmethod(lambda cls: "on")
    NightShiftHost.heavy_jobs = classmethod(lambda cls: [])
    NightShiftHost.mem_available_bytes = classmethod(lambda cls: 64 * 1024**3)
    NightShiftQueue.runner_active = classmethod(lambda cls: False)
    real_submit = NodeJob.submit.__func__

    def submit(cls, request, admin):
        record = real_submit(cls, request, admin)
        workers.submit(NodeJob.execute, record["id"])
        return record

    NodeJob.submit = classmethod(submit)
    if request.startswith("job-submit ") and (Path.home() / "never-arrived").exists():
        # Simulate the connection dropping before the node reads the request.
        raise SystemExit(255)
    with ThreadPoolExecutor(max_workers=1) as workers:
        code = NodeServe.serve(request)
    if request.startswith("job-submit ") and (Path.home() / "disconnect").exists() and code == 0:
        # Simulate the connection dropping before the sender gets the job's exit status.
        code = 255
    raise SystemExit(code)
    """
)

SHIM = """#!/bin/sh
# The last word ssh is given is the request sshd would put in SSH_ORIGINAL_COMMAND.
for last; do :; done
exec env -i SSH_ORIGINAL_COMMAND="$last" HOME="$SERVER_HOME" CODEX_HOME="$SERVER_HOME/.ragon" \\
  PATH="$SERVER_BIN:/usr/bin:/bin" GIT_CONFIG_NOSYSTEM=1 PYTHONPATH="$REPO_ROOT" \\
  "$SERVER_PYTHON" "$SERVER_SCRIPT"
"""

SYSTEMCTL_SHIM = """#!/bin/sh
[ "$#" = 3 ] && [ "$1" = --user ] && [ "$2" = stop ] || exit 2
case "$3" in
    ragon-job-????????-????-???.service) ;;
    *) exit 2 ;;
esac
job=${3#ragon-job-}
job=${job%.service}
touch "$CODEX_HOME/jobs/$job/tree/stop"
"""

WAIT_FOR_STOP = """
echo ready-to-cancel
while [ ! -f stop ]; do sleep 0.05; done
rm stop
echo stop-received
exit 7
"""


@pytest.fixture
def node_over_ssh_stand_in(tmp_path, monkeypatch):
    if sys.platform != "linux":
        pytest.skip("node job execution requires Linux")
    if not shutil.which("bwrap") or not shutil.which("git"):
        if os.environ.get("RAGON_REQUIRE_NODE_JOB_SANDBOX") == "1":
            pytest.fail("bwrap and git are needed")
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
        text=True,
        timeout=30,
        check=False,
    )
    if probe.returncode != 0:
        reason = f"bubblewrap user namespaces unavailable: {probe.stderr.strip()}"
        if os.environ.get("RAGON_REQUIRE_NODE_JOB_SANDBOX") == "1":
            pytest.fail(reason)
        pytest.skip(reason)
    server_home = tmp_path / "server-home"
    server_home.mkdir()
    (tmp_path / "server.py").write_text(SERVER)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name, script in (("ssh", SHIM), ("systemctl", SYSTEMCTL_SHIM)):
        executable = bin_dir / name
        executable.write_text(script)
        executable.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("SERVER_HOME", str(server_home))
    monkeypatch.setenv("SERVER_BIN", str(bin_dir))
    monkeypatch.setenv("GIT_SSH_VARIANT", "ssh")
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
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
        "old_way": False,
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


@pytest.mark.loopback_ssh
def test_node_fetch_recovers_the_branch_and_output_after_ssh_disconnect(
    node_over_ssh_stand_in, capfd
):
    repo, git, server_home = node_over_ssh_stand_in
    (server_home / "disconnect").touch()
    code = NodeJobSender.run(
        "member-1",
        [
            "sh",
            "-c",
            'printf "%s\n" "$1" >> data.txt; mkdir artifacts; cp data.txt artifacts/result.txt',
            "job",
            "two words; 'still one argument'",
        ],
        out="artifacts",
        cwd=str(repo),
    )
    captured = capfd.readouterr()
    assert code == 255, captured.out + captured.err
    (sent,) = NodeJobSender.sent_dir().glob("*.json")
    job_id = sent.stem
    jobs = server_home / ".ragon" / "jobs"
    (bare,) = (jobs / "repos").glob("*.git")
    assert git(f"--git-dir={bare}", "rev-parse", f"refs/jobs/{job_id}") == git("rev-parse", "HEAD")
    assert not git("branch", "--list", "job/*")
    assert not NodeJobSender.received_dir(job_id).exists()

    record = jobs / job_id / "record.json"
    assert not json.loads(record.read_text()).get("fetched")
    assert NodeJobSender.fetch(job_id) == 0
    expected = "one\ntwo words; 'still one argument'\n"
    assert git("show", f"job/{job_id}:data.txt") == expected
    assert (NodeJobSender.received_dir(job_id) / "artifacts" / "result.txt").read_text() == expected
    assert json.loads(record.read_text())["fetched"]


@pytest.mark.xfail(strict=True, reason="bug #6806: exit 255 is read as a lost connection")
@pytest.mark.loopback_ssh
@pytest.mark.parametrize("ended_by", ["the command", "the test"])
def test_node_run_brings_back_a_job_that_itself_exits_255(node_over_ssh_stand_in, capfd, ended_by):
    repo, git, server_home = node_over_ssh_stand_in
    write = "echo two >> data.txt; mkdir artifacts; echo x > artifacts/out.txt"
    by_test = ended_by == "the test"
    code = NodeJobSender.run(
        "member-1",
        ["sh", "-c", write if by_test else f"{write}; exit 255"],
        test="exit 255" if by_test else None,
        out="artifacts",
        cwd=str(repo),
    )
    shown = capfd.readouterr().out
    assert code == 255, shown
    (sent,) = NodeJobSender.sent_dir().glob("*.json")
    job_id = sent.stem
    assert "carries on there" not in shown
    assert git("branch", "--list", "job/*").split() == [f"job/{job_id}"], shown
    assert git("show", f"job/{job_id}:data.txt") == "one\ntwo\n"
    received = NodeJobSender.received_dir(job_id) / "artifacts" / "out.txt"
    assert received.read_text() == "x\n"
    record = server_home / ".ragon" / "jobs" / job_id / "record.json"
    assert json.loads(record.read_text())["fetched"]


@pytest.mark.xfail(strict=True, reason="bug #6806: exit 255 is read as a lost connection")
@pytest.mark.loopback_ssh
@pytest.mark.parametrize("lost", ["before ssh starts", "before the node reads the request"])
def test_node_run_says_that_a_job_the_node_never_got_did_not_start(
    node_over_ssh_stand_in, monkeypatch, capfd, lost
):
    repo, _git, server_home = node_over_ssh_stand_in
    if lost == "before ssh starts":

        def not_found(cls, record, request, **_options):
            raise LookupError("member-1 is not on the network")

        monkeypatch.setattr(NodePairing, "ssh_command", classmethod(not_found))
    else:
        (server_home / "never-arrived").touch()
    code = NodeJobSender.run("member-1", ["true"], cwd=str(repo))
    shown = capfd.readouterr().out
    assert not list((server_home / ".ragon" / "jobs").glob("*/record.json"))
    assert code == 1, shown
    assert "did not start" in shown
    assert "carries on there" not in shown


@pytest.mark.loopback_ssh
def test_node_cancel_stops_a_running_job_and_logs_replay_its_output(node_over_ssh_stand_in, capfd):
    repo, _git, server_home = node_over_ssh_stand_in
    jobs = server_home / ".ragon" / "jobs"
    with ThreadPoolExecutor(max_workers=1) as workers:
        run = workers.submit(
            NodeJobSender.run,
            "member-1",
            ["timeout", "20", "sh", "-c", WAIT_FOR_STOP],
            cwd=str(repo),
        )
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline and not run.done():
            log = next(
                (
                    path
                    for path in jobs.glob("*/output.log")
                    if "ready-to-cancel" in path.read_text()
                ),
                None,
            )
            if log is not None:
                break
            time.sleep(0.05)
        else:
            pytest.fail(f"the job never became ready to cancel: {capfd.readouterr()}")

        job_id = log.parent.name
        assert NodeJobSender.cancel(job_id) == 0
        assert run.result(timeout=25) != 0

    record = json.loads((log.parent / "record.json").read_text())
    assert record["status"] == "cancelled"
    assert record["exit_code"] == 7
    capfd.readouterr()
    assert NodeJobSender.logs(job_id) == 7
    assert capfd.readouterr().out == "ready-to-cancel\nstop-received\n"


def _node_run(tmp_path, *argv):
    with pytest.raises(SystemExit) as info:
        DreamferenceCLIController.run_cli(
            ["--config", str(tmp_path / "d.toml"), "node", "run", *argv]
        )
    return info.value.code


@pytest.mark.loopback_ssh
@pytest.mark.parametrize("options_are", ["after the name", "before the name"])
def test_node_run_options_reach_the_job_on_the_node(
    node_over_ssh_stand_in, tmp_path, monkeypatch, capfd, options_are
):
    repo, _git, server_home = node_over_ssh_stand_in
    shared = tmp_path / "shared"
    shared.mkdir()
    (shared / "weights.txt").write_text("bound-on-the-node\n")
    config = server_home / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text(f'[node]\nbindable = ["{shared}"]\n')
    monkeypatch.chdir(repo)
    setup = 'echo built-by-setup > "$RAGON_ENV/made"'
    test = "echo ran-the-test; exit 5"
    options = [
        *("--memory", "3G", "--time", "7m", "--test", test, "--setup", setup),
        *("--out", "results", "--bind", str(shared)),
    ]
    command = [
        "--",
        "sh",
        "-c",
        'mkdir results; cat "$RAGON_ENV/made" "$0" > results/seen.txt',
        str(shared / "weights.txt"),
    ]
    argv = (
        ["member-1", *options, *command]
        if options_are == "after the name"
        else [*options, "member-1", *command]
    )

    code = _node_run(tmp_path, *argv)

    shown = capfd.readouterr().out
    assert code == 5, shown
    assert "ran-the-test" in shown
    (path,) = (server_home / ".ragon" / "jobs").glob("*/record.json")
    record = json.loads(path.read_text())
    assert (record["memory"], record["memory_bytes"]) == ("3G", 3 * 1024**3), record
    assert (record["time"], record["time_s"]) == ("7m", 7 * 60), record
    assert (record["test"], record["setup"], record["out"]) == (test, setup, "results")
    assert record["binds"] == [os.path.realpath(shared)]
    seen = NodeJobSender.received_dir(path.parent.name) / "results" / "seen.txt"
    assert seen.read_text() == "built-by-setup\nbound-on-the-node\n", shown


@pytest.mark.loopback_ssh
@pytest.mark.parametrize("options_are", ["after the name", "before the name"])
def test_node_run_gpu_reaches_the_node_which_refuses_it(
    node_over_ssh_stand_in, tmp_path, monkeypatch, capfd, options_are
):
    repo, _git, server_home = node_over_ssh_stand_in
    monkeypatch.chdir(repo)
    argv = ["member-1", "--gpu"] if options_are == "after the name" else ["--gpu", "member-1"]

    code = _node_run(tmp_path, *argv, "--", "true")

    shown = capfd.readouterr()
    assert code != 0, shown.out
    assert "GPU jobs are not allowed on a node" in shown.out + shown.err
    assert not list((server_home / ".ragon" / "jobs").glob("*/record.json"))
