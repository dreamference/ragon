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

import hashlib
import json
import os
import platform
import secrets
import shutil
import socket
import subprocess
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from typing import Final

from dreamference.admin.root_ticket import RootTicket
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.vllm_server.host_root_helper import EMERGENCY_FAILS
from dreamference.vllm_server.host_root_helper import EMERGENCY_FILE
from dreamference.vllm_server.host_root_helper import HELPER_PATH
from dreamference.vllm_server.host_root_helper import STATE_DIR

CODE_DIGITS: Final[int] = 8
CODE_TTL_S: Final[int] = 600
PROBE_TIMEOUT_S: Final[float] = 3.0
MAX_SECRET: Final[int] = 256
VERBS: Final[tuple[str, ...]] = ("status", "restart", "promote")
MINT_COMMAND: Final[str] = "sudo ragon-admin node emergency-code"
HELPER_COMMAND: Final[str] = "sudo ragon-admin host root-helper install"

MESSAGES: Final[dict[str, str]] = {
    "needs_sudo": f"Run this with sudo at the node itself: {MINT_COMMAND}",
    "minted": "Emergency code (works once, for 10 minutes; type it on this node's emergency page):",
    "not_secondary": "This node is not a secondary. The emergency page is for a secondary whose primary is down.",
    "no_helper": "Install the root helper first.",
    "unsupported": "The emergency actions need a Linux node. On Windows or a Mac, use the node's terminal.",
    "no_code": f"Enter the emergency code. Make one at the node with: {MINT_COMMAND}",
    "bad_code": f"That code does not match, has expired or was used. Make a new one at the node with: {MINT_COMMAND}",
    "no_passphrase": "Enter the backup passphrase: promote restores accounts and settings from the newest backup.",
    "primary_up": "The primary still answers. Move the primary with the move-primary wizard on the primary instead.",
    "no_backup": "There is no backup to restore from, so this node cannot become the primary here.",
    "restore_failed": "The newest backup could not be restored: {reason}",
    "restarting": "The model server is restarting with its configured options.",
    "promoted": "This node is the primary now. When the old primary comes back, it joins as a secondary.",
    "bad_input": "The request could not be read.",
}


def _tcp_open(host: str, port: int) -> bool:
    """Whether something accepts a TCP connection at host:port within the probe timeout."""
    try:
        with socket.create_connection((host, port), timeout=PROBE_TIMEOUT_S):
            return True
    except OSError:
        return False


def _admin_argv(*args: str) -> list[str]:
    """`ragon-admin <args>`: the user's install (as `ragon web` runs it), else the one on PATH."""
    installed = Path("~/.local/bin/ragon-admin").expanduser()
    program = str(installed) if installed.exists() else (shutil.which("ragon-admin") or "ragon-admin")
    return [program, *args]


def _spawn_detached(argv: list[str]) -> None:
    """Start a long command in its own session, so it outlives the page's short request."""
    subprocess.Popen(  # noqa: S603 - a fixed argument list
        argv,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )


def _restore_newest(passphrase: str) -> str:
    """Restore accounts and settings from the newest backup; return its name ("" when none)."""
    from dreamference.admin.backups import AdminBackups  # noqa: PLC0415 - heavy, only for promote

    backups = AdminBackups()
    names = backups.backups()
    if not names:
        return ""
    backups.restore(names[0], passphrase)
    return names[0]


def _become_primary() -> None:
    """The steps of `ragon-admin node primary --self`."""
    from dreamference.accounts.accounts_migrate import AccountsMigrate  # noqa: PLC0415
    from dreamference.node.node_identity import NodeIdentity  # noqa: PLC0415

    AccountsMigrate.choose_primary(None)
    AccountsMigrate.advertise()
    AccountsMigrate.follow_role()
    AccountsMigrate.provision_service_key(NodeIdentity.read())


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
        if not port_text.isdigit() or not 0 < int(port_text) < 65536:
            return None
        port = int(port_text)
    if not host or not all(ch.isalnum() or ch in ".-" for ch in host):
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
    spawn: Callable[[list[str]], None] = _spawn_detached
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
        Path(self.fails_file).unlink(missing_ok=True)
        staged = Path(f"{self.code_file}.new")
        staged.unlink(missing_ok=True)
        fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(f"{digest} {expires}\n")
        staged.replace(self.code_file)
        return code

    def code_matches(self, code: str) -> bool:
        """Ask the helper's `emergency-check`, which uses the code up (a match works once)."""
        try:
            answer = RootTicket.call("emergency-check", [], payload=code, helper_path=self.helper_path, run=self.run)
        except (OSError, subprocess.SubprocessError):
            return False
        return answer.returncode == 0 and answer.stdout.strip() == "match"

    # --- what the page shows ------------------------------------------------------------------

    def _primary(self) -> tuple[str, tuple[str, int] | None]:
        advert = self.advertisement()
        pinned = advert.get("primary")
        primary = pinned.strip() if isinstance(pinned, str) else ""
        return primary, parse_primary_url(advert.get("primary_url"))

    def helper_present(self) -> bool:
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
        if self.system() != "Linux":
            return {"reason": MESSAGES["unsupported"], "command": None}
        if not self.helper_present():
            return {"reason": MESSAGES["no_helper"], "command": HELPER_COMMAND}
        return None

    def status(self) -> dict[str, Any]:
        """The page's status: this node, its primary and whether it answers, the model server."""
        primary, address = self._primary()
        secondary = bool(primary)
        greyed = self._greyed() if secondary else {"reason": MESSAGES["not_secondary"], "command": None}
        actions = {
            verb: {"available": greyed is None, **(greyed or {"reason": None, "command": None})}
            for verb in ("restart", "promote")
        }
        return {
            "ok": True,
            "node": self.own_id() or None,
            "secondary": secondary,
            "primary": {
                "id": primary or None,
                "address": f"{address[0]}:{address[1]}" if address else None,
                "reachable": bool(address) and self.reachable(*address),
            },
            "modelServer": {
                "port": DEFAULT_MODEL_PORT,
                "running": self.reachable("127.0.0.1", DEFAULT_MODEL_PORT),
            },
            "actions": actions,
            "mint": MINT_COMMAND,
        }

    # --- the two changing actions -------------------------------------------------------------

    def _refusal(self) -> str | None:
        primary, _ = self._primary()
        if not primary:
            return MESSAGES["not_secondary"]
        greyed = self._greyed()
        return None if greyed is None else greyed["reason"]

    def restart(self, code: str) -> dict[str, Any]:
        """Restart the model server with its configured options, after a valid code."""
        refused = self._refusal()
        if refused:
            return {"ok": False, "error": refused}
        if not code:
            return {"ok": False, "error": MESSAGES["no_code"]}
        if not self.code_matches(code):
            return {"ok": False, "error": MESSAGES["bad_code"]}
        self.spawn(_admin_argv("server", "start"))
        return {"ok": True, "summary": MESSAGES["restarting"]}

    def promote(self, code: str, passphrase: str) -> dict[str, Any]:
        """Restore the newest backup onto this node and make it the primary, after a valid code.

        The passphrase and the primary's silence are checked before the code, so a refusal for
        those does not use the code up.
        """
        refused = self._refusal()
        if refused:
            return {"ok": False, "error": refused}
        if not passphrase:
            return {"ok": False, "error": MESSAGES["no_passphrase"]}
        _, address = self._primary()
        if address and self.reachable(*address):
            return {"ok": False, "error": MESSAGES["primary_up"]}
        if not code:
            return {"ok": False, "error": MESSAGES["no_code"]}
        if not self.code_matches(code):
            return {"ok": False, "error": MESSAGES["bad_code"]}
        try:
            restored = self.restore_newest(passphrase)
        except Exception as error:  # noqa: BLE001 - the backup layer's refusal, said on the page
            return {"ok": False, "error": MESSAGES["restore_failed"].format(reason=str(error) or type(error).__name__)}
        if not restored:
            return {"ok": False, "error": MESSAGES["no_backup"]}
        self.become_primary()
        return {"ok": True, "summary": MESSAGES["promoted"], "restored": restored}

    def answer(self, verb: str, stdin_text: str) -> dict[str, Any]:
        """One page request: `verb` with the JSON body the web server passed on standard input."""
        if verb == "status":
            return self.status()
        try:
            body = json.loads(stdin_text[: MAX_SECRET * 4] or "{}")
        except ValueError:
            body = None
        if not isinstance(body, dict):
            return {"ok": False, "error": MESSAGES["bad_input"]}
        code = body.get("code")
        code = code.strip()[:MAX_SECRET] if isinstance(code, str) else ""
        if verb == "restart":
            return self.restart(code)
        passphrase = body.get("passphrase")
        passphrase = passphrase[:MAX_SECRET] if isinstance(passphrase, str) else ""
        return self.promote(code, passphrase)


__all__ = ["CODE_DIGITS", "CODE_TTL_S", "MESSAGES", "STATE_DIR", "VERBS", "Emergency", "parse_primary_url"]
