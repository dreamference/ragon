#!/usr/bin/env python3
"""Applies RULE.md to the records: verdict.py gate|night. The last line is PASS, FAIL, NOT CLEAR or OPEN.

Exit code: 0 PASS, 1 FAIL or NOT CLEAR, 2 OPEN (nothing is wrong and something is not measured). Needs `tokenizers`.
"""

import ast
import json
import math
import re
import statistics
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path
from typing import Any, Final

import records
from records import SAME, Found, Row
from stage import read, sha256

HERE: Final = Path(__file__).resolve().parent
EACH: Final = {"low": 60, "high": 60}
PAIRS: Final = 600
MARGIN: Final = 0.03
LEVEL: Final = 0.05
OVERLAP: Final = 10
CODE: Final = {"PASS": 0, "FAIL": 1, "NOT CLEAR": 1, "OPEN": 2}


def key(row: Row) -> str:
    """The job name of a reference row."""
    return f"{row['prompt_id']} {row['effort']}"


def loss_p(wins: int, losses: int) -> float:
    """One-sided exact McNemar test: the chance of this many losses or more when both are equally good."""
    n = wins + losses
    return sum(math.comb(n, k) for k in range(losses, n + 1)) / 2**n


def night_rule(wins: int, losses: int, pairs: int) -> str:
    """The rule of section 2 on a whole night."""
    if pairs != PAIRS:
        return "OPEN"
    if loss_p(wins, losses) <= LEVEL:
        return "FAIL"
    return "PASS" if losses - wins <= MARGIN * pairs else "NOT CLEAR"


def same(a: object, b: object) -> bool:
    """Equal in value and in type, all the way down."""
    if type(a) is not type(b):
        return False
    if isinstance(a, list | tuple):
        return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, dict):
        return a == b and all(same(v, b[k]) for k, v in a.items())
    return a == b


def right(name: str, text: str, end: str, gold: str) -> bool | None:
    """Whether an answer is right; none when it is cut or cannot be read. No model-written code is run."""
    if end != "stop" or "</think>" not in text:
        return None
    text = re.sub(r"<\|[a-z_]+\|>\s*$", "", text.rsplit("</think>", 1)[1])
    said = re.findall(r"ANSWER:\**[ \t]*(.+)", text)
    if not said:
        return None
    last = said[-1].strip()
    if name.startswith("mmlu"):
        letter = re.match(r"[\W_]*([A-J])\b", last)
        return letter[1] == gold if letter else None
    for form in (last, last.strip("*").strip(), last.strip("*` ").strip()):
        try:
            return same(ast.literal_eval(form), ast.literal_eval(gold))
        except (ValueError, SyntaxError, TypeError, MemoryError, RecursionError):
            continue
    return None


def reference(found: Found, first: Path, more: list[Path], stops: list[int]) -> dict[str, Row]:
    """The Spark answers: the recorded file, and later ones that prove themselves by an overlap with it.

    Every row of every file is checked before one is dropped as a repeat. A later file comes from the same program
    with the same options and repeats ten recorded answers bit for bit.
    """
    known: dict[str, Row] = {}
    original = records.rows(first)
    recorded = {key(row) for row in original}
    run = original[0]["run"]
    for path in (first, *more):
        lines = original if path == first else records.rows(path)
        faults = [f for row in lines for f in records.reference_faults(row, found.jobs, run, stops)]
        found.wrong += [f"{path.name}: {fault}" for fault in faults]
        if faults:
            continue
        added = {key(row): row for row in lines}
        if twice := sorted(k for k, n in Counter(map(key, lines)).items() if n > 1):
            found.wrong.append(f"{path.name}: {twice[0]} is there twice")
        common = added.keys() & known.keys()
        overlap = len(added.keys() & recorded)
        if path != first and overlap < OVERLAP:
            found.wrong.append(
                f"{path.name}: repeats {overlap} recorded answers, {OVERLAP} wanted"
            )
        if other := sorted(k for k in common if any(added[k][f] != known[k][f] for f in SAME)):
            found.wrong.append(f"{path.name}: other answers than recorded: {other[:3]}")
        if path != first:
            print(f"added reference {path.name} sha256 {sha256(path)}: {len(added)} answers")
        known = added | known
    return {name: known[name] for name in found.jobs if name in known}


def effort(names: Any) -> dict[str, int]:
    """How many of each effort."""
    return dict(Counter(name.split()[1] for name in names))


def gate(found: Found, facts: Row) -> str:
    """Section 1: 60 and 60, then the engine's own comparison."""
    recorded = {key(row): row for row in records.rows(HERE / "refs/gate.jsonl")}
    for what, names in (("questions", found.jobs), ("reference", recorded)):
        if effort(names) != EACH:
            found.wrong.append(f"the {what} have {effort(names)} answers, not {EACH}")
    if effort(found.answers) != EACH:
        print(f"answers so far: {effort(found.answers)}, {EACH} wanted")
        return "OPEN"
    equal = sum(
        found.answers[n]["ids"] == row["ids"] for n, row in recorded.items() if n in found.answers
    )
    print(f"equal to the 16-bit Spark pair in every token: {equal} of 120 (printed, not judged)")
    with tempfile.TemporaryDirectory() as folder:
        engine = Path(folder) / "answers.jsonl"
        given = (
            {"prompt_id": n.split()[0], "effort": n.split()[1], "ids": a["ids"]}
            for n, a in found.answers.items()
        )
        engine.write_text("".join(json.dumps(row) + "\n" for row in given), encoding="utf-8")
        done = subprocess.run(
            [sys.executable, HERE / "compare.py", "--cross-provider", "--refs", HERE / "refs/rented.jsonl.gz",
             "--prompts", HERE / "refs/prompts.jsonl", "--tokenizer", HERE / "tokenizer.json", "--engine", engine],
            capture_output=True, text=True, check=False,
        )  # fmt: skip
    clauses = re.findall(r"^(f1|f3x|f4x): .*: (pass|FAIL)$", done.stdout, re.MULTILINE)
    print("\n".join(line for line in done.stdout.splitlines() if re.match(r"f[134]x?:", line)))
    if [name for name, _ in clauses] != ["f1", "f3x", "f4x"] or done.returncode not in (0, 1):
        print(f"the comparison did not run: {done.stderr.strip()[-300:]}")
        return "OPEN"
    passed = all(said == "pass" for _, said in clauses)
    if passed != (done.returncode == 0):
        found.wrong.append("the comparison's exit code and its lines disagree")
    return "PASS" if passed else "FAIL"


def night(found: Found, facts: Row) -> str:
    """Section 2: nothing about right or wrong is printed before the last pair."""
    more = sorted((HERE / "refs/more").glob("*.jsonl"))
    spark = reference(found, HERE / "refs/night.jsonl", more, facts["stop"])
    pairs = [n for n in found.jobs if n in spark and n in found.answers]
    print(
        f"pairs: {len(pairs)} of {PAIRS}; Spark reference {len(spark)}, Windows pair {len(found.answers)}"
    )
    if len(found.jobs) != PAIRS:
        found.wrong.append(f"the set has {len(found.jobs)} questions, not {PAIRS}")
    if len(pairs) != PAIRS or found.wrong or found.open:
        return "OPEN"
    from tokenizers import Tokenizer

    tokenizer, gold = (
        Tokenizer.from_file(str(HERE / "tokenizer.json")),
        read(HERE / "refs/gold.json"),
    )
    marks = []
    for name in pairs:
        item = name.split()[0]
        both = [
            (tokenizer.decode(r["ids"], skip_special_tokens=False), r["end"])
            for r in (spark[name], found.answers[name])
        ]
        marks.append([right(item, text, end, gold[item]) for text, end in both])
    wins, losses = (sum(bool(m[a]) and not m[b] for m in marks) for a, b in ((1, 0), (0, 1)))
    for side, who in enumerate(("DGX Spark, 16-bit", "Windows pair, packed")):
        good, unread = sum(bool(m[side]) for m in marks), sum(m[side] is None for m in marks)
        print(f"{who}: {good} right ({100 * good / PAIRS:.1f} %), {unread} cut or not readable")
    print(f"packed wins {wins}, losses {losses}; one-sided exact McNemar p = {loss_p(wins, losses):.4f}; "
          f"net loss {100 * (losses - wins) / PAIRS:.1f} % (margin {100 * MARGIN:.0f} %)")  # fmt: skip
    return night_rule(wins, losses, len(pairs))


def report(found: Found, facts: Row) -> None:
    """Speed, loads, memory and the time that is left. Reported, not judged."""
    for name, how in found.ends.items():
        print(f"  {name}: {how}")
    for name, count in found.cut.items():
        if count > 1 and name not in found.answers:
            found.open.append(f"{name} was cut {count} times: it does not fit in a hold")
    given = found.answers
    if not given:
        return
    prompt = (
        sum(len(found.jobs[n]["tokens"]) for n in given)
        / sum(a["prefill_ms"] for a in given.values())
        * 1000
    )
    decode = (
        sum(len(a["ids"]) for a in given.values())
        / sum(a["decode_ms"] for a in given.values())
        * 1000
    )
    middle = statistics.median(len(a["ids"]) * 1000 / a["decode_ms"] for a in given.values())
    print(
        f"speed: {decode:.2f} tokens/s decode (median answer {middle:.2f}), {prompt:.0f} prompt tokens/s"
    )
    for stage in (0, 1):
        loads = found.loads[stage]
        print(
            f"stage {stage}: load {statistics.median(loads):.0f} s (median of {len(loads)}); "
            f"memory {found.peaks[stage]}"
        )
    todo = [n for n in found.jobs if n not in given]
    if todo:
        mean = sum(len(a["ids"]) for a in given.values()) / len(given)
        seconds = (
            sum(len(found.jobs[n]["tokens"]) for n in todo) / prompt + mean * len(todo) / decode
        )
        room = (
            facts["hold_s"]
            - max(statistics.median(x) for x in found.loads)
            - facts["last_question_s"]
            - 200
        )
        print(
            f"left: {len(todo)} questions, about {seconds / 3600:.1f} h of answers in {math.ceil(seconds / room)} holds"
        )


def judge(which: str) -> str:
    """Prints everything about one set and returns its verdict."""
    try:
        facts, found = read(HERE / "kit.json"), records.load(HERE, which)
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as error:
        print(f"WRONG {error}")
        return "FAIL"
    try:
        report(found, facts)
        verdict = (gate if which == "gate" else night)(found, facts)
    except Exception as error:  # noqa: BLE001 - a verdict is never a crash
        found.wrong.append(f"the scorer stopped: {type(error).__name__} {error}")
        verdict = "FAIL"
    for text in found.wrong:
        print(f"WRONG {text}")
    for text in found.open:
        print(f"open  {text}")
    if found.wrong:
        return "FAIL"
    return "OPEN" if found.open and verdict in ("PASS", "NOT CLEAR") else verdict


def main(argv: list[str]) -> int:
    """Prints the verdict of one set. A night passes only when the gate passes now, with the same boxes.json."""
    if argv not in (["gate"], ["night"]):
        print(__doc__)
        return 2
    if name := records.broken_seal(HERE):
        print(f"WRONG {name} is not the kit's file; nothing was judged\nFAIL")
        return CODE["FAIL"]
    verdict = judge(argv[0])
    if argv[0] == "night" and verdict == "PASS":
        print("the gate, judged again:")
        if (verdict := judge("gate")) != "PASS":
            print(f"the gate does not pass with this program: {verdict}")
    print(verdict)
    return CODE[verdict]


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
