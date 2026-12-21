"""Release check for pairing and applying hub decisions to a real saved session."""

import asyncio
import os
import sqlite3
import subprocess
import time

import pytest
import requests
from remote_conform import MockModel, environment, free_port, write_config

from dreamference.audit.sync_egress_audit import PAIRING_CODE


def run_cli(binary, env, *args):
    """Keep arguments and process output private: pairing commands contain credentials."""
    try:
        done = subprocess.run(
            [binary, *args],
            env=env,
            cwd=env["HOME"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=60,
            check=False,
            text=True,
        )
    except subprocess.TimeoutExpired:
        pytest.fail(f"{args[0]} timed out", pytrace=False)
    if done.returncode:
        pytest.fail(f"{args[0]} exited with status {done.returncode}", pytrace=False)
    return done.stdout


async def saved_session(binary, home):
    """Let the candidate create the rollout and initialize its own SQLite schema."""
    model = await MockModel().start()
    try:
        write_config(home, model.port)
        env = {**environment(home), "DREAMFERENCE_VLLM_HOST": f"http://localhost:{model.port}"}
        run_cli(binary, env, "exec", "--skip-git-repo-check", "Say hello")
    finally:
        await model.stop()
    (rollout,) = (home / "codex" / "sessions").rglob("rollout-*.jsonl")
    return rollout, rollout.stem[-36:]


def check_actions(device, thread, rollout, phone, url, cycle):
    (db,) = (device / "codex").glob("state_*.sqlite")
    with sqlite3.connect(db) as store:

        def archived():
            return store.execute("SELECT archived FROM threads WHERE id=?", (thread,)).fetchone()

        assert archived() == (0,)
        for flag in (True, False):
            assert phone.post(url + "/meta", json={"archived": flag}, timeout=5).status_code == 200
            cycle()
            assert archived() == (int(flag),)
            assert rollout.is_file() != flag
            assert (device / "codex/archived_sessions" / rollout.name).is_file() == flag
        assert phone.post(url + "/delete", json={}, timeout=5).status_code == 200
        cycle()
        assert archived() is None
        assert not rollout.exists()


@pytest.mark.installed_binary
def test_sync_cli_applies_hub_actions_to_saved_session(tmp_path):
    binary = os.environ.get("RAGON_E2E_RAGON")
    if not binary:
        pytest.skip("set RAGON_E2E_RAGON to the release candidate")
    device = tmp_path / "device"
    rollout, thread = asyncio.run(saved_session(binary, device))
    device_env = {**environment(device), "DREAMFERENCE_VLLM_HOST": "http://localhost:9"}
    config = device / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[sync]\nexec = true\n")
    node = tmp_path / "node"
    node_env = {**environment(node), "DREAMFERENCE_VLLM_HOST": "http://localhost:9"}
    node_id = node / ".config" / "dreamference" / "node-id"
    node_id.parent.mkdir(parents=True)
    node_id.write_text("test-node\n")
    port = str(free_port())
    base = f"http://localhost:{port}"

    def code():
        output = run_cli(binary, node_env, "web", "pair")
        match = PAIRING_CODE.search(output)
        if not match:
            pytest.fail("web pair returned no pairing code", pytrace=False)
        return "".join(match.groups())

    def cycle():
        run_cli(binary, device_env, "sync", "agent", "--once")

    server = subprocess.Popen(
        [binary, "web", "serve", "--port", port],
        env=node_env,
        cwd=node,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 30
        while not (node / "codex/web/server.json").is_file():
            assert server.poll() is None and time.monotonic() < deadline, "hub failed to start"
            time.sleep(0.1)
        run_cli(binary, node_env, "sync", "enable", "--no-unit", "--port", port)
        run_cli(binary, device_env, "sync", "enable", "--no-unit", "--port", port, "--code", code())
        cycle()
        with requests.Session() as phone:
            phone.trust_env = False
            phone.headers["Origin"] = base
            pair = phone.post(
                base + "/pair",
                data={"name": "phone", "code": code()},
                allow_redirects=False,
                timeout=5,
            )
            assert pair.is_redirect and "ragon_device" in phone.cookies
            url = f"{base}/api/sync/threads/{thread}"
            assert phone.get(url, timeout=5).status_code == 200
            check_actions(device, thread, rollout, phone, url, cycle)
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait(timeout=10)
