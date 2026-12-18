"""Unit tests for dreamference.node.join_transport."""

from __future__ import annotations

import inspect
from typing import Any, get_type_hints
from unittest.mock import create_autospec

import pytest

from dreamference.node.join_transport import JoinTransport


class _FakeJoinTransport(JoinTransport):
    """In-memory JoinTransport implementation for testing the five-step join contract."""

    def __init__(
        self,
        grants: dict[str, dict[str, Any]] | None = None,
        *,
        pair_ok: bool = True,
        sync_ok: bool = True,
    ) -> None:
        self._grants = grants or {}
        self._pair_ok = pair_ok
        self._sync_ok = sync_ok
        self.paired_grant: dict[str, Any] | None = None
        self.primary_id: str | None = None
        self.synced_models: list[str | None] = []

    def redeem(self, code: str) -> dict[str, Any] | None:
        if not code:
            return None
        grant = self._grants.get(code)
        return dict(grant) if grant is not None else None

    def pair(self, grant: dict[str, Any]) -> bool:
        if not self._pair_ok or not grant.get("node_id"):
            return False
        self.paired_grant = dict(grant)
        return True

    def set_primary(self, node_id: str) -> None:
        self.primary_id = node_id

    def sync_model(self, model: str | None) -> bool:
        if not self._sync_ok:
            return False
        self.synced_models.append(model)
        return True

    def check(self) -> bool:
        return self.paired_grant is not None and self.primary_id == self.paired_grant.get("node_id")


def test_protocol_cannot_be_instantiated_or_used_with_isinstance() -> None:
    proto: Any = JoinTransport
    assert getattr(JoinTransport, "_is_protocol", False) is True
    assert getattr(JoinTransport, "_is_runtime_protocol", False) is False
    with pytest.raises(TypeError):
        proto()
    fake = _FakeJoinTransport()
    with pytest.raises(TypeError):
        isinstance(fake, proto)


def test_protocol_method_signatures_and_type_hints() -> None:
    expected_params = {
        "redeem": ["self", "code"],
        "pair": ["self", "grant"],
        "set_primary": ["self", "node_id"],
        "sync_model": ["self", "model"],
        "check": ["self"],
    }
    for name, params in expected_params.items():
        method = getattr(JoinTransport, name)
        assert list(inspect.signature(method).parameters) == params

    assert get_type_hints(JoinTransport.redeem) == {"code": str, "return": dict[str, Any] | None}
    assert get_type_hints(JoinTransport.pair) == {"grant": dict[str, Any], "return": bool}
    assert get_type_hints(JoinTransport.set_primary) == {"node_id": str, "return": type(None)}
    assert get_type_hints(JoinTransport.sync_model) == {"model": str | None, "return": bool}
    assert get_type_hints(JoinTransport.check) == {"return": bool}


def test_protocol_stub_bodies_and_autospec_arity() -> None:
    dummy = _FakeJoinTransport()
    assert JoinTransport.redeem(dummy, "CODE-1") is None
    assert JoinTransport.pair(dummy, {"node_id": "node-a"}) is None
    assert JoinTransport.set_primary(dummy, "node-a") is None
    assert JoinTransport.sync_model(dummy, None) is None
    assert JoinTransport.check(dummy) is None

    mock_transport = create_autospec(JoinTransport, instance=True)
    mock_transport.redeem.return_value = {"node_id": "node-a", "host": "node-a.example.invalid"}
    assert mock_transport.redeem("CODE-1") == {
        "node_id": "node-a",
        "host": "node-a.example.invalid",
    }
    with pytest.raises(TypeError):
        mock_transport.redeem()


def test_happy_path_join_sequence_and_none_model() -> None:
    grant_data = {"node_id": "node-a", "name": "node-a.example.invalid", "model": None}
    transport: JoinTransport = _FakeJoinTransport({"CODE-OK": grant_data})

    grant = transport.redeem("CODE-OK")
    assert grant == grant_data
    assert transport.check() is False
    assert transport.pair(grant) is True
    assert transport.set_primary("node-a") is None
    assert transport.sync_model(grant["model"]) is True
    assert transport.check() is True


def test_join_edge_cases_rejected_code_and_failed_steps() -> None:
    transport = _FakeJoinTransport(
        {"CODE-BAD-GRANT": {"name": "node-b.example.invalid"}},
        pair_ok=True,
        sync_ok=False,
    )
    assert transport.redeem("") is None
    assert transport.redeem("UNKNOWN") is None
    bad_grant = transport.redeem("CODE-BAD-GRANT")
    assert bad_grant is not None
    assert transport.pair(bad_grant) is False
    assert transport.sync_model("model-v1") is False
    transport.set_primary("node-b")
    assert transport.check() is False
