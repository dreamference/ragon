"""Stop legacy user bridge units on a secondary without deleting their state."""

import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.chat.matrix_homeserver import (
    PROXY_SERVICE_UNIT,
    PROXY_SOCKET_UNIT,
    TLS_SERVICE_UNIT,
    MatrixHomeserver,
)
from dreamference.node.node_settings import ROLE_SECONDARY, NodeSettings

BRIDGE_MIGRATION_COMMAND: Final = "migrate-secondary-bridges"
SIGNAL_UNIT_PREFIX: Final = "SIGNAL-UNIT "
SIGNAL_UNIT: Final = re.compile(r"ragon-signal(?:@([a-z][a-z0-9-]{0,11}))?\.service")
_CHAT_UNIT: Final = "ragon-chat.service"


def _systemctl(*args: str) -> subprocess.CompletedProcess[str]:
    command = ["systemctl", *args]
    try:
        return subprocess.run(command, capture_output=True, text=True, timeout=30, check=False)
    except (OSError, subprocess.SubprocessError):
        return subprocess.CompletedProcess(command, 1, "", "")


def _signal_units() -> list[str]:
    """Find running and enabled Signal services, including named instances."""
    patterns = ("ragon-signal.service", "ragon-signal@*.service")
    running = _systemctl("list-units", "--plain", "--no-legend", "--full", *patterns)
    enabled = _systemctl(
        "list-unit-files", "--state=enabled,enabled-runtime", "--no-legend", *patterns
    )
    units = (
        line.split()[0]
        for line in (running.stdout + "\n" + enabled.stdout).splitlines()
        if line.strip()
    )
    return sorted({unit for unit in units if SIGNAL_UNIT.fullmatch(unit)})


def _on(unit: str) -> bool:
    enabled = _systemctl("--user", "is-enabled", unit)
    return enabled.stdout.strip().startswith("enabled") or (
        _systemctl("--user", "is-active", unit).returncode == 0
    )


def _disable(unit: str) -> bool:
    if _systemctl("--user", "disable", "--now", unit).returncode == 0:
        return True
    sys.stderr.write(f"⚠️  Could not stop {unit}. Run `systemctl --user disable --now {unit}`.\n")
    return False


def _stop_user_bridges(home: Path) -> list[tuple[str, str]]:
    moved = []
    if _on(_CHAT_UNIT) and _disable(_CHAT_UNIT):
        chat = home / ".ragon/chat"
        for name in ("Telegram", "Discord"):
            if (chat / f"{name.lower()}.json").is_file():
                moved.append(
                    (
                        name,
                        f"run `ragon chat {name.lower()} setup` with the same bot token, "
                        "then `ragon chat start`. Your pairings are kept; threads start fresh.",
                    )
                )
        if not moved:
            moved.append(
                ("chat", "set up its messenger with `ragon chat`, then run `ragon chat start`.")
            )

    matrix_units = [
        unit for unit in (PROXY_SOCKET_UNIT, TLS_SERVICE_UNIT, PROXY_SERVICE_UNIT) if _on(unit)
    ]
    try:
        if matrix_units or MatrixHomeserver.container_running():
            disabled = [_disable(unit) for unit in matrix_units]
            if MatrixHomeserver.stop() == 0 and all(disabled):
                moved.append(
                    (
                        "Matrix",
                        "run `ragon-admin matrix start`, then `ragon-admin matrix add-user` "
                        "for each user. The old rooms stay on this node.",
                    )
                )
    except (OSError, subprocess.SubprocessError):
        sys.stderr.write("⚠️  Could not stop Matrix. Run `ragon-admin matrix stop`.\n")
    return moved


def _record_notices(path: Path, lines: list[str]) -> None:
    try:
        previous = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        fresh = [line for line in lines if line not in previous]
        if fresh:
            with path.open("a", encoding="utf-8") as stream:
                stream.writelines(f"{line}\n" for line in fresh)
    except (OSError, UnicodeError) as error:
        sys.stderr.write(f"⚠️  Could not write bridges-moved.txt: {error}\n")
    for line in lines:
        sys.stdout.write(f"👉 {line}\n")


def _migrate(home: Path, notices: Path, *, for_provision: bool) -> None:
    moved = _stop_user_bridges(home)
    signals = _signal_units()
    if for_provision:
        for unit in signals:
            sys.stdout.write(f"{SIGNAL_UNIT_PREFIX}{unit}\n")
    if not moved and (for_provision or not signals):
        return
    primary = NodeSettings.primary_name()
    where = f"phone bridges now run only on the primary node, {primary}. On {primary},"
    lines = [f"The {name} bridge was stopped: {where} {steps}" for name, steps in moved]
    if not for_provision:
        for unit in signals:
            match = SIGNAL_UNIT.fullmatch(unit)
            instance = match.group(1) if match else None
            option = f" --name {instance}" if instance else ""
            lines.append(
                f"The Signal bridge ({unit}) is still on: {where} run `ragon signal setup{option}`. "
                f"Here, run `ragon signal stop{option}` (asks for your password) or provision from the primary."
            )
    _record_notices(notices, lines)


def migrate_secondary_bridges(*, for_provision: bool = False) -> None:
    """Stop misplaced user bridges and report any Signal units that still need root."""
    if not sys.platform.startswith("linux") or NodeSettings.role() != ROLE_SECONDARY:
        return
    import fcntl

    home = Path.home()
    notices = home / ".local/share/dreamference/bridges-moved.txt"
    # The update hook locks the same directory while it moves and records bridges.
    try:
        notices.parent.mkdir(parents=True, exist_ok=True)
        folder = os.open(notices.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(folder, fcntl.LOCK_EX)
        except OSError:
            os.close(folder)
            raise
    except OSError:
        _migrate(home, notices, for_provision=for_provision)
        return
    try:
        _migrate(home, notices, for_provision=for_provision)
    finally:
        os.close(folder)
