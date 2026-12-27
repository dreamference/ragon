#!/usr/bin/env python3
"""Records the 120 reference answers for `advisor_answer_gate.py`: all three stages on one Mac.

    python3 scripts/advisor_stage_answers.py --ckpt DIR0 DIR1 DIR2 --prompts P --out ANSWERS --minutes 45

`--ckpt` names the folder of each stage; one whole checkpoint is named three times. The stages are three
processes of the shipped program, joined over this Mac's own loopback address, so an answer has every
field that the gate compares. Three Macs that are not set up yet are asked by the same script: start
their stages 2 and 1 by hand and name stage 1 with `--peer`, `--link-key` and `--link-peers`. Before each block,
hash the folders of stages 1 and 2 on their Macs with `advisor_answer_record.py`, which also lies beside this script.

Each of the 60 questions is asked at low and at high effort, one run of stage 0 for each answer. After
`--minutes`, which count the hashing too, no further question starts, and the same command goes on where it
stopped. The program itself refuses a file with answers of another program, config, index or stop set. This
script refuses one whose questions or weight files changed, before any stage starts: each block hashes every
weight file. SIGTERM ends the stages too and loses only the question that was being answered. Needs Python 3.9
and nothing else.

Exit code: 0 all 120 answers are there, 2 not yet.
"""

from __future__ import annotations

import argparse
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
from contextlib import suppress
from pathlib import Path
from typing import TYPE_CHECKING

from advisor_answer_record import (
    AnswerRecord,
    Key,
    hash_folders,
    read_answers,
    read_questions,
    take_list,
    the_run,
)

if TYPE_CHECKING:
    from collections.abc import Callable

EFFORTS = ("low", "high")
QUESTIONS = 60
START_S = 900
STOP_S = 60
STOP_TOKENS = "generation_config.json"
ENDED = "stop"  # how the program calls an answer that ended by itself
SWITCH = {"RAGON_ADVISOR_MAC_CHAIN": "1"}


def end_when_told() -> None:
    """Makes the end of the hold on a Mac (SIGTERM) end every stage too: they lock 70 GB."""

    def stop(*_: object) -> None:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        print("Stopped: run the same command again.", flush=True)
        sys.exit(2)

    signal.signal(signal.SIGTERM, stop)


def ask(
    questions: dict[Key, str],
    record: AnswerRecord,
    command: Callable[[Path, Key], list[str]],
    until: float | None = None,
) -> bool:
    """Asks what the record's file does not hold yet, one run of stage 0 for each answer; whether all are there.

    `command` makes stage 0's command from a file with one question and its key; `until` is the monotonic
    time after which no further question starts. Every call asks at least once, also when nothing is left:
    the program compares the file's answers with its own run.

    Raises:
        ValueError: The file has an answer to something else.
    """
    end_when_told()
    out = record.answers
    given = read_answers(out)
    the_run(out, given)
    if other := [key for key in given if key not in questions]:
        raise ValueError(f"{out} has an answer that was not asked: {' '.join(other[0])}")
    left = [key for key in questions if key not in given]
    for at, key in enumerate(left or list(questions)[-1:]):
        if at and until is not None and time.monotonic() >= until:
            print(f"Time is up. {len(left) - at} are still to ask: run the same command again.")
            return False
        with tempfile.TemporaryDirectory(prefix="advisor-gate-") as folder:
            asked = Path(folder) / "prompts.jsonl"
            asked.write_text(questions[key] + "\n", encoding="utf-8")
            argv = [*command(asked, key), "--out", str(out)]
            code = subprocess.run(argv, env={**os.environ, **SWITCH}, check=False).returncode
        if code != 0:
            print(f"The stage program ended with exit code {code}.")
            return False
        record.write()
    return True


class LocalStages:
    """Stages 2 and 1 as processes on this Mac; `peer` is where stage 1 listens."""

    def __init__(self, program: str, folders: list[Path], scratch: Path, log: Path) -> None:
        """Makes a key for each stage; nothing runs before `start`."""
        self.program, self.folders, self.log = program, folders, log
        self.keys = [scratch / f"key{stage}" for stage in range(3)]
        self.running: list[subprocess.Popen[bytes]] = []
        self.peer = ""
        for key in self.keys:
            words = [
                "ssh-keygen",
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "reference",
                "-f",
                str(key),
            ]
            subprocess.run(words, check=True)

    def public(self, stage: int) -> str:
        """The file with the public key of `stage`."""
        return f"{self.keys[stage]}.pub"

    def start(self) -> None:
        """Starts the last stage first: each one listens only when the next one is there.

        Raises:
            RuntimeError: A stage ended, or did not listen in time.
        """
        for stage in (2, 1):
            argv = [self.program, "--stage", str(stage), "--ckpt", str(self.folders[stage])]
            argv += ["--listen", "127.0.0.1:0", "--link-key", str(self.keys[stage])]
            argv += ["--link-peers", self.public(stage - 1)]
            if stage == 1:
                argv += ["--peer", self.peer, "--next-link-peers", self.public(2)]
            self.peer = f"127.0.0.1:{self._listening(argv, stage)}"

    def _listening(self, argv: list[str], stage: int) -> int:
        """Starts a stage and waits until it says its port."""
        with self.log.open("ab") as log:
            before = log.tell()
            process = subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env={**os.environ, **SWITCH}
            )
        self.running.append(process)
        until = time.monotonic() + START_S
        while time.monotonic() < until:
            ended = process.poll() is not None
            said = self.log.read_bytes()[before:].decode("utf-8", "replace")
            if found := re.search(rf"stage {stage} listening on port (\d+)\n", said):
                return int(found[1])
            if ended:
                raise RuntimeError(f"stage {stage} ended with {process.returncode}: {said.strip()}")
            time.sleep(0.1)
        raise RuntimeError(f"stage {stage} did not listen within {START_S} s")

    def stop(self) -> None:
        """Ends what was started, so that the memory is free before the Mac is handed back."""
        for process in reversed(self.running):
            process.terminate()
        for process in self.running:
            with suppress(subprocess.TimeoutExpired):
                process.wait(STOP_S)
                continue
            process.kill()
            process.wait()


def summary(out: Path, wanted: int) -> str:
    """How many answers there are, their tokens and the speed that the program measured."""
    rows = list(read_answers(out).values())
    tokens = sum(len(row["ids"]) for row in rows)
    steps = sum(max(len(row["ids"]) - 1, 0) for row in rows)
    decode = sum(row.get("decode_ms", 0.0) for row in rows) / 1000
    prefill = sum(row.get("prefill_ms", 0.0) for row in rows) / 1000
    speed = f", {steps / decode:.1f} tokens a second" if decode else ""
    cut = sum(row["end"] != ENDED for row in rows)
    return (
        f"{len(rows)} of {wanted} answers, {tokens} tokens, {cut} cut at the limit; "
        f"prompts {prefill:.0f} s, answers {decode:.0f} s{speed}"
    )


def run(args: argparse.Namespace) -> int:
    """Hashes the folders, starts the stages that are to run here, asks, and ends them again."""
    lines = read_questions(args.prompts)
    if len(lines) != QUESTIONS:
        raise ValueError(f"there are {len(lines)} questions, not {QUESTIONS}")
    folders = [folder.resolve() for folder in args.ckpt]
    if len(folders) != (1 if args.peer else 3):
        raise ValueError("--ckpt names three folders, or with --peer the one of stage 0")
    if not (folders[0] / STOP_TOKENS).is_file():
        raise ValueError(
            f"{folders[0]} has no {STOP_TOKENS}: answers would not end at the end of a turn"
        )
    until = None if args.minutes is None else time.monotonic() + args.minutes * 60
    end_when_told()
    others = [take_list(args.out, stage) for stage in (1, 2)] if args.peer else []
    record = AnswerRecord(args.out, lines, hash_folders(folders) + others)
    record.open()
    questions = {(name, effort): line for effort in EFFORTS for name, line in lines.items()}
    with tempfile.TemporaryDirectory(prefix="advisor-stages-") as scratch:
        stages: LocalStages | None = None
        peer, key, peers = args.peer, args.link_key, args.link_peers
        try:
            if not peer:
                log = args.out.with_name(args.out.name + ".log")
                stages = LocalStages(args.program, folders, Path(scratch), log)
                stages.start()
                peer, key, peers = stages.peer, stages.keys[0], stages.public(1)
            first = [args.program, "--stage", "0", "--ckpt", str(folders[0]), "--peer", peer]
            first += ["--link-key", str(key), "--link-peers", str(peers)]
            first += ["--tokenizer", str(args.tokenizer or folders[0] / "tokenizer.json")]

            def command(asked: Path, which: Key) -> list[str]:
                return [*first, "--prompts", str(asked), "--efforts", which[1]]

            whole = ask(questions, record, command, until)
        finally:
            if stages:
                stages.stop()
    print(summary(args.out, len(questions)))
    return 0 if whole else 2


def main(argv: list[str] | None = None) -> int:
    """Records answers; `argv` is the command line's when None."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--program", default="ragon-mac-stage", help="the engine's stage program")
    parser.add_argument("--ckpt", type=Path, nargs="+", required=True, help="the stages' folders")
    parser.add_argument("--prompts", type=Path, required=True, help="60 questions, one a line")
    parser.add_argument("--out", type=Path, required=True, help="the file the answers go to")
    parser.add_argument(
        "--tokenizer", type=Path, help="default: tokenizer.json of stage 0's folder"
    )
    parser.add_argument("--minutes", type=float, help="start no further question after this time")
    parser.add_argument("--peer", help="HOST:PORT of a stage 1 that runs already")
    parser.add_argument("--link-key", type=Path, help="with --peer: this Mac's key")
    parser.add_argument("--link-peers", type=Path, help="with --peer: the public key of stage 1")
    args = parser.parse_args(argv)
    if bool(args.peer) != bool(args.link_key) or bool(args.peer) != bool(args.link_peers):
        parser.error("--peer, --link-key and --link-peers go together")
    try:
        return run(args)
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        RuntimeError,
        subprocess.CalledProcessError,
    ) as error:
        print(error)
        return 2


if __name__ == "__main__":
    sys.exit(main())
