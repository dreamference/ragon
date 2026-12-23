"""A signing-key rollover seen from a gate behind a secondary, over real HTTP at every hop.

The gate's own `fetch` runs against a real secondary accounts server, whose only link to the
primary is a real HTTP call to the primary's real accounts server: the key document comes from
the shipped `/.well-known/jwks.json` route, the relay and the gate's `?kid=` re-read included
(fake-tests audit row 92).
"""

import asyncio
import http.client
import json
import threading

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_secondary import JWKS_UNKNOWN_KID_S, AccountsSecondary
from dreamference.vllm_server import model_gate_auth
from dreamference.vllm_server.model_gate_auth import ModelGateAuth

USER = {"user_id": "u1", "username": "t-alice", "role": "admin"}


class Clock:
    now = 1_000.0

    def __call__(self):
        return self.now


def serve(oauth):
    server = AccountsService.server(oauth, port=0)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


@pytest.fixture
def nodes(tmp_path, monkeypatch):
    primary = AccountsService.build(
        AccountsStore(tmp_path / "p" / "accounts.db", primary_name="box", audit_sink=[].append)
    )
    primary_server = serve(primary)
    primary_port = primary_server.server_address[1]

    def over_http(method, path, headers, body):
        connection = http.client.HTTPConnection("127.0.0.1", primary_port, timeout=10)
        connection.request(method, path, body or None, headers)
        answer = connection.getresponse()
        data = answer.read()
        connection.close()
        return answer.status, json.loads(data) if data else None

    clock = Clock()
    secondary = AccountsSecondary("https://p:8000", transport=over_http, clock=clock)
    secondary_server = serve(secondary)
    gate_clock = [100.0]
    monkeypatch.setattr(model_gate_auth.time, "monotonic", lambda: gate_clock[0])
    gate = ModelGateAuth(None, ("127.0.0.1", secondary_server.server_address[1]))
    yield primary, gate, clock, gate_clock
    for server in (secondary_server, primary_server):
        server.shutdown()
        server.server_close()


def test_a_gate_behind_a_secondary_gets_the_new_key_after_a_rollover(nodes):
    primary, gate, clock, gate_clock = nodes
    signer = primary.signer
    old = signer.sign(signer.claims(USER, "c", 1, "m", now=1_800_000_000.0))
    document, _issuer = asyncio.run(gate.keys(old))
    assert [key["kid"] for key in document["keys"]] == [signer.kid]
    first = signer.kid
    signer.keyset.rotate_and_retire_now()
    assert signer.kid != first
    fresh = signer.sign(signer.claims(USER, "c", 1, "m", now=1_800_000_000.0))
    clock.now += JWKS_UNKNOWN_KID_S  # the secondary may re-read an unknown key id
    gate_clock[0] += 1  # still inside the gate's own 60 s cache: the unknown kid forces the read
    document, _issuer = asyncio.run(gate.keys(fresh))
    assert signer.kid in {key["kid"] for key in document["keys"]}
