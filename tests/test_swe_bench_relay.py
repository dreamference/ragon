"""Unit tests for `dreamference.swe_bench.swe_bench_relay`."""

import socket
from unittest.mock import MagicMock, call

import pytest

from dreamference.swe_bench import SweBenchRelay as ExportedSweBenchRelay
from dreamference.swe_bench import swe_bench_relay
from dreamference.swe_bench.swe_bench_relay import BUFFER, IPV6_SEPARATOR, SweBenchRelay


def test_constants_and_initial_state():
    assert ExportedSweBenchRelay is SweBenchRelay
    assert (BUFFER, IPV6_SEPARATOR) == (65536, ":")
    relay = SweBenchRelay("node-a", ("example.invalid", 8000))
    assert (relay.listen_address, relay.target, relay.port) == (
        "node-a",
        ("example.invalid", 8000),
        None,
    )


def test_start_binds_ipv4_socket_and_starts_daemon_thread(monkeypatch: pytest.MonkeyPatch):
    server, thread = MagicMock(), MagicMock()
    server.getsockname.return_value = ("node-a", 45123)
    socket_ctor, thread_ctor = MagicMock(return_value=server), MagicMock(return_value=thread)
    monkeypatch.setattr(swe_bench_relay.socket, "socket", socket_ctor)
    monkeypatch.setattr(swe_bench_relay.threading, "Thread", thread_ctor)
    relay = SweBenchRelay("node-a", ("example.invalid", 8000))
    assert (relay.start(), relay.port, relay._threads) == (45123, 45123, [thread])
    socket_ctor.assert_called_once_with(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt.assert_called_once_with(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind.assert_called_once_with(("node-a", 0))
    server.listen.assert_called_once_with(64)
    thread_ctor.assert_called_once_with(target=relay._accept, name="relay-45123", daemon=True)
    thread.start.assert_called_once_with()


def test_start_selects_ipv6_when_listen_address_has_colon(monkeypatch: pytest.MonkeyPatch):
    server = MagicMock()
    server.getsockname.return_value = ("::", 45124, 0, 0)
    socket_ctor = MagicMock(return_value=server)
    monkeypatch.setattr(swe_bench_relay.socket, "socket", socket_ctor)
    monkeypatch.setattr(swe_bench_relay.threading, "Thread", MagicMock())
    assert SweBenchRelay("::", ("example.invalid", 8000)).start() == 45124
    socket_ctor.assert_called_once_with(socket.AF_INET6, socket.SOCK_STREAM)
    server.bind.assert_called_once_with(("::", 0))


def test_close_handles_unstarted_and_suppresses_server_oserror():
    SweBenchRelay("node-a", ("example.invalid", 8000)).close()
    started = SweBenchRelay("node-a", ("example.invalid", 8000))
    started._server = MagicMock()
    started._server.close.side_effect = OSError("already closed")
    started.close()
    started._server.close.assert_called_once_with()


def test_accept_exits_when_unstarted_closed_or_accept_raises():
    relay = SweBenchRelay("node-a", ("example.invalid", 8000))
    relay._accept()
    relay._server = MagicMock()
    relay.close()
    relay._accept()
    relay._server.accept.assert_not_called()
    active = SweBenchRelay("node-a", ("example.invalid", 8000))
    active._server = MagicMock()
    active._server.accept.side_effect = OSError("closed")
    active._accept()
    active._server.accept.assert_called_once_with()


def test_accept_recovers_from_upstream_error_and_spawns_pipes(monkeypatch: pytest.MonkeyPatch):
    bad_client, good_client, upstream, server = MagicMock(), MagicMock(), MagicMock(), MagicMock()
    server.accept.side_effect = [
        (bad_client, ("node-a", 50001)),
        (good_client, ("node-a", 50002)),
        OSError("stopped"),
    ]
    connect = MagicMock(side_effect=[OSError("refused"), upstream])
    spawned = [MagicMock(), MagicMock()]
    thread_ctor = MagicMock(side_effect=spawned)
    monkeypatch.setattr(swe_bench_relay.socket, "create_connection", connect)
    monkeypatch.setattr(swe_bench_relay.threading, "Thread", thread_ctor)
    relay = SweBenchRelay("node-a", ("example.invalid", 8000))
    relay._server = server
    relay._accept()
    assert connect.call_args_list == [call(("example.invalid", 8000), timeout=10)] * 2
    bad_client.close.assert_called_once_with()
    good_client.close.assert_not_called()
    upstream.settimeout.assert_called_once_with(None)
    assert thread_ctor.call_args_list == [
        call(target=relay._pipe, args=(good_client, upstream), daemon=True),
        call(target=relay._pipe, args=(upstream, good_client), daemon=True),
    ]
    assert [t.start.call_count for t in spawned] == [1, 1]


def test_pipe_forwards_chunks_until_eof_and_closes_only_source():
    source, sink = MagicMock(), MagicMock()
    source.recv.side_effect = [b"GET /v1", b"/models", b""]
    SweBenchRelay._pipe(source, sink)
    assert source.recv.call_args_list == [call(BUFFER)] * 3
    assert sink.sendall.call_args_list == [call(b"GET /v1"), call(b"/models")]
    sink.shutdown.assert_called_once_with(socket.SHUT_RDWR)
    source.shutdown.assert_called_once_with(socket.SHUT_RDWR)
    source.close.assert_called_once_with()
    sink.close.assert_not_called()


@pytest.mark.parametrize("fail_on_recv", [True, False])
def test_pipe_suppresses_transfer_and_teardown_oserrors(fail_on_recv: bool):
    source, sink = MagicMock(), MagicMock()
    source.recv.side_effect = OSError("reset") if fail_on_recv else [b"payload"]
    sink.sendall.side_effect = OSError("broken pipe")
    sink.shutdown.side_effect = source.shutdown.side_effect = OSError("not connected")
    source.close.side_effect = OSError("bad fd")
    SweBenchRelay._pipe(source, sink)
    sink.shutdown.assert_called_once_with(socket.SHUT_RDWR)
    source.shutdown.assert_called_once_with(socket.SHUT_RDWR)
    source.close.assert_called_once_with()
