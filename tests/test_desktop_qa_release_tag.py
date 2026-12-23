"""The desktop QA skips the install.sh leg when no release is published.

It reads the latest release tag from the /releases/latest redirect; with no published release that
redirect points at /releases.
"""

import re
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "qa" / "desktop_linux_qa.sh"


def tag(url: str) -> str:
    if sys.platform == "win32":
        pytest.skip("scripts/qa/desktop_linux_qa.sh is a Linux bash QA script")
    # The script is piped to the desktop on standard input, so the function is cut out of it.
    func = re.search(
        r"^release_tag\(\) \{.*?^\}", SCRIPT.read_text(encoding="utf-8"), re.S | re.M
    ).group(0)
    out = subprocess.run(
        ["bash", "-c", func + '\nrelease_tag "$1"', "_", url],
        capture_output=True,
        text=True,
        check=True,
    )
    return out.stdout.strip()


def test_tag_from_release_redirect():
    assert tag("https://github.com/dreamference/ragon/releases/tag/v0.10.0") == "0.10.0"


def test_no_release_gives_empty_tag():
    assert tag("https://github.com/dreamference/ragon/releases") == ""
    assert tag("") == ""


def test_install_leg_skips_without_release():
    text = SCRIPT.read_text(encoding="utf-8")
    assert 'skip "no published release' in text
    assert 'release_tag "$(curl' in text


def _run_exec_leg(tmp_path: Path, ragon_body: str) -> tuple[dict, str]:
    if sys.platform == "win32":
        pytest.skip("scripts/qa/desktop_linux_qa.sh is a Linux bash QA script")
    import json

    text = SCRIPT.read_text(encoding="utf-8")
    helpers = "\n".join(
        re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)
        for name in ("result", "started", "since", "exec_leg")
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    curl = bin_dir / "curl"
    curl.write_text('#!/usr/bin/env bash\nprintf "200 0.01\\n"\n', encoding="utf-8")
    curl.chmod(0o755)
    ragon = tmp_path / "fake-ragon"
    ragon.write_text("#!/usr/bin/env bash\n" + ragon_body, encoding="utf-8")
    ragon.chmod(0o755)
    work = tmp_path / "work"
    scratch = work / "home"
    scratch.mkdir(parents=True)
    driver = (
        f'export PATH="{bin_dir}:$PATH" QA_BROWSE_RETRY_SLEEP=0\n'
        f'WORK="{work}" SCRATCH_HOME="{scratch}" MODEL_PORT=8000\n'
        f'ragon="{ragon}" which_ragon="the fresh install"\n'
        f"{helpers}\n"
        'exec_leg LAN "box.local"\n'
    )
    done = subprocess.run(["bash", "-uo", "pipefail", "-c", driver], capture_output=True, text=True)
    assert done.returncode == 0
    line = next(row for row in done.stdout.splitlines() if row.startswith("QA-RESULT "))
    return json.loads(line[len("QA-RESULT ") :]), done.stderr


def test_exec_leg_retries_transient_mdns_browse_miss_then_passes(tmp_path: Path) -> None:
    count_file = tmp_path / "attempts"
    record, stderr = _run_exec_leg(
        tmp_path,
        f'n=$(( $(cat "{count_file}" 2>/dev/null || echo 0) + 1 ))\n'
        f'echo "$n" > "{count_file}"\n'
        'if [[ "$n" -lt 2 ]]; then\n'
        '  printf "Error: RAGON_NODE=box: no such node on this network.\\n  other 1.2.3.4 ready\\n" >&2\n'
        "  exit 1\n"
        "fi\n"
        'while [[ $# -gt 0 ]]; do [[ "$1" == "--output-last-message" ]] && out="$2"; shift; done\n'
        'printf "pong\\n" > "$out"\n',
    )
    assert record["status"] == "pass"
    assert count_file.read_text(encoding="utf-8").strip() == "2"
    assert stderr == ""


def test_exec_leg_preserves_error_line_when_other_nodes_follow(tmp_path: Path) -> None:
    count_file = tmp_path / "attempts"
    record, stderr = _run_exec_leg(
        tmp_path,
        f'n=$(( $(cat "{count_file}" 2>/dev/null || echo 0) + 1 ))\n'
        f'echo "$n" > "{count_file}"\n'
        'printf "Error: RAGON_NODE=box: no such node on this network.\\n'
        '  node-a 1.2.3.1 ready\\n  node-b 1.2.3.2 ready\\n  node-c 1.2.3.3 stopped\\n" >&2\n'
        "exit 1\n",
    )
    assert record["status"] == "fail"
    assert count_file.read_text(encoding="utf-8").strip() == "4"
    assert "Error: RAGON_NODE=box: no such node on this network." in record["detail"]
    assert stderr == ""
