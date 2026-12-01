"""The per-node web CA (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §16.4.4, row R17, test T15)."""

import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.remote.remote_web_certificate_authority import (
    RemoteWebCertificateAuthority as Web,
)

needs_openssl = pytest.mark.skipif(shutil.which("openssl") is None, reason="no openssl")
NODE_A = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
NODE_B = "11111111-2222-4333-8444-555555555555"


def verify(ca: Path, certificate: Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["openssl", "verify", "-CAfile", str(ca), str(certificate)], capture_output=True, text=True
    )


def leaf_for(ca: Path, key: Path, name: str, folder: Path) -> Path:
    request, certificate, extensions = folder / "l.csr", folder / "l.pem", folder / "l.ext"
    subprocess.run(
        ["openssl", "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
         "-subj", f"/CN={name}", "-keyout", str(folder / "l.key"), "-out", str(request)],
        capture_output=True, check=True,
    )  # fmt: skip
    extensions.write_text(f"subjectAltName=DNS:{name}\nbasicConstraints=critical,CA:FALSE\n")
    subprocess.run(
        ["openssl", "x509", "-req", "-in", str(request), "-CA", str(ca), "-CAkey", str(key),
         "-CAcreateserial", "-days", "30", "-out", str(certificate), "-extfile", str(extensions)],
        capture_output=True, check=True,
    )  # fmt: skip
    return certificate


def test_the_names_are_the_nodes_own_two():
    assert Web.names("ABC-1", "Netbird.Selfhosted.") == [
        "ragon-abc-1.netbird.selfhosted",
        "mightling-abc-1.netbird.selfhosted",
    ]


@needs_openssl
def test_the_web_ca_signs_only_its_nodes_names(tmp_path):
    assert Web.ensure(NODE_A)
    ca = Web.certificate()
    folder = Web.directory()
    assert oct((folder / "web-ca.key").stat().st_mode & 0o777) == "0o600"
    assert oct((folder / "web-server.key").stat().st_mode & 0o777) == "0o600"
    assert sorted(Web.permitted(ca)) == sorted(Web.names(NODE_A))
    text = subprocess.run(
        ["openssl", "x509", "-in", str(ca), "-noout", "-text"], capture_output=True, text=True
    ).stdout
    assert "pathlen:0" in text and "Name Constraints: critical" in text
    assert verify(ca, folder / "web-server.pem").returncode == 0
    for name in Web.names(NODE_A):
        assert f"DNS:{name}" in subprocess.run(
            ["openssl", "x509", "-in", str(folder / "web-server.pem"), "-noout", "-ext", "subjectAltName"],
            capture_output=True, text=True,
        ).stdout  # fmt: skip
    # A certificate for another node's name (B's) under A's web CA does not verify.
    stray = leaf_for(ca, folder / "web-ca.key", Web.names(NODE_B)[0], tmp_path)
    result = verify(ca, stray)
    assert result.returncode != 0 and "permitted subtree violation" in result.stdout + result.stderr


@needs_openssl
def test_the_web_ca_is_kept_until_the_names_change():
    assert Web.ensure(NODE_A)
    before = Web.certificate().read_text()
    assert Web.ensure(NODE_A)
    assert Web.certificate().read_text() == before
    assert Web.ensure(NODE_A, "other.selfhosted")
    assert Web.certificate().read_text() != before
    assert sorted(Web.permitted(Web.certificate())) == sorted(Web.names(NODE_A, "other.selfhosted"))
