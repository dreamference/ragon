"""The node's port for its primary: its report, and the requests the primary forwards.

Specification: specs/DREAMFERENCE_FRONTDOOR.md R35, R66, R67.

The port speaks mutual TLS only and accepts the primary's certificate only (`ClusterTls`). It opens
when the node has a certificate, so when it is paired, and closes when the certificate is gone; a
machine without one, a primary or a single box, has no such port. The gate's public port does not
know the report's path.

`GET /ragon/v1/load` answers `load_snapshot` and `histories`, what the engine dropped:

- Each drop has a number. The primary names the last number it has dealt with in the header
  `ragon-histories-seen: <epoch> <number>`, and gets the drops after it. An answer that is lost is
  so asked for again, and a drop that was acknowledged is not repeated.
- An epoch is one life of the engine's store. For another epoch than the primary's, or when drops
  are no longer listed, the answer is `all`: every history the primary knows of here is gone.
- After `all` the number is a little behind, so the latest drops are named once more: one of them
  may be of a session that the primary sent here while it asked.
- `null`: the engine cannot be asked now, and nothing is said about its histories.

An engine that does not tell its load is `unhealthy`, with `sessions_busy` and `queue` null: a busy
engine that is slow to answer must not look idle.

`POST` on a model path runs a request on this node's engine and streams the answer. The primary has
checked its user and applied the gate's rules, so only two are left for this node: a benchmark run
that holds it refuses the request, which the primary then sends elsewhere, and the model is the one
that is served here. The primary cannot know its name, and which node answers is the primary's
choice, so any other name is replaced.

While `[features] claude_api` is on, the answer also names the group's signing keys of the thinking
blocks that this node holds, `thinking_keys`. A primary that has others sends them with its next
question in the header `ragon-thinking-keys` (RAGON_CLAUDE_API CL-27).

A history is named by the key the primary sent with the request (`prompt_cache_key`), and by
nothing else. A key that is not of the primary's form came from a client of this node and is left out.

Runs inside the gate's container beside `model_gate_service.py`: standard library only.
"""

import asyncio
import contextlib
import importlib
import json
import re
import secrets
import sys
import time
from pathlib import Path
from typing import Any, Final

try:
    cluster_tls = importlib.import_module("dreamference.node.cluster_tls")
    load = importlib.import_module("dreamference.node.group_endpoint.load")
    claude_keys = importlib.import_module("dreamference.vllm_server.model_gate_claude_keys")
    port_claim = importlib.import_module("dreamference.config.port_claim")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    cluster_tls = importlib.import_module("cluster_tls")
    load = importlib.import_module("load")
    claude_keys = importlib.import_module("model_gate_claude_keys")
    port_claim = importlib.import_module("port_claim")

POST: Final[str] = "POST"
REPORT_PATH: Final[str] = "/ragon/v1/load"
SEEN_HEADER: Final[bytes] = b"ragon-histories-seen"
KEYS_HEADER: Final[bytes] = b"ragon-thinking-keys"
# What this node serves, written by `ModelGate.write_served` when the model server starts.
SERVED_FILE: Final[str] = "served.json"
# The version of this gate, which can be newer than that start (`ModelGate.write_gate_version`).
GATE_VERSION_FILE: Final[str] = "gate-version.json"
NODE_FILE: Final[str] = "node.json"
RUN_FILE: Final[str] = "run.json"
CLOSED: Final[str] = "closed"
MODELS_PATH: Final[str] = "/v1/models"
METRICS_PATH: Final[str] = "/metrics"
# The engine's journal of dropped histories: `{"boot", "first", "last", "dropped": [[number, key]]}`.
HISTORIES_PATH: Final[str] = "/histories"
KEY: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
METRIC: Final[re.Pattern[str]] = re.compile(r"^([a-z_]+:[a-z_]+)(?:\{.*\})? ([0-9.eE+-]+)$", re.M)
RUNNING: Final[tuple[str, ...]] = ("sglang:num_running_reqs", "vllm:num_requests_running")
QUEUED: Final[tuple[str, ...]] = ("sglang:num_queue_reqs", "vllm:num_requests_waiting")
# A request needs a session, and at most `batch` of them run at once.
SEATS: Final[tuple[str, ...]] = ("ragon:sessions", "ragon:batch")
# The primary waits 2 s for a check (OP41), so an engine that hangs is reported before that.
ENGINE_S: Final[float] = 1.5
REQUEST_S: Final[float] = 10.0
# A long prompt with images over a slow network; the primary sends it without a pause.
BODY_S: Final[float] = 60.0
MODEL_PATHS: Final[tuple[str, ...]] = ("/v1/responses", "/v1/chat/completions", "/v1/completions")
TOKENIZE_PATH: Final[str] = "/tokenize"
BODY_LIMIT: Final[int] = 64 << 20
RETRY_S: Final[int] = 5
FOLLOW_S: Final[float] = 5.0
HEAD_LIMIT: Final[int] = 16 * 1024
HTTP_OK: Final[int] = 200
HTTP_FORBIDDEN: Final[int] = 403
HTTP_NOT_FOUND: Final[int] = 404
HTTP_TOO_LARGE: Final[int] = 413
HTTP_UNAVAILABLE: Final[int] = 503
NO_ANSWER: Final[int] = 0
TOO_SLOW: Final[int] = -1


class ModelGateReport:
    """The report's port and what it answers."""

    def __init__(self, gate: Any, listen: tuple[str, int], folder: Path) -> None:  # noqa: ANN401
        """Set up; `run` opens the port.

        Args:
            gate: The `ModelGateService` this node's engine is behind.
            listen: The address and port of the report.
            folder: The folder of the node's cluster certificate.
        """
        self.gate = gate
        self.listen = listen
        self.folder = folder
        self.state_dir = Path(gate.state_dir)
        self.server: asyncio.Server | None = None
        self.problem = ""
        self.has_served = False
        # For an engine without a journal: one life of it as far as the gate can tell.
        self.has_journal = True
        self.epoch = secrets.token_hex(8)

    async def run(self) -> None:
        """Keeps the port open while the node has a certificate, until cancelled."""
        try:
            while True:
                try:
                    await self.follow()
                except port_claim.PortTakenError as error:  # a gate that serves goes on
                    self.say(error)
                # A primary asks its nodes from its first model request on. Those that get its
                # signing keys must not wait for one: their clients may never ask the primary.
                if self.gate.nodes is not None and self.gate.claude_api():
                    self.gate.nodes.active()
                await asyncio.sleep(FOLLOW_S)
        finally:
            self.close()

    async def follow(self) -> None:
        """Opens the port when the certificate is there, and closes it when it is gone.

        Raises:
            PortTakenError: Another program holds the port.
        """
        if not cluster_tls.ClusterTls.has_node_files(self.folder):
            self.close()
            claude_keys.ThinkingKeys.leave(self.state_dir)
            return
        if self.server is not None:
            return
        try:
            with port_claim.PortClaim.named(self.listen[1]):
                self.server = await asyncio.start_server(
                    self.handle,
                    *self.listen,
                    limit=HEAD_LIMIT,
                    ssl=cluster_tls.ClusterTls.node_server_context(self.folder),
                    ssl_handshake_timeout=REQUEST_S,
                )
        except port_claim.PortTakenError:
            raise
        except (cluster_tls.ClusterTlsError, OSError) as error:
            self.say(error)
            return
        self.problem = ""
        self.gate.log(f"reports to the primary on port {self.port}")

    def say(self, error: Exception) -> None:
        """Logs why the port is not open, once for each reason."""
        if str(error) != self.problem:
            self.problem = str(error)
            self.gate.log(f"no report to the primary: {error}")

    @property
    def port(self) -> int:
        """The port that is open, 0 when none is."""
        return int(self.server.sockets[0].getsockname()[1]) if self.server is not None else 0

    def close(self) -> None:
        """Closes the port."""
        if self.server is not None:
            self.server.close()
            self.server = None

    async def handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Answers one request of the primary."""
        try:
            async with asyncio.timeout(REQUEST_S):
                head = await reader.readuntil(b"\r\n\r\n")
            request = self.gate.parse_head(head)
            if (
                request is not None
                and request[0] == POST
                and request[1] in (*MODEL_PATHS, TOKENIZE_PATH)
            ):
                head = self.gate.judged_head(head)
                await self.run_model(reader, writer, head, self.gate.framing(request[2]))
                return
            async with asyncio.timeout(REQUEST_S):
                if request is not None and self.gate.is_benchmark_route(request[1]):
                    await self.gate.respond_empty(writer, (HTTP_FORBIDDEN, "Forbidden"))
                    return
                if request is None or request[:2] != ("GET", REPORT_PATH):
                    error = {"error": {"message": "Not found.", "code": "not_found"}}
                    await self.gate.respond(writer, HTTP_NOT_FOUND, "Not Found", error)
                    return
                headers = dict(request[2])
                keys = self.gate.thinking_keys()
                if keys is not None and KEYS_HEADER in headers:
                    keys.adopt(headers[KEYS_HEADER].decode("latin-1"))
                answer = await self.report(headers.get(SEEN_HEADER, b"").decode("latin-1"))
                if keys is not None:
                    answer["thinking_keys"] = keys.held()
                await self.gate.respond(writer, HTTP_OK, "OK", answer)
        except (OSError, ValueError, TimeoutError, EOFError, asyncio.LimitOverrunError):
            pass  # the caller left, or said nothing: it asks again
        finally:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()

    async def run_model(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        head: bytes,
        framing: tuple[str, int],
    ) -> None:
        """Runs a request that the primary forwards, until its end or until the primary leaves.

        Args:
            reader: The primary's stream.
            writer: The primary's writer.
            head: The request line and headers.
            framing: `ModelGateService.framing`'s answer.
        """
        gate = self.gate
        async with asyncio.timeout(BODY_S):
            body = await gate.adapters.read_body(reader, framing, BODY_LIMIT)
        state = gate.state(str(self.state_dir))
        if state["state"] == CLOSED:
            retry = [("Retry-After", str(RETRY_S))]
            await gate.respond(writer, HTTP_UNAVAILABLE, "Held", gate.refusal(state), retry)
            return
        if body is None:
            error = {"error": {"message": "The request is too large.", "code": "request_too_large"}}
            await gate.respond(writer, HTTP_TOO_LARGE, "Too Large", error)
            return
        body = await self.for_this_model(body)
        key = gate.adapters.key() if gate.adapters.listing() is not None else None
        gate.benchmark_start()
        engine = None
        tasks = []
        succeeded = False
        tap = {"benchmark_finish": gate.benchmark_finish}
        try:
            try:
                async with asyncio.timeout(REQUEST_S):
                    answer, engine = await asyncio.open_connection(*gate.upstream)
            except (TimeoutError, OSError):
                await gate.respond_bad_gateway(writer, POST)
                return
            engine.write(gate.rewrite_head(head, key, len(body)) + body)
            # A primary that leaves closes its connection, which stops the engine too.
            tasks = [
                asyncio.ensure_future(gate.watch_client(reader)),
                asyncio.ensure_future(gate.pipe_response(answer, writer, tap=tap)),
            ]
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            succeeded = gate.benchmark_succeeded(tasks[1], tap)
        finally:
            if finish := tap.pop("benchmark_finish", None):
                finish(succeeded)
            await gate.close_connection(tasks, (engine,))

    async def for_this_model(self, body: bytes) -> bytes:
        """The request with the name of the model that this node serves."""
        served = await self.gate.served_ids()
        record = json.loads(body)
        if not served or not isinstance(record, dict) or record.get("model") in served:
            return body
        return json.dumps({**record, "model": served[0]}).encode()

    async def report(self, seen: str) -> dict[str, Any]:
        """The answer: this node's load and the histories dropped since `seen`."""
        paths = [MODELS_PATH, METRICS_PATH, *([HISTORIES_PATH] if self.has_journal else [])]
        models, metrics, *journal = await asyncio.gather(*(self.ask(path) for path in paths))
        listed = self.listed(models)
        if models[0] == NO_ANSWER:  # the engine is gone, and its histories with it
            self.epoch = secrets.token_hex(8)
            self.has_journal = True
        self.has_served = self.has_served or bool(listed)
        text = metrics[1].decode("utf-8", "replace") if metrics[0] == HTTP_OK else ""
        facts = self.facts(listed, text.strip() or None)
        answer: dict[str, Any] = load.load_snapshot(facts)
        answer["histories"] = self.histories(journal, seen) if listed else None
        return answer

    async def ask(self, path: str) -> tuple[int, bytes]:
        """One question to the engine: the status (or `NO_ANSWER`, `TOO_SLOW`) and the body."""
        try:
            call = self.gate.adapters.engine_call("GET", path, None)
            status, body = await asyncio.wait_for(call, ENGINE_S)
        except TimeoutError:
            return TOO_SLOW, b""
        return int(status), bytes(body)

    @staticmethod
    def listed(answer: tuple[int, bytes]) -> list[dict[str, Any]]:
        """The models the engine lists; none while it is down or loads."""
        try:
            data = json.loads(answer[1])["data"] if answer[0] == HTTP_OK else []
        except (ValueError, KeyError, TypeError):
            return []
        rows = data if isinstance(data, list) else []
        return [row for row in rows if isinstance(row, dict) and row.get("id")]

    def facts(self, listed: list[dict[str, Any]], metrics: str | None) -> dict[str, Any]:
        """The facts `load_snapshot` puts in order; no `metrics` when the engine did not tell."""
        now = time.time()
        node = self.gate.read_json(self.state_dir / NODE_FILE) or {}
        served = self.gate.read_json(self.state_dir / SERVED_FILE) or {}
        gate = self.gate.read_json(self.state_dir / GATE_VERSION_FILE) or {}
        version = gate.get("version")
        if not isinstance(version, str) or not version:
            version = served.get("version")
        counts: dict[str, int] = {}
        for name, value in METRIC.findall(metrics or ""):
            with contextlib.suppress(ValueError, OverflowError):
                counts[name] = counts.get(name, 0) + int(float(value))
        seats = [counts[name] for name in SEATS if name in counts]
        # The cap of this machine's tier (`hardware/seat_caps.py`); an engine may hold more sessions.
        cap = served.get("seats")
        if type(cap) is int and cap > 0:
            seats.append(cap)
        base = [row for row in listed if not row.get("parent")]
        known = metrics is not None
        health = "ok" if listed and known else "unhealthy" if self.has_served else "loading"
        closed = self.gate.state(str(self.state_dir), now)["state"] == CLOSED
        run = (self.gate.read_json(self.state_dir / RUN_FILE) or {}) if closed else None
        return {
            "now": now,
            "engine_health": health,
            "sessions_total": min(seats) if seats else None,
            "sessions_busy": sum(counts.get(name, 0) for name in RUNNING) if known else None,
            "queue": sum(counts.get(name, 0) for name in QUEUED) if known else None,
            "mem_available_mib": self.gate.placement.memory_available_mb(),
            # The gate has judged the run's heartbeat already.
            "run": None if run is None else {**run, "heartbeat": now},
            "operator_drain": self.gate.placement.check_maintenance() is not None,
            "models": [row["id"] for row in base],
            "adapters": [row["id"] for row in listed if row.get("parent")],
            "engine": base[0].get("owned_by") if base else None,
            "max_context": base[0].get("max_model_len") if base else None,
            "node_id": node.get("node_id"),
            "version": version if isinstance(version, str) and version else None,
            "build": served.get("build"),
            # No engine promises it yet. ragon-serve stops its marks at the first token, and is then
            # silent while it writes a tool call (tracker #1170).
            "marks_every_s": None,
        }

    def histories(self, journal: list[tuple[int, bytes]], seen: str) -> dict[str, Any] | None:
        """What the engine dropped after `seen`; None when it cannot say now."""
        epoch, _, number = seen.partition(" ")
        after = int(number) if number.isascii() and number.isdigit() else -1
        if journal and journal[0][0] == HTTP_NOT_FOUND:
            self.has_journal = False
        if not self.has_journal:
            # It names no drop. That it restarted is seen, and then all are gone.
            return {"epoch": self.epoch, "last": 0, "all": epoch != self.epoch, "dropped": []}
        try:
            record = json.loads(journal[0][1]) if journal[0][0] == HTTP_OK else {}
            boot, first, last = str(record["boot"]), int(record["first"]), int(record["last"])
            drops = [(int(at), str(key)) for at, key in record["dropped"]]
        except (ValueError, KeyError, TypeError, IndexError):
            return None
        if epoch != boot or not first - 1 <= after <= last:
            return {"epoch": boot, "last": last, "all": True, "dropped": []}
        named = [key for at, key in drops if after < at <= last and KEY.fullmatch(key)]
        return {"epoch": boot, "last": last, "all": False, "dropped": named}
