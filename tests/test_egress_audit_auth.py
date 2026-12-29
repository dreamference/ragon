"""The egress audit's sign-in trace (AUTH §16): the primary's gate is admitted only on a pinned chain."""

import json
import ssl
import subprocess
from unittest.mock import patch

import pytest
from bound_home import sign_in

from dreamference.audit import EgressAudit
from dreamference.audit.auth_trace import AuthTrace
from dreamference.audit.egress_trace import EgressTrace
from dreamference.audit.egress_verdict import FAIL, PASS

NODE = "https://node.local:8000"
PRIMARY_INFO = {"issuer": "https://primary.local:8000"}
LAN = "192.0.2.7:8000"


def _trace(*targets):
    return EgressTrace(destinations=dict.fromkeys(targets, 1), processes={"ragon": 1})


def test_the_primary_gate_is_named_only_when_it_is_not_the_nodes_own():
    assert AuthTrace.primary_gate(PRIMARY_INFO, NODE) == ("primary.local", 8000)
    assert AuthTrace.primary_gate({"issuer": NODE}, NODE) is None
    assert AuthTrace.primary_gate({"issuer": None}, NODE) is None
    assert AuthTrace.primary_gate({}, NODE) is None
    # An issuer that names no host cannot be admitted either.
    assert AuthTrace.primary_gate({"issuer": "https://"}, NODE) is None


def test_the_primary_is_admitted_only_when_its_certificate_chains_to_the_pinned_ca():
    addrinfo = [(0, 0, 0, "", ("192.0.2.7", 8000))]
    with patch("socket.getaddrinfo", return_value=addrinfo):
        with patch.object(AuthTrace, "chains_to_ca", return_value=True):
            assert AuthTrace.admitted(PRIMARY_INFO, NODE, b"ca") == (
                frozenset({LAN}),
                ("primary.local",),
            )
        with patch.object(AuthTrace, "chains_to_ca", return_value=False):
            assert AuthTrace.admitted(PRIMARY_INFO, NODE, b"ca") == (frozenset(), ())
        assert AuthTrace.admitted(PRIMARY_INFO, NODE, None) == (frozenset(), ())


def test_a_handshake_that_fails_is_not_a_chain():
    with patch("socket.create_connection", side_effect=ssl.SSLError("untrusted")):
        assert AuthTrace.chains_to_ca("primary.local", 8000, b"ca") is False


def test_the_judge_passes_the_admitted_address_and_fails_any_other():
    allowed = {8000: "model server"}
    ok = EgressAudit.judge(
        _trace("127.0.0.1:8000", LAN), allowed, True, remote_allowed=frozenset({LAN})
    )
    assert ok.status == PASS
    other = EgressAudit.judge(
        _trace("127.0.0.1:8000", "192.0.2.9:8000"), allowed, True, remote_allowed=frozenset({LAN})
    )
    assert other.status == FAIL
    assert EgressAudit.judge(_trace(LAN), allowed, True).status == FAIL


def test_the_trace_runs_login_status_refresh_and_logout_with_the_revoke_last(tmp_path):
    ran = []

    def fake_run(command, **kwargs):
        # A run with a key of its own never opens the stored sign-in, so nothing would be refreshed.
        assert "RAGON_API_KEY" not in kwargs["env"]
        ran.append(command[command.index("ragon") + 1 :] if "ragon" in command else command[12:])
        return subprocess.CompletedProcess(command, 0, "", "")

    home = tmp_path / "home"
    sign_in(home, "x", "node-one")
    with patch("subprocess.run", fake_run):
        _, codes = AuthTrace.trace(
            "ragon", {"CODEX_HOME": str(home), "RAGON_API_KEY": "k"}, str(tmp_path)
        )
    assert list(codes) == ["login", "status", "refresh", "logout"]
    assert ran[-1][-1] == "logout"
    assert ran[0][0] == "login" and "--create" in ran[0]
    # The refresh step made the stored access token stale.
    stale = json.loads((home / "auth.json").read_text(encoding="utf-8"))["tokens"]["access_token"]
    assert stale.endswith(".") and stale != "x"


@pytest.mark.parametrize("fault", ["no-record", "another-primary", "older-layout"])
def test_the_refresh_step_leaves_a_home_that_is_signed_in_nowhere_as_it_is(tmp_path, fault):
    sign_in(tmp_path, "x", "node-one")
    auth, record = tmp_path / "auth.json", tmp_path / "primary.json"
    if fault == "no-record":
        record.unlink()
    elif fault == "another-primary":
        record.write_text(json.dumps({**json.loads(record.read_text()), "primary_id": "node-two"}))
    else:
        entry = json.loads(auth.read_text())
        auth.write_text(json.dumps({**entry, "version": 2, "accounts": {"node-one": entry}}))
    before = auth.read_bytes()
    assert AuthTrace.expire_access_token(str(tmp_path)) is False
    assert auth.read_bytes() == before
