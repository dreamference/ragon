"""The two routes of the launcher client."""

import json
import re
import subprocess
from collections.abc import Iterable, Iterator
from contextlib import closing, contextmanager, suppress
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler
from itertools import chain
from typing import Any

from dreamference.advisor.generation_error import GenerationError
from dreamference.advisor.http_constants import (
    CHAT_PATH,
    DEFAULT_MAX_NEW,
    MAX_BODY,
    MODELS_PATH,
)

CONSULT_HEADER = "X-Ragon-Advisor-Consult"


class AdvisorHttpHandler(BaseHTTPRequestHandler):
    """The two routes of the launcher client; the server object carries the generator."""

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        """Silences the access log."""

    def _send(self, status: int, body: dict) -> None:
        raw = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        """`/v1/models`: the model, ready while every stage can answer a question."""
        if self.path != MODELS_PATH:
            self._send(HTTPStatus.NOT_FOUND, {"error": "not found"})
            return
        state = "ready" if self.server.ready() else "loading"  # type: ignore[attr-defined]
        model = self.server.model  # type: ignore[attr-defined]
        answer: dict = {"data": [{"id": model, "object": "model", "state": state}]}
        generator = self.server.generator  # type: ignore[attr-defined]
        active = getattr(generator, "consult", None)
        if isinstance(load := getattr(generator, "load", None), str):
            entry = answer["data"][0]
            entry["consult_load"] = True
            # Recheck the admission after reading the stage state. Both listening ports share
            # the generator and its busy lock, and each admission has its own tuple.
            if (
                active
                and active[0] == self.headers.get(CONSULT_HEADER)
                and active is generator.consult
            ):
                entry.update(consult=active[0], load=load)
        if peer := getattr(self.server, "peer", ""):  # at the port of the cluster's primary
            answer["peer"] = peer
        if peers := getattr(self.server, "peers", []):  # the other stages of a chain
            answer["peers"] = peers
        self._send(HTTPStatus.OK, answer)

    def _request(self) -> tuple[list[dict], int, bool] | None:
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= MAX_BODY:
                return None
            request = json.loads(self.rfile.read(length))
            return (
                list(request["messages"]),
                int(request.get("max_tokens") or DEFAULT_MAX_NEW),
                request.get("stream") is True,
            )
        except (ValueError, KeyError, TypeError):
            return None

    def _stream(self, messages: list[dict], max_tokens: int) -> None:
        """Sends the answer as it comes, its headers at once.

        With drafts or 8-bit weights they wait until the stage generates: what fails before is raised,
        with nothing sent.
        """
        generator = self.server.generator  # type: ignore[attr-defined]
        with closing(generator.stream(messages, max_tokens, self.connection)) as chunks:
            first = [next(chunks, "")] if self.server.refusal else []  # type: ignore[attr-defined]
            self._send_events(chain(first, chunks))

    def _send_events(self, chunks: Iterable[str]) -> None:
        self.close_connection = True
        try:
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "close")
            self.end_headers()
            for text in filter(None, chunks):
                event = {"choices": [{"index": 0, "delta": {"content": text}}]}
                self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
                self.wfile.flush()
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except GenerationError as error:
            if error.reason is not None:
                # The stream already has headers. End with the error instead of [DONE].
                with suppress(OSError):
                    self.wfile.write(f"data: {json.dumps(error.body())}\n\n".encode())
        except (OSError, subprocess.SubprocessError, ValueError, OverflowError):
            # EOF without [DONE] signals failure; the HTTP headers were already sent.
            return

    def _refusal(self) -> str:
        """Why a pair with drafts or 8-bit weights takes no question now, or ""."""
        refusal = self.server.refusal  # type: ignore[attr-defined]
        return refusal() if refusal else ""

    def _why(self, error: Exception) -> dict[str, str]:
        """What to say of a question that got no answer.

        Such a pair may have changed while the stage loaded; that says more than the stage's end.
        """
        if not isinstance(error, GenerationError):
            return {"error": str(error)}
        why = "" if error.reason else self._refusal()
        return {"error": why} if why else error.body()

    @contextmanager
    def _admitted(self) -> Iterator[Any]:
        """The generator, which names this request's consult until its refusal is looked up too.

        The next request is admitted once the block ends.
        """
        generator = self.server.generator  # type: ignore[attr-defined]
        consult = self.headers.get(CONSULT_HEADER, "")
        scoped = re.fullmatch(r"[a-f0-9]{16}", consult) and hasattr(generator, "consult")
        try:
            if scoped:
                generator.consult = (consult,)
            yield generator
        finally:
            if scoped:
                generator.consult = None
            self.server.busy.release()  # type: ignore[attr-defined]

    def do_POST(self) -> None:
        """`/v1/chat/completions`: one completion through the stage program; one at a time."""
        if self.path != CHAT_PATH:
            self._send(HTTPStatus.NOT_FOUND, {"error": "not found"})
            return
        parsed = self._request()
        if parsed is None:
            self._send(HTTPStatus.BAD_REQUEST, {"error": "bad request"})
            return
        busy = self.server.busy  # type: ignore[attr-defined]
        if not busy.acquire(blocking=False):
            self._send(HTTPStatus.TOO_MANY_REQUESTS, {"error": "busy"})
            return
        told: tuple = (GenerationError, OSError, subprocess.SubprocessError)
        if self.server.refusal:  # type: ignore[attr-defined]
            told += (ValueError, OverflowError)  # then also a record that is none
        refusal = None
        with self._admitted() as generator:
            try:
                known = self.server.known  # type: ignore[attr-defined]
                if why := known() if known else self._refusal():
                    raise GenerationError(why)  # before any stage starts and any header is sent
                messages, max_tokens, streaming = parsed
                if streaming:
                    self._stream(messages, max_tokens)
                    return
                text = generator.complete(messages, max_tokens, self.connection)
            except told as error:
                try:
                    refusal = self._why(error)
                except OSError:
                    return
        if refusal is not None:
            with suppress(OSError):  # the client may have left, and so ended it
                self._send(HTTPStatus.SERVICE_UNAVAILABLE, refusal)
            return
        message = {"role": "assistant", "content": text}
        model = self.server.model  # type: ignore[attr-defined]
        self._send(HTTPStatus.OK, {"model": model, "choices": [{"index": 0, "message": message}]})
