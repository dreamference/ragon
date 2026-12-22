"""Answers one chat by running the stage-0 program once."""

import json
import subprocess
import tempfile
from collections.abc import Callable, Sequence
from pathlib import Path

from dreamference.advisor.generation_error import GenerationError
from dreamference.advisor.http_constants import (
    KEY_FLAG,
    PEER_FLAG,
    PEER_PROBE_S,
    PEERS_FLAG,
    RUN_TIMEOUT_S,
)
from dreamference.advisor.stage_hello import StageHello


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
        self._hello = self._peer_hello()

    @staticmethod
    def _decode_ids(ckpt: Path, ids: list[int]) -> str:
        from tokenizers import Tokenizer

        return Tokenizer.from_file(str(ckpt / "tokenizer.json")).decode(ids)

    def _peer_hello(self) -> StageHello | None:
        """The question to stage 1, from the command's address and link keys."""
        if PEER_FLAG not in self.stage_argv:
            return None
        address, key, peers = (
            self.stage_argv[self.stage_argv.index(flag) + 1]
            for flag in (PEER_FLAG, KEY_FLAG, PEERS_FLAG)
        )
        host, _, port = address.rpartition(":")
        return StageHello((host, int(port)), Path(key), Path(peers))

    def peer_up(self) -> bool:
        """Whether the peer's stage replies over the stage link; an open port alone does not count."""
        return self._hello is not None and self._hello.answered(PEER_PROBE_S)

    def complete(self, messages: list[dict], max_tokens: int) -> str:
        """The answer text for `messages`.

        Raises:
            GenerationError: The program exited non-zero or wrote no answer.
        """
        with tempfile.TemporaryDirectory(prefix="advisor-", dir=self.scratch) as tmp:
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
