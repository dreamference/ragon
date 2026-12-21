"""The `JoinTransport` protocol keeps the five calls a join makes (audit row 151 kept this contract)."""

from __future__ import annotations

import inspect
from typing import Any, get_type_hints

import pytest

from dreamference.node.join_transport import JoinTransport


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


def test_join_transport_rejects_construction() -> None:
    with pytest.raises(TypeError):
        JoinTransport()


def test_join_transport_rejects_runtime_instance_checks() -> None:
    with pytest.raises(TypeError):
        isinstance(object(), JoinTransport)
