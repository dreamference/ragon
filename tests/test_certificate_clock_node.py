"""Exercise the node issuer and OpenSSL at the same moving instant."""

import subprocess
from datetime import UTC, datetime, timedelta
from types import SimpleNamespace

import pytest

from dreamference.vllm_server import model_gate_tls
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.certificate_clock import certificate_clock as certificate_clock


@pytest.fixture
def issuer_clock(monkeypatch, certificate_clock):
    """Drive the issuer clock on both the legacy and the generation implementation."""
    clock = certificate_clock

    class ClockDatetime(datetime):
        @classmethod
        def now(cls, tz=None):
            assert tz == UTC
            return clock.now

    monkeypatch.setattr(
        model_gate_tls,
        "datetime",
        SimpleNamespace(datetime=ClockDatetime, timedelta=timedelta, UTC=UTC),
    )
    return clock


def verify(clock, folder, *, authority=None, leaf=None):
    """Check hostname, server usage and the complete chain at the fixture instant."""
    return subprocess.run(
        [
            "openssl",
            "verify",
            *clock.verify_time,
            "-purpose",
            "sslserver",
            "-verify_hostname",
            "localhost",
            "-CAfile",
            str(authority or folder / "ca.pem"),
            str(leaf or folder / "server.pem"),
        ],
        capture_output=True,
        text=True,
        check=False,
    )


def test_node_leaf_renews_before_and_after_expiry(tmp_path, issuer_clock):
    clock = issuer_clock
    folder = tmp_path / "tls"
    gate = tmp_path / "gate"
    staged = gate / "tls"
    ModelGateTls.ensure(folder, ["localhost"])
    ModelGateTls.stage(folder, gate)
    leaf = staged / "server.pem"
    original = tmp_path / "original.pem"
    original.write_bytes(leaf.read_bytes())
    clock.advance(timedelta(days=800))
    assert verify(clock, staged, leaf=original).returncode == 0
    ModelGateTls.ensure(folder, ["localhost"])
    ModelGateTls.stage(folder, gate)
    assert leaf.read_bytes() != original.read_bytes()
    assert verify(clock, staged).returncode == 0

    original.write_bytes(leaf.read_bytes())
    clock.advance(timedelta(days=826))
    assert verify(clock, staged, leaf=original).returncode != 0
    ModelGateTls.ensure(folder, ["localhost"])
    ModelGateTls.stage(folder, gate)
    # A clock half a day behind issuance still accepts the new leaf. The old
    # one has already expired then, so serving the cached leaf cannot pass.
    clock.advance(timedelta(hours=-12))
    assert verify(clock, staged, leaf=original).returncode != 0
    result = verify(clock, staged)
    assert result.returncode == 0, result.stderr


def test_node_clock_correction_uses_the_retained_pair(tmp_path, issuer_clock, caplog):
    clock = issuer_clock
    folder = tmp_path / "tls"
    gate = tmp_path / "gate"
    staged = gate / "tls"
    start = clock.now
    ModelGateTls.stage(ModelGateTls.ensure(folder, ["localhost"]), gate)
    original = (staged / "server.pem").read_bytes()
    clock.advance(timedelta(days=800))
    ModelGateTls.stage(ModelGateTls.ensure(folder, ["localhost"]), gate)
    assert (staged / "server.pem").read_bytes() != original
    clock.set(start + timedelta(days=7))
    assert verify(clock, staged).returncode != 0
    ModelGateTls.stage(ModelGateTls.ensure(folder, ["localhost"]), gate)
    assert "clock" in caplog.text.lower()
    assert (staged / "server.pem").read_bytes() == original
    assert verify(clock, staged).returncode == 0

    ModelGateTls.stage(ModelGateTls.ensure(folder, ["localhost"]), gate)
    assert (staged / "server.pem").read_bytes() != original
    assert verify(clock, staged).returncode == 0
