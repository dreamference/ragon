"""Turning the public page off: `disable`, `/airgapped on`, the tunnel unit, the audit's lines."""

import socket
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_service import WEB_UNIT, PublicWebService
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_tunnel import PUBLIC_TUNNEL_UNIT, PublicWebTunnel

pytestmark = pytest.mark.usefixtures("systemd_page")
NAME = "node.example.test"
BOX = "box.example.org"


class Node:
    """A home folder whose systemd calls are recorded, a web server that may hold the listeners."""

    def __init__(self, tmp_path: Path, monkeypatch) -> None:
        monkeypatch.setenv("HOME", str(tmp_path))
        monkeypatch.setenv("USERPROFILE", str(tmp_path))
        self.calls: list[list[str]] = []
        self.failing: set[str] = set()
        self.listening = False
        self.restarts = 0
        self.restart_works = True
        self.level = "off"
        monkeypatch.setattr(PublicWebTunnel, "_run", staticmethod(self.systemctl))
        self.settings = PublicWebSettings()
        self.settings.path.parent.mkdir(parents=True, exist_ok=True)
        self.store = PublicWebStore()
        self.store.folder(NAME, staging=True).parent.parent.mkdir(mode=0o700, parents=True)
        node = self

        class Service(PublicWebService):
            @staticmethod
            def answers(port: int) -> bool:
                return node.listening

            @classmethod
            def restart(cls) -> bool:
                node.restarts += 1
                node.listening = node.listening and not node.restart_works
                return node.restart_works

        self.switch = PublicWebSwitch(service=Service, airgapped=lambda: self.level)

    def systemctl(self, argv: list[str]) -> subprocess.CompletedProcess[str]:
        self.calls.append(argv)
        return subprocess.CompletedProcess(argv, argv[2] in self.failing, "active\n", "")

    def open(self) -> None:
        """The page as `enable` leaves it."""
        if sys.platform == "win32":
            pytest.skip("only a node that runs Linux or macOS serves the page")
        self.settings.write(NAME, staging=True)
        assert PublicWebTunnel.install(BOX)
        self.listening = True


@pytest.fixture
def node(tmp_path: Path, monkeypatch) -> Node:
    return Node(tmp_path, monkeypatch)


# -- disable --------------------------------------------------------------------------------------


def test_disable_ends_the_setting_the_route_and_every_session(node: Node, capsys) -> None:
    node.open()
    assert node.switch.disable() == 0
    assert node.settings.read() is None
    assert node.settings.path.read_text() == f'enabled = false\nname = "{NAME}"\nstaging = true\n'
    assert not PublicWebTunnel.enabled()
    assert ["systemctl", "--user", "stop", PUBLIC_TUNNEL_UNIT] in node.calls
    assert node.restarts == 1 and not node.listening, "sessions live in the web server's memory"
    assert "The public page is off" in capsys.readouterr().out


def test_disable_of_a_page_that_is_off_restarts_nothing(node: Node) -> None:
    assert node.switch.disable() == 0
    assert node.restarts == 0 and not node.settings.path.exists()


def test_disable_forget_deletes_the_certificate_and_key_of_both_authorities(node: Node) -> None:
    node.open()
    node.store.save_names(NAME, "other.example.test")
    folders = [node.store.folder(NAME, staging=staging) for staging in (True, False)]
    for folder in folders:
        folder.mkdir(parents=True)
        (folder / "key.pem").write_text("key")
    kept = node.store.folder("other.example.test", staging=False)
    kept.mkdir(parents=True)
    assert node.switch.disable(forget=True) == 0
    assert not any(folder.exists() for folder in folders) and kept.is_dir()
    assert node.store.names() == {"project": None, "own": "other.example.test"}


def test_disable_forget_still_knows_the_name_of_a_page_that_is_off(node: Node) -> None:
    node.open()
    folder = node.store.folder(NAME, staging=True)
    folder.mkdir(parents=True)
    assert node.switch.disable() == 0 and folder.is_dir()
    assert node.switch.disable(forget=True) == 0 and not folder.exists()


def test_disable_forget_without_a_name_says_so(node: Node, capsys) -> None:
    assert node.switch.disable(forget=True) == 0
    assert "no certificate to forget" in capsys.readouterr().out


def test_disable_is_off_even_when_the_setting_cannot_be_parsed(node: Node) -> None:
    node.settings.path.write_text("not toml [")
    node.settings.path.chmod(0o600)
    assert node.switch.disable() == 0
    assert not node.settings.path.exists()


def test_disable_says_so_when_the_route_could_not_be_stopped(node: Node, capsys) -> None:
    node.open()
    node.failing.add("stop")
    assert node.switch.disable() == 1, "a doubt about the route is a failure"
    assert node.settings.read() is None and not node.listening
    out = capsys.readouterr().out
    assert PUBLIC_TUNNEL_UNIT in out and "The public page is off" not in out


def test_a_tunnel_that_could_not_be_stopped_is_not_forgotten(node: Node, capsys) -> None:
    node.open()
    link = PublicWebTunnel.login_link()
    link.parent.mkdir()
    link.symlink_to(PublicWebTunnel.unit_path())
    node.failing |= {"stop", "disable", "daemon-reload"}  # a shell without a user bus
    admin = PublicWebAdmin(settings=node.settings, switch=node.switch)
    for _ in range(2):
        assert node.switch.disable() == 1, "nothing was stopped"
        assert "The public page is off" not in capsys.readouterr().out
        assert PublicWebTunnel.enabled() and not link.is_symlink()
        assert PUBLIC_TUNNEL_UNIT in EgressAudit._public_web_exceptions()[0]
    assert admin.status() == 0
    assert "tunnel is still installed" in capsys.readouterr().out
    node.failing.clear()
    assert node.switch.disable() == 0 and not PublicWebTunnel.enabled()
    assert "The public page is off" in capsys.readouterr().out
    assert EgressAudit._public_web_exceptions() == []


def test_airgapped_on_tries_again_until_the_tunnel_is_stopped(node: Node, capsys) -> None:
    node.open()
    node.level = "on"
    node.failing.add("stop")
    admin = PublicWebAdmin(settings=node.settings, switch=node.switch)
    for _ in range(2):
        assert admin.renew() == 0
        out = capsys.readouterr().out
        assert "not fully closed" in out and "was closed" not in out
    node.failing.clear()
    assert admin.renew() == 0 and "was closed" in capsys.readouterr().out
    assert not PublicWebTunnel.enabled() and node.switch.close_if_airgapped() is False


def test_disable_says_so_when_the_listener_still_answers(node: Node, capsys) -> None:
    node.open()
    node.restart_works = False
    assert node.switch.disable() == 1
    assert "restart `ragon web` by hand" in capsys.readouterr().out
    assert node.settings.read() is None and not PublicWebTunnel.enabled()


def test_a_setting_that_cannot_be_written_still_closes_the_route(
    node: Node, monkeypatch, capsys
) -> None:
    node.open()

    def refuse() -> None:
        raise PublicRouteError("read-only file")

    monkeypatch.setattr(node.switch.settings, "turn_off", refuse)
    assert node.switch.disable() == 1
    assert "read-only file" in capsys.readouterr().out
    assert not PublicWebTunnel.enabled() and node.restarts == 1


# -- /airgapped on --------------------------------------------------------------------------------


@pytest.mark.parametrize("command", ["status", "schedule", "renew"])
def test_every_scheduled_or_status_run_closes_the_page_at_airgapped_on(
    node: Node, command: str, capsys
) -> None:
    node.open()
    admin = PublicWebAdmin(settings=node.settings, switch=node.switch)
    assert node.switch.close_if_airgapped() is False and node.settings.read() == (NAME, True)
    node.level = "on"
    assert getattr(admin, command)() == (1 if command == "schedule" else 0)
    assert node.settings.read() is None and not PublicWebTunnel.enabled() and not node.listening
    assert "/airgapped is on" in capsys.readouterr().out
    node.level = "off"
    assert node.switch.close_if_airgapped() is False and node.settings.read() is None
    assert admin.status() == 0
    assert "`/airgapped on` closed the public page." in capsys.readouterr().out
    assert node.switch.disable() == 0 and not node.switch.closed_marker.exists()


def test_the_route_is_closed_when_the_web_server_already_recorded_off(node: Node) -> None:
    node.open()
    node.settings.write(NAME, staging=True, enabled=False)
    node.listening = False
    node.level = "on"
    assert node.switch.close_if_airgapped() is True
    assert not PublicWebTunnel.enabled() and node.restarts == 0


def test_a_level_that_cannot_be_read_closes_the_page_too(node: Node) -> None:
    node.open()

    def broken() -> str:
        raise OSError("no ragon")

    node.switch.airgapped = broken
    assert node.switch.close_if_airgapped() is True
    assert node.settings.read() is None


def test_the_closed_marker_replaces_a_link_and_not_its_target(node: Node, tmp_path: Path) -> None:
    node.open()
    target = tmp_path / "other"
    target.write_text("previous")
    node.switch.closed_marker.symlink_to(target)
    node.level = "on"
    assert node.switch.close_if_airgapped()
    assert target.read_text() == "previous"
    assert stat.S_ISREG(node.switch.closed_marker.lstat().st_mode)


# -- the egress audit -----------------------------------------------------------------------------


def test_the_audit_declares_the_tunnel_with_the_page_and_when_left_behind(node: Node) -> None:
    assert EgressAudit._public_web_exceptions() == []
    node.open()
    authority, tunnel = EgressAudit._public_web_exceptions()
    assert "Let's Encrypt" in authority
    assert PUBLIC_TUNNEL_UNIT in tunnel and "page is off" not in tunnel
    node.settings.write(NAME, staging=True, enabled=False)
    (left,) = EgressAudit._public_web_exceptions()
    assert PUBLIC_TUNNEL_UNIT in left and "page is off" in left


# -- the tunnel unit and the web server -------------------------------------------------------------


def test_the_tunnel_unit_forwards_only_the_public_ports(node: Node) -> None:
    text = PublicWebTunnel.render_unit(BOX)
    command = next(line for line in text.splitlines() if line.startswith("ExecStart="))
    assert all(f"-R {forward}" in command for forward in RemotePublicRoute.forwards())
    assert command.count(" -R ") == len(RemotePublicRoute.forwards())
    assert "StrictHostKeyChecking=yes" in command and "BatchMode=yes" in command


def test_the_tunnel_unit_states(node: Node) -> None:
    assert PublicWebTunnel.state() == "absent" and PublicWebTunnel.stop() and node.calls == []
    assert PublicWebTunnel.install(BOX) and PublicWebTunnel.state() == "active"
    node.failing.add("restart")
    assert not PublicWebTunnel.install(BOX)


def test_a_restart_keeps_an_installed_units_arguments(node: Node, tmp_path, monkeypatch) -> None:
    calls: list[list[str]] = []
    monkeypatch.setattr(
        PublicWebService, "_run", staticmethod(lambda argv, timeout: calls.append(argv) or "")
    )
    monkeypatch.setattr("shutil.which", lambda name: None)
    assert PublicWebService.restart() is False and calls == []
    monkeypatch.setattr("shutil.which", lambda name: "/opt/ragon")
    assert PublicWebService.restart() and calls == [["/opt/ragon", "web", "start"]]
    unit = tmp_path / ".config" / "systemd" / "user" / WEB_UNIT
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("[Service]\n")
    assert PublicWebService.restart()
    assert calls[-1] == ["systemctl", "--user", "restart", WEB_UNIT]


def test_answers_is_true_only_for_an_open_port() -> None:
    with socket.create_server(("127.0.0.1", 0)) as server:
        port = server.getsockname()[1]
        assert PublicWebService.answers(port)
    assert not PublicWebService.answers(port)


# -- the command line -------------------------------------------------------------------------------


def test_the_disable_command_reaches_the_switch(monkeypatch) -> None:
    seen: list[bool] = []
    monkeypatch.setattr(
        PublicWebSwitch, "disable", lambda self, *, forget=False: seen.append(forget) or 0
    )
    parser = DreamferenceCLIController.build_parser()
    for words in (["disable"], ["disable", "--forget"]):
        args = parser.parse_args(["web", "public", *words])
        assert DreamferenceCLIController._web_public(args) == 0
    assert seen == [False, True]
