"""Unit tests for `dreamference/accounts/accounts_forgejo_client.py`."""

import hashlib
from dataclasses import FrozenInstanceError
from unittest.mock import patch

import pytest

from dreamference.accounts import AccountsDevice, AccountsForgejoClient
from dreamference.accounts.accounts_forgejo_client import CLIENT_ID_PREFIX

BASE_URL = "http://127.0.0.1:3200"
CALLBACK = f"{BASE_URL}/forge/user/oauth2/ragon/callback"
ALT_CALLBACK = f"{BASE_URL}/user/oauth2/ragon/callback"


def test_register_mints_secret_and_hashes_it_into_tuple_backed_record():
    uris = [CALLBACK, ALT_CALLBACK]
    record, secret = AccountsForgejoClient.register("node-alpha", uris)
    uris.append(f"{BASE_URL}/extra")

    assert CLIENT_ID_PREFIX == "forgejo-"
    assert record.client_id == "forgejo-node-alpha"
    assert secret
    assert record.secret_hash != secret
    assert record.secret_hash == hashlib.sha256(secret.encode()).hexdigest()
    assert record.redirect_uris == (CALLBACK, ALT_CALLBACK)

    _, other_secret = AccountsForgejoClient.register("node-alpha", [CALLBACK])
    assert other_secret != secret


def test_register_uses_32_byte_token_urlsafe():
    fixed = "fixed-forgejo-secret-token"
    with patch(
        "dreamference.accounts.accounts_forgejo_client.secrets.token_urlsafe",
        return_value=fixed,
    ) as mint:
        record, secret = AccountsForgejoClient.register("node-1", [CALLBACK])

    mint.assert_called_once_with(32)
    assert secret == fixed
    assert record.secret_hash == hashlib.sha256(fixed.encode()).hexdigest()


def test_record_defaults_and_frozen_immutability():
    record = AccountsForgejoClient("forgejo-empty", "a" * 64)
    assert record.redirect_uris == ()
    assert not record.allows(CALLBACK)

    with pytest.raises(FrozenInstanceError):
        record.client_id = "forgejo-mutated"


def test_secret_matches_checks_sha256_via_compare_digest():
    record, secret = AccountsForgejoClient.register("node-2", [CALLBACK])

    assert record.secret_matches(secret)
    assert not record.secret_matches("")
    assert not record.secret_matches("wrong-secret")
    assert not record.secret_matches(f"{secret}-extra")
    assert not record.secret_matches(record.secret_hash)

    utf8_secret = "sëcrét-value"
    utf8_record = AccountsForgejoClient(
        "forgejo-utf8",
        hashlib.sha256(utf8_secret.encode()).hexdigest(),
        (CALLBACK,),
    )
    assert utf8_record.secret_matches(utf8_secret)

    with patch(
        "dreamference.accounts.accounts_forgejo_client.hmac.compare_digest",
        return_value=True,
    ) as compare:
        assert record.secret_matches("probe")
    compare.assert_called_once_with(
        hashlib.sha256(b"probe").hexdigest(),
        record.secret_hash,
    )


@pytest.mark.parametrize(
    "candidate",
    [
        "",
        f"{CALLBACK}/",
        f"{CALLBACK}?state=1",
        "https://127.0.0.1:3200/forge/user/oauth2/ragon/callback",
        "http://127.0.0.1:3201/forge/user/oauth2/ragon/callback",
        f"{BASE_URL}/other/callback",
    ],
)
def test_allows_matches_only_exact_registered_callbacks(candidate):
    record, _ = AccountsForgejoClient.register("node-3", [CALLBACK, ALT_CALLBACK])
    assert record.allows(CALLBACK)
    assert record.allows(ALT_CALLBACK)
    assert not record.allows(candidate)


def test_device_authorization_code_enforces_client_callbacks_and_secret():
    record, secret = AccountsForgejoClient.register("node-4", [CALLBACK])
    device = AccountsDevice(BASE_URL, f"{BASE_URL}/device", lambda: 1000.0, record)

    assert device.issue_forgejo_code("user-1", "forgejo-unknown", CALLBACK) is None
    assert device.issue_forgejo_code("user-1", record.client_id, f"{BASE_URL}/bad") is None

    bad_code = device.issue_forgejo_code("user-1", record.client_id, CALLBACK)
    assert bad_code is not None
    error, row = device.redeem(bad_code, record.client_id, CALLBACK, "", secret="wrong")
    assert error == "The client secret does not match."
    assert row is None

    ok_code = device.issue_forgejo_code("user-1", record.client_id, CALLBACK)
    assert ok_code is not None
    error, row = device.redeem(ok_code, record.client_id, CALLBACK, "", secret=secret)
    assert error is None
    assert row is not None and row.user == "user-1"
