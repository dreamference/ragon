"""Linux CLI proof using the release installer and a locally built release-mode binary.

Run from the checkout with PYTHONPATH=tests:. and RAGON_TEST_BINARY set to the
built ragon, then use pytest -p test_release_install ragon-rs/tests/test_node_uninstall.py.
"""

import gzip
import hashlib
import os
import platform
import subprocess
import sys
from pathlib import Path

import pytest
from test_release_install import binaries, run_install, sign

pytestmark = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="Linux node installer")
NODE_ID_CALL = "node id\n"
USAGE_ERROR = 2


@pytest.fixture(scope="session")
def node_assets(release_keys):
    """Package the real launcher with the synthetic node release assets."""
    target = f"{platform.machine()}-unknown-linux-gnu"
    assets = binaries(target=target, signed=False, node_fit=True)
    name = f"ragon-{target}.gz"
    assets[name] = gzip.compress(
        Path(os.environ["RAGON_TEST_BINARY"]).read_bytes(), compresslevel=1
    )
    sums = f"ragon-{target}.sha256sums"
    asset_names = [line.split()[1] for line in assets[sums].decode().splitlines()]
    assets[sums] = "".join(
        f"{hashlib.sha256(assets[asset]).hexdigest()}  {asset}\n" for asset in asset_names
    ).encode()
    assets["dreamference-9.9.9-py3-none-any.whl"] = b"fixture wheel"
    return sign(assets)


@pytest.fixture
def node_home(tmp_path, release_server, node_assets):
    """Install a disposable node with the installer suite's service and package stand-ins."""
    install = run_install(
        tmp_path,
        release_server(node_assets),
        "--role",
        "node",
        "--no-host-setup",
        "--no-model",
        "--no-advertise",
        "--no-app",
        uname_m=platform.machine(),
    )
    assert install.returncode == 0, install.stdout + install.stderr
    assert (tmp_path / "admin.log").read_text() == NODE_ID_CALL
    # The installer calls the fixture admin, whose "node id" only prints the ID.
    node_id = tmp_path / ".config/dreamference/node-id"
    node_id.parent.mkdir(parents=True, exist_ok=True)
    node_id.write_text("00000000-0000-4000-8000-000000000001\n")
    return tmp_path


def uninstall(home):
    """Invoke the installed launcher with filesystem writes confined to the fixture."""
    return subprocess.run(
        [
            "bwrap",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--bind",
            str(home),
            str(home),
            "--",
            str(home / ".local/bin/ragon"),
            "uninstall",
            "--node",
            "--yes",
        ],
        cwd=home,
        env={"HOME": str(home), "PATH": f"{home / 'fakebin'}:/usr/bin:/bin", "LANG": "C.UTF-8"},
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def installed_paths(home):
    """Return each of the node's installed components."""
    return [
        home / ".local/share/dreamference/ragon",
        home / ".local/share/dreamference/venv",
        home / ".config/dreamference/node-id",
        *(
            home / ".local/bin" / name
            for name in ("ragon", "ragon-admin", "ragon-fetch", "ragon-search")
        ),
    ]


@pytest.mark.parametrize("setting", [None, "false"], ids=["default", "explicitly-off"])
def test_node_uninstall_rejects_disabled_switch(node_home, setting):
    """An unset or disabled user switch rejects the option before touching the node."""
    if setting is not None:
        (node_home / ".config/dreamference/config.toml").write_text(
            f"[features]\nnode_uninstall = {setting}\n"
        )
    # A checkout's config must not authorize node removal.
    (node_home / "dreamference.toml").write_text("[features]\nnode_uninstall = true\n")
    assert all(path.exists() for path in installed_paths(node_home))

    result = uninstall(node_home)

    assert result.returncode == USAGE_ERROR, result.stdout + result.stderr
    assert result.stderr.find("--node is disabled") != -1
    assert all(path.exists() for path in installed_paths(node_home))
    assert (node_home / "admin.log").read_text() == NODE_ID_CALL


def test_node_uninstall_removes_node_and_keeps_user_data(node_home):
    """The enabled CLI removes installed files and leaves user settings, weights and files."""
    preserved = {
        ".config/dreamference/config.toml": "[features]\nnode_uninstall = true\n",
        ".ragon/config.toml": "# session settings\n",
        ".cache/dreamference/models/weights.bin": "fixture weights",
        ".local/bin/unrelated": "user tool",
    }
    for relative, content in preserved.items():
        path = node_home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    assert all(path.exists() for path in installed_paths(node_home))

    result = uninstall(node_home)

    assert result.returncode == 0, result.stdout + result.stderr
    assert all(not path.exists() and not path.is_symlink() for path in installed_paths(node_home))
    assert (node_home / "admin.log").read_text().splitlines() == [
        "node id",
        "night disable",
        "node disable",
        "server stop",
        "server remove",
    ]
    for relative, content in preserved.items():
        assert (node_home / relative).read_text() == content
