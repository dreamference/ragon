"""T9: the member hop of Admin mode (`admin-action`, `admin-job`): what a member refuses and answers."""

import base64
import io
import json
import sys
import time
import types
from pathlib import Path

import pytest
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa

from dreamference.node.node_admin_hop import NodeAdminHop as Hop
from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime
from dreamference.node.node_pairing import KEY_COMMENT, KEY_RESTRICTIONS, NodePairing
from dreamference.node.node_serve import NodeServe as Serve
from dreamference.node.node_settings import NodeSettings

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


REAL_HOP_RUN = Hop.hop_run.__func__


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
    op="admin-action",
    sub="admin-1",
    name="a",
    now=None,
    request_key=None,
):
    inputs = inputs or {}
    now = time.time() if now is None else now
    # A job start binds the caller's request key; by default one per envelope nonce.
    if request_key is None and (act or op) == "admin-job.start":
        request_key = __import__("hashlib").sha256(f"request:{nonce}".encode()).hexdigest()
    claims = {
        "iss": "ragon-primary",
        "sub": sub,
        "name": name,
        "op": act or op,
        "node": node,
        "act": act or action,
        "ih": Hop.hop_hash(action, inputs),
        "th": __import__("hashlib").sha256(ticket.encode()).hexdigest() if ticket else "",
        "nonce": nonce,
        "iat": int(now),
        "exp": int(now) + ttl,
    }
    if request_key is not None:
        claims["rk"] = request_key
    envelope = {
        "token": _token(claims, key),
        "action": action,
        "inputs": inputs,
        "admin": {"id": "admin-1", "username": "a"},
        "ticket": ticket,
    }
    if request_key is not None:
        envelope["requestKey"] = request_key
    return envelope


@pytest.fixture(autouse=True)
def member(tmp_path, monkeypatch):
    from dreamference.node.move_primary import MovePrimary

    monkeypatch.setattr(MovePrimary, "WIRED", {})  # the runner registers into it; none leaks
    pub = KEY.public_key().public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    path = Path.home() / ".config" / "dreamference" / "primary-jwt.pub.pem"
    path.parent.mkdir(parents=True, exist_ok=True)
    NodeSettings.set_pinned_primary("primary")
    path.write_bytes(NodeAdminRuntime.pin_bytes("primary", pub))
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


@pytest.mark.parametrize("verb", ["", "start", "status", "log", "cancel"])
def test_member_requires_the_signed_operation_and_account(verb):
    operation = f"admin-job.{verb}" if verb else "admin-action"
    action = "status"
    claims = {
        "op": operation,
        "sub": "account",
        "name": "operator",
        "act": operation if verb and verb != "start" else action,
        "ih": Hop.hop_hash(action, {}),
        "rk": "a" * 64,
    }
    envelope = {
        "action": action,
        "admin": {"id": "account", "username": "operator"},
        "requestKey": "a" * 64,
    }
    assert Hop.hop_bound(envelope, claims, verb)
    other_verb = "" if verb else "start"
    assert not Hop.hop_bound(envelope, claims, other_verb)
    for field in ("op", "name", "sub"):
        assert not Hop.hop_bound(envelope, {**claims, field: "different"}, verb)
    without_admin = {k: v for k, v in envelope.items() if k != "admin"}
    assert Hop.hop_bound(without_admin, claims, verb) == (verb not in ("start", "cancel"))
    # A start requires the signed request key; an inline action carrying either side must match too.
    for changed_claims, changed_envelope in (
        ({**claims, "rk": "b" * 64}, envelope),
        (claims, {**envelope, "requestKey": "b" * 64}),
        ({**claims, "rk": "A" * 64}, {**envelope, "requestKey": "A" * 64}),
        ({k: v for k, v in claims.items() if k != "rk"}, envelope),
        (claims, {k: v for k, v in envelope.items() if k != "requestKey"}),
    ):
        assert Hop.hop_bound(changed_envelope, changed_claims, verb) == (verb not in ("", "start"))
    assert Hop.hop_bound(
        {k: v for k, v in envelope.items() if k != "requestKey"},
        {k: v for k, v in claims.items() if k != "rk"},
        verb,
    ) == (verb != "start")


def test_catalogue_authority_requires_the_current_membership(member):
    _, pem = NodeAdminRuntime.read_pin(Hop.primary_key_path())
    for verb in ("", "start", "status", "log", "cancel"):
        assert Hop.hop_primary("primary", pem, {"action": "status"}, verb)
        assert not Hop.hop_primary("previous", pem, {"action": "status"}, verb)
        assert not Hop.hop_primary("", pem, {"action": "status"}, verb)
    NodeSettings.set_self_primary()
    assert not Hop.hop_primary("primary", pem, {"action": "status"}, "")
    assert not Hop.hop_primary("primary", pem, {"action": "move-primary.check"}, "")


@pytest.mark.parametrize("choice", ["primary", "other", None])
def test_roleless_member_pairs_then_chooses_an_accounts_role(choice, member, monkeypatch, capsys):
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.node.node_identity import NodeIdentity

    pin = Hop.primary_key_path()
    pin.unlink()
    NodeSettings.path().unlink()
    if choice == "primary":
        NodeSettings.save(advertise=False)
    monkeypatch.setattr(NodeIdentity, "ensure", classmethod(lambda cls: NODE))
    der = KEY.public_key().public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    pairing = f"ssh-ed25519 synthetic {PIN_COMMENT}:primary:{NODE}:{base64.b64encode(der).decode()}"
    assert Serve.authorize(pairing)
    assert NodeSettings.primary_unchosen()
    assert _answer(_envelope())["ok"]
    pinned = pin.read_bytes()
    assert Serve.authorize(pairing) and pin.read_bytes() == pinned
    assert _answer(_envelope(nonce="after-pairing-again"))["ok"]
    capsys.readouterr()

    AccountsMigrate.choose_primary(choice)
    message = capsys.readouterr().out
    assert NodeSettings.auth_primary() == (choice is None)
    assert NodeSettings.pinned_primary() == choice
    answer = _answer(_envelope(nonce="after-choice"))
    if choice == "primary":
        assert "cleared" not in message and pin.read_bytes() == pinned
        assert answer["ok"] and member == ["status"] * 3
    else:
        assert "Admin pairing from the old primary is cleared" in message
        assert not pin.exists() and member == ["status"] * 2
        assert (
            answer["refused"] == "no_primary_key"
            and "pair it from the primary" in answer["summary"]
        )


def test_unreadable_role_settings_do_not_authorize_an_unchosen_primary(member):
    path = NodeSettings.path()
    path.unlink()
    path.mkdir()
    assert _answer(_envelope())["refused"] == "pair_again"
    assert not member


@pytest.mark.parametrize("unchosen", [False, True])
def test_authenticated_pairing_upgrades_a_matching_legacy_pin(member, unchosen):
    if unchosen:
        NodeSettings.path().unlink()
    path = Hop.primary_key_path()
    _, pem = NodeAdminRuntime.read_pin(path)
    path.write_bytes(pem)
    assert NodeAdminRuntime.read_pin(path) == ("", pem)
    refusal = _answer(_envelope())
    assert refusal["refused"] == "pair_again" and "current primary" in refusal["summary"]
    with NodeAdminRuntime.pin_lock():
        assert NodeAdminRuntime.keep_pin(path, "primary", pem)
    assert NodeAdminRuntime.read_pin(path) == ("primary", pem)
    assert _answer(_envelope())["ok"]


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


# The issue time of the envelope on the primary's clock; `now` below is the member's clock.
ISSUED = 1_800_000_000


def _checked(envelope, now):
    """The refusal the member gives this envelope at `now`, or None when it takes it."""
    refusal = Hop.hop_claims_checked(envelope, now, "")
    return refusal["refused"] if refusal else None


@pytest.mark.parametrize("behind", [30, 60])
def test_a_member_behind_the_primary_accepts_a_fresh_envelope(member, behind):
    assert _checked(_envelope(now=ISSUED), ISSUED - behind) is None


def test_an_envelope_taken_early_is_used_for_as_long_as_it_stays_valid(member):
    envelope = _envelope(now=ISSUED, ttl=120)
    assert _checked(envelope, ISSUED - 60) is None
    for later in (ISSUED - 60, ISSUED, ISSUED + 119):
        assert _checked(envelope, later) == "used"
    assert _checked(envelope, ISSUED + 120) == "expired"


@pytest.mark.parametrize(
    ("ttl", "now"),
    [(120, ISSUED - 61), (120, ISSUED + 120), (121, ISSUED)],
    ids=["issued-61-s-ahead", "expired", "lifetime-over-two-minutes"],
)
def test_an_envelope_outside_the_time_window_is_refused(member, ttl, now):
    assert _checked(_envelope(now=ISSUED, ttl=ttl), now) == "expired"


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
        "dreamference.admin.jobs.AdminJobs.read",
        classmethod(lambda cls, j: {"id": j, "node": NODE}),
    )
    monkeypatch.setattr(
        "dreamference.admin.jobs.AdminJobs.status",
        classmethod(lambda cls, j: {"id": j, "node": NODE}),
    )
    envelope = _envelope("status", {"job": job}, act="admin-job.status")
    assert _answer(envelope, "status", job)["record"] == {"id": job, "node": NODE}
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
    assert (
        _answer(_envelope("status", nonce="n6", op="admin-job.start"), "start")["refused"]
        == "not_long"
    )


def test_serve_routes_the_operations(member, monkeypatch, capsys):
    monkeypatch.setattr("sys.stdin", io.StringIO(json.dumps(_envelope(nonce="n7"))))
    assert Serve.serve("admin-action") == 0
    assert json.loads(capsys.readouterr().out)["ok"] is True
    assert Serve.serve("admin-job explode") == 2
    assert Serve.serve("admin-action extra") == 2


# ---- node steps (row A30 wiring): move-primary.* is no catalogue action, only primary-signed


def test_a_node_step_runs_though_the_catalogue_lacks_it(member):
    assert _answer(_envelope("move-primary.check", {"jwtKey": ""})) == {
        "ok": True,
        "summary": "done",
    }
    assert member == ["move-primary.check"]


def test_a_node_step_from_another_key_is_refused(member):
    answer = _answer(_envelope("move-primary.follow", {"jwtKey": "x"}, key=OTHER_KEY))
    assert answer["refused"] == "bad_signature" and member == []


def test_only_a_node_step_envelope_may_pass_one_mib(member):
    big = {"accounts": "A" * (2 * 1024 * 1024)}
    assert _answer(_envelope("move-primary.accounts-take", big))["ok"] is True
    assert _answer(_envelope("status", {"x": big["accounts"]}, nonce="n2"))["refused"] == (
        "bad_envelope"
    )
    assert member == ["move-primary.accounts-take"]


def test_a_node_step_is_never_a_job(member, monkeypatch):
    started = []
    monkeypatch.setattr(
        "dreamference.admin.jobs.AdminJobs.start", classmethod(lambda *a: started.append(a))
    )
    answer = _answer(_envelope("move-primary.snapshot", {}, op="admin-job.start"), verb="start")
    assert answer["refused"] == "not_long" and started == []


def test_a_signed_node_step_reaches_move_primary_through_the_runner(member, monkeypatch):
    from dreamference.admin.runner import AdminRunner
    from dreamference.node.move_primary import NOT_HERE, MovePrimary

    monkeypatch.setattr(
        Hop, "hop_run", classmethod(lambda cls, envelope: AdminRunner.run(envelope))
    )
    monkeypatch.setattr(MovePrimary, "helper_installed", staticmethod(lambda: False))
    answer = _answer(_envelope("move-primary.check", {"jwtKey": ""}))
    assert answer["ok"] is True and answer["keyMatches"] is False
    # The runner's process registers the relay and the bridges, so check lists them.
    assert set(NOT_HERE) <= set(answer["steps"])
    assert "move-primary.snapshot" in answer["steps"]


def test_a_job_envelope_past_one_mib_is_refused_unread(member, monkeypatch, capsys):
    from dreamference.node.node_admin_hop import ENVELOPE_MAX_BYTES

    stream = io.StringIO(json.dumps(_envelope("status", {"x": "A" * (3 * ENVELOPE_MAX_BYTES)})))
    assert Hop.serve("admin-job", ["start"], stream) == 0
    assert stream.tell() == ENVELOPE_MAX_BYTES + 1
    assert json.loads(capsys.readouterr().out)["refused"] == "bad_envelope"


def test_a_large_envelope_of_many_containers_is_refused_unparsed(member, monkeypatch):
    import types

    def never(*_args, **_kwargs):
        raise AssertionError("parsed")

    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.json",
        types.SimpleNamespace(loads=never, dumps=json.dumps),
    )
    many = "[" + "{}," * 400_000 + "{}]"
    raw = json.dumps({"action": "move-primary.accounts-take", "inputs": {}})[:-2] + ',"x":' + many
    assert len(raw) > 1024 * 1024
    assert Hop.hop_parse(raw + "}}", "") is None


def test_a_node_step_cannot_read_or_cancel_a_job(member):
    job = "0123456789abcdef"
    envelope = _envelope("move-primary.check", {"job": job})
    assert _answer(envelope, verb="status", job=job)["refused"] == "changed"
    assert member == []


def test_a_long_token_is_refused_before_it_is_decoded(member, monkeypatch):
    import types

    def never(*_args, **_kwargs):
        raise AssertionError("decoded")

    payload = _b64(("[" + "{}," * 400_000 + "{}]").encode())
    envelope = _envelope("move-primary.check", {})
    envelope["token"] = envelope["token"].split(".")[0] + "." + payload + ".c2ln"
    raw = json.dumps(envelope)
    assert len(raw) > 1024 * 1024
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.base64",
        types.SimpleNamespace(urlsafe_b64decode=never, b64encode=base64.b64encode),
    )
    assert Hop.hop_answer(raw, "", "")["refused"] == "bad_signature"
    assert member == []


def test_a_header_that_is_no_object_is_a_bad_signature(member):
    envelope = _envelope("move-primary.check", {})
    _head, body, signature = envelope["token"].split(".")
    for header in (b"[]", b"7", b'"RS256"'):
        envelope["token"] = f"{_b64(header)}.{body}.{signature}"
        assert _answer(envelope)["refused"] == "bad_signature"
    assert member == []


def test_the_envelope_cap_counts_bytes_not_characters(member, monkeypatch, capsys):
    monkeypatch.setattr("dreamference.node.move_primary.MAX_STEP_BYTES", 2 * 1024 * 1024)
    # 600,000 characters of four bytes each: under the cap in characters, past it in bytes.
    raw = json.dumps(
        _envelope("move-primary.check", {"x": "\U0001f600" * 600_000}), ensure_ascii=False
    )
    data = io.BytesIO(raw.encode("utf-8"))
    stream = io.TextIOWrapper(data, encoding="utf-8")
    assert Hop.serve("admin-action", [], stream) == 0
    assert data.tell() == 2 * 1024 * 1024 + 1
    assert json.loads(capsys.readouterr().out)["refused"] == "bad_envelope"
    assert member == []


def test_a_non_ascii_envelope_past_one_mib_is_refused_unparsed(member, monkeypatch):
    def never(*_args, **_kwargs):
        raise AssertionError("parsed")

    raw = json.dumps(_envelope("move-primary.check", {"x": "é" * 600_000}), ensure_ascii=False)
    assert len(raw) < 1024 * 1024 < len(raw.encode("utf-8"))
    monkeypatch.setattr("dreamference.node.node_admin_hop.json.loads", never)
    assert Hop.hop_parse(raw, "") is None
    assert member == []


def test_an_envelope_that_is_not_utf8_is_refused(member, capsys):
    stream = io.TextIOWrapper(io.BytesIO(b'{"token": "\xff\xfe"}'), encoding="utf-8")
    assert Hop.serve("admin-action", [], stream) == 0
    assert json.loads(capsys.readouterr().out)["refused"] == "bad_envelope"


@pytest.mark.parametrize("verb", ["status", "log", "cancel"])
def test_every_job_verb_refuses_an_envelope_past_one_mib_unread(member, capsys, verb):
    from dreamference.node.node_admin_hop import ENVELOPE_MAX_BYTES

    job = "0123456789abcdef"
    big = {"job": job, "x": "A" * (2 * ENVELOPE_MAX_BYTES)}
    stream = io.StringIO(json.dumps(_envelope("status", big, act=f"admin-job.{verb}")))
    assert Hop.serve("admin-job", [verb, job], stream) == 0
    assert stream.tell() == ENVELOPE_MAX_BYTES + 1
    assert json.loads(capsys.readouterr().out)["ok"] is False
    assert member == []


@pytest.mark.parametrize("verb", ["status", "log", "cancel"])
def test_a_job_token_naming_a_node_step_only_reads_the_job(member, monkeypatch, verb):
    from dreamference.admin.jobs import AdminJobs

    job = "0123456789abcdef"
    read = []
    monkeypatch.setattr(
        AdminJobs, "read", classmethod(lambda cls, job_id: {"id": job_id, "node": NODE})
    )
    monkeypatch.setattr(
        AdminJobs, "status", classmethod(lambda cls, i: read.append(i) or {"id": i})
    )
    monkeypatch.setattr(
        AdminJobs, "read_log", classmethod(lambda cls, i, o: read.append(i) or ("", 0))
    )
    cancelled_by = []

    def cancel(cls, job_id, admin):
        read.append(job_id)
        cancelled_by.append(admin)
        return {"id": job_id}

    monkeypatch.setattr(AdminJobs, "cancel", classmethod(cancel))
    stepped = []
    monkeypatch.setattr(
        "dreamference.node.move_primary.MovePrimary.node_step",
        classmethod(lambda cls, *a: stepped.append(a)),
    )
    envelope = _envelope("move-primary.forget", {"job": job}, act=f"admin-job.{verb}")
    answer = _answer(envelope, verb=verb, job=job)
    assert answer["ok"] is True
    assert read == [job] and member == [] and stepped == []
    assert cancelled_by == ([envelope["admin"]] if verb == "cancel" else [])


def test_t9_production_signs_for_a_member_enrolled_over_node_authorize(monkeypatch, capsys, member):

    pin = Hop.primary_key_path()
    pin.unlink()
    NodeSettings.set_self_primary()
    monkeypatch.setattr(
        "dreamference.node.node_admin_runtime.NodeIdentity.read", classmethod(lambda cls: "primary")
    )
    pairing_key = NodeAdminRuntime.pairing_key("ssh-ed25519 synthetic sample", NODE)

    def sign(envelope):
        claims = json.loads(base64.urlsafe_b64decode(envelope["token"].split(".")[1] + "=="))
        request = json.dumps({"op": "sign", "claims": claims})
        output = io.StringIO()
        assert NodeAdminRuntime.run(io.StringIO(request), output) == 0
        envelope["token"] = json.loads(output.getvalue())
        return envelope

    envelope = sign(_envelope())
    job = sign(_envelope("server.stop", nonce="n2", op="admin-job.start"))
    wrong_node = sign(_envelope(node="other", nonce="n3"))

    monkeypatch.setattr(
        "dreamference.node.node_serve.NodeIdentity.ensure", classmethod(lambda cls: NODE)
    )
    assert not Serve.authorize(pairing_key)
    reason = capsys.readouterr().out
    assert "itself an accounts primary" in reason and "node primary primary" in reason
    NodeSettings.set_pinned_primary("previous")
    assert not Serve.authorize(pairing_key)
    reason = capsys.readouterr().out
    assert "follows previous" in reason and "pair again from that primary" in reason

    NodeSettings.set_pinned_primary("primary")
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeIdentity.read", classmethod(lambda cls: NODE)
    )
    assert not Serve.authorize(pairing_key.replace(f":{NODE}:", ":other:"))
    assert not pin.exists()
    assert Serve.authorize(pairing_key)
    assert NodeAdminRuntime.read_pin(pin)[0] == "primary"
    capsys.readouterr()
    assert Serve.authorize(pairing_key)
    other_der = OTHER_KEY.public_key().public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    assert not Serve.authorize(
        pairing_key[: pairing_key.rfind(":") + 1] + base64.b64encode(other_der).decode()
    )
    assert _answer({**envelope, "inputs": {"changed": True}})["refused"] == "changed"
    assert _answer(envelope) == {"ok": True, "summary": "done"}
    assert _answer(envelope)["refused"] == "used"
    assert _answer(wrong_node)["refused"] == "wrong_node"
    starts = []

    def start(cls, request, executable, *, before_unit=None):
        record = {"id": "0123456789abcdef", "node": request["node"], "action": request["action"]}
        if before_unit is not None:
            before_unit(record)
        starts.append(request)
        return record

    monkeypatch.setattr("dreamference.admin.jobs.AdminJobs.start", classmethod(start))
    assert _answer(job, verb="start")["job"] == "0123456789abcdef"
    assert _answer(job, verb="start")["refused"] == "used"
    assert [request["action"] for request in starts] == ["server.stop"]
    assert starts[0]["admin"] == job["admin"]
    assert member == ["status"]


def test_t9_production_resolver_uses_paired_node_id_and_strict_ssh(monkeypatch):
    from dreamference.node.node_pairing import NodePairing

    NodeSettings.set_self_primary()
    path = NodePairing.record_path(NODE)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps({"node": NODE, "user": "sample", "address": "stale.example", "old_way": False}),
        encoding="utf-8",
    )
    calls = []

    def resolve(cls, record):
        calls.append(record["node"])
        return "member.example"

    monkeypatch.setattr(NodePairing, "resolve", classmethod(resolve))
    output = io.StringIO()
    request = json.dumps({"op": "resolve", "node": NODE})
    assert NodeAdminRuntime.run(io.StringIO(request), output) == 0
    argv = json.loads(output.getvalue())
    assert argv[0] == "ssh"
    assert argv[-1] == "sample@member.example"
    assert "StrictHostKeyChecking=yes" in argv
    assert f"HostKeyAlias={NodePairing.host_alias(NODE)}" in argv
    assert "stale.example" not in " ".join(argv)
    assert calls == [NODE]

    path.unlink()
    assert NodeAdminRuntime.run(io.StringIO(request), io.StringIO()) == 1
    assert calls == [NODE]


@pytest.mark.parametrize("platform", ["win32", "darwin"])
def test_windows_and_mac_members_take_the_hop_and_grey_what_they_cannot_do(
    platform, member, monkeypatch
):
    from dreamference.admin.runner import AdminRunner

    monkeypatch.setitem(
        sys.modules,
        "msvcrt",
        types.SimpleNamespace(LK_LOCK=1, locking=lambda fileno, mode, size: None),
    )
    monkeypatch.setattr("sys.platform", platform)
    envelope = _envelope()
    assert _answer(_envelope(key=OTHER_KEY))["refused"] == "bad_signature"
    assert _answer(_envelope(node="other"))["refused"] == "wrong_node"
    assert _answer({**envelope, "inputs": {"changed": True}})["refused"] == "changed"
    unknown = _answer(_envelope("new.action"))
    assert unknown["refused"] == "update_node" and "update it" in unknown["summary"]
    assert _answer(envelope) == {"ok": True, "summary": "done"}
    assert _answer(envelope)["refused"] == "used"
    assert member == ["status"]

    start = _envelope("server.start", nonce="start", op="admin-job.start")
    assert _answer(_envelope("server.start", key=OTHER_KEY, op="admin-job.start"), verb="start")[
        "refused"
    ] == ("bad_signature")
    grey = _answer(start, verb="start")
    assert grey["greyed"] is True and grey["reason"] == grey["summary"] and grey["ok"] is False
    assert _answer(start, verb="start")["refused"] == "used"
    job = _answer(_envelope("model.download", nonce="download", op="admin-job.start"), verb="start")
    assert job["greyed"] is True and "jobs" in job["reason"] and job["ok"] is False
    assert AdminRunner.platform_answer("model.download", platform) is None


def test_windows_changes_serialize_without_a_posix_job_store(member, monkeypatch):
    import os

    from dreamference.admin.jobs import AdminJobs

    if sys.platform != "win32":
        monkeypatch.setitem(
            sys.modules,
            "msvcrt",
            types.SimpleNamespace(LK_LOCK=1, locking=lambda fileno, mode, size: None),
        )
    monkeypatch.setattr(sys, "platform", "win32")
    for flag in ("O_DIRECTORY", "O_NOFOLLOW"):
        monkeypatch.delattr(os, flag, raising=False)

    listdir = os.listdir
    open_file = os.open

    def windows_listdir(path):
        if isinstance(path, int):
            raise TypeError("listdir needs a path")
        return listdir(path)

    def windows_open(path, flags, mode=0o777):
        return open_file(path, flags, mode)

    monkeypatch.setattr(os, "listdir", windows_listdir)
    monkeypatch.setattr(os, "open", windows_open)
    nonces = _Nonces()
    with AdminJobs.change_lock() as held:
        assert held
        assert _answer(_envelope("chat.start", key=OTHER_KEY))["refused"] == "bad_signature"
        assert _answer(nonces("chat.start"))["refused"] == "busy_now"
        assert (
            _answer(nonces("server.start", op="admin-job.start"), verb="start")["refused"]
            == "busy_now"
        )
        assert _answer(nonces("status"))["ok"]
    assert member == ["status"]

    start = nonces("server.start", op="admin-job.start")
    grey = _answer(start, verb="start")
    assert grey["greyed"] and grey["reason"] == grey["summary"] and not grey["ok"]
    assert _answer(start, verb="start")["refused"] == "used"

    run = Hop.hop_run

    def run_while_locked(envelope):
        with AdminJobs.change_lock() as held:
            assert not held
        return run(envelope)

    monkeypatch.setattr(Hop, "hop_run", staticmethod(run_while_locked))
    assert _answer(nonces("chat.start"))["ok"]
    assert member == ["status", "chat.start"]


def test_windows_nonce_lock_failure_replies_and_never_runs_the_action(monkeypatch, capsys, member):
    def busy(fileno, mode, size):
        raise OSError("the file is locked")

    lock = types.SimpleNamespace(LK_LOCK=1, locking=busy)
    monkeypatch.setitem(sys.modules, "msvcrt", lock)
    monkeypatch.setattr("sys.platform", "win32")
    envelope = _envelope()
    assert Hop.serve("admin-action", [], io.StringIO(json.dumps(envelope))) == 0
    output = capsys.readouterr()
    assert not output.err
    assert json.loads(output.out)["refused"] == "nonce_unavailable"
    assert member == []

    lock.locking = lambda fileno, mode, size: None
    assert _answer(envelope)["ok"] is True
    assert _answer(envelope)["refused"] == "used"
    assert member == ["status"]


def test_windows_authorize_writes_a_restricted_command_for_a_native_path(monkeypatch, capsys):
    from dreamference.node.node_identity import NodeIdentity

    pin = Hop.primary_key_path()
    pin.unlink()
    NodeSettings.set_self_primary()
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "primary"))
    key = NodeAdminRuntime.pairing_key("ssh-ed25519 synthetic sample", NODE)
    expected_pin = NodeAdminRuntime.signer().public.public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    NodeSettings.set_pinned_primary("primary")
    monkeypatch.setattr(NodeIdentity, "ensure", classmethod(lambda cls: NODE))
    executable = r"C:\Ragon\Scripts\ragon-admin.exe"
    monkeypatch.setattr(Serve, "admin_executable", classmethod(lambda cls: executable))
    monkeypatch.setattr("sys.platform", "win32")
    assert Serve.authorize(key)
    capsys.readouterr()
    assert NodeAdminRuntime.read_pin(pin) == ("primary", expected_pin)
    tag = Serve.key_tag(key)
    assert Serve.authorized_keys().read_text(encoding="utf-8").splitlines() == [
        f'command="{executable} node serve-job --key {tag}",{KEY_RESTRICTIONS} '
        f"ssh-ed25519 synthetic primary=primary {KEY_COMMENT}"
    ]
    assert Serve.unauthorize(tag)


@pytest.mark.parametrize(
    ("executable", "suffix"),
    [
        (r"Scripts\ragon-admin.exe", ""),
        (r"C:\Program Files\Ragon\ragon-admin.exe", ""),
        (r"C:\Ragón\ragon-admin.exe", ""),
        (r"C:\Ragon:Other\ragon-admin.exe", ""),
        (r"C:\%SYSTEMROOT%\ragon-admin.exe", ""),
        (r"C:\!DATA!\ragon-admin.exe", ""),
        ('C:/Ragon"/ragon-admin.exe', ""),
        ("C:/Ragon\r\n/ragon-admin.exe", ""),
        (r"C:\Ragon\ragon-admin.exe", " & echo injected"),
    ],
)
def test_windows_forced_command_rejects_unsafe_paths_and_arguments(executable, suffix):
    with pytest.raises(ValueError, match="forced command"):
        NodePairing.authorized_line(
            "ssh-ed25519 synthetic sample",
            "node serve-job --key 0123456789abcdef" + suffix,
            windows_executable=executable,
        )


def test_windows_forced_command_avoids_a_bare_quoted_executable():
    executable = r"C:\Ragon\ragon-admin.exe"
    arguments = "node serve-job --key 0123456789abcdef"
    try:
        line = NodePairing.authorized_line(
            "ssh-ed25519 synthetic sample", arguments, windows_executable=executable
        )
    except ValueError as refusal:
        assert str(refusal).strip()
    else:
        # OpenSSH decodes the escaped quotes. PowerShell then sees a string expression
        # followed by arguments, which it rejects before starting the executable.
        assert not line.startswith(rf'command="\"{executable}\" {arguments}",')


def test_the_member_lock_and_executable_work_without_fcntl(monkeypatch, tmp_path):
    locked = []
    fake = types.SimpleNamespace(
        LK_LOCK=1, locking=lambda fileno, mode, size: locked.append((mode, size))
    )
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr("sys.platform", "win32")
    with Path(tmp_path / "lock").open("w+", encoding="utf-8") as handle:
        Serve.lock_exclusive(handle)
    assert locked == [(1, 1)]
    scripts = tmp_path / "Scripts"
    scripts.mkdir()
    (scripts / "ragon-admin.exe").write_text("", encoding="utf-8")
    monkeypatch.setattr("sys.executable", str(tmp_path / "python.exe"))
    assert Serve.admin_executable() == str(scripts / "ragon-admin.exe")


# ---- the member's change lock (§5.2, RQ-24.1): a job holds its node until it ends --------------


class _Units:
    """A fake `systemctl --user`: the units it started run until a test ends them."""

    def __init__(self):
        self.active = set()
        self.answer = None  # what `is-active` prints when set (a manager that answers oddly)
        self.raises = False  # the manager cannot be reached at all
        self.failed = set()  # units that ran and failed (`--job` refused, a crash at start)
        self.started = []  # every unit `start` asked for, in order
        self.on_start = None  # called with the unit before it starts

    def __call__(self, arguments):
        import subprocess

        arguments = list(arguments)
        verb, unit = arguments[0], arguments[-1]
        if self.raises:
            raise FileNotFoundError("systemctl")
        if verb == "start":
            if self.on_start is not None:
                self.on_start(unit)
            self.started.append(unit)
            self.active.add(unit)
        if verb == "is-active":
            said = (
                self.answer
                if self.answer is not None
                else (
                    "active"
                    if unit in self.active
                    else "failed"
                    if unit in self.failed
                    else "inactive"
                )
            )
            return subprocess.CompletedProcess(arguments, 0, said + "\n", "")
        return subprocess.CompletedProcess(arguments, 0, "", "")


@pytest.fixture
def units(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    fake = _Units()
    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda cls, arguments: fake(arguments)))
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeServe.admin_executable",
        staticmethod(lambda: "/opt/ragon/bin/ragon-admin"),
    )
    return fake


class _Nonces:
    def __init__(self):
        self.n = 0

    def __call__(self, action, inputs=None, *, op="admin-action"):
        self.n += 1
        return _envelope(action, inputs, nonce=f"lock-{self.n}", op=op)


def _started(units, nonces):
    answer = _answer(nonces("server.stop", op="admin-job.start"), verb="start")
    assert answer["ok"] is True, answer
    return answer["job"]


@pytest.mark.parametrize("action", ["node.reboot", "node.shutdown"])
def test_a_forced_reboot_or_shutdown_passes_a_member_job(member, units, action):
    """RQ-30.2 (tracker #1233): refused with the job's name, carried on once the admin forces it."""
    nonces = _Nonces()
    _started(units, nonces)
    refused = _answer(nonces(action, {"name": NODE, "force": False}))
    assert refused["refused"] == "busy" and "server.stop" in refused["summary"]
    assert member == []
    assert _answer(nonces(action, {"name": NODE, "force": True}))["ok"] is True
    assert member == [action]
    # Only these two: `force` on another action is no way past the lock.
    assert _answer(nonces("chat.start", {"force": True}))["refused"] == "busy"


def test_a_member_job_holds_the_node_until_it_ends(member, units):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    busy = _answer(nonces("chat.start"))
    assert busy["refused"] == "busy" and "a is running server.stop on this node" in busy["summary"]
    assert _answer(nonces("server.stop", op="admin-job.start"), verb="start")["refused"] == "busy"
    # Reads never wait for the lock and never take it.
    assert _answer(nonces("status")) == {"ok": True, "summary": "done"}
    AdminJobs.update(job, lambda record: record.update(state="running") or True)
    assert _answer(nonces("chat.start"))["refused"] == "busy"
    AdminJobs.finish(job, "done")
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}
    assert member == ["status", "chat.start"]


def test_a_retried_member_start_answers_the_first_job_and_starts_one_unit(member, units):
    """§10.2: a retried request finds the first job and never starts a second.

    The same request comes in fresh envelopes after a lost reply, a failed index write on the
    primary or a restart of `ragon web`.
    """
    import sqlite3

    from dreamference.admin.jobs import AdminJobs

    key = "e" * 64
    seen = []

    def receipt_is_committed(unit):
        path = AdminJobs.jobs_dir() / ".requests.sqlite"
        with sqlite3.connect(path, timeout=0) as other:
            seen.append(other.execute("SELECT job FROM start_receipts").fetchall())

    units.on_start = receipt_is_committed

    def start(nonce):
        envelope = _envelope("server.stop", nonce=nonce, op="admin-job.start", request_key=key)
        return _answer(envelope, verb="start"), envelope

    first, sent = start("retry-1")
    job = first["job"]
    assert first["record"]["id"] == job and first["node"] == NODE
    # The receipt was committed, and readable by another connection, before the unit started.
    assert seen == [[(job,)]]
    # The reply was lost: the same request in a new envelope, while the job still runs.
    hit = {"ok": True, "job": job, "node": NODE, "action": "server.stop"}
    assert start("retry-2")[0] == hit
    # The envelope's own nonce stays single use.
    assert _answer(sent, verb="start")["refused"] == "used"
    AdminJobs.finish(job, "done")
    assert start("retry-3")[0] == hit
    assert units.started == [AdminJobs.unit_name(job)]
    # Another request is another job, started now that the first one has ended.
    other = _envelope("server.stop", nonce="retry-4", op="admin-job.start", request_key="f" * 64)
    second = _answer(other, verb="start")
    assert second["ok"] is True and second["job"] != job
    assert len(units.started) == 2
    # The receipt still binds the first request to its job.
    with AdminJobs.request_receipts() as db:
        assert AdminJobs.receipt(db, key)["job"] == job


def test_a_member_start_without_a_receipt_store_starts_nothing(member, units, monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    def unreadable(cls):
        raise OSError("read-only store")

    monkeypatch.setattr(AdminJobs, "request_receipts", classmethod(unreadable))
    envelope = _envelope("server.stop", nonce="no-store", op="admin-job.start")
    assert _answer(envelope, verb="start")["refused"] == "receipt_unavailable"
    assert units.started == [] and AdminJobs.records() == []


@pytest.mark.parametrize("end", ["failed", "interrupted"])
def test_a_failed_or_interrupted_job_lets_the_node_go(member, units, end):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    AdminJobs.update(job, lambda record: record.update(state="running") or True)
    if end == "failed":
        AdminJobs.finish(job, "failed")
    else:
        units.active.clear()  # the node restarted: the unit is gone, the record says running
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}
    assert AdminJobs.read(job)["state"] == end


def test_a_cancelled_job_holds_the_node_until_its_unit_stopped(member, units):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    assert AdminJobs.read(job)["cancellable"] is True
    cancel = _envelope("admin-job.cancel", {"job": job}, op="admin-job.cancel", nonce="cancel")
    status = _envelope("admin-job.status", {"job": job}, op="admin-job.status", nonce="status")
    assert _answer(cancel, "cancel", job)["record"]["state"] == "running"
    assert _answer(status, "status", job)["record"]["state"] == "running"
    # `stop --no-block`: the record says cancelled while the unit still stops.
    assert _answer(nonces("chat.start"))["refused"] == "busy"
    units.active.clear()
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


@pytest.mark.parametrize("manager", ["raises", "odd"])
def test_a_unit_that_cannot_be_read_keeps_the_node_held(member, units, manager):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    AdminJobs.update(job, lambda record: record.update(state="running") or True)
    if manager == "raises":
        units.raises = True
    else:
        units.answer = ""  # no state at all: the bus did not answer
    assert _answer(nonces("chat.start"))["refused"] == "busy"
    assert AdminJobs.status(job)["state"] == "running", "an unknown unit is not interrupted"
    assert AdminJobs.mark_interrupted() == []
    units.raises, units.answer = False, None
    AdminJobs.finish(job, "done")
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


def test_the_hold_survives_a_restart_of_the_primary_and_a_lost_connection(member, units):
    """The member keeps no lock in memory: a fresh process reads the hold from the job store.

    A new `ragon web` on the primary has no locks and a dropped SSH connection leaves the unit
    running; the next request is a new `serve-job` process, and it still meets the running job.
    """
    import os
    import subprocess
    import sys

    nonces = _Nonces()
    job = _started(units, nonces)
    probe = (
        "import subprocess\n"
        "from dreamference.admin.jobs import AdminJobs\n"
        "AdminJobs.systemctl = classmethod(lambda cls, a: subprocess.CompletedProcess(a, 0, 'active\\n', ''))\n"
        "holder = AdminJobs.change_holder(lambda record: True)\n"
        "print(holder['id'] if holder else 'free')\n"
    )
    fresh = subprocess.run(
        [sys.executable, "-c", probe],
        capture_output=True,
        text=True,
        check=True,
        env={**os.environ, "HOME": str(Path.home())},
    )
    assert fresh.stdout.strip() == job


def test_two_changes_never_both_find_the_node_free(member, units):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    with AdminJobs.change_lock() as held:
        assert held
        assert _answer(nonces("chat.start"))["refused"] == "busy_now"
        assert (
            _answer(nonces("server.stop", op="admin-job.start"), verb="start")["refused"]
            == "busy_now"
        )
        assert _answer(nonces("status")) == {"ok": True, "summary": "done"}
    assert AdminJobs.records() == []
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


def test_an_unreadable_job_store_refuses_every_change(member, units, monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    def unreadable(path, *, dir_fd=None):
        raise PermissionError("store")

    nonces = _Nonces()
    AdminJobs.private_dir(AdminJobs.jobs_dir())
    monkeypatch.setattr(AdminJobs, "_directory_fd", staticmethod(unreadable))
    assert _answer(nonces("chat.start"))["refused"] == "busy_unreadable"
    assert _answer(nonces("status")) == {"ok": True, "summary": "done"}
    assert member == ["status"]


def test_a_node_step_of_the_primary_is_not_held_back(member, units, monkeypatch):
    """The move's own steps pass: the primary's move job holds every node's lock (A30-F2)."""
    nonces = _Nonces()
    _started(units, nonces)
    monkeypatch.setattr(Hop, "hop_step", staticmethod(lambda action: action == "chat.start"))
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


def test_a_job_whose_unit_failed_at_start_lets_the_node_go_at_once(member, units):
    """Today's worker refuses `--job`: the unit fails at once and the record stays `queued`."""
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    unit = AdminJobs.unit_name(job)
    units.active.discard(unit)
    units.failed.add(unit)
    assert AdminJobs.read(job)["state"] == "queued"
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}
    assert AdminJobs.read(job)["state"] == "interrupted"


def test_a_queued_job_whose_unit_is_not_up_yet_holds_the_node_for_its_grace(
    member, units, monkeypatch
):
    from datetime import timedelta

    from dreamference.admin.jobs import QUEUED_GRACE, AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    units.active.discard(AdminJobs.unit_name(job))  # `start --no-block`: not loaded yet
    assert _answer(nonces("chat.start"))["refused"] == "busy"
    later = AdminJobs.now() + QUEUED_GRACE + timedelta(seconds=1)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda cls: later))
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}
    assert AdminJobs.read(job)["state"] == "interrupted"


def test_a_job_folder_without_a_readable_record_holds_the_node_while_its_unit_may_run(
    member, units
):
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    (AdminJobs.job_dir(job) / "record.json").write_text("{not json", encoding="utf-8")
    assert _answer(nonces("chat.start"))["refused"] == "busy_unreadable"
    units.active.clear()
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


def test_a_held_member_still_reads_energy_and_labs_and_refuses_their_changes(member, units):
    """The Energy, quiet-hours and Labs actions go through the same member lock as the others."""
    nonces = _Nonces()
    _started(units, nonces)
    assert _answer(nonces("energy.show", {"node": NODE, "period": "7d"})) == {
        "ok": True,
        "summary": "done",
    }
    assert _answer(nonces("labs.list")) == {"ok": True, "summary": "done"}
    quiet = _answer(nonces("quiet-hours.set", {"node": NODE, "from": "22:00", "to": "06:00"}))
    assert quiet["refused"] == "busy"
    assert _answer(nonces("labs.set", {"switch": "x", "on": True}))["refused"] == "busy"
    assert member == ["energy.show", "labs.list"]


def test_a_job_folder_half_pruned_never_holds_the_node(member, units):
    """Pruning moves an ended record beside the folder before removing it: still readable."""
    from dreamference.admin.jobs import AdminJobs

    nonces = _Nonces()
    job = _started(units, nonces)
    AdminJobs.finish(job, "done")
    units.active.clear()
    folder = AdminJobs.job_dir(job)
    pending = AdminJobs._prune_name(job, folder.stat())
    (folder / "record.json").rename(AdminJobs.jobs_dir() / pending)
    units.raises = True  # not even a manager that cannot answer holds a pruned job's node
    assert _answer(nonces("chat.start")) == {"ok": True, "summary": "done"}


def test_signed_member_protected_job_refuses_cancellation(member, units):
    job = _answer(_envelope("forge.restore", {"check": True}, op="admin-job.start"), "start")
    assert job["record"]["cancellable"] is False
    job_id = job["job"]
    cancel = _envelope("admin-job.cancel", {"job": job_id}, op="admin-job.cancel", nonce="cancel")
    assert _answer(cancel, "cancel", job_id)["refused"] == "cancel"


def test_signed_linux_inline_action_locks_in_real_child(member, units, monkeypatch, tmp_path):
    import os

    monkeypatch.setattr(Hop, "hop_run", classmethod(REAL_HOP_RUN))
    child = tmp_path / "admin-child"
    child.write_text(
        f"#!{sys.executable}\n"
        "import sys\n"
        "from dreamference.admin.runner import AdminRunner\n"
        "from dreamference.admin.jobs import AdminJobs\n"
        "def change(inputs):\n"
        "    with AdminJobs.change_lock() as competing:\n"
        "        assert not competing\n"
        "    return AdminRunner.labs_set(inputs)\n"
        "AdminRunner.HANDLERS['labs.set'] = change\n"
        "sys.exit(AdminRunner.main())\n",
        encoding="utf-8",
    )
    child.chmod(0o700)
    repo = str(Path(__file__).resolve().parents[1])
    monkeypatch.setenv("PYTHONPATH", os.pathsep.join([repo, os.environ.get("PYTHONPATH", "")]))
    monkeypatch.setattr(Serve, "admin_executable", staticmethod(lambda: str(child)))
    nonces = _Nonces()
    inputs = {"switch": "diffusion_sidecar", "on": True}
    assert _answer(nonces("labs.set", inputs))["ok"] is True
    _started(units, nonces)
    assert _answer(nonces("labs.set", inputs))["refused"] == "busy"


def test_member_inline_action_reusing_job_request_key_runs_nothing(member, units):
    from dreamference.admin.jobs import AdminJobs

    key = "c" * 64
    started = _answer(
        _envelope("server.stop", op="admin-job.start", nonce="n-job", request_key=key), "start"
    )
    assert started["ok"] is True
    units.active.clear()
    AdminJobs.finish(started["job"], "done")
    reused = _envelope("chat.stop", nonce="n-inline-1", request_key=key)
    assert _answer(reused)["refused"] == "intent_changed"
    assert member == []
    fresh = _envelope("chat.stop", nonce="n-inline-2", request_key="d" * 64)
    assert _answer(fresh) == {"ok": True, "summary": "done"}
    assert member == ["chat.stop"]


def test_hop_answer_refuses_missing_or_mismatched_signed_op_and_caller(member):
    now = int(time.time())
    base_claims = {
        "iss": "ragon-primary",
        "sub": "admin-1",
        "name": "a",
        "op": "admin-action",
        "node": NODE,
        "act": "status",
        "ih": Hop.hop_hash("status", {}),
        "th": "",
        "iat": now,
        "exp": now + 100,
    }
    for idx, broken in enumerate(
        (
            {k: v for k, v in base_claims.items() if k != "op"},
            {k: v for k, v in base_claims.items() if k != "name"},
            {**base_claims, "op": "admin-job.start"},
            {**base_claims, "name": "mallory"},
            {**base_claims, "sub": "other-id"},
        )
    ):
        env = {
            "token": _token({**broken, "nonce": f"bad-{idx}"}),
            "action": "status",
            "inputs": {},
            "admin": {"id": "admin-1", "username": "a"},
            "ticket": "",
        }
        assert _answer(env)["refused"] == "changed"
    assert member == []


def _run_overlapping_worker_assertion(monkeypatch, job_id: str) -> None:
    import threading

    from dreamference.admin.runner import AdminRunner

    entered = threading.Event()
    finish_worker = threading.Event()
    invocations: list[tuple[str, dict]] = []

    def harmless_run(_cls, action, inputs):
        invocations.append((action, dict(inputs)))
        entered.set()
        assert finish_worker.wait(timeout=5)
        return {"ok": True, "summary": "backed up", "fields": {}}

    monkeypatch.setattr(AdminRunner, "_run_queued_action", classmethod(harmless_run))
    outcomes: list[int] = []
    worker = threading.Thread(target=lambda: outcomes.append(AdminRunner.execute_job(job_id)))
    worker.start()
    assert entered.wait(timeout=5)
    assert AdminRunner.execute_job(job_id) == 1
    assert len(invocations) == 1
    assert (
        _answer(_envelope("backup.set", {"every": "day", "at": "02:30"}, nonce="chg-overlap"))[
            "refused"
        ]
        == "busy"
    )
    finish_worker.set()
    worker.join(timeout=5)
    assert outcomes == [0] and len(invocations) == 1


def test_job_start_binds_non_empty_admin_and_holds_change_lock_until_terminal(member, monkeypatch):
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs

    (Path.home() / ".config" / "dreamference" / "node-id").write_text(f"{NODE}\n", encoding="utf-8")
    active_units: set[str] = set()
    unknown_units: set[str] = set()

    def fake_systemctl(_cls, arguments):
        argv = list(arguments)
        verb, unit = argv[0], argv[-1]
        if verb == "start":
            active_units.add(unit)
        elif verb == "is-active":
            if unit in unknown_units:
                return sp.CompletedProcess(argv, 1, "unknown\n", "")
            state = "active" if unit in active_units else "inactive"
            return sp.CompletedProcess(argv, 0, f"{state}\n", "")
        return sp.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeServe.admin_executable",
        lambda: "/opt/ragon/bin/ragon-admin",
    )

    empty_sub = _envelope("backup.now", {"nodes": [NODE]}, op="admin-job.start", nonce="adm-empty")
    empty_sub["admin"] = {"id": "other-admin", "username": "mallory"}
    assert _answer(empty_sub, "start")["refused"] == "changed"
    blank_name = _envelope(
        "backup.now", {"nodes": [NODE]}, op="admin-job.start", name="", nonce="adm-blank"
    )
    blank_name["admin"] = {"id": "admin-1", "username": ""}
    assert _answer(blank_name, "start")["refused"] == "changed"
    assert (
        _answer(
            _envelope("backup.now", {"nodes": [NODE]}, op="admin-action", nonce="adm-op"), "start"
        )["refused"]
        == "changed"
    )

    started = _answer(
        _envelope("backup.now", {"nodes": [NODE]}, op="admin-job.start", nonce="j-start"), "start"
    )
    assert started["ok"] is True
    job_id = started["job"]
    unit = AdminJobs.unit_name(job_id)

    busy_change = _answer(_envelope("backup.set", {"every": "day", "at": "02:30"}, nonce="chg-1"))
    assert busy_change["ok"] is False and busy_change["refused"] == "busy"
    assert "backup.now" in busy_change["summary"]
    busy_job = _answer(
        _envelope("backup.now", {"nodes": [NODE]}, op="admin-job.start", nonce="chg-2"), "start"
    )
    assert busy_job["ok"] is False and busy_job["refused"] == "busy"
    assert _answer(_envelope("backup.destinations", {"node": NODE}, nonce="rd-1"))["ok"] is True
    status_ans = _answer(
        _envelope("admin-job.status", {"job": job_id}, act="admin-job.status", nonce="st-1"),
        "status",
        job_id,
    )
    assert status_ans["ok"] is True and status_ans["record"]["state"] == "queued"

    unknown_units.add(unit)
    assert (
        _answer(_envelope("backup.set", {"every": "day", "at": "02:30"}, nonce="chg-unk"))[
            "refused"
        ]
        == "busy"
    )
    unknown_units.clear()

    _run_overlapping_worker_assertion(monkeypatch, job_id)
    active_units.discard(unit)
    allowed = _answer(_envelope("backup.set", {"every": "day", "at": "02:30"}, nonce="chg-after"))
    assert allowed["ok"] is True


def test_member_inline_receipt_answers_past_the_lock_and_holds_its_request_id(
    member, units, monkeypatch
):
    from dreamference.admin.job_units import NativeJobUnits
    from dreamference.admin.jobs import AdminJobs
    from dreamference.admin.runner import AdminRunner

    # `server.stop` is greyed on Windows; this test is about the request id, not the platform.
    monkeypatch.setattr(AdminRunner, "platform_name", classmethod(lambda cls: "linux"))
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: "linux"))

    key, inputs = "d" * 64, {"switch": "diffusion_sidecar", "on": True}
    kept = {"ok": True, "summary": "switched", "fields": {}, "log": [], "once": {}}
    with AdminJobs.request_receipts() as db:
        AdminJobs.claim_inline(db, key, AdminJobs.intent("labs.set", inputs))
        AdminJobs.settle_inline(db, key, kept)
    # The ID ran inline: it cannot start a job.
    other = _envelope("server.stop", op="admin-job.start", nonce="n-reuse", request_key=key)
    assert _answer(other, "start")["refused"] == "intent_changed"
    started = _envelope("server.stop", op="admin-job.start", nonce="n-hold", request_key="f" * 64)
    assert _answer(started, "start")["ok"] is True
    # A job holds the node now; the retry of the settled change still gets its answer.
    retry = _envelope("labs.set", inputs, nonce="n-retry", request_key=key)
    assert _answer(retry) == kept
    changed = _envelope("labs.set", {**inputs, "on": False}, nonce="n-changed", request_key=key)
    assert _answer(changed)["refused"] == "intent_changed"


@pytest.fixture
def member_runner(member, monkeypatch, tmp_path):
    """The member's own `ragon-admin admin-exec`, as the hop starts it."""
    import os

    child = tmp_path / "ragon-admin"
    child.write_text(
        f"#!{sys.executable}\n"
        "import sys\n"
        "from dreamference.admin.runner import AdminRunner\n"
        "assert sys.argv[1:] == ['admin-exec']\n"
        "sys.exit(AdminRunner.main())\n",
        encoding="utf-8",
    )
    child.chmod(0o700)
    repo = str(Path(__file__).resolve().parents[1])
    monkeypatch.setenv("PYTHONPATH", os.pathsep.join([repo, os.environ.get("PYTHONPATH", "")]))
    monkeypatch.setattr(Serve, "admin_executable", staticmethod(lambda: str(child)))
    monkeypatch.setattr(Hop, "hop_run", classmethod(REAL_HOP_RUN))
    monkeypatch.setattr(Hop, "_busy_holder", classmethod(lambda cls: Hop.hop_refused("busy_now")))


def test_a_member_answers_its_own_pick_list_over_the_signed_hop(member_runner):
    """The primary's web server asks for a member's choices; the member's own runner answers (#4273)."""
    (Path.home() / ".cache/huggingface/hub/models--org--big").mkdir(parents=True)

    answer = _answer(_envelope("choices", {"list": "model.list"}, nonce="models"))
    assert answer["ok"] is True, answer
    assert "org/big" in [item["id"] for item in answer["fields"]["items"]]

    for number, inputs in enumerate([{}, {"list": 7}, {"list": "model.list", "op": "job.start"}]):
        refused = _answer(_envelope("choices", inputs, nonce=f"bad-{number}"))
        assert refused["ok"] is False, inputs
    changed = _envelope("choices", {"list": "model.list"}, nonce="changed")
    changed["inputs"] = {"list": "node.jobs"}
    assert _answer(changed)["refused"] == "changed"
    # A pick list is read inline; it is never a job.
    start = _envelope("choices", {"list": "model.list"}, nonce="job", op="admin-job.start")
    assert _answer(start, verb="start")["ok"] is False


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no unreadable folders by mode")
@pytest.mark.parametrize(
    "folder", [".local/share/dreamference/models", ".cache/huggingface/hub"], ids=["own", "hub"]
)
def test_a_model_folder_that_a_member_cannot_read_is_no_empty_list(member_runner, folder):
    """An empty folder is a list without models; one that cannot be listed is an error (#4273)."""
    models = Path.home() / folder
    models.mkdir(parents=True)
    empty = _answer(_envelope("choices", {"list": "model.list"}, nonce="empty"))
    assert (empty["ok"], empty["fields"]["items"]) == (True, []), empty

    (models / "models--org--big").mkdir()
    models.chmod(0)
    try:
        with pytest.raises(PermissionError):
            list(models.iterdir())
        unread = _answer(_envelope("choices", {"list": "model.list"}, nonce="unread"))
        shown = _answer(_envelope("model.list", {}, nonce="shown"))
    finally:
        models.chmod(0o700)
    for answer in (unread, shown):
        assert answer["ok"] is False and not answer["fields"], answer
        assert f"~/{folder}" in answer["summary"] and "Permission denied" in answer["summary"]


@pytest.mark.parametrize("folder", [".local/share/dreamference/models", ".cache/huggingface/hub"])
def test_a_file_in_place_of_member_inventory_refuses_the_read(member_runner, folder):
    """Both the choices and the page must report the member's unreadable inventory."""
    models = Path.home() / folder
    models.parent.mkdir(parents=True, exist_ok=True)
    models.write_text("not a directory", encoding="utf-8")
    for action, inputs in (("choices", {"list": "model.list"}), ("model.list", {})):
        answer = _answer(_envelope(action, inputs, nonce=action))
        assert answer["ok"] is False and not answer["fields"], answer
        assert folder in answer["summary"]


def test_a_forge_that_does_not_answer_a_member_is_no_empty_list(member_runner):
    """A node without a Forge has no repositories; one whose Forge is silent says so (#4273)."""
    from dreamference.forge.forge_settings import ROLE_RECORD, ForgeSettings

    for number, name in enumerate(["forge.repos", "forge.local-repos"]):
        ForgeSettings.state_path().unlink(missing_ok=True)
        none = _answer(_envelope("choices", {"list": name}, nonce=f"none-{number}"))
        assert (none["ok"], none["fields"]["items"]) == (True, []), none
        ForgeSettings.update_state(role=ROLE_RECORD)
        unread = _answer(_envelope("choices", {"list": name}, nonce=f"silent-{number}"))
        assert unread["ok"] is False and "Forge" in unread["summary"], unread
