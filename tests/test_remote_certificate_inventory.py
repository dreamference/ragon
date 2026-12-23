"""The certificate inventory projects verified local TLS material without secrets or writes."""

import ast
import datetime
import inspect
import json
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization

from dreamference.node.node_identity import NodeIdentity
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_certificate_inventory import (
    CONTROL_PLANE,
    MODEL_CA,
    MODEL_LEAF,
    OVERLAY_CA,
    RELAY,
    RemoteCertificateInventory,
)
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, ModelGateTls

NODE_ID = "7bf13a7f-0d54-4e56-9c46-50be82abfb5b"
OTHER_NODE_ID = "629ae2cd-4a80-4dcb-ae3f-a3c6b0cef09c"
BOX = "box.example.test"
RELAY_NAME = "relay.example.test"
SECRET = "synthetic-issuer-credential"


def inventory():
    return {row["service"]: row for row in RemoteCertificateInventory.read()}


def assert_certificate(row, path, issuer_path, evidence):
    leaf = x509.load_pem_x509_certificate(path.read_bytes())
    issuer = x509.load_pem_x509_certificate(issuer_path.read_bytes())
    assert row == {
        "node_id": NODE_ID,
        "service": row["service"],
        "state": "available",
        "renewal": "unavailable",
        "revocation": "unavailable",
        "evidence": evidence,
        "expires_at": leaf.not_valid_after_utc.isoformat(),
        "fingerprint": leaf.fingerprint(hashes.SHA256()).hex(),
        "issuer_fingerprint": issuer.fingerprint(hashes.SHA256()).hex(),
    }


@pytest.fixture
def local_node(monkeypatch, tmp_path):
    identity = tmp_path / "node-id"
    identity.write_text(NODE_ID, encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "path", lambda: identity)
    monkeypatch.setattr(RemoteSettings, "folder", lambda: tmp_path / "remote")
    monkeypatch.setattr(ModelGateTls, "directory", lambda: tmp_path / "model-gate")
    monkeypatch.setattr(ModelGateTls, "names", lambda: ["node.example.test", "localhost"])
    return identity


@pytest.fixture
def overlay(local_node):
    import shutil

    if shutil.which("openssl") is None:
        pytest.skip("RemoteCertificateAuthority shells out to openssl")
    record = {
        "dns_name": BOX,
        "overlay_name": RemoteSettings.overlay_name(NODE_ID),
        "ssh": SECRET,
    }
    RemoteSettings.write(record)
    assert RemoteCertificateAuthority.ensure(BOX)
    control = RemoteCertificateAuthority.issue("control-plane", [BOX])
    assert control is not None
    relay = RemoteCertificateAuthority.issue("relay", [BOX])
    assert relay is not None
    RemoteSettings.write_private("server/tls.crt", control[0].read_text(encoding="utf-8"))
    RemoteSettings.write_private("server/tls.key", SECRET)
    return record


def test_provider_parses_with_the_python_311_grammar():
    source = Path(inspect.getfile(RemoteCertificateInventory))
    ast.parse(source.read_bytes(), filename=str(source), feature_version=(3, 11))


@pytest.mark.parametrize("box_only", [False, True])
def test_inventory_uses_issuer_scope_for_the_configured_name(overlay, box_only):
    # The CA already belongs to BOX. A saved scope is optional on box-only nodes.
    record = {**overlay, "dns_name": "box.other.test", "box_only": box_only}
    if not box_only:
        record["ca_scope"] = "other.test"
    RemoteSettings.write(record)
    rows = inventory()
    private_services = (OVERLAY_CA, RELAY) if box_only else (OVERLAY_CA, RELAY, CONTROL_PLANE)
    for service in private_services:
        assert rows[service] == {
            "node_id": NODE_ID,
            "service": service,
            "state": "unavailable",
            "renewal": "unavailable",
            "revocation": "unavailable",
            "reason": "certificate_unverified",
        }
    if box_only:
        assert rows[CONTROL_PLANE]["state"] == "not_configured"


def test_overlay_anchor_requires_critical_dns_scope(local_node, monkeypatch):
    issuer = RemoteCertificateAuthority
    monkeypatch.setattr(issuer, "constraints", lambda hosts: f"permitted;DNS:{hosts[0]}")
    assert issuer.ensure("example.test")
    assert issuer.permits(BOX)
    RemoteSettings.write({"dns_name": BOX, "overlay_name": RemoteSettings.overlay_name(NODE_ID)})
    row = inventory()[OVERLAY_CA]
    assert row["state"] == "unavailable"
    assert row["reason"] == "certificate_unverified"
    assert "issuer_fingerprint" not in row


def test_inventory_reports_expiry_of_scoped_private_leaf(overlay):
    ca_path = RemoteCertificateAuthority.ca_certificate()
    issuer = x509.load_pem_x509_certificate(ca_path.read_bytes())
    key = serialization.load_pem_private_key(RemoteCertificateAuthority.ca_key().read_bytes(), None)
    relay_path = RemoteSettings.path("certs", "relay.crt")
    relay = x509.load_pem_x509_certificate(relay_path.read_bytes())
    expired = (
        x509.CertificateBuilder()
        .subject_name(relay.subject)
        .issuer_name(issuer.subject)
        .public_key(relay.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(datetime.datetime(2020, 1, 1, tzinfo=datetime.UTC))
        .not_valid_after(datetime.datetime(2021, 1, 1, tzinfo=datetime.UTC))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(BOX)]), critical=False)
        .sign(key, hashes.SHA256())
    )
    relay_path.write_bytes(expired.public_bytes(serialization.Encoding.PEM))
    assert_certificate(inventory()[RELAY], relay_path, ca_path, "locally_issued")


def test_inventory_checks_model_and_overlay_certificates_without_reading_keys(overlay, monkeypatch):
    model = ModelGateTls.ensure()
    read_bytes, read_text = Path.read_bytes, Path.read_text

    def public_only(read):
        def checked(path, *args, **kwargs):
            assert not path.name.endswith(".key")
            return read(path, *args, **kwargs)

        return checked

    with monkeypatch.context() as guarded:
        guarded.setattr(Path, "read_bytes", public_only(read_bytes))
        guarded.setattr(Path, "read_text", public_only(read_text))
        rows = inventory()

    overlay_ca = RemoteCertificateAuthority.ca_certificate()
    assert_certificate(rows[MODEL_CA], model / CA_CERT, model / CA_CERT, "local_trust_anchor")
    assert_certificate(
        rows[MODEL_LEAF], model / SERVER_CERT, model / CA_CERT, "configured_listener_file"
    )
    assert_certificate(rows[OVERLAY_CA], overlay_ca, overlay_ca, "local_trust_anchor")
    assert_certificate(
        rows[CONTROL_PLANE],
        RemotePublicCertificate.served_files()[0],
        overlay_ca,
        "configured_listener_file",
    )
    assert_certificate(
        rows[RELAY], RemoteSettings.path("certs", "relay.crt"), overlay_ca, "locally_issued"
    )
    payload = json.dumps(rows)
    assert SECRET not in payload
    assert "-----BEGIN" not in payload
    assert str(model) not in payload
    assert BOX not in payload


def test_inventory_distinguishes_absent_remote_setup_from_unreadable_state(local_node):
    rows = inventory()
    assert rows[OVERLAY_CA]["state"] == "not_configured"
    assert rows[MODEL_LEAF]["state"] == "unavailable"
    assert not ModelGateTls.directory().exists()

    RemoteSettings.write_private("remote.json", SECRET)
    rows = inventory()
    assert rows[OVERLAY_CA]["state"] == "unavailable"
    assert rows[OVERLAY_CA]["reason"] == "remote_settings_unavailable"
    assert SECRET not in json.dumps(rows)


def test_inventory_requires_existing_node_identity_and_remote_binding(local_node, overlay):
    local_node.write_text(OTHER_NODE_ID, encoding="utf-8")
    rows = inventory()
    assert rows[OVERLAY_CA]["reason"] == "remote_node_binding_unverified"
    assert "fingerprint" not in rows[CONTROL_PLANE]

    local_node.write_bytes(b"\xff")
    for row in inventory().values():
        assert row["reason"] == "node_identity_unavailable"
        assert "node_id" not in row


def test_inventory_refuses_wrong_name_wrong_issuer_and_missing_certificate(overlay, tmp_path):
    model = ModelGateTls.ensure(names=["wrong.example.test"])
    rows = inventory()
    assert rows[MODEL_LEAF]["reason"] == "certificate_name_unverified"

    unrelated = ModelGateTls.ensure(tmp_path / "unrelated", [BOX])
    control = RemotePublicCertificate.served_files()[0]
    control.write_bytes((unrelated / SERVER_CERT).read_bytes())
    assert inventory()[CONTROL_PLANE]["state"] == "unavailable"

    RemoteCertificateAuthority.ca_certificate().unlink()
    control.unlink()
    rows = inventory()
    for service in (OVERLAY_CA, CONTROL_PLANE, RELAY):
        assert rows[service]["state"] == "unavailable"
        assert "expires_at" not in rows[service]
    assert (model / SERVER_CERT).is_file()


def test_inventory_binds_public_leaves_to_configured_copy_and_last_verified_push(overlay, tmp_path):
    issuer = ModelGateTls.ensure(tmp_path / "public-issuer", [BOX]) / CA_CERT
    for name in (BOX, RELAY_NAME):
        ModelGateTls.create_server_certificate(issuer.parent, [name])
        cached = RemotePublicCertificate.files(name)[0]
        cached.parent.mkdir(parents=True, exist_ok=True)
        cached.write_bytes((issuer.parent / SERVER_CERT).read_bytes() + issuer.read_bytes())

    control_cached = RemotePublicCertificate.files(BOX)[0]
    control = RemotePublicCertificate.served_files()[0]
    control.write_bytes(control_cached.read_bytes())
    relay = RemotePublicCertificate.files(RELAY_NAME)[0]
    record = {**overlay, "public_certificate": True, "relay_name": RELAY_NAME}
    RemoteSettings.write({**record, "relay_pushed": RemotePublicCertificate.fingerprint(relay)})

    RemoteCertificateAuthority.ca_certificate().unlink()
    rows = inventory()
    assert rows[OVERLAY_CA]["state"] == "unavailable"
    assert_certificate(rows[CONTROL_PLANE], control, issuer, "configured_listener_file")
    assert_certificate(rows[RELAY], relay, issuer, "last_verified_push")

    RemoteSettings.write({**record, "relay_pushed": SECRET})
    control_cached.unlink()
    rows = inventory()
    for service in (CONTROL_PLANE, RELAY):
        assert rows[service]["state"] == "unavailable"
        assert rows[service]["reason"] == "public_certificate_binding_unverified"
        assert "fingerprint" not in rows[service]
    assert SECRET not in json.dumps(rows)


def test_inventory_refuses_public_metadata_with_no_issuer_even_when_fingerprint_matches(
    overlay, tmp_path
):
    leaf = ModelGateTls.ensure(tmp_path / "relay", [RELAY_NAME]) / SERVER_CERT
    cached = RemotePublicCertificate.files(RELAY_NAME)[0]
    cached.parent.mkdir(parents=True)
    cached.write_bytes(leaf.read_bytes())
    RemoteSettings.write(
        {
            **overlay,
            "relay_name": RELAY_NAME,
            "relay_pushed": RemotePublicCertificate.fingerprint(leaf),
        }
    )
    row = inventory()[RELAY]
    assert row["reason"] == "public_certificate_binding_unverified"
    assert row["state"] == "unavailable"
    assert "issuer_fingerprint" not in row


def test_box_only_setup_does_not_report_old_control_plane_files(overlay):
    RemoteSettings.write({**overlay, "box_only": True})
    rows = inventory()
    assert rows[RELAY]["state"] == "available"
    assert rows[CONTROL_PLANE]["state"] == "not_configured"
    assert "fingerprint" not in rows[CONTROL_PLANE]


def test_overlay_anchor_excluded_subtree_takes_precedence_over_permitted_scope(
    local_node, monkeypatch
):
    issuer = RemoteCertificateAuthority
    monkeypatch.setattr(
        issuer,
        "constraints",
        lambda hosts: f"critical,permitted;DNS:.{hosts[0]},excluded;DNS:{BOX}",
    )
    assert issuer.ensure("example.test")
    assert issuer.permits(BOX)
    RemoteSettings.write({"dns_name": BOX, "overlay_name": RemoteSettings.overlay_name(NODE_ID)})
    row = inventory()[OVERLAY_CA]
    assert row["state"] == "unavailable"
    assert row["reason"] == "certificate_unverified"
    assert "fingerprint" not in row
    assert "issuer_fingerprint" not in row
