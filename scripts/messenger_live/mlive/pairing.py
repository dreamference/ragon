"""Pairs the harness's Telegram sender to a node account, as a phone does (AUTH §14.1).

Since 0.9.9 a node with accounts answers a chat only once it is bound to a signed-in user: the
bridge needs that user's pairing code (`ragon pair telegram`), the code sent to the bot from the
chat, and the node's service key to redeem it. The harness keeps its own test user for this
(`~/.config/dreamference/messenger-live-login`: the user name on one line, the password on the
next, mode 0600), signs it in inside the scratch home, asks for a code, sends the code from the
test account and waits for the bot's "Paired to" confirmation. Nothing is copied from another
home: a binding made here lives in the scratch home alone.
"""

from __future__ import annotations

import json
import os
import re
import stat
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

from .paths import config_dir

CODE_PATTERN: Final = re.compile(r"Pairing code for \w+: ([A-Za-z0-9]{6})\b")
CONFIRMATION: Final = "Paired to"
KEY_PREFIX: Final = "sk-ragon-"
COMMAND_TIMEOUT_S: Final = 120
CONFIRM_TIMEOUT_S: Final = 60.0

OWNER_STEP: Final = (
    "the harness has no node account to pair its Telegram sender with; the owner creates one once: "
    "write the user name and a password on two lines into ~/.config/dreamference/"
    "messenger-live-login (mode 600), then `sed -n 2p` of that file twice into "
    "`setsid -w ragon-admin node user add <user name>`"
)
NO_SERVICE_KEY: Final = (
    "this machine has no node service key (~/.config/dreamference/service-key), so the bridge "
    "cannot redeem a pairing code; the accounts service writes it at its next start on a build "
    "that has the key provisioning (`systemctl --user restart ragon-accounts.service`)"
)


class Unpairable(Exception):
    """The pairing cannot be made from here; the message says the one step the owner takes."""


def login_file() -> Path:
    """Where the test user's name and password are kept."""
    return config_dir() / "messenger-live-login"


def read_private(path: Path) -> str | None:
    """A file's text when it is ours and closed to group and other, else None."""
    try:
        info = path.stat()
        text = path.read_text()
    except OSError:
        return None
    if info.st_mode & (stat.S_IRWXG | stat.S_IRWXO) or info.st_uid != os.getuid():
        return None
    return text


def credentials(path: Path | None = None) -> tuple[str, str] | None:
    """The test user's name and password, or None while the file is missing or not private."""
    text = read_private(path or login_file())
    lines = (text or "").splitlines()
    if len(lines) < 2 or not lines[0].strip() or not lines[1]:
        return None
    return lines[0].strip(), lines[1]


def service_key(home: Path | None = None) -> str | None:
    """The node's service key (`RAGON_API_KEY`, else `~/.config/dreamference/service-key`)."""
    given = os.environ.get("RAGON_API_KEY", "").strip()
    if given.startswith(KEY_PREFIX):
        return given
    text = read_private((home or Path.home()) / ".config" / "dreamference" / "service-key")
    key = (text or "").strip()
    return key if key.startswith(KEY_PREFIX) else None


def is_bound(codex_home: Path, kind: str, identity: int) -> bool:
    """Whether the bridge's `bindings.json` holds a binding for the chat identity."""
    try:
        document = json.loads((codex_home / "chat" / "bindings.json").read_text())
    except (OSError, ValueError):
        return False
    bindings = document.get("bindings") if isinstance(document, dict) else None
    return isinstance(bindings, dict) and f"{kind}:{identity}" in bindings


def signed_in(ragon: Path, env: dict[str, str]) -> bool:
    """Whether the scratch home has a session (`ragon login status` exits 0)."""
    done = subprocess.run(
        [str(ragon), "login", "status"],
        env=env,
        capture_output=True,
        text=True,
        timeout=COMMAND_TIMEOUT_S,
        check=False,
    )
    return done.returncode == 0 and "Not signed in" not in done.stdout + done.stderr


def sign_in(ragon: Path, env: dict[str, str], user: str, password: str) -> None:
    """Signs the test user in to the scratch home (`ragon login --username U --password-stdin`)."""
    done = subprocess.run(
        [str(ragon), "login", "--username", user, "--password-stdin"],
        env=env,
        input=password + "\n",
        capture_output=True,
        text=True,
        timeout=COMMAND_TIMEOUT_S,
        check=False,
    )
    if done.returncode != 0:
        raise Unpairable(
            f"the test user could not sign in to the scratch home (exit {done.returncode})"
        )


def request_code(ragon: Path, env: dict[str, str], kind: str) -> str:
    """Asks the node for a pairing code (`ragon pair <kind>`) and returns it."""
    done = subprocess.run(
        [str(ragon), "pair", kind],
        env=env,
        capture_output=True,
        text=True,
        timeout=COMMAND_TIMEOUT_S,
        check=False,
    )
    found = CODE_PATTERN.search(done.stdout)
    if done.returncode != 0 or found is None:
        first = (done.stdout.strip().splitlines() or ["no output"])[0][:120]
        raise Unpairable(f"`ragon pair {kind}` gave no code (exit {done.returncode}): {first}")
    return found.group(1)


def pair(
    ragon: Path,
    env: dict[str, str],
    kind: str,
    send: Callable[[str], None],
    confirmed: Callable[[float], bool],
) -> None:
    """Pairs the sender: sign in if needed, get a code, send it, wait for "Paired to".

    Args:
        ragon: The tested build's `ragon`.
        env: The scratch home's environment, with the node's service key.
        kind: The chat kind (`telegram`).
        send: Sends a text from the test account into the bot's chat.
        confirmed: Waits up to the given seconds for the bot's confirmation; True when it came.

    Raises:
        Unpairable: A prerequisite is missing (the message says what), or the bot did not confirm.
    """
    if not env.get("RAGON_API_KEY"):
        raise Unpairable(NO_SERVICE_KEY)
    if not signed_in(ragon, env):
        login = credentials()
        if login is None:
            raise Unpairable(OWNER_STEP)
        sign_in(ragon, env, *login)
    code = request_code(ragon, env, kind)
    send(code)
    if not confirmed(CONFIRM_TIMEOUT_S):
        raise Unpairable(
            f"the bot did not answer the {kind} pairing code with '{CONFIRMATION}' "
            f"within {CONFIRM_TIMEOUT_S:.0f} s"
        )


def wait_for(predicate: Callable[[], bool], seconds: float, pump: Callable[[float], None]) -> bool:
    """Pumps updates until `predicate` holds or `seconds` pass."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return True
        pump(1.0)
    return predicate()
