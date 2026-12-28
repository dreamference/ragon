"""Run a packaged Admin check against a throwaway accounts-enabled web primary."""

from __future__ import annotations

import asyncio
import json
import os
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Iterator
from contextlib import contextmanager
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from pathlib import Path

WEB_PORT = 3100
USERNAME = "desktop-admin-fixture"


class Models(BaseHTTPRequestHandler):
    """Provide one model for launcher discovery without running an engine."""

    def do_GET(self) -> None:
        """Respond to the launcher's model discovery request."""
        if self.path not in ("/v1/models", "/models"):
            self.send_error(404)
            return
        body = json.dumps(
            {
                "object": "list",
                "data": [{"id": "desktop-e2e", "object": "model", "max_model_len": 32768}],
            }
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def wait_for_web(web: subprocess.Popen[bytes], url: str, ca: Path) -> None:
    """Require the child to answer its first page with its own certificate."""
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=str(ca))),
    )
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if web.poll() is not None:
            raise RuntimeError(f"ragon web exited with status {web.returncode}")
        try:
            with opener.open(f"{url}/", timeout=1) as response:
                status = response.status
        except urllib.error.HTTPError as answer:
            # With accounts on, the primary refuses a caller who is not signed in: it is up.
            status = answer.code
        except OSError:
            status = None
        if status in (HTTPStatus.OK, HTTPStatus.UNAUTHORIZED) and web.poll() is None:
            return
        time.sleep(0.1)
    raise RuntimeError("the disposable primary did not serve pinned HTTPS")


@contextmanager
def serve(server: HTTPServer) -> Iterator[HTTPServer]:
    """Serve the loopback HTTP server until the test finishes."""
    with server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


@contextmanager
def web_primary(
    launcher: Path, accounts_port: int, env: dict[str, str]
) -> Iterator[subprocess.Popen[bytes]]:
    """Stop the node's web child before its scratch home is removed."""
    web = subprocess.Popen(
        [
            str(launcher),
            "web",
            "serve",
            "--port",
            str(WEB_PORT),
            "--accounts-port",
            str(accounts_port),
        ],
        env=env,
    )
    try:
        yield web
    finally:
        if web.poll() is None:
            web.terminate()
            try:
                web.wait(timeout=5)
            except subprocess.TimeoutExpired:
                web.kill()
                web.wait()


def seed(home: Path) -> tuple[str, str, str]:
    """Make the default admin and a completed job in the production stores."""
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.accounts.accounts_store import ROLE_ADMIN, AccountsStore
    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import NodeSettings

    node_id = NodeIdentity.ensure()
    NodeSettings.set_self_primary()
    store = AccountsStore(AccountsStore.default_path(), primary_name="localhost")
    password = secrets.token_urlsafe(24)
    admin = store.create_user(USERNAME, password)
    if admin["role"] != ROLE_ADMIN:
        raise RuntimeError("the fixture account must be an administrator")
    AccountsService.provision_service_key(store)
    job = AdminJobs.create(
        node_id, "host.check", {}, {"id": str(admin["user_id"]), "username": USERNAME}
    )
    job.update(state="done", ended=AdminJobs.stamp(), summary="Desktop Admin fixture completed")
    AdminJobs.write(job)

    credentials = home / "credentials"
    credentials.mkdir(mode=0o700)
    for name, value in (("user", USERNAME), ("pass", password)):
        (credentials / name).write_text(value, encoding="utf-8")
    return node_id, job["id"], str(credentials)


async def run(home: Path, app: Path, version: str, command: list[str]) -> int:
    """Start the real primary and run Playwright while its model gate serves."""
    from dreamference.accounts.accounts_service import LISTEN_HOST, AccountsService
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.model_gate_service import NODE_FILE, ModelGateService
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    node_id, job_id, credentials = seed(home)
    store = AccountsStore(AccountsStore.default_path(), primary_name="localhost")
    tls = ModelGateTls.ensure(names=["localhost", LISTEN_HOST])
    gate_state = home / "gate"
    gate_state.mkdir()
    with socket.socket() as probe:
        probe.bind((LISTEN_HOST, 0))
        gate_port = probe.getsockname()[1]
    gate_url = f"https://{LISTEN_HOST}:{gate_port}"

    class LoopbackAccounts(AccountsService):
        """Use the scratch gate's issuer with the normal accounts handler."""

        @classmethod
        def issuer(cls, primary_name: str) -> str:
            return gate_url

    (gate_state / NODE_FILE).write_text(
        json.dumps({**ModelGate.node_info(), "issuer": gate_url}),
        encoding="utf-8",
    )
    with (
        serve(LoopbackAccounts.server(LoopbackAccounts.build(store), port=0)) as accounts,
        serve(ThreadingHTTPServer((LISTEN_HOST, 0), Models)) as models,
    ):
        gate = ModelGateService(
            (LISTEN_HOST, gate_port),
            models.server_address,
            str(gate_state),
            accounts=accounts.server_address,
            tls_dir=str(tls),
        )
        await gate.start()
        try:
            return await run_browser(
                app,
                version,
                command,
                accounts.server_port,
                tls / "ca.pem",
                {
                    "RAGON_GATE_NODE": gate_url,
                    "RAGON_GATE_NODE_ID": node_id,
                    "RAGON_GATE_JOB_ID": job_id,
                    "RAGON_GATE_ADMIN_DIR": credentials,
                },
            )
        finally:
            if gate.server is not None:
                gate.server.close()
                await gate.server.wait_closed()


async def run_browser(
    app: Path,
    version: str,
    command: list[str],
    accounts_port: int,
    ca: Path,
    fixture: dict[str, str],
) -> int:
    """Run the packaged spec only once this primary answers pinned HTTPS."""
    from dreamference.accounts.accounts_service import LISTEN_HOST

    # A failed bind must never turn another service on this port into the fixture.
    with socket.socket() as probe:
        probe.bind((LISTEN_HOST, WEB_PORT))
    env = {**os.environ, "DREAMFERENCE_VLLM_HOST": fixture["RAGON_GATE_NODE"]}
    launcher = app.parent / "resources" / "ragon"
    with web_primary(launcher, accounts_port, env) as web:
        wait_for_web(web, f"https://{LISTEN_HOST}:{WEB_PORT}", ca)
        test_env = {
            **env,
            **fixture,
            "RAGON_GATE_APP": str(app),
            "RAGON_GATE_VERSION": version,
            "RAGON_GATE_ADMIN_CASE": "loopback",
            "RAGON_GATE_LOCAL_HOME": env["HOME"],
        }
        test = await asyncio.create_subprocess_exec(*command, env=test_env)
        return await test.wait()


def main() -> int:
    """Run the caller's Playwright command with scratch state and no inherited node settings."""
    app, version, *command = sys.argv[1:]
    app_path = Path(app).resolve(strict=True)
    env = {
        name: os.environ[name]
        for name in ("PATH", "DISPLAY", "XAUTHORITY", "CI", "RAGON_E2E_APP_ARGS")
        if name in os.environ
    }
    with tempfile.TemporaryDirectory(prefix="ragon-admin-primary-") as directory:
        home = Path(directory)
        admin_bin = Path(sys.executable).absolute().with_name("ragon-admin")
        if not admin_bin.is_file():
            raise RuntimeError("install ragon-admin in the fixture's Python environment")
        # `ragon` refuses a CODEX_HOME that is not there.
        (home / ".ragon").mkdir()
        os.environ.clear()
        os.environ.update(
            {
                **env,
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home / ".config"),
                "CODEX_HOME": str(home / ".ragon"),
                "RAGON_ADMIN_BIN": str(admin_bin),
                "DREAMFERENCE_ACCOUNTS_ENABLED": "1",
            }
        )
        return asyncio.run(run(home, app_path, version, command))


if __name__ == "__main__":
    sys.exit(main())
