"""The per-node Matrix CA (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §8, row R17 M1 (d)).

`openssl` runs for real, in a scratch `HOME`; nothing else is touched.
"""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
from dreamference.node.service_key import is_private_path
from dreamference.remote import RemoteCertificateAuthority

pytestmark = pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")

NAME = "ragon-0b6f3f6e.netbird.selfhosted"
OTHER = "ragon-99999999.netbird.selfhosted"
BOX = "remote.example.org"


@pytest.fixture(autouse=True)
def home(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    return tmp_path


def _assert_private(path: Path, mode: int) -> None:
    """POSIX: the mode; Windows (chmod is a no-op on NTFS): an owner-only ACL."""
    if os.name == "nt":
        assert is_private_path(path)
    else:
        assert oct(path.stat().st_mode & 0o777) == oct(mode)


def _openssl(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["openssl", *args], capture_output=True, text=True, check=False)


def _verifies(ca: Path, leaf: Path) -> bool:
    return _openssl("verify", "-CAfile", str(ca), str(leaf)).returncode == 0


def test_the_leaf_chains_to_the_matrix_ca_and_covers_the_name():
    issued = MatrixCertificateAuthority.ensure_certificate("matrix", [NAME])
    assert issued is not None
    certificate, key = issued
    assert _verifies(MatrixCertificateAuthority.ca_certificate(), certificate)
    assert (
        f"DNS:{NAME}"
        in _openssl("x509", "-in", str(certificate), "-noout", "-ext", "subjectAltName").stdout
    )
    _assert_private(key, 0o600)


def test_the_ca_is_private_p256_pathlen_zero_and_permits_only_the_matrix_name():
    assert MatrixCertificateAuthority.ensure_ca([NAME])
    ca = MatrixCertificateAuthority.ca_certificate()
    _assert_private(MatrixCertificateAuthority.ca_key(), 0o600)
    _assert_private(ca.parent, 0o700)
    assert ca.parent != RemoteCertificateAuthority.ca_certificate().parent, "beside, not the same"
    text = _openssl("x509", "-in", str(ca), "-noout", "-text").stdout
    assert "prime256v1" in text and "pathlen:0" in text and "CA:TRUE" in text
    assert "Name Constraints: critical" in text
    assert text.count("DNS:") == 1 and f"DNS:{NAME}" in text
    assert "Excluded" not in text
    assert MatrixCertificateAuthority.constrained_to([NAME])
    assert not MatrixCertificateAuthority.constrained_to([NAME, OTHER])
    assert not MatrixCertificateAuthority.constrained_to([OTHER])


def test_the_matrix_ca_refuses_to_sign_any_other_name():
    MatrixCertificateAuthority.ensure_ca([NAME])
    MatrixCertificateAuthority.issue("stray", [OTHER])
    stray = Path(MatrixCertificateAuthority.ca_certificate().parent.parent, "certs", "stray.crt")
    assert not _verifies(MatrixCertificateAuthority.ca_certificate(), stray)


def test_a_leaf_signed_by_the_remote_access_ca_is_replaced_by_one_from_the_matrix_ca():
    assert RemoteCertificateAuthority.ensure(BOX)
    old = RemoteCertificateAuthority.ensure_certificate("matrix", [NAME])
    assert old is not None
    before = old[0].read_bytes()
    issued = MatrixCertificateAuthority.ensure_certificate("matrix", [NAME])
    assert issued is not None and issued[0].read_bytes() != before
    assert _verifies(MatrixCertificateAuthority.ca_certificate(), issued[0])


def test_a_current_leaf_is_kept():
    first = MatrixCertificateAuthority.ensure_certificate("matrix", [NAME])
    assert first is not None
    kept = first[0].read_bytes()
    assert MatrixCertificateAuthority.ensure_certificate("matrix", [NAME]) == first
    assert first[0].read_bytes() == kept


def test_a_renamed_node_gets_a_new_matrix_ca_and_leaf():
    MatrixCertificateAuthority.ensure_certificate("matrix", [NAME])
    again = MatrixCertificateAuthority.ensure_certificate("matrix", [OTHER])
    assert again is not None
    assert MatrixCertificateAuthority.constrained_to([OTHER])
    assert _verifies(MatrixCertificateAuthority.ca_certificate(), again[0])


def test_the_matrix_ca_is_not_the_remote_access_ca():
    RemoteCertificateAuthority.ensure(BOX)
    MatrixCertificateAuthority.ensure_ca([NAME])
    assert (
        RemoteCertificateAuthority.ca_certificate().read_bytes()
        != MatrixCertificateAuthority.ca_certificate().read_bytes()
    )


def test_a_failing_openssl_returns_none(monkeypatch, caplog):
    monkeypatch.setattr(
        MatrixCertificateAuthority,
        "_run",
        classmethod(
            lambda cls, argv, input_text=None: subprocess.CompletedProcess(argv, 1, "", "no")
        ),
    )
    assert MatrixCertificateAuthority.ensure_certificate("matrix", [NAME]) is None
    assert "Matrix CA" in caplog.text
