#!/usr/bin/env python3
"""Run the packaged Electron sign-in gate against disposable loopback services."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import secrets
import sys
from collections.abc import Callable, Iterator
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from typing import Any, Final

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import LISTEN_HOST
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import LOOPBACK_NAME, ModelGateTls

NODE: Final = "desktop-signin-fixture"
MODEL_LIST: Final = "/v1/models"
# Linux runners have no display; macOS and Windows have their own window system.
DISPLAY: Final = ("xvfb-run", "-a") if sys.platform.startswith("linux") else ()
WINDOWS: Final = "win32"
ELECTRON: Final = Path(__file__).resolve().parents[1] / "desktop" / "electron"


class FixtureModel(BaseHTTPRequestHandler):
    """Answer the launcher's model probe without loading a model."""

    def do_GET(self) -> None:
        """Serve the model list."""
        if self.path != MODEL_LIST:
            self.send_error(404)
            return
        body = json.dumps({"data": [{"id": "stub-model", "max_model_len": 32768}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *args: object) -> None:
        """Keep fixture HTTP traffic out of release logs."""


@contextmanager
def serving(server: HTTPServer) -> Iterator[HTTPServer]:
    """Serve on a background thread for the lifetime of the fixture."""
    with server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def spec_results(suites: list[dict[str, Any]]) -> Iterator[dict[str, Any]]:
    """Yield the test runs in a Playwright JSON report."""
    for suite in suites:
        for spec in suite.get("specs", []):
            yield from spec["tests"]
        yield from spec_results(suite.get("suites", []))


async def run_spec(
    env: dict[str, str],
    password: str,
    spec: str = "gate-signin.e2e.ts",
    *more: str,
    hide: Callable[[str, str], str] | None = None,
) -> bool:
    """Require the one test of `spec` to execute and report an actual pass.

    `hide` takes the secrets out of a named output; without it the password alone is taken out.
    """
    clean = hide or (lambda _artifact, text: text.replace(password, "[redacted]"))
    run = await asyncio.create_subprocess_exec(
        *DISPLAY,
        "node",
        "node_modules/@playwright/test/cli.js",
        "test",
        "-c",
        "e2e/playwright.config.ts",
        spec,
        "--forbid-only",
        "--reporter=json",
        *more,
        cwd=ELECTRON,
        env=env,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        stdout, stderr = await run.communicate()
    finally:
        if run.returncode is None:
            run.kill()
            await run.wait()
    said = clean("Playwright report", stdout.decode(errors="replace"))
    errors_said = clean("Playwright output", stderr.decode(errors="replace"))
    try:
        report = json.loads(said)
        tests = list(spec_results(report["suites"]))
    except (ValueError, KeyError, TypeError):
        sys.stderr.write("Packaged sign-in produced no readable Playwright report.\n")
        sys.stderr.write(errors_said)
        return False
    statuses = [
        (test["expectedStatus"], [result["status"] for result in test["results"]]) for test in tests
    ]
    if run.returncode != 0 or statuses != [("passed", ["passed"])]:
        sys.stderr.write(
            f"Packaged sign-in gate failed (Playwright exit {run.returncode}, runs: {statuses}).\n"
        )
        errors = [
            error.get("message", "")
            for test in tests
            for result in test["results"]
            for error in result.get("errors", [])
        ]
        sys.stderr.write("\n".join(errors) + "\n")
        return False
    sys.stdout.write("Packaged sign-in: 1 passed.\n")
    return True


async def check(app: Path, version: str, root: Path) -> bool:
    """Start the real gate and accounts service with a fresh store and credentials."""
    creds = root / "creds"
    creds.mkdir(mode=0o700)
    user = "fixture-user"
    password = "Ee7-" + secrets.token_urlsafe(24)
    (creds / "user").write_text(user, encoding="utf-8")
    (creds / "pass").write_text(password, encoding="utf-8")
    (root / "node.json").write_text(
        json.dumps({"node_id": NODE, "name": NODE, "accounts": True}), encoding="utf-8"
    )
    store = AccountsStore(root / "accounts.db", NODE, audit_sink=lambda _line: None)
    # A primary without a certificate shows no identity to confirm, so nobody can sign in there.
    tls = ModelGateTls.ensure(root / "tls", [LOOPBACK_NAME])
    signer = AccountsJwt(root / "signing-key.pem", AccountsService.issuer(NODE), NODE, NODE)
    with closing(store.db):
        store.create_user("fixture-owner", "Ee7-" + secrets.token_urlsafe(24))
        store.create_user(user, password)
        with (
            serving(AccountsService.server(AccountsOauth(store, signer), port=0)) as accounts,
            serving(HTTPServer((LISTEN_HOST, 0), FixtureModel)) as model,
        ):
            gate = ModelGateService(
                (LISTEN_HOST, 0),
                (LISTEN_HOST, model.server_port),
                str(root),
                accounts=(LISTEN_HOST, accounts.server_port),
                tls_dir=str(tls),
                app_server_socket=str(root / "unused-app-server.sock"),
            )
            port = await gate.start()
            assert gate.server is not None
            try:
                env = {
                    **os.environ,
                    "DREAMFERENCE_VLLM_HOST": f"https://{LOOPBACK_NAME}:{port}",
                    "RAGON_GATE_E7_DIR": str(creds),
                    "RAGON_GATE_NODE": NODE,
                    "RAGON_GATE_VERSION": version,
                    "RAGON_GATE_APP": str(app),
                }
                return await run_spec(env, password)
            finally:
                # No wait for the connections: on Windows one that the app reset can stay counted for
                # good, and `async with` on the server then never ends.
                gate.server.close()


def main() -> int:
    """Validate the package path and run the gate with temporary state."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--version", required=True)
    args = parser.parse_args()
    if not args.app.is_file() or not os.access(args.app, os.X_OK):
        parser.error("--app must name an executable packaged app")
    # Windows refuses to delete a file a program still holds; that is no verdict on the sign-in.
    with TemporaryDirectory(
        prefix="ragon-desktop-signin-", ignore_cleanup_errors=sys.platform == WINDOWS
    ) as root:
        return (
            0
            if asyncio.run(
                check(
                    args.app.resolve(),
                    os.environ.get("RAGON_DISPLAY_VERSION") or args.version,
                    Path(root),
                )
            )
            else 1
        )


if __name__ == "__main__":
    raise SystemExit(main())
