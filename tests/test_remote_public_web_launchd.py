"""The public page's units on macOS (PW16): agents, their life, and whose port it is. No Mac needed."""

import plistlib
import socket
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.remote import remote_public_web_launchd as launchd_module
from dreamference.remote import remote_public_web_service as service_module
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_launchd import (
    ABSENT,
    RENEW_LABEL,
    SLEEP_NOTE,
    TUNNEL_LABEL,
    WEB_LABEL,
    PublicWebLaunchd,
)
from dreamference.remote.remote_public_web_service import PublicWebService
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_timer import PublicWebTimer
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX users and file modes")
NAME = "node.example.test"
BOX = "box.example.org"


class Mac:
    """launchd and `lsof` as the page's commands see them; every changing call is recorded."""

    def __init__(self, home: Path, monkeypatch) -> None:
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.setattr("sys.platform", "darwin")
        monkeypatch.setattr(launchd_module, "UNLOAD_PAUSE_S", 0)
        monkeypatch.setattr(launchd_module, "UNLOAD_WAIT_S", 0.05)
        monkeypatch.setattr(PublicWebLaunchd, "_run", staticmethod(self.run))
        self.pids: dict[str, int] = {}
        self.jobs: dict[str, dict] = {}
        self.calls: list[tuple[str, str]] = []
        self.stuck = False
        self.refuses = False
        self.lingers = 0
        self.no_domain = 0  # launchd's answer while the user has no session at the screen
        self.lsof = ""

    def run(self, argv: list[str]) -> subprocess.CompletedProcess[str]:
        if not self.no_domain or argv[0] == "lsof":
            return self.signed_in(argv)
        if argv[1] != "print":
            self.calls.append((argv[1], argv[2].rpartition("/")[2]))
        return subprocess.CompletedProcess(argv, self.no_domain, "", "no domain")

    def signed_in(self, argv: list[str]) -> subprocess.CompletedProcess[str]:
        code, out = 0, ""
        if argv[0] == "lsof":
            return subprocess.CompletedProcess(argv, 0 if self.lsof else 1, self.lsof, "")
        verb, label = argv[1], argv[2].rpartition("/")[2]
        if verb == "bootstrap":
            job = plistlib.loads(Path(argv[3]).read_bytes())
            self.calls.append((verb, job["Label"]))
            if self.refuses or job["Label"] in self.pids:
                code = 5
            else:
                self.pids[job["Label"]] = 100 + len(self.calls)
                self.jobs[job["Label"]] = job
        elif verb == "bootout":
            self.calls.append((verb, label))
            if not self.stuck:
                self.lingers = 2
                self.pids[label] = -self.pids[label]
        elif label not in self.pids:
            code = ABSENT
        else:
            out = f"{argv[2]} = {{\n\tstate = running\n\tpid = {abs(self.pids[label])}\n\n\tforks = 1\n}}\n"
            if self.pids[label] < 0:
                self.lingers -= 1
                if not self.lingers:
                    del self.pids[label]
        return subprocess.CompletedProcess(argv, code, out, "")


@pytest.fixture
def mac(tmp_path: Path, monkeypatch) -> Mac:
    return Mac(tmp_path, monkeypatch)


def test_the_tunnel_is_an_agent_kept_alive_with_the_public_forwards_only(mac: Mac) -> None:
    assert PublicWebTunnel.state() == "absent" and not PublicWebTunnel.enabled()
    assert PublicWebTunnel.install(BOX)
    job = mac.jobs[TUNNEL_LABEL]
    argv = job["ProgramArguments"]
    assert argv[0] == "/usr/bin/ssh" and argv[-1].endswith(f"@{BOX}")
    forwards = [argv[at + 1] for at, word in enumerate(argv) if word == "-R"]
    assert forwards == RemotePublicRoute.forwards()
    assert "ExitOnForwardFailure=yes" in argv and "StrictHostKeyChecking=yes" in argv
    assert job["RunAtLoad"] is True and job["KeepAlive"] is True
    path = PublicWebLaunchd.path(TUNNEL_LABEL)
    assert path.parent == Path.home() / "Library" / "LaunchAgents"
    assert path.stat().st_mode & 0o777 == 0o600
    assert Path(job["StandardErrorPath"]).stat().st_mode & 0o077 == 0
    assert PublicWebTunnel.state() == "running" and PublicWebTunnel.enabled()


def test_installing_again_waits_until_the_old_agent_is_gone(mac: Mac) -> None:
    assert PublicWebTunnel.install(BOX) and PublicWebTunnel.install("other.example.org")
    assert [verb for verb, _ in mac.calls] == ["bootstrap", "bootout", "bootstrap"]
    assert mac.jobs[TUNNEL_LABEL]["ProgramArguments"][-1].endswith("@other.example.org")


def test_remove_ends_the_agent_and_its_file(mac: Mac) -> None:
    assert PublicWebTunnel.remove(), "nothing there is closed"
    assert PublicWebTunnel.install(BOX) and PublicWebTunnel.remove()
    assert not PublicWebTunnel.enabled() and TUNNEL_LABEL not in mac.pids


class Quiet(PublicWebService):
    """A web server whose public listeners are closed."""

    @staticmethod
    def answers(port: int) -> bool:
        return False


def test_an_agent_that_does_not_end_is_never_called_closed(mac: Mac, capsys) -> None:
    PublicWebSettings().path.parent.mkdir(parents=True)
    assert PublicWebTunnel.install(BOX)
    mac.stuck = True

    switch = PublicWebSwitch(service=Quiet, airgapped=lambda: "off")
    assert switch.disable() == 1
    assert TUNNEL_LABEL in capsys.readouterr().out
    assert PublicWebTunnel.enabled(), "the next run tries again although the file is gone"
    mac.stuck = False
    assert switch.disable() == 0 and not PublicWebTunnel.enabled()


# What `launchctl print` answers for a user who is not signed in at the screen: 125 "Domain does not
# support specified action" after a start without a sign-in, 112 "Could not find domain".
NO_DOMAIN = pytest.mark.parametrize("code", [112, 125])


@NO_DOMAIN
def test_with_nobody_signed_in_no_route_is_reported_and_disable_ends_at_once(
    mac: Mac, monkeypatch, capsys, code: int
) -> None:
    mac.no_domain = code
    monkeypatch.setattr(launchd_module.time, "sleep", lambda s: pytest.fail("waited for launchd"))
    assert PublicWebTunnel.state() == "absent" and not PublicWebTunnel.enabled()
    assert EgressAudit._public_web_exceptions() == []
    assert PublicWebSwitch(service=Quiet, airgapped=lambda: "off").disable() == 0
    assert mac.calls == [], "nothing is there to stop"
    assert "could not be stopped" not in capsys.readouterr().out


@NO_DOMAIN
def test_with_nobody_signed_in_the_agents_file_is_still_a_route_until_disable(
    mac: Mac, code: int
) -> None:
    assert PublicWebTunnel.install(BOX)
    mac.pids.clear()
    mac.no_domain = code
    assert PublicWebTunnel.enabled(), "the next sign-in starts it"
    assert PublicWebTunnel.remove() and not PublicWebTunnel.enabled()


def test_an_agent_that_ends_with_its_users_session_is_gone(mac: Mac, monkeypatch) -> None:
    assert PublicWebTunnel.install(BOX)

    def sign_out(_seconds: float) -> None:
        mac.no_domain = 125

    monkeypatch.setattr(launchd_module.time, "sleep", sign_out)
    assert PublicWebTunnel.remove() and mac.no_domain == 125


@pytest.mark.parametrize(("uid", "code"), [(501, 1), (501, 127), (0, 112), (0, 125)])
def test_an_answer_that_says_nothing_about_the_agent_is_never_absent(
    mac: Mac, monkeypatch, uid: int, code: int
) -> None:
    # Root's own `gui/0` never exists: its answer tells nothing about the user's agent.
    monkeypatch.setattr(launchd_module.os, "getuid", lambda: uid)
    mac.no_domain = code
    assert PublicWebTunnel.state() == "unknown" and PublicWebTunnel.enabled()
    assert not PublicWebTunnel.remove()


def test_a_refusal_of_launchd_is_a_failure(mac: Mac) -> None:
    mac.refuses = True
    assert not PublicWebTunnel.install(BOX) and not PublicWebTimer.install()


@pytest.fixture
def public_admin(mac: Mac) -> PublicWebAdmin:
    settings = PublicWebSettings()
    settings.path.parent.mkdir(parents=True)
    settings.write(NAME, staging=True)
    return PublicWebAdmin(
        settings=settings, switch=PublicWebSwitch(settings, airgapped=lambda: "off")
    )


def test_schedule_accepts_a_competing_bootstrap_of_the_same_renewal_agent(
    mac: Mac, public_admin: PublicWebAdmin, monkeypatch
) -> None:
    def competing_bootstrap(argv: list[str]) -> subprocess.CompletedProcess[str]:
        if argv[1] == "bootstrap":
            assert RENEW_LABEL not in mac.pids
            assert mac.run(argv).returncode == 0
            duplicate = mac.run(argv)
            assert duplicate.returncode != 0
            return duplicate
        return mac.run(argv)

    monkeypatch.setattr(PublicWebLaunchd, "_run", staticmethod(competing_bootstrap))
    assert public_admin.schedule() == 0
    assert PublicWebTimer.state() == "running"
    assert mac.calls == [("bootstrap", RENEW_LABEL)] * 2


def test_schedule_leaves_an_unchanged_renewal_agent_running(
    mac: Mac, public_admin: PublicWebAdmin
) -> None:
    assert PublicWebTimer.install()  # The enable command and schedule share this installer.
    before = mac.pids[RENEW_LABEL]
    path = PublicWebLaunchd.path(RENEW_LABEL)
    inode = path.stat().st_ino
    mac.calls.clear()

    assert public_admin.schedule() == 0
    assert mac.calls == []
    assert mac.pids[RENEW_LABEL] == before
    assert path.stat().st_ino == inode


def test_the_renewal_runs_every_six_hours_and_tells_the_owner_when_it_fails(mac: Mac) -> None:
    assert PublicWebTimer.install() and PublicWebTimer.state() == "running"
    job = mac.jobs[RENEW_LABEL]
    assert job["StartInterval"] == 6 * 3600 and "KeepAlive" not in job
    said = Path.home() / "said"
    folder = Path.home() / ".local" / "bin"
    folder.mkdir(parents=True)
    for name, code in (("ragon-admin", 1), ("ragon-node-monitor", 0)):
        program = folder / name
        program.write_text(f'#!/bin/sh\necho "{name}:$*" >> "{said}"\nexit {code}\n')
        program.chmod(0o755)
    subprocess.run(job["ProgramArguments"], check=True, timeout=30)
    admin, notice = said.read_text().splitlines()
    assert admin == "ragon-admin:web public renew"
    assert notice.startswith(
        "ragon-node-monitor:notice-add --text Public page: the certificate renewal failed."
    )
    (folder / "ragon-admin").write_text("#!/bin/sh\nexit 0\n")
    said.unlink()
    subprocess.run(job["ProgramArguments"], check=True, timeout=30)
    assert not said.exists()


def test_the_web_server_restarts_from_its_own_agent_as_it_was(mac: Mac) -> None:
    path = PublicWebLaunchd.path(WEB_LABEL)
    path.parent.mkdir(parents=True)
    path.write_bytes(plistlib.dumps({"Label": WEB_LABEL, "ProgramArguments": ["r", "--lan"]}))
    before = path.read_bytes()
    assert PublicWebService.restart()
    first = PublicWebService.main_pid()
    assert PublicWebService.restart()
    assert path.read_bytes() == before, "a LAN listener or a port of the user's stays"
    assert first and PublicWebService.main_pid() not in (0, first)


def test_the_port_is_the_web_server_s_only_when_lsof_shows_its_end(mac: Mac, monkeypatch) -> None:
    monkeypatch.setattr(service_module, "EXCHANGE_TIMEOUT_S", 0.02)
    monkeypatch.setattr(service_module, "ACCEPT_WAIT_S", 0.01)
    with (
        socket.create_server(("127.0.0.1", 0)) as server,
        socket.create_connection(server.getsockname()) as connection,
    ):
        near, far = server.getsockname()[1], connection.getsockname()[1]
        ends = f"n127.0.0.1:{near}->127.0.0.1:{far}\n"
        mac.lsof = f"p77\nf9\n{ends}"
        assert not PublicWebService.owns_peer(connection), "the web server does not run"
        mac.pids[WEB_LABEL] = 77
        assert PublicWebService.owns_peer(connection)
        for other in (
            f"p78\nf9\n{ends}",
            f"p77\nf9\n{ends}p78\nf3\n{ends}",
            f"p77\nf9\nn127.0.0.1:{near}->127.0.0.1:{far}1\n",
            "",
        ):
            mac.lsof = other
            assert not PublicWebService.owns_peer(connection), other


def test_the_audit_names_the_agent_and_status_says_what_sleep_does(mac: Mac, capsys) -> None:
    settings = PublicWebSettings()
    settings.path.parent.mkdir(parents=True)
    settings.write(NAME, staging=True)
    assert PublicWebTunnel.install(BOX) and PublicWebTimer.install()
    lines = "\n".join(EgressAudit._public_web_exceptions())
    assert TUNNEL_LABEL in lines and RENEW_LABEL in lines and ".service" not in lines
    assert PublicWebAdmin(switch=PublicWebSwitch(airgapped=lambda: "off")).status() == 0
    out = capsys.readouterr().out
    assert "route tunnel: running" in out and SLEEP_NOTE in out


def test_linux_never_asks_launchd(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(PublicWebLaunchd, "_run", staticmethod(lambda argv: pytest.fail(argv[0])))
    monkeypatch.setattr(
        PublicWebTunnel,
        "_run",
        staticmethod(lambda argv: subprocess.CompletedProcess(argv, 0, "active\n", "")),
    )
    assert PublicWebTunnel.install(BOX) and PublicWebTunnel.state() == "active"
    assert PublicWebTunnel.remove() and not PublicWebTunnel.enabled()


def test_a_changed_renewal_list_reloads_the_loaded_agent(mac: Mac) -> None:
    assert PublicWebTimer.install()
    path = PublicWebLaunchd.path(RENEW_LABEL)
    wanted = mac.jobs[RENEW_LABEL]
    old = {**wanted, "ProgramArguments": ["/usr/bin/false"]}
    path.write_bytes(plistlib.dumps(old))
    mac.jobs[RENEW_LABEL] = old
    mac.calls.clear()

    assert PublicWebTimer.install()
    assert mac.calls == [("bootout", RENEW_LABEL), ("bootstrap", RENEW_LABEL)]
    assert mac.jobs[RENEW_LABEL] == wanted


def test_a_retained_renewal_agent_gets_its_deleted_log_back_owner_only(mac: Mac) -> None:
    """Tracker #1300: without it launchd makes the log again with its own, wider mode."""
    assert PublicWebTimer.install()
    log = Path(mac.jobs[RENEW_LABEL]["StandardErrorPath"])
    log.unlink()
    mac.calls.clear()

    assert PublicWebTimer.install()
    assert mac.calls == []
    assert log.stat().st_mode & 0o777 == 0o600
