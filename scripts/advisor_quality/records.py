#!/usr/bin/env python3
"""The one way into the records of the quality run (RULE.md, section 3). verdict.py and run.py take answers from load().

`wrong` is what makes a set FAIL, `open` what keeps it OPEN. An answer counts only when nothing of its block is either.
"""

import csv
import hashlib
import json
import math
import os
import re
from collections import Counter
from dataclasses import dataclass, field
from itertools import pairwise
from pathlib import Path
from typing import Any, Final

from stage import command, ids_sha256, read, sha256, told

LEDGER: Final = "records/ledger.jsonl"
LOST: Final = "advisor_peer_lost"
RAN: Final = ("done", "time", "cut", "error")
NOT_RUN: Final = ("refused", "load not seen", "no link", "broken")
START_S: Final = 10
SAME: Final = ("ids", "digests", "gaps", "end", "prompt_sha256", "max_new")
Row = dict[str, Any]


class LedgerError(ValueError):
    """A line of the ledger, not its last one, cannot be read."""


@dataclass
class Found:
    """What the records of one set hold."""

    jobs: dict[str, Row]
    answers: dict[str, Row] = field(default_factory=dict)
    wrong: list[str] = field(default_factory=list)
    open: list[str] = field(default_factory=list)
    ends: dict[str, str] = field(default_factory=dict)
    cut: Counter = field(default_factory=Counter)
    peaks: list[dict[str, float]] = field(default_factory=lambda: [{}, {}])
    loads: list[list[float]] = field(default_factory=lambda: [[], []])

    def how(self, name: str) -> str:
        """How a block ended."""
        return self.ends.get(name, "its records were not taken")


def rows(path: Path) -> list[Row]:
    """The lines of a file of JSON lines; none when it is not there."""
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    return [json.loads(line) for line in text.splitlines()]


def broken_seal(kit: Path) -> str | None:
    """The first file that is not as MANIFEST has it; a set is neither asked nor judged with another file."""
    lines = (kit / "MANIFEST").read_text(encoding="utf-8").splitlines()
    named = {name: want for want, name in (line.split(maxsplit=1) for line in lines)}
    there = {
        path.relative_to(kit).as_posix() for path in (kit / "refs").rglob("*") if path.is_file()
    }
    return next((n for n in sorted({*named, *there}) if sha256(kit / n) != named.get(n)), None)


def ledger_parts(kit: Path) -> tuple[bytes, bytes]:
    """The ledger's whole lines, and what a writer that was stopped left after them."""
    path = kit / LEDGER
    data = path.read_bytes() if path.exists() else b""
    whole = data.rfind(b"\n") + 1
    return data[:whole], data[whole:]


def ledger(kit: Path) -> list[Row]:
    """Every start, end and pack reading, in their order; a last line that was cut is not one of them."""
    out = []
    for number, line in enumerate(ledger_parts(kit)[0].splitlines(), 1):
        try:
            row = json.loads(line)
            fields = {
                "start": ("run", "hold", "set", "boxes"),
                "end": ("lists",),
                "pack": ("lists",),
                "pack-attempt": (),
            }
            if not isinstance(row, dict) or not isinstance(row.get("what"), str):
                raise ValueError("missing record type")
            keys = fields.get(row["what"])
            if keys is None or any(
                not isinstance(row.get(k), str) or not row[k]
                for k in ("block", *keys) if k != "lists"
            ):
                raise ValueError("unknown or incomplete record")
            if "lists" in keys:
                lists = row.get("lists")
                if not isinstance(lists, list) or len(lists) != 2 or any(
                    value is not None and not isinstance(value, str) for value in lists
                ):
                    raise ValueError("invalid stage lists")
            out.append(row)
        except ValueError as error:
            raise LedgerError(f"ledger.jsonl: line {number} cannot be read") from error
    completed = {row["block"] for row in out if row["what"] == "pack"}
    return [
        row if row["what"] != "pack-attempt" else row | {"what": "pack", "lists": [None, None]}
        for row in out if row["what"] != "pack-attempt" or row["block"] not in completed
    ]


def mend_ledger(kit: Path) -> str:
    """Moves a cut last line to ledger.torn, so that the next line starts on its own; returns that line."""
    whole, torn = ledger_parts(kit)
    if torn:
        path = kit / LEDGER
        with path.with_name("ledger.torn").open("ab") as aside:
            aside.write(torn + b"\n")
            aside.flush()
            os.fsync(aside.fileno())
        with path.open("r+b") as out:
            out.truncate(len(whole))
    return torn.decode(errors="replace")


def missing(kit: Path, end: Row) -> list[str]:
    """What the boxes wrote and what is not here byte for byte."""
    out = []
    for stage, want in enumerate(end["lists"]):
        folder = kit / "records" / end["block"] / str(stage)
        name = "pack.json" if end["what"] == "pack" else "list.json"
        if want is None or sha256(folder / name) != want:
            out.append(
                f"stage {stage}: {'the box gave no list' if want is None else name + ' is not the one made there'}"
            )
            continue
        if end["what"] == "pack":
            continue
        listed = read(folder / name)["files"]
        for file, facts in listed.items():
            if (here := told(folder / file)) != facts:
                out.append(
                    f"stage {stage}: {file}: {here[1]} of {facts[1]} lines, or not the same ones"
                )
        out += [
            f"stage {stage}: no box wrote {p.name}"
            for p in folder.iterdir()
            if p.name not in {*listed, name}
        ]
    return out


def numbers(values: list[str]) -> list[float] | None:
    """The values of a row of samples; none when one of them is not a number of 0 or more."""
    try:
        out = [float(value) for value in values]
    except ValueError:
        return None
    return out if all(math.isfinite(value) and value >= 0 for value in out) else None


def positive(value: object) -> bool:
    """Whether a time is a number above 0."""
    return type(value) in (int, float) and math.isfinite(value) and value > 0


def answer_faults(row: Row, job: Row, stops: list[int], seconds: float) -> list[str]:
    """What is wrong with one answer by itself."""
    ids, digests, end = row.get("ids"), row.get("digests"), row.get("end")
    out = []
    if not ids or not isinstance(ids, list) or not all(type(i) is int and i >= 0 for i in ids):
        return ["no tokens"]
    if not isinstance(digests, list) or len(digests) != len(ids):
        out.append("not one digest for each token")
    elif any(not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{16}", value) for value in digests):
        out.append("invalid token digest")
    if any(token in stops for token in ids[:-1]):
        out.append("tokens after the first stop")
    stopped = ids[-1] in stops
    if end not in ("stop", "max_new") or stopped != (end == "stop") or len(ids) > job["max_new"]:
        out.append(f"the end {end!r} after {len(ids)} tokens")
    elif end == "max_new" and len(ids) != job["max_new"]:
        out.append(f"cut at {len(ids)} of {job['max_new']} tokens")
    if not positive(row.get("prefill_ms")) or not positive(row.get("decode_ms")):
        out.append("no times")
    elif row["prefill_ms"] + row["decode_ms"] > (seconds + 1) * 1000:
        out.append("more time than passed between question and answer")
    return out


def reference_faults(row: Row, jobs: dict[str, Row], run: Row, stops: list[int]) -> list[str]:
    """What is wrong with one row of the DGX Spark pair by itself. Every row is checked, also one that is a repeat."""
    try:
        name = f"{row['prompt_id']} {row['effort']}"
        if not (job := jobs.get(name)):
            return [f"{name}: not a question of this set"]
        out = answer_faults(row, job, stops, math.inf)
        if row["run"] != run:
            out.append("another program or other options than the recorded answers")
        want = (ids_sha256(job["tokens"]), len(job["tokens"]), job["max_new"])
        if (row["prompt_sha256"], row["n_prompt"], row["max_new"]) != want:
            out.append("the reference answered another prompt or had another limit")
        if len(row["gaps"]) != len(row["ids"]):
            out.append("not one gap for each token")
    except (KeyError, TypeError) as error:
        return [f"a row cannot be read: {type(error).__name__} {error}"]
    return [f"{name}: {fault}" for fault in out]


def pack_faults(line: Row, readings: list[Row], pin: str) -> list[str]:
    """Why a reading of both halves does not show the pack."""
    out = []
    for stage, record in enumerate(readings):
        if record["pin"] != pin or record["bad"] or not record["files"]:
            out.append(f"{line['block']}: stage {stage} is not the pack: {record['bad'][:3]}")
        elif not record["stat"] or record["stat"] != record["stat_after"]:
            out.append(f"{line['block']}: stage {stage}'s files changed while they were read")
    return out


class Reader:
    """Reads the blocks of one set."""

    def __init__(self, kit: Path, which: str) -> None:
        """Loads the kit's facts and the ledger; reads no answer yet."""
        self.kit, self.which = kit, which
        self.facts, self.boxes = read(kit / "kit.json"), read(kit / "boxes.json")
        lines = (kit / f"{which}.jsonl").read_bytes().splitlines()
        self.found = Found({job["id"]: job for job in map(json.loads, lines)})
        self.sealed = {
            name: hashlib.sha256(line).hexdigest()
            for name, line in zip(self.found.jobs, lines, strict=True)
        }
        self.ledger = ledger(kit)
        self.packs: list[tuple[int, list[str]]] = []

    def _ledger(self) -> None:
        starts = [line for line in self.ledger if line["what"] == "start"]
        named = starts + [line for line in self.ledger if line["what"] == "pack"]
        for key, lines in (("block", named), ("run", starts), ("hold", starts)):
            for value, count in Counter(line[key] for line in lines).items():
                if count > 1:
                    self.found.wrong.append(f"the {key} {value} was used {count} times")
        known = {line["block"] for line in named}
        folder = self.kit / "records"
        for path in sorted(folder.iterdir()) if folder.is_dir() else []:
            if path.is_dir() and path.name not in known:
                self.found.wrong.append(f"{path.name}: records that nobody started")

    def _pack_readings(self) -> None:
        readings = [at for at, row in enumerate(self.ledger) if row["what"] == "pack"]
        starts = [at for at, row in enumerate(self.ledger) if row["what"] == "start"]
        for pos, at in enumerate(readings):
            line = self.ledger[at]
            # An unused preflight may be replaced before any block starts. Keep both
            # readings bracketing each block and always require the latest attempt.
            if pos + 1 < len(readings) and not any(
                (readings[pos - 1] if pos else -1) < start < readings[pos + 1] for start in starts
            ):
                continue
            if gone := missing(self.kit, line):
                self.found.open.append(f"{line['block']}: {gone[0]}")
                continue
            read_ = [
                read(self.kit / "records" / line["block"] / str(i) / "pack.json") for i in (0, 1)
            ]
            self.found.wrong += pack_faults(line, read_, self.facts["pack"])
            self.packs.append((at, [record["stat"] for record in read_]))

    def _identity(self, at: int, start: Row, marks: list[Row]) -> list[str]:
        """The program, the pack, the options and the settings of a block."""
        out = []
        if start["boxes"] != sha256(self.kit / "boxes.json"):
            out.append("boxes.json is not the one it ran with")
        for stage, mark in enumerate(marks):
            own = {k: start[k] for k in ("block", "run", "hold", "set")} | {"stage": stage}
            if {k: mark.get(k) for k in own} != own:
                out.append(f"stage {stage}: the list of another run")
            if mark["how"] == "broken":
                continue
            both = mark["before"], mark["after"]
            if any(one["program"] != self.boxes["program"] for one in both):
                out.append(f"stage {stage}: another program")
            if any(one["pin"] != self.facts["pack"] for one in both):
                out.append(f"stage {stage}: another pack")
            first = [stats for i, stats in self.packs if i < at]
            last = [stats for i, stats in self.packs if i > at]
            if not first:
                out.append("no reading of the pack before it")
            elif any(
                one["stat"] != stats[stage] for one in both for stats in (first[-1], *last[:1])
            ):
                out.append(f"stage {stage}: the pack's files are not those that were hashed")
        return out

    def _ending(self, stage: int, mark: Row, lines: list[Row]) -> list[str]:
        """Whether the end fits what the program said."""
        how, out = mark["how"], []
        loads = [line for line in lines if line.get("said", {}).get("state") == "loaded"]
        if how == "broken":
            return out
        if [line["started"] for line in lines if "started" in line] != [
            command(self.facts, self.boxes, stage)
        ]:
            out.append(f"stage {stage}: not the command of the kit")
        if how not in (*RAN, *NOT_RUN):
            out.append(f"stage {stage}: the program ended by itself, exit code {mark['rc']}")
        if len(loads) != (how in (*RAN, "no link")) and how != "died":
            out.append(f"stage {stage}: {how!r} with {len(loads)} loads")
        if (how == "refused") != (mark["rc"] == 75) or (
            how in ("done", "time", "error") and mark["rc"] != 0
        ):
            out.append(f"stage {stage}: {how!r} with exit code {mark['rc']}")
        if any("other" in line for line in lines):
            out.append(f"stage {stage}: a line that is not the program's")
        if len(loads) == 1:
            self.found.loads[stage].append(loads[0]["t"])
        return out

    def _answers(self, name: str, how: str, lines: list[Row]) -> tuple[dict[str, Row], list[str]]:
        """Every answer of a block with its question, checked before any is dropped."""
        out: dict[str, Row] = {}
        bad, asked = [], None
        for line in lines:
            said = line.get("said", {})
            if "ask" in line:
                if asked:
                    bad.append(f"{asked['ask']}: no answer, and the next question was asked")
                asked = line
                if line["job_sha256"] != self.sealed.get(line["ask"]):
                    bad.append(f"{line['ask']}: not the sealed question of this set")
                    asked = None
            elif "id" in said or "error" in said:
                if not asked or said.get("id") != asked["ask"]:
                    bad.append(f"an answer to {said.get('id')!r}, which was not asked")
                elif "error" in said:
                    if said["error"] != LOST:
                        bad.append(f"{said['id']}: {said['error']}: {said.get('why')}")
                elif said["id"] in out:
                    bad.append(f"{said['id']}: asked twice in one block")
                else:
                    faults = answer_faults(
                        said,
                        self.found.jobs[said["id"]],
                        self.facts["stop"],
                        line["t"] - asked["t"],
                    )
                    bad += [f"{said['id']}: {fault}" for fault in faults]
                    out[said["id"]] = said
                asked = None
        if asked and how not in ("cut", "died", "broken"):
            bad.append(f"{asked['ask']}: no answer, and the block ended as {how!r}")
        if asked and how == "cut":
            self.found.cut[asked["ask"]] += 1
        if out and how in ("refused", "load not seen", "no link"):
            bad.append(f"answers in a block that ended as {how!r}")
        return out, [f"{name}: {text}" for text in bad]

    def _memory(self, stage: int, mark: Row, samples: list[Row]) -> str | None:
        """Keeps the block's peaks; says what is not covered. The rows are those of `typeperf`: a head, then numbers.

        A row counts only when all its values are numbers, so a row of blanks or `nan` is a gap like a missing one.
        """
        width, table, times = len(self.facts["counters"]) + 1, [], []
        header = next(csv.reader([samples[0]["row"]]), []) if samples else []
        if len(header) != width:
            return f"stage {stage}: {len(header) - 1} memory values, {width - 1} wanted"
        configured = self.boxes["boxes"][stage]["sampler"][1:4]
        columns = [re.sub(r"^\\\\[^\\]+", "", col).casefold() for col in header[1:]]
        if (not header[0].startswith("(PDH-CSV") or len(configured) != 3
                or columns != [col.casefold() for col in configured]
                or not re.fullmatch(r"\\gpu adapter memory\([^)]+\)\\dedicated usage", columns[0])
                or columns[1:] != [r"\memory\committed bytes", r"\memory\available mbytes"]):
            return f"stage {stage}: unexpected memory counter header"
        for line in samples[1:]:
            row = next(csv.reader([line["row"]]), [])
            if len(row) != width:
                return f"stage {stage}: {len(row) - 1} memory values, {width - 1} wanted"
            if (values := numbers(row[1:])) is not None:
                table.append(values)
                times.append(line["t"])
        if not table or times[0] > START_S or times[-1] < mark["ended_s"]:
            return f"stage {stage}: the memory samples do not reach from the load to the end"
        if any(b - a > 10 * self.facts["sample_s"] for a, b in pairwise(times)):
            return f"stage {stage}: a gap in the memory samples"
        peaks = self.found.peaks[stage]
        for values in table:
            for counter, value in zip(self.facts["counters"], values, strict=True):
                pick = min if counter.startswith("least") else max
                peaks[counter] = pick(peaks.get(counter, value), value)
        return None

    def _block(self, at: int, start: Row, end: Row, last_reading: int) -> None:
        found, name = self.found, start["block"]
        if gone := missing(self.kit, end):
            found.open.append(f"{name} is not taken: {gone[0]}")
            return
        folder = self.kit / "records" / name
        marks = [read(folder / str(i) / "list.json") for i in (0, 1)]
        lines = [rows_kept(folder / str(i) / "lines.jsonl", marks[i]["how"]) for i in (0, 1)]
        bad = self._identity(at, start, marks)
        for stage in (0, 1):
            bad += self._ending(stage, marks[stage], lines[stage])
        hows = [mark["how"] for mark in marks]
        found.ends[name] = f"stage 0 {hows[0]}, stage 1 {hows[1]}"
        answers, faults = self._answers(name, hows[0], lines[0])
        found.wrong += [f"{name}: {text}" for text in bad] + faults
        for key, row in answers.items():
            before = found.answers.get(key) or self.dropped.get(key)
            if before and any(before[k] != row[k] for k in ("ids", "digests", "end")):
                found.wrong.append(f"{name}: {key}: another answer than before")
        ran = hows[0] in RAN and hows[1] in RAN
        for key, row in answers.items():
            (found.answers if ran else self.dropped).setdefault(key, row)
        if not ran:
            return
        for stage in (0, 1):
            if text := self._memory(
                stage, marks[stage], rows(folder / str(stage) / "memory.jsonl")
            ):
                found.open.append(f"{name}: {text}")
        if answers and at > last_reading:
            found.open.append(f"{name}: the pack was not hashed after it")

    def load(self) -> Found:
        """Reads everything; a record that cannot be read is a fault, not a crash."""
        if torn := ledger_parts(self.kit)[1]:
            self.found.open.append(
                f"the last line of ledger.jsonl is cut: {torn[:80]!r}; `run.py mend` sets it aside"
            )
        self._ledger()
        self._pack_readings()
        self.dropped: dict[str, Row] = {}
        last_reading = max((at for at, _ in self.packs), default=-1)
        for at, start in enumerate(self.ledger):
            if start["what"] != "start" or start["set"] != self.which:
                continue
            ends = [
                line
                for line in self.ledger
                if line["what"] == "end" and line["block"] == start["block"]
            ]
            if not ends:
                self.found.wrong.append(f"{start['block']}: started, and no end is known")
                continue
            if any(len({e["lists"][i] for e in ends} - {None}) > 1 for i in (0, 1)):
                self.found.wrong.append(f"{start['block']}: two ends of one run")
                continue
            try:
                self._block(at, start, ends[-1], last_reading)
            except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as error:
                self.found.wrong.append(
                    f"{start['block']}: a record cannot be read: {type(error).__name__} {error}"
                )
        return self.found


def rows_kept(path: Path, how: str) -> list[Row]:
    """The program's lines; the last one of a killed block may be half a line."""
    if how != "broken" or not path.exists():
        return rows(path)
    text = path.read_text(encoding="utf-8")
    return [json.loads(line) for line in text[: text.rfind("\n") + 1].splitlines()]


def load(kit: Path, which: str) -> Found:
    """The answers of a set, what is wrong and what is not there yet."""
    return Reader(kit, which).load()


def not_ready(kit: Path, which: str) -> str | None:
    """Why no block may start: no whole reading of the pack, or a fault that has already failed the set."""
    reader = Reader(kit, which)
    found = reader.load()
    readings = [at for at, line in enumerate(reader.ledger) if line["what"] == "pack"]
    if not readings:
        return "run.py pack before comes first"
    if ledger_parts(kit)[1]:
        return "the last ledger record is incomplete"
    if found.wrong:
        return f"the records have a fault: {found.wrong[0]}"
    if not reader.packs or reader.packs[-1][0] != readings[-1]:
        return "the last reading of the pack did not arrive whole; run.py fetch copies it again"
    return None


def left(kit: Path, which: str) -> list[str]:
    """The questions without an answer that counts, in the set's order; one that was cut is the next block's first."""
    found = load(kit, which)
    return [name for name in found.jobs if name not in found.answers]
