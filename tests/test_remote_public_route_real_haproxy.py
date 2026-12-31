"""The relay box's generated `haproxy.cfg`, checked by the real HAProxy (audit row 138).

`StandInHaproxy` skips every line it does not model (`timeout`, `log`, `maxconn`, server options),
so a directive the real haproxy rejects passed. Here the real binary parses the generated file.
Use the system package, which provides the binary and the haproxy user and group.
With `RAGON_REQUIRE_HAPROXY=1` (set in Linux CI) a missing binary or account fails the test; without
it the cases that name the account are skipped where a source or Homebrew install made none.
"""

import os
import re
import select
import shutil
import socket
import ssl
import subprocess
import time
from contextlib import ExitStack, suppress
from pathlib import Path

import pytest

from dreamference.remote import RemoteBox, RemotePublicRoute

HAPROXY = shutil.which("haproxy")
SECRET = "0123456789abcdef" * 4
PUBLIC_RS = Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "tests" / "public.rs"

pytestmark = pytest.mark.skipif(
    not HAPROXY and not os.environ.get("RAGON_REQUIRE_HAPROXY"),
    reason="haproxy is not installed (CI sets RAGON_REQUIRE_HAPROXY=1)",
)


def _has_account() -> bool:
    """Whether this machine has the user and group that the generated configurations name."""
    try:
        import grp
        import pwd

        pwd.getpwnam("haproxy")
        grp.getgrnam("haproxy")
    except (ImportError, KeyError):
        return False
    return True


needs_account = pytest.mark.skipif(
    not _has_account() and not os.environ.get("RAGON_REQUIRE_HAPROXY"),
    reason="no haproxy user and group (CI sets RAGON_REQUIRE_HAPROXY=1)",
)


def _check(tmp_path: Path, text: str) -> subprocess.CompletedProcess[str]:
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    path = tmp_path / "haproxy.cfg"
    path.write_text(text, encoding="utf-8")
    return subprocess.run(
        [HAPROXY, "-c", "-f", str(path)], capture_output=True, text=True, timeout=60, check=False
    )


@needs_account
@pytest.mark.parametrize("box_log", [True, False])
def test_the_generated_configuration_is_accepted_by_the_real_haproxy(tmp_path, box_log):
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", box_log=box_log, route_secret=SECRET
    )
    result = _check(tmp_path, config)
    assert result.returncode == 0, result.stdout + result.stderr


def test_the_real_haproxy_rejects_a_garbled_directive_so_the_check_can_fail(tmp_path):
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", route_secret=SECRET
    ).replace("timeout connect 10s", "timeout connect GARBAGE_HAPROXY_REJECTS")
    result = _check(tmp_path, config)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "timeout connect" in result.stderr, result.stderr


def _client_hello(server_name: str) -> bytes:
    outgoing = ssl.MemoryBIO()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    client = context.wrap_bio(ssl.MemoryBIO(), outgoing, server_hostname=server_name)
    with pytest.raises(ssl.SSLWantReadError):
        client.do_handshake()
    return outgoing.read()


def _loopback_config(tls: socket.socket, http: socket.socket, tunnel: socket.socket) -> str:
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", box_log=False, route_secret=SECRET
    )
    # Inherit bound sockets so parallel tests need no fixed ports or startup probes.
    return re.sub(
        r"(?m)^(    server tunnel 127\.0\.0\.1:)\d+",
        rf"\g<1>{tunnel.getsockname()[1]}",
        config.replace("    user haproxy\n    group haproxy\n", "    nbthread 1\n")
        .replace("    bind :::443 v6only\n", "")
        .replace("    bind :::80 v6only\n", "")
        .replace("    bind :443\n", f"    bind fd@{tls.fileno()}\n")
        .replace("    bind :80\n", f"    bind fd@{http.fileno()}\n"),
    )


def _assert_shared_cap(
    stack: ExitStack, tunnel: socket.socket, routes: tuple[tuple[tuple[str, int], bytes], ...]
) -> None:
    for number in range(1, 52):
        address, request = routes[(number - 1) % len(routes)]
        try:
            client = stack.enter_context(socket.create_connection(address, timeout=10))
        except ConnectionResetError:
            # The refusal can arrive before connect() returns.
            assert number > 50, f"connection {number} was refused"
            tunnel_ready, _, _ = select.select([tunnel], [], [], 0)
            assert not tunnel_ready, f"connection {number} reached the tunnel"
            continue
        with suppress(ConnectionResetError):
            client.sendall(request)
        ready, _, _ = select.select([tunnel, client], [], [], 10)
        assert ready, f"connection {number} was neither forwarded nor closed"
        if number <= 50:
            assert tunnel in ready, f"connection {number} did not reach the tunnel"
            upstream, _ = tunnel.accept()
            stack.enter_context(upstream)
        else:
            assert tunnel not in ready, f"connection {number} reached the tunnel"
            with suppress(ConnectionResetError):
                assert client.recv(1) == b"", f"connection {number} was not closed"


def _recorded_route_field(family: str) -> bytes:
    """What follows the addresses in the PROXY header that the Rust listener's test replays."""
    text = PUBLIC_RS.read_text(encoding="utf-8")
    literal = re.search(rf'const RECORDED_UNIQUE_ID_{family}: &\[u8\] = b"([^"]*)";', text)
    assert literal, f"no recorded {family} header in {PUBLIC_RS.name}"
    joined = re.sub(r"\\\n\s*", "", literal[1])
    recorded = joined.encode().decode("unicode_escape").encode("latin-1")
    return recorded[16 + {"V4": 12, "V6": 36}[family] :]


@pytest.mark.parametrize("over_tls", [True, False], ids=["tls", "http"])
def test_the_header_the_real_haproxy_sends_carries_the_route_secret(tmp_path, over_tls: bool):
    """The bytes on the tunnel, read by the reference of the node's listener."""
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    hello = _client_hello("home.example.net")
    request = hello if over_tls else b"GET / HTTP/1.0\r\n\r\n"
    with ExitStack() as stack:
        tunnel, tls, http = (
            stack.enter_context(socket.create_server(("127.0.0.1", 0))) for _ in range(3)
        )
        tunnel.settimeout(10)
        path = tmp_path / "haproxy.cfg"
        path.write_text(_loopback_config(tls, http, tunnel))
        fds = (tls.fileno(), http.fileno())
        relay = stack.enter_context(
            subprocess.Popen([HAPROXY, "-db", "-f", str(path)], pass_fds=fds)
        )
        stack.callback(relay.terminate)
        address = (tls if over_tls else http).getsockname()
        client = stack.enter_context(socket.create_connection(address, timeout=10))
        client.sendall(request)
        upstream = stack.enter_context(tunnel.accept()[0])
        upstream.settimeout(10)
        received = b""
        while not received.endswith(request):
            part = upstream.recv(4096)
            assert part, f"the relay closed after {received!r}"
            received += part
        header, rest = RemotePublicRoute.read_proxy_v2(received, "127.0.0.1", SECRET)
        assert (header.source, header.source_port) == client.getsockname()
        assert rest == request
        # The node's Rust listener replays this same field (ragon-rs/web/tests/public.rs).
        head = received[: len(received) - len(request)]
        assert head[16 + 12 :] == _recorded_route_field("V4") == _recorded_route_field("V6")


@pytest.mark.parametrize("http_first", [False, True], ids=["tls-overflow", "http-overflow"])
def test_both_listeners_share_a_cap_of_fifty_connections(tmp_path, http_first: bool) -> None:
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    with ExitStack() as stack:
        tunnel, tls, http = (
            stack.enter_context(socket.create_server(("127.0.0.1", 0))) for _ in range(3)
        )
        path = tmp_path / "haproxy.cfg"
        path.write_text(_loopback_config(tls, http, tunnel))
        https = (tls.getsockname(), _client_hello("relay.example.org"))
        challenge = (http.getsockname(), b"GET / HTTP/1.0\r\n\r\n")
        routes = (challenge, https) if http_first else (https, challenge)
        relay = stack.enter_context(
            subprocess.Popen(
                [HAPROXY, "-db", "-f", str(path)], pass_fds=(tls.fileno(), http.fileno())
            )
        )
        stack.callback(relay.terminate)
        tls.close()
        http.close()
        _assert_shared_cap(stack, tunnel, routes)


def _through(
    stack: ExitStack, tunnel: socket.socket, address: tuple[str, int], source: str
) -> bool:
    """Whether a connection that claims `source` reaches the tunnel; it is held open either way."""
    family = "TCP6" if ":" in source else "TCP4"
    target = "2001:db8::ffff" if ":" in source else "192.0.2.1"
    client = stack.enter_context(socket.create_connection(address, timeout=10))
    with suppress(ConnectionResetError, BrokenPipeError):
        client.sendall(
            f"PROXY {family} {source} {target} 1111 80\r\nGET / HTTP/1.0\r\n\r\n".encode()
        )
    ready, _, _ = select.select([tunnel, client], [], [], 10)
    assert ready, f"{source} was neither forwarded nor closed"
    if tunnel not in ready:
        return False
    stack.enter_context(tunnel.accept()[0])
    return True


@pytest.mark.parametrize(
    ("first", "second", "shared"),
    [
        ("2001:db8:1:2::1", "2001:db8:1:2:ffff:ffff:ffff:fffe", True),
        ("2001:db8:1:2::1", "2001:db8:1:3::1", False),
        ("203.0.113.1", "203.0.113.2", False),
    ],
    ids=["one-ipv6-64", "two-ipv6-64", "two-ipv4"],
)
def test_the_cap_is_per_ipv6_64_and_per_ipv4_address(
    tmp_path, first: str, second: str, shared: bool
) -> None:
    """Tracker #1774. The listener takes the source from a PROXY line, so loopback can claim any."""
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    with ExitStack() as stack:
        tunnel, tls, http = (
            stack.enter_context(socket.create_server(("127.0.0.1", 0))) for _ in range(3)
        )
        path = tmp_path / "haproxy.cfg"
        # Loopback has one IPv6 address. A PROXY line names the source instead, which haproxy reads
        # after its `connection` rules, so the cap's own rules run here as `session` rules.
        config = _loopback_config(tls, http, tunnel).replace(
            "tcp-request connection ", "tcp-request session "
        )
        path.write_text(re.sub(r"(?m)^(    bind fd@\d+)$", r"\1 accept-proxy", config))
        relay = stack.enter_context(
            subprocess.Popen(
                [HAPROXY, "-db", "-f", str(path)], pass_fds=(tls.fileno(), http.fileno())
            )
        )
        stack.callback(relay.terminate)
        address = http.getsockname()
        tls.close()
        http.close()
        for number in range(1, 51):
            assert _through(stack, tunnel, address, first), f"connection {number} was refused"
        assert not _through(stack, tunnel, address, first), "the cap did not hold at all"
        assert _through(stack, tunnel, address, second) is not shared


@pytest.mark.skipif(not socket.has_dualstack_ipv6(), reason="no IPv6 on this machine")
def test_the_relay_listens_for_ipv4_and_ipv6_clients(claim, tmp_path) -> None:
    """Tracker #1436: the generated bind lines, on free ports in place of 443 and 80."""
    assert HAPROXY, "RAGON_REQUIRE_HAPROXY is set but haproxy is not on PATH"
    ports = {"443": claim(), "80": claim()}
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", box_log=False, route_secret=SECRET
    ).replace("    user haproxy\n    group haproxy\n", "    nbthread 1\n")
    path = tmp_path / "haproxy.cfg"
    path.write_text(
        re.sub(r"(?m)^(    bind :(?:::)?)(443|80)\b", lambda m: f"{m[1]}{ports[m[2]]}", config)
    )
    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen([HAPROXY, "-db", "-f", str(path)]))
        stack.callback(relay.terminate)
        deadline = time.monotonic() + 10
        while True:  # haproxy binds every listener before it accepts on any
            try:
                socket.create_connection(("127.0.0.1", ports["443"]), timeout=10).close()
                break
            except ConnectionRefusedError:
                assert relay.poll() is None and time.monotonic() < deadline, "no relay"
                time.sleep(0.05)
        for port in ports.values():
            for host in ("127.0.0.1", "::1"):
                socket.create_connection((host, port), timeout=10).close()


@needs_account
@pytest.mark.parametrize("hooks_name", [None, "hooks.example.net"])
def test_the_relay_box_configuration_is_accepted_by_the_real_haproxy(tmp_path, hooks_name):
    result = _check(tmp_path, RemoteBox.haproxy_config("relay.example.org", hooks_name))
    assert result.returncode == 0, result.stdout + result.stderr
