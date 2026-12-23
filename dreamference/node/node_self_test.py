"""The self-test a node passes before it takes requests (FRONTDOOR R32, R41, R42).

Over the node's link port and with the cluster's certificates, as a forwarded request: the version,
the model and its build, one short generation, and its speed.

The spec names no speed floor. A node is held out below half the speed of the primary's own model,
and only when nothing else ran on it. Without a reading of the primary the speed is only noted.
"""

import asyncio
import json
import time
from pathlib import Path
from typing import Any, Final

from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node import node_verdict
from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.node_failed_error import (
    LOST,
    REFUSED,
    UNREACHABLE,
    NodeFailedError,
)
from dreamference.node.group_endpoint.node_link import NodeLink
from dreamference.node.group_endpoint.node_report import READY, NodeReport
from dreamference.node.group_endpoint.node_report_error import NodeReportError
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.report_reader import ReportReader
from dreamference.node.node_verdict import NodeVerdict

# The builds of one model that Ragon ships as supported; any other entry is a model of its own.
SAME_MODEL: Final[tuple[frozenset[str], ...]] = (
    frozenset({"qwen3.8-27b-nvfp4-dflash2", "qwen3.8-27b-minima-nvfp4-dflash2"}),
)
FLOOR: Final[float] = 0.5
# The first answers of an engine that just started are slower.
TRIES: Final[int] = 3
REPORT_S: Final[float] = 5.0
CONNECT_S: Final[float] = 5.0
GENERATION_S: Final[float] = 120.0
TOKENS: Final[int] = 96
PATH: Final[str] = "/v1/chat/completions"
PROMPT: Final[str] = "Write the numbers from 1 to 60 in words, separated by commas."
# The node puts the name of its own model in place of this one.
ANY_MODEL: Final[str] = "self-test"
HTTP_OK: Final[int] = 200
HTTP_UNAVAILABLE: Final[int] = 503
DATA: Final[bytes] = b"data:"
DONE: Final[bytes] = b"[DONE]"
TEXT_FIELDS: Final[tuple[str, ...]] = ("content", "reasoning_content", "reasoning")


class NodeSelfTest:
    """Tests nodes with the certificates of this primary."""

    def __init__(self, folder: Path | None = None) -> None:
        """Create it.

        Args:
            folder: The primary's certificates; `ClusterTls.directory()` unless named.
        """
        self._folder = folder

    def report(self, node_id: str, host: str, port: int) -> NodeReport | None:
        """Ask a node for its report; None when it gives none."""
        # A policy without nodes: only the gate's own reader keeps the sessions' table.
        reader = ReportReader(Placement(ANY_MODEL), self._folder)
        try:
            return asyncio.run(reader.read(node_id, host, port, REPORT_S))[0]
        except (NodeReportError, ClusterTlsError):
            return None

    @staticmethod
    def shipped(build: str | None) -> str | None:
        """Return the model's key when a build is one that Ragon ships as supported.

        Args:
            build: The repository and the revision it serves, `ModelGate.write_served`'s form.
        """
        repo, _, revision = (build or "").partition("@")
        key = ModelMatrixRegistry.key_for_served_id(repo) if repo else None
        if key is None:
            return None
        spec = ModelMatrixRegistry.MATRIX[key]
        recipes = (spec.launch_overrides, *spec.engine_recipes.values())
        return key if revision in {str(each.get("revision") or "") for each in recipes} else None

    @classmethod
    def mismatch(cls, version: str | None, build: str | None, own: tuple[str, str]) -> NodeVerdict:
        """Compare a node's version and build with the primary's.

        Args:
            version: The node's version of Ragon.
            build: What it serves.
            own: The version and the build of this primary; an empty build when it serves none.
        """
        if version != own[0]:
            return NodeVerdict(
                node_verdict.VERSION,
                detail=f"it runs Ragon {version or 'of an unknown version'}, this primary {own[0]}",
            )
        key, own_key = cls.shipped(build), cls.shipped(own[1])
        if key is None:
            return NodeVerdict(
                node_verdict.BUILD, detail=f"{build or 'its model'} is no build that Ragon ships"
            )
        same = {key, own_key}
        if own_key and len(same) > 1 and not any(same <= builds for builds in SAME_MODEL):
            return NodeVerdict(
                node_verdict.MODEL, detail=f"it serves {key}, this primary {own_key}"
            )
        return NodeVerdict()

    @staticmethod
    def not_now(report: NodeReport | None) -> NodeVerdict:
        """Return why a node cannot be tested now; an empty verdict when it can."""
        if report is None:
            return NodeVerdict(
                waiting=node_verdict.UNREACHABLE, detail="it gives no report on its link port"
            )
        if report.hold:
            return NodeVerdict(
                waiting=node_verdict.HELD, detail=f"a job holds it: {report.hold.get('kind')}"
            )
        if report.state != READY:
            return NodeVerdict(waiting=node_verdict.LOADING, detail="its model does not answer yet")
        return NodeVerdict()

    def generation(self, node: ForwardNode, floor: float | None, model: str = ANY_MODEL) -> float:
        """Run the short generation, again while it is below the floor, and return the best speed.

        Args:
            node: The node, or the primary's own engine.
            floor: Tokens per second that are enough; None for one run.
            model: The model's name, for an engine that is asked directly.

        Raises:
            NodeFailedError: The node is gone, refuses this primary, or a job took it.
            ClusterTlsError: This primary has no usable certificate.
            ValueError: It ran and gave no whole answer; the text says what came.
        """
        best = 0.0
        for _ in range(TRIES):
            best = max(best, asyncio.run(self._generate(node, model)))
            if floor is None or best >= floor:
                break
        return best

    async def _generate(self, node: ForwardNode, model: str) -> float:
        body = {
            "model": model,
            "messages": [{"role": "user", "content": PROMPT}],
            "max_tokens": TOKENS,
            "temperature": 0,
            "stream": True,
            "stream_options": {"include_usage": True},
        }
        request = ForwardRequest.build(PATH, (), json.dumps(body).encode(), None, None)
        context = None if node.local else ClusterTls.primary_client_context(self._folder)
        link = NodeLink(node, context, GENERATION_S)
        try:
            async with asyncio.timeout(GENERATION_S):
                await link.open(CONNECT_S)
                await link.send(request)
                status, _ = await link.head()
                if status == HTTP_UNAVAILABLE:
                    raise NodeFailedError(UNREACHABLE)
                if status != HTTP_OK:
                    raise ValueError(f"it answered a short request with the status {status}")
                return await self._speed(link)
        except TimeoutError as error:
            raise ValueError(f"a short answer took more than {GENERATION_S:.0f} s") from error
        except NodeFailedError as error:
            if error.kind in (LOST, REFUSED, UNREACHABLE):
                raise
            raise ValueError(f"a short request failed: {error.kind}") from error
        finally:
            link.drop()

    @classmethod
    async def _speed(cls, link: NodeLink) -> float:
        """Read the streamed answer and return its tokens per second after the first piece."""
        asked = time.monotonic()
        times: list[float] = []
        tokens, whole, rest = 0, False, b""
        async for piece in link.body():
            *lines, rest = (rest + piece).split(b"\n")
            for line in lines:
                if not line.startswith(DATA):
                    continue
                data = line[len(DATA) :].strip()
                if data == DONE:
                    whole = True
                    continue
                text, counted = cls._event(data)
                tokens = counted or tokens
                if text:
                    times.append(time.monotonic())
        if not whole or not times:
            raise ValueError("a short request got no whole answer")
        tokens = tokens or len(times)
        if len(times) > 1 and tokens > 1:
            return (tokens - 1) / max(times[-1] - times[0], 1e-3)
        return tokens / max(times[-1] - asked, 1e-3)

    @staticmethod
    def _event(data: bytes) -> tuple[bool, int]:
        """Whether an event of the stream has text, and how many tokens it counts so far."""
        try:
            event: dict[str, Any] = json.loads(data)
            deltas = [choice.get("delta") or {} for choice in event.get("choices") or []]
            usage = event.get("usage") or {}
            count = int(usage.get("completion_tokens") or 0)
        except (ValueError, AttributeError, TypeError) as error:
            raise ValueError("a short request got an answer that is no chat completion") from error
        return any(delta.get(name) for delta in deltas for name in TEXT_FIELDS), count

    def test(self, node: ForwardNode, before: NodeReport, own: float | None) -> NodeVerdict:
        """Run the generation on a node whose version and build are right.

        Args:
            node: The node.
            before: The report that says that it is free to be tested.
            own: The speed of the primary's own model, when it is known.
        """
        floor = None if own is None else own * FLOOR
        speed: float | None = None
        failed = ""
        try:
            speed = self.generation(node, floor)
        except (NodeFailedError, ClusterTlsError) as error:
            return NodeVerdict(waiting=node_verdict.UNREACHABLE, detail=str(error))
        except ValueError as error:
            failed = str(error)
        # Asked again: what ran meanwhile, or started anew, makes the result another one's.
        after = self.report(node.node_id, node.host, node.port)
        if after is None or after.hold:
            return self.not_now(after)
        if (after.version, after.build) != (before.version, before.build):
            return NodeVerdict(waiting=node_verdict.CHANGED, detail="its model was changed")
        if failed:
            return NodeVerdict(node_verdict.GENERATION, detail=failed)
        busy = any((each.running or 0) + (each.queued or 0) for each in (before, after))
        return self._judged(speed, own, busy=busy)

    @staticmethod
    def _judged(speed: float | None, own: float | None, *, busy: bool) -> NodeVerdict:
        """Compare the speed with the floor. A slow answer beside others' says nothing."""
        if speed is None or own is None or speed >= own * FLOOR:
            return NodeVerdict(speed=speed)
        slow = f"{speed:.1f} tokens per second, this primary {own:.1f}"
        if busy:
            return NodeVerdict(waiting=node_verdict.BUSY, detail=f"{slow}; others use it")
        return NodeVerdict(node_verdict.SPEED, detail=slow, speed=speed)
