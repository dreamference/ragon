"""`ragon-admin` of an installed Mac node: its wrapper, its one command group and what it knows of itself."""

import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.advisor import native_model_server
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.cli.advisor_command import AdvisorCommand

REPO = Path(__file__).resolve().parents[1]
needs_sh = pytest.mark.skipif(sys.platform == "win32", reason="the wrapper is a Mac's shell script")


@pytest.fixture
def ragon_admin(tmp_path):
    """Starts `ragon-admin` as a Mac's terminal does: a link, the engine's folder and its packed Python."""
    engine = tmp_path / "prefix with a space" / "engine-1.2.3"
    python = engine / "sidecars/python/bin/python3"
    python.parent.mkdir(parents=True)
    # The packed Python finds the package in its own folder; this one finds it in the repository.
    python.write_text(
        '#!/bin/sh\n[ "$1 $2" = "-I -B" ] || exit 64\nshift 2\n'
        f'cd "{REPO}" && exec "{sys.executable}" -B "$@"\n'
    )
    python.chmod(0o755)
    (engine / "bin").mkdir()
    for program in (REPO / "bin").glob("*"):
        shutil.copy2(program, engine / "bin")
    (engine.parent / "engine").symlink_to(engine.name)
    link = tmp_path / "ragon-admin"
    link.symlink_to(engine.parent / "engine/bin/ragon-admin")

    def start(*words):
        return subprocess.run(
            ["/usr/bin/env", str(link), *words],
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": "/usr/bin:/bin", "HOME": str(tmp_path / "home")},
        )

    return start


@needs_sh
@pytest.mark.parametrize(
    ("words", "code"), [([], 0), (["--help"], 0), (["server", "start"], 2), (["node", "a b"], 2)]
)
def test_the_program_names_what_a_mac_has_and_has_not(ragon_admin, words, code):
    done = ragon_admin(*words)
    assert done.returncode == code, done.stderr
    assert "ragon-admin advisor {setup,status,remove}" in done.stdout
    assert "`ragon server`" in done.stdout and "`ragon node`" in done.stdout


@needs_sh
@pytest.mark.skipif(sys.platform != "win32" and os.geteuid() == 0, reason="root is refused")
def test_the_program_runs_the_advisors_commands(ragon_admin):
    done = ragon_admin("advisor", "--help")
    assert done.returncode == 2, done.stderr  # as every ragon-admin answers it
    assert all(word in done.stdout for word in ("setup --half", "status", "remove [--purge]"))


def test_root_is_sent_back_to_the_user_who_paired(monkeypatch, capsys):
    from dreamference.cli.mac_admin import MacAdmin

    monkeypatch.setattr(os, "geteuid", lambda: 0, raising=False)
    monkeypatch.setattr(AdvisorCommand, "run", lambda words: pytest.fail("it ran as root"))
    assert MacAdmin.run(["advisor", "status"]) == 1
    assert "without sudo" in capsys.readouterr().out


def test_an_installed_mac_goes_by_the_name_its_peers_know(monkeypatch):
    """The daemon's id is in the daemon's home, and a Mac's host name can differ from the paired one."""
    server = native_model_server.NativeModelServer
    monkeypatch.setattr(server, "installed_mac", staticmethod(lambda: True))
    monkeypatch.setattr(socket, "gethostname", lambda: "other.lan")
    asked = []

    def run(words, **options):
        asked.append(words)
        return SimpleNamespace(stdout="0123456789abcdef\nmini-1.local\n")

    monkeypatch.setattr(subprocess, "run", run)
    names = AdvisorCommand._own_names()
    assert {"0123456789abcdef", "mini-1.local", "mini-1", "other"} <= names
    assert asked == [["/usr/local/lib/ragon/bin/ragon", "node", "id"]]


@pytest.mark.parametrize("installed", [False, True])
@pytest.mark.parametrize("isolated", [False, True])
def test_only_an_installed_mac_starts_the_front_isolated(
    tmp_path, monkeypatch, isolated, installed
):
    server = native_model_server.NativeModelServer
    monkeypatch.setattr(server, "installed_mac", staticmethod(lambda: installed))
    engine = ProcessAdvisorEngine(tmp_path, lambda: None)
    monkeypatch.setattr(sys, "flags", SimpleNamespace(isolated=int(isolated)))
    front = engine.command(["stage"], tmp_path, 0)
    module = ["-m", "dreamference.advisor.http_server"]
    assert front[1:5] == ["-I", "-B", *module] if isolated and installed else front[1:3] == module
