"""A secondary's emergency page (specs/DREAMFERENCE_RAGON_ADMIN_UI.md RQ-25.1-25.3, row A31, T36).

When the primary is down, each secondary keeps a small page at the node itself: its status,
"restart the model server" and "make this node the primary". `ragon web` on the secondary serves
the page and runs `ragon-admin node emergency status|restart|promote --json` for it; this module is
that command's single implementation.

- Status needs nothing more.
- Restart and promote need an emergency code. Only `sudo ragon-admin node emergency-code`, run with
  the real `sudo` at the node, mints one: it writes the code's SHA-256 and a 10-minute expiry to the
  root helper's state folder and shows the code once. The page's code is checked through the
  helper's `emergency-check` verb, which uses it up; five wrong codes delete the file. Ragon's tools
  and agent sandboxes have no `sudo`, so they cannot mint one.
- Promote also needs the backup passphrase: it restores accounts and settings from the newest
  backup onto this node and makes it the primary (open question 6). It is refused while the
  primary still answers: then the move-primary wizard on the primary moves it.
- Without the root helper, or on Windows or a Mac, the two changing actions are greyed with the
  reason and the command that fixes it.

The code and the passphrase arrive on standard input as JSON, never as arguments.
"""

import argparse
import contextlib
import hashlib
import io
import json
import os
import platform
import secrets
import socket
import stat
import subprocess
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final
from urllib.parse import unquote, urlsplit

from dreamference.admin.catalogue import SECRET_MAX
from dreamference.admin.root_ticket import RootTicket
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node import primary_door
from dreamference.vllm_server.host_root_helper import (
    EMERGENCY_FAILS,
    EMERGENCY_FILE,
    HELPER_PATH,
    STATE_DIR,
)
from dreamference.vllm_server.host_safety_setup import MANUAL_HELPER_INSTALL

if TYPE_CHECKING:
    from dreamference.admin.backups import AdminBackups

CODE_DIGITS: Final[int] = 8
CODE_TTL_S: Final[int] = 600
IPV6_MARK: Final[str] = ":"
HTTPS: Final[str] = "https"
RESTART_LOG: Final[Path] = Path("~/.local/share/dreamference/logs/emergency-restart.log")
ACCOUNTS: Final[str] = "accounts"
MAX_PORT: Final[int] = 65535
HOST_PUNCTUATION: Final[str] = ".-"
MATCH: Final[str] = "match"
LINUX: Final[str] = "Linux"
PROBE_TIMEOUT_S: Final[float] = 3.0
MAX_CODE_INPUT: Final[int] = 256
# A JSON surrogate pair can take twelve ASCII bytes per passphrase character.
BODY_CAP: Final[int] = 16 * 1024
STATUS: Final[str] = "status"
RESTART: Final[str] = "restart"
VERBS: Final[tuple[str, ...]] = (STATUS, RESTART, "promote")
MINT_COMMAND: Final[str] = "sudo ragon-admin node emergency-code"
HELPER_COMMAND: Final[str] = MANUAL_HELPER_INSTALL
PAGE_PATH: Final[str] = "/emergency"

MESSAGES: Final[dict[str, str]] = {
    "needs_sudo": f"Run this with sudo at the node itself: {MINT_COMMAND}",
    "minted": (
        f"Emergency code (works once, for 10 minutes; type it on this node's emergency page,"
        f" {PAGE_PATH} on its ragon web, opened at the node itself):"
    ),
    "not_secondary": "This node is not a secondary. The emergency page is for a secondary whose primary is down.",
    "no_helper": "Install the root helper first.",
    "unsupported": "The emergency actions need a Linux node. On Windows or a Mac, use the node's terminal.",
    "no_code": f"Enter the emergency code. Make one at the node with: {MINT_COMMAND}",
    "bad_code": f"That code does not match, has expired or was used. Make a new one at the node with: {MINT_COMMAND}",
    "large_input": "The request is too large.",
    "large_passphrase": f"The backup passphrase may contain at most {SECRET_MAX} characters.",
    "no_passphrase": "Enter the backup passphrase: promote restores accounts and settings from the newest backup.",
    "primary_up": "The primary still answers. Move the primary with the move-primary wizard on the primary instead.",
    "no_backup": (
        "There is no backup with the primary's accounts to restore from, so this node cannot"
        " become the primary here."
    ),
    "restore_failed": "The newest backup could not be restored: {reason}",
    "unreadable_newer": (
        "These newer backups do not open: {files} ({reason}). Nothing was restored, because an"
        " older backup can hold older accounts. To restore an older one all the same, move these"
        " files out of the backup folder and try again."
    ),
    "half_promoted": (
        "The backup {file} was restored, but making this node the primary failed: {reason}"
        " Finish at the node with: ragon-admin node primary --self"
    ),
    "restarting": (
        "The model server on port {port} is being stopped and started again with its configured"
        " options (a few minutes). Its output goes to {log}. Check again to see it running."
    ),
    "restart_failed": (
        "The model server could not be restarted: {reason} The code was used up;"
        f" make a new one at the node with: {MINT_COMMAND}"
    ),
    "promoted": (
        "This node is the primary now. Restored from {file}. On the returning node, run "
        "ragon-admin node primary "
        "<this node's ID> to rejoin as a secondary. Its local accounts stay closed until confirmed."
    ),
    "bad_input": "The request could not be read.",
}


def _tcp_open(host: str, port: int) -> bool:
    """Whether something accepts a TCP connection at host:port within the probe timeout."""
    try:
        with socket.create_connection((host, port), timeout=PROBE_TIMEOUT_S):
            return True
    except (OSError, ValueError):
        # ValueError: the resolver refuses the name itself (UnicodeError: a label over 63
        # characters or an empty one; an embedded NUL), whatever the advertisement carried.
        return False


def _gate_down(host: str, node_id: str) -> bool:
    """Whether the pinned primary's door, proven to be its own, says that its gate does not run."""
    from dreamference.accounts.accounts_secondary import AccountsSecondary

    try:
        pinned = AccountsSecondary.ca_path(node_id).read_bytes()
    except OSError:
        return False  # Nobody could prove to be the primary.
    return primary_door.PrimaryDoor(host, node_id, PROBE_TIMEOUT_S).gate_is_down(pinned)


def _admin_argv(*args: str) -> list[str]:
    """`ragon-admin <args>` by the path of this node's own program: PATH may not name it."""
    from dreamference.node.node_serve import NodeServe

    return [NodeServe.admin_executable(), *args]


def _spawn_detached(argv: list[str]) -> None:
    """Start a long command in its own session, so it outlives the page's short request.

    Its output is appended to RESTART_LOG, so a refusal (a memory preflight, say) can be read.
    """
    log = RESTART_LOG.expanduser()
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("ab") as out:
        subprocess.Popen(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=out,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )


def restart_argv(port: int) -> list[str]:
    """`server stop --port P` then `server start --port P`, one detached shell, fixed arguments.

    `server start` refuses while the old server still holds the memory, so it is stopped first
    (as `node_serve` does when the main model changes); stopping a stopped server is no failure.
    """
    program = _admin_argv()[0]
    script = '"$0" server stop --port "$1"; exec "$0" server start --port "$1"'
    return ["/bin/sh", "-c", script, program, str(port)]


def start_server(port: int) -> None:
    """Runs `server start --port P` on its own, with its output in RESTART_LOG.

    Raises:
        OSError: The command did not start.
    """
    _spawn_detached(_admin_argv("server", "start", "--port", str(port)))


def _model_port() -> int:
    """The configured model server port (`NodeAdvertiser.model_port`)."""
    from dreamference.node.node_advertiser import NodeAdvertiser

    return NodeAdvertiser.model_port()


def _locate_primary(node_id: str) -> str | None:
    """The pinned primary's gate URL from its advertisement, None when it is not advertised."""
    from dreamference.accounts.accounts_secondary import AccountsSecondary

    return AccountsSecondary.find_primary(node_id)


def _has_backup() -> bool:
    """Whether any backup file is in reach (checked before the one-time code is used)."""
    from dreamference.admin.backups import AdminBackups

    return bool(backup_candidates(AdminBackups()))


def _host_port(address: tuple[str, int]) -> str:
    host, port = address
    return f"[{host}]:{port}" if IPV6_MARK in host else f"{host}:{port}"


def gate_address(url: object) -> tuple[str, int] | None:
    """Host and port of a gate URL as `AccountsSecondary.gate_url` writes it (IPv6 in brackets)."""
    if not isinstance(url, str):
        return None
    try:
        parts = urlsplit(url.strip())
        port = parts.port or DEFAULT_MODEL_PORT
    except ValueError:
        return None
    if parts.scheme != HTTPS or not parts.hostname:
        return None
    return unquote(parts.hostname), port


def backup_candidates(backups: "AdminBackups") -> list[tuple[str | None, str]]:
    """(destination, file) of every backup promote may restore, newest first.

    A secondary usually has no destination of its own: the primary's backups sit on a share it
    also mounts (RQ-25.1), so the stored destination and every place `backup.destinations` lists
    are searched. File names sort by time; all are kept, because a name does not tell a member's
    backup from the primary's and `_restore_newest` stops at the first that holds accounts.
    """
    found: dict[str, str | None] = dict.fromkeys(backups.backups())
    for place in backups.destinations():
        for name in backups.backups(destination=place):
            found.setdefault(name, place)
    return [(found[name], name) for name in sorted(found, reverse=True)]


def _read_backup(path: Path, limit: int) -> bytes:
    """A backup file's bytes: a regular file (no link followed) of at most `limit` bytes.

    Raises:
        OSError: Not a regular file, too large, or unreadable.
    """
    fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    with os.fdopen(fd, "rb") as handle:
        info = os.fstat(handle.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
            raise OSError(f"not a backup file: {path.name}")
        return handle.read(limit + 1)[:limit]


def _restore_newest(passphrase: str, backups: "AdminBackups | None" = None) -> str:
    """Restore the newest backup that holds an account store; return its name ("" when none).

    A share may also hold members' backups, which carry no account store (a member keeps none);
    those are skipped, so a member's newer backup never replaces the primary's accounts. Each
    candidate is opened read-only (authenticated and decrypted, `AdminBackups.open`); only the
    chosen one goes through `restore`, so a skipped one leaves no key or destination behind.

    A newer candidate that does not open may hold newer accounts, so nothing older is restored
    over it unsaid: the search goes on only to name every such file at once.

    Raises:
        ValueError: No candidate opened with this passphrase (the first refusal's reason), or
            newer ones than the found backup did not open (their names).
    """
    from dreamference.admin.backups import MAX_BYTES, NODE_SECTIONS, AdminBackups

    if backups is None:
        backups = AdminBackups()
    refusals: list[str] = []
    unreadable: list[str] = []
    for place, name in backup_candidates(backups):
        try:
            folder = (
                backups.check_stored_destination()
                if place is None
                else backups.check_destination(place)
            )
            opened = backups.open(
                _read_backup(folder / name, MAX_BYTES), passphrase, expected_name=name
            )
        except Exception as error:  # noqa: BLE001 - the backup layer's refusal, said on the page
            refusals.append(str(error) or type(error).__name__)
            unreadable.append(name)
            continue
        if ACCOUNTS not in opened:
            continue
        if unreadable:
            files = ", ".join(unreadable)
            raise ValueError(MESSAGES["unreadable_newer"].format(files=files, reason=refusals[0]))
        with contextlib.redirect_stdout(io.StringIO()):
            # Not the old primary's identity: this node takes over under its own.
            backups.restore(name, passphrase, destination=place, only=NODE_SECTIONS)
        return name
    if refusals:
        raise ValueError(refusals[0])
    return ""


def _become_primary() -> None:
    """`ragon-admin node primary --self`, its lines kept off standard output (the page reads JSON there).

    Raises:
        RuntimeError: The command refused, with what it said.
    """
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.accounts.primary_writer import PrimaryWriter
    from dreamference.node.node_serve import NodeServe
    from dreamference.node.node_settings import NodeSettings

    own = _own_id()
    if not own:
        raise RuntimeError("The restored node has no node ID.")
    store = AccountsStore.default_path()
    previous = NodeSettings.read_value("account_promotion")
    former = NodeSettings.pinned_primary() or ""
    PrimaryWriter.promote(store, own, previous if type(previous) is int else 0, former)
    _, number = PrimaryWriter.promotion(store)
    NodeSettings.write_value("account_promotion", number)
    if former:
        NodeServe.keep_role_key(former)

    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        code = AccountsMigrate.run_primary(argparse.Namespace(primary_self=True, primary_id=None))
    if code != 0:
        raise RuntimeError(said.getvalue().strip() or f"exit {code}")


def _advertisement() -> dict[str, Any]:
    """`~/.config/dreamference/node-advertise.json`, or {} when missing or unreadable."""
    path = Path("~/.config/dreamference/node-advertise.json").expanduser()
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return value if isinstance(value, dict) else {}


def _own_id() -> str:
    path = Path("~/.config/dreamference/node-id").expanduser()
    try:
        return path.read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def parse_primary_url(url: object) -> tuple[str, int] | None:
    """`https://<host>[:<port>]` as host and port (8000 when absent), like the web server's reader."""
    if not isinstance(url, str):
        return None
    rest = url.strip()
    if not rest.startswith("https://"):
        return None
    rest = rest[len("https://") :].rstrip("/")
    host, _, port_text = rest.partition(":")
    port = DEFAULT_MODEL_PORT
    if port_text:
        if not (port_text.isascii() and port_text.isdigit()) or not 0 < int(port_text) <= MAX_PORT:
            return None
        port = int(port_text)
    if not host or not all(ch.isalnum() or ch in HOST_PUNCTUATION for ch in host):
        return None
    return host.lower(), port


@dataclass
class Emergency:
    """The emergency page's actions; every side effect is a field a test replaces."""

    helper_path: str = HELPER_PATH
    code_file: str = EMERGENCY_FILE
    fails_file: str = EMERGENCY_FAILS
    run: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run
    clock: Callable[[], float] = time.time
    system: Callable[[], str] = platform.system
    advertisement: Callable[[], dict[str, Any]] = _advertisement
    own_id: Callable[[], str] = _own_id
    reachable: Callable[[str, int], bool] = _tcp_open
    gate_down: Callable[[str, str], bool] = _gate_down
    spawn: Callable[[list[str]], None] = _spawn_detached
    model_port: Callable[[], int] = _model_port
    locate: Callable[[str], str | None] = _locate_primary
    has_backup: Callable[[], bool] = _has_backup
    restore_newest: Callable[[str], str] = _restore_newest
    become_primary: Callable[[], None] = _become_primary

    # --- the code ---------------------------------------------------------------------------

    def mint(self, euid: int | None = None) -> str:
        """Write a new code's hash and expiry for the helper and return the code.

        Args:
            euid: The effective user id (the process's by default); only root may mint.

        Returns:
            str: The code, shown once.

        Raises:
            PermissionError: Not run as root.
        """
        if (os.geteuid() if euid is None else euid) != 0:
            raise PermissionError(MESSAGES["needs_sudo"])
        code = "".join(secrets.choice("0123456789") for _ in range(CODE_DIGITS))
        digest = hashlib.sha256(code.encode()).hexdigest()
        expires = int(self.clock()) + CODE_TTL_S
        folder = Path(self.code_file).parent
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        folder.chmod(0o700)
        import fcntl

        # The helper's `emergency-check` holds this lock while it reads, counts and deletes.
        lock = os.open(f"{self.code_file}.lock", os.O_WRONLY | os.O_CREAT, 0o600)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX)
            Path(self.fails_file).unlink(missing_ok=True)
            staged = Path(f"{self.code_file}.new")
            staged.unlink(missing_ok=True)
            fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(f"{digest} {expires}\n")
            staged.replace(self.code_file)
        finally:
            os.close(lock)
        return code

    def code_matches(self, code: str) -> bool:
        """Ask the helper's `emergency-check`, which uses the code up (a match works once)."""
        try:
            answer = RootTicket.call(
                "emergency-check", [], payload=code, helper_path=self.helper_path, run=self.run
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return answer.returncode == 0 and answer.stdout.strip() == MATCH

    # --- what the page shows ------------------------------------------------------------------

    def _pinned(self) -> str:
        """The pinned primary's id ("" when this node is not a secondary)."""
        pinned = self.advertisement().get("primary")
        return pinned.strip() if isinstance(pinned, str) else ""

    def _primary(self) -> tuple[str, tuple[str, int] | None]:
        primary = self._pinned()
        address = parse_primary_url(self.advertisement().get("primary_url"))
        if address is None and primary:
            # `node primary <id>` pins only the id: find the primary where it advertises itself.
            # Not advertised means not answering, which the reachability probe then reports.
            address = gate_address(self.locate(primary))
        return primary, address

    def _answers(self, host: str, port: int) -> bool:
        """Whether the primary answers, at its door too: its model port may be closed.

        The door's socket is systemd's and accepts connections without a gate behind it. That counts as
        no answer only when the primary itself says so there; a door that proves nothing is an answer.
        """
        if self.reachable(host, port):
            return True
        return self.reachable(host, primary_door.DOOR_PORT) and not self.gate_down(
            host, self._pinned()
        )

    def helper_present(self) -> bool:
        """Whether the root helper is installed and this user may run it without a password."""
        try:
            probe = self.run(
                RootTicket.command("probe", [], self.helper_path),
                input="",
                capture_output=True,
                text=True,
                timeout=PROBE_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return probe.returncode == 0

    def _greyed(self) -> dict[str, Any] | None:
        """Why the two changing actions are greyed, or None when they are offered."""
        if self.system() != LINUX:
            return {"reason": MESSAGES["unsupported"], "command": None}
        if not self.helper_present():
            return {"reason": MESSAGES["no_helper"], "command": HELPER_COMMAND}
        return None

    def status(self) -> dict[str, Any]:
        """The page's status: this node, its primary and whether it answers, the model server."""
        primary, address = self._primary()
        port = self.model_port()
        secondary = bool(primary)
        half = self._half_refusal()
        greyed = (
            self._greyed() if secondary else {"reason": MESSAGES["not_secondary"], "command": None}
        )
        actions = {
            verb: {"available": greyed is None, **(greyed or {"reason": None, "command": None})}
            for verb in ("restart", "promote")
        }
        if greyed is None and half:
            actions["restart"] = {"available": False, "reason": half, "command": None}
        return {
            "ok": True,
            "node": self.own_id() or None,
            "secondary": secondary,
            "primary": {
                "id": primary or None,
                "address": _host_port(address) if address else None,
                "reachable": address is not None and self._answers(*address),
            },
            "modelServer": {
                "port": port,
                "running": self.reachable("127.0.0.1", port),
            },
            "actions": actions,
            "mint": MINT_COMMAND,
        }

    # --- the two changing actions -------------------------------------------------------------

    def _refusal(self) -> str | None:
        if not self._pinned():
            return MESSAGES["not_secondary"]
        greyed = self._greyed()
        return None if greyed is None else greyed["reason"]

    @staticmethod
    def _half_refusal() -> str | None:
        """Why the model server of an advisor machine is not started, or None on another machine."""
        from dreamference.advisor.serve_only import NO_SERVER, AdvisorServeOnly

        return NO_SERVER if AdvisorServeOnly.on() else None

    def restart(self, code: str) -> dict[str, Any]:
        """Restart the model server with its configured options, after a valid code."""
        refused = self._refusal() or self._half_refusal() or self._code_refusal(code)
        if refused:
            return {"ok": False, "error": refused}
        port = self.model_port()
        try:
            self.spawn(restart_argv(port))
        except OSError as error:
            return {"ok": False, "error": MESSAGES["restart_failed"].format(reason=error)}
        summary = MESSAGES["restarting"].format(port=port, log=RESTART_LOG)
        return {"ok": True, "summary": summary}

    def _promote_refusal(self, code: str, passphrase: str) -> str | None:
        """Why promote is refused, or None after the code matched (and was used up).

        The passphrase and the primary's silence are checked before the code, so a refusal for
        those does not use the code up.
        """
        refused = self._refusal()
        if refused:
            return refused
        if not passphrase:
            return MESSAGES["no_passphrase"]
        _, address = self._primary()
        if address is not None and self._answers(*address):
            return MESSAGES["primary_up"]
        if not self.has_backup():
            return MESSAGES["no_backup"]
        return self._code_refusal(code)

    def _code_refusal(self, code: str) -> str | None:
        """Why the code is refused, or None when it matched (and was used up)."""
        if not code:
            return MESSAGES["no_code"]
        if not self.code_matches(code):
            return MESSAGES["bad_code"]
        return None

    def promote(self, code: str, passphrase: str) -> dict[str, Any]:
        """Restore the newest backup onto this node and make it the primary, after a valid code."""
        refused = self._promote_refusal(code, passphrase)
        if refused:
            return {"ok": False, "error": refused}
        try:
            restored = self.restore_newest(passphrase)
        except Exception as error:  # noqa: BLE001 - the backup layer's refusal, said on the page
            reason = str(error) or type(error).__name__
            return {"ok": False, "error": MESSAGES["restore_failed"].format(reason=reason)}
        if not restored:
            return {"ok": False, "error": MESSAGES["no_backup"]}
        try:
            self.become_primary()
        except Exception as error:  # noqa: BLE001 - said on the page with the way to finish
            reason = str(error) or type(error).__name__
            return {
                "ok": False,
                "error": MESSAGES["half_promoted"].format(file=restored, reason=reason),
            }
        summary = MESSAGES["promoted"].format(file=restored)
        return {"ok": True, "summary": summary, "restored": restored}

    def answer(self, verb: str, stdin_text: str) -> dict[str, Any]:
        """One page request: `verb` with the JSON body the web server passed on standard input."""
        if verb == STATUS:
            return self.status()
        if len(stdin_text) > BODY_CAP:
            return {"ok": False, "error": MESSAGES["large_input"]}
        try:
            body = json.loads(stdin_text or "{}")
        except ValueError:
            body = None
        if not isinstance(body, dict):
            return {"ok": False, "error": MESSAGES["bad_input"]}
        code = body.get("code")
        code = code.strip()[:MAX_CODE_INPUT] if isinstance(code, str) else ""
        if verb == RESTART:
            return self.restart(code)
        passphrase = body.get("passphrase")
        passphrase = passphrase if isinstance(passphrase, str) else ""
        if len(passphrase) > SECRET_MAX:
            return {"ok": False, "error": MESSAGES["large_passphrase"]}
        return self.promote(code, passphrase)


__all__ = [
    "CODE_DIGITS",
    "CODE_TTL_S",
    "MESSAGES",
    "STATE_DIR",
    "VERBS",
    "Emergency",
    "parse_primary_url",
]
