"""The fleet file (Admin row A41, T34): encrypted, a wrong passphrase refused, import rebuilds."""

import base64
import json

import pytest

from dreamference.admin.fleet_file import MESSAGES, FleetFile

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
    doc["n"] = 2**30
    with pytest.raises(ValueError, match=MESSAGES["fleet.file.not_a_fleet_file"]):
        FleetFile.open(json.dumps(doc).encode(), PASS)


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
