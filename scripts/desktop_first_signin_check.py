#!/usr/bin/env python3
"""Prove a first sign-in from an empty home with the packaged desktop app, one row at a time.

Rows (specs/DREAMFERENCE_AUTH.md section 18.1, tracker #6889):

    python scripts/desktop_first_signin_check.py desktop-password-linux --app APP

The model gate, the accounts service and, for the company rows, `ragon web` from the packaged app are
the shipped ones, on loopback with a fresh store. Only the model and the company's identity provider
(HTTPS on loopback) are stand-ins. The window is driven by desktop/electron/e2e/gate-first-signin.e2e.ts.
A company row reads the address the app hands to the system browser, which only Linux lets a test do.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import secrets
import socket
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Iterator
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any, Final

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import enterprise_fake_provider as company

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_enterprise_flow import CALLBACK_PATH, START_PATH
from dreamference.accounts.accounts_enterprise_member_flow import FIRST_PATH
from dreamference.accounts.accounts_enterprise_store import MODE_OPTIONAL
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import WEB_PORT_ON_PRIMARY, AccountsOauth
from dreamference.accounts.accounts_service import LISTEN_HOST
from dreamference.vllm_server.model_gate_service import NODE_FILE, ModelGateService
from dreamference.vllm_server.model_gate_tls import LOOPBACK_NAME, ModelGateTls
from scripts.desktop_signin_release_check import NODE, WINDOWS, FixtureModel, run_spec, serving

SPEC: Final = "gate-first-signin.e2e.ts"
PASSWORD: Final = "password"
COMPANY: Final = "company"
LINUX: Final = "linux"
SYSTEMS: Final = {"linux": LINUX, "darwin": "mac", WINDOWS: "windows"}
SYSTEM: Final = SYSTEMS.get(sys.platform, "")
ROWS: Final = tuple(
    f"desktop-{method}-{system}" for method in (PASSWORD, COMPANY) for system in SYSTEMS.values()
)
USER: Final = "fixture-user"
HOME: Final = "home"  # the primary's, in the scratch folder; the app has its own
# The accounts service sends a person to the primary's `ragon web` at this port, whatever its name.
WEB_ORIGIN: Final = f"https://{LOOPBACK_NAME}:{WEB_PORT_ON_PRIMARY}"
WEB_START_S: Final = 30
# Where `ragon web` finds its home's certificate.
TLS_FOLDER: Final = Path(".local/share/dreamference/tls")


class Provider:
    """The company's identity provider on loopback, for one subject that is always signed in there."""

    def __init__(self, root: Path) -> None:
        """Makes its certificate and its server; `serving` starts it."""
        folder = ModelGateTls.ensure(root, [LOOPBACK_NAME])
        self.ca = (folder / "ca.pem").read_text(encoding="ascii")
        self.secret = secrets.token_urlsafe(24)
        provider = company.FakeProvider(time.time, self.secret)

        class Pages(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                """The authorization page sends the person back; everything else is an API answer."""
                url = company.ISSUER + self.path.removeprefix(
                    urllib.parse.urlsplit(company.ISSUER).path
                )
                if not self.path.split("?", 1)[0].endswith("/auth"):
                    self.reply(*provider("GET", url, dict(self.headers), None, "", 0.0))
                    return
                asked = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
                answer = urllib.parse.urlencode(provider.authorize(url))
                self.send_response(302)
                self.send_header("Location", f"{asked['redirect_uri']}?{answer}")
                self.end_headers()

            def do_POST(self) -> None:
                """The token endpoint."""
                body = self.rfile.read(int(self.headers["Content-Length"]))
                self.reply(*provider("POST", self.path, dict(self.headers), body, "", 0.0))

            def reply(self, status: int, body: bytes) -> None:
                """A JSON answer."""
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, _format: str, *args: object) -> None:
                """Codes and tokens stay out of the logs."""

        self.server = ThreadingHTTPServer((LISTEN_HOST, 0), Pages)
        context = ModelGateTls.server_context(folder)
        assert context is not None
        self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        # The stand-in names itself by this constant, in its documents and its tokens.
        company.ISSUER = f"https://{LOOPBACK_NAME}:{self.server.server_port}/realms/customer"

    def visit(self, url: str) -> dict[str, str]:
        """What a browser brings back from the authorization page."""

        class Stay(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *_: object) -> None:
                """Read the redirect, never follow it."""

        opener = urllib.request.build_opener(
            Stay,
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cadata=self.ca)),
        )
        try:
            opener.open(url, timeout=10)
        except urllib.error.HTTPError as sent:
            return dict(
                urllib.parse.parse_qsl(urllib.parse.urlsplit(sent.headers["Location"]).query)
            )
        raise RuntimeError("the provider sent nobody back")


def set_up_company(oauth: AccountsOauth, provider: Provider) -> None:
    """Switch company sign-in on as an admin does, and let the person make their account by it once."""
    state, flow = oauth.enterprise.state, oauth.enterprise

    def post(path: str, **fields: object) -> dict[str, Any]:
        headers = {"content-type": "application/json", "x-ragon-peer": LISTEN_HOST}
        status, _headers, answer = oauth.handle("POST", path, headers, json.dumps(fields).encode())
        if status != 200:  # noqa: PLR2004
            raise RuntimeError(f"{path} answered {status}: {answer.get('error')}")
        return answer

    def round_trip(**fields: object) -> tuple[str, dict[str, Any]]:
        started = post(START_PATH, **fields)
        back = provider.visit(started["authorization_url"])
        return started["handle"], post(CALLBACK_PATH, handle=started["handle"], **back)

    state.edit(
        issuer=company.ISSUER,
        client_id=company.CLIENT_ID,
        secret=provider.secret,
        ca=provider.ca,
        web_origin=WEB_ORIGIN,
    )
    state.edit(endpoints=flow.provider.discover(company.ISSUER, provider.ca), approved=True)
    staged = state.staged_or_active()
    assert staged is not None
    tested = round_trip(purpose="test", ticket=state.make_ticket(staged["revision"]))[1]
    if not tested.get("ok"):
        raise RuntimeError(f"the provider's test failed: {tested.get('reason')}")
    state.set_state("mode", MODE_OPTIONAL)
    handle, _answer = round_trip(purpose="signin")
    post(FIRST_PATH, handle=handle, username=USER)


def free_port() -> int:
    """A loopback port nothing listens on."""
    with socket.create_server((LISTEN_HOST, 0)) as probe:
        return int(probe.getsockname()[1])


def wait_for_web(web: subprocess.Popen[bytes], ca: Path) -> None:
    """Return once the primary's page answers with the primary's own certificate."""
    context = ssl.create_default_context(cafile=ca)
    deadline = time.monotonic() + WEB_START_S
    while web.poll() is None and time.monotonic() < deadline:
        try:
            urllib.request.urlopen(f"{WEB_ORIGIN}/device", timeout=2, context=context).close()
        except OSError:
            time.sleep(0.2)
        else:
            return
    raise RuntimeError("the primary's web page did not start")


@contextmanager
def web_server(ragon: Path, home: Path, accounts_port: int) -> Iterator[None]:
    """`ragon web` of the packaged app, in front of the accounts service."""
    # Another service on the port must never pass for the fixture.
    with socket.create_server((LISTEN_HOST, WEB_PORT_ON_PRIMARY)):
        pass
    ports = ["--port", str(WEB_PORT_ON_PRIMARY), "--accounts-port", str(accounts_port)]
    (home / ".ragon").mkdir()
    env = {**os.environ, "HOME": str(home), "CODEX_HOME": str(home / ".ragon")}
    with subprocess.Popen([str(ragon), "web", "serve", *ports], env=env, stdout=sys.stderr) as web:
        try:
            wait_for_web(web, home / TLS_FOLDER / "ca.pem")
            yield
        finally:
            web.terminate()


def opener(folder: Path) -> dict[str, str]:
    """A system browser that only writes down the address it was given (Electron runs `xdg-open`)."""
    folder.mkdir()
    opened = folder / "opened"
    opened.touch()
    command = folder / "xdg-open"
    command.write_text('#!/bin/sh\nprintf "%s\\n" "$1" >> "$RAGON_GATE_OPENED"\n', encoding="ascii")
    command.chmod(0o700)
    path = os.pathsep.join((str(folder), os.environ["PATH"]))
    return {"PATH": path, "RAGON_GATE_OPENED": str(opened)}


async def run_company(
    oauth: AccountsOauth, app: Path, root: Path, accounts_port: int, env: dict[str, str]
) -> bool:
    """The company row: its provider, the primary's web page and a browser that can be read."""
    provider = Provider(root / "provider")
    with serving(provider.server):
        set_up_company(oauth, provider)
        env["RAGON_GATE_USER_ID"] = oauth.store.user_by_name(USER)["user_id"]
        env.update(opener(root / "bin"))
        with web_server(app.parent / "resources" / "ragon", root / HOME, accounts_port):
            return await run_spec(env, provider.secret, SPEC)


async def check(method: str, app: Path, root: Path) -> bool:
    """Start a fresh primary and run the one spec of `method` against it."""
    creds, home = root / "creds", root / HOME
    creds.mkdir(mode=0o700)
    home.mkdir()
    password = "Ee7-" + secrets.token_urlsafe(24)
    (creds / "user").write_text(USER, encoding="utf-8")
    (creds / "pass").write_text(password, encoding="utf-8")
    tls = ModelGateTls.ensure(home / TLS_FOLDER, [LOOPBACK_NAME])
    gate_port = free_port()
    issuer = f"https://{LOOPBACK_NAME}:{gate_port}"
    node = {"node_id": NODE, "name": NODE, "accounts": True, "issuer": issuer}
    (root / NODE_FILE).write_text(json.dumps(node), encoding="utf-8")
    store = AccountsStore(root / "accounts.db", NODE, audit_sink=lambda _line: None)
    oauth = AccountsOauth(store, AccountsJwt(root / "signing-key.pem", issuer, NODE, NODE))
    with (
        closing(store.db),
        serving(AccountsService.server(oauth, port=0)) as accounts,
        serving(HTTPServer((LISTEN_HOST, 0), FixtureModel)) as model,
    ):
        store.create_user("fixture-owner", "Ee7-" + secrets.token_urlsafe(24))
        gate = ModelGateService(
            (LISTEN_HOST, gate_port),
            (LISTEN_HOST, model.server_port),
            str(root),
            accounts=(LISTEN_HOST, accounts.server_port),
            tls_dir=str(tls),
            app_server_socket=str(root / "unused-app-server.sock"),
        )
        await gate.start()
        assert gate.server is not None
        env = {
            **os.environ,
            "DREAMFERENCE_VLLM_HOST": issuer,
            "RAGON_GATE_FIRST_SIGNIN": method,
            "RAGON_GATE_E7_DIR": str(creds),
            "RAGON_GATE_NODE_ID": NODE,
            "RAGON_GATE_CA": str(tls / "ca.pem"),
            "RAGON_GATE_APP": str(app),
        }
        try:
            if method == COMPANY:
                return await run_company(oauth, app, root, accounts.server_port, env)
            store.create_user(USER, password)
            env["RAGON_GATE_USER_ID"] = store.user_by_name(USER)["user_id"]
            return await run_spec(env, password, SPEC)
        finally:
            # No wait for the connections, as in the E7 check.
            gate.server.close()


def main() -> int:
    """Run the named row on the system it names."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("row", choices=ROWS)
    parser.add_argument("--app", type=Path, required=True)
    args = parser.parse_args()
    _, method, system = args.row.split("-")
    if system != SYSTEM:
        parser.error(f"{args.row} runs on {system} only")
    if method == COMPANY and system != LINUX:
        parser.error(
            f"{args.row}: what the app opens in the system browser can be read on Linux only"
        )
    if not args.app.is_file() or not os.access(args.app, os.X_OK):
        parser.error("--app must name an executable packaged app")
    with TemporaryDirectory(
        prefix="ragon-first-signin-", ignore_cleanup_errors=sys.platform == WINDOWS
    ) as root:
        passed = asyncio.run(check(method, args.app.resolve(), Path(root).resolve()))
    sys.stdout.write(f"{args.row}: {'passed' if passed else 'failed'}\n")
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
