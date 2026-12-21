"""EnterpriseSecretBox: key file creation, sealing bound to a purpose, and damaged input."""

import base64
import os
import stat

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_secret_box import (
    NONCE_BYTES,
    SECRET_KEY_BYTES,
    EnterpriseSecretBox,
)
from dreamference.node.service_key import is_private_path


def _assert_private(path):
    if os.name == "nt":
        assert is_private_path(path)
    else:
        assert stat.S_IMODE(path.stat().st_mode) == 0o600


def test_the_key_is_made_on_first_use_with_mode_0600(tmp_path):
    path = tmp_path / "sub" / "secret.key"
    box = EnterpriseSecretBox(path)
    assert not path.exists()
    key = box.key()
    assert len(key) == SECRET_KEY_BYTES
    _assert_private(path)
    assert box.key() == key
    assert [p.name for p in path.parent.iterdir()] == ["secret.key"]


def test_a_loose_mode_is_tightened_and_a_damaged_key_is_refused(tmp_path):
    path = tmp_path / "k"
    path.write_bytes(b"short")
    path.chmod(0o644)
    with pytest.raises(EnterpriseError):
        EnterpriseSecretBox(path).key()
    _assert_private(path)


def test_seal_and_open_round_trip_with_fresh_nonces(tmp_path):
    box = EnterpriseSecretBox(tmp_path / "k")
    a, b = box.seal("sécret", "client-secret"), box.seal("sécret", "client-secret")
    assert a != b and "sécret" not in a
    assert box.open(a, "client-secret") == box.open(b, "client-secret") == "sécret"


def test_a_sealed_value_cannot_be_moved_to_another_purpose(tmp_path):
    box = EnterpriseSecretBox(tmp_path / "k")
    sealed = box.seal("x", "refresh-token")
    with pytest.raises(EnterpriseError):
        box.open(sealed, "client-secret")


def test_another_key_or_damaged_text_cannot_open(tmp_path):
    sealed = EnterpriseSecretBox(tmp_path / "a").seal("x", "p")
    other = EnterpriseSecretBox(tmp_path / "b")
    raw = bytearray(base64.b64decode(sealed))
    raw[-1] ^= 1
    for bad in (sealed, base64.b64encode(bytes(raw)).decode(), "not base64!!", ""):
        with pytest.raises(EnterpriseError):
            other.open(bad, "p")
    box = EnterpriseSecretBox(tmp_path / "a")
    with pytest.raises(EnterpriseError):
        box.open(base64.b64encode(bytes(raw)).decode(), "p")
    with pytest.raises(EnterpriseError):
        box.open(base64.b64encode(b"\0" * (NONCE_BYTES - 1)).decode(), "p")


def test_two_threads_making_the_key_at_once_do_not_collide(tmp_path, monkeypatch):
    box = EnterpriseSecretBox(tmp_path / "enterprise-secret.key")
    real = os.urandom
    keys: list[bytes] = []

    def urandom(count: int) -> bytes:
        # The second thread arrives while the first has made its file and not yet linked it.
        if not keys:
            keys.append(b"")
            keys.append(box.key())
        return real(count)

    monkeypatch.setattr(os, "urandom", urandom)
    first = box.key()
    assert first == keys[1]
    assert not list(tmp_path.glob("*.new"))
