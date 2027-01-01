"""Release check for pairing and applying hub decisions to a real saved session."""

import asyncio
import json
import os
import sqlite3
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
import requests
from bound_home import bind
from remote_conform import MockModel, environment, write_config

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.audit.sync_egress_audit import PAIRING_CODE
from dreamference.vllm_server.model_gate_tls import ModelGateTls

USER, PASSWORD = "alice", "correct horse battery staple"
TLS_DIR = Path(".local/share/dreamference/tls")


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


def accounts_service(tmp_path, node):
    """A real accounts service with one user, whose account the node's ``ragon web`` serves."""
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user(USER, PASSWORD)
    oauth = AccountsOauth(store, signer, log=lambda _l: None)
    service = AccountsService.server(oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    state = node / "codex" / "web"
    state.mkdir(parents=True, mode=0o700)
    (state / "served-account.json").write_text(
        json.dumps({"user_id": store.user_by_name(USER)["user_id"], "username": USER})
    )
    return service


def make_primary(node, device):
    """The device syncs only with the primary it is signed in to, over that machine's certificate."""
    node_id = node / ".config" / "dreamference" / "node-id"
    node_id.parent.mkdir(parents=True)
    node_id.write_text("test-node\n")
    tls = ModelGateTls.ensure(node / TLS_DIR, ["localhost", "127.0.0.1"])
    bind(device / "codex", "test-node", Path(tls) / "ca.pem", "account")


def sign_in(phone, base, url):
    """The browser's way in: nothing before the account sign-in, the thread after it."""
    assert phone.get(url, timeout=5).status_code in (401, 404)
    signed_in = phone.post(
        base + "/api/admin/v1/access/logins",
        json={"username": USER, "password": PASSWORD, "remember_device": True},
        timeout=30,
    )
    assert signed_in.status_code == 200
    assert any(c.name.startswith("ragon_browser_device_") for c in phone.cookies)
    assert phone.get(url, timeout=5).status_code == 200


@pytest.mark.installed_binary
@pytest.mark.skipif(sys.platform != "win32", reason="ragon sync runs here")
def test_sync_cli_is_refused_on_windows(tmp_path):
    binary = os.environ.get("RAGON_E2E_RAGON")
    if not binary:
        pytest.skip("set RAGON_E2E_RAGON to the release candidate")
    done = subprocess.run(
        [binary, "sync", "enable", "--no-unit"],
        env=environment(tmp_path),
        cwd=tmp_path,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=60,
        check=False,
        text=True,
    )
    assert done.returncode == 2
    assert (
        "`ragon sync` is not available on Windows yet: the hub is part of `ragon web`."
        in done.stderr
    )


@pytest.mark.skipif(sys.platform == "win32", reason="ragon sync is not available on Windows yet")
@pytest.mark.installed_binary
@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #7058: archives before purge")
def test_sync_cli_applies_hub_actions_to_saved_session(claim, tmp_path):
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
    make_primary(node, device)
    port = str(claim())
    base = f"http://localhost:{port}"

    def code():
        output = run_cli(binary, node_env, "web", "pair")
        match = PAIRING_CODE.search(output)
        if not match:
            pytest.fail("web pair returned no pairing code", pytrace=False)
        return "".join(match.groups())

    def cycle():
        run_cli(binary, device_env, "sync", "agent", "--once")

    service = accounts_service(tmp_path, node)
    accounts_port = str(service.server_address[1])
    server = subprocess.Popen(
        [binary, "web", "serve", "--port", port, "--accounts-port", accounts_port],
        env={**node_env, "RAGON_ACCOUNTS_URL": f"http://127.0.0.1:{accounts_port}"},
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
            url = f"{base}/api/sync/threads/{thread}"
            sign_in(phone, base, url)
            check_actions(device, thread, rollout, phone, url, cycle)
    finally:
        service.shutdown()
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait(timeout=10)
