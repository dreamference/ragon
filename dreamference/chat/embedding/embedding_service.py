"""Turns the texts of a request into embeddings, one text at a time."""

import base64
import errno
import select
import socket
import struct
import threading
from http.server import ThreadingHTTPServer
from typing import Any

from . import limits
from .caller_gone_error import CallerGoneError
from .embedder import Embedder
from .embedding_handler import EmbeddingHandler
from .request_error import RequestError


class EmbeddingService:
    """Answers requests with one model, one text at a time."""

    def __init__(self, embedder: Embedder) -> None:
        """Keeps the model and the lock that lets one text at a time through it."""
        self.embedder = embedder
        self.turn = threading.Lock()
        self.places = threading.BoundedSemaphore(limits.MAX_REQUESTS)

    @classmethod
    def texts(cls, asked: dict[str, Any]) -> list[str]:
        """The texts of a request, or why it has none that can be used."""
        given = asked.get("input")
        texts = [given] if isinstance(given, str) else given
        if not isinstance(texts, list) or not texts:
            raise RequestError("`input` must be a text or a list of texts.")
        if any(isinstance(text, int | list) for text in texts):
            raise RequestError(
                "`input` holds token numbers, which belong to another model's tokenizer. "
                "Send the text itself (in LangChain: check_embedding_ctx_length=False)."
            )
        if not all(isinstance(text, str) and text for text in texts):
            raise RequestError("Every entry of `input` must be a text that is not empty.")
        if len(texts) > limits.MAX_INPUTS:
            raise RequestError(f"`input` has {len(texts)} texts; the most is {limits.MAX_INPUTS}.")
        return texts

    @classmethod
    def options(cls, asked: dict[str, Any]) -> tuple[str, int]:
        """The encoding and the number of dimensions asked for."""
        encoding = asked.get("encoding_format") or limits.FLOAT
        if encoding not in limits.FORMATS:
            raise RequestError("`encoding_format` must be `float` or `base64`.")
        size = asked.get("dimensions")
        if size is None:
            return encoding, limits.DIMENSIONS
        if type(size) is not int or not 0 < size <= limits.DIMENSIONS:
            raise RequestError(
                f"`dimensions` must be a whole number from 1 to {limits.DIMENSIONS}."
            )
        return encoding, size

    def counted(self, texts: list[str]) -> list[list[int]]:
        """Every text's tokens; a text or a request that is too long is refused before any work."""
        found = []
        total = 0
        for at, text in enumerate(texts):
            tokens = self.embedder.tokens(text) if len(text) <= limits.MAX_CHARACTERS else None
            if tokens is None or len(tokens) > limits.MAX_TOKENS:
                size = "" if tokens is None else f" ({len(tokens)})"
                raise RequestError(
                    f"Text {at} of `input` has more tokens{size} than this node's embedding model "
                    f"reads ({limits.MAX_TOKENS}). Split it."
                )
            total += len(tokens)
            if total > limits.MAX_REQUEST_TOKENS:
                raise RequestError(
                    f"`input` has more than {limits.MAX_REQUEST_TOKENS} tokens in all. Send fewer texts."
                )
            found.append(tokens)
        return found

    @classmethod
    def encoded(cls, vector: list[float], encoding: str, size: int) -> list[float] | str:
        """A vector of length one with the asked size, in the asked encoding."""
        cut = vector[:size]
        length = sum(value * value for value in cut) ** 0.5 or 1.0
        unit = [value / length for value in cut]
        if encoding == limits.FLOAT:
            return unit
        return base64.b64encode(struct.pack(f"<{size}f", *unit)).decode("ascii")

    def answer(self, asked: object, caller: socket.socket | None = None) -> dict[str, Any]:
        """The answer to one request.

        Args:
            asked: The decoded body.
            caller: Its connection; the work ends when the caller has hung up.

        Returns:
            dict[str, Any]: The API's list of embeddings.

        Raises:
            RequestError: The request cannot be served as it is.
            CallerGoneError: Nobody waits for the answer.
        """
        if not isinstance(asked, dict):
            raise RequestError("The body must be a JSON object.")
        texts = self.texts(asked)
        encoding, size = self.options(asked)
        counted = self.counted(texts)
        data = []
        for at, tokens in enumerate(counted):
            if caller is not None and self.gone(caller):
                raise CallerGoneError
            with self.turn:
                vector = self.embedder.vector(tokens)
            made = self.encoded(vector, encoding, size)
            data.append({"object": "embedding", "index": at, "embedding": made})
        used = sum(len(tokens) for tokens in counted)
        usage = {"prompt_tokens": used, "total_tokens": used}
        return {"object": "list", "data": data, "model": limits.MODEL_ID, "usage": usage}

    @classmethod
    def gone(cls, caller: socket.socket) -> bool:
        """Whether the caller has closed its connection."""
        try:
            if hasattr(select, "poll"):
                # POSIX select cannot represent sockets above FD_SETSIZE.
                poller = select.poll()
                poller.register(caller, select.POLLIN)
                ready = bool(poller.poll(0))
            else:
                # Winsock select limits the number of sockets, not their handle values.
                readable, _, _ = select.select([caller], [], [], 0)
                ready = bool(readable)
            return ready and not caller.recv(1, socket.MSG_PEEK)
        except OSError:
            return True

    def server(self, host: str, port: int) -> ThreadingHTTPServer:
        """The listening server, not yet serving."""
        handler = type("Handler", (EmbeddingHandler,), {"service": self})
        listener = type("Listener", (ThreadingHTTPServer,), {"request_queue_size": limits.BACKLOG})
        try:
            server = listener((host, port), handler)
        except OSError as error:
            if error.errno == errno.EADDRINUSE:
                target = f"port {port} is already in use" if port else "no free port is left"
                raise OSError(
                    error.errno, f"{target}. Stop the program that holds a port, then start again."
                ) from error
            # The container mounts this folder alone, as the package `embedding`.
            if __name__.startswith("dreamference."):
                from dreamference.config.port_claim import PortClaim

                with PortClaim.named(port):
                    raise
            raise
        server.daemon_threads = True
        return server
