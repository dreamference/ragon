"""The gate of an advisor on three machines, run against three stand-in stages: one command, 120 answers."""

import json
import subprocess
import sys
from pathlib import Path

import pytest
from test_advisor_chain import _kill, _set_up, minis  # noqa: F401  (the fixture)
from test_advisor_real import needs_proc

pytestmark = needs_proc
GATE = Path(__file__).resolve().parent.parent / "scripts" / "advisor_answer_gate.py"
LIMITS = {"low": 2048, "high": 4096}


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
         "gaps": [1.5, 0.25], "digests": ["1a", "2b"], "prompt_sha256": name, "n_prompt": 3}
        for name in names
        for effort, limit in LIMITS.items()
    ]  # fmt: skip
    _write(made["reference"], rows)
    return made


def _write(path: Path, rows: list[dict]) -> None:
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def _rows(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()]


def _gate(box, files: dict[str, Path], *more: str) -> tuple[int, list[str]]:
    words = [word for name, path in files.items() for word in (f"--{name}", str(path))]
    done = box.start("gate", *words, *more)
    return done.returncode, (done.stdout + done.stderr).splitlines()


def _compare(files: dict[str, Path]) -> tuple[int, list[str]]:
    words = [word for name, path in files.items() for word in (f"--{name}", str(path))]
    done = subprocess.run(
        [sys.executable, str(GATE), *words, "--compare-only"],
        capture_output=True, text=True, timeout=60, check=False,
    )  # fmt: skip
    return done.returncode, (done.stdout + done.stderr).splitlines()


def test_three_stages_give_the_120_recorded_answers(minis, files) -> None:  # noqa: F811
    _set_up(minis)
    code, said = _gate(minis[0], files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert len(_rows(files["out"])) == 120


def test_the_gate_goes_on_after_a_break(minis, files) -> None:  # noqa: F811
    """A block that is over leaves whole answers behind, and the same command asks only the rest."""
    _set_up(minis)
    code, said = _gate(minis[0], files, "--minutes", "0")
    assert (code, said[-3:]) == (
        2,
        [
            "Time is up. 119 are still to ask: run the same command again.",
            "1 of 120 answers are the same; 1 were given.",
            "OPEN",
        ],
    )
    first = files["out"].read_text()
    code, said = _gate(minis[0], files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert files["out"].read_text().startswith(first)
    assert len(_rows(files["out"])) == 120


@pytest.mark.parametrize("given", [1, 120])
def test_answers_of_another_program_are_refused(minis, files, given: int) -> None:  # noqa: F811
    """Also when nothing is left to ask: the program sees the file in every run."""
    rows = [row | {"run": {"build": "another"}} for row in _rows(files["reference"])]
    _write(files["out"], rows[:given])
    _set_up(minis)
    code, said = _gate(minis[0], files)
    assert (code, "OPEN" in said, "PASS" in said) == (2, True, False)
    assert "The stage program ended with exit code 5." in said
    assert len(_rows(files["out"])) == given


def test_answers_asked_without_the_setup_are_only_compared(files) -> None:
    """Three stages started by hand: their answers are judged by the same rule, and no stage is asked."""
    rows = _rows(files["reference"])
    _write(files["out"], rows)
    assert _compare(files) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    _write(files["out"], rows[:-1])
    assert _compare(files) == (2, ["119 of 120 answers are the same; 119 were given.", "OPEN"])
    rows[7]["digests"] = ["1a", "2c"]
    _write(files["out"], rows)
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
    _set_up(minis)
    code, said = _gate(minis[0], files)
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
