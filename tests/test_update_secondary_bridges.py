"""`ragon update` on a secondary stops the phone bridges that an older version left on (tracker #6967).

Spec: specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md, section 6. The built `ragon` of
RAGON_LINUX_UPDATE_BIN runs its real update against a loopback release that is not newer. Stand-ins:
the service manager, which keeps which units are on, `ragon-admin`, which writes down its words and
stops the homeserver, and `docker` and `tailscale`, which say whether it runs and is offered.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Final

import pytest

from tests.test_linux_node_update import LAUNCHER_ENV, _release_proxy

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the units are systemd's")

CHAT: Final = "ragon-chat.service"
MATRIX: Final = "ragon-matrix-proxy.socket"
TLS: Final = "ragon-matrix-tls.service"
SIGNAL: Final = "ragon-signal@work.service"
SECONDARY: Final = {"name": "Attic", "primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}
MOVED_TO: Final = "phone bridges now run only on the primary node, node-7c1e0c7a."
# A file in `on` is a unit that is on. A unit named in `stuck` cannot be disabled.
SYSTEMCTL: Final = """#!/bin/sh
state='{state}'
echo "$*" >>"$state/calls"
for unit; do :; done
case "$*" in
  *list-units*) [ ! -e "$state/signal" ] || echo "{signal} loaded active running Ragon" ;;
  *is-enabled*) if [ -e "$state/on/$unit" ]; then echo enabled; else echo disabled; exit 1; fi ;;
  *is-active*) if [ -e "$state/on/$unit" ]; then echo active; else echo inactive; exit 3; fi ;;
  *disable*) [ ! -e "$state/stuck" ] || exit 1; [ ! -e "$state/slow" ] || sleep 2; rm -f "$state/on/$unit" ;;
esac
"""
# `container` is the homeserver's container, running, and `served` is Tailscale's way in to it.
ADMIN: Final = """#!/bin/sh
state='{state}'
echo "$*" >>"$state/admin"
[ "$*" = "matrix stop" ] || exit 0
[ -e "$state/serve-stuck" ] || rm -f "$state/served"
[ ! -e "$state/admin-fails" ] || exit 1
rm -f "$state/container"
"""
DOCKER: Final = """#!/bin/sh
[ ! -e '{state}/docker-silent' ] || exit 1
[ ! -e '{state}/container' ] || echo dreamference-matrix
"""
TAILSCALE: Final = """#!/bin/sh
state='{state}'
[ ! -e "$state/tailscale-silent" ] || exit 1
if [ "$*" = "serve status --json" ]; then
  if [ -e "$state/admin-probe-error" ]; then
    rm -f "$state/admin-probe-error"
    echo garbled
  elif [ -e "$state/served" ]; then
    echo '{{"Web": {{"box.test:443": {{"Handlers": {{"/": {{"Proxy": "http://127.0.0.1:6167"}}}}}}}}}}'
  else
    echo '{{}}'
  fi
elif [ "$*" = "serve --https=443 off" ]; then
  rm -f "$state/served"
fi
"""
MATRIX_STOPPED: Final = f"The Matrix bridge was stopped: {MOVED_TO}"


class Node:
    """A home with the two user bridges set up, and what its service manager and admin were asked."""

    def __init__(self, folder: Path, role: dict[str, str] | None) -> None:
        self.home, self.state = folder / "home", folder / "systemd"
        self.ragon = folder / "bin/ragon"
        self.moved = self.home / ".local/share/dreamference/bridges-moved.txt"
        for made in (self.state / "on", self.ragon.parent, folder / "tools"):
            made.mkdir(parents=True)
        units = self.home / ".config/systemd/user"
        units.mkdir(parents=True)
        for unit in (CHAT, MATRIX):
            (units / unit).write_text("[Unit]\n")
            (self.state / "on" / unit).touch()
        if role is not None:
            advertised = self.home / ".config/dreamference/node-advertise.json"
            advertised.parent.mkdir(parents=True)
            advertised.write_text(json.dumps(role))
        chat = self.home / ".ragon/chat"
        chat.mkdir(parents=True)
        (chat / "telegram.json").write_text('{"token": "1:fixture"}')
        self.path = f"{folder / 'tools'}:/usr/bin:/bin"
        self._program(folder / "tools/systemctl", SYSTEMCTL.format(state=self.state, signal=SIGNAL))
        for mark in ("container", "served"):
            self.mark(mark)
        self._program(folder / "tools/docker", DOCKER.format(state=self.state))
        self._program(folder / "tools/tailscale", TAILSCALE.format(state=self.state))
        self.admin = self.home / ".local/bin/ragon-admin"
        self.install_admin()

    def install_admin(self) -> None:
        self._program(self.admin, ADMIN.format(state=self.state))

    def mark(self, name: str) -> Path:
        """Sets what the stand-ins look at; its file, to take it back."""
        (self.state / name).touch()
        return self.state / name

    @staticmethod
    def _program(path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)

    def on(self) -> set[str]:
        return {unit.name for unit in (self.state / "on").iterdir()}

    def asked_admin(self) -> list[str]:
        asked = self.state / "admin"
        return asked.read_text().splitlines() if asked.exists() else []

    def kept(self) -> str:
        return self.moved.read_text() if self.moved.exists() else ""


@pytest.fixture
def launcher() -> Path:
    built = os.environ.get(LAUNCHER_ENV)
    if not built:
        pytest.skip(f"set {LAUNCHER_ENV} to a ragon built with RAGON_VERSION")
    return Path(built)


@pytest.fixture
def update(launcher: Path, monkeypatch: pytest.MonkeyPatch) -> Callable[..., str]:
    """Runs `ragon update` on the node, `at_once` times side by side; what they said."""

    def run(node: Node, at_once: int = 1, codex_home: Path | None = None) -> str:
        if not node.ragon.exists():
            shutil.copy2(launcher, node.ragon)
        with monkeypatch.context() as environment, _release_proxy(environment):
            environment.setenv("HOME", str(node.home))
            environment.setenv("PATH", node.path)
            environment.delenv("CODEX_HOME", raising=False)
            if codex_home:
                environment.setenv("CODEX_HOME", str(codex_home))
            started = [
                subprocess.Popen(
                    [node.ragon, "update"],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                )
                for _ in range(at_once)
            ]
            try:
                said = [one.communicate(timeout=90)[0] for one in started]
            finally:
                for one in started:
                    one.kill()
        # Not an assertion: an update that does not work is not the fault looked for here.
        if any(one.returncode for one in started):
            raise RuntimeError("\n".join(said))
        return "\n".join(said)

    return run


@pytest.mark.parametrize("role", [None, {"name": "Box"}, {"name": "Box", "auth": "primary"}])
def test_an_update_leaves_the_bridges_of_a_primary_and_of_a_single_node_on(
    tmp_path: Path, update: Callable[..., str], role: dict[str, str] | None
) -> None:
    node = Node(tmp_path, role)
    said = update(node)
    assert node.on() == {CHAT, MATRIX}, said
    assert "matrix stop" not in node.asked_admin()
    assert not node.moved.exists()


def test_an_update_of_a_secondary_stops_its_bridges_and_says_where_they_run_now(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    said = update(node)
    assert node.on() == set(), said
    assert "matrix stop" in node.asked_admin()  # the homeserver's container
    for text in (said, node.moved.read_text()):
        assert f"The Telegram bridge was stopped: {MOVED_TO}" in text
        assert "`ragon chat telegram setup` with the same bot token" in text
        assert f"The Matrix bridge was stopped: {MOVED_TO}" in text
        assert "`ragon-admin matrix start`" in text
    # Nothing the user set up is deleted, and the next update has nothing left to say.
    assert (node.home / ".ragon/chat/telegram.json").exists()
    kept = node.moved.read_text()
    assert MOVED_TO not in update(node)
    assert node.moved.read_text() == kept


def test_an_update_of_a_secondary_names_the_command_for_what_it_cannot_stop(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    """A unit that does not stop, and Signal's, which takes root. Neither is said to be stopped."""
    node = Node(tmp_path, SECONDARY)
    for mark in ("stuck", "signal"):
        (node.state / mark).touch()
    said = update(node)
    for unit in (CHAT, MATRIX):
        assert f"`systemctl --user disable --now {unit}`" in said
    assert "was stopped" not in said
    assert "`ragon signal stop --name work`" in said
    assert MOVED_TO in said


@pytest.mark.parametrize("fault", ["admin-fails", "serve-stuck", "no-admin"])
def test_a_matrix_stop_that_failed_is_not_called_done_and_the_next_update_tries_again(
    tmp_path: Path, update: Callable[..., str], fault: str
) -> None:
    """The proxy socket is off after the first update, and the homeserver or its way in is not."""
    node = Node(tmp_path, SECONDARY)
    mark = node.mark(fault)
    if fault == "no-admin":
        node.admin.unlink()
    said = update(node)
    assert MATRIX not in node.on()
    for text in (said, node.kept()):
        assert "The Matrix bridge was stopped" not in text
    assert "Run `ragon-admin matrix stop`" in said

    mark.unlink()
    node.install_admin()
    said = update(node)
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text
    assert not (node.state / "container").exists()
    assert not (node.state / "served").exists()
    assert MOVED_TO not in update(node)


@pytest.mark.parametrize("left", ["container", "served", TLS])
def test_what_is_left_of_a_homeserver_is_stopped_when_its_proxy_socket_is_off_already(
    tmp_path: Path, update: Callable[..., str], left: str
) -> None:
    node = Node(tmp_path, SECONDARY)
    for gone in (node.state / "on" / MATRIX, node.state / "container", node.state / "served"):
        gone.unlink()
    (node.home / ".config/systemd/user" / TLS).write_text("[Unit]\n")
    still = node.state / "on" / TLS if left == TLS else node.state / left
    still.touch()
    said = update(node)
    assert not still.exists(), said
    for text in (said, node.kept()):
        assert MATRIX_STOPPED in text


def test_a_homeserver_that_docker_says_nothing_of_is_not_called_stopped(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    node.mark("docker-silent")
    said = update(node)
    for text in (said, node.kept()):
        assert "The Matrix bridge was stopped" not in text
    assert "Run `ragon-admin matrix stop`" in said


def test_a_secondary_that_never_had_matrix_is_asked_and_told_nothing_of_it(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    """`ragon-admin matrix stop` also takes down what else Tailscale offers on port 443."""
    node = Node(tmp_path, SECONDARY)
    for gone in (node.home / ".config/systemd/user" / MATRIX, node.state / "on" / MATRIX):
        gone.unlink()
    node.mark("docker-silent")
    said = update(node)
    assert "The Telegram bridge was stopped" in said
    assert "Matrix" not in said
    assert "matrix stop" not in node.asked_admin()


def test_two_updates_at_once_stop_the_bridges_once_and_say_it_once(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    node.mark("slow")
    said = update(node, at_once=2)
    assert node.on() == set(), said
    assert node.asked_admin().count("matrix stop") == 1
    for text in (said, node.kept()):
        assert text.count("The Telegram bridge was stopped") == 1
        assert text.count("The Matrix bridge was stopped") == 1


def test_a_telegram_bridge_with_its_token_in_the_homes_secrets_is_named(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    """`ragon chat start` finds the token there too."""
    node = Node(tmp_path, SECONDARY)
    (node.home / ".ragon/chat/telegram.json").unlink()
    secret = node.home / ".config/dreamference/secrets/telegram-bot-token"
    secret.parent.mkdir()
    secret.write_text("123456:fixture-fixture-fixture-fixture-fix")
    said = update(node)
    for text in (said, node.kept()):
        assert f"The Telegram bridge was stopped: {MOVED_TO}" in text


def test_the_chat_service_is_named_by_the_users_own_folder_whatever_codex_home_says(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    """The unit names no CODEX_HOME, and `ragon chat start` refuses to start it for another folder."""
    node = Node(tmp_path, SECONDARY)
    other = tmp_path / "other"
    other.mkdir()
    said = update(node, codex_home=other)
    for text in (said, node.kept()):
        assert f"The Telegram bridge was stopped: {MOVED_TO}" in text


def test_update_stops_a_socketless_route_in_the_configured_home(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    for gone in (
        node.home / ".config/systemd/user" / MATRIX,
        node.state / "on" / MATRIX,
        node.state / "container",
    ):
        gone.unlink()
    codex_home = node.home / "custom"
    chat = codex_home / "chat"
    chat.mkdir(parents=True)
    (chat / "matrix-admin.json").write_text('{"server_name": "box.test"}')
    assert MATRIX_STOPPED in update(node, codex_home=codex_home)
    assert not (node.state / "served").exists()
    assert MATRIX_STOPPED in node.kept()


def test_update_retries_when_the_real_matrix_admin_cannot_confirm_shutdown(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    (node.state / "served").unlink()
    state = str(node.state)
    node._program(
        tmp_path / "tools/docker",
        "#!/bin/sh\n"
        f"if [ \"$1\" = stop ]; then rm -f '{state}/container'; exit 0; fi\n"
        f"[ ! -e '{state}/container' ] || echo dreamference-matrix\n",
    )
    node._program(
        node.admin,
        "#!/bin/sh\n"
        f"if [ -e '{state}/fail-admin-once' ]; then "
        f"rm -f '{state}/fail-admin-once'; touch '{state}/admin-probe-error'; fi\n"
        f"exec '{sys.executable}' -c "
        "'from dreamference.chat.matrix_homeserver import MatrixHomeserver; "
        "raise SystemExit(MatrixHomeserver.stop())'\n",
    )
    node.mark("fail-admin-once")
    said = update(node)
    assert "Tailscale did not confirm" in said
    assert "The Matrix bridge was stopped" not in said + node.kept()
    assert not (node.state / "container").exists()
    assert MATRIX_STOPPED in update(node)
    assert node.kept().count(MATRIX_STOPPED) == 1


def test_update_does_not_call_a_silent_tailscale_route_gone(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    silent = node.mark("tailscale-silent")
    said = update(node)
    assert "The Matrix bridge was stopped" not in said + node.kept()
    assert "Run `ragon-admin matrix stop`" in said
    silent.unlink()
    assert MATRIX_STOPPED in update(node)


def test_update_does_not_move_bridges_if_the_migration_lock_fails(
    tmp_path: Path, update: Callable[..., str]
) -> None:
    node = Node(tmp_path, SECONDARY)
    node.moved.parent.parent.mkdir(parents=True)
    node.moved.parent.touch()
    said = update(node)
    assert "Could not lock secondary bridge migration" in said
    assert node.on() == {CHAT, MATRIX}
    assert "matrix stop" not in node.asked_admin()
    assert (node.state / "container").exists()
    assert (node.state / "served").exists()
