"""The packaged sign-in check ends after its spec, whatever the gate's connections do."""

import asyncio
import ssl
from pathlib import Path

import pytest

from scripts import desktop_signin_release_check as signin


@pytest.mark.parametrize("passed", [True, False])
def test_a_connection_that_never_closes_does_not_hold_the_check(tmp_path, monkeypatch, passed):
    """A connection reset by the app can stay counted on Windows (tracker #1963)."""

    async def never(_server):
        await asyncio.Event().wait()

    async def spec(env, _password):
        host, port = env["DREAMFERENCE_VLLM_HOST"].removeprefix("https://").split(":")
        _, writer = await asyncio.open_connection(host, int(port))
        writer.close()
        return passed

    monkeypatch.setattr(asyncio.Server, "wait_closed", never)
    monkeypatch.setattr(signin, "run_spec", spec)
    check = signin.check(Path("app"), "0.0.0", tmp_path)
    assert asyncio.run(asyncio.wait_for(check, 30)) is passed


def test_the_fixture_shows_the_identity_the_app_confirms(tmp_path, monkeypatch):
    """Its address answers under a certificate for `localhost`, and hands out the CA behind it."""
    seen = {}

    async def spec(env, _password):
        scheme, _, address = env["DREAMFERENCE_VLLM_HOST"].partition("://")
        host, port = address.split(":")
        trusted = ssl.create_default_context(cafile=str(tmp_path / "tls" / "ca.pem"))
        reader, writer = await asyncio.open_connection(host, int(port), ssl=trusted)
        writer.write(
            b"GET /ragon/v1/ca.pem HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        seen["scheme"], seen["answer"] = scheme, await reader.read()
        writer.close()
        return True

    monkeypatch.setattr(signin, "run_spec", spec)
    assert asyncio.run(asyncio.wait_for(signin.check(Path("app"), "0.0.0", tmp_path), 30))
    assert seen["scheme"] == "https"
    assert (tmp_path / "tls" / "ca.pem").read_bytes().strip() in seen["answer"]
