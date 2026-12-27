"""Only a DGX Spark node installs the advisor's program, and always that of its own release (#5063)."""

import sys
from pathlib import Path

import pytest

from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from dreamference.advisor.process_engine import ProcessAdvisorEngine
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


def _places(home):
    """The installed program and the name on the PATH by which setup finds it."""
    return (
        home / ".local/share/dreamference/ragon/bin" / PROGRAM,
        home / ".local/bin" / PROGRAM,
    )


# -- install.sh --------------------------------------------------------------------------------


@posix
def test_a_dgx_spark_node_gets_the_program_where_setup_looks_for_it(
    tmp_path, release_server, monkeypatch
):
    engine = ProcessAdvisorEngine(tmp_path / "advisor", lambda: None)
    with monkeypatch.context() as patch:
        patch.setenv("PATH", str(tmp_path / ".local/bin"))
        assert PROGRAM in engine.unavailable()
    server = release_server(release.node_release(names=WITH_PROGRAM))
    result = _node(tmp_path, server)
    assert result.returncode == 0, result.stdout + result.stderr
    installed, linked = _places(tmp_path)
    assert linked.is_symlink() and linked.resolve() == installed
    assert installed.read_text() == f"#!/bin/sh\necho {PROGRAM} from the release\n"
    monkeypatch.setenv("PATH", str(tmp_path / ".local/bin"))
    assert engine.unavailable() == ""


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
    assert not any(path.exists() or path.is_symlink() for path in _places(tmp_path))
    assert (tmp_path / ".local/bin/ragon").is_symlink()


@posix
def test_a_program_put_on_the_path_by_hand_does_not_hide_the_releases(tmp_path, release_server):
    installed, linked = _places(tmp_path)
    linked.parent.mkdir(parents=True)
    linked.write_text("by hand")
    result = _node(tmp_path, release_server(release.node_release(names=WITH_PROGRAM)))
    assert result.returncode == 0, result.stdout + result.stderr
    assert linked.resolve() == installed
    assert linked.with_name(f"{PROGRAM}.replaced").read_text() == "by hand"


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
    assert not any(path.exists() for path in _places(tmp_path))


# -- the ways a node goes back or passes its programs on ---------------------------------------


def test_going_back_to_the_release_before_restores_its_program_or_removes_it(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    actions = AdminUpdatePowerActions
    ragon, program = tmp_path / "bin/ragon", tmp_path / "bin" / PROGRAM
    ragon.parent.mkdir()
    for before in ("the older program", None):
        ragon.write_text("older")
        program.unlink(missing_ok=True)
        if before:
            program.write_text(before)
        assert actions._stash_current_binary(ragon, "0.9.12")
        ragon.write_text("newer")
        program.write_text("the newer program")
        done = actions._local_rollback()
        assert done["ok"] is True, done
        assert ragon.read_text() == "older"
        assert (program.read_text() if program.exists() else None) == before


def test_a_node_set_up_from_this_one_gets_the_program_of_the_same_release():
    assert PROGRAM in OPTIONAL_BINARIES  # from this machine's own build
    assert not NOT_FOR_A_NODE.search(ASSET)  # from a release
