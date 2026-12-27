"""The HTTP side of the embedding service."""

from __future__ import annotations

import json
import sys
import time
from typing import TYPE_CHECKING, Any

from . import limits
from .caller_gone_error import CallerGoneError
from .request_error import RequestError
from .unread_body import UnreadBodyHandler

if TYPE_CHECKING:
    from .embedding_service import EmbeddingService


class EmbeddingHandler(UnreadBodyHandler):
    """`GET /health` and `POST /v1/embeddings`."""

    service: EmbeddingService

    timeout = limits.READ_SECONDS

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002 - base signature
        """Stays quiet: requests are not logged."""

    def say(self, status: int, body: dict[str, Any]) -> None:
        """Sends one JSON answer."""
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def refuse(self, status: int, sentence: str) -> None:
        """Sends one refusal in the API's shape."""
        self.say(status, {"error": {"message": sentence}})

    def do_GET(self) -> None:  # noqa: N802 - base name
        """Says that the model is loaded."""
        if self.path == limits.HEALTH:
            self.say(limits.OK, {"status": "ok", "model": limits.MODEL_ID})
        else:
            self.refuse(limits.NOT_FOUND, "There is no such route here.")

    def do_POST(self) -> None:  # noqa: N802 - base name
        """Embeds the texts of one request."""
        if self.path != limits.ROUTE:
            self.refuse(limits.NOT_FOUND, "There is no such route here.")
            return
        if not self.wait_for_place():
            return
        try:
            if self.service.gone(self.connection):
                raise CallerGoneError
            self.say(limits.OK, self.service.answer(self.asked(), self.connection))
        except RequestError as error:
            self.refuse(error.status, str(error))
        except (CallerGoneError, ConnectionError, TimeoutError):
            self.close_connection = True
        except Exception as error:  # noqa: BLE001 - the model's own failure, of any type
            sys.stderr.write(f"embedding failed: {type(error).__name__}\n")
            self.refuse(limits.FAILED, "The embedding model failed on this request.")
        finally:
            self.service.places.release()

    def wait_for_place(self) -> bool:
        """Wait for a slot up to the request deadline while the caller remains connected."""
        deadline = time.monotonic() + limits.WAIT_SECONDS
        while not self.service.gone(self.connection):
            remaining = max(0.0, deadline - time.monotonic())
            if self.service.places.acquire(timeout=min(remaining, 0.1)):
                return True
            if time.monotonic() >= deadline:
                if self.service.gone(self.connection):
                    break
                self.refuse(limits.BUSY, "The embedding service is busy. Try again shortly.")
                return False
        self.close_connection = True
        return False

    def asked(self) -> object:
        """The decoded body."""
        length = self.headers.get("Content-Length", "")
        if not length.isdigit():
            raise RequestError("The request needs a Content-Length.")
        if int(length) > limits.MAX_BODY:
            raise RequestError(f"The body is over {limits.MAX_BODY >> 20} MiB.", limits.TOO_LARGE)
        try:
            raw = self.rfile.read(int(length))
            self.body_read = True
            return json.loads(raw)
        except (ValueError, RecursionError):
            raise RequestError("The body is not JSON.") from None
