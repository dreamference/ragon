"""The managed settings an operator gives one account's remote sessions (tracker #892).

`<gate state>/managed-config/<account id>.toml` holds Codex settings for that account. Every remote
session on a node runs in one shared app-server, so the settings cannot come from that server's own
login: the gate knows who attached, and adds them to the requests of that connection which start or
load a thread, as Codex's own `config` overrides. The app-server checks them with its config loader
like any other setting. They are defaults: a setting that the client sends itself stays.

`GET /backend-api/wham/config/bundle` answers the same file in Codex's bundle format.

Stdlib only; it is staged beside the gate's service like `model_gate_placement.py`.
"""

import json
import re
import tomllib
from collections.abc import Awaitable, Callable, Iterator
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from dreamference.vllm_server.model_gate_router import WsLink

BUNDLE_PATH: Final[str] = "/backend-api/wham/config/bundle"
BUNDLE_DIR: Final[str] = "managed-config"
BUNDLE_LIMIT: Final[int] = 64 * 1024
ACCOUNT_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
# The requests that make the app-server load a thread's configuration.
LOADING_METHODS: Final[frozenset[str]] = frozenset({"thread/start", "thread/resume", "thread/fork"})
TEXT: Final[int] = 0x1
CLOSE: Final[int] = 0x8
DOT: Final[str] = "."
BUFFER: Final[int] = 64 * 1024


class ManagedConfig:
    """Reads an account's managed settings and adds them to its requests."""

    @classmethod
    def contents(cls, state_dir: str, account: str | None) -> str | None:
        """The account's TOML text; None when the operator gave it none.

        Raises:
            ValueError: The file is too large or is not TOML that JSON can carry.
            OSError: The file cannot be read.
        """
        if account is None or not ACCOUNT_ID.fullmatch(account):
            return None
        try:
            with (Path(state_dir) / BUNDLE_DIR / f"{account}.toml").open("rb") as handle:
                data = handle.read(BUNDLE_LIMIT + 1)
        except FileNotFoundError:
            return None
        if len(data) > BUNDLE_LIMIT:
            msg = "managed configuration exceeds its size limit"
            raise ValueError(msg)
        text = data.decode("utf-8")
        cls.table(text)
        return text

    @classmethod
    def table(cls, text: str) -> dict[str, Any]:
        """The settings in a TOML text; a date, which no setting is, is a ValueError."""
        table = tomllib.loads(text)
        try:
            json.dumps(table, allow_nan=False)
        except TypeError as err:
            msg = "managed configuration holds a date or time"
            raise ValueError(msg) from err
        return table

    @classmethod
    def bundle(cls, account: str, text: str | None) -> dict[str, Any]:
        """The answer of Codex's bundle route."""
        if text is None:
            return {}
        fragment = {"id": account, "name": "Managed configuration", "contents": text}
        return {"config_toml": {"enterprise_managed": [fragment]}}

    @classmethod
    def leaves(cls, table: dict[str, Any], prefix: str = "") -> Iterator[tuple[str, Any]]:
        """The table as Codex's dotted overrides.

        An override replaces what is at its path, so a table is given setting by setting. One with a
        dot in a key has no dotted form and is given whole.
        """
        for key, value in table.items():
            path = prefix + key
            if isinstance(value, dict) and value and not any(DOT in name for name in value):
                yield from cls.leaves(value, f"{path}.")
            else:
                yield path, value

    @classmethod
    def add(cls, method: str, params: dict[str, Any], settings: dict[str, Any]) -> dict[str, Any]:
        """The request's params with the managed settings the client did not set itself."""
        if method not in LOADING_METHODS or not settings:
            return params
        given = params.get("config")
        if given is not None and not isinstance(given, dict):
            return params  # the app-server refuses it
        config: dict[str, Any] = dict(given or {})
        for path, value in cls.leaves(settings):
            cls.put(config, path, value)
        return {**params, "config": config}

    @classmethod
    def put(cls, config: dict[str, Any], path: str, value: Any) -> None:  # noqa: ANN401
        """Adds one setting unless the client gave it, a part of it or something in its place.

        A client may name a setting as `a.b` or inside a table `a`. The overrides have no order in the
        app-server, so a setting under a table that the client sent goes into that table.
        """
        if any(key == path or key.startswith(f"{path}.") for key in config):
            return
        parts = path.split(".")
        for size in range(1, len(parts)):
            above = ".".join(parts[:size])
            if above in config:
                if isinstance(config[above], dict):
                    inner = dict(config[above])
                    cls.put_inside(inner, parts[size:], value)
                    config[above] = inner
                return
        config[path] = value

    @classmethod
    def put_inside(cls, table: dict[str, Any], parts: list[str], value: Any) -> None:  # noqa: ANN401
        """Sets a setting that is missing in a nested table, copying what it changes."""
        name = parts[0]
        if len(parts) == 1:
            table.setdefault(name, value)
            return
        inner = table.get(name, {})
        if isinstance(inner, dict):
            inner = dict(inner)
            cls.put_inside(inner, parts[1:], value)
            table[name] = inner

    @classmethod
    async def carry(
        cls,
        client: "WsLink",
        server: "WsLink",
        settings: dict[str, Any],
        limit: int,
        refused: Callable[[bytes], Awaitable[bool]] | None = None,
    ) -> None:
        """Hands a client's frames to the app-server until it closes, adding the settings.

        Everything but a request that loads a thread goes on with its own bytes; a message in parts
        goes on in one piece. The other direction is copied by the caller, so nothing is written to
        the client here.

        Args:
            client: The client's side, only read.
            server: The app-server's side, only written.
            settings: The account's managed settings.
            limit: The largest message, in bytes.
            refused: Answers a text message that must not go on, and says so.

        Raises:
            ValueError: A break of the WebSocket rules.
        """
        parts = bytearray()
        kind = 0
        while True:
            final, opcode, payload = await client.read_frame()
            if opcode >= CLOSE:
                await cls.write(server, opcode, payload)
                if opcode == CLOSE:
                    break
                continue
            if (opcode == 0) != (kind != 0):
                msg = "frame order"
                raise ValueError(msg)
            kind = kind or opcode
            parts += payload
            if len(parts) > limit:
                msg = "message too large"
                raise ValueError(msg)
            if final:
                data = bytes(parts)
                if kind != TEXT:
                    await cls.write(server, kind, data)
                elif refused is None or not await refused(data):
                    await cls.write(server, kind, cls.changed(data, settings))
                parts.clear()
                kind = 0
        while await client.reader.read(BUFFER):  # the app-server answers; the client hangs up
            pass

    @classmethod
    async def write(cls, server: "WsLink", opcode: int, payload: bytes) -> None:
        """One frame to the app-server."""
        server.writer.write(server.frame(opcode, payload))
        await server.writer.drain()

    @classmethod
    def changed(cls, data: bytes, settings: dict[str, Any]) -> bytes:
        """A client message with the settings added where it loads a thread, else as it is."""
        if not settings:
            return data
        try:
            message = json.loads(data)
        except (ValueError, RecursionError):
            return data  # the app-server answers it
        if not isinstance(message, dict) or message.get("method") not in LOADING_METHODS:
            return data
        params = message.get("params")
        if params is not None and not isinstance(params, dict):
            return data
        message["params"] = cls.add(message["method"], params or {}, settings)
        return json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
