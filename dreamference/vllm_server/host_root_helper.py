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

A copy whose text already matches is kept only when it is safe as well: a regular file owned by
root, with exactly the installed mode, in a folder chain up to `/` that only root may write. sudo
checks none of those folders, so a matching copy that its user could rewrite is root to that user;
install rewrites it, and `status` reports it as not `safe` (and not `current`).

Install also pins into the helper the content the verbs of spec §6.2 may trust (rule 1): the
release signing keys, the desktop sandbox profile text, the fixed package list and the primary's
`admin-ticket` public key. No verb reads those from a place the node's user can write; `status`
shows their fingerprints, read from the installed copy.
"""

import base64
import hashlib
import os
import re
import shlex
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

from dreamference.vllm_server.host_root_helper_refusal import HelperRefusedError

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
# The pinned content (§6.2 rule 1): each is a shell function that prints its text, ended by
# `PIN_END`, so it is read back from the installed copy exactly as it was rendered.
PIN_END: Final[str] = "RAGON_PIN_END"
NUL: Final[str] = "\0"
PINS: Final[tuple[str, ...]] = ("release_keys", "ticket_key", "desktop_profile", "packages")
PIN_BLOCK: Final[re.Pattern[str]] = re.compile(
    rf"^pinned_([a-z_]+)\(\) \{{\n    cat <<'{PIN_END}'\n(.*?)^{PIN_END}\n\}}$",
    re.MULTILINE | re.DOTALL,
)
# The packages `package install` may install: today host setup's (A22 adds its own here).
PACKAGES: Final[tuple[str, ...]] = ("sysstat", "earlyoom", "bubblewrap")
PACKAGE_NAME: Final[re.Pattern[str]] = re.compile(r"[a-z0-9][a-z0-9+.-]*")
SSH_PUBLIC_KEY: Final[re.Pattern[str]] = re.compile(
    r"(?:ssh-ed25519|ecdsa-sha2-nistp(?:256|384|521)) [A-Za-z0-9+/]+={0,2}(?: [A-Za-z0-9@._:+-]+)?"
)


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

# Pinned by `sudo ragon-admin host root-helper install` (spec §6.2 rule 1): the only copies of
# this content a verb may trust. Never read from a file the node's user can write.
@PINS@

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
    # The folder chain is checked from each file's folder up to this one, inclusive.
    trust_root: str = "/"

    @classmethod
    def render(cls, ticket_key: str | None = None, desktop_profile: str = "") -> str:
        """Return the helper script, with host setup's values and the pinned content written in.

        Args:
            ticket_key: The primary's `admin-ticket` OpenSSH public key; None pins none, and
                every verb that needs a ticket is then refused.
            desktop_profile: The desktop sandbox profile text; empty pins none.

        Returns:
            str: The file installed at `HELPER_PATH`.

        Raises:
            HelperRefusedError: A ticket key that is not one OpenSSH public key line, or pinned
                content that holds the block's end marker.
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
        if PROFILE_END in values["PROFILE"] or re.search(r"@(?!PINS@)[A-Z_]+@", text):
            raise ValueError("the helper's template was not filled")
        # Last, so nothing in the pinned text is ever taken for a placeholder.
        return text.replace("@PINS@", cls._render_pins(ticket_key, desktop_profile))

    @classmethod
    def pins(cls, ticket_key: str | None, desktop_profile: str) -> dict[str, str]:
        """Return the pinned content by name, as `render` writes it.

        Args:
            ticket_key: See `render`.
            desktop_profile: See `render`.

        Returns:
            dict[str, str]: One text per name of `PINS`, each empty or ending in a newline.

        Raises:
            HelperRefusedError: See `render`.
        """
        from dreamference.hardware.adapter_signature import RELEASE_KEYS

        if ticket_key is not None and not SSH_PUBLIC_KEY.fullmatch(ticket_key.strip()):
            raise HelperRefusedError("ticket_key")
        texts = {
            "release_keys": "".join(f"{key}\n" for key in RELEASE_KEYS),
            "ticket_key": "" if ticket_key is None else ticket_key.strip() + "\n",
            "desktop_profile": desktop_profile.rstrip("\n") + "\n" if desktop_profile else "",
            "packages": "".join(f"{name}\n" for name in PACKAGES),
        }
        for name, text in texts.items():
            if PIN_END in text.splitlines() or NUL in text:
                raise HelperRefusedError("pin_text", name=name)
        return texts

    @classmethod
    def _render_pins(cls, ticket_key: str | None, desktop_profile: str) -> str:
        blocks = [
            f"pinned_{name}() {{\n    cat <<'{PIN_END}'\n{text}{PIN_END}\n}}"
            for name, text in cls.pins(ticket_key, desktop_profile).items()
        ]
        return "\n".join(blocks)

    @classmethod
    def installed_pins(cls, text: str) -> dict[str, str]:
        """Read the pinned content back from a helper's text.

        Args:
            text: An installed helper.

        Returns:
            dict[str, str]: The pinned texts by name; a name the copy does not pin is absent.
        """
        return {
            match.group(1): match.group(2)
            for match in PIN_BLOCK.finditer(text)
            if match.group(1) in PINS
        }

    @classmethod
    def fingerprints(cls, pinned: dict[str, str]) -> dict[str, list[str] | str | None]:
        """Return what `status` shows of the pinned content: key fingerprints and text digests.

        Keys are shown as `ssh-keygen -l` does (`SHA256:` and the unpadded base64 of the key
        blob's SHA-256); the profile and the package list as `sha256:` and their hex digest.

        Args:
            pinned: The pinned texts by name (`installed_pins`).

        Returns:
            dict[str, list[str] | str | None]: `release_keys` (a list), `ticket_key`,
            `desktop_profile` and `packages`; None for what is not pinned.
        """

        def key_print(line: str) -> str:
            blob = base64.b64decode(line.split()[1], validate=False)
            digest = base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")
            return f"SHA256:{digest}"

        def text_print(text: str | None) -> str | None:
            if not text:
                return None
            return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()

        keys = [
            line
            for line in pinned.get("release_keys", "").splitlines()
            if SSH_PUBLIC_KEY.fullmatch(line)
        ]
        ticket = pinned.get("ticket_key", "").strip()
        return {
            "release_keys": [key_print(line) for line in keys],
            "ticket_key": key_print(ticket) if SSH_PUBLIC_KEY.fullmatch(ticket) else None,
            "desktop_profile": text_print(pinned.get("desktop_profile")),
            "packages": text_print(pinned.get("packages")),
        }

    @classmethod
    def desktop_profile(cls) -> str:
        """Return the desktop app's sandbox profile for the binaries this node runs.

        The text `ragon-admin desktop install` writes; empty when it cannot be built here.

        Returns:
            str: The AppArmor profile text, or "".
        """
        try:
            from dreamference.chat.desktop_installer import DesktopInstaller
            from dreamference.chat.desktop_runner import DesktopRunner

            return DesktopInstaller.apparmor_profile(DesktopRunner.dev_binaries())
        except (ImportError, OSError, ValueError):
            return ""

    @classmethod
    def install(
        cls, user: str, ticket_key: str | None = None, desktop_profile: str | None = None
    ) -> list[str]:
        """Install the helper, then the drop-in that lets `user` run it (and nothing else) as root.

        The helper goes first, so the drop-in never names a file that is not there yet. A file
        is kept only when its text is as rendered and it is safe (`_installed`); every folder up
        to `/` must be root's alone before anything is written or kept.

        Args:
            user: The node's account (sudo's `SUDO_USER`).
            ticket_key: The primary's `admin-ticket` public key to pin; None keeps the one the
                installed (safe) copy pins, if any.
            desktop_profile: The desktop sandbox profile text to pin; None renders this node's.

        Returns:
            list[str]: The paths written; empty when both were already as rendered.

        Raises:
            HelperRefusedError: A refused user name, an untrusted folder, or a failed check.
            OSError: A write the system refused.
        """
        from dreamference.node.node_role_provisioner import NodeRoleProvisioner

        if user == ROOT:
            raise HelperRefusedError("root_user")
        try:
            sudoers = NodeRoleProvisioner.render_sudoers(user)
        except ValueError as error:
            raise HelperRefusedError("user_name", user=user) from error
        for path in (cls.helper_path, cls.sudoers_path):
            cls._trusted_directory(Path(path).parent)
        text, safe = cls._installed(cls.helper_path, 0o755)
        if ticket_key is None and text is not None and safe:
            ticket_key = cls.installed_pins(text).get("ticket_key", "").strip() or None
        if desktop_profile is None:
            desktop_profile = cls.desktop_profile()
        wanted = cls.render(ticket_key, desktop_profile)
        changed = []
        if not safe or text != wanted:
            cls._write(cls.helper_path, wanted, 0o755, [SH, "-n"])
            changed.append(cls.helper_path)
        # Checked again after the write: the drop-in is written only for a safe, current helper.
        text, safe = cls._installed(cls.helper_path, 0o755)
        if not safe or text != wanted:
            raise HelperRefusedError("helper_unsafe", path=cls.helper_path)
        current, safe = cls._installed(cls.sudoers_path, 0o440)
        if not safe or current != sudoers:
            cls._write(cls.sudoers_path, sudoers, 0o440, [VISUDO, "-cf"])
            changed.append(cls.sudoers_path)
        return changed

    @classmethod
    def broad_grants(cls, folder: str | None = None) -> list[str]:
        """List the sudoers files that grant `NOPASSWD: ALL` (as the role run warns; root reads).

        Args:
            folder: The sudoers folder; the drop-in's own folder when None.

        Returns:
            list[str]: The files, sorted; never changed here.
        """
        from dreamference.node.node_role_provisioner import NOPASSWD_ALL

        # NOPASSWD_ALL is grep -E with POSIX classes; Python's re reads [[:space:]] differently.
        pattern = re.compile(NOPASSWD_ALL.replace("[[:space:]]", r"\s"))
        base = Path(folder or Path(cls.sudoers_path).parent)
        found = []
        for path in sorted([base.parent / "sudoers", *(base.iterdir() if base.is_dir() else [])]):
            try:
                lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
            except OSError:
                continue
            if any(pattern.search(line) for line in lines):
                found.append(str(path))
        return found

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
                raise HelperRefusedError("not_regular", path=path)
            target.unlink()
            removed.append(path)
        return removed

    @classmethod
    def status(cls) -> dict[str, Any]:
        """Report the helper without root: whether it is there, current, allowed, and its verbs.

        Returns:
            dict[str, Any]: `installed`, `current` (None when absent), `verbs` (read from the
            installed copy's usage line), `sudoers` (None when this user may not look),
            `works` (`sudo -n <helper> probe` succeeds), `path`, `safe` (a regular file owned
            by root, mode 0755, in folders only root may write; None when absent; `current` is
            False when it is not) and `pins` (the fingerprints of the pinned content).
        """
        text, safe = cls._installed(cls.helper_path, 0o755)
        if safe:
            try:
                cls._trusted_directory(Path(cls.helper_path).parent)
            except ValueError:
                safe = False
        installed = text is not None
        pinned = cls.installed_pins(text) if text is not None else {}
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
        current: bool | None = None
        if text is not None:
            try:
                rendered = cls.render(
                    pinned.get("ticket_key", "").strip() or None, pinned.get("desktop_profile", "")
                )
            except ValueError:
                rendered = None
            current = safe and text == rendered
        return {
            "path": cls.helper_path,
            "installed": installed,
            "safe": safe if installed else None,
            "current": current,
            "pins": cls.fingerprints(pinned) if installed else None,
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
    def _installed(cls, path: str, mode: int) -> tuple[str | None, bool]:
        """Read a file without following a link, and say whether it is safe as installed.

        Safe: a regular file owned by root with exactly `mode`. The text and the check come
        from the same open file, so a swap between them changes nothing.
        """
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except OSError:
            # Absent, a link (ELOOP), or not readable by this user (the 0440 drop-in).
            return None, False
        with os.fdopen(fd, "rb") as handle:
            info = os.fstat(handle.fileno())
            safe = (
                stat.S_ISREG(info.st_mode)
                and info.st_uid == cls.root_uid
                and stat.S_IMODE(info.st_mode) == mode
            )
            if not stat.S_ISREG(info.st_mode):
                return None, False
            try:
                return handle.read().decode("utf-8"), safe
            except (OSError, UnicodeDecodeError):
                return None, False

    @classmethod
    def _trusted_directory(cls, directory: Path) -> None:
        """Refuse unless every folder from `directory` up to `trust_root` is root's alone.

        sudo checks the drop-in's owner and mode but none of the folders above the helper, so a
        folder the node's user may write anywhere on the way lets it swap the helper.
        """
        folder = Path(directory).absolute()
        top = Path(cls.trust_root).absolute()
        while True:
            info = folder.lstat()
            reason = cls.folder_refusal(stat.S_ISDIR(info.st_mode), info.st_uid, info.st_mode)
            if reason:
                raise HelperRefusedError(reason, path=str(folder))
            if folder == top or folder.parent == folder:
                return
            folder = folder.parent

    @classmethod
    def folder_refusal(cls, is_directory: bool, uid: int, mode: int) -> str | None:
        """Say why one folder on the way to the helper is not root's alone (None when it is).

        The one rule behind `_trusted_directory`, also used by the role run, which reads the
        same facts over ssh.

        Args:
            is_directory: True for a real folder (a link to one is not).
            uid: Its owner.
            mode: Its permission bits.

        Returns:
            str | None: The refusal code, or None when the folder is trusted.
        """
        if not is_directory or uid != cls.root_uid:
            return "folder_owner"
        if mode & (stat.S_IWGRP | stat.S_IWOTH):
            return "folder_writable"
        return None

    @classmethod
    def _write(cls, path: str, text: str, mode: int, check: list[str]) -> None:
        target = Path(path)
        cls._trusted_directory(target.parent)
        if (target.exists() or target.is_symlink()) and not stat.S_ISREG(target.lstat().st_mode):
            raise HelperRefusedError("not_regular", path=path)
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
                raise HelperRefusedError(
                    "check", check=" ".join(check), path=path, detail=detail[-1] if detail else ""
                )
            staged.rename(target)
        except BaseException:
            staged.unlink(missing_ok=True)
            raise
