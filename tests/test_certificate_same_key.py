"""CT-2 pairing and node authority pins."""

import datetime
import hashlib
import http.server
import json
import ssl
import subprocess
import threading
from pathlib import Path
from typing import Final

import pytest
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_settings import NodeSettings
from dreamference.node.secondary_pairing import CA_PATH, INFO_PATH, SecondaryPairing
from dreamference.vllm_server.model_gate_tls import ModelGateTls

FIXTURE: Final = json.loads(
    (
        Path(__file__).resolve().parents[1] / "ragon-rs" / "vectors" / "pairing-authorities.json"
    ).read_text(encoding="ascii")
)
PRIMARY: Final = "11111111-1111-4111-8111-111111111111"


def save_pin(pem):
    NodeSettings.set_pinned_primary(PRIMARY)
    pin = AccountsSecondary.ca_path(PRIMARY)
    pin.parent.mkdir(parents=True, exist_ok=True)
    pin.write_bytes(pem)
    return pin


@pytest.mark.parametrize("case", FIXTURE["cases"])
def test_node_checks_the_shared_authority_cases(case, tmp_path, certificate_clock):
    assert certificate_clock.epoch == FIXTURE["epoch"]
    old, new, accepted = FIXTURE["cases"][case]
    held = FIXTURE["certificates"][old].encode("ascii")
    shown = FIXTURE["certificates"][new].encode("ascii")
    pin = save_pin(held)
    assert (
        NodeAdminRuntime._follow_push_trust(
            PRIMARY, b"admin key", shown, "", tmp_path / "admin-pin", check_only=True
        )
        is accepted
    )
    assert pin.read_bytes() == held


def issue(key, signer, names, *, serial, ends, ca):
    subject, issuer = names
    return (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer)
        .public_key(key.public_key())
        .serial_number(serial)
        .not_valid_before(datetime.datetime(2020, 1, 1, tzinfo=datetime.UTC))
        .not_valid_after(ends)
        .add_extension(x509.BasicConstraints(ca, None), critical=True)
        .sign(signer, hashes.SHA256())
        .public_bytes(serialization.Encoding.PEM)
    )


@pytest.fixture
def served_authority(scenario, tmp_path):
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name.from_rfc4514_string("CN=Pairing Authority")
    future = datetime.datetime(2040, 1, 1, tzinfo=datetime.UTC)
    past = datetime.datetime(2025, 1, 1, tzinfo=datetime.UTC)
    old = issue(
        key,
        key,
        (name, name),
        serial=1,
        ends=past if scenario == "ended" else future,
        ca=True,
    )
    pin = save_pin(old)
    if scenario == "other-key":
        key = ec.generate_private_key(ec.SECP256R1())
    shown = issue(key, key, (name, name), serial=2, ends=future, ca=True)
    leaf_key = ec.generate_private_key(ec.SECP256R1())
    leaf = issue(
        leaf_key,
        key,
        (x509.Name.from_rfc4514_string("CN=Fixture Primary"), name),
        serial=3,
        ends=future,
        ca=False,
    )
    path = tmp_path / "chain.pem"
    path.write_bytes(
        leaf
        + leaf_key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(path)
    fingerprint = ModelGateTls.fingerprint(shown)

    class Gate(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = (
                shown
                if self.path == CA_PATH
                else json.dumps(
                    {
                        "node_id": PRIMARY,
                        "primary_id": PRIMARY,
                        "ca_fingerprint_sha256": fingerprint,
                    }
                ).encode()
            )
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    leaf_file = tmp_path / "leaf.pem"
    leaf_file.write_bytes(leaf)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Gate) as gate:
        gate.socket = context.wrap_socket(gate.socket, server_side=True)
        worker = threading.Thread(target=gate.serve_forever)
        worker.start()
        try:

            def connect(expected=None):
                return SecondaryPairing._connect("127.0.0.1", gate.server_port, PRIMARY, expected)

            yield connect, pin, old, shown, leaf_file
        finally:
            gate.shutdown()
            worker.join()


def check_chain(pin, leaf, clock):
    return subprocess.run(
        ["openssl", "verify", *clock.verify_time, "-CAfile", str(pin), str(leaf)],
        check=False,
        capture_output=True,
    )


def stop_before_rename(monkeypatch, pin, connect):
    write_private = ModelGateTls.write_private

    def interrupted(path, data):
        if path == pin:
            raise InterruptedError("stopped before the replacement")
        write_private(path, data)

    with monkeypatch.context() as patch:
        patch.setattr(ModelGateTls, "write_private", interrupted)
        with pytest.raises(InterruptedError, match="stopped"):
            connect()


@pytest.mark.parametrize("scenario", ["current", "ended", "interrupted", "other-key", "pending"])
def test_python_pairing_reuses_the_saved_authority(
    scenario, served_authority, monkeypatch, certificate_clock
):
    connect, pin, old, shown, leaf = served_authority
    if scenario == "other-key":
        with pytest.raises(OSError, match=r"delete .*ca\.pem"):
            connect()
        assert pin.read_bytes() == old
        return
    if scenario == "pending":
        with pytest.raises(OSError, match="changed since the request"):
            connect(ModelGateTls.fingerprint(old))
        assert pin.read_bytes() == old
        return

    digest = ModelGateTls.fingerprint(old).replace(":", "").lower()
    archived = pin.parents[2] / "authorities" / f"{digest}.pem"
    if scenario == "interrupted":
        stop_before_rename(monkeypatch, pin, connect)
        assert pin.read_bytes() == old
        assert archived.read_bytes() == old
    if scenario == "ended":
        expired = check_chain(pin, leaf, certificate_clock)
        assert expired.returncode and b"certificate has expired" in expired.stderr
    for _ in range(2):
        assert connect().call("GET", INFO_PATH, {})[1]["primary_id"] == PRIMARY
        assert pin.read_bytes() == shown
    assert archived.read_bytes() == old
    if scenario == "ended":
        checked = check_chain(pin, leaf, certificate_clock)
        assert checked.returncode == 0, checked.stderr


def test_a_push_saves_the_reissued_authority(tmp_path, monkeypatch, certificate_clock):
    old = FIXTURE["certificates"]["old"].encode("ascii")
    shown = FIXTURE["certificates"]["renewed"].encode("ascii")
    pin = save_pin(old)
    monkeypatch.setattr(AccountsMigrate, "follow_role", classmethod(lambda cls: None))
    assert NodeAdminRuntime._follow_push_trust(
        PRIMARY, b"admin key", shown, "", tmp_path / "admin-pin", check_only=False
    )
    assert pin.read_bytes() == shown
    digest = hashlib.sha256(ssl.PEM_cert_to_DER_cert(old.decode("ascii").strip())).hexdigest()
    assert (pin.parents[2] / "authorities" / f"{digest}.pem").read_bytes() == old
