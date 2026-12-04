"""T9: the member hop of Admin mode (`admin-action`, `admin-job`): what a member refuses and answers."""

import base64
import io
import json
import time
from pathlib import Path

import pytest
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa

from dreamference.node.node_admin_hop import NodeAdminHop as Hop
from dreamference.node.node_serve import NodeServe as Serve

NODE = "member-node"
KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)
OTHER_KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _token(claims: dict, key=KEY) -> str:
    head = _b64(json.dumps({"alg": "RS256", "typ": "JWT"}).encode())
    body = _b64(json.dumps(claims).encode())
    signature = key.sign(f"{head}.{body}".encode(), padding.PKCS1v15(), hashes.SHA256())
    return f"{head}.{body}.{_b64(signature)}"


def _envelope(  # noqa: PLR0913 - one per field of the envelope
    action="status",
    inputs=None,
    *,
    node=NODE,
    key=KEY,
    nonce="n1",
    ttl=100,
    ticket="",
    act=None,
    now=None,
):
    inputs = inputs or {}
    now = time.time() if now is None else now
    claims = {
        "iss": "ragon-primary",
        "sub": "admin-1",
        "node": node,
        "act": act or action,
        "ih": Hop.hop_hash(action, inputs),
        "th": __import__("hashlib").sha256(ticket.encode()).hexdigest() if ticket else "",
        "nonce": nonce,
        "iat": int(now),
        "exp": int(now) + ttl,
    }
    return {
        "token": _token(claims, key),
        "action": action,
        "inputs": inputs,
        "admin": {"id": "admin-1", "username": "a"},
        "ticket": ticket,
    }


@pytest.fixture(autouse=True)
def member(tmp_path, monkeypatch):
    pub = KEY.public_key().public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    path = Path.home() / ".config" / "dreamference" / "primary-jwt.pub.pem"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(pub)
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeIdentity.read", classmethod(lambda cls: NODE)
    )
    ran = []

    def fake_run(cls, envelope):
        ran.append(envelope["action"])
        return {"ok": True, "summary": "done"}

    monkeypatch.setattr(Hop, "hop_run", classmethod(fake_run))
    return ran


def _answer(envelope, verb="", job=""):
    return Hop.hop_answer(json.dumps(envelope), verb, job)


def test_a_good_envelope_runs_once(member):
    assert _answer(_envelope()) == {"ok": True, "summary": "done"}
    assert member == ["status"]


def test_wrong_key_is_refused(member):
    assert _answer(_envelope(key=OTHER_KEY))["refused"] == "bad_signature"
    assert member == []


def test_wrong_node_is_refused(member):
    assert _answer(_envelope(node="another"))["refused"] == "wrong_node"
    assert member == []


def test_a_used_nonce_is_refused(member):
    assert _answer(_envelope(nonce="same"))["ok"]
    assert _answer(_envelope(nonce="same"))["refused"] == "used"
    assert member == ["status"]


def test_changed_inputs_are_refused(member):
    envelope = _envelope("endpoints", {})
    envelope["inputs"] = {"x": 1}
    assert _answer(envelope)["refused"] == "changed"
    envelope = _envelope()
    envelope["action"] = "endpoints"
    assert _answer(envelope)["refused"] == "changed"
    assert member == []


def test_a_changed_ticket_is_refused(member):
    envelope = _envelope(ticket="signed ticket")
    envelope["ticket"] = "another ticket"
    assert _answer(envelope)["refused"] == "changed"


def test_an_expired_or_overlong_token_is_refused(member):
    assert _answer(_envelope(now=time.time() - 500))["refused"] == "expired"
    assert _answer(_envelope(ttl=3600, nonce="n2"))["refused"] == "expired"
    assert member == []


def test_an_unknown_action_answers_update_this_node(member):
    answer = _answer(_envelope("no.such.action"))
    assert answer["refused"] == "update_node"
    assert "update it to use this page" in answer["summary"]
    assert member == []


def test_a_node_without_the_primary_key_refuses(member):
    (Path.home() / ".config" / "dreamference" / "primary-jwt.pub.pem").unlink()
    assert _answer(_envelope())["refused"] == "no_primary_key"


def test_garbage_is_refused(member):
    assert Hop.hop_answer("not json", "", "")["refused"] == "bad_envelope"
    assert Hop.hop_answer("[]", "", "")["refused"] == "bad_envelope"


def test_job_reads_bind_the_job_id(member, monkeypatch):
    job = "0123456789abcdef"
    monkeypatch.setattr(
        "dreamference.admin.jobs.AdminJobs.status", classmethod(lambda cls, j: {"id": j})
    )
    envelope = _envelope("status", {"job": job}, act="admin-job.status")
    assert _answer(envelope, "status", job)["record"] == {"id": job}
    other = _envelope("status", {"job": job}, act="admin-job.status", nonce="n3")
    assert _answer(other, "status", "fedcba9876543210")["refused"] == "changed"
    assert (
        _answer(
            _envelope("status", {"job": "x"}, act="admin-job.status", nonce="n4"), "status", "x"
        )["refused"]
        == "bad_job"
    )


def test_a_plain_envelope_cannot_read_a_job(member):
    job = "0123456789abcdef"
    envelope = _envelope("status", {"job": job}, nonce="n5")
    assert _answer(envelope, "status", job)["refused"] == "changed"


def test_job_start_needs_a_long_action(member):
    assert _answer(_envelope("status", nonce="n6"), "start")["refused"] == "not_long"


def test_serve_routes_the_operations(member, monkeypatch, capsys):
    monkeypatch.setattr("sys.stdin", io.StringIO(json.dumps(_envelope(nonce="n7"))))
    assert Serve.serve("admin-action") == 0
    assert json.loads(capsys.readouterr().out)["ok"] is True
    assert Serve.serve("admin-job explode") == 2
    assert Serve.serve("admin-action extra") == 2


@pytest.mark.parametrize("platform", ["win32", "darwin"])
def test_windows_and_mac_members_take_the_hop_and_grey_what_they_cannot_do(
    platform, member, monkeypatch
):
    import types

    from dreamference.admin.runner import AdminRunner

    monkeypatch.setitem(
        __import__("sys").modules,
        "msvcrt",
        types.SimpleNamespace(LK_LOCK=1, locking=lambda fileno, mode, size: None),
    )
    monkeypatch.setattr("sys.platform", platform)
    # The hop itself works: a good envelope is accepted, a used nonce is still refused.
    assert _answer(_envelope(nonce=f"{platform}-1"))["ok"] is True
    assert _answer(_envelope(nonce=f"{platform}-1"))["refused"] == "used"
    # An action the member's platform cannot do comes back greyed with its reason, never missing.
    grey = Hop.hop_job_start(
        {"action": "server.start", "inputs": {}, "admin": {"id": "a", "username": "a"}}
    )
    assert grey["greyed"] is True and grey["reason"] and grey["ok"] is False
    # A job needs a user unit: a cross-platform long action is greyed as a job on these members.
    job = Hop.hop_job_start({"action": "model.download", "inputs": {}})
    assert job["greyed"] is True and "jobs" in job["reason"]
    assert AdminRunner.platform_answer("model.download", platform) is None


def test_the_member_lock_and_executable_work_without_fcntl(monkeypatch, tmp_path):
    import types

    from dreamference.node.node_serve import NodeServe

    locked = []
    fake = types.SimpleNamespace(
        LK_LOCK=1, locking=lambda fileno, mode, size: locked.append((mode, size))
    )
    monkeypatch.setitem(__import__("sys").modules, "msvcrt", fake)
    monkeypatch.setattr("sys.platform", "win32")
    with Path(tmp_path / "lock").open("w+") as handle:
        NodeServe.lock_exclusive(handle)
    assert locked == [(1, 1)]
    scripts = tmp_path / "Scripts"
    scripts.mkdir()
    (scripts / "ragon-admin.exe").write_text("")
    monkeypatch.setattr("sys.executable", str(tmp_path / "python.exe"))
    assert NodeServe.admin_executable().endswith("ragon-admin.exe")
