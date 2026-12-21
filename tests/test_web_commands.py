"""The agent's web commands are Rust binaries (ragon-web-rs/), not console scripts of this virtualenv."""

import pathlib

import pytest

from dreamference.cli import DreamferenceCLIController
from dreamference.runner import codex_branded_builder as builder_module

REPO_ROOT = str(pathlib.Path(__file__).resolve().parent.parent)


@pytest.mark.parametrize("retired", [["search", "q"], ["fetch", "https://example.com"]])
def test_ragon_admin_no_longer_has_the_web_subcommands(retired):
    with pytest.raises(SystemExit):
        DreamferenceCLIController.build_parser().parse_args(retired)


def test_the_web_commands_are_not_console_scripts():
    # A console script would put the Python implementation back on PATH: in a shell with this
    # virtualenv active, `.venv/bin` comes before `~/.local/bin`, so the model would run it
    # instead of the binary the builder installs.
    with pathlib.Path(REPO_ROOT, "setup.py").open(encoding="utf-8") as handle:
        setup = handle.read()
    assert "ragon-search=" not in setup and "ragon-fetch=" not in setup


def test_the_builder_installs_both_web_commands():
    assert builder_module.WEB_BIN_NAMES == ("ragon-search", "ragon-fetch")
    with pathlib.Path(builder_module.WEB_CRATE_DIR, "Cargo.toml").open(encoding="utf-8") as handle:
        manifest = handle.read()
    for name in builder_module.WEB_BIN_NAMES:
        assert f'name = "{name}"' in manifest
