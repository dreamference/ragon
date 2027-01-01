"""Stop legacy user bridge units on a secondary without deleting their state."""

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.chat.matrix_homeserver import (
    MATRIX_CONTAINER,
    PROXY_SERVICE_UNIT,
    PROXY_SOCKET_UNIT,
    PROXY_URL,
    TLS_SERVICE_UNIT,
    MatrixHomeserver,
)
from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar
from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings

BRIDGE_MIGRATION_COMMAND: Final = "migrate-secondary-bridges"
SIGNAL_UNIT_PREFIX: Final = "SIGNAL-UNIT "
SIGNAL_UNIT: Final = re.compile(r"ragon-signal(?:@([a-z][a-z0-9-]{0,11}))?\.service")
SIGNAL_STOPPED_OPTION: Final = "--signal-stopped"
_CHAT_UNIT: Final = "ragon-chat.service"
_CHAT_UNFINISHED: Final = "chat-stop-unfinished"
# Under the home; `ragon update` keeps the same file (ragon-rs/src/update_bridges.rs).
MATRIX_UNFINISHED: Final = ".local/share/dreamference/matrix-stop-unfinished"
_MATRIX_UNSURE: Final = (
    "⚠️  Docker or Tailscale does not say whether the Matrix homeserver is off here. "
    "Run `ragon-admin matrix stop`, then look at `docker ps` and `tailscale serve status`.\n"
)


def _systemctl(*args: str) -> subprocess.CompletedProcess[str]:
    command = ["systemctl", *args]
    try:
        return subprocess.run(command, capture_output=True, text=True, timeout=30, check=False)
    except (OSError, subprocess.SubprocessError):
        return subprocess.CompletedProcess(command, 1, "", "")


def _signal_units() -> tuple[list[str], bool]:
    """Find running and enabled Signal services, with named instances, and whether that is all.

    A service that was stopped and ended with an error is listed as failed: it is not on. The
    enabled ones are those that the boot target wants, as their unit file says: `list-unit-files`
    names only the template of an instance, and fails where it finds none.

    Returns:
        tuple[list[str], bool]: The units; False when systemd did not answer, so more may be on.
    """
    patterns = ("ragon-signal.service", "ragon-signal@*.service")
    states = "--state=active,activating,reloading,deactivating"
    running = _systemctl("list-units", states, "--plain", "--no-legend", "--full", *patterns)
    enabled = _systemctl("show", "--property=Wants", "--value", "multi-user.target")
    units = [line.split()[0] for line in running.stdout.splitlines() if line.strip()]
    units += enabled.stdout.split()
    complete = running.returncode == 0 and enabled.returncode == 0
    return sorted({unit for unit in units if SIGNAL_UNIT.fullmatch(unit)}), complete


def _unit_file(home: Path, unit: str) -> Path:
    return home / ".config/systemd/user" / unit


def _on(home: Path, unit: str) -> bool:
    """Whether a user unit is on; one set up here that the service manager is silent on counts."""
    if _systemctl("--user", "is-enabled", unit).stdout.strip().startswith("enabled"):
        return True
    active = _systemctl("--user", "is-active", unit)
    off = active.stdout.strip() in {"inactive", "failed", "unknown"}
    return active.returncode == 0 or (not off and _unit_file(home, unit).exists())


def _disable(unit: str) -> bool:
    if _systemctl("--user", "disable", "--now", unit).returncode == 0:
        return True
    sys.stderr.write(f"⚠️  Could not stop {unit}. Run `systemctl --user disable --now {unit}`.\n")
    return False


def _messengers(home: Path) -> list[str]:
    """The messengers with a token where `ragon chat start` looks for it."""
    chat = home / ".ragon/chat"
    found = []
    if TelegramBridgeSidecar.has_configured_token(chat, (home,), allow_legacy_json=True):
        found.append("Telegram")
    try:
        discord = json.loads((chat / "discord.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        discord = None
    if isinstance(discord, dict) and discord.get("token"):
        found.append("Discord")
    return found


def _answer(*command: str) -> str | None:
    """What a program says; None where it fails, is missing or takes too long."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=30, check=False)
    except (OSError, subprocess.SubprocessError):
        return None
    return done.stdout if done.returncode == 0 else None


def _homeserver_is_on(home: Path, *, known: bool) -> bool | None:
    """Whether the homeserver runs or Tailscale offers it, whatever its units say.

    None where Docker or Tailscale does not answer and the other one names nothing: then it may be
    on. Ragon's own files say that it was set up here, and so does `known`: it was seen on before.
    Without either no silence counts, and an offer on that port is not Ragon's.
    """
    set_up = (
        known
        or _unit_file(home, PROXY_SOCKET_UNIT).exists()
        or (Path(MatrixHomeserver.chat_dir()) / "matrix-admin.json").exists()
    )

    runs: bool | None = False
    if shutil.which("docker"):
        said = _answer(
            "docker", "ps", "--format", "{{.Names}}", "--filter", f"name=^{MATRIX_CONTAINER}$"
        )
        runs = None if said is None else MATRIX_CONTAINER in said.splitlines()
    if not set_up:
        return runs is True
    offered: bool | None = False
    if shutil.which("tailscale"):
        served = _answer("tailscale", "serve", "status", "--json")
        try:
            offered = (
                None
                if served is None
                else any(
                    PROXY_URL.removeprefix("http://") in str(handler.get("Proxy", ""))
                    for _, handlers in MatrixHomeserver.tailscale_web_handlers(served)
                    for handler in handlers.values()
                )
            )
        except ValueError:
            offered = None
    if runs or offered:
        return True
    return None if None in (runs, offered) else False


def _stop_matrix(home: Path) -> bool | None:
    """Stops what is on of the Matrix bridge: None when nothing was, else whether all is off.

    Until that is known, a file makes the next start, provisioning or update go on with it.
    """
    unfinished = home / MATRIX_UNFINISHED
    matrix_units = (PROXY_SOCKET_UNIT, TLS_SERVICE_UNIT, PROXY_SERVICE_UNIT)
    units = [unit for unit in matrix_units if _on(home, unit)]
    on = _homeserver_is_on(home, known=bool(units) or unfinished.exists())
    if not units and not on and not unfinished.exists():
        if on is None:
            sys.stderr.write(_MATRIX_UNSURE)
            return False
        return None
    if not _keep_pending(unfinished):
        return False
    disabled = [_disable(unit) for unit in units]
    try:
        stopped = MatrixHomeserver.stop() == 0
    except (OSError, subprocess.SubprocessError):
        stopped = False
    if not stopped:
        sys.stderr.write(
            "⚠️  Could not stop the Matrix homeserver. Run `ragon-admin matrix stop`.\n"
        )
    left = _homeserver_is_on(home, known=True)
    if left is None:
        sys.stderr.write(_MATRIX_UNSURE)
    elif left:
        sys.stderr.write(
            "⚠️  The Matrix homeserver may still run here. Run `ragon-admin matrix stop`.\n"
        )
    return stopped and left is False and all(disabled)


def _keep_pending(path: Path) -> bool:
    """Record the migration before disabling a bridge."""
    try:
        path.touch()
    except OSError as error:
        sys.stderr.write(f"⚠️  Could not write {path.name}: {error}\n")
        return False
    return True


def _stop_user_bridges(home: Path, notices: Path) -> tuple[list[tuple[str, str]], list[Path], bool]:
    """Stop user bridges and return notices with their pending markers."""
    moved = []
    pending = []
    chat_marker = notices.with_name(_CHAT_UNFINISHED)
    chat_on = _on(home, _CHAT_UNIT)
    chat_pending = chat_marker.exists() or chat_on
    chat_stopped = chat_pending and _keep_pending(chat_marker)
    if chat_stopped and chat_on:
        chat_stopped = _disable(_CHAT_UNIT)
    if chat_stopped:
        pending.append(chat_marker)
        moved = [
            (
                name,
                f"run `ragon chat {name.lower()} setup` with the same bot token, "
                "then `ragon chat start`. Your pairings are kept; threads start fresh.",
            )
            for name in _messengers(home)
        ] or [("chat", "set up its messenger with `ragon chat`, then run `ragon chat start`.")]

    matrix_stopped = _stop_matrix(home)
    if matrix_stopped:
        pending.append(home / MATRIX_UNFINISHED)
        moved.append(
            (
                "Matrix",
                "run `ragon-admin matrix start`, then `ragon-admin matrix add-user` "
                "for each user. The old rooms stay on this node.",
            )
        )
    return moved, pending, (chat_stopped or not chat_pending) and matrix_stopped is not False


def _record_notices(path: Path, lines: list[str]) -> bool:
    """Says the lines and keeps them in the file; whether they are kept."""
    kept = True
    try:
        previous = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        fresh = [line for line in lines if line not in previous]
        if fresh:
            with path.open("a", encoding="utf-8") as stream:
                stream.writelines(f"{line}\n" for line in fresh)
    except (OSError, UnicodeError) as error:
        kept = False
        sys.stderr.write(f"⚠️  Could not write bridges-moved.txt: {error}\n")
    for line in lines:
        sys.stdout.write(f"👉 {line}\n")
    return kept


def _where() -> str:
    primary = NodeSettings.primary_name()
    return f"phone bridges now run only on the primary node, {primary}. On {primary},"


def _name_option(unit: str) -> str:
    match = SIGNAL_UNIT.fullmatch(unit)
    instance = match.group(1) if match else None
    return f" --name {instance}" if instance else ""


def _forget_signal_is_on(path: Path, options: list[str]) -> bool:
    """Drops the kept lines that ask to stop a Signal service which is off now; whether it could."""
    asks = [f"`ragon signal stop{option}`" for option in options]
    try:
        kept = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        valid = [
            line
            for line in kept
            if not (line.startswith("The Signal bridge") and any(ask in line for ask in asks))
        ]
        if valid != kept:
            staging = path.with_name(f"{path.name}.tmp-{os.getpid()}")
            staging.write_text("".join(f"{line}\n" for line in valid), encoding="utf-8")
            staging.replace(path)
    except (OSError, UnicodeError) as error:
        sys.stderr.write(f"⚠️  Could not write bridges-moved.txt: {error}\n")
        return False
    return True


def _say_signal_stopped(notices: Path, units: list[str]) -> bool:
    """Says and keeps where Signal runs now, for each of `units`; whether all are off and it is kept."""
    left, complete = _signal_units()
    if not complete:
        sys.stderr.write("⚠️  Could not ask systemd whether Signal is off here.\n")
        return False
    options = [_name_option(unit) for unit in units if unit not in left]
    kept = True
    if options:
        kept = _forget_signal_is_on(notices, options)
        where = _where()
        recorded = _record_notices(
            notices,
            [
                f"The Signal bridge was stopped: {where} run `ragon signal setup{option}` and scan "
                'the new code, then remove the old "ragon" device in Signal under Settings, '
                "Linked devices."
                for option in options
            ],
        )
        kept = kept and recorded
    return kept and len(options) == len(units)


def _migrate(home: Path, notices: Path, *, for_provision: bool) -> bool:
    moved, pending, all_off = _stop_user_bridges(home, notices)
    signals, complete = _signal_units()
    if not complete:
        sys.stderr.write("⚠️  Could not ask systemd whether Signal is on here.\n")
        all_off = False
    if for_provision:
        for unit in signals:
            sys.stdout.write(f"{SIGNAL_UNIT_PREFIX}{unit}\n")
    if not moved and (for_provision or not signals):
        return all_off
    where = _where()
    lines = [f"The {name} bridge was stopped: {where} {steps}" for name, steps in moved]
    if not for_provision:
        for unit in signals:
            option = _name_option(unit)
            lines.append(
                f"The Signal bridge ({unit}) is still on: {where} run `ragon signal setup{option}`. "
                f"Here, run `ragon signal stop{option}` (asks for your password) or provision from the primary."
            )
    if not _record_notices(notices, lines):
        return False
    for marker in pending:
        try:
            marker.unlink(missing_ok=True)
        except OSError as error:
            sys.stderr.write(f"⚠️  Could not clear {marker.name}: {error}\n")
            all_off = False
    return all_off


def migrate_secondary_bridges(
    *, for_provision: bool = False, signal_stopped: list[str] | None = None
) -> bool:
    """Stop misplaced user bridges and report any Signal units that still need root.

    Args:
        for_provision: Name the Signal units for the provisioner, which has root, to stop.
        signal_stopped: The units it stopped: only say and keep where those run now.

    Returns:
        bool: False when a bridge that had to stop may still be on, or its notice was not kept.
    """
    if not sys.platform.startswith("linux") or NodeSettings.role() != ROLE_SECONDARY:
        return True
    import fcntl

    home = Path.home()
    notices = home / ".local/share/dreamference/bridges-moved.txt"

    def work() -> bool:
        if signal_stopped:
            return _say_signal_stopped(notices, signal_stopped)
        return _migrate(home, notices, for_provision=for_provision)

    # The update hook locks the same directory while it moves and records bridges.
    try:
        notices.parent.mkdir(parents=True, exist_ok=True)
        folder = os.open(notices.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(folder, fcntl.LOCK_EX)
        except OSError:
            os.close(folder)
            raise
    except OSError as error:
        sys.stderr.write(f"⚠️  Could not lock secondary bridge migration: {error}\n")
        return False
    try:
        return work()
    finally:
        os.close(folder)
