"""`ragon desk check` on Windows paths past the old 260 character limit (#6488).

The checker is the bundled script itself. The filesystem stands in for Windows without long paths
enabled: it refuses a long path unless it carries the extended prefix, so the tests run anywhere.
"""

import os
from pathlib import Path

import pytest

DESK = Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin"
PREFIX = "\\\\?\\"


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
                elif len(path) >= 260:
                    raise FileNotFoundError(2, "The system cannot find the path specified", path)
            return real(*args, **kwargs)

        return call

    # Windows leaves an extended path as it is; `tempfile.mkdtemp` passes its result through this.
    abspath = os.path.abspath
    monkeypatch.setattr(os.path, "abspath", lambda path: path if str(path).startswith(PREFIX) else abspath(path))

    for name, count in (("stat", 1), ("lstat", 1), ("mkdir", 1), ("rename", 2), ("replace", 2)):
        monkeypatch.setattr(os, name, limited(getattr(os, name), count))


@pytest.mark.xfail(strict=True, reason="bug #6488: previews of a long basename are not published")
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
    assert all(os.path.exists(PREFIX + str(image)) for image in images)
