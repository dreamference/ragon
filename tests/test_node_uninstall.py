"""`ragon uninstall --node` of the actual release-mode launcher.

A Linux node is installed from a synthetic release first. A Mac node is laid out as `install.sh` leaves
it, in the scratch home (`RAGON_MAC_PREFIX`, as that script's own tests do), with stand-ins for macOS's
tools, so its removal runs here too.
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


def uninstall(home, *args, **env):
    """Invoke the installed CLI in an isolated filesystem and network namespace."""
    # Keep the scratch home outside TMPDIR so arg0 would use ~/.ragon if it ran.
    temp_dir = home.parent / "tmp"
    temp_dir.mkdir(exist_ok=True)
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
        [*sandbox, "--", str(home / ".local/bin/ragon"), "uninstall", "--node", "--yes", *args],
        cwd=home,
        env={
            "HOME": str(home),
            "TMPDIR": str(temp_dir),
            "PATH": f"{home.parent / 'fakebin'}:/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "XDG_STATE_HOME": str(home / STATE),
            "FAKE_ADMIN_LOG": str(home.parent / "admin.log"),
            **env,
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


MAC_LABELS = (
    "ai.dreamference.ragon-node",
    "ai.dreamference.ragon-searxng",
    "ai.dreamference.ragon.images",
    "ai.dreamference.ragon.speech",
)
SWITCH = "[features]\nnode_uninstall = true\n"
MAC_TOOLS = {
    # As root's, the command runs as the test's user; whatever changes the machine is only noted.
    "sudo": """[ "$1" != -n ] || shift
echo "$*" >> "$MAC/sudo.log"
case "$*" in *"${FAILS:-nothing fails}"*) echo "no can do" >&2; exit 1 ;; esac
[ "$1" = chown ] || exec "$@"
""",
    "launchctl": """case "$1" in
    print) [ -e "$MAC/loaded/${2#system/}" ] || exit 113 ;;
    bootout) rm "$MAC/loaded/${2#system/}" ;;
esac
""",
    "dscl": """case "$2" in
    -list) ls "$MAC$3" ;;
    -read) grep "^$4:" "$MAC$3" ;;
    -delete) rm "$MAC$3" ;;
esac
""",
}


@pytest.fixture
def mac_node(tmp_path):
    """The client in a scratch home and beside it the root-owned half of a Mac node."""
    binary = os.environ.get("RAGON_TEST_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_BINARY to the Linux release candidate")
    home, mac = tmp_path / "home", tmp_path / "mac"
    state = mac / "Library/Application Support/Ragon"
    files = {
        home / INSTALL / "VERSION": "9.9.9\n",
        home / ".ragon/config.toml": "# session settings\n",
        home / ".config/dreamference/config.toml": SWITCH,
        mac / "lib/ragon/engine-9.9.9/bin/ragon-serve": "engine",
        mac / "lib/ragon/notes.txt": "a person's",
        state / ".config/dreamference/node-id": NODE_ID,
        state / "node/model/weights": "model",
        state / "node/logs/node.log": "",
        state / "images/secret": "",
        mac / "Library/Logs/Ragon/images.log": "",
        mac / "Users/_ragon": f"IsHidden: 1\nNFSHomeDirectory: {state}/node\n",
        mac / "Groups/_ragon": "",
        mac / "Users/person": "",
    }
    for label in MAC_LABELS:
        files[mac / "loaded" / label] = ""
        files[mac / f"Library/LaunchDaemons/{label}.plist"] = "<string>_ragon</string>"
    for path, content in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    (mac / "lib/ragon/engine").symlink_to("engine-9.9.9")
    tools = {f"{tmp_path}/fakebin/{name}": text for name, text in MAC_TOOLS.items()}
    # The node's own ragon, of which the uninstall uses `server uninstall`.
    tools[f"{mac}/lib/ragon/bin/ragon"] = (
        f'rm "$MAC/loaded/{MAC_LABELS[0]}" "$MAC/Library/LaunchDaemons/{MAC_LABELS[0]}.plist"\n'
    )
    for name, text in tools.items():
        path = Path(name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/bin/sh\nMAC='{mac}'\n{text}")
        path.chmod(0o755)
    for path in (home / INSTALL / "bin/ragon", home / ".local/bin/ragon"):
        path.parent.mkdir(parents=True, exist_ok=True)
    (home / INSTALL / "bin/ragon").write_bytes(Path(binary).read_bytes())
    (home / INSTALL / "bin/ragon").chmod(0o755)
    (home / ".local/bin/ragon").symlink_to(home / INSTALL / "bin/ragon")
    return home, mac


def uninstall_mac(home, mac, *args, **env):
    """`ragon uninstall --node --yes` on the scratch Mac."""
    return uninstall(
        home,
        *args,
        RAGON_MAC_PREFIX=str(mac / "lib/ragon"),
        RAGON_MAC_STATE=str(mac / "Library/Application Support/Ragon"),
        RAGON_MAC_LIBRARY=str(mac / "Library"),
        **env,
    )


def mac_files(mac):
    """The files the uninstall left, without the test's own notes."""
    return {
        str(path.relative_to(mac))
        for path in mac.rglob("*")
        if path.is_file() and path.name != "sudo.log"
    }


def test_mac_node_uninstall_rejects_disabled_switch(mac_node):
    """Without the switch nothing of a Mac node is touched, and sudo is not asked."""
    home, mac = mac_node
    (home / ".config/dreamference/config.toml").unlink()
    before = mac_files(mac), home_tree(home)

    result = uninstall_mac(home, mac)

    assert result.returncode == 2, result.stdout + result.stderr
    assert "--node is disabled" in result.stderr
    assert (mac_files(mac), home_tree(home)) == before
    assert not (mac / "sudo.log").exists()


def test_mac_node_uninstall_removes_the_node_then_the_client(mac_node):
    """The node and the client go; the model, a person's file and other accounts stay."""
    home, mac = mac_node

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    model = "Library/Application Support/Ragon/node/model/weights"
    assert mac_files(mac) == {model, "lib/ragon/notes.txt", "Users/person"}
    assert f"{mac}/lib/ragon/notes.txt (not the installer's)" in result.stdout
    # The list came before anything ran as root.
    for line in (
        "the daemon ai.dreamference.ragon-node",
        "engine-9.9.9",
        "account and group _ragon",
    ):
        assert line in result.stdout.split("Kept: " + str(mac / "lib"))[0]
    assert not (home / INSTALL).exists()
    assert not (home / ".local/bin/ragon").is_symlink()
    assert (home / ".ragon/config.toml").is_file()


def test_mac_node_uninstall_names_a_failed_step_and_can_be_run_again(mac_node):
    """A step that fails gives a non-zero exit and keeps the client for the next run."""
    home, mac = mac_node

    failed = uninstall_mac(home, mac, FAILS="engine-9.9.9")

    assert failed.returncode == 1, failed.stdout + failed.stderr
    assert "engine-9.9.9: no can do" in failed.stderr
    assert (home / ".local/bin/ragon").exists()
    again = uninstall_mac(home, mac, "--purge")
    assert again.returncode == 0, again.stdout + again.stderr
    assert mac_files(mac) == {"lib/ragon/notes.txt", "Users/person"}
    assert not (home / ".ragon").exists()


def test_a_second_mac_node_uninstall_is_clean(mac_node):
    """With the node gone, the node's half has nothing to do and says so."""
    home, mac = mac_node
    ragon = (home / INSTALL / "bin/ragon").read_bytes()
    assert uninstall_mac(home, mac).returncode == 0
    log = (mac / "sudo.log").read_text()
    # Another user's ragon, or a fresh client.
    for path in (home / INSTALL / "bin/ragon", home / ".local/bin/ragon"):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(ragon)
        path.chmod(0o755)

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    assert "no Ragon node is left" in result.stdout
    assert (mac / "sudo.log").read_text() == log
