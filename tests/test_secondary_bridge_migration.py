"""`node provision` and `server start` stop a secondary's phone bridges and say so (tracker #6980).

Spec: specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md, section 6. The node's own `ragon-admin server
migrate-secondary-bridges` runs in a process of its own, with the stand-ins of
tests/test_update_secondary_bridges.py for the service manager, Docker and Tailscale.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

from tests.test_fleet_provision import FakeSession, StandIn, fleet  # noqa: F401
from tests.test_node_role_provisioner import RoleSession, provision, role_fleet  # noqa: F401
from tests.test_update_secondary_bridges import (
    CHAT,
    MATRIX,
    MATRIX_STOPPED,
    MOVED_TO,
    SECONDARY,
    SIGNAL,
    SYSTEMCTL,
    Node,
)

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the units are systemd's")

ROOT: Final = Path(__file__).resolve().parents[1]
MIGRATE: Final = ["server", "migrate-secondary-bridges"]
SIGNAL_STOPPED: Final = f"The Signal bridge was stopped: {MOVED_TO}"
CLI: Final = (
    "import sys; from dreamference.cli.dreamference_cli_controller import "
    "DreamferenceCLIController as C; C.run_cli(sys.argv[1:])"
)
START: Final = (
    "from dreamference.chat.secondary_bridge_migration import migrate_secondary_bridges as m; m()"
)
DOCKER: Final = """#!/bin/sh
state='{state}'
[ ! -e "$state/docker-silent" ] || exit 1
case "$1" in
  stop) [ ! -e "$state/docker-dies" ] || {{ touch "$state/docker-silent"; exit 1; }}
    if [ -e "$state/admin-fails-off" ]; then rm -f "$state/container"; exit 1; fi
    [ ! -e "$state/admin-fails" ] || {{ echo refused >&2; exit 1; }}; rm -f "$state/container" ;;
  inspect) [ -e "$state/container" ] || exit 1; echo true ;;
  *) [ ! -e "$state/container" ] || echo dreamference-matrix ;;
esac
"""
TAILSCALE: Final = """#!/bin/sh
state='{state}'
echo "$*" >>"$state/tailscale"
case "$*" in
  *off*) [ -e "$state/serve-stuck" ] || rm -f "$state/served" ;;
  *) [ ! -e "$state/tailscale-silent" ] || exit 1
    if [ -e "$state/tailscale-garbled" ]; then echo garbled; exit 0; fi
    port=6167
    [ -e "$state/served" ] || port=8080
    if [ -e "$state/served" ] || [ -e "$state/served-other" ]; then
      echo '{{"TCP": {{"443": {{"HTTPS": true}}}}, "Web": {{"box.test:443": {{"Handlers":'
      echo '{{"/": {{"Proxy": "http://127.0.0.1:'"$port"'"}}}}}}}}}}'
    else
      echo '{{}}'
    fi ;;
esac
"""
# An enabled unit that does not run is in no `list-units`. As the real one, `list-unit-files` has only
# the template of a named instance; what the next boot starts is in the target's `Wants`.
SIGNAL_ENABLED: Final = """  *list-unit-files*|show*)
    [ ! -e "$state/enabled-unknown" ] || {{ echo "Failed to connect to bus" >&2; exit 1; }}
    [ -e "$state/signal-enabled" ] || exit 0
    case "$*" in
      show*) echo "cron.service {signal} ssh.service" ;;
      *) echo "ragon-signal@.service enabled enabled" ;;
    esac ;;
"""
# A login without a user manager: only the system's units can be asked for.
NO_USER_MANAGER: Final = """#!/bin/sh
case "$*" in
  *--user*) echo "Failed to connect to bus" >&2; exit 1 ;;
  *list-units*) [ ! -e '{state}/signal' ] || echo "{signal} loaded active running Ragon" ;;
esac
"""


class Secondary(Node):
    """A secondary whose own `ragon-admin` is the one of this checkout."""

    def __init__(self, folder: Path) -> None:
        super().__init__(folder, SECONDARY)
        systemctl = SYSTEMCTL.replace("  *is-enabled*)", SIGNAL_ENABLED + "  *is-enabled*)")
        self._program(folder / "tools/systemctl", systemctl.format(state=self.state, signal=SIGNAL))
        self._program(folder / "tools/docker", DOCKER.format(state=self.state))
        self._program(folder / "tools/tailscale", TAILSCALE.format(state=self.state))

    def without_user_manager(self) -> None:
        text = NO_USER_MANAGER.format(state=self.state, signal=SIGNAL)
        self._program(self.state.parent / "tools/systemctl", text)

    def run(self, program: str, *arguments: str) -> subprocess.CompletedProcess[str]:
        environment = {
            **{name: value for name, value in os.environ.items() if name != "CODEX_HOME"},
            "HOME": str(self.home),
            "PATH": self.path,
            "PYTHONPATH": str(ROOT),
        }
        return subprocess.run(
            [sys.executable, "-c", program, *arguments],
            env=environment,
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )

    def start(self) -> str:
        """What `server start` does once the model server is up."""
        done = self.run(START)
        assert done.returncode == 0, done.stderr
        return done.stdout + done.stderr


@pytest.fixture
def node(tmp_path: Path) -> Secondary:
    return Secondary(tmp_path / "secondary")


@pytest.fixture
def provisioned(role_fleet, monkeypatch: pytest.MonkeyPatch, node: Secondary) -> StandIn:  # noqa: F811
    """The machine of `provision()`, whose bridge commands run on `node`."""
    machine = FakeSession.machines["new-node"] = StandIn()
    run_admin, sudo = RoleSession.run_admin, RoleSession.sudo

    def remote(session, arguments, **options):
        answer = run_admin(session, arguments, **options)
        if arguments[:2] != MIGRATE:
            return answer
        if len(arguments) > 2 and (node.state / "connection-lost").exists():
            return subprocess.CompletedProcess(arguments, 255, "", "")
        return node.run(CLI, *arguments)

    def root(session, line, password):
        answer = sudo(session, line, password)
        if line.startswith("systemctl disable --now"):
            if (node.state / "signal-stuck").exists():
                return subprocess.CompletedProcess(line, 1, "", "refused")
            for on in ("signal", "signal-enabled"):
                (node.state / on).unlink(missing_ok=True)
            if (node.state / "lost-after-disable").exists():
                node.mark("enabled-unknown")
        return answer

    monkeypatch.setattr(RoleSession, "run_admin", remote)
    monkeypatch.setattr(RoleSession, "sudo", root)
    return machine


def test_provisioning_says_and_keeps_where_signal_runs_now(provisioned, node, capsys) -> None:
    """Also where an update or a server start wrote before that the service is still on."""
    node.mark("signal")
    other = "The Signal bridge has to be stopped by you: run `ragon signal stop --name home` first."
    node.moved.parent.mkdir(parents=True)
    node.moved.write_text(
        "The Signal bridge has to be stopped by you: run `ragon signal stop --name work` first.\n"
        f"The Signal bridge ({SIGNAL}) is still on: run `ragon signal stop --name work`.\n{other}\n"
    )
    assert provision() == 0
    assert f"sudo systemctl disable --now -- {SIGNAL}" in provisioned.commands
    for text in (capsys.readouterr().out, node.kept()):
        assert text.count(SIGNAL_STOPPED) == 1
        assert "`ragon signal setup --name work` and scan the new code" in text
        assert 'remove the old "ragon" device in Signal' in text
        assert f"The Telegram bridge was stopped: {MOVED_TO}" in text
    assert "ragon signal stop --name work" not in node.kept()
    assert other in node.kept()

    kept = node.kept()
    assert provision() == 0
    assert MOVED_TO not in capsys.readouterr().out
    assert node.kept() == kept


def test_provisioning_does_not_call_signal_stopped_when_it_is_not(
    provisioned, node, capsys
) -> None:
    node.mark("signal")
    node.mark("signal-stuck")
    assert provision() != 0
    assert "stop secondary Signal bridges" in capsys.readouterr().out
    assert "The Signal bridge was stopped" not in node.kept()


def test_provisioning_names_the_command_when_the_signal_notice_was_not_written(
    provisioned, node, capsys
) -> None:
    """The service is off then, so the next run finds nothing to say."""
    node.mark("signal")
    node.mark("connection-lost")
    assert provision() != 0
    assert f"server migrate-secondary-bridges --signal-stopped {SIGNAL}" in capsys.readouterr().out


def test_provisioning_disables_a_signal_service_that_is_only_enabled(
    provisioned, node, capsys
) -> None:
    """It would run again after the next reboot."""
    node.mark("signal-enabled")
    assert provision() == 0
    assert f"sudo systemctl disable --now -- {SIGNAL}" in provisioned.commands
    for text in (capsys.readouterr().out, node.kept()):
        assert SIGNAL_STOPPED in text


@pytest.mark.parametrize("fault", ["enabled-unknown", "lost-after-disable"])
def test_provisioning_fails_when_systemd_does_not_say_which_signal_is_enabled(
    provisioned, node, capsys, fault
) -> None:
    """Before and after the stop; what is known to run is disabled all the same."""
    node.mark("signal")
    node.mark(fault)
    assert provision() != 0
    assert f"sudo systemctl disable --now -- {SIGNAL}" in provisioned.commands
    assert "Could not ask systemd whether Signal is off here" in capsys.readouterr().out
    assert "The Signal bridge was stopped" not in node.kept()


def test_provisioning_fails_when_no_signal_is_known_and_systemd_does_not_say_what_is_enabled(
    provisioned, node, capsys
) -> None:
    node.mark("enabled-unknown")
    assert provision() != 0
    out = capsys.readouterr().out
    assert "Could not ask systemd whether Signal is on here" in out
    assert "check secondary phone bridges" in out


def test_provisioning_a_secondary_without_signal_succeeds(provisioned, node) -> None:
    assert provision() == 0
    assert not any("systemctl disable" in command for command in provisioned.commands)


def test_provisioning_fails_until_the_signal_notice_is_kept(provisioned, node, capsys) -> None:
    node.mark("signal")
    node.moved.mkdir(parents=True)
    assert provision() != 0
    out = capsys.readouterr().out
    assert "Could not write bridges-moved.txt" in out
    assert f"server migrate-secondary-bridges --signal-stopped {SIGNAL}" in out
    assert "disabled Signal on the secondary" not in out

    node.moved.rmdir()
    assert node.run(CLI, *MIGRATE, "--signal-stopped", SIGNAL).returncode == 0
    assert SIGNAL_STOPPED in node.kept()


def test_provisioning_fails_when_the_notice_of_a_user_bridge_is_not_kept(
    provisioned, node, capsys
) -> None:
    node.moved.mkdir(parents=True)
    assert provision() != 0
    out = capsys.readouterr().out
    assert "Could not write bridges-moved.txt" in out
    assert "check secondary phone bridges" in out
    assert "its notice was not kept" in out

    node.moved.rmdir()
    assert provision() == 0
    assert "The Telegram bridge was stopped" in node.kept()
    assert MATRIX_STOPPED in node.kept()
    assert provision() == 0
    assert node.kept().count(MATRIX_STOPPED) == 1


@pytest.mark.parametrize(
    ("fault", "said"),
    [
        ("stuck", f"`systemctl --user disable --now {CHAT}`"),
        ("admin-fails", "Run `ragon-admin matrix stop`"),
        ("serve-stuck", "Run `ragon-admin matrix stop`"),
        ("docker-silent", "Run `ragon-admin matrix stop`"),
        ("tailscale-silent", "`tailscale serve status`"),
        ("no-user-manager", f"`systemctl --user disable --now {CHAT}`"),
    ],
)
def test_provisioning_fails_and_says_so_when_a_bridge_was_not_stopped(
    provisioned, node, capsys, fault, said
) -> None:
    """Signal is stopped all the same."""
    node.mark("signal")
    node.mark(fault)
    if fault == "no-user-manager":
        node.without_user_manager()
    assert provision() != 0
    out = capsys.readouterr().out
    assert said in out
    assert "check secondary phone bridges" in out
    for text in (out, node.kept()):
        assert "The Matrix bridge was stopped" not in text
        assert SIGNAL_STOPPED in text


def test_a_telegram_token_in_the_homes_secrets_names_telegram(node) -> None:
    (node.home / ".ragon/chat/telegram.json").unlink()
    secret = node.home / ".config/dreamference/secrets/telegram-bot-token"
    secret.parent.mkdir()
    secret.write_text("123456:fixture-fixture-fixture-fixture-fix")
    said = node.start()
    for text in (said, node.kept()):
        assert f"The Telegram bridge was stopped: {MOVED_TO}" in text
        assert "The chat bridge was stopped" not in text


@pytest.mark.parametrize("left", ["container", "served"])
def test_what_is_left_of_a_homeserver_is_stopped_when_its_socket_is_off(node, left) -> None:
    for gone in (node.state / "on" / MATRIX, node.state / "container", node.state / "served"):
        gone.unlink()
    node.mark(left)
    said = node.start()
    assert not (node.state / left).exists(), said
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text


def test_a_homeserver_docker_says_nothing_of_is_looked_at_when_its_socket_is_off(node) -> None:
    (node.state / "on" / MATRIX).unlink()
    node.mark("docker-silent")
    said = node.start()
    assert "Run `ragon-admin matrix stop`" in said
    assert "The Matrix bridge was stopped" not in said + node.kept()


def test_a_start_without_a_user_manager_names_the_commands(node) -> None:
    node.without_user_manager()
    said = node.start()
    for unit in (CHAT, MATRIX):
        assert f"`systemctl --user disable --now {unit}`" in said
    assert "was stopped" not in said


def test_a_secondary_that_never_had_matrix_is_told_nothing_of_it(node) -> None:
    """Stopping it would also take down what else Tailscale offers on port 443."""
    for gone in (node.home / ".config/systemd/user" / MATRIX, node.state / "on" / MATRIX):
        gone.unlink()
    node.mark("docker-silent")
    said = node.start()
    assert "The Telegram bridge was stopped" in said
    assert "Matrix" not in said
    asked = node.state / "tailscale"
    assert not asked.exists() or "off" not in asked.read_text()


def test_a_matrix_stop_that_tailscale_does_not_confirm_is_told_when_it_does(node) -> None:
    """Until then every start goes on with it, also where the first one left no unit on."""
    silent = [node.mark("serve-stuck"), node.mark("tailscale-silent")]
    for _ in range(2):
        said = node.start()
        assert "`tailscale serve status`" in said
        assert "The Matrix bridge was stopped" not in said + node.kept()
    for fault in silent:
        fault.unlink()
    said = node.start()
    assert not (node.state / "served").exists()
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text
    assert MOVED_TO not in node.start()


def test_the_way_in_to_a_homeserver_without_its_socket_file_is_stopped(node) -> None:
    """Ragon's own file of the homeserver says that the way in is Ragon's."""
    units = node.home / ".config/systemd/user"
    for gone in (units / MATRIX, node.state / "on" / MATRIX, node.state / "container"):
        gone.unlink()
    (node.home / ".ragon/chat/matrix-admin.json").write_text('{"server_name": "box.test"}')
    said = node.start()
    assert not (node.state / "served").exists(), said
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text


def test_a_homeserver_seen_running_stays_unfinished_when_docker_falls_silent(node) -> None:
    """Of an old installation only the container may be left: no socket file, no admin file."""
    for gone in (node.home / ".config/systemd/user" / MATRIX, node.state / "on" / MATRIX):
        gone.unlink()
    dies = node.mark("docker-dies")
    for _ in range(2):
        said = node.start()
        assert "Run `ragon-admin matrix stop`" in said
        assert "The Matrix bridge was stopped" not in said + node.kept()
    for fault in (dies, node.state / "docker-silent"):
        fault.unlink()
    said = node.start()
    assert not (node.state / "container").exists()
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text


def test_stopping_matrix_leaves_another_service_on_port_443_alone(node) -> None:
    (node.state / "served").unlink()
    node.mark("served-other")
    said = node.start()
    assert MATRIX_STOPPED in said
    assert "off" not in (node.state / "tailscale").read_text()


def test_provisioning_rejects_an_unknown_socketless_homeserver(node) -> None:
    for gone in (node.state / "on" / MATRIX, node.state / "container", node.state / "served"):
        gone.unlink()
    (node.home / ".ragon/chat/matrix-admin.json").write_text('{"server_name": "box.test"}')
    node.mark("tailscale-silent")
    done = node.run(CLI, *MIGRATE)
    assert done.returncode == 1
    assert "Tailscale" in done.stderr
    assert MATRIX_STOPPED not in node.kept()


@pytest.mark.parametrize("fault", ["admin-fails-off", "tailscale-garbled"])
def test_provisioning_requires_matrix_stop_confirmation(node, fault) -> None:
    (node.state / "served").unlink()
    flag = node.mark(fault)
    done = node.run(CLI, *MIGRATE)
    assert done.returncode == 1
    assert MATRIX_STOPPED not in node.kept()
    flag.unlink()
    assert node.run(CLI, *MIGRATE).returncode == 0
    assert MATRIX_STOPPED in node.kept()


def test_a_socketless_route_in_the_configured_home_is_stopped(node) -> None:
    for gone in (
        node.home / ".config/systemd/user" / MATRIX,
        node.state / "on" / MATRIX,
        node.state / "container",
    ):
        gone.unlink()
    chat = node.home / "custom/chat"
    chat.mkdir(parents=True)
    (chat / "matrix-admin.json").write_text('{"server_name": "box.test"}')
    done = node.run(
        "import os; from pathlib import Path; os.environ['CODEX_HOME'] = str(Path.home() / 'custom'); "
        + START
    )
    assert done.returncode == 0, done.stderr
    assert not (node.state / "served").exists()
    assert MATRIX_STOPPED in node.kept()


def test_provisioning_does_not_move_bridges_if_the_migration_lock_fails(node) -> None:
    # Hold the same directory lock as an update and inject an error in the second mover.
    import fcntl

    node.moved.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(node.moved.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        done = node.run(
            "import fcntl, sys; "
            "real_lock = fcntl.flock; "
            "fcntl.flock = lambda fd, op: real_lock(fd, op | fcntl.LOCK_NB); "
            "from dreamference.chat.secondary_bridge_migration import migrate_secondary_bridges; "
            "sys.exit(0 if migrate_secondary_bridges(for_provision=True) else 1)"
        )
        assert done.returncode == 1
        assert (node.state / "on" / CHAT).exists()
        assert (node.state / "container").exists()
        assert not node.moved.exists()
    finally:
        os.close(fd)
