"""Unit tests for the gate's TLS/plain listener, with the sockets and the loop mocked."""

import asyncio
import contextlib
import ssl
from unittest import mock

from dreamference.vllm_server import model_gate_listener as mgl


def build(handler=None, limit: int = 64):
    """A listener over a mocked socket, built inside a running loop."""
    sock = mock.Mock()
    listener = mgl.ModelGateListener(sock, handler or mock.Mock(), mock.Mock(), limit)
    return listener, sock


def test_open_picks_family_by_host_and_sets_non_blocking():
    async def run(host: str):
        sock = mock.Mock()
        with mock.patch.object(mgl.socket, "create_server", return_value=sock) as create:
            listener = await mgl.ModelGateListener.open((host, 0), mock.Mock(), mock.Mock(), 8)
            listener.close()
        sock.setblocking.assert_called_once_with(False)
        return create.call_args.kwargs["family"]

    assert asyncio.run(run("::1")) == mgl.socket.AF_INET6
    assert asyncio.run(run("node-a.example.invalid")) == mgl.socket.AF_INET


def test_close_is_idempotent_and_reports_state():
    async def run():
        listener, sock = build()
        assert listener.is_serving()
        assert listener.sockets == (sock,)
        listener.close()
        listener.close()
        await listener.wait_closed()
        assert not listener.is_serving()
        assert listener.sockets == ()
        sock.close.assert_called_once_with()

    asyncio.run(run())


def test_serve_forever_closes_when_cancelled():
    async def run():
        listener, _ = build()
        listener.accepting.cancel()
        listener.accepting = asyncio.ensure_future(asyncio.sleep(60))
        task = asyncio.ensure_future(listener.serve_forever())
        await asyncio.sleep(0)
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task
        assert listener.closing

    asyncio.run(run())


def test_serve_connection_closes_on_empty_first_byte():
    async def run():
        listener, _ = build()
        connection = mock.Mock()
        with mock.patch.object(mgl.GateTls, "peek", mock.AsyncMock(return_value=b"")):
            await listener.serve_connection(connection)
        connection.close.assert_called_once_with()
        listener.close()

    asyncio.run(run())


def test_serve_connection_uses_ssl_only_for_tls_first_byte():
    async def run(first: bytes):
        listener, _ = build()
        connect = mock.AsyncMock()
        listener.loop = mock.Mock(connect_accepted_socket=connect)
        with mock.patch.object(mgl.GateTls, "peek", mock.AsyncMock(return_value=first)):
            await listener.serve_connection(mock.Mock())
        listener.accepting.cancel()
        return connect.call_args.kwargs

    assert asyncio.run(run(b"\x16"))["ssl"] is not None
    assert asyncio.run(run(b"G")) == {}


def test_serve_connection_closes_on_handshake_failure():
    async def run():
        listener, _ = build()
        listener.loop = mock.Mock(
            connect_accepted_socket=mock.AsyncMock(side_effect=ssl.SSLError("bad"))
        )
        connection = mock.Mock()
        with mock.patch.object(mgl.GateTls, "peek", mock.AsyncMock(return_value=b"\x16")):
            await listener.serve_connection(connection)
        connection.close.assert_called_once_with()
        listener.accepting.cancel()

    asyncio.run(run())


def test_accept_loop_retries_after_oserror_then_serves():
    async def run():
        listener, _ = build()
        listener.accepting.cancel()
        served = []

        async def serve(connection):
            served.append(connection)

        results = iter([OSError("reset"), (mock.sentinel.conn, None)])

        async def accept(_sock):
            result = next(results, None)
            if isinstance(result, OSError):
                raise result
            if result is None:
                listener.closing = True
                raise OSError("closed")
            return result

        listener.serve_connection = serve
        listener.loop = mock.Mock(sock_accept=accept, create_task=asyncio.ensure_future)
        with mock.patch.object(mgl.asyncio, "sleep", mock.AsyncMock()) as sleep:
            await listener.accept_loop()
            await asyncio.gather(*listener.connections)
        sleep.assert_awaited_once_with(0.1)
        assert served == [mock.sentinel.conn]

    asyncio.run(run())
