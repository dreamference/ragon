"""Only a DGX Spark node installs the advisor's program, and always that of its own release (#5063)."""

import hashlib
import json
import sys
from pathlib import Path

import pytest

from dreamference.admin.update_power_actions import UPDATE_PREV_FILE, AdminUpdatePowerActions
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.cli import installed_version
from dreamference.node.fleet_bundle import NOT_FOR_A_NODE, OPTIONAL_BINARIES
from tests import test_release_install as release

PROGRAM = "ragon-glm53-pair"
SPARK = "NVIDIA GB10"
COMMANDS = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch")
WITH_PROGRAM = (*COMMANDS, PROGRAM)
release_keys, release_server = release.release_keys, release.release_server  # its fixtures
ASSET = f"{PROGRAM}-aarch64-unknown-linux-gnu.gz"
posix = pytest.mark.skipif(sys.platform == "win32", reason="runs install.sh")


def _node(home, server, **more):
    return release.run_install(home, server, "--role", "node", gpu=SPARK, **more)


def _installed(home):
    """Where a release's program is, and where setup takes it from."""
    return home / ".local/share/dreamference/ragon/bin" / PROGRAM


def _script(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)
    return path


@pytest.fixture
def setup(tmp_path, monkeypatch):
    """The engine that setup, status and a start ask, on a node whose home is `tmp_path`."""
    for name in ("RAGON_INSTALL_DIR", "RAGON_VENV"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("HOME", str(tmp_path))
    return ProcessAdvisorEngine(tmp_path / "advisor", lambda: None)


# -- install.sh --------------------------------------------------------------------------------


@posix
def test_a_dgx_spark_node_gets_the_program_where_setup_looks_for_it(
    tmp_path, release_server, setup
):
    assert PROGRAM in setup.unavailable()
    server = release_server(release.node_release(names=WITH_PROGRAM))
    result = _node(tmp_path, server)
    assert result.returncode == 0, result.stdout + result.stderr
    assert _installed(tmp_path).read_text() == f"#!/bin/sh\necho {PROGRAM} from the release\n"
    assert setup.unavailable() == "" and setup.binary == str(_installed(tmp_path))
    assert not (tmp_path / ".local/bin" / PROGRAM).is_symlink()  # no second name to keep right


@posix
def test_a_program_with_another_sum_is_refused_and_nothing_is_installed(tmp_path, release_server):
    server = release_server(release.node_release(names=WITH_PROGRAM, corrupt=PROGRAM))
    result = _node(tmp_path, server)
    assert result.returncode != 0
    assert f"{ASSET} does not match its checksum" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/ragon/bin").exists()


@posix
def test_a_program_that_the_release_names_and_does_not_have_is_refused(tmp_path, release_server):
    assets = release.node_release(names=WITH_PROGRAM)
    del assets[ASSET]
    result = _node(tmp_path, release_server(assets))
    assert result.returncode != 0
    assert f"is missing {ASSET} listed in" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/ragon/bin").exists()


@posix
def test_a_release_without_the_program_says_so_and_takes_an_older_one_away(
    tmp_path, release_server
):
    assert _node(tmp_path, release_server(release.node_release(names=WITH_PROGRAM))).returncode == 0
    result = _node(tmp_path, release_server(release.node_release()))
    assert result.returncode == 0, result.stdout + result.stderr
    said = [line for line in result.stdout.splitlines() if PROGRAM in line]
    assert len(said) == 1 and "the advisor is not available on this node" in said[0]
    assert not _installed(tmp_path).exists()
    assert (tmp_path / ".local/bin/ragon").is_symlink()


@posix
def test_setup_never_takes_a_program_of_the_same_name_from_the_path(
    tmp_path, release_server, setup, monkeypatch
):
    by_hand = _script(tmp_path / "early" / PROGRAM, "#!/bin/sh\necho by hand\n")
    linked = _script(tmp_path / ".local/bin" / PROGRAM, "#!/bin/sh\necho by hand too\n")
    monkeypatch.setenv("PATH", f"{by_hand.parent}:{linked.parent}:/usr/bin:/bin")
    assert PROGRAM in setup.unavailable()  # a release without the program, or none at all
    assert InstalledStage(setup.root, setup.binary).build() == ""
    result = _node(tmp_path, release_server(release.node_release(names=WITH_PROGRAM)))
    assert result.returncode == 0, result.stdout + result.stderr
    ours = hashlib.sha256(_installed(tmp_path).read_bytes()).hexdigest()
    assert setup.binary == str(_installed(tmp_path))
    assert InstalledStage(setup.root, setup.binary).build() == ours
    # The user's own files stay as they are.
    assert "by hand too" in linked.read_text() and not linked.is_symlink()
    assert "by hand" in by_hand.read_text()


@posix
def test_setup_looks_in_the_install_folder_that_the_installer_was_given(
    tmp_path, setup, monkeypatch
):
    mine = _script(tmp_path / "elsewhere/bin" / PROGRAM, "#!/bin/sh\n")
    monkeypatch.setenv("RAGON_INSTALL_DIR", str(tmp_path / "elsewhere"))
    assert setup.binary == str(mine)


@pytest.mark.skipif(sys.platform != "linux", reason="a DGX Spark keeps its versions on Linux")
def test_setup_takes_the_program_of_the_version_that_the_update_record_names(
    tmp_path, setup, monkeypatch
):
    """The old path keeps the program of the day on which rollback was set up, or none."""
    kept = _script(tmp_path / "generations/0.9.13/client" / PROGRAM, "#!/bin/sh\necho newer\n")
    asked = tmp_path / "asked"
    rescue = _script(
        tmp_path / "ragon-rescue",
        f'#!/bin/sh\necho "$@" > {asked}\ncat {tmp_path / "answer"}\nexit $(cat {tmp_path / "code"})\n',
    )
    (tmp_path / "state").mkdir()
    (tmp_path / "state/record.json").write_text("{}")
    monkeypatch.setattr(installed_version, "STATE", tmp_path / "state")
    monkeypatch.setattr(installed_version, "RESCUE", rescue)
    for old in (None, "#!/bin/sh\necho older\n"):
        if old:
            _script(_installed(tmp_path), old)
        (tmp_path / "code").write_text("0")
        (tmp_path / "answer").write_text(json.dumps([str(kept)]))
        assert setup.binary == str(kept) and setup.unavailable() == ""
        assert asked.read_text() == f"--which -- {_installed(tmp_path)}\n"
        # The version in use has none, or no version may start now: never the one at the old path.
        (tmp_path / "code").write_text("1")
        (tmp_path / "answer").write_text(f"{kept} is missing.")
        assert PROGRAM in setup.unavailable()


@posix
@pytest.mark.parametrize(
    "machine",
    [
        {"gpu": SPARK},
        {},
        {"uname_m": "x86_64", "gpu": SPARK},
        {"uname_s": "Darwin", "uname_m": "arm64"},
    ],
    ids=["client on a DGX Spark", "arm64 client", "x86 client", "Mac client"],
)
def test_no_other_machine_asks_for_the_program(tmp_path, release_server, machine):
    arch = "x86_64" if machine.get("uname_m") == "x86_64" else "aarch64"
    system = "apple-darwin" if "uname_s" in machine else "unknown-linux-gnu"
    assets = release.binaries(names=WITH_PROGRAM, target=f"{arch}-{system}")
    server = release_server(assets)
    result = release.run_install(tmp_path, server, "--role", "client", **machine)
    assert result.returncode == 0, result.stdout + result.stderr
    assert not [name for name in server.requested_assets() if PROGRAM in name]
    assert PROGRAM not in result.stdout
    assert not _installed(tmp_path).exists()


# -- the ways a node goes back or passes its programs on ---------------------------------------


def test_going_back_to_the_release_before_restores_its_program_or_removes_it(
    tmp_path, setup, monkeypatch
):
    """In both directions setup then finds what the release in use has, and nothing else."""
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    actions = AdminUpdatePowerActions
    program = _installed(tmp_path)
    ragon = program.with_name("ragon")
    ragon.parent.mkdir(parents=True)
    pairs = [("the older program", "the newer"), (None, "the newer"), ("the older program", None)]
    for before, after in pairs:
        ragon.write_text("older")
        program.unlink(missing_ok=True)
        if before:
            _script(program, before)
        assert actions._stash_current_binary(ragon, "0.9.12")
        ragon.write_text("newer")
        program.unlink(missing_ok=True)
        if after:
            _script(program, after)
        # As an update does once it is through: the backup belongs to these programs only.
        kept = actions._read_state_json(UPDATE_PREV_FILE)
        installed = {"installedDigests": actions._installed_digests(ragon)}
        actions._write_state_json(UPDATE_PREV_FILE, {**kept, **installed})
        done = actions._local_rollback()
        assert done["ok"] is True, done
        assert ragon.read_text() == "older"
        assert (program.read_text() if program.exists() else None) == before
        assert (setup.unavailable() == "") == bool(before)


def test_a_node_set_up_from_this_one_gets_the_program_of_the_same_release():
    assert PROGRAM in OPTIONAL_BINARIES  # from this machine's own build
    assert not NOT_FOR_A_NODE.search(ASSET)  # from a release
