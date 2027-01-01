"""Prove the shared clock through a timer command and a real chain reader."""

import os
import subprocess
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final

import pytest
from certificate_clock import CertificateClock
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509

from tests.test_cluster_certificates import Authority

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
    certificate_clock: CertificateClock, tmp_path: Path
) -> None:
    env = certificate_clock.helper_env()
    initial = certificate_clock.now
    for attempt, offset in enumerate((0, -365, 365, 0)):
        certificate_clock.set(initial + timedelta(days=offset))
        authority = Authority(tmp_path / f"authority-{attempt}", edit=certificate_clock.helper_copy)
        result = subprocess.run(
            [*authority.helper, "cluster-ca", "init"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        assert result.returncode == 0, result.stderr
        certificate = x509.load_pem_x509_certificate((authority.ca / "ca.pem").read_bytes())
        assert certificate.not_valid_before_utc == certificate_clock.now - timedelta(days=1)
        thirty_years_on = certificate_clock.now.replace(year=certificate_clock.now.year + 30)
        assert certificate.not_valid_after_utc == thirty_years_on


def test_process_env_supplies_the_moving_timestamp_to_a_stand_in(
    certificate_clock: CertificateClock, tmp_path: Path
) -> None:
    library = tmp_path / "libfaketime.so"
    library.touch()
    original = os.environ.copy()
    env = certificate_clock.process_env(library)
    assert env.pop("LD_PRELOAD") == str(library.resolve())
    assert env["TZ"] == "UTC"
    assert env["FAKETIME_NO_CACHE"] == "1"
    assert env["FAKETIME_DONT_FAKE_MONOTONIC"] == "1"
    assert os.environ == original

    # The stand-in reads the same timestamp contract without loading a native library.
    command = [
        sys.executable,
        "-c",
        "import os; from pathlib import Path; "
        "print(Path(os.environ['FAKETIME_TIMESTAMP_FILE']).read_text())",
    ]
    for days in (0, 3, -6):
        certificate_clock.advance(timedelta(days=days))
        stamp = subprocess.check_output(command, env=env, text=True).strip()
        assert stamp == certificate_clock.now.strftime("%Y-%m-%d %H:%M:%S")


def test_a_timer_that_ignores_the_clock_issues_an_already_expired_chain(
    certificate_clock: CertificateClock, tmp_path: Path
) -> None:
    certificate_clock.set(datetime.now(UTC).replace(microsecond=0) + timedelta(days=3))
    script = tmp_path / "wall_timer.py"
    script.write_text(
        TIMER.replace(
            'now = datetime.fromtimestamp(int(subprocess.check_output(["date", "+%s"])), UTC)',
            "now = datetime.now(UTC)",
        ),
        encoding="utf-8",
    )
    subprocess.run(
        [sys.executable, str(script), str(tmp_path), "30", "2"],
        env=certificate_clock.helper_env(),
        check=True,
    )
    leaf = tmp_path / "leaf.pem"
    authority = tmp_path / "authority.pem"
    refused = subprocess.run(
        ["openssl", "verify", *certificate_clock.verify_time, "-CAfile", authority, leaf],
        capture_output=True,
        text=True,
        check=False,
    )
    assert refused.returncode != 0
    assert "error 10 at 0 depth lookup: certificate has expired" in refused.stderr
