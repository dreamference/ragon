"""The signing-key rollover (ENTERPRISE_AUTH §6.2): timetable, secondaries, refusal, upgrade."""

import argparse
import asyncio
import contextlib
import json
import os
import stat

import pytest

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin
from dreamference.accounts.accounts_key_set import (
    DAY_S,
    ENVELOPE_FILE,
    NEXT_FILE,
    NEXT_LEAD_S,
    RETIRE_AFTER_S,
    RETIRING_FILE,
    STATE_FILE,
    AccountsKeySet,
)
from dreamference.accounts.accounts_key_set_error import KeySetError
from dreamference.accounts.accounts_secondary import (
    JWKS_PATH,
    JWKS_REFRESH_S,
    JWKS_UNKNOWN_KID_S,
    AccountsSecondary,
)
from dreamference.vllm_server.model_gate_auth import ModelGateAuth

ISSUER = "https://box.local:8000"
USER = {"user_id": "u1", "username": "t-alice", "role": "admin"}


class Clock:
    def __init__(self):
        self.now = 1_800_000_000.0

    def __call__(self):
        return self.now

    def advance(self, seconds):
        self.now += seconds


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def lines():
    return []


@pytest.fixture
def jwt(tmp_path, clock, lines):
    made = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", ISSUER, "n", "box", clock, lines.append
    )
    os.utime(made.key_path, (clock.now, clock.now))  # the key began at the test's "now"
    return made


def keyset_at(path, clock, journal=None, fleet=None):
    """A key set whose first key began at the test's clock (the age of an upgraded key)."""
    first = AccountsKeySet(path, clock, journal, fleet)
    os.utime(path, (clock.now, clock.now))
    return first


def token(jwt, clock):
    return jwt.sign(jwt.claims(USER, "c", 1, "m", now=clock.now))


def listed_verifies(jwt, text):
    """Whether a listed key made the signature (the expiry is not looked at)."""
    return jwt.verified_claims(text, jwt.listed_key) is not None


def kids(jwt):
    return [key["kid"] for key in jwt.jwks()["keys"]]


def header_kid(text):
    return json.loads(AccountsJwt.b64url_decode(text.split(".")[0]))["kid"]


def test_a_next_key_is_listed_an_hour_before_it_signs(jwt, clock):
    first = jwt.kid
    status = jwt.keyset.rotate_now()
    nxt = status["next"]["kid"]
    assert kids(jwt) == [first, nxt]
    clock.advance(NEXT_LEAD_S - 1)
    assert header_kid(token(jwt, clock)) == first and jwt.kid == first
    clock.advance(1)
    assert header_kid(token(jwt, clock)) == nxt and jwt.kid == nxt


def test_the_overlap_verifies_both_keys_then_the_old_one_is_deleted(jwt, clock, tmp_path):
    first = jwt.kid
    jwt.keyset.rotate_now()
    nxt = jwt.keyset.status()["next"]["kid"]
    clock.advance(NEXT_LEAD_S - 100)
    old_token = token(jwt, clock)  # signed 100 s before the swap
    clock.advance(100)
    new_token = token(jwt, clock)
    assert kids(jwt) == [nxt, first]
    assert jwt.verify(old_token, now=clock.now) and jwt.verify(new_token, now=clock.now)
    state = tmp_path / "state"
    assert (state / RETIRING_FILE).exists()
    clock.advance(RETIRE_AFTER_S - 1)
    assert kids(jwt) == [nxt, first]
    clock.advance(1)
    assert kids(jwt) == [nxt] and not (state / RETIRING_FILE).exists()
    assert not listed_verifies(jwt, old_token)
    assert jwt.verify(token(jwt, clock), now=clock.now)
    assert new_token


def test_the_retiring_key_outlives_the_last_access_token_it_signed(jwt, clock):
    jwt.keyset.rotate_now()
    clock.advance(NEXT_LEAD_S - 1)
    last = token(jwt, clock)  # signed a second before the swap: valid for 3,600 s
    clock.advance(3598)  # its last valid second, long before the retiring key leaves
    assert jwt.verify(last, now=clock.now) is not None
    assert listed_verifies(jwt, last)
    clock.advance(RETIRE_AFTER_S - 3597)  # it leaves at the swap + 3,900 s
    assert not listed_verifies(jwt, last)


def test_every_key_file_is_0600_and_no_line_names_a_key(jwt, clock, lines, tmp_path):
    jwt.keyset.rotate_now()
    clock.advance(NEXT_LEAD_S)
    jwt.kid  # noqa: B018 - promotes
    for path in (tmp_path / "state").glob("*.pem"):
        if os.name == "nt":
            from dreamference.node.service_key import is_private_path

            assert is_private_path(path)
        else:
            assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert lines and not any("PRIVATE" in line for line in lines)
    assert [line.split()[1] for line in lines] == ["event=staged", "event=promoted"]


def test_rotate_and_retire_invalidates_old_access_tokens_at_once(jwt, clock, tmp_path):
    jwt.keyset.rotate_now()  # a staged key is discarded too
    old_token = token(jwt, clock)
    before = jwt.kid
    status = jwt.keyset.rotate_and_retire_now()
    assert (
        status["next"] is None and status["retiring"] is None and status["current"]["kid"] != before
    )
    assert kids(jwt) == [status["current"]["kid"]]
    assert jwt.verify(old_token, now=clock.now) is None
    assert jwt.verify(token(jwt, clock), now=clock.now)
    assert not (tmp_path / "state" / NEXT_FILE).exists()
    assert not (tmp_path / "state" / RETIRING_FILE).exists()


def test_upgrade_from_one_key_keeps_it_current_and_its_tokens_valid(tmp_path, clock):
    path = tmp_path / "signing-key.pem"
    legacy = AccountsJwt(path, ISSUER, "n", "box", clock)
    legacy_token = token(legacy, clock)
    for leftover in tmp_path.glob("signing-key*"):
        if leftover != path:
            leftover.unlink()  # what an older release left: the PEM alone
    pem = path.read_bytes()
    upgraded = AccountsJwt(path, ISSUER, "n", "box", clock)
    assert path.read_bytes() == pem and upgraded.kid == legacy.kid
    assert kids(upgraded) == [legacy.kid]
    assert upgraded.verify(legacy_token, now=clock.now) is not None
    assert upgraded.keyset.status()["auto_days"] == 90
    assert [item.name for item in tmp_path.iterdir()] == ["signing-key.pem"]  # nothing else yet


def test_an_automatic_rollover_starts_after_the_interval(jwt, clock):
    first = jwt.kid
    clock.advance(90 * DAY_S - 1)
    assert kids(jwt) == [first]
    clock.advance(1)
    assert len(kids(jwt)) == 2
    clock.advance(NEXT_LEAD_S)
    assert jwt.kid != first


def test_the_interval_is_30_to_365_days_or_off_with_a_reason(jwt, clock, lines):
    for bad in (29, 366):
        with pytest.raises(KeySetError):
            jwt.keyset.set_auto(bad)
    with pytest.raises(KeySetError):
        jwt.keyset.set_auto(None, "  ")
    jwt.keyset.set_auto(None, "managed by hand")
    assert "event=auto_set off reason=managed_by_hand" in lines[-1]
    clock.advance(400 * DAY_S)
    assert len(kids(jwt)) == 1
    jwt.keyset.set_auto(30)
    assert len(kids(jwt)) == 2


def test_a_second_rollover_waits_for_the_retiring_key_to_leave(jwt, clock):
    jwt.keyset.rotate_now()
    clock.advance(NEXT_LEAD_S)
    jwt.kid  # noqa: B018
    status = jwt.keyset.rotate_now()
    assert status["next"]["signs_at"] == status["retiring"]["deleted_at"]
    with pytest.raises(KeySetError, match="under way"):
        jwt.keyset.rotate_now()


def test_a_rollover_started_by_another_process_is_seen(jwt, tmp_path, clock):
    other = AccountsKeySet(tmp_path / "state" / "signing-key.pem", clock)
    other.rotate_now()
    assert len(kids(jwt)) == 2


def test_a_crash_between_the_swap_and_the_state_is_repaired(jwt, clock, tmp_path):
    jwt.keyset.rotate_now()
    state = tmp_path / "state"
    (state / "signing-key-next.pem").replace(state / "signing-key.pem")  # promoted, state stale
    again = AccountsJwt(state / "signing-key.pem", ISSUER, "n", "box", clock)
    assert len(kids(again)) == 1 and again.keyset.status()["next"] is None
    (state / RETIRING_FILE).write_bytes(b"cut")  # its copy did not reach the disk
    again = AccountsJwt(state / "signing-key.pem", ISSUER, "n", "box", clock)
    assert len(kids(again)) == 1 and again.keyset.status()["retiring"] is None


@contextlib.contextmanager
def full_disk():
    """The system itself stops every file at 100 bytes: a key's write ends in the middle."""
    resource = pytest.importorskip("resource")
    soft, hard = resource.getrlimit(resource.RLIMIT_FSIZE)
    resource.setrlimit(resource.RLIMIT_FSIZE, (100, hard))
    try:
        yield
    finally:
        resource.setrlimit(resource.RLIMIT_FSIZE, (soft, hard))


@pytest.mark.parametrize("which", ["signing", "envelope"])
def test_interrupted_first_key_write_can_be_retried(which, tmp_path, clock):
    current = tmp_path / "signing-key.pem"
    if which == "envelope":
        keyset_at(current, clock)
    target = current if which == "signing" else tmp_path / ENVELOPE_FILE

    def first():
        if which == "signing":
            keyset_at(current, clock)
        else:
            assert AccountsKeySet.ensure_envelope(current) == target

    with full_disk(), pytest.raises(OSError, match="File too large"):
        first()
    first()
    whole = target.read_bytes()
    assert AccountsKeySet.read_key(target).kid and stat.S_IMODE(target.stat().st_mode) == 0o600
    if which == "envelope":
        assert whole == current.read_bytes()
    first()
    assert target.read_bytes() == whole, "a valid key stays as it is"
    assert {path.name for path in tmp_path.iterdir()} == {current.name, target.name}


def test_an_interrupted_timetable_write_keeps_the_retiring_key_listed(jwt, clock):
    old = token(jwt, clock)
    jwt.keyset.rotate_now()
    clock.advance(NEXT_LEAD_S)
    blocked = jwt.keyset.dir / f"{STATE_FILE}.tmp"
    blocked.mkdir()  # the keys are swapped, then the timetable cannot be written
    with pytest.raises(IsADirectoryError):
        jwt.keyset.sync()
    blocked.rmdir()
    again = AccountsJwt(jwt.key_path, ISSUER, "n", "box", clock)
    for reader in (jwt, again):  # the running service and one that starts now
        assert reader.keyset.status()["retiring"]["kid"] == header_kid(old)
        assert header_kid(token(reader, clock)) == again.kid != header_kid(old)
        assert listed_verifies(reader, old)
    clock.advance(RETIRE_AFTER_S - 1)
    assert header_kid(old) in kids(again)
    clock.advance(1)
    assert kids(again) == kids(jwt) == [again.kid]
    assert not (jwt.keyset.dir / RETIRING_FILE).exists()


# ----- the fleet ---------------------------------------------------------------------------


def members(*pairs):
    return lambda: list(pairs)


def test_an_old_or_unknown_member_refuses_the_rollover_until_acknowledged(tmp_path, clock, lines):
    fleet = [("a", "0.9.11"), ("b", "0.9.10"), ("c", None)]
    keyset = keyset_at(tmp_path / "k.pem", clock, lines.append, lambda: fleet)
    with pytest.raises(KeySetError, match=r"b \(0.9.10\), c \(release unknown\)"):
        keyset.rotate_now()
    with pytest.raises(KeySetError):
        keyset.rotate_and_retire_now()
    assert keyset.status()["next"] is None
    keyset.rotate_now(acknowledge=True)
    assert keyset.status()["next"] is not None
    assert any("acknowledged_old_members" in line for line in lines)


def test_a_fleet_of_new_releases_is_allowed(tmp_path, clock):
    fleet = [("a", "0.9.11"), ("b", "0.9.12-rc.1"), ("c", "1.0.0")]
    keyset_at(tmp_path / "k.pem", clock, None, lambda: fleet).rotate_now()


def test_the_automatic_rollover_is_refused_and_retried_hourly(tmp_path, clock, lines):
    fleet = [("b", "0.9.10")]
    keyset = keyset_at(tmp_path / "k.pem", clock, lines.append, lambda: fleet)
    clock.advance(91 * DAY_S)
    assert keyset.status()["next"] is None
    refused = [line for line in lines if "auto_rollover_refused" in line]
    assert len(refused) == 1
    keyset.status()
    assert len([line for line in lines if "auto_rollover_refused" in line]) == 1
    fleet[:] = [("b", "0.9.11")]
    clock.advance(3601)
    assert keyset.status()["next"] is not None


def test_the_command_prints_json_and_refuses_with_a_reason(tmp_path, clock, capsys):
    keyset = keyset_at(tmp_path / "k.pem", clock, None, members(("b", "0.9.9")))
    parser = argparse.ArgumentParser()
    AccountsKeyAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    assert AccountsKeyAdmin.run(parser.parse_args(["signing-key", "rotate", "--json"]), keyset) == 1
    assert "cannot re-read" in json.loads(capsys.readouterr().out)["error"]
    args = parser.parse_args(["signing-key", "rotate", "--acknowledge-old-members", "--json"])
    assert AccountsKeyAdmin.run(args, keyset) == 0
    assert json.loads(capsys.readouterr().out)["next"]["kid"]
    assert AccountsKeyAdmin.run(parser.parse_args(["signing-key", "auto", "off"]), keyset) == 1


# ----- a secondary ---------------------------------------------------------------------------


class Primary:
    """The primary's `/.well-known/jwks.json`, counting reads."""

    def __init__(self, jwt):
        self.jwt = jwt
        self.reads = 0
        self.down = False

    def __call__(self, method, url, headers, body):
        assert url.endswith(JWKS_PATH)
        self.reads += 1
        if self.down:
            raise OSError("down")
        return 200, self.jwt.jwks()


@pytest.fixture
def pair(jwt, clock):
    primary = Primary(jwt)
    secondary = AccountsSecondary("https://p:8000", transport=primary, clock=clock)
    return secondary, primary


def held(secondary, kid=None):
    path = JWKS_PATH + (f"?kid={kid}" if kid else "")
    return [key["kid"] for key in secondary.handle("GET", path, {}, b"")[2]["keys"]]


def test_an_unknown_kid_makes_one_refetch_and_the_token_then_verifies(jwt, clock, pair):
    secondary, primary = pair
    assert held(secondary) == [jwt.kid]
    jwt.keyset.rotate_and_retire_now()  # the primary now signs with a key the secondary lacks
    fresh = token(jwt, clock)
    clock.advance(JWKS_UNKNOWN_KID_S)
    document = secondary.handle("GET", f"{JWKS_PATH}?kid={header_kid(fresh)}", {}, b"")[2]
    assert primary.reads == 2
    keys = {key["kid"] for key in document["keys"]}
    assert header_kid(fresh) in keys
    claims = ModelGateAuth.verify_jwt(fresh, document, ISSUER, now=clock.now)
    assert claims is not None and claims["sub"] == "u1"


def test_the_refetch_on_an_unknown_kid_is_bounded_to_once_a_minute(jwt, clock, pair):
    secondary, primary = pair
    held(secondary)
    clock.advance(10)
    for _ in range(20):
        assert held(secondary, "no-such-kid")
    assert primary.reads == 2  # one read for the first unknown key id, none for the other 19
    clock.advance(JWKS_UNKNOWN_KID_S - 1)
    for _ in range(20):
        held(secondary, "no-such-kid")
    assert primary.reads == 2
    clock.advance(1)
    for _ in range(20):
        held(secondary, "no-such-kid")
    assert primary.reads == 3


def test_the_key_set_is_re_read_every_hour_and_kept_when_the_primary_is_down(jwt, clock, pair):
    secondary, primary = pair
    first = jwt.kid
    held(secondary)
    jwt.keyset.rotate_now()
    clock.advance(JWKS_REFRESH_S - 1)
    assert held(secondary) == [first] and primary.reads == 1
    clock.advance(1)
    assert len(held(secondary)) == 2 and primary.reads == 2
    primary.down = True
    clock.advance(JWKS_REFRESH_S)
    assert len(held(secondary)) == 2 and primary.reads == 3  # the read failed: the set is kept
    assert len(held(secondary)) == 2 and primary.reads == 3  # and not hammered


def test_a_bearer_with_an_unknown_kid_refreshes_the_set(jwt, clock, pair):
    secondary, primary = pair
    held(secondary)
    jwt.keyset.rotate_and_retire_now()
    clock.advance(JWKS_UNKNOWN_KID_S)
    secondary.note_token(token(jwt, clock))
    assert primary.reads == 2 and jwt.kid in held(secondary)


def test_the_gate_names_the_unknown_kid_when_it_re_reads(jwt, clock):
    asked = []

    class Gate(ModelGateAuth):
        async def fetch(self, target, bearer=None):
            asked.append(target)
            return 200, ({"issuer": ISSUER} if "openid" in target else jwt.jwks())

    gate = Gate(None, ("127.0.0.1", 1))
    asyncio.run(gate.keys(token(jwt, clock)))
    jwt.keyset.rotate_and_retire_now()
    fresh = token(jwt, clock)
    asked.clear()
    asyncio.run(gate.keys(fresh))
    assert asked[0] == f"/.well-known/jwks.json?kid={header_kid(fresh)}"


def test_an_old_member_is_one_that_does_not_advertise_the_release():
    assert not AccountsKeySet.can_reread(None) and not AccountsKeySet.can_reread("0.9.10")
    assert not AccountsKeySet.can_reread("garbage")
    assert AccountsKeySet.can_reread("0.9.11-dev.3") and AccountsKeySet.can_reread("0.10.0")


def test_the_gate_re_reads_an_unknown_kid_inside_its_cache_and_at_most_once_a_minute(
    jwt, clock, monkeypatch
):
    now = [1000.0]
    monkeypatch.setattr("dreamference.vllm_server.model_gate_auth.time.monotonic", lambda: now[0])
    reads = []

    class Gate(ModelGateAuth):
        async def fetch(self, target, bearer=None):
            if "jwks" in target:
                reads.append(target)
            return 200, ({"issuer": ISSUER} if "openid" in target else jwt.jwks())

    gate = Gate(None, ("127.0.0.1", 1))
    old = token(jwt, clock)
    asyncio.run(gate.keys(old))
    jwt.keyset.rotate_and_retire_now()
    fresh = token(jwt, clock)
    now[0] += 1  # a client refreshed and retried a second later: still inside the 60 s cache
    document, _issuer = asyncio.run(gate.keys(fresh))
    assert header_kid(fresh) in {key["kid"] for key in document["keys"]}
    assert reads[-1].endswith(f"?kid={header_kid(fresh)}") and len(reads) == 2
    for _ in range(20):  # a flood of made-up key ids costs one read a minute
        asyncio.run(gate.keys(forged_kid_token("nobody")))
    assert len(reads) == 2
    now[0] += 60
    asyncio.run(gate.keys(forged_kid_token("nobody")))
    assert len(reads) == 3


def test_the_first_unknown_kid_after_startup_or_an_hourly_read_is_re_read_at_once(jwt, clock, pair):
    secondary, primary = pair
    held(secondary)  # the first read, at the clock's "now"
    jwt.keyset.rotate_and_retire_now()
    fresh = token(jwt, clock)
    document = secondary.handle("GET", f"{JWKS_PATH}?kid={header_kid(fresh)}", {}, b"")[2]
    assert primary.reads == 2 and header_kid(fresh) in {key["kid"] for key in document["keys"]}
    for _ in range(5):  # the bound counts unknown-kid reads, not every read
        held(secondary, "no-such-kid")
    assert primary.reads == 2
    clock.advance(JWKS_REFRESH_S)
    held(secondary)  # the hourly read
    assert primary.reads == 3
    jwt.keyset.rotate_and_retire_now()
    held(secondary, header_kid(token(jwt, clock)))  # right after the hourly read
    assert primary.reads == 4


def test_a_leftover_new_key_file_does_not_block_rotate_and_retire(jwt, tmp_path):
    (tmp_path / "state" / "signing-key-new.pem").write_bytes(b"left by an interrupted attempt")
    before = jwt.kid
    assert jwt.keyset.rotate_and_retire_now()["current"]["kid"] != before
    assert not (tmp_path / "state" / "signing-key-new.pem").exists()


def forged_kid_token(kid):
    head = AccountsJwt.b64url(json.dumps({"alg": "RS256", "kid": kid}).encode())
    return f"{head}.e30.AAAA"


def test_an_upgraded_old_key_meets_the_old_member_refusal_and_the_audit_at_startup(
    tmp_path, monkeypatch
):
    from dreamference.accounts import AccountsService, AccountsStore
    from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin

    audit: list[str] = []
    store = AccountsStore(
        tmp_path / "a" / "accounts.db", primary_name="box", audit_sink=audit.append
    )
    key = tmp_path / "a" / "signing-key.pem"
    AccountsKeySet(key)  # what an older release left: one PEM, 200 days old
    old = key.stat().st_mtime - 200 * DAY_S
    os.utime(key, (old, old))
    monkeypatch.setattr(
        AccountsKeyAdmin, "paired_members", staticmethod(lambda: [("laggard", "0.9.10")])
    )
    oauth = AccountsService.build(store)
    assert len(oauth.signer.jwks()["keys"]) == 1  # the automatic rollover was refused
    assert not (tmp_path / "a" / NEXT_FILE).exists()
    assert any("auto_rollover_refused" in line and "laggard" in line for line in audit)
    oauth.signer.keyset.members = lambda: [("laggard", "0.9.11")]  # it was upgraded meanwhile
    oauth.signer.keyset.retry_at = 0.0
    assert len(oauth.signer.jwks()["keys"]) == 2
    assert any("event=staged" in line for line in audit)
