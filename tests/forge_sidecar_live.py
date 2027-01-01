"""Boots a built native forge on free ports and runs its conformance cases against it.

    python tests/forge_sidecar_live.py --stage DIR [--platform windows] [--http PORT --ssh PORT]

DIR is what `forge/windows/forgejo/stage.sh` lays out: `ragon-forge` and `forge/forgejo` (with
`.exe` on Windows). Without --http and --ssh it listens on free ports. The forge gets a
fresh data folder and an empty browse result, as on the first
node of a network. Every forge case of tests/test_sidecar_conformance.py runs with
RAGON_SIDECAR_LIVE, then the listener check and the SSH greeting. The run fails unless each of
them ran and passed: a skipped or missing case is a failure (tracker issue 1020, row 275).
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from http.client import HTTPException
from pathlib import Path

import psutil

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]
import sidecar_conformance as sc  # noqa: E402
from port_claims import claim_port  # noqa: E402

SUITE = "tests/test_sidecar_conformance.py"
READY_SECONDS = 150


def boot(stage: Path, work: Path, http: int, ssh: int) -> subprocess.Popen[bytes]:
    """Starts the staged `ragon-forge serve` on the two ports with a fresh data folder."""
    suffix = ".exe" if sys.platform == "win32" else ""
    program, forgejo = stage / f"ragon-forge{suffix}", stage / "forge" / f"forgejo{suffix}"
    for path in (program, forgejo):
        if not path.is_file():
            raise SystemExit(f"{path} is missing: the stage is incomplete")
    found = work / "found.json"
    found.write_text("[]", encoding="utf-8")
    command = [str(program), "serve", "--root", str(work / "data")]
    command += ["--http", str(http), "--ssh", str(ssh), "--found", str(found)]
    env = {**os.environ, "RAGON_FORGE_INSTALL": str(stage / "forge")}
    return subprocess.Popen(command, env=env)


def wait_ready(process: subprocess.Popen[bytes], platform: sc.LivePlatform) -> None:
    """Returns once the recorded health case passes; a forge that ended or stays silent fails."""
    health = next(c for c in platform.data["sidecars"]["forge"]["cases"] if c["name"] == "health")
    deadline = time.monotonic() + READY_SECONDS
    why: object = "no answer"
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise SystemExit(f"ragon-forge ended with exit {process.returncode} before it answered")
        try:
            why = sc.case_errors(health, *sc.request_full(platform.base("forge"), health))
            if not why:
                return
        except (OSError, HTTPException, ValueError) as error:
            why = error
        time.sleep(0.5)
    raise SystemExit(f"the forge was not healthy within {READY_SECONDS} s: {why}")


def listener(process: subprocess.Popen[bytes], port: int) -> int:
    """The pid, among the forge's own processes, that listens on the port."""
    parent = psutil.Process(process.pid)
    for candidate in [parent, *parent.children(recursive=True)]:
        try:
            conns = candidate.net_connections(kind="tcp")
        except psutil.Error:
            continue
        if any(conn.status == "LISTEN" and conn.laddr.port == port for conn in conns):
            return candidate.pid
    raise SystemExit(f"port {port} is not held by the forge this run started")


def stop(process: subprocess.Popen[bytes]) -> None:
    """Ends the manager and the Forgejo it started; Forgejo outlives a killed manager."""
    try:
        parent = psutil.Process(process.pid)
        family = [*parent.children(recursive=True), parent]
    except psutil.NoSuchProcess:
        family = []
    for member in family:
        with contextlib.suppress(psutil.NoSuchProcess):
            member.kill()
    psutil.wait_procs(family, timeout=30)
    process.wait(timeout=30)


def wanted(platform: str) -> list[str]:
    """The tests that must run, by node id."""
    cases = [case["name"] for case in sc.load()["sidecars"]["forge"]["cases"]]
    recorded = "test_c1_recorded_request_gets_the_recorded_shape"
    return [
        *(f"{SUITE}::{recorded}[{platform}-forge-{name}]" for name in cases),
        f"{SUITE}::test_c2_live_node_listens_on_loopback_only_bar_declared_ports[forge]",
        f"{SUITE}::test_live_forge_answers_git_over_ssh",
    ]


def verdict(report: Path, expected: int) -> str:
    """Empty when every expected test ran and passed, else what is wrong."""
    cases = list(ET.parse(report).getroot().iter("testcase"))
    bad = [
        f"{case.get('name')}: {child.tag}"
        for case in cases
        for child in case
        if child.tag in ("skipped", "failure", "error")
    ]
    if bad:
        return "not passed: " + "; ".join(bad)
    return "" if len(cases) == expected else f"{len(cases)} tests ran, {expected} are expected"


def main() -> int:
    """Boots, tests and stops the forge; 0 only when every expected test passed."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--stage", type=Path, required=True)
    parser.add_argument("--platform", choices=("windows", "macos", "linux"), default="windows")
    parser.add_argument("--http", type=int)
    parser.add_argument("--ssh", type=int)
    args = parser.parse_args()
    with (
        contextlib.ExitStack() as claims,
        tempfile.TemporaryDirectory(prefix="ragon-forge-", ignore_cleanup_errors=True) as folder,
    ):
        http = args.http or claims.enter_context(claim_port())
        ssh = args.ssh or claims.enter_context(claim_port())
        if http == ssh and not (args.http and args.ssh):
            # A caller can name a port from the claim pool for just one listener.
            spare = claims.enter_context(claim_port())
            http, ssh = args.http or spare, args.ssh or spare
        os.environ["RAGON_SIDECAR_LIVE"] = args.platform
        os.environ["RAGON_SIDECAR_PORTS"] = json.dumps({"forge": http, "forge-ssh": ssh})
        work = Path(folder)
        process = boot(args.stage.resolve(), work, http, ssh)
        try:
            wait_ready(process, sc.LivePlatform(args.platform))
            os.environ["RAGON_SIDECAR_PIDS"] = json.dumps({"forge": listener(process, http)})
            tests = wanted(args.platform)
            report = work / "report.xml"
            command = [sys.executable, "-m", "pytest", "-v", "-rs", "-p", "no:cacheprovider"]
            code = subprocess.run(
                [*command, f"--junitxml={report}", *tests], cwd=ROOT, check=False
            ).returncode
            why = verdict(report, len(tests)) if report.is_file() else "pytest wrote no report"
            if process.poll() is not None:
                why = why or f"ragon-forge ended with exit {process.returncode} during the run"
        finally:
            stop(process)
    if code or why:
        print(f"::error::forge conformance: {why or f'pytest exit {code}'}", flush=True)
        return 1
    print(f"forge conformance: {len(tests)} live tests passed on ports {http} and {ssh}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
