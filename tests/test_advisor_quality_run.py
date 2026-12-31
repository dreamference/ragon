"""The quality run of the packed advisor pair, whole: two stand-in boxes behind a stand-in ssh, every rule red once."""

import hashlib
import importlib.util
import json
import math
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

SOURCE = Path(__file__).resolve().parent.parent / "scripts" / "advisor_quality"


def load(*names: str) -> list[ModuleType]:
    """Load the kit's modules by file location.

    They import one another by plain names (run, stage), and another suite has a run.py too: those names and the kit's
    folder are there only while they load.
    """
    plain = [path.stem for path in SOURCE.glob("*.py")]
    folders, others = sys.path[:], {name: sys.modules.pop(name, None) for name in plain}
    sys.path.insert(0, str(SOURCE))
    try:
        for name in names:
            spec = importlib.util.spec_from_file_location(
                f"advisor_quality_{name}", SOURCE / f"{name}.py"
            )
            assert spec is not None and spec.loader is not None
            sys.modules[name] = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(sys.modules[name])
        return [sys.modules[name] for name in names]
    finally:
        sys.path[:] = folders
        for name, other in others.items():
            sys.modules.pop(name, None)
            if other is not None:
                sys.modules[name] = other


records, run, verdict = load("records", "run", "verdict")

pytestmark = pytest.mark.skipif(
    os.name == "nt", reason="the driver and its stand-in ssh run on Linux"
)

SSH = """#!{python}
import os, sys
words = sys.argv[1:]
while words[0] == "-o":
    words = words[2:]
os.execv(words[1], words[1:])
"""
SCP = """#!{python}
import shutil, sys
from pathlib import Path
words = [w for w in sys.argv[1:] if w not in ("-q", "-r", "-o", "BatchMode=yes")]
local = [w.split(":", 1)[1] if ":" in w else w for w in words]
for one in map(Path, local[:-1]):
    if not one.exists():
        sys.exit(1)
    target = Path(local[-1]) / one.name
    shutil.copytree(one, target) if one.is_dir() else shutil.copy(one, target)
"""
# The lines are those of src/advisor/packed_chain.hpp and tools/ragon_advisor_packed.cu of the engine.
ENGINE = """#!{python}
import hashlib, json, os, sys, time
from pathlib import Path
here = Path(__file__).resolve().parent
act = json.loads((here / "act.json").read_text())
args = dict(zip(sys.argv[1::2], sys.argv[2::2]))
assert os.environ["RAGON_ADVISOR_WINDOWS_PAIR"] == "1"
def say(**line):
    print(json.dumps(line), flush=True)
if act.get("refuse"):
    sys.exit(75)
if act.get("wait_for_memory_sample"):
    memory = Path("memory.jsonl")
    end = time.monotonic() + 60
    while not memory.exists() or len(memory.read_text().splitlines()) < 2:
        assert time.monotonic() < end, "the memory reader recorded no sample"
        time.sleep(0.05)
say(state="loading")
if act.get("never_loads"):
    time.sleep(60)
if act.get("dies_loading"):
    sys.exit(1)
say(state="loaded")
if args["--mode"] == "serve":
    say(state="listening", port=1)
    while sys.stdin.read(1):
        pass
    sys.exit(0)
if act.get("no_link"):
    say(state="down", why="refused")
    sys.stdin.read()
    sys.exit(0)
say(state="down", why="")
say(state="up")
answers = json.loads((here / "answers.json").read_text())
for count, line in enumerate(sys.stdin):
    job = json.loads(line)
    if act.get("dies_at") == count:
        sys.exit(1)
    if act.get("lost_at") == count:
        say(id=job["id"], error="advisor_peer_lost", why="gone")
        continue
    if act.get("fails_at") == count:
        say(id=job["id"], error="oom", why="a reserve")
        continue
    if act.get("hangs_at") == count:
        time.sleep(60)
    ids = answers[job["id"]]
    digests = [hashlib.sha256(json.dumps(ids[: i + 1]).encode()).hexdigest()[:16] for i in range(len(ids))]
    end = "stop" if ids[-1] == 0 else "max_new"
    say(id=job["id"], ids=ids, digests=digests, end=end, prefill_ms=0.01, decode_ms=0.02)
"""
SAMPLER = """#!{python}
import time
import csv, sys
csv.writer(sys.stdout).writerow(["(PDH-CSV 4.0)", *sys.argv[1:4]])
sys.stdout.flush()
while True:
    print('"12/25/2026 21:00:00.000","85683.0","97000.0","11000.0"', flush=True)
    time.sleep(0.05)
"""
# Stands for the engine's compare.py: an answer that holds "x" leaves every reference.
COMPARE = """
import json, sys
rows = [json.loads(line) for line in open(sys.argv[sys.argv.index("--engine") + 1])]
gone, cut = sum(120 in r["ids"] for r in rows), 120 - len(rows)
ok = lambda b: "pass" if b else "FAIL"
print(f"f1: {cut} TRUNCATED or missing: {ok(not cut)}")
print(f"f3x: Fex = {gone} <= 79.5: {ok(gone <= 79)}")
print(f"f4x: n = 100 items, 48 <= 61.6: {ok(True)}")
sys.exit(0 if not cut and gone <= 79 else 1)
"""
TOKENIZERS = """
class Tokenizer:
    @classmethod
    def from_file(cls, path):
        return cls()
    def decode(self, ids, skip_special_tokens):
        return "".join(chr(i) for i in ids if i)
"""
GATE = [f"q-{n:02} {effort}" for n in range(60) for effort in ("low", "high")]
NIGHT = [f"mmlu-{n:03} high" for n in range(600)]


def dump(path: Path, lines: list[dict]) -> None:
    path.write_text("".join(json.dumps(line) + "\n" for line in lines))


def text(said: str) -> list[int]:
    """An answer whose tokens are its letters and the stop token 0."""
    return [*map(ord, f"think</think>ANSWER: {said}"), 0]


def job(name: str) -> dict[str, Any]:
    return {"id": name, "max_new": 2048, "tokens": [1, *map(ord, name)]}


def spark(name: str, ids: list[int]) -> dict[str, Any]:
    """A row of the recorded reference."""
    item, effort = name.split()
    return {
        "prompt_id": item, "effort": effort, "run": {"build": "b"}, "max_new": 2048, "ids": ids, "end": "stop",
        "prompt_sha256": records.ids_sha256(job(name)["tokens"]),
        "gaps": [1.0] * len(ids), "digests": ["0" * 16] * len(ids),
        "n_prompt": len(job(name)["tokens"]), "prefill_ms": 1.0, "decode_ms": 2.0,
    }  # fmt: skip


class Kit:
    """A sealed kit with two boxes in one folder."""

    def __init__(self, root: Path) -> None:
        self.root, self.home = root, root / "kit"

    def make(self) -> "Kit":
        (self.home / "refs").mkdir(parents=True)
        for path in SOURCE.glob("*.py"):
            shutil.copy(path, self.home)
        (self.home / "compare.py").write_text(COMPARE)
        (self.home / "tokenizers.py").write_text(TOKENIZERS)
        (self.home / "tokenizer.json").write_text("{}")
        for name, lines in (("gate", GATE), ("night", NIGHT)):
            dump(self.home / f"{name}.jsonl", [job(n) for n in lines])
            dump(self.home / f"refs/{name}.jsonl", [spark(n, text("B")) for n in lines])
        for name in ("rented.jsonl.gz", "prompts.jsonl"):
            (self.home / "refs" / name).write_text("")
        (self.home / "refs/gold.json").write_text(json.dumps({n.split()[0]: "B" for n in NIGHT}))
        (self.root / "bin").mkdir()
        for name, body in (("ssh", SSH), ("scp", SCP), ("sampler", SAMPLER)):
            self.script(self.root / "bin" / name, body)
        boxes = [self.box(stage) for stage in (0, 1)]
        manifest = (self.root / "box0/pack/manifest.json").read_bytes()
        facts = {
            "label": "quality", "pack": hashlib.sha256(manifest).hexdigest(), "stop": [0], "window": ["00:00", "00:00"],
            "hold_s": 300, "load_s": 20, "last_question_s": 1, "sample_s": 0.1, "pause_s": 0,
            "counters": ["most adapter MiB", "most commit MiB", "least available MiB"],
        }  # fmt: skip
        self.facts(**facts)
        program = hashlib.sha256((self.root / "box0/engine").read_bytes()).hexdigest()
        self.write("boxes.json", {"program": program, "address": "stage-1:7", "boxes": boxes})
        self.answers({n: text("B") for n in GATE + NIGHT})
        return self

    @staticmethod
    def script(path: Path, body: str) -> None:
        path.write_text(body.replace("{python}", sys.executable, 1))
        path.chmod(0o755)

    def box(self, stage: int) -> dict[str, Any]:
        """A box: its folder, the same program, and its half of a pack with one manifest."""
        box = self.root / f"box{stage}"
        (box / "pack").mkdir(parents=True)
        self.script(box / "engine", ENGINE)
        (box / "act.json").write_text("{}")
        files = {"config.json": None, "stage-0.bin": 0, "stage-1.bin": 1}
        entries = [
            {
                "name": n,
                "half": half,
                "size": len(n),
                "sha256": hashlib.sha256(n.encode()).hexdigest(),
            }
            for n, half in files.items()
        ]
        for name, half in files.items():
            if half in (stage, None):
                (box / "pack" / name).write_text(name)
        (box / "pack/manifest.json").write_text(json.dumps({"files": entries}))
        for name in ("key", "peers"):
            (box / name).write_text("")
        return {
            "ssh": f"host{stage}", "python": sys.executable, "folder": str(box), "engine": str(box / "engine"),
            "pack": str(box / "pack"), "key": str(box / "key"), "peers": str(box / "peers"), "path": [],
            "lock": str(box / "lane"),
            "sampler": [str(self.root / "bin/sampler"), r"\GPU Adapter Memory(test)\Dedicated Usage",
                        r"\Memory\Committed Bytes", r"\Memory\Available MBytes"],
        }  # fmt: skip

    def write(self, name: str, what: Any) -> None:
        (self.home / name).write_text(json.dumps(what))

    def facts(self, **more: Any) -> None:
        """Changes kit.json and seals the kit again."""
        own = self.home / "kit.json"
        old = json.loads((own if own.exists() else SOURCE / "kit.json").read_text())
        self.write("kit.json", old | more)
        self.reseal()

    def reseal(self) -> None:
        """Writes MANIFEST for the files as they are."""
        files = (
            p for p in sorted(self.home.rglob("*")) if p.is_file() and "records" not in p.parts
        )
        sealed = [p for p in files if p.name not in ("MANIFEST", "boxes.json")]
        lines = (
            f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(self.home)}\n"
            for p in sealed
        )
        (self.home / "MANIFEST").write_text("".join(lines))

    def act(self, stage: int, **what: Any) -> None:
        (self.root / f"box{stage}/act.json").write_text(json.dumps(what))

    def answers(self, ids: dict[str, list[int]]) -> None:
        path = self.root / "box0/answers.json"
        old = json.loads(path.read_text()) if path.exists() else {}
        path.write_text(json.dumps(old | ids))

    def __call__(self, *words: str) -> tuple[int, str]:
        """One call of run.py or verdict.py."""
        script = "verdict.py" if words[0] == "verdict" else "run.py"
        argv = [
            sys.executable,
            self.home / script,
            *(words[1:] if words[0] == "verdict" else words),
        ]
        env = {**os.environ, "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}"}
        done = subprocess.run(argv, capture_output=True, text=True, env=env, check=False)
        return done.returncode, done.stdout + done.stderr

    def good(self, *words: str) -> str:
        code, said = self(*words)
        assert code == 0, said
        return said

    def started(self) -> "Kit":
        self.good("ship")
        self.good("pack", "before")
        return self

    # Changes of the records. `at_box`: the box itself wrote it so; else it was lost or changed on the way.
    def ledger(self, change: Callable[[list[dict]], list[dict]]) -> None:
        path = self.home / "records/ledger.jsonl"
        dump(path, change(records.ledger(self.home)))

    def seal(self, block: str, stage: int, name: str = "list.json") -> None:
        digest = hashlib.sha256(
            (self.home / "records" / block / str(stage) / name).read_bytes()
        ).hexdigest()

        def change(lines: list[dict]) -> list[dict]:
            for line in lines:
                if line["block"] == block and "lists" in line:
                    line["lists"][stage] = digest
            return lines

        self.ledger(change)

    def edit(
        self, block: str, stage: int, file: str, change: Callable[[list], list], at_box: bool = True
    ) -> None:
        folder = self.home / "records" / block / str(stage)
        dump(folder / file, change(records.rows(folder / file)))
        if at_box:
            mark = json.loads((folder / "list.json").read_text())
            mark["files"][file] = records.told(folder / file)
            (folder / "list.json").write_text(json.dumps(mark) + "\n")
            self.seal(block, stage)

    def mark(self, block: str, stage: int, /, **more: Any) -> None:
        path = self.home / "records" / block / str(stage) / "list.json"
        path.write_text(json.dumps(json.loads(path.read_text()) | more) + "\n")
        self.seal(block, stage)


@pytest.fixture
def kit(tmp_path: Path) -> Kit:
    return Kit(tmp_path).make().started()


@pytest.fixture(scope="module")
def whole(tmp_path_factory: pytest.TempPathFactory) -> Kit:
    """Both sets asked and the pack hashed again."""
    kit = Kit(tmp_path_factory.mktemp("whole")).make().started()
    for words in (("block", "gate-1", "gate"), ("block", "night-1", "night"), ("pack", "after")):
        kit.good(*words)
    return kit


@pytest.fixture
def copy(whole: Kit, tmp_path: Path) -> Kit:
    """A copy of the whole run's kit, for one change of its records."""
    shutil.copytree(whole.home, tmp_path / "kit")
    return Kit(tmp_path)


def last(said: str) -> str:
    return said.splitlines()[-1]


def test_a_whole_run_passes_both_sets(whole: Kit) -> None:
    code, said = whole("verdict", "gate")
    assert (code, last(said)) == (0, "PASS"), said
    assert "equal to the 16-bit Spark pair in every token: 120 of 120" in said
    assert "'least available MiB': 11000.0" in said
    code, said = whole("verdict", "night")
    assert (code, last(said)) == (0, "PASS"), said
    assert "pairs: 600 of 600" in said
    assert "packed wins 0, losses 0" in said
    assert not list(whole.root.glob("box*/lane")), "a lock was left"


def test_a_hold_and_its_pause_keep_the_lanes_rule() -> None:
    kit = json.loads((SOURCE / "kit.json").read_text())
    assert kit["hold_s"] <= 3600
    assert kit["pause_s"] >= 120


def test_nothing_about_right_or_wrong_is_said_before_the_last_pair(copy: Kit) -> None:
    refs = copy.home / "refs/night.jsonl"
    dump(refs, records.rows(refs)[:385])
    copy.reseal()
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (2, "OPEN"), said
    assert "pairs: 385 of 600; Spark reference 385, Windows pair 600" in said
    assert "right" not in said and "wins" not in said


@pytest.mark.parametrize(
    ("wins", "losses", "said"),
    [(0, 0, "PASS"), (15, 24, "PASS"), (0, 4, "PASS"), (0, 5, "FAIL"), (150, 168, "PASS"), (150, 169, "NOT CLEAR"),
     (200, 240, "FAIL")],
)  # fmt: skip
def test_the_rule_of_the_night(wins: int, losses: int, said: str) -> None:
    assert verdict.night_rule(wins, losses, 600) == said
    assert verdict.night_rule(wins, losses, 599) == "OPEN"


def test_losses_are_counted_against_the_packed_pair(kit: Kit) -> None:
    kit.answers({n: text("C") for n in NIGHT[:30]})
    kit.good("block", "night-1", "night")
    kit.good("pack", "after")
    code, said = kit("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "packed wins 0, losses 30" in said


def test_answers_that_leave_the_references_fail_the_gate(kit: Kit) -> None:
    kit.answers({n: text("x") for n in GATE[:80]})
    kit.good("block", "gate-1", "gate")
    kit.good("pack", "after")
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "every token: 40 of 120" in said


@pytest.mark.parametrize("where", ["questions", "reference"])
def test_120_answers_that_are_not_60_and_60_are_refused(copy: Kit, where: str) -> None:
    """A count of 120 alone would take 59 and 61."""
    path = copy.home / ("gate.jsonl" if where == "questions" else "refs/gate.jsonl")
    lines = records.rows(path)
    if where == "questions":
        lines[0] = job("q-xx high")
    else:
        lines[0] |= {"prompt_id": "q-xx", "effort": "high"}
    dump(path, lines)
    copy.reseal()
    assert len(lines) == 120
    code, said = copy("verdict", "gate")
    assert (code, last(said)) == (1, "FAIL"), said
    assert f"the {where} have {{'high': 61, 'low': 59}} answers" in said


# Each case: what is changed in a whole run's records, and what the verdict has to say.
def _drop_last(lines: list) -> list:
    return lines[:-1]


def _said(name: str, **more: Any) -> Callable[[list], list]:
    def change(lines: list[dict]) -> list[dict]:
        for line in lines:
            if line.get("said", {}).get("id") == name:
                line["said"] |= more
        return lines

    return change


def _other_prompt(lines: list[dict]) -> list[dict]:
    for line in lines:
        if line.get("ask") == GATE[3]:
            line["job_sha256"] = "0" * 64
    return lines


def _asked_twice(lines: list[dict]) -> list[dict]:
    at = next(i for i, line in enumerate(lines) if line.get("ask") == GATE[-1])
    return [*lines[: at + 2], *lines[at : at + 2], *lines[at + 2 :]]


CASES: dict[str, tuple[Callable[[Kit], None], str, str]] = {
    "cut transfer": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _drop_last, at_box=False),
        "OPEN",
        "is not taken",
    ),
    "cut list": (
        lambda k: (k.home / "records/gate-1/0/list.json").write_text("{}"),
        "OPEN",
        "not the one made there",
    ),
    "lost file": (lambda k: (k.home / "records/gate-1/1/memory.jsonl").unlink(), "OPEN", "0 of"),
    "added file": (
        lambda k: (k.home / "records/gate-1/0/more.jsonl").write_text(""),
        "OPEN",
        "no box wrote",
    ),
    "records nobody started": (
        lambda k: (k.home / "records/gate-9").mkdir(),
        "FAIL",
        "nobody started",
    ),
    "block without an end": (
        lambda k: k.ledger(
            lambda a: [x for x in a if (x["what"], x["block"]) != ("end", "gate-1")]
        ),
        "FAIL",
        "no end is known",
    ),
    "no reading after": (
        lambda k: (k.ledger(lambda a: a[:-1]), shutil.rmtree(k.home / "records/pack-after")),
        "OPEN",
        "not hashed after",
    ),
    "no reading before": (
        lambda k: (k.ledger(lambda a: a[1:]), shutil.rmtree(k.home / "records/pack-before")),
        "FAIL",
        "no reading of the pack",
    ),
    "another pack": (lambda k: _identity(k, "pin"), "FAIL", "another pack"),
    "another program": (lambda k: _identity(k, "program"), "FAIL", "another program"),
    "files changed since": (lambda k: _identity(k, "stat"), "FAIL", "not those that were hashed"),
    "a bad file in the pack": (
        lambda k: _reading(k, bad=["stage-0.bin"]),
        "FAIL",
        "is not the pack",
    ),
    "a pack that changed": (
        lambda k: _reading(k, stat_after="1"),
        "FAIL",
        "changed while they were read",
    ),
    "other settings": (
        lambda k: k.write("boxes.json", json.loads((k.home / "boxes.json").read_text()) | {"n": 1}),
        "FAIL",
        "boxes.json is not the one",
    ),
    "another command": (
        lambda k: k.edit(
            "gate-1",
            0,
            "lines.jsonl",
            lambda a: [{**a[0], "started": a[0]["started"][:-2]}, *a[1:]],
        ),
        "FAIL",
        "not the command",
    ),
    "the list of another run": (
        lambda k: k.mark("gate-1", 1, run="0"),
        "FAIL",
        "the list of another run",
    ),
    "exit code": (lambda k: k.mark("gate-1", 0, rc=3), "FAIL", "with exit code 3"),
    "ended by itself": (lambda k: k.mark("gate-1", 1, how="died", rc=1), "FAIL", "ended by itself"),
    "load not seen but answers": (
        lambda k: k.mark("gate-1", 0, how="load not seen"),
        "FAIL",
        "answers in a block",
    ),
    "two loads": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", lambda a: [*a, a[2]]),
        "FAIL",
        "with 2 loads",
    ),
    "a line of something else": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", lambda a: [*a, {"t": 9, "other": "?"}]),
        "FAIL",
        "not the program's",
    ),
    "a prompt of another text": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _other_prompt),
        "FAIL",
        "not the sealed question",
    ),
    "an answer nobody asked": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], id="q-zz low")),
        "FAIL",
        "which was not asked",
    ),
    "a question without an answer": (
        lambda k: k.edit(
            "gate-1",
            0,
            "lines.jsonl",
            lambda a: [x for x in a if x.get("said", {}).get("id") != GATE[0]],
        ),
        "FAIL",
        "the next question was asked",
    ),
    "the last question without an answer": (
        lambda k: k.edit(
            "gate-1",
            0,
            "lines.jsonl",
            lambda a: [x for x in a if x.get("said", {}).get("id") != GATE[-1]],
        ),
        "FAIL",
        "the block ended as 'done'",
    ),
    "digest count": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], digests=["1" * 16])),
        "FAIL",
        "one digest",
    ),
    "no tokens": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], ids=[], digests=[])),
        "FAIL",
        "no tokens",
    ),
    "a stop that is none": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], ids=[5], digests=["1" * 16])),
        "FAIL",
        "the end 'stop' after 1",
    ),
    "a limit that is none": (
        lambda k: k.edit(
            "gate-1", 0, "lines.jsonl", _said(GATE[0], ids=[5], digests=["1" * 16], end="max_new")
        ),
        "FAIL",
        "cut at 1 of 2048",
    ),
    "no time": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], decode_ms=0)),
        "FAIL",
        "no times",
    ),
    "too much time": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _said(GATE[0], decode_ms=9e6)),
        "FAIL",
        "more time than",
    ),
    "no memory samples": (
        lambda k: k.edit("gate-1", 1, "memory.jsonl", lambda a: a[:1]),
        "OPEN",
        "do not reach",
    ),
    "memory samples end early": (lambda k: k.mark("gate-1", 0, ended_s=99), "OPEN", "do not reach"),
    "a gap in the samples": (
        lambda k: k.edit(
            "gate-1", 0, "memory.jsonl", lambda a: [*a, {**a[-1], "t": a[-1]["t"] + 5}]
        ),
        "OPEN",
        "a gap",
    ),
    "another counter": (
        lambda k: k.edit(
            "gate-1", 0, "memory.jsonl", lambda a: [{**x, "row": x["row"] + ',"1"'} for x in a]
        ),
        "OPEN",
        "4 memory values",
    ),
    "a block name used twice": (
        lambda k: _twice(k, "block"),
        "FAIL",
        "the block gate-1 was used 2 times",
    ),
    "a cut reading of the pack": (
        lambda k: (k.home / "records/pack-after/0/pack.json").write_text("{}"),
        "OPEN",
        "pack-after: stage 0: pack.json is not",
    ),
    "a question asked twice in a block": (
        lambda k: k.edit("gate-1", 0, "lines.jsonl", _asked_twice),
        "FAIL",
        "asked twice in one block",
    ),
    "a run used twice": (lambda k: _twice(k, "run"), "FAIL", "was used 2 times"),
    "a hold used twice": (lambda k: _twice(k, "hold"), "FAIL", "was used 2 times"),
    "two ends": (
        lambda k: k.ledger(
            lambda a: [
                *a,
                *(
                    {**x, "lists": ["1", "2"]}
                    for x in a
                    if x["block"] == "gate-1" and x["what"] == "end"
                ),
            ]
        ),
        "FAIL",
        "two ends",
    ),
    "a record that is not JSON": (lambda k: _not_json(k), "FAIL", "cannot be read"),
}


def _identity(kit: Kit, field: str) -> None:
    path = kit.home / "records/gate-1/1/list.json"
    kit.mark("gate-1", 1, after=json.loads(path.read_text())["after"] | {field: "1"})


def _reading(kit: Kit, **more: Any) -> None:
    path = kit.home / "records/pack-after/0/pack.json"
    path.write_text(json.dumps(json.loads(path.read_text()) | more) + "\n")
    kit.seal("pack-after", 0, "pack.json")


def _twice(kit: Kit, field: str) -> None:
    def change(lines: list[dict]) -> list[dict]:
        first = next(x for x in lines if x["what"] == "start" and x["set"] == "gate")
        other = next(x for x in lines if x["what"] == "start" and x["set"] == "night")
        return [*lines, {**other, "set": "none", field: first[field]}]

    kit.ledger(change)


def _not_json(kit: Kit) -> None:
    folder = kit.home / "records/gate-1/0"
    (folder / "lines.jsonl").write_text("{")
    mark = json.loads((folder / "list.json").read_text())
    mark["files"]["lines.jsonl"] = records.told(folder / "lines.jsonl")
    (folder / "list.json").write_text(json.dumps(mark))
    kit.seal("gate-1", 0)


@pytest.mark.parametrize("name", CASES)
def test_a_fault_in_the_records_is_never_a_pass(copy: Kit, name: str) -> None:
    change, wanted, words = CASES[name]
    change(copy)
    code, said = copy("verdict", "gate")
    assert (code, last(said)) == ({"OPEN": 2, "FAIL": 1}[wanted], wanted), said
    assert words in said


def test_a_cut_copy_is_repaired_by_copying_again(kit: Kit) -> None:
    kit.good("block", "gate-1", "gate")
    kit.good("pack", "after")
    kit.edit("gate-1", 0, "lines.jsonl", _drop_last, at_box=False)
    assert last(kit("verdict", "gate")[1]) == "OPEN"
    kit.good("fetch", "gate-1")
    assert last(kit("verdict", "gate")[1]) == "PASS"


def test_a_block_that_loses_the_link_goes_on_in_the_next(kit: Kit) -> None:
    kit.act(0, lost_at=50)
    kit.good("block", "gate-1", "gate")
    kit.act(0)
    kit.good("block", "gate-2", "gate")
    kit.good("pack", "after")
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (0, "PASS"), said
    assert "gate-1: stage 0 error, stage 1 done" in said


@pytest.mark.parametrize(("act", "stage", "how"), [
    ({"refuse": True}, 0, "stage 0 refused, stage 1 done"),
    ({"refuse": True}, 1, "stage 0 no link, stage 1 refused"),
    ({"never_loads": True}, 0, "stage 0 load not seen, stage 1 done"),
])  # fmt: skip
def test_a_pair_that_did_not_start_is_no_run_and_is_asked_again(
    kit: Kit, act: dict, stage: int, how: str
) -> None:
    kit.facts(load_s=2)
    kit.good("ship")
    kit.act(stage, **act)
    if stage:
        kit.act(0, no_link=True)
    assert how in kit.good("block", "gate-1", "gate")
    for one in (0, 1):
        kit.act(one)
    kit.good("block", "gate-2", "gate")
    kit.good("pack", "after")
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (0, "PASS"), said
    assert how in said


@pytest.mark.parametrize(("act", "words"), [
    ({"dies_loading": True}, "the program ended by itself"),
    ({"dies_at": 7}, "the program ended by itself"),
    ({"fails_at": 7}, "oom: a reserve"),
])  # fmt: skip
def test_a_fault_of_the_program_fails_the_set(kit: Kit, act: dict, words: str) -> None:
    kit.act(0, **act)
    assert kit("block", "gate-1", "gate")[0] == 1
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (1, "FAIL"), said
    assert words in said


def test_a_question_that_was_cut_is_asked_next_and_is_named_the_second_time(kit: Kit) -> None:
    kit.facts(hold_s=186, last_question_s=1)
    kit.good("ship")
    kit.act(0, hangs_at=5)
    kit.good("block", "gate-1", "gate")
    assert records.left(kit.home, "gate")[0] == GATE[5]
    kit.act(0, hangs_at=0)
    kit.good("block", "gate-2", "gate")
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (2, "OPEN"), said
    assert f"{GATE[5]} was cut 2 times" in said


def test_a_repeated_question_must_get_the_same_answer(copy: Kit) -> None:
    def again(name: str, change: Callable[[list], list]) -> None:
        shutil.copytree(copy.home / "records/gate-1", copy.home / f"records/{name}")
        own = {"block": name, "run": name, "hold": name}
        copy.ledger(
            lambda a: [*a[:-1], *({**x, **own} for x in a if x["block"] == "gate-1"), a[-1]]
        )
        for stage in (0, 1):
            copy.mark(name, stage, **own)
        copy.edit(name, 0, "lines.jsonl", change)

    again("gate-2", lambda lines: lines)
    assert last(copy("verdict", "gate")[1]) == "PASS"
    again("gate-3", _said(GATE[9], digests=["1" * 16] * len(text("B"))))
    code, said = copy("verdict", "gate")
    assert (code, last(said)) == (1, "FAIL"), said
    assert f"{GATE[9]}: another answer than before" in said


def test_a_killed_block_gets_an_end_and_its_answers_do_not_count(kit: Kit) -> None:
    kit.good("block", "gate-1", "gate")
    kit.ledger(lambda lines: [x for x in lines if x["what"] != "end"])
    for stage in (0, 1):
        folder = kit.root / f"box{stage}/records/gate-1/{stage}"
        (folder / "list.json").unlink()
        for path in folder.iterdir():
            os.utime(path, (1, 1))
    assert last(kit("verdict", "gate")[1]) == "FAIL"
    kit.good("fetch", "gate-1")
    assert len(records.left(kit.home, "gate")) == 120
    kit.good("block", "gate-2", "gate")
    kit.good("pack", "after")
    assert last(kit("verdict", "gate")[1]) == "PASS"


def test_a_taken_box_stops_the_block_and_no_other_lock_is_removed(kit: Kit) -> None:
    lane = kit.root / "box0/lane"
    lane.mkdir()
    (lane / "label.txt").write_text("somebody else")
    code, said = kit("block", "gate-1", "gate")
    assert code == 75, said
    assert "the box is taken" in said
    assert (lane / "label.txt").read_text() == "somebody else"
    assert not (kit.root / "box1/lane").exists()
    kit("unlock", "gate-1")
    assert lane.exists()


def test_a_used_name_a_changed_kit_and_a_missing_reading_start_nothing(kit: Kit) -> None:
    kit.good("block", "gate-1", "gate")
    code, said = kit("block", "gate-1", "night")
    assert code == 1 and "used before" in said, said
    (kit.home / "gate.jsonl").write_text("")
    code, said = kit("block", "gate-2", "gate")
    assert code == 1 and "gate.jsonl is not the kit's file" in said, said


def test_no_block_before_the_pack_was_hashed(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make()
    kit.good("ship")
    code, said = kit("block", "gate-1", "gate")
    assert code == 1 and "run.py pack before comes first" in said, said


def test_a_damaged_pack_is_named(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make()
    (kit.root / "box1/pack/stage-1.bin").write_text("stage-1.bix")
    kit.good("ship")
    assert kit("pack", "before")[0] == 1
    assert "stage 1 is not the pack: ['stage-1.bin']" in kit("verdict", "gate")[1]


def test_the_loop_asks_until_every_question_has_its_answer(kit: Kit) -> None:
    kit.act(0, lost_at=70)
    assert "gate: every question has its answer" in kit.good("loop", "gate")
    assert records.left(kit.home, "gate") == []


@pytest.mark.parametrize(
    ("now", "left"),
    [
        ("20:00", 43200),
        ("19:59", 0),
        ("03:00", 18000),
        ("08:00", 0),
        ("12:00", 0),
        ("23:59", 28860),
    ],
)
def test_the_window_of_the_night(now: str, left: int) -> None:
    at = datetime.strptime(f"2026-12-26 {now}", "%Y-%m-%d %H:%M").replace(tzinfo=UTC)
    assert run.window_left({"window": ["20:00", "08:00"]}, at) == left


@pytest.mark.parametrize("fault", ["none", "answer", "program", "overlap"])
def test_a_later_reference_proves_itself_by_its_overlap(copy: Kit, fault: str) -> None:
    refs = copy.home / "refs/night.jsonl"
    lines = records.rows(refs)
    dump(refs, lines[:385])
    more = lines[385:] if fault == "overlap" else lines[375:]
    if fault == "answer":
        more[2]["gaps"][0] = 2.0
    if fault == "program":
        more[50]["run"] = {"build": "c"}
    (copy.home / "refs/more").mkdir()
    dump(copy.home / "refs/more/second.jsonl", more)
    copy.reseal()
    _, said = copy("verdict", "night")
    assert last(said) == ("PASS" if fault == "none" else "FAIL"), said
    words = {"none": "added reference", "answer": "other answers than recorded", "program": "another program",
             "overlap": "repeats 0 recorded answers"}[fault]  # fmt: skip
    assert words in said


def test_an_answer_is_read_from_its_last_line() -> None:
    assert verdict.right("mmlu-1", "a</think>ANSWER: **B**", "stop", "B") is True
    assert verdict.right("mmlu-1", "a</think>ANSWER: C\nANSWER: B.", "stop", "B") is True
    assert verdict.right("mmlu-1", "a</think>B", "stop", "B") is None
    assert verdict.right("mmlu-1", "a</think>ANSWER: B", "max_new", "B") is None
    assert verdict.right("crux-1", "a</think>ANSWER: [1, 2]<|user|>", "stop", "[1, 2]") is True
    assert verdict.right("crux-1", "a</think>ANSWER: `[1, True]`", "stop", "[1, 1]") is False
    assert verdict.right("crux-1", "a</think>ANSWER: f(x)", "stop", "1") is None


def test_a_comparison_that_contradicts_itself_is_no_pass(copy: Kit) -> None:
    (copy.home / "compare.py").write_text(COMPARE.replace("sys.exit(0 if", "sys.exit(1 if"))
    copy.reseal()
    code, said = copy("verdict", "gate")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "exit code and its lines disagree" in said


def test_a_night_with_another_number_of_questions_is_refused(copy: Kit) -> None:
    path = copy.home / "night.jsonl"
    dump(path, [*records.rows(path), job("mmlu-600 high")])
    copy.reseal()
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "the set has 601 questions, not 600" in said


@pytest.mark.parametrize("field", ["prompt_sha256", "max_new"])
def test_a_reference_to_another_prompt_or_limit_is_no_pair(copy: Kit, field: str) -> None:
    path = copy.home / "refs/night.jsonl"
    lines = records.rows(path)
    lines[7][field] = "0"
    dump(path, lines)
    copy.reseal()
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert f"{NIGHT[7]}: the reference answered another prompt" in said


def test_a_scorer_that_stops_says_why(copy: Kit) -> None:
    (copy.home / "refs/gold.json").write_text("{}")
    copy.reseal()
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "WRONG the scorer stopped: KeyError" in said


def test_a_whole_night_with_a_fault_does_not_say_who_was_right(copy: Kit) -> None:
    copy.mark("night-1", 0, rc=3)
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "pairs: 600 of 600" in said
    assert "right" not in said and "wins" not in said


def test_the_loop_stops_at_the_first_fault_of_the_program(kit: Kit) -> None:
    kit.act(0, fails_at=3)
    code, said = kit("loop", "gate")
    assert code == 1 and "the records have a fault; verdict.py names it" in said, said
    assert sum(line["what"] == "start" for line in records.ledger(kit.home)) == 1


def test_outside_the_window_nothing_starts(kit: Kit) -> None:
    now = datetime.now(UTC)
    kit.facts(window=[f"{now + timedelta(hours=h):%H:%M}" for h in (2, 3)])
    code, said = kit("block", "gate-1", "gate")
    assert code == 75 and "no room for a whole hold" in said, said
    assert not (kit.root / "box0/lane").exists()


def test_the_lock_of_a_killed_run_goes_back(kit: Kit) -> None:
    # Simulate the controller disappearing after both lock acknowledgements.
    script = "import run; run.Hold(run.Pair(), 'gate-1').__enter__()"
    env = {**os.environ, "PATH": f"{kit.root / 'bin'}{os.pathsep}{os.environ['PATH']}"}
    subprocess.run([sys.executable, "-c", script], cwd=kit.home, env=env, check=True)
    other = Kit(kit.root)
    other.home = kit.root / "other-controller"
    shutil.copytree(kit.home, other.home, ignore=shutil.ignore_patterns(".leases"))
    assert other("unlock", "gate-1")[0] != 0
    assert len(list(kit.root.glob("box*/lane"))) == 2
    kit.good("unlock", "gate-1")
    assert not list(kit.root.glob("box*/lane"))


@pytest.mark.parametrize(
    "name", ["compare.py", "gate.jsonl", "refs/gate.jsonl", "refs/gold.json", "refs/more/new.jsonl"]
)
def test_nothing_is_judged_with_a_file_that_is_not_the_kits(copy: Kit, name: str) -> None:
    (copy.home / "refs/more").mkdir()
    with (copy.home / name).open("a") as file:
        file.write("\n")
    for which in ("gate", "night"):
        code, said = copy("verdict", which)
        assert (code, last(said)) == (1, "FAIL"), said
        assert f"WRONG {name} is not the kit's file" in said


def pass_chance(pairs: int, differing: float, loss: float) -> float:
    """How often the rule says PASS when `differing` of the pairs differ and the true net loss is `loss`."""
    lost, total = (differing + loss) / 2 / differing, 0.0
    for n in range(pairs + 1):
        ways = math.comb(pairs, n) * differing**n * (1 - differing) ** (pairs - n)
        if ways > 1e-6:
            good = [k for k in range(n + 1) if verdict.night_rule(n - k, k, pairs) == "PASS"]
            total += ways * sum(math.comb(n, k) * lost**k * (1 - lost) ** (n - k) for k in good)
    return total


def test_the_table_of_chances_in_the_rule(monkeypatch: pytest.MonkeyPatch) -> None:
    table = re.findall(
        r"^\| \**(\d+)\** \| ([\d.]+) %[^|]*\|(.*)\|$",
        (SOURCE / "RULE.md").read_text(),
        re.MULTILINE,
    )
    assert len(table) == 6
    for pairs, differing, chances in table:
        monkeypatch.setattr(verdict, "PAIRS", int(pairs))
        share = 24 / 385 if differing == "6.2" else float(differing) / 100
        for loss, said in zip((0, 0.01, 0.03, 0.05), chances.split("|"), strict=True):
            chance = 100 * pass_chance(int(pairs), share, loss)
            assert (
                chance < 1 if "under 1 %" in said else abs(chance - float(said.strip(" %"))) < 0.6
            ), (pairs, loss, chance)
