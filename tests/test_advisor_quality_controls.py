"""The faults that the review of the packed pair's quality run found: none may end in PASS or start a half."""

import hashlib
import json
import os
import signal
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

import pytest
from test_advisor_quality_run import (  # noqa: F401 - copy and whole are fixtures
    GATE,
    NIGHT,
    Kit,
    copy,
    dump,
    last,
    pytestmark,
    records,
    spark,
    text,
    whole,
)


def added(kit: Kit, change: Callable[[list[dict]], list[dict]]) -> tuple[int, str]:
    """The night's verdict when 385 answers are recorded and the rest comes in a later file that `change` made."""
    refs = kit.home / "refs/night.jsonl"
    lines = records.rows(refs)
    dump(refs, lines[:385])
    (kit.home / "refs/more").mkdir(exist_ok=True)
    dump(kit.home / "refs/more/later.jsonl", change(lines[375:]))
    kit.reseal()
    return kit("verdict", "night")


def _cut_stop(lines: list[dict]) -> list[dict]:
    lines[-1] |= {k: lines[-1][k][:-1] for k in ("ids", "digests", "gaps")}
    return lines


ROWS: dict[str, tuple[Callable[[list[dict]], list[dict]], str]] = {
    "a question of no set": (
        lambda a: [*a, spark("foreign high", text("B"))],
        "foreign high: not a question of this set",
    ),
    "a second row of another program before the good one": (
        lambda a: [*a[:50], a[50] | {"run": {"build": "foreign"}}, *a[50:]],
        "another program or other options",
    ),
    "the same row twice": (lambda a: [*a, a[-1]], "is there twice"),
    "a stop without its stop token": (_cut_stop, "the end 'stop' after"),
    "a digest too few": (
        lambda a: [*a[:-1], a[-1] | {"digests": a[-1]["digests"][:-1]}],
        "not one digest for each token",
    ),
    "a limit that was not reached": (
        lambda a: [*a[:-1], a[-1] | {"end": "max_new"}],
        "the end 'max_new' after",
    ),
    "a gap too few": (lambda a: [*a[:-1], a[-1] | {"gaps": []}], "not one gap for each token"),
    "a row that is no answer": (lambda a: [*a, {"error": "x"}], "cannot be read"),
}


@pytest.mark.parametrize("name", ROWS)
def test_every_row_of_a_later_reference_is_checked(copy: Kit, name: str) -> None:  # noqa: F811
    change, words = ROWS[name]
    code, said = added(copy, change)
    assert (code, last(said)) == (1, "FAIL"), said
    assert words in said


def test_a_missing_reference_row_keeps_the_night_open(copy: Kit) -> None:  # noqa: F811
    """The other side of the control above, true before and after: a row that is not there is no fault."""
    code, said = added(copy, lambda lines: lines[:-1])
    assert (code, last(said)) == (2, "OPEN"), said


@pytest.mark.parametrize("field", ["max_new", "tokens"])
def test_the_question_that_was_sent_is_the_sealed_one(tmp_path: Path, field: str) -> None:
    kit = Kit(tmp_path).make().started()
    path = tmp_path / "box0/night.jsonl"
    other = {"max_new": 64, "tokens": [1, 2]}[field]
    dump(path, [row | {field: other} for row in records.rows(path)])
    kit("block", "gate-1", "gate")
    kit("block", "night-1", "night")
    kit("pack", "after")
    code, said = kit("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert f"{NIGHT[0]}: not the sealed question" in said


def unusable(row: str) -> Callable[[list[dict]], list[dict]]:
    return lambda lines: [lines[0], *({**line, "row": row} for line in lines[1:])]


@pytest.mark.parametrize("stage", [0, 1])
@pytest.mark.parametrize(
    "row", ['"d","nan","nan","nan"', '"d","1","inf","1"', '"d"," "," "," "', '"d","1","-1","1"']
)
def test_samples_without_a_number_are_no_samples(copy: Kit, stage: int, row: str) -> None:  # noqa: F811
    copy.edit("night-1", stage, "memory.jsonl", unusable(row))
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (2, "OPEN"), said
    assert f"night-1: stage {stage}: the memory samples do not reach" in said


def test_another_block_does_not_lend_its_memory_samples(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    kit.act(0, lost_at=2)
    kit.good("block", "gate-1", "gate")
    kit.act(0)
    kit.good("block", "gate-2", "gate")
    kit.good("pack", "after")
    kit.edit("gate-2", 0, "memory.jsonl", unusable('"d","","",""'))
    code, said = kit("verdict", "gate")
    assert (code, last(said)) == (2, "OPEN"), said
    assert "gate-2: stage 0: the memory samples do not reach" in said


def test_a_torn_ledger_is_named_and_its_whole_lines_stand(copy: Kit) -> None:  # noqa: F811
    path = copy.home / "records/ledger.jsonl"
    good = path.read_bytes()
    path.write_bytes(good + b'{"what":')
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (2, "OPEN"), said
    assert "the last line of ledger.jsonl is cut" in said
    code, said = copy("mend")
    assert code == 0, said
    assert path.read_bytes() == good
    assert (copy.home / "records/ledger.torn").read_bytes() == b'{"what":\n'
    assert last(copy("verdict", "night")[1]) == "PASS"


def test_a_ledger_with_a_damaged_line_inside_is_a_fault(copy: Kit) -> None:  # noqa: F811
    path = copy.home / "records/ledger.jsonl"
    first, rest = path.read_text().split("\n", 1)
    path.write_text(first[:9] + "\n" + rest)
    code, said = copy("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "ledger.jsonl: line 1 cannot be read" in said


@pytest.mark.parametrize("stage", [0, 1])
def test_a_bad_pack_reading_starts_neither_half(tmp_path: Path, stage: int) -> None:
    kit = Kit(tmp_path).make()
    kit.good("ship")
    (tmp_path / f"box{stage}/pack/stage-{stage}.bin").write_text("wrong")
    first = kit("pack", "before")
    code, said = kit("block", "gate-1", "gate")
    assert not list(tmp_path.glob("box*/records/gate-1/*/program.log")), said
    assert (first[0], code) == (1, 1), said
    assert f"stage {stage} is not the pack: ['stage-{stage}.bin']" in first[1]


@pytest.mark.parametrize("slow", ["scp", "ssh run"])
def test_a_slow_link_starts_no_half_after_its_time(tmp_path: Path, slow: str) -> None:
    """The hold has 3 seconds for work; the way to the boxes takes longer."""
    kit = Kit(tmp_path).make().started()
    kit.facts(hold_s=183.5, last_question_s=0.1)
    kit.good("ship")
    program = tmp_path / "bin" / slow.split()[0]
    words = program.read_text().splitlines()
    wait = (
        "import sys, time\n"
        + ("if 'run' in sys.argv:\n    " if "run" in slow else "")
        + "time.sleep(5)"
    )
    program.write_text("\n".join([words[0], wait, *words[1:]]))
    began = time.monotonic()
    said = kit("block", "gate-1", "gate")[1]
    assert not list(tmp_path.glob("box*/records/gate-1/*/program.log")), said
    assert time.monotonic() - began < 60
    assert not list(tmp_path.glob("box*/lane")), "a lock was left"


def test_a_call_that_hangs_ends_with_the_hold(tmp_path: Path) -> None:
    """The hold has 15 seconds before its locks go back; the calls to both boxes say nothing for ever."""
    kit = Kit(tmp_path).make().started()
    kit.facts(hold_s=75)
    kit.good("ship")
    program = tmp_path / "bin/ssh"
    first, *words = program.read_text().splitlines()
    hang = "import sys, time\nif 'run' in sys.argv:\n    time.sleep(1000)"
    program.write_text("\n".join([first, hang, *words]))
    began = time.monotonic()
    kit("block", "gate-1", "gate")
    assert 10 < time.monotonic() - began < 75
    assert not list(tmp_path.glob("box*/lane")), "a lock was left"


def test_a_box_starts_nothing_without_the_lock_of_the_block(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    box = tmp_path / "box0"
    order = {"block": "gate-1", "run": "r", "hold": "h", "set": "gate", "ask": GATE}
    (box / "gate-1.order.json").write_text(json.dumps(order))
    (box / "lane").mkdir()
    (box / "lane/label.txt").write_text("somebody else")
    words = [sys.executable, box / "stage.py", "run", "0", "gate-1", "0"]
    done = subprocess.run(words, capture_output=True, text=True, timeout=100, check=False)
    assert done.returncode == 1 and "nothing was started" in done.stdout, done.stdout + done.stderr
    assert not (box / "records/gate-1").exists()
    assert (box / "lane/label.txt").read_text() == "somebody else"
    assert kit("verdict", "gate")[0] == 2


def test_a_pack_reading_that_did_not_arrive_starts_nothing(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    kit.good("pack", "again")
    (kit.home / "records/pack-again/0/pack.json").unlink()
    code, said = kit("block", "gate-1", "gate")
    assert code == 1 and "the last reading of the pack did not arrive whole" in said, said
    assert not list(tmp_path.glob("box*/records/gate-1"))
    kit.good("fetch", "pack-again")
    kit.good("block", "gate-1", "gate")


def test_the_boxes_end_a_block_and_give_their_locks_back_without_the_host(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    kit.facts(hold_s=186, last_question_s=1)
    kit.good("ship")
    kit.act(0, hangs_at=5)
    env = {**os.environ, "PATH": f"{tmp_path / 'bin'}{os.pathsep}{os.environ['PATH']}"}
    words = [sys.executable, kit.home / "run.py", "block", "gate-1", "gate"]
    asked = tmp_path / "box0/records/gate-1/0/lines.jsonl"
    with subprocess.Popen(words, env=env, stdout=subprocess.DEVNULL) as host:
        while not asked.exists() or asked.read_text().count('"ask"') < 6:
            assert host.poll() is None
            time.sleep(0.05)
        host.kill()
    assert len(list(tmp_path.glob("box*/lane"))) == 2
    end = time.monotonic() + 100
    while list(tmp_path.glob("box*/lane")):
        assert time.monotonic() < end, "a lock was left"
        time.sleep(0.2)
    kit.good("fetch", "gate-1")
    assert records.left(kit.home, "gate") == GATE[5:]


def test_both_verdicts_are_of_one_program(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    kit.good("block", "gate-1", "gate")
    kit.good("pack", "after-gate")
    assert last(kit.good("verdict", "gate")) == "PASS"
    for stage in (0, 1):
        engine = tmp_path / f"box{stage}/engine"
        engine.write_text(engine.read_text() + "\n# built again\n")
    boxes = json.loads((kit.home / "boxes.json").read_text())
    kit.write("boxes.json", boxes | {"program": hashlib.sha256(engine.read_bytes()).hexdigest()})
    kit.good("ship")
    kit("block", "night-1", "night")
    kit("pack", "after-night")
    code, said = kit("verdict", "night")
    assert (code, last(said)) == (1, "FAIL"), said
    assert "the gate does not pass with this program" in said


def test_a_night_without_its_gate_is_open(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make().started()
    kit.good("block", "night-1", "night")
    kit.good("pack", "after")
    code, said = kit("verdict", "night")
    assert (code, last(said)) == (2, "OPEN"), said
    assert f"answers so far: {{}}, {verdict_each()} wanted" in said


def verdict_each() -> dict[str, int]:
    return {effort: sum(name.endswith(effort) for name in GATE) for effort in ("low", "high")}


def test_windows_lanes_expire_during_order_transfer(tmp_path: Path) -> None:
    kit = Kit(tmp_path).make()
    expired = tmp_path / "expire-lanes"
    transfer = tmp_path / "transfer-started"
    release = tmp_path / "release-transfer"
    lease = kit.home / "lease.py"
    lease.write_text(
        lease.read_text().replace(
            "from pathlib import Path",
            f"""from pathlib import Path
from types import SimpleNamespace
real_time = time
def local_now():
    return real_time.monotonic() + (600 if Path({str(expired)!r}).exists() else 0)
time = SimpleNamespace(monotonic=local_now, time=real_time.time, sleep=real_time.sleep)
""",
        )
    )
    kit.reseal()
    kit.started()
    program = tmp_path / "bin/scp"
    first, *body = program.read_text().splitlines()
    program.write_text(
        "\n".join(
            [
                first,
                "import sys, time",
                "from pathlib import Path",
                "if any('.order.json' in x for x in sys.argv):",
                f"    Path({str(transfer)!r}).touch()",
                f"    while not Path({str(release)!r}).exists():",
                "        time.sleep(0.05)",
                *body,
            ]
        )
    )
    env = {**os.environ, "PATH": f"{tmp_path / 'bin'}{os.pathsep}{os.environ['PATH']}"}
    driver = subprocess.Popen(
        [sys.executable, kit.home / "run.py", "block", "gate-1", "gate"], env=env
    )
    end = time.monotonic() + 60
    try:
        try:
            while not transfer.exists():
                assert driver.poll() is None and time.monotonic() < end, "no order transfer"
                time.sleep(0.05)
            assert len(list(tmp_path.glob("box*/lane/label.txt"))) == 2
        finally:
            driver.kill()
            driver.wait(60)
        expired.touch()
        while list(tmp_path.glob("box*/lane")):
            assert time.monotonic() < end, "a lease survived local expiry"
            time.sleep(0.05)
    finally:
        release.touch()


@pytest.mark.parametrize("reason", ["missing engine", "full pipe"])
def test_windows_owner_reaps_children_before_release(tmp_path: Path, reason: str) -> None:
    kit = Kit(tmp_path).make()
    kit.facts(hold_s=185, sample_s=0.1, last_question_s=0.1)
    kit.good("ship")
    home = tmp_path / "box0"
    name = "gate-1"
    if reason == "full pipe":
        kit.script(
            home / "engine",
            """#!{python}
import json, time
print(json.dumps(dict(state="loaded")), flush=True)
print(json.dumps(dict(state="up")), flush=True)
time.sleep(240)
""",
        )
    else:
        (home / "engine").unlink()
    pid_file = tmp_path / "sampler.pid"
    kit.script(
        tmp_path / "bin/sampler",
        "#!{python}\nimport os, time\nfrom pathlib import Path\n"
        # In one step: the owner may end the sampler between opening the file and writing the number.
        f"part = Path({str(pid_file) + '.part'!r})\npart.write_text(str(os.getpid()))\n"
        f"part.replace({str(pid_file)!r})\ntime.sleep(240)\n",
    )
    dump(home / "gate.jsonl", [{"id": "large", "tokens": [12000] * 30000, "max_new": 4}])
    token = "1" * 32
    order = {"block": name, "set": "gate", "run": "r", "hold": token, "ask": ["large"]}
    # Exercise the historical stage and the owner-specific order with identical input.
    for order_file in (f"{name}.order.json", f"{name}.{token}.order.json"):
        (home / order_file).write_text(json.dumps(order))
    stage = [sys.executable, home / "stage.py"]
    subprocess.run([*stage, "lock", "0", f"quality-{name}", token], check=True, timeout=5)
    with subprocess.Popen([*stage, "run", "0", name, "0", token], start_new_session=True) as proc:
        try:
            proc.wait(timeout=15)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
    assert not (home / "lane").exists()
    if reason == "full pipe":
        assert '"ask": "large"' in (home / "records/gate-1/0/lines.jsonl").read_text()
        assert pid_file.exists()
    if pid_file.exists():
        with pytest.raises(ProcessLookupError):
            os.kill(int(pid_file.read_text()), 0)
