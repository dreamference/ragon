#!/usr/bin/env python3
"""Run the daily x86-64 Linux QA on a client desktop over SSH, from the node, and report it.

docs/dev/testing.md, "Daily QA on the idle machines". A user timer on the node runs this; it names
the desktop only by the SSH alias it is given, and the node under test by what the node is at run
time (its mDNS name, and its overlay name from the overlay client), so the repository holds no
host name or address.

    run_desktop_qa.py --host <ssh alias> [--office-guest <ssh alias>] [--report-dir DIR]
                      [--memory 6G] [--cpu 400%]

Where the desktop's `soffice --version` fails, its script leaves desk check's three office cases out
and says why; they then run on `--office-guest`, a Linux guest with a working LibreOffice
(scripts/qa/desk_office_guest.sh). The run fails when that guest fails them, cannot be reached, is not
reported free by the booking check, or none was named.

The desktop runs scripts/qa/desktop_linux_qa.sh, fed on standard input, inside a transient user
scope capped in memory and CPU, at the lowest CPU and I/O priority: it is someone's desktop. The
report is `<date>.json` and `<date>.md` (and the full log, `<date>.log`) in the report directory;
the owner is alerted (owner-notify) only when a check fails or the desktop cannot be reached.

`--platform macos` runs scripts/qa/macos_qa.sh instead (the light run on the old 8 GB Mac mini): no
systemd scope (macOS has none), `nice` and `taskpolicy -b` for the lowest priority, reports in
~/.local/state/dreamference/qa/macos, and a failure goes to the coordinator's inbox (coord-inbox
--action) instead of the owner.
"""

import argparse
import contextlib
import datetime
import json
import re
import shlex
import shutil
import socket
import subprocess
import sys
from pathlib import Path
from typing import Any

MACOS = "macos"
SCRIPTS = {
    "linux": Path(__file__).with_name("desktop_linux_qa.sh"),
    MACOS: Path(__file__).with_name("macos_qa.sh"),
}
OFFICE_GUEST_SCRIPT = Path(__file__).with_name("desk_office_guest.sh")
OFFICE_SKIPPED = "Desk check: office files on this desktop"
OFFICE_ON_GUEST = "Desk check: office files on the guest"
MAC_INSTALL_CHECKS = {
    "install.sh of the previous release",
    "install.sh of the latest release, ragon --version",
    "desktop app: dmg install",
}
STAND_IN = Path(__file__).parents[1] / "audit_model_server.py"
TITLES = {"linux": "Desktop QA", MACOS: "macOS QA"}
REPORTS = Path.home() / ".local/state/dreamference/qa"
INBOX = Path.home() / ".local/bin/coord-inbox"
NOTIFY = Path.home() / ".local/bin/owner-notify"
# The fleet's booking tool, where the node has one: `locked <box>` exits 0 when the box may be
# reached, 77 for a counted run.
FILL = Path.home() / ".local/bin/coord-fill"
MARK = "QA-RESULT "
PASS = "pass"
FAIL = "fail"
SKIP = "skip"
INCOMPLETE = "incomplete"
UNREACHABLE = "unreachable"
SSH_FAILED = 255


def overlay_name() -> str:
    """This node's name in the remote-access overlay, as its overlay client says now ("" if none)."""
    netbird = shutil.which("netbird")
    if not netbird:
        return ""
    try:
        out = subprocess.run(
            [netbird, "status", "--json"], capture_output=True, text=True, timeout=20, check=False
        ).stdout
        status = json.loads(out)
    except (OSError, subprocess.SubprocessError, ValueError):
        return ""
    if not status.get("management", {}).get("connected"):
        return ""
    return str(status.get("fqdn") or "")


def script_input(platform: str) -> bytes:
    """What the desktop's shell reads on standard input.

    The QA script, and before the Mac's the stand-in model server's source (``QA_STAND_IN``), which
    that Mac has no checkout to take from.
    """
    script = SCRIPTS[platform].read_bytes()
    if platform != MACOS:
        return script
    # `read`, not `$(cat <<...)`: the old bash of macOS misreads quotes in the latter.
    return (
        b"IFS= read -r -d '' QA_STAND_IN <<'QA_STAND_IN_END' || true\n"
        + STAND_IN.read_bytes()
        + b"QA_STAND_IN_END\n"
        + script
    )


def run_remote(
    host: str,
    platform: str,
    memory: str,
    cpu: str,
    env: dict[str, str],
    script: bytes | None = None,
) -> tuple[int | None, str]:
    """Run the QA script on the desktop; returns ssh's exit code (None: it timed out) and the output."""
    assignments = " ".join(f"{key}={shlex.quote(value)}" for key, value in env.items())
    # The remote login shell may be fish: one plain command line, nothing shell-specific.
    if platform == MACOS:
        remote = f"env {assignments} nice -n 19 taskpolicy -b bash -s"
    else:
        remote = (
            f"env {assignments} systemd-run --user --scope --quiet --collect"
            f" -p MemoryMax={memory} -p MemoryHigh={memory} -p MemorySwapMax=1G -p CPUQuota={cpu}"
            " -p IOWeight=10 nice -n 19 ionice -c 3 bash -s"
        )
    command = [
        "ssh",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=20",
        "-o",
        "ServerAliveInterval=60",
    ]
    try:
        done = subprocess.run(
            [*command, host, remote],
            input=script_input(platform) if script is None else script,
            capture_output=True,
            timeout=(1 if platform == MACOS else 3) * 3600,
            check=False,
        )
    except subprocess.TimeoutExpired as expired:
        output = expired.stdout or b""
        return None, output.decode(errors="replace") if isinstance(output, bytes) else str(output)
    return done.returncode, (done.stdout + done.stderr).decode(errors="replace")


def results(output: str) -> list[dict[str, Any]]:
    """The checks a QA script printed."""
    checks = []
    for line in output.splitlines():
        if line.startswith(MARK):
            with contextlib.suppress(ValueError):
                checks.append(json.loads(line[len(MARK) :]))
    return checks


def held(host: str) -> str:
    """Why nothing may run on ``host`` now ("" if it is free or the node books no machines).

    Only the booking check's exit 0 counts as free: a check that cannot answer refuses.
    """
    if not FILL.exists():
        return ""
    try:
        done = subprocess.run(
            [str(FILL), "locked", host], capture_output=True, text=True, timeout=60, check=False
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return f"the booking check could not run: {error}"
    if done.returncode == 0:
        return ""
    said = done.stdout.strip() or done.stderr.strip()
    return said or f"the booking check exited {done.returncode} with no output"


def run_office_guest(
    host: str | None, memory: str, cpu: str, source_head: str
) -> tuple[list[dict[str, Any]], str]:
    """The office cases on the guest: exactly one pass or fail check, and the guest's output."""
    output, checks, code = "", [], None
    if not host:
        why = "no guest was named (--office-guest)"
    elif not source_head:
        why = "the desktop did not report its source commit"
    elif why := held(host):
        why = f"the guest may not be reached: {why}"
    else:
        code, output = run_remote(
            host,
            "linux",
            memory,
            cpu,
            {"QA_SOURCE_HEAD": source_head},
            OFFICE_GUEST_SCRIPT.read_bytes(),
        )
        checks = [check for check in results(output) if check.get("name") == OFFICE_ON_GUEST]
        if code == SSH_FAILED:
            why = "could not reach the guest"
        elif code is None:
            why = "the guest run timed out"
        else:
            why = f"the guest run did not pass (ssh exit {code})"
    if code == 0 and len(checks) == 1 and checks[0].get("status") == PASS:
        return checks, output
    detail = str(checks[0].get("detail", "")) if len(checks) == 1 else ""
    failure = {"name": OFFICE_ON_GUEST, "status": FAIL, "seconds": 0}
    return [{**failure, "detail": f"{why}: {detail}" if detail else why}], output


def markdown(report: dict[str, Any]) -> str:
    """The report as a short Markdown table."""
    lines = [
        f"# {TITLES[report['platform']]}, {report['date']}",
        "",
        f"Result: **{report['result']}** (ssh exit {report['ssh_exit']}, {report['minutes']} min)",
        "",
    ]
    if report.get("source_head"):
        lines += [f"Source commit `{report['source_head']}`", ""]
    lines += [
        "| Check | Result | Seconds | Detail |",
        "| --- | --- | --- | --- |",
    ]
    for check in report["checks"]:
        detail = str(check["detail"]).replace("|", "\\|").replace("\n", " ")
        lines.append(f"| {check['name']} | {check['status']} | {check['seconds']} | {detail} |")
    return "\n".join(lines) + "\n"


def notify(text: str, platform: str) -> None:
    """A short alert (the coordinator's inbox for macOS, the owner otherwise); never fails the run."""
    if platform == MACOS:
        if INBOX.exists():
            subprocess.run(
                [str(INBOX), "add", f"macos-qa: {text}", "--action"],
                capture_output=True,
                timeout=60,
                check=False,
            )
    elif NOTIFY.exists():
        subprocess.run([str(NOTIFY), text], capture_output=True, timeout=60, check=False)


def main() -> int:
    """Run, write the report, alert on failure; exit 1 when the run failed."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", required=True, help="the desktop's SSH alias")
    parser.add_argument("--platform", choices=sorted(SCRIPTS), default="linux")
    parser.add_argument(
        "--office-guest", help="SSH alias of a Linux guest for the office cases the desktop skips"
    )
    parser.add_argument("--report-dir", type=Path, default=None)
    parser.add_argument("--memory", default="6G", help="the desktop scope's memory cap")
    parser.add_argument("--cpu", default="400%", help="the desktop scope's CPU quota")
    parser.add_argument("--no-notify", action="store_true", help="never alert the owner")
    args = parser.parse_args()
    if args.report_dir is None:
        args.report_dir = REPORTS / (MACOS if args.platform == MACOS else "desktop")

    started = datetime.datetime.now(datetime.UTC)
    env = {
        "QA_LAN_HOST": socket.gethostname().split(".")[0] + ".local",
        "QA_OVERLAY_HOST": "" if args.platform == MACOS else overlay_name(),
        "QA_MODEL_PORT": "8000",
        "QA_WEB_PORT": "3100",
    }
    code, output = run_remote(args.host, args.platform, args.memory, args.cpu, env)
    checks = results(output)
    source_match = re.search(r"^QA-SOURCE-HEAD ([0-9a-f]{40})$", output, re.MULTILINE)
    source_head = source_match.group(1) if source_match else ""
    if any(c.get("name") == OFFICE_SKIPPED and c.get("status") == SKIP for c in checks):
        guest, guest_output = run_office_guest(
            args.office_guest, args.memory, args.cpu, source_head
        )
        checks += guest
        output += f"\n== the office guest\n{guest_output}"
    failed = [check["name"] for check in checks if check.get("status") == FAIL]
    if not checks:
        result = UNREACHABLE if code == SSH_FAILED else "broken"
    elif failed or code != 0:
        result = FAIL
    elif args.platform == MACOS and not any(
        check["name"] in MAC_INSTALL_CHECKS and check.get("status") == PASS for check in checks
    ):
        result = INCOMPLETE
    else:
        result = PASS

    stamp = started.strftime("%Y-%m-%dT%H%MZ")
    report = {
        "date": started.isoformat(timespec="seconds"),
        "result": result,
        "platform": args.platform,
        "ssh_exit": code,
        "minutes": round((datetime.datetime.now(datetime.UTC) - started).total_seconds() / 60, 1),
        "checks": checks,
    }
    if source_head:
        report["source_head"] = source_head
    args.report_dir.mkdir(parents=True, exist_ok=True)
    (args.report_dir / f"{stamp}.json").write_text(json.dumps(report, indent=2) + "\n")
    (args.report_dir / f"{stamp}.md").write_text(markdown(report))
    (args.report_dir / f"{stamp}.log").write_text(output)
    for name in ("latest.json", "latest.md"):
        (args.report_dir / name).write_text(
            (args.report_dir / f"{stamp}{Path(name).suffix}").read_text()
        )
    print(markdown(report))  # noqa: T201 - the timer's journal

    if result != PASS and not args.no_notify:
        if result == FAIL and failed:
            what = "failed: " + "; ".join(failed)
        elif result == FAIL:
            what = f"ended with exit {code}"
        elif result == INCOMPLETE:
            what = "completed no install checks"
        else:
            what = "could not reach the machine" if result == UNREACHABLE else "printed no results"
        notify(
            f"{TITLES[args.platform]} {what}. Report: {args.report_dir / (stamp + '.md')}",
            args.platform,
        )
    return 0 if result == PASS else 1


if __name__ == "__main__":
    sys.exit(main())
