"""The per-node Matrix CA (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §8, row R17 M1 (d)).

`openssl` runs for real, in a scratch `HOME`; nothing else is touched.
"""

import os
import shutil
import subprocess
from pathlib import Path

import pytest
from cryptography import x509

from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
from dreamference.node.service_key import is_private_path, set_windows_acl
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
    leaf = x509.load_pem_x509_certificate(certificate.read_bytes())
    san = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    assert NAME in san.get_values_for_type(x509.DNSName)
    _assert_private(key, 0o600)


def test_the_ca_is_private_p256_pathlen_zero_and_permits_only_the_matrix_name():
    assert MatrixCertificateAuthority.ensure_ca([NAME])
    ca = MatrixCertificateAuthority.ca_certificate()
    _assert_private(MatrixCertificateAuthority.ca_key(), 0o600)
    _assert_private(ca.parent, 0o700)
    assert ca.parent != RemoteCertificateAuthority.ca_certificate().parent, "beside, not the same"
    parsed = x509.load_pem_x509_certificate(ca.read_bytes())
    assert parsed.public_key().curve.name == "secp256r1"
    basic = parsed.extensions.get_extension_for_class(x509.BasicConstraints).value
    assert basic.ca and basic.path_length == 0
    constraints = parsed.extensions.get_extension_for_class(x509.NameConstraints)
    assert constraints.critical
    assert [n.value for n in constraints.value.permitted_subtrees] == [NAME]
    assert not constraints.value.excluded_subtrees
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


def _broaden(path: Path) -> None:
    """Makes `path` readable by others: POSIX mode bits, or a real Users-readable Windows ACL."""
    if os.name == "nt":
        set_windows_acl(path, private=False)
    else:
        path.chmod(0o755 if path.is_dir() else 0o644)
    assert not is_private_path(path)


def test_a_kept_matrix_ca_key_and_its_folder_are_made_private_again():
    assert MatrixCertificateAuthority.ensure_ca([NAME])
    key = MatrixCertificateAuthority.ca_key()
    before = key.read_bytes()
    _broaden(key)
    _broaden(key.parent)
    assert MatrixCertificateAuthority.ensure_ca([NAME])
    assert key.read_bytes() == before
    assert is_private_path(key) and is_private_path(key.parent)


def test_a_kept_remote_ca_and_leaf_keys_are_made_private_again():
    assert RemoteCertificateAuthority.ensure([BOX])
    key = RemoteCertificateAuthority.ca_key()
    before = key.read_bytes()
    _broaden(key)
    _broaden(key.parent)
    assert RemoteCertificateAuthority.ensure([BOX])
    assert key.read_bytes() == before
    assert is_private_path(key) and is_private_path(key.parent)
    issued = RemoteCertificateAuthority.ensure_certificate("relay", [BOX])
    assert issued is not None
    leaf = issued[1]
    leaf_before = leaf.read_bytes()
    _broaden(leaf)
    _broaden(leaf.parent)
    assert RemoteCertificateAuthority.ensure_certificate("relay", [BOX]) == issued
    assert leaf.read_bytes() == leaf_before
    assert is_private_path(leaf) and is_private_path(leaf.parent)


def test_rotate_protects_an_existing_broad_folder_before_the_new_key_is_made(monkeypatch):
    assert RemoteCertificateAuthority.ensure([BOX])
    folder = RemoteCertificateAuthority.ca_key().parent
    _broaden(folder)
    seen: list[bool] = []
    real = RemoteCertificateAuthority._make.__func__

    def spy(cls, hosts, key, certificate):
        seen.append(is_private_path(folder))
        return real(cls, hosts, key, certificate)

    monkeypatch.setattr(RemoteCertificateAuthority, "_make", classmethod(spy))
    assert RemoteCertificateAuthority.rotate([BOX])
    assert seen == [True]


def _acl_log(monkeypatch) -> list[tuple[Path, bool]]:
    """Stubs the Windows ACL calls (a no-op on Linux) and records them in order."""
    calls: list[tuple[Path, bool]] = []

    def record(path, private=True):
        calls.append((Path(path), private))

    monkeypatch.setattr("dreamference.chat.matrix_certificate_authority.set_windows_acl", record)
    monkeypatch.setattr("dreamference.remote.remote_certificate_authority.set_windows_acl", record)
    return calls


@pytest.mark.parametrize("openssl_fails", [False, True])
def test_a_name_change_protects_the_existing_key_before_openssl_runs(monkeypatch, openssl_fails):
    assert MatrixCertificateAuthority.ensure_ca([NAME])
    key = MatrixCertificateAuthority.ca_key()
    calls = _acl_log(monkeypatch)
    real = MatrixCertificateAuthority._run.__func__
    seen: list[bool] = []

    def spy(cls, argv, input_text=None):
        if argv[:2] == ["openssl", "req"]:
            seen.append((key, True) in calls)
            if openssl_fails:
                return subprocess.CompletedProcess(argv, 1, "", "no")
        return real(cls, argv, input_text)

    monkeypatch.setattr(MatrixCertificateAuthority, "_run", classmethod(spy))
    assert MatrixCertificateAuthority.ensure_ca([OTHER]) is (not openssl_fails)
    assert seen == [True]
