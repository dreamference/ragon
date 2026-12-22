"""The fleet file (Admin row A41, T34): encrypted, a wrong passphrase refused, import rebuilds."""

import base64
import json

import pytest

from dreamference.admin.fleet_file import (
    FORMAT,
    KDF,
    MAX_SCRYPT_N,
    MESSAGES,
    MIN_SCRYPT_N,
    NONCE_BYTES,
    SALT_BYTES,
    SCRYPT_P,
    SCRYPT_R,
    VERSION,
    FleetFile,
)

PASS = "correct horse battery"
STATE = {
    "settings": {"backup": {"every": "day"}},
    "nodes": [{"id": "n1"}, {"id": "n2"}],
    "placement": {"rules": [{"group": "dev", "node": "n1"}]},
    "accounts": [{"name": "ann", "hash": "pbkdf2$secret-hash"}],
}


def collectors():
    return {k: (lambda k=k: STATE[k]) for k in STATE}


def test_the_file_is_encrypted_and_holds_nothing_readable():
    blob = FleetFile.export(PASS, collectors(), accounts=True)
    assert json.loads(blob)["format"] == "ragon-fleet"
    # "n1" quoted, as the plain JSON holds it: two bare base64 characters turn up by chance in ~1 run in 10
    for word in (b'"n1"', b"pbkdf2", b"secret-hash", b"ann", PASS.encode()):
        assert word not in blob
    assert FleetFile.export(PASS, collectors(), accounts=True) != blob  # fresh salt and nonce


def test_accounts_only_when_asked():
    plain = FleetFile.open(FleetFile.export(PASS, collectors()), PASS)
    assert "accounts" not in plain and set(plain) == {"settings", "nodes", "placement"}


def test_a_wrong_passphrase_is_refused_and_nothing_is_applied():
    blob = FleetFile.export(PASS, collectors(), accounts=True)
    applied = []
    appliers = {k: (lambda v, k=k: applied.append(k)) for k in STATE}
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.wrong_passphrase"]):
        FleetFile.restore(blob, "another passphrase", appliers)
    assert applied == []


def test_a_changed_file_or_header_is_refused():
    doc = json.loads(FleetFile.export(PASS, collectors()))
    body = bytearray(base64.b64decode(doc["data"]))
    body[0] ^= 1
    bad = {**doc, "data": base64.b64encode(bytes(body)).decode()}
    with pytest.raises(ValueError, match="wrong or the file was changed"):
        FleetFile.open(json.dumps(bad).encode(), PASS)
    other = {**doc, "version": 1, "kdf": "scrypt", "salt": base64.b64encode(b"x" * 16).decode()}
    with pytest.raises(ValueError, match="wrong or the file was changed"):
        FleetFile.open(json.dumps(other).encode(), PASS)


@pytest.mark.parametrize("blob", [b"", b"not json", b"{}", b'{"format":"other"}', b"[1]"])
def test_other_files_are_not_fleet_files(blob):
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.not_a_fleet_file"]):
        FleetFile.open(blob, PASS)


def test_cost_parameters_from_the_file_are_pinned():
    doc = json.loads(FleetFile.export(PASS, collectors()))
    for bad_n in (2**30, MAX_SCRYPT_N * 2, MIN_SCRYPT_N // 2, MIN_SCRYPT_N + 2, True):
        bad_doc = {**doc, "n": bad_n}
        with pytest.raises(ValueError, match=MESSAGES["fleet.file.not_a_fleet_file"]):
            FleetFile.open(json.dumps(bad_doc).encode(), PASS)


def _seal_with_explicit_n(sections: dict, passphrase: str, n_cost: int) -> bytes:
    """Seals a v1 fleet file with an explicit scrypt `n` (e.g. v0.9.9.2's `2**15` or `MAX_SCRYPT_N`)."""
    import os
    from datetime import UTC, datetime

    from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

    salt, nonce = os.urandom(SALT_BYTES), os.urandom(NONCE_BYTES)
    header = {
        "format": FORMAT,
        "version": VERSION,
        "kdf": KDF,
        "n": n_cost,
        "r": SCRYPT_R,
        "p": SCRYPT_P,
        "salt": base64.b64encode(salt).decode("ascii"),
        "nonce": base64.b64encode(nonce).decode("ascii"),
    }
    aad = json.dumps(header, sort_keys=True, separators=(",", ":")).encode("ascii")
    plain = json.dumps(
        {"createdAt": datetime.now(UTC).isoformat(), "sections": sections},
        sort_keys=True,
    ).encode("utf-8")
    key = Scrypt(salt=salt, length=32, n=n_cost, r=SCRYPT_R, p=SCRYPT_P).derive(
        passphrase.encode("utf-8")
    )
    body = AESGCM(key).encrypt(nonce, plain, aad)
    return json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode("ascii")


def test_opens_v0992_fleet_file_sealed_with_old_scrypt_n_and_up_to_max() -> None:
    old_n = 2**15
    legacy_blob = _seal_with_explicit_n(STATE, PASS, old_n)
    assert json.loads(legacy_blob)["n"] == old_n
    assert FleetFile.open(legacy_blob, PASS) == STATE

    restored: dict[str, object] = {}

    def record(name: str):
        def apply(val: object) -> None:
            restored[name] = val

        return apply

    done = FleetFile.restore(legacy_blob, PASS, {k: record(k) for k in STATE})
    assert done == ["settings", "nodes", "placement", "accounts"]
    assert restored == STATE

    high_blob = _seal_with_explicit_n(STATE, PASS, MAX_SCRYPT_N)
    assert json.loads(high_blob)["n"] == MAX_SCRYPT_N
    assert FleetFile.open(high_blob, PASS) == STATE


def test_size_and_passphrase_limits():
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.passphrase_short"]):
        FleetFile.export("short", collectors())
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.too_large"]):
        FleetFile.open(b"x" * (16 * 1024 * 1024 + 1), PASS)


def test_import_on_a_fresh_mocked_primary_rebuilds_the_setup():
    blob = FleetFile.export(PASS, collectors(), accounts=True)
    fresh: dict = {}
    order: list[str] = []

    def put(name):
        def apply(value):
            order.append(name)
            fresh[name] = value

        return apply

    done = FleetFile.restore(blob, PASS, {k: put(k) for k in STATE})
    assert fresh == STATE
    assert done == order == ["settings", "nodes", "placement", "accounts"]


def test_a_passphrase_typed_decomposed_opens_a_file_sealed_composed():
    composed = "caf\u00e9 au lait nr1"
    decomposed = "cafe\u0301 au lait nr1"
    assert composed != decomposed
    blob = FleetFile.seal({"settings": {"a": 1}}, composed)
    assert FleetFile.open(blob, decomposed) == {"settings": {"a": 1}}


def test_a_deeply_nested_file_is_refused_not_crashed():
    blob = b"[" * 100000 + b"]" * 100000
    with pytest.raises(ValueError):
        FleetFile.open(blob, PASS)


def test_restore_refuses_when_a_section_has_no_applier_and_changes_nothing():
    blob = FleetFile.seal({"settings": {"a": 1}, "nodes": []}, PASS)
    applied = []
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.cannot_apply"]):
        FleetFile.restore(blob, PASS, {"settings": applied.append})
    assert applied == []


def test_a_file_sealed_by_0_9_10_opens_with_a_passphrase_that_is_not_normalised(monkeypatch):
    """0.9.10 keyed the file from the passphrase as typed; NFC folding must not lock it out."""
    import unicodedata

    from dreamference.admin import fleet_file

    typed = unicodedata.normalize("NFD", "caf\u00e9 horse battery staple")
    assert typed != unicodedata.normalize("NFC", typed)
    with monkeypatch.context() as legacy:
        legacy.setattr(fleet_file.unicodedata, "normalize", lambda _form, text: text)
        blob = FleetFile.seal(STATE, typed)
    assert FleetFile.open(blob, typed) == STATE
    with pytest.raises(ValueError):
        FleetFile.open(blob, "another passphrase entirely")
