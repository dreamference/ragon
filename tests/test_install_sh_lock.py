"""install.sh and whoever else changes the same folder at the same time.

`ragon update` holds `bin/.install.lock` while it changes the programs, `VERSION` and the install record;
install.sh holds the same lock for the same files (tracker #2703), then the node's virtualenv's own.
"""

# ruff: noqa: F811 (the fixtures of test_release_install)
import hashlib
import os
import subprocess
import sys
import threading
import time
from itertools import pairwise
from pathlib import Path

import pytest

from tests import test_release_install as base
from tests.test_release_install import (  # noqa: F401 (fixtures)
    binaries,
    logged,
    node_release,
    release_keys,
    release_server,
    run_install,
)

fcntl = pytest.importorskip("fcntl")
FLOCK = Path("/usr/bin/flock")
pytestmark = pytest.mark.skipif(
    sys.platform != "linux" or not FLOCK.exists(),
    reason="util-linux's flock looks at the lock here",
)

BUSY = "another install or `ragon update` is at work"


@pytest.fixture
def shared(tmp_path):
    folder = tmp_path / "shared"
    (folder / "bin").mkdir(parents=True)
    return folder


def install(tmp_path, server, *options, who="home", role="client", **env):
    home = tmp_path / who
    home.mkdir(exist_ok=True)
    env = {"RAGON_INSTALL_DIR": str(tmp_path / "shared"), "WHO": who, **env}
    return run_install(home, server, "--role", role, *options, env_extra=env)


def held(lock):
    """The lock as `ragon update` takes it."""
    file = os.open(lock, os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(file, fcntl.LOCK_EX)
    return file


def files(folder):
    found = {}
    for path in sorted(folder.rglob("*")):
        if path.is_file():
            found[str(path.relative_to(folder))] = path.read_bytes()
    return found


def test_an_install_during_an_update_waits_then_stops_with_nothing_changed(
    tmp_path,
    release_server,
    shared,
    monkeypatch,
):
    monkeypatch.setitem(base.FAKE_TOOLS, "sleep", 'echo "$1" >> "$HOME/sleep.log"')
    (shared / "bin/ragon").write_text("the update's\n")
    (shared / "VERSION").write_text("v9.9.8\n")
    lock = held(shared / "bin/.install.lock")
    try:
        before = files(shared)
        result = install(tmp_path, release_server(binaries()))
        assert files(shared) == before
        assert result.returncode == 1, result.stdout + result.stderr
        assert BUSY in result.stderr and str(shared) in result.stderr
        assert "Nothing was installed" in result.stderr
        assert len(logged(tmp_path / "home", "sleep.log").splitlines()) >= 10, "it did not wait"
    finally:
        os.close(lock)
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert (shared / "VERSION").read_text() == "v9.9.9\n"


def test_an_install_goes_on_when_the_update_is_done(
    tmp_path,
    release_server,
    shared,
    monkeypatch,
):
    monkeypatch.setitem(
        base.FAKE_TOOLS, "sleep", 'echo "$1" >> "$HOME/sleep.log"; exec /usr/bin/sleep 0.2'
    )
    lock = held(shared / "bin/.install.lock")
    ended = threading.Event()

    def update_ends():
        while not ended.wait(0.05):
            if len(logged(tmp_path / "home", "sleep.log").splitlines()) >= 3:
                break
        os.close(lock)

    updating = threading.Thread(target=update_ends)
    updating.start()
    try:
        result = install(tmp_path, release_server(binaries()))
    finally:
        ended.set()
        updating.join()
    assert result.returncode == 0, result.stdout + result.stderr
    assert len(logged(tmp_path / "home", "sleep.log").splitlines()) >= 3, "it did not wait"
    assert "from the release" in (shared / "bin/ragon").read_text()


def test_the_lock_is_held_for_every_file_and_given_back(
    tmp_path,
    release_server,
    shared,
    monkeypatch,
):
    # A lock that somebody holds is one that this does not get.
    monkeypatch.setitem(
        base.FAKE_TOOLS,
        "mv",
        r"""
for file in "$@"; do :; done
case "$file" in "$RAGON_INSTALL_DIR"/*)
    if /usr/bin/flock -n "$RAGON_INSTALL_DIR/bin/.install.lock" true; then now=free; else now=held; fi
    echo "$now ${file#"$RAGON_INSTALL_DIR"/}" >> "$HOME/mv.log";;
esac
exec /usr/bin/mv "$@"
""",
    )
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    placed = logged(tmp_path / "home", "mv.log").splitlines()
    wanted = ["ragon-install-record", "bin/ragon", "bin/codex-code-mode-host", "VERSION"]
    assert {f"held {name}" for name in wanted} <= set(placed), placed
    assert [line for line in placed if not line.startswith("held ")] == []
    lock = shared / "bin/.install.lock"
    assert lock.stat().st_mode & 0o777 == 0o600
    subprocess.run([FLOCK, "-n", lock, "true"], check=True)


@pytest.mark.parametrize("put", ["link", "folder"])
def test_a_lock_that_is_no_file_of_its_own_is_refused_before_the_download(
    tmp_path,
    release_server,
    shared,
    put,
):
    lock = shared / "bin/.install.lock"
    (tmp_path / "theirs").write_text("theirs\n")
    lock.symlink_to(tmp_path / "theirs") if put == "link" else lock.mkdir()
    server = release_server(binaries())
    result = install(tmp_path, server)
    assert result.returncode == 1
    assert f"{lock} is not a plain file" in result.stderr and "Nothing was" in result.stderr
    assert server.requests == []
    assert (tmp_path / "theirs").read_text() == "theirs\n"
    assert not (shared / "bin/ragon").exists()


def test_a_lock_of_another_user_is_named(tmp_path, release_server, shared):
    if os.geteuid() == 0:
        pytest.skip("root opens every file")
    lock = shared / "bin/.install.lock"
    lock.write_text("")
    lock.chmod(0o000)
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 1
    assert f"cannot open {lock}" in result.stderr and "Nothing was installed" in result.stderr
    assert not (shared / "bin/ragon").exists()


def test_two_node_installs_at_once_take_turns_and_both_end(
    tmp_path,
    release_server,
    shared,
    monkeypatch,
):
    """The order is `bin/.install.lock`, given back, then the virtualenv: nobody waits while holding one."""
    # The first install stands still at its first file until the second has come as far, or 5 s are over.
    monkeypatch.setitem(
        base.FAKE_TOOLS,
        "mv",
        r"""
for file in "$@"; do :; done
case "$file" in "$RAGON_INSTALL_DIR"/*)
    echo "$WHO" >> "$MOVES"
    if [ "$WHO" = first ] && [ ! -e "$HOME/stood" ]; then
        : > "$HOME/stood"
        i=0
        while [ "$i" -lt 50 ] && ! grep -q second "$MOVES"; do /usr/bin/sleep 0.1; i=$((i + 1)); done
    fi;;
esac
exec /usr/bin/mv "$@"
""",
    )
    moves = tmp_path / "moves.log"
    server = release_server(node_release())
    options = ("--no-advertise", "--no-host-setup", "--no-model", "--no-app")
    results = {}

    def run(who):
        env = {"RAGON_VENV": str(tmp_path / "venv"), "MOVES": str(moves)}
        results[who] = install(tmp_path, server, *options, who=who, role="node", **env)

    first = threading.Thread(target=run, args=("first",))
    second = threading.Thread(target=run, args=("second",))
    first.start()
    end = time.monotonic() + 60
    while not moves.exists() and first.is_alive() and time.monotonic() < end:
        time.sleep(0.05)
    second.start()
    first.join()
    second.join()
    said = {who: result.stdout + result.stderr for who, result in results.items()}
    assert sorted(results) == ["first", "second"], "one of them never ended"
    assert results["first"].returncode == 0, said["first"]
    if results["second"].returncode != 0:
        assert "another install" in results["second"].stderr, said["second"]
    # One after the other, never mixed.
    turns = moves.read_text().split()
    changes = sum(before != after for before, after in pairwise(turns))
    assert changes <= 1, turns
    # And what is there belongs together.
    assert (shared / "VERSION").read_text() == "v9.9.9\n"
    record = (shared / "ragon-install-record").read_text().splitlines()
    for path in [*(shared / "bin").iterdir(), shared / "VERSION"]:
        if path.name != ".install.lock":
            sum_ = hashlib.sha256(path.read_bytes()).hexdigest()
            assert f"file\t{sum_}\t{path.relative_to(shared)}" in record
    assert (tmp_path / "venv/bin/ragon-admin").exists()


@pytest.fixture
def without(tmp_path, monkeypatch):
    """A `PATH` with everything this machine has but the named programs."""

    def path(*missing):
        tools = tmp_path / "tools"
        tools.mkdir()
        for program in {*Path("/usr/bin").iterdir(), *Path("/bin").iterdir()}:
            if not program.name.startswith(missing) and not (tools / program.name).is_symlink():
                (tools / program.name).symlink_to(program)
        home = tmp_path / "home"
        return f"{home / 'fakebin'}:{tools}"

    return path


@pytest.mark.parametrize("role", ["client", "node"])
def test_a_machine_with_nothing_to_lock_with_is_told_before_the_download(
    tmp_path,
    release_server,
    shared,
    without,
    role,
):
    """#2617: without a lock two installs could take each other's files away, and nobody said so."""
    server = release_server(node_release())
    path = without("flock", "perl", "lockf")
    env = {"PATH": path, "RAGON_VENV": str(tmp_path / "venv")}
    result = install(tmp_path, server, "--no-model", "--no-app", role=role, **env)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "flock" in result.stderr and "util-linux" in result.stderr
    assert "Nothing was downloaded or installed" in result.stderr
    assert server.requests == []
    assert files(shared) == {} and not (tmp_path / "venv").exists()


def test_perl_takes_the_locks_where_there_is_no_flock(
    tmp_path,
    release_server,
    shared,
    without,
    monkeypatch,
):
    """As on a Mac: the same lock, so whoever holds it by another program is seen."""
    if not Path("/usr/bin/perl").exists():
        pytest.skip("no perl here")
    monkeypatch.setitem(base.FAKE_TOOLS, "sleep", ":")
    venv = tmp_path / "venv"
    venv.mkdir()
    env = {"PATH": without("flock"), "RAGON_VENV": str(venv)}
    options = ("--no-advertise", "--no-host-setup", "--no-model", "--no-app")

    def run():
        return install(tmp_path, release_server(node_release()), *options, role="node", **env)

    for lock, said in [
        (shared / "bin/.install.lock", BUSY),
        (venv, f"another install is at work in {venv}"),
    ]:
        file = os.open(lock, os.O_RDONLY) if lock.is_dir() else held(lock)
        try:
            fcntl.flock(file, fcntl.LOCK_EX)
            result = run()
            assert result.returncode == 1, result.stdout + result.stderr
            assert said in result.stderr
            assert list(venv.iterdir()) == []
        finally:
            os.close(file)
    result = run()
    assert result.returncode == 0, result.stdout + result.stderr
    assert (venv / "bin/ragon-admin").exists()
