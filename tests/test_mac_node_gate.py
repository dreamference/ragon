"""The Mac node's acceptance gate scripts, `scripts/mac_node_gate.sh` and its client twin.

Dry runs against a stand-in engine on Linux (specs/DREAMFERENCE_MAC_NODE.md §8, §9): the stand-in
answers `/v1/models` on an ephemeral loopback port, every other command the scripts name is
listed, not run, and evidence files stand in for the engine's gate runs.
"""

import http.server
import json
import os
import re
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final

import pytest
from node_gate_provenance import install_proving_writer

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="POSIX shell scripts; the gate runs on macOS"
)

REPO = Path(__file__).resolve().parent.parent
GATE = REPO / "scripts" / "mac_node_gate.sh"
TWIN = REPO / "scripts" / "mac_node_gate_client.sh"
UPDATE_TESTS = REPO / "scripts" / "mac_update_tests.sh"
MAC_NODE_UPDATE = REPO / "ragon-rs" / "src" / "mac_node_update.rs"
ENGINE_CHECKS = {"G4", "G5", "G6", "G7", "G8", "G15", "G19", "G20"}
ALL_CHECKS = [f"G{n}" for n in range(1, 21)]
ROW = re.compile(r"^\| (G\d+) \| (\w+) \| (.*) \|$", re.MULTILINE)

# The spec's thresholds; a change here is a visible loosening or tightening (spec §8).
THRESHOLDS = {
    "GATE_MEMORY_GB": "128",
    "RELEASE12_MEMORY_GB": "64",
    "M3_HOST_GAP_MS_MAX": "1",
    "M3_DECODE_BYTE_MODEL_FRACTION_MIN": "0.90",
    "M4_PREFILL_PROMPT_TOKENS_MIN": "35000",
    "L3_TOP1_FLIPS_MAX": "85",
    "L3_FLIP_GAP_NATS_MAX": "1.75",
    "L3_TOP5_AGREEMENT_MIN": "1.0",
    "L3_MEAN_KL_NATS_MAX": "0.0008",
    "L3_PPL_RATIO_MIN": "0.999",
    "L3_PPL_RATIO_MAX": "1.001",
    "M5_MEMORY_GROWTH_GB_MAX": "1",
    "M7_SOAK_HOURS": "8",
    "M7_THERMAL_MINUTES": "60",
    "G20_MCNEMAR_ALPHA": "0.05",
    "G1_HEALTH_LIMIT_S": "180",
    "G7_TURN_LIMIT_S": "600",
    "G16_RESTART_LIMIT_S": "180",
}
# 0.9.11 ships G8 (image input) and G17 (the macOS egress audit): no check is exempt.
SCOPE_CHECKS: set[str] = set()

GOOD_G6 = (
    "candidate=abc123\ntop1_flips=60\nmax_flip_gap_nats=1.2\ntop5_agreement=1.0\n"
    "mean_kl_nats=0.0005\nkl_grows_with_position=0\nppl_ratio=1.0004\nacceptance_within_spread=1\n"
)


class _StandIn(http.server.BaseHTTPRequestHandler):
    reply: object = "51"
    role: str = "assistant"

    def do_GET(self) -> None:
        body = b'{"object":"list","data":[{"id":"stand-in","object":"model"}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        self.rfile.read(int(self.headers["Content-Length"]))
        body = json.dumps(
            {"choices": [{"message": {"role": self.role, "content": self.reply}}]}
        ).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args: object) -> None:
        return


@pytest.fixture(autouse=True)
def _evidence_with_provenance(monkeypatch: pytest.MonkeyPatch) -> None:
    """Evidence files written by these tests stand for an honest probe's output."""
    install_proving_writer(monkeypatch)


@pytest.fixture
def stand_in() -> Iterator[str]:
    """A stand-in engine answering `/v1/models` on an ephemeral loopback port."""
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StandIn)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


def _fit_fixture(
    tmp_path: Path,
    name: str,
    *,
    cpu_brand: str = "Apple M5 Max",
    memsize: str = "137438953472",
    os_version: str = "27.2",
) -> Path:
    """Write a self-contained `RAGON_FIT_FIXTURES` folder so `fit.sh` never probes the host."""
    folder = tmp_path / name
    folder.mkdir(exist_ok=True)
    (folder / "uname_s").write_text("Darwin\n", encoding="utf-8")
    (folder / "sw_vers").write_text(f"{os_version}\n", encoding="utf-8")
    (folder / "cpu_brand").write_text(f"{cpu_brand}\n", encoding="utf-8")
    (folder / "ioreg_agx").write_text('"gpu-core-count" = 40\n', encoding="utf-8")
    (folder / "memsize").write_text(f"{memsize}\n", encoding="utf-8")
    (folder / "df").write_text(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n"
        "/dev/disk3s1 976490576 544477264 432013312 54% /\n",
        encoding="utf-8",
    )
    return folder


def _env(tmp_path: Path) -> dict[str, str]:
    """Stub every command that would touch the machine; each stub logs its call to `ran`."""
    stubs = tmp_path / "stubs"
    stubs.mkdir(exist_ok=True)
    env = dict(os.environ, PATH="/usr/bin:/bin", TMPDIR=str(tmp_path))
    for name in ("RAGON", "RAGON_ADMIN", "RAGON_SEARCH", "SSH", "SSH_KEYGEN", "ENGINE_PID_CMD"):
        stub = stubs / name.lower()
        stub.write_text(
            f'#!/bin/sh\necho "{name} $*" >> "{tmp_path / "ran"}"\nexit 1\n', encoding="utf-8"
        )
        stub.chmod(0o755)
        env[name] = str(stub)
    # Linux on every box, so a Mac checkout never starts a real gate run.
    uname = stubs / "uname"
    uname.write_text("#!/bin/sh\necho Linux\n", encoding="utf-8")
    uname.chmod(0o755)
    env["UNAME"] = str(uname)
    env["RAGON_FIT_FIXTURES"] = str(_fit_fixture(tmp_path, "fit_node"))
    return env


def _ran(tmp_path: Path) -> str:
    """The stubbed commands a run called, empty when it ran none."""
    marker = tmp_path / "ran"
    return marker.read_text(encoding="utf-8") if marker.exists() else ""


def _gate(
    tmp_path: Path, *args: str, env_extra: dict[str, str] | None = None
) -> tuple[int, dict[str, tuple[str, str]], str]:
    report = tmp_path / "report.md"
    done = subprocess.run(
        ["bash", str(GATE), "--report", str(report), *args],
        cwd=tmp_path,
        env={**_env(tmp_path), **(env_extra or {})},
        capture_output=True,
        text=True,
        timeout=60,
    )
    text = report.read_text(encoding="utf-8")
    rows = {g: (status, detail) for g, status, detail in ROW.findall(text)}
    return done.returncode, rows, text


def _twin(tmp_path: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(TWIN), "--node", "gate-box", *args],
        cwd=tmp_path,
        env=_env(tmp_path),
        capture_output=True,
        text=True,
        timeout=60,
    )


def test_scripts_parse_and_avoid_bash4() -> None:
    """The scripts parse and keep to macOS's /bin/bash 3.2."""
    for script in (GATE, TWIN, UPDATE_TESTS):
        subprocess.run(["bash", "-n", str(script)], check=True)
        text = "\n".join(
            row
            for row in script.read_text(encoding="utf-8").splitlines()
            if not row.lstrip().startswith("#")
        )
        for construct in (
            "declare -A",
            "mapfile",
            "readarray",
            ",,}",
            "^^}",
            "date -d",
            "python",
            "jq ",
        ):
            assert construct not in text, (script.name, construct)
        assert os.access(script, os.X_OK), script.name


def test_thresholds_are_the_specs() -> None:
    """Each threshold constant equals the spec's value, so a loosening shows in this file."""
    text = GATE.read_text(encoding="utf-8")
    found = dict(re.findall(r"^([A-Z][A-Z0-9_]+)=(\S+)", text, re.MULTILINE))
    for name, value in THRESHOLDS.items():
        assert found.get(name) == value, name


def test_preview_dry_run_skips_the_engine_checks_with_a_reason(
    tmp_path: Path, stand_in: str
) -> None:
    """The acceptance dry run: 20 rows, the eight engine checks skipped with a reason, exit 0."""
    code, rows, text = _gate(tmp_path, "--dry-run", "--engine-url", stand_in)
    assert code == 0, text
    assert list(rows) == ALL_CHECKS
    for check, (status, detail) in rows.items():
        if check in SCOPE_CHECKS:
            assert status == "scope", (check, detail)
        elif check in ENGINE_CHECKS:
            assert status == "skip"
            assert "S3 preview staging" in detail
        else:
            assert status == "dry", (check, detail)
    assert "DRY RUN" in text
    assert "answers /v1/models" in rows["G1"][1]
    assert _ran(tmp_path) == "", "a dry run ran a command"


def test_no_check_is_exempt_in_0911() -> None:
    """0.9.10 exempted G8 and G17; 0.9.11 ships both, so the scoped set is empty and says 0.9.11."""
    text = GATE.read_text()
    found = dict(re.findall(r"^([A-Z][A-Z0-9_]+)=(\S+)", text, re.MULTILINE))
    assert found["SCOPE_RELEASE"] == '"0.9.11"'
    assert re.search(r'^SCOPE_CHECKS=""$', text, re.MULTILINE)


@pytest.mark.parametrize("stage", ["preview", "full"])
def test_g8_and_g17_are_planned_not_exempted(tmp_path: Path, stand_in: str, stage: str) -> None:
    """In a dry run G8 reads its evidence and G17 lists `ragon audit egress`; neither reads 'scope'."""
    _, rows, text = _gate(tmp_path, "--dry-run", "--stage", stage, "--engine-url", stand_in)
    assert rows["G17"][0] == "dry" and "audit egress" in rows["G17"][1]
    assert rows["G8"][0] in ("dry", "skip") and "scope" not in rows["G8"][1]
    assert "not in 0.9" not in text


def test_short_stage_lists_every_required_mac_row(tmp_path: Path, stand_in: str) -> None:
    """Mac short keeps the full gate's row plan, with only the owner-approved deferrals."""
    _, full, _ = _gate(tmp_path, "--dry-run", "--stage", "full", "--engine-url", stand_in)
    code, short, report = _gate(tmp_path, "--dry-run", "--stage", "short", "--engine-url", stand_in)

    assert code == 0, report
    assert list(short) == ALL_CHECKS
    for row in ALL_CHECKS[:18]:
        assert short[row][0] == full[row][0] == "dry", short[row]
    assert "kill and restart listed" in short["G16"][1]
    assert "power cut deferred to 0.9.13 (#5250)" in short["G16"][1]
    for row in ("G19", "G20"):
        assert short[row] == ("deferred", "0.9.13 (#5250)")


def test_a_real_run_runs_the_egress_audit_and_fails_without_it(tmp_path: Path) -> None:
    """A real run on a Mac calls `ragon audit egress`; the stubbed audit exits 1, so G17 fails."""
    env = _mac_stand_ins(tmp_path, "137438953472", "root")
    _, rows, _ = _gate(tmp_path, "--stage", "full", env_extra=env)
    assert rows["G17"][0] == "fail"
    assert "RAGON audit egress" in _ran(tmp_path)
    assert rows["G8"][0] == "fail" and "no evidence file" in rows["G8"][1]


def test_one_report_per_run(tmp_path: Path, stand_in: str) -> None:
    """Without --report the run writes exactly one report in the working folder and cleans up."""
    subprocess.run(
        ["bash", str(GATE), "--dry-run", "--engine-url", stand_in],
        cwd=tmp_path,
        env=_env(tmp_path),
        capture_output=True,
        check=True,
        timeout=60,
    )
    assert [p.name for p in tmp_path.iterdir() if p.name.startswith("mac-node-gate")] == [
        next(p.name for p in tmp_path.glob("mac-node-gate-*.md"))
    ]


def test_an_engine_that_does_not_answer_fails_the_run(tmp_path: Path) -> None:
    """On a node host, a failure exits non-zero and the report still has all twenty rows."""
    code, rows, text = _gate(tmp_path, "--dry-run", "--engine-url", "http://127.0.0.1:9")
    assert code == 1
    assert list(rows) == ALL_CHECKS
    assert rows["G1"][0] == "fail"
    assert "no answer from http://127.0.0.1:9/v1/models" in rows["G1"][1]
    assert "client-only host" not in rows["G1"][1]
    assert "FAIL" in text


def test_client_tier_dry_run_skips_missing_engine_with_diagnostic(tmp_path: Path) -> None:
    """On a client-tier host (M1 8 GiB, M2 Max under the 48 GB floor), dry-run G1 skips the engine."""
    cases = (
        ("fit_m1_8gb", "Apple M1", "8589934592", "12.3"),
        ("fit_m2max_32gb", "Apple M2 Max", "34359738368", "27.2"),
    )
    for label, cpu_brand, memsize, os_version in cases:
        fit_dir = _fit_fixture(
            tmp_path, label, cpu_brand=cpu_brand, memsize=memsize, os_version=os_version
        )
        code, rows, text = _gate(
            tmp_path,
            "--dry-run",
            "--engine-url",
            "http://127.0.0.1:9",
            env_extra={"RAGON_FIT_FIXTURES": str(fit_dir)},
        )
        assert code == 0, (label, text)
        assert list(rows) == ALL_CHECKS
        assert rows["G1"][0] == "dry"
        assert "no stand-in engine here (client-only host)" in rows["G1"][1]
        assert "PASS (dry run)" in text
    assert _ran(tmp_path) == "", "a dry run ran a command"


# Where the gate's /v1/models finds nothing: connection refused at once, no model server port.
NO_ENGINE = "http://127.0.0.1:9"


def _boottime(seconds_ago: int, usec: int = 436584) -> str:
    """MacOS's kern.boottime line for a boot `seconds_ago` seconds back (usec as on the gate box)."""
    sec = int(time.time()) - seconds_ago
    stamp = time.strftime("%a %b %d %H:%M:%S %Y", time.localtime(sec))
    return f"{{ sec = {sec}, usec = {usec} }} {stamp}"


def _mac_stand_ins(
    tmp_path: Path,
    memsize: str,
    console: str,
    *,
    arm64: str = "1",
    boottime: str | None = None,
) -> dict[str, str]:
    """Stand-in macOS probes: a Darwin uname, sysctl, launchctl, fdesetup and stat."""
    boot_line = _boottime(1000) if boottime is None else boottime
    stubs = tmp_path / "stubs"
    stubs.mkdir(exist_ok=True)
    bodies = {
        "UNAME": "echo Darwin",
        "SYSCTL": (
            f'case "$2" in hw.optional.arm64) echo {arm64};; hw.memsize) echo {memsize};; '
            f"kern.boottime) echo '{boot_line}';; esac"
        ),
        "LAUNCHCTL": "exit 0",
        "FDESETUP": "echo FileVault is On.",
        "STAT": f"echo {console}",
    }
    env = {}
    for name, body in bodies.items():
        stub = stubs / f"mac_{name.lower()}"
        stub.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        stub.chmod(0o755)
        env[name] = str(stub)
    return env


def test_real_run_g1_reports_hardware_in_gb_before_the_health_reason(tmp_path: Path) -> None:
    """An 8 GB host fails G1 on memory, in GB, ahead of the health reason."""
    env = _mac_stand_ins(tmp_path, "8589934592", "root")
    code, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", NO_ENGINE, env_extra=env)
    assert code == 1
    status, detail = rows["G1"]
    assert status == "fail"
    assert "memory=8GB<128GB" in detail
    assert "8589934592" not in detail
    assert detail.index("memory=8GB<128GB") < detail.index("no-health-within-180s")


def test_real_run_g1_reports_decimal_gb_and_arch_before_the_health_reason(tmp_path: Path) -> None:
    """Non-arm64 and fractional-GiB memory both appear ahead of the health reason."""
    env = _mac_stand_ins(tmp_path, "1610612736", "root", arm64="0")
    code, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", NO_ENGINE, env_extra=env)
    assert code == 1
    status, detail = rows["G1"]
    assert status == "fail"
    assert "not-apple-silicon" in detail
    assert "memory=1.5GB<128GB" in detail
    assert detail.index("not-apple-silicon") < detail.index("no-health")
    assert detail.index("memory=1.5GB<128GB") < detail.index("no-health")


def test_real_run_g1_passes_a_clean_host_healthy_soon_after_boot(
    tmp_path: Path, stand_in: str
) -> None:
    """Booted 46 s ago and answering: G1 passes and names the seconds since boot, not the usec.

    The gate box's real kern.boottime carries usec = 436584; an unanchored parse read that as the
    boot time (1970-01-06) and failed a good restart (2026-12-13).
    """
    booted = int(time.time()) - 46
    env = _mac_stand_ins(tmp_path, "137438953472", "root", boottime=_boottime(46))
    _, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", stand_in, env_extra=env)
    most = int(time.time()) - booted  # the gate itself takes seconds on a busy machine
    status, detail = rows["G1"]
    assert status == "pass", detail
    seconds = int(re.search(r"healthy (\d+)s after boot", detail).group(1))  # type: ignore[union-attr]
    assert 46 <= seconds <= most


def test_real_run_g1_fails_when_the_boot_time_cannot_be_read(tmp_path: Path, stand_in: str) -> None:
    """No "{ sec = N," line: G1 fails with the reason instead of reading a wrong number."""
    env = _mac_stand_ins(tmp_path, "137438953472", "root", boottime="usec = 436584")
    _, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", stand_in, env_extra=env)
    status, detail = rows["G1"]
    assert status == "fail"
    assert "boot-time-unreadable" in detail


def test_real_run_g1_fails_a_node_not_healthy_within_the_limit(tmp_path: Path) -> None:
    """Booted 1,000 s ago and nothing answers: G1 fails on the 180 s limit."""
    env = _mac_stand_ins(tmp_path, "137438953472", "root")
    _, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", NO_ENGINE, env_extra=env)
    status, detail = rows["G1"]
    assert status == "fail"
    assert "no-health-within-180s" in detail
    assert "memory=" not in detail


@pytest.mark.parametrize("stage", ["preview", "full", "short", "release12"])
def test_real_run_g16_needs_a_new_engine_pid_after_the_kill(
    tmp_path: Path, stand_in: str, stage: str
) -> None:
    """G16 kills the engine, waits for it to be gone, and passes only once another pid serves."""
    spawn = ["sh", "-c", "sleep 300 > /dev/null 2>&1 & echo $!"]  # reparented, so reaped on kill
    old = subprocess.run(spawn, capture_output=True, text=True, check=True).stdout.strip()
    new = subprocess.run(spawn, capture_output=True, text=True, check=True).stdout.strip()
    try:
        calls = tmp_path / "pid-calls"
        pid_cmd = tmp_path / "engine_pid"
        pid_cmd.write_text(
            f'#!/bin/sh\necho x >> "{calls}"\n'
            f'if [ "$(wc -l < "{calls}")" -le 1 ]; then echo {old}; else echo {new}; fi\n',
            encoding="utf-8",
        )
        pid_cmd.chmod(0o755)
        evidence = tmp_path / "evidence"
        trial = evidence / os.environ["NODE_GATE_RUN_ID"] / "Darwin"
        trial.mkdir(parents=True)
        now = int(time.time())
        records = [
            {
                "event": "start",
                "run": os.environ["NODE_GATE_RUN_ID"],
                "candidate": os.environ["NODE_GATE_CANDIDATE"],
                "platform": "Darwin",
                "row": "G16",
                "at": now - 20,
            },
            {"event": "power-cut", "at": now - 15, "boot_id": "before", "relay": "off"},
            {
                "event": "boot",
                "at": now,
                "boot_id": "after",
                "filevault": "Off",
                "auto_login": True,
                "console_session": True,
                "unlocks": 0,
                "models": ["test"],
                "status": 200,
            },
            {"event": "finish", "at": now, "count": 2, "exit": 0},
        ]
        if stage not in ("short", "release12"):
            (trial / "G16.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
        env = _mac_stand_ins(tmp_path, "137438953472", "root", boottime=_boottime(46))
        commands = tmp_path / "platform-bin"
        commands.mkdir()
        (commands / "uname").symlink_to(env["UNAME"])
        env.update(
            NODE_GATE_TRIAL_SINCE=str(now - 20),
            NODE_GATE_RESULTS=str(evidence),
            PATH=f"{commands}:/usr/bin:/bin",
        )
        env["ENGINE_PID_CMD"] = str(pid_cmd)
        _, rows, _ = _gate(
            tmp_path,
            "--stage",
            stage,
            "--engine-url",
            stand_in,
            "--evidence",
            str(evidence),
            env_extra=env,
        )
        status, detail = rows["G16"]
        assert status == "pass", detail
        assert f"pid={old}->{new}" in detail
        if stage in ("short", "release12"):
            assert "power cut deferred to 0.9.13 (#5250)" in detail
        assert subprocess.run(["kill", "-0", old], capture_output=True).returncode != 0
    finally:
        for pid in (old, new):
            subprocess.run(["kill", "-9", pid], capture_output=True)


# Replies that are not the number 51, two of them with its digits in the text.
WRONG_REPLIES: Final[dict[str, object]] = {
    "answer": "I cannot say.",
    "minus": "-51",
    "denied": "The answer is not 51.",
    "number": 51,
    "role": "51",  # the right text, but not the assistant's
}


@pytest.mark.parametrize("broken", ["", "G1", "G2", "G3", "G16", *WRONG_REPLIES])
def test_release12_stage_requires_exactly_its_named_mac_rows(
    tmp_path: Path, stand_in: str, monkeypatch: pytest.MonkeyPatch, broken: str
) -> None:
    """A real 0.9.12 run passes on install, start, pairing, answer and engine kill, and on no less."""
    monkeypatch.setattr(_StandIn, "reply", WRONG_REPLIES.get(broken, " 51\n"))
    monkeypatch.setattr(_StandIn, "role", "user" if broken == "role" else "assistant")
    spawn = ["sh", "-c", "sleep 300 > /dev/null 2>&1 & echo $!"]
    pids = [
        subprocess.run(spawn, capture_output=True, text=True, check=True).stdout.strip()
        for _ in range(2)
    ]
    try:
        calls = tmp_path / "pid-calls"
        pid_cmd = tmp_path / "engine_pid"
        pid_cmd.write_text(
            f'#!/bin/sh\necho x >> "{calls}"\n'
            f'if [ "$(wc -l < "{calls}")" -le 1 ]; then echo {pids[0]}; else echo {pids[1]}; fi\n',
            encoding="utf-8",
        )
        pid_cmd.chmod(0o755)
        clients = ["linux", "windows"] if broken == "G2" else ["linux", "windows", "macos"]
        results = tmp_path / "client.tsv"
        results.write_text(
            "".join(f"G2\tpass\tfound\t{client}\n" for client in clients)
            + f"G3\t{'fail' if broken == 'G3' else 'pass'}\tpaired\tlinux\n",
            encoding="utf-8",
        )
        console = "someone" if broken == "G1" else "root"
        env = _mac_stand_ins(tmp_path, "137438953472", console, boottime=_boottime(46))
        if broken != "G16":
            env["ENGINE_PID_CMD"] = str(pid_cmd)
        code, rows, report = _gate(
            tmp_path,
            "--stage",
            "release12",
            "--engine-url",
            stand_in,
            "--client-results",
            str(results),
            env_extra=env,
        )
    finally:
        for pid in pids:
            subprocess.run(["kill", "-9", pid], capture_output=True, check=False)

    assert code == (1 if broken else 0), report
    assert list(rows) == ALL_CHECKS
    required = ["G1", "G2", "G3", "G16"]
    assert {row for row, (status, _) in rows.items() if status == "fail"} == {broken} & set(
        required
    )
    for row in ALL_CHECKS:
        if row not in required:
            assert rows[row] == ("deferred", "0.9.13 (#5250)")
    assert "power cut deferred to 0.9.13 (#5250)" in rows["G16"][1] or broken == "G16"
    answer = re.search(r"^\| ANSWER \| (\w+) \|", report, re.MULTILINE)
    assert answer, report
    assert answer[1] == ("fail" if broken in WRONG_REPLIES else "pass")
    # The measured size is said also when the row fails for another reason.
    assert "memory=128GB" in rows["G1"][1]


@pytest.mark.parametrize(
    ("stage", "size", "status", "said"),
    [
        ("release12", 2**36, "pass", "memory=64GB>=64GB (68719476736 of 68719476736 bytes)"),
        ("release12", 2**36 - 1, "fail", "memory=64GB<64GB (68719476735 of 68719476736 bytes)"),
        ("release12", 60 * 2**30, "fail", "memory=60GB<64GB (64424509440 of 68719476736 bytes)"),
        ("short", 2**36, "fail", "memory=64GB<128GB"),
        ("full", 2**36, "fail", "memory=64GB<128GB"),
    ],
)
def test_only_release12_takes_a_64_gb_mac(
    tmp_path: Path, stand_in: str, stage: str, size: int, status: str, said: str
) -> None:
    """The 0.9.12 stage gates a 64 GB node, and says what it measured; the other stages keep 128 GB."""
    env = _mac_stand_ins(tmp_path, str(size), "root", boottime=_boottime(46))
    _, rows, _ = _gate(tmp_path, "--stage", stage, "--engine-url", stand_in, env_extra=env)
    assert rows["G1"][0] == status, rows["G1"]
    assert said in rows["G1"][1]


def test_short_stage_requires_mac_engine_kill(tmp_path: Path, stand_in: str) -> None:
    """A healthy endpoint without an engine PID cannot pass even with the power cut deferred."""
    env = _mac_stand_ins(tmp_path, "137438953472", "root")
    code, rows, _ = _gate(tmp_path, "--stage", "short", "--engine-url", stand_in, env_extra=env)
    assert code == 1
    assert rows["G16"][0] == "fail"
    assert "no engine pid" in rows["G16"][1]


def test_a_failing_client_fails_the_run(tmp_path: Path, stand_in: str) -> None:
    """A client twin's failed line fails its check; a missing client row fails too."""
    results = tmp_path / "client.tsv"
    results.write_text(
        "G3\tfail\ta wrong key was accepted\tlinux\nG9\tpass\tok\tlinux\n", encoding="utf-8"
    )
    code, rows, _ = _gate(
        tmp_path, "--dry-run", "--engine-url", stand_in, "--client-results", str(results)
    )
    assert code == 1
    assert rows["G3"][0] == "fail"
    assert rows["G9"][0] == "pass"
    assert rows["G10"] == ("fail", "no result from the client twin")


def test_full_stage_runs_the_engine_checks_against_their_evidence(
    tmp_path: Path, stand_in: str
) -> None:
    """At --stage full nothing is skipped; evidence inside the bounds passes, outside fails."""
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    (evidence / "G6.env").write_text(GOOD_G6, encoding="utf-8")
    (evidence / "G4.env").write_text(
        "host_gap_ms=1.4\ndecode_byte_model_fraction=0.93\nspec_equals_plain=1\nrepeat_identical=1\n",
        encoding="utf-8",
    )
    (evidence / "G20.env").write_text(
        "mcnemar_p=0.01\nmac_resolved=10\ngb10_resolved=20\n", encoding="utf-8"
    )
    code, rows, _ = _gate(
        tmp_path,
        "--dry-run",
        "--stage",
        "full",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        "abc123",
    )
    assert code == 1
    assert not any(status == "skip" for status, _ in rows.values())
    assert rows["G6"][0] == "pass", rows["G6"]
    assert rows["G4"][0] == "fail"
    assert "host_gap_ms=1.4>1" in rows["G4"][1]
    assert rows["G20"][0] == "fail"
    assert rows["G5"][0] == "dry"
    assert _ran(tmp_path) == "", "a dry run ran a command"


def test_l3_evidence_for_another_candidate_fails(tmp_path: Path, stand_in: str) -> None:
    """G6 checks the L3 gate ran on this release candidate, not just that one passed."""
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    (evidence / "G6.env").write_text(GOOD_G6, encoding="utf-8")
    _, rows, _ = _gate(
        tmp_path,
        "--dry-run",
        "--stage",
        "full",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
    )
    assert rows["G6"][0] == "fail"
    assert "candidate=abc123" in rows["G6"][1]


def test_a_real_run_off_macos_is_refused(tmp_path: Path) -> None:
    """Without --dry-run the gate runs only on macOS."""
    done = subprocess.run(
        ["bash", str(GATE)], cwd=tmp_path, env=_env(tmp_path), capture_output=True, text=True
    )
    assert done.returncode == 2
    assert "--dry-run" in done.stderr
    assert not list(tmp_path.glob("mac-node-gate-*.md"))


def test_twin_dry_run_lists_every_client_check(tmp_path: Path) -> None:
    """The twin's dry run prints one tab-separated line per client check and runs nothing."""
    done = _twin(tmp_path, "--dry-run")
    assert done.returncode == 0
    lines = [line.split("\t") for line in done.stdout.splitlines()]
    assert [fields[0] for fields in lines] == [
        "G2",
        "G3",
        "G7",
        "G9",
        "G10",
        "G11",
        "G12",
        "G13",
        "G14",
    ]
    assert {fields[1] for fields in lines} == {"dry"}
    assert {fields[3] for fields in lines} == {"linux"}
    assert _ran(tmp_path) == ""


def test_twin_fails_on_evidence_out_of_line(tmp_path: Path) -> None:
    """A Night Shift run that pushed fails G11; a missing evidence file fails G13."""
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    (evidence / "G11.env").write_text(
        "commit_in_worktree=1\nattempts=3\nreport=1\nmerged=0\npushed=1\n", encoding="utf-8"
    )
    done = _twin(tmp_path, "--evidence", str(evidence), "--checks", "G11 G13")
    assert done.returncode == 1
    g11, g13 = (line.split("\t") for line in done.stdout.splitlines())
    assert g11[1] == "fail" and "pushed=1!=0" in g11[2]
    assert g13[1] == "fail" and "no evidence file" in g13[2]


def test_twin_holds_the_g7_turn_limit_the_gate_holds(tmp_path: Path) -> None:
    """The twin's G7 limit is the node script's, and a turn over it fails while one under passes."""
    pattern = r"^G7_TURN_LIMIT_S=(\S+)"
    assert re.findall(pattern, TWIN.read_text(encoding="utf-8"), re.MULTILINE) == ["600"]
    assert re.findall(pattern, GATE.read_text(encoding="utf-8"), re.MULTILINE) == ["600"]
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    rows = {}
    for seconds in ("120", "601"):
        (evidence / "G7.env").write_text(f"completed=1\nturn_seconds={seconds}\n", encoding="utf-8")
        done = _twin(tmp_path, "--evidence", str(evidence), "--checks", "G7")
        rows[seconds] = (done.returncode, done.stdout.split("\t")[:3])
    assert rows["120"] == (0, ["G7", "pass", "completed in 120s"])
    assert rows["601"] == (1, ["G7", "fail", "turn took 601s, limit 600s"])


def test_twin_g2_needs_the_node_found_and_its_model_reached(tmp_path: Path) -> None:
    """G2 passes only when the browse lists the node with its model, read over the LAN."""
    lists = {
        "reached": '{"thisMachine":"client","nodes":[{"name":"other","model":null},'
        '{"name":"gate-box","id":"x","model":"RadixArk/Qwen3.8-27B-NVFP4","state":"ready"}]}',
        "unreached": '{"thisMachine":"client","nodes":[{"name":"gate-box","id":"x","model":null}]}',
        "absent": '{"thisMachine":"client","nodes":[]}',
    }
    rows = {}
    for case, listing in lists.items():
        env = _env(tmp_path)
        ragon = tmp_path / "stubs" / "ragon"
        ragon.write_text(f"#!/bin/sh\necho '{listing}'\n", encoding="utf-8")
        env["RAGON"] = str(ragon)
        done = subprocess.run(
            ["bash", str(TWIN), "--node", "gate-box", "--checks", "G2"],
            cwd=tmp_path,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        rows[case] = done.stdout.split("\t")[:3]
    assert rows["reached"] == [
        "G2",
        "pass",
        "found gate-box over mDNS; its model answered over the LAN",
    ]
    assert (
        rows["unreached"][:2] == ["G2", "fail"]
        and "did not answer over the LAN" in rows["unreached"][2]
    )
    assert rows["absent"] == ["G2", "fail", "gate-box not in ragon node list --json"]


def test_client_g3_pairs_with_the_ragon_cli_not_ragon_admin(tmp_path: Path) -> None:
    """A client install has no ragon-admin (install.sh / install.ps1 install no Python): G3 uses `ragon node pair`."""
    env = _env(tmp_path)
    env["RAGON_ADMIN"] = str(tmp_path / "no-such-ragon-admin")
    out = tmp_path / "evidence"
    out.mkdir()
    proc = subprocess.run(
        ["bash", str(TWIN), "--node", "gate-box", "--checks", "G3", "--evidence", str(out)],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert "RAGON node pair gate-box" in _ran(tmp_path), proc.stdout + proc.stderr
    assert "command not found" not in proc.stderr and "ragon-admin" not in proc.stdout
    assert "node pair failed" in proc.stdout


def _administrator(
    tmp_path: Path,
    *,
    sudo: str = "asks",
    groups: str = "staff admin",
    uid: int = 501,
    terminal: bool = True,
    test_bin: str = "passes",
) -> dict[str, str]:
    """Stand-ins for the account that starts the gate, its sudo and the launcher's test binary.

    `sudo`: "asks" gives the rights only where it may prompt, "saved" also gives them to
    `sudo -k -n` (a NOPASSWD rule, how the 0.9.11 pass got them), "denied" never gives them.
    `test_bin`: "passes", "fails", or "empty" (a filter that matches no test, exit 0).
    """
    folder = tmp_path / "administrator"
    folder.mkdir(parents=True, exist_ok=True)
    bodies = {
        "ID": (
            f'user={uid}; [ -z "$2" ] || user=501; [ -z "$FAKE_ROOT" ] || user=0\n'
            f'case "$1" in -u) echo "$user";; -Gn) echo "{groups}";; esac'
        ),
        # `sudo -u NAME sudo ...` steps back to the administrator; the inner call decides.
        "SUDO": (
            f'echo "sudo $*" >> "{tmp_path / "sudo_calls"}"\n'
            'if [ "$1" = -u ]; then shift 2; exec "$@"; fi\n'
            "prompt=yes\n"
            'while :; do case "$1" in -k) shift;; -n) prompt=no; shift;; -p) shift 2;; *) break;; esac; done\n'
            f'case "{sudo}-$prompt" in asks-yes|saved-*) FAKE_ROOT=1 exec "$@";; esac\n'
            'echo "sudo: gate-admin: a password is required" >&2; exit 1'
        ),
        "G18_TEST_BIN": (
            f'mode={test_bin}; [ -n "$FAKE_ROOT" ] || mode=fails; n=0\n'
            'for name in "$@"; do case "$name" in --*) continue;; esac\n'
            'case "$mode" in\n'
            'passes) n=$((n + 1)); echo "test mac_node_update::tests::$name ... ok";;\n'
            'fails) echo "test mac_node_update::tests::$name ... FAILED";;\n'
            "esac; done\n"
            '[ "$mode" != fails ] || { echo "test result: FAILED. 0 passed; 2 failed"; exit 101; }\n'
            'echo "test result: ok. $n passed; 0 failed; 0 ignored"'
        ),
    }
    env = {"TTY_DEV": "/dev/null" if terminal else str(folder / "no-terminal")}
    for name, body in bodies.items():
        stub = folder / name.lower()
        stub.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        stub.chmod(0o755)
        env[name] = str(stub)
    return env


def _g18(
    tmp_path: Path,
    stand_in: str,
    *,
    moves: bool = True,
    fail_cmd: str | None = "echo 'rolled back to 0.9.11'; exit 1",
    listener_exe: str | None = None,
    administrator: dict[str, str] | None = None,
) -> tuple[str, str]:
    """Run G18 against stubs that stand for the node.

    An update that moves the link, the node's ragon and
    the listener, and `G18_FAIL_CMD`, the release that fails. `administrator` is who runs the
    update tests; by default one who gives the rights at the terminal.
    """
    tmp_path.mkdir(parents=True, exist_ok=True)
    prefix = (tmp_path / "prefix").resolve()
    (prefix / "bin").mkdir(parents=True)
    for version in ("0.9.10", "0.9.11", "0.9.12"):
        (prefix / f"engine-{version}" / "bin").mkdir(parents=True)
    link = prefix / "engine"
    link.symlink_to("engine-0.9.10")
    ragon = prefix / "bin" / "ragon"
    ragon.write_text("old ragon")
    done = tmp_path / "updated"
    update = tmp_path / "ragon_update"
    flip = (
        f'ln -sfn engine-0.9.11 "{link}"; echo new ragon > "{ragon}"; touch "{done}"'
        if moves
        else "true"
    )
    update.write_text(f'#!/bin/sh\n[ "$1" = update ] || exit 1\n{flip}\nexit 0\n')
    update.chmod(0o755)
    lsof = tmp_path / "lsof"
    lsof.write_text(f'#!/bin/sh\nif [ -f "{done}" ]; then echo p222; else echo p111; fi\n')
    lsof.chmod(0o755)
    ps = tmp_path / "ps"
    new_exe = listener_exe or f"{prefix}/engine-0.9.11/bin/ragon-serve"
    ps.write_text(
        f'#!/bin/sh\nwhile [ "$1" != "-p" ]; do shift; done\n'
        f'if [ "$2" = 222 ]; then echo "  {new_exe}"; else echo "{prefix}/engine-0.9.10/bin/ragon-serve"; fi\n'
    )
    ps.chmod(0o755)
    env = _mac_stand_ins(tmp_path, "137438953472", "root", boottime=_boottime(46))
    env.update(
        RAGON=str(update),
        LSOF=str(lsof),
        PS=str(ps),
        SHASUM="cksum",
        ENGINE_LINK=str(link),
        NODE_RAGON=str(ragon),
    )
    env.update(_administrator(tmp_path) if administrator is None else administrator)
    if fail_cmd is not None:
        env["G18_FAIL_CMD"] = fail_cmd.replace("LINK", str(link))
    _, rows, _ = _gate(tmp_path, "--stage", "preview", "--engine-url", stand_in, env_extra=env)
    return rows["G18"]


def test_real_run_g18_passes_only_when_link_ragon_listener_move_and_a_failing_release_rolls_back(
    tmp_path: Path, stand_in: str
) -> None:
    status, detail = _g18(tmp_path, stand_in)
    assert status == "pass", detail
    assert (
        "engine-0.9.10->engine-0.9.11" in detail
        and "pid=111->222" in detail
        and "rollback=ok" in detail
    )


def test_real_run_g18_fails_an_update_that_left_the_old_engine_serving(
    tmp_path: Path, stand_in: str
) -> None:
    """The client-only update exits 0 and the untouched old engine still answers /v1/models."""
    status, detail = _g18(tmp_path, stand_in, moves=False)
    assert status == "fail" and "node was not updated" in detail, detail


def test_real_run_g18_fails_a_listener_that_is_not_the_new_engine(
    tmp_path: Path, stand_in: str
) -> None:
    status, detail = _g18(tmp_path, stand_in, listener_exe="/usr/bin/python3")
    assert status == "fail" and "not the new engine" in detail, detail


def test_real_run_g18_needs_a_real_failing_release_not_a_flag(
    tmp_path: Path, stand_in: str
) -> None:
    status, detail = _g18(tmp_path, stand_in, fail_cmd=None)
    assert status == "fail" and "G18_FAIL_CMD" in detail, detail


def test_real_run_g18_fails_a_failing_release_that_was_accepted_or_did_not_roll_back(
    tmp_path: Path, stand_in: str
) -> None:
    status, detail = _g18(tmp_path / "a", stand_in, fail_cmd="exit 0")
    assert status == "fail" and "was accepted" in detail, detail
    status, detail = _g18(tmp_path / "b", stand_in, fail_cmd="echo boom; exit 1")
    assert status == "fail" and "did not report a rollback" in detail, detail
    status, detail = _g18(
        tmp_path / "c", stand_in, fail_cmd='ln -sfn engine-0.9.12 "LINK"; echo rolled back; exit 1'
    )
    assert status == "fail" and "engine link is engine-0.9.12" in detail, detail


def test_real_run_g18_records_how_the_administrator_rights_were_obtained(
    tmp_path: Path, stand_in: str
) -> None:
    """A run counts when the administrator gives the rights in it, and the row says so."""
    status, detail = _g18(tmp_path, stand_in)
    assert status == "pass", detail
    assert "update_tests=2 passed as root" in detail
    assert re.search(r"test_bin_sha256=\w+", detail), detail
    assert (
        "administrator_rights=given at the terminal in this run by an administrator (uid 501"
        in detail
    )
    # First asked without a prompt, to rule a saved permission out, then at the terminal; both
    # without the cached credentials.
    asked = (tmp_path / "sudo_calls").read_text(encoding="utf-8").splitlines()
    assert len(asked) == 2, asked
    assert asked[0].startswith("sudo -k -n ") and asked[1].startswith("sudo -k -p "), asked


def test_real_run_g18_refuses_the_0_9_11_run_with_a_saved_permission(
    tmp_path: Path, stand_in: str
) -> None:
    """The 0.9.11 pass, replayed: both tests pass as root, through a permission saved in sudoers."""
    status, detail = _g18(tmp_path, stand_in, administrator=_administrator(tmp_path, sudo="saved"))
    assert status == "fail", detail
    assert "does not count" in detail and "saved permission" in detail
    # Refused before the node is touched, and the terminal is never asked.
    assert not (tmp_path / "updated").exists()
    assert "-p" not in (tmp_path / "sudo_calls").read_text(encoding="utf-8").split()


@pytest.mark.parametrize(
    ("administrator", "reason"),
    [
        ({"groups": "staff"}, "not an administrator of this Mac"),
        ({"groups": "staff administrators _lpadmin"}, "not an administrator of this Mac"),
        ({"uid": 0}, "a root shell does not say which administrator"),
        ({"terminal": False}, "no terminal is attached"),
        ({"sudo": "denied"}, "rights were not given at the terminal"),
    ],
)
def test_real_run_g18_does_not_count_a_run_without_a_real_administrator(
    tmp_path: Path,
    stand_in: str,
    monkeypatch: pytest.MonkeyPatch,
    administrator: dict[str, Any],
    reason: str,
) -> None:
    monkeypatch.delenv("SUDO_USER", raising=False)
    status, detail = _g18(
        tmp_path, stand_in, administrator=_administrator(tmp_path, **administrator)
    )
    assert status == "fail", detail
    assert "does not count" in detail and reason in detail
    assert "gate-admin" not in detail
    assert not (tmp_path / "updated").exists()


def test_real_run_g18_as_root_asks_the_administrator_who_started_it(
    tmp_path: Path, stand_in: str
) -> None:
    """Root's own sudo never asks, so the runner steps back to the administrator's account."""
    for sudo, expected in (("asks", "pass"), ("saved", "fail")):
        run = tmp_path / sudo
        administrator = _administrator(run, sudo=sudo, uid=0) | {"SUDO_USER": "gate-admin"}
        status, detail = _g18(run, stand_in, administrator=administrator)
        assert status == expected, (sudo, detail)
        assert "gate-admin" not in detail
        calls = (run / "sudo_calls").read_text(encoding="utf-8")
        assert calls.startswith("sudo -u gate-admin "), calls


@pytest.mark.parametrize(
    ("test_bin", "reason"),
    [("fails", "the update tests failed (exit 101)"), ("empty", "did not run and pass")],
)
def test_real_run_g18_fails_update_tests_that_failed_or_never_ran(
    tmp_path: Path, stand_in: str, test_bin: str, reason: str
) -> None:
    status, detail = _g18(
        tmp_path, stand_in, administrator=_administrator(tmp_path, test_bin=test_bin)
    )
    assert status == "fail" and reason in detail, detail


def test_real_run_g18_fails_without_the_update_test_binary(tmp_path: Path, stand_in: str) -> None:
    administrator = _administrator(tmp_path) | {"G18_TEST_BIN": ""}
    status, detail = _g18(tmp_path, stand_in, administrator=administrator)
    assert status == "fail" and "G18_TEST_BIN is not set" in detail, detail


def test_dry_run_lists_the_update_tests_and_asks_for_no_rights(
    tmp_path: Path, stand_in: str
) -> None:
    _, rows, text = _gate(
        tmp_path, "--dry-run", "--engine-url", stand_in, env_extra=_administrator(tmp_path)
    )
    assert rows["G18"][0] == "dry"
    assert "G18: scripts/mac_update_tests.sh --test-bin <G18_TEST_BIN" in text
    assert str(tmp_path / "administrator") not in text
    assert not (tmp_path / "sudo_calls").exists()


def test_the_update_tests_the_runner_names_exist() -> None:
    """A renamed Rust test would leave the runner filtering for nothing."""
    names = re.findall(
        r'^TEST_[A-Z]+="(\w+)"$', UPDATE_TESTS.read_text(encoding="utf-8"), re.MULTILINE
    )
    source = MAC_NODE_UPDATE.read_text(encoding="utf-8")
    assert len(names) == 2
    for name in names:
        assert f"#[test]\n    fn {name}()" in source, name
