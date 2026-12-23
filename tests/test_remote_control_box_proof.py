"""scripts/remote_control_box_proof.py: the T15 box proof's dry run, refusals, stand and controller.

The stand and one leg's controller run against the T15 harness's scripted host on loopback; the
real-binary legs need two machines and run as the box proof.
"""

import asyncio
import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
from test_remote_control_t15 import CodexHost

REPO = Path(__file__).resolve().parent.parent
SCRIPT = REPO / "scripts" / "remote_control_box_proof.py"
spec = importlib.util.spec_from_file_location("remote_control_box_proof", SCRIPT)
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)


def script(*args, env=None):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        timeout=60,
        env={**os.environ, **(env or {})},
        check=False,
    )


def test_the_dry_run_names_every_step_and_runs_nothing(tmp_path):
    marker = tmp_path / "called"
    stub = tmp_path / "stub"
    stub.write_text(f"#!/bin/sh\ntouch {marker}\nexit 1\n")
    stub.chmod(0o755)
    done = script(
        "run",
        "--primary",
        "p-1",
        "--host",
        "h-2",
        "--primary-name",
        "prim.local",
        "--ragon-bin",
        "/opt/ragon",
        "--dry-run",
        env={"SSH": str(stub), "RSYNC": str(stub)},
    )
    assert done.returncode == 0, done.stderr
    assert not marker.exists(), "the dry run called ssh or rsync"
    out = done.stdout
    assert "DRY h-2: " in out and "DRY p-1: " in out
    assert "relay-forward --port 18321 --to https://prim.local:18443" in out
    assert "codex remote-control" in out
    assert (
        "DREAMFERENCE_VLLM_HOST=https://prim.local:18443 "
        "SSL_CERT_FILE=/tmp/t15-box-proof/homes/trust.pem /tmp/t15-box-proof/ragon remote-control"
        in out
    )
    assert "stand --name prim.local --port 18443" in out
    assert out.count(" kill ") + out.count(": kill ") >= 3
    assert "rm -rf /tmp/t15-box-proof" in out
    dry = [line for line in out.splitlines() if line.startswith("T15B ")]
    assert len(dry) == 18 and all(line.split()[3] == "dry" for line in dry)


@pytest.mark.parametrize("bad", ["a;b", "-oProxyCommand=x", "x y", ""])
def test_a_machine_name_that_is_not_a_name_is_refused(bad):
    done = script("run", "--primary", bad, "--host", "h", "--dry-run")
    assert done.returncode == 2


def test_the_stand_and_one_legs_controller_pass_against_a_scripted_host(tmp_path):
    stand = subprocess.Popen(
        [
            sys.executable,
            str(SCRIPT),
            "stand",
            "--name",
            "localhost",
            "--port",
            "0",
            "--work",
            str(tmp_path),
            "--bind",
            "127.0.0.1",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        ready_file = tmp_path / "stand.json"
        for _ in range(300):
            if ready_file.exists() and ready_file.stat().st_size:
                break
            assert stand.poll() is None, stand.stderr.read()
            asyncio.run(asyncio.sleep(0.1))
        ready = json.loads(ready_file.read_text())
        if sys.platform != "win32":  # Windows has no POSIX mode bits.
            assert oct(ready_file.stat().st_mode & 0o777) == "0o600"
        ca = tmp_path / "ca.pem"
        ca.write_text(ready["ca"])
        front = proof.Front("localhost", ready["port"], str(ca), ready["entries"])

        async def main():
            import ssl

            async def dial():
                context = ssl.create_default_context(cafile=str(ca))
                return await asyncio.open_connection(
                    "127.0.0.1", ready["port"], ssl=context, server_hostname="localhost"
                )

            host = CodexHost(dial, f"localhost:{ready['port']}")
            await host.enrol(front.bearer["owner-a"])
            await host.link()
            try:
                return await proof.control_leg(
                    front, "codex", "owner-a", ready["ids"]["owner-a"], ready["audit"], 10
                )
            finally:
                await host.stop()

        verdicts = asyncio.run(asyncio.wait_for(main(), 60))
        assert verdicts == ["pass"] * 9
        actions = [a["action"] for a in proof.audit_actions(ready["audit"])]
        assert actions == ["session.watch.start", "session.watch.end"]
    finally:
        stand.terminate()
        stand.wait(10)


@pytest.mark.parametrize("work", ["/", "/tmp", "/home/x", "/tmp/x; touch /tmp/pwn", "/tmp/../etc"])
def test_an_unsafe_work_folder_is_refused_before_anything_is_planned(work):
    done = script("run", "--primary", "p", "--host", "h", "--work", work, "--dry-run")
    assert done.returncode == 2
    assert "DRY" not in done.stdout and "rm -rf" not in done.stdout


def test_a_cleanup_step_that_times_out_does_not_skip_the_removal(monkeypatch):
    calls = []

    def fake_run(argv, **_kw):
        calls.append(argv[-1])
        if argv[-1].startswith("kill"):
            raise subprocess.TimeoutExpired(argv, 5)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(proof.subprocess, "run", fake_run)
    box = proof.Box(False, 600)
    assert box.ssh("h", "kill -- -1", check=False) == ""
    with pytest.raises(subprocess.TimeoutExpired):
        box.ssh("h", "kill -- -1")
