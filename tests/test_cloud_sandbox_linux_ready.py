"""Row 144: a Linux node without `podman` or `ip` must say the sandbox is not ready.

`NodeJob.run` refuses a job before any clone when `Sandbox.ready()` is False. `Sandbox.wrap`
runs `podman run` against an `ip netns` namespace, so `ready()` has to look for both programs on
the real PATH (no stand-in), or such a node accepts a job, clones, then fails.
"""

from __future__ import annotations

import os
import stat
import sys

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


@pytest.mark.skipif(
    sys.platform == "win32", reason="The Linux sandbox readiness gate uses POSIX executables"
)
def test_a_linux_node_with_podman_and_ip_is_ready(tmp_path, monkeypatch):
    _tool(tmp_path, "podman")
    _tool(tmp_path, "ip")
    monkeypatch.setenv("PATH", str(tmp_path) + os.pathsep + "/nonexistent")
    assert Sandbox("linux").ready() is True


_PODMAN = r'''#!{python}
"""A podman that accepts only the flags the shipped Sandbox must send, then runs the command."""
import os, subprocess, sys
argv = sys.argv[1:]
assert argv[:3] == ["run", "--rm", "--interactive"], argv
name = argv[argv.index("--name") + 1]
assert f"--network=ns:/run/netns/{{name}}" in argv, argv
for flag in ("--cap-drop=all", "--security-opt=no-new-privileges", "--read-only", "--userns=auto"):
    assert flag in argv, flag
ALLOWED = {{"--rm", "--interactive", "--cap-drop=all", "--security-opt=no-new-privileges",
           "--read-only", "--tmpfs=/tmp", "--pids-limit=512", "--userns=auto"}}
WITH_VALUE = {{"--name", "--volume", "--workdir", "--env"}}
position = 1
while position < len(argv) and argv[position].startswith("-"):
    flag = argv[position]
    if flag in WITH_VALUE:
        position += 2
    else:
        assert flag in ALLOWED or flag.startswith("--network=ns:/run/netns/"), "unknown flag " + flag
        position += 1
volumes = [argv[i + 1] for i, a in enumerate(argv) if a == "--volume"]
work = next(v.split(":")[0] for v in volumes if v.endswith(":/work:rw"))
image = next(a for a in argv[argv.index("--workdir") + 2:] if not a.startswith("-") and "=" not in a)
rest = argv[argv.index(image, argv.index("--workdir")) + 1:]
sys.exit(subprocess.run(rest, cwd=work, stdin=sys.stdin.buffer).returncode)
'''


@pytest.mark.skipif(
    sys.platform == "win32", reason="The Linux sandbox readiness gate uses POSIX executables"
)
def test_a_job_runs_through_the_shipped_sandbox_command_and_a_broken_flag_fails_it(
    tmp_path, monkeypatch
):
    """Row 144: the real `Sandbox.wrap` argv runs a task step.

    `NodeJob` + `subprocess_step` + the real `Sandbox.wrap` argv, a real local git
    repository, and a podman on PATH that rejects a wrong flag. The real-podman proof is gated.
    """
    import subprocess

    from dreamference.remote import cloud_task_sandbox
    from dreamference.remote.cloud_job_consumer import subprocess_step
    from dreamference.remote.cloud_node_job import NodeJob
    from dreamference.remote.cloud_task_isolation import Isolation

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "podman").write_text(_PODMAN.format(python=sys.executable))
    (bin_dir / "podman").chmod(0o755)
    _tool(bin_dir, "ip")
    git = subprocess.run(
        ["which", "git"], capture_output=True, text=True, check=True
    ).stdout.strip()
    (bin_dir / "sh").symlink_to("/bin/sh")
    origin = tmp_path / "origin"
    subprocess.run(["git", "init", "-q", "-b", "main", str(origin)], check=True)
    (origin / "f").write_text("x\n")
    subprocess.run(["git", "-C", str(origin), "add", "f"], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(origin),
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "i",
        ],
        check=True,
    )
    url = "https://example.invalid/acme/repo.git"
    # The clone reads the local repository through git's own URL rewrite, the rest is unchanged.
    (bin_dir / "git").write_text(
        f'#!/bin/sh\nexport GIT_ALLOW_PROTOCOL=file; exec {git} -c "url.{origin}.insteadOf={url}" "$@"\n'
    )
    (bin_dir / "git").chmod(0o755)
    monkeypatch.setenv("PATH", str(bin_dir))
    document = {
        "task_id": "task_row144",
        "repo_url": url,
        "branch": "main",
        "setup_script": "echo y >> f",
        "prompt": "noop",
        "report_secret": "s",
    }

    def run() -> tuple[object, list[str]]:
        made: list[str] = []
        job = NodeJob(
            Isolation(
                str(tmp_path / f"jobs{len(list(tmp_path.glob('jobs*')))}"),
                lambda name: made.append(name) or True,
                lambda name: None,
            ),
            cloud_task_sandbox.Sandbox("linux"),
            subprocess_step,
        )
        return job.run(dict(document), lambda report: True), made

    outcome, made = run()
    # Clone, checkout and the setup script ran through the shipped podman command line; only
    # `ragon exec` (no model on this box) fails, which is the last step.
    assert made and outcome.error == "ragon exec failed." and outcome.turns, outcome

    original = cloud_task_sandbox.Sandbox.wrap

    def broken(self, space, command):
        return [
            a.replace("--read-only", "--nonexistent-podman-flag-broken")
            for a in original(self, space, command)
        ]

    monkeypatch.setattr(cloud_task_sandbox.Sandbox, "wrap", broken)
    failed, _ = run()
    assert failed.error is not None and failed.error != "ragon exec failed.", failed

    def extra(self, space, command):
        argv = original(self, space, command)
        at = argv.index("--read-only") + 1
        return [*argv[:at], "--nonexistent-podman-flag-broken", *argv[at:]]

    monkeypatch.setattr(cloud_task_sandbox.Sandbox, "wrap", extra)
    extra_flag, _ = run()
    assert extra_flag.error is not None and extra_flag.error != "ragon exec failed.", extra_flag
