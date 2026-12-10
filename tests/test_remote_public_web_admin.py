"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB row PW3 wiring).

A stand-in authority, a fake `systemctl`, a fake monitor and a fake clock; no socket.
"""

import socket
import stat
import subprocess
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_rules import DAY_S
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_timer import (
    ALERT_UNIT,
    SERVICE_UNIT,
    TIMER_UNIT,
    PublicWebTimer,
)
from tests.test_remote_public_web_certificate import NAME, Rig


class FakeTimer(PublicWebTimer):
    installs = 0
    works = True

    @classmethod
    def install(cls) -> bool:
        cls.installs += 1
        return cls.works

    @classmethod
    def state(cls) -> str:
        return "active"


class FakeNotice(PublicWebNotice):
    def __init__(self) -> None:
        self.sent: list[str] = []
        self.works = True

    def send(self, text: str) -> bool:
        if self.works:
            self.sent.append(text)
        return self.works


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


class Setup:
    def __init__(self, tmp_path: Path) -> None:
        self.rig = Rig(tmp_path)
        self.settings = PublicWebSettings(tmp_path / "web-public.toml")
        self.notice = FakeNotice()
        FakeTimer.installs, FakeTimer.works = 0, True
        self.admin = PublicWebAdmin(self.rig.certificate, self.settings, self.notice, FakeTimer)
        self.admin.responder_port = free_port()
        self.over_loopback = False
        self.fetched: list[str] = []
        plain_fetch = self.rig.fetch

        def fetch(name: str, token: str) -> str | None:
            if not self.over_loopback:
                return plain_fetch(name, token)
            url = f"http://127.0.0.1:{self.admin.responder_port}/.well-known/acme-challenge/{token}"
            try:
                with urllib.request.urlopen(url, timeout=5) as reply:
                    text = reply.read().decode()
            except (urllib.error.URLError, OSError):
                return None
            self.fetched.append(text)
            return text

        self.rig.authority.fetch = fetch


@pytest.fixture
def setup(tmp_path: Path) -> Setup:
    return Setup(tmp_path)


# -- enable ---------------------------------------------------------------------------------------


def test_enable_staging_gets_the_staging_certificate_then_records_the_setting(
    setup: Setup, capsys
) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.settings.read() == (NAME, True)
    assert setup.rig.store.serving(NAME, staging=True) is not None
    assert setup.rig.store.serving(NAME, staging=False) is None, (
        "no production certificate was asked for"
    )
    assert FakeTimer.installs == 1
    text = setup.settings.path.read_text()
    assert text == f'enabled = true\nname = "{NAME}"\nstaging = true\n'
    assert stat.S_IMODE(setup.settings.path.stat().st_mode) == 0o600
    out = capsys.readouterr().out
    assert "staging certificate" in out and "401" in out


def test_first_enable_answers_the_challenge_over_loopback_and_closes_the_responder(
    setup: Setup,
) -> None:
    # Clean node: no setting, no certificate. The authority stand-in fetches the answer over a real
    # loopback socket, so only a responder started by `enable` itself can satisfy it.
    setup.over_loopback = True
    assert not setup.settings.path.exists()
    assert setup.admin.enable(NAME, staging=True) == 0
    assert len(setup.fetched) == 1 and setup.fetched[0]
    with pytest.raises(OSError):
        socket.create_connection(("127.0.0.1", setup.admin.responder_port), timeout=1)


def test_a_failed_issuance_closes_the_responder_and_leaves_the_page_off(setup: Setup) -> None:
    setup.over_loopback = True
    setup.rig.authority.knobs.fail_new_order = True
    assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists()
    with pytest.raises(OSError):
        socket.create_connection(("127.0.0.1", setup.admin.responder_port), timeout=1)


def test_the_responder_answers_only_the_challenge_and_only_on_loopback(setup: Setup) -> None:
    from dreamference.remote.remote_public_web_responder import ChallengeResponder

    folder = setup.rig.store.challenge_folder()
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "tok_1").write_text("answer")
    with ChallengeResponder(folder, 0) as responder:
        base = f"http://127.0.0.1:{responder.port}"
        with urllib.request.urlopen(f"{base}/.well-known/acme-challenge/tok_1") as reply:
            assert reply.read() == b"answer"
        for path in ("/", "/.well-known/acme-challenge/nope", "/.well-known/acme-challenge/../x"):
            with pytest.raises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(base + path)
            assert caught.value.code == 404, path
        post = urllib.request.Request(base + "/", data=b"x", method="POST")
        with pytest.raises(urllib.error.HTTPError) as caught:
            urllib.request.urlopen(post)
        assert caught.value.code == 405
        assert responder._server.server_address[0] == "127.0.0.1"  # type: ignore[union-attr]


def test_a_taken_port_refuses_the_enable_instead_of_skipping_the_responder(
    setup: Setup, capsys
) -> None:
    with socket.socket() as held:
        held.bind(("127.0.0.1", 0))
        held.listen()
        setup.admin.responder_port = held.getsockname()[1]
        assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists() and setup.rig.authority.log == []
    assert "cannot listen" in capsys.readouterr().out


def test_enable_production_uses_the_production_folder(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=False) == 0
    assert setup.settings.read() == (NAME, False)
    assert setup.rig.store.serving(NAME, staging=False) is not None


def test_a_refused_or_failed_enable_leaves_the_page_off(setup: Setup, capsys) -> None:
    setup.rig.airgap = "on"
    assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists() and FakeTimer.installs == 0
    assert "airgapped" in capsys.readouterr().out
    setup.rig.airgap = "off"
    setup.rig.authority.knobs.fail_new_order = True
    assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists()
    assert setup.rig.store.serving(NAME, staging=True) is None


def test_a_bad_name_is_refused_before_anything_is_asked(setup: Setup) -> None:
    for bad in ("", "Alice.example.org", "10.0.0.1", "a b.example.org", "../x"):
        assert setup.admin.enable(bad, staging=True) == 2, bad
    assert not setup.settings.path.exists() and setup.rig.authority.log == []


def test_enable_reports_a_timer_that_did_not_start(setup: Setup, capsys) -> None:
    FakeTimer.works = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "NOT installed" in capsys.readouterr().out


# -- the setting ------------------------------------------------------------------------------------


def test_the_setting_is_read_strictly(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "s.toml")
    assert settings.read() is None, "no file is off"
    settings.write(NAME, staging=False, enabled=False)
    assert settings.read() is None
    for bad in (
        "enabled = true\n",
        'enabled = true\nname = "Bad.Name"\n',
        "enabled = true\nname = 1\n",
        'enabled = true\nname = "a.example.org"\nstaging = "yes"\n',
        "not toml [",
    ):
        settings.path.write_text(bad)
        with pytest.raises(PublicRouteError):
            settings.read()
    link = tmp_path / "link.toml"
    link.symlink_to(settings.path)
    with pytest.raises(PublicRouteError):
        PublicWebSettings(link).read()
    with pytest.raises(PublicRouteError):
        settings.write("not a name", staging=False)


def test_status_says_off_when_the_setting_is_unusable(setup: Setup, capsys) -> None:
    setup.settings.path.write_text("not toml [")
    assert setup.admin.status() == 0
    assert "off" in capsys.readouterr().out
    assert setup.admin.renew() == 0, "the timer does nothing for a page that is off"
    assert setup.rig.authority.log == []


# -- status -----------------------------------------------------------------------------------------


def test_status_when_off(setup: Setup, capsys) -> None:
    assert setup.admin.status() == 0
    assert "page is off" in capsys.readouterr().out


def test_status_puts_expired_first(setup: Setup, capsys) -> None:
    setup.admin.enable(NAME, staging=True)
    capsys.readouterr()
    setup.admin.status()
    first = capsys.readouterr().out.splitlines()
    assert first[0].startswith(f"certificate for {NAME}: valid")
    assert any("renewal timer: active" in line for line in first)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 91 * DAY_S
    setup.admin.renew()
    capsys.readouterr()
    setup.admin.status()
    assert capsys.readouterr().out.splitlines()[0].startswith("EXPIRED")


# -- renew and the notice channel --------------------------------------------------------------------


def expired(setup: Setup) -> None:
    setup.admin.enable(NAME, staging=True)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 91 * DAY_S


def test_renew_keeps_a_certificate_that_is_not_due_and_renews_one_that_is(
    setup: Setup, capsys
) -> None:
    setup.admin.enable(NAME, staging=True)
    before = setup.rig.store.serving(NAME, staging=True)
    assert setup.admin.renew() == 0 and setup.rig.store.serving(NAME, staging=True) == before
    setup.rig.now += 70 * DAY_S
    assert setup.admin.renew() == 0
    assert setup.rig.store.serving(NAME, staging=True) != before
    assert "renewed" in capsys.readouterr().out
    assert setup.notice.sent == []


def test_a_failing_renewal_exits_nonzero_so_the_alert_unit_runs(setup: Setup) -> None:
    setup.admin.enable(NAME, staging=True)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 70 * DAY_S
    assert setup.admin.renew() == 1
    assert setup.notice.sent == [], "20 days left: a warning, no notice"


def test_the_expiry_notice_goes_once_then_daily_until_a_valid_certificate(setup: Setup) -> None:
    expired(setup)
    assert setup.admin.renew() == 1
    assert len(setup.notice.sent) == 1 and NAME in setup.notice.sent[0]
    for _ in range(3):  # the timer runs every six hours: nothing more within the day
        setup.rig.now += 6 * 3600
        setup.admin.renew()
    assert len(setup.notice.sent) == 1
    setup.rig.now += DAY_S
    setup.admin.renew()
    assert len(setup.notice.sent) == 2, "the next day's notice"
    setup.rig.authority.knobs.fail_new_order = False
    assert setup.admin.renew() == 0, "a valid certificate is in use again"
    setup.rig.now += 5 * DAY_S
    setup.admin.renew()
    assert len(setup.notice.sent) == 2, "and the notices stop"


def test_a_notice_that_could_not_be_stored_is_not_recorded_and_retried(
    setup: Setup, capsys
) -> None:
    expired(setup)
    setup.notice.works = False
    assert setup.admin.renew() == 1
    assert "could not be stored" in capsys.readouterr().out
    setup.notice.works = True
    setup.admin.renew()
    assert len(setup.notice.sent) == 1, "sent at the next run, not lost"


def test_at_the_air_gap_nothing_reaches_the_authority_but_the_local_notice_still_goes(
    setup: Setup,
) -> None:
    expired(setup)
    setup.rig.airgap = "on"
    calls = len(setup.rig.authority.log)
    assert setup.admin.renew() == 0, "a refusal at the air-gap is expected, not a failure"
    assert len(setup.rig.authority.log) == calls
    assert len(setup.notice.sent) == 1


def test_the_certificate_state_survives_a_notice_record_failure(
    setup: Setup, capsys, monkeypatch
) -> None:
    expired(setup)

    def refuse(*_args, **_kwargs) -> None:
        raise PublicRouteError("read-only")

    monkeypatch.setattr(setup.rig.certificate, "notice_sent", refuse)
    assert setup.admin.renew() == 1
    assert "could not be recorded" in capsys.readouterr().out


# -- the notice channel's call -------------------------------------------------------------------------


def test_the_notice_channel_calls_the_monitor_and_trusts_only_its_exit_status(
    tmp_path: Path,
) -> None:
    monitor = tmp_path / "ragon-node-monitor"
    monitor.write_text("#!/bin/sh\n")
    calls: list[list[str]] = []
    code = [0]

    def run(argv, **_kwargs):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, code[0], "", "")

    channel = PublicWebNotice(monitor, run)
    assert channel.send("x" * 1000)
    assert calls[0][:3] == [str(monitor), "notice-add", "--text"] and len(calls[0][3]) == 400
    code[0] = 1
    assert not channel.send("y")

    def boom(*_a, **_k):
        raise OSError("gone")

    assert not PublicWebNotice(monitor, boom).send("y")
    assert not PublicWebNotice(tmp_path / "missing", run).send("y"), (
        "no monitor: not recorded as sent"
    )


# -- the timer ----------------------------------------------------------------------------------------


def test_the_timer_units_run_the_renewal_and_alert_on_failure(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    units = PublicWebTimer.units()
    service = units[SERVICE_UNIT]
    assert "ExecStart=%h/.local/bin/ragon-admin web public renew" in service
    assert f"OnFailure={ALERT_UNIT}" in service
    timer = units[TIMER_UNIT]
    assert "OnCalendar=*-*-* 00/6:41:00 UTC" in timer and "Persistent=true" in timer
    calls: list[list[str]] = []

    def run(argv):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, 0, "active\n", "")

    monkeypatch.setattr(PublicWebTimer, "_run", staticmethod(run))
    assert PublicWebTimer.install()
    folder = tmp_path / ".config" / "systemd" / "user"
    assert sorted(path.name for path in folder.iterdir()) == sorted(units)
    assert ["systemctl", "--user", "enable", "--now", TIMER_UNIT] in calls
    assert PublicWebTimer.state() == "active"
    monkeypatch.setattr(
        PublicWebTimer,
        "_run",
        staticmethod(lambda argv: subprocess.CompletedProcess(argv, 1, "", "")),
    )
    assert not PublicWebTimer.install()


# -- the egress audit's declared exception (PW-27) ----------------------------------------------------------


def test_the_acme_exchange_is_declared_only_while_the_page_is_on(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    assert EgressAudit._public_web_exceptions() == []
    settings = PublicWebSettings()
    settings.write(NAME, staging=False)
    (line,) = EgressAudit._public_web_exceptions()
    assert (
        NAME in line
        and "Let's Encrypt" in line
        and "/airgapped on" in line
        and "staging" not in line
    )
    settings.write(NAME, staging=True)
    assert "staging" in EgressAudit._public_web_exceptions()[0]
    settings.write(NAME, staging=True, enabled=False)
    assert EgressAudit._public_web_exceptions() == []
    settings.path.write_text("not toml [")
    assert EgressAudit._public_web_exceptions() == [], "nothing is claimed that cannot be checked"


def test_declared_exceptions_include_the_page(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex"))
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.shutil.which", lambda name: "/usr/bin/" + name
    )
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.subprocess.run",
        lambda command, **_kw: subprocess.CompletedProcess(command, 1),
    )
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", "/nonexistent/a")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", "/nonexistent/b")
    assert EgressAudit.declared_exceptions() == []
    PublicWebSettings().write(NAME, staging=False)
    assert len(EgressAudit.declared_exceptions()) == 1


# -- the command line -----------------------------------------------------------------------------------


def test_the_commands_parse_and_the_old_web_command_is_unchanged() -> None:
    parse = DreamferenceCLIController.build_parser().parse_args
    enable = parse(["web", "public", "enable", "--name", NAME, "--staging"])
    assert (enable.web_command, enable.public_command, enable.name, enable.staging) == (
        "public",
        "enable",
        NAME,
        True,
    )
    assert parse(["web", "public", "status"]).public_command == "status"
    assert parse(["web", "public", "renew"]).public_command == "renew"
    plain = parse(["web", "--port", "9000"])
    assert plain.port == 9000 and plain.web_command is None
    with pytest.raises(SystemExit):
        parse(["web", "public", "enable"])
