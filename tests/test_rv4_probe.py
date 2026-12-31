"""Reviewer probes for tracker #209 at bd61cdf9; also run on the kit of the second review (95741bfb)."""

import os
import shutil
import signal
import subprocess
import sys
import time

import pytest
import test_advisor_quality_run as rf
import test_advisor_quality_spark as sf

fcntl = pytest.importorskip("fcntl")
pytestmark = rf.pytestmark
kit, pair = rf.kit, sf.pair


def last(t):
    return (t.splitlines() or [""])[-1]


@pytest.mark.parametrize("tag", ["same", "new"])
def test_a_reading_refused_by_a_busy_lane_does_not_bar_the_verdict(kit, tag, monkeypatch):
    monkeypatch.setenv("PYTHONUNBUFFERED", "1")
    kit.facts(load_s=60, sample_s=2)
    kit.good("ship")
    for stage in (0, 1):
        kit.act(stage, wait_for_memory_sample=True)
    kit.good("block", "gate-1", "gate")
    lane = kit.root / "box1/lane"
    lane.mkdir()
    (lane / "label.txt").write_text("another-job")
    rc, out = kit("pack", "after")
    assert rc == 75, out
    shutil.rmtree(lane)
    f = kit("fetch", "pack-after")
    print("RV fetch", f[0], last(f[1]))
    rc, out = kit("pack", "after" if tag == "same" else "after-2")
    print("RV", tag, "tag:", rc, last(out))
    f = kit("fetch", "pack-after")
    m = kit("mend")
    print("RV fetch", f[0], last(f[1]), "mend", m[0])
    b = kit("block", "night-1", "night")
    p = kit("pack", "later")
    print("RV night block", b[0], "later pack", p[0])
    rc, out = kit("verdict", "gate")
    print("RV verdict", rc, out.splitlines()[-3:])
    assert last(out) == "PASS"


def test_a_stop_that_outlives_its_client_does_not_end_as_restored(pair):
    """The daemon completes a stop after its client dies. Use the real prod.sh delays."""
    pair.script(pair.root / "bin/sleep", '#!/bin/sh\nexec /bin/sleep "$1"\n')
    admin = pair.root / "spark0/.local/bin/ragon-admin"
    first, *rest = admin.read_text().splitlines()
    admin.write_text(
        "\n".join(
            [
                first,
                'if [ "$2" = stop ]; then touch ~/stopping; '
                'setsid /bin/sh -c "/bin/sleep 3; rm -f $HOME/server" >/dev/null 2>&1 < /dev/null & '
                "/bin/sleep 4; exit 0; fi",
                *rest,
            ]
        )
    )
    driver = pair.start("run", sf.booked(60))
    sf.until(lambda: (pair.root / "spark0/stopping").exists(), 40)
    _, worker = pair.holders(0)
    os.kill(driver.pid, signal.SIGSTOP)
    os.kill(worker, signal.SIGKILL)
    marker = pair.root / "spark0/quality/hold.json"
    try:
        sf.until(lambda: not marker.exists(), 90)
        time.sleep(5)
        up = (pair.root / "spark0/server").exists()
        print(
            "RV server up",
            up,
            "marker",
            marker.exists(),
            "lock free",
            pair.free(0),
            (pair.root / "spark0/quality/prod.log").read_text().splitlines()[-4:],
        )
    finally:
        os.kill(driver.pid, signal.SIGCONT)
        driver.terminate()
        driver.wait(200)
        (pair.root / "spark0/server").touch()
        pair.forget()
    assert up, "the marker is gone and the lock is free, but the server is down"


def test_verify_after_hold_keeps_explicit_recovery_pending(pair):
    home = pair.root / "spark0"
    box = home / "quality"
    assert pair("ship")[0] == 0
    env = dict(os.environ, HOME=str(home), PATH=str(pair.root / "bin") + ":" + os.environ["PATH"])
    with (home / ".ling-gpu.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        stop = subprocess.run(["bash", box / "prod.sh", "stop"], env=env, capture_output=True)
    try:
        assert stop.returncode == 0 and not (home / "server").exists()
        check = subprocess.run(
            [sys.executable, box / "spark_box.py", "verify", "1"],
            env=env,
            capture_output=True,
            text=True,
        )
        assert check.returncode == 1 and "not restored" in check.stdout
        assert (box / "hold.json").exists() and not (home / "server").exists()
    finally:
        assert pair("restore")[0] == 0
        pair.forget()


def test_hold_with_uninstalled_memory_guard(pair):
    pair.script(
        pair.root / "bin/systemctl",
        '#!/bin/sh\nif [ "$2" = is-active ]; then echo inactive; exit 4; fi\n',
    )
    assert pair.run()[0] == 0
    assert (pair.root / "spark0/quality/facts.before").read_text().endswith("psi-guard inactive\n")


def test_stop_client_itself_dies(pair):
    home = pair.root / "spark0"
    admin = home / ".local/bin/ragon-admin"
    # Keep the daemon request pending until the client and worker are both dead.
    orig = admin.read_text()
    admin.write_text(
        orig.replace(
            "#!/bin/bash",
            """#!/bin/bash
if [ "$2" = stop ]; then
    setsid sh -c '
        while [ ! -e "$HOME/deliver-stop" ]; do /bin/sleep 0.05; done
        rm -f "$HOME/server"
        touch "$HOME/stopped"
    ' </dev/null >/dev/null 2>&1 &
    touch ~/stopping
    kill -KILL "$$"
fi""",
        )
    )
    docker = pair.root / "bin/docker"
    docker.write_text(
        docker.read_text().replace(
            "#!/bin/bash",
            """#!/bin/bash
if [ "$1" = wait ] && [ -e "$HOME/stopping" ]; then
    touch ~/waiting-for-stop
    while [ ! -e "$HOME/stopped" ]; do /bin/sleep 0.05; done
    exit 0
fi""",
        )
    )
    driver = pair.start("run", sf.booked(60))
    try:
        sf.until(lambda: (home / "stopping").exists(), 60)
        os.kill(driver.pid, signal.SIGSTOP)
        _, worker = pair.holders(0)
        os.kill(worker, signal.SIGKILL)
        marker = home / "quality/hold.json"

        def waiting():
            assert marker.exists() and not pair.free(0), (
                "released before the daemon completed the stop"
            )
            return (home / "waiting-for-stop").exists()

        sf.until(waiting, 60)
        (home / "deliver-stop").touch()
        sf.until(lambda: (home / "stopped").exists(), 60)
        sf.until(lambda: not marker.exists(), 60)
        assert (home / "server").exists()
    finally:
        (home / "deliver-stop").touch()
        os.kill(driver.pid, signal.SIGCONT)
        driver.terminate()
        driver.wait(60)
        sf.until(lambda: (home / "stopped").exists(), 60)
        (home / "server").touch()
        pair.forget()
