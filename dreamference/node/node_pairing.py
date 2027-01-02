"""Pairing with another node over SSH (specs/DREAMFERENCE_RAGON_NODE.md §13.2, §15.1).

Using a node (prompts, search, the web UI) is open to the local network. Controlling one, or
running a job on it, is not: that goes through a key made for nothing else, which the other node
restricts to one forced command, `ragon-admin node serve-job`. `ragon-admin node add <node>`
sets the key up once; the user never types an SSH command.
"""

import base64
import contextlib
import hmac
import ipaddress
import json
import os
import re
import shlex
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from collections.abc import Callable, Iterator
from pathlib import Path, PureWindowsPath
from typing import TYPE_CHECKING, Any, ClassVar, Final

from dreamference.config.file_lock import FileLock
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node.key_accounts import (
    CHECKED,
    CONFIRMED,
    MEMBERSHIP,
    OTHER_ACCOUNTS,
    PAIRING_REQUEST,
    SENT,
    TAKEN_BACK,
    TOKEN,
    UNCONFIRMED,
    UNPAIR_CONFIRMED,
    WIPE_CONFIRMED,
    KeyAccounts,
)
from dreamference.node.node_browser import BROWSE_S, NodeBrowser
from dreamference.node.node_not_advertised_error import NodeNotAdvertisedError
from dreamference.node.node_refusal import NodeRefusal
from dreamference.node.node_settings import PAIRING_ID

if TYPE_CHECKING:
    from dreamference.advisor.own_stage import OwnStage
    from dreamference.node.fleet_session import FleetSession
    from dreamference.node.node_model_probe import PairedModelTrust

INFO_OPERATION: Final[str] = "info"
# What may go to an unchecked node (`KeyAccounts.unchecked`): the check itself, and what takes the
# pairing back.
# The request the job picker sends with a time limit.
LIST_REQUEST: Final[str] = "job-list"
UNCHECKED_REQUESTS: Final[tuple[str, ...]] = (INFO_OPERATION, "unpair", "cluster-leave")
CHECK_TIMEOUT: Final[int] = 60
CHANGED: Final[str] = (
    "nothing was sent: the pairing of {name} was removed or made again while the node was asked "
    "for its id. Try again."
)
START_CHECK_TIMEOUT: Final[int] = 10  # per node, in the check at the service's start
KEY_NAME: Final[str] = "ragon-node_ed25519"
WINDOWS_EXECUTABLE_SUFFIX: Final[str] = ".exe"

# What the restricted key may not do, beside running anything but the forced command. `restrict`
# (OpenSSH 7.2+; every GB10 OS has 9.x) turns off every capability, including ones a future
# OpenSSH adds and tunnel forwarding, which the named options below do not cover; they stay so a
# reader sees them (security review).
KEY_RESTRICTIONS: Final[str] = (
    "restrict,no-pty,no-port-forwarding,no-agent-forwarding,no-X11-forwarding,no-user-rc"
)

# What a node id may be (`NodeIdentity` writes a UUID). An id arrives from the network, in a
# browse's TXT record or a login's output, and names the node's record file and host-key alias, so
# anything that could name another path is refused.
NODE_ID: Final[re.Pattern] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")

# The marker that tells Ragon's lines in `authorized_keys` from the user's own.
KEY_COMMENT: Final[str] = "ragon-node"
# Before it on the line of a primary's key: whose key it is, so that the next primary's replaces it.
KEY_PRIMARY: Final[str] = "primary="
UNPAIRED: Final[str] = "unpaired"  # what a node prints once it has dropped the key
SSH_FAILED: Final[int] = 255  # ssh's own exit code: no login, or a connection that was cut
KEY_REFUSED: Final[str] = (
    "{name} refuses this primary's pairing key. It may be unpaired or wiped already, by a request "
    "whose answer was lost, or it was set up again; this machine cannot check which. The pairing "
    "was kept here."
)
PAIRED_AGAIN: Final[str] = "{name} was removed or paired again meanwhile; a new pairing was kept."
REMOVAL_GOES_ON: Final[str] = "The removal of {name} is not finished yet and goes on."
LOCAL_ONLY_GUIDANCE: Final[str] = (
    " If it will not answer again, finish on this primary with "
    '`ragon-admin node remove {name} --local-only`, or with "Clean up on the primary only" in '
    "Admin. Do that only when the pairing key is gone from the secondary's authorized_keys, or the "
    "secondary was decommissioned or reinstalled without the key."
)
MIN_KEY_FIELDS: Final[int] = 2
MAX_REASON: Final[int] = 300  # characters of a node's own reason in a warning
MAX_REFUSAL: Final[int] = 2000  # the same for a refused key: it names the command that helps
MIN_PARTIAL_ID_LENGTH: Final[int] = 4
MIN_ANSWER_LINES: Final[int] = 2
NEWLINE: Final[str] = "\n"
SSH_PORT: Final[int] = 22

# The key a first login offers when `~/.ssh/config` names none that exists (OpenSSH's default).
DEFAULT_IDENTITY: Final[str] = ".ssh/id_ed25519"

# What ssh prints when the account refused every key and password: the user is often the wrong one.
PERMISSION_DENIED: Final[str] = "permission denied"

# A Windows node has no POSIX shell and no Python: its `ragon` is on the node account's PATH and
# reads the same in cmd and PowerShell, which is how a pairing addresses it when the Linux path fails.
WINDOWS_ADMIN: Final[str] = "ragon"

# What cmd and PowerShell print for a command they cannot find (the Linux path, on a Windows node).
NOT_A_COMMAND: Final[str] = "is not recognized as"
# PowerShell 5.1's answer to `a && b`, which it does not parse.
NOT_A_STATEMENT_SEPARATOR: Final[str] = "is not a valid statement separator"
# PowerShell's category for a line it cannot parse: as the node's ssh shell (OpenSSH's
# DefaultShell) it reads `$HOME/.local/bin/ragon-admin` as a division, and says ParserError
# where cmd says "is not recognized as" (a Windows box, 12-13).
NOT_PARSED: Final[str] = "ParserError"
# Any of them: the node's shell is a Windows one, so it is asked again by its own command.
WINDOWS_SHELL_ANSWERS: Final = (NOT_A_COMMAND, NOT_A_STATEMENT_SEPARATOR, NOT_PARSED)

# A Mac node has no `ragon-admin` (the Python package is Linux's; install.sh puts the launcher at
# `~/.local/bin/ragon` only, and a non-login ssh shell does not have that folder on its PATH), so its
# pairing runs the launcher's own `node id` / `node authorize` by full path. Only a machine that
# says it is Darwin is asked: a Linux node without `ragon-admin` is not a node to pair this way.
DARWIN: Final[str] = "Darwin"
MAC_ADMIN: Final[str] = "$HOME/.local/bin/ragon"
# What a POSIX shell prints for the missing `ragon-admin` path (bash, zsh, dash).
MISSING_COMMAND_ANSWERS: Final = ("no such file or directory", "command not found")


ADDRESS_KEY: Final = "address"


WIPE_TOKEN_PREFIX: Final[str] = "wipe-token "  # `node authorize` prints it once (node_serve)
PAIRING_PREFIX: Final[str] = "pairing-id "  # printed beside it: NodeSettings.pairing() of the node
PAIRING_NOTE_PREFIX: Final[str] = "note "  # a push shows the person who pairs the rest of the line
REMOVED_FOLDER: Final[str] = "removed"  # nodes whose removal is not finished (removed_nodes.py)
# In such a record: when a new pairing began, which relies on the host pin.
PIN_IN_USE: Final[str] = "pin_in_use"


# IPv4 LAN prefixes: RFC 1918 and link-local. The overlay uses a separate peer map.
MONITOR_LAN_PREFIXES: Final = tuple(
    bytes(prefix)
    for prefix in [(10,), (192, 168), (169, 254), *((172, octet) for octet in range(16, 32))]
)
MONITOR_ULA: Final = ipaddress.IPv6Network((0xFC << 120, 7))
MAX_TCP_PORT: Final[int] = (1 << 16) - 1
MAX_INTERFACE_INDEX: Final[int] = (1 << 32) - 1
PAIRING_PROBE_PREFIX: Final[str] = "probe-"
# A former primary's key after an emergency promotion: it asks for the accounts role, nothing else.
# It begins as a probe's does, so an earlier release put back on the node grants it nothing.
ROLE_KEY_PREFIX: Final[str] = f"{PAIRING_PROBE_PREFIX}role-"
ROLE_OPERATION: Final[str] = "accounts-role"
PAIRING_PROBE_TIMEOUT: Final[int] = 5
# For each step at the node under its `member_lock`, on which a removal waits. Long, since a password
# is typed in it, and a slow node must not lose a good pairing to it.
STEP_TIMEOUT: Final[int] = 600
# For having a key taken back after that: a node that is slower keeps its record here.
TAKE_BACK_TIMEOUT: Final[int] = 120
ACCOUNT_GONE: Final[str] = "its account {user} does not have this machine's key any more"
ACCOUNT_KEPT: Final[str] = "its account {user} may still have this machine's key"
# What `node authorize` prints once the key is in place, on every system.
AUTHORISED: Final[str] = "Authorised for Ragon node operations"
TIMED_OUT: Final[int] = 124  # a command here that was given up; the node may still be at it
SIGNAL_EXIT: Final[int] = 128  # from here on a shell reports a program that was killed
# How ssh begins its last word when no login came about, so that nothing was sent.
NO_LOGIN: Final = (
    "ssh: connect to host ",
    "ssh: could not resolve ",
    "host key verification failed",
)


def _say(line: str) -> None:
    sys.stdout.write(line + "\n")


class NodePairing:
    """Creates the key, installs it on a node, and builds the SSH commands that use it."""

    _node_locks = threading.local()

    @classmethod
    def key_path(cls) -> Path:
        """Returns the private key path.

        Returns:
            Path: `~/.ssh/ragon-node_ed25519`, the private key used for nothing else.
        """
        return Path("~/.ssh").expanduser() / KEY_NAME

    @classmethod
    def nodes_dir(cls) -> Path:
        """Returns the directory of the node records.

        Returns:
            Path: `~/.config/dreamference/nodes`, one record per paired node and their host keys.
        """
        return Path("~/.config/dreamference/nodes").expanduser()

    @classmethod
    def known_hosts(cls) -> Path:
        """Returns the host-key file of the paired nodes.

        Returns:
            Path: The host-key file for paired nodes, apart from the user's own `known_hosts`.
        """
        return cls.nodes_dir() / "known_hosts"

    @classmethod
    def authorized_line(
        cls,
        public_key: str,
        serve_command: str,
        *,
        windows_executable: str | None = None,
        primary: str = "",
    ) -> str:
        """The `authorized_keys` line a node writes for a paired sender.

        Args:
            public_key: The sender's public key (`ssh-ed25519 AAAA… comment`).
            serve_command: The forced command, by absolute path. With a Windows executable,
                this is just the fixed serve-job arguments and the key tag.
            windows_executable: The absolute executable path for the Windows OpenSSH default shell.
            primary: The id of the primary whose key it is; empty for any other sender.

        Returns:
            str: One line. Whatever the client asks for, sshd runs `serve_command` and passes the
            request in `SSH_ORIGINAL_COMMAND`; no terminal, no forwarding.

        Raises:
            ValueError: If the key or forced command cannot be written safely.
        """
        fields = public_key.strip().split()
        if (
            len(fields) < MIN_KEY_FIELDS
            or NEWLINE in public_key.strip()
            or not fields[0].startswith(("ssh-", "ecdsa-", "sk-"))
        ):
            raise ValueError("not a public key")
        if any(char in serve_command for char in '"\\\r\n\0'):
            raise ValueError("the forced command cannot be quoted")
        if windows_executable is not None:
            executable = PureWindowsPath(windows_executable)
            path = str(executable)
            if (
                not executable.is_absolute()
                or not re.fullmatch(r"[a-zA-Z]:", executable.drive)
                or executable.suffix.lower() != WINDOWS_EXECUTABLE_SUFFIX
                or not re.fullmatch(
                    rf"node serve-job --key (?:{PAIRING_PROBE_PREFIX})?[0-9a-f]{{16}}",
                    serve_command,
                )
            ):
                raise ValueError("the forced command cannot be quoted")
            # cmd and PowerShell can both invoke an unquoted executable with this alphabet.
            if not re.fullmatch(r"[a-zA-Z0-9\\/._-]+", path[len(executable.drive) :]):
                raise ValueError("the forced command path contains spaces or special characters")
            serve_command = f"{path} {serve_command}"
        comment = f"{KEY_PRIMARY}{primary} {KEY_COMMENT}" if primary else KEY_COMMENT
        return f'command="{serve_command}",{KEY_RESTRICTIONS} {fields[0]} {fields[1]} {comment}'

    @classmethod
    def ensure_key(cls) -> str | None:
        """Creates the key pair on first use, and a missing `.pub` file from its private key.

        Returns:
            Optional[str]: The public key's text, or None if `ssh-keygen` failed. A private key
            that is there is never replaced: every paired node trusts it.
        """
        key = cls.key_path()
        if text := cls._public_text(key):
            return text
        key.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        # One caller at a time, the launcher's `ensure_key` included, which locks the same file.
        with key.with_name(f".{KEY_NAME}.lock").open("a", encoding="utf-8") as held:
            FileLock.lock(held)
            try:
                return cls._public_text(key) or cls._make_key(key)
            finally:
                FileLock.unlock(held)

    @staticmethod
    def _public_text(key: Path) -> str | None:
        """The text of the `.pub` file beside a private key that is there; None unless its key is whole."""
        try:
            text = Path(f"{key}.pub").read_text(encoding="utf-8").strip() if key.is_file() else ""
        except (FileNotFoundError, UnicodeDecodeError):
            return None
        return text if NodePairing._whole_key(text.split()) else None

    @staticmethod
    def _whole_key(fields: list[str]) -> bool:
        """Whether a public key line names its type and holds the whole key.

        An SSH key is a row of strings, each behind its length, the type first: a cut one does not add up.
        """
        if len(fields) < MIN_KEY_FIELDS:
            return False
        try:
            data = base64.b64decode(fields[1], validate=True)
        except ValueError:
            return False
        parts: list[bytes] = []
        at = 0
        while at + 4 <= len(data):
            end = at + 4 + int.from_bytes(data[at : at + 4], "big")
            parts.append(data[at + 4 : end])
            at = end
        return at == len(data) and len(parts) >= MIN_KEY_FIELDS and parts[0] == fields[0].encode()

    @classmethod
    def _make_key(cls, key: Path) -> str | None:
        """Makes what is missing of the pair in a folder of its own and moves it in whole. Locked."""
        public = Path(f"{key}.pub")
        with tempfile.TemporaryDirectory(prefix=f".{KEY_NAME}.", dir=key.parent) as folder:
            made = Path(folder) / KEY_NAME
            made_public = Path(f"{made}.pub")
            fresh = not key.is_file()
            # An empty passphrase: a key that has one fails here instead of asking for it.
            argv = (
                ["-q", "-t", "ed25519", "-N", "", "-C", KEY_COMMENT, "-f", str(made)]
                if fresh
                else ["-y", "-P", "", "-f", str(key)]
            )
            if fresh:
                public.unlink(missing_ok=True)
            result = subprocess.run(
                ["ssh-keygen", *argv], capture_output=True, text=True, check=False
            )
            if result.returncode != 0:
                return None
            if fresh:
                made.replace(key)
            else:
                fields = result.stdout.split()
                if len(fields) < MIN_KEY_FIELDS:
                    return None
                made_public.write_text(f"{fields[0]} {fields[1]} {KEY_COMMENT}\n", encoding="utf-8")
            made_public.replace(public)
        return cls._public_text(key)

    @classmethod
    def host_alias(cls, node_id: str) -> str:
        """Args: node_id: The node's stable id.

        Returns:
            str: The name its host key is stored under. The key is pinned to the node, not to an
            address: a different machine answering at the same address later is refused, and the
            same node at a new address is not.
        """
        return f"ragon-node-{node_id}"

    @classmethod
    def ssh_options(
        cls, record: dict[str, Any], accept_new: bool = False, *, known_hosts: Path | None = None
    ) -> list[str]:
        """Builds the SSH options for a paired node.

        Args:
            record: A paired node's record.
            accept_new: True only when the node's host key is first stored.
            known_hosts: A private provisional pin file when verifying a push.

        Returns:
            List[str]: The options every connection to that node uses.
        """
        pushed = record.get("paired_by_push")
        # A request-approved peer gets the same refusal of user and global SSH settings.
        strict = PAIRING_REQUEST in record
        hosts = known_hosts if known_hosts is not None else cls.known_hosts()
        return [
            *(
                [
                    "-F",
                    "none",
                    "-o",
                    "ControlPath=none",
                    "-o",
                    "GlobalKnownHostsFile=none",
                    "-o",
                    "UpdateHostKeys=no",
                    "-o",
                    "PreferredAuthentications=publickey",
                    "-o",
                    "IdentityAgent=none",
                    "-o",
                    "ClearAllForwardings=yes",
                ]
                if pushed
                else [
                    "-F",
                    "none",
                    "-o",
                    "GlobalKnownHostsFile=none",
                    "-o",
                    "UpdateHostKeys=no",
                    "-o",
                    "IdentityAgent=none",
                    "-o",
                    "PreferredAuthentications=publickey",
                ]
                if strict
                else []
            ),
            *cls.identity_options(cls.key_path()),
            "-p",
            str(record.get("ssh_port") or 22),
            "-o",
            "BatchMode=yes",
            "-o",
            f'UserKnownHostsFile="{hosts}"' if pushed else f"UserKnownHostsFile={hosts}",
            "-o",
            f"HostKeyAlias={cls.host_alias(record['node'])}",
            "-o",
            f"StrictHostKeyChecking={'accept-new' if accept_new and not strict else 'yes'}",
            "-o",
            "ConnectTimeout=10",
        ]

    @classmethod
    def identity_options(cls, identity: Path) -> list[str]:
        """Return the options that make ssh offer this one key and no other.

        Every ssh call of pairing uses them: with many keys in an agent, sshd's MaxAuthTries ends
        the login ("Too many authentication failures") before the right key or the password
        prompt is reached.

        Args:
            identity: The private key to offer.

        Returns:
            List[str]: `-i <identity> -o IdentitiesOnly=yes`.
        """
        return ["-i", str(identity), "-o", "IdentitiesOnly=yes"]

    @classmethod
    def ssh_config(cls, host: str) -> tuple[str | None, Path]:
        """Return the user and the key `~/.ssh/config` gives a host, as `ssh -G <host>` resolves them.

        Args:
            host: The name or address as it will be given to ssh.

        Returns:
            tuple[str | None, Path]: The user ssh -G names (None if it names none or fails), and
            the first identity file it names that exists, else `~/.ssh/id_ed25519`.
        """
        try:
            result = subprocess.run(
                ["ssh", "-G", host], capture_output=True, text=True, timeout=10, check=False
            )
            lines = result.stdout.splitlines() if result.returncode == 0 else []
        except (OSError, subprocess.TimeoutExpired):
            lines = []
        resolved: dict[str, list[str]] = {}
        for line in lines:
            key, _, value = line.strip().partition(" ")
            if value.strip():
                resolved.setdefault(key, []).append(value.strip())
        identities = (Path(value).expanduser() for value in resolved.get("identityfile", []))
        identity = next(
            (path for path in identities if path.is_file()), Path.home() / DEFAULT_IDENTITY
        )
        return next(iter(resolved.get("user", [])), None), identity

    @classmethod
    def permission_hint(cls, error: str, user: str) -> str:
        """Return a hint naming the user tried when a login failed with "Permission denied".

        Args:
            error: The login's standard error.
            user: The account that was tried.

        Returns:
            str: The hint as a line, or "" for any other failure.
        """
        if PERMISSION_DENIED not in error.lower():
            return ""
        return f"💡 The login as {user!r} was refused. If the account there has another name, give it with --user.\n"

    # How long a browse that does not show the node is repeated before the node is reported off
    # the network, and how long an answer is reused by the same process (a lane probe and the ssh
    # it then runs would otherwise browse twice for one node).
    resolve_wait_s: float = 60.0
    resolve_reuse_s: float = 30.0
    _resolved: ClassVar[dict[str, Any]] = {}

    @classmethod
    def resolve(
        cls, record: dict[str, Any], *, store: bool = True, wait_s: float | None = None
    ) -> str | None:
        """The address a paired node answers at now.

        The pairing is with the node's id, and DHCP moves addresses (spec §6.1, tier 4): a browse
        looks for the id, and the address in that answer is used; the record remembers it for
        display only. **A remembered address is never connected to.** A browse that does not show
        the node (nothing answering, or other nodes answering and this one not) is repeated for up
        to `resolve_wait_s`; then the node is reported off the network, and its old address, which
        may belong to another machine by now, is left alone. The user's rule: never use
        an address, always resolve; when the network does not answer, retry for a minute, then
        refuse. That day a lane had been lost for a night because the remembered address was used
        directly after the node's lease had moved.

        Args:
            record: The paired node's record. One with `address_fixed` set (an address given by
                hand, such as a QSFP link's) is used as it is.
            store: Keep the name the node has now in its record, and drop an address that an older
                version stored there. False leaves the record and its file as they are.
            wait_s: Seconds the caller has for all of this, the last browse included; None looks for
                `resolve_wait_s` and lets each browse end.

        Returns:
            Optional[str]: The address to connect to, or None when the node is not on the network.
        """
        node_id = record["node"]
        look_s = cls.resolve_wait_s if wait_s is None else wait_s
        deadline = time.monotonic() + look_s
        if store:
            cls._drop_stored_address(record)
        settled = cls._overlay_address(record) or cls._reused(node_id)
        if record.get("address_fixed") or settled is not None:
            return record["address"] if record.get("address_fixed") else settled
        address: str | None = None
        attempts = 0
        while True:
            attempts += 1
            if wait_s is None:
                node = cls._advertised(node_id)
            else:
                node = cls._advertised(node_id, max(0.0, deadline - time.monotonic()))
            if node is not None:
                address = node["address"]
                if store:
                    cls._refresh_name(record, node.get("name"))
            if address is not None or time.monotonic() >= deadline:
                break
            if attempts == 1:
                print(
                    f"⏳ {record.get('name') or node_id} is not answering on the network yet; "
                    f"looking for it for up to {look_s:.0f} s...",
                    flush=True,
                )
            time.sleep(min(2.0, max(0.0, deadline - time.monotonic())))
        cls._resolved[node_id] = {
            "address": address,
            "until": time.monotonic() + cls.resolve_reuse_s,
        }
        return address

    @classmethod
    def _advertised(cls, node_id: str, within: float | None = None) -> dict[str, str] | None:
        found = (
            NodeBrowser.browse()
            if within is None
            else NodeBrowser.browse(timeout=min(within, BROWSE_S))
        )
        return next((node for node in found if node.get("node") == node_id), None)

    @classmethod
    def model_probe_addresses(cls, node_ids: list[str]) -> dict[str, list[str]]:
        """Find numeric monitor candidates in preference order, with one LAN browse per batch.

        Args:
            node_ids: Paired node IDs whose last responding model socket failed or is unknown.

        Returns:
            At most one fixed socket or an overlay and a LAN socket per paired ID.
        """
        from dreamference.node.node_model_probe import PairedModelTrust

        loaded = {
            node: item
            for node in node_ids
            if (item := cls._monitor_record_with_stamp(node)) is not None
        }
        records = {node: item[0] for node, item in loaded.items()}
        ports = {
            node: port
            for node, (_, stamp) in loaded.items()
            if (port := PairedModelTrust.enrolled_port(node, stamp)) is not None
        }
        names = {}
        for node, record in records.items():
            field = "address" if record.get("address_fixed") else "overlay_name"
            name = record.get(field)
            if isinstance(name, str) and cls.is_overlay_name(name):
                names[node] = name
        overlay = cls._monitor_overlay_peers(set(names.values())) if names else {}
        discover = {node for node, record in records.items() if not record.get("address_fixed")}
        lan = cls._monitor_lan_sockets(discover, ports) if discover else {}

        candidates = {}
        for node, record in records.items():
            port = ports.get(node, DEFAULT_MODEL_PORT)
            host = record.get("address")
            fixed = cls._model_socket(host, port)
            if (
                fixed is None
                and record.get("paired_by_push")
                and isinstance(host, str)
                and node not in names
                and not cls._is_address(host)
            ):
                fixed = cls._pushed_hostname_socket(host, port)
            address = overlay.get(names[node]) if node in names else None
            preferred = cls._model_socket(address, port, overlay=True)
            endpoints = (
                (fixed, preferred) if record.get("address_fixed") else (preferred, lan.get(node))
            )
            candidates[node] = list(dict.fromkeys(ep for ep in endpoints if ep))
        return candidates

    @classmethod
    def monitor_ssh_routes(cls, node_ids: list[str], *, lookup: bool) -> dict[str, dict[str, Any]]:
        """What the node monitor needs to ask paired nodes for `monitor-status`.

        The options pin each node's host key to its id, so an address that moved to another machine
        is refused by ssh.

        Args:
            node_ids: Paired node IDs.
            lookup: Also find where the nodes are now, with one LAN browse for all of them. The
                monitor charges it to each node's hourly allowance.

        Returns:
            dict[str, dict[str, Any]]: `options`, `user` and the numeric `hosts` by node; no hosts
            without `lookup`. A node whose record is missing or damaged is absent.
        """
        found = cls.model_probe_addresses(node_ids) if lookup else {}
        routes = {}
        for node in node_ids:
            record = cls._monitor_record(node)
            if record is None or not isinstance(record.get("user"), str) or not record["user"]:
                continue
            hosts = (item.rpartition(":")[0].strip("[]") for item in found.get(node, []))
            routes[node] = {
                "options": cls.ssh_options(record),
                "user": record["user"],
                "hosts": list(dict.fromkeys(hosts)),
            }
        return routes

    @classmethod
    def _monitor_record(cls, node_id: str) -> dict[str, Any] | None:
        loaded = cls._monitor_record_with_stamp(node_id)
        return loaded[0] if loaded is not None else None

    @classmethod
    def _monitor_record_with_stamp(cls, node_id: str) -> tuple[dict[str, Any], list[int]] | None:
        try:
            path = cls.record_path(node_id)
            flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
            with os.fdopen(os.open(path, flags), "r", encoding="utf-8") as handle:
                info = os.fstat(handle.fileno())
                if not stat.S_ISREG(info.st_mode):
                    return None
                record = json.loads(handle.read())
        except (OSError, ValueError):
            return None
        if not isinstance(record, dict) or record.get("node") != node_id or not record.get("name"):
            return None
        return record, [info.st_dev, info.st_ino, info.st_ctime_ns]

    @classmethod
    def _monitor_lan_sockets(
        cls, node_ids: set[str], ports: dict[str, int] | None = None
    ) -> dict[str, str]:
        sockets = {}
        enrolled = ports or {}
        adverts = NodeBrowser.browse(merge=False, local_only=True)

        def _advert_rank(item: dict[str, str]) -> tuple[bool, int]:
            expected = enrolled.get(item.get("node", ""))
            mismatch = expected is not None and str(expected) != str(item.get("port", ""))
            return mismatch, NodeBrowser.rank(item["address"])

        for advert in sorted(adverts, key=_advert_rank):
            node = advert.get("node")
            if node is None or node not in node_ids or node in sockets:
                continue
            endpoint = cls._model_socket(advert.get("address"), advert.get("port"))
            if endpoint:
                sockets[node] = endpoint
        return sockets

    @classmethod
    def _monitor_overlay_peers(cls, names: set[str]) -> dict[str, str]:
        # NetBird's local daemon already has the peer map. Do not send a DNS query.
        try:
            result = subprocess.run(
                ["netbird", "--daemon-addr", "unix:///var/run/netbird.sock", "status", "--json"],
                capture_output=True,
                timeout=2,
                check=True,
            )
            peers = json.loads(result.stdout)["peers"]["details"]
        except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
            return {}
        if not isinstance(peers, list):
            return {}
        wanted = {name.lower().rstrip("."): name for name in names}
        return {
            wanted[name]: peer["netbirdIp"]
            for peer in peers
            if isinstance(peer, dict)
            and isinstance(fqdn := peer.get("fqdn"), str)
            and (name := fqdn.lower().rstrip(".")) in wanted
            and isinstance(peer.get("netbirdIp"), str)
        }

    @classmethod
    def _pushed_hostname_socket(cls, host: str, port: int) -> str | None:
        # Keep the same address allowlist as numeric monitor targets.
        from dreamference.node.node_push_session import HOSTNAME

        if not HOSTNAME.fullmatch(host):
            return None
        try:
            addresses = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        except OSError:
            return None
        for family, _, _, _, sockaddr in addresses:
            address = sockaddr[0]
            if not isinstance(address, str):
                continue
            if family == socket.AF_INET6 and isinstance(scope := sockaddr[-1], int) and scope:
                address += f"%{scope}"
            if endpoint := cls._model_socket(address, port):
                return endpoint
        return None

    @classmethod
    def _model_socket(cls, address: object, port: object, *, overlay: bool = False) -> str | None:
        if (
            not isinstance(address, str)
            or not isinstance(port, (str, int))
            or isinstance(port, bool)
        ):
            return None
        try:
            ip = ipaddress.ip_address(address)
            number = int(port)
            if not 0 < number <= MAX_TCP_PORT:
                return None
            if isinstance(ip, ipaddress.IPv4Address):
                if overlay:
                    from dreamference.remote.remote_enrolment import OVERLAY_RANGE

                    allowed = ip in OVERLAY_RANGE
                else:
                    allowed = ip.packed.startswith(MONITOR_LAN_PREFIXES)
                return f"{ip}:{number}" if allowed else None
            if not overlay:
                return cls._model_ipv6_socket(ip, number)
        except (OSError, ValueError):
            return None
        return None

    @classmethod
    def _model_ipv6_socket(cls, ip: ipaddress.IPv6Address, port: int) -> str | None:
        interface = ip.scope_id
        if ip.is_link_local and interface:
            if interface.isascii() and interface.isdecimal():
                index = int(interface)
            else:
                index = socket.if_nametoindex(interface)
            if 0 < index <= MAX_INTERFACE_INDEX:
                address = str(ip).split("%", 1)[0]
                return f"[{address}%{index}]:{port}"
        if ip in MONITOR_ULA and interface is None:
            return f"[{ip}]:{port}"
        return None

    @classmethod
    def _drop_stored_address(cls, record: dict[str, Any]) -> None:
        """Rewrites a record that still carries an address, without it (a fixed one stays).

        The owner's rule (2026-10-10): an address is never stored for a node; the node id is
        browsed for at use time. Records written before carry one.

        Args:
            record: The paired node's record, changed in place.
        """
        if record.get("address_fixed") or record.pop("address", None) is None:
            return
        cls._update(record)  # `_save` leaves the address out

    @classmethod
    def _refresh_name(cls, record: dict[str, Any], name: str | None) -> None:
        """Takes the name the node advertises now, so a renamed node stays paired.

        Args:
            record: The paired node's record, changed in place.
            name: The name the browse showed for the node's id.
        """
        if name and name != record.get("name"):
            record["name"] = name
            cls._update(record, "name")

    @classmethod
    def _update(cls, record: dict[str, Any], *fields: str) -> bool:
        """Saves these fields of a record, unless its node was removed or paired again meanwhile.

        All else stays as it is on disk by now, and the record given takes it: another command may
        have saved a new SSH port since that record was read. A failed repeat pairing may have
        brought a new wipe token; what was confirmed under the token before no longer holds.

        Args:
            record: The paired node's record, changed in place.
            fields: The names of what the caller changed in it.

        Returns:
            bool: The record was saved.
        """
        with cls.node_lock(record["node"]):
            now = cls.stored(record["node"])
            if now is None or not cls.same_pairing(now, record):
                return False
            if now.get("wipe_token") != record.get("wipe_token"):
                for ended in (UNPAIR_CONFIRMED, WIPE_CONFIRMED):
                    record.pop(ended, None)
            now.update({key: record[key] for key in fields if key in record})
            if not now.get("address_fixed"):
                now.pop(ADDRESS_KEY, None)
            cls._save(now)
            # A request to another account of the node stays one to that account.
            record.update({**now, "user": record.get("user", now.get("user"))})
        return True

    @classmethod
    def overlay_domain(cls) -> str:
        """The remote-access overlay's DNS domain (imported late: `remote` imports this package).

        Returns:
            str: The overlay's DNS domain.
        """
        from dreamference.remote.remote_settings import OVERLAY_DOMAIN

        return OVERLAY_DOMAIN

    @classmethod
    def _reused(cls, node_id: str) -> str | None:
        known = cls._resolved.get(node_id)
        if known is not None and time.monotonic() < known["until"]:
            return known["address"]
        return None

    @classmethod
    def _overlay_address(cls, record: dict[str, Any]) -> str | None:
        # A node reached through remote access has a name in the overlay's DNS and no mDNS advert
        # on this LAN to browse for: the name is resolved afresh each time (a name, never an
        # address), and a browse stays the fallback for a node that is on the LAN as well.
        overlay = record.get("overlay_name")
        return str(overlay) if overlay and cls._name_resolves(overlay) else None

    @classmethod
    def is_overlay_name(cls, host: str) -> bool:
        """Whether a name is in the overlay's domain.

        Args:
            host: A name as typed or connected to.

        Returns:
            bool: True for a machine reached through remote access.
        """
        return host.lower().rstrip(".").endswith("." + cls.overlay_domain())

    @classmethod
    def _name_resolves(cls, name: str) -> bool:
        try:
            return bool(socket.getaddrinfo(name, 22, type=socket.SOCK_STREAM))
        except (OSError, UnicodeError):
            return False

    @classmethod
    def forget_resolved(cls) -> None:
        """Drops the addresses this process has resolved, so the next connection browses again."""
        cls._resolved.clear()

    @classmethod
    def check_older_pairings(cls) -> None:
        """Checks every pairing of an older release that is not checked yet, one node after another.

        Run once when the primary's service starts. A node that does not answer is left as it is.
        """
        for record in cls.paired():
            with contextlib.suppress(LookupError, OSError):
                cls.check_old_pairing(record, timeout=START_CHECK_TIMEOUT)

    @classmethod
    def check_old_pairing(
        cls,
        record: dict[str, Any],
        request: str = "",
        timeout: float = CHECK_TIMEOUT,
        *,
        wait_s: float | None = None,
    ) -> None:
        """Checks a pairing that an older release saved, once, before anything else goes to it.

        The node is asked for its id first. One that does not answer stays paired, and is asked
        again before the next request; another machine's answer leaves the pairing not confirmed.
        `check_older_pairings` asks all of them when the primary's service starts.

        Args:
            record: The paired node's record.
            request: What is to be sent; empty for something that is not a `serve-job` request.
            timeout: Seconds after which a node that says nothing counts as offline.
            wait_s: Seconds for finding the node and its answer together, in place of `timeout`.

        Raises:
            LookupError: It is not to be sent. The record that was asked may also be gone or
                replaced by now.
        """
        if request.split(" ")[0] in UNCHECKED_REQUESTS:
            return
        stored = cls.stored(record["node"])
        if stored is None or not KeyAccounts.unchecked(stored):
            return
        name = record.get("name") or record["node"]
        if stored.get(UNCONFIRMED) is not True:
            if not KeyAccounts.same_way(record, stored):  # read before the node was paired again
                raise LookupError(CHANGED.format(name=name))
            if wait_s is not None:
                deadline = time.monotonic() + wait_s
                if cls.resolve(record, wait_s=wait_s) is None:
                    raise LookupError(f"{name} is not on the network")
                timeout = max(0.0, deadline - time.monotonic())  # `run` reuses what was found
            answer = cls.run(record, INFO_OPERATION, timeout=timeout)
            now = cls.stored(record["node"])
            if now is None or not cls._still(now, stored):
                raise LookupError(CHANGED.format(name=name))
            if not KeyAccounts.unchecked(now):
                return
            if now.get(UNCONFIRMED) is not True:
                raise LookupError(
                    f"{name} was paired by an older release and does not answer the check that "
                    f"is due before anything is sent to it: {(answer.stderr or '').strip()[-200:]}"
                )
        raise LookupError(
            f"the pairing of {name} is not confirmed: another machine answered through its key. "
            f"Pair it again: ragon-admin node add {name}"
        )

    @classmethod
    def _still(cls, now: dict[str, Any], asked: dict[str, Any]) -> bool:
        """Tells whether a record is the one that was asked, and its account has the key as then."""
        same = (TOKEN, UNPAIR_CONFIRMED, WIPE_CONFIRMED)
        return KeyAccounts.same_way(now, asked) and all(now.get(k) == asked.get(k) for k in same)

    @classmethod
    def _question(cls, record: dict[str, Any]) -> tuple[dict[str, Any], str] | None:
        """What an `info` request over `record` checks: the stored record, and the key it uses.

        None when nothing is to be checked. A repeat pairing asks through a record of its own, and
        its answer says nothing about the earlier one.
        """
        stored = cls.stored(record["node"])
        if stored is None or not KeyAccounts.unchecked(stored) or stored.get(UNCONFIRMED) is True:
            return None
        return (stored, cls._public_key()) if KeyAccounts.same_way(record, stored) else None

    @classmethod
    def _public_key(cls) -> str:
        try:
            return Path(f"{cls.key_path()}.pub").read_text(encoding="utf-8")
        except (OSError, ValueError):
            return ""

    @classmethod
    def _settle(
        cls,
        question: tuple[dict[str, Any], str] | None,
        answer: subprocess.CompletedProcess,
        trust: "PairedModelTrust | None" = None,
    ) -> subprocess.CompletedProcess:
        """Takes the `info` answer of an unchecked pairing as its check.

        Args:
            question: What was asked (`_question`), from before the request.
            answer: What the node answered to `info`.
            trust: What has just enrolled the node's model port from the same answer.

        Returns:
            subprocess.CompletedProcess: The answer; a failure when it is not the node's own or the
            record is not the one that was asked any more, so nobody acts on it.
        """
        if question is None:
            return answer
        asked, key = question
        node_id, said = asked["node"], None
        if answer.returncode == 0:
            line = next((one for one in answer.stdout.splitlines() if one.startswith("{")), "")
            with contextlib.suppress(ValueError):
                said = json.loads(line).get("node")
        own = said == node_id
        with cls.node_lock(node_id):
            now = cls.stored(node_id)
            if now is None or not cls._still(now, asked) or cls._public_key() != key:
                why = CHANGED.format(name=asked.get("name") or node_id)
                return subprocess.CompletedProcess(answer.args, 255, "", why)
            # Of two checks at one time the first one that proves something counts.
            open_yet = KeyAccounts.unchecked(now) and now.get(UNCONFIRMED) is not True
            if open_yet and (own or KeyAccounts.another_machine(said, node_id)):
                cls._save_check(now, answer, trust, own)
        if own:
            return answer
        why = (answer.stderr or "").strip() or "the answer does not carry the node's id"
        return subprocess.CompletedProcess(answer.args, 255, "", why)

    @classmethod
    def _save_check(
        cls,
        record: dict[str, Any],
        answer: subprocess.CompletedProcess,
        trust: "PairedModelTrust | None",
        own_id: bool,
    ) -> None:
        """Saves what the check of an older pairing found, with the node's lock held."""
        cls._save({**record, CHECKED if own_id else UNCONFIRMED: True})
        if own_id and trust is not None:
            trust.record_saved(answer)

    @classmethod
    def ssh_command(
        cls,
        record: dict[str, Any],
        request: str,
        *,
        known_hosts: Path | None = None,
        wait_s: float | None = None,
    ) -> list[str]:
        """Builds the SSH command for a paired node.

        Args:
            record: A paired node's record.
            request: What to ask `serve-job` for, sent as `SSH_ORIGINAL_COMMAND`.
            known_hosts: A private provisional pin file when verifying a push.
            wait_s: Seconds for finding the node; None looks for as long as `resolve` does.

        Returns:
            List[str]: The argv, to the address the node answers at now (`resolve`).

        Raises:
            LookupError: The node is not on the network; its remembered address was not tried. Or
                the request has to wait for `check_old_pairing`.
        """
        bounded: dict[str, Any] = {} if wait_s is None else {"wait_s": wait_s}
        if known_hosts is None:  # a private pin file is a pairing of now
            cls.check_old_pairing(record, request, **bounded)
        address = cls.resolve(record, **bounded)
        if address is None:
            raise LookupError(
                f"{record.get('name') or record['node']} is not on the network: no node answering a "
                f"browse carries its id, so no address was tried."
            )
        options = cls.ssh_options(record, known_hosts=known_hosts)
        if request.partition(" ")[0] in ("model-receive", "model-sync-v2", "adapter-receive"):
            # Detect a lost SSH transport without imposing a deadline on a healthy copy.
            options.extend(["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
        return ["ssh", *options, f"{record['user']}@{address}", request]

    @classmethod
    def record_path(cls, node_id: str) -> Path:
        """Args: node_id: The node's stable id.

        Returns:
            Path: Where its record is kept.

        Raises:
            ValueError: If `node_id` is not a node id.
        """
        if not NODE_ID.fullmatch(node_id):
            raise ValueError(f"{node_id!r} is not a node id")
        return cls.nodes_dir() / f"{node_id}.json"

    @classmethod
    def removal_path(cls, node_id: str) -> Path:
        """Returns where a node is kept while its removal is not finished."""
        path = cls.record_path(node_id)
        return path.parent / REMOVED_FOLDER / path.name

    @classmethod
    @contextlib.contextmanager
    def node_lock(cls, node_id: str) -> Iterator[None]:
        """Serializes what gives a node something with what takes it away.

        Under it a certificate is signed, sent or revoked, a pairing published or removed. Only the
        send of a certificate asks the node inside it, within its own time limit. Nothing in it
        waits for the locks of the advisor stage: a removal takes those first
        (`LinkAuthorization`). A thread that holds it passes it again.
        """
        from dreamference.config.file_lock import FileLock

        path = cls.record_path(node_id).with_name(f".{node_id}.lock")
        held: set[Path] = cls._node_locks.__dict__.setdefault("held", set())
        if path in held:
            yield
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+b") as lock:
            FileLock.lock(lock)
            held.add(path)
            try:
                yield
            finally:
                held.discard(path)

    @classmethod
    @contextlib.contextmanager
    def member_lock(cls, node_id: str, *, wait: bool = True) -> Iterator[None]:
        """Held by whoever gives a node its membership, ends it, or follows up its removal.

        Unlike `node_lock` it is held while the node is asked. It is taken first, before the
        account database, the known-hosts lock and `node_lock`, and it is not reentrant.

        Args:
            node_id: The node's stable id.
            wait: Block until it is free.

        Raises:
            BlockingIOError: `wait` is False and another one holds it.
        """
        from dreamference.config.file_lock import FileLock

        path = cls.record_path(node_id).with_name(f".{node_id}.member.lock")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+b") as lock:
            FileLock.lock(lock, wait=wait)
            yield

    @staticmethod
    def same_pairing(one: dict[str, Any] | None, other: dict[str, Any] | None) -> bool:
        """Tells whether two records, or a record and a removal entry, are of one pairing.

        Records of an earlier release have no `membership`; they equal only each other.
        """
        return KeyAccounts.same_pairing(one, other)

    @classmethod
    def stored(cls, node_id: str) -> dict[str, Any] | None:
        """Returns the node's record as it is on disk; None without a readable one."""
        return cls._stored_at(cls.record_path(node_id))

    @staticmethod
    def _stored_at(path: Path) -> dict[str, Any] | None:
        try:
            found = json.loads(path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return None
        return found if isinstance(found, dict) else None

    @classmethod
    def leaving(cls, record: dict[str, Any]) -> bool:
        """Tells whether the removal of this very pairing has begun."""
        return cls.removal_begun(record) is not None

    @classmethod
    def removal_begun(cls, record: dict[str, Any]) -> str | None:
        """Returns the id of the last attempt to remove this very pairing; None without one."""
        removal = cls._stored_at(cls.removal_path(record["node"]))
        if removal is None or not cls.same_pairing(removal, record):
            return None
        return str(removal.get("removal", ""))

    @classmethod
    def settle(cls, node_id: str) -> None:
        """Finishes a publication that stopped between the record and the old removal's entry."""
        with cls.node_lock(node_id):
            record = cls.stored(node_id)
            if record is not None and not cls.leaving(record):
                cls.removal_path(node_id).unlink(missing_ok=True)

    @staticmethod
    def _imported_placeholder(record: dict[str, Any] | None, node_id: str) -> bool:
        return bool(
            record
            and record.get("imported") is True
            and record.get("node") == node_id
            and isinstance(record.get("name"), str)
            and record["name"]
            and record.keys() <= {"node", "name", "address", "imported", UNCONFIRMED}
        )

    @classmethod
    def is_member(cls, node_id: str) -> bool:
        """Tells whether a node is paired and not being removed; stable under its `node_lock`.

        A record that is there only because the node may have the key makes no member: nobody has
        confirmed which machine that is, so it gets no certificate.
        """
        if not cls.record_path(node_id).is_file() or cls.removal_path(node_id).is_file():
            return False
        record = cls.stored(node_id) or {}
        return (
            not cls._imported_placeholder(record, node_id)
            and KeyAccounts.own_state(record) == CONFIRMED
        )

    @classmethod
    def publish(cls, record: dict[str, Any], *, confirmed: bool = True) -> None:
        """Saves a new pairing. It ends a removal that was still open for the node's last one.

        Args:
            record: The pairing record. It says from now on that this release paired the node, so
                a backup never has to guess it.
            confirmed: The node answered through the new key. Until then an open removal stays,
                and so does the record of an earlier pairing; this one waits.

        The record given gets its `membership` here; publishing it again keeps that.
        """
        from dreamference.node.old_way_nodes import OLD_WAY

        record[OLD_WAY] = False
        record.setdefault(MEMBERSHIP, uuid.uuid4().hex)
        if confirmed:
            record.pop(UNCONFIRMED, None)
            record.pop("keep_host_pin", None)
        node = record["node"]
        with cls.node_lock(node):
            removal = cls.removal_path(node)
            if confirmed:
                cls._take_over_accounts(record)
            if confirmed or (
                not removal.is_file()
                and (
                    (earlier := cls.stored(node)) is None
                    or cls._imported_placeholder(earlier, node)
                )
            ):
                cls._save(record)
                removal.unlink(missing_ok=True)

    @classmethod
    def _take_over_accounts(cls, record: dict[str, Any]) -> None:
        """Has a new pairing name each other account of the node that may still have the key."""
        node_id, others = record["node"], KeyAccounts.others(record)
        for entry in (cls.stored(node_id), cls._stored_at(cls.removal_path(node_id))):
            others = {**(KeyAccounts.may_have(entry) if entry is not None else {}), **others}
        others.pop(str(record.get("user")), None)
        record.pop(OTHER_ACCOUNTS, None)
        if others:
            record[OTHER_ACCOUNTS] = others

    @classmethod
    def _note_accounts(
        cls, node_id: str, event: Callable[[dict[str, Any]], dict[str, Any]]
    ) -> None:
        """Applies an event of `KeyAccounts` to the node's record and to its open removal."""
        from dreamference.node.removed_nodes import RemovedNodes

        with cls.node_lock(node_id):
            for path, save in (
                (cls.record_path(node_id), cls._save),
                (cls.removal_path(node_id), RemovedNodes._write),
            ):
                entry = cls._stored_at(path)
                if entry is not None and (now := event(entry)) != entry:
                    save(now)

    @classmethod
    def _note_taken_back(cls, record: dict[str, Any]) -> None:
        """Notes that the node said that the record's account does not have the key any more."""
        cls._note_accounts(record["node"], lambda entry: KeyAccounts.taken_back(entry, record))

    @classmethod
    def _account_noted(cls, record: dict[str, Any]) -> bool:
        """Tells whether the entry of another account's pairing names the record's account."""
        entries = (
            cls.stored(record["node"]),
            cls._stored_at(cls.removal_path(record["node"])),
        )
        return any(each and record.get("user") in KeyAccounts.others(each) for each in entries)

    @classmethod
    @contextlib.contextmanager
    def others_asked(cls, record: dict[str, Any], timeout: float) -> Iterator[None]:
        """Has the node's other accounts drop this machine's key while the body asks the first one.

        One that cannot be reached so keeps nobody from being asked, nor takes the others' time.
        All have ended when this does.

        Args:
            record: The node's record, or its removal; it loses each account that has dropped it.
            timeout: Seconds for each of them.
        """
        gone: list[str] = []

        def ask(there: dict[str, Any]) -> None:
            if cls.confirmed(cls.run(there, "unpair", timeout=timeout), UNPAIRED):
                with contextlib.suppress(OSError):  # not noted: it is asked again
                    cls._note_taken_back(there)
                    gone.append(there["user"])

        threads = [
            threading.Thread(target=ask, args=({**record, "user": user},), daemon=True)
            for user in KeyAccounts.others(record)
        ]
        for thread in threads:
            thread.start()
        try:
            yield
        finally:
            for thread in threads:
                thread.join()
            others = KeyAccounts.others(record)
            left = {user: attempt for user, attempt in others.items() if user not in gone}
            record.pop(OTHER_ACCOUNTS, None)
            if left:
                record[OTHER_ACCOUNTS] = left

    @staticmethod
    def accounts_said(before: dict[str, Any], now: dict[str, Any]) -> list[str]:
        """Says of each other account what is known since `before`, as parts of a sentence."""
        return [
            (ACCOUNT_KEPT if user in KeyAccounts.others(now) else ACCOUNT_GONE).format(user=user)
            for user in KeyAccounts.others(before)
        ]

    @classmethod
    def _keep_new_token(cls, record: dict[str, Any], earlier: dict[str, Any] | None) -> None:
        """Gives the record of an earlier pairing the wipe token that a new attempt brought.

        `node authorize` replaced the one that the same account had for this key, whatever becomes
        of the attempt; the key is there again, too. So this comes before the node is asked: an
        attempt that is cut off then leaves the token that counts. Another account's token is of no
        use: the earlier record's key opens its own account, which still has its own token.

        Args:
            record: The attempt.
            earlier: The record that was there before the key was authorised, or else the attempt's.
        """
        news = {key: record[key] for key in ("wipe_token", PAIRING_ID) if key in record}
        if news and earlier is not None and earlier.get("user") == record.get("user"):
            kept = {key: earlier[key] for key in ("wipe_token", PAIRING_ID) if key in earlier}
            cls._replace_token(earlier, {**kept, **news})

    @classmethod
    def _replace_token(cls, earlier: dict[str, Any], given: dict[str, Any]) -> None:
        """Sets the stored record's token and what was confirmed under it, if it is still `earlier`."""
        with cls.node_lock(earlier["node"]):
            kept = cls.stored(earlier["node"])
            if kept is None or not cls.same_pairing(kept, earlier):
                return
            for key in ("wipe_token", PAIRING_ID, UNPAIR_CONFIRMED, WIPE_CONFIRMED):
                kept.pop(key, None)
                if key in given:
                    kept[key] = given[key]
            cls._save(kept)

    @classmethod
    def _drop_unconfirmed(
        cls,
        record: dict[str, Any],
        earlier: dict[str, Any] | None = None,
        *,
        keep_pin: bool = False,
    ) -> None:
        """Ends a pairing the node did not confirm: its own record goes, an earlier pairing's stays.

        The host pin goes with the record: without one no command would name the node any more, and
        the pin would refuse the machine once it has another host key (#1962).

        The attempt's record stays too while another account that it names may have the key.
        Where the attempt's record is the only one, an advisor stage may still be set up with the
        node: that ends too. If it does not, the record stays, and `node remove` can end both. An
        open removal of the node's last pairing goes on, and ends that stage itself.

        Args:
            record: The attempt that failed.
            earlier: The record that was there before the key was authorised.
            keep_pin: As in `_end_unauthorized`.
        """
        node_id = record["node"]
        kept = cls.stored(node_id)
        removing = cls.removal_path(node_id).is_file()
        if kept is not None and cls.same_pairing(kept, earlier) and not removing:
            _say(f"The earlier pairing with {kept.get('name', node_id)} is kept.")
            return
        others = KeyAccounts.others(kept) if kept and cls.same_pairing(kept, record) else {}
        if others and not removing:
            for user in others:
                cls._say_account_kept({**record, "user": user})
            return

        def still_open() -> None:
            if cls.removal_path(record["node"]).is_file():
                raise OSError(REMOVAL_GOES_ON.format(name=record["name"]))
            cls._check_same(record)

        try:
            cls._drop_pairing(record, still_open, keep_pin=keep_pin)
        except OSError as error:
            _say(f"⚠️  {error}")

    @classmethod
    def _end_unconfirmed(
        cls,
        record: dict[str, Any],
        earlier: dict[str, Any] | None,
        there: dict[str, Any] | None = None,
        login: tuple["FleetSession", str, str] | None = None,
        known_hosts: Path | None = None,
        *,
        keep_pin: bool = False,
    ) -> None:
        """Ends an attempt whose key the node may have: its record goes once that key is gone.

        A slow node may be right and only late, and it still has the key. So the key is taken back
        first; when nobody confirms that, the record stays, to pair again or to remove the node.

        Args:
            record: The attempt that failed.
            earlier: The record that was there before the key was authorised. It needs the key.
            there: The record with the address that the attempt used, when the login gave one.
            login: The open login of the attempt, its `ragon-admin` and the key it authorised.
            known_hosts: The private pin file of a push.
            keep_pin: As in `_end_unauthorized`: the attempt takes back no pin that it did not add.
        """
        node_id = record["node"]
        own = cls.same_pairing(cls.stored(node_id), record)
        if not own or cls.removal_path(node_id).is_file():
            if cls._account_noted(record):  # the pairing that is kept is of another account
                if cls._key_taken_back(there or record, login, known_hosts):
                    cls._note_taken_back(record)
                else:
                    cls._say_account_kept(record)
            cls._drop_unconfirmed(record, earlier, keep_pin=keep_pin)
            return
        if not cls._key_taken_back(there or record, login, known_hosts):
            cls._say_kept(record)
            return
        cls._note_taken_back(record)
        cls._drop_unconfirmed(record, earlier, keep_pin=keep_pin)
        if cls.stored(node_id) is None:
            _say("The node has given the key back; pairing removed.")

    @staticmethod
    def _say_kept(record: dict[str, Any]) -> None:
        node_id = record["node"]
        _say(
            f"⚠️  {record['name']} may still have this machine's key, so the pairing is kept. "
            f"Pair it again, or end it: `ragon-admin node remove {node_id}`."
            f"{NodePairing.local_only_guidance(node_id)}"
        )

    @staticmethod
    def _say_account_kept(record: dict[str, Any]) -> None:
        _say(
            f"⚠️  The account {record['user']} on {record['name']} may still have this machine's key. "
            f"`ragon-admin node remove {record['node']}` has it dropped there too."
        )

    @classmethod
    def _publish_provisional(cls, record: dict[str, Any]) -> None:
        """Has the attempt on record from before its key is sent until the node answers through it.

        The node installs the key before it says so, and the connection can end in between. A record
        written only after that word would leave a key there that nobody here knows of. An earlier
        pairing's record, or an open removal, names the node already, and stays; it takes a note of
        the account unless it says already that this one may have the key.
        """
        record[UNCONFIRMED] = True
        cls.publish(record, confirmed=False)
        cls._note_accounts(record["node"], lambda entry: KeyAccounts.sent(entry, record))

    @classmethod
    @contextlib.contextmanager
    def _provisional(cls, record: dict[str, Any]) -> Iterator[None]:
        """As `_publish_provisional`. An attempt that is broken off says that its record stays."""
        cls._publish_provisional(record)
        try:
            yield
        except BaseException:
            kept = cls.stored(record["node"])
            if cls._account_noted(record):
                cls._say_account_kept(record)
            elif kept is not None and KeyAccounts.state(kept, str(record.get("user"))) == SENT:
                cls._say_kept(record)
            raise

    @classmethod
    def _end_unauthorized(
        cls,
        record: dict[str, Any],
        earlier: dict[str, Any] | None,
        login: tuple["FleetSession", str, str] | None = None,
        *,
        refused: bool,
        keep_pin: bool = False,
    ) -> None:
        """Ends an attempt for which `node authorize` did not report success.

        Args:
            record: The attempt.
            earlier: The record that was there before it.
            login: As in `_end_unconfirmed`.
            refused: The node certainly did not take the key (`_not_taken`).
            keep_pin: The host key was pinned before this attempt. It may be what refused the
                machine, and only a person may say that another one is right.
        """
        if not refused:
            there = dict(record, address=login[0].host, address_fixed=True) if login else None
            cls._end_unconfirmed(record, earlier, there, login)
            return
        with cls._pins_locked() as known_hosts, cls.node_lock(record["node"]):
            cls._note_not_taken(record, earlier)
            kept = cls.stored(record["node"])
            if not kept or not cls.same_pairing(kept, record) or KeyAccounts.may_have(kept):
                return
            try:
                if not keep_pin:
                    cls._drop_host_pin(known_hosts, record["node"])
                cls.record_path(record["node"]).unlink()
            except OSError as error:
                _say(f"⚠️  {error}")

    @classmethod
    def _note_not_taken(cls, record: dict[str, Any], earlier: dict[str, Any] | None) -> None:
        """Notes that this attempt left no key of its own at the node."""
        cls._note_accounts(
            record["node"], lambda entry: KeyAccounts.not_taken(entry, record, earlier)
        )

    @staticmethod
    def _not_taken(answer: subprocess.CompletedProcess) -> bool:
        """Tells whether a failed `node authorize` certainly left the node without the key.

        So it is when no login came about, or when the node ended the command by itself and did not
        say that the key is in place, which it does right after that. All else leaves it open.
        """
        if answer.returncode == SSH_FAILED:
            lines = (answer.stderr or "").strip().lower().splitlines()
            return any(
                line.startswith(NO_LOGIN)
                or (f": {PERMISSION_DENIED} (" in line and line.endswith(")."))
                for line in lines
            )
        ended = 0 < answer.returncode < SIGNAL_EXIT and answer.returncode != TIMED_OUT
        return ended and AUTHORISED not in (answer.stdout or "")

    @classmethod
    def _key_taken_back(
        cls,
        record: dict[str, Any],
        login: tuple["FleetSession", str, str] | None,
        known_hosts: Path | None = None,
    ) -> bool:
        """Has the node drop the key that it just took, over the open login first; True once gone."""
        from dreamference.node.fleet_session import REMOTE_ADMIN
        from dreamference.node.node_serve import NodeServe

        if login is not None:
            session, admin, public_key = login
            # The launcher of a Mac or Windows node has its own name for it.
            step = "authorize --revoke-push" if admin == REMOTE_ADMIN else "unauthorize"
            tag = NodeServe.key_tag(public_key)
            answer = session.run(f"{admin} node {step} {tag}", timeout=TAKE_BACK_TIMEOUT)
            if answer.returncode == 0:
                return True
        answer = cls.run(record, "unpair", known_hosts=known_hosts, timeout=TAKE_BACK_TIMEOUT)
        return cls.confirmed(answer, UNPAIRED)

    @classmethod
    def confirmed(cls, answer: subprocess.CompletedProcess, word: str) -> bool:
        """Tells whether a node said that a request is done.

        Its last line counts also when the connection was cut before the exit code came.

        Args:
            answer: What `run` returned.
            word: What the node prints once it is done, alone or before a semicolon.
        """
        lines = [line.strip() for line in cls._whole_lines(answer.stdout).splitlines()]
        said = any(line == word or line.startswith(f"{word};") for line in lines)
        return answer.returncode == 0 or (answer.returncode == SSH_FAILED and said)

    @staticmethod
    def key_refused(answer: subprocess.CompletedProcess) -> bool:
        """Tells whether the node's SSH server refused the pairing key, so no request arrived.

        A node that has dropped the key does so, and so does one that was set up again. A file that
        the node may not write is another matter, and so is a key that ssh cannot read here.
        """
        lines = (answer.stderr or "").lower().splitlines()
        return (
            answer.returncode == SSH_FAILED
            and any(f": {PERMISSION_DENIED} (" in line for line in lines)
            and not any(line.startswith("load key ") for line in lines)
        )

    @classmethod
    def _hold_pin(cls, node_id: str) -> None:
        """Has an open removal leave the node and its host pin to the pairing that begins now."""
        from dreamference.node.cluster_tls import ClusterTls

        with cls.node_lock(node_id):
            path = cls.removal_path(node_id)
            if path.is_file():
                kept = {
                    **json.loads(path.read_text(encoding="utf-8")),
                    PIN_IN_USE: int(time.time()),
                }
                ClusterTls.write(path, (json.dumps(kept) + "\n").encode())

    @classmethod
    def paired(cls) -> list[dict[str, Any]]:
        """Returns the records of the paired nodes, each of which answered through its key.

        Returns:
            list[dict[str, Any]]: Every paired node's record, by name.
        """
        return [record for record in cls.on_record() if KeyAccounts.own_state(record) == CONFIRMED]

    @classmethod
    def on_record(cls) -> list[dict[str, Any]]:
        """Returns also the records that only say that a node may have the key: to end or repeat them.

        Returns:
            list[dict[str, Any]]: Every record, by name.
        """
        records = []
        for path in sorted(cls.nodes_dir().glob("*.json")) if cls.nodes_dir().is_dir() else []:
            try:
                record = json.loads(path.read_text())
            except (OSError, ValueError):
                continue
            if (
                isinstance(record, dict)
                and NODE_ID.fullmatch(str(record.get("node") or ""))
                and record.get("name")
            ):
                records.append(record)
        return sorted(records, key=lambda record: record.get("name", ""))

    @classmethod
    def find(
        cls, name: str, browse: bool = True, *, advertised: bool = False
    ) -> dict[str, Any] | None:
        """Finds a node that `paired` lists by name, address or id, and refreshes its address from the network.

        the pairing is with the node's id, and DHCP may have moved it.

        Args:
            name: What the user typed.
            browse: Whether to look the node up on the network for its current address.
            advertised: With browsing enabled, also accept a name from node discovery
                when there is no stored match.

        Returns:
            Optional[Dict[str, Any]]: The record, or None if no paired node matches. None also when
            several do, and standard error names them.
        """
        record = cls._look_up(name, cls.paired, advertised=browse and advertised)
        if record is None or KeyAccounts.own_state(record) != CONFIRMED:
            return None
        if browse:
            cls.resolve(record)  # refreshes and saves the address when the node has moved
        return record

    @classmethod
    def find_on_record(cls, name: str) -> dict[str, Any] | None:
        """Finds also a node that only may have the key: to end that pairing, or to repeat it.

        Args:
            name: Its name, address or id.

        Returns:
            dict[str, Any] | None: The record as it is stored; None also when several fit, and
            standard error names them.
        """
        return cls._look_up(name, cls.on_record)

    @classmethod
    def _look_up(
        cls,
        name: str,
        records: Callable[[], list[dict[str, Any]]],
        *,
        advertised: bool = False,
    ) -> dict[str, Any] | None:
        found = cls.fitting(name, records, advertised=advertised)
        if len(found) > 1:
            sys.stderr.write(f"⚠️  {cls.several(name, found)}\n")
        return found[0] if len(found) == 1 else None

    @staticmethod
    def several(name: str, found: list[dict[str, Any]]) -> str:
        """Returns a sentence that names each of the nodes a name fits, with its id."""
        nodes = ", ".join(f"{record['name']} ({record['node']})" for record in found)
        return f"{name} fits {len(found)} nodes, name one by its id: {nodes}."

    @classmethod
    def fitting(
        cls,
        name: str,
        records: Callable[[], list[dict[str, Any]]] | None = None,
        *,
        advertised: bool = False,
    ) -> list[dict[str, Any]]:
        """Finds every node that a name fits: two nodes may report one name (#1964).

        Args:
            name: A name, an address, an id or the beginning of one. A whole id is one node's,
                whatever the others are called.
            records: The records to look in; by default those of `on_record`.
            advertised: Also consider advertised names of those records when there is no stored match.

        Returns:
            list[dict[str, Any]]: Their records. Only the one of a list of one may be used.
        """
        wanted = name.strip().lower()
        # Full fleet IDs are authoritative, even when the pairing has since disappeared.
        try:
            canonical = str(uuid.UUID(wanted))
        except ValueError:
            canonical = None
        if canonical == wanted:
            record = cls._monitor_record(wanted)
            return [] if record is None else [record]
        stored = (records or cls.on_record)()
        found = [
            record
            for record in stored
            if wanted
            in (
                record.get("name", "").lower(),
                str(record.get("address") or "").lower(),
                record["node"].lower(),
            )
            or (len(wanted) >= MIN_PARTIAL_ID_LENGTH and record["node"].lower().startswith(wanted))
        ]
        if not found and advertised and stored:
            node_ids = {
                node.get("node") for node in NodeBrowser.browse() if node["name"].lower() == wanted
            }
            return [record for record in stored if record["node"] in node_ids]
        return [record for record in found if record["node"].lower() == wanted] or found

    @classmethod
    def add(cls, name: str, user: str | None = None, ssh_port: int = 22) -> bool:
        """Pairs with a node.

        finds it, makes the key, and has the node authorise it for `serve-job` only. The node's
        password is typed once, at ssh's own prompt; there is no way to authorise a key without
        authenticating once.

        Args:
            name: The node's name, address or id, as a browse shows it.
            user: The account on the node; by default the one `~/.ssh/config` gives the name, else
                this user's.
            ssh_port: The node's SSH port.

        Returns:
            bool: True once the node answers through the restricted key.
        """
        import getpass

        target = cls.discover(name)
        if target is None:
            # Not advertised, or its multicast does not reach this machine: pair by address,
            # reading the node's id over one login (specs/DREAMFERENCE_RAGON_FLEET.md §7.6).
            return cls.add_by_login(name, user, ssh_port)
        # The user and the key `~/.ssh/config` gives the name typed (the browse answers with an
        # address, which the config does not name), before this machine's own user name.
        configured_user, identity = cls.ssh_config(name)
        user = user or configured_user or getpass.getuser()
        public_key = cls.ensure_key()
        if public_key is None:
            print("❌ ssh-keygen could not create the pairing key.")
            return False
        record = {
            "node": target["node"],
            "name": target["name"],
            "address": target["address"],  # for this pairing only; `_save` never writes it
            "user": user,
            "ssh_port": ssh_port,
        }
        cls.nodes_dir().mkdir(parents=True, exist_ok=True)
        print(
            f"🔑 Pairing with {record['name']} ({record['address']}). Its password is asked once, by ssh."
        )
        with cls._pairing_alone(str(record["node"])):
            info = cls._authorize_and_confirm(record, public_key, identity)
        if info is None:
            return False
        print(
            f"✅ Paired with {record['name']}. This key can ask it for `ragon-admin node` operations and nothing else."
        )
        if info.get("linger") is False:
            print(
                f"⚠️  Lingering is off for {record['user']} on {record['name']}: a job would stop when its "
                f"sender disconnects. On that node: loginctl enable-linger"
            )
        cls._certify(record)
        return True

    @classmethod
    @contextlib.contextmanager
    def _pairing_alone(cls, node_id: str, held: str | None = None) -> Iterator[None]:
        """Held from authorising the key to saving what the node gave for it.

        Of two pairings with one node the later has the token that counts, so the other must have
        saved its own by then.

        Args:
            node_id: The node's stable id.
            held: The node whose `member_lock` the caller holds.
        """
        if node_id == held:
            yield
            return
        try:
            with cls.member_lock(node_id, wait=False):
                pass
        except BlockingIOError:
            _say("⏳ Another pairing or removal of this node is going on. Waiting for it to end.")
        with cls.member_lock(node_id):
            yield

    @classmethod
    def _authorize_and_confirm(
        cls, record: dict[str, Any], public_key: str, identity: Path | None
    ) -> dict[str, Any] | None:
        """The part of `add` under the node's `member_lock`; returns what the node said of itself."""
        cls._hold_pin(str(record["node"]))
        earlier = cls.stored(str(record["node"]))
        pinned = bool(cls._pinned_host_keys(cls.known_hosts(), str(record["node"])))
        with cls._provisional(record):
            return cls._authorize_provisional(
                record, public_key, identity, earlier, keep_pin=pinned
            )

    @classmethod
    def _authorize_provisional(
        cls,
        record: dict[str, Any],
        public_key: str,
        identity: Path | None,
        earlier: dict[str, Any] | None,
        *,
        keep_pin: bool,
    ) -> dict[str, Any] | None:
        authorized = cls.authorize_on_node(record, public_key, identity)
        cls._keep_new_token(record, earlier or record)
        if not authorized:
            print(
                "❌ The node did not say whether it authorised the key."
                if authorized is None
                else "❌ The node did not authorise the key."
            )
            refused = authorized is not None
            cls._end_unauthorized(record, earlier, refused=refused, keep_pin=keep_pin)
            return None
        cls._prepare_certificate(record)
        answer = cls.run(record, INFO_OPERATION, timeout=STEP_TIMEOUT)
        if answer.returncode != 0:
            print(f"❌ The node did not answer through the new key: {answer.stderr.strip()[-200:]}")
            cls._end_unconfirmed(record, earlier)
            return None
        try:
            info = json.loads(answer.stdout)
        except ValueError:
            info = {}
        if not isinstance(info, dict) or info.get("node") != record["node"]:
            print(
                "❌ The machine that answered is not the node that was advertised."
                if isinstance(info, dict) and info.get("node")
                else "❌ The node did not report its id through the new key."
            )
            # The key was authorised at this address, so another node that answers here may have
            # given the token.
            other = str(info.get("node") or "") if isinstance(info, dict) else ""
            if earlier is not None and other:
                cls._replace_token(earlier, earlier)
            paired = cls.stored(other) if NODE_ID.fullmatch(other) else None
            if paired is not None and paired.get("user") == record.get("user"):
                # One key opens every node: that machine needs it for its own pairing.
                cls._note_not_taken(record, earlier)
                cls._drop_unconfirmed(record, earlier)
            else:
                cls._end_unconfirmed(record, earlier)
            return None
        cls.publish(record)
        return info

    @staticmethod
    def _prepare_certificate(record: dict[str, Any]) -> None:
        """Starts the daily renewal before the pairing is saved, so a cut-off one is finished.

        For the same reason the node is marked as new here (FRONTDOOR R40).
        """
        from dreamference.node.node_certificate import NodeCertificate
        from dreamference.node.node_pool_check import NodePoolCheck

        NodeCertificate.prepare()
        NodePoolCheck.expect(str(record["node"]))

    @staticmethod
    def _certify(record: dict[str, Any], *, fresh: bool = True) -> None:
        """Gives the node its cluster certificate over the new pairing (FRONTDOOR R39)."""
        from dreamference.node.node_certificate import NodeCertificate
        from dreamference.node.node_pool_check import NodePoolCheck

        NodeCertificate.after_pairing(record, fresh=fresh)
        NodePoolCheck.paired(str(record["node"]))

    @classmethod
    def add_by_login(cls, address: str, user: str | None = None, ssh_port: int = 22) -> bool:
        """Pairs with a machine no browse shows, by name or address.

        one login (its password asked once, by ssh), the node's id read through it, then the same
        pairing as through a browse.

        Args:
            address: The machine's host name or address.
            user: The account there; by default the one `~/.ssh/config` gives, else this user's.
            ssh_port: Its SSH port.

        Returns:
            bool: True once the node answers through the restricted key.
        """
        import getpass

        from dreamference.node.fleet_session import FleetSession

        configured_user, identity = cls.ssh_config(address)
        user = user or configured_user or getpass.getuser()
        session = FleetSession(
            address, user, FleetSession.new_run_dir(), ssh_port=ssh_port, identity=identity
        )
        print(
            f"🔑 {address} is not advertised here; pairing by address. Its password is asked once, by ssh."
        )
        if not session.open():
            print(
                f"❌ Could not log in to {user}@{address}.\n"
                + cls.permission_hint(session.last_error, user),
                end="",
            )
            shutil.rmtree(session.run_dir, ignore_errors=True)
            return False
        try:
            return cls.pair_over_session(session) is not None
        finally:
            session.close()
            shutil.rmtree(session.run_dir, ignore_errors=True)

    @staticmethod
    def push_command(address: str, user: str, ssh_port: int, identity: Path | None) -> str:
        """The command that does this push again, for a shell."""
        words = ["ragon-admin", "node", "push", address, "--user", user]
        if ssh_port != SSH_PORT:
            words += ["--ssh-port", str(ssh_port)]
        if identity is not None:
            words += ["--identity", str(identity)]
        return shlex.join(words)

    @classmethod
    def push(cls, address: str, user: str, ssh_port: int, identity: Path | None) -> bool:
        """Deploy a secondary using one bootstrap login and verify the locked key."""
        from dreamference.config.file_lock import FileLock
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_push_session import NodePushSession
        from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

        if not NodeSettings.features()[NODE_PAIRING_V2]:
            return False
        primary_id = NodeIdentity.read()
        if not primary_id or not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
            _say("❌ Only the configured primary can push. This machine is not it.")
            return False
        if not NodePushSession.valid_target(address, user, ssh_port):
            _say("❌ Give a valid secondary address, SSH user and port.")
            return False
        if identity is not None:
            identity = identity.expanduser().absolute()
            if not identity.is_file():
                _say("❌ The SSH identity file does not exist.")
                return False
        directory = cls.nodes_dir()
        try:
            directory.mkdir(parents=True, exist_ok=True)
            with (directory / ".push.lock").open("a+b") as lock:
                FileLock.lock(lock, wait=False)
                return cls._push_locked(address, user, ssh_port, identity, primary_id)
        except BlockingIOError:
            _say("❌ Another node push is already running.")
        except (OSError, ValueError):
            _say("❌ Node push could not read or write its pairing state.")
        except KeyboardInterrupt:
            again = cls.push_command(address, user, ssh_port, identity)
            _say(f"❌ Node push interrupted. To resume it: {again}")
        return False

    @classmethod
    def _push_locked(
        cls, address: str, user: str, ssh_port: int, identity: Path | None, primary_id: str
    ) -> bool:
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_push_session import NodePushSession

        for record in cls.paired():
            if (
                record.get("paired_by_push")
                and record.get("address") == address
                and record.get("user") == user
                and record.get("ssh_port") == ssh_port
            ):
                again = cls.push_command(address, user, ssh_port, identity)
                return cls._repeat_push(record, again)
        try:
            public_key = cls.ensure_key()
            if not public_key:
                raise ValueError("Missing pairing key.")
            cls.authorized_line(public_key, "ragon node serve-job")
            follow = NodeAdminRuntime.prepare_push(primary_id, public_key)
        except (OSError, ValueError):
            _say("❌ Could not prepare the primary's pairing key or trust.")
            return False
        run_dir = NodePushSession.new_run_dir()
        session = NodePushSession(address, user, run_dir, ssh_port=ssh_port, identity=identity)
        try:
            if not session.open():
                _say("❌ SSH login failed. Check the credentials and the enrolled SSH host key.")
                return False
            return (
                session.deploy(primary_id)
                and cls.pair_over_session(session, push=(public_key, follow)) is not None
            )
        finally:
            try:
                session.close()
            finally:
                shutil.rmtree(run_dir, ignore_errors=True)

    @classmethod
    def _repeat_push(cls, record: dict[str, Any], again: str) -> bool:
        """Answers a push to a secondary that has its pairing; a removal of it waits meanwhile.

        Args:
            record: That pairing.
            again: The command of this push.
        """
        node_id = record["node"]
        with cls.member_lock(node_id):
            if not cls.same_pairing(cls.stored(node_id), record):
                _say(f"❌ The pairing of this secondary changed meanwhile. To push again: {again}")
                return False
            if cls._removal_is_open(record):
                return False
            cls.settle(node_id)
            verified = cls._verified_push(record)
        if not verified:
            _say(
                "❌ Could not verify the existing locked pairing. If the secondary refuses this "
                "primary's key, end the pairing here with "
                f"`ragon-admin node remove {shlex.quote(node_id)} --local-only`, then run `{again}`."
            )
            return False
        _say("✅ The secondary is already paired through the locked key.")
        # What a push that was cut off after its record had left to do; no new pairing, one try.
        cls._certify(record, fresh=False)
        return True

    @classmethod
    def _removal_is_open(cls, record: dict[str, Any] | None) -> bool:
        """Says how to finish the removal of this pairing, if one was cut off."""
        if record is None or not cls.leaving(record):
            return False
        _say(
            "❌ The removal of this secondary was cut off. To finish it: "
            f"ragon-admin node remove {shlex.quote(record['node'])}"
        )
        return True

    @classmethod
    def _verified_push(cls, record: dict[str, Any], known_hosts: Path | None = None) -> bool:
        answer = cls.run(record, INFO_OPERATION, known_hosts=known_hosts, timeout=STEP_TIMEOUT)
        if not cls._matches_info(answer, record["node"]):
            if reason := cls.node_reason(answer.stderr):
                _say(f"The secondary did not answer through the pairing key. {reason.strip()}")
            return False
        # A shell command that would succeed with an unrestricted key must be refused by serve-job.
        denied = cls.run(record, "true", known_hosts=known_hosts, timeout=STEP_TIMEOUT)
        # The words are needed with either exit code: some shells end with 2 as well.
        return NodeRefusal.said(denied.stderr) and NodeRefusal.answered(
            denied.returncode, denied.stderr
        )

    @staticmethod
    def _matches_info(answer: subprocess.CompletedProcess, node_id: str) -> bool:
        try:
            info = json.loads(answer.stdout) if answer.returncode == 0 else None
        except ValueError:
            return False
        return isinstance(info, dict) and info.get("node") == node_id

    @classmethod
    def windows_shell_answered(cls, stderr: str | None) -> bool:
        """Tell whether a failed command's error came from a Windows shell (cmd or PowerShell).

        Args:
            stderr: The command's standard error.

        Returns:
            bool: True when the node is to be asked again by its own `ragon` command.
        """
        return any(marker in (stderr or "") for marker in WINDOWS_SHELL_ANSWERS)

    @classmethod
    def admin_missing(cls, stderr: str | None) -> bool:
        """Tell whether a failed command's error says the `ragon-admin` path does not exist.

        Args:
            stderr: The command's standard error.

        Returns:
            bool: True for a POSIX shell's "no such file" or "command not found".
        """
        text = (stderr or "").lower()
        return any(marker in text for marker in MISSING_COMMAND_ANSWERS)

    @classmethod
    def is_darwin(cls, uname_output: str | None) -> bool:
        """Tell whether `uname -s` named macOS.

        Args:
            uname_output: What `uname -s` printed.

        Returns:
            bool: True for Darwin.
        """
        return (uname_output or "").strip() == DARWIN

    @classmethod
    def other_platform_answer(
        cls, session: "FleetSession", answer: subprocess.CompletedProcess, admin: str
    ) -> tuple[subprocess.CompletedProcess, str]:
        """Asks a Windows or a Mac node again after the Linux `node id` failed.

        Args:
            session: An open `FleetSession`.
            answer: The failed answer of the Linux command.
            admin: The Linux admin path.

        Returns:
            tuple[subprocess.CompletedProcess, str]: The answer and the admin path to use; the inputs when neither
            platform answered.
        """
        if cls.windows_shell_answered(answer.stderr):
            # A Windows node (its shell does not know the Linux path or `&&`): one command, its
            # `node id` printing the id and the host name. A Linux node that failed is not asked again.
            windows = session.run(f"{WINDOWS_ADMIN} node id", timeout=STEP_TIMEOUT)
            if windows.returncode == 0:
                return windows, WINDOWS_ADMIN
        elif cls.admin_missing(answer.stderr):
            # A Mac node: no ragon-admin, but the launcher answers `node id` and `node authorize`.
            # Only a machine that says it is Darwin is asked; a Linux node that failed is not.
            if cls.is_darwin(session.run("uname -s", timeout=STEP_TIMEOUT).stdout):
                mac = session.run(f"{MAC_ADMIN} node id && hostname", timeout=STEP_TIMEOUT)
                if mac.returncode == 0:
                    return mac, MAC_ADMIN
        return answer, admin

    @classmethod
    def pair_over_session(
        cls,
        session: "FleetSession",
        *,
        push: tuple[str, Callable[[str], str]] | None = None,
        held: str | None = None,
    ) -> dict[str, Any] | None:
        """Pairs through an open provisioning session (`FleetSession`).

        the node's id and name are read over it, `node authorize` runs through it (no second
        password), and the host key the session accepted is the one pinned to the node id.

        Args:
            session: An open `FleetSession`.
            push: The prepared SSH key and trust payload builder for a push pairing.
            held: The node whose `member_lock` the caller holds.

        Returns:
            Optional[Dict[str, Any]]: The node's record once it answers through the new key; None
            with the reason printed otherwise.
        """
        from dreamference.node.fleet_session import REMOTE_ADMIN

        answer = session.run(f"{REMOTE_ADMIN} node id && hostname", timeout=STEP_TIMEOUT)
        admin = REMOTE_ADMIN
        if answer.returncode != 0:
            answer, admin = cls.other_platform_answer(session, answer, admin)
        lines = answer.stdout.split()
        if (
            answer.returncode != 0
            or len(lines) < MIN_ANSWER_LINES
            or not NODE_ID.fullmatch(lines[0])
        ):
            print(f"❌ {session.host} did not report a node id (is Ragon installed there?).")
            return None
        if held not in (None, lines[0]):
            # Its lock would be waited for with the other one held: two setups could wait for each other.
            _say(f"❌ {session.host} is now another node than a moment ago. Run this again.")
            return None
        record = {
            "node": lines[0],
            "name": lines[1],
            "user": session.user,
            "ssh_port": session.ssh_port,
        }
        if push:
            record.update(
                name=session.host, address=session.host, address_fixed=True, paired_by_push=True
            )
        if cls.is_overlay_name(session.host):
            record["overlay_name"] = session.host
        public_key = push[0] if push else cls.ensure_key()
        if public_key is None:
            print("❌ ssh-keygen could not create the pairing key.")
            return None
        paired = (
            cls._enroll_push(session, admin, record, public_key, push[1](record["node"]))
            if push
            else cls._pair_alone_over_session(session, admin, record, public_key, held)
        )
        if not paired:
            return None
        print(f"✅ Paired with {record['name']}.")
        cls._certify(record)
        return record

    @classmethod
    def _pair_alone_over_session(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        held: str | None,
    ) -> bool:
        with cls._pairing_alone(record["node"], held):
            return cls._authorize_legacy_pairing(session, admin, record, public_key)

    @classmethod
    def _authorize_legacy_pairing(
        cls, session: "FleetSession", admin: str, record: dict[str, Any], public_key: str
    ) -> bool:
        if not cls.pin_host_keys(record["node"], session.host_key_lines()):
            return False
        earlier = cls.stored(record["node"])
        with cls._provisional(record):
            return cls._authorize_over_session(session, admin, record, public_key, earlier)

    @classmethod
    def _authorize_over_session(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        earlier: dict[str, Any] | None,
    ) -> bool:
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        authorized = session.run(
            f"{admin} node authorize",
            input_text=NodeAdminRuntime.pairing_key(public_key, record["node"]) + "\n",
            timeout=STEP_TIMEOUT,
        )
        done = authorized.returncode == 0
        said = authorized.stdout or ""
        shown = cls.keep_wipe_token(record, said if done else cls._whole_lines(said))
        # The session has read the node's id, so the token is this node's, whoever answers next.
        cls._keep_new_token(record, earlier or record)
        if not done:
            refused, detail = cls._not_taken(authorized), cls._refusal(authorized.stderr, shown)
            what = "authorise the key" if refused else "say whether it authorised the key"
            _say(f"❌ {record['name']} did not {what}: {detail}")
            cls._end_unauthorized(record, earlier, (session, admin, public_key), refused=refused)
            return False
        return cls._confirm_pairing(record, session.host, earlier, (session, admin, public_key))

    @classmethod
    def _enroll_push(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        follow: str,
    ) -> bool:
        with cls.member_lock(record["node"]):
            return cls._enroll_push_locked(session, admin, record, public_key, follow)

    @classmethod
    def _enroll_push_locked(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        follow: str,
    ) -> bool:
        node = record["node"]
        keys = session.host_key_lines()
        probe = session.run_dir / "verify_known_hosts"
        if not cls._append_host_keys(probe, node, keys):
            return False
        with cls._pins_locked() as hosts:
            earlier = cls.stored(node)
            if cls._removal_is_open(earlier):
                return False
            # A push that failed may have left its key there. Another account's record stays: it is
            # all that is known here of the key which that account may have.
            unfinished = (
                earlier is not None
                and earlier.get(UNCONFIRMED) is True
                and earlier.get("user") == record["user"]
            )
            replaceable = unfinished or cls._imported_placeholder(earlier, node)
            if (
                cls.record_path(node).exists() and not replaceable
            ) or not cls._host_keys_compatible(hosts, node, keys):
                _say("❌ The secondary already has a pairing or a different host key.")
                return False
            checked = session.run(
                f"{admin} node authorize --check-primary",
                input_text=follow,
                timeout=STEP_TIMEOUT,
            )
            cls._say_notes(checked.stdout)
            if checked.returncode:
                _say("❌ The secondary refused this primary's pairing trust.")
                return False
            return cls._verify_and_save_push(session, admin, record, public_key, follow, probe)

    @staticmethod
    def _say_notes(output: str | None) -> None:
        """Shows what the secondary has to say to the person who pairs, and nothing else it printed."""
        for line in (output or "").splitlines():
            if line.startswith(PAIRING_NOTE_PREFIX):
                note = line.removeprefix(PAIRING_NOTE_PREFIX)
                _say(f"The secondary says: {''.join(char for char in note if char.isprintable())}")

    @classmethod
    def _verify_and_save_push(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        follow: str,
        probe: Path,
    ) -> bool:
        node, hosts = record["node"], cls.known_hosts()
        cls._hold_pin(node)
        keep_empty = hosts.is_file() and not cls._pinned_host_keys(hosts, node)
        pins = sorted(cls._pinned_host_keys(probe, node))
        # A pin that no record explains was there before; one of an unfinished push goes with it.
        previous = cls.stored(node)
        keep_pin = (
            bool(cls._pinned_host_keys(hosts, node))
            if previous is None or cls._imported_placeholder(previous, node)
            else previous.get("keep_host_pin") is True
        )
        if keep_pin:
            record["keep_host_pin"] = True
        if not cls._append_host_keys(hosts, node, pins):
            return False
        authorized = False
        try:
            cls._publish_provisional(record)
            authorized = True
            return cls._authorize_push(session, admin, record, public_key, follow, probe)
        finally:
            # The disk decides, also when `publish` is broken off: a confirmed record needs its key.
            kept, login = cls.stored(node), (session, admin, public_key)
            if kept is None and authorized:
                if cls._key_taken_back(record, login, probe):
                    cls._note_taken_back(record)
                else:
                    _say(
                        "❌ SSH cleanup could not be confirmed on the secondary. Retry to reconcile it."
                    )
            elif kept is not None and kept.get(UNCONFIRMED) is True:
                cls._end_unconfirmed(kept, None, record, login, probe, keep_pin=keep_pin)
            if not keep_pin and cls.stored(node) is None and not cls.removal_path(node).is_file():
                cls._unpin_host_keys(hosts, node, keep_empty=keep_empty)

    @classmethod
    def _authorize_push(
        cls,
        session: "FleetSession",
        admin: str,
        record: dict[str, Any],
        public_key: str,
        follow: str,
        probe: Path,
    ) -> bool:
        # Install only the SSH restriction here. Primary trust is committed after
        # a separate connection confirms both the node ID and the forced command.
        authorized = session.run(
            f"{admin} node authorize", input_text=public_key + "\n", timeout=STEP_TIMEOUT
        )
        said = authorized.stdout or ""
        shown = cls.keep_wipe_token(
            record, cls._whole_lines(said) if authorized.returncode else said
        )
        cls._keep_new_token(record, cls.stored(record["node"]))
        if authorized.returncode != 0 and (reason := cls._refusal(authorized.stderr, shown)):
            _say(f"The secondary did not authorise the key: {reason}")
        if authorized.returncode != 0 or not cls._verified_push(record, probe):
            _say("❌ The secondary did not confirm the locked pairing key.")
            return False
        followed = session.run(
            f"{admin} node authorize --follow-primary", input_text=follow, timeout=STEP_TIMEOUT
        )
        cls._say_notes(followed.stdout)
        if followed.returncode:
            again = cls.push_command(session.host, session.user, session.ssh_port, session.identity)
            _say(f"❌ The secondary could not follow this primary. To push again: {again}")
            return False
        cls.keep_wipe_token(record, followed.stdout or "")
        keys = sorted(cls._pinned_host_keys(probe, record["node"]))
        if not cls._append_host_keys(cls.known_hosts(), record["node"], keys):
            return False
        cls._prepare_certificate(record)
        cls.publish(record)
        return True

    @classmethod
    def _confirm_pairing(
        cls,
        record: dict[str, Any],
        host: str,
        earlier: dict[str, Any] | None = None,
        login: tuple["FleetSession", str, str] | None = None,
    ) -> bool:
        # Older pairings resolve by discovery. Check the original address just this once.
        cls._prepare_certificate(record)
        there = dict(record, address=host, address_fixed=True)
        check = cls.run(there, INFO_OPERATION, timeout=STEP_TIMEOUT)
        if cls._matches_info(check, record["node"]):
            cls.publish(record)
            return True
        print(f"❌ {record['name']} did not answer through the new key.")
        cls._end_unconfirmed(record, earlier, there, login)
        return False

    @classmethod
    def verify_approved_peer(cls, record: dict[str, Any], public_key: str) -> bool:
        """Checks the approved SSH host key and node id using the primary's pairing key.

        A temporary known-hosts file isolates this probe from previous pins. The primary
        discovers the secondary using the same node-id lookup as subsequent connections.

        Raises:
            NodeNotAdvertisedError: This network has no advert of the secondary; SSH was not tried.
        """
        node_id = record["node"]
        target = cls._overlay_address(record) or (cls._advertised(node_id) or {}).get("address")
        if not target:
            raise NodeNotAdvertisedError(node_id)
        with tempfile.TemporaryDirectory() as directory:
            known_hosts = Path(directory) / "known_hosts"
            known_hosts.write_text(f"{cls.host_alias(node_id)} {public_key}\n")
            command = [
                "ssh",
                *cls.ssh_options(record, known_hosts=known_hosts),
                "--",
                f"{record['user']}@{target}",
                INFO_OPERATION,
            ]
            try:
                reply = subprocess.run(
                    command,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=PAIRING_PROBE_TIMEOUT,
                    check=False,
                )
                info = json.loads(reply.stdout) if reply.returncode == 0 else None
            except (OSError, ValueError, subprocess.TimeoutExpired):
                return False
        return isinstance(info, dict) and info.get("node") == node_id

    @classmethod
    def pin_host_keys(cls, node_id: str, keys: list[str], *, exact: bool = False) -> bool:
        """Stores accepted host keys under the node's alias.

        A request-approved pairing requires the existing pin to match exactly. Legacy
        provisioning may report a different subset of the same host's keys.
        """
        cls._hold_pin(node_id)
        with cls._pins_locked() as path:
            return cls._append_host_keys(path, node_id, keys, exact=exact)

    @classmethod
    def _pinned_host_keys(cls, path: Path, node_id: str) -> set[str]:
        alias = cls.host_alias(node_id)
        lines = path.read_text().splitlines() if path.is_file() else []
        return {
            " ".join(line.split()[1:3])
            for line in lines
            if line.split() and cls._names_alias(line.split()[0], alias)
        }

    @staticmethod
    def _names_alias(field: str, alias: str) -> bool:
        """Whether a known-hosts line names `alias`, also as `HashKnownHosts yes` writes it.

        ssh then stores `|1|<salt>|<HMAC-SHA1 of the name>`, the default on Debian and Ubuntu.
        """
        if not field.startswith("|1|"):
            return field == alias
        try:
            salt, digest = (base64.b64decode(part, validate=True) for part in field[3:].split("|"))
        except ValueError:
            return False
        return hmac.compare_digest(hmac.digest(salt, alias.encode(), "sha1"), digest)

    @classmethod
    def _host_keys_compatible(cls, path: Path, node_id: str, keys: list[str]) -> bool:
        pinned = cls._pinned_host_keys(path, node_id)
        return bool(keys) and (not pinned or bool(pinned.intersection(keys)))

    @classmethod
    def _append_host_keys(
        cls, path: Path, node_id: str, keys: list[str], *, exact: bool = False
    ) -> bool:
        if not keys:
            print("❌ The provisioning session recorded no host key to pin.")
            return False
        pinned = cls._pinned_host_keys(path, node_id)
        if not cls._host_keys_compatible(path, node_id, keys) or (
            exact and pinned and pinned != set(keys)
        ):
            print(
                f"❌ The host key of {node_id[:8]}… differs from the one pinned at an earlier pairing; "
                f"refusing. If the machine was reinstalled without the old key, use "
                f"`ragon-admin node remove {shlex.quote(node_id)} --local-only` first."
            )
            return False
        if not pinned:
            existing = path.read_text().splitlines() if path.is_file() else []
            lines = [*existing, *(f"{cls.host_alias(node_id)} {key}" for key in keys)]
            cls._replace_pairing_text(path, "\n".join(lines) + "\n")
        return True

    @classmethod
    def _unpin_host_keys(cls, path: Path, node_id: str, *, keep_empty: bool) -> None:
        if not path.is_file():
            return
        alias = cls.host_alias(node_id)
        kept = [
            line
            for line in path.read_text().splitlines()
            if not (line.split() and cls._names_alias(line.split()[0], alias))
        ]
        if not kept and not keep_empty:
            path.unlink(missing_ok=True)
            return
        cls._replace_pairing_text(path, "".join(f"{line}\n" for line in kept))

    @classmethod
    def authorize_on_node(
        cls, record: dict[str, Any], public_key: str, identity: Path | None = None
    ) -> bool | None:
        """Sends the public key to the node's `ragon-admin node authorize`.

        It goes over an ordinary SSH login (password or the user's own key), which writes the
        restricted line.

        Args:
            record: The node's record.
            public_key: The key to authorise.
            identity: The key to log in with; by default the one `~/.ssh/config` gives the
                record's address.

        Returns:
            bool | None: True if the node reported success, False if it certainly did not take the
            key, None if it may have it all the same.
        """
        from dreamference.node.fleet_session import said_until
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        command = [
            "ssh",
            *cls.identity_options(identity or cls.ssh_config(record["address"])[1]),
            "-p",
            str(record.get("ssh_port") or 22),
            "-o",
            f"UserKnownHostsFile={cls.known_hosts()}",
            "-o",
            f"HostKeyAlias={cls.host_alias(record['node'])}",
            "-o",
            "StrictHostKeyChecking=accept-new",
            f"{record['user']}@{record['address']}",
        ]
        # Standard error is read for the hint and passed on; the password prompt is ssh's own, on
        # the terminal, and never passes through here. A Windows node does not know the Linux path
        # (its shell says so) and is asked again by its own command; a password is then asked twice.
        key = NodeAdminRuntime.pairing_key(public_key, record["node"]) + "\n"

        def ask(remote: str, text: str | None = None) -> subprocess.CompletedProcess[str]:
            try:
                return subprocess.run(
                    [*command, remote],
                    input=text,
                    capture_output=True,
                    text=True,
                    timeout=STEP_TIMEOUT,
                    check=False,
                )
            except subprocess.TimeoutExpired as error:
                late = f"{record['address']} did not finish in {STEP_TIMEOUT // 60} minutes.\n"
                return subprocess.CompletedProcess(command, TIMED_OUT, said_until(error), late)

        results: list[subprocess.CompletedProcess[str]] = []
        for remote in (
            "$HOME/.local/bin/ragon-admin node authorize",
            f"{WINDOWS_ADMIN} node authorize",
        ):
            try:
                results.append(ask(remote, key))
            except OSError:
                return False
            if results[-1].returncode == 0 or not cls.windows_shell_answered(results[-1].stderr):
                break
        if results[0].returncode != 0 and cls.admin_missing(results[0].stderr):
            # A Mac node has the launcher and no ragon-admin (asked only when it says it is Darwin).
            try:
                uname = ask("uname -s")
                if cls.is_darwin(uname.stdout):
                    results.append(ask(f"{MAC_ADMIN} node authorize", key))
            except OSError:
                return False
        result = results[-1]
        sys.stderr.write(result.stderr + cls.permission_hint(result.stderr, record["user"]))
        said = result.stdout or ""
        if result.returncode != 0:
            said = cls._whole_lines(said)
        sys.stdout.write(cls.keep_wipe_token(record, said))
        return result.returncode == 0 or (False if cls._not_taken(result) else None)

    @staticmethod
    def _refusal(stderr: str | None, stdout: str) -> str:
        """Why `node authorize` refused, fit for a terminal; "" when it gave no reason.

        A Linux node says it on standard output, a Mac or Windows node on standard error.

        Args:
            stderr: What it wrote to standard error; ssh's own words are there too.
            stdout: What it printed, without the wipe token (`keep_wipe_token`).
        """
        said = f"{(stderr or '').strip()}\n{stdout.strip()}".strip()
        return "".join(char for char in said if char.isprintable() or char == NEWLINE)[
            -MAX_REFUSAL:
        ]

    @staticmethod
    def _whole_lines(output: str | None) -> str:
        """Leaves out a last line that was cut off: it may be a part of the wipe token."""
        said = output or ""
        return said[: said.rfind("\n") + 1]

    @classmethod
    def keep_wipe_token(cls, record: dict[str, Any], output: str) -> str:
        """Takes the one-time wipe token and the pairing's id out of `node authorize`'s output.

        Args:
            record: The node's record; gets `wipe_token` and `pairing`.
            output: What `node authorize` printed.

        Returns:
            str: The output without these lines.
        """
        shown = []
        for line in output.splitlines(keepends=True):
            if line.startswith(WIPE_TOKEN_PREFIX):
                record["wipe_token"] = line[len(WIPE_TOKEN_PREFIX) :].strip()
            elif line.startswith(PAIRING_PREFIX):
                record[PAIRING_ID] = line[len(PAIRING_PREFIX) :].strip()
            else:
                shown.append(line)
        return "".join(shown)

    @classmethod
    def remove(cls, name: str) -> bool:
        """Unpairs: asks the node to drop the key's line, then forgets the node here.

        Args:
            name: The paired node.

        Returns:
            bool: True if a pairing was removed.
        """
        found = cls.fitting(name)
        if len(found) != 1:
            print(f"❌ {cls.several(name, found) if found else f'No paired node named {name}.'}")
            return False
        [record] = found
        try:
            warning = cls.forget(record)
        except OSError:
            warning = f"⚠️  Could not finish local cleanup for {record['name']}; retry removal."
        if warning:
            print(warning)
            return False
        print(f"✅ {record['name']} is no longer paired.")
        return True

    @staticmethod
    def local_only_guidance(name: str) -> str:
        """The way out when a node cannot confirm: the operator's own choice, by name.

        Args:
            name: The paired node.

        Returns:
            str: A sentence to add to the warning.
        """
        return LOCAL_ONLY_GUIDANCE.format(name=shlex.quote(name))

    @staticmethod
    def node_reason(stderr: str | None, most: int = MAX_REASON) -> str:
        """The last line a node, or ssh, gave for a refusal, fit for a terminal; "" without one."""
        lines = (stderr or "").strip().splitlines()
        said = "".join(char for char in lines[-1] if char.isprintable()) if lines else ""
        return f"It said: {said[:most]} " if said else ""

    @staticmethod
    def left_over_there(name: str, answer: subprocess.CompletedProcess) -> str:
        """What a node said, as it ended a pairing, of an earlier Advisor setup; "" when nothing.

        It says it with the words of `LEFT_OVER`, so only our own text is shown, and there the node
        has its name.
        """
        from dreamference.advisor.link_authorization import LEFT_OVER

        return LEFT_OVER.replace("this node", name) if LEFT_OVER in (answer.stderr or "") else ""

    @classmethod
    def stage_stopped(cls, record: dict[str, Any]) -> contextlib.AbstractContextManager[str]:
        """Runs its body with the advisor stage that was set up with a node stopped, its setup kept.

        Nothing in the body asks another node.

        Returns:
            contextlib.AbstractContextManager[str]: Gives how to start the stage again, if it ran,
                for a removal that does not finish.

        Raises:
            StageStopError: The stage does not stop, nothing proves whose it is
                (`StageUnprovenError`); the body did not run.
            OSError: As before, because the node was removed or paired again.
        """
        return cls._stage_interval(record, end=False, check=lambda: cls._check_same(record))

    @classmethod
    def stop_stage(cls, record: dict[str, Any]) -> str:
        """Stops that stage before anything is revoked or the node is told.

        So a refusal leaves both sides paired. The lock is free again afterwards.

        Returns:
            str: As `stage_stopped` gives.

        Raises:
            StageStopError: As `stage_stopped`.
        """
        with cls.stage_stopped(record) as how:
            return how

    @classmethod
    def stage_ended(
        cls, record: dict[str, Any], check: Callable[[], None]
    ) -> contextlib.AbstractContextManager[str]:
        """Runs its body once the advisor setup that was made with a node is gone.

        The node's `node_lock` is held from `check` to the end of the body, so nobody saves a new
        pairing in between.

        Args:
            record: The node's record.
            check: Raises when the node was paired again.

        Raises:
            StageStopError: As `stage_stopped`.
        """
        return cls._stage_interval(record, end=True, check=check)

    @classmethod
    def _stage_interval(
        cls, record: dict[str, Any], *, end: bool, check: Callable[[], None]
    ) -> contextlib.AbstractContextManager[str]:
        from dreamference.advisor.link_authorization import STATE_REL, LinkAuthorization

        root = Path.home() / STATE_REL
        node_id = record["node"]

        def recorded(stage: "OwnStage") -> set[str]:
            return stage.state.nodes()

        @contextlib.contextmanager
        def checked() -> Iterator[None]:
            with LinkAuthorization.or_busy(cls.node_lock(node_id)):
                check()
                yield

        return LinkAuthorization.interval(root, node_id, recorded, end=end, pairing=checked())

    @classmethod
    def _check_same(cls, record: dict[str, Any]) -> None:
        """Raises OSError when the node was removed or paired again since `record` was read."""
        if not cls.same_pairing(cls.stored(record["node"]), record):
            raise OSError(PAIRED_AGAIN.format(name=record["name"]))

    @classmethod
    def forget(cls, record: dict[str, Any], ask_node: bool = True) -> str:
        """Drops a pairing after the node confirms that it removed the restricted key.

        Args:
            record: The node's record (resolved once by the caller).
            ask_node: First ask each account that may have the key to drop it. False when the
                operator explicitly requests local-only cleanup.

        Returns:
            str: A warning if the record was retained: revocation is unconfirmed, or the advisor
                stage here does not stop or is not proved to be of a known pairing.

        Raises:
            OSError: Local cleanup could not finish; the record remains available for retry.
        """
        from dreamference.advisor.stage_stop_error import StageStopError

        try:
            return cls._forget(record, ask_node)
        except StageStopError as error:
            return f"⚠️  {error}"

    @classmethod
    def _forget(cls, record: dict[str, Any], ask_node: bool) -> str:
        stopped = cls.stop_stage(record)
        kept = cls._ask_accounts(record) if ask_node else ""
        if kept:
            return f"{kept}{stopped}"
        cls._drop_pairing(record)
        return ""

    @classmethod
    def _ask_accounts(cls, record: dict[str, Any]) -> str:
        """Has each account that may have the key drop it; returns a warning when one did not.

        Args:
            record: The node's record; it takes what each account confirmed.
        """
        before, kept = dict(record), ""
        with cls.others_asked(record, TAKE_BACK_TIMEOUT):
            if KeyAccounts.own_state(record) != TAKEN_BACK:
                kept = cls._end_own_account(record)
        left = list(KeyAccounts.others(record))
        others = cls.accounts_said(before, record)
        if not kept and left:
            kept = (
                f"⚠️  {record['name']} did not confirm that the key is gone from its account "
                f"{', '.join(left)}. The pairing was kept. Retry when the node is reachable, after "
                f"checking authorized_keys of that account.{cls.local_only_guidance(record['name'])}"
            )
            others.insert(0, ACCOUNT_GONE.format(user=record["user"]))
        elif not kept:
            return ""
        said = "; ".join(others)
        return f"{kept} {said[0].upper()}{said[1:]}." if said else kept

    @classmethod
    def _end_own_account(cls, record: dict[str, Any]) -> str:
        """Has the record's own account drop the key; returns a warning when it did not."""
        from dreamference.node.cluster_tls import DIRECTORY, MAC_SERVICE_DIRECTORY
        from dreamference.node.node_certificate import NodeCertificate

        # Before `unpair`: afterwards the node takes no request from here.
        withdrawn = NodeCertificate.withdraw(record)
        answer = cls.run(record, "unpair")
        if cls.key_refused(answer):
            return (
                f"⚠️  {KEY_REFUSED.format(name=record['name'])}"
                f"{cls.local_only_guidance(record['name'])}"
            )
        if not cls.confirmed(answer, UNPAIRED):
            return (
                f"⚠️  {record['name']} did not confirm removal of the locked SSH key. "
                f"{cls.node_reason(answer.stderr)}"
                "The pairing was kept. Retry when the node is reachable, after checking authorized_keys."
                f"{cls.local_only_guidance(record['name'])}"
            )
        if not withdrawn:
            sys.stderr.write(
                f"⚠️  {record['name']} may still keep its report port open for this machine; to "
                f"close it, delete node.pem there, in {DIRECTORY} or, on a Mac whose node runs "
                f"as a service, in {MAC_SERVICE_DIRECTORY} or under the --state-dir it was "
                "installed with.\n"
            )
        if left := cls.left_over_there(record["name"], answer):
            sys.stderr.write(f"⚠️  {left}\n")
        # Once revoked, the key cannot authenticate another cleanup request.
        cls._note_taken_back(record)
        record[UNPAIR_CONFIRMED] = True
        return ""

    @classmethod
    def _drop_pairing(
        cls,
        record: dict[str, Any],
        check: Callable[[], None] | None = None,
        *,
        keep_pin: bool = False,
    ) -> None:
        """Ends the advisor stage set up with the node, then deletes the record and the host pin.

        All that only while the record is of this pairing. The record goes last, so what stops half
        way can be done again.

        Args:
            record: The node's record.
            check: Raises OSError when nothing may be deleted; by default when the node was paired
                again.
            keep_pin: As in `_end_unauthorized`.
        """
        node_id = record["node"]
        with (
            cls._pins_locked() as known_hosts,
            cls.stage_ended(record, check or (lambda: cls._check_same(record))),
        ):
            (cls.nodes_dir() / "model-probe" / f"{node_id}.json").unlink(missing_ok=True)
            if not keep_pin:
                cls._drop_host_pin(known_hosts, node_id)
            cls.record_path(node_id).unlink(missing_ok=True)

    @classmethod
    def drop_left_pin(cls, name: str) -> bool:
        """Removes the host pin of a node that has no record here and whose removal has ended.

        Args:
            name: What the user typed; only a whole node id names such a node.

        Returns:
            bool: Whether there was such a pin.

        Raises:
            OSError: The pin could not be removed.
        """
        node_id = name.strip()
        if not NODE_ID.fullmatch(node_id) or not cls._pinned_host_keys(cls.known_hosts(), node_id):
            return False
        with (
            cls.member_lock(node_id),
            cls._pins_locked() as known_hosts,
            cls.node_lock(node_id),
        ):
            # A record that cannot be read may be of a pairing; an open removal needs the pin.
            if cls.record_path(node_id).exists() or cls.removal_path(node_id).exists():
                return False
            if not cls._pinned_host_keys(known_hosts, node_id):
                return False
            cls._drop_host_pin(known_hosts, node_id)
        return True

    @classmethod
    @contextlib.contextmanager
    def _pins_locked(cls) -> Iterator[Path]:
        """Yields the host-key file, locked. The lock is taken before a node's `node_lock`.

        A push holds it from the first look to the end of its attempt, which may drop the pin: a
        thread that holds it passes it again.
        """
        from dreamference.config.file_lock import FileLock

        known_hosts = cls.known_hosts()
        path = known_hosts.with_suffix(".lock")
        held: set[Path] = cls._node_locks.__dict__.setdefault("held", set())
        if path in held:
            yield known_hosts
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a+b") as lock:
            FileLock.lock(lock)
            held.add(path)
            try:
                yield known_hosts
            finally:
                held.discard(path)

    @classmethod
    def _drop_host_pin(cls, known_hosts: Path, node_id: str) -> None:
        if not known_hosts.exists():
            return
        result = subprocess.run(
            ["ssh-keygen", "-q", "-R", cls.host_alias(node_id), "-f", str(known_hosts)],
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode != 0:
            raise OSError("Could not remove the node's host pin")

    @classmethod
    def run(
        cls,
        record: dict[str, Any],
        request: str,
        capture: bool = True,
        input_text: str | None = None,
        *,
        known_hosts: Path | None = None,
        timeout: float | None = None,
    ) -> subprocess.CompletedProcess:
        """Sends one request to a paired node.

        Args:
            record: The node's record.
            request: The request for `serve-job`.
            capture: Capture the output (True), or let it stream to this terminal.
            input_text: Text for the request's standard input, if any.
            known_hosts: A private provisional pin file when verifying a push.
            timeout: Seconds after which a node that says nothing counts as offline; None waits.
                A job list asked with one gives the search for the node the same limit.

        Returns:
            subprocess.CompletedProcess: The ssh process's result.
        """
        try:
            question = None
            if known_hosts is None and request == INFO_OPERATION and capture:
                question = cls._question(record)  # finding the node may rewrite its record
            if known_hosts is None:
                listing = request == LIST_REQUEST and timeout is not None
                bounded: dict[str, Any] = {"wait_s": timeout} if listing else {}
                argv = cls.ssh_command(record, request, **bounded)
            else:
                argv = cls.ssh_command(record, request, known_hosts=known_hosts)
            if known_hosts is None and request == INFO_OPERATION and capture and input_text is None:
                from dreamference.node.node_model_probe import PairedModelTrust

                trust = PairedModelTrust.current(record)
                info = trust.info(argv, timeout) if trust is not None else None
                if info is not None:
                    return cls._settle(question, info, trust)
            answer = subprocess.run(
                argv,
                capture_output=capture,
                text=True,
                errors="replace",
                input=input_text,
                timeout=timeout,
                check=False,
            )
            return cls._settle(question, answer)
        except (OSError, LookupError, subprocess.TimeoutExpired) as error:
            return subprocess.CompletedProcess([], 255, "", str(error))

    @classmethod
    def discover(cls, name: str) -> dict[str, str] | None:
        """Args: name: A node's name, address or id.

        Returns:
            Optional[Dict[str, str]]: The node as a browse shows it, or None.
        """
        wanted = name.strip().lower()
        typed_address = cls._is_address(wanted)
        for node in NodeBrowser.browse():
            if not NODE_ID.fullmatch(node.get("node") or ""):
                continue
            address = node["address"].lower()
            if typed_address:
                # Anyone can name a service after an address; only where it answers counts.
                if wanted in (address, address.split("%")[0]):
                    return node
                continue
            if wanted in (node["name"].lower(), node["address"].lower(), node["node"].lower()) or (
                len(wanted) >= MIN_PARTIAL_ID_LENGTH and node["node"].lower().startswith(wanted)
            ):
                return node
        return None

    @classmethod
    def _is_address(cls, text: str) -> bool:
        """Whether a typed name is an IP address.

        Args:
            text: What was typed.

        Returns:
            bool: Whether it is an IP address (an IPv6 one may carry its `%interface`).
        """
        try:
            ipaddress.ip_address(text.split("%")[0])
        except ValueError:
            return False
        return True

    @classmethod
    def save_approved_peer(cls, record: dict[str, Any]) -> None:
        """Publishes the verified peer while the primary holds its completion transaction."""
        cls.publish(record)

    @classmethod
    def _save(cls, record: dict[str, Any]) -> None:
        if not record.get("address_fixed"):
            record = {key: value for key, value in record.items() if key != ADDRESS_KEY}
        path = cls.record_path(record["node"])
        path.parent.mkdir(parents=True, exist_ok=True)
        cls._replace_pairing_text(path, json.dumps(record, indent=2) + "\n")

    @staticmethod
    def _replace_pairing_text(path: Path, text: str, *, encoding: str | None = None) -> None:
        """Flush a private staged file before replacing a pairing record."""
        descriptor, name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=path.parent)
        staging = Path(name)
        try:
            with os.fdopen(descriptor, "w", encoding=encoding) as handle:
                handle.write(text)
                handle.flush()
                os.fsync(handle.fileno())
            staging.replace(path)
        finally:
            staging.unlink(missing_ok=True)
