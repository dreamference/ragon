"""Unit tests for `dreamference.accounts.accounts_device_entry`."""

from dataclasses import MISSING, asdict, fields, is_dataclass, replace
from typing import Any

import pytest

from dreamference.accounts.accounts_device_entry import DeviceEntry

REQUIRED_ARGS: dict[str, Any] = {
    "device_id": "deviceauth_0001",
    "device_code": "dev-code-0001",
    "user_code": "ABCD1234",
    "client_id": "ragon-cli",
    "shape": "standard",
    "expires_at": 1_700_000_900.0,
}

DEFAULT_OPTIONALS: dict[str, Any] = {
    "user": None,
    "denied": False,
    "last_poll": 0.0,
    "auth_code": None,
    "challenge": "",
    "verifier": "",
    "machine": "",
    "wrong": 0,
    "approved_at": 0.0,
    "created_at": 0.0,
    "home_hash": "",
    "origin": "",
    "company": False,
}


def make_entry(**overrides: Any) -> DeviceEntry:
    """Builds a `DeviceEntry` from neutral required defaults plus overrides."""
    return DeviceEntry(**{**REQUIRED_ARGS, **overrides})


def test_device_entry_dataclass_fields_and_required_order() -> None:
    assert is_dataclass(DeviceEntry)
    entry_fields = fields(DeviceEntry)
    assert [f.name for f in entry_fields] == [*REQUIRED_ARGS, *DEFAULT_OPTIONALS]
    required = [f.name for f in entry_fields if f.default is MISSING]
    assert required == list(REQUIRED_ARGS)
    assert all(f.default_factory is MISSING for f in entry_fields)
    for f in entry_fields[len(REQUIRED_ARGS) :]:
        assert f.default == DEFAULT_OPTIONALS[f.name]


def test_device_entry_positional_construction_and_default_attributes() -> None:
    entry = DeviceEntry(
        "deviceauth_0001",
        "dev-code-0001",
        "ABCD1234",
        "ragon-cli",
        "codex",
        1_700_000_600.0,
    )
    assert entry.device_id == "deviceauth_0001"
    assert entry.device_code == "dev-code-0001"
    assert entry.user_code == "ABCD1234"
    assert entry.client_id == "ragon-cli"
    assert entry.shape == "codex"
    assert entry.expires_at == 1_700_000_600.0
    for name, expected in DEFAULT_OPTIONALS.items():
        assert getattr(entry, name) == expected
    assert entry.user is None
    assert entry.auth_code is None
    assert entry.denied is False
    assert entry.company is False


@pytest.mark.parametrize("missing_key", list(REQUIRED_ARGS))
def test_device_entry_missing_required_argument_raises_type_error(missing_key: str) -> None:
    incomplete = {k: v for k, v in REQUIRED_ARGS.items() if k != missing_key}
    with pytest.raises(TypeError):
        DeviceEntry(**incomplete)


def test_device_entry_explicit_optional_values_and_asdict_round_trip() -> None:
    custom = {
        "shape": "home",
        "user": "account-01",
        "denied": True,
        "last_poll": 1_700_000_100.5,
        "auth_code": "auth-code-0001",
        "challenge": "challenge-s256",
        "verifier": "verifier-token",
        "machine": "workstation-01",
        "wrong": 2,
        "approved_at": 1_700_000_120.0,
        "created_at": 1_700_000_000.0,
        "home_hash": "hash-0001",
        "origin": "https://node.example.test",
        "company": True,
    }
    entry = make_entry(**custom)
    snapshot = asdict(entry)
    assert snapshot == {**REQUIRED_ARGS, **custom}
    assert DeviceEntry(**snapshot) == entry


def test_device_entry_mutation_equality_replace_and_repr() -> None:
    first = make_entry()
    second = make_entry()
    assert first == second
    assert "DeviceEntry(" in repr(first)
    assert "deviceauth_0001" in repr(first)
    first.wrong += 1
    first.machine = "workstation-02"
    first.user = "account-02"
    first.company = True
    assert first != second
    assert second.wrong == 0
    assert second.machine == ""
    updated = replace(second, wrong=1, machine="workstation-02", user="account-02", company=True)
    assert updated == first
