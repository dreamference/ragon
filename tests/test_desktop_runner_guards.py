"""The desktop runner removes no cache it cannot place, and stamps no install that did not happen."""

import os
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.chat.desktop_runner import WEBVIEW_CACHE_DIR_NAME, DesktopRunner


@pytest.mark.parametrize("identifier", [None, ""])
def test_without_the_apps_identifier_no_cache_is_removed(identifier):
    # Without it the path would be ~/.local/share/Cache, which is not the app's.
    shared = Path("~/.local/share").expanduser() / WEBVIEW_CACHE_DIR_NAME
    shared.mkdir(parents=True)
    with (
        patch.object(DesktopRunner, "_app_identifier", return_value=identifier),
        patch("shutil.rmtree", side_effect=AssertionError("removed a cache")),
    ):
        assert DesktopRunner.clear_webview_cache() is False
    assert shared.is_dir()


def test_an_app_without_a_cache_folder_has_nothing_removed():
    app = Path("~/.local/share").expanduser() / "dev.dreamference.ragon"
    app.mkdir(parents=True)
    (app / "Cookies").write_text("session", encoding="utf-8")
    with (
        patch.object(DesktopRunner, "_app_identifier", return_value="dev.dreamference.ragon"),
        patch("shutil.rmtree", side_effect=AssertionError("removed a cache")),
    ):
        assert DesktopRunner.clear_webview_cache() is False
    assert (app / "Cookies").read_text(encoding="utf-8") == "session"


def test_an_install_that_left_no_node_modules_is_not_stamped(tmp_path):
    (tmp_path / "package-lock.json").write_text("{}", encoding="utf-8")
    DesktopRunner.mark_installed(tmp_path)
    assert not (tmp_path / "node_modules").exists()
    assert not DesktopRunner.packages_current(tmp_path)


@pytest.mark.skipif(sys.platform != "linux", reason="the headless desktop helper runs on Linux")
def test_desktop_proof_reports_missing_xkbcomp(tmp_path):
    common = Path(__file__).resolve().parents[1] / "runs" / "common.bash"
    for tool in ("Xvfb", "xauth", "ldd"):
        binary = tmp_path / tool
        binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        binary.chmod(0o755)
    xvfb_run = tmp_path / "xvfb-run"
    xvfb_run.write_text(
        '#!/bin/sh\nprintf "%s\n" "sh: 1: /usr/bin/xkbcomp: not found" > "$3"\nexit 1\n',
        encoding="utf-8",
    )
    xvfb_run.chmod(0o755)
    completed = subprocess.run(
        [
            "bash",
            "-ec",
            'source "$1"; prepare_linux_desktop_runtime "$2"',
            "--",
            str(common),
            str(xvfb_run),
        ],
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "RUN_EVIDENCE": str(tmp_path),
        },
        capture_output=True,
        text=True,
        check=False,
        timeout=10,
    )
    assert completed.returncode == 75, completed.stderr
    assert completed.stdout.strip() == "TOOLS-MISSING xkbcomp"
