"""Answers one chat by running the stage-0 program once."""

import json
import os
import select
import socket
import subprocess
import tempfile
import threading
from collections.abc import Callable, Iterator, Sequence
from contextlib import contextmanager
from pathlib import Path
from typing import IO, TYPE_CHECKING, Final

from dreamference.advisor.generation_error import GenerationError
from dreamference.advisor.http_constants import (
    MAX_BODY,
    PEER_FLAG,
    PEER_PROBE_S,
    RUN_TIMEOUT_S,
)

if TYPE_CHECKING:
    from tokenizers import Tokenizer

MAX_TOKEN_ID: Final = (1 << 32) - 1


class StageGenerator:
    """Answers one chat by running the stage-0 program once, then decoding its token ids."""

    def __init__(
        self,
        stage_argv: Sequence[str],
        ckpt: Path,
        run: Callable[..., "subprocess.CompletedProcess[bytes]"] = subprocess.run,
        decode: Callable[[Path, list[int]], str] | None = None,
        scratch: str | None = None,
    ) -> None:
        """Binds the stage-0 command and the seams.

        Args:
            stage_argv (Sequence[str]): The stage-0 command (program, checkpoint, layers, peer, link keys).
            ckpt (Path): The checkpoint directory (holds `tokenizer.json`).
            run (Callable): `subprocess.run`, replaceable.
            decode (Callable | None): Token ids to text with the checkpoint's tokenizer.
            scratch (str | None): Where a question's files go; the system's folder when None.
        """
        self.stage_argv = list(stage_argv)
        self.ckpt = ckpt
        self._run = run
        self._decode = decode or self._decode_ids
        self.scratch = scratch

    @staticmethod
    def _decode_ids(ckpt: Path, ids: list[int]) -> str:
        from tokenizers import Tokenizer

        tokenizer = Tokenizer.from_file(str(ckpt / "tokenizer.json"))
        return tokenizer.decode(list(StageGenerator._answer_ids(tokenizer, iter(ids))))

    @staticmethod
    def _answer_ids(tokenizer: "Tokenizer", ids: Iterator[int]) -> Iterator[int]:
        # The GLM pair prompt already ends in <think>. Skip the reasoning at
        # token boundaries so it never reaches either the SSE or JSON answer.
        end = tokenizer.token_to_id("</think>")
        if end is not None and tokenizer.token_to_id("<think>") is not None:
            for token in ids:
                if token == end:
                    break
            else:
                raise GenerationError("incomplete advisor reasoning span")
        yield from ids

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

    def _command(self, prompts: Path, messages: list[dict], max_tokens: int) -> list[str]:
        prompts.write_text(json.dumps({"id": "r", "messages": messages}) + "\n", encoding="utf-8")
        return [
            *self.stage_argv,
            "--prompts", str(prompts),
            "--tokenizer", str(self.ckpt / "tokenizer.json"),
            "--efforts", "low",
            "--max-new", str(max_tokens),
        ]  # fmt: skip

    @staticmethod
    def _stage_lines(pipe: IO[bytes]) -> Iterator[bytes]:
        while line := pipe.readline(MAX_BODY + 1):
            if len(line) > MAX_BODY or not line.endswith(b"\n"):
                raise GenerationError("incomplete or oversized stage record")
            yield line

    @staticmethod
    def _watch_request(
        client: socket.socket, finished: socket.socket, process: subprocess.Popen
    ) -> None:
        # Windows select supports sockets, but not the stage's stdout pipe. Watching
        # the request separately also stops a stage that closes stdout and then stalls.
        try:
            readable, _, _ = select.select([client, finished], [], [], RUN_TIMEOUT_S)
        except OSError:
            readable = []
        if finished not in readable and process.poll() is None:
            process.kill()

    @staticmethod
    def _ids(lines: Iterator[bytes], limit: int) -> Iterator[int]:
        seen: list[int] = []
        complete = False
        for line in lines:
            record = json.loads(line)
            if complete:
                raise GenerationError("data after final stage record")
            if type(record) is int and 0 <= record <= MAX_TOKEN_ID and len(seen) < limit:
                seen.append(record)
                yield record
            else:
                ids = record.get("ids") if isinstance(record, dict) else None
                if not isinstance(ids, list) or len(ids) > limit or ids[: len(seen)] != seen:
                    raise GenerationError("invalid final stage record")
                if any(type(token) is not int or not 0 <= token <= MAX_TOKEN_ID for token in ids):
                    raise GenerationError("invalid token ID")
                yield from ids[len(seen) :]
                complete = True
        if not complete:
            raise GenerationError("missing final stage record")

    def stream(self, messages: list[dict], max_tokens: int, client: socket.socket) -> Iterator[str]:
        """Decode stage-0 token IDs while the request is connected and close the link on exit."""
        with tempfile.TemporaryDirectory(prefix="advisor-", dir=self.scratch) as tmp:
            argv = self._command(Path(tmp) / "prompts.jsonl", messages, max_tokens)
            yield from self._stream_command(argv, max_tokens, client)

    def _stream_command(self, argv: list[str], limit: int, client: socket.socket) -> Iterator[str]:
        from tokenizers import Tokenizer
        from tokenizers.decoders import DecodeStream

        tokenizer = Tokenizer.from_file(str(self.ckpt / "tokenizer.json"))
        decoder = DecodeStream(skip_special_tokens=True)
        # Without --out the stage already emits its completed JSON record on stdout.
        # A streaming stage also emits accepted token IDs there as they are generated.
        with (
            subprocess.Popen(
                argv,
                env={**os.environ, "RAGON_ADVISOR_STREAM_IDS": "1"},
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
            ) as process,
            self._request_watch(client, process),
        ):
            assert process.stdout is not None
            ids = self._ids(self._stage_lines(process.stdout), limit)
            answer = self._answer_ids(tokenizer, ids)
            yield from filter(None, (decoder.step(tokenizer, token) for token in answer))
            if process.wait():
                raise GenerationError("incomplete advisor stream")

    @classmethod
    @contextmanager
    def _request_watch(cls, client: socket.socket, process: subprocess.Popen) -> Iterator[None]:
        wake, finished = socket.socketpair()
        with wake, finished:
            watcher = threading.Thread(target=cls._watch_request, args=(client, finished, process))
            watcher.start()
            try:
                yield
            finally:
                wake.close()
                if process.poll() is None:
                    process.kill()
                watcher.join()

    def complete(self, messages: list[dict], max_tokens: int) -> str:
        """Return the whole answer from the stage program."""
        with tempfile.TemporaryDirectory(prefix="advisor-", dir=self.scratch) as tmp:
            prompts, out = Path(tmp) / "prompts.jsonl", Path(tmp) / "out.jsonl"
            argv = [*self._command(prompts, messages, max_tokens), "--out", str(out)]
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
