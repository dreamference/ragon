#!/usr/bin/env python3
"""What a file of answers was made with, kept beside it as `ANSWERS.record.json` for the advisor's gate.

    python3 scripts/advisor_answer_record.py FOLDER > ANSWERS.stage1.json

The stage program knows a model by its config and its index only, and both stay the same when a weight file
gets other bytes. So the record holds the SHA-256 of every *.safetensors file of the three stage folders and of
every question, and each block compares them again before anything is asked. A stage on another Mac is hashed
there, by the command above, before that stage starts. Its list goes beside the answers, and a block uses it up,
so the next block needs a new one.

What this cannot see: a file that changes after it was hashed, within one block; and for another Mac, whether its
stage was started from the folder that its list names. Needs Python 3.9 and nothing else.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

Key = tuple[str, str]
Row = dict[str, Any]
Weights = dict[str, str]
RUN = ("build", "model", "stages", "chunk", "stop")  # the program's own identity of a run
STAGES = 3
STOP_TOKENS = "generation_config.json"
END_OF_TURN = 248046  # <|im_end|>; config.json names only <|endoftext|>, which ends no turn
NO_END = "answers would not end at the end of a turn"
READERS = 8  # hashlib lets go of Python's lock, so files are hashed side by side
BLOCK = 4 << 20


def _file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb", buffering=0) as file:
        while block := file.read(BLOCK):
            digest.update(block)
    return digest.hexdigest()


def hash_folders(folders: list[Path]) -> list[Weights]:
    """The SHA-256 of each weight file of each folder, by name; a folder named twice is read once.

    Raises:
        ValueError: A folder has no weight file.
    """
    began = time.monotonic()
    files = {folder.resolve(): sorted(folder.resolve().glob("*.safetensors")) for folder in folders}
    for folder, found in files.items():
        if not found:
            raise ValueError(f"{folder} has no *.safetensors file")
    each = [path for found in files.values() for path in found]
    pool = ThreadPoolExecutor(READERS)
    try:
        jobs = {path: pool.submit(_file_sha256, path) for path in each}
        sums = {path: job.result() for path, job in jobs.items()}
    finally:
        pool.shutdown(cancel_futures=True)  # the end of a hold does not wait for every file
    size = sum(path.stat().st_size for path in each) / 1e9
    print(f"{size:.1f} GB hashed in {time.monotonic() - began:.0f} s", file=sys.stderr, flush=True)
    return [{path.name: sums[path] for path in files[folder.resolve()]} for folder in folders]


def check_stop_tokens(folder: Path) -> None:
    """Refuses a stage 0 whose program would write on after its answer, before anything is asked.

    The program reads its stop tokens from stage 0's folder only, and takes those of config.json when this
    file is missing or names none.

    Raises:
        ValueError: The folder's generation_config.json is missing or does not name the end of a turn.
    """
    path = folder / STOP_TOKENS
    if not path.is_file():
        raise ValueError(f"{folder} has no {STOP_TOKENS}: {NO_END}")
    config = json.loads(path.read_text(encoding="utf-8"))
    text = config.get("text_config") if isinstance(config, dict) else None
    if isinstance(config, dict) and "eos_token_id" not in config and isinstance(text, dict):
        config = text  # the program looks there too, but only when the file itself has no such name
    named = config.get("eos_token_id") if isinstance(config, dict) else None
    if END_OF_TURN not in (named if isinstance(named, list) else [named]):
        raise ValueError(f"{path} does not name {END_OF_TURN}: {NO_END}")


def _beside(answers: Path, what: str) -> Path:
    return answers.with_name(f"{answers.name}.{what}.json")


def take_list(answers: Path, stage: int) -> Weights:
    """The list that the Mac of `stage` made for this block; it is used up.

    Raises:
        ValueError: It is not there, or is no list of weight files.
    """
    path = _beside(answers, f"stage{stage}")
    if not path.is_file():
        raise ValueError(
            f"{path} is not there: before each block, run advisor_answer_record.py on the Mac of "
            f"stage {stage} with its folder and put what it prints there"
        )
    weights = json.loads(path.read_text(encoding="utf-8"))
    path.unlink()
    if not _is_list(weights):
        raise ValueError(f"{path} is no list of weight files")
    return dict(weights)


def _is_list(weights: object) -> bool:
    return (
        isinstance(weights, dict)
        and bool(weights)
        and all(re.fullmatch("[0-9a-f]{64}", str(each)) for each in weights.values())
    )


def read_answers(path: Path) -> dict[Key, Row]:
    """The answers in `path` by question and effort; none when it is not there.

    Raises:
        ValueError: A question is answered twice at one effort.
    """
    answers: dict[Key, Row] = {}
    for line in path.read_text(encoding="utf-8").splitlines() if path.exists() else ():
        row = json.loads(line)
        key = (row["prompt_id"], row["effort"])
        if key in answers:
            raise ValueError(f"{path} has two answers to {' '.join(key)}")
        answers[key] = row
    return answers


def read_questions(path: Path) -> dict[str, str]:
    """The line of each question by its id.

    Raises:
        ValueError: Two questions have one id.
    """
    questions: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            name = json.loads(line)["id"]
            if name in questions:
                raise ValueError(f"{path} has two questions {name}")
            questions[name] = line
    return questions


def the_run(path: Path, answers: dict[Key, Row]) -> Row:
    """The one run that every answer in `path` names.

    Raises:
        ValueError: An answer does not name its whole run, or not the same one as the first, or the run
            did not stop at the end of a turn.
    """
    first: Row = {}
    for key, row in answers.items():
        run = row.get("run")
        named = run if isinstance(run, dict) else {}
        model = named.get("model")
        files = model if isinstance(model, dict) else {}
        if not all([*map(named.get, RUN), files.get("config"), files.get("index")]):
            raise ValueError(f"{path}: {' '.join(key)} does not name the run that gave it")
        first = first or named
        if other := [field for field in {**first, **named} if named.get(field) != first.get(field)]:
            raise ValueError(f"{path} mixes two runs: {' '.join(key)} has another {other[0]}")
    if first and END_OF_TURN not in first["stop"]:
        raise ValueError(f"{path}: the run's stop tokens lack {END_OF_TURN}: {NO_END}")
    return first


class AnswerRecord:
    """The questions and the weights that one file of answers belongs to."""

    def __init__(self, answers: Path, questions: dict[str, str], weights: list[Weights]) -> None:
        """Names what is asked now; nothing is read or written yet."""
        self.answers, self.path = answers, _beside(answers, "record")
        self.questions = {
            name: hashlib.sha256(line.encode()).hexdigest() for name, line in questions.items()
        }
        self.weights = weights

    def open(self) -> None:
        """Compares this block with the ones before it; the first one writes the record.

        A stop can leave one answer that the record does not count yet. Nothing proves which weights gave
        it, so it is cut off and asked again.

        Raises:
            ValueError: The answers that are there were given to other questions or by other weights, or
                their run could not stop at the end of a turn.
        """
        if self.answers.exists() and self.answers.stat().st_size:
            if more := self._not_counted():
                os.truncate(self.answers, self.answers.stat().st_size - len(more))
                print(
                    f"{self.answers}: its record does not count the last answer, so it is asked again."
                )
            the_run(self.answers, read_answers(self.answers))
        self.write()

    def check(self) -> None:
        """Compares the record on the disk with all the answers, the questions and the weights.

        Raises:
            ValueError: There is no record, it is of something else, or it does not count every answer.
        """
        if self._not_counted():
            raise ValueError(
                f"{self.answers} ends with an answer that its record does not count: "
                "the command that asked it makes it again"
            )

    def _not_counted(self) -> bytes:
        """The one last line that the record does not count; empty when it counts them all.

        Raises:
            ValueError: There is no record, or it is of something else.
        """
        if not self.path.is_file():
            raise ValueError(
                f"{self.answers} has no {self.path.name}: what it was made with is unknown"
            )
        kept = json.loads(self.path.read_text(encoding="utf-8"))
        for name in {**kept["questions"], **self.questions}:
            if kept["questions"].get(name) != self.questions.get(name):
                raise ValueError(f"question {name} is not the one that {self.answers} answers")
        stages = kept["weights"]
        if len(stages) != STAGES or len(self.weights) != STAGES or not all(map(_is_list, stages)):
            raise ValueError(f"{self.path} does not name the weights of {STAGES} stages")
        for stage, old in enumerate(stages):
            new = self.weights[stage]
            if other := sorted(name for name in {**old, **new} if old.get(name) != new.get(name)):
                raise ValueError(
                    f"stage {stage} has other weights than the answers in {self.answers}: {other[0]}"
                )
        # The program writes an answer before its count is written here, so a stop can leave one more.
        lines = self.answers.read_bytes().splitlines(keepends=True)
        count = kept["answers"]["count"]
        if (
            count not in (len(lines), len(lines) - 1)
            or hashlib.sha256(b"".join(lines[:count])).hexdigest() != kept["answers"]["sha256"]
        ):
            raise ValueError(f"{self.answers} was changed by something else than its own run")
        return b"".join(lines[count:])

    def write(self) -> None:
        """Writes the record, with the answers that are there now."""
        data = self.answers.read_bytes() if self.answers.exists() else b""
        answers = {
            "count": len(data.splitlines()),
            "sha256": hashlib.sha256(data).hexdigest(),
        }
        record = {"questions": self.questions, "weights": self.weights, "answers": answers}
        new = self.path.with_name(self.path.name + ".new")
        new.write_text(json.dumps(record, indent=1) + "\n", encoding="utf-8")
        new.replace(self.path)

    @staticmethod
    def weights_of(answers: Path) -> list[Weights]:
        """The weights that the record of `answers` names.

        Raises:
            ValueError: There is no record.
        """
        path = _beside(answers, "record")
        if not path.is_file():
            raise ValueError(f"{answers} has no {path.name}: what it was made with is unknown")
        return list(json.loads(path.read_text(encoding="utf-8"))["weights"])


def main(argv: list[str]) -> int:
    """Prints the list of one stage folder."""
    if len(argv) != 1:
        print("advisor_answer_record.py FOLDER", file=sys.stderr)
        return 2
    try:
        [weights] = hash_folders([Path(argv[0])])
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 2
    print(json.dumps(weights, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
