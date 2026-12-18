"""Unit tests for FleetTransport protocol contract and FleetBusyError export."""

from __future__ import annotations

import inspect
from collections.abc import Iterator, Mapping
from contextlib import AbstractContextManager, contextmanager
from typing import Any, Protocol, cast, get_type_hints

import pytest

from dreamference.admin import fleet_transport
from dreamference.admin.fleet_busy_error import FleetBusyError as DirectFleetBusyError
from dreamference.admin.fleet_transport import FleetBusyError, FleetTransport


class _InMemoryFleetTransport:
    """Minimal concrete implementation matching the FleetTransport structural contract."""

    def __init__(self, holder: str = "operator-1", since: str = "2026-01-01T00:00:00Z") -> None:
        self._holder = holder
        self._since = since
        self.held: dict[str, str] = {}
        self.calls: list[tuple[str, str, dict[str, Any]]] = []

    @contextmanager
    def lock(self, node: str, action: str) -> Iterator[None]:
        if node in self.held:
            raise FleetBusyError(self._holder, self.held[node], self._since)
        self.held[node] = action
        try:
            yield
        finally:
            self.held.pop(node, None)

    def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        payload = dict(inputs)
        self.calls.append((node, action, payload))
        return {
            "ok": True,
            "summary": f"{action} completed on {node}",
            "node": node,
            "inputs": payload,
        }


def _dispatch_locked(
    transport: FleetTransport,
    node: str,
    action: str,
    inputs: Mapping[str, Any],
) -> Mapping[str, Any]:
    with transport.lock(node, action):
        return transport.run(node, action, inputs)


def test_fleet_transport_protocol_shape_and_signatures() -> None:
    assert fleet_transport.FleetBusyError is DirectFleetBusyError
    assert Protocol in FleetTransport.__mro__
    assert getattr(FleetTransport, "_is_protocol", False) is True
    assert getattr(FleetTransport, "_is_runtime_protocol", False) is False

    with pytest.raises(TypeError):
        vars(fleet_transport)["FleetTransport"]()

    lock_sig = inspect.signature(FleetTransport.lock)
    assert tuple(lock_sig.parameters) == ("self", "node", "action")
    assert get_type_hints(FleetTransport.lock) == {
        "node": str,
        "action": str,
        "return": AbstractContextManager[None],
    }

    run_sig = inspect.signature(FleetTransport.run)
    assert tuple(run_sig.parameters) == ("self", "node", "action", "inputs")
    assert get_type_hints(FleetTransport.run) == {
        "node": str,
        "action": str,
        "inputs": Mapping[str, Any],
        "return": Mapping[str, Any],
    }

    stub = cast(FleetTransport, object())
    assert FleetTransport.lock(stub, "node-a", "node.ping") is None
    assert FleetTransport.run(stub, "node-a", "node.ping", {"address": "198.51.100.10"}) is None


def test_fleet_busy_error_records_holder_action_and_timestamp() -> None:
    error = FleetBusyError("operator-1", "service.restart", "2026-01-01T00:00:00Z")

    assert isinstance(error, RuntimeError)
    assert error.holder == "operator-1"
    assert error.running == "service.restart"
    assert error.since == "2026-01-01T00:00:00Z"
    assert str(error) == "operator-1 is running service.restart since 2026-01-01T00:00:00Z"


def test_concrete_transport_acquires_lock_and_returns_result_envelope() -> None:
    concrete = _InMemoryFleetTransport()
    inputs = {"address": "198.51.100.10", "timeout_seconds": 5}

    envelope = _dispatch_locked(concrete, "node-a", "node.ping", inputs)

    assert concrete.held == {}
    assert concrete.calls == [
        ("node-a", "node.ping", {"address": "198.51.100.10", "timeout_seconds": 5})
    ]
    assert envelope == {
        "ok": True,
        "summary": "node.ping completed on node-a",
        "node": "node-a",
        "inputs": {"address": "198.51.100.10", "timeout_seconds": 5},
    }


def test_concrete_transport_lock_contention_and_release_after_failure() -> None:
    concrete = _InMemoryFleetTransport(holder="operator-1", since="2026-01-01T00:00:00Z")
    transport: FleetTransport = concrete

    with transport.lock("node-a", "service.restart"):
        assert concrete.held == {"node-a": "service.restart"}

        with pytest.raises(FleetBusyError) as exc_info, transport.lock("node-a", "service.stop"):
            pytest.fail("contended lock must raise FleetBusyError before entering body")

        assert exc_info.value.holder == "operator-1"
        assert exc_info.value.running == "service.restart"
        assert exc_info.value.since == "2026-01-01T00:00:00Z"

        other = _dispatch_locked(transport, "node-b", "node.ping", {"address": "198.51.100.10"})
        assert other["ok"] is True
        assert concrete.held == {"node-a": "service.restart"}

    assert concrete.held == {}

    with (
        pytest.raises(RuntimeError, match="transport hop failed"),
        transport.lock("node-a", "service.restart"),
    ):
        assert concrete.held == {"node-a": "service.restart"}
        raise RuntimeError("transport hop failed")

    assert concrete.held == {}
    recovered = _dispatch_locked(transport, "node-a", "node.ping", {"address": "198.51.100.10"})
    assert recovered["ok"] is True
