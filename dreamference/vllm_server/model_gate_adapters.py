"""The model gate's adapter rules (specs/DREAMFERENCE_RAGON_ADAPTERS.md §8.3, §10.1).

Copied beside `model_gate_service.py` into the gate's container and imported by it, so it uses
the standard library only. The gate is where an adapter is selected and loaded: a request names
`<base>+<name>`; the gate looks the name up in the list `server start` verified
(`adapters-<port>.json` in its state folder, read on every request like the run's record), refuses
one that is not there (404, or 503 while the list cannot be read; never the base in its place),
loads it into the engine on first use from the path recorded there (hashing its files first),
unloads the least recently used one past the engine's limit, and rewrites the id to SGLang's
`<base>:<name>` on the way in and back on the way out (ragon-serve takes `<base>+<name>` as it is,
so nothing is rewritten for it; the list names the engine). Nothing a request says ever becomes a
path, a client may not name an engine-side adapter itself, and the engine's load and unload
endpoints are refused on the public port. The engine is started with an API key that only the gate
holds, which it adds to every request it forwards.
"""

import asyncio
import hashlib
import json
from collections import OrderedDict
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

LIST_FILE: Final[str] = "adapters.json"
# `listing()`'s answer while the list is there and cannot be read: every rule holds, none is served.
NOT_KNOWN: Final[dict[str, object]] = {"adapters": {}}
KEY_FILE: Final[str] = "engine.key"
ADAPTER_SEPARATOR: Final[str] = "+"
ENGINE_SEPARATOR: Final[str] = ":"
ENGINE_RAGON: Final[str] = "ragon"
ENGINE_FIELD: Final[str] = "engine"
LIBRARY_NAME_FIELD: Final[str] = "library_name"

# Refused on the public port whatever the gate's state: only the gate loads adapters.
REFUSED_PATHS: Final[tuple[str, ...]] = (
    "/load_lora_adapter",
    "/load_lora_adapter_from_tensors",
    "/unload_lora_adapter",
)
# The endpoints whose body names a model; the gate reads and rewrites theirs.
GENERATION_PATHS: Final[tuple[str, ...]] = (
    "/v1/responses",
    "/v1/chat/completions",
    "/v1/completions",
)
MODELS_PATH: Final[str] = "/v1/models"
ENGINE_TIMEOUT_S: Final[float] = 120.0
# To learn whether the engine holds an adapter, the wait for another one's load included. The answer
# is a short list over loopback, so an engine that needs longer is stuck; a person waits this once.
INVENTORY_TIMEOUT_S: Final[float] = 10.0
NO_INVENTORY: Final[str] = "the engine did not say in time which adapters it holds"
CHUNK: Final[int] = 1 << 20
HTTP_OK: Final[int] = 200
LORA_PATH_FIELD: Final[str] = "lora_path"
FRAMING_LENGTH: Final[str] = "length"
FRAMING_CHUNKED: Final[str] = "chunked"
CRLF: Final[bytes] = b"\r\n"
ADAPTER_FIELDS: Final[tuple[str, ...]] = ("version", "display_name", "description", "trust")
CHUNKED: Final[bytes] = b"chunked"


class ModelGateAdapters:
    """What the gate does with adapters: the list, the checks, the loader and the rewrites."""

    def __init__(self, state_dir: str, upstream: tuple[str, int]) -> None:
        """Keeps where the list is and where the engine is.

        Args:
            state_dir: The gate's state folder (its list, `engine.key`).
            upstream: The engine's loopback address and port.
        """
        self.state_dir = state_dir
        self.upstream = upstream
        # Set when the engine was given no adapters: a list in the folder is not this engine's.
        self.base_only = False
        # This gate's own list; a gate started before the lists had ports reads the old one.
        self.list_file = LIST_FILE
        # What the engine held when it was last asked, least recently used first: the order alone is
        # the gate's own. The engine can restart without the gate, so no request relies on this.
        self.loaded: OrderedDict[str, bool] = OrderedDict()
        # One load at a time: a load makes room against the count of what is loaded, and two
        # concurrent loads would each count without the other and leave the engine over its limit.
        self.load_lock = asyncio.Lock()

    # -- the list and the key ------------------------------------------------------------------

    def listing(self) -> dict[str, object] | None:
        """The adapters `server start` verified for the served base.

        Returns:
            dict[str, object] | None: `base` (the served id), `max_loaded` and `adapters` (name to
            `path`, `files`, `display_name`, `description`, `version`, `trust`); None when the
            server serves no adapters; `NOT_KNOWN` while the list cannot be read. The engine then
            still wants its key, and what a client may not ask for stays refused.
        """
        if self.base_only:
            return None
        try:
            return self.read_list(Path(self.state_dir) / self.list_file)
        except (OSError, ValueError):
            return NOT_KNOWN

    @staticmethod
    def read_list(path: Path) -> dict[str, object] | None:
        """The one reader of a gate's list, for the gate and for `AdapterLists`.

        Args:
            path: The list's file.

        Returns:
            dict[str, object] | None: Its record, with a dict of `adapters`; None when there is
            none.

        Raises:
            OSError: It cannot be read.
            ValueError: It is not a list of adapters.
        """
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            if path.is_symlink():  # What it leads to may only be away.
                raise
            return None
        if not isinstance(record, dict) or not isinstance(record.get("adapters"), dict):
            raise ValueError("it is not a list of adapters")
        return record

    def key(self) -> str | None:
        """The engine's API key, which only the gate holds.

        Returns:
            str | None: The key, or None when there is none.
        """
        try:
            with (Path(self.state_dir) / KEY_FILE).open(encoding="utf-8") as handle:
                return handle.read().strip() or None
        except (OSError, ValueError):
            return None

    # -- the request ---------------------------------------------------------------------------

    @classmethod
    def refusal(cls, status: int, code: str, message: str) -> tuple[int, dict[str, object]]:
        """An answer in the API's own error shape.

        Args:
            status: The HTTP status.
            code: The error's code.
            message: What the person reads.

        Returns:
            tuple[int, dict[str, object]]: The status and the body.
        """
        kind = "invalid_request_error" if status < 500 else "service_unavailable"  # noqa: PLR2004
        return status, {"error": {"message": message, "type": kind, "code": code, "param": "model"}}

    def check(
        self, record: dict[str, object], listing: dict[str, object]
    ) -> tuple[int, dict[str, object]] | str | None:
        """Decides what a generation request's body asks for.

        Args:
            record: The request's JSON body.
            listing: `listing()`'s answer.

        Returns:
            tuple | str | None: A refusal (status and body); the adapter's name when the request
            names one that may be served; None for the base.
        """
        model = record.get("model")
        if LORA_PATH_FIELD in record:
            return self.refusal(
                400,
                "adapter_not_allowed",
                "Name an adapter as <base>+<name>; lora_path is refused.",
            )
        if not isinstance(model, str) or ADAPTER_SEPARATOR not in model:
            if isinstance(model, str) and ENGINE_SEPARATOR in model:
                return self.refusal(400, "adapter_not_allowed", "Name an adapter as <base>+<name>.")
            return None
        base, _, name = model.partition(ADAPTER_SEPARATOR)
        adapters = listing.get("adapters")
        if not isinstance(adapters, dict) or name not in adapters:
            return self.not_listed(name, listing)
        if base != listing.get("base"):
            return self.refusal(
                404,
                "adapter_base_mismatch",
                f"The adapter {name} is for {listing.get('base')}, not {base}.",
            )
        return name

    @classmethod
    def not_listed(cls, name: str, listing: dict[str, object]) -> tuple[int, dict[str, object]]:
        """The refusal of an adapter the list does not name.

        Args:
            name: The adapter's name.
            listing: `listing()`'s answer.

        Returns:
            tuple[int, dict[str, object]]: The status and the body.
        """
        if listing is NOT_KNOWN:
            return cls.refusal(
                503,
                "adapter_unavailable",
                f"The adapter {name} cannot be served now: the node's adapter list cannot be read.",
            )
        return cls.refusal(
            404,
            "adapter_not_installed",
            f"The adapter {name} is not installed on this node (`ragon-admin adapter list`); "
            "`/adapter off` or a new session uses the base model.",
        )

    @classmethod
    def unserved(
        cls, model: object, served: list[str] | None
    ) -> tuple[int, dict[str, object]] | None:
        """The refusal of an adapter's name at a gate that serves no adapters (#1706).

        The engine of such a start was given none, and SGLang answers a name it does not know
        with the base: `<base>+<name>` is refused as `not_listed` refuses it, never answered by
        the base in its place. A name the engine lists itself goes on.

        Args:
            model: The request's `model`.
            served: The ids the engine lists, None when it did not answer: a 503 then, no 404.

        Returns:
            tuple[int, dict[str, object]] | None: The status and the body, or None.
        """
        if not isinstance(model, str) or ADAPTER_SEPARATOR not in model:
            return None
        name = model.partition(ADAPTER_SEPARATOR)[2]
        if served is None:
            return cls.refusal(
                503,
                "adapter_unavailable",
                f"The adapter {name} cannot be served now: the model server does not answer.",
            )
        return None if model in served else cls.not_listed(name, {"adapters": {}})

    # -- the loader ----------------------------------------------------------------------------

    async def ensure_loaded(self, name: str, listing: dict[str, object]) -> str | None:
        """Loads an adapter into the engine if it is not loaded, once under concurrent requests.

        The engine is asked every time: one that restarted holds only what it was started with.

        Args:
            name: An adapter of the list.
            listing: `listing()`'s answer.

        Returns:
            str | None: None when it is loaded; otherwise why it could not be.
        """
        deadline = asyncio.get_running_loop().time() + INVENTORY_TIMEOUT_S
        try:
            async with asyncio.timeout_at(deadline):
                # A loaded adapter does not wait behind another adapter's load. `loaded` is read
                # after the answer: a load that made room meanwhile took the name out, and the
                # answer is then old.
                held = await self.held(listing) if name in self.loaded else []
                if held is None:
                    return NO_INVENTORY
                if name in held and name in self.loaded:
                    self.loaded.move_to_end(name)
                    return None
                await self.load_lock.acquire()
        except TimeoutError:
            return NO_INVENTORY
        try:
            return await self.load(name, listing, deadline)
        finally:
            self.load_lock.release()

    async def load(self, name: str, listing: dict[str, object], deadline: float) -> str | None:
        """Loads an adapter that the engine does not hold; the caller has the load lock.

        Args:
            name: An adapter of the list.
            listing: `listing()`'s answer.
            deadline: When the engine must have said what it holds, in the loop's time.

        Returns:
            str | None: None when it is loaded; otherwise why it could not be.
        """
        try:
            async with asyncio.timeout_at(deadline):
                known = await self.sync(listing)
        except TimeoutError:
            known = False
        if not known:
            return NO_INVENTORY
        await self.unload_unlisted(listing)
        if name in self.loaded:
            self.loaded.move_to_end(name)
            return None
        adapters = listing["adapters"]
        entry = adapters[name] if isinstance(adapters, dict) else {}
        problem = await asyncio.to_thread(self.files_problem, entry)
        if problem:
            return problem
        if not await self.make_room(int(str(listing.get("max_loaded") or 8))):
            return "the engine did not unload another adapter to make room for it"
        # ragon-serve takes the adapter's name in its library; SGLang the path.
        status, body = await self.engine_call(
            "POST",
            "/load_lora_adapter",
            {
                "lora_name": name,
                "lora_path": entry.get(LIBRARY_NAME_FIELD) or entry["path"],
            },
        )
        if status != HTTP_OK or not self.succeeded(body):
            shown = body[:300].decode("utf-8", "replace") or "no answer"
            return f"the engine did not load {name}: {shown}"
        self.loaded[name] = True
        return None

    @classmethod
    def succeeded(cls, body: bytes) -> bool:
        """Whether an engine's 200 answer to a load or unload says it worked (`success: false` does not).

        Args:
            body: The answer's body.

        Returns:
            bool: False only when the body is JSON that reports a failure.
        """
        try:
            record = json.loads(body)
        except ValueError:
            return True
        return not (isinstance(record, dict) and record.get("success") is False)

    @classmethod
    def separator(cls, listing: dict[str, object]) -> str:
        """The separator the served engine writes between base and adapter in a model id.

        Args:
            listing: `listing()`'s answer; its `engine` is `ragon` for ragon-serve.

        Returns:
            str: `+` for ragon-serve, `:` for SGLang (and for a list that names no engine).
        """
        return ADAPTER_SEPARATOR if listing.get(ENGINE_FIELD) == ENGINE_RAGON else ENGINE_SEPARATOR

    async def held(self, listing: dict[str, object]) -> list[str] | None:
        """Asks the engine which adapters it holds.

        Args:
            listing: `listing()`'s answer.

        Returns:
            list[str] | None: Their names, or None when the engine did not answer or its answer is
            no list of models.
        """
        status, body = await self.engine_call("GET", MODELS_PATH, None)
        return self.engine_adapters(body, self.separator(listing)) if status == HTTP_OK else None

    async def sync(self, listing: dict[str, object]) -> bool:
        """Makes `loaded` what the engine holds, in the order of use.

        Args:
            listing: `listing()`'s answer.

        Returns:
            bool: False when the engine did not answer; `loaded` is then as it was.
        """
        held = await self.held(listing)
        if held is None:
            return False
        used = [name for name in self.loaded if name in held]
        self.loaded = OrderedDict.fromkeys([*used, *held], True)
        return True

    async def unload_unlisted(self, listing: dict[str, object]) -> None:
        """Unloads the adapters that are no longer on the list.

        Args:
            listing: `listing()`'s answer.
        """
        adapters = listing.get("adapters")
        for name in list(self.loaded):
            if not isinstance(adapters, dict) or name not in adapters:
                await self.unload(name)

    async def make_room(self, limit: int) -> bool:
        """Unloads the least recently used adapters until one more fits.

        Args:
            limit: The most the engine holds at once.

        Returns:
            bool: False when the engine refused to unload one, so that there is no room.
        """
        while len(self.loaded) >= max(1, limit):
            if not await self.unload(next(iter(self.loaded))):
                return False
        return True

    async def unload(self, name: str) -> bool:
        """Unloads one adapter; its place is free only when the engine says so.

        Args:
            name: An adapter of `loaded`.

        Returns:
            bool: False when the engine did not unload it. It then counts as the most recently used,
            so that the next load tries another one.
        """
        # Out before the question: a request for it must not take it for loaded meanwhile.
        del self.loaded[name]
        status, body = await self.engine_call("POST", "/unload_lora_adapter", {"lora_name": name})
        if status == HTTP_OK and self.succeeded(body):
            return True
        self.loaded[name] = True
        return False

    @classmethod
    def files_problem(cls, entry: object) -> str | None:
        """Hashes an adapter's files against the list (a file changed since `server start`).

        Args:
            entry: The adapter's entry in the list.

        Returns:
            str | None: The reason it is refused, or None.
        """
        if not isinstance(entry, dict) or not isinstance(entry.get("files"), dict):
            return "its entry names no files"
        for relative, digest in entry["files"].items():
            if cls.file_digest(Path(str(entry.get("path"))) / relative) != digest:
                return (
                    f"{relative} is missing or changed since the server started; it is not served"
                )
        return None

    @classmethod
    def file_digest(cls, path: Path) -> str:
        """`sha256:<hex>` of a file, or an empty string when it cannot be read.

        Args:
            path: The file.

        Returns:
            str: The digest.
        """
        hasher = hashlib.sha256()
        try:
            with path.open("rb") as handle:
                for chunk in iter(lambda: handle.read(CHUNK), b""):
                    hasher.update(chunk)
        except OSError:
            return ""
        return f"sha256:{hasher.hexdigest()}"

    # -- /v1/models ----------------------------------------------------------------------------

    @classmethod
    def engine_adapters(cls, body: bytes, separator: str = ENGINE_SEPARATOR) -> list[str] | None:
        """The adapter names the engine's own `/v1/models` lists.

        An answer that cannot be read says nothing about what the engine holds: it is never taken
        for an engine without adapters.

        Args:
            body: Its JSON body.
            separator: The engine's: ragon-serve lists `<base>+<name>`, SGLang the bare name.

        Returns:
            list[str] | None: Names of the entries that are adapters; None when the body is no JSON,
            has no `data` list, or an entry has no usable id or parent.
        """
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return None
        data = record.get("data") if isinstance(record, dict) else None
        if not isinstance(data, list):
            return None
        names = []
        for entry in data:
            ident = entry.get("id") if isinstance(entry, dict) else None
            if not isinstance(ident, str) or not isinstance(entry.get("parent"), str | None):
                return None
            if separator == ADAPTER_SEPARATOR and separator in ident:
                ident = ident.partition(separator)[2]
            elif ident and not entry.get("parent"):
                continue
            if not ident:
                return None
            names.append(ident)
        return names

    @classmethod
    def models(cls, body: bytes, listing: dict[str, object]) -> dict[str, object]:
        """The model list clients see: the base, then one entry per verified adapter.

        Args:
            body: The engine's `/v1/models` body.
            listing: `listing()`'s answer.

        Returns:
            dict[str, object]: The list, with the engine's own adapter entries dropped.
        """
        record = cls.read_model_list(body)
        if record is None:
            return {"object": "list", "data": []}
        return cls.list_adapters(record, listing)

    @staticmethod
    def read_model_list(body: bytes) -> dict[str, Any] | None:
        """Read the engine's model list, distinguishing an empty list from a malformed reply."""
        try:
            record = json.loads(body)
        except ValueError:
            return None
        if isinstance(record, dict) and isinstance(record.get("data"), list):
            return record
        return None

    @classmethod
    def list_adapters(
        cls, record: dict[str, Any], listing: dict[str, object]
    ) -> dict[str, object]:
        """Replace engine-managed adapter entries with the gate's verified adapters."""
        data = [
            entry
            for entry in record["data"]
            if isinstance(entry, dict)
            and not entry.get("parent")
            and ADAPTER_SEPARATOR not in str(entry.get("id"))
        ]
        base = next((entry for entry in data if entry.get("id") == listing.get("base")), None)
        adapters = listing.get("adapters")
        if base is not None and isinstance(adapters, dict):
            data.extend(cls.entry(base, name, entry) for name, entry in sorted(adapters.items()))
        record["data"] = data
        return record

    @classmethod
    def entry(cls, base: dict[str, object], name: str, adapter: object) -> dict[str, object]:
        """One adapter's entry in the model list (the contract of the spec's §10.1).

        Args:
            base: The base's entry.
            name: The adapter's name.
            adapter: Its entry in the list.

        Returns:
            dict[str, object]: The entry.
        """
        fields = adapter if isinstance(adapter, dict) else {}
        return {
            "id": f"{base['id']}{ADAPTER_SEPARATOR}{name}",
            "object": "model",
            "created": base.get("created"),
            "owned_by": base.get("owned_by"),
            "root": base["id"],
            "parent": base["id"],
            "max_model_len": base.get("max_model_len"),
            "ragon_adapter": {"name": name, **{key: fields.get(key) for key in ADAPTER_FIELDS}},
        }

    # -- a generation request ------------------------------------------------------------------

    @classmethod
    async def read_body(
        cls, reader: asyncio.StreamReader, framing: tuple[str, int], limit: int
    ) -> bytes | None:
        """Reads a request's whole body.

        Args:
            reader: The client.
            framing: `ModelGateService.framing()`'s answer.
            limit: The most read.

        Returns:
            bytes | None: The body (de-chunked), or None when it is larger than `limit`.
        """
        kind, length = framing
        if kind == FRAMING_LENGTH:
            return await reader.readexactly(length) if length <= limit else None
        if kind != FRAMING_CHUNKED:
            return b""
        out = bytearray()
        while True:
            size = int((await reader.readuntil(b"\r\n")).split(b";", 1)[0].strip() or b"0", 16)
            if size == 0:
                while await reader.readuntil(CRLF) != CRLF:
                    pass
                return bytes(out)
            if len(out) + size > limit:
                return None
            out += (await reader.readexactly(size + 2))[:size]

    async def rewrite(
        self, body: bytes, listing: dict[str, object]
    ) -> tuple[tuple[int, dict[str, object]] | None, bytes, tuple[bytes, bytes] | None]:
        """Checks a generation request and rewrites its adapter id for the engine.

        Args:
            body: The request's body.
            listing: `listing()`'s answer.

        Returns:
            tuple: A refusal (status and body) or None; the body to send; and the (engine id,
            client id) pair to swap back in the answer, None for the base.
        """
        try:
            record = json.loads(body)
        except ValueError:
            record = None
        if not isinstance(record, dict):
            return None, body, None
        decision = self.check(record, listing)
        if isinstance(decision, tuple):
            return decision, body, None
        if decision is None:
            return None, body, None
        problem = await self.ensure_loaded(decision, listing)
        if problem:
            message = f"The adapter {decision} cannot be served now: {problem}."
            return self.refusal(503, "adapter_unavailable", message), body, None
        client = str(record["model"])
        record["model"] = self.engine_model(client, self.separator(listing))
        if record["model"] == client:
            return None, json.dumps(record).encode("utf-8"), None
        swap = (json.dumps(record["model"]).encode("utf-8"), json.dumps(client).encode("utf-8"))
        return None, json.dumps(record).encode("utf-8"), swap

    # -- the engine ----------------------------------------------------------------------------

    async def engine_call(
        self,
        method: str,
        path: str,
        payload: dict[str, object] | None,
        *,
        before_send: Callable[[], None] | None = None,
        limit: int | None = None,
        timeout: float = ENGINE_TIMEOUT_S,
    ) -> tuple[int, bytes]:
        """One request of the gate's own to the engine, with the engine's key.

        Args:
            method: `GET` or `POST`.
            path: The path.
            payload: A JSON body, or None.
            before_send: Checks whether the request can still be sent after connecting.
            limit: Maximum response bytes, including headers.
            timeout: Deadline for the connection and response.

        Returns:
            tuple[int, bytes]: The status (0 when the engine did not answer) and the body.
        """
        data = json.dumps(payload).encode("utf-8") if payload is not None else b""
        lines = [
            f"{method} {path} HTTP/1.1",
            f"Host: {self.upstream[0]}:{self.upstream[1]}",
            "Connection: close",
            f"Content-Length: {len(data)}",
        ]
        if payload is not None:
            lines.append("Content-Type: application/json")
        key = self.key()
        if key:
            lines.append(f"Authorization: Bearer {key}")
        return await self.exchange(
            self.upstream,
            ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + data,
            limit=limit,
            timeout=timeout,
            before_send=before_send,
        )

    @classmethod
    async def exchange(
        cls,
        address: tuple[str, int],
        request: bytes,
        *,
        limit: int | None,
        timeout: float,
        before_send: Callable[[], None] | None = None,
    ) -> tuple[int, bytes]:
        """Send one HTTP/1 request, with a total deadline and optional response cap."""
        writer = None
        try:
            async with asyncio.timeout(timeout):
                reader, writer = await asyncio.open_connection(*address)
                if before_send is not None:
                    before_send()
                writer.write(request)
                await writer.drain()
                if limit is None:
                    answer = await reader.read()
                else:
                    await reader.readexactly(limit + 1)
                    return 0, b""
        except asyncio.IncompleteReadError as ended:
            answer = ended.partial
        except (TimeoutError, OSError):
            return 0, b""
        finally:
            if writer is not None:
                writer.close()
        return cls.parse_response(answer)

    @classmethod
    def parse_response(cls, answer: bytes) -> tuple[int, bytes]:
        """Splits a whole HTTP response read to its end.

        Args:
            answer: The bytes the engine sent before closing.

        Returns:
            tuple[int, bytes]: The status and the body, de-chunked; `(0, b"")`, no answer, when the
            engine closed before the end that its framing declares. A 200 cut off in its body can be
            a refusal.
        """
        head, ended, body = answer.partition(CRLF * 2)
        first, *lines = head.split(CRLF)
        parts = first.split(b" ")
        if not ended or len(parts) <= 1 or not parts[1].isdigit():
            return 0, b""
        fields = {
            name.strip().lower(): value.strip().lower()
            for name, _, value in (line.partition(b":") for line in lines)
        }
        length = fields.get(b"content-length")
        whole: bytes | None = body
        if CHUNKED in fields.get(b"transfer-encoding", b""):
            whole = cls.dechunk(body)
        elif length is not None:
            size = int(length) if length.isdigit() else len(body) + 1
            whole = body[:size] if size <= len(body) else None
        return (0, b"") if whole is None else (int(parts[1]), whole)

    @classmethod
    def dechunk(cls, body: bytes) -> bytes | None:
        """Joins a chunked body's chunks.

        Args:
            body: The chunked body.

        Returns:
            bytes | None: Its data, or None when it does not reach its last chunk and the empty line
            after it.
        """
        out = bytearray()
        while True:
            line, _, rest = body.partition(CRLF)
            try:
                size = int(line.split(b";", 1)[0], 16)
            except ValueError:
                return None
            if size == 0:
                # Trailer lines may stand between the last chunk and the empty line.
                return bytes(out) if CRLF * 2 in CRLF + rest else None
            if size < 0 or rest[size : size + 2] != CRLF:
                return None
            out += rest[:size]
            body = rest[size + 2 :]

    # -- the rewrites --------------------------------------------------------------------------

    @classmethod
    def engine_model(cls, model: str, separator: str = ENGINE_SEPARATOR) -> str:
        """`<base>+<name>` as the engine names it: SGLang `<base>:<name>` (the same length), ragon-serve as is.

        Args:
            model: The client's id.
            separator: `separator()`'s answer for the served engine.

        Returns:
            str: The engine's.
        """
        return model.replace(ADAPTER_SEPARATOR, separator, 1)

    @classmethod
    def replace_stream(
        cls, data: bytes, carry: bytes, old: bytes, new: bytes
    ) -> tuple[bytes, bytes]:
        """Replaces `old` by `new` (the same length) in a stream, across chunk boundaries.

        Args:
            data: The bytes just read.
            carry: What the previous call held back.
            old: The bytes to replace.
            new: Their replacement, of the same length.

        Returns:
            tuple[bytes, bytes]: The bytes to send now and the tail held back: only the longest
            tail that could still begin `old`, so a token is never delayed by anything else.
        """
        joined = (carry + data).replace(old, new)
        for keep in range(min(len(old) - 1, len(joined)), 0, -1):
            if old.startswith(joined[-keep:]):
                return joined[:-keep], joined[-keep:]
        return joined, b""
