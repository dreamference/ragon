"""The built-ragon fixtures keep their scratch folders out of the real account home (#3861)."""

import sys
from pathlib import Path

import pytest

from tests import test_advisor_stream_real_app_server as advisor_stream
from tests.conftest import REAL_HOME, profile_home
from tests.test_ragon_old_outputs_built import account as old_outputs_account

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX scratch folders")


def _outside_the_real_home(folder: Path) -> bool:
    resolved = folder.resolve()
    return not any(resolved.is_relative_to(Path(h).resolve()) for h in (REAL_HOME, profile_home()))


def test_the_old_outputs_account_is_not_made_in_the_real_home(request):
    folder = old_outputs_account.__wrapped__(request)
    try:
        assert _outside_the_real_home(folder), f"{folder} is in the real home {REAL_HOME}"
        assert not str(folder.resolve()).startswith("/tmp/"), "ragon refuses its helpers there"
    finally:
        import shutil

        shutil.rmtree(folder, ignore_errors=True)


def test_the_advisor_stream_base_is_not_made_in_the_real_home(tmp_path, monkeypatch):
    stand_in = tmp_path / "ragon"
    stand_in.write_text("")
    monkeypatch.setattr(advisor_stream, "RAGON", stand_in)  # the fixture skips without a build
    generator = advisor_stream.base.__wrapped__()
    folder = next(generator)
    try:
        assert _outside_the_real_home(folder), f"{folder} is in the real home {REAL_HOME}"
        assert not str(folder.resolve()).startswith("/tmp/"), "ragon refuses its helpers there"
    finally:
        generator.close()
