"""Answers one chat by running the stage-0 program once."""

import json
import os
import select
import socket
import subprocess
import sys
import tempfile
import threading
from collections.abc import Callable, Iterator, Sequence
from contextlib import contextmanager, suppress
from itertools import chain, islice
from pathlib import Path
from typing import IO, TYPE_CHECKING, Final

from dreamference.advisor.draft_check import DRAFT, WITHOUT
from dreamference.advisor.generation_error import LOW_MEMORY, GenerationError
from dreamference.advisor.http_constants import MAX_BODY, RUN_TIMEOUT_S
from dreamference.advisor.pair_settings import PairSettings
from dreamference.advisor.stage_log import CLOSE_OTHERS, LOADED, NO_MEMORY
from dreamference.advisor.start_memory import StartMemory

if TYPE_CHECKING:
    from tokenizers import Tokenizer

LOW_MEMORY_EXIT: Final = 75  # the program's, before it loads anything
EXIT_S: Final = 5.0  # between the end of the program's output and its exit
MAX_TOKEN_ID: Final = (1 << 32) - 1


class StageGenerator:
    """Answers one chat by running the stage-0 program once, then decoding its token ids."""

    def __init__(
        self,
        stage_argv: Sequence[str],
        ckpt: Path,
        run: Callable[..., "subprocess.CompletedProcess[bytes]"] | None = None,
        decode: Callable[[Path, list[int]], str] | None = None,
        scratch: str | None = None,
        memory: StartMemory | None = None,
    ) -> None:
        """Binds the stage-0 command and the seams.

        Args:
            stage_argv (Sequence[str]): The stage-0 command (program, checkpoint, layers, peer, link keys).
            ckpt (Path): The checkpoint directory (holds `tokenizer.json`).
            run (Callable | None): Replaces the run of a whole answer's program.
            decode (Callable | None): Token ids to text with the checkpoint's tokenizer.
            scratch (str | None): Where a question's files go; the system's folder when None.
            memory (StartMemory | None): Gives memory back before each stage; None leaves it alone.
        """
        self.stage_argv = list(stage_argv)
        self.ckpt = ckpt
        self._run = run
        # How far the load for the question in progress is: "idle", "loading" or "loaded".
        self.load = "idle"
        self.consult: tuple[str] | None = None
        self._decode = decode or self._decode_ids
        self.scratch = scratch
        self.memory = memory
        # With drafts or 8-bit weights, why no stage may start now, or ""; the front sets it.
        self.refusal: Callable[[], str] | None = None

    def _follow(self, pipe: IO[bytes]) -> None:
        """Passes the stage's lines on to the front's log, and notes the one that ends its load."""
        for line in iter(pipe.readline, b""):
            if LOADED.match(line):
                self.load = "loaded"
            sys.stderr.write(line.decode("utf-8", "replace"))
            sys.stderr.flush()

    @contextmanager
    def _following(self, process: subprocess.Popen) -> Iterator[None]:
        """Reads the stage's stderr while it runs."""
        pipe, process.stderr = process.stderr, None  # `communicate` must leave it alone
        if pipe is None:
            yield
            return
        follower = threading.Thread(target=self._follow, args=(pipe,), daemon=True)
        follower.start()
        try:
            yield
        finally:
            if process.poll() is None:
                process.kill()
            follower.join(EXIT_S)

    def _watched_run(
        self, argv: list[str], *, stdin: int, timeout: float, **_: object
    ) -> "subprocess.CompletedProcess[bytes]":
        """`subprocess.run` with the output captured, that also sees the load end."""
        with (
            subprocess.Popen(
                argv, stdin=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            ) as process,
            self._following(process),
        ):
            out, _err = process.communicate(timeout=timeout)
        return subprocess.CompletedProcess(argv, process.returncode, out, b"")

    def _give_back(self) -> str:
        """Gives memory back before the stage starts, with a line in the log; what to do when some stays.

        Raises:
            GenerationError: The stage may not start; giving back takes seconds, and the pair may have
                changed meanwhile.
        """
        held_back = "" if self.memory is None else self.memory.give_back(self._note)
        if self.refusal and (why := self.refusal()):
            raise GenerationError(why)
        return held_back

    @staticmethod
    def _note(line: str) -> None:
        """Writes a line to the front's log, which is this process's stderr."""
        sys.stderr.write(f"{line}\n")
        sys.stderr.flush()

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
                raise GenerationError(
                    "incomplete advisor reasoning span", reason="incomplete_reasoning"
                )
        yield from ids

    def _command(self, prompts: Path, messages: list[dict], max_tokens: int) -> list[str]:
        prompts.write_text(json.dumps({"id": "r", "messages": messages}) + "\n", encoding="utf-8")
        return [*self.stage_argv, *self.asking(self.ckpt, prompts, "low", max_tokens)]

    @staticmethod
    def asking(ckpt: Path, prompts: Path, effort: str, max_tokens: int) -> list[str]:
        """The options that give stage 0 the questions in `prompts`."""
        return [
            "--prompts", str(prompts),
            "--tokenizer", str(ckpt / "tokenizer.json"),
            "--efforts", effort,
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
        """Decode stage-0 token IDs while the request is connected and close the link on exit.

        The first piece is "" and says that the stage generates: an error before it means that nothing
        was generated.
        """
        with tempfile.TemporaryDirectory(prefix="advisor-", dir=self.scratch) as tmp:
            argv = self._command(Path(tmp) / "prompts.jsonl", messages, max_tokens)
            held_back = self._give_back()
            self.load = "loading"
            try:
                yield from self._stream_command(argv, max_tokens, client, held_back)
            except GenerationError:
                if held_back:
                    self._note(held_back)
                raise
            finally:
                self.load = "idle"

    @staticmethod
    def _failure(argv: Sequence[str], code: int, held_back: str) -> GenerationError:
        """The error of a stage program that ended with `code`; with a pair setting it tells when memory was short."""
        failed, reason = f"the stage program exited {code}", None
        if code == LOW_MEMORY_EXIT and PairSettings.in_command(argv):
            more = f" for its drafts. {WITHOUT}" if DRAFT in argv else f". {CLOSE_OTHERS}"
            failed, reason = f"{failed}: {NO_MEMORY}{more}", LOW_MEMORY
        return GenerationError(f"{failed}. {held_back}" if held_back else failed, reason=reason)

    @staticmethod
    def _did_not_fit(argv: Sequence[str], process: subprocess.Popen) -> bool:
        """Whether a program with drafts or 8-bit weights ended because memory was short."""
        with suppress(subprocess.TimeoutExpired):
            return PairSettings.in_command(argv) and process.wait(EXIT_S) == LOW_MEMORY_EXIT
        return False

    def _stream_command(
        self, argv: list[str], limit: int, client: socket.socket, held_back: str
    ) -> Iterator[str]:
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
                stderr=subprocess.PIPE,
            ) as process,
            self._following(process),
            self._request_watch(client, process),
        ):
            assert process.stdout is not None
            ids = self._ids(self._stage_lines(process.stdout), limit)
            try:
                first = list(islice(ids, 1))
                if first:
                    self.load = "loaded"  # whatever its lines say: it generates
                    yield ""
                answer = self._answer_ids(tokenizer, chain(first, ids))
                yield from filter(None, (decoder.step(tokenizer, token) for token in answer))
            except GenerationError as error:
                if error.reason is None and self._did_not_fit(argv, process):
                    raise self._failure(argv, LOW_MEMORY_EXIT, held_back) from error
                raise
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

    def _finished(
        self, argv: list[str], client: socket.socket | None
    ) -> "subprocess.CompletedProcess[bytes]":
        """Runs the program to its end; a `client` that leaves meanwhile ends it."""
        if self._run is None and client is not None:
            # The answer goes to the --out file; stderr reports when the load ends.
            with (
                subprocess.Popen(
                    argv,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.PIPE,
                ) as process,
                self._following(process),
                self._request_watch(client, process),
            ):
                return subprocess.CompletedProcess(argv, process.wait(RUN_TIMEOUT_S))
        return (self._run or self._watched_run)(
            argv,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=RUN_TIMEOUT_S,
            check=False,
        )

    def complete(
        self, messages: list[dict], max_tokens: int, client: socket.socket | None = None
    ) -> str:
        """Return the whole answer from the stage program, ended early if `client` leaves."""
        with tempfile.TemporaryDirectory(prefix="advisor-", dir=self.scratch) as tmp:
            prompts, out = Path(tmp) / "prompts.jsonl", Path(tmp) / "out.jsonl"
            argv = [*self._command(prompts, messages, max_tokens), "--out", str(out)]
            held_back = self._give_back()
            self.load = "loading"
            try:
                done = self._finished(argv, client)
            finally:
                self.load = "idle"
            if done.returncode != 0:
                raise self._failure(argv, done.returncode, held_back)
            lines = out.read_text(encoding="utf-8").splitlines() if out.exists() else []
            if not lines:
                raise GenerationError("the stage program wrote no answer")
            if not PairSettings.in_command(argv):
                return self._decode(self.ckpt, json.loads(lines[-1])["ids"])
            with out.open("rb") as records:  # only what a stream would take
                ids = list(self._ids(self._stage_lines(records), max_tokens))
            return self._decode(self.ckpt, ids)
