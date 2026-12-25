"""Runs a check script or a cargo test on a hosted runner and prints its rows as numbers.

    python .github/scripts/runner_rows.py rows <first|second> <folder>
    python .github/scripts/runner_rows.py tests <cargo workspace>

One-off, for a throwaway branch. Exit 0 when the numbers are the ones expected for that build.
"""

import os
import re
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = next((ROOT / "scripts" / "qa").glob("windows_air*_loop*.py"))
KEPT = ROOT / "listing"
PLACES = ["v4", "v4-other", "v6", "mapped", "own"]
LABEL = re.compile(r"\b(tcp|udp)-(v4-other|v4|v6|mapped|own)-port([12])\b")
ROW = re.compile(r"^(ok  |FAIL) (.*?)(?:: exit (-?\d+), (\d+)(?: of \d+)? arrived.*)?$")
WANTED = [20, 0, 0, 5, 0, 20, 0, None, 0]


def number(match: re.Match) -> str:
    """The probe's number: 1-10 on the first port, 11-20 on the second, tcp before udp."""
    kind, place, port = match.groups()
    return f"P{(int(port) - 1) * 10 + PLACES.index(place) * 2 + (kind == 'udp') + 1:02d}"


def run_rows(folder: str) -> tuple[int, list, str]:
    """Runs the script once; its rows as (ok, exit, count), and what it printed."""
    done = subprocess.run(
        [sys.executable, str(SCRIPT), folder],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    rows = []
    for line in done.stdout.splitlines():
        row = ROW.match(line)
        if row:
            good, _, code, count = row.groups()
            rows.append((good == "ok  ", code, None if count is None else int(count)))
            tail = "" if count is None else f" exit {code}, count {count}"
            print(f"row {len(rows)}: {good.strip()}{tail}")
            # The ninth row carries the program's own last words.
            if len(rows) == 9:
                print("     " + line.split("arrived:", 1)[-1].strip()[-300:])
        elif line.startswith("RESULT:"):
            print("RESULT:", "PASS" if line == "RESULT: PASS" else "not PASS")
        elif "is listed by Windows" in line:
            print(f"filter {line.split(' ')[0][-2:]} listed: {line.endswith('True')}")
        else:
            print(LABEL.sub(number, line).replace(SCRIPT.name, "the script"))
    print(f"script exit {done.returncode}", flush=True)
    return done.returncode, rows, done.stdout


def keep_listing(folder: str, text: str) -> None:
    """Keeps the platform's own listing, and which entries decided when the rows run once more."""
    KEPT.mkdir(exist_ok=True)
    top = re.search(r"^files: (.+)$", text, re.MULTILINE)
    if top and (Path(top[1]) / "wfp.xml").is_file():
        (KEPT / "filters.xml").write_bytes((Path(top[1]) / "wfp.xml").read_bytes())
    # The category by its identifier, so the display language does not matter.
    category = "{0CCE9226-69AE-11D9-BED3-505054503030}"
    subprocess.run(
        ["auditpol", "/set", f"/subcategory:{category}", "/success:enable", "/failure:enable"],
        check=False,
    )
    since = (datetime.now() - timedelta(seconds=2)).strftime("%Y-%m-%dT%H:%M:%S")
    print("the rows once more, with the audit on")
    run_rows(folder)
    time.sleep(3)
    subprocess.run(["netsh", "wfp", "show", "state", f"file={KEPT / 'state.xml'}"], check=False)
    query = f"""
$ErrorActionPreference = 'Continue'
$rows = Get-WinEvent -FilterHashtable @{{LogName='Security'; Id=5156,5157; StartTime='{since}'}} |
  ForEach-Object {{ $x = [xml]$_.ToXml(); $d = @{{}}; $x.Event.EventData.Data | ForEach-Object {{ $d[$_.Name] = $_.'#text' }}
    [pscustomobject]@{{ Id = $_.Id; App = Split-Path -Leaf $d.Application; From = $d.SourceAddress; To = $d.DestAddress
      Port = $d.DestPort; Protocol = $d.Protocol; Filter = $d.FilterRTID; Layer = $d.LayerRTID }} }} |
  Where-Object {{ $_.App -match '^(powershell|python)' }}
$rows | Export-Csv -NoTypeInformation '{KEPT / "events.csv"}'
$rows | Group-Object Id, App, Protocol, Filter, Layer | Sort-Object Count -Descending |
  Select-Object -First 40 Count, Name | Format-Table -AutoSize | Out-String -Width 200
"""
    subprocess.run(["powershell.exe", "-NoProfile", "-Command", query], check=False)


def rows(build: str, folder: str) -> int:
    """Holds one build's rows against the numbers expected of it."""
    code, found, text = run_rows(folder)
    counts = [count for _, _, count in found]
    if build == "first":
        # The older build: rows 1 and 6 whole, row 2 not as wanted.
        as_expected = (
            code == 1
            and len(found) == 9
            and counts[0] == counts[5] == 20
            and not found[1][0]
            and bool(counts[1])
        )
    else:
        as_expected = (
            code == 0
            and counts == WANTED
            and all(good for good, _, _ in found)
            and found[8][1] != "0"
            and "'version': 1005" in text
            and text.count("is listed by Windows: True") == 2
        )
        if not as_expected:
            keep_listing(folder, text)
    print(f"{build} build: counts {counts}, {'as expected' if as_expected else 'NOT as expected'}")
    return 0 if as_expected else 1


def tests(workspace: str) -> int:
    """The unit tests of one module, by number."""
    done = subprocess.run(
        ["cargo", "test", "-p", "codex-windows-sandbox", "--lib", "wfp::"],
        cwd=workspace,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    results = re.findall(r"^test \S+ \.\.\. (\w+)$", done.stdout, re.MULTILINE)
    for place, result in enumerate(results, 1):
        print(f"test {place}: {result}")
    print("\n".join(re.findall(r"^test result: .*$", done.stdout, re.MULTILINE)))
    if done.returncode:
        print(done.stdout[-6000:])
    print(f"cargo exit {done.returncode}, {results.count('ok')} of 6 passed")
    return 0 if done.returncode == 0 and results == ["ok"] * 6 else 1


if __name__ == "__main__":
    # A long folder name, never the short form of a user's temporary folder.
    tempfile.tempdir = os.environ.get("RUNNER_TEMP") or None
    for name in ("TEMP", "TMP"):
        os.environ[name] = tempfile.gettempdir()
    sys.exit(rows(*sys.argv[2:4]) if sys.argv[1] == "rows" else tests(sys.argv[2]))
