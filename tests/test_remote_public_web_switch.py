"""The switch of the public page (PUBLIC_WEB row PW9).

The gates of `enable`, the first-enable notice, `disable`, `/airgapped on`, the egress audit's
declared exceptions.

Stand-ins only: a fake authority, a fake tunnel unit, a fake account probe, scripted typing; no socket,
no systemd, no account.
"""

import stat
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_route_error import PublicRouteError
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
