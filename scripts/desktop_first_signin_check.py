#!/usr/bin/env python3
"""Prove a first sign-in from an empty home with the packaged desktop app, one row at a time.

Rows (specs/DREAMFERENCE_AUTH.md section 18.1, tracker #6889):

    python scripts/desktop_first_signin_check.py desktop-password-linux --app APP

The app is told of no primary. It finds two on the network, both announced here, and the person picks.

The model gate, the accounts service and, for the company rows, `ragon web` from the packaged app are
the shipped ones, on loopback with a fresh store. Only the model and the company's identity provider
(HTTPS on loopback) are stand-ins. The window is driven by desktop/electron/e2e/gate-first-signin.e2e.ts.
A company row reads the address the app hands to the system browser on Linux. Mac and Windows let no test
read it: there the fixture sees the system browser itself connect to the primary.
A secret in any log fails the row, which names the log and the kind of secret only.
"""

from __future__ import annotations

import argparse
import asyncio
import io
import json
import os
import secrets
import socket
import ssl
import subprocess
import sys
import time
import traceback
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Iterator
from contextlib import closing, contextmanager, redirect_stderr, redirect_stdout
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
from scripts import desktop_first_signin_network as network
from scripts.desktop_first_signin_secrets import COMPANY_KINDS, Secrets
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
OTHER_NODE: Final = "desktop-signin-decoy"
WEB_START_S: Final = 30
# A row takes about a minute; another run's rows may be before this one.
TURN_S: Final = 300
# What would tell the app of a primary, or make it another program than the packaged one.
TELLING: Final = ("DREAMFERENCE_", "CODEX_", "OPENAI_", "RAGON_")
HARNESS: Final = ("RAGON_GATE_", "RAGON_E2E_APP_ARGS")
# Keeps the fixture's authority out of the Root store of this Windows account. A launcher from before
# #4699 does not know it: run none on a computer that is to stay as it is.
ROOT_STORE_GUARD: Final = "RAGON_TEST_CASE_FILE"
# Where `ragon web` finds its home's certificate.
TLS_FOLDER: Final = Path(".local/share/dreamference/tls")


class Provider:
    """The company's identity provider on loopback, for one subject that is always signed in there."""

    def __init__(self, root: Path, seen: Secrets) -> None:
        """Makes its certificate and its server; `serving` starts it. `seen` learns what it issues."""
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
                back = provider.authorize(url)
                seen.learn(back)
                answer = urllib.parse.urlencode(back)
                self.send_response(302)
                self.send_header("Location", f"{asked['redirect_uri']}?{answer}")
                self.end_headers()

            def do_POST(self) -> None:
                """The token endpoint."""
                body = self.rfile.read(int(self.headers["Content-Length"]))
                self.reply(*provider("POST", self.path, dict(self.headers), body, "", 0.0))

            def reply(self, status: int, body: bytes) -> None:
                """A JSON answer."""
                seen.learn(json.loads(body))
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


def set_up_company(oauth: AccountsOauth, provider: Provider, web_origin: str) -> None:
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
        web_origin=web_origin,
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


def wait_for_web(server: subprocess.Popen[bytes], ca: Path) -> None:
    """Return once the primary's page answers with the primary's own certificate."""
    web = f"https://{LOOPBACK_NAME}:{WEB_PORT_ON_PRIMARY}"
    context = ssl.create_default_context(cafile=ca)
    deadline = time.monotonic() + WEB_START_S
    while server.poll() is None and time.monotonic() < deadline:
        try:
            urllib.request.urlopen(f"{web}/device", timeout=2, context=context).close()
        except OSError:
            time.sleep(0.2)
        else:
            return
    raise RuntimeError("the primary's web page did not start")


@contextmanager
def web_server(ragon: Path, home: Path, accounts_port: int, log: Path) -> Iterator[None]:
    """`ragon web` of the packaged app, in front of the accounts service."""
    # Another service on the port must never pass for the fixture.
    with socket.create_server((network.ANY, WEB_PORT_ON_PRIMARY)):
        pass
    ports = ["--port", str(WEB_PORT_ON_PRIMARY), "--accounts-port", str(accounts_port)]
    (home / ".ragon").mkdir()
    # What `ragon-admin node enable` writes: only such a node shows its page under its own name.
    advertise = home / ".config" / "dreamference" / "node-advertise.json"
    advertise.parent.mkdir(parents=True)
    advertise.write_text(json.dumps({"advertise": True, "web": True}), encoding="utf-8")
    env = {**app_env(), **dict.fromkeys(("HOME", "USERPROFILE"), str(home))}
    env["CODEX_HOME"] = str(home / ".ragon")
    # `--lan`: the page answers to the primary's own name, as the accounts service gives it out.
    command = [str(ragon), "web", "serve", "--lan", *ports]
    with (
        log.open("wb") as out,
        subprocess.Popen(command, env=env, stdout=out, stderr=subprocess.STDOUT) as web,
    ):
        try:
            wait_for_web(web, home / TLS_FOLDER / "ca.pem")
            yield
        finally:
            web.terminate()


def app_env() -> dict[str, str]:
    """This environment without anything that names a primary or another program to the app."""
    return {
        key: value
        for key, value in os.environ.items()
        if not key.upper().startswith(TELLING) or key.startswith(HARNESS)
    }


def guard(root: Path) -> dict[str, str]:
    """What keeps the confirmed authority out of this Windows account's Root store.

    That store is the account's own wherever the home points. The app asks, pins and trusts as always.
    """
    return {ROOT_STORE_GUARD: str(root / "first-sign-in")} if WINDOWS == sys.platform else {}


def bundled_ragon(app: Path) -> Path:
    """The launcher inside the packaged app."""
    if SYSTEMS["darwin"] == SYSTEM:
        return app.parents[1] / "Resources" / "ragon"
    return app.parent / "resources" / ("ragon.exe" if sys.platform == WINDOWS else "ragon")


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


async def run_row(env: dict[str, str], root: Path, secret: str, seen: Secrets) -> bool:
    """Run the spec, and keep what it leaves on disk in the scratch folder."""
    left = root / "playwright"
    passed = await run_spec(env, secret, SPEC, f"--output={left}", hide=seen.clean)
    seen.scan("Playwright files", left)
    return passed


async def run_company(
    oauth: AccountsOauth,
    app: Path,
    root: Path,
    accounts_port: int,
    env: dict[str, str],
    seen: Secrets,
) -> bool:
    """The company row: its provider, the primary's web page and the browser the app opens."""
    provider = Provider(root / "provider", seen)
    seen.add("provider secret", provider.secret)
    with serving(provider.server):
        set_up_company(oauth, provider, oauth.web_root)
        env["RAGON_GATE_USER_ID"] = oauth.store.user_by_name(USER)["user_id"]
        if SYSTEM == LINUX:
            env.update(opener(root / "bin"))
        log = root / "web.log"
        try:
            with web_server(bundled_ragon(app), root / HOME, accounts_port, log):
                return await run_row(env, root, provider.secret, seen)
        finally:
            if log.exists():
                said = log.read_text(encoding="utf-8", errors="replace")
                sys.stderr.write(seen.clean("web server log", said))


async def check(method: str, app: Path, root: Path, seen: Secrets) -> bool:
    """Start a fresh primary, announce it beside another and run the one spec of `method`."""
    creds, home = root / "creds", root / HOME
    home.mkdir()
    password = "Ee7-" + secrets.token_urlsafe(24)
    seen.add("password", password)
    (creds / "user").write_text(USER, encoding="utf-8")
    (creds / "pass").write_text(password, encoding="utf-8")
    name = network.machine_name()
    other = f"decoy-{secrets.token_hex(3)}"
    host = f"{name}.local"
    tls = ModelGateTls.ensure(home / TLS_FOLDER, [host, name, LOOPBACK_NAME])
    browsers = root / "browsers"
    front = network.Front(host, browsers)
    port = await front.start()
    assert front.server is not None
    issuer = f"https://{host}:{port}"
    node = {"node_id": NODE, "name": name, "accounts": True, "issuer": issuer}
    (root / NODE_FILE).write_text(json.dumps(node), encoding="utf-8")
    store = AccountsStore(root / "accounts.db", NODE, audit_sink=lambda _line: None)
    oauth = AccountsOauth(store, AccountsJwt(root / "signing-key.pem", issuer, NODE, name))
    oauth.handle = seen.watch(oauth.handle)  # type: ignore[method-assign]
    address = network.machine_address()
    adverts = [
        network.advert(name, NODE, address, port),
        # Nothing answers there: a person who picks it gets no further.
        network.advert(other, OTHER_NODE, address, 9),
    ]
    with (
        closing(store.db),
        serving(AccountsService.server(oauth, port=0)) as accounts,
        serving(HTTPServer((LISTEN_HOST, 0), FixtureModel)) as model,
        network.announced(address, adverts),
    ):
        store.create_user("fixture-owner", "Ee7-" + secrets.token_urlsafe(24))
        gate = ModelGateService(
            (LISTEN_HOST, 0),
            (LISTEN_HOST, model.server_port),
            str(root),
            accounts=(LISTEN_HOST, accounts.server_port),
            tls_dir=str(tls),
            app_server_socket=str(root / "unused-app-server.sock"),
        )
        front.gate_port = await gate.start()
        assert gate.server is not None
        env = {
            **app_env(),
            **guard(root),
            "RAGON_GATE_FIRST_SIGNIN": method,
            "RAGON_GATE_E7_DIR": str(creds),
            "RAGON_GATE_PRIMARY": issuer,
            "RAGON_GATE_NODE": name,
            "RAGON_GATE_OTHER_NODE": other,
            "RAGON_GATE_NODE_ID": NODE,
            "RAGON_GATE_CA": str(tls / "ca.pem"),
            "RAGON_GATE_BROWSERS": str(browsers),
            "RAGON_GATE_SECRETS": str(seen.file),
            "RAGON_GATE_APP": str(app),
        }
        try:
            if method == COMPANY:
                return await run_company(oauth, app, root, accounts.server_port, env, seen)
            store.create_user(USER, password)
            env["RAGON_GATE_USER_ID"] = store.user_by_name(USER)["user_id"]
            return await run_row(env, root, password, seen)
        finally:
            # No wait for the connections, as in the E7 check.
            front.server.close()
            gate.server.close()


def run(method: str, app: Path, root: Path) -> bool:
    """One row, with everything the fixture says searched for the run's secrets before it is shown."""
    (root / "creds").mkdir(mode=0o700)
    seen = Secrets(root / "creds" / "secrets")
    said = io.StringIO()
    passed = False
    with redirect_stdout(said), redirect_stderr(said):
        try:
            with network.one_row_at_a_time(WEB_PORT_ON_PRIMARY, TURN_S):
                passed = asyncio.run(check(method, app, root, seen))
        except Exception:  # noqa: BLE001  # shown below without the secrets; the row fails
            traceback.print_exc()
    sys.stderr.write(seen.clean("fixture output", said.getvalue()))
    for artifact, kind in sorted(seen.found):
        sys.stderr.write(f"The {artifact} holds a secret: {kind}.\n")
    unlearned = COMPANY_KINDS - set(seen.known().values()) if method == COMPANY and passed else ()
    for kind in sorted(unlearned):
        sys.stderr.write(f"The run was not searched for one kind of secret: {kind}.\n")
    return passed and not seen.found and not unlearned


def main() -> int:
    """Run the named row on the system it names."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("row", choices=ROWS)
    parser.add_argument("--app", type=Path, required=True)
    args = parser.parse_args()
    _, method, system = args.row.split("-")
    if system != SYSTEM:
        parser.error(f"{args.row} runs on {system} only")
    if not args.app.is_file() or not os.access(args.app, os.X_OK):
        parser.error("--app must name an executable packaged app")
    with TemporaryDirectory(
        prefix="ragon-first-signin-", ignore_cleanup_errors=sys.platform == WINDOWS
    ) as root:
        passed = run(method, args.app.resolve(), Path(root).resolve())
    sys.stdout.write(f"{args.row}: {'passed' if passed else 'failed'}\n")
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
