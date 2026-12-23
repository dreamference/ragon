"""Install a synthetic Linux node release containing the actual release-mode launcher."""

import gzip
import hashlib
import os
import platform
import subprocess
import sys
from pathlib import Path

import pytest
from test_release_install import binaries, run_install, sign
from test_release_install import release_keys as release_keys
from test_release_install import release_server as release_server

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Linux node installer")

RELEASE_BINARIES = (
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-docs",
    "ragon-signal",
    "ragon-delegate",
    "ragon-node-monitor",
    "ragon-automation-run-one",
    "ragon-automations",
)
MIRROR = "plugins-mirror.tar.zst"
STATE = Path("fixture-state")
INSTALL = Path(".local/share/dreamference/ragon")
NODE_ID = "00000000-0000-4000-8000-000000000001"
INSTALL_CALLS = ["node id", "docs setup", "model download", "server start"]
UNINSTALL_CALLS = [
    "node door --remove --yes",
    "night disable",
    "node disable",
    "server stop",
    "server remove",
]
ADMIN_SCRIPT = f"""#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$FAKE_ADMIN_LOG"
state="$HOME/.config/dreamference"
log_state="${{XDG_STATE_HOME:-$HOME/.local/state}}/dreamference"
mkdir -p "$log_state/logs"
touch "$log_state/log-salt" "$log_state/logs/admin.log"
case "$*" in
    "node id")
        mkdir -p "$state"
        printf '%s\n' '{NODE_ID}' > "$state/node-id"
        cat "$state/node-id"
        ;;
    "docs setup")
        install="$HOME/{INSTALL.as_posix()}"
        for asset in lib/ragon-docs models/snowflake-arctic-embed-m-v2.0-int8 models/rapidocr-3.9.2; do
            mkdir -p "$install/$asset"
            touch "$install/$asset/runtime"
        done
        ;;
    "node disable")
        # Exercise rotation after uninstall initially looks at the installed files.
        touch "$log_state/logs/admin.1.log" "$log_state/logs/admin.2.log.gz" "$log_state/logs/admin.lock"
        printf '%s\n' '{{"advertise": false, "web": true}}' > "$state/node-advertise.json"
        ;;
esac
"""


@pytest.fixture(scope="session")
def node_assets(release_keys):
    """Package the real launcher alongside every Linux release command and the plugin mirror."""
    binary = os.environ.get("RAGON_TEST_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_BINARY to the Linux release candidate")
    target = f"{platform.machine()}-unknown-linux-gnu"
    assets = binaries(names=RELEASE_BINARIES, target=target, signed=False, node_fit=True)
    name = f"ragon-{target}.gz"
    assets[name] = gzip.compress(Path(binary).read_bytes(), compresslevel=1)
    sums = f"ragon-{target}.sha256sums"
    asset_names = [line.split()[1] for line in assets[sums].decode().splitlines()]
    assets[sums] = "".join(
        f"{hashlib.sha256(assets[asset]).hexdigest()}  {asset}\n" for asset in asset_names
    ).encode()
    assets["dreamference-9.9.9-py3-none-any.whl"] = b"fixture wheel"
    assets[MIRROR] = b"fixture plugin mirror"
    return sign(assets)


@pytest.fixture
def node_home(tmp_path, release_server, node_assets):
    """Install in a scratch home with local release assets and stand-in admin services."""
    home = tmp_path / "home"
    home.mkdir()
    install = run_install(
        home,
        release_server(node_assets),
        "--role",
        "node",
        "--no-host-setup",
        "--no-advertise",
        "--no-app",
        uname_m=platform.machine(),
        env_extra={
            "FAKE_ADMIN_SCRIPT": ADMIN_SCRIPT,
            "FAKE_ADMIN_LOG": str(tmp_path / "admin.log"),
            "FAKE_GROUPS": "tester docker",
            "XDG_STATE_HOME": str(home / STATE),
        },
    )
    assert install.returncode == 0, install.stdout + install.stderr
    assert (tmp_path / "admin.log").read_text().splitlines() == INSTALL_CALLS
    assert {path.name for path in (home / INSTALL / "bin").iterdir()} == set(RELEASE_BINARIES)
    assert (home / INSTALL / MIRROR).read_bytes() == node_assets[MIRROR]
    assert (home / ".config/dreamference/node-id").read_text().strip() == NODE_ID
    assert not (home / ".config/dreamference/node-advertise.json").exists()
    assert list((home / STATE / "dreamference").glob("install-*.log"))
    assert (home / STATE / "dreamference/logs/admin.log").is_file()
    # Optional code setup installs indexers under the same prefix.
    indexers = home / INSTALL / "indexers"
    indexers.mkdir()
    (indexers / "runtime").touch()
    # Updates and sibling repair leave a lock. Interrupted updates can also leave a staged mirror.
    (home / INSTALL / "bin/.install.lock").touch()
    (home / INSTALL / f".{MIRROR}.new").write_bytes(b"staged mirror")
    # Keep the installation harness's own inputs and logs outside the tree being tested.
    for name in ("fakebin", "fakepci", "gh.log", "pip.log"):
        (home / name).rename(tmp_path / name)
    return home


def uninstall(home):
    """Invoke the installed CLI in an isolated filesystem and network namespace."""
    # Keep the scratch home outside TMPDIR so arg0 would use ~/.ragon if it ran.
    temp_dir = home.parent / "tmp"
    temp_dir.mkdir()
    sandbox = [
        "bwrap",
        "--unshare-net",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/run",
        "--bind",
        str(home.parent),
        str(home.parent),
    ]
    for store in ("/usr/local/share/ca-certificates", "/etc/pki/ca-trust/source/anchors"):
        if Path(store).is_dir():
            sandbox.extend(("--tmpfs", store))
    return subprocess.run(
        [*sandbox, "--", str(home / ".local/bin/ragon"), "uninstall", "--node", "--yes"],
        cwd=home,
        env={
            "HOME": str(home),
            "TMPDIR": str(temp_dir),
            "PATH": f"{home.parent / 'fakebin'}:/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "XDG_STATE_HOME": str(home / STATE),
            "FAKE_ADMIN_LOG": str(home.parent / "admin.log"),
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def home_tree(home):
    """Name every entry, including directories and dangling links."""
    return {path.relative_to(home) for path in home.rglob("*")}


@pytest.mark.parametrize("setting", [None, "false"], ids=["default", "explicitly-off"])
def test_node_uninstall_rejects_disabled_switch(node_home, setting):
    """Reject the option before touching the node unless the user switch is on."""
    if setting is not None:
        (node_home / ".config/dreamference/config.toml").write_text(
            f"[features]\nnode_uninstall = {setting}\n"
        )
    # A checkout's config must not authorize node removal.
    (node_home / "dreamference.toml").write_text("[features]\nnode_uninstall = true\n")
    legacy_home = node_home / ".codex"
    legacy_home.mkdir()
    (legacy_home / "history.jsonl").write_text("fixture history\n")
    installed = home_tree(node_home)

    result = uninstall(node_home)

    assert result.returncode == 2, result.stdout + result.stderr
    assert "--node is disabled" in result.stderr
    assert home_tree(node_home) == installed
    assert (node_home.parent / "admin.log").read_text().splitlines() == INSTALL_CALLS


def test_node_uninstall_removes_node_and_keeps_user_data(node_home):
    """Remove every node artifact and keep user files and their parent directories."""
    preserved = {
        Path(".config/dreamference/config.toml"): "[features]\nnode_uninstall = true\n",
        Path(".ragon/config.toml"): "# session settings\n",
        Path(".cache/dreamference/models/weights.bin"): "fixture weights",
        Path(".local/bin/unrelated"): "user tool",
        STATE / "dreamference/notes.log": "unrelated state",
        STATE / "dreamference/logs/admin.notes.log": "unrelated log",
    }
    for relative, content in preserved.items():
        path = node_home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    expected_tree = set(preserved)
    expected_tree.update(
        parent for path in preserved for parent in path.parents if parent != Path()
    )

    result = uninstall(node_home)

    assert result.returncode == 0, result.stdout + result.stderr
    assert home_tree(node_home) == expected_tree
    assert (
        node_home.parent / "admin.log"
    ).read_text().splitlines() == INSTALL_CALLS + UNINSTALL_CALLS
    for relative, content in preserved.items():
        assert (node_home / relative).read_text() == content
