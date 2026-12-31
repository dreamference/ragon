"""`ragon desk check` run for real: the shipped `desk_tool.py check` against real files.

No stand-in for LibreOffice or `ragon-docs`: the check reopens the committed reference outputs
of four desk tasks (DOCX, XLSX, PPTX, PDF) with the real python-docx/openpyxl/python-pptx/pypdf
workers, converts them with the host `soffice`, renders previews with the installed `ragon-docs`,
and the test reads its real stdout. A release-gate run (`RAGON_RELEASE_GATE=1`) fails, not skips,
when `ragon-docs` is missing or an office case needs a missing `soffice`.
POSIX only (the bundle entry points are shell scripts).
"""

import os
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
BIN = REPO / "ragon-rs" / "desk-env" / "bin"
DESK = REPO / "tests" / "desk"
GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
pytestmark = pytest.mark.skipif(os.name == "nt", reason="the bundle launcher is POSIX shell")

# (task folder, reference file, first facts line, text the real worker must read out of the file)
CASES = [
    (
        "doc/01_letter_from_bullets",
        "lease_renewal_letter.docx",
        "1 page.",
        "REF-LEASE-408",
    ),
    (
        "sheet/01_sales_totals_by_region",
        "sales_totals.xlsx",
        "Formulas recalculated with LibreOffice.",
        "Revenue: 500",
    ),
    (
        "slides/01_deck_from_meeting_notes",
        "ops_meeting.pptx",
        "6 slides.",
        "Forklift refresher training booked for 24 March",
    ),
    (
        "pdf/01_fill_form_from_data_sheet",
        "vendor_form_filled.pdf",
        "1 page.",
        "Vendor Registration",
    ),
]


def _need(tool: str | None, what: str) -> str:
    if tool:
        return tool
    if GATE:
        pytest.fail(f"{what} is missing in a release-gate run")
    pytest.skip(f"{what} is not installed")


@pytest.fixture(scope="module")
def desk(tmp_path_factory: pytest.TempPathFactory) -> dict[str, object]:
    docs = Path.home() / ".local/share/dreamference/ragon/bin/ragon-docs"
    docs_bin = _need(
        os.environ.get("RAGON_DOCS_BIN")
        or (str(docs) if docs.is_file() else shutil.which("ragon-docs")),
        "ragon-docs",
    )
    base = tmp_path_factory.mktemp("desk")
    root = base / "desk"
    shutil.copytree(BIN, root / "bin", ignore=shutil.ignore_patterns("__pycache__"))
    (root / ".conversion.lock").touch()
    site = sysconfig.get_path("purelib")
    # The bundle's interpreter is the real one; only its package path points at the test venv.
    python = root / "python" / "bin" / "python3"
    python.parent.mkdir(parents=True)
    python.write_text(
        f"""#!/bin/sh
if [ "$1" = -I ] && [ "$2" = -S ]; then
    shift 3
    exec {sys.executable} -I -S -B -c \
'import sys, runpy; sys.path.append("{site}"); sys.argv = sys.argv[1:]; \
runpy.run_path(sys.argv[0], run_name="__main__")' "$@"
fi
exec {sys.executable} "$@"
""",
        encoding="utf-8",
    )
    python.chmod(0o755)
    home = base / "home"
    home.mkdir()
    env = {
        **os.environ,
        "HOME": str(home),
        "RAGON_DOCS_BIN": docs_bin,
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    work = base / "cwd"
    work.mkdir()
    return {"root": root, "env": env, "cwd": work}


def _check(
    desk: dict[str, object], file: Path, *, soffice: str | None = None
) -> subprocess.CompletedProcess[str]:
    root = desk["root"]
    assert isinstance(root, Path)
    env = desk["env"]
    assert isinstance(env, dict)
    if soffice:
        env = {**env, "PATH": os.pathsep.join([str(Path(soffice).parent), "/usr/bin", "/bin"])}
    return subprocess.run(
        [
            str(root / "python/bin/python3"),
            "-I",
            "-S",
            "-B",
            str(root / "bin/desk_tool.py"),
            "check",
            str(file),
        ],
        env=env,  # type: ignore[arg-type]
        cwd=str(desk["cwd"]),
        text=True,
        capture_output=True,
        timeout=240,
        check=False,
    )


@pytest.mark.parametrize("task, name, fact, text", CASES, ids=[c[1] for c in CASES])
def test_desk_check_opens_a_reference_output_with_the_real_tools(desk, task, name, fact, text):
    soffice = None
    if not name.endswith(".pdf"):
        soffice = _need(shutil.which("soffice"), "LibreOffice (soffice)")
    done = _check(desk, DESK / task / "reference" / name, soffice=soffice)
    assert done.returncode == 0, (done.stdout[-400:], done.stderr[-400:])
    lines = done.stdout.splitlines()
    assert lines[0] == f"Opened {name}."
    assert fact in lines[1:4], lines[:5]
    assert text in done.stdout
    # Every preview the check names is a real rendered page image.
    previews = [Path(line) for line in lines if line.endswith(".png")]
    if name.endswith(".pdf"):
        assert previews, lines
    for image in previews:
        assert image.is_file() and image.stat().st_size > 1000, image


def test_desk_check_reports_a_file_that_is_not_an_office_document(desk, tmp_path):
    bad = tmp_path / "broken.docx"
    bad.write_text("not a document", encoding="utf-8")
    done = _check(desk, bad)
    assert done.returncode == 2
    assert done.stdout.splitlines()[0].startswith("Could not open broken.docx:")
