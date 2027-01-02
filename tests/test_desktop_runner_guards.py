"""The desktop runner removes no cache it cannot place, and stamps no install that did not happen."""

import os
import shutil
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


@pytest.mark.skipif(sys.platform != "linux", reason="the headless desktop helper runs on Linux")
@pytest.mark.parametrize("stage", ["precheck", "post_unpack"])
def test_desktop_proof_reads_full_ldd_output_under_pipefail(tmp_path: Path, stage: str) -> None:
    """A missing shared library before a large ldd listing must still fail under pipefail."""
    common = Path(__file__).resolve().parents[1] / "runs" / "common.bash"
    bindir = tmp_path / "bin"
    bindir.mkdir()
    for name in (
        "awk",
        "bash",
        "cat",
        "chmod",
        "grep",
        "mkdir",
        "rm",
        "sed",
        "sh",
        "tail",
        "tee",
        "true",
    ):
        found = shutil.which(name)
        assert found is not None, f"missing required test tool {name}"
        (bindir / name).symlink_to(found)

    ldd = bindir / "ldd"
    ldd.write_text(
        "#!/bin/sh\n"
        'exec awk \'BEGIN { print "\\tlibmissing.so.0 => not found"; '
        'for (i = 0; i < 5000; i++) print "\\tlibc.so.6 => /lib/libc.so.6 (0x00000000)" }\'\n',
        encoding="utf-8",
    )
    ldd.chmod(0o755)

    if stage == "precheck":
        for name in ("Xvfb", "xauth", "xvfb-run"):
            tool = bindir / name
            tool.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            tool.chmod(0o755)
    else:
        standins = {
            "apt-cache": 'printf "  Candidate: 1.0\\n"',
            "apt-get": (
                'if [ "$1" = "-s" ]; then printf "Inst xvfb (1.0)\\n"; exit 0; fi\n'
                'if [ "$1" = "download" ]; then : > ./xvfb.deb; exit 0; fi\n'
                "exit 1"
            ),
            "dpkg-architecture": 'printf "x86_64-linux-gnu\\n"',
            "dpkg-deb": (
                'mkdir -p "$3/usr/bin"\n'
                "for tool in xvfb-run Xvfb xauth; do\n"
                '    printf "#!/bin/sh\\nexit 0\\n" > "$3/usr/bin/$tool"\n'
                '    chmod +x "$3/usr/bin/$tool"\n'
                "done"
            ),
        }
        for name, body in standins.items():
            tool = bindir / name
            tool.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
            tool.chmod(0o755)

    target = tmp_path / "Ragon"
    target.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    target.chmod(0o755)
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    fixture = tmp_path / "fixture"
    fixture.mkdir()

    completed = subprocess.run(
        [
            "bash",
            "-eo",
            "pipefail",
            "-c",
            'source "$1"; fixture=$3 prepare_linux_desktop_runtime "$2"',
            "--",
            str(common),
            str(target),
            str(fixture),
        ],
        env={
            **os.environ,
            "PATH": str(bindir),
            "RUN_EVIDENCE": str(evidence),
        },
        capture_output=True,
        text=True,
        check=False,
        timeout=15,
    )
    assert completed.returncode == 1, completed.stdout + completed.stderr
    expected = (
        "Missing desktop runtime dependencies"
        if stage == "precheck"
        else "Unresolved shared libraries remain"
    )
    assert expected in completed.stderr
    assert "libmissing.so.0 => not found" in completed.stderr


def test_desktop_runner_install_packages_and_codex_builder_build_web_ui_pass_ignore_scripts(
    tmp_path, monkeypatch
):
    """Check the actual subprocess arguments of both source builders."""
    from dreamference.chat import desktop_runner
    from dreamference.runner import codex_branded_builder

    ui = tmp_path / "ui"
    electron = tmp_path / "electron"
    for project in (ui, electron):
        project.mkdir()
        (project / "package.json").write_text("{}", encoding="utf-8")
    monkeypatch.setattr(desktop_runner, "UI_DIR", ui)
    monkeypatch.setattr(desktop_runner, "ELECTRON_DIR", electron)
    monkeypatch.setattr(codex_branded_builder, "WEB_UI_DIR", ui)
    with (
        patch("shutil.which", return_value="/tools/npm"),
        patch("subprocess.call", return_value=0) as call,
    ):
        assert DesktopRunner.install_packages()
        codex_branded_builder.CodexBrandedBuilder.build_web_ui()
    installs = [item.args[0] for item in call.call_args_list if item.args[0][1] == "ci"]
    assert len(installs) == 3
    assert all("--ignore-scripts" in argv for argv in installs), installs
