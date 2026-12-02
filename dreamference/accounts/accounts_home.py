"""A Ragon home of its own for a second account on a node: its own Unix user, its own `ragon web`.

A node's owner runs Ragon in their own home (`~/.ragon`). When a second person gets an account on
the same node (for example someone who reaches Ragon only through a Signal bridge of their own),
their threads, phone files and chat-to-thread map must never sit where the owner's sessions can
read them, and the reverse. A sandboxed command reads everything its Unix user can read, so the
only boundary that holds is a separate Unix user: each further account gets one
(`ragon-acct-<id>`), a 0700 home under `/var/lib/ragon-accounts/<id>`, and a `ragon web` of its
own on a loopback port that serves only that account (`served-account.json`). The account's
bridges reach it on that port with their binding keys; nothing of it lives in a bridge's folder.

`ragon-admin node user home NAME --port N` writes the systemd unit and the root script that sets
this up (both readable, nothing run): creating a Unix user and a system unit needs root, which the
admin tool never has. The script is idempotent: a second run changes nothing.
"""

import json
import re
import shlex
import shutil
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_store import AccountsError
from dreamference.config.unit_log_directives import UnitLogDirectives

HOMES: Final[str] = "/var/lib/ragon-accounts"
USER_PREFIX: Final[str] = "ragon-acct-"
UNIT_PREFIX: Final[str] = "ragon-web-acct-"
INSTALL_MOUNT: Final[str] = "/opt/ragon-node"
ID_LENGTH: Final[int] = 12
MIN_ID: Final[int] = 4
LOWEST_PORT: Final[int] = 1024
HIGHEST_PORT: Final[int] = 65535
SERVED_ACCOUNT: Final[str] = "web/served-account.json"


class AccountsHome:
    """The layout, unit and root script of one account's own home."""

    @staticmethod
    def short_id(user_id: str) -> str:
        """The account's id as it appears in the Unix user, the folder and the unit names.

        Args:
            user_id: The accounts service's id of the user.

        Returns:
            str: Its first letters and digits, lower case, at most 12.

        Raises:
            AccountsError: When the id has too few letters or digits to name a user.
        """
        short = re.sub(r"[^a-z0-9]", "", str(user_id).lower())[:ID_LENGTH]
        if len(short) < MIN_ID:
            raise AccountsError("This account's id is too short to name a Unix user.")
        return short

    @classmethod
    def layout(cls, user: dict[str, Any], port: int, install: Path) -> dict[str, str]:
        """Where everything of the account's home goes.

        Args:
            user: The account (`user_id`, `username`).
            port: The loopback port of its `ragon web`.
            install: The node's Ragon install (the folder holding `bin/ragon`).

        Returns:
            dict[str, str]: The Unix user, home, Ragon home, unit name and the rest.

        Raises:
            AccountsError: On a port outside 1024..65535 or an install without `bin/ragon`.
        """
        if not LOWEST_PORT <= port <= HIGHEST_PORT:
            raise AccountsError(f"Pick a port from {LOWEST_PORT} to {HIGHEST_PORT}.")
        if not (install / "bin" / "ragon").is_file():
            raise AccountsError(f"No Ragon install at {install} (bin/ragon is missing).")
        short = cls.short_id(str(user["user_id"]))
        home = f"{HOMES}/{short}"
        return {
            "id": short,
            "user_id": str(user["user_id"]),
            "username": str(user["username"]),
            "unix_user": f"{USER_PREFIX}{short}",
            "home": home,
            "codex_home": f"{home}/.ragon",
            "unit": f"{UNIT_PREFIX}{short}.service",
            "port": str(port),
            "install": str(install),
        }

    @staticmethod
    def unit_text(layout: dict[str, str]) -> str:
        """The system unit of the account's `ragon web`.

        The node's install is bound read-only into the unit, so the account's user needs no access
        to the owner's home, which the unit hides altogether (`ProtectHome=yes`).
        """
        text = "\n".join(
            [
                "[Unit]",
                f"Description=Ragon web for account {layout['id']} (its own home)",
                "After=network-online.target",
                "",
                "[Service]",
                f"User={layout['unix_user']}",
                f"Group={layout['unix_user']}",
                f"Environment=HOME={layout['home']}",
                f"Environment=CODEX_HOME={layout['codex_home']}",
                f"Environment=PATH={INSTALL_MOUNT}/bin:/usr/local/bin:/usr/bin:/bin",
                f"BindReadOnlyPaths={layout['install']}:{INSTALL_MOUNT}",
                f"ExecStart={INSTALL_MOUNT}/bin/ragon web serve --port {layout['port']}",
                "ProtectHome=yes",
                "ProtectSystem=strict",
                f"ReadWritePaths={layout['home']}",
                "PrivateTmp=yes",
                "UMask=0077",
                "Restart=on-failure",
                "RestartSec=5",
                "",
                "[Install]",
                "WantedBy=multi-user.target",
                "",
            ]
        )
        return UnitLogDirectives.inject(text, "web", system=True)

    @staticmethod
    def served_account_text(layout: dict[str, str]) -> str:
        """`served-account.json`: the one account the home's `ragon web` lets in."""
        return json.dumps({"user_id": layout["user_id"], "username": layout["username"]}) + "\n"

    @classmethod
    def root_script(cls, layout: dict[str, str], unit_file: Path, served_file: Path) -> str:
        """The root script that creates the user, the home and the unit (idempotent).

        Args:
            layout: From `layout`.
            unit_file: Where the unit text was written.
            served_file: Where `served-account.json` was written.

        Returns:
            str: A bash script for `sudo bash`.
        """
        q = {key: shlex.quote(value) for key, value in layout.items()}
        unit, served = shlex.quote(str(unit_file)), shlex.quote(str(served_file))
        return "\n".join(
            [
                "#!/bin/bash",
                f"# Ragon: a home of its own for account {layout['id']}: Unix user {layout['unix_user']},",
                f"# folder {layout['home']} (0700), and {layout['unit']} on 127.0.0.1:{layout['port']}.",
                "set -euo pipefail",
                '[ "$(id -u)" = 0 ] || { echo "Run it as root: sudo bash $0"; exit 1; }',
                f"U={q['unix_user']}; H={q['home']}; R={q['codex_home']}",
                'getent passwd "$U" >/dev/null || useradd --system --user-group'
                ' --home-dir "$H" --no-create-home --shell /usr/sbin/nologin "$U"',
                f"install -d -m 0755 -o root -g root {HOMES}",
                'install -d -m 0700 -o "$U" -g "$U" "$H" "$R" "$R/web"',
                f'install -m 0600 -o "$U" -g "$U" {served} "$R/{SERVED_ACCOUNT}"',
                f"D=/etc/systemd/system/{q['unit']}",
                f'if ! cmp -s {unit} "$D"; then',
                f'  install -m 0644 -o root -g root {unit} "$D"',
                "  systemctl daemon-reload",
                f"  systemctl try-restart {q['unit']}",
                "fi",
                f"systemctl enable --now {q['unit']}",
                f"echo 'Ready: {layout['unit']} serves account {layout['id']} on"
                f" 127.0.0.1:{layout['port']}.'",
                "",
            ]
        )

    @classmethod
    def render(cls, user: dict[str, Any], port: int, install: Path, out: Path) -> dict[str, str]:
        """Writes the unit, `served-account.json` and the root script into `out` (0700).

        Returns:
            dict[str, str]: The layout plus the paths of the three files.
        """
        layout = cls.layout(user, port, install)
        out.mkdir(mode=0o700, parents=True, exist_ok=True)
        out.chmod(0o700)
        unit_file = out / layout["unit"]
        served_file = out / "served-account.json"
        script_file = out / f"home-{layout['id']}.sh"
        unit_file.write_text(cls.unit_text(layout), encoding="utf-8")
        served_file.write_text(cls.served_account_text(layout), encoding="utf-8")
        script_file.write_text(cls.root_script(layout, unit_file, served_file), encoding="utf-8")
        for path in (unit_file, served_file):
            path.chmod(0o644)
        script_file.chmod(0o700)
        return {**layout, "unit_file": str(unit_file), "script": str(script_file)}

    @staticmethod
    def default_install() -> Path | None:
        """The node's Ragon install: the folder above the `bin/` holding `ragon` on PATH."""
        found = shutil.which("ragon")
        return Path(found).resolve().parent.parent if found else None
