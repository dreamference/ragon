"""Desktop QA (`desktop_linux_qa.sh`, `desk_office_guest.sh` and `run_desktop_qa.py`)."""

from __future__ import annotations

import os
import platform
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

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the Linux desktop's QA scripts")


def _executable(path: Path, body: str, shebang: str = "#!/usr/bin/env bash") -> Path:
    path.write_text(f"{shebang}\n{body}", encoding="utf-8")
    path.chmod(0o755)
    return path


def _run_office_skip(tmp_path: Path, tools: Path) -> tuple[list[str], str]:
    source = DESKTOP.read_text(encoding="utf-8")
    match = re.search(r"^office_skip\(\) \{.*?^\}", source, re.S | re.M)
    assert match is not None, "desktop_linux_qa.sh has no office_skip"
    script = (
        'result() { echo "RESULT|$1|$2|$3" >&2; }\n'
        + match.group(0)
        + '\noffice_skip\nfor arg in "${DESK_DESELECT[@]}"; do echo "$arg"; done\n'
    )
    done = subprocess.run(
        ["/bin/bash", "-uc", script],
        env={"PATH": str(tools), "HOME": str(tmp_path / "home")},
        capture_output=True,
        text=True,
        check=True,
    )
    return done.stdout.split(), done.stderr


def test_office_skip_reports_the_pdf_case_when_soffice_is_absent(tmp_path: Path) -> None:
    tools = tmp_path / "no-office-bin"
    tools.mkdir()
    for name in ("timeout", "tail", "tr", "sh", "bash", "env"):
        target = Path("/usr/bin") / name
        if not target.exists():
            target = Path("/bin") / name
        if target.exists():
            (tools / name).symlink_to(target)
    docs_bin = _executable(
        tmp_path / "ragon-docs",
        'import json\nprint(json.dumps({"pages": [{"page": 1, "text": "Vendor Registration"}]}))\n',
        shebang=f"#!{sys.executable}",
    )
    home = tmp_path / "home"
    home.mkdir()
    deselect, reported = _run_office_skip(tmp_path, tools)

    env = {
        **os.environ,
        "HOME": str(home),
        "PATH": str(tools),
        "RAGON_DOCS_BIN": str(docs_bin),
    }
    env.pop("RAGON_RELEASE_GATE", None)
    suite = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_desk_check_real_tools.py",
            "--noconftest",
            "-c",
            "/dev/null",
            "--rootdir",
            str(REPO),
            "-v",
            "-rs",
            "-p",
            "no:cacheprovider",
            "--basetemp",
            str(tmp_path / "basetemp"),
            *deselect,
        ],
        cwd=REPO,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert suite.returncode == 0, suite.stdout + suite.stderr
    pdf_case = (
        "test_desk_check_opens_a_reference_output_with_the_real_tools[vendor_form_filled.pdf]"
    )
    ran_on_desktop = f"{pdf_case} PASSED" in suite.stdout
    moved_to_guest = "pdf" in reported.lower() and "vendor_form_filled.pdf" in GUEST.read_text(
        encoding="utf-8"
    )
    assert ran_on_desktop or moved_to_guest, (
        "PDF case was skipped on the desktop without being reported or run on the guest:\n"
        f"office_skip: {reported.strip()}\n{suite.stdout}"
    )


def _init_origin(origin: Path) -> str:
    origin.mkdir()
    git = ["/usr/bin/git", "-C", str(origin)]
    subprocess.run([*git, "init", "-q", "--initial-branch=main"], check=True)
    for key, value in (
        ("user.name", "test"),
        ("user.email", "test@example.invalid"),
        ("uploadpack.allowFilter", "true"),
        ("uploadpack.allowAnySHA1InWant", "true"),
        ("uploadpack.allowReachableSHA1InWant", "true"),
    ):
        subprocess.run([*git, "config", key, value], check=True)
    pins = origin / "ragon-rs/desk-env/pins" / f"python-{platform.machine()}-unknown-linux-gnu.txt"
    pins.parent.mkdir(parents=True)
    pins.write_text("pypdf==1.0 --hash=sha256:0\n", encoding="utf-8")
    speech = origin / "scripts/qa/desktop_speech_qa.sh"
    speech.parent.mkdir(parents=True)
    _executable(speech, 'echo "speech ok"\n')
    subprocess.run([*git, "add", "-A"], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "initial"], check=True)
    return subprocess.run(
        [*git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()


def _install_qa_stand_ins(tmp_path: Path, origin: Path) -> Path:
    tools = tmp_path / "tools"
    tools.mkdir()
    _executable(
        tools / "git",
        "args=()\n"
        'for a in "$@"; do\n'
        f'  a="${{a/#https:\\/\\/github.com\\/dreamference\\/ragon.git/file://{origin}}}"\n'
        f'  a="${{a/#https:\\/\\/github.com\\/dreamference\\/ragon/file://{origin}}}"\n'
        '  args+=("$a")\n'
        "done\n"
        'exec /usr/bin/git "${args[@]}"\n',
    )
    _executable(
        tools / "curl",
        'case "$*" in\n'
        '  *releases/latest*redirect_url*) printf "https://github.com/dreamference/ragon/releases" ;;\n'
        '  *http_code*":3100/"*|*":3100/"*http_code*) printf "200" ;;\n'
        "esac\n",
    )
    _executable(tools / "netbird", "exit 1\n")
    _executable(tools / "soffice", 'echo "soffice missing" >&2\nexit 127\n')
    venv_py = _executable(
        tmp_path / "venv-python",
        'if [ "$2" = pip ]; then\n'
        '  mkdir -p "${PIP_CACHE_DIR:-/tmp}" && exit 0\n'
        'elif [ "$2" = build ]; then\n'
        '  mkdir -p "$5" && touch "$5/dreamference-0.0.0-py3-none-any.whl" && exit 0\n'
        'elif [ "$2" = pytest ]; then\n'
        '  /usr/bin/git rev-parse HEAD > "$QA_TESTED_COMMIT_FILE"\n'
        '  case "$*" in *test_desk_check_real_tools*) echo "3 passed in 0.01s" ;;'
        ' *) echo "10 passed in 0.01s" ;; esac\n'
        "  exit 0\n"
        "fi\n"
        f'exec "{sys.executable}" "$@"\n',
    )
    _executable(
        tools / "python3",
        'if [ "$1" = -m ] && [ "$2" = venv ]; then\n'
        f'  mkdir -p "$3/bin" && cp "{venv_py}" "$3/bin/python" && exit 0\n'
        "fi\n"
        f'exec "{sys.executable}" "$@"\n',
    )
    _executable(
        tools / "ssh",
        'host=""; remote=""\n'
        'for arg in "$@"; do\n'
        '  case "$arg" in desk|guest) host="$arg" ;; esac\n'
        '  remote="$arg"\n'
        "done\n"
        f'home="{tmp_path}/home-$host"\n'
        'mkdir -p "$home"\n'
        'cmd="$(sed -E \'s/systemd-run .* bash -s/bash -s/\' <<< "$remote")"\n'
        f'HOME="$home" QA_SYSTEM_RAGON_APP=/nonexistent QA_TESTED_COMMIT_FILE="{tmp_path}/$host-head"'
        f' PATH="{tools}:/usr/bin:/bin" /bin/bash -c "$cmd"\n'
        "rc=$?\n"
        'if [ "$host" = desk ]; then\n'
        f'  /usr/bin/git -C "{origin}" commit -q --allow-empty -m "landed between runs"\n'
        "fi\n"
        "exit $rc\n",
    )
    return tools


@pytest.mark.xfail(
    strict=True,
    reason="bug #5494: office guest clones main again instead of checking out the desktop commit",
)
def test_office_guest_runs_the_commit_the_desktop_tested(tmp_path: Path) -> None:
    origin = tmp_path / "origin"
    commit_a = _init_origin(origin)
    tools = _install_qa_stand_ins(tmp_path, origin)
    report_dir = tmp_path / "reports"
    node_home = tmp_path / "node-home"
    node_home.mkdir()

    done = subprocess.run(
        [
            sys.executable,
            str(DRIVER),
            "--host",
            "desk",
            "--office-guest",
            "guest",
            "--report-dir",
            str(report_dir),
            "--no-notify",
        ],
        env={**os.environ, "HOME": str(node_home), "PATH": f"{tools}:/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    desk_head = (tmp_path / "desk-head").read_text(encoding="utf-8").strip()
    guest_head = (tmp_path / "guest-head").read_text(encoding="utf-8").strip()
    assert desk_head == commit_a
    report_text = (report_dir / "latest.json").read_text(encoding="utf-8")
    assert guest_head == desk_head, (
        f"desktop tested {desk_head[:12]}, but office guest tested {guest_head[:12]}"
    )
    assert commit_a[:7] in report_text, "report does not name the tested commit"
