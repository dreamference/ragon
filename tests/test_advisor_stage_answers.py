"""The reference answers of the advisor's gate: three stages on one machine, asked in blocks of time."""

import hashlib
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

import pytest

RUN = {
    "build": "b" * 64, "model": {"config": "c" * 64, "index": "d" * 64}, "stages": 3, "chunk": 512,
    "stop": [248046, 248044],
}  # fmt: skip
SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"
# The engine's program as far as this script sees it: the agreed options only, a port that is said once the next
# stage is there, one answer a question, and exit code 5 for a file of another run.
STAGE = f"""#!{sys.executable}
import json, os, socket, sys, time
sys.path.insert(0, {str(Path(__file__).resolve().parent)!r})
import mac_stage_options as options
a = sys.argv
value = lambda flag: a[a.index(flag) + 1]
stage = value("--stage")
if refused := options.refusal(a[1:]):
    sys.exit(f"stage {{stage}}: {{refused}}")
assert os.environ[options.AGREED["switch"]] == "1"
assert open(value("--link-key")).read() and open(value("--link-peers")).read().startswith("ssh-ed25519")
if "--peer" in a:
    host, port = value("--peer").rsplit(":", 1)
    socket.create_connection((host, int(port)), 5).close()
if stage != "0":
    if os.path.exists(value("--ckpt") + "/broken"):
        sys.exit("refused: 5996 MB short")
    server = socket.create_server((value("--listen").split(":")[0], 0))
    with open(value("--ckpt") + "/pids", "a") as pids:
        print(os.getpid(), file=pids)
    print(f"stage {{stage}} listening on port {{server.getsockname()[1]}}", file=sys.stderr, flush=True)
    time.sleep(100)
out = value("--out")
kept = [json.loads(line) for line in open(out)] if os.path.exists(out) else []
if any(row["run"] != {RUN!r} for row in kept):
    sys.exit(5)
[asked] = map(json.loads, open(value("--prompts")))
effort = value("--efforts")
if kept and os.path.exists(value("--ckpt") + "/slow"):
    with open(value("--ckpt") + "/pids", "a") as pids:
        print(os.getpid(), file=pids)
    time.sleep(100)
if (asked["id"], effort) not in [(row["prompt_id"], row["effort"]) for row in kept]:
    row = {{"prompt_id": asked["id"], "effort": effort, "run": {RUN!r}, "ids": [1, 2, 3], "end": "stop"}}
    with open(out, "a") as file:
        print(json.dumps(row | {{"prefill_ms": 1000, "decode_ms": 100}}), file=file)
"""


@pytest.fixture
def box(tmp_path: Path) -> Path:
    """A folder with the program, one whole checkpoint and 60 questions."""
    program = tmp_path / "ragon-mac-stage"
    program.write_text(STAGE)
    program.chmod(program.stat().st_mode | stat.S_IXUSR)
    (tmp_path / "ckpt").mkdir()
    (tmp_path / "ckpt/generation_config.json").write_text('{"eos_token_id": [248046, 248044]}')
    (tmp_path / "ckpt/tokenizer.json").write_text("{}")
    (tmp_path / "ckpt/model-1.safetensors").write_bytes(b"weights 1")
    (tmp_path / "ckpt/model-2.safetensors").write_bytes(b"weights 2")
    lines = [json.dumps({"id": f"q-{n:02}", "messages": []}) + "\n" for n in range(60)]
    (tmp_path / "prompts.jsonl").write_text("".join(lines))
    return tmp_path


def _record(box: Path, *more: str) -> tuple[int, list[str]]:
    ckpt = str(box / "ckpt")
    words = ["--program", str(box / "ragon-mac-stage"), "--ckpt", ckpt, ckpt, ckpt]
    words += ["--prompts", str(box / "prompts.jsonl"), "--out", str(box / "answers.jsonl")]
    done = subprocess.run(
        [sys.executable, str(SCRIPTS / "advisor_stage_answers.py"), *words, *more],
        capture_output=True, text=True, timeout=100, check=False,
    )  # fmt: skip
    said = (done.stdout + done.stderr).splitlines()
    return done.returncode, [line for line in said if " GB hashed in " not in line]


def _rows(box: Path) -> list[dict]:
    return [json.loads(line) for line in (box / "answers.jsonl").read_text().splitlines()]


def _record_file(box: Path) -> Path:
    return box / "answers.jsonl.record.json"


def _hashed(folder: Path) -> dict[str, str]:
    """What the hashing script prints on the Mac that has this folder."""
    script = [sys.executable, str(SCRIPTS / "advisor_answer_record.py"), str(folder)]
    done = subprocess.run(script, capture_output=True, text=True, timeout=60, check=True)
    return json.loads(done.stdout)


def _none_runs(box: Path) -> bool:
    """Whether every stage that was started is gone."""
    pids = [int(pid) for pid in (box / "ckpt/pids").read_text().split()]
    assert pids
    for pid in pids:
        for _ in range(50):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        else:
            return False
    return True


def test_two_blocks_give_60_answers_at_each_effort(box: Path) -> None:
    code, said = _record(box, "--minutes", "0")
    assert (code, said) == (
        2,
        [
            "Time is up. 119 are still to ask: run the same command again.",
            "1 of 120 answers, 3 tokens, 0 cut at the limit; prompts 1 s, answers 0 s, 20.0 tokens a second",
        ],
    )
    assert _none_runs(box)  # the Mac is free between two blocks
    code, said = _record(box)
    assert (code, said) == (
        0,
        [
            "120 of 120 answers, 360 tokens, 0 cut at the limit; prompts 120 s, answers 12 s, 20.0 tokens a second"
        ],
    )
    asked = [(row["prompt_id"], row["effort"]) for row in _rows(box)]
    assert asked == [(f"q-{n:02}", effort) for effort in ("low", "high") for n in range(60)]
    assert _none_runs(box)


def _end_at(process: subprocess.Popen[str], box: Path, started: int) -> tuple[int, str]:
    """Ends the script with SIGTERM once `started` programs of it run; its exit code and words."""
    for _ in range(300):
        if (box / "ckpt/pids").exists() and len((box / "ckpt/pids").read_text().split()) == started:
            break
        time.sleep(0.1)
    process.send_signal(signal.SIGTERM)
    said, _ = process.communicate(timeout=60)
    return process.returncode, said


def test_the_end_of_the_hold_ends_every_stage(box: Path) -> None:
    """In the middle of the second answer: the first one stays, and no stage keeps the memory."""
    (box / "ckpt/slow").touch()
    ckpt = str(box / "ckpt")
    words = ["--program", str(box / "ragon-mac-stage"), "--ckpt", ckpt, ckpt, ckpt]
    words += ["--prompts", str(box / "prompts.jsonl"), "--out", str(box / "answers.jsonl")]
    script = [sys.executable, str(SCRIPTS / "advisor_stage_answers.py"), *words]
    with subprocess.Popen(script, stdout=subprocess.PIPE, text=True) as process:
        assert _end_at(process, box, 3) == (2, "Stopped: run the same command again.\n")
    assert _none_runs(box)
    assert len(_rows(box)) == 1


def test_the_program_that_the_gate_asks_ends_with_it(box: Path) -> None:
    """The gate asks through `ask` and starts no stage of its own."""
    asking = f"echo $$ >> {box}/ckpt/pids; exec sleep 100"
    code = (
        f"import sys; sys.path.insert(0, {str(SCRIPTS)!r})\n"
        "from pathlib import Path; from advisor_stage_answers import ask\n"
        "from advisor_answer_record import AnswerRecord\n"
        f"record = AnswerRecord(Path({str(box / 'none')!r}), {{}}, [])\n"
        f"ask({{('q', 'low'): '{{}}'}}, record, lambda *_: ['sh', '-c', {asking!r}])"
    )
    with subprocess.Popen(
        [sys.executable, "-c", code], stdout=subprocess.PIPE, text=True
    ) as process:
        assert _end_at(process, box, 1) == (2, "Stopped: run the same command again.\n")
    assert _none_runs(box)


def test_answers_of_another_run_are_not_continued(box: Path) -> None:
    """The questions and the weights are the same: only the program sees its own build."""
    assert _record(box, "--minutes", "0")[0] == 2
    other = _rows(box)[0] | {"run": RUN | {"build": "a" * 64}}
    (box / "answers.jsonl").write_text(json.dumps(other) + "\n")
    record = json.loads(_record_file(box).read_text())
    record["answers"]["sha256"] = hashlib.sha256((box / "answers.jsonl").read_bytes()).hexdigest()
    _record_file(box).write_text(json.dumps(record))
    code, said = _record(box)
    assert code == 2
    assert said[0] == "The stage program ended with exit code 5."
    assert _rows(box) == [other]
    assert _none_runs(box)


@pytest.mark.parametrize("stage", [0, 1, 2])
def test_a_weight_file_with_other_bytes_is_refused(box: Path, stage: int) -> None:
    """The name, the length, the time, the config and the index stay as they were."""
    folders = [box / f"stage{at}" for at in range(3)]
    for folder in folders:
        shutil.copytree(box / "ckpt", folder)
    named = ["--ckpt", *map(str, folders)]
    assert _record(box, *named, "--minutes", "0")[0] == 2
    given = (box / "answers.jsonl").read_bytes()
    shard = folders[stage] / "model-2.safetensors"
    was = shard.stat()
    shard.write_bytes(b"weights 3")
    os.utime(shard, ns=(was.st_atime_ns, was.st_mtime_ns))
    assert (shard.stat().st_size, shard.stat().st_mtime_ns) == (was.st_size, was.st_mtime_ns)
    code, said = _record(box, *named)
    assert (code, (box / "answers.jsonl").read_bytes() == given) == (2, True), said
    assert said[-1].startswith(f"stage {stage} has other weights than the answers in ")
    assert said[-1].endswith("model-2.safetensors")


@pytest.mark.parametrize("fault", ["text", "one more", "no record", "one row"])
def test_answers_to_other_questions_are_not_continued(box: Path, fault: str) -> None:
    """Nothing is written and no stage starts."""
    assert _record(box, "--minutes", "0")[0] == 2
    questions = (box / "prompts.jsonl").read_text().splitlines()
    if fault == "text":  # q-00 is answered at low effort already
        questions[0] = json.dumps(
            {"id": "q-00", "messages": [{"role": "user", "content": "other"}]}
        )
    elif fault == "one more":
        questions[59] = json.dumps({"id": "q-60", "messages": []})
    elif fault == "no record":
        _record_file(box).unlink()
    else:
        (box / "answers.jsonl").write_text(json.dumps(_rows(box)[0] | {"ids": [1, 2, 4]}) + "\n")
    (box / "prompts.jsonl").write_text("\n".join(questions) + "\n")
    given = (box / "answers.jsonl").read_bytes()
    (box / "ckpt/pids").unlink()
    code, said = _record(box)
    assert (code, (box / "answers.jsonl").read_bytes() == given) == (2, True)
    assert said[-1].endswith(
        {
            "text": "question q-00 is not the one that " + str(box / "answers.jsonl") + " answers",
            "one more": "question q-59 is not the one that "
            + str(box / "answers.jsonl")
            + " answers",
            "no record": "what it was made with is unknown",
            "one row": "was changed by something else than its own run",
        }[fault]
    )
    assert not (box / "ckpt/pids").exists()


@pytest.mark.parametrize("recorded", [0, 1, 119])
@pytest.mark.parametrize("cut", [False, True])
def test_an_answer_that_the_record_does_not_count_is_made_again(
    box: Path, recorded: int, cut: bool
) -> None:
    """A stop between an answer and its record: nothing proves which weights gave that answer."""
    assert _record(box)[0] == 0
    lines = (box / "answers.jsonl").read_bytes().splitlines(keepends=True)
    kept = b"".join(lines[:recorded])
    other = json.dumps(json.loads(lines[recorded]) | {"ids": [9, 9, 9]}).encode() + b"\n"
    (box / "answers.jsonl").write_bytes(kept + (other[:40] if cut else other))
    record = json.loads(_record_file(box).read_text())
    record["answers"] = {"count": recorded, "sha256": hashlib.sha256(kept).hexdigest()}
    _record_file(box).write_text(json.dumps(record))
    code, said = _record(box, "--minutes", "0")
    assert code == (0 if recorded == 119 else 2), said
    assert "its record does not count the last answer" in said[0]
    assert (box / "answers.jsonl").read_bytes() == b"".join(lines[: recorded + 1])
    data = (box / "answers.jsonl").read_bytes()
    assert json.loads(_record_file(box).read_text())["answers"] == {
        "count": recorded + 1,
        "sha256": hashlib.sha256(data).hexdigest(),
    }


@pytest.mark.parametrize("fault", ["two more", "weights", "question"])
def test_nothing_is_cut_from_answers_that_are_refused(box: Path, fault: str) -> None:
    assert _record(box, "--minutes", "0")[0] == 2
    line = (box / "answers.jsonl").read_bytes()
    more = [json.dumps(_rows(box)[0] | {"prompt_id": f"q-0{n}"}).encode() + b"\n" for n in (1, 2)]
    given = line + b"".join(more[: 2 if fault == "two more" else 1])
    (box / "answers.jsonl").write_bytes(given)
    if fault == "weights":
        (box / "ckpt/model-2.safetensors").write_bytes(b"weights 3")
    elif fault == "question":
        questions = (box / "prompts.jsonl").read_text()
        (box / "prompts.jsonl").write_text(
            questions.replace('"q-59", "messages"', '"q-59",  "messages"')
        )
    was = _record_file(box).read_bytes()
    assert _record(box)[0] == 2
    assert (box / "answers.jsonl").read_bytes() == given
    assert _record_file(box).read_bytes() == was


def test_a_stage_that_does_not_load_is_said_and_nothing_stays(box: Path) -> None:
    (box / "other").mkdir()
    (box / "other/broken").touch()
    (box / "other/model-1.safetensors").write_bytes(b"weights 1")
    ckpt = str(box / "ckpt")
    code, said = _record(box, "--ckpt", ckpt, str(box / "other"), ckpt)
    assert (code, said) == (2, ["stage 1 ended with 1: refused: 5996 MB short"])
    assert not (box / "answers.jsonl").exists()
    assert _none_runs(box)


@pytest.mark.parametrize(
    ("missing", "said"),
    [
        ("ckpt/generation_config.json", "answers would not end at the end of a turn"),
        ("ckpt/model-*.safetensors", "has no *.safetensors file"),
        ("question", "there are 59 questions, not 60"),
    ],
)
def test_what_would_waste_the_night_is_refused_first(box: Path, missing: str, said: str) -> None:
    if missing == "question":
        lines = (box / "prompts.jsonl").read_text().splitlines(keepends=True)
        (box / "prompts.jsonl").write_text("".join(lines[1:]))
    else:
        for path in box.glob(missing):
            path.unlink()
    code, lines = _record(box)
    assert code == 2
    assert lines[-1].endswith(said)
    assert not (box / "ckpt/pids").exists()


@pytest.mark.parametrize("text", ["{}", '{"eos_token_id": null}', '{"eos_token_id": 248044}'])
def test_a_stop_set_without_the_end_of_a_turn_is_refused_first(box: Path, text: str) -> None:
    """The file is there, but <|im_end|> is not in it: the program would write past the end of its answer."""
    (box / "ckpt/generation_config.json").write_text(text)
    code, lines = _record(box)
    assert code == 2
    assert lines[-1].endswith("answers would not end at the end of a turn")
    assert not (box / "ckpt/pids").exists()


@pytest.mark.parametrize(
    "text",
    ['{"eos_token_id": 248046}', '{"text_config": {"eos_token_id": [248046, 248044]}}'],
)
def test_one_stop_token_that_ends_a_turn_is_enough(box: Path, text: str) -> None:
    """The program reads both spellings of the file."""
    (box / "ckpt/generation_config.json").write_text(text)
    assert _record(box, "--minutes", "0")[0] == 2
    assert len(_rows(box)) == 1


def test_a_top_level_stop_token_hides_the_one_of_text_config(box: Path) -> None:
    text = '{"eos_token_id": 248044, "text_config": {"eos_token_id": 248046}}'
    (box / "ckpt/generation_config.json").write_text(text)
    assert _record(box)[0] == 2
    assert not (box / "ckpt/pids").exists()


def test_earlier_answers_without_the_end_of_a_turn_start_no_stage(box: Path) -> None:
    """The folder is right by now, but the answers of the block before are not: refused before any load."""
    assert _record(box, "--minutes", "0")[0] == 2
    rows = [row | {"run": row["run"] | {"stop": [248044]}} for row in _rows(box)]
    data = "".join(json.dumps(row) + "\n" for row in rows).encode()
    (box / "answers.jsonl").write_bytes(data)
    record = json.loads(_record_file(box).read_text())
    record["answers"] = {"count": len(rows), "sha256": hashlib.sha256(data).hexdigest()}
    _record_file(box).write_text(json.dumps(record))
    (box / "ckpt/pids").unlink()
    code, said = _record(box)
    assert code == 2
    assert said[-1].endswith("answers would not end at the end of a turn")
    assert not (box / "ckpt/pids").exists()
    assert (box / "answers.jsonl").read_bytes() == data


def test_stages_that_run_elsewhere_are_asked(box: Path) -> None:
    """Three Macs without a setup: this Mac has stage 0 alone and starts nothing else."""
    for name in ("key", "key.pub"):
        (box / name).write_text("ssh-ed25519 AAAA")
    program, ckpt = str(box / "ragon-mac-stage"), str(box / "ckpt")
    last = [program, "--stage", "2", "--ckpt", ckpt, "--listen", "127.0.0.1:0"]
    last += ["--link-key", str(box / "key"), "--link-peers", str(box / "key.pub")]
    with subprocess.Popen(
        last, stderr=subprocess.PIPE, text=True, env={**os.environ, "RAGON_ADVISOR_MAC_CHAIN": "1"}
    ) as stage:
        try:
            assert stage.stderr is not None
            peer = f"127.0.0.1:{stage.stderr.readline().split()[-1]}"
            link = ["--link-key", str(box / "key"), "--link-peers", str(box / "key.pub")]
            asked = ("--ckpt", ckpt, "--peer", peer, *link)
            code, said = _record(box, *asked)
            assert (code, "answers.jsonl.stage1.json is not there" in said[-1]) == (2, True)
            lists = [box / f"answers.jsonl.stage{far}.json" for far in (1, 2)]
            for path in lists:
                path.write_text(json.dumps(_hashed(box / "ckpt")))
            code, said = _record(box, *asked)
            assert not any(path.exists() for path in lists)  # the next block needs new ones
        finally:
            stage.kill()
    assert (code, len(_rows(box))) == (0, 120), said
    assert json.loads(_record_file(box).read_text())["weights"] == [_hashed(box / "ckpt")] * 3
    assert len((box / "ckpt/pids").read_text().split()) == 1


def test_the_hashes_are_of_the_checkpoints_own_template(tmp_path: Path) -> None:
    """At `high` the template hears its own word, xhigh, and a hash of another model is replaced."""
    import hashlib

    from tokenizers import Tokenizer
    from tokenizers.models import WordLevel
    from tokenizers.pre_tokenizers import Whitespace

    words_of = {
        word: at for at, word in enumerate(("[UNK]", "low", "xhigh", "high", "one", "two", "é"))
    }
    tokenizer = Tokenizer(WordLevel(words_of, unk_token="[UNK]"))
    tokenizer.pre_tokenizer = Whitespace()
    tokenizer.save(str(tmp_path / "tokenizer.json"))
    (tmp_path / "chat_template.jinja").write_text(
        "{{ reasoning_effort }} {{ messages[0].content }}{% if tools %} {{ tools[0] | tojson }}{% endif %}"
    )
    questions = [
        {"id": "a", "messages": [{"role": "user", "content": "one"}], "render": {"low": {"ids_sha256": "0"}}},
        {"id": "b", "messages": [{"role": "user", "content": "two"}], "tools": [{"name": "é"}]},
    ]  # fmt: skip
    (tmp_path / "in.jsonl").write_text("".join(json.dumps(each) + "\n" for each in questions))
    words = ["--questions", str(tmp_path / "in.jsonl"), "--model", str(tmp_path)]
    script = str(SCRIPTS / "advisor_gate_prompts.py")
    subprocess.run(
        [sys.executable, script, *words, "--out", str(tmp_path / "out.jsonl")],
        check=True,
        timeout=60,
    )
    made = [json.loads(line) for line in (tmp_path / "out.jsonl").read_text().splitlines()]
    for question, text in zip(made, ("{} one", '{} two {{"name": "é"}}'), strict=True):
        for effort, word in (("low", "low"), ("high", "xhigh")):
            ids = tokenizer.encode(text.format(word), add_special_tokens=False).ids
            digest = hashlib.sha256(json.dumps(ids).encode()).hexdigest()
            assert question["render"][effort] == {"n_tokens": len(ids), "ids_sha256": digest}
    assert [each["messages"] for each in made] == [each["messages"] for each in questions]
