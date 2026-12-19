"""Unit tests for dreamference.runner.vllm_readiness_waiter."""

import json
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest

from dreamference.runner import vllm_readiness_waiter as waiter_mod
from dreamference.runner.vllm_readiness_waiter import (
    GATE_CLOSED_STATE,
    HTTP_OK,
    VLLMReadinessWaiter,
)

HOST = "http://node-a.example.invalid:8000"


def _make_waiter(monkeypatch) -> tuple[VLLMReadinessWaiter, MagicMock]:
    manager = MagicMock()
    monkeypatch.setattr(waiter_mod, "VLLMServerManager", MagicMock(return_value=manager))
    return VLLMReadinessWaiter(config=SimpleNamespace(vllm_host=HOST, model="alias")), manager


def _urlopen_cm(status: int = HTTP_OK) -> MagicMock:
    cm = MagicMock()
    cm.__enter__.return_value = MagicMock(status=status)
    cm.__exit__.return_value = False
    return cm


def test_init_defaults_and_explicit_config(monkeypatch):
    default_cfg = SimpleNamespace(vllm_host=HOST, model="default-model")
    cfg_cls = MagicMock(return_value=default_cfg)
    mgr_cls = MagicMock()
    monkeypatch.setattr(waiter_mod, "DreamferenceConfig", cfg_cls)
    monkeypatch.setattr(waiter_mod, "VLLMServerManager", mgr_cls)

    assert VLLMReadinessWaiter().config is default_cfg
    cfg_cls.assert_called_once_with()
    mgr_cls.assert_called_once_with(host=HOST)

    explicit_cfg = SimpleNamespace(vllm_host="http://node-b.example.invalid:8000", model="m2")
    assert VLLMReadinessWaiter(config=explicit_cfg).config is explicit_cfg
    assert cfg_cls.call_count == 1
    mgr_cls.assert_called_with(host="http://node-b.example.invalid:8000")


def test_served_model_prefers_server_then_falls_back():
    manager = MagicMock()
    manager.get_models.return_value = ["org/served-first", "org/served-second"]
    with patch("dreamference.hardware.resolve_model_hf_repo") as resolve_repo:
        assert VLLMReadinessWaiter.served_model(manager, "alias") == "org/served-first"
        resolve_repo.assert_not_called()
    manager.get_models.assert_called_once_with(timeout=2.0)

    manager.get_models.return_value = []
    with patch("dreamference.hardware.resolve_model_hf_repo", return_value="org/repo-id") as res:
        assert VLLMReadinessWaiter.served_model(manager, "alias") == "org/repo-id"
        res.assert_called_once_with("alias")


def test_wait_ready_polls_and_sends_pre_warm_payload(monkeypatch, capsys):
    waiter, manager = _make_waiter(monkeypatch)
    manager.check_health.side_effect = [False, True, True]
    manager.get_models.return_value = ["org/served-model"]
    urlopen = MagicMock(side_effect=[_urlopen_cm(503), _urlopen_cm(HTTP_OK)])
    sleeps: list[float] = []
    monkeypatch.setattr(waiter_mod.urllib.request, "urlopen", urlopen)
    monkeypatch.setattr(waiter_mod.time, "sleep", sleeps.append)

    probes = [None, {"state": "open"}]
    with patch("dreamference.vllm_server.model_gate.ModelGate.probe", side_effect=probes) as probe:
        assert waiter.wait_for_vllm(poll_interval=0.25, max_wait=None) is True

    assert (probe.call_count, sleeps) == (2, [0.25, 0.25])
    req = urlopen.call_args.args[0]
    assert (req.full_url, req.get_header("Content-type")) == (
        f"{HOST}/v1/chat/completions",
        "application/json",
    )
    assert urlopen.call_args.kwargs["timeout"] == 10
    assert json.loads(req.data.decode("utf-8")) == {
        "model": "org/served-model",
        "messages": [{"role": "user", "content": "Ready?"}],
        "max_tokens": 1,
        "temperature": 0.0,
    }
    out = capsys.readouterr().out
    assert f"Waiting for local vLLM server at {HOST}" in out and ".." in out and "ready!" in out


@pytest.mark.parametrize("exc", [OSError("refused"), ValueError("bad url")])
def test_wait_closed_gate_and_pre_warm_errors(monkeypatch, capsys, exc):
    waiter, manager = _make_waiter(monkeypatch)
    manager.check_health.return_value = True
    manager.get_models.return_value = ["org/served-model"]
    monkeypatch.setattr(waiter_mod.urllib.request, "urlopen", MagicMock(side_effect=exc))
    gate = {"state": GATE_CLOSED_STATE, "message": "benchmark active on node-a"}
    with patch("dreamference.vllm_server.model_gate.ModelGate.probe", return_value=gate):
        assert waiter.wait_for_vllm(poll_interval=0.1, max_wait=10.0) is False
    assert "benchmark active on node-a" in capsys.readouterr().out


def test_wait_times_out(monkeypatch, capsys):
    waiter, manager = _make_waiter(monkeypatch)
    manager.check_health.return_value = False
    ticks = iter([10.0, 15.5])
    monkeypatch.setattr(waiter_mod.time, "monotonic", lambda: next(ticks))
    with patch("dreamference.vllm_server.model_gate.ModelGate.probe", return_value={}):
        assert waiter.wait_for_vllm(poll_interval=0.1, max_wait=5.0) is False
    out = capsys.readouterr().out
    assert (
        "Timed out waiting" in out and "5.0 seconds." in out and "ragon-admin server start" in out
    )


@pytest.mark.parametrize("exc", [KeyboardInterrupt(), SystemExit(1)])
def test_wait_cancelled(monkeypatch, capsys, exc):
    waiter, manager = _make_waiter(monkeypatch)
    manager.check_health.side_effect = exc
    assert waiter.wait_for_vllm() is False
    assert "Cancelled checking vLLM server." in capsys.readouterr().out
