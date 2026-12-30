"""Install a checkout bundle and replace it with a signed, explicitly pinned Mac client."""

# ruff: noqa: F811 (the fixtures of test_release_install)
import pytest

from tests.test_release_install import (  # noqa: F401 (fixtures)
    binaries,
    release_keys,
    release_server,
    run_install,
)

TARGET = "aarch64-apple-darwin"
REQUIRED = ("ragon", "codex-code-mode-host")
OBSOLETE = "ragon-search"
CHANGED = "ragon-telemetry-export"
UNOWNED = "ragon-primary-watchdog"
OLD_TAG = "v0.9.11.1"
OLD_LAUNCHER = b"#!/bin/sh\necho ragon from the release\n"
CHANGED_BYTES = b"locally modified"
USER_BYTES = b"belongs to the user"


@pytest.mark.parametrize(
    "node_prefix",
    [
        pytest.param(
            False,
            marks=pytest.mark.xfail(
                strict=True, reason="bug #5667: the downgrade keeps obsolete recorded helpers"
            ),
            id="client",
        ),
        pytest.param(True, id="node-prefix"),
    ],
)
def test_mac_client_downgrade_removes_only_obsolete_recorded_helpers(
    tmp_path, release_server, node_prefix
):
    home = tmp_path / "home"
    home.mkdir()
    prefix = home / "client"
    bin_dir = prefix / "bin"
    temp = tmp_path / "tmp"
    temp.mkdir()
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    (bundle / "VERSION").write_text("this-fixture\n", encoding="utf-8")
    assets = binaries(
        (*REQUIRED, OBSOLETE, CHANGED),
        signed=False,
        target=TARGET,
        launcher=b"#!/bin/sh\necho candidate\n",
    )
    for name, data in assets.items():
        (bundle / name).write_bytes(data)
    old = release_server(binaries(REQUIRED, target=TARGET), tag=OLD_TAG)
    env = {
        "RAGON_INSTALL_DIR": str(prefix),
        "RAGON_MAC_PREFIX": str(prefix if node_prefix else tmp_path / "no-node"),
        "TMPDIR": str(temp),
        "PATH": f"{home / 'fakebin'}:/usr/bin:/bin:/usr/sbin:/sbin",
    }

    def install(*args):
        return run_install(
            home,
            old,
            "--role",
            "client",
            "--no-app",
            *args,
            uname_s="Darwin",
            uname_m="arm64",
            env_extra=env,
        )

    candidate = install("--from", str(bundle))
    assert candidate.returncode == 0, candidate.stdout + candidate.stderr
    obsolete = bin_dir / OBSOLETE
    link = home / ".local/bin" / OBSOLETE
    assert obsolete.is_file() and link.is_symlink()
    (bin_dir / CHANGED).write_bytes(CHANGED_BYTES)
    (bin_dir / UNOWNED).write_bytes(USER_BYTES)
    (bin_dir / "user-script").write_bytes(USER_BYTES)
    result = install("--version", OLD_TAG.removeprefix("v"))
    assert result.returncode == 0, result.stdout + result.stderr
    assert (prefix / "VERSION").read_text(encoding="utf-8") == OLD_TAG + "\n"
    assert (bin_dir / "ragon").read_bytes() == OLD_LAUNCHER
    assert (bin_dir / CHANGED).read_bytes() == CHANGED_BYTES
    assert (bin_dir / UNOWNED).read_bytes() == USER_BYTES
    assert (bin_dir / "user-script").read_bytes() == USER_BYTES
    assert (obsolete.exists(), link.is_symlink()) == (node_prefix, node_prefix)
