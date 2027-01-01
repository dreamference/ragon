"""The gate of an advisor on three machines, run against three stand-in stages: one command, 120 answers."""

import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from advisor_box import RUN
from test_advisor_chain import _kill, _set_up, minis  # noqa: F401  (the fixture)
from test_advisor_real import needs_proc

pytestmark = needs_proc
GATE = Path(__file__).resolve().parent.parent / "scripts" / "advisor_answer_gate.py"
LIMITS = {"low": 2048, "high": 4096}
WEIGHTS = [{"a.safetensors": f"{stage}" * 64} for stage in range(3)]


@pytest.fixture
def files(tmp_path: Path) -> dict[str, Path]:
    """60 questions, and what the stand-in answers to them at two efforts."""
    made = {name: tmp_path / f"{name}.jsonl" for name in ("prompts", "reference", "out")}
    names = [f"q-{n:02}" for n in range(60)]
    made["prompts"].write_text(
        "".join(
            json.dumps({"id": name, "messages": [{"role": "user", "content": name}]}) + "\n"
            for name in names
        )
    )
    rows = [
        {"prompt_id": name, "effort": effort, "max_new": limit, "end": "stop", "ids": [1, 2],
         "gaps": [1.5, 0.25], "digests": ["1a", "2b"], "prompt_sha256": name, "n_prompt": 3,
         "run": {"build": "b" * 64} | RUN, "prefill_ms": 100.5, "decode_ms": 20.5}
        for name in names
        for effort, limit in LIMITS.items()
    ]  # fmt: skip
    _write(made["reference"], rows)
    _record(made, "reference", WEIGHTS)
    return made


def _write(path: Path, rows: list[dict]) -> None:
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def _rows(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()]


def _record(files: dict[str, Path], name: str, weights: list[dict]) -> None:
    """What the recording scripts leave beside the answers in `name`."""
    lines = files["prompts"].read_text().splitlines()
    data = files[name].read_bytes()
    record = {
        "questions": {
            json.loads(at)["id"]: hashlib.sha256(at.encode()).hexdigest() for at in lines
        },
        "weights": weights,
        "answers": {"count": len(data.splitlines()), "sha256": hashlib.sha256(data).hexdigest()},
    }
    files[name].with_name(files[name].name + ".record.json").write_text(json.dumps(record))


def _hashed(minis) -> list[dict]:  # noqa: F811
    """The weights of each stage, as its machine hashes them now."""
    folders = [box.root / "model" for box in minis[:3]]
    return [
        {at.name: hashlib.sha256(at.read_bytes()).hexdigest() for at in one.glob("*.safetensors")}
        for one in folders
    ]


def _ready(minis, files: dict[str, Path]) -> None:  # noqa: F811
    """Three stages set up, and a reference that was made with the same weights."""
    _set_up(minis)
    text = json.dumps({"eos_token_id": RUN["stop"]})
    (minis[0].root / "model/generation_config.json").write_text(text)
    _record(files, "reference", _hashed(minis))


def _block(minis, files: dict[str, Path], *more: str) -> tuple[int, list[str]]:  # noqa: F811
    """One block: stages 1 and 2 are hashed on their machines, then the gate runs on the first."""
    for stage, weights in list(enumerate(_hashed(minis)))[1:]:
        path = files["out"].with_name(f"{files['out'].name}.stage{stage}.json")
        path.write_text(json.dumps(weights))
    return _gate(minis[0], files, *more)


def _again(rows: list[dict]) -> list[dict]:
    """The same answers, given in another run: only the times differ."""
    return [row | {"prefill_ms": 99.5} for row in rows]


def _gate(box, files: dict[str, Path], *more: str) -> tuple[int, list[str]]:
    words = [word for name, path in files.items() for word in (f"--{name}", str(path))]
    done = box.start("gate", *words, *more)
    said = (done.stdout + done.stderr).splitlines()
    return done.returncode, [line for line in said if " GB hashed in " not in line]


def _compare(files: dict[str, Path]) -> tuple[int, list[str]]:
    words = [word for name, path in files.items() for word in (f"--{name}", str(path))]
    done = subprocess.run(
        [sys.executable, str(GATE), *words, "--compare-only"],
        capture_output=True, text=True, timeout=60, check=False,
    )  # fmt: skip
    return done.returncode, (done.stdout + done.stderr).splitlines()


def test_three_stages_give_the_120_recorded_answers(minis, files) -> None:  # noqa: F811
    _ready(minis, files)
    code, said = _block(minis, files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert len(_rows(files["out"])) == 120


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #5243: the stand-in machines get the product's 2 s",
)
def test_slow_stand_in_machines_still_give_the_120_answers(minis, files) -> None:  # noqa: F811
    """The records come after the product's 2 s for them, and after its 3 s for the front's answer."""
    minis[0].slow_records(3.5)
    _ready(minis, files)
    code, said = _block(minis, files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert minis[0].front() == "ready"


def test_the_gate_goes_on_after_a_break(minis, files) -> None:  # noqa: F811
    """A block that is over leaves whole answers behind, and the same command asks only the rest."""
    _ready(minis, files)
    code, said = _block(minis, files, "--minutes", "0")
    assert "Time is up. 119 are still to ask: run the same command again." in said
    assert (code, said[-2:]) == (2, ["1 of 120 answers are the same; 1 were given.", "OPEN"])
    first = files["out"].read_text()
    code, said = _block(minis, files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert files["out"].read_text().startswith(first)
    assert len(_rows(files["out"])) == 120


@pytest.mark.parametrize("given", [1, 120])
def test_answers_of_another_program_are_refused(minis, files, given: int) -> None:  # noqa: F811
    """Also when nothing is left to ask: the program sees the file in every run."""
    rows = [
        row | {"run": row["run"] | {"build": "another"}}
        for row in _again(_rows(files["reference"]))
    ]
    _write(files["out"], rows[:given])
    _ready(minis, files)
    _record(files, "out", _hashed(minis))
    code, said = _block(minis, files)
    assert (code, "OPEN" in said, "PASS" in said) == (2, True, False)
    assert "The stage program ended with exit code 5." in said
    assert len(_rows(files["out"])) == given


def test_answers_asked_without_the_setup_are_only_compared(files) -> None:
    """Three stages started by hand: their answers are judged by the same rule, and no stage is asked."""
    rows = _again(_rows(files["reference"]))
    _write(files["out"], rows)
    _record(files, "out", WEIGHTS)
    assert _compare(files) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    _write(files["out"], rows[:-1])
    _record(files, "out", WEIGHTS)
    assert _compare(files) == (2, ["119 of 120 answers are the same; 119 were given.", "OPEN"])
    rows[7]["digests"] = ["1a", "2c"]
    _write(files["out"], rows)
    _record(files, "out", WEIGHTS)
    assert _compare(files) == (
        1,
        [
            "q-03 high differs in digests",
            "119 of 120 answers are the same; 120 were given.",
            "FAIL",
        ],
    )


@pytest.mark.parametrize(("field", "value"), [("ids", [1, 3]), ("gaps", [1.5, 0.5])])
def test_one_other_answer_fails_the_gate_and_is_named(minis, files, field, value) -> None:  # noqa: F811
    rows = _rows(files["reference"])
    rows[7][field] = value
    _write(files["reference"], rows)
    _ready(minis, files)
    code, said = _block(minis, files)
    assert (code, said[-3:]) == (
        1,
        [
            f"q-03 high differs in {field}",
            "119 of 120 answers are the same; 120 were given.",
            "FAIL",
        ],
    )


def test_a_lost_stage_leaves_the_gate_open(minis, files) -> None:  # noqa: F811
    _set_up(minis)
    _kill(minis[2])
    code, said = _gate(minis[0], files)
    assert (code, said[-1]) == (2, "OPEN")
    assert not files["out"].exists()


def test_only_the_machine_of_stage_0_runs_the_gate(minis, files) -> None:  # noqa: F811
    _set_up(minis)
    code, said = _gate(minis[1], files)
    assert (code, said[-1]) == (2, "OPEN")
    assert "This is not the machine of stage 0 of an advisor on three machines." in said


@pytest.mark.parametrize("fault", ["answer", "effort", "one effort", "field", "question"])
def test_an_incomplete_reference_is_refused(minis, files, fault: str) -> None:  # noqa: F811
    rows, prompts = _rows(files["reference"]), _rows(files["prompts"])
    if fault == "answer":
        rows.pop()
    elif fault == "effort":
        rows[0]["effort"], prompts[0]["id"] = "high", "q-x"
        rows[0]["prompt_id"] = "q-x"
        prompts.append({"id": "q-00", "messages": []})
    elif fault == "one effort":  # 120 answers, all at low effort (bug #3321)
        rows = [
            row | {"effort": "low", "prompt_id": f"{row['prompt_id']}-{row['effort']}"}
            for row in rows
        ]
        prompts = [{"id": row["prompt_id"], "messages": []} for row in rows]
    elif fault == "field":
        del rows[3]["gaps"]
    else:
        prompts.pop()
    _write(files["reference"], rows)
    _write(files["prompts"], prompts)
    code, said = _gate(minis[0], files)
    assert (code, said[-1]) == (2, "OPEN")
    assert (
        said[-2]
        == {
            "answer": "the reference has 119 answers, not 120",
            "effort": "the reference has {'high': 61, 'low': 59} answers, not {'low': 60, 'high': 60}",
            "one effort": "the reference has {'low': 120} answers, not {'low': 60, 'high': 60}",
            "field": "the reference of q-01 high has no gaps",
            "question": "there is no question q-59",
        }[fault]
    )


# What the four faults of the first review gave: "120 of 120 answers are the same; 120 were given. PASS".


def _refused(done: tuple[int, list[str]], reason: str) -> bool:
    code, said = done
    return (code, said[-1], "PASS" in said) == (2, "OPEN", False) and reason in said[-2]


def test_a_question_that_changed_after_its_answer_is_refused(minis, files) -> None:  # noqa: F811
    """Its id is the old one, and both its answers are there: only the text says that they are not its own."""
    _ready(minis, files)
    for _ in LIMITS:
        assert _block(minis, files, "--minutes", "0")[0] == 2
    given = files["out"].read_bytes()
    assert len(given.splitlines()) == 2
    prompts = _rows(files["prompts"])
    prompts[0]["messages"][0]["content"] = "another question"
    _write(files["prompts"], prompts)
    assert _refused(_block(minis, files), "question q-00 is not the one that")
    assert files["out"].read_bytes() == given


def test_answers_with_another_limit_are_not_continued(minis, files) -> None:  # noqa: F811
    _ready(minis, files)
    rows = _again(_rows(files["reference"]))[:2]
    rows[1]["max_new"] = 1024
    _write(files["out"], rows)
    _record(files, "out", _hashed(minis))
    assert _refused(_block(minis, files), "q-00 high was asked with another limit")
    assert _rows(files["out"]) == rows


def test_answers_that_could_not_end_at_the_end_of_a_turn_are_refused(files) -> None:
    """Without generation_config.json the program stops at <|endoftext|> only, and both files say so alike."""
    rows = [row | {"run": row["run"] | {"stop": [248044]}} for row in _rows(files["reference"])]
    _write(files["reference"], rows)
    _write(files["out"], _again(rows))
    for name in ("reference", "out"):
        _record(files, name, WEIGHTS)
    assert _refused(_compare(files), "answers would not end at the end of a turn")


def test_a_stage_0_without_its_stop_tokens_is_asked_nothing(minis, files) -> None:  # noqa: F811
    _ready(minis, files)
    (minis[0].root / "model/generation_config.json").unlink()
    assert _refused(_block(minis, files), "answers would not end at the end of a turn")
    assert not files["out"].exists()


@pytest.mark.parametrize("mixed", ["out", "reference"])
@pytest.mark.parametrize("field", ["build", "model", "stop"])
def test_answers_of_two_runs_in_one_file_are_refused(files, mixed: str, field: str) -> None:
    rows = _rows(files["reference"])
    _write(files["out"], _again(rows))
    spliced = _rows(files[mixed])
    other = {"config": "c" * 64, "index": "e" * 64} if field == "model" else "f" * 64
    for row in spliced[60:]:
        row["run"] = row["run"] | {field: other}
    _write(files[mixed], spliced)
    for name in ("reference", "out"):
        _record(files, name, WEIGHTS)
    assert _refused(_compare(files), f"mixes two runs: q-30 low has another {field}")


@pytest.mark.parametrize("name", ["out", "reference"])
@pytest.mark.parametrize(
    "fault", ["twice", "no run", "no index", "no record", "other record", "edited"]
)
def test_a_file_that_does_not_prove_its_origin_is_refused(files, name: str, fault: str) -> None:
    _write(files["out"], _again(_rows(files["reference"])))
    rows = _rows(files[name])
    if fault == "twice":
        rows.append(rows[5])
    elif fault == "no run":
        del rows[5]["run"]
    elif fault == "no index":
        rows[5]["run"] = rows[5]["run"] | {"model": {"config": "c" * 64}}
    _write(files[name], rows)
    for each in ("reference", "out"):
        _record(files, each, WEIGHTS)
    if fault == "no record":
        files[name].with_name(files[name].name + ".record.json").unlink()
    elif fault == "other record":
        files[name].with_name(files[name].name + ".record.json").write_text("[]")
    elif fault == "edited":
        rows[5]["decode_ms"] = 7.5
        _write(files[name], rows)
    said = {
        "twice": "has two answers to q-02 high",
        "no run": "q-02 high does not name the run that gave it",
        "no index": "q-02 high does not name the run that gave it",
        "no record": "what it was made with is unknown",
        "other record": "list indices must be integers",
        "edited": "was changed by something else than its own run",
    }
    assert _refused(_compare(files), said[fault])


@pytest.mark.parametrize("name", ["out", "reference"])
def test_a_last_answer_that_the_record_does_not_count_is_no_pass(files, name: str) -> None:
    """119 recorded answers and one of a file with other weights: every compared field is the same."""
    _write(files["out"], _again(_rows(files["reference"])))
    _record(files, "out", WEIGHTS)
    assert _compare(files)[0] == 0
    rows = _rows(files[name])
    donor = files | {"out": files["out"].with_name("other.jsonl")}
    _write(donor["out"], rows[-1:])
    _record(donor, "out", [*WEIGHTS[:2], {"a.safetensors": "f" * 64}])
    _write(files[name], rows[:-1])
    _record(files, name, WEIGHTS)
    with files[name].open("ab") as file:
        file.write(donor["out"].read_bytes())
    assert _refused(_compare(files), "ends with an answer that its record does not count")


@pytest.mark.parametrize("count", [None, "120", -1, 0, 119, 121])
def test_a_record_with_another_count_is_refused(files, count: object) -> None:
    """The digest is the right one (bug #4042: no count at all ended as a different answer, exit 1)."""
    _write(files["out"], _again(_rows(files["reference"])))
    _record(files, "out", WEIGHTS)
    path = files["out"].with_name("out.jsonl.record.json")
    record = json.loads(path.read_text())
    record["answers"]["count"] = count
    path.write_text(json.dumps(record))
    assert _refused(_compare(files), "was changed by something else than its own run")


@pytest.mark.parametrize("cut", [False, True])
def test_the_gate_makes_an_answer_again_that_its_record_does_not_count(minis, files, cut) -> None:  # noqa: F811
    """The last answer is wrong, so a gate that kept it would fail."""
    _ready(minis, files)
    assert _block(minis, files)[0] == 0
    rows = _rows(files["out"])
    _write(files["out"], rows[:-1])
    _record(files, "out", _hashed(minis))
    last = json.dumps(rows[-1] | {"ids": [1, 3]}) + "\n"
    with files["out"].open("a") as file:
        file.write(last[:40] if cut else last)
    assert _compare(files)[0] == 2
    code, said = _block(minis, files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert _compare(files)[0] == 0


def test_an_answer_that_nobody_asked_for_is_refused(files) -> None:
    rows = _again(_rows(files["reference"]))
    _write(files["out"], [*rows, rows[0] | {"prompt_id": "q-60"}])
    _record(files, "out", WEIGHTS)
    assert _refused(_compare(files), "an answer that was not asked: q-60 low")


@pytest.mark.parametrize("field", ["model", "chunk", "build"])
def test_the_two_runs_agree_in_all_but_the_build(files, field: str) -> None:
    other = {"model": {"config": "0" * 64, "index": "d" * 64}, "chunk": 256, "build": "a" * 64}
    rows = _again(_rows(files["reference"]))
    _write(files["out"], [row | {"run": row["run"] | {field: other[field]}} for row in rows])
    _record(files, "out", WEIGHTS)
    done = _compare(files)
    if field == "build":
        assert (done[0], done[1][-1]) == (0, "PASS")
        assert done[1][0] == f"The reference is of build {'b' * 64}, the answers of {'a' * 64}."
    else:
        assert _refused(done, f"the reference was made with another {field}")


@pytest.mark.parametrize("stage", [0, 1, 2])
def test_answers_of_other_weights_are_refused(files, stage: int) -> None:
    """The run names the same config and index; only the record beside the answers tells the two apart."""
    _write(files["out"], _again(_rows(files["reference"])))
    weights = [dict(each) for each in WEIGHTS]
    weights[stage]["a.safetensors"] = "e" * 64
    _record(files, "out", weights)
    assert _refused(_compare(files), f"stage {stage} has other weights than the reference's")


@pytest.mark.parametrize("stage", [1, 2])
def test_a_weight_file_swapped_between_two_blocks_is_refused(minis, files, stage: int) -> None:  # noqa: F811
    """The size is the same, so the setup's own look at the files finds nothing. Stage 0: the recording test."""
    _ready(minis, files)
    assert _block(minis, files, "--minutes", "0")[0] == 2
    given = files["out"].read_bytes()
    shard = next((minis[stage].root / "model").glob("*.safetensors"))
    shard.write_bytes(shard.read_bytes()[::-1])
    assert minis[0].run("status").returncode == 0
    assert _refused(_block(minis, files), f"stage {stage} has other weights")
    assert files["out"].read_bytes() == given


def test_each_block_needs_new_lists_of_the_other_machines(minis, files) -> None:  # noqa: F811
    _ready(minis, files)
    assert _block(minis, files, "--minutes", "0")[0] == 2
    assert _refused(_gate(minis[0], files), "out.jsonl.stage1.json is not there")


@pytest.mark.parametrize("live", [False, True], ids=["compare only", "asking"])
@pytest.mark.parametrize("alias", ["same", "symlink", "hard link", "copy"])
def test_the_reference_is_not_its_own_proof(minis, files, alias: str, live: bool) -> None:  # noqa: F811
    """A whole reference of this very program: nothing would be left to ask."""
    _ready(minis, files)
    assert _block(minis, files)[0] == 0
    files["reference"].unlink()
    whole = files["reference"] = files["out"]
    if alias != "same":
        files["out"] = whole.with_name("alias.jsonl")
        make = {"symlink": files["out"].symlink_to, "hard link": files["out"].hardlink_to}
        make.get(alias, lambda at: shutil.copy(at, files["out"]))(whole)
        _record(files, "out", _hashed(minis))
    before = whole.read_bytes()
    done = _block(minis, files) if live else _compare(files)
    reason = "the reference's own answer" if alias == "copy" else "--out is the reference itself"
    assert _refused(done, reason)
    assert whole.read_bytes() == before
