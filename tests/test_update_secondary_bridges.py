"""`ragon update` on a secondary stops the phone bridges that an older version left on (tracker #6967).

Spec: specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md, section 6. The built `ragon` of
RAGON_LINUX_UPDATE_BIN runs its real update against a loopback release that is not newer. Stand-ins:
the service manager, which keeps which units are on, and `ragon-admin`, which writes down its words.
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
  *disable*) [ ! -e "$state/stuck" ] || exit 1; rm -f "$state/on/$unit" ;;
esac
"""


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
        self._program(
            self.home / ".local/bin/ragon-admin",
            f"#!/bin/sh\necho \"$*\" >>'{self.state}/admin'\n",
        )

    @staticmethod
    def _program(path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)

    def on(self) -> set[str]:
        return {unit.name for unit in (self.state / "on").iterdir()}

    def asked_admin(self) -> list[str]:
        return (self.state / "admin").read_text().splitlines()


@pytest.fixture
def launcher() -> Path:
    built = os.environ.get(LAUNCHER_ENV)
    if not built:
        pytest.skip(f"set {LAUNCHER_ENV} to a ragon built with RAGON_VERSION")
    return Path(built)


@pytest.fixture
def update(launcher: Path, monkeypatch: pytest.MonkeyPatch) -> Callable[[Node], str]:
    """Runs `ragon update` on the node; what it said."""

    def run(node: Node) -> str:
        if not node.ragon.exists():
            shutil.copy2(launcher, node.ragon)
        with monkeypatch.context() as environment, _release_proxy(environment):
            environment.setenv("HOME", str(node.home))
            environment.setenv("PATH", node.path)
            environment.delenv("CODEX_HOME", raising=False)
            done = subprocess.run(
                [node.ragon, "update"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=90,
                check=False,
            )
        # Not an assertion: an update that does not work is not the fault looked for here.
        if done.returncode:
            raise RuntimeError(done.stdout + done.stderr)
        return done.stdout + done.stderr

    return run


@pytest.mark.parametrize("role", [None, {"name": "Box"}, {"name": "Box", "auth": "primary"}])
def test_an_update_leaves_the_bridges_of_a_primary_and_of_a_single_node_on(
    tmp_path: Path, update: Callable[[Node], str], role: dict[str, str] | None
) -> None:
    node = Node(tmp_path, role)
    said = update(node)
    assert node.on() == {CHAT, MATRIX}, said
    assert "matrix stop" not in node.asked_admin()
    assert not node.moved.exists()


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6967: the role is not looked at"
)
def test_an_update_of_a_secondary_stops_its_bridges_and_says_where_they_run_now(
    tmp_path: Path, update: Callable[[Node], str]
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


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6967: the role is not looked at"
)
def test_an_update_of_a_secondary_names_the_command_for_what_it_cannot_stop(
    tmp_path: Path, update: Callable[[Node], str]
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
