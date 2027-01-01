"""A relay box set up before the product's rename (tracker #7184).

The box's own shell scripts run here, in a folder that stands in for the box: a small `systemctl`
keeps which services are active, and lets only one relay have the port. The old service is written
as the setup of October 2026 wrote it, under a made-up name: the code finds it by what it runs.
"""

import re
import subprocess
from pathlib import Path
from typing import Final

import pytest

from dreamference.remote import remote_box
from dreamference.remote.remote_box import RemoteBox

BOX: Final[str] = "remote.example.org"
NEW: Final[str] = "ragon-relay"
OLD: Final[str] = "formername-relay"
# The folder and the files the Rust side's tests have the same texts in.
FOLDER: Final[str] = "/tmp/ragon-remote-stage-00112233445566778899aabbccddeeff"
RUST_TEXTS: Final[Path] = (
    Path(__file__).parents[1] / "ragon-rs" / "remote-node" / "tests" / "fixtures" / "box"
)
NEW_UNIT: Final[str] = f"{NEW}.service"
OLD_UNIT: Final[str] = f"{OLD}.service"
# Where the box's scripts write; each becomes a folder of the stand-in.
BOX_PATHS: Final[re.Pattern[str]] = re.compile(r"(?<![\w.-])/(?=(?:etc|opt|var/lib)/)")
SYSTEMCTL: Final[str] = """#!/bin/bash
# is-active, enable, disable, restart, start, stop, reload and daemon-reload over two folders of marks.
set -u
box=$(dirname "$(dirname "$0")")
active=$box/active enabled=$box/enabled units=$box/etc/systemd/system
verb=$1; shift
now=0 quiet=0 names=()
for word in "$@"; do
  case $word in --now) now=1;; --quiet) quiet=1;; *) names+=("${word%.service}");; esac
done
begin() {
  rm -f "${active:?}/${1:?}"
  [ "$1" = haproxy ] || [ -f "$units/$1.service" ] || { echo "Unit $1.service not found." >&2; return 5; }
  # One relay at a time has port 33080; a second one starts, fails to bind and is started again.
  case $1 in *-relay) for other in "$active"/*-relay; do [ -e "$other" ] && return 0; done;; esac
  [ -e "$box/broken-$1" ] || touch "$active/$1"
}
status=0
for name in "${names[@]}"; do
  case $verb in
    is-active)
      if [ -e "$active/$name" ]; then word=active; else word=inactive; status=3; fi
      [ "$quiet" = 1 ] || echo "$word";;
    enable) touch "$enabled/$name"; [ "$now" = 0 ] || begin "$name" || status=$?;;
    disable)
      rm -f "${enabled:?}/${name:?}"
      [ "$now" = 0 ] || rm -f "${active:?}/${name:?}";;
    restart|start) begin "$name" || status=$?;;
    stop) rm -f "${active:?}/${name:?}";;
  esac
done
exit $status
"""
# `install` without the owner: the test is not root.
INSTALL: Final[str] = """#!/bin/bash
words=()
while [ $# -gt 0 ]; do
  if [ "$1" = -o ]; then shift 2; else words+=("$1"); shift; fi
done
exec /usr/bin/install "${words[@]}"
"""
ACCOUNTS: Final[dict[str, str]] = {
    "id": '[ -e "$box/accounts/${!#}" ]',
    "useradd": 'touch "$box/accounts/${!#}"',
    "userdel": 'unlink "$box/accounts/${!#}"',
}


class Box:
    """The stand-in box, reached through `RemoteBox._run`."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.commands: list[str] = []
        for folder in ("bin", "active", "enabled", "accounts", "etc/systemd/system", "opt"):
            (root / folder).mkdir(parents=True)
        for folder in ("etc/haproxy", "etc/ssh/sshd_config.d", "var/lib"):
            (root / folder).mkdir(parents=True)
        self.program("systemctl", SYSTEMCTL)
        self.program("install", INSTALL)
        for name, body in ACCOUNTS.items():
            self.program(name, f'#!/bin/bash\nbox=$(dirname "$(dirname "$0")")\n{body}\n')
        for name in ("sleep", "haproxy", "sshd", "sha256sum", "ufw", "firewall-cmd"):
            self.program(name, "#!/bin/bash\nexit 0\n")

    def program(self, name: str, text: str) -> None:
        path = self.root / "bin" / name
        path.write_text(text)
        path.chmod(0o755)

    def here(self, text: str) -> str:
        return BOX_PATHS.sub(f"{self.root}/", text)

    def run(self, argv: list[str], data: bytes | None) -> subprocess.CompletedProcess[str]:
        command = argv[-1]
        self.commands.append(command)
        if command == remote_box.AS_ROOT:
            assert data is not None
            command, data = "exec bash -s", self.here(data.decode()).encode()
        done = subprocess.run(
            ["/bin/bash", "-c", self.here(command)],
            input=data,
            capture_output=True,
            timeout=60,
            check=False,
            env={"PATH": f"{self.root}/bin:/usr/bin:/bin", "HOME": str(self.root)},
        )
        return subprocess.CompletedProcess(
            argv, done.returncode, done.stdout.decode(), done.stderr.decode()
        )

    def add_relay(self, name: str, *, active: bool = True) -> None:
        """One relay as a setup leaves it: the service, its folder and its account."""
        folder = self.root / "opt" / name
        folder.mkdir()
        for file in ("netbird-relay", "relay.crt", "relay.key", "relay.env"):
            (folder / file).write_text(f"{name} {file}\n")
        (folder / "MANIFEST").write_text("haproxy=installed\nfirewall=ufw\n")
        unit = self.here(RemoteBox.relay_unit(BOX)).replace(NEW, name)
        (self.root / "etc/systemd/system" / f"{name}.service").write_text(unit)
        (self.root / "accounts" / name).touch()
        (self.root / "enabled" / name).touch()
        if active:
            (self.root / "active" / name).touch()

    def names(self, folder: str) -> list[str]:
        return sorted(path.name for path in (self.root / folder).iterdir())

    def relay_file(self, name: str) -> str:
        return (self.root / "opt" / NEW / name).read_text()


@pytest.fixture
def box(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Box:
    stand_in = Box(tmp_path / "box")
    (stand_in.root / "active/haproxy").touch()
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: stand_in.run(argv, input_bytes)
        ),
    )
    monkeypatch.setattr(RemoteBox, "relay_binary", classmethod(lambda cls, arch: b"new relay\n"))
    return stand_in


def _assert_moved(box: Box) -> None:
    assert box.names("active") == ["haproxy", NEW]
    assert NEW in box.names("enabled"), "the relay starts again with the box"
    assert OLD not in box.names("enabled")
    assert NEW_UNIT in box.names("etc/systemd/system")
    assert OLD_UNIT not in box.names("etc/systemd/system")
    assert box.names("opt") == [NEW], "no second copy of the relay's key stays"
    assert NEW in box.names("accounts") and OLD not in box.names("accounts")
    assert RemoteBox.unit_states(BOX) == {"haproxy": "active", "relay": "active"}


@pytest.mark.xfail(strict=True, reason="bug #7184: the old relay service is not seen or moved")
@pytest.mark.parametrize(("active", "word"), [(True, "active"), (False, "inactive")])
def test_the_status_names_the_old_service_and_what_it_does(
    box: Box, active: bool, word: str
) -> None:
    box.add_relay(OLD, active=active)
    states = RemoteBox.unit_states(BOX)
    assert states is not None and states["haproxy"] == "active"
    assert states["relay"].startswith(f"{word} ") and OLD_UNIT in states["relay"]


@pytest.mark.xfail(strict=True, reason="bug #7184: the old relay service is not seen or moved")
def test_the_relay_update_moves_the_old_service(box: Box) -> None:
    box.add_relay(OLD)
    assert RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")
    _assert_moved(box)
    assert (box.relay_file("relay.crt"), box.relay_file("relay.key")) == ("NEW CRT", "NEW KEY")
    assert box.relay_file("relay.env") == f"{OLD} relay.env\n", "the relay's secret goes along"
    assert box.relay_file("netbird-relay") == f"{OLD} netbird-relay\n"
    assert box.relay_file("MANIFEST") == "haproxy=installed\nfirewall=ufw\n", "`remove` reads it"


@pytest.mark.xfail(strict=True, reason="bug #7184: the old relay service is not seen or moved")
def test_a_move_that_fails_leaves_the_old_relay_running(box: Box) -> None:
    box.add_relay(OLD)
    (box.root / f"broken-{NEW}").touch()
    assert not RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")
    assert OLD in box.names("active") and OLD in box.names("enabled")
    assert NEW not in box.names("enabled")
    assert (box.root / "opt" / OLD / "relay.key").read_text() == f"{OLD} relay.key\n"
    (box.root / f"broken-{NEW}").unlink()
    assert RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY"), "the next renewal moves it"
    _assert_moved(box)


@pytest.mark.xfail(strict=True, reason="bug #7184: the old relay service is not seen or moved")
def test_a_setup_on_the_old_box_moves_it_too(box: Box, tmp_path: Path) -> None:
    box.add_relay(OLD)
    certificate, key = tmp_path / "relay.crt", tmp_path / "relay.key"
    certificate.write_text("NEW CRT")
    key.write_text("NEW KEY")
    assert RemoteBox.deploy(BOX, "amd64", "apt", "secret", certificate, key, "ssh-ed25519 A")
    _assert_moved(box)
    assert box.relay_file("netbird-relay") == "new relay\n"
    assert "haproxy=installed" in box.relay_file("MANIFEST").splitlines()


def test_a_box_with_the_relays_own_service_is_as_before(box: Box) -> None:
    box.add_relay(NEW)
    assert RemoteBox.unit_states(BOX) == {"haproxy": "active", "relay": "active"}
    assert RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")
    assert box.names("active") == ["haproxy", NEW]
    assert box.relay_file("relay.crt") == "NEW CRT"


def test_a_relay_of_the_boxs_owner_is_left_alone(box: Box) -> None:
    """The same program without this setup's record beside it is somebody else's."""
    box.add_relay(NEW, active=False)
    box.add_relay(OLD, active=False)
    (box.root / "opt" / OLD / "MANIFEST").unlink()
    assert RemoteBox.unit_states(BOX) == {"haproxy": "active", "relay": "inactive"}
    assert RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")
    assert OLD_UNIT in box.names("etc/systemd/system") and OLD in box.names("accounts")
    assert (box.root / "opt" / OLD / "relay.key").is_file()


@pytest.mark.xfail(strict=True, reason="bug #7184: the old relay service is not seen or moved")
def test_the_rust_side_sends_the_box_the_same_words(box: Box) -> None:
    """The Rust node's own tests compare what it sends with these files."""
    RemoteBox.unit_states(BOX)
    assert box.commands == [(RUST_TEXTS / "unit-states.sh").read_text()]
    assert RemoteBox.update_relay_script(FOLDER) == (RUST_TEXTS / "update-relay.sh").read_text()
