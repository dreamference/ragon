#!/usr/bin/env python3
"""The release gate's E11 (scripts/auth_e2e.sh): a test bot plays the phone on the Discord bridge.

Discord lets no bot DM another bot and no bot press a button, so the test node's bridge reads one
test bot in one channel of its home server like a DM (`[chat] discord_test_peer` and
`discord_test_channel`, ragon-rs/chat/src/discord.rs `TestPeer`). This script is that bot:

  1. pairs: the gate pipes `ragon pair discord`'s output (run as its test user) to stdin, and the
     bot sends `/pair <code>`; the bridge answers "Paired";
  2. asks a question whose answer names a fresh word, and waits for the bridge's answer with it;
  3. asks for a shell command that needs an approval, waits for the approval's buttons, declines
     (the bot sends the decline button's id; nothing runs) and waits for the bridge to close it.

Every wait is one blocking read of the bot's own Gateway connection with a deadline: no polling.

The one-time owner step (scripts/discord_gate_setup.sh) leaves, under ~/.config/dreamference/secrets/
(mode 600 each): `discord-test-bot-token` (the test bot's token: read here, never printed) and
`discord-test.json` ({"guild", "channel", "bridge_bot"}: ids). Without them the step is not set up.

  auth_e2e_discord.py --check    whether the owner step is done (0, or 4)
  ragon pair discord | auth_e2e_discord.py [TAG]

Exit: 0 pass; 1 fail; 4 not set up (the gate records E11 as "not run" and stays green).
"""

from __future__ import annotations

import base64
import ctypes
import json
import os
import re
import secrets
import socket
import ssl
import stat
import struct
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

API = "https://discord.com/api/v10"
USER_AGENT = "DiscordBot (https://ragon.invalid/gate, 1)"
NOT_SET_UP = 4
# GUILDS | GUILD_MESSAGES | MESSAGE_CONTENT (privileged: on for the TEST bot only, in its portal page).
INTENTS = 1 | (1 << 9) | (1 << 15)
PAIR_TIMEOUT_S = 60
ANSWER_TIMEOUT_S = int(os.environ.get("AUTH_E2E_DISCORD_ANSWER_S", "300"))
# `ragon pair discord` prints "Pairing code for discord: <code>" and "(or /pair <code>); it works once".
CODE = re.compile(r"/pair\s+([A-Za-z0-9-]+)")
SNOWFLAKE = re.compile(r"^[0-9]{1,20}$")


def secrets_dir() -> Path:
    return Path(
        os.environ.get("AUTH_E2E_DISCORD_SECRETS") or Path.home() / ".config/dreamference/secrets"
    )


class NotSetUp(Exception):
    pass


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


def private_file(path: Path) -> str:
    """A secret file's text; it must be the user's own and mode 600 (or tighter)."""
    try:
        info = path.stat()
    except FileNotFoundError as err:
        raise NotSetUp(f"{path.name} is missing") from err
    untrusted = (
        (info.st_uid != os.getuid() or bool(stat.S_IMODE(info.st_mode) & 0o077))
        if os.name != "nt"
        else not _windows_is_private(path)
    )
    if untrusted:
        raise SystemExit(f"FAIL: {path} must be yours and mode 600")
    return path.read_text(encoding="utf-8").strip()


def load_setup(folder: Path) -> tuple[str, dict[str, str]]:
    """The test bot's token and the ids: guild, channel, bridge_bot. NotSetUp when either is missing."""
    token = private_file(folder / "discord-test-bot-token")
    if not token:
        raise NotSetUp("discord-test-bot-token is empty")
    try:
        ids = json.loads(private_file(folder / "discord-test.json"))
    except json.JSONDecodeError as err:
        raise NotSetUp("discord-test.json is not JSON") from err
    out = {key: str(ids.get(key, "")) for key in ("guild", "channel", "bridge_bot")}
    bad = [key for key, value in out.items() if not SNOWFLAKE.match(value)]
    if bad:
        raise NotSetUp(f"discord-test.json lacks {', '.join(bad)}")
    return token, out


def pairing_code(text: str) -> str | None:
    """The code in `ragon pair discord`'s output ("... (or /pair <code>) ...")."""
    match = CODE.search(text)
    return match.group(1) if match else None


def mention(bridge_bot: str, text: str) -> str:
    return f"<@{bridge_bot}> {text}"


def custom_ids(message: dict) -> list[str]:
    """Every button id in a message's component rows, in order."""
    ids = []
    for row in message.get("components") or []:
        for item in row.get("components") or []:
            if isinstance(item.get("custom_id"), str):
                ids.append(item["custom_id"])
    return ids


def approval_ids(message: dict) -> list[str]:
    return [i for i in custom_ids(message) if i.startswith("a:")]


def closed(message: dict) -> bool:
    """The bridge closes an approval by replacing its buttons with a disabled `done:<id>` one."""
    return any(i.startswith("done:") for i in custom_ids(message))


class Rest:
    def __init__(self, token: str, root: str = API):
        self._auth = f"Bot {token}"
        self.root = root

    def call(self, method: str, path: str, body: dict | None = None) -> dict:
        data = json.dumps(body).encode() if body is not None else None
        request = urllib.request.Request(self.root + path, data=data, method=method)
        request.add_header("Authorization", self._auth)
        request.add_header("User-Agent", USER_AGENT)
        if data is not None:
            request.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                text = response.read().decode() or "{}"
        except urllib.error.HTTPError as err:  # the message names the path, never the token
            raise RuntimeError(f"{method} {path} answered {err.code}") from None
        return json.loads(text)

    def send(self, channel: str, content: str) -> dict:
        return self.call(
            "POST",
            f"/channels/{channel}/messages",
            {"content": content, "allowed_mentions": {"parse": [], "users": []}},
        )


class Socket:
    """A minimal RFC 6455 client over TLS: text frames out (masked), whole messages in."""

    def __init__(self, url: str, timeout: float = 30):
        parts = urlparse(url)
        host, port = parts.hostname or "", parts.port or 443
        raw = socket.create_connection((host, port), timeout=timeout)
        self.sock = ssl.create_default_context().wrap_socket(raw, server_hostname=host)
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        path = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
        self.sock.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: {USER_AGENT}\r\n\r\n".encode()
        )
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("the Gateway closed during the handshake")
            head += chunk
        status, _, self.buffer = head.partition(b"\r\n\r\n")
        if b" 101 " not in status.split(b"\r\n", 1)[0]:
            raise RuntimeError("the Gateway refused the upgrade")
        self.lock = threading.Lock()

    def send(self, payload: dict) -> None:
        data = json.dumps(payload).encode()
        mask = secrets.token_bytes(4)
        size = len(data)
        if size < 126:
            head = struct.pack("!BB", 0x81, 0x80 | size)
        elif size < 1 << 16:
            head = struct.pack("!BBH", 0x81, 0x80 | 126, size)
        else:
            head = struct.pack("!BBQ", 0x81, 0x80 | 127, size)
        body = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        with self.lock:
            self.sock.sendall(head + mask + body)

    def _exact(self, n: int) -> bytes:
        while len(self.buffer) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("the Gateway closed the connection")
            self.buffer += chunk
        out, self.buffer = self.buffer[:n], self.buffer[n:]
        return out

    def receive(self, deadline: float) -> dict:
        """The next JSON message; blocks until it arrives or the deadline passes (TimeoutError)."""
        message = b""
        while True:
            self.sock.settimeout(max(0.1, deadline - time.monotonic()))
            first, second = self._exact(2)
            size = second & 0x7F
            if size == 126:
                size = struct.unpack("!H", self._exact(2))[0]
            elif size == 127:
                size = struct.unpack("!Q", self._exact(8))[0]
            data = self._exact(size)
            opcode = first & 0x0F
            if opcode == 0x8:
                raise RuntimeError("the Gateway closed the connection")
            if opcode in (0x9, 0xA):  # ping, pong: not Gateway messages
                continue
            message += data
            if first & 0x80:
                return json.loads(message)

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


class Gateway:
    """The test bot's Gateway session: identify, a heartbeat on a timer, and blocking waits."""

    def __init__(self, rest: Rest, token: str):
        url = rest.call("GET", "/gateway/bot")["url"] + "/?v=10&encoding=json"
        self.ws = Socket(url)
        hello = self.ws.receive(time.monotonic() + 30)
        interval = hello["d"]["heartbeat_interval"] / 1000
        self.seq = None
        self.stopped = threading.Event()
        threading.Thread(target=self._beat, args=(interval,), daemon=True).start()
        self.ws.send(
            {
                "op": 2,
                "d": {
                    "token": token,
                    "intents": INTENTS,
                    "properties": {"os": "linux", "browser": "ragon-gate", "device": "ragon-gate"},
                },
            }
        )
        self.wait(lambda name, data: name == "READY", 30)

    def _beat(self, interval: float) -> None:
        while not self.stopped.wait(interval):  # a timer: one heartbeat per interval
            try:
                self.ws.send({"op": 1, "d": self.seq})
            except OSError:
                return

    def wait(self, accept, seconds: float):
        """Reads dispatches until `accept(name, data)` returns something truthy; TimeoutError at the deadline."""
        deadline = time.monotonic() + seconds
        while True:
            try:
                message = self.ws.receive(deadline)
            except TimeoutError:
                raise TimeoutError from None
            if message.get("s") is not None:
                self.seq = message["s"]
            if message.get("op") == 0:
                found = accept(message.get("t"), message.get("d") or {})
                if found:
                    return found
            elif message.get("op") in (7, 9):
                raise RuntimeError("the Gateway asked for a reconnect")

    def close(self) -> None:
        self.stopped.set()
        self.ws.close()


# The bridge's own sentences in place of an answer (ragon-rs/chat/src/hub.rs).
NOTICE_STARTS = (
    "Ragon is not reachable right now:",
    "The answer failed:",
    "Your account's sessions",
)


def from_bridge(ids: dict[str, str], name: str, data: dict) -> bool:
    return (
        name in ("MESSAGE_CREATE", "MESSAGE_UPDATE")
        and data.get("channel_id") == ids["channel"]
        and (data.get("author") or {}).get("id") == ids["bridge_bot"]
    )


def answered(ids: dict[str, str], name: str, data: dict, word: str) -> str | None:
    """The bridge's finished reply to the question, or None for anything else it writes meanwhile.

    Skipped: the pairing's confirmation, the status line and a draft that grows into the word.
    """
    said = (data.get("content") or "").strip()
    if not from_bridge(ids, name, data) or not said or "Paired" in said:
        return None
    if said.startswith("Working on it…") or (said != word and word.startswith(said)):
        return None
    return said


def run(rest: Rest, gateway, ids: dict[str, str], pairing_output: str, tag: str) -> list[str]:
    """The three round trips; returns the failures (empty: a pass). Prints one line per stage."""
    channel, bridge = ids["channel"], ids["bridge_bot"]
    code = pairing_code(pairing_output)
    if not code:
        return ["no pairing code in `ragon pair discord`'s output"]
    rest.send(channel, mention(bridge, f"/pair {code}"))
    try:
        gateway.wait(
            lambda n, d: from_bridge(ids, n, d) and "Paired" in (d.get("content") or ""),
            PAIR_TIMEOUT_S,
        )
    except TimeoutError:
        return ["the bridge did not confirm the pairing"]
    print("paired: the bridge confirmed")

    word = f"e11-{tag}"
    rest.send(channel, mention(bridge, f"Reply with only this word and nothing else: {word}"))
    try:
        said = gateway.wait(lambda n, d: answered(ids, n, d, word), ANSWER_TIMEOUT_S)
    except TimeoutError:
        return [f"no answer naming {word} within {ANSWER_TIMEOUT_S} s"]
    if said != word:
        kind = "an error" if said.startswith(NOTICE_STARTS) else "another text"
        return [f"the bridge sent {kind} of {len(said)} characters instead of {word}"]
    print("answer: the bridge's reply was the word")

    # A phone chat thread runs with approval_policy "never" (policy.json), so a shell command is never
    # asked about. The phone's real approval is Night Shift's confirmation: `/night add` asks to queue it.
    rest.send(channel, mention(bridge, f"/night add e11-{tag} phase 0 probe"))
    try:
        message = gateway.wait(
            lambda n, d: d if from_bridge(ids, n, d) and approval_ids(d) else None, ANSWER_TIMEOUT_S
        )
    except TimeoutError:
        return [
            f"no approval asked within {ANSWER_TIMEOUT_S} s (/night add needs a Night Shift repository on the node)"
        ]
    decline = approval_ids(message)[-1]
    rest.send(channel, mention(bridge, decline))
    try:
        gateway.wait(
            lambda n, d: from_bridge(ids, n, d) and d.get("id") == message.get("id") and closed(d),
            PAIR_TIMEOUT_S,
        )
    except TimeoutError:
        return ["the bridge did not close the approval after the answer"]
    print("approval: asked, declined by the test peer, closed by the bridge")
    return []


def main(argv: list[str]) -> int:
    try:
        token, ids = load_setup(secrets_dir())
    except NotSetUp as err:
        print(f"not set up: {err} (run scripts/discord_gate_setup.sh once)")
        return NOT_SET_UP
    if argv[1:] == ["--check"]:
        print("set up: the test bot's token and ids are in place")
        return 0
    pairing_output = sys.stdin.read()
    tag = (
        argv[1]
        if len(argv) > 1 and re.fullmatch(r"[0-9a-f]{4,32}", argv[1])
        else secrets.token_hex(6)
    )
    rest = Rest(token)
    gateway = None
    try:
        gateway = Gateway(rest, token)
        failures = run(rest, gateway, ids, pairing_output, tag)
    except (OSError, RuntimeError, KeyError, ValueError, TimeoutError) as err:
        failures = [f"{type(err).__name__}: {err}"]
    finally:
        if gateway is not None:
            gateway.close()
    for failure in failures:
        print(f"FAIL: {failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
