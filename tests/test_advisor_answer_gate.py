"""The gate of an advisor on three machines, run against three stand-in stages: one command, 120 answers."""

import json
from pathlib import Path

import pytest
from test_advisor_chain import _kill, _set_up, minis  # noqa: F401  (the fixture)
from test_advisor_real import needs_proc

pytestmark = needs_proc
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


def _gate(box, files: dict[str, Path]) -> tuple[int, list[str]]:
    words = [word for name, path in files.items() for word in (f"--{name}", str(path))]
    done = box.start("gate", *words)
    return done.returncode, (done.stdout + done.stderr).splitlines()


def test_three_stages_give_the_120_recorded_answers(minis, files) -> None:  # noqa: F811
    _set_up(minis)
    code, said = _gate(minis[0], files)
    assert (code, said[-2:]) == (0, ["120 of 120 answers are the same; 120 were given.", "PASS"])
    assert len(_rows(files["out"])) == 120
    assert _gate(minis[0], files)[1][-2:] == [
        f"{files['out']} is there already; name a new file",
        "OPEN",
    ]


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
    assert said[-2].startswith(("the reference ", "there is no question q-59"))
