"""NetworkManager's retry limit and its stuck reconnects, which strand a node on Wi-Fi.

Used by `ragon-admin host check|setup` (and so `install.sh` and `node prepare`).

NetworkManager gives up after `connection.autoconnect-retries` failed attempts (4 unless the
connection says otherwise) and blocks the connection until something else brings it up by hand. A
router outage longer than a few minutes then leaves a node off the LAN until somebody reboots it.
`0` means retry forever. Two findings shape the fix:

- A global drop-in (`connection.autoconnect-retries=0` under `[connection]` in conf.d) is ignored
  by NetworkManager 1.46 ("unknown key"), so the number is set per profile:
  `nmcli connection modify <uuid> connection.autoconnect-retries 0` on every Wi-Fi and Ethernet
  profile. A profile that netplan generates lives under /run and is rebuilt by `netplan apply`
  and at boot, so there the watchdog below is what keeps the node on the LAN.
- Retries alone do not help after a roam in which the access point drops the 4-way handshake: the
  device goes need-auth, then failed (no-secrets), and autoconnect stays blocked, and a headless box
  has no secret agent. So the step also installs `ragon-net-watchdog`, a root systemd timer that
  every minute runs `nmcli device connect <device>` for a Wi-Fi device that is `disconnected`
  while no connected Ethernet has a gateway, and logs it.

An earlier drop-in of the same purpose (`90-ragon-retry-forever.conf`) is removed. NetworkManager
is never restarted and no other network setting is touched. Without NetworkManager
(systemd-networkd with wpa_supplicant retries forever by itself) there is nothing to do and
nothing is reported.
"""

import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Any, Final

from dreamference.config.unit_log_directives import UnitLogDirectives

# The name of the step in `HostSafetySetup.steps()`.
STEP_NAME: Final[str] = "let NetworkManager retry the network forever"
OLD_CONF_PATH: Final[str] = "/etc/NetworkManager/conf.d/90-ragon-retry-forever.conf"
SCRIPT_PATH: Final[str] = "/usr/local/sbin/ragon-net-watchdog"
SERVICE_PATH: Final[str] = "/etc/systemd/system/ragon-net-watchdog.service"
TIMER_PATH: Final[str] = "/etc/systemd/system/ragon-net-watchdog.timer"
TIMER_NAME: Final[str] = "ragon-net-watchdog.timer"
SCRIPT_TEXT: Final[str] = """#!/bin/sh
# Installed by the node setup: reconnect Wi-Fi that NetworkManager gave up on.
# A cable counts only when it has a gateway: a direct link between two machines leads nowhere else.
for e in $(nmcli -t -f DEVICE,TYPE,STATE dev | awk -F: '$2=="ethernet" && $3 ~ /^connected/ {print $1}'); do
  nmcli -g IP4.GATEWAY,IP6.GATEWAY device show "$e" | grep -q '[0-9a-fA-F]' && exit 0
done
for d in $(nmcli -t -f DEVICE,TYPE,STATE dev | awk -F: '$2=="wifi" && $3=="disconnected" {print $1}'); do
  logger -t ragon-net-watchdog "$d disconnected: asking NetworkManager to reconnect"
  nmcli device connect "$d" >/dev/null 2>&1 || true
done
"""
SERVICE_TEXT: Final[str] = (
    "[Unit]\nDescription=Reconnect Wi-Fi that NetworkManager gave up on\n[Service]\n"
    + UnitLogDirectives.block("installer", system=True)
    + f"Type=oneshot\nExecStart={SCRIPT_PATH}\n"
)
TIMER_TEXT: Final[str] = (
    "[Unit]\nDescription=Check the Wi-Fi every minute\n"
    "[Timer]\nOnBootSec=2min\nOnUnitActiveSec=1min\nAccuracySec=10s\n"
    "[Install]\nWantedBy=timers.target\n"
)
# How long one nmcli reading may take.
READ_SECONDS: Final[int] = 10
NMCLI: Final[str] = "nmcli"
NM_RUNNING: Final[str] = "running"
SETTING: Final[str] = "connection.autoconnect-retries"
# nmcli's names for the profile types that matter: the ones a node reaches the LAN by.
PROFILE_TYPES: Final[tuple] = ("802-11-wireless", "802-3-ethernet")
UUID_RE: Final[re.Pattern] = re.compile(r"^[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\Z")
# nmcli prints the value as a number, or as one followed by a note: `-1 (default)`, `0 (forever)`.
VALUE_RE: Final[re.Pattern] = re.compile(r"^\s*(-?[0-9]+)")
PROFILE_FIELDS: Final[int] = 2
MODIFY_PARTS: Final[int] = 6


def _write_command(path: str, text: str, mode: str) -> list[str]:
    """The one command that writes a file: a quoted here-document, so the text is data."""
    return ["sh", "-c", f"cat > {path} <<'RAGON_EOF'\n{text}RAGON_EOF\nchmod {mode} {path}"]


WRITE_SCRIPT_COMMAND: Final[list] = _write_command(SCRIPT_PATH, SCRIPT_TEXT, "755")
WRITE_SERVICE_COMMAND: Final[list] = _write_command(SERVICE_PATH, SERVICE_TEXT, "644")
WRITE_TIMER_COMMAND: Final[list] = _write_command(TIMER_PATH, TIMER_TEXT, "644")
REMOVE_OLD_CONF_COMMAND: Final[list] = ["rm", "-f", OLD_CONF_PATH]
DAEMON_RELOAD_COMMAND: Final[list] = ["systemctl", "daemon-reload"]
ENABLE_TIMER_COMMAND: Final[list] = ["systemctl", "enable", "--now", TIMER_NAME]
# The commands that are not a profile change; `is_fix_command` knows them whole.
FIXED_COMMANDS: Final[tuple] = (
    WRITE_SCRIPT_COMMAND,
    WRITE_SERVICE_COMMAND,
    WRITE_TIMER_COMMAND,
    REMOVE_OLD_CONF_COMMAND,
    DAEMON_RELOAD_COMMAND,
    ENABLE_TIMER_COMMAND,
)


class NetworkRetryForever:
    """Reads whether NetworkManager retries forever, and builds the fix."""

    @classmethod
    def running(cls) -> bool:
        """Whether NetworkManager runs here (the only case with anything to change).

        Returns:
            bool: True when `nmcli` says NetworkManager is running.
        """
        output = cls._read([NMCLI, "-t", "-f", "RUNNING", "general"])
        return output is not None and output.strip() == NM_RUNNING

    @classmethod
    def file_current(cls, path: str, text: str) -> bool:
        """Whether a file is there with exactly the wanted text.

        Args:
            path: The file.
            text: What it should hold.

        Returns:
            bool: True when the file holds the text.
        """
        return cls._read_file(path) == text

    @classmethod
    def timer_active(cls) -> bool:
        """Whether the watchdog timer is enabled and running.

        Returns:
            bool: True when systemd says the timer is both.
        """
        return all(
            cls._read(["systemctl", verb, TIMER_NAME]) is not None
            for verb in ("is-enabled", "is-active")
        )

    @classmethod
    def profiles(cls) -> list[dict[str, Any]]:
        """Lists the Wi-Fi and Ethernet profiles that do not retry forever.

        Returns:
            List[Dict[str, Any]]: `uuid` and `retries` (an int) for each profile whose number is not
            0 (`-1` follows the default, which gives up after 4 tries).
        """
        listing = cls._read([NMCLI, "-t", "-f", "UUID,TYPE", "connection", "show"])
        if listing is None:
            return []
        found: list[dict[str, Any]] = []
        for line in listing.splitlines():
            # A UUID and a type name hold no colon.
            fields = line.split(":")
            if (
                len(fields) != PROFILE_FIELDS
                or fields[1] not in PROFILE_TYPES
                or not UUID_RE.match(fields[0])
            ):
                continue
            value = cls._read([NMCLI, "-g", SETTING, "connection", "show", fields[0]])
            match = VALUE_RE.match(value or "")
            # An unreadable profile is left alone; nothing is guessed about it.
            if match is not None and int(match.group(1)) != 0:
                found.append({"uuid": fields[0], "retries": int(match.group(1))})
        return found

    @classmethod
    def step(cls) -> dict[str, Any] | None:
        """The fix as a `HostSafetySetup` step.

        Returns:
            Optional[Dict[str, Any]]: `name`, `why` and `commands`, or None when NetworkManager is
            absent or everything is already in place.
        """
        if not cls.running():
            return None
        commands: list[list[str]] = []
        reasons = []
        found = cls.profiles()
        for profile in found:
            commands.append([NMCLI, "connection", "modify", profile["uuid"], SETTING, "0"])
        if found:
            reasons.append(f"{len(found)} profile(s) give up after a few tries")
        if cls._read_file(OLD_CONF_PATH) is not None:
            commands.append(list(REMOVE_OLD_CONF_COMMAND))
            reasons.append("an old drop-in NetworkManager ignores is still there")
        files = [
            (SCRIPT_PATH, SCRIPT_TEXT, WRITE_SCRIPT_COMMAND),
            (SERVICE_PATH, SERVICE_TEXT, WRITE_SERVICE_COMMAND),
            (TIMER_PATH, TIMER_TEXT, WRITE_TIMER_COMMAND),
        ]
        changed = [(p, c) for p, t, c in files if not cls.file_current(p, t)]
        for _path, command in changed:
            commands.append(list(command))
        if changed or not cls.timer_active():
            if changed:
                commands.append(list(DAEMON_RELOAD_COMMAND))
            commands.append(list(ENABLE_TIMER_COMMAND))
            reasons.append("the reconnect watchdog is not installed and running")
        if not commands:
            return None
        return {
            "name": STEP_NAME,
            "why": (
                "NetworkManager gives up reconnecting after a few tries and then blocks the "
                "connection, so a router outage strands the node off the LAN until a reboot: "
                f"{'; '.join(reasons)}"
            ),
            "commands": commands,
        }

    @classmethod
    def is_fix_command(cls, argv: list[str]) -> bool:
        """Whether a command is exactly one this class builds, and nothing else.

        `node prepare` refuses every other nmcli command and every other mention of NetworkManager.

        Args:
            argv: The command, without `sudo`.

        Returns:
            bool: True for the watchdog's files and unit commands, the old drop-in's removal, and
            `nmcli connection modify <uuid> connection.autoconnect-retries 0`.
        """
        parts = [str(part) for part in argv]
        if parts in FIXED_COMMANDS:
            return True
        return (
            len(parts) == MODIFY_PARTS
            and parts[:3] == [NMCLI, "connection", "modify"]
            and bool(UUID_RE.match(parts[3]))
            and parts[4:] == [SETTING, "0"]
        )

    @classmethod
    def _read_file(cls, path: str) -> str | None:
        try:
            return Path(path).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            return None

    @classmethod
    def _read(cls, argv: list[str]) -> str | None:
        """Runs one reading command; the one place this class runs anything.

        Args:
            argv: The command, which changes nothing.

        Returns:
            Optional[str]: Its output, or None when nmcli is missing, fails or times out.
        """
        program = shutil.which(argv[0])
        if program is None:
            return None
        try:
            result = subprocess.run(
                [program, *argv[1:]],
                capture_output=True,
                text=True,
                timeout=READ_SECONDS,
                stdin=subprocess.DEVNULL,
                check=False,
                env={**os.environ, "LC_ALL": "C"},
            )
        except (OSError, subprocess.SubprocessError):
            return None
        if result.returncode != 0:
            return None
        return result.stdout
