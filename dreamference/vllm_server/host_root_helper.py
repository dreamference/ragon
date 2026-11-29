"""The root helper on a role node: host setup's automated fixes, and the only thing sudo allows.

`ragon-admin node provision --role` used to give the node's user passwordless `systemctl`,
`apt-get`, `apt` and `docker` with any arguments, and `ragon-admin host setup|node prepare` from
paths that user can write: root to anyone with the user's shell, which a paired client that
breaks out of its forced command would have (finding A4 of the node security read).

Now the drop-in names one file, `HELPER_PATH`, a shell script installed root:root 0755 in a
root-owned directory. It takes a fixed set of verbs, the root commands `ragon-admin host setup`
runs (`HostSafetySetup` hands each step's verb to it when sudo allows nothing else), checks every
argument before it asks for root, and runs only system programs on a fixed `PATH`. The values it
writes are rendered in from the same constants the checks read, so it cannot disagree with them;
a role run that finds the installed copy different puts the rendered one back.

`HostRootHelper.install` is the install path of its own (`sudo ragon-admin host root-helper install`,
`… remove`, and `ragon-admin host root-helper status`, which needs no root): any node gets the
helper and its sudoers line without a role run. It writes each file to a temporary name in the
same root-owned directory, checks it there (`sh -n`, `visudo -cf`) and only then renames it into
place, so a failed check leaves the old file, and sudo never reads a half-written drop-in.
"""

import os
import re
import shlex
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

HELPER_PATH: Final[str] = "/usr/local/sbin/ragon-node-root"
# Each verb is one step of `HostSafetySetup`; `sysctl` takes one of the two names it raises.
VERBS: Final[tuple[str, ...]] = (
    "probe",
    "sysstat",
    "earlyoom",
    "swap",
    "sysctl",
    "docker-group",
    "bubblewrap",
    "bwrap-profile",
)
# How the usage line shows a verb that takes an argument.
VERB_USAGE: Final[dict[str, str]] = {"sysctl": "sysctl NAME"}
# The bubblewrap the profile attaches to: where Ubuntu installs it. A machine whose `bwrap` is
# elsewhere is refused, and host setup's own commands, run from a terminal, still fix it.
BWRAP: Final[str] = "/usr/bin/bwrap"
PROFILE_END: Final[str] = "RAGON_PROFILE_END"
# The drop-in `NodeRoleProvisioner.SUDOERS_PATH` names too (a test holds the two equal).
SUDOERS_PATH: Final[str] = "/etc/sudoers.d/ragon-agents"
ROOT: Final[str] = "root"
# The checks run on the staged copy before it is renamed into place.
SH: Final[str] = "/bin/sh"
VISUDO: Final[str] = "/usr/sbin/visudo"
SUDO_PROBE_TIMEOUT_S: Final[float] = 10.0
USAGE_LINE: Final[re.Pattern[str]] = re.compile(r'echo "usage: ragon-node-root ([^"]*)"')

TEMPLATE: Final[str] = r"""#!/bin/sh
# ragon-node-root: the root commands `ragon-admin host setup` needs on a Ragon node, and
# nothing else. Installed root:root 0755 by `ragon-admin node provision --role` or
# `sudo ragon-admin host root-helper install`, whose sudoers drop-in lets the node's user run
# this file and no other command without a password.
# Rendered by dreamference/vllm_server/host_root_helper.py; the next role run puts it back.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 022
LC_ALL=C
DEBIAN_FRONTEND=noninteractive
export LC_ALL DEBIAN_FRONTEND

usage() {
    echo "usage: ragon-node-root @VERBS@" >&2
    exit 2
}
die() {
    echo "ragon-node-root: $*" >&2
    exit 1
}

[ $# -ge 1 ] || usage
verb=$1
shift
case "$verb" in
    probe | sysstat | earlyoom | swap | docker-group | bubblewrap | bwrap-profile)
        [ $# -eq 0 ] || usage
        ;;
    sysctl)
        [ $# -eq 1 ] || usage
        case "$1" in
@SYSCTL_CASES@
            *) usage ;;
        esac
        ;;
    *) usage ;;
esac
[ "$(id -u)" = 0 ] || die "must run as root (through sudo)"

case "$verb" in
    probe)
        echo ok
        ;;
    sysstat)
        apt-get install -y sysstat
        sed -i 's/^ENABLED=.*/ENABLED="true"/' /etc/default/sysstat
        systemctl enable --now sysstat
        ;;
    earlyoom)
        command -v earlyoom >/dev/null || apt-get install -y earlyoom
        printf '%s\n' @EARLYOOM_LINE@ > @EARLYOOM_DEFAULTS@
        systemctl enable earlyoom
        systemctl restart earlyoom
        ;;
    swap)
        f=@SWAP_FILE@
        [ ! -L "$f" ] || die "$f is a symbolic link"
        have_kb=$(df -Pk / | awk 'NR == 2 { print $4 }')
        [ -e "$f" ] && have_kb=$((have_kb + $(du -k --apparent-size "$f" | cut -f1)))
        [ "$have_kb" -ge @SWAP_NEED_KB@ ] || die "not enough free disk for a @SWAP_SIZE@ swap file"
        if awk -v f="$f" '$1 == f { found = 1 } END { exit !found }' /proc/swaps; then
            used_kb=$(awk -v f="$f" '$1 == f { print $4 }' /proc/swaps)
            free_kb=$(awk '$1 == "MemAvailable:" { print $2 }' /proc/meminfo)
            [ "$used_kb" -le $((free_kb - 4194304)) ] || die "what is swapped out would not fit back into memory"
            swapoff "$f"
        elif [ -e "$f" ]; then
            grep -Eq "^$f[[:space:]]+[^[:space:]]+[[:space:]]+swap([[:space:]]|\$)" @FSTAB@ \
                || [ "$(blkid -p -o value -s TYPE "$f" || true)" = swap ] \
                || die "$f exists but is not a swap file"
        fi
        fallocate -l @SWAP_SIZE@ "$f"
        chmod 600 "$f"
        mkswap "$f"
        swapon "$f"
        grep -q "^$f[[:space:]]" @FSTAB@ || echo "$f none swap sw 0 0" >> @FSTAB@
        ;;
    sysctl)
        name=$1
        case "$name" in
@SYSCTL_VALUES@
        esac
        [ "$(sysctl -n "$name")" -ge "$wanted" ] && exit 0
        line="$name=$wanted"
        sysctl -w "$line"
        grep -qx "$line" @SYSCTL_FILE@ 2>/dev/null || echo "$line" >> @SYSCTL_FILE@
        ;;
    docker-group)
        user=${SUDO_USER:-}
        case "$user" in
            "" | root | [!a-z_]* | *[!a-z0-9_-]*) die "run it through sudo as the node's user" ;;
        esac
        id "$user" >/dev/null
        usermod -aG docker "$user"
        ;;
    bubblewrap)
        apt-get install -y bubblewrap
        ;;
    bwrap-profile)
        [ "$(readlink -f "$(command -v bwrap)")" = @BWRAP@ ] || die "bwrap is not @BWRAP@"
        for other in @APPARMOR_DIR@/*; do
            [ "$other" = @PROFILE_PATH@ ] && continue
            [ -f "$other" ] || continue
            attaches='^[[:space:]]*profile[[:space:]]+[^[:space:]]+[[:space:]]+"?@BWRAP@"?([[:space:]]|$)'
            if grep -Eq "$attaches" "$other"; then
                die "$other already attaches to @BWRAP@; run ragon-admin host setup in a terminal"
            fi
        done
        staged=$(mktemp)
        cat > "$staged" <<'@PROFILE_END@'
@PROFILE@@PROFILE_END@
        install -m 644 -o root -g root "$staged" @PROFILE_PATH@
        rm -f "$staged"
        apparmor_parser -r @PROFILE_PATH@
        ;;
esac
"""


class HostRootHelper:
    """Renders the root helper a role node's sudoers allows, and installs, removes and reports it.

    The paths and the root ids are class attributes so a test points them at its own folder and
    user; the product never changes them.
    """

    helper_path: str = HELPER_PATH
    sudoers_path: str = SUDOERS_PATH
    root_uid: int = 0
    root_gid: int = 0

    @classmethod
    def render(cls) -> str:
        """Return the helper script, with host setup's values written in.

        Returns:
            str: The file installed at `HELPER_PATH`.
        """
        from dreamference.vllm_server.host_safety_setup import (
            EARLYOOM_DEFAULTS,
            FSTAB,
            SWAP_DISK_MARGIN_GB,
            SWAP_FILE,
            SYSCTL_FILE,
        )
        from dreamference.vllm_server.sandbox_prerequisite import (
            APPARMOR_DIR,
            PROFILE_PATH,
            SandboxPrerequisite,
        )
        from dreamference.vllm_server.vllm_server_manager import (
            EARLYOOM_ARGS,
            MIN_FREE_KBYTES,
            MIN_SWAP_GB,
            WATERMARK_SCALE_FACTOR,
        )

        sysctls = {
            "vm.min_free_kbytes": MIN_FREE_KBYTES,
            "vm.watermark_scale_factor": WATERMARK_SCALE_FACTOR,
        }
        values = {
            "VERBS": "|".join(VERB_USAGE.get(verb, verb) for verb in VERBS),
            "SYSCTL_CASES": "\n".join(f"            {name}) ;;" for name in sysctls),
            "SYSCTL_VALUES": "\n".join(
                f"            {name}) wanted={int(value)} ;;" for name, value in sysctls.items()
            ),
            "EARLYOOM_LINE": shlex.quote(f'EARLYOOM_ARGS="{EARLYOOM_ARGS}"'),
            "EARLYOOM_DEFAULTS": shlex.quote(EARLYOOM_DEFAULTS),
            "SWAP_FILE": shlex.quote(SWAP_FILE),
            "SWAP_SIZE": f"{MIN_SWAP_GB:.0f}G",
            "SWAP_NEED_KB": str(int((MIN_SWAP_GB + SWAP_DISK_MARGIN_GB) * 1024 * 1024)),
            "FSTAB": shlex.quote(FSTAB),
            "SYSCTL_FILE": shlex.quote(SYSCTL_FILE),
            "BWRAP": BWRAP,
            "APPARMOR_DIR": shlex.quote(APPARMOR_DIR),
            "PROFILE_PATH": shlex.quote(PROFILE_PATH),
            "PROFILE": SandboxPrerequisite.profile_text(BWRAP),
            "PROFILE_END": PROFILE_END,
        }
        text = TEMPLATE
        for key, value in values.items():
            text = text.replace(f"@{key}@", value)
        if PROFILE_END in values["PROFILE"] or re.search(r"@[A-Z_]+@", text):
            raise ValueError("the helper's template was not filled")
        return text

    @classmethod
    def install(cls, user: str) -> list[str]:
        """Install the helper, then the drop-in that lets `user` run it (and nothing else) as root.

        The helper goes first, so the drop-in never names a file that is not there yet.

        Args:
            user: The node's account (sudo's `SUDO_USER`).

        Returns:
            list[str]: The paths written; empty when both were already as rendered.

        Raises:
            ValueError: A refused user name, an untrusted directory, or a failed check.
            OSError: A write the system refused.
        """
        from dreamference.node.node_role_provisioner import NodeRoleProvisioner

        if user == ROOT:
            raise ValueError("the drop-in is for the node's user, not root")
        try:
            sudoers = NodeRoleProvisioner.render_sudoers(user)
        except ValueError as error:
            raise ValueError(str(error)) from error
        changed = []
        wanted = cls.render()
        if cls._read(cls.helper_path) != wanted:
            cls._write(cls.helper_path, wanted, 0o755, [SH, "-n"])
            changed.append(cls.helper_path)
        if cls._read(cls.sudoers_path) != sudoers:
            cls._write(cls.sudoers_path, sudoers, 0o440, [VISUDO, "-cf"])
            changed.append(cls.sudoers_path)
        return changed

    @classmethod
    def remove(cls) -> list[str]:
        """Remove the drop-in, then the helper: the grant goes before the file it names.

        Returns:
            list[str]: The paths removed; empty when neither was there.

        Raises:
            ValueError: A path that is there but is not a regular file.
        """
        removed = []
        for path in (cls.sudoers_path, cls.helper_path):
            target = Path(path)
            try:
                mode = target.lstat().st_mode
            except FileNotFoundError:
                continue
            if not stat.S_ISREG(mode):
                raise ValueError(f"{path} is not a regular file; left as it is")
            target.unlink()
            removed.append(path)
        return removed

    @classmethod
    def status(cls) -> dict[str, Any]:
        """Report the helper without root: whether it is there, current, allowed, and its verbs.

        Returns:
            dict[str, Any]: `installed`, `current` (None when absent), `verbs` (read from the
            installed copy's usage line), `sudoers` (None when this user may not look),
            `works` (`sudo -n <helper> probe` succeeds) and `path`.
        """
        text = cls._read(cls.helper_path)
        installed = text is not None
        verbs: list[str] = []
        if text is not None and (match := USAGE_LINE.search(text)):
            verbs = [usage.split()[0] for usage in match.group(1).split("|") if usage.split()]
        # sudoers.d is root:root 0750 on Ubuntu: a user who may not look gets None, not False.
        sudoers: bool | None
        try:
            Path(cls.sudoers_path).stat()
            sudoers = True
        except FileNotFoundError:
            sudoers = False
        except OSError:
            sudoers = None
        return {
            "path": cls.helper_path,
            "installed": installed,
            "current": None if text is None else text == cls.render(),
            "verbs": verbs,
            "sudoers": sudoers,
            "works": installed and cls.probe(),
        }

    @classmethod
    def probe(cls) -> bool:
        """Return True when `sudo -n <helper> probe` succeeds: sudo runs it without asking.

        Returns:
            bool: Whether the probe exited 0.
        """
        try:
            return (
                subprocess.run(
                    ["sudo", "-n", cls.helper_path, "probe"],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=SUDO_PROBE_TIMEOUT_S,
                    check=False,
                ).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def supported(cls) -> bool:
        """Return True on Linux, the only system the helper's commands are written for.

        Returns:
            bool: Whether this machine can take the helper.
        """
        return sys.platform.startswith("linux")

    @classmethod
    def _read(cls, path: str) -> str | None:
        try:
            return Path(path).read_text(encoding="utf-8")
        except (FileNotFoundError, PermissionError, IsADirectoryError, UnicodeDecodeError):
            return None

    @classmethod
    def _trusted_directory(cls, directory: Path) -> None:
        info = directory.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != cls.root_uid:
            raise ValueError(f"{directory} is not a directory owned by root")
        if info.st_mode & (stat.S_IWGRP | stat.S_IWOTH):
            raise ValueError(f"{directory} can be written by others than root")

    @classmethod
    def _write(cls, path: str, text: str, mode: int, check: list[str]) -> None:
        target = Path(path)
        cls._trusted_directory(target.parent)
        if (target.exists() or target.is_symlink()) and not stat.S_ISREG(target.lstat().st_mode):
            raise ValueError(f"{path} is not a regular file; left as it is")
        # A name with a dot: sudo skips such files in sudoers.d if one were ever left behind.
        staged = target.parent / f".{target.name}.{os.getpid()}.tmp"
        fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(text)
                handle.flush()
                os.fchown(handle.fileno(), cls.root_uid, cls.root_gid)
                os.fchmod(handle.fileno(), mode)
                os.fsync(handle.fileno())
            result = subprocess.run(
                [*check, str(staged)],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode != 0:
                detail = (result.stderr or result.stdout).strip().splitlines()
                raise ValueError(
                    f"{' '.join(check)} refused the new {path}"
                    + (f": {detail[-1]}" if detail else "")
                )
            staged.rename(target)
        except BaseException:
            staged.unlink(missing_ok=True)
            raise
