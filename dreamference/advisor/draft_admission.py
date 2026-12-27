"""Whether half 0 has the memory for drafts, asked in setup (`[features] advisor_drafts`)."""

import json
import os
import re
import subprocess
import tempfile
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor.draft_check import WITHOUT
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_log import NO_MEMORY, StageLog

# The program says what it plans to hold once it has found the memory for it, and only then does it open
# the weights. The next stage is dialled after the load.
PLANNED: Final[re.Pattern[bytes]] = re.compile(rb"^stage 0: plans ", re.MULTILINE)
SAY_S: Final[float] = 120.0  # it reads the tokenizer and the list of tensors first: seconds
END_S: Final[float] = 60.0  # after SIGKILL the system frees what the program had begun to load
POLL_S: Final[float] = 0.05


class DraftAdmission:
    """Starts stage 0 as a question does and stops it once the program has judged the memory.

    Half 0 loads for each question, so without this a setup would report a half that can answer none.
    The program judges by its own figures, and nothing is loaded for it. It has no option for this:
    `--preflight-only` refuses drafts.
    """

    def __init__(
        self, stage_argv: Sequence[str], ckpt: Path, environment: Mapping[str, str]
    ) -> None:
        """Binds the stage-0 command of the setup, the model's folder and what the stage's environment adds."""
        self.stage_argv = list(stage_argv)
        self.ckpt = ckpt
        self.environment = {**os.environ, **environment}

    def refusal(self, log: Path) -> str:
        """Why the program does not start with drafts here, or ""; what it says goes to `log`.

        Raises:
            subprocess.TimeoutExpired: The program was stopped and does not end.
        """
        logged = StageLog(log)
        with tempfile.TemporaryDirectory(prefix="advisor-") as tmp, log.open("ab") as out:
            prompts = Path(tmp) / "prompts.jsonl"
            asked = {"id": "drafts", "messages": [{"role": "user", "content": "hi"}]}
            prompts.write_text(json.dumps(asked) + "\n", encoding="utf-8")
            process = subprocess.Popen(
                [*self.stage_argv, *StageGenerator.asking(self.ckpt, prompts, "low", 1)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=out,
                env=self.environment,
            )
            try:
                return self._judgement(process, logged)
            finally:
                process.kill()
                process.wait(END_S)

    @staticmethod
    def _judgement(process: subprocess.Popen, logged: StageLog) -> str:
        """Waits until the program has said its plan or has ended; why it refuses, or ""."""
        until = time.monotonic() + SAY_S
        while True:
            ended = process.poll() is not None  # read before the log, which is whole by then
            if PLANNED.search(logged.tail()):
                return ""  # also when it has ended since: it dials the other half after its load
            if ended:
                break
            if time.monotonic() > until:
                return f"the stage program did not judge the memory for drafts in {SAY_S:.0f} s"
            time.sleep(POLL_S)
        if process.returncode == 0:  # it answered already
            return ""
        why = logged.reason()
        failed = f"half 0 cannot start with drafts (exit {process.returncode}): {why}"
        return f"{failed}. {WITHOUT}" if why.startswith(NO_MEMORY) else failed
