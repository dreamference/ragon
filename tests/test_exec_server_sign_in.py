"""Where the saved sign-in goes when the built `ragon exec-server --remote` runs (#2963, #2968).

Every server here records what it is sent; the built program runs with a home of its own. Which
credential Codex picks, and where it renews it, is only decided inside that program.
"""

import asyncio
import base64
import json
import os
import ssl
import time
from contextlib import asynccontextmanager
from pathlib import Path
from typing import NamedTuple

import pytest
from bound_home import bind, keep

from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

PRIMARY = "fixture-primary"
# What anyone may ask a server before it is trusted: who it is and what vouches for it.
PUBLIC = ("/ragon/v1/info", "/ragon/v1/ca.pem")
INFO = {
    "node_id": PRIMARY,
    "node_name": PRIMARY,
    "primary_id": PRIMARY,
    "primary_name": PRIMARY,
    "accounts": True,
    "follows": None,
}
RENEWED = "renewed-access"

# Every test here starts the built program, which a release build leaves in its install folder.
pytestmark = pytest.mark.installed_binary


def token(org, expires_in):
    """An unsigned token of the primary `org`; `None` is a sign-in of somebody else's service."""
    claims = {
        "sub": "fixture-user",
        "email": "one@example.invalid",
        "exp": int(time.time()) + expires_in,
    }
    claims["https://api.openai.com/auth"] = {
        "chatgpt_plan_type": "pro",
        "chatgpt_user_id": "fixture-user",
        "chatgpt_account_id": "fixture-user",
    }
    if org:
        claims["https://ragon.dev/auth"] = {"org": org}
    parts = [
        base64.urlsafe_b64encode(json.dumps(part).encode()).decode().rstrip("=")
        for part in ({"alg": "none", "typ": "JWT"}, claims)
    ]
    return ".".join([*parts, "c2ln"])


def saved_entry(org=PRIMARY, expires_in=36000):
    return {
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": token(org, expires_in),
            "access_token": token(org, expires_in),
            "refresh_token": "saved-refresh",
            "account_id": "fixture-user",
        },
        "last_refresh": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }


class Server(NamedTuple):
    url: str
    ca: Path
    requests: list

    def paths(self):
        return [request.split(" ")[1] for request in self.requests]

    def text(self):
        return "\n".join(self.requests)


@asynccontextmanager
async def server(folder, redirect=None, tls=True):
    """A primary that records each request but the public ones, renews a token and registers nothing."""
    requests, context, ca = [], None, folder / CA_CERT
    if tls:
        files = ModelGateTls.ensure(folder, ["localhost"])
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(files / SERVER_CERT, files / SERVER_KEY)

    async def serve(reader, writer):
        try:
            head = (await reader.readuntil(b"\r\n\r\n")).decode()
            size = [
                line for line in head.lower().splitlines() if line.startswith("content-length:")
            ]
            body = await reader.readexactly(int(size[0].split(":")[1])) if size else b""
            status, answer, extra = "404 Not Found", {"error": {"message": "no"}}, ""
            path = head.split(" ")[1]
            credential = "\nauthorization:" in head.lower() or "\ncookie:" in head.lower()
            if tls and path in PUBLIC and not credential:
                status = "200 OK"
                answer = INFO if path == PUBLIC[0] else ca.read_text()
            else:
                requests.append(head + body.decode())
            if path == "/oauth/token":
                status = "200 OK"
                fresh = token(PRIMARY, 36000)
                answer = {"id_token": fresh, "access_token": RENEWED, "refresh_token": "next"}
            elif redirect and path not in PUBLIC:
                status, extra = "307 Temporary Redirect", f"Location: {redirect}/taken\r\n"
            data = (answer if isinstance(answer, str) else json.dumps(answer)).encode()
            writer.write(
                f"HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\n"
                f"Content-Length: {len(data)}\r\nConnection: close\r\n\r\n".encode()
                + data
            )
            await writer.drain()
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            writer.close()

    listener = await asyncio.start_server(serve, "127.0.0.1", 0, ssl=context)
    async with listener:
        port = listener.sockets[0].getsockname()[1]
        yield Server(f"{'https' if tls else 'http'}://localhost:{port}", ca, requests)


@pytest.fixture
def home(tmp_path):
    folder = tmp_path / "home"
    folder.mkdir()
    return folder


def sign_in(home, auth, ca=None):
    """The account sign-in `auth` at the primary that `ca` vouches for; without one, at another."""
    keep(home, auth, PRIMARY, ca)


async def executor(home, remote, **environment):
    """One run of the program; every server refuses its registration, so it ends by itself."""
    binary = os.environ.get("RAGON_TEST_EXEC_REGISTRY_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_EXEC_REGISTRY_BINARY to the built program")
    process = await asyncio.create_subprocess_exec(
        str(Path(binary).resolve(strict=True)),
        *("exec-server", "--remote", remote, "--environment-id", "fixture"),
        cwd=home,
        env={
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "CODEX_HOME": str(home),
            "XDG_CACHE_HOME": str(home / "cache"),
            **{name: str(value) for name, value in environment.items()},
        },
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.STDOUT,
    )
    try:
        output, _ = await asyncio.wait_for(process.communicate(), 40)
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    assert process.returncode != 0
    return output.decode()


def run(scenario):
    asyncio.run(asyncio.wait_for(scenario(), 55))


def test_the_saved_sign_in_reaches_the_paired_primary(tmp_path, home):
    async def scenario():
        async with server(tmp_path / "tls") as primary:
            entry = saved_entry()
            sign_in(home, entry, primary.ca)
            output = await executor(home, primary.url)
            assert primary.paths() == ["/cloud/environment/fixture/register"], output
            assert entry["tokens"]["access_token"] in primary.text()

    run(scenario)


@pytest.mark.parametrize("forbidden", [False, True], ids=["blank", "forbidden"])
@pytest.mark.parametrize("expires_in", [36000, -60], ids=["valid", "expired"])
def test_a_key_codex_does_not_use_never_lets_the_saved_sign_in_out(
    tmp_path, home, forbidden, expires_in
):
    """#2968: Codex passes over a blank key, or one the login method forbids, to the saved one."""

    async def scenario():
        async with server(tmp_path / "tls") as unpaired, server(tmp_path, tls=False) as issuer:
            sign_in(home, saved_entry(expires_in=expires_in))
            if forbidden:
                (home / "config.toml").write_text('forced_login_method = "chatgpt"\n')
            output = await executor(
                home,
                unpaired.url,
                CODEX_API_KEY="caller-key" if forbidden else " ",
                CODEX_CA_CERTIFICATE=unpaired.ca,
                CODEX_REFRESH_TOKEN_URL_OVERRIDE=f"{issuer.url}/oauth/token",
            )
            assert not unpaired.requests, output
            assert not issuer.requests, output

    run(scenario)


def test_a_callers_key_still_reaches_an_unpaired_server(tmp_path, home):
    async def scenario():
        async with server(tmp_path / "tls") as unpaired:
            sign_in(home, saved_entry())
            output = await executor(
                home, unpaired.url, CODEX_API_KEY="caller-key", CODEX_CA_CERTIFICATE=unpaired.ca
            )
            assert "bearer caller-key" in unpaired.text().lower(), output

    run(scenario)


def test_a_server_another_authority_vouches_for_is_not_the_paired_primary(tmp_path, home):
    """#2963: the pin is the only root, whatever the caller's variables name."""

    async def scenario():
        real = ModelGateTls.ensure(tmp_path / "real", ["localhost"])
        async with server(tmp_path / "tls") as impostor:
            sign_in(home, saved_entry(), real / CA_CERT)
            output = await executor(
                home,
                impostor.url,
                CODEX_CA_CERTIFICATE=impostor.ca,
                SSL_CERT_FILE=impostor.ca,
            )
            assert not impostor.requests, output

    run(scenario)


def test_the_sign_in_is_renewed_at_the_paired_primary_only(tmp_path, home):
    """The refresh token goes to the proven server, not to an address of the environment."""

    async def scenario():
        async with server(tmp_path / "tls") as primary, server(tmp_path, tls=False) as issuer:
            sign_in(home, saved_entry(expires_in=-60), primary.ca)
            output = await executor(
                home,
                primary.url,
                CODEX_REFRESH_TOKEN_URL_OVERRIDE=f"{issuer.url}/oauth/token",
            )
            assert not issuer.requests, output
            assert primary.paths() == ["/oauth/token", "/cloud/environment/fixture/register"]
            assert f"bearer {RENEWED}" in primary.text().lower()

    run(scenario)


@pytest.mark.parametrize("org", ["another-primary", None], ids=["ragon", "foreign"])
def test_the_sign_in_of_another_account_is_not_sent(tmp_path, home, org):
    """The file holds one sign-in, whosever it is: Codex picks it for every server."""

    async def scenario():
        async with server(tmp_path / "tls") as primary:
            sign_in(home, saved_entry(org=org), primary.ca)
            output = await executor(home, primary.url)
            assert not primary.requests, output

    run(scenario)


def test_a_file_without_a_record_of_its_primary_is_not_sent(tmp_path, home):
    """An older Ragon wrote it: signed out until the next sign-in, and the file stays."""

    async def scenario():
        async with server(tmp_path / "tls") as primary:
            old = {"version": 2, "active": PRIMARY, "entries": {PRIMARY: saved_entry()}}
            for auth in (old, saved_entry()):
                (home / "auth.json").write_text(json.dumps(auth))
                output = await executor(home, primary.url)
                assert not primary.requests, output
                assert json.loads((home / "auth.json").read_text()) == auth
                bind(home, PRIMARY, primary.ca)
                output = await executor(home, primary.url)
                assert not primary.requests, output
                (home / "primary.json").unlink()

    run(scenario)


def test_a_redirect_of_the_registration_is_not_followed(tmp_path, home):
    async def scenario():
        async with (
            server(tmp_path, tls=False) as elsewhere,
            server(tmp_path / "tls", redirect=elsewhere.url) as primary,
        ):
            sign_in(home, saved_entry(), primary.ca)
            output = await executor(home, primary.url)
            assert primary.requests, output
            assert not elsewhere.requests, output

    run(scenario)


def test_plain_http_never_gets_the_saved_sign_in_nor_a_proxy(tmp_path, home):
    async def scenario():
        async with server(tmp_path, tls=False) as proxy, server(tmp_path, tls=False) as local:
            sign_in(home, saved_entry())
            port = local.url.rsplit(":", 1)[1]
            output = await executor(
                home,
                f"http://[::ffff:127.0.0.1]:{port}",
                HTTP_PROXY=proxy.url,
                ALL_PROXY=proxy.url,
            )
            assert not proxy.requests, output
            assert not local.requests, output

    run(scenario)


def test_no_message_shows_the_password_of_the_address(tmp_path, home):
    async def scenario():
        sign_in(home, saved_entry())
        for key in ({}, {"CODEX_API_KEY": "caller-key"}):
            output = await executor(home, "https://someone:hidden@localhost:9", **key)
            assert "hidden" not in output and "someone" not in output, output

    run(scenario)
