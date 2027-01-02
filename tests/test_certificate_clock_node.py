"""Exercise the node issuer and OpenSSL at the same moving instant."""

import asyncio
import os
import re
import shlex
import subprocess
import sys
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


def test_first_issue_before_build_date_then_hold_renewal(tmp_path, issuer_clock, caplog):
    folder = tmp_path / "tls"
    floor = datetime.fromtimestamp(model_gate_tls.BUILD_NOT_BEFORE, UTC)
    issuer_clock.set(floor - timedelta(days=2))
    ModelGateTls.ensure(folder, ["localhost"])
    original = (folder / "server.pem").read_bytes()
    assert verify(issuer_clock, folder).returncode == 0
    issuer_clock.advance(timedelta(days=1))
    ModelGateTls.ensure(folder, ["localhost", "new.local"])
    assert (folder / "server.pem").read_bytes() == original
    assert "clock is before the build date" in caplog.text


def test_reader_prefers_snapshot_valid_at_corrected_clock(tmp_path, issuer_clock):
    folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    start = issuer_clock.now
    issuer_clock.advance(timedelta(days=800))
    ModelGateTls.ensure(folder, ["localhost"])
    current, previous = ModelGateTls.snapshots(folder)
    issuer_clock.set(start + timedelta(days=7))
    assert list(ModelGateTls._tls_candidates(folder)) == [previous, current]


def test_future_authority_is_reissued_with_its_existing_key(tmp_path, issuer_clock):
    from cryptography import x509

    start = issuer_clock.now
    issuer_clock.advance(timedelta(days=800))
    folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    key = (folder / "ca.key").read_bytes()
    issuer_clock.set(start)
    ModelGateTls.ensure(folder, ["localhost"])
    ModelGateTls.ensure(folder, ["localhost"])
    ca = x509.load_pem_x509_certificate((folder / "ca.pem").read_bytes())
    assert ca.not_valid_before_utc == start - timedelta(days=1)
    assert (folder / "ca.key").read_bytes() == key


def _admin(*words):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(list(words))
    return result.value.code


def _installed_timer(monkeypatch, home):
    from dreamference.node.node_monitor_service import NodeMonitorService

    calls = []

    def systemctl(*arguments):
        calls.append(arguments)
        return subprocess.CompletedProcess(arguments, 0)

    monkeypatch.setattr(NodeMonitorService, "systemctl", systemctl)
    if sys.platform != "linux":
        # The fixture exercises Linux's units without a host user manager.
        from dreamference.node import certificate_run_timer

        monkeypatch.setattr(certificate_run_timer, "LINUX", sys.platform)
        monkeypatch.setattr(certificate_run_timer, "os", SimpleNamespace(geteuid=lambda: 1000))
    assert _admin("certificates", "schedule") == 0
    units = home / ".config/systemd/user"
    timer = units / "ragon-certificates.timer"
    assert ("enable", "--now", timer.name) in calls
    text = timer.read_text()
    service = next(
        (line.removeprefix("Unit=") for line in text.splitlines() if line.startswith("Unit=")),
        timer.with_suffix(".service").name,
    )
    command = next(
        line.removeprefix("ExecStart=")
        for line in (units / service).read_text().splitlines()
        if line.startswith("ExecStart=")
    )
    executable, *arguments = shlex.split(command)
    # The uninstaller recognizes the installed admin and takes the same-stem timer with it.
    assert executable == "%h/.local/bin/ragon-admin"
    assert service == timer.with_suffix(".service").name
    return text, arguments


def _calendar_tick(timer, clock, delta):
    calendar = next(
        line.removeprefix("OnCalendar=")
        for line in timer.splitlines()
        if line.startswith("OnCalendar=")
    )
    base = clock.now + delta
    result = subprocess.run(
        [
            "systemd-analyze",
            "calendar",
            f"--base-time={base:%Y-%m-%d %H:%M:%S} UTC",
            calendar,
        ],
        capture_output=True,
        text=True,
        check=True,
        env={**os.environ, "LC_ALL": "C", "TZ": "UTC"},
    )
    match = re.search(r"Next elapse: \S+ (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d) UTC", result.stdout)
    assert match, result.stdout
    clock.set(datetime.fromisoformat(match[1]).replace(tzinfo=UTC))
    assert base < clock.now <= base + timedelta(days=1)


@pytest.fixture
def scheduled_node(tmp_path, issuer_clock, monkeypatch):
    folder = ModelGateTls.directory()
    gate = tmp_path / "gate"
    gate.mkdir()
    monkeypatch.setattr("dreamference.vllm_server.model_gate.GATE_DIR", gate)
    from dreamference.vllm_server import model_gate_service

    boot_id = tmp_path / "boot-id"
    boot_id.write_text("6ae6bad4-0b22-4272-98ff-3b37384110b1\n")
    monkeypatch.setattr(model_gate_service, "BOOT_ID_PATH", boot_id, raising=False)
    ModelGateTls.stage(ModelGateTls.ensure(), gate)
    staged = gate / "tls"
    old = tmp_path / "old.pem"
    old.write_bytes((staged / "server.pem").read_bytes())
    timer, arguments = _installed_timer(monkeypatch, folder.parents[3])
    return issuer_clock, folder, gate, staged, old, timer, arguments


@pytest.mark.skipif(sys.platform != "linux", reason="systemd timer on Linux")
@pytest.mark.parametrize(
    ("days", "old_valid"),
    [(800, True), (826, False), (31 * 366, False)],
    ids=["before-expiry", "leaf-expired", "authority-expired"],
)
def test_installed_timer_replaces_node_chain(scheduled_node, days, old_valid):
    clock, _folder, _gate, staged, old, timer, arguments = scheduled_node
    old_ca = (staged / "ca.pem").read_bytes()
    _calendar_tick(timer, clock, timedelta(days=days))
    assert (verify(clock, staged, leaf=old).returncode == 0) is old_valid
    assert _admin(*arguments) == 0
    assert (staged / "server.pem").read_bytes() != old.read_bytes()
    assert ((staged / "ca.pem").read_bytes() != old_ca) is (days > 30 * 365)
    result = verify(clock, staged)
    assert result.returncode == 0, result.stderr


def test_boot_timer_renews_before_gate_binds(scheduled_node):
    from dreamference.vllm_server import model_gate_service

    clock, _folder, gate, staged, old, timer, arguments = scheduled_node
    assert "Persistent=true" in timer
    assert "OnBootSec=1s" in timer
    assert _admin(*arguments) == 0
    model_gate_service.BOOT_ID_PATH.write_text("6ae6bad4-0b22-4272-98ff-3b37384110b2\n")
    clock.advance(timedelta(days=826))
    assert verify(clock, staged, leaf=old).returncode != 0

    async def open_gate():
        service = model_gate_service.ModelGateService(
            ("127.0.0.1", 0), ("127.0.0.1", 1), str(gate), tls_dir=str(staged)
        )
        opening = asyncio.create_task(service.start())
        try:
            completed, _ = await asyncio.wait({opening}, timeout=0.1)
            assert not completed
            assert service.server is None
            assert _admin(*arguments) == 0
            port = await asyncio.wait_for(opening, timeout=3)
            assert service.tls_context is not None

            async def accept_tls():
                proc = await asyncio.create_subprocess_exec(
                    "openssl",
                    "s_client",
                    "-connect",
                    f"127.0.0.1:{port}",
                    "-servername",
                    "localhost",
                    "-verify_hostname",
                    "localhost",
                    "-verify_return_error",
                    "-CAfile",
                    str(staged / "ca.pem"),
                    *clock.verify_time,
                    stdin=asyncio.subprocess.DEVNULL,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                try:
                    output, error = await asyncio.wait_for(proc.communicate(), timeout=5)
                finally:
                    if proc.returncode is None:
                        proc.kill()
                        await proc.wait()
                assert proc.returncode == 0, error.decode()
                assert b"Verify return code: 0 (ok)" in output

            await accept_tls()
        finally:
            opening.cancel()
            await asyncio.gather(opening, return_exceptions=True)
            if service.following is not None:
                service.following.cancel()
            if service.server is not None:
                service.server.close()
                await service.server.wait_closed()

    asyncio.run(open_gate())


@pytest.mark.skipif(sys.platform != "linux", reason="systemd timer on Linux")
def test_admin_reports_fresh_node_leaf_without_replacing_it(scheduled_node, capsys):
    _clock, folder, _gate, staged, old, _timer, _arguments = scheduled_node
    pointer = (folder / "current").readlink()
    assert _admin("certificates", "renew") == 0
    assert (folder / "current").readlink() == pointer
    assert (staged / "server.pem").read_bytes() == old.read_bytes()
    assert "Node HTTPS certificate: current" in capsys.readouterr().out


@pytest.mark.skipif(sys.platform != "linux", reason="systemd timer on Linux")
def test_run_reports_failure_after_trying_remaining_entries(scheduled_node, monkeypatch, capsys):
    from dreamference.node import certificate_run

    def broken():
        raise OSError("disk unavailable")

    monkeypatch.setattr(
        certificate_run,
        "CERTIFICATES",
        (("Another certificate", broken), *certificate_run.CERTIFICATES),
    )
    clock, _folder, _gate, staged, old, _timer, arguments = scheduled_node
    clock.advance(timedelta(days=826))
    assert verify(clock, staged, leaf=old).returncode != 0
    assert _admin(*arguments) == 1
    output = capsys.readouterr()
    assert "Another certificate: disk unavailable" in output.err
    assert "Node HTTPS certificate: renewed" in output.out
    assert verify(clock, staged).returncode == 0


@pytest.mark.skipif(sys.platform != "linux", reason="systemd timer on Linux")
def test_installed_timer_recovers_after_backward_and_forward_clock_changes(scheduled_node):
    clock, _folder, _gate, staged, old, timer, arguments = scheduled_node
    initial = clock.now
    _calendar_tick(timer, clock, timedelta(days=800))
    assert _admin(*arguments) == 0
    due = (staged / "server.pem").read_bytes()
    assert due != old.read_bytes()

    clock.set(initial + timedelta(days=435))
    assert verify(clock, staged).returncode != 0
    assert _admin(*arguments) == 0
    assert (staged / "server.pem").read_bytes() == old.read_bytes()
    assert verify(clock, staged).returncode == 0

    clock.set(initial + timedelta(days=1630))
    assert verify(clock, staged).returncode != 0
    assert _admin(*arguments) == 0
    assert verify(clock, staged).returncode == 0

    clock.set(initial + timedelta(days=1265))
    assert verify(clock, staged).returncode != 0
    assert _admin(*arguments) == 0
    assert verify(clock, staged).returncode == 0
    assert _admin(*arguments) == 0
    assert verify(clock, staged).returncode == 0
