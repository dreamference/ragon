"""A child of pytest cannot use the installed cluster authority helper."""

import os
import subprocess
import sys
from pathlib import Path

import pytest


@pytest.mark.skipif(os.name != "posix", reason="the root helper uses POSIX sudo")
def test_child_cannot_reach_installed_root_helper(
    tmp_path: Path, tmp_path_factory: pytest.TempPathFactory
) -> None:
    """A child calling the real authority must hit the session's refusal before the fallback."""
    calls = tmp_path / "sudo-calls"
    sudo = tmp_path / "sudo"
    sudo.write_text(
        '#!/bin/sh\nprintf "%s\\n" "$@" > "$SUDO_CALLS"\n'
        'printf "sudo: a password is required\\n" >&2\nexit 1\n',
        encoding="utf-8",
    )
    sudo.chmod(0o755)
    # Keep pytest's own PATH entries, then stand in for all host programs with the recorder.
    # This still exercises PATH lookup in the child, even when the proof runner also masks sudo.
    base = tmp_path_factory.getbasetemp().resolve()
    entries = [
        folder
        for folder in os.get_exec_path()
        if folder and Path(folder).resolve().is_relative_to(base)
    ]
    script = """\
from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError

try:
    ClusterAuthority.ensure()
except ClusterAuthorityError as error:
    print(error)
else:
    raise AssertionError("the root helper unexpectedly succeeded")
"""
    result = subprocess.run(
        [sys.executable, "-c", script],
        cwd=Path(__file__).resolve().parents[1],
        env={
            **os.environ,
            "PATH": os.pathsep.join([*entries, str(tmp_path)]),
            "SUDO_CALLS": str(calls),
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    assert not calls.exists(), "the child reached the fallback sudo"
    assert "the root helper is missing or from an older release" in result.stdout
    assert "sudo: a password is required" in result.stdout
