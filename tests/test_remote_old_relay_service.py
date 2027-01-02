"""A relay box set up before the product's rename (tracker #7184).

The box's own shell scripts run here, in a folder that stands in for the box: a small `systemctl`
keeps which services are active, and lets only one relay have the port. The old service is written
as the setup of October 2026 wrote it, under a made-up name: the code knows it by that text. The
product never moves such a relay: whoever runs the box does it by hand, and until that is finished
nothing of the box changes.
"""

import fcntl
import os
import re
import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.remote import remote_box
from dreamference.remote.remote_access import RemoteAccess
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_former_relay import RemoteFormerRelay
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.remote.remote_tunnel import RemoteTunnel
from dreamference.remote.remote_unfinished_box import RemoteUnfinishedBox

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
THIRD: Final[str] = "othername-relay"
# The lines the unit has got since October 2026.
LATER_LINES: Final[tuple[str, ...]] = (
    "SyslogIdentifier=",
    "EnvironmentFile=-/etc/dreamference/",
    "LogExtraFields=",
    "LogRateLimit",
)
MANIFEST: Final[str] = "haproxy=installed\nfirewall=ufw\n"
# What the move by hand leaves: its state, and the unit that puts an unfinished move back at a boot.
KEEP: Final[str] = "var/lib/ragon-relay-move"
GUARD_LINK: Final[str] = "etc/systemd/system/multi-user.target.wants/ragon-relay-move.service"
ASK: Final[str] = "Ask whoever runs the relay box"
ADMINISTRATOR: Final[str] = "ask the administrator of the relay box"
# Where the box's scripts write; each becomes a folder of the stand-in.
BOX_PATHS: Final[re.Pattern[str]] = re.compile(r"(?<![\w.-])/(?=(?:etc|opt|var/lib)/)")
SYSTEMCTL: Final[str] = """#!/bin/bash
# is-active, is-enabled, enable, disable, restart, start, stop, reload and daemon-reload over two folders of marks.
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
    is-enabled)
      if [ -e "$enabled/$name" ]; then word=enabled; else word=disabled; status=1; fi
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
REMOVERS: Final[tuple[str, ...]] = ("pkill", "apt-get", "dnf")
ACCOUNTS: Final[dict[str, str]] = {
    "id": '[ -e "$box/accounts/${!#}" ]',
    "useradd": 'touch "$box/accounts/${!#}"',
    "userdel": 'unlink "$box/accounts/${!#}"',
}


class RemoteBoxRefusedError(Exception):
    """Stands in for the product's own error, which comes with the repair."""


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
        for name in ("sleep", "haproxy", "sshd", "sha256sum", "ufw", "firewall-cmd", *REMOVERS):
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

    def add_relay(self, name: str, *, active: bool = True, enabled: bool = True) -> None:
        """One relay as a setup leaves it: the service, its folder and its account.

        Every name but today's gets the service as the setup of October 2026 wrote it.
        """
        folder = self.root / "opt" / name
        folder.mkdir()
        for file in ("netbird-relay", "relay.crt", "relay.key", "relay.env"):
            (folder / file).write_text(f"{name} {file}\n")
        (folder / "MANIFEST").write_text(MANIFEST)
        unit = RemoteBox.relay_unit(BOX)
        if name != NEW:
            word = name.removesuffix("-relay")
            lines = unit.replace(NEW, name).splitlines(keepends=True)
            lines[0] = (
                f"# Written by `{word}-admin remote setup` on the {word.title()} node "
                "(REMOTE_ACCESS §3).\n"
            )
            unit = "".join(line for line in lines if not line.startswith(LATER_LINES))
            unit = re.sub(r"(?m)^Description=\w+ ", f"Description={word.title()} ", unit)
        (self.root / "etc/systemd/system" / f"{name}.service").write_text(self.here(unit))
        (self.root / "accounts" / name).touch()
        if enabled:
            (self.root / "enabled" / name).touch()
        if active:
            (self.root / "active" / name).touch()

    def moved_by_hand(self) -> None:
        """What a confirmed move by hand leaves: today's service runs, the old one is kept."""
        self.add_relay(NEW)
        self.add_relay(OLD, active=False, enabled=False)
        self.leave_state("moved")

    def leave_state(self, word: str) -> None:
        (self.root / KEEP).mkdir()
        (self.root / KEEP / "state").write_text(f"{word}\n")

    def files(self, *folders: str) -> dict[str, str]:
        """Every file below the folders (the whole box without one), with its text or its target."""
        found = {}
        for folder in folders or ("etc", "opt", "var", "active", "enabled", "accounts"):
            top = self.root / folder
            for path in [top] if top.is_file() else sorted(top.rglob("*")):
                text = f"-> {path.readlink()}" if path.is_symlink() else ""
                if path.is_file() and not path.is_symlink():
                    text = path.read_text()
                found[str(path.relative_to(self.root))] = text
        return found

    def old_files(self) -> dict[str, str]:
        """What the way back of a move by hand needs."""
        kept = (f"etc/systemd/system/{OLD_UNIT}", f"opt/{OLD}", f"accounts/{OLD}", KEEP)
        return self.files(*kept)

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


def _deploy(tmp_path: Path) -> bool:
    certificate, key = tmp_path / "relay.crt", tmp_path / "relay.key"
    certificate.write_text("NEW CRT")
    key.write_text("NEW KEY")
    return RemoteBox.deploy(BOX, "amd64", "apt", "secret", certificate, key, "ssh-ed25519 A")


def _update(_tmp_path: Path) -> bool:
    return RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")


def _remove(_tmp_path: Path) -> bool:
    return RemoteBox.remove(BOX)


def _stopped_at_the_box(box: Box) -> None:
    box.add_relay(OLD, active=False)


def _running_and_disabled(box: Box) -> None:
    box.add_relay(OLD, enabled=False)


def _put_back(box: Box) -> None:
    box.add_relay(OLD)
    box.leave_state("back")


def _two(box: Box) -> None:
    box.add_relay(OLD, active=False, enabled=False)
    box.add_relay(THIRD)


def _state(word: str) -> Callable[[Box], None]:
    def leave(box: Box) -> None:
        box.add_relay(NEW)
        box.add_relay(OLD, active=False, enabled=False)
        box.leave_state(word)

    return leave


def _state_missing(box: Box) -> None:
    _state("")(box)
    (box.root / KEEP / "state").rename(box.root / KEEP / "unit")


def _guard(box: Box) -> None:
    box.moved_by_hand()
    (box.root / GUARD_LINK).parent.mkdir()
    (box.root / GUARD_LINK).symlink_to("/etc/systemd/system/ragon-relay-move.service")


NOT_FINISHED: Final[str] = "is not finished"
SITUATIONS: Final[dict[str, tuple[Callable[[Box], None], str]]] = {
    "former-runs": (lambda box: box.add_relay(OLD), OLD_UNIT),
    "former-starts-at-boot": (_stopped_at_the_box, OLD_UNIT),
    "former-runs-until-boot": (_running_and_disabled, OLD_UNIT),
    "move-was-undone": (_put_back, OLD_UNIT),
    "two-former": (_two, f"{OLD_UNIT} {THIRD}.service"),
    "move-to-new": (_state("want-new"), NOT_FINISHED),
    "move-to-old": (_state("want-old"), NOT_FINISHED),
    "state-unknown": (_state("moved twice"), NOT_FINISHED),
    "state-missing": (_state_missing, NOT_FINISHED),
    "guard-in-place": (_guard, NOT_FINISHED),
}


@pytest.mark.parametrize("change", [_deploy, _update, _remove])
@pytest.mark.parametrize("situation", SITUATIONS)
def test_a_box_that_was_not_moved_is_refused_and_unchanged(
    box: Box,
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
    situation: str,
    change: Callable[[Path], bool],
) -> None:
    arrange, named = SITUATIONS[situation]
    arrange(box)
    before = box.files()
    assert not change(tmp_path)
    assert box.files() == before
    assert named in caplog.text and ASK in caplog.text
    assert "remote setup" not in caplog.text, "a setup does not move it"


@pytest.mark.parametrize("change", [_deploy, _update, _remove])
def test_nothing_changes_while_a_move_is_at_work(
    box: Box, tmp_path: Path, caplog: pytest.LogCaptureFixture, change: Callable[[Path], bool]
) -> None:
    """The move by hand holds the lock on systemd's folder from its first change to its last."""
    box.add_relay(NEW)
    before = box.files()
    held = os.open(box.root / "etc/systemd/system", os.O_RDONLY)
    try:
        fcntl.flock(held, fcntl.LOCK_EX)
        assert not change(tmp_path)
        assert box.files() == before
        assert "at work" in caplog.text
    finally:
        os.close(held)
    assert change(tmp_path), "the same command works once the move has ended"


@pytest.mark.parametrize("change", [_deploy, _update])
def test_after_a_move_by_hand_the_old_files_stay(
    box: Box, tmp_path: Path, change: Callable[[Path], bool]
) -> None:
    box.moved_by_hand()
    before = box.old_files()
    assert change(tmp_path)
    assert box.names("active") == ["haproxy", NEW] and OLD not in box.names("enabled")
    assert (box.relay_file("relay.crt"), box.relay_file("relay.key")) == ("NEW CRT", "NEW KEY")
    assert box.old_files() == before


def test_a_removal_after_a_move_by_hand_leaves_the_old_files(box: Box) -> None:
    box.moved_by_hand()
    before = box.old_files()
    assert RemoteBox.remove(BOX)
    assert box.names("active") == [] and NEW not in box.names("opt")
    assert NEW_UNIT not in box.names("etc/systemd/system")
    assert box.old_files() == before


# -- the commands -----------------------------------------------------------------------------------


@pytest.fixture
def record() -> dict[str, Any]:
    """This node's record of the box."""
    kept = {"dns_name": BOX, "node_peer": True, "relay_name": "relay.example.org"}
    RemoteSettings.write(kept)
    RemoteSettings.write_private("admin-token", "tok")
    return kept


def _never(monkeypatch: pytest.MonkeyPatch, owner: type, *names: str) -> None:
    """These steps must not be reached."""
    for name in names:

        def reached(*_words: Any, _name: str = name, **_named: Any) -> None:
            pytest.fail(f"{owner.__name__}.{_name} ran on a box that was not moved")

        monkeypatch.setattr(owner, name, reached)


def test_a_setup_stops_before_it_changes_anything(
    box: Box, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    box.add_relay(OLD)
    facts = {"root": "yes", "arch": "amd64", "packages": "apt", "host_key": "ssh-ed25519 A"}
    monkeypatch.setattr(RemoteBox, "probe", classmethod(lambda cls, name, ssh_to=None: facts))
    assert not RemoteAccess._stage_box_facts({"dns_name": BOX, "ssh_to": None})
    said = capsys.readouterr().out
    assert OLD_UNIT in said and ASK in said


@pytest.mark.parametrize(
    "command",
    [
        RemoteRelayCertificate.renew,
        RemoteRelayCertificate.off,
        lambda record: RemoteRelayCertificate.switch(record, "relay.example.org"),
        lambda record: RemoteAccess._relay_issue(record, "relay.example.org", False) == 0,
    ],
    ids=["renew", "off", "switch", "issue"],
)
def test_a_certificate_command_stops_before_it_changes_anything(
    box: Box,
    record: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    caplog: pytest.LogCaptureFixture,
    command: Callable[[dict[str, Any]], bool],
) -> None:
    box.add_relay(OLD)
    before, kept = box.files(), RemoteSettings.path("remote.json").read_bytes()
    _never(monkeypatch, RemoteRelayCertificate, "obtain", "push", "ensure_addresses")
    _never(monkeypatch, RemoteCertificateAuthority, "issue")
    assert not command(record)
    assert box.files() == before
    assert RemoteSettings.path("remote.json").read_bytes() == kept
    assert OLD_UNIT in capsys.readouterr().out + caplog.text
    assert not [line for line in box.commands if "stage.tgz" in line], "nothing was sent"


def test_a_removal_keeps_the_boxs_record_while_the_old_relay_runs(
    box: Box,
    record: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    box.add_relay(OLD)
    before = box.files()
    _never(monkeypatch, RemoteHooks, "off_if_on")
    _never(monkeypatch, RemoteTunnel, "remove")
    _never(monkeypatch, RemoteControlPlane, "stop")
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    said = capsys.readouterr().out
    assert OLD_UNIT in said and ASK in said and "removed" not in said.replace("not removed", "")
    assert box.files() == before
    assert RemoteSettings.read() == record


# -- a former service that is off, the way back, late refusals and the sentences ---------------------


def _refusal(change: Callable[[], object], caplog: pytest.LogCaptureFixture) -> str:
    """What a change says that the box refuses."""
    try:
        done = change()
    except RemoteBoxRefusedError as error:
        return str(error)
    assert not done, "the box was changed"
    return caplog.messages[-1]



def _stopped_and_disabled(box: Box) -> None:
    box.add_relay(OLD, active=False, enabled=False)


def _put_back_and_off(box: Box) -> None:
    _stopped_and_disabled(box)
    box.leave_state("back")


@pytest.mark.xfail(strict=True, reason="bug #7184: a former service that is off passes for a moved one")
@pytest.mark.parametrize("change", [_deploy, _update, _remove])
@pytest.mark.parametrize("arrange", [_stopped_and_disabled, _put_back_and_off])
def test_a_former_service_that_is_off_counts_until_a_finished_move_says_so(
    box: Box,
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
    arrange: Callable[[Box], None],
    change: Callable[[Path], bool],
) -> None:
    arrange(box)
    before = box.files()
    assert OLD_UNIT in _refusal(lambda: change(tmp_path), caplog)
    assert box.files() == before


@pytest.mark.xfail(strict=True, reason="bug #7184: a removal takes away what the way back needs")
def test_a_removal_after_a_finished_move_is_refused_too(
    box: Box, caplog: pytest.LogCaptureFixture
) -> None:
    """The way back needs the new relay's service, folder and keys as well as the old ones."""
    box.moved_by_hand()
    before = box.files()
    assert "way back" in _refusal(lambda: RemoteBox.remove(BOX), caplog)
    assert box.files() == before


@pytest.mark.xfail(strict=True, reason="bug #7184: a removal takes away what the way back needs")
@pytest.mark.parametrize("purge", [False, True])
def test_the_remove_command_keeps_everything_after_a_finished_move(
    box: Box,
    record: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    purge: bool,
) -> None:
    box.moved_by_hand()
    before, kept = box.files(), _kept_here()
    _never(monkeypatch, RemoteHooks, "off_if_on")
    _never(monkeypatch, RemoteTunnel, "remove")
    _never(monkeypatch, RemoteControlPlane, "stop")
    assert RemoteAccess.remove(purge=purge, yes=True) == 1
    assert "way back" in capsys.readouterr().out
    assert box.files() == before and _kept_here() == kept


def _kept_here() -> dict[str, bytes]:
    """This node's own records, without the lock."""
    folder = RemoteSettings.path("remote.json").parent
    files = (path for path in folder.iterdir() if path.is_file())
    return {path.name: path.read_bytes() for path in files if path.suffix != ".lock"}


def _refuses_late(box: Box, monkeypatch: pytest.MonkeyPatch) -> None:
    """The first look finds nothing; the old service is there before the change itself looks."""
    box.add_relay(NEW)
    run = box.run

    def late(argv: list[str], data: bytes | None) -> subprocess.CompletedProcess[str]:
        looks = data is not None and data.endswith((b"\nlook\n", b"\nlook removal\n"))
        if argv[-1] == remote_box.AS_ROOT and not looks and OLD not in box.names("active"):
            box.add_relay(OLD)
        return run(argv, data)

    monkeypatch.setattr(box, "run", late)


@pytest.mark.xfail(strict=True, reason="bug #7184: a late refusal is handled as a failed clean-up")
@pytest.mark.parametrize("purge", [False, True])
def test_a_removal_that_is_refused_late_stops_and_clears_nothing(
    box: Box,
    record: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    purge: bool,
) -> None:
    _refuses_late(box, monkeypatch)
    RemoteUnfinishedBox.add("other.example.org", "other-box")
    kept = _kept_here()
    _never(monkeypatch, RemoteTunnel, "remove")
    _never(monkeypatch, RemoteControlPlane, "stop")
    assert RemoteAccess.remove(purge=purge, yes=True) == 1
    said = capsys.readouterr().out
    assert OLD_UNIT in said and "Not removed" not in said and "answers" not in said
    assert _kept_here() == kept
    assert box.relay_file("relay.key") == f"{NEW} relay.key\n"


@pytest.mark.xfail(strict=True, reason="bug #7184: a late refusal is handled as a failed clean-up")
@pytest.mark.parametrize("noted", [None, BOX, "other.example.org"])
@pytest.mark.parametrize("stage", ["_stage_box", "_setup_box_only"])
def test_a_setup_that_is_refused_late_leaves_the_note_as_it_was(
    box: Box,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    stage: str,
    noted: str | None,
) -> None:
    _refuses_late(box, monkeypatch)
    if noted:
        RemoteUnfinishedBox.add(noted, "first-login")
    kept = _kept_here() if noted else {}
    certificate = (tmp_path / "relay.crt", tmp_path / "relay.key")
    for path in certificate:
        path.write_text("NEW")
    for owner, name, answer in (
        (RemoteTunnel, "public_key", "ssh-ed25519 A"),
        (RemoteRelayCertificate, "box_files", certificate),
    ):
        monkeypatch.setattr(owner, name, lambda *_words, _answer=answer: _answer)
    _never(monkeypatch, RemoteTunnel, "write_known_host")
    facts = {"root": "yes", "arch": "amd64", "packages": "apt", "host_key": "ssh-ed25519 A"}
    run: dict[str, Any] = {"dns_name": BOX, "ssh_to": None, "facts": facts, "secret": "secret"}
    run |= {"existing": None, "relay": certificate, "overlay_name": "ragon.example.internal"}
    assert OLD_UNIT in _refusal(lambda: getattr(RemoteAccess, stage)(run) == 0, caplog)
    assert _kept_here() == kept


@pytest.fixture
def leaf(record: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A recorded relay whose next certificate is at hand without a network."""
    assert record["relay_name"]
    files = (tmp_path / "leaf.crt", tmp_path / "leaf.key")
    for path in files:
        path.write_text("LEAF")
    for owner, name, answer in (
        (RemoteAccess, "_judge_control_plane_secrets", None),
        (RemoteRelayCertificate, "ensure_addresses", True),
        (RemoteRelayCertificate, "obtain", True),
        (RemotePublicCertificate, "files", files),
        (RemotePublicCertificate, "fingerprint", "leaf"),
        (RemotePublicCertificate, "describe", {"issuer": "a CA", "days": 90}),
        (RemotePublicCertificate, "refresh_alert", None),
        (RemoteCertificateAuthority, "issue", files),
    ):
        monkeypatch.setattr(owner, name, lambda *_words, _answer=answer, **_named: _answer)


@pytest.mark.usefixtures("leaf")
@pytest.mark.xfail(strict=True, reason="bug #7184: a late refusal is handled as a failed clean-up")
@pytest.mark.parametrize(
    "command",
    [RemoteAccess.certificate_relay, RemoteAccess.certificate_relay_off, RemoteAccess.certificate_renew],
    ids=["issue", "off", "renew"],
)
def test_a_certificate_command_that_is_refused_late_is_no_failed_change(
    box: Box,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    caplog: pytest.LogCaptureFixture,
    command: Callable[[], int],
) -> None:
    _refuses_late(box, monkeypatch)
    kept = _kept_here()
    _never(monkeypatch, RemoteRelayCertificate, "_point_management")
    assert command() == 1
    said = capsys.readouterr().out
    assert f"❌ {_sentence(OLD_UNIT)}" in said.splitlines()
    assert "put back" not in said and "Could not" not in said and not caplog.messages
    assert _kept_here() == kept
    assert box.relay_file("relay.key") == f"{NEW} relay.key\n"


def _sentence(former: str) -> str:
    return (
        "The relay on the box was left as it is because it was set up under its former service, "
        f"{former}, and was not moved: {ADMINISTRATOR} to move it first."
    )


def _one_sentence(text: str) -> bool:
    """One line, one full stop, and the next step in it."""
    ends = re.findall(r"[.!?;](?=\s|$)", text)
    return ends == ["."] and text.endswith(".") and "\n" not in text and ADMINISTRATOR in text


@pytest.mark.xfail(strict=True, reason="bug #7184: a refusal is not one sentence with the next step")
@pytest.mark.parametrize("change", [_deploy, _update, _remove])
@pytest.mark.parametrize("situation", [*SITUATIONS, "at-work"])
def test_each_refusal_is_one_sentence_with_the_next_step(
    box: Box,
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
    situation: str,
    change: Callable[[Path], bool],
) -> None:
    arrange, named = SITUATIONS.get(situation, (lambda at: at.add_relay(NEW), "at work"))
    arrange(box)
    held = os.open(box.root / "etc/systemd/system", os.O_RDONLY)
    try:
        if situation == "at-work":
            fcntl.flock(held, fcntl.LOCK_EX)
        said = _refusal(lambda: change(tmp_path), caplog)
        first = RemoteBox.refusal(BOX)
    finally:
        os.close(held)
    assert named in said and _one_sentence(said), said
    assert first == said, "the look before the change says the same"


# -- the status -------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("arrange", "states"),
    [
        (lambda box: box.add_relay(OLD), ["inactive", "active"]),
        (_stopped_at_the_box, ["inactive", "inactive"]),
        (Box.moved_by_hand, ["active", "inactive"]),
        (lambda box: (box.moved_by_hand(), (box.root / "active" / OLD).touch()), ["active"] * 2),
    ],
    ids=["former", "former-stopped", "moved", "both"],
)
def test_the_state_of_each_relay_service_is_told(
    box: Box, arrange: Callable[[Box], object], states: list[str]
) -> None:
    arrange(box)
    told = RemoteBox.unit_states(BOX)
    assert told == {"haproxy": "active", "relay": states[0], OLD_UNIT: states[1]}


def test_the_state_of_two_former_services_is_told(box: Box) -> None:
    _two(box)
    told = RemoteBox.unit_states(BOX)
    assert told is not None and told["relay"] == "inactive"
    assert (told[OLD_UNIT], told[f"{THIRD}.service"]) == ("inactive", "active")


@pytest.mark.parametrize(
    ("arrange", "healthy_advised"),
    [
        (lambda box: box.add_relay(OLD), (True, True)),
        (_stopped_at_the_box, (False, False)),
        (Box.moved_by_hand, (True, False)),
        (lambda box: (box.moved_by_hand(), (box.root / "active" / OLD).touch()), (False, True)),
    ],
    ids=["former", "former-stopped", "moved", "both"],
)
def test_the_status_command_judges_the_relay_that_runs(
    box: Box,
    record: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    arrange: Callable[[Box], object],
    healthy_advised: tuple[bool, bool],
) -> None:
    healthy, advised = healthy_advised
    arrange(box)
    port = {"own": "verified", "other": "closed"}
    for owner, name, answer in (
        (RemoteBox, "check_public_port", port),
        (RemoteTunnel, "state", "active"),
        (RemoteControlPlane, "running", True),
        (RemoteControlPlane, "peers", []),
        (RemoteAccess, "_relay_certificate_lines", True),
        (RemoteAccess, "squatter_lines", []),
    ):
        monkeypatch.setattr(owner, name, lambda *_words, _answer=answer, **_named: _answer)
    assert RemoteAccess.status() == (0 if healthy else 1)
    said = capsys.readouterr().out
    line = next(line for line in said.splitlines() if line.startswith("Box units:"))
    assert OLD_UNIT in line and "haproxy active" in line
    assert (ASK in said) is advised and "remote setup" not in said
    console = AdminRunner._remote_status_configured(record)
    assert console["fields"]["items"][0]["unitsOk"] is healthy


def _other_program(unit: str, manifest: str) -> tuple[str, str]:
    return unit.replace("--enable-stun", "--enable-stun --log-level debug"), manifest


def _own_start(unit: str, manifest: str) -> tuple[str, str]:
    return unit.replace("[Service]\n", "[Service]\nExecStartPre=/bin/true\n"), manifest


def _other_first_line(unit: str, manifest: str) -> tuple[str, str]:
    return unit.replace("# Written by", "# Copied from"), manifest


def _own_manifest(unit: str, manifest: str) -> tuple[str, str]:
    return unit, f"{manifest}owner=somebody\n"


def _empty_manifest(unit: str, _manifest: str) -> tuple[str, str]:
    return unit, ""


@pytest.mark.parametrize(
    "change",
    [_other_program, _own_start, _other_first_line, _own_manifest, _empty_manifest],
)
def test_a_service_that_only_resembles_the_old_one_is_somebody_elses(
    box: Box, change: Callable[[str, str], tuple[str, str]]
) -> None:
    """The port and a file called MANIFEST are not enough: the setup's own texts are."""
    box.add_relay(NEW, active=False)
    box.add_relay(OLD, active=False)
    unit, manifest = (
        box.root / "etc/systemd/system" / OLD_UNIT,
        box.root / "opt" / OLD / "MANIFEST",
    )
    texts = change(unit.read_text(), manifest.read_text())
    assert texts != (unit.read_text(), manifest.read_text())
    unit.write_text(texts[0])
    manifest.write_text(texts[1])
    before = box.old_files()
    assert RemoteBox.unit_states(BOX) == {"haproxy": "active", "relay": "inactive"}
    assert RemoteBox.update_relay(BOX, "NEW CRT", "NEW KEY")
    assert box.old_files() == before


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


def test_the_rust_side_sends_the_box_the_same_words(box: Box) -> None:
    """The Rust node's own tests compare what it sends with these files."""
    RemoteBox.unit_states(BOX)
    assert box.commands == [(RUST_TEXTS / "unit-states.sh").read_text()]
    assert RemoteBox.update_relay_script(FOLDER) == (RUST_TEXTS / "update-relay.sh").read_text()
    assert RemoteFormerRelay.look_script() == (RUST_TEXTS / "look.sh").read_text()
