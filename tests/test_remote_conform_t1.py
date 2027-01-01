"""Conformance T1 (spec §10.2) without docker: the parts of the container run the suite can check.

The container run itself is `python tests/remote_conform_t1_containers.py` on a box with docker
(tests/conftest.py refuses a real docker command from a test). Here: the stand-in primary speaks TLS
and a WebSocket upgrade, trusts nothing by itself (a client without the test CA is refused, a client
with it is served), the docker command line is the narrow one, and the verdict names each failure.
"""

import shutil
import socket
import ssl
from pathlib import Path

import pytest

pytest.importorskip("termios", reason="the container stand drives a pty, which Windows lacks")
import remote_conform_t1_containers as t1

pytestmark = pytest.mark.skipif(shutil.which("openssl") is None, reason="needs openssl")


def masked_frame(text: str) -> bytes:
    payload = text.encode()
    mask = b"\x01\x02\x03\x04"
    return (
        b"\x81"
        + bytes([0x80 | len(payload)])
        + mask
        + bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    )


def attach(port, path, cafile):
    import socket

    context = ssl.create_default_context(cafile=cafile) if cafile else ssl.create_default_context()
    try:
        with (
            socket.create_connection(("127.0.0.1", port)) as raw,
            context.wrap_socket(raw, server_hostname="localhost") as tls,
        ):
            tls.sendall(
                (
                    f"GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
                ).encode()
            )
            answer = tls.recv(4096)
            tls.sendall(masked_frame('{"method":"initialize"}'))
            return answer.split(b"\r\n")[0]
    except ssl.SSLError:
        return None


def test_the_stand_in_primary_is_trusted_only_through_its_ca(tmp_path):
    t1.make_certificates(tmp_path)
    primary = t1.Primary(tmp_path)
    try:
        assert attach(primary.port, "/before", None) is None, (
            "the system store of this machine must not know the test CA"
        )
        assert (
            attach(primary.port, "/attached", str(tmp_path / "ca.pem"))
            == b"HTTP/1.1 101 Switching Protocols"
        )
        for _ in range(50):
            if primary.methods:
                break
            import time

            time.sleep(0.05)
        assert primary.methods == ["initialize"]
    finally:
        primary.close()


def test_the_server_certificate_passes_the_strict_check(tmp_path):
    """Python 3.13 checks this way by default. LibreSSL adds no key identifiers by itself."""
    t1.make_certificates(tmp_path)
    primary = t1.Primary(tmp_path)
    context = ssl.create_default_context(cafile=str(tmp_path / "ca.pem"))
    context.verify_flags |= ssl.VERIFY_X509_STRICT
    try:
        with (
            socket.create_connection(("127.0.0.1", primary.port), timeout=10) as raw,
            context.wrap_socket(raw, server_hostname="localhost") as link,
        ):
            assert link.getpeercert()
    finally:
        primary.close()


def test_the_verdict_names_each_failure():
    assert t1.verdict([], ["initialize"], []) == []
    assert len(t1.verdict([], [], [])) == 1
    assert len(t1.verdict(["initialize"], ["initialize"], ["initialize"])) == 2


def test_the_docker_command_is_throwaway_read_only_and_on_the_host_network(tmp_path):
    for name, (image, setup) in t1.IMAGES.items():
        argv = t1.docker_command(
            image, setup, Path(tmp_path), "/b/codex", "/b/ragon", [4241, 4242, 4243]
        )
        assert argv[:4] == ["docker", "run", "--rm", "-it"], name
        assert [argv[i + 1] for i, a in enumerate(argv) if a == "-v"] == [
            "/b/codex:/conform/codex:ro",
            "/b/ragon:/conform/ragon:ro",
            f"{tmp_path}/ragon-home:/conform/ragon-home:ro",
        ]
        assert "--privileged" not in argv and [
            argv[i + 1] for i, a in enumerate(argv) if a == "-e"
        ] == ["PORT_BEFORE=4241", "PORT_ATTACHED=4242", "PORT_AFTER=4243"]
        script = argv[-1]
        assert (
            script.index("PORT_BEFORE")
            < script.index("trust-ca;")
            < script.index("PORT_ATTACHED")
            < script.index("trust-ca --remove")
            < script.index("PORT_AFTER")
        )
