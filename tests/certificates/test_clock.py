"""Prove the shared clock through a timer command and a real chain reader."""

import subprocess
import sys
from datetime import UTC, timedelta
from pathlib import Path
from typing import Final

import pytest
from certificate_clock import CertificateClock
from certificate_clock import certificate_clock as certificate_clock

TIMER: Final = """
import subprocess
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.x509.oid import NameOID

now = datetime.fromtimestamp(int(subprocess.check_output(["date", "+%s"])), UTC)
folder = Path(sys.argv[1])
ca_days, leaf_days = map(int, sys.argv[2:])
leaf = folder / "leaf.pem"
authority = folder / "authority.pem"
if leaf.exists():
    old = x509.load_pem_x509_certificate(leaf.read_bytes())
    old_ca = x509.load_pem_x509_certificate(authority.read_bytes())
    if now < min(old.not_valid_after_utc, old_ca.not_valid_after_utc):
        raise SystemExit(0)

def issue(name, key, issuer, signer, days, *, is_ca):
    return (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(issuer)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now)
        .not_valid_after(now + timedelta(days=days))
        .add_extension(x509.BasicConstraints(ca=is_ca, path_length=None), critical=True)
        .sign(signer, None)
        .public_bytes(serialization.Encoding.PEM)
    )

key = Ed25519PrivateKey.generate()
ca_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "stand-in authority")])
leaf_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "stand-in leaf")])
authority.write_bytes(issue(ca_name, key, ca_name, key, ca_days, is_ca=True))
leaf.write_bytes(issue(
    leaf_name, Ed25519PrivateKey.generate(), ca_name, key, leaf_days, is_ca=False,
))
"""


@pytest.mark.parametrize(("authority_life", "leaf_life"), [(30, 2), (2, 30)])
def test_clock_refuses_the_old_chain_then_accepts_the_timers_replacement(
    certificate_clock: CertificateClock, tmp_path: Path, authority_life: int, leaf_life: int
) -> None:
    script = tmp_path / "timer.py"
    script.write_text(TIMER, encoding="utf-8")
    timer = [sys.executable, str(script), str(tmp_path), str(authority_life), str(leaf_life)]
    env = certificate_clock.helper_env()
    leaf = tmp_path / "leaf.pem"
    authority = tmp_path / "authority.pem"

    subprocess.run(timer, env=env, check=True)
    subprocess.run(
        ["openssl", "verify", *certificate_clock.verify_time, "-CAfile", authority, leaf],
        check=True,
        capture_output=True,
    )
    old_leaf = leaf.read_bytes()
    certificate_clock.advance(timedelta(days=3))
    verify = ["openssl", "verify", *certificate_clock.verify_time, "-CAfile", authority, leaf]
    refused = subprocess.run(verify, capture_output=True, check=False, text=True)
    depth = 1 if authority_life < leaf_life else 0
    assert f"error 10 at {depth} depth lookup: certificate has expired" in refused.stderr
    assert refused.returncode != 0

    subprocess.run(timer, env=env, check=True)
    assert leaf.read_bytes() != old_leaf
    subprocess.run(verify, check=True, capture_output=True)


def test_the_copied_helper_sees_jumps_and_recovery_in_one_environment(
    certificate_clock: CertificateClock,
) -> None:
    env = certificate_clock.helper_env()
    initial = certificate_clock.now
    for offset in (-365, 365, 0):
        certificate_clock.set(initial + timedelta(days=offset))
        result = subprocess.check_output(["date", "+%s"], env=env, text=True)
        assert int(result) == certificate_clock.epoch
        result = subprocess.check_output(
            ["date", "-u", "-d", "1 day ago", "+%Y%m%d%H%M%SZ"],
            env=env,
            text=True,
        )
        yesterday = certificate_clock.now.astimezone(UTC) - timedelta(days=1)
        assert result.strip() == yesterday.strftime("%Y%m%d%H%M%SZ")
