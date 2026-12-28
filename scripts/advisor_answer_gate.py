#!/usr/bin/env python3
"""Asks an advisor on three machines the 120 recorded questions and compares every answer.

Run it on the machine of stage 0, after `ragon-admin advisor setup --machines A B C` on all three:

    python3 scripts/advisor_answer_gate.py --prompts prompts.jsonl --reference answers.jsonl --out new.jsonl

`--prompts` has one {"id", "messages"} a line. `--reference` has the answers one machine gave alone: 60
questions at low and at high effort. An answer is the same only when its tokens, the gap to the second
best token at each step, the digests, the end, the prompt and the limit are.

`--minutes M` starts no further question after M minutes, and the same command goes on where it stopped.
The stage program refuses an `--out` with answers of another program, config, index or stop set. Before each
run, hash the model folders of stages 1 and 2 on their machines with `advisor_answer_record.py`; stage 0's is
hashed here. `--compare-only` asks nothing: it judges the answers of three stages that `advisor_stage_answers.py`
asked without a setup.

Both files of answers need their `.record.json`. The gate stays open when one file mixes two runs, when the two
differ in a question, in the weights of a stage or in the model, stages, chunk or stop tokens of the run, and
when `--out` is the reference itself or holds a copy of its answers. Two builds of the program may differ: the
gate says so.

Exit code: 0 all 120 are the same, 1 an answer differs, 2 not everything could be asked.
"""

import argparse
import sys
import time
from collections import Counter
from pathlib import Path
from typing import Final

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from advisor_answer_record import (
    AnswerRecord,
    Key,
    Row,
    Weights,
    check_stop_tokens,
    hash_folders,
    read_answers,
    read_questions,
    take_list,
    the_run,
)
from advisor_stage_answers import ask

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


class AnswerGate:
    """One run of the gate on the machine of stage 0."""

    def __init__(self, env: AdvisorEnv, prompts: Path, reference: Path, out: Path) -> None:
        """Reads the questions and the reference.

        Raises:
            ValueError: They are not 120 answers with everything the gate compares, a question is
                missing, or `out` is the reference.
        """
        if out.exists() and out.samefile(reference):
            raise ValueError("--out is the reference itself: name another file")
        self.env, self.out = env, out
        self.reference = read_answers(reference)
        self.prompts = read_questions(prompts)
        if len(self.reference) != ANSWERS:
            raise ValueError(f"the reference has {len(self.reference)} answers, not {ANSWERS}")
        if (each := Counter(effort for _, effort in self.reference)) != EACH:
            raise ValueError(f"the reference has {dict(each)} answers, not {EACH}")
        for key, row in self.reference.items():
            if missing := [field for field in SAME if field not in row]:
                raise ValueError(f"the reference of {' '.join(key)} has no {missing[0]}")
            if key[0] not in self.prompts:
                raise ValueError(f"there is no question {key[0]}")
        self.reference_run = the_run(reference, self.reference)
        self.weights = AnswerRecord.weights_of(reference)
        AnswerRecord(reference, self.prompts, self.weights).check()

    def _answering(self) -> bool:
        """Whether this is stage 0 of three and every stage answers; `status` names each one."""
        state = AdvisorState.read(self.env.root)
        if state.half != 0 or len(state.machines) != MAC_CHAIN.stages:
            print("This is not the machine of stage 0 of an advisor on three machines.")
            return False
        return AdvisorService(self.env).status() == 0

    def _ask(self, until: float | None) -> bool:
        """Asks what is not answered yet; whether every answer is there."""
        engine, model = self.env.engine, self.env.root / "model"
        assert isinstance(engine, ProcessAdvisorEngine)
        check_stop_tokens(model)
        first = engine.argv(model, 0)
        others = [take_list(self.out, stage) for stage in (1, 2)]
        record = AnswerRecord(self.out, self.prompts, hash_folders([model]) + others)
        self._same_weights(record.weights)
        record.open()  # first: it cuts off what a stop left half-written
        for key, row in read_answers(self.out).items():
            if key in self.reference and row.get("max_new") != self.reference[key]["max_new"]:
                raise ValueError(
                    f"{' '.join(key)} was asked with another limit than the reference's"
                )

        def command(asked: Path, key: Key) -> list[str]:
            limit = self.reference[key]["max_new"]
            return [*first, *StageGenerator.asking(model, asked, key[1], limit)]

        questions = {key: self.prompts[key[0]] for key in self.reference}
        return ask(questions, record, command, until)

    def run(self, minutes: float | None) -> int:
        """Asks, compares and prints the verdict."""
        until = None if minutes is None else time.monotonic() + minutes * 60
        return self.compare(self._answering() and self._ask(until) and self._answering())

    def _same_weights(self, weights: list[Weights]) -> None:
        for stage, (own, other) in enumerate(zip(self.weights, weights, strict=True)):
            if own != other:
                raise ValueError(f"stage {stage} has other weights than the reference's")

    def _check_origin(self, given: dict[Key, Row]) -> None:
        """Refuses answers that say nothing about these questions and the reference's model.

        Raises:
            ValueError: What the answers were made with is unknown, mixed or not the reference's.
        """
        if other := [key for key in given if key not in self.reference]:
            raise ValueError(f"{self.out} has an answer that was not asked: {' '.join(other[0])}")
        if copied := [key for key, row in given.items() if row == self.reference[key]]:
            raise ValueError(
                f"{self.out} holds the reference's own answer to {' '.join(copied[0])}, also in its times"
            )
        run, wanted = the_run(self.out, given), self.reference_run
        if wrong := [field for field in {**wanted, **run} if run.get(field) != wanted.get(field)]:
            if wrong != ["build"]:
                raise ValueError(f"the reference was made with another {wrong[-1]}")
            print(f"The reference is of build {wanted['build']}, the answers of {run['build']}.")
        weights = AnswerRecord.weights_of(self.out)
        AnswerRecord(self.out, self.prompts, weights).check()
        self._same_weights(weights)

    def compare(self, whole: bool) -> int:
        """Prints the verdict on the answers in `out`; `whole` is whether the asking went well."""
        given = read_answers(self.out)
        if given:
            self._check_origin(given)
        wrong = {
            key: [field for field in SAME if row.get(field) != self.reference[key][field]]
            for key, row in given.items()
        }
        wrong = {key: fields for key, fields in wrong.items() if fields}
        for key, fields in wrong.items():
            print(f"{' '.join(key)} differs in {', '.join(fields)}")
        answered = len(given)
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
    parser.add_argument("--minutes", type=float, help="start no further question after this time")
    parser.add_argument("--compare-only", action="store_true", help="judge --out and ask nothing")
    args = parser.parse_args(argv)
    try:
        env = AdvisorCommand.default_env(args.config)
        gate = AnswerGate(env, args.prompts, args.reference, args.out)
        return gate.compare(True) if args.compare_only else gate.run(args.minutes)
    except (OSError, ValueError, KeyError, TypeError, RuntimeError) as error:
        print(f"{error}\nOPEN")
        return OPEN


if __name__ == "__main__":
    sys.exit(main())
