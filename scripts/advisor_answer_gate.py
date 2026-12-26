#!/usr/bin/env python3
"""Asks an advisor on three machines the 120 recorded questions and compares every answer.

Run it on the machine of stage 0, after `ragon-admin advisor setup --machines A B C` on all three:

    python3 scripts/advisor_answer_gate.py --prompts prompts.jsonl --reference answers.jsonl --out new.jsonl

`--prompts` has one {"id", "messages"} a line. `--reference` has the answers one machine gave alone: 60
questions at low and at high effort. An answer is the same only when its tokens, the gap to the second
best token at each step, the digests, the end, the prompt and the limit are. `--out` must be a new
file, because an answer of an earlier run may come from another program.

Exit code: 0 all 120 are the same, 1 an answer differs, 2 not everything could be asked.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any, Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.advisor.env import AdvisorEnv
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.advisor.service import AdvisorService
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_layout import MAC_CHAIN
from dreamference.advisor.state import AdvisorState
from dreamference.cli.advisor_command import AdvisorCommand

EACH: Final = {"low": 60, "high": 60}
ANSWERS: Final = 120
SAME: Final = ("ids", "gaps", "digests", "end", "prompt_sha256", "n_prompt", "max_new")
PASS, FAIL, OPEN = 0, 1, 2
Key = tuple[str, str]
Row = dict[str, Any]


class AnswerGate:
    """One run of the gate on the machine of stage 0."""

    def __init__(self, env: AdvisorEnv, prompts: Path, reference: Path, out: Path) -> None:
        """Reads the questions and the reference.

        Raises:
            ValueError: They are not 120 answers with everything the gate compares, a question is
                missing, or `out` is there already.
        """
        if out.exists():
            raise ValueError(f"{out} is there already; name a new file")
        self.env, self.out = env, out
        self.reference = self._answers(reference)
        lines = prompts.read_text(encoding="utf-8").splitlines()
        self.prompts = {json.loads(line)["id"]: line for line in lines if line.strip()}
        if len(self.reference) != ANSWERS:
            raise ValueError(f"the reference has {len(self.reference)} answers, not {ANSWERS}")
        if (each := Counter(effort for _, effort in self.reference)) != EACH:
            raise ValueError(f"the reference has {dict(each)} answers, not {EACH}")
        for key, row in self.reference.items():
            if missing := [field for field in SAME if field not in row]:
                raise ValueError(f"the reference of {' '.join(key)} has no {missing[0]}")
            if key[0] not in self.prompts:
                raise ValueError(f"there is no question {key[0]}")

    @staticmethod
    def _answers(path: Path) -> dict[Key, Row]:
        if not path.exists():
            return {}
        rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
        return {(row["prompt_id"], row["effort"]): row for row in rows}

    def _answering(self) -> bool:
        """Whether this is stage 0 of three and every stage answers; `status` names each one."""
        state = AdvisorState.read(self.env.root)
        if state.half != 0 or len(state.machines) != MAC_CHAIN.stages:
            print("This is not the machine of stage 0 of an advisor on three machines.")
            return False
        return AdvisorService(self.env).status() == 0

    def _ask(self) -> int:
        """Asks everything, one run of the stage program for each effort and limit."""
        runs = defaultdict(list)
        for (prompt, effort), row in self.reference.items():
            runs[effort, row["max_new"]].append(self.prompts[prompt])
        engine, model = self.env.engine, self.env.root / "model"
        assert isinstance(engine, ProcessAdvisorEngine)
        for (effort, limit), questions in runs.items():
            with tempfile.TemporaryDirectory(prefix="advisor-gate-") as folder:
                asked = Path(folder) / "prompts.jsonl"
                asked.write_text("\n".join(questions) + "\n", encoding="utf-8")
                argv = [
                    *engine.argv(model, 0),
                    *StageGenerator.asking(model, asked, effort, limit),
                    "--out",
                    str(self.out),
                ]
                environment = {**os.environ, **dict(engine.layout.environment)}
                code = subprocess.run(argv, env=environment, check=False).returncode
            if code != 0:
                print(f"The stage program ended with exit code {code}.")
                return code
        return 0

    def run(self) -> int:
        """Asks, compares and prints the verdict."""
        whole = self._answering() and self._ask() == 0 and self._answering()
        given = self._answers(self.out)
        wrong = {
            key: [field for field in SAME if row.get(field) != self.reference[key][field]]
            for key, row in given.items()
            if key in self.reference
        }
        wrong = {key: fields for key, fields in wrong.items() if fields}
        for key, fields in wrong.items():
            print(f"{' '.join(key)} differs in {', '.join(fields)}")
        answered = len(self.reference.keys() & given.keys())
        print(f"{answered - len(wrong)} of {ANSWERS} answers are the same; {answered} were given.")
        verdict = FAIL if wrong else PASS if whole and answered == ANSWERS else OPEN
        print(("PASS", "FAIL", "OPEN")[verdict])
        return verdict


def main(argv: list[str] | None = None) -> int:
    """Runs the gate; `argv` is the command line's when None."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    for name in ("--prompts", "--reference", "--out"):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument("--config", help="the Dreamference settings that switch the chain on")
    args = parser.parse_args(argv)
    try:
        env = AdvisorCommand.default_env(args.config)
        return AnswerGate(env, args.prompts, args.reference, args.out).run()
    except (OSError, ValueError, KeyError, RuntimeError) as error:
        print(f"{error}\nOPEN")
        return OPEN


if __name__ == "__main__":
    sys.exit(main())
