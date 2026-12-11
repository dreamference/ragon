"""The switch of the public page (PUBLIC_WEB row PW9).

The gates of `enable`, the first-enable notice, `disable`, `/airgapped on`, the egress audit's
declared exceptions.

Stand-ins only: a fake authority, a fake tunnel unit, a fake account probe, scripted typing
and loopback protocol fixtures.
"""

import datetime
import multiprocessing
import os
import socket
import ssl
import stat
import subprocess
import sys
import threading
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote import remote_public_web_admin as admin_module
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import leaf_der, loopback_serves
from dreamference.remote.remote_public_web_first_notice import (
    RISK_PARAGRAPH,
    PublicWebFirstNotice,
)
from dreamference.remote.remote_public_web_gates import no_account_store
from dreamference.remote.remote_public_web_setup import PublicWebSetup
from dreamference.remote.remote_public_web_tunnel import PUBLIC_TUNNEL_UNIT, PublicWebTunnel
from tests.test_remote_public_web_admin import FakeTunnel, Setup
from tests.test_remote_public_web_certificate import NAME

SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_PUBLIC_WEB.md"


@pytest.fixture
def setup(tmp_path: Path) -> Setup:
    return Setup(tmp_path)


def _nothing_happened(setup: Setup) -> None:
    assert not setup.settings.path.exists(), "the setting was not written"
    assert setup.rig.authority.log == [], "the authority was not asked"
    assert FakeTunnel.installed == [], "no route was started"


# -- the gates of enable -------------------------------------------------------------------------


def test_enable_is_refused_with_no_eligible_account(setup: Setup, capsys) -> None:
    setup.accounts.count = 0
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "No account has a password" in capsys.readouterr().out
    _nothing_happened(setup)
    assert setup.asked == 0, "the notice is not even shown for a page nobody can sign in to"


def test_enable_is_refused_when_the_accounts_cannot_be_checked(setup: Setup, capsys) -> None:
    setup.accounts.count = None
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "Cannot check" in capsys.readouterr().out
    _nothing_happened(setup)


def test_a_probe_that_raises_is_a_refusal(setup: Setup) -> None:
    def broken() -> int:
        raise OSError("down")

    setup.admin.accounts = broken
    assert setup.admin.enable(NAME, staging=True) == 1
    _nothing_happened(setup)


def test_the_default_probe_and_the_default_setup_check_fail_closed(monkeypatch) -> None:
    assert no_account_store() is None
    monkeypatch.setattr(
        "dreamference.remote.remote_public_web_setup.RemoteSettings.read", lambda: None
    )
    assert PublicWebSetup.done() is False
    monkeypatch.setattr(
        "dreamference.remote.remote_public_web_setup.RemoteSettings.read",
        lambda: {"dns_name": "box.example.org", "public_route_ready": "yes"},
    )
    assert PublicWebSetup.done() is False, "only a real true counts"
    monkeypatch.setattr(
        "dreamference.remote.remote_public_web_setup.RemoteSettings.read",
        lambda: {"dns_name": "box.example.org", "public_route_ready": True},
    )
    assert PublicWebSetup.done() is True


def test_enable_is_refused_without_setup(setup: Setup, capsys) -> None:
    setup.box_ready = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "web public setup" in capsys.readouterr().out
    _nothing_happened(setup)


def test_enable_is_refused_at_airgapped_on_with_the_sentence_and_before_anything(
    setup: Setup, capsys
) -> None:
    setup.rig.airgap = "on"
    assert setup.admin.enable(NAME, staging=True) == 1
    out = capsys.readouterr().out
    assert "/airgapped is on" in out and "network entrance" in out
    _nothing_happened(setup)
    assert setup.asked == 0


def test_an_unreadable_level_counts_as_on(setup: Setup) -> None:
    def broken() -> str:
        raise RuntimeError("no ragon")

    setup.admin.airgapped = broken
    assert setup.admin.enable(NAME, staging=True) == 1
    _nothing_happened(setup)


def test_enable_is_refused_without_remote_access(setup: Setup) -> None:
    setup.admin.dns_name = lambda: None
    assert setup.admin.enable(NAME, staging=True) == 1
    _nothing_happened(setup)


def test_a_route_that_does_not_start_leaves_the_page_off(setup: Setup, capsys) -> None:
    FakeTunnel.works = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "tunnel could not be started" in capsys.readouterr().out
    assert setup.settings.read() is None, "the setting is turned off again"


def test_the_route_and_responder_are_up_before_the_authority_is_asked(setup: Setup) -> None:
    seen: dict[str, object] = {}
    real = setup.rig.certificate.obtain

    def obtain(name: str, *, staging: bool = False):
        seen["setting"] = setup.settings.read()
        seen["tunnel"] = list(FakeTunnel.installed)
        seen["restarts"] = setup.restarts
        return real(name, staging=staging)

    setup.rig.certificate.obtain = obtain  # type: ignore[method-assign]
    assert setup.admin.enable(NAME, staging=True) == 0
    assert seen == {"setting": (NAME, True), "tunnel": ["box.example.org"], "restarts": 1}
    assert setup.restarts == 2, "restarted again to start the TLS listener"


def test_a_failed_issuance_rolls_the_page_back(setup: Setup, capsys) -> None:
    def obtain(name: str, *, staging: bool = False):
        raise PublicRouteError("the authority refused")

    setup.rig.certificate.obtain = obtain  # type: ignore[method-assign]
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "the authority refused" in capsys.readouterr().out
    assert setup.settings.read() is None
    assert FakeTunnel.removed == 1 and not FakeTunnel.unit
    assert setup.admin.end_request.read_text() == "end-all\n"
    assert setup.restarts == 2, "the responder is stopped again"


def test_a_web_server_that_cannot_restart_leaves_the_page_off(setup: Setup) -> None:
    setup.restart_works = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert setup.settings.read() is None and FakeTunnel.removed == 1
    assert setup.rig.authority.log == [], "the authority was not asked"


def test_tunnel_filesystem_errors_on_enable_restore_the_off_state(
    setup: Setup, capsys, monkeypatch
) -> None:
    def broken(cls, dns_name: str) -> bool:
        raise OSError("read-only file system")

    monkeypatch.setattr(FakeTunnel, "install", classmethod(broken))
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "read-only file system" in capsys.readouterr().out
    assert setup.settings.read() is None
    assert setup.rig.authority.log == []


def test_tunnel_filesystem_errors_on_disable_still_revoke_the_sessions(
    setup: Setup, capsys, monkeypatch
) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0

    def broken(cls) -> bool:
        raise PermissionError("cannot delete the unit")

    monkeypatch.setattr(FakeTunnel, "remove", classmethod(broken))
    assert setup.admin.disable() == 1
    assert "cannot delete the unit" in capsys.readouterr().out
    assert setup.settings.read() is None
    assert setup.admin.end_request.read_text() == "end-all\n"


def test_the_rust_notice_digest_is_the_notice_digest() -> None:
    wiring = (
        Path(__file__).resolve().parent.parent / "ragon-rs" / "web" / "src" / "public_wiring.rs"
    )
    assert f'NOTICE_DIGEST: &str = "{PublicWebFirstNotice.digest()}"' in wiring.read_text()


# -- the first-enable notice -----------------------------------------------------------------------


def test_the_notice_carries_the_risk_paragraph_word_for_word() -> None:
    spec = SPEC.read_text(encoding="utf-8")
    assert RISK_PARAGRAPH in spec, "the notice's paragraph is the spec's, character for character"
    text = PublicWebFirstNotice.text(NAME, staging=False)
    assert RISK_PARAGRAPH in text
    for part in (
        "sign-in page",
        "chat and work threads",
        "admin pages and Full Access",
        "relay box sees",
        "project",
    ):
        assert part in text, part
    assert NAME in text


def test_the_listener_does_not_open_without_the_typed_confirmation(setup: Setup, capsys) -> None:
    for typed in ([], ["yes"], [""], ["i accept this risk please"]):
        setup.typed = list(typed)
        assert setup.admin.enable(NAME, staging=True) == 1, typed
        _nothing_happened(setup)
        assert not setup.first_notice.path.exists(), "no acceptance is recorded"
    assert RISK_PARAGRAPH in capsys.readouterr().out


def test_a_pipe_cannot_confirm_for_the_admin(setup: Setup) -> None:
    setup.terminal = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert setup.asked == 0, "nothing was read from a non-terminal"
    _nothing_happened(setup)


def test_the_typed_phrase_opens_it_and_records_a_private_acceptance(setup: Setup, capsys) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.asked == 1
    path = setup.first_notice.path
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert path.read_text() == f"accepted {PublicWebFirstNotice.digest()}\n"
    assert setup.settings.read() == (NAME, True)
    assert FakeTunnel.installed == ["box.example.org"]
    assert RISK_PARAGRAPH in capsys.readouterr().out


def test_the_notice_is_first_enable_only_until_its_text_changes(
    setup: Setup, tmp_path: Path
) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.admin.disable() == 0
    setup.typed = []
    assert setup.admin.enable(NAME, staging=True) == 0, "accepted once, not asked again"
    assert setup.asked == 1
    setup.first_notice.path.write_text("accepted " + "0" * 64 + "\n")
    assert not setup.first_notice.accepted(), "another paragraph is asked again"
    link = tmp_path / "elsewhere"
    link.write_text(f"accepted {PublicWebFirstNotice.digest()}\n")
    setup.first_notice.path.unlink()
    setup.first_notice.path.symlink_to(link)
    assert not setup.first_notice.accepted(), "a link is not an acceptance"


# -- disable ---------------------------------------------------------------------------------------


def test_disable_ends_the_page_the_route_and_every_session(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.admin.disable() == 0
    assert setup.settings.read() is None
    assert setup.settings.path.read_text() == f'enabled = false\nname = "{NAME}"\nstaging = true\n'
    assert FakeTunnel.removed == 1 and not FakeTunnel.unit
    request = setup.admin.end_request
    assert request.read_text() == "end-all\n" and stat.S_IMODE(request.stat().st_mode) == 0o600
    assert setup.rig.store.serving(NAME, staging=True) is not None, "the certificate is kept"


def test_disable_replaces_a_linked_end_request(setup: Setup, tmp_path: Path) -> None:
    request = setup.admin.end_request
    request.parent.mkdir()
    target = tmp_path / "previous-request"
    target.write_bytes(b"previous")
    request.symlink_to(target)

    assert setup.admin.disable() == 0
    assert target.read_bytes() == b"previous"
    assert stat.S_ISREG(request.lstat().st_mode)
    assert stat.S_IMODE(request.stat().st_mode) == 0o600
    assert request.read_bytes() == b"end-all\n"


def test_disable_reports_a_failed_end_request_replacement(
    setup: Setup, monkeypatch, capsys
) -> None:
    request = setup.admin.end_request
    request.parent.mkdir()
    request.write_bytes(b"previous")
    replace = os.replace

    def refuse_request(source, destination):
        if destination == request:
            assert Path(source).read_bytes() == b"end-all\n"
            assert request.read_bytes() == b"previous"
            raise OSError("replacement failed")
        return replace(source, destination)

    monkeypatch.setattr(os, "replace", refuse_request)
    assert setup.admin.disable() == 1
    assert request.read_bytes() == b"previous"
    assert list(request.parent.iterdir()) == [request]
    message = capsys.readouterr().out
    assert "could not be asked to end" in message
    assert "every session ends" not in message


def test_disable_forget_deletes_the_certificate_and_key(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.admin.disable(forget=True) == 0
    assert setup.rig.store.serving(NAME, staging=True) is None
    assert setup.rig.store.serving(NAME, staging=False) is None


def test_disable_is_off_even_when_the_setting_is_unreadable(setup: Setup) -> None:
    setup.settings.path.write_text("not toml [")
    assert setup.admin.disable() == 0
    assert not setup.settings.path.exists()
    assert FakeTunnel.removed == 1


def test_disable_says_so_when_the_route_could_not_be_stopped(setup: Setup, capsys) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    FakeTunnel.works = False
    assert setup.admin.disable() == 1, "a doubt about the route is a failure"
    assert setup.settings.read() is None, "the setting is off whatever else failed"
    assert "ragon-public-tunnel.service" in capsys.readouterr().out


# -- /airgapped on ---------------------------------------------------------------------------------


def test_airgapped_on_closes_the_page_and_off_does_not_reopen_it(setup: Setup, capsys) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.admin.close_if_airgapped() is False, "nothing at off"
    assert setup.settings.read() == (NAME, True)
    setup.rig.airgap = "on"
    assert setup.admin.close_if_airgapped() is True
    assert setup.settings.read() is None and not FakeTunnel.unit
    assert setup.admin.end_request.is_file()
    setup.rig.airgap = "off"
    assert setup.admin.close_if_airgapped() is False
    assert setup.settings.read() is None, "going back to off does not turn the page on"
    assert setup.admin.status() == 0
    assert "closed by /airgapped on" in capsys.readouterr().out
    assert setup.admin.enable(NAME, staging=True) == 0, "an admin runs enable"
    assert not setup.admin.closed_marker.exists()


def test_airgapped_on_replaces_a_linked_closed_marker(setup: Setup, tmp_path: Path) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    marker = setup.admin.closed_marker
    target = tmp_path / "previous-marker"
    target.write_bytes(b"previous")
    marker.symlink_to(target)
    setup.rig.airgap = "on"

    assert setup.admin.close_if_airgapped()
    assert target.read_bytes() == b"previous"
    assert stat.S_ISREG(marker.lstat().st_mode)
    assert marker.read_bytes() == b"closed by /airgapped on\n"


def test_the_timer_and_status_close_the_page_at_airgapped_on(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=False) == 0
    setup.rig.airgap = "on"
    assert setup.admin.renew() == 0
    assert setup.settings.read() is None
    setup.rig.airgap = "off"
    assert setup.admin.enable(NAME, staging=False) == 0
    setup.rig.airgap = "on"
    assert setup.admin.status() == 0
    assert setup.settings.read() is None and not FakeTunnel.unit


def test_an_unreadable_level_closes_the_page_too(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0

    def broken() -> str:
        raise OSError("no ragon")

    setup.admin.airgapped = broken
    assert setup.admin.close_if_airgapped() is True
    assert setup.settings.read() is None


# -- the egress audit ---------------------------------------------------------------------------------


def test_the_audit_declares_the_tunnel_and_the_acme_exchange_only_while_the_page_is_on(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    assert EgressAudit._public_web_exceptions() == []
    from dreamference.remote.remote_public_web_settings import PublicWebSettings

    settings = PublicWebSettings()
    settings.write(NAME, staging=False)
    lines = EgressAudit._public_web_exceptions()
    assert len(lines) == 2
    assert any("Let's Encrypt" in line for line in lines)
    tunnel = next(line for line in lines if "tunnel" in line)
    assert PUBLIC_TUNNEL_UNIT in tunnel and "/airgapped on" in tunnel
    settings.write(NAME, staging=False, enabled=False)
    assert EgressAudit._public_web_exceptions() == []


def test_a_tunnel_unit_left_behind_is_still_declared_so_it_cannot_hide(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    PublicWebTunnel.unit_path().parent.mkdir(parents=True)
    PublicWebTunnel.unit_path().write_text("[Unit]\n")
    (line,) = EgressAudit._public_web_exceptions()
    assert PUBLIC_TUNNEL_UNIT in line and "page is off" in line


# -- the tunnel unit ---------------------------------------------------------------------------------------


def test_the_tunnel_unit_forwards_only_the_public_ports(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    text = PublicWebTunnel.render_unit("box.example.org")
    from dreamference.remote.remote_public_route import RemotePublicRoute

    exec_line = next(line for line in text.splitlines() if line.startswith("ExecStart="))
    for forward in RemotePublicRoute.forwards():
        assert f"-R {forward}" in exec_line
    assert exec_line.count(" -R ") == 2
    assert "StrictHostKeyChecking=yes" in exec_line and "BatchMode=yes" in exec_line


def test_install_replaces_a_linked_tunnel_unit(tmp_path: Path, monkeypatch) -> None:
    path = tmp_path / PUBLIC_TUNNEL_UNIT
    target = tmp_path / "previous-unit"
    target.write_bytes(b"previous")
    path.symlink_to(target)
    monkeypatch.setattr(PublicWebTunnel, "unit_path", staticmethod(lambda: path))
    monkeypatch.setattr(
        PublicWebTunnel, "_run", staticmethod(lambda argv: subprocess.CompletedProcess(argv, 0))
    )

    assert PublicWebTunnel.install("box.example.org")
    assert target.read_bytes() == b"previous"
    assert stat.S_ISREG(path.lstat().st_mode)
    assert path.read_text() == PublicWebTunnel.render_unit("box.example.org")


def test_the_tunnel_unit_calls_go_through_one_seam(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    calls: list[list[str]] = []

    class Done:
        returncode, stdout = 0, "active\n"

    monkeypatch.setattr(
        PublicWebTunnel, "_run", staticmethod(lambda argv: (calls.append(argv), Done())[1])
    )
    assert PublicWebTunnel.state() == "absent" and PublicWebTunnel.stop() is True and calls == []
    assert PublicWebTunnel.install("box.example.org") is True
    assert PublicWebTunnel.state() == "active" and PublicWebTunnel.enabled()
    assert PublicWebTunnel.remove() is True and not PublicWebTunnel.unit_path().exists()
    assert ["systemctl", "--user", "stop", PUBLIC_TUNNEL_UNIT] in calls


# -- the command line ---------------------------------------------------------------------------------------


def test_the_disable_command_parses() -> None:
    parser = DreamferenceCLIController.build_parser()
    args = parser.parse_args(["web", "public", "disable", "--forget"])
    assert args.public_command == "disable" and args.forget is True
    assert parser.parse_args(["web", "public", "disable"]).forget is False


# -- second fix round (PW9 re-review) ---------------------------------------------------------------


def _rolled_back(setup: Setup) -> None:
    assert setup.settings.read() is None
    assert FakeTunnel.removed == 1 and not FakeTunnel.unit
    assert setup.admin.end_request.read_text() == "end-all\n"


def test_a_failed_second_restart_rolls_back_and_fails(setup: Setup, capsys) -> None:
    setup.restart_fail_from = 2
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "could not be restarted to serve the certificate" in capsys.readouterr().out
    _rolled_back(setup)


def test_a_public_bind_failure_rolls_back_and_fails(setup: Setup, capsys) -> None:
    setup.up = {3480}  # the TLS listener never came up
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "did not serve the new certificate" in capsys.readouterr().out
    _rolled_back(setup)
    assert setup.probed == [3480, 3443]


def test_a_foreign_listener_on_the_public_port_is_not_readiness(setup: Setup, capsys) -> None:
    setup.serves_ok = (
        False  # something accepts on the port but does not present the issued certificate
    )
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "did not serve the new certificate" in capsys.readouterr().out
    _rolled_back(setup)
    ((asked_name, asked_leaf),) = setup.serves_asked
    assert asked_name == NAME
    pem = setup.rig.store.serving(NAME, staging=True)
    assert pem is not None and asked_leaf == leaf_der(pem), (
        "the issued certificate is the one asked for"
    )


def _read_exact(connection: socket.socket, count: int) -> bytes:
    data = b""
    while len(data) < count:
        chunk = connection.recv(count - len(data))
        if not chunk:
            raise OSError("closed")
        data += chunk
    return data


def _accepts_proxy_header(connection: socket.socket, secret: bytes | None) -> bool:
    """The listener's rule (public.rs read_proxy_header_checked): v2 TCP header, route TLV if a secret is set."""
    prefix = _read_exact(connection, 16)
    signature = admin_module.PROXY_SIGNATURE
    if prefix[:12] != signature or prefix[12] != 0x21 or prefix[13] != 0x11:
        return False
    body = _read_exact(connection, int.from_bytes(prefix[14:16], "big"))
    if secret is None:
        return True
    rest = body[12:]
    while len(rest) >= 3:
        length = int.from_bytes(rest[1:3], "big")
        if rest[0] == admin_module.ROUTE_TLV:
            return rest[3 : 3 + length] == secret
        rest = rest[3 + length :]
    return False


def _tls_server(
    tmp_path: Path,
    name: str,
    port_holder: list[int],
    stop: threading.Event,
    secret: bytes | None = None,
    proxy: bool = True,
) -> bytes:
    """A loopback TLS listener (PROXY v2 header first, as the real one), self-signed; returns its DER."""
    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    now = datetime.datetime.now(datetime.UTC)
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now)
        .not_valid_after(now + datetime.timedelta(days=1))
        .sign(key, hashes.SHA256())
    )
    pem = tmp_path / "t.pem"
    pem.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        + cert.public_bytes(serialization.Encoding.PEM)
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(pem)
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(4)
    listener.settimeout(0.2)
    port_holder.append(listener.getsockname()[1])

    def serve() -> None:
        while not stop.is_set():
            try:
                connection, _ = listener.accept()
            except OSError:
                continue
            try:
                connection.settimeout(2.0)
                if proxy and not _accepts_proxy_header(connection, secret):
                    connection.close()
                    continue
                with context.wrap_socket(connection, server_side=True):
                    pass
            except OSError:
                pass
        listener.close()

    threading.Thread(target=serve, daemon=True).start()
    return cert.public_bytes(serialization.Encoding.DER)


def test_the_real_probe_wants_the_issued_certificate_not_just_an_open_port(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setattr(admin_module, "_service_pid", os.getpid, raising=False)
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    stop, port = threading.Event(), []
    try:
        der = _tls_server(tmp_path, NAME, port, stop)
        assert loopback_serves(NAME, der, port[0]) is True
        assert loopback_serves(NAME, b"another certificate", port[0]) is False
    finally:
        stop.set()
    # a plain TCP listener (a program holding the port, no TLS) is not readiness either
    plain = socket.socket()
    plain.bind(("127.0.0.1", 0))
    plain.listen(4)
    try:
        assert loopback_serves(NAME, der, plain.getsockname()[1]) is False
    finally:
        plain.close()


def test_leaf_der_takes_the_first_certificate_after_the_key(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    pem = setup.rig.store.serving(NAME, staging=True)
    assert pem is not None
    leaf = leaf_der(pem)
    assert leaf is not None and x509.load_der_x509_certificate(leaf)
    assert leaf_der(b"no certificate here") is None


def test_the_challenge_responder_must_be_up_before_the_authority_is_asked(
    setup: Setup, capsys
) -> None:
    setup.up = set()
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "challenge responder is not listening" in capsys.readouterr().out
    assert setup.rig.authority.log == [], "the authority was not asked"
    _rolled_back(setup)


def test_a_probe_that_raises_counts_as_not_listening(setup: Setup) -> None:
    def broken(port: int) -> bool:
        raise OSError("no route")

    setup.admin.listening = broken
    assert setup.admin.enable(NAME, staging=True) == 1
    _rolled_back(setup)


def test_a_timer_write_error_does_not_escape_after_the_route_is_live(
    setup: Setup, capsys, monkeypatch
) -> None:
    from tests.test_remote_public_web_admin import FakeTimer

    def broken(cls) -> bool:
        raise PermissionError("read-only unit folder")

    monkeypatch.setattr(FakeTimer, "install", classmethod(broken))
    assert setup.admin.enable(NAME, staging=True) == 1
    out = capsys.readouterr().out
    assert "read-only unit folder" in out and "NOT installed" in out
    _rolled_back(setup)


def _calls(monkeypatch) -> list[list[str]]:
    from dreamference.remote import remote_public_web_admin as admin

    calls: list[list[str]] = []

    def run(command, **_kw):
        calls.append(list(command))

        class Done:
            returncode = 0

        return Done()

    monkeypatch.setattr(admin.subprocess, "run", run)
    monkeypatch.setattr(admin.shutil, "which", lambda _n: "/bin/ragon")
    return calls


def test_the_restart_keeps_an_existing_lan_service_and_its_custom_port(
    tmp_path: Path, monkeypatch
) -> None:
    from dreamference.remote.remote_public_web_admin import restart_web_server

    unit = tmp_path / ".config" / "systemd" / "user" / "ragon-web.service"
    unit.parent.mkdir(parents=True)
    unit.write_text("ExecStart=/bin/ragon web serve --lan --port 8123\n", encoding="utf-8")
    calls = _calls(monkeypatch)
    assert restart_web_server(tmp_path)
    assert calls == [["systemctl", "--user", "restart", "ragon-web.service"]]
    assert "--port 8123" in unit.read_text(), "the definition is not rewritten"


def test_the_restart_kickstarts_an_existing_launchd_agent(tmp_path: Path, monkeypatch) -> None:
    from dreamference.remote.remote_public_web_admin import restart_web_server

    plist = tmp_path / "Library" / "LaunchAgents" / "ai.dreamference.ragon-web.plist"
    plist.parent.mkdir(parents=True)
    plist.write_text("<plist/>", encoding="utf-8")
    calls = _calls(monkeypatch)
    assert restart_web_server(tmp_path)
    assert calls[0][:3] == ["launchctl", "kickstart", "-k"] and len(calls) == 1


def test_the_restart_starts_a_first_service_only_when_none_exists(
    tmp_path: Path, monkeypatch
) -> None:
    from dreamference.remote.remote_public_web_admin import restart_web_server

    calls = _calls(monkeypatch)
    assert restart_web_server(tmp_path)
    assert calls == [["/bin/ragon", "web", "start"]]


def test_the_real_probe_speaks_proxy_v2_and_the_route_secret_the_listener_requires(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    secret_file = tmp_path / "route-secret"
    monkeypatch.setattr(admin_module, "_service_pid", os.getpid, raising=False)
    secret_file.write_bytes(b"s3cret\n")
    secret_file.chmod(0o600)
    stop, port = threading.Event(), []
    try:
        der = _tls_server(tmp_path, NAME, port, stop, secret=b"s3cret")
        assert loopback_serves(NAME, der, port[0], secret_file) is (
            sys.platform in ("linux", "darwin")
        )
        # no secret file while the listener requires one: refused, so not ready
        assert loopback_serves(NAME, der, port[0], tmp_path / "absent") is False
        # a different secret is refused
        secret_file.write_bytes(b"other")
        assert loopback_serves(NAME, der, port[0], secret_file) is False
    finally:
        stop.set()


def test_the_real_probe_sends_no_secret_tlv_when_the_listener_has_no_secret_file(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setattr(admin_module, "_service_pid", os.getpid, raising=False)
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    stop, port = threading.Event(), []
    try:
        der = _tls_server(tmp_path, NAME, port, stop)
        assert loopback_serves(NAME, der, port[0], tmp_path / "absent") is True
    finally:
        stop.set()


def test_the_probe_fails_closed_on_an_unusable_secret_file(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    stop, port = threading.Event(), []
    try:
        der = _tls_server(tmp_path, NAME, port, stop)
        empty = tmp_path / "empty"
        empty.write_bytes(b" \n")
        link = tmp_path / "link"
        link.symlink_to(empty)
        assert loopback_serves(NAME, der, port[0], empty) is False
        assert loopback_serves(NAME, der, port[0], link) is False
        assert loopback_serves(NAME, der, port[0], tmp_path) is False  # a directory
    finally:
        stop.set()


def test_a_listener_that_wants_proxy_fails_a_probe_that_skipped_the_header(
    tmp_path: Path, monkeypatch
) -> None:
    """The finding: TLS straight away is refused by a PROXY-first listener (the old probe's behaviour)."""
    monkeypatch.setattr(admin_module, "_service_pid", os.getpid, raising=False)
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    monkeypatch.setattr(admin_module, "proxy_header", lambda secret: b"")
    stop, port = threading.Event(), []
    try:
        der = _tls_server(tmp_path, NAME, port, stop)
        assert loopback_serves(NAME, der, port[0], tmp_path / "absent") is False
    finally:
        stop.set()


def _observe_connection(result, accepted) -> None:
    """An independent process holds the server endpoint. Report only the received byte count."""
    with result, socket.socket() as listener:
        listener.bind(("localhost", 0))
        listener.listen()
        listener.settimeout(4)
        result.send(listener.getsockname()[1])
        # A platform without a trusted service channel may refuse before connect.
        try:
            peer, _ = listener.accept()
        except TimeoutError:
            result.send(0)
            return
        with peer:
            accepted.set()
            peer.settimeout(4)
            result.send(len(peer.recv(512)))


@pytest.mark.parametrize("service", ["foreign", "restarted", "unavailable"])
def test_an_unrelated_listener_receives_no_probe_credential(
    setup: Setup, tmp_path: Path, monkeypatch, service: str
) -> None:
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    monkeypatch.setattr(admin_module, "READY_PAUSE_S", 0)
    context = multiprocessing.get_context("spawn")
    accepted = context.Event()
    reader, writer = context.Pipe(duplex=False)
    child = context.Process(target=_observe_connection, args=(writer, accepted))
    child.start()
    writer.close()
    # With "foreign", the trusted PID owns the client socket, but never the accepted socket.
    pids = iter([child.pid, os.getpid()] if service == "restarted" else [os.getpid()])

    def service_pid() -> int:
        assert accepted.wait(3)
        if service == "unavailable":
            raise OSError("service state unavailable")
        return next(pids)

    monkeypatch.setattr(admin_module, "_service_pid", service_pid, raising=False)
    secret_file = tmp_path / "route-secret"
    secret_file.write_bytes(os.urandom(24).hex().encode())
    secret_file.chmod(0o600)
    try:
        assert reader.poll(5)
        port = reader.recv()
        setup.admin.serves = lambda name, leaf: loopback_serves(name, leaf, port, secret_file)
        assert setup.admin.enable(NAME, staging=True) == 1
        _rolled_back(setup)
        assert reader.poll(5) and reader.recv() == 0, "the foreign peer must receive zero bytes"
    finally:
        reader.close()
        child.join(5)
    assert child.exitcode == 0


@pytest.mark.parametrize("size", [498, 65536])
def test_an_oversize_route_secret_rolls_back_before_connecting(
    setup: Setup, tmp_path: Path, monkeypatch, size: int
) -> None:
    secret_file = tmp_path / "route-secret"
    secret_file.write_bytes(b"x" * size)
    secret_file.chmod(0o600)
    monkeypatch.setattr(
        socket, "create_connection", lambda *a, **kw: pytest.fail("unexpected connect")
    )
    setup.admin.serves = lambda name, leaf: loopback_serves(name, leaf, secret_path=secret_file)
    assert setup.admin.enable(NAME, staging=True) == 1
    _rolled_back(setup)


def test_route_secret_wire_and_file_limits(tmp_path: Path) -> None:
    secret_file = tmp_path / "route-secret"
    secret_file.write_bytes(b"x" * 497 + b"\n")
    secret_file.chmod(0o600)
    if sys.platform == "win32":
        with pytest.raises(ValueError):
            admin_module.read_route_secret(secret_file)
    else:
        assert admin_module.read_route_secret(secret_file) == b"x" * 497
    assert len(admin_module.proxy_header(b"x" * 497)) == 16 + 512
    with pytest.raises(ValueError):
        admin_module.proxy_header(b"x" * 498)
    secret_file.write_bytes(b" " * 512 + b"x")
    with pytest.raises(ValueError):
        admin_module.read_route_secret(secret_file)


def _respond_to_challenge(listener: socket.socket, folder: Path, correct_answer: bool) -> None:
    with listener.accept()[0] as peer:
        peer.settimeout(2)
        if not _accepts_proxy_header(peer, None):
            return
        with peer.makefile("rb") as request:
            token = request.readline(512).split()[1].rsplit(b"/", 1)[1].decode("ascii")
            while request.readline(512) not in (b"\r\n", b""):
                pass
        answer = (folder / token).read_bytes() if correct_answer else b"old"
        peer.sendall(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n" + answer)


@pytest.mark.parametrize("correct_answer", [True, False])
def test_challenge_readiness_requires_the_fresh_stored_answer(
    setup: Setup, monkeypatch, correct_answer: bool
) -> None:
    store = setup.rig.store
    monkeypatch.setattr(admin_module, "READY_TRIES", 1)
    monkeypatch.setattr(admin_module, "READY_PAUSE_S", 0)
    # A connected stand-in reads the same directory as the Rust HTTP-01 responder.
    with socket.socket() as listener:
        listener.bind(("localhost", 0))
        listener.listen()
        listener.settimeout(3)
        port = listener.getsockname()[1]

        thread = threading.Thread(
            target=_respond_to_challenge, args=(listener, store.challenge_folder(), correct_answer)
        )
        thread.start()
        try:
            setup.admin.listening = lambda _: admin_module.loopback_listening(port, store)
            assert setup.admin.enable(NAME, staging=True) == (0 if correct_answer else 1)
            if not correct_answer:
                assert not setup.rig.authority.log
                _rolled_back(setup)
            assert not list(store.challenge_folder().iterdir())
        finally:
            thread.join(4)


@pytest.mark.parametrize(
    "view", ["owned", "reversed", "listening", "other-process", "mixed", "restarted"]
)
def test_launchd_readiness_checks_the_established_server_endpoint(monkeypatch, view: str) -> None:
    monkeypatch.setattr(os, "getuid", lambda: 123, raising=False)
    monkeypatch.setattr(sys, "platform", "darwin")
    with socket.socket() as listener:
        listener.bind(("localhost", 0))
        listener.listen()
        with (
            socket.create_connection(listener.getsockname()) as client,
            listener.accept()[0] as peer,
        ):
            host, port = peer.getsockname()
            remote, source = peer.getpeername()
            service, other = 1234, 5678
            query_count = 0

            def output(command: list[str]) -> str:
                nonlocal query_count
                if command[0] == "/bin/launchctl":
                    assert command[1:] == [
                        "print",
                        f"gui/{os.getuid()}/{admin_module.WEB_LAUNCHD_LABEL}",
                    ]
                    query_count += 1
                    pid = other if view == "restarted" and query_count > 1 else service
                    return f"\tpid = {pid}\n\t\tpid = {other}\n"
                assert command == [
                    "/usr/sbin/lsof",
                    "-nP",
                    "-a",
                    "-p",
                    str(service),
                    "-i4TCP",
                    "-sTCP:ESTABLISHED",
                    "-Fn",
                ]
                endpoint = f"{host}:{port}->{remote}:{source}"
                if view == "reversed":
                    endpoint = f"{remote}:{source}->{host}:{port}"
                if view == "listening":
                    endpoint = f"{host}:{port}"
                if view == "mixed":
                    return f"p{service}\np{other}\nn{endpoint}\n"
                return f"p{other if view == 'other-process' else service}\nn{endpoint}\n"

            monkeypatch.setattr(admin_module, "_manager_output", output)
            assert admin_module._service_owns_peer(client) is (view == "owned")
