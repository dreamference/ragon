"""CT-5 on the standalone name service, using its real listener and a local CA."""

import json
import os
import socket
import ssl
import subprocess
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import TypeVar

import pytest
from certificate_clock import CertificateClock, certificate_clock  # noqa: F401
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

T = TypeVar("T")
BINARY = os.environ.get("RAGON_NAMES_TEST_BINARY")
FAKETIME = os.environ.get("RAGON_NAMES_TEST_FAKETIME")
pytestmark = pytest.mark.skipif(
    not (BINARY and FAKETIME), reason="run the native CT-5 fixture with runs/7206-s14.sh"
)
START = datetime(2020, 1, 1, tzinfo=UTC)


def eventually(read: Callable[[], T], ready: Callable[[T], bool]) -> T:
    deadline = time.monotonic() + 5
    while True:
        value = read()
        if ready(value):
            return value
        assert time.monotonic() < deadline, f"last observation: {value!r}"
        time.sleep(0.05)


def cert(
    subject: str,
    serial: int,
    end: datetime,
    issuer: tuple[x509.Certificate, ec.EllipticCurvePrivateKey] | None = None,
) -> tuple[x509.Certificate, ec.EllipticCurvePrivateKey]:
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, subject)])
    builder = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name if issuer is None else issuer[0].subject)
        .public_key(key.public_key())
        .serial_number(serial)
        .not_valid_before(START)
        .not_valid_after(end)
        .add_extension(x509.BasicConstraints(ca=issuer is None, path_length=None), critical=True)
    )
    if issuer is not None:
        builder = builder.add_extension(
            x509.SubjectAlternativeName([x509.DNSName(subject)]), critical=False
        )
    return builder.sign(key if issuer is None else issuer[1], hashes.SHA256()), key


def install(path: Path, payload: bytes) -> None:
    staged = path.with_suffix(".new")
    staged.write_bytes(payload)
    staged.replace(path)


class Listener:
    """A service process, its certificate files and its operator-visible observations."""

    def __init__(self, path: Path, clock: CertificateClock) -> None:
        self.path = path
        self.clock = clock
        self.end = clock.now + timedelta(days=22)
        self.ca = cert("fixture CA", 1, datetime(2060, 1, 1, tzinfo=UTC))
        self.old = cert("localhost", 2, self.end, self.ca)
        self.new = cert("localhost", 3, datetime(2051, 1, 1, tzinfo=UTC), self.ca)
        self.chain = path / "chain.pem"
        self.key = path / "key.pem"
        self.ca_file = path / "ca.pem"
        self.ca_file.write_bytes(self.ca[0].public_bytes(serialization.Encoding.PEM))
        install(self.chain, self.chain_for(self.old[0]))
        install(self.key, self.key_for(self.old[1]))
        self.log = path / "service.log"
        self.data = path / "data"
        with socket.socket() as reserve:
            reserve.bind(("localhost", 0))
            self.port = reserve.getsockname()[1]

    def chain_for(self, leaf: x509.Certificate) -> bytes:
        return leaf.public_bytes(serialization.Encoding.PEM) + self.ca_file.read_bytes()

    @staticmethod
    def key_for(key: ec.EllipticCurvePrivateKey) -> bytes:
        return key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )

    @contextmanager
    def running(self) -> Iterator[None]:
        assert BINARY and FAKETIME
        env = self.clock.process_env(Path(FAKETIME))
        # A provider must never be invoked without opt-in, even if a lego is available.
        lego = self.path / "lego"
        lego.write_text('#!/bin/sh\ntouch "$NAMES_LEGO_CALLED"\nexit 1\n', encoding="ascii")
        lego.chmod(0o700)
        env.update(
            PATH=os.pathsep.join((str(self.path), env["PATH"])),
            NAMES_LEGO_CALLED=str(self.path / "lego-called"),
        )
        with (
            self.log.open("ab") as log,
            subprocess.Popen(
                [
                    BINARY,
                    "--listen",
                    f"localhost:{self.port}",
                    "--zone",
                    "names.test",
                    "--data",
                    str(self.data),
                    "--tls-cert",
                    str(self.chain),
                    "--tls-key",
                    str(self.key),
                ],
                env=env,
                stdout=log,
                stderr=log,
            ) as child,
        ):
            try:
                eventually(self.ready, bool)
                yield
            finally:
                child.terminate()
                child.wait(timeout=5)

    def ready(self) -> bool:
        try:
            with socket.create_connection(("localhost", self.port), timeout=0.2):
                return True
        except ConnectionRefusedError:
            return False

    def connect(self) -> ssl.SSLSocket:
        context = ssl.create_default_context(cafile=str(self.ca_file))
        sock = socket.create_connection(("localhost", self.port), timeout=2)
        try:
            return context.wrap_socket(sock, server_hostname="localhost")
        except Exception:
            sock.close()
            raise

    def peer(self) -> x509.Certificate:
        with self.connect() as conn:
            return x509.load_der_x509_certificate(conn.getpeercert(binary_form=True))

    def replace(self) -> None:
        install(self.chain, self.chain_for(self.new[0]))
        install(self.key, self.key_for(self.new[1]))

    def state(self) -> dict:
        state = self.data / "tls-status.json"
        return json.loads(state.read_text()) if state.exists() else {}

    def text(self) -> str:
        return self.log.read_text()


@pytest.fixture
def listener(tmp_path: Path, certificate_clock: CertificateClock) -> Listener:  # noqa: F811
    return Listener(tmp_path, certificate_clock)


def test_ct5_names_serves_new_serial_and_keeps_open_stream(listener: Listener) -> None:
    with listener.running(), listener.connect() as stream:
        assert (
            x509.load_der_x509_certificate(stream.getpeercert(binary_form=True)).serial_number == 2
        )
        stream.sendall(b"GET /v1/health HTTP/1.1\r\nHost: localhost\r\n")
        listener.replace()
        eventually(lambda: listener.peer().serial_number, lambda serial: serial == 3)
        stream.sendall(b"\r\n")
        with stream.makefile("rb") as response:
            assert response.readline().startswith(b"HTTP/1.1 200")


@pytest.mark.parametrize("damage", ["mismatched", "missing", "truncated-chain", "damaged-key"])
def test_ct5_names_keeps_last_pair_on_bad_files(listener: Listener, damage: str) -> None:
    with listener.running():
        assert listener.peer().serial_number == 2
        if damage == "mismatched":
            install(listener.chain, listener.chain_for(listener.new[0]))
        elif damage == "missing":
            listener.key.unlink()
        elif damage == "truncated-chain":
            install(
                listener.chain,
                listener.chain_for(listener.old[0]) + b"-----BEGIN CERTIFICATE-----\n",
            )
        else:
            install(listener.key, b"damaged")
        state = eventually(listener.state, lambda state: bool(state.get("reload_error")))
        assert state["serial"] == "02"
        eventually(listener.text, lambda text: "keeping the certificate in use" in text)
        assert listener.peer().serial_number == 2
        listener.replace()
        eventually(lambda: listener.peer().serial_number, lambda serial: serial == 3)
        eventually(
            listener.state, lambda state: state.get("serial") == "03" and not state["reload_error"]
        )


def test_ct5_names_warns_through_expiry_until_replacement_is_served(listener: Listener) -> None:
    clock = listener.clock
    warning = "TLS certificate warning"
    with listener.running():
        eventually(listener.state, lambda state: state.get("status") == "current")
        clock.set(listener.end - timedelta(days=21) + timedelta(seconds=1))
        first = eventually(listener.state, lambda state: state.get("status") == "expiring")
        assert first["expires_at"] == int(listener.end.timestamp())
        eventually(lambda: listener.text().count(warning), lambda count: count == 1)
        clock.advance(timedelta(hours=23))
        time.sleep(1.2)  # More than one service refresh interval.
        assert listener.text().count(warning) == 1
        clock.advance(timedelta(hours=1))
        eventually(lambda: listener.text().count(warning), lambda count: count == 2)
        clock.set(listener.end - timedelta(days=3) + timedelta(seconds=1))
        eventually(lambda: listener.text().count(warning), lambda count: count == 3)
        clock.advance(timedelta(hours=1))
        eventually(lambda: listener.text().count(warning), lambda count: count == 4)

    with listener.running():
        time.sleep(1.2)
        assert listener.text().count(warning) == 4
        clock.set(listener.end + timedelta(seconds=1))
        eventually(listener.state, lambda state: state.get("status") == "expired")
        eventually(lambda: listener.text().count(warning), lambda count: count == 5)
        old = listener.path / "served.pem"
        old.write_bytes(listener.peer().public_bytes(serialization.Encoding.PEM))
        cmd = ["openssl", "verify", *clock.verify_time, "-CAfile", str(listener.ca_file), str(old)]
        refused = subprocess.run(cmd, capture_output=True, check=False)
        assert refused.returncode != 0 and b"expired" in refused.stderr
        clock.advance(timedelta(days=1))
        eventually(lambda: listener.text().count(warning), lambda count: count == 6)
        listener.replace()
        new = eventually(listener.peer, lambda peer: peer.serial_number == 3)
        old.write_bytes(new.public_bytes(serialization.Encoding.PEM))
        subprocess.run(["openssl", "verify", *clock.verify_time, *cmd[4:]], check=True)
        recovered = eventually(listener.state, lambda state: state.get("status") == "current")
        assert recovered["warning"] is None
        assert not (listener.path / "lego-called").exists()
