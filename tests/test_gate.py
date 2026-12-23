"""`scripts/ask_evals/askevals/gate.py`: the suite's hold on the model gate, with a fake gate."""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

_PATH = Path(__file__).resolve().parents[1] / "scripts" / "ask_evals" / "askevals" / "gate.py"
_SPEC = importlib.util.spec_from_file_location("askevals_gate_under_test", _PATH)
assert _SPEC is not None and _SPEC.loader is not None
gate = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(gate)


class FakeGate:
    """Records what the hold writes and clears."""

    def __init__(self, fail: bool = False) -> None:
        self.records: list[dict] = []
        self.cleared: list[str] = []
        self.fail = fail

    def write_run(self, record: dict) -> None:
        if self.fail:
            raise OSError("node-a unreachable: example.invalid")
        self.records.append(record)

    def clear_run(self, hold_id: str) -> None:
        self.cleared.append(hold_id)


def test_record_without_progress_has_no_eta() -> None:
    hold = gate.GateHold("night-a", 10, gate=FakeGate())
    record = hold.record()
    assert record["run"] == "ask-evals"
    assert record["label"] == "night-a"
    assert record["done"] == 0
    assert record["total"] == 10
    assert record["eta_s"] is None
    assert record["id"] == hold.id


def test_default_network_is_the_no_client_network() -> None:
    hold = gate.GateHold("night-a", 1, gate=FakeGate())
    assert hold.networks == [gate.NO_CLIENT_NETWORK]
    assert gate.NO_CLIENT_NETWORK == "192.0.2.0/24"


def test_custom_networks_are_kept_and_empty_falls_back() -> None:
    assert gate.GateHold("x", 1, FakeGate(), ["10.0.0.0/8"]).networks == ["10.0.0.0/8"]
    assert gate.GateHold("x", 1, FakeGate(), []).networks == [gate.NO_CLIENT_NETWORK]


def test_ids_are_unique_hex() -> None:
    first = gate.GateHold("x", 1, FakeGate())
    second = gate.GateHold("x", 1, FakeGate())
    assert first.id != second.id
    assert len(first.id) == 16
    int(first.id, 16)


def test_eta_follows_progress(monkeypatch: pytest.MonkeyPatch) -> None:
    hold = gate.GateHold("x", 4, gate=FakeGate())
    monkeypatch.setattr(gate.time, "time", lambda: hold.started + 100.0)
    hold.advance()
    assert hold.done == 1
    assert hold.record()["eta_s"] == 300
    hold.advance()
    assert hold.record()["eta_s"] == 100


def test_context_writes_first_record_and_clears_on_exit() -> None:
    fake = FakeGate()
    with gate.GateHold("night-a", 3, gate=fake) as hold:
        assert len(fake.records) == 1
        assert fake.records[0]["id"] == hold.id
        assert hold._thread.is_alive()
    assert fake.cleared == [hold.id]
    assert not hold._thread.is_alive()


def test_exit_clears_even_when_the_body_raises() -> None:
    fake = FakeGate()
    with pytest.raises(RuntimeError), gate.GateHold("x", 1, gate=fake) as hold:
        raise RuntimeError("boom")
    assert fake.cleared == [hold.id]


def test_beat_refreshes_until_stopped_and_swallows_errors(monkeypatch: pytest.MonkeyPatch) -> None:
    fake = FakeGate()
    hold = gate.GateHold("x", 1, gate=fake)
    waits = iter([False, False, True])
    monkeypatch.setattr(hold._stop, "wait", lambda _t: next(waits))
    hold._beat()
    assert len(fake.records) == 2
    failing = gate.GateHold("x", 1, gate=FakeGate(fail=True))
    waits = iter([False, True])
    monkeypatch.setattr(failing._stop, "wait", lambda _t: next(waits))
    failing._beat()
