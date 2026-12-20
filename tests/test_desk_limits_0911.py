"""desk_limits: win32 address-limit skip and handle_termination off the main thread."""

import importlib.util
import signal
import sys
import threading
import types
from pathlib import Path

import pytest

BIN = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin" / "desk_limits.py"


@pytest.fixture(scope="module")
def limits():
    spec = importlib.util.spec_from_file_location("desk_limits_under_test", BIN)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_address_limit_is_skipped_on_darwin_and_windows(limits, monkeypatch, platform):
    calls = []
    stub = types.SimpleNamespace(setrlimit=lambda *a: calls.append(a))
    monkeypatch.setitem(sys.modules, "resource", stub)
    monkeypatch.setattr(sys, "platform", platform)
    limits.apply_address_limit(1 << 30)
    assert calls == []


def test_address_limit_applies_on_linux(limits, monkeypatch):
    resource = pytest.importorskip("resource")
    calls = []
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(resource, "getrlimit", lambda _r: (resource.RLIM_INFINITY,) * 2)
    monkeypatch.setattr(resource, "setrlimit", lambda *a: calls.append(a))
    limits.apply_address_limit(1 << 30)
    assert calls == [(resource.RLIMIT_AS, (1 << 30, 1 << 30))]


def test_handle_termination_off_the_main_thread_installs_no_handler(limits):
    seen = {}

    def run():
        before = signal.getsignal(signal.SIGTERM)
        with limits.handle_termination():
            seen["inside"] = signal.getsignal(signal.SIGTERM) is before
        seen["done"] = True

    worker = threading.Thread(target=run)
    worker.start()
    worker.join(10)
    assert seen == {"inside": True, "done": True}


def test_handle_termination_on_the_main_thread_converts_sigterm_and_restores(limits):
    before = signal.getsignal(signal.SIGTERM)
    with limits.handle_termination():
        handler = signal.getsignal(signal.SIGTERM)
        assert handler is not before
        with pytest.raises(SystemExit) as raised:
            handler(signal.SIGTERM, None)
        assert raised.value.code == 128 + signal.SIGTERM
    assert signal.getsignal(signal.SIGTERM) is before
