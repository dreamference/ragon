"""The Admin envelope key never rolls with the JWT key set (ENTERPRISE_AUTH §6.2)."""

import base64
import json
import os
import time

import pytest
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding

from dreamference.accounts.accounts_envelope_jwt import AccountsEnvelopeJwt
from dreamference.accounts.accounts_jwt import KEY_FILE, AccountsJwt
from dreamference.accounts.accounts_key_set import DAY_S, ENVELOPE_FILE, NEXT_LEAD_S, STATE_FILE
from dreamference.accounts.accounts_key_set_error import KeySetError
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node.move_primary import FILES, MovePrimary
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_settings import NodeSettings

CLAIMS = {"iss": "", "op": "admin-action", "exp": 4_000_000_000}


class Clock:
    now = 1_800_000_000.0

    def __call__(self):
        return self.now


def pin_of(der: bytes):
    return serialization.load_der_public_key(der)


def verifies(pin, token: str) -> bool:
    head, body, signature = token.split(".")
    try:
        pin.verify(
            AccountsJwt.b64url_decode(signature),
            f"{head}.{body}".encode(),
            padding.PKCS1v15(),
            hashes.SHA256(),
        )
    except Exception:  # noqa: BLE001
        return False
    return True


def der(signer) -> bytes:
    return signer.public.public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )


@pytest.fixture
def folder(tmp_path):
    return tmp_path / "accounts"


def test_an_upgrade_copies_the_signing_key_so_every_existing_pin_verifies(folder):
    old = AccountsJwt(folder / KEY_FILE, "")  # what an older release left, and members pinned
    pin = pin_of(der(old))
    envelope = AccountsEnvelopeJwt.open(folder, "")
    assert (folder / ENVELOPE_FILE).read_bytes() == (folder / KEY_FILE).read_bytes()
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(folder / ENVELOPE_FILE)
    else:
        assert oct((folder / ENVELOPE_FILE).stat().st_mode & 0o777) == "0o600"
    assert verifies(pin, envelope.sign(dict(CLAIMS)))


def test_the_envelope_still_verifies_for_old_pins_after_rotate_and_retire(folder):
    clock = Clock()
    jwt = AccountsJwt(folder / KEY_FILE, "", clock=clock)
    pin = pin_of(der(AccountsEnvelopeJwt.open(folder, "")))
    jwt.keyset.rotate_and_retire_now()
    jwt.keyset.rotate_now()
    clock.now += NEXT_LEAD_S
    assert jwt.kid != AccountsEnvelopeJwt.open(folder, "").kid
    assert verifies(pin, AccountsEnvelopeJwt.open(folder, "").sign(dict(CLAIMS)))
    assert not verifies(pin, jwt.sign(dict(CLAIMS)))  # the JWT key did move


def test_the_envelope_key_has_no_rollover_not_even_an_automatic_one(folder):
    clock = Clock()
    envelope = AccountsEnvelopeJwt.open(folder, "")
    os.utime(folder / ENVELOPE_FILE, (clock.now - 400 * DAY_S,) * 2)
    again = AccountsEnvelopeJwt(folder / ENVELOPE_FILE, "", clock=clock)
    assert again.kid == envelope.kid and len(again.jwks()["keys"]) == 1
    with pytest.raises(KeySetError):
        again.keyset.rotate_now()
    with pytest.raises(KeySetError):
        again.keyset.rotate_and_retire_now()
    assert sorted(item.name for item in folder.iterdir()) == [ENVELOPE_FILE]


def test_a_pairing_after_a_rollover_pins_the_envelope_key(monkeypatch):
    monkeypatch.setattr(
        "dreamference.node.node_admin_runtime.NodeIdentity.read", classmethod(lambda cls: "primary")
    )
    NodeSettings.set_self_primary()
    folder = AccountsStore.default_path().parent
    jwt = AccountsJwt(folder / KEY_FILE, "")
    before = NodeAdminRuntime.pairing_key("ssh-ed25519 synthetic sample", "member")
    jwt.keyset.rotate_and_retire_now()
    after = NodeAdminRuntime.pairing_key("ssh-ed25519 synthetic sample", "member")
    assert before == after
    pinned = base64.b64decode(after.rsplit(":", 1)[1])
    assert pinned == der(AccountsEnvelopeJwt.open(folder, ""))
    assert pinned != der(jwt)


def test_the_move_snapshots_the_whole_key_set_and_the_envelope_key():
    names = {"signingKey", "jwtNext", "jwtRetiring", "jwtState", "envelopeKey"}
    assert names <= set(FILES) and names <= set(MovePrimary.paths())
    assert json.dumps(sorted(names))  # a plain list of names the snapshot step accepts


def test_a_rollover_copies_the_envelope_key_first_when_an_upgrade_has_not_yet(folder):
    jwt = AccountsJwt(folder / KEY_FILE, "")
    pin = pin_of(der(jwt))
    assert not (folder / ENVELOPE_FILE).exists()
    jwt.keyset.rotate_and_retire_now()
    assert verifies(pin, AccountsEnvelopeJwt.open(folder, "").sign(dict(CLAIMS)))


def test_a_move_relay_on_the_old_primary_writes_no_file(folder):
    AccountsJwt(folder / KEY_FILE, "")
    before = sorted(item.name for item in folder.iterdir())
    AccountsEnvelopeJwt.open(folder, "", create=False).sign(dict(CLAIMS))
    assert sorted(item.name for item in folder.iterdir()) == before


def test_the_envelope_signer_never_promotes_the_jwt_rollover(folder):
    main = AccountsJwt(folder / KEY_FILE, "")
    envelope = AccountsEnvelopeJwt.open(folder, "")
    pinned = (folder / ENVELOPE_FILE).read_bytes()
    main.keyset.rotate_now(acknowledge=True)
    state = json.loads((folder / STATE_FILE).read_text())
    state["next"]["sign_at"] = time.time() - 10  # the hour has passed
    (folder / STATE_FILE).write_text(json.dumps(state))
    envelope.sign({"exp": 4_000_000_000})  # the Admin process signs first
    assert (folder / ENVELOPE_FILE).read_bytes() == pinned
