"""`ragon desk check` on Windows paths past the old 260 character limit (#6488, #6486).

The checker is the bundled script itself. The filesystem stands in for Windows without long paths
enabled: it refuses a long path unless it carries the extended prefix, so the tests run anywhere.
"""

import os
import sys
from pathlib import Path

import pytest

DESK = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin"
PREFIX = "\\\\?\\"


def _units(path) -> int:
    """The length Windows counts: UTF-16 code units, two for a character beyond the basic plane."""
    return len(str(path).encode("utf-16-le", "surrogatepass")) // 2


@pytest.fixture
def desk_check(monkeypatch):
    monkeypatch.syspath_prepend(str(DESK))
    import desk_check

    return desk_check


@pytest.fixture
def windows_paths(desk_check, monkeypatch):
    monkeypatch.setattr(desk_check, "WINDOWS", True, raising=False)
    if os.name == "nt":
        return

    def limited(real, count):
        def call(*args, **kwargs):
            args = list(args)
            for index in range(min(count, len(args))):
                if not isinstance(args[index], (str, os.PathLike)):
                    continue
                path = os.fspath(args[index])
                if path.startswith(PREFIX):
                    args[index] = path[len(PREFIX) :]
                elif _units(path) >= 260:
                    raise FileNotFoundError(2, "The system cannot find the path specified", path)
            return real(*args, **kwargs)

        return call

    # Windows leaves an extended path as it is; `tempfile.mkdtemp` passes its result through this.
    abspath = os.path.abspath
    monkeypatch.setattr(
        os.path, "abspath", lambda path: path if str(path).startswith(PREFIX) else abspath(path)
    )

    for name, count in (("stat", 1), ("lstat", 1), ("mkdir", 1), ("rename", 2), ("replace", 2)):
        monkeypatch.setattr(os, name, limited(getattr(os, name), count))


def test_previews_of_a_long_basename_are_published(desk_check, tmp_path, monkeypatch, request):
    work = tmp_path / ("w" * 40)
    rendered = tmp_path / "rendered"
    work.mkdir()
    rendered.mkdir()
    for page in (1, 2, 3):
        (rendered / f"page-{page}.png").write_bytes(b"png")
    source = work / ("s" * 192 + ".pdf")
    monkeypatch.chdir(work)
    request.getfixturevalue("windows_paths")

    images = desk_check._publish(source, rendered)

    assert [image.name for image in images] == ["page-1.png", "page-2.png", "page-3.png"]
    # The paths that are printed stay ordinary ones, under the folder Work looks in.
    assert {image.parent.parent for image in images} == {work / "tmp" / "check" / source.name}
    assert all(Path(PREFIX + str(image)).exists() for image in images)


@pytest.mark.skipif(os.name != "nt", reason="requires the Windows filesystem")
def test_a_short_input_publishes_three_real_previews_twice(
    desk_check, tmp_path, monkeypatch, capsys
):
    from reportlab.pdfgen.canvas import Canvas

    # Keep the ordinary input below MAX_PATH and make the output layout exceed it.
    work = tmp_path / "work"
    work.mkdir()
    prefix_length = len(str(work)) + 1
    source = work / ("p" * (250 - prefix_length - len(".pdf")) + ".pdf")
    assert len(str(source)) == 250
    pdf = Canvas(str(source), pagesize=(200, 200))
    for page in range(1, 4):
        pdf.drawString(20, 100, f"Preview page {page}")
        pdf.showPage()
    pdf.save()
    (tmp_path / ".conversion.lock").touch()
    monkeypatch.chdir(work)

    def command(*args):
        return [sys.executable, "-B", str(DESK / "desk_tool.py"), *args]

    def render():
        status = desk_check.check(
            [str(source)], root=tmp_path, worker_command=command, docs_command=None
        )
        output = capsys.readouterr().out
        assert status == 0, output
        images = [Path(line) for line in output.splitlines() if line.endswith(".png")]
        assert [image.name for image in images] == [f"page-{n}.png" for n in range(1, 4)]
        assert all(len(str(image)) >= 260 for image in images)
        assert all(image.parent.parent == work / "tmp" / "check" / source.name for image in images)
        return images

    first = render()
    second = render()
    assert first[0].parent != second[0].parent
    for image in first + second:
        with Path(PREFIX + str(image)).open("rb") as stream:
            assert stream.read(8) == b"\x89PNG\r\n\x1a\n"


def _long_directory(root: Path) -> Path:
    directory = root / ("a" * 114) / ("b" * 114)
    extended = Path(PREFIX + str(directory)) if os.name == "nt" else directory
    extended.mkdir(parents=True)
    return directory


def test_an_existing_pdf_at_a_long_ordinary_path_is_opened(
    desk_check, tmp_path, monkeypatch, capsys, request
):
    file = _long_directory(tmp_path) / "packet.pdf"
    (Path(PREFIX + str(file)) if os.name == "nt" else file).write_bytes(b"%PDF-1.4")
    request.getfixturevalue("windows_paths")
    opened = []

    def stage(command, root, scratch, source, mode, action, *args):
        opened.append(str(source))
        raise desk_check.CheckError("stopped after the path reached the reader")

    monkeypatch.setattr(desk_check, "_stage", stage)

    desk_check.check([str(file)], root=tmp_path, worker_command=None, docs_command=None)

    assert opened == [PREFIX + str(file)], capsys.readouterr().out
    assert "Could not open packet.pdf:" in capsys.readouterr().out


def test_a_file_that_cannot_be_read_names_the_filesystem_error(desk_check, tmp_path, capsys):
    missing = tmp_path / "gone.pdf"

    assert (
        desk_check.check([str(missing)], root=tmp_path, worker_command=None, docs_command=None) == 2
    )

    assert f"Could not open gone.pdf: {os.strerror(2)}." in capsys.readouterr().out


def test_a_path_is_long_by_what_windows_counts(desk_check, tmp_path, monkeypatch, request):
    directory = tmp_path / ("\N{GRINNING FACE}" * 60) / ("\N{GRINNING FACE}" * 60)
    extended = Path(PREFIX + str(directory)) if os.name == "nt" else directory
    extended.mkdir(parents=True)
    file = directory / "packet.pdf"
    (extended / "packet.pdf").write_bytes(b"%PDF-1.4")
    assert len(str(file)) < 260 <= _units(file), "pytest's folder is too long for this case"
    request.getfixturevalue("windows_paths")
    opened = []

    def stage(command, root, scratch, source, mode, action, *args):
        opened.append(str(source))
        raise desk_check.CheckError("stopped after the path reached the reader")

    monkeypatch.setattr(desk_check, "_stage", stage)

    desk_check.check([str(file)], root=tmp_path, worker_command=None, docs_command=None)

    assert opened == [PREFIX + str(file)]


def test_a_long_unicode_pdf_path_is_rendered_by_the_worker(
    desk_check, tmp_path, monkeypatch, capsys
):
    """No stand-in: the worker reads and renders the file. Only on Windows is its path too long."""
    pytest.importorskip("pypdfium2")
    canvas = pytest.importorskip("reportlab.pdfgen.canvas")
    directory = tmp_path / ("\N{GRINNING FACE}" * 60) / ("\N{GRINNING FACE}" * 60)
    extended = Path(PREFIX + str(directory)) if os.name == "nt" else directory
    extended.mkdir(parents=True)
    file = directory / "packet.pdf"
    pdf = canvas.Canvas(str(extended / "packet.pdf"), pagesize=(200, 200))
    pdf.drawString(20, 100, "Preview page 1")
    pdf.save()
    work = tmp_path / "work"
    work.mkdir()
    (tmp_path / ".conversion.lock").touch()
    monkeypatch.chdir(work)

    def command(*args):
        return [sys.executable, "-B", str(DESK / "desk_tool.py"), *args]

    status = desk_check.check([str(file)], root=tmp_path, worker_command=command, docs_command=None)

    output = capsys.readouterr().out
    assert status == 0, output
    images = [Path(line) for line in output.splitlines() if line.endswith(".png")]
    assert [image.name for image in images] == ["page-1.png"], output
    assert images[0].read_bytes().startswith(b"\x89PNG")
