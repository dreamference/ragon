#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac,linux scope=shared kit=none
# covers: Overlapping Night Shift runs and concurrent numbered report writers preserve every morning report and its notes.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4836 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source dreamference
mkdir -p "$fixture/home"
export HOME="$fixture/home"

py=
for candidate in python3.13 python3.12 python3.11 /opt/homebrew/bin/python3 /usr/local/bin/python3 python3; do
    if command -v "$candidate" >/dev/null 2>&1 &&
        "$candidate" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)' 2>/dev/null; then
        py=$candidate
        break
    fi
done
[[ -n $py ]] || {
    printf '%s\n' 'Python 3.11 or newer is required' >&2
    exit 1
}

PYTHONPATH="$fixture/source" "$py" - "$fixture" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/overlapping-reports.log"
import errno
import json
import subprocess
import sys
import time
from datetime import datetime, timedelta
from pathlib import Path
from threading import Barrier, Event, Lock, Thread, get_ident

from dreamference.night_shift import (
    NightShiftHost,
    NightShiftQueue,
    NightShiftRemote,
    NightShiftReport,
    NightShiftRunner,
    NightShiftSettings,
    night_shift_runner,
)

root = Path(sys.argv[1])
repo = root / "repo"
repo.mkdir()
for cmd in (
    ["git", "init", "-q"],
    ["git", "config", "user.name", "dgxcoder"],
    ["git", "config", "user.email", "dgxcoder@dreamference.ai"],
    ["git", "commit", "-q", "--allow-empty", "-m", "init"],
):
    subprocess.run(cmd, cwd=repo, check=True)

ragon_stub = root / "fake-ragon"
ragon_stub.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
ragon_stub.chmod(0o755)


def synchronize_absent_opens(reports_dir: Path):
    real_open = Path.open
    barrier = Barrier(2, timeout=10)
    lock = Lock()
    synced: set[int] = set()

    def wrapped(self: Path, *args, **kwargs):
        if self.parent != reports_dir:
            return real_open(self, *args, **kwargs)
        wait_here = False
        tid = get_ident()
        with lock:
            if tid not in synced and not self.exists():
                synced.add(tid)
                wait_here = True
        if wait_here:
            barrier.wait()
        return real_open(self, *args, **kwargs)

    Path.open = wrapped
    return real_open


# 1. Overlapping NightShiftRunner.run executions finishing on the same date.
night_dir = root / "night-overlap"
base_sha = subprocess.run(
    ["git", "rev-parse", "HEAD"], cwd=repo, check=True, capture_output=True, text=True
).stdout.strip()
(night_dir / "tasks").mkdir(parents=True, exist_ok=True)
(night_dir / "tasks" / "20261227-0100-loc.json").write_text(
    json.dumps(
        {
            "id": "20261227-0100-loc",
            "repo": str(repo),
            "base": base_sha,
            "branch": "night/20261227-0100-loc",
            "task": "Local task",
            "test": None,
            "model_at_add": "test-model",
            "status": "queued",
            "history": [{"at": "2026-12-27T01:00:00Z", "status": "queued"}],
            "attempts": 0,
            "nudges": 0,
            "session": None,
            "result": None,
        }
    ),
    encoding="utf-8",
)

fixed_start = datetime(2026, 12, 27, 3, 0).astimezone()
t0 = time.monotonic()


class AdvancingSameDayDatetime(datetime):
    @classmethod
    def now(cls, tz=None):
        current = fixed_start + timedelta(seconds=time.monotonic() - t0)
        return current if tz is None else current.astimezone(tz)


class ScriptedHost(NightShiftHost):
    model = None
    heavy: list[str] = []

    @classmethod
    def served_model(cls, host, timeout=3.0):
        return cls.model

    @classmethod
    def host_safety_ok(cls):
        return True

    @classmethod
    def mem_available_bytes(cls):
        return 40 * 1024**3

    @classmethod
    def heavy_jobs(cls):
        return list(cls.heavy)

    @classmethod
    def interactive_ragon_pids(cls, ragon_bin):
        return []

    @classmethod
    def agent_run_places(cls):
        return []


elsewhere = {
    "id": "20261227-0100-a99",
    "repo": str(repo),
    "task": "Paired-node task",
    "status": "sent",
    "on": "spark-2",
}
first_outside_lock = Event()
release_first = Event()
counts = {"handoff": 0, "collect": 0, "audit": 0}


class ScriptedRemote(NightShiftRemote):
    @classmethod
    def sent_tasks(cls, _night_dir):
        return [elsewhere]

    @classmethod
    def hand_off(cls, _night_dir, _pending, notes):
        counts["handoff"] += 1
        notes.append(f"spark-2: run-{counts['handoff']} hand-off note")
        return []

    @classmethod
    def collect(cls, _night_dir, _sent, _end, notes, wait):
        if not wait:
            return
        counts["collect"] += 1
        which = counts["collect"]
        notes.append(f"spark-2: run-{which} collect note")
        if which == 1:
            first_outside_lock.set()
            assert release_first.wait(timeout=10)
        else:
            release_first.set()


night_shift_runner.datetime = AdvancingSameDayDatetime
NightShiftRunner.host = ScriptedHost
NightShiftRunner.remote = ScriptedRemote
orig_audit = NightShiftRunner.audit_compactions


def scripted_audit(cls, _night_dir, _settings):
    counts["audit"] += 1
    return [f"run-{counts['audit']} compaction audit note."]


NightShiftRunner.audit_compactions = classmethod(scripted_audit)
real_open = synchronize_absent_opens(night_dir / "reports")
try:
    codes: list[int] = []
    run_once = lambda: NightShiftRunner.run(
        minutes=5,
        idle_minutes=0,
        night_dir=night_dir,
        ragon_bin=str(ragon_stub),
        vllm_host="http://x",
        settings=NightShiftSettings({}),
    )
    t1 = Thread(target=lambda: codes.append(run_once()))
    t1.start()
    assert first_outside_lock.wait(timeout=10)
    ScriptedHost.model = ("m", 262144)
    ScriptedHost.heavy = ["codex build"]
    t2 = Thread(target=lambda: codes.append(run_once()))
    t2.start()
    t1.join(timeout=15)
    t2.join(timeout=15)
finally:
    Path.open = real_open
    NightShiftRunner.audit_compactions = orig_audit

assert sorted(codes) == [0, 0], f"Unexpected exit codes: {codes}"
reports = sorted((night_dir / "reports").glob("*.md"))
assert [p.name for p in reports] == ["2026-12-27-2.md", "2026-12-27.md"], [p.name for p in reports]
texts = [p.read_text(encoding="utf-8") for p in reports]
r1 = next(t for t in texts if "run-1 collect note" in t)
r2 = next(t for t in texts if "run-2 collect note" in t)
assert "the model server at http://x is not answering" in r1 and "run-2" not in r1
assert "spark-2: run-1 hand-off note" in r1 and "run-1 compaction audit note." in r1
assert "codex build" in r2 and "run-1" not in r2
assert "spark-2: run-2 hand-off note" in r2 and "run-2 compaction audit note." in r2

# 2. Concurrent numbered report writes + UTF-8 + ENOSPC propagation without orphan file.
numbered_dir = root / "night-numbered"
started = datetime(2026, 12, 27, 4, 0).astimezone()
first = NightShiftReport.write(numbered_dir, started, "first ✓ — report\n")
assert first.name == "2026-12-27.md"

real_open = synchronize_absent_opens(numbered_dir / "reports")
written: list[Path] = []
wlock = Lock()
try:
    def write_one(body: str) -> None:
        p = NightShiftReport.write(numbered_dir, started, body)
        with wlock:
            written.append(p)

    workers = [
        Thread(target=write_one, args=("second — café\n",)),
        Thread(target=write_one, args=("third — naïve\n",)),
    ]
    for w in workers:
        w.start()
    for w in workers:
        w.join(timeout=15)
finally:
    Path.open = real_open

assert {p.name for p in written} == {"2026-12-27-2.md", "2026-12-27-3.md"}, written
assert {p.read_bytes() for p in written} == {"second — café\n".encode(), "third — naïve\n".encode()}
assert first.read_text(encoding="utf-8") == "first ✓ — report\n"


def enospc_open(self: Path, *args, **kwargs):
    handle = real_open(self, *args, **kwargs)

    class FullHandle:
        def __enter__(self):
            handle.__enter__()
            return self

        def __exit__(self, exc_type, exc, tb):
            return handle.__exit__(exc_type, exc, tb)

        def write(self, _data: str) -> int:
            raise OSError(errno.ENOSPC, "No space left on device")

    return FullHandle()


Path.open = enospc_open
try:
    raised = None
    try:
        NightShiftReport.write(numbered_dir, started, "fourth\n")
    except OSError as exc:
        raised = exc.errno
    assert raised == errno.ENOSPC, f"Expected ENOSPC, got {raised}"
    assert not (numbered_dir / "reports" / "2026-12-27-4.md").exists()
finally:
    Path.open = real_open

print("Verified overlapping runs, numbered report reservation, UTF-8, and ENOSPC cleanup.")
PY
finish_run
