"""install.sh and the folder RAGON_VENV names.

The node's virtualenv goes only into a folder that is new, empty or a virtualenv install.sh made, and
a failed `python3 -m venv` takes nothing away from it, whoever put it there.

Everything runs in the test's own folder, with stand-ins for python3, sudo and mountpoint.
"""

import os
import shutil
import sys
from pathlib import Path

import pytest

from tests import test_release_install as base
from tests.test_release_install import (  # noqa: F401 (fixtures)
    logged,
    node_release,
    release_keys,
    release_server,
    run_install,
)

pytestmark = pytest.mark.skipif(
    sys.platform != "linux", reason="only a Linux node's install makes a virtualenv"
)

WORKING_PYTHON3 = base.FAKE_TOOLS["python3"]
# A python3 whose `-m venv` fails as Debian's does without python3-venv: the folder is half made,
# and its python has no pip.
HALF_VENV = r"""
if [ "$1 $2" = "-m venv" ]; then
    echo "$3" >> "$HOME/python3.log"
    case "$3" in "$TEST_ROOT"/*|"${TMPDIR:-/tmp}"/tmp.*) ;; *) echo "outside the test's folder: $3" >&2; exit 1;; esac
    mkdir -p "$3/bin" "$3/include" "$3/lib/python3.99/site-packages"
    echo "home = /usr/bin" > "$3/pyvenv.cfg"
    echo half > "$3/lib/python3.99/site-packages/half.py"
    if [ ! -e "$3/bin/python" ] && [ ! -L "$3/bin/python" ]; then
        printf '#!/bin/sh\necho "No module named pip" >&2\nexit 1\n' > "$3/bin/python"
        chmod +x "$3/bin/python"
    fi
    [ -e "$3/lib64" ] || ln -s lib "$3/lib64"
    echo "The virtual environment was not created successfully because ensurepip is not available." >&2
    exit 1
fi
exit 0
"""
# The old installer ran `rm -rf` on what RAGON_VENV names: never on anything outside the test.
SAFE_RM = r"""
for path in "$@"; do
    case "$path" in
        -*|"$TEST_ROOT"/*|/tmp/tmp.*|"${TMPDIR:-/tmp}"/tmp.*) ;;
        *) echo "$path" >> "$HOME/rm.log"; exit 1;;
    esac
done
exec /usr/bin/rm "$@"
"""


@pytest.fixture
def install(tmp_path, release_server, monkeypatch):  # noqa: F811
    """Installs a node with RAGON_VENV=`venv` and a python3 that cannot make a virtualenv."""
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", HALF_VENV)
    monkeypatch.setitem(base.FAKE_TOOLS, "rm", SAFE_RM)
    home = tmp_path / "home"
    home.mkdir()

    def run(venv, **env):
        run.server = release_server(node_release())
        env = {"FAKE_SUDO": "password", "TEST_ROOT": str(tmp_path), **env}
        if venv is not None:
            env["RAGON_VENV"] = str(venv)
        options = ("--role", "node", "--no-advertise", "--no-host-setup", "--no-model", "--no-app")
        return run_install(home, run.server, *options, env_extra=env)

    run.home = home
    run.requests = lambda: run.server.requests
    return run


def tree(folder):
    """Every path under `folder` with what it holds, links not followed."""
    found = {}
    for path in sorted(Path(folder).rglob("*")):
        name = str(path.relative_to(folder))
        if path.is_symlink():
            found[name] = f"-> {path.readlink()}"
        else:
            found[name] = "folder" if path.is_dir() else path.read_text(encoding="utf-8")
    return found


def our_venv(venv):
    """A virtualenv of an earlier install whose python is gone (the system's python3 was replaced)."""
    info = venv / "lib/python3.98/site-packages/dreamference-9.9.8.dist-info"
    info.mkdir(parents=True)
    (info / "METADATA").write_text("Metadata-Version: 2.4\nName: dreamference\nVersion: 9.9.8\n")
    (info / "RECORD").write_text("../../../bin/ragon-admin,,\n")
    (venv / "bin").mkdir()
    (venv / "bin/python").symlink_to("/nonexistent/python3.98")
    (venv / "bin/python3").symlink_to("python")
    (venv / "bin/ragon-admin").write_text("#!/bin/sh\n")
    (venv / "bin/ragon-admin").chmod(0o755)
    (venv / "pyvenv.cfg").write_text("home = /usr/bin\n")


def refused(install, venv, why, named=None):
    """The install stops at one sentence that names the folder, before it writes or asks anything."""
    root = install.home.parent
    before = tree(root)
    result = install(venv)
    after = {
        path: held
        for path, held in tree(root).items()
        if not path.startswith(("home/fakebin", "home/fakepci"))
    }
    assert {path: after.get(path) for path in before} == before, "what was there is gone"
    assert after == before, "the install wrote something"
    assert logged(install.home, "python3.log") == "" and logged(install.home, "rm.log") == ""
    assert install.requests() == []
    assert result.returncode == 1
    lines = [line for line in result.stderr.splitlines() if line.strip()]
    assert len(lines) == 1 and f"{named or venv}: {why}" in lines[0], result.stderr


def test_a_folder_with_other_files_is_refused_and_keeps_them(install, tmp_path):
    work = tmp_path / "my work"
    (work / "src").mkdir(parents=True)
    (work / "src/notes.txt").write_text("a year of work")
    refused(install, work, "it holds other files and is not a virtualenv install.sh made")


def test_a_virtualenv_of_something_else_is_refused_and_kept(install, tmp_path):
    other = tmp_path / "venv"
    info = other / "lib/python3.98/site-packages/other-1.0.dist-info"
    info.mkdir(parents=True)
    (info / "METADATA").write_text("Metadata-Version: 2.4\nName: other\nVersion: 1.0\n")
    (other / "pyvenv.cfg").write_text("home = /usr/bin\n")
    refused(install, other, "it holds other files and is not a virtualenv install.sh made")


def test_the_virtualenv_of_a_checkout_is_refused_and_kept(install, tmp_path):
    venv = tmp_path / "checkout/.venv"
    our_venv(venv)
    info = venv / "lib/python3.98/site-packages/dreamference-9.9.8.dist-info"
    (info / "direct_url.json").write_text('{"dir_info": {"editable": true}, "url": "file:///src"}')
    refused(install, venv, "its ragon-admin is a checkout's, not the installer's")


@pytest.mark.parametrize("ending", ["", "/", "//"])
@pytest.mark.parametrize("target", ["empty", "ours", "gone"])
def test_a_link_is_refused_whatever_it_points_to(install, tmp_path, target, ending):
    if target != "gone":
        (tmp_path / target).mkdir()
    if target == "ours":
        our_venv(tmp_path / target)
    link = tmp_path / "link"
    link.symlink_to(tmp_path / target)
    refused(install, f"{link}{ending}", "it is a link", named=link)


@pytest.mark.parametrize("target", ["there", "gone"])
@pytest.mark.parametrize("name", ["first-install-unfinished", "pyvenv.cfg"])
def test_a_link_at_the_name_that_marks_a_folder_as_ours_is_refused(install, tmp_path, name, target):
    """#2615: the mark of a stopped install is emptied, and the folder it is in is written to."""
    venv = tmp_path / "venv"
    our_venv(venv)
    (venv / name).unlink(missing_ok=True)
    (tmp_path / "there").write_text("home = /usr/bin\n")
    (venv / name).symlink_to(tmp_path / target)
    refused(install, venv, f"its {name} is a link")


def test_a_file_is_refused(install, tmp_path):
    (tmp_path / "file").write_text("text")
    refused(install, tmp_path / "file", "it is not a folder")


@pytest.mark.parametrize("which", ["home", "above", "root", "home by another way"])
def test_the_home_folder_and_what_is_above_it_are_refused(install, tmp_path, which):
    folder = {"home": install.home, "above": tmp_path, "root": Path("/")}.get(which)
    if folder is None:
        (tmp_path / "way").symlink_to(tmp_path)
        folder = tmp_path / "way/home"
    refused(install, folder, "it is the home folder, or one above it")


@pytest.mark.parametrize("name", ["new/..", "new/../home", "link/."])
def test_a_path_with_dots_in_it_is_refused(install, tmp_path, name):
    (tmp_path / "empty").mkdir()
    (tmp_path / "link").symlink_to(tmp_path / "empty")
    refused(install, f"{tmp_path}/{name}", "it is not a full path")


def test_a_path_that_does_not_start_at_the_root_is_refused(install):
    refused(install, "venv-of-this-test/x", "it is not a full path")


@pytest.mark.parametrize("ours", [False, True])
def test_a_mount_point_is_refused(install, tmp_path, monkeypatch, ours):
    disk = tmp_path / "disk"
    disk.mkdir()
    if ours:
        our_venv(disk)
    monkeypatch.setitem(
        base.FAKE_TOOLS, "mountpoint", 'for path; do :; done; [ "$path" = "$TEST_ROOT/disk" ]'
    )
    refused(install, disk, "it is a mount point")


# What a failed `python3 -m venv` leaves: everything that is there.


@pytest.mark.parametrize("after_apt", [False, True])
@pytest.mark.parametrize("kept", ["ours", "unfinished", "empty", "none"])
def test_a_python3_without_venv_leaves_the_folder_as_it_was(install, tmp_path, kept, after_apt):
    venv = tmp_path / "a place/venv"
    if kept != "none":
        venv.mkdir(parents=True)
    if kept == "ours":
        our_venv(venv)
        (venv / "notes.txt").write_text("mine")
        (venv / "empty folder").mkdir()
    if kept == "unfinished":
        # An install that was stopped in the middle: the mark, and no package yet.
        (venv / "first-install-unfinished").touch()
        (venv / "pyvenv.cfg").write_text("home = /usr/bin\n")
    before = tree(venv) if kept != "none" else None
    # A sudo that asks nothing gets python3-venv, and the second `python3 -m venv` fails too.
    result = install(venv, **({"FAKE_SUDO": "nopasswd"} if after_apt else {}))
    assert result.returncode == 1
    after = tree(venv) if venv.exists() else None
    assert after == before
    tried = logged(install.home, "python3.log").splitlines()
    assert len(tried) == (2 if after_apt else 1) and str(venv) not in tried
    assert "python3 could not create a virtualenv" in result.stderr
    assert logged(install.home, "rm.log") == ""


@pytest.mark.parametrize("named", [False, True])
def test_an_install_after_a_failed_one_goes_through(install, tmp_path, monkeypatch, named):
    venv = tmp_path / "venv" if named else None
    assert install(venv).returncode == 1
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    result = install(venv)
    assert result.returncode == 0, result.stdout + result.stderr
    made = venv or install.home / ".local/share/dreamference/venv"
    assert (made / "bin/ragon-admin").exists()
    # And the next run takes it for its own.
    result = install(venv)
    assert result.returncode == 0, result.stdout + result.stderr


# Runs in the stand-in for python3: another program puts a file into the folder at that moment.
SOMEBODY_ELSE = 'mkdir -p "$RAGON_VENV"; echo theirs > "$RAGON_VENV/theirs.txt"\n'


def test_a_file_that_comes_while_python3_cannot_make_a_virtualenv_stays(
    install, tmp_path, monkeypatch
):
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", SOMEBODY_ELSE + HALF_VENV)
    result = install(tmp_path / "venv")
    assert result.returncode == 1
    assert "python3 could not create a virtualenv" in result.stderr
    assert tree(tmp_path / "venv") == {"theirs.txt": "theirs\n"}


def test_a_file_that_comes_while_the_virtualenv_itself_fails_stays(install, tmp_path, monkeypatch):
    venv = tmp_path / "venv"
    # python3 can make virtualenvs, but this one fails halfway (a full disk).
    here = f'if [ "$3" = "$RAGON_VENV" ]; then\n{SOMEBODY_ELSE}{HALF_VENV}\nfi\n'
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", here + WORKING_PYTHON3)
    result = install(venv)
    assert result.returncode == 1
    assert f"python3 could not create a virtualenv in {venv}" in result.stderr
    assert (venv / "theirs.txt").read_text() == "theirs\n"
    # The half-made virtualenv is known as ours, and the next run makes it whole.
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    result = install(venv)
    assert result.returncode == 0, result.stdout + result.stderr
    assert (venv / "theirs.txt").read_text() == "theirs\n"


def test_a_folder_that_somebody_filled_during_the_downloads_is_refused(
    install, tmp_path, monkeypatch
):
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", SOMEBODY_ELSE + WORKING_PYTHON3)
    result = install(tmp_path / "venv")
    assert result.returncode == 1
    assert "it holds other files and is not a virtualenv install.sh made" in result.stderr
    assert tree(tmp_path / "venv") == {"theirs.txt": "theirs\n"}


# A virtualenv of somebody else's, whose python writes down that it ran.
THEIR_VENV = r"""
their_venv() {
    mkdir -p "$1/bin"
    echo "home = /usr/bin" > "$1/pyvenv.cfg"
    printf '#!/bin/sh\necho "$*" >> "%s/ran.log"\n' "$TEST_ROOT" > "$1/bin/python"
    chmod +x "$1/bin/python"
}
"""


@pytest.mark.parametrize(
    "put, why",
    [
        (
            'their_venv "$RAGON_VENV"',
            "it holds other files and is not a virtualenv install.sh made",
        ),
        ('their_venv "$TEST_ROOT/theirs"; ln -s theirs "$RAGON_VENV"', "it is a link"),
        ('ln -s gone "$RAGON_VENV"', "it is a link"),
        ('echo theirs > "$RAGON_VENV"', "it is not a folder"),
    ],
    ids=["virtualenv", "link to a virtualenv", "link to nothing", "file"],
)
def test_nothing_that_comes_there_during_the_downloads_is_run(
    install, tmp_path, monkeypatch, put, why
):
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    # It comes with the wheel, the last download before the virtualenv.
    monkeypatch.setitem(
        base.FAKE_TOOLS,
        "curl",
        f"""{THEIR_VENV}
if [ ! -e "$TEST_ROOT/came" ]; then
    case "$*" in *.whl*) touch "$TEST_ROOT/came"; {put} ;; esac
fi
exec {shutil.which("curl")} "$@"
""",
    )
    result = install(tmp_path / "venv")
    assert (tmp_path / "came").exists(), result.stdout + result.stderr
    assert not (tmp_path / "ran.log").exists(), "install.sh ran a python that is not its own"
    assert result.returncode == 1
    assert f"{tmp_path / 'venv'}: {why}" in result.stderr
    assert "Nothing was put there" in result.stderr
    assert logged(install.home, "python3.log") == logged(install.home, "pip.log") == ""
    if put.startswith("their_venv"):
        theirs = tree((tmp_path / "venv").resolve())
        assert sorted(theirs) == ["bin", "bin/python", "pyvenv.cfg"]
    elif put.startswith("ln"):
        assert str((tmp_path / "venv").readlink()) == "gone"
        assert not (tmp_path / "gone").exists()
    else:
        assert (tmp_path / "venv").read_text() == "theirs\n"


def test_a_second_install_in_the_same_folder_stops_at_once(install, tmp_path, monkeypatch):
    fcntl = pytest.importorskip("fcntl")
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    venv = tmp_path / "venv"
    venv.mkdir()
    first = os.open(venv, os.O_RDONLY)
    try:
        fcntl.flock(first, fcntl.LOCK_EX)
        result = install(venv)
        assert result.returncode == 1
        assert f"another install is at work in {venv}" in result.stderr
        assert tree(venv) == {}
    finally:
        os.close(first)
    result = install(venv)
    assert result.returncode == 0, result.stdout + result.stderr


def test_an_install_killed_while_it_makes_the_virtualenv_can_run_again(
    install, tmp_path, monkeypatch
):
    killed = HALF_VENV.replace(
        '    echo "The virtual', '    kill -KILL "$PPID"\n    echo "The virtual'
    )
    assert killed != HALF_VENV
    killed = f'if [ "$3" = "$RAGON_VENV" ]; then\n{killed}\nfi\n{WORKING_PYTHON3}'
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", killed)
    assert install(tmp_path / "venv").returncode != 0
    assert (tmp_path / "venv/pyvenv.cfg").exists()
    assert (tmp_path / "venv/bin/python").exists(), "killed before pip was put in"
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    result = install(tmp_path / "venv")
    assert result.returncode == 0, result.stdout + result.stderr


def test_our_own_broken_virtualenv_is_made_whole_again(install, tmp_path, monkeypatch):
    venv = tmp_path / "venv"
    venv.mkdir()
    our_venv(venv)
    (venv / "notes.txt").write_text("mine")
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", WORKING_PYTHON3)
    result = install(f"{venv}/")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not (venv / "bin/python").is_symlink()
    assert (venv / "notes.txt").read_text() == "mine"
    assert logged(install.home, "admin.log")


# As the real `python3 -m venv`: a `bin/python` that is already there is kept, and it is the one
# asked to put pip in.
KEEPS_PYTHON = r"""
if [ "$1 $2" = "-m venv" ] && [ -e "$3/bin/python" ]; then
    "$3/bin/python" -Im ensurepip --upgrade --default-pip || exit 1
    exit 0
fi
"""


@pytest.mark.parametrize("linked", [True, False])
def test_a_virtualenv_whose_python_is_there_but_unusable_is_made_whole(
    install, tmp_path, monkeypatch, linked
):
    old = tmp_path / "old-python3"
    old.write_text('#!/bin/sh\necho "No module named ensurepip" >&2\nexit 1\n')
    old.chmod(0o755)
    venv = tmp_path / "venv"
    venv.mkdir()
    our_venv(venv)
    (venv / "bin/python").unlink()
    if linked:
        (venv / "bin/python").symlink_to(old)
    else:
        shutil.copy(old, venv / "bin/python")
    (venv / "bin/python3.98").symlink_to("python")
    kept = ("python-config", "python3.tool2", "python3.12-config2", "python3.1x2", "python3.")
    for name in kept:
        (venv / "bin" / name).write_text("mine")
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", KEEPS_PYTHON + WORKING_PYTHON3)
    result = install(venv)
    assert result.returncode == 0, result.stdout + result.stderr
    assert logged(install.home, "admin.log")
    # The interpreter behind the link is not written to.
    assert old.read_text().startswith('#!/bin/sh\necho "No module named ensurepip"')
    for name in kept:
        assert (venv / "bin" / name).read_text() == "mine"


def test_a_virtualenv_whose_bin_is_a_link_is_left_alone(install, tmp_path):
    """Repair removes interpreters in `bin`, so a `bin` that is another folder is refused first."""
    venv = tmp_path / "venv"
    venv.mkdir()
    our_venv(venv)
    outside = tmp_path / "outside"
    outside.mkdir()
    ran = tmp_path / "ran"
    for name in ("python", "python3", "python3.12"):
        (outside / name).write_text(f'#!/bin/sh\ntouch "{ran}"\nexit 1\n')
        (outside / name).chmod(0o755)
    shutil.rmtree(venv / "bin")
    (venv / "bin").symlink_to(outside)
    before = {path.name: path.read_bytes() for path in outside.iterdir()}
    result = install(venv)
    assert result.returncode != 0
    assert "its bin is a link" in result.stdout + result.stderr
    assert {path.name: path.read_bytes() for path in outside.iterdir()} == before
    assert not ran.exists()
