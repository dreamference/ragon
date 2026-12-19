"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB row PW3 wiring).

A stand-in authority, a fake `systemctl`, a fake monitor and a fake clock; no socket.
"""

import stat
import subprocess
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_gates import PublicWebGates
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_rules import DAY_S
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_timer import (
    ALERT_UNIT,
    SERVICE_UNIT,
    TIMER_UNIT,
    PublicWebTimer,
)
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel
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


class FakeTunnel(PublicWebTunnel):
    """The route's tunnel unit: records what the admin asked of it, touches no systemd."""

    installed: ClassVar[list[str]] = []
    removed = 0
    works = True
    unit = False

    @classmethod
    def reset(cls) -> None:
        cls.installed, cls.removed, cls.works, cls.unit = [], 0, True, False

    @classmethod
    def install(cls, dns_name: str) -> bool:
        if cls.works:
            cls.installed.append(dns_name)
            cls.unit = True
        return cls.works

    @classmethod
    def remove(cls) -> bool:
        cls.removed += 1
        cls.unit = False
        return cls.works

    @classmethod
    def enabled(cls) -> bool:
        return cls.unit

    @classmethod
    def state(cls) -> str:
        return "active" if cls.unit else "absent"


class FakeAccounts:
    """The account probe stand-in: a count, or None for 'cannot ask'."""

    def __init__(self, count: int | None = 1) -> None:
        self.count = count

    def __call__(self) -> int | None:
        return self.count


class Setup:
    def __init__(self, tmp_path: Path) -> None:
        from dreamference.node.node_settings import AUTH_PRIMARY, NodeSettings

        NodeSettings._write({"auth": AUTH_PRIMARY})
        self.rig = Rig(tmp_path)
        self.settings = PublicWebSettings(tmp_path / "web-public.toml")
        self.notice = FakeNotice()
        FakeTimer.installs, FakeTimer.works = 0, True
        FakeTunnel.reset()
        self.typed: list[str] = ["I accept this risk"]
        self.asked = 0
        self.terminal = True
        self.accounts = FakeAccounts(1)
        self.box_ready = True
        self.restarts = 0
        self.restart_works = True
        self.restart_fail_from = 0  # a restart count from which restarts fail (0 = never)
        self.up: set[int] = {3480, 3443}
        self.probed: list[int] = []
        self.first_notice = PublicWebFirstNotice(
            tmp_path / "accepted", self._ask, lambda: self.terminal
        )
        self.admin = PublicWebAdmin(
            self.rig.certificate,
            self.settings,
            self.notice,
            FakeTimer,
            FakeTunnel,
            PublicWebGates(
                self.first_notice,
                self.accounts,
                lambda: self.box_ready,
                lambda: self.rig.airgap,
                lambda: "box.example.org",
                tmp_path / "closed-by-airgap",
                tmp_path / "control" / "end-all.req",
            ),
        )
        self.admin.restart_web = self._restart
        self.admin.listening = self._listening
        self.admin.serves = self._serves
        self.serves_asked: list[tuple[str, bytes]] = []
        self.serves_ok = True

    def _restart(self) -> bool:
        self.restarts += 1
        if self.restart_fail_from and self.restarts >= self.restart_fail_from:
            return False
        return self.restart_works

    def _listening(self, port: int) -> bool:
        self.probed.append(port)
        return port in self.up

    def _serves(self, name: str, leaf: bytes) -> bool:
        self.serves_asked.append((name, leaf))
        self.probed.append(3443)
        return self.serves_ok and 3443 in self.up

    def _ask(self, prompt: str) -> str:
        self.asked += 1
        if not self.typed:
            raise EOFError
        return self.typed.pop(0)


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
    assert setup.settings.read() is None, "the setting is off again"
    assert setup.rig.store.serving(NAME, staging=True) is None


@pytest.mark.parametrize("role", ["secondary", "single"])
def test_mac_enable_requires_a_primary_before_the_notice(setup: Setup, monkeypatch, capsys, role):
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setattr("sys.platform", "darwin")
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "only a primary node" in capsys.readouterr().out
    assert setup.asked == setup.restarts == FakeTimer.installs == 0
    assert not setup.settings.path.exists() and not setup.rig.authority.log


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


def test_at_the_air_gap_nothing_reaches_the_authority_and_the_page_is_closed(
    setup: Setup,
) -> None:
    expired(setup)
    setup.rig.airgap = "on"
    calls = len(setup.rig.authority.log)
    assert setup.admin.renew() == 0, "a refusal at the air-gap is expected, not a failure"
    assert len(setup.rig.authority.log) == calls
    assert setup.settings.read() is None, "PW9: the page is off at /airgapped on (PW-55)"
    assert setup.notice.sent == [], "a closed page has no certificate to warn about"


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
    line, tunnel = EgressAudit._public_web_exceptions()
    assert "ragon-public-tunnel.service" in tunnel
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
    assert len(EgressAudit.declared_exceptions()) == 2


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


def test_stale_settings_cannot_authorize_renewal_until_explicit_enable(setup: Setup) -> None:
    setup.settings.write(NAME, staging=True)
    permit = setup.settings.path.with_suffix(".resume")
    permit.write_bytes(b"")  # a stopped process consumed the previous permission
    assert setup.settings.read() is None
    assert setup.admin.renew() == 0
    assert setup.rig.authority.log == []
    assert setup.admin.enable(NAME, staging=True) == 0
    assert permit.read_bytes() == b"1"
    assert setup.settings.read() == (NAME, True)


def test_an_untrusted_permission_is_never_followed_or_replaced(
    setup: Setup, tmp_path: Path
) -> None:
    target = tmp_path / "unrelated"
    target.write_bytes(b"untouched")
    setup.settings.path.with_suffix(".resume").symlink_to(target)
    assert setup.admin.enable(NAME, staging=True) == 1
    assert target.read_bytes() == b"untouched"
    assert setup.settings.read() is None


def test_a_setting_writable_by_others_never_authorizes_renewal(setup: Setup) -> None:
    setup.settings.write(NAME, staging=True)
    setup.settings.path.chmod(0o666)
    assert setup.admin.renew() == 0
    assert setup.rig.authority.log == []
    with pytest.raises(PublicRouteError):
        setup.settings.read()
