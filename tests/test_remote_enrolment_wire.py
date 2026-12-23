"""Enrolment over real HTTPS with real certificates, and the answer the Rust client verifies (audit row 136).

The client side here is plain `urllib` and `hmac` with the label strings written out as the Rust
client documents them (`ragon-rs/src/remote_join.rs`), not the class under test's own `client_proof`.
The bundle is `RemoteAccess.bundle` over a real `RemoteCertificateAuthority` and a real gate CA. Its
answer is the shared vector `ragon-rs/tests/fixtures/enrol_answer.json`: the Rust test
`python_nodes_enrolment_answer_verifies` runs `verify` (HMAC, `parse_bundle`, the CA's name
constraints) on it. Regenerate it with `RAGON_WRITE_ENROL_VECTOR=1`; the test fails when the
fixture's fields or its proof no longer match what this node sends.
"""

import hashlib
import hmac
import json
import os
import shutil
import socket
import ssl
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.remote import RemoteAccess, RemoteCertificateAuthority, RemoteEnrolment
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.vllm_server.model_gate_tls import ModelGateTls

FIXTURE = (
    Path(__file__).resolve().parent.parent / "ragon-rs" / "tests" / "fixtures" / "enrol_answer.json"
)
NODE_ID = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
BOX = "relay.example.org"
CODE = "48151623"
NONCE = "0123456789abcdef0123456789abcdef"

pytestmark = pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")


def _hmac(code: str, message: str) -> str:
    return hmac.new(code.encode(), message.encode(), hashlib.sha256).hexdigest()


def _post_when_listening(request: urllib.request.Request) -> dict:
    """Send the request, retrying while the server's own thread has not bound its port yet."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    deadline = time.monotonic() + 10
    while True:
        try:
            with urllib.request.urlopen(request, timeout=30, context=context) as reply:
                return json.loads(reply.read())
        except urllib.error.URLError as error:
            if not isinstance(error.reason, ConnectionRefusedError) or time.monotonic() > deadline:
                raise
            time.sleep(0.05)


def _answer_over_https(monkeypatch) -> dict:
    monkeypatch.setattr(socket, "gethostname", lambda: "member-node")  # the bundle's `name`
    RemoteSettings.write(
        {
            "dns_name": BOX,
            "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
            "overlay_domain": "netbird.selfhosted",
            "node_peer": True,
        }
    )
    assert RemoteCertificateAuthority.ensure([BOX, RemoteSettings.relay_name(BOX)])
    ModelGateTls.ensure()
    monkeypatch.setattr(
        RemoteControlPlane,
        "setup_key",
        classmethod(lambda cls, domain, token, name, ephemeral=False, **kw: "SETUPKEY-0001"),
    )
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    tls, _ = RemoteEnrolment.pairing_tls()
    outcome = {}
    server = threading.Thread(
        target=lambda: outcome.update(
            result=RemoteEnrolment.serve(
                CODE,
                lambda client: RemoteAccess.bundle(RemoteSettings.read(), "tok", NODE_ID, client),
                port=port,
                minutes=1,
                host="127.0.0.1",
                tls=tls,
            )
        )
    )
    server.start()
    try:
        request = urllib.request.Request(
            f"https://127.0.0.1:{port}/ragon/enrol",
            data=json.dumps(
                {
                    "nonce": NONCE,
                    "proof": _hmac(CODE, "ragon-enrol-client|" + NONCE),
                    "client": "laptop",
                }
            ).encode(),
            headers={"Content-Type": "application/json"},
        )
        answer = _post_when_listening(request)
    finally:
        server.join(timeout=30)
    assert outcome.get("result") == "enrolled:laptop"
    return answer


def test_the_enrolment_answer_over_https_proves_the_code_and_is_the_vector_rust_verifies(
    monkeypatch,
):
    answer = _answer_over_https(monkeypatch)
    # The proof, computed here from the documented label, not by `server_mac`.
    assert answer["mac"] == _hmac(CODE, "ragon-enrol-server|" + NONCE + "|" + answer["bundle"])
    bundle = json.loads(answer["bundle"])
    for field in ("node", "name", "ca", "gate_ca", "management_url", "relay", "overlay_domain"):
        assert bundle[field], field
    assert bundle["node"] == NODE_ID and bundle["setup_key"] == "SETUPKEY-0001"
    assert bundle["ca"].startswith("-----BEGIN CERTIFICATE-----")
    assert bundle["gate_ca"].startswith("-----BEGIN CERTIFICATE-----")

    vector = {"code": CODE, "nonce": NONCE, "node_id": NODE_ID, "answer": answer}
    if os.environ.get("RAGON_WRITE_ENROL_VECTOR"):
        FIXTURE.write_text(json.dumps(vector, indent=2, sort_keys=True) + "\n")
    stored = json.loads(FIXTURE.read_text())
    stored_bundle = json.loads(stored["answer"]["bundle"])
    assert sorted(stored_bundle) == sorted(bundle), (
        "the node sends other fields than the vector has"
    )
    assert stored["answer"]["mac"] == _hmac(
        stored["code"], "ragon-enrol-server|" + stored["nonce"] + "|" + stored["answer"]["bundle"]
    ), "the vector's proof is not the documented HMAC"
