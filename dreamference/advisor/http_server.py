"""The advisor's HTTP front: `/v1/models` and `/v1/chat/completions` over the half-0 stage program.

The stage program has no server mode: stage 0 answers a prompts file and exits, stage 1 stays
listening for the link. This module is the production serving path the launcher's client talks to:
one loopback HTTP server that runs the stage-0 program once per request against the listening peer.
Plain HTTP on loopback only: the launcher client refuses plain HTTP anywhere else.
"""

import argparse
import json
import socket
import subprocess
import tempfile
import threading
from collections.abc import Callable, Sequence
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final

MODEL_ID: Final[str] = "glm-5.3-advisor"
HOST: Final[str] = "127.0.0.1"
DEFAULT_PORT: Final[int] = 8730
MAX_BODY: Final[int] = 4 * 1024 * 1024
DEFAULT_MAX_NEW: Final[int] = 1024
MODELS_PATH: Final[str] = "/v1/models"
CHAT_PATH: Final[str] = "/v1/chat/completions"
PEER_FLAG: Final[str] = "--peer"
PEER_PROBE_S: Final[float] = 2.0
RUN_TIMEOUT_S: Final[float] = 3600.0


class GenerationError(RuntimeError):
    """The stage program failed to answer."""


class StageGenerator:
    """Answers one chat by running the stage-0 program once, then decoding its token ids."""

    def __init__(
        self,
        stage_argv: Sequence[str],
        ckpt: Path,
        run: Callable[..., "subprocess.CompletedProcess[bytes]"] = subprocess.run,
        decode: Callable[[Path, list[int]], str] | None = None,
    ) -> None:
        """Binds the stage-0 command and the seams.

        Args:
            stage_argv (Sequence[str]): The stage-0 command (program, checkpoint, layers, peer, link keys).
            ckpt (Path): The checkpoint directory (holds `tokenizer.json`).
            run (Callable): `subprocess.run`, replaceable.
            decode (Callable | None): Token ids to text with the checkpoint's tokenizer.
        """
        self.stage_argv = list(stage_argv)
        self.ckpt = ckpt
        self._run = run
        self._decode = decode or self._decode_ids

    @staticmethod
    def _decode_ids(ckpt: Path, ids: list[int]) -> str:
        from tokenizers import Tokenizer

        return Tokenizer.from_file(str(ckpt / "tokenizer.json")).decode(ids)

    @property
    def peer(self) -> tuple[str, int] | None:
        """The (host, port) stage 1 listens on, from the command."""
        if PEER_FLAG not in self.stage_argv:
            return None
        host, _, port = self.stage_argv[self.stage_argv.index(PEER_FLAG) + 1].rpartition(":")
        return host, int(port)

    def peer_up(self) -> bool:
        """Whether the peer's stage-1 link port accepts a connection."""
        target = self.peer
        if target is None:
            return False
        try:
            with socket.create_connection(target, timeout=PEER_PROBE_S):
                return True
        except OSError:
            return False

    def complete(self, messages: list[dict], max_tokens: int) -> str:
        """The answer text for `messages`.

        Raises:
            GenerationError: The program exited non-zero or wrote no answer.
        """
        with tempfile.TemporaryDirectory(prefix="advisor-") as tmp:
            prompts, out = Path(tmp) / "prompts.jsonl", Path(tmp) / "out.jsonl"
            prompts.write_text(
                json.dumps({"id": "r", "messages": messages}) + "\n", encoding="utf-8"
            )
            argv = [
                *self.stage_argv,
                "--prompts", str(prompts),
                "--tokenizer", str(self.ckpt / "tokenizer.json"),
                "--efforts", "low",
                "--max-new", str(max_tokens),
                "--out", str(out),
            ]  # fmt: skip
            done = self._run(
                argv,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=RUN_TIMEOUT_S,
                check=False,
            )
            if done.returncode != 0:
                raise GenerationError(f"the stage program exited {done.returncode}")
            lines = out.read_text(encoding="utf-8").splitlines() if out.exists() else []
            if not lines:
                raise GenerationError("the stage program wrote no answer")
            return self._decode(self.ckpt, json.loads(lines[-1])["ids"])


class _Handler(BaseHTTPRequestHandler):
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
        """`/v1/models`: the model, ready while the peer's link port accepts."""
        if self.path != MODELS_PATH:
            self._send(HTTPStatus.NOT_FOUND, {"error": "not found"})
            return
        state = "ready" if self.server.generator.peer_up() else "loading"  # type: ignore[attr-defined]
        self._send(HTTPStatus.OK, {"data": [{"id": MODEL_ID, "object": "model", "state": state}]})

    def _request(self) -> tuple[list[dict], int] | None:
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= MAX_BODY:
                return None
            request = json.loads(self.rfile.read(length))
            return list(request["messages"]), int(request.get("max_tokens") or DEFAULT_MAX_NEW)
        except (ValueError, KeyError, TypeError):
            return None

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
        try:
            text = self.server.generator.complete(*parsed)  # type: ignore[attr-defined]
        except (GenerationError, OSError, subprocess.SubprocessError) as error:
            self._send(HTTPStatus.SERVICE_UNAVAILABLE, {"error": str(error)})
            return
        finally:
            busy.release()
        message = {"role": "assistant", "content": text}
        self._send(
            HTTPStatus.OK, {"model": MODEL_ID, "choices": [{"index": 0, "message": message}]}
        )


class AdvisorHttpServer:
    """The loopback HTTP server over one generator; one answer at a time (others get 429)."""

    def __init__(self, generator: StageGenerator, port: int = DEFAULT_PORT) -> None:
        """Binds the loopback port (0 picks a free one)."""
        self.generator = generator
        self.httpd = ThreadingHTTPServer((HOST, port), _Handler)
        self.httpd.generator = generator  # type: ignore[attr-defined]
        self.httpd.busy = threading.Lock()  # type: ignore[attr-defined]

    @property
    def port(self) -> int:
        """The bound port."""
        return self.httpd.server_address[1]

    def serve_forever(self) -> None:
        """Serves until shut down."""
        self.httpd.serve_forever()


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point of the detached serving process."""
    parser = argparse.ArgumentParser(prog="advisor-http")
    parser.add_argument("--stage-argv", required=True, help="the stage-0 command as a JSON list")
    parser.add_argument("--ckpt", required=True)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    args = parser.parse_args(argv)
    generator = StageGenerator(json.loads(args.stage_argv), Path(args.ckpt))
    AdvisorHttpServer(generator, args.port).serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
