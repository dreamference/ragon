"""Desktop QA (`desktop_linux_qa.sh`, `desk_office_guest.sh` and `run_desktop_qa.py`)."""

from __future__ import annotations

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


@pytest.mark.xfail(
    strict=True,
    reason="bug #5490: absent soffice skips the desk check PDF case without reporting it",
)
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
