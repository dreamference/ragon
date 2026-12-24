"""The packaged sign-in check ends after its spec, whatever the gate's connections do."""

import asyncio
from pathlib import Path

import pytest

from scripts import desktop_signin_release_check as signin


@pytest.mark.parametrize("passed", [True, False])
def test_a_connection_that_never_closes_does_not_hold_the_check(tmp_path, monkeypatch, passed):
    """A connection reset by the app can stay counted on Windows (tracker #1963)."""

    async def never(_server):
        await asyncio.Event().wait()

    async def spec(env, _password):
        host, port = env["DREAMFERENCE_VLLM_HOST"].removeprefix("http://").split(":")
        _, writer = await asyncio.open_connection(host, int(port))
        writer.close()
        return passed

    monkeypatch.setattr(asyncio.Server, "wait_closed", never)
    monkeypatch.setattr(signin, "run_spec", spec)
    check = signin.check(Path("app"), "0.0.0", tmp_path)
    assert asyncio.run(asyncio.wait_for(check, 30)) is passed
