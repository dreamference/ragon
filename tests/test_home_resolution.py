"""`Path.home()` and `~` resolve into the test's own home on every OS."""

import os
from pathlib import Path


def test_path_home_is_the_tests_home(tmp_path_factory):
    home = Path.home()
    assert Path(os.path.realpath(home)).is_relative_to(
        os.path.realpath(tmp_path_factory.getbasetemp())
    )
    assert Path(os.path.expanduser("~")) == home  # noqa: PTH111
    assert Path("~").expanduser() == home
    assert os.environ["HOME"] == str(home) or os.name == "nt"


def test_windows_state_folders_sit_under_the_tests_home():
    if os.name != "nt":
        return
    home = Path.home()
    for name in ("USERPROFILE", "APPDATA", "LOCALAPPDATA"):
        assert Path(os.environ[name]).is_relative_to(home)
