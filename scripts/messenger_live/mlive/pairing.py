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

import ctypes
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
API_KEY_VARS: Final = ("RAGON_API_KEY", "OPENAI_API_KEY", "CODEX_API_KEY")
SERVED_ACCOUNT_FILE: Final = "served-account.json"
NOT_SIGNED_IN: Final = "Not signed in"
USING_API_KEY: Final = "Using API key"
SIGNED_IN_AS: Final = "Signed in as "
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


def _sddl_allows_only_owner(sddl: str, user_sid: str) -> bool:
    """Every allow entry of `sddl` names the owner or an administrator (the rest is refused)."""
    if not sddl or "NO_ACCESS_CONTROL" in sddl:  # nothing read, or a null DACL open to all
        return False
    user_sid = user_sid.upper()
    allowed = {"SY", "BA", "OW", "S-1-5-18", "S-1-5-32-544", "S-1-3-4", user_sid}
    if user_sid.endswith("-500"):  # Windows writes the built-in Administrator as `LA`
        allowed.add("LA")
    for ace in re.findall(r"\(([^()]*)\)", sddl):
        parts = ace.split(";")
        if len(parts) == 6 and parts[0] in {"A", "XA"}:
            who = parts[5].upper()
            if who.startswith("S-1-15-3-") and parts[2].upper() == "0X100020":
                continue
            if who not in allowed:
                return False
    return True


def _windows_is_private(path: Path) -> bool:
    from ctypes import wintypes

    win_dll = ctypes.WinDLL  # type: ignore[attr-defined]
    k32: ctypes.CDLL = win_dll("kernel32", use_last_error=True)
    adv: ctypes.CDLL = win_dll("advapi32", use_last_error=True)
    k32.GetCurrentProcess.restype = wintypes.HANDLE
    k32.CloseHandle.argtypes = [wintypes.HANDLE]
    k32.LocalFree.argtypes = [wintypes.HLOCAL]
    adv.OpenProcessToken.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.HANDLE),
    ]
    adv.GetTokenInformation.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    ]
    adv.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    adv.GetNamedSecurityInfoW.argtypes = [
        wintypes.LPCWSTR,
        ctypes.c_int,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_void_p),
    ]
    adv.GetNamedSecurityInfoW.restype = wintypes.DWORD
    adv.ConvertSecurityDescriptorToStringSecurityDescriptorW.argtypes = [
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(wintypes.ULONG),
    ]

    def sid_str(psid: int | None) -> str:
        ptr = ctypes.c_void_p()
        if not psid or not adv.ConvertSidToStringSidW(psid, ctypes.byref(ptr)) or not ptr.value:
            raise OSError("ConvertSidToStringSidW failed")
        try:
            return ctypes.wstring_at(ptr.value)
        finally:
            k32.LocalFree(ptr.value)

    token = wintypes.HANDLE()
    if not adv.OpenProcessToken(k32.GetCurrentProcess(), 0x0008, ctypes.byref(token)):
        return False
    try:
        size = wintypes.DWORD(0)
        adv.GetTokenInformation(token, 1, None, 0, ctypes.byref(size))
        buf = ctypes.create_string_buffer(size.value)
        if not adv.GetTokenInformation(token, 1, buf, size.value, ctypes.byref(size)):
            return False
        user_sid = sid_str(ctypes.c_void_p.from_buffer(buf).value).upper()
    except OSError:
        return False
    finally:
        k32.CloseHandle(token)

    owner, dacl, sd = ctypes.c_void_p(), ctypes.c_void_p(), ctypes.c_void_p()
    if (
        adv.GetNamedSecurityInfoW(
            str(path),
            1,
            0x05,
            ctypes.byref(owner),
            None,
            ctypes.byref(dacl),
            None,
            ctypes.byref(sd),
        )
        != 0
    ):
        return False
    try:
        if sid_str(owner.value).upper() not in {user_sid, "S-1-5-32-544", "S-1-5-18"}:
            return False
        sddl_ptr = ctypes.c_void_p()
        if not adv.ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.value, 1, 0x04, ctypes.byref(sddl_ptr), None
        ):
            return False
        try:
            sddl = ctypes.wstring_at(sddl_ptr.value) if sddl_ptr.value else ""
        finally:
            k32.LocalFree(sddl_ptr.value)
    except OSError:
        return False
    finally:
        k32.LocalFree(sd.value)
    if not sddl or "NO_ACCESS_CONTROL" in sddl:
        return False
    return _sddl_allows_only_owner(sddl, user_sid)


def read_private(path: Path) -> str | None:
    """A file's text when it is ours and closed to group and other, else None."""
    try:
        info = path.stat()
        text = path.read_text()
    except OSError:
        return None
    if os.name == "nt":
        return text if _windows_is_private(path) else None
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


def user_env(env: dict[str, str]) -> dict[str, str]:
    """`env` without API-key overrides, so `ragon login` and `ragon pair` act on `auth.json`."""
    return {key: value for key, value in env.items() if key not in API_KEY_VARS}


def _document(path: Path) -> dict[str, object]:
    try:
        document = json.loads(path.read_text())
    except (OSError, ValueError):
        return {}
    return document if isinstance(document, dict) else {}


def has_served_account(codex_home: Path) -> bool:
    """Whether `ragon web` can resolve the account `codex_home` serves.

    It is named by `served-account.json`, or by the one plain sign-in in `auth.json` together with
    the primary that the record beside it is bound to.
    """
    if _document(codex_home / "web" / SERVED_ACCOUNT_FILE).get("user_id") not in (None, ""):
        return True
    record, entry = _document(codex_home / "primary.json"), _document(codex_home / "auth.json")
    if record.get("kind") != "account" or not record.get("primary_id") or "version" in entry:
        return False
    tokens = entry.get("tokens")
    account_id = tokens.get("account_id") if isinstance(tokens, dict) else None
    return isinstance(account_id, str) and bool(account_id)


def bound_user(codex_home: Path, kind: str, identity: int) -> str | None:
    """The node user name `bindings.json` records for the chat identity, or None."""
    try:
        document = json.loads((codex_home / "chat" / "bindings.json").read_text())
    except (OSError, ValueError):
        return None
    bindings = document.get("bindings") if isinstance(document, dict) else None
    entry = bindings.get(f"{kind}:{identity}") if isinstance(bindings, dict) else None
    user = entry.get("username") if isinstance(entry, dict) else None
    key = entry.get("key") if isinstance(entry, dict) else None
    if isinstance(user, str) and user and isinstance(key, str) and key:
        return user
    return None


def is_bound(codex_home: Path, kind: str, identity: int, username: str | None = None) -> bool:
    """Whether the bridge's `bindings.json` holds a binding for the chat identity (to `username`, when named)."""
    found = bound_user(codex_home, kind, identity)
    return found is not None and (username is None or found == username)


def unbind(codex_home: Path, kind: str, identity: int) -> bool:
    """Drops an identity's entry from `bindings.json` (mode 0600) so the bot accepts a fresh code."""
    target = codex_home / "chat" / "bindings.json"
    try:
        document = json.loads(target.read_text())
    except (OSError, ValueError):
        return False
    bindings = document.get("bindings") if isinstance(document, dict) else None
    if not isinstance(bindings, dict) or bindings.pop(f"{kind}:{identity}", None) is None:
        return False
    part = target.with_suffix(".part")
    fd = os.open(part, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as out:
        out.write(json.dumps(document, indent=2) + "\n")
    part.replace(target)
    return True


def _ended(
    what: str, command: list[str], env: dict[str, str], stdin: str | None = None
) -> subprocess.CompletedProcess[str]:
    """Runs a `ragon` command to its end.

    Raises:
        Unpairable: It did not end in time. The timeout's own text holds the program's path, the
            test user's name and the output, so only `what` is said.
    """
    try:
        return subprocess.run(
            command,
            env=env,
            input=stdin or "",
            capture_output=True,
            text=True,
            timeout=COMMAND_TIMEOUT_S,
            check=False,
        )
    except subprocess.TimeoutExpired:
        raise Unpairable(f"{what} did not end within {COMMAND_TIMEOUT_S} s") from None


def signed_in(ragon: Path, env: dict[str, str], username: str | None = None) -> bool:
    """Whether the scratch home has an active user session (`auth.json` + `ragon login status`)."""
    clean = user_env(env)
    if (codex_home := clean.get("CODEX_HOME")) and not has_served_account(Path(codex_home)):
        return False
    done = _ended("the look at the test user's sign-in", [str(ragon), "login", "status"], clean)
    output = done.stdout + done.stderr
    if done.returncode != 0 or NOT_SIGNED_IN in output or USING_API_KEY in output:
        return False
    if username is not None and SIGNED_IN_AS in done.stdout:
        return f"{SIGNED_IN_AS}{username} (" in done.stdout
    return True


def primary_fingerprint(ragon: Path, env: dict[str, str]) -> str | None:
    """The fingerprint this machine's own node shows, or None with a `ragon` that asks for none.

    From 0.9.12 a first sign-in confirms the primary, and without a terminal that is
    `--fingerprint`. The harness asks its own machine's node on loopback, so what it shows is taken.
    """
    command = [str(ragon), "login", "--look", "--json"]
    done = _ended("the look at this machine's primary", command, user_env(env))
    try:
        shown = json.loads(done.stdout.strip().splitlines()[-1])
    except (IndexError, ValueError):
        return None
    certificate = shown.get("certificate") if isinstance(shown, dict) else None
    return certificate if isinstance(certificate, str) and certificate else None


def sign_in(ragon: Path, env: dict[str, str], user: str, password: str) -> None:
    """Signs the test user in to the scratch home (`ragon login --username U --password-stdin`)."""
    fingerprint = primary_fingerprint(ragon, env)
    confirmation = [] if fingerprint is None else ["--fingerprint", fingerprint]
    command = [str(ragon), "login", "--username", user, "--password-stdin", *confirmation]
    done = _ended("the test user's sign-in", command, user_env(env), password + "\n")
    if done.returncode != 0:
        confirmed = "not shown" if fingerprint is None else "confirmed"
        raise Unpairable(
            f"the test user could not sign in to the scratch home (exit {done.returncode}, "
            f"primary {confirmed})"
        )


def request_code(ragon: Path, env: dict[str, str], kind: str) -> str:
    """Asks the node for a pairing code (`ragon pair <kind>`) and returns it."""
    done = subprocess.run(
        [str(ragon), "pair", kind],
        env=user_env(env),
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


def prepare_home(
    ragon: Path,
    codex_home: Path,
    env: dict[str, str],
    kind: str,
    identity: int,
    *,
    has_service_key: bool = True,
) -> str | None:
    """Signs the scratch home in before `ragon web` starts, and drops any binding to another user.

    Args:
        ragon: The tested build's `ragon`.
        codex_home: The scratch `CODEX_HOME`.
        env: The scratch home's user environment.
        kind: The chat kind (`telegram`).
        identity: The sender's numeric chat user id.
        has_service_key: Whether the node's service key is available for the bridge.

    Returns:
        The test user's name when `messenger-live-login` is present, else None.

    Raises:
        Unpairable: A prerequisite is missing, or sign-in failed.
    """
    if not has_service_key:
        raise Unpairable(NO_SERVICE_KEY)
    login = credentials()
    username = login[0] if login is not None else None
    clean = user_env(env)
    if not signed_in(ragon, clean, username):
        if login is None:
            raise Unpairable(OWNER_STEP)
        sign_in(ragon, clean, *login)
    if username is not None and not is_bound(codex_home, kind, identity, username):
        unbind(codex_home, kind, identity)
    return username


def pair(
    ragon: Path,
    env: dict[str, str],
    kind: str,
    send: Callable[[str], None],
    confirmed: Callable[[float], bool],
    *,
    has_service_key: bool | None = None,
) -> None:
    """Pairs the sender: sign in if needed, get a code, send it, wait for "Paired to".

    Args:
        ragon: The tested build's `ragon`.
        env: The scratch home's environment.
        kind: The chat kind (`telegram`).
        send: Sends a text from the test account into the bot's chat.
        confirmed: Waits up to the given seconds for the bot's confirmation; True when it came.
        has_service_key: Whether the bridge has the node's service key; defaults to `RAGON_API_KEY` in `env`.

    Raises:
        Unpairable: A prerequisite is missing (the message says what), or the bot did not confirm.
    """
    if not (bool(env.get("RAGON_API_KEY")) if has_service_key is None else has_service_key):
        raise Unpairable(NO_SERVICE_KEY)
    login = credentials()
    username = login[0] if login is not None else None
    clean = user_env(env)
    if not signed_in(ragon, clean, username):
        if login is None:
            raise Unpairable(OWNER_STEP)
        sign_in(ragon, clean, *login)
    code = request_code(ragon, clean, kind)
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
