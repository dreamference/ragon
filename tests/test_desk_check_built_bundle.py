"""`ragon desk check` as a user runs it: the built `ragon`, with a built desk bundle installed.

`test_desk_check_real_tools.py` starts the bundle's Python script from the source tree. Here
nothing is staged by hand: `ragon desk setup --from` installs the archive that
`scripts/build_desk_bundle.py` made, and `ragon desk check` opens every reference output of the
desk tasks with the bundle's own Python, LibreOffice and `ragon-docs`.

It needs `RAGON_BIN` (else the ragon built in this checkout), `ragon-docs` beside it,
`RAGON_DESK_BUNDLE_DIR` (the builder's `--out` folder) and `soffice`. Without them it skips, and
fails in a release-gate run (`RAGON_RELEASE_GATE=1`).
"""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import other_build
from tests.test_desk_check_real_tools import CASES, DESK, _need

RAGON = Path(os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path())
OFFICE = (".docx", ".pdf", ".pptx", ".xlsx")
REFERENCES = sorted(
    path.relative_to(DESK).as_posix()
    for path in DESK.glob("*/*/reference/**/*")
    if path.suffix in OFFICE
)
TEXTS = {f"{task}/reference/{name}": text for task, name, _, text in CASES}
PNG = b"\x89PNG\r\n\x1a\n"

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(os.name == "nt", reason="the bundle of this test's host is a POSIX one"),
]


@pytest.fixture(scope="module")
def desk(tmp_path_factory):
    """Runs `ragon desk` in a home of its own, with the built bundle installed there."""
    if reason := other_build(RAGON):
        pytest.skip(reason)
    ragon = _need(str(RAGON) if RAGON.is_file() else None, f"the built ragon ({RAGON})")
    docs = RAGON.with_name("ragon-docs")
    docs = _need(str(docs) if docs.is_file() else None, f"ragon-docs beside {RAGON}")
    bundle = _need(os.environ.get("RAGON_DESK_BUNDLE_DIR"), "RAGON_DESK_BUNDLE_DIR")
    office = _need(shutil.which("soffice"), "LibreOffice (soffice)")
    base = tmp_path_factory.mktemp("desk")
    for name in ("home", "work"):
        (base / name).mkdir()
    env = {
        "HOME": str(base / "home"),
        "CODEX_HOME": str(base / "home" / ".codex"),
        "PATH": os.pathsep.join([str(Path(office).parent), "/usr/bin", "/bin"]),
        "LANG": "C.UTF-8",
        "RAGON_DOCS_BIN": docs,
        "RAGON_DESK_AUTOFETCH": "0",  # only what the bundle brings, never a download
    }

    def run(*arguments):
        return subprocess.run(
            [ragon, "desk", *arguments],
            env=env,
            cwd=base / "work",
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )

    done = run("setup", "--from", bundle)
    assert done.returncode == 0, (done.stdout[-600:], done.stderr[-600:])
    return run


def test_the_references_are_those_of_all_office_tasks():
    assert {Path(name).suffix for name in REFERENCES} == set(OFFICE)
    assert set(TEXTS) <= set(REFERENCES) and len(REFERENCES) > 60


@pytest.mark.parametrize("name", REFERENCES)
def test_the_installed_desk_check_opens_a_reference_output(desk, name):
    file = DESK / name
    done = desk("check", str(file))
    said = (done.stdout[-800:], done.stderr[-800:])
    lines = done.stdout.splitlines()
    # A step that failed, or a missing LibreOffice, makes this another line.
    assert lines and lines[0] == f"Opened {file.name}.", said
    report = lines[: lines.index("Text excerpt")]
    # Whether a column is too narrow for its numbers depends on the fonts of the host. The exit
    # status must say that something was found, and nothing else.
    assert done.returncode == any(line.startswith("- ") for line in report), said
    if name in TEXTS:
        assert done.returncode == 0 and TEXTS[name] in done.stdout, said
    if file.suffix in (".pptx", ".xlsx"):  # for the others ragon-docs needs PDFium, an extra
        assert not any("ragon-docs output was unavailable" in line for line in report), said
    pages = [Path(line) for line in lines if line.endswith(".png")]
    assert pages and all(page.read_bytes().startswith(PNG) for page in pages), said


def test_the_installed_desk_check_refuses_a_file_that_is_no_document(desk, tmp_path):
    broken = tmp_path / "broken.docx"
    broken.write_text("not a document", encoding="utf-8")
    done = desk("check", str(broken))
    assert done.returncode == 2
    assert done.stdout.startswith("Could not open broken.docx:"), (done.stdout, done.stderr)
