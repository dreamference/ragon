"""Launcher dispatch and workspace dependency invariants for `ragon automations` (Phase 6)."""

import re
import tomllib
from pathlib import Path
from typing import Final

import pytest

from dreamference.night_shift.night_shift_host import NON_INTERACTIVE, NightShiftHost

REPO: Final[Path] = Path(__file__).resolve().parent.parent
CRATE: Final[Path] = REPO / "ragon-rs" / "automations-cli"


def test_the_launcher_dispatches_automations_before_it_looks_for_a_model() -> None:
    """`ragon automations` answers without waiting for a model server."""
    launcher = (REPO / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")
    without_model_match = re.search(
        r"const COMMANDS_WITHOUT_MODEL: &\[&str\] = &\[(.*?)\];", launcher, re.S
    )
    subcommands_match = re.search(
        r"pub const LAUNCHER_SUBCOMMANDS: &\[&str\] = &\[(.*?)\];", launcher, re.S
    )
    assert without_model_match is not None
    assert subcommands_match is not None
    assert '"automations"' in without_model_match.group(1)
    assert '"automations"' in subcommands_match.group(1)
    assert launcher.index('user_args[index] == "automations"') < launcher.index(
        "if !needs_model(command, &user_args, subcommand)"
    )


def test_automations_subcommands_are_non_interactive_for_night_shift() -> None:
    """`ragon automations serve` and CLI commands never count as open interactive sessions."""
    assert "automations" in NON_INTERACTIVE
    assert not NightShiftHost.is_interactive(["automations", "serve"])
    assert not NightShiftHost.is_interactive(["automations", "list"])
    assert not NightShiftHost.is_interactive(["automations", "doctor"])


def test_the_launcher_usage_matches_the_cli_crate_usage() -> None:
    """`ragon automations --help` prints the same usage text before and after build."""
    launcher_mod = (REPO / "ragon-rs" / "src" / "automations.rs").read_text(encoding="utf-8")
    cli_args_mod = (CRATE / "src" / "args.rs").read_text(encoding="utf-8")
    launcher_usage = re.search(r'pub const USAGE: &str = "\\\n(.*?)";', launcher_mod, re.S)
    cli_usage = re.search(r'pub const USAGE: &str = "\\\n(.*?)";', cli_args_mod, re.S)
    assert launcher_usage is not None
    assert cli_usage is not None
    assert launcher_usage.group(1) == cli_usage.group(1)


def test_the_cli_crate_pins_codex_workspace_dependency_versions() -> None:
    """Every third-party crate version matches `codex/codex-rs/Cargo.toml`."""
    manifest = (CRATE / "Cargo.toml").read_text(encoding="utf-8")
    workspace = REPO / "codex" / "codex-rs" / "Cargo.toml"
    if not workspace.exists():
        pytest.skip("the Codex sources are not checked out")
    declared = re.findall(r'^([\w-]+) = (?:"([^"]+)"|\{ version = "([^"]+)")', manifest, re.M)
    pinned = workspace.read_text(encoding="utf-8")
    for name, plain, in_table in declared:
        if name in ("name", "version", "edition", "license", "path"):
            continue
        found = re.search(rf'^{name} = (?:"([^"]+)"|\{{ version = "([^"]+)")', pinned, re.M)
        assert found is not None, name
        expected = (found.group(1) or found.group(2)).lstrip("=")
        actual = (plain or in_table).lstrip("=")
        assert expected == actual, f"{name}: {actual} != {expected}"


def test_the_scratch_tree_holds_every_crate_the_cli_depends_on():
    """`test.sh` builds outside the repository: a path dependency it does not copy fails the release build (#1914)."""
    copied = set(re.findall(r'cp -r "\$root/(ragon-rs/[\w-]+|contracts)"', (CRATE / "test.sh").read_text(encoding="utf-8")))
    needed, waiting = set(), [CRATE.resolve()]
    while waiting:
        crate = waiting.pop()
        manifest = tomllib.loads((crate / "Cargo.toml").read_text(encoding="utf-8"))
        for table in [manifest, *manifest.get("target", {}).values()]:
            for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
                for wanted in table.get(kind, {}).values():
                    if isinstance(wanted, dict) and "path" in wanted:
                        found = (crate / wanted["path"]).resolve()
                        parts = found.relative_to(REPO.resolve()).parts
                        name = parts[0] if parts[0] == "contracts" else "/".join(parts[:2])
                        if name not in needed:
                            needed.add(name)
                            waiting.append(found)
    assert {"ragon-rs/node-locator", "ragon-rs/supervisor"} <= needed
    assert needed <= copied, f"not copied: {sorted(needed - copied)}"
