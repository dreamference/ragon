"""The daily desktop QA runs desk check's three office cases on a guest where soffice cannot start.

Where `soffice --version` fails on the desktop, its suite leaves out the DOCX, XLSX and PPTX cases
and says why; `run_desktop_qa.py` then runs them on the guest named by `--office-guest`. A guest
that fails, skips, is held or cannot be reached is a failed run, never a skipped one. Both shell
scripts and the driver are the real ones; `ssh`, `soffice` and the guest's `git` and `python3` are
stand-ins on PATH.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
QA = REPO / "scripts" / "qa"
DESKTOP = QA / "desktop_linux_qa.sh"
GUEST = QA / "desk_office_guest.sh"
DRIVER = QA / "run_desktop_qa.py"
SKIP_NAME = "Desk check: office files on this desktop"
GUEST_NAME = "Desk check: office files on the guest"

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the Linux desktop's QA scripts")


def stand_in(folder: Path, name: str, body: str) -> None:
    path = folder / name
    path.write_text("#!/bin/bash\n" + body, encoding="utf-8")
    path.chmod(0o755)


def office_skip(tmp_path: Path, soffice: str | None) -> tuple[list[str], str]:
    """Run the desktop script's `office_skip`; its pytest arguments and what it reported."""
    source = DESKTOP.read_text(encoding="utf-8")
    func = re.search(r"^office_skip\(\) \{.*?^\}", source, re.S | re.M)
    assert func, "desktop_linux_qa.sh has no office_skip"
    tools = tmp_path / "tools"
    tools.mkdir(exist_ok=True)
    for name in ("timeout", "tail", "tr"):
        if not (tools / name).exists():
            (tools / name).symlink_to(f"/usr/bin/{name}")
    if soffice is not None:
        stand_in(tools, "soffice", soffice)
    script = (
        'result() { echo "RESULT|$1|$2|$3" >&2; }\n'
        + func.group(0)
        + '\noffice_skip\nfor arg in "${DESK_DESELECT[@]}"; do echo "$arg"; done\n'
    )
    done = subprocess.run(
        ["/bin/bash", "-uc", script],
        env={"PATH": str(tools), "HOME": str(tmp_path)},
        capture_output=True,
        text=True,
        check=True,
    )
    return done.stdout.split(), done.stderr


def test_a_working_soffice_keeps_every_case_on_the_desktop(tmp_path):
    assert office_skip(tmp_path, "echo LibreOffice 24.2\n") == ([], "")


@pytest.mark.parametrize(
    "soffice", ["echo 'uno::RuntimeException' >&2; exit 134\n", None], ids=["aborts", "absent"]
)
def test_a_broken_soffice_leaves_out_exactly_the_office_cases_and_says_why(tmp_path, soffice):
    args, reported = office_skip(tmp_path, soffice)
    assert reported.startswith(f"RESULT|{SKIP_NAME}|skip|")
    assert "soffice --version failed" in reported
    if soffice:
        assert "uno::RuntimeException" in reported
    collected = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_desk_check_real_tools.py",
            "--collect-only",
            "-q",
            "-p",
            "no:cacheprovider",
            *args,
        ],
        cwd=REPO,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    left = [line.split("::")[1] for line in collected.splitlines() if "::" in line]
    assert sorted(left) == [
        "test_desk_check_opens_a_reference_output_with_the_real_tools[vendor_form_filled.pdf]",
        "test_desk_check_reports_a_file_that_is_not_an_office_document",
    ]


SOURCE_HEAD = "a" * 40


def mark(name: str, status: str) -> str:
    line = json.dumps({"name": name, "status": status, "detail": "d", "seconds": 1})
    return f"echo 'QA-RESULT {line}'"


def drive(
    tmp_path: Path,
    guest: str,
    *,
    desktop_skips: bool = True,
    alias: bool = True,
    booking: str | None = None,
    details: dict[str, str] | None = None,
) -> tuple[int, dict[str, str], list[str]]:
    """Run the driver against a stand-in ssh; exit code, check statuses, hosts contacted."""
    tools = tmp_path / "tools"
    tools.mkdir()
    desktop = mark(SKIP_NAME, "skip") if desktop_skips else mark("ragon --version", "pass")
    desktop += f"; echo QA-SOURCE-HEAD {SOURCE_HEAD}"
    calls = tmp_path / "calls"
    stand_in(
        tools,
        "ssh",
        'for arg in "$@"; do case "$arg" in desk|guest) host="$arg" ;; esac; done\n'
        f'echo "$host" >> {calls}\ncat > /dev/null\n'
        f'if [ "$host" = desk ]; then {desktop}; exit 0; fi\n{guest}\n',
    )
    home = tmp_path / "home"
    if booking is not None:
        (home / ".local/bin").mkdir(parents=True)
        stand_in(home / ".local/bin", "coord-fill", f"{booking}\n")
    command = [sys.executable, str(DRIVER), "--host", "desk", "--no-notify"]
    command += ["--report-dir", str(tmp_path / "report")]
    if alias:
        command += ["--office-guest", "guest"]
    env = {**os.environ, "HOME": str(home), "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    done = subprocess.run(command, env=env, capture_output=True, text=True, check=False)
    latest = tmp_path / "report" / "latest.json"
    assert latest.is_file(), done.stderr
    report = json.loads(latest.read_text(encoding="utf-8"))
    checks = {check["name"]: check["status"] for check in report["checks"]}
    if details is not None:
        details.update({check["name"]: check["detail"] for check in report["checks"]})
    return done.returncode, checks, calls.read_text(encoding="utf-8").split()


def test_the_skipped_cases_run_on_the_guest_and_pass(tmp_path):
    code, checks, hosts = drive(tmp_path, mark(GUEST_NAME, "pass"))
    assert (code, checks[GUEST_NAME], hosts) == (0, "pass", ["desk", "guest"])


@pytest.mark.parametrize(
    "guest",
    [
        mark(GUEST_NAME, "fail"),
        "exit 255",
        "true",
        mark(GUEST_NAME, "skip"),
        mark(GUEST_NAME, "pass") + "; exit 1",
    ],
    ids=["fails", "unreachable", "says-nothing", "skips", "dies-after-passing"],
)
def test_a_guest_that_did_not_prove_the_cases_fails_the_run(tmp_path, guest):
    code, checks, _ = drive(tmp_path, guest)
    assert code == 1
    assert checks[GUEST_NAME] == "fail"


def test_skipped_cases_with_no_guest_named_fail_the_run(tmp_path):
    code, checks, hosts = drive(tmp_path, "true", alias=False)
    assert (code, checks[GUEST_NAME], hosts) == (1, "fail", ["desk"])


@pytest.mark.parametrize(
    "booking, reason",
    [
        ("echo 'refused: in a counted run'; exit 77", "refused: in a counted run"),
        ("exit 77", "exited 77"),
        ("echo 'cannot read the bookings' >&2; exit 1", "cannot read the bookings"),
        ("exit 2", "exited 2"),
    ],
    ids=["held", "held-silently", "cannot-read", "dies-silently"],
)
def test_a_guest_is_not_contacted_unless_the_booking_check_says_free(tmp_path, booking, reason):
    details: dict[str, str] = {}
    code, checks, hosts = drive(
        tmp_path, mark(GUEST_NAME, "pass"), booking=booking, details=details
    )
    assert (code, checks[GUEST_NAME], hosts) == (1, "fail", ["desk"])
    assert reason in details[GUEST_NAME]


def test_a_guest_the_booking_check_calls_free_is_contacted(tmp_path):
    code, checks, hosts = drive(tmp_path, mark(GUEST_NAME, "pass"), booking="exit 0")
    assert (code, checks[GUEST_NAME], hosts) == (0, "pass", ["desk", "guest"])


def test_a_desktop_that_ran_the_cases_itself_needs_no_guest(tmp_path):
    code, checks, hosts = drive(tmp_path, "exit 255", desktop_skips=False)
    assert (code, hosts) == (0, ["desk"])
    assert GUEST_NAME not in checks


@pytest.mark.parametrize(
    "summary, code, status",
    [
        ("3 passed in 9.00s", 0, "pass"),
        ("3 passed, 1 warning in 9.00s", 0, "pass"),
        ("3 skipped in 0.10s", 0, "fail"),
        ("1 passed, 2 skipped in 9.00s", 0, "fail"),
        ("1 failed, 2 passed in 9.00s", 1, "fail"),
    ],
)
def test_the_guest_script_passes_only_when_all_three_cases_passed(tmp_path, summary, code, status):
    tools = tmp_path / "tools"
    tools.mkdir()
    # `git init <dir>`: a checkout holding only the pins the script installs from.
    stand_in(
        tools,
        "git",
        'for dir in "$@"; do :; done\n'
        'if [ "$1" = init ]; then\n'
        '  mkdir -p "$dir/ragon-rs/desk-env/pins"\n'
        '  echo "pypdf==1.0 --hash=sha256:0" > "$dir/ragon-rs/desk-env/pins/'
        'python-$(uname -m)-unknown-linux-gnu.txt"\n'
        'elif [ "$3" = rev-parse ]; then\n'
        f'  echo "{SOURCE_HEAD}"\n'
        "fi\n",
    )
    venv_python = tmp_path / "venv-python"
    stand_in(
        tmp_path,
        "venv-python",
        'if [ "$2" = pytest ]; then\n'
        '  [ "$RAGON_RELEASE_GATE" = 1 ] || exit 9\n'
        # pytest's shared /tmp folder may belong to another account on a guest.
        '  [[ "$*" == *"--basetemp $HOME/.cache/ragon-qa/office."*/tmp* ]] || exit 9\n'
        f"  echo '{summary}'; exit {code}\nfi\n"
        # pip fills its cache; it has to be inside the run's own folder.
        '[[ "$PIP_CACHE_DIR" == "$HOME/.cache/ragon-qa/office."*/pip ]] || exit 9\n'
        'mkdir -p "$PIP_CACHE_DIR" && touch "$PIP_CACHE_DIR/wheel"\n',
    )
    stand_in(tools, "python3-venv", f'mkdir -p "$1/bin" && cp {venv_python} "$1/bin/python"\n')
    stand_in(
        tools,
        "python3",
        f'if [ "$2" = venv ]; then exec python3-venv "$3"; fi\nexec {sys.executable} "$@"\n',
    )
    home = tmp_path / "home"
    keep = home / ".cache/ragon-qa/office/keep"
    keep.parent.mkdir(parents=True)
    keep.touch()
    env = {"HOME": str(home), "PATH": f"{tools}:/usr/bin:/bin", "QA_SOURCE_HEAD": SOURCE_HEAD}
    done = subprocess.run(
        ["/bin/bash", "-s"],
        input=GUEST.read_text(encoding="utf-8"),
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    marks = [line for line in done.stdout.splitlines() if line.startswith("QA-RESULT ")]
    assert len(marks) == 1, done.stdout + done.stderr
    check = json.loads(marks[0].removeprefix("QA-RESULT "))
    assert (check["name"], check["status"]) == (GUEST_NAME, status)
    # The run leaves nothing behind and removes nothing that was there before it.
    assert sorted((home / ".cache").rglob("*")) == [keep.parents[1], keep.parent, keep]
