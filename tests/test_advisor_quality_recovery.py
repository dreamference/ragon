"""Quality-night review controls using isolated stage processes and recorded answers."""

import json
import os
import subprocess
import sys
import time

import pytest
import test_advisor_quality_run as run_fixture
import test_advisor_quality_spark as spark_fixture
from test_advisor_quality_controls import added
from test_advisor_quality_run import Kit, dump, last, records

fcntl = pytest.importorskip("fcntl")
copy, whole, pair = run_fixture.copy, run_fixture.whole, spark_fixture.pair
pytestmark = run_fixture.pytestmark


def test_second_file_must_repeat_original(copy):
    refs = copy.home / "refs/night.jsonl"
    rows = records.rows(refs)
    dump(refs, rows[:385])
    more = copy.home / "refs/more"
    more.mkdir(exist_ok=True)
    dump(more / "a.jsonl", rows[375:450])
    dump(more / "b.jsonl", rows[440:])
    copy.reseal()
    rc, out = copy("verdict", "night")
    assert rc == 1, (rc, last(out))


def test_stop_before_last_token(copy):
    def edit(rows):
        r = rows[-1]
        for field in ("ids", "digests", "gaps"):
            r[field].insert(0, r[field][-1])
        return rows

    rc, out = added(copy, edit)
    assert rc == 1, (rc, last(out))


@pytest.mark.parametrize(
    "row",
    [
        {},
        {"what": "pack", "block": [], "lists": [None, None]},
        {"what": "end", "block": "gate-1", "lists": [[], None]},
    ],
)
def test_damage_to_ledger_structure(copy, row):
    path = copy.home / "records/ledger.jsonl"
    with path.open("ab") as f:
        f.write(json.dumps(row).encode() + b"\n")
    rc, out = copy("verdict", "night")
    assert rc == 1 and last(out) == "FAIL" and "ledger.jsonl: line" in out, out


def test_new_failed_pack_invalidates_old(tmp_path):
    k = Kit(tmp_path).make().started()
    p = tmp_path / "bin/ssh"
    first, *rest = p.read_text().splitlines()
    p.write_text(
        "\n".join(
            [first, "import sys", "if 'pack' in sys.argv and 'bad' in sys.argv: sys.exit(1)", *rest]
        )
    )
    assert k("pack", "bad")[0] == 1
    rc, out = k("block", "gate-1", "gate")
    assert not list(tmp_path.glob("box*/records/gate-1/*/program.log")), (rc, last(out))


def test_remote_answers_untouched_under_foreign_lock(pair):
    remote = pair.root / "spark0/quality/answers.jsonl"
    remote.write_bytes(b'{"prompt_id":')
    with (pair.root / "spark0/.ling-gpu.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        rc, out = pair.run(0.01)
        assert rc == 75 and remote.read_bytes() == b'{"prompt_id":', (rc, out)


def test_previous_off_state_does_not_override_server_true(pair):
    box = pair.root / "spark1"
    server = box / "server"
    path = pair.home / "spark.json"
    try:
        server.unlink()
        cfg = json.loads(path.read_text())
        cfg["boxes"][1]["server"] = False
        path.write_text(json.dumps(cfg))
        assert pair("ship")[0] == 0
        assert pair.run()[0] == 0
        for p in (pair.home / "spark/answers.jsonl", pair.root / "spark0/quality/answers.jsonl"):
            p.unlink()
        cfg["boxes"][1]["server"] = True
        path.write_text(json.dumps(cfg))
        assert pair("ship")[0] == 0
        rc, out = pair.run(0.7)
        assert rc != 0, (rc, last(out))
    finally:
        server.touch()
        pair.seen.clear()


def test_add_preserves_rejection(pair):
    remote = pair.root / "spark0/quality/answers.jsonl"
    rows = list(pair.rows.values())
    dump(remote, [*rows, rows[-1] | {"run": {"build": "different"}}])
    rc, out = pair.run()
    assert rc == 1 and "WRONG" in out
    rc, out = pair("add")
    assert rc == 1, (rc, last(out))


def test_idle_requires_successful_observations(pair):
    pair.script(pair.root / "bin/ss", "#!/bin/sh\nexit 1\n")
    rc, out = pair.run(0.7)
    assert not pair.asked(), (rc, len(pair.asked()), last(out))


def test_single_failed_recovery_is_terminal(pair):
    admin = pair.root / "spark1/.local/bin/ragon-admin"
    shebang, *rest = admin.read_text().splitlines()
    admin.write_text(
        "\n".join(
            [
                shebang,
                """if [ "$2" = start ]; then echo try >> ~/tries; [ "$(wc -l < ~/tries)" -le 4 ] && exit 1; fi""",
                *rest,
            ]
        )
    )
    rc, out = pair.run()
    tries = (pair.root / "spark1/tries").read_text().count("try")
    server = pair.root / "spark1/server"
    left_down = not server.exists()
    server.touch()  # the watcher runs until the teardown and would see the stopped server again
    pair.seen.clear()
    time.sleep(0.1)  # the watcher looks again before the teardown
    assert tries == 4 and rc == 1 and left_down, (tries, rc, left_down, last(out))


def test_box_log_while_controller_waits_for_peer(pair):
    prog = pair.home / "spark/ragon-glm53-pair"
    script = prog.read_text()
    needle = 'time.sleep(act.get("lives", 10**6))'
    prog.write_text(
        script.replace(needle, 'time.sleep(0.12)\n    say("stage 1 diagnostic")\n    ' + needle)
    )
    pair.reseal()
    assert pair("ship")[0] == 0
    pair.act(each=0.01)
    rc, out = pair.run()
    assert rc == 0, (rc, last(out))


def test_wrong_counter_header(copy):
    def edit(rows):
        rows[0]["row"] = '"date","space","temperature","threads"'
        return rows

    copy.edit("night-1", 1, "memory.jsonl", edit)
    rc, out = copy("verdict", "night")
    assert rc != 0, (rc, last(out))


@pytest.mark.parametrize("bad_digest", [None, "", "0", "z" * 16])
def test_digest_values_must_exist(copy, bad_digest):
    rows = records.rows(copy.home / "refs/night.jsonl")
    dump(copy.home / "refs/night.jsonl", rows[:385])
    more = copy.home / "refs/more"
    more.mkdir(exist_ok=True)
    rows[-1]["digests"] = [bad_digest] * len(rows[-1]["ids"])
    dump(more / "later.jsonl", rows[375:])
    copy.reseal()
    rc, out = copy("verdict", "night")
    assert rc == 1, (rc, last(out))


def test_finish_preserves_read_only_observers(pair):
    home = pair.root / "spark0/quality"
    # Each harmless reader has its own process group and no connection to the hold.
    readers = [
        subprocess.Popen(
            ["tail", "-f", home / name],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        for name in ("prod.sh", "ragon-glm53-pair")
    ]
    try:
        assert pair.run()[0] == 0
        assert [p.poll() for p in readers] == [None, None], (
            "unrelated file readers were killed: " + str([p.returncode for p in readers])
        )
    finally:
        for p in readers:
            p.terminate()
            p.wait()


def test_emergency_restore_when_local_measurement_file_is_lost(pair):
    home = pair.root / "spark0"
    env = {
        **os.environ,
        "PATH": str(pair.root / "bin") + ":" + os.environ["PATH"],
        "HOME": str(home),
    }
    prod = home / "quality/prod.sh"
    server = home / "server"
    try:
        # State left for the documented restore entry point by a simultaneously lost guard and worker.
        (home / "quality/hold.json").write_text('{"stage":0}')
        with (home / ".ling-gpu.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            assert (
                subprocess.run(["bash", prod, "stop"], env=env, capture_output=True).returncode == 0
            )
        assert not server.exists()
        (pair.home / "refs/gold.json").unlink()
        rc, out = pair("restore")
        assert server.exists(), (rc, out.strip())
    finally:
        server.touch()
        pair.seen.clear()


def test_offline_box_does_not_delay_other_restoration(pair):
    home = pair.root / "spark1"
    server = home / "server"
    env = {
        **os.environ,
        "PATH": str(pair.root / "bin") + ":" + os.environ["PATH"],
        "HOME": str(home),
    }
    try:
        (home / "quality/hold.json").write_text('{"stage":1}')
        with (home / ".ling-gpu.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            assert (
                subprocess.run(
                    ["bash", home / "quality/prod.sh", "stop"], env=env, capture_output=True
                ).returncode
                == 0
            )
        ssh = pair.root / "bin/ssh"
        s = ssh.read_text().replace(
            'if (root / "down").exists():',
            'if words[0]=="spark0": sys.exit(255)\nif (root / "down").exists():',
        )
        ssh.write_text(s)
        argv = [
            sys.executable,
            "-c",
            "import spark,time; spark.Pair().restore((0,1),time.time()+7)",
        ]
        driver = subprocess.Popen(argv, cwd=pair.home, env=env, stdout=subprocess.DEVNULL)
        try:
            end = time.monotonic() + 4
            while not server.exists() and time.monotonic() < end:
                time.sleep(0.05)
            early = server.exists()
            driver.wait(timeout=20)
            assert early, "reachable stage still down while controller retries offline stage"
        finally:
            driver.kill()
    finally:
        server.touch()
        pair.seen.clear()


def test_pack_repair_in_the_documented_folder(tmp_path):
    k = Kit(tmp_path).make()
    k.good("ship")
    f = tmp_path / "box1/pack/stage-1.bin"
    good = f.read_bytes()
    f.write_bytes(b"bad")
    assert k("pack", "first")[0] == 1
    assert k("block", "gate-1", "gate")[0] != 0
    f.write_bytes(good)
    k.good("pack", "fixed")
    rc, out = k("block", "gate-1", "gate")
    assert rc == 0, (rc, last(out))


def test_add_recovers_after_interrupted_manifest_write(pair):
    remote = pair.root / "spark0/quality/answers.jsonl"
    dump(remote, list(pair.rows.values()))
    assert pair.run()[0] == 0
    blocked = pair.home / "MANIFEST.new"
    blocked.mkdir()
    assert pair("add")[0] != 0
    blocked.rmdir()
    rc, out = pair("add")
    assert rc == 0, (rc, last(out))


def test_stale_windows_acquisition_cannot_rewrite_another_blocks_list(tmp_path):
    kit = Kit(tmp_path).make().started()
    kit.good("block", "gate-1", "gate")
    box = kit.root / "box0"
    report = box / "records/gate-1/0/list.json"
    original = report.read_bytes()
    token = "1" * 32
    order = json.loads(next(box.glob("gate-1.*.order.json")).read_text())
    assert order["hold"] != token
    (box / f"gate-1.{token}.order.json").write_text(json.dumps(order | {"hold": token}))
    for entry in report.parent.iterdir():
        os.utime(entry, (1, 1))
    mark = subprocess.run(
        [sys.executable, box / "stage.py", "mark", "0", "gate-1", token],
        capture_output=True,
        text=True,
    )
    assert report.read_bytes() == original
    assert mark.returncode == 1 and mark.stdout.strip() == "list", mark
