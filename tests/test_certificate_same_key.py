"""CT-2 pairing and node authority pins."""

import datetime
import http.server
import json
import ssl
import threading
from pathlib import Path

import pytest
from certificate_clock import certificate_clock as certificate_clock  # noqa: F401
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_settings import NodeSettings
from dreamference.node.secondary_pairing import CA_PATH, INFO_PATH, SecondaryPairing
from dreamference.vllm_server.model_gate_tls import ModelGateTls

FIXTURE = json.loads(
    (Path(__file__).parent / "certificates" / "pairing_authorities.json").read_text(
        encoding="ascii"
    )
)
PRIMARY = "11111111-1111-4111-8111-111111111111"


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


def issue(key, signer, *, subject, issuer, serial, ends, ca):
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


@pytest.mark.parametrize("scenario", ["current", "ended", "interrupted", "other-key", "pending"])
def test_python_pairing_reuses_the_saved_authority(
    scenario, tmp_path, monkeypatch, certificate_clock
):
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name.from_rfc4514_string("CN=Pairing Authority")
    future = datetime.datetime(2040, 1, 1, tzinfo=datetime.UTC)
    past = datetime.datetime(2025, 1, 1, tzinfo=datetime.UTC)
    old = issue(
        key,
        key,
        subject=name,
        issuer=name,
        serial=1,
        ends=past if scenario == "ended" else future,
        ca=True,
    )
    pin = save_pin(old)
    if scenario == "other-key":
        key = ec.generate_private_key(ec.SECP256R1())
    shown = issue(key, key, subject=name, issuer=name, serial=2, ends=future, ca=True)
    leaf_key = ec.generate_private_key(ec.SECP256R1())
    leaf = issue(leaf_key, key, subject=name, issuer=name, serial=3, ends=future, ca=False)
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
    reads = []

    class Gate(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            reads.append(self.path)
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

    if scenario == "ended":
        import subprocess

        leaf_file = tmp_path / "leaf.pem"
        leaf_file.write_bytes(leaf)
        check = [
            "openssl",
            "verify",
            *certificate_clock.verify_time,
            "-CAfile",
            str(pin),
            str(leaf_file),
        ]
        expired = subprocess.run(check, check=False, capture_output=True)
        assert expired.returncode and b"certificate has expired" in expired.stderr

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Gate) as gate:
        gate.socket = context.wrap_socket(gate.socket, server_side=True)
        worker = threading.Thread(target=gate.serve_forever)
        worker.start()
        try:

            def connect(expected=None):
                return SecondaryPairing._connect("127.0.0.1", gate.server_port, PRIMARY, expected)

            if scenario == "other-key":
                with pytest.raises(OSError, match="delete .*ca.pem"):
                    connect()
                assert pin.read_bytes() == old
                return
            if scenario == "pending":
                with pytest.raises(OSError, match="changed since the request"):
                    connect(ModelGateTls.fingerprint(old))
                assert pin.read_bytes() == old
                return
            if scenario == "interrupted":
                write_private = ModelGateTls.write_private

                def interrupted(path, data):
                    if path == pin:
                        raise InterruptedError("stopped before the replacement")
                    write_private(path, data)

                with monkeypatch.context() as patch:
                    patch.setattr(ModelGateTls, "write_private", interrupted)
                    with pytest.raises(InterruptedError, match="stopped"):
                        connect()
                assert pin.read_bytes() == old
            for _ in range(2):
                assert connect().call("GET", INFO_PATH, {})[1]["primary_id"] == PRIMARY
                assert pin.read_bytes() == shown
            if scenario == "ended":
                subprocess.run(check, check=True, capture_output=True)
        finally:
            gate.shutdown()
            worker.join()
