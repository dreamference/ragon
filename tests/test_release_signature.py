"""ReleaseSignature: manifest digests, signer lines and the ssh-keygen failure mapping."""

import hashlib
import subprocess
from pathlib import Path

import pytest

from dreamference import release_signature as rs
from dreamference.release_signature import ReleaseSignature

KEY = "ssh-ed25519 AAAAC3Nza"


def _bundle(
    tmp_path: Path, manifest: str | None = None, install: bytes = b"i", fit: bytes = b"f"
) -> Path:
    (tmp_path / "install.sh").write_bytes(install)
    (tmp_path / "fit.sh").write_bytes(fit)
    if manifest is None:
        manifest = (
            f"{hashlib.sha256(install).hexdigest()}  install.sh\n"
            f"{hashlib.sha256(fit).hexdigest()} *fit.sh\n"
        )
    (tmp_path / "SHA256SUMS").write_text(manifest)
    return tmp_path


@pytest.fixture(autouse=True)
def _verified(monkeypatch):
    calls = []
    monkeypatch.setattr(ReleaseSignature, "_verify", classmethod(lambda cls, *a: calls.append(a)))
    return calls


def test_signer_lines_keep_only_ed25519_keys():
    text = ReleaseSignature._signer_lines([KEY + " comment", "ssh-rsa AAAA x", "ssh-ed25519", ""])
    assert text == "ragon-release ssh-ed25519 AAAAC3Nza\n"


def test_node_checksums_returns_manifest_and_asset_digests(tmp_path):
    out = ReleaseSignature.node_checksums(_bundle(tmp_path))
    assert set(out) == {"SHA256SUMS", "install.sh", "fit.sh"}
    assert out["install.sh"] == hashlib.sha256(b"i").hexdigest()
    assert out["SHA256SUMS"] == hashlib.sha256((tmp_path / "SHA256SUMS").read_bytes()).hexdigest()


def test_node_checksums_rejects_a_changed_asset(tmp_path):
    bundle = _bundle(tmp_path)
    (bundle / "fit.sh").write_bytes(b"tampered")
    with pytest.raises(ValueError, match=r"fit\.sh does not match"):
        ReleaseSignature.node_checksums(bundle)


def test_node_checksums_rejects_unlisted_ambiguous_and_malformed(tmp_path):
    good = hashlib.sha256(b"i").hexdigest()
    with pytest.raises(ValueError, match=r"does not list install\.sh"):
        ReleaseSignature.node_checksums(_bundle(tmp_path, manifest=f"{good}  fit.sh\n"))
    twice = f"{good}  install.sh\n{good}  install.sh\n{good}  fit.sh\n"
    with pytest.raises(ValueError, match=r"ambiguous digest for install\.sh"):
        ReleaseSignature.node_checksums(_bundle(tmp_path, manifest=twice))
    with pytest.raises(ValueError, match=r"invalid or ambiguous digest for install\.sh"):
        ReleaseSignature.node_checksums(_bundle(tmp_path, manifest="ABC  install.sh\n"))


def test_node_checksums_rejects_a_missing_asset(tmp_path):
    bundle = _bundle(tmp_path)
    (bundle / "install.sh").unlink()
    with pytest.raises(ValueError, match=r"missing install\.sh"):
        ReleaseSignature.node_checksums(bundle)


def test_a_transition_key_is_verified_before_the_manifest(tmp_path, _verified):
    bundle = _bundle(tmp_path)
    (bundle / rs.TRANSITION).write_text(KEY + "\n")
    (bundle / (rs.TRANSITION + ".sig")).write_text("sig")
    ReleaseSignature.node_checksums(bundle)
    assert [c[3] for c in _verified] == ["ragon-release-key", rs.PRINCIPAL]


def test_verify_maps_failures(tmp_path, monkeypatch):
    monkeypatch.undo()  # drop the autouse stub
    signers = tmp_path / "allowed_signers"
    signers.write_text("")

    def run(result):
        def fake(*a, **k):
            if isinstance(result, Exception):
                raise result
            return subprocess.CompletedProcess(a, result)

        return fake

    for result, exc in [
        (1, ValueError),
        (FileNotFoundError(), OSError),
        (subprocess.TimeoutExpired("x", 1), OSError),
    ]:
        monkeypatch.setattr(rs.subprocess, "run", run(result))
        with pytest.raises(exc):
            ReleaseSignature._verify(b"d", tmp_path / "a.sig", signers, "ns")
    monkeypatch.setattr(rs.subprocess, "run", run(0))
    ReleaseSignature._verify(b"d", tmp_path / "a.sig", signers, "ns")
