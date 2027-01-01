"""install.sh --role node on a Mac: the checks, the dry run, the engine, the account, the model.

Every Mac tool is a stand-in in the test's own HOME (sysctl, sw_vers, sudo that runs the root tools
on the test's own folders): nothing is read from or written to the machine running the tests.
"""

import hashlib
import io
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

from tests import test_release_install as base
from tests.test_node_pairing_switch import FEATURES
from tests.test_release_install import (
    INSTALL_SH,
    binaries,
    logged,
    run_install,
    sign,
)

# The role account's directory record, built so no home-path-looking literal sits in the tree.
ROLE_RECORD = "/" + "Users/_ragon"

# The release tests' fixtures, registered here under their own names.
release_keys = base.release_keys
release_server = base.release_server

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="install.sh is a POSIX shell installer"
)

MAC_TARGET = "aarch64-apple-darwin"
ENGINE = "ragon-engine-macos-arm64-0.9.10.tar.gz"
REPO_ROOT = INSTALL_SH.parent

MAC_TOOLS = {
    "sysctl": r"""
case "$2" in
    machdep.cpu.brand_string) echo "${FAKE_CHIP:-Apple M5 Max}";;
    hw.optional.arm64) echo "${FAKE_ARM:-1}";;
    hw.memsize) echo $(( ${FAKE_MEM_GB:-128} * 1073741824 ));;
    iogpu.wired_limit_mb) echo 0;;
    *) exit 1;;
esac
""",
    "sw_vers": r'echo "${FAKE_MACOS:-27.2}"',
    "fdesetup": r'echo "FileVault is Off."',
    "launchctl": r"""echo "launchctl $*" >> "$HOME/launchctl.log"
[ "$1 $2" = "print-disabled system" ] && echo '"com.openssh.sshd" => enabled'
exit 0""",
    # The installer owns the descriptor. Use the same flock operation as the competing test.
    "lockf": f"""
[ "$1 $2 $3" = "-s -t 0" ] || exit 64
exec {shlex.quote(sys.executable)} -c '
import fcntl
import sys

try:
    fcntl.flock(int(sys.argv[1]), fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    sys.exit(1)
' "$4"
""",
    "xcode-select": r'[ -n "$FAKE_NO_CLT" ] && exit 2; echo /Library/Developer/CommandLineTools',
    "pmset": r"""echo "Now drawing from 'AC Power'" """,
    "route": r'echo "   interface: en0"',
    "networksetup": r'printf "Hardware Port: Ethernet\nDevice: en0\n"',
    "dscl": r'echo "dscl $*" >> "$HOME/dscl.log"; exit 0',
    "chown": r'echo "chown $*" >> "$HOME/chown.log"; exit 0',
    # install(1) without the owner and group a non-root run cannot set.
    "install": r"""
args=()
while [ $# -gt 0 ]; do case "$1" in -o|-g) shift 2;; *) args+=("$1"); shift;; esac; done
echo "install ${args[*]}" >> "$HOME/install.log"
PATH=/usr/bin:/bin exec install "${args[@]}"
""",
    # The root tools as they are, but on the test's folders.
    "tar": r'PATH=/usr/bin:/bin exec tar "$@"',
    # GNU's word for the -h of a Mac's mv (a link at the new name is replaced, not followed) is -T.
    "mv": r"""
args=()
for arg in "$@"; do
    if [ "$arg" = -h ] && PATH=/usr/bin:/bin mv --version > /dev/null 2>&1; then arg=-T; fi
    args+=("$arg")
done
PATH=/usr/bin:/bin exec mv "${args[@]}"
""",
    # `ls -lden` with what only a Mac's has: the lines of the access list under the folder's own, for the
    # folders that a line `<path>=<list>` of $FAKE_LISTS names. $FAKE_OWNER is `<path>=<uid>`. The
    # folders above the test's own are this machine's, whatever they are: as root's on a good Mac.
    "ls": r"""
case "$1" in -lden) ;; *) PATH=/usr/bin:/bin exec ls "$@";; esac
case "$HOME/" in "${2%/}/"?*) echo "drwxr-xr-x  9 0  0  288 Dec 13 06:10 $2"; exit 0;; esac
if PATH=/usr/bin:/bin ls --version > /dev/null 2>&1; then args=-ldn; else args=-lden; fi
line="$(PATH=/usr/bin:/bin ls "$args" "$2")" || exit 1
case "$FAKE_OWNER" in
    "$2="*) line="$(printf '%s\n' "$line" | awk -v uid="${FAKE_OWNER##*=}" '{ $3 = uid; print }')";;
esac
printf '%s\n' "$line"
printf '%s\n' "$FAKE_LISTS" | while IFS= read -r entry; do
    case "$entry" in "$2="*) printf ' %s\n' "${entry#*=}";; esac
done
""",
    "mount": r"""
echo "/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)"
echo "devfs on /dev (devfs, local, nobrowse)"
[ -z "$FAKE_VOLUME" ] || echo "/dev/disk9s1 on $FAKE_VOLUME (apfs, local, nodev, nosuid, journaled, noowners)"
""",
    "rm": r'PATH=/usr/bin:/bin exec rm "$@"',
    "ln": r'PATH=/usr/bin:/bin exec ln "$@"',
    "df": r'printf "Filesystem 1K-blocks Used Available\nx 1 1 %s\n" "$(( ${FAKE_FREE_GB:-500} * 1048576 ))"',
    # The Hub's tree answer, the drafter's sizes and the downloads, served from $HOME/serve; the
    # installer's own release downloads go to the real curl.
    "curl": r"""
case "$*" in
    *fake-hub/api/models/*) cat "$HOME/hub-tree.json"; exit 0;;
esac
orig=("$@"); url=""; out=""; head=0
while [ $# -gt 0 ]; do
    case "$1" in
        -o) out="$2"; shift 2;;
        -fsSIL|-I) head=1; shift;;
        -C|--retry) shift 2;;
        http*) url="$1"; shift;;
        *) shift;;
    esac
done
case "$url" in
    *fake-hub/*|*fake-assets/*)
        src="$HOME/serve/$(basename "$url")"
        [ -f "$src" ] || { echo "curl: (22) 404" >&2; exit 22; }
        size="$(wc -c < "$src" | tr -d ' ')"
        if [ "$head" = 1 ]; then printf 'HTTP/2 200\r\ncontent-length: %s\r\n' "$size"; exit 0; fi
        echo "model download $url" >> "$HOME/curl.log"
        have=0; [ -f "$out" ] && have="$(wc -c < "$out" | tr -d ' ')"
        mkdir -p "$(dirname "$out")"
        tail -c +$((have + 1)) "$src" >> "$out"
        exit 0;;
esac
PATH=/usr/bin:/bin exec curl "${orig[@]}"
""",
}
# The fake sudo of the Linux tests only runs programs under HOME and records the rest: this one
# runs what a Mac node's root steps run, on the test's own folders.
MAC_SUDO = r"""
log="$HOME/sudo.log"; as=""; reset_home=0
while [ $# -gt 0 ]; do
    case "$1" in
        -H) reset_home=1; shift;;
        -n|-v) shift;;
        -u) as="$2"; shift 2;;
        --) shift; break;;
        -*) shift;;
        *) break;;
    esac
done
[ $# -eq 0 ] && exit 0
if [ -n "$as" ]; then
    printf '[as %s] %s\n' "$as" "$(printf '%s' "$*" | tr '\n' ' ')" >> "$log"
    if [ "$*" = "id -u" ] && [ -n "$FAKE_ROLE_UID" ]; then echo "$FAKE_ROLE_UID"; exit 0; fi
    exec "$@"
fi
echo "$*" >> "$log"
if [ "$reset_home" = 1 ]; then
    export HOME="${FAKE_ROOT_HOME:-$HOME/root-home}"
    mkdir -p "$HOME" || exit 1
fi
exec "$@"
"""


@pytest.fixture(autouse=True)
def mac_sudo(monkeypatch):
    """This file's tests use the sudo above, not the Linux tests' (restored after each test)."""
    monkeypatch.setitem(base.FAKE_TOOLS, "sudo", MAC_SUDO)
    # The stand-in root is this test's user, who owns the test's folders, whatever number that is here.
    me = str(os.getuid() or 1000)
    monkeypatch.setitem(base.FAKE_TOOLS, "id", base.FAKE_TOOLS["id"].replace("1000", me))
    # The folders that a test makes for a node are closed, as root's are, whatever this machine's umask.
    before = os.umask(0o022)
    yield
    os.umask(before)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def engine_tarball(members=None):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, body in (
            members
            or {"bin/ragon-serve": b"#!/bin/sh\n", "sidecars/python/bin/python3": b"#!/bin/sh\n"}
        ).items():
            info = tarfile.TarInfo(name)
            info.mode = 0o755
            if isinstance(body, tuple):  # ("link", target): a symbolic link member
                info.type, info.linkname = tarfile.SYMTYPE, body[1]
                tar.addfile(info)
                continue
            info.size = len(body)
            tar.addfile(info, io.BytesIO(body))
    return buffer.getvalue()


def reads_the_switch(launcher):
    """This launcher, which reads the pairing switch as the real one does: the installer asks it."""
    shebang, _, body = launcher.partition(b"\n")
    return shebang + b"\n" + FEATURES.encode() + body


RAGON = reads_the_switch(b"#!/bin/sh\necho ragon from the release\n")


def mac_release(engine=True, listed=True, tarball=None, corrupt=False, launcher=None, also=()):
    """A signed release for the Mac: binaries, a fit check that says client only, the engine."""
    names = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", *also)
    launcher = RAGON if launcher is None else reads_the_switch(launcher)
    assets = binaries(names=names, signed=False, target=MAC_TARGET, launcher=launcher)
    assets["fit.sh"] = (
        b"""echo '{"schema":1,"tier":"client","chip":"Fixture","memory_gb":48,"disk_short_gb":0}'\n"""
    )
    body = tarball if tarball is not None else engine_tarball()
    if engine and listed:
        assets[ENGINE] = body
    release = sign(assets, listed={ENGINE: sha(body)} if corrupt else None)
    if engine and corrupt:
        release[ENGINE] = body + b"x"
    elif engine and not listed:
        release[ENGINE] = body  # served, but the signed sums do not list it
    return release


def prepare(home, **env):
    """Writes the Mac stand-ins and the model's files; returns the env for run_install."""
    bin_dir = Path(home) / "fakebin"
    bin_dir.mkdir(exist_ok=True)
    for name, script in MAC_TOOLS.items():
        (bin_dir / name).write_text(f"#!/bin/bash\n{script.strip()}\n", encoding="utf-8")
        (bin_dir / name).chmod(0o755)
    return {
        "FAKE_LAUNCHER_LOG": str(Path(home) / "launcher-calls"),
        "RAGON_MAC_STATE": str(Path(home) / "mac/state-root"),
        "RAGON_MAC_PREFIX": str(Path(home) / "mac/lib"),
        # The stand-ins, where the installer looks for the system's own tools.
        "RAGON_MAC_PATH": f"{bin_dir}:/usr/bin:/bin:/usr/sbin:/sbin",
        **env,
    }


def serve_model(home, drafter=b"drafter-weights", head=b"sparse-head-bytes", target=b"w" * 4096):
    """The Hub's tree for the pinned snapshot, and the drafter and sparse head behind a fake host."""
    serve = Path(home) / "serve"
    serve.mkdir(exist_ok=True)
    (serve / "model.safetensors").write_bytes(target)
    (serve / "config.json").write_bytes(b"{}")
    (serve / "drafter.safetensors").write_bytes(drafter)
    (serve / "head.safetensors").write_bytes(head)
    tree = [
        {"type": "file", "path": "config.json", "size": 2},
        {
            "type": "file",
            "path": "model.safetensors",
            "size": len(target),
            "lfs": {"oid": sha(target), "size": len(target)},
        },
        {"type": "file", "path": ".gitattributes", "size": 5},
    ]
    (Path(home) / "hub-tree.json").write_text(json.dumps(tree), encoding="utf-8")
    assets = (
        f"drafter/model.safetensors http://fake-assets/drafter.safetensors {sha(drafter)}\n"
        f"drafter/sparse-head/model.safetensors http://fake-assets/head.safetensors {sha(head)}"
    )
    return {"RAGON_HF_ENDPOINT": "http://fake-hub", "RAGON_MAC_ASSETS": assets}


def dry_run(tmp_path, release_server, **env):
    # A dry run never reaches the network: the server is a stand-in that must stay unasked.
    server = release_server(mac_release())
    env = prepare(tmp_path, **env)
    return run_install(
        tmp_path,
        server,
        "--role",
        "node",
        "--dry-run",
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=env,
    )


@pytest.mark.parametrize("terminal_input", [None, "1\n"], ids=["pipe", "terminal"])
@pytest.mark.xfail(
    strict=True,
    raises=(subprocess.TimeoutExpired, pytest.fail.Exception),
    reason="bug #5208: the installer fixture can exhaust its watchdog during startup",
)
def test_mac_install_fixture_allows_slow_startup(
    tmp_path, release_server, charge_child_startup, terminal_input
):
    installer = str(base.KEYS["installer"])
    charge_child_startup(120, lambda args: args[:2] == ["bash", installer])
    result = run_install(
        tmp_path,
        release_server(binaries()),
        "--role",
        "node",
        "--dry-run",
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=prepare(tmp_path),
        terminal_input=terminal_input,
    )
    assert result.returncode == 0, result.stdout + result.stderr


def test_a_dry_run_on_an_m5_checks_prints_every_step_and_changes_nothing(tmp_path, release_server):
    result = dry_run(tmp_path, release_server)
    assert result.returncode == 0, result.stdout + result.stderr
    out = result.stdout
    for line in ("✅ Apple M5 Max", "✅ macOS 27.2", "✅ memory: 128 GB", "✅ Command Line Tools"):
        assert line in out
    for step in (
        "ragon-engine-macos-arm64-<version>.tar.gz",
        "SHA256SUMS",
        "root-owned",
        "_ragon",
        "ragon server install",
        "ai.dreamference.ragon-node",
        "Qwen3.8-27B-NVFP4",
        "sparse head",
        "no egress audit on a Mac yet",
        ".config/dreamference/node-id",
        "listens on port 8000 on the local network",
        "Nothing was changed.",
    ):
        assert step in out, step
    assert not (tmp_path / "sudo.log").exists()
    assert not (tmp_path / ".local").exists()
    assert not (tmp_path / "mac").exists()


def test_a_mac_node_installs_without_a_preview_variable(tmp_path, release_server):
    """The node gate G1 passed (2026-12-13): `--role node` on a Mac installs with no opt-in variable."""
    assert "RAGON_MAC_NODE_PREVIEW" not in prepare(tmp_path)
    assert "RAGON_MAC_NODE_PREVIEW" not in INSTALL_SH.read_text()
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "preview" not in (result.stdout + result.stderr).lower()
    assert (tmp_path / "mac/lib/engine/bin/ragon-serve").is_file()


@pytest.mark.parametrize(
    ("env", "reason"),
    [
        (
            {"FAKE_CHIP": "Apple M3", "FAKE_MEM_GB": "16"},
            "older Apple silicon needs at least 48 GB",
        ),
        (
            {"FAKE_CHIP": "Apple M3 Ultra", "FAKE_MEM_GB": "32"},
            "older Apple silicon needs at least 48 GB",
        ),
        (
            {"FAKE_CHIP": "Apple M1", "FAKE_MEM_GB": "64"},
            "❌ Apple M1: a Mac node needs an Apple M2 or later chip",
        ),
        (
            {"FAKE_CHIP": "Apple M2 Max", "FAKE_MEM_GB": "32"},
            "older Apple silicon needs at least 48 GB",
        ),
        (
            {"FAKE_CHIP": "Apple M2 Ultra", "FAKE_MEM_GB": "128", "FAKE_MACOS": "27.1"},
            "macOS 27.1: the engine needs macOS 27.2 or later",
        ),
        ({"FAKE_CHIP": "Intel(R) Core(TM) i9"}, "the chip is unknown"),
        ({"FAKE_CHIP": "Apple"}, "the chip is unknown"),
        ({"FAKE_ARM": "0"}, "not Apple silicon"),
        ({"FAKE_MACOS": "15.4"}, "the engine needs macOS 27.2 or later"),
        ({"FAKE_MACOS": "26.4"}, "macOS 26.4: the engine needs macOS 27.2 or later"),
        ({"FAKE_MACOS": "27.1"}, "macOS 27.1: the engine needs macOS 27.2 or later"),
        ({"FAKE_MACOS": "27"}, "macOS 27: the engine needs macOS 27.2 or later"),
        ({"FAKE_MEM_GB": "0"}, "memory: the size is unknown"),
        ({"FAKE_NO_CLT": "1"}, "the Command Line Tools are missing"),
    ],
)
def test_a_mac_that_cannot_be_a_node_is_refused_before_any_change(
    tmp_path, release_server, env, reason
):
    result = dry_run(tmp_path, release_server, **env)
    assert result.returncode == 1
    assert reason in result.stdout
    assert "Nothing was installed." in result.stderr
    assert not (tmp_path / "sudo.log").exists() and not (tmp_path / ".local").exists()


def test_a_refused_mac_does_not_get_the_small_memory_start_warning(tmp_path, release_server):
    result = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M1", FAKE_MEM_GB="16")
    assert result.returncode == 1, result.stdout + result.stderr
    assert "❌ Apple M1" in result.stdout
    assert "It starts, but expect one short conversation at a time" not in result.stdout


def test_supported_mac_dry_run_shows_chip_without_a_consent_step(tmp_path, release_server):
    result = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M3 Ultra", FAKE_MEM_GB="192")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "✅ Apple M3 Ultra" in result.stdout
    assert "untested" not in result.stdout.lower()


def test_older_apple_silicon_installs_in_the_release_mode_and_says_the_slower_mode(
    tmp_path, release_server
):
    # The release's mode for older chips is one line of install.sh, one of the modes it takes.
    script = (REPO_ROOT / "install.sh").read_text()
    older = re.search(r"^MAC_OLDER_MODE=(\S+)$", script, re.M).group(1)
    modes = re.search(r'^MAC_MODES="([^"]+)"$', script, re.M).group(1).split()
    assert older in modes and modes[:3] == ["standard", "older", "slower"] and older == "older"
    standard = dry_run(
        tmp_path,
        release_server,
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE="standard",
    )
    assert standard.returncode == 0 and "Older-Mac mode" not in standard.stdout, standard.stdout
    slower = dry_run(
        tmp_path,
        release_server,
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE="slower",
    )
    assert slower.returncode == 0, slower.stdout + slower.stderr
    assert (
        "⚠️  Older-Mac mode: this Mac is older Apple silicon, so conversations are limited to 64K tokens"
        " of context, and it serves one conversation at a time (a second one waits for the first) (slower)"
        in slower.stdout
    )
    assert "in the mode slower: Older-Mac mode: " in slower.stdout
    older_run = dry_run(
        tmp_path,
        release_server,
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE="older",
    )
    assert older_run.returncode == 0, older_run.stdout + older_run.stderr
    assert (
        "⚠️  Older-Mac mode: this Mac is older Apple silicon, so conversations are limited to 64K tokens"
        " of context (older)" in older_run.stdout
    )
    assert (
        "one conversation at a time"
        not in older_run.stdout.split("Older-Mac mode")[1].split("\n")[0]
    )
    # The class decides: an older chip with no variable gets the cap, an M5 does not.
    default = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M3 Ultra", FAKE_MEM_GB="192")
    assert "limited to 64K tokens of context (older)" in default.stdout, default.stdout
    m5 = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M5 Max", FAKE_MEM_GB="192")
    assert "Older-Mac mode" not in m5.stdout
    bad = dry_run(
        tmp_path,
        release_server,
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE="fast",
    )
    assert (
        bad.returncode == 1
        and "RAGON_MAC_MODE=fast: the node takes one of: standard older slower slower-fp8"
        in bad.stdout
    )
    assert not (tmp_path / "sudo.log").exists()


@pytest.mark.parametrize(
    "mode, line",
    [
        ("standard", "bin/ragon server install"),
        ("older", "RAGON_MAC_MODE=older {ragon} server install"),
        ("slower", "RAGON_MAC_MODE=slower {ragon} server install"),
        ("slower-fp8", "RAGON_MAC_MODE=slower RAGON_METAL_PROJ=fp8 {ragon} server install"),
    ],
)
def test_the_mode_reaches_the_service_through_sudo(tmp_path, release_server, mode, line):
    # sudo passes no environment, so the mode goes on `ragon server install`'s own line.
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        "--accept-untested-chip",
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE=mode,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    ragon = tmp_path / "mac/lib/bin/ragon"
    sudo = logged(tmp_path, "sudo.log")
    assert line.format(ragon=ragon) in sudo
    if mode == "standard":
        assert "RAGON_MAC_MODE" not in sudo
    assert f"(ragon server install, mode {mode})" in result.stdout


def test_the_engine_settings_reach_the_service_through_sudo(tmp_path, release_server):
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        "--accept-untested-chip",
        FAKE_CHIP="Apple M3 Ultra",
        FAKE_MEM_GB="192",
        RAGON_MAC_MODE="standard",
        RAGON_METAL_PROJ="fp8",
        RAGON_METAL_ANE="0",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    ragon = tmp_path / "mac/lib/bin/ragon"
    sudo = logged(tmp_path, "sudo.log")
    assert f"RAGON_METAL_PROJ=fp8 RAGON_METAL_ANE=0 {ragon} server install" in sudo


@pytest.mark.parametrize("flags", [(), ("--accept-untested-chip",)])
@pytest.mark.parametrize(
    "chip, gb", [("M2 Max", "64"), ("M2 Ultra", "128"), ("M3 Max", "64"), ("M4 Pro", "48")]
)
def test_supported_mac_installs_unattended_in_older_mode(tmp_path, release_server, chip, gb, flags):
    result = installed(
        tmp_path, release_server, "--no-model", *flags, FAKE_CHIP=f"Apple {chip}", FAKE_MEM_GB=gb
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "untested" not in (result.stdout + result.stderr).lower()
    assert "RAGON_MAC_MODE=older" in logged(tmp_path, "sudo.log")
    assert (tmp_path / "mac/lib/engine/bin/ragon-serve").is_file()


def test_the_mac_guide_lists_supported_chips_without_a_figure():
    guide = (REPO_ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8")
    row = next(line for line in guide.splitlines() if line.startswith("| Chip |"))
    assert "M2, M3 and M4 Macs with at least 48 GB are supported nodes" in row
    assert "untested" not in guide.lower()
    for line in guide.splitlines():
        if re.search(r"\bM[234]\b", line):
            assert not re.search(r"tokens/s|tok/s|\d ?%", line), line


def test_an_m5_is_full_speed(tmp_path, release_server):
    result = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M5 Max")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "✅ Apple M5 Max (full speed)" in result.stdout


def test_a_real_install_refuses_the_same_way_before_downloading(tmp_path, release_server):
    server = release_server(mac_release())
    env = prepare(tmp_path, FAKE_CHIP="Apple M3 Max", FAKE_MEM_GB="16")
    result = run_install(
        tmp_path, server, "--role", "node", uname_s="Darwin", uname_m="arm64", env_extra=env
    )
    assert result.returncode == 1
    assert "Nothing was installed." in result.stderr
    assert not (tmp_path / "sudo.log").exists() and not (tmp_path / ".local").exists()


def recipes_file():
    return json.loads(
        (REPO_ROOT / "ragon-rs/vectors/metal-recipes.json").read_text(encoding="utf-8")
    )


@pytest.mark.parametrize("gb", [8, 16, 32, 35])
def test_a_mac_below_the_smallest_recipe_starts_with_the_launchers_warning(
    tmp_path, release_server, gb
):
    """The owner's ruling (12-08): a small Mac is warned, never refused, and the text is the launcher's."""
    result = dry_run(tmp_path, release_server, FAKE_MEM_GB=str(gb))
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"⚠️  memory: {gb} GB. {recipes_file()['small_memory_warning']}" in result.stdout
    assert "❌" not in result.stdout and "Nothing was installed" not in result.stdout


def installer_constant(name):
    text = INSTALL_SH.read_text(encoding="utf-8")
    found = re.search(rf'^{name}="?(.*?)"?(?:\s+#.*)?$', text, re.MULTILINE)
    assert found, f"install.sh has no {name}"
    return found.group(1)


@pytest.mark.parametrize("chip", ["Apple M3 Max", "Apple M4 Pro", "Apple M5 Pro"])
def test_a_48_gb_mac_is_admitted_with_the_fit_checks_warning(tmp_path, release_server, chip):
    result = dry_run(tmp_path, release_server, FAKE_CHIP=chip, FAKE_MEM_GB="48")
    assert result.returncode == 0, result.stdout + result.stderr
    warning = (
        "This Mac has 48 GB of memory: the model fits, but there is little room for a long "
        "conversation."
    )
    assert f"⚠️  memory: 48 GB. {warning}" in result.stdout
    assert "✅ memory" not in result.stdout and "❌" not in result.stdout
    guide = (REPO_ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8")
    assert "the model fits, but there is little room for a long conversation" in guide


@pytest.mark.parametrize(
    ("chip", "arm", "reason"),
    [
        ("Intel(R) Core(TM) i9", "0", "not Apple silicon"),
        ("Apple unknown", "1", "the chip is unknown"),
    ],
)
def test_mac_check_suppresses_fit_warning_on_unsupported_48gb_chips(
    tmp_path, release_server, chip, arm, reason
):
    result = dry_run(tmp_path, release_server, FAKE_CHIP=chip, FAKE_ARM=arm, FAKE_MEM_GB="48")
    assert result.returncode == 1, result.stdout + result.stderr
    assert reason in result.stdout
    assert "the model fits" not in result.stdout


CHIPS = ("M1", "M2 Max", "M2 Ultra", "M3", "M3 Ultra", "M4", "M4 Pro", "M5", "M5 Max")


@pytest.mark.parametrize("chip", CHIPS)
@pytest.mark.parametrize("gb", [48, 64, 96, 128, 192])
def test_the_fit_check_and_the_installer_give_one_answer(tmp_path, release_server, chip, gb):
    """The same Mac is a node, or a client, for both; with the same reason or the same warning."""
    result = dry_run(tmp_path, release_server, FAKE_CHIP=f"Apple {chip}", FAKE_MEM_GB=str(gb))
    fit = fit_check(tmp_path, f"Apple {chip}", gb)
    assert (result.returncode == 0) == (fit["tier"] != "client"), (result.stdout, fit)
    warned = re.search(r"⚠️  memory: \d+ GB\. (.*)", result.stdout)
    assert (warned.group(1) if warned else None) == fit.get("warning")
    assert "untested" not in fit
    assert "untested" not in (result.stdout + fit_check_text(tmp_path)).lower()
    if fit["tier"] == "client":
        assert "needs an Apple M2 or later chip" in result.stdout
        assert fit["reason_key"] == "fc.client_chip_m2"


@pytest.mark.parametrize("chip", ["M1", "M2", "M3", "M4 Pro"])
@pytest.mark.parametrize("gb", [16, 24, 32, 36])
def test_below_48_gb_an_older_mac_is_a_client_for_both(tmp_path, release_server, chip, gb):
    result = dry_run(tmp_path, release_server, FAKE_CHIP=f"Apple {chip}", FAKE_MEM_GB=str(gb))
    assert result.returncode == 1
    assert fit_check(tmp_path, f"Apple {chip}", gb)["tier"] == "client"


@pytest.mark.parametrize("chip", ["M5", "M5 Max"])
@pytest.mark.parametrize("gb", [8, 16, 24, 32, 35, 36, 40, 48, 64])
def test_a_small_m5_hears_the_same_from_the_fit_check_and_the_installer(
    tmp_path, release_server, chip, gb
):
    """From 32 GB to below 48 GB both say: counted as a client, installable by hand (#1422, #2357).

    Below 32 GB the model does not fit, so neither offers it; the installer only warns.
    """
    result = dry_run(tmp_path, release_server, FAKE_CHIP=f"Apple {chip}", FAKE_MEM_GB=str(gb))
    assert result.returncode == 0, result.stdout + result.stderr
    fit = fit_check(tmp_path, f"Apple {chip}", gb)
    text = fit_check_text(tmp_path)
    small = gb < 48
    assert (fit["tier"] == "client") == small
    by_hand = 32 <= gb < 48
    assert (installer_constant("MAC_CLIENT_NOTE") in result.stdout) == by_hand
    offered = "This Mac can still be installed as a node by hand (install.sh --role node)" in text
    assert offered == by_hand
    assert ("Tier: client only" in text) == small
    if small:
        assert "client only" in installer_constant("MAC_CLIENT_NOTE")
        assert "Next: install the client" in text
    if offered:
        for answer in (text, installer_constant("MAC_CLIENT_NOTE")):
            assert "one short conversation at a time" in answer


@pytest.mark.parametrize(
    "why",
    [{"FAKE_MACOS": "26.7"}, {"FAKE_NO_CLT": "1"}],
    ids=["old-macos", "no-command-line-tools"],
)
def test_a_refused_m5_is_not_told_it_can_be_installed_by_hand(tmp_path, release_server, why):
    result = dry_run(tmp_path, release_server, FAKE_CHIP="Apple M5", FAKE_MEM_GB="32", **why)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "Nothing was installed." in result.stderr
    assert installer_constant("MAC_CLIENT_NOTE") not in result.stdout


@pytest.mark.parametrize("chip", ["M1", "M3", "M4 Pro"])
def test_an_older_small_mac_is_not_offered_the_install_by_hand(tmp_path, release_server, chip):
    result = dry_run(tmp_path, release_server, FAKE_CHIP=f"Apple {chip}", FAKE_MEM_GB="32")
    assert result.returncode == 1
    assert installer_constant("MAC_CLIENT_NOTE") not in result.stdout
    assert fit_check(tmp_path, f"Apple {chip}", 32)["tier"] == "client"
    assert "by hand" not in fit_check_text(tmp_path)


def fit_check_text(tmp_path):
    """The fit check's text answer for the Mac the last `fit_check` described."""
    return subprocess.run(
        ["sh", str(REPO_ROOT / "scripts/fit/fit.sh")],
        capture_output=True,
        text=True,
        env={
            "PATH": "/usr/bin:/bin",
            "RAGON_FIT_FIXTURES": str(tmp_path / "fit"),
            "HOME": str(tmp_path),
        },
        check=True,
    ).stdout


def fit_check(tmp_path, chip, gb):
    """The fit check's JSON answer, from its own embedded table, for a Mac of this chip and size."""
    facts = tmp_path / "fit"
    shutil.copytree(REPO_ROOT / "tests/fixtures/fit/m5max-128-macos26", facts)
    (facts / "cpu_brand").write_text(f"{chip}\n", encoding="utf-8")
    (facts / "memsize").write_text(f"{gb * 1073741824}\n", encoding="utf-8")
    done = subprocess.run(
        ["sh", str(REPO_ROOT / "scripts/fit/fit.sh"), "--json"],
        capture_output=True,
        text=True,
        env={"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(facts), "HOME": str(tmp_path)},
        check=True,
    )
    return json.loads(done.stdout)


@pytest.mark.parametrize("gb", [36, 64, 128, 256])
def test_a_mac_of_36_gb_and_more_is_not_warned(tmp_path, release_server, gb):
    result = dry_run(tmp_path, release_server, FAKE_MEM_GB=str(gb))
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"✅ memory: {gb} GB" in result.stdout
    assert "less memory" not in result.stdout and "⚠️  memory" not in result.stdout


def test_the_installers_threshold_is_the_recipes_and_the_launchers_warning_cases_agree():
    recipes = recipes_file()
    assert (
        int(
            re.search(
                r"^MAC_SMALL_BELOW_GB=(\d+)", INSTALL_SH.read_text(encoding="utf-8"), re.MULTILINE
            ).group(1)
        )
        == recipes["small_memory_below_gb"]
    )
    # The launcher's own cases (ragon-rs/src/metal_recipe.rs): 32 warns, 36 does not.
    assert recipes["small_memory_below_gb"] == min(r["memory_gb"] for r in recipes["recipes"])


def test_dry_run_is_for_a_mac_node_only(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(binaries()), "--role", "client", "--dry-run", env_extra={}
    )
    assert result.returncode == 1 and "Nothing was installed." in result.stderr


def installed(
    tmp_path, release_server, *args, release=None, terminal_input=None, kind="1\n", **env
):
    # A Mac that was not set up before is asked first what it is; `kind` answers.
    if terminal_input is not None and not (tmp_path / "mac/lib/engine").exists():
        terminal_input = kind + terminal_input
    release = release if release is not None else mac_release()
    env = prepare(tmp_path, **env)
    return run_install(
        tmp_path,
        release_server(release),
        "--role",
        "node",
        "--no-app",
        *args,
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=env,
        terminal_input=terminal_input,
        capture_terminal=True,
    )


@pytest.mark.parametrize("existing_node", [False, True], ids=["first-install", "reinstall"])
def test_root_service_install_uses_root_home(tmp_path, release_server, existing_node):
    root_home = tmp_path / "root-home"
    root_home.mkdir()
    if existing_node:
        initial = installed(tmp_path, release_server, "--no-model")
        assert initial.returncode == 0, initial.stdout + initial.stderr
    launcher = b"""#!/bin/sh
if [ "$1 $2" = "server install" ]; then
    mkdir -p "${CODEX_HOME:-$HOME/.ragon}"
    printf '%s\n' "$HOME" > "$FAKE_SERVICE_HOME_LOG"
fi
"""
    service_home_log = tmp_path / "service-home"
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=mac_release(launcher=launcher),
        CODEX_HOME=str(tmp_path / ".ragon"),
        FAKE_ROOT_HOME=str(root_home),
        FAKE_SERVICE_HOME_LOG=str(service_home_log),
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert service_home_log.read_text(encoding="utf-8").strip() == str(root_home)
    assert (root_home / ".ragon").is_dir()
    assert not (tmp_path / ".ragon").exists()


def test_mac_node_update_command_uses_root_home(tmp_path):
    guide = (INSTALL_SH.parent / "docs/get-started/updating.md").read_text(encoding="utf-8")
    mac_section = guide.split("**Apple silicon Mac.**", 1)[1].split("**Windows.**", 1)[0]
    command = mac_section.split("```bash\n", 1)[1].split("```", 1)[0]
    arguments = shlex.split(command)
    assert arguments[0] == "sudo"
    root_home = tmp_path / "root-home"
    root_home.mkdir()
    sudo = tmp_path / "sudo"
    sudo.write_text(f"#!/bin/sh\n{MAC_SUDO}", encoding="utf-8")
    sudo.chmod(0o755)
    ragon = tmp_path / "ragon"
    ragon.write_text(
        '#!/bin/sh\n[ "$*" = update ] || exit 1\nprintf "%s\\n" "$HOME"\n', encoding="utf-8"
    )
    ragon.chmod(0o755)
    result = subprocess.run(
        ["/bin/sh", str(sudo), *arguments[1:]],
        env={"HOME": str(tmp_path), "PATH": f"{tmp_path}:/usr/bin:/bin"},
        check=True,
        text=True,
        capture_output=True,
    )
    assert result.stdout.strip() == str(root_home)


def test_an_old_root_owned_ragon_home_gets_a_scoped_repair_command(
    tmp_path, release_server, monkeypatch
):
    ragon_home = tmp_path / ".ragon"
    ragon_home.mkdir()
    monkeypatch.setitem(
        MAC_TOOLS,
        "stat",
        'if [ "$*" = "-f %u $HOME/.ragon" ]; then echo 0; else exit 1; fi',
    )
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"sudo chown -hRP {os.getuid() or 1000}:" in result.stdout
    assert f" {shlex.quote(str(ragon_home))}" in result.stdout
    assert str(ragon_home) not in logged(tmp_path, "chown.log")


def test_installed_mac_service_enables_the_paired_job_queue(tmp_path, release_server):
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    jobs = tmp_path / "mac/state-root/jobs"
    daemon = tmp_path / "mac/lib/bin/ragon"
    assert f"{daemon} server install --jobs-dir {jobs}" in logged(tmp_path, "sudo.log")


def test_the_engine_is_unpacked_root_owned_and_the_daemon_installed(tmp_path, release_server):
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    prefix = tmp_path / "mac/lib"
    assert (prefix / "engine-0.9.10/bin/ragon-serve").is_file()
    assert (prefix / "engine").readlink() == Path("engine-0.9.10")
    assert (prefix / "bin/ragon").is_file()
    sudo = logged(tmp_path, "sudo.log")
    assert f"dscl . -create {ROLE_RECORD} UserShell /usr/bin/false" in sudo
    assert f"dscl . -create {ROLE_RECORD} IsHidden 1" in sudo
    assert f"{prefix / 'bin/ragon'} server install" in sudo
    assert "chown -R root:wheel" in sudo
    assert "✅ node daemon ai.dreamference.ragon-node" in result.stdout
    assert "⚪ egress audit: not on a Mac yet" in result.stdout
    assert result.returncode == 0, result.stdout
    assert "⚪ model: --no-model" in result.stdout
    # One sudo for the lot: none of it asked again.
    assert not (tmp_path / "sudo-could-ask.log").exists()


def test_the_node_daemon_gets_the_telemetry_exporter_beside_its_ragon(tmp_path, release_server):
    """The daemon's Admin and supervisor look for it beside bin/ragon (#2526)."""
    release = mac_release(also=("ragon-telemetry-export",))
    result = installed(tmp_path, release_server, "--no-model", release=release)
    assert result.returncode == 0, result.stdout + result.stderr
    prefix = tmp_path / "mac/lib"
    exporter = prefix / "bin/ragon-telemetry-export"
    assert exporter.is_file(), result.stdout
    assert exporter.read_bytes() == b"#!/bin/sh\necho ragon-telemetry-export from the release\n"
    assert exporter.stat().st_mode & 0o777 == 0o755
    # `ragon uninstall --node` removes what the record names.
    record = (prefix / "ragon-install-record").read_text(encoding="utf-8").splitlines()
    assert f"file\t{sha(exporter.read_bytes())}\t{exporter}" in record


def test_a_release_without_the_telemetry_exporter_installs_over_an_older_node(
    tmp_path, release_server
):
    for _ in range(2):
        result = installed(tmp_path, release_server, "--no-model")
        assert result.returncode == 0, result.stdout + result.stderr
    assert not (tmp_path / "mac/lib/bin/ragon-telemetry-export").exists()
    assert "ragon-telemetry-export" not in (tmp_path / "mac/lib/ragon-install-record").read_text()


# Writes `other bytes`, or the file of the same name in $OTHER_FILES, over every file that $OTHER names (a
# pattern each, one a line) before the first
# root command that writes in the node's folder: the user's folders are the user's to change.
CHANGING_SUDO = """
if [ -n "$OTHER" ] && [ ! -e "$HOME/changed.log" ]; then case "$*" in *"ls -lden"*) ;; *"$RAGON_MAC_PREFIX"*)
    printf '%s\\n' "$OTHER" | while IFS= read -r pattern; do
        for file in $pattern; do
            [ -f "$file" ] || continue
            if [ -f "$OTHER_FILES/${file##*/}" ]; then cat "$OTHER_FILES/${file##*/}" > "$file"
            else printf '%s' "$OTHER_BYTES" > "$file"; fi && echo "$file" >> "$HOME/changed.log"
        done
    done;;
esac; fi
"""


def installed_while_files_change(
    tmp_path, release_server, monkeypatch, *patterns, model=False, files=None
):
    """A node install during which the files of `patterns` get other bytes, once root's part began.

    `files` has the bytes by file name; a file that it does not name gets `other bytes`.
    """
    others = tmp_path / "other-files"
    others.mkdir()
    for name, body in (files or {}).items():
        (others / name).write_bytes(body)
    monkeypatch.setitem(base.FAKE_TOOLS, "sudo", CHANGING_SUDO + MAC_SUDO)
    # macOS's own mktemp makes the download folder in the system's place for this user, not in $TMPDIR.
    in_tmpdir = '[ "$*" != -d ] || set -- -d "$TMPDIR/tmp.XXXXXXXX"\nexec /usr/bin/mktemp "$@"'
    monkeypatch.setitem(base.FAKE_TOOLS, "mktemp", in_tmpdir)
    work = tmp_path / "tmp"
    work.mkdir()
    result = installed(
        tmp_path,
        release_server,
        *(() if model else ("--no-model",)),
        release=mac_release(also=("ragon-telemetry-export",)),
        TMPDIR=str(work),
        OTHER="\n".join(str(tmp_path / pattern) for pattern in patterns),
        OTHER_BYTES="other bytes",
        OTHER_FILES=str(others),
        **(serve_model(tmp_path) if model else {}),
    )
    # The model's list is in no file; every other file of these tests is there to be changed.
    assert model or logged(tmp_path, "changed.log"), "the stand-in changed no file"
    return result


def test_root_installs_the_releases_programs_whatever_the_users_folder_holds(
    tmp_path, release_server, monkeypatch
):
    """#4170: root's copy comes from the checked download, not from the user's install folder."""
    result = installed_while_files_change(
        tmp_path,
        release_server,
        monkeypatch,
        ".local/share/dreamference/ragon/bin/ragon",
        ".local/share/dreamference/ragon/bin/ragon-telemetry-export",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    prefix = tmp_path / "mac/lib"
    record = (prefix / "ragon-install-record").read_text(encoding="utf-8").splitlines()
    for name in ("ragon", "ragon-telemetry-export"):
        placed = (prefix / "bin" / name).read_bytes()
        plain = f"#!/bin/sh\necho {name} from the release\n".encode()
        assert placed == (RAGON if name == "ragon" else plain), name
        assert f"file\t{sha(placed)}\t{prefix / 'bin' / name}" in record


@pytest.mark.parametrize(
    ("asset", "placed"),
    [
        (f"ragon-{MAC_TARGET}.gz", "bin/ragon"),
        (f"ragon-telemetry-export-{MAC_TARGET}.gz", "bin/ragon-telemetry-export"),
        (ENGINE, "engine"),
        ("SHA256SUMS", "bin/ragon"),
    ],
)
def test_root_uses_no_download_that_changed_after_its_check(
    tmp_path, release_server, monkeypatch, asset, placed
):
    """#4170, #4203: root compares its own copy with the signed sums, right before it uses it."""
    result = installed_while_files_change(tmp_path, release_server, monkeypatch, f"tmp/*/{asset}")
    assert result.returncode != 0, result.stdout
    assert not (tmp_path / "mac/lib" / placed).exists()
    assert f"{asset} changed after it was checked" in result.stdout
    assert "node daemon: not installed" in result.stdout
    assert not list((tmp_path / "mac/lib").glob(".step*"))


def signed_sums_without(release, asset):
    """The release's SHA256SUMS without the line of `asset`, and its signature by the release key."""
    lines = release["SHA256SUMS"].decode().splitlines(keepends=True)
    left = [line for line in lines if line.split()[1] != asset]
    assert len(left) == len(lines) - 1, asset
    sums = "".join(left).encode()
    return {"SHA256SUMS": sums, "SHA256SUMS.sig": base.ssh_sign(sums)}


@pytest.mark.parametrize("name", ["ragon", "ragon-telemetry-export"])
def test_root_takes_no_program_that_the_signed_sums_do_not_name(tmp_path, release_server, name):
    """#4170: the sums of the target name it, which root never verified; that is no substitute."""
    asset = f"{name}-{MAC_TARGET}.gz"
    release = mac_release(also=("ragon-telemetry-export",))
    release.update(signed_sums_without(release, asset))
    result = installed(tmp_path, release_server, "--no-model", release=release)
    assert result.returncode != 0, result.stdout
    assert not (tmp_path / "mac/lib/bin" / name).exists()
    assert f"{asset} is not in the SHA256SUMS that root checked" in result.stdout
    assert "node daemon: not installed" in result.stdout
    assert not list((tmp_path / "mac/lib").glob(".step*"))


@pytest.mark.parametrize(
    ("asset", "placed"), [(ENGINE, "engine"), (f"ragon-{MAC_TARGET}.gz", "bin/ragon")]
)
def test_root_takes_nothing_that_its_own_signed_sums_do_not_name(
    tmp_path, release_server, monkeypatch, asset, placed
):
    """#4170, #4203: another list with a good signature takes the place of the checked one."""
    release = mac_release(also=("ragon-telemetry-export",))
    result = installed_while_files_change(
        tmp_path,
        release_server,
        monkeypatch,
        "tmp/*/SHA256SUMS",
        "tmp/*/SHA256SUMS.sig",
        files=signed_sums_without(release, asset),
    )
    changed = logged(tmp_path, "changed.log")
    assert "/SHA256SUMS\n" in changed and "/SHA256SUMS.sig" in changed
    assert result.returncode != 0, result.stdout
    assert not (tmp_path / "mac/lib" / placed).exists()
    assert f"{asset} is not in the SHA256SUMS that root checked" in result.stdout
    assert "node daemon: not installed" in result.stdout


def test_a_bundle_without_a_signature_still_makes_a_node(tmp_path, release_server, monkeypatch):
    """#4170: a node's own build has no release signature; root compares with the checked sums."""
    release = mac_release(also=("ragon-telemetry-export",))
    del release["SHA256SUMS.sig"]
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    for name, body in release.items():
        (bundle / name).write_bytes(body)
    (bundle / "VERSION").write_text("this-fixture\n", encoding="utf-8")
    # `ragon-admin node provision` writes the sum of the bundle's fit check into the installer it copies.
    text = base.KEYS["installer"].read_text(encoding="utf-8")
    assert text.count('\nCHECKOUT_FIT_SHA256=""\n') == 1
    installer = bundle / "install.sh"
    installer.write_text(
        text.replace(
            'CHECKOUT_FIT_SHA256=""', f'CHECKOUT_FIT_SHA256="{sha(release["fit.sh"])}"', 1
        ),
        encoding="utf-8",
    )
    monkeypatch.setitem(base.KEYS, "installer", installer)
    result = installed(
        tmp_path, release_server, "--no-model", "--from", str(bundle), release=release
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "checked against its checksums only" in result.stdout
    prefix = tmp_path / "mac/lib"
    assert (prefix / "engine/bin/ragon-serve").is_file()
    assert (prefix / "bin/ragon").is_file() and (prefix / "bin/ragon-telemetry-export").is_file()


EVERYONE = "ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C"


def _open_folder(tmp_path, why):
    """Makes the way to the node's folders one that somebody else can change; the stand-ins' settings."""
    above = tmp_path / "mac"
    above.mkdir()
    lists = {
        "the access list lets others add": "0: {who} allow list,add_file,search",
        "the access list lets others remove": "0: {who} inherited allow delete_child",
        "the access list lets others change it": "0: {who} allow read,writesecurity",
        "a deny in front of an allow": "0: {who} deny delete\n{path}=1: {who} allow add_subdirectory",
        "the access list is not understood": "0: {who} audit list",
        "a right that is not known": "0: {who} allow list,fly",
    }
    if why in lists:
        return {"FAKE_LISTS": f"{above}={lists[why]}".format(who=EVERYONE, path=above)}
    if why == "everybody writes":
        above.chmod(0o777)
    elif why == "the group writes":
        above.chmod(0o775)
    elif why == "a folder of somebody else":
        return {"FAKE_OWNER": f"{above}=4321"}
    elif why == "a volume without owners":
        return {"FAKE_VOLUME": str(above)}
    elif why == "a link on the way":
        (tmp_path / "elsewhere").mkdir()
        above.rmdir()
        above.symlink_to(tmp_path / "elsewhere")
    elif why == "the prefix is not root's":
        (above / "lib").mkdir()
        return {"FAKE_OWNER": f"{above / 'lib'}=4321"}
    elif why == "the state folder is open":
        (above / "state-root").mkdir()
        (above / "state-root").chmod(0o777)
    elif why == "everybody adds to the prefix":  # sticky, as /tmp: good on the way, not at the end
        (above / "lib").mkdir()
        (above / "lib").chmod(0o1777)
    return {}


@pytest.mark.parametrize(
    "why",
    [
        "everybody writes",
        "the group writes",
        "a folder of somebody else",
        "the access list lets others add",
        "the access list lets others remove",
        "the access list lets others change it",
        "a deny in front of an allow",
        "the access list is not understood",
        "a right that is not known",
        "a volume without owners",
        "a link on the way",
        "the prefix is not root's",
        "the state folder is open",
        "everybody adds to the prefix",
    ],
)
def test_a_node_goes_only_where_nobody_but_root_changes_the_way(tmp_path, release_server, why):
    """#4170: whoever can change a folder above the node's can put another folder in its place."""
    env = _open_folder(tmp_path, why)
    before = sorted(path.relative_to(tmp_path) for path in (tmp_path / "mac").rglob("*"))
    result = installed(tmp_path, release_server, "--no-model", **env)
    assert result.returncode == 1, result.stdout
    assert "Nothing was installed." in result.stderr
    assert sorted(path.relative_to(tmp_path) for path in (tmp_path / "mac").rglob("*")) == before
    assert not (tmp_path / ".local/share/dreamference").exists()
    assert "dscl" not in logged(tmp_path, "sudo.log")


def test_a_node_goes_below_folders_whose_access_lists_only_read_or_refuse(tmp_path, release_server):
    above = tmp_path / "mac"
    above.mkdir()
    lists = (
        f"{above}=0: {EVERYONE} deny delete\n"
        f"{above}=1: {EVERYONE} inherited allow list,search,readattr,readextattr,readsecurity"
    )
    for _ in range(2):  # and again over the node that is there
        result = installed(tmp_path, release_server, "--no-model", FAKE_LISTS=lists)
        assert result.returncode == 0, result.stdout + result.stderr
    assert (above / "lib/engine/bin/ragon-serve").is_file()


def test_a_second_install_leaves_the_first_ones_files_alone(tmp_path, release_server):
    """#4170: two at once; the first holds the lock, and its unpacked programs stay its own."""
    import fcntl

    prefix = tmp_path / "mac/lib"
    for name in (".step", ".step.first"):
        (prefix / name).mkdir(parents=True)
        (prefix / name / "ragon").write_text("the first one's", encoding="utf-8")
    with (prefix / "install.flock").open("w") as first:
        fcntl.flock(first, fcntl.LOCK_EX)
        result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 1, result.stdout
    assert "another installer" in result.stderr
    for name in (".step", ".step.first"):
        assert (prefix / name / "ragon").read_text(encoding="utf-8") == "the first one's"
    assert not (prefix / "bin").exists() and not (prefix / "engine").exists()
    assert "dscl" not in logged(tmp_path, "sudo.log")
    # The first one has ended, so what it left goes.
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not list(prefix.glob(".step*"))
    record = (prefix / "ragon-install-record").read_text(encoding="utf-8")
    assert f"data\t-\t{prefix / 'install.flock'}\n" in record


def test_every_run_unpacks_in_a_folder_of_its_own(tmp_path, release_server):
    folders = set()
    for _ in range(2):
        result = installed(tmp_path, release_server, "--no-model")
        assert result.returncode == 0, result.stdout + result.stderr
        folders |= set(re.findall(r"/mac/lib/(\.step[^/\s]*)/", logged(tmp_path, "sudo.log")))
    assert len(folders) == 2, folders


def test_roots_model_download_reads_no_list_of_the_users(tmp_path, release_server, monkeypatch):
    """#4203: the paths, addresses and sums are the ones the installer looked up, kept in no file."""
    text = INSTALL_SH.read_text(encoding="utf-8")
    assert "mac_model_fetch <" not in text and "model.list" not in text
    assert "printf '%s\\n' \"$MODEL_LIST\" | mac_model_fetch" in text
    result = installed_while_files_change(
        tmp_path, release_server, monkeypatch, "tmp/*/model.list", model=True
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / "mac/state-root/node/model/model.safetensors").read_bytes() == b"w" * 4096


def test_a_mac_node_install_finds_its_tools_in_the_systems_folders():
    """Sudo on a Mac keeps the caller's PATH, where a folder of the user's may come first."""
    text = INSTALL_SH.read_text(encoding="utf-8")
    pinned = text.index('PATH="${RAGON_MAC_PATH:-/usr/bin:/bin:/usr/sbin:/sbin}"')
    # Before the first line that runs a root command: the undo of Remote Login, then the node's own.
    undo = text.index('if [ "$UNDO_REMOTE_LOGIN" = 1 ]; then')
    assert text.index("&& MAC_NODE=1\n") < pinned < undo < text.index("if sudo -n true")


def test_a_mac_node_install_runs_no_tool_of_a_users_folder_but_gh(tmp_path, release_server):
    """`gh` is the user's own, for a repository of their own; what root runs is never on their PATH."""
    own = tmp_path / "userbin"
    own.mkdir()
    for tool in ("sudo", "tar", "awk", "install", "ssh-keygen", "shasum", "gzip", "gh"):
        (own / tool).write_text(f'#!/bin/sh\necho {tool} >> "$HOME/userbin.log"\nexit 1\n')
        (own / tool).chmod(0o755)
    result = installed(
        tmp_path, release_server, "--no-model", PATH=f"{own}:{tmp_path / 'fakebin'}:/usr/bin:/bin"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert set(logged(tmp_path, "userbin.log").split()) == {"gh"}


def run_with_dscl(tmp_path, release_server, answers):
    """A node install whose dscl answers `-read` of the role account record from `answers`."""
    env = prepare(tmp_path)
    cases = "".join(f'    {name}) echo "{name}: {value}";;\n' for name, value in answers.items())
    (tmp_path / "fakebin/dscl").write_text(
        '#!/bin/bash\necho "dscl $*" >> "$HOME/dscl.log"\n'
        f'if [ "$2" = -read ]; then case "$4" in\n{cases}    esac; fi\nexit 0\n',
        encoding="utf-8",
    )
    (tmp_path / "fakebin/dscl").chmod(0o755)
    return run_install(
        tmp_path,
        release_server(mac_release()),
        "--role",
        "node",
        "--no-app",
        "--no-model",
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=env,
    )


def test_an_existing_account_is_kept_on_a_second_run(tmp_path, release_server):
    result = run_with_dscl(tmp_path, release_server, {"UniqueID": "401", "IsHidden": "1"})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "-create" not in logged(tmp_path, "dscl.log")


def test_a_half_made_account_is_finished_with_its_own_id(tmp_path, release_server):
    result = run_with_dscl(tmp_path, release_server, {"UniqueID": "433"})
    assert result.returncode == 0, result.stdout + result.stderr
    log = logged(tmp_path, "dscl.log")
    assert f"-create {ROLE_RECORD} IsHidden 1" in log
    assert f"-create {ROLE_RECORD} UniqueID 433" in log


@pytest.mark.parametrize(
    ("kwargs", "message"),
    [
        ({"engine": False}, "carries no Mac engine"),
        ({"listed": False}, "has no checksum for"),
        ({"corrupt": True}, "does not match its checksum"),
        ({"tarball": engine_tarball({"../evil": b"x"})}, "member outside its own folder"),
        ({"tarball": engine_tarball({"bin/ragon-serve": ("link", "/etc/passwd")})}, "link member"),
    ],
)
def test_a_release_without_a_good_engine_installs_nothing(
    tmp_path, release_server, kwargs, message
):
    result = installed(tmp_path, release_server, "--no-model", release=mac_release(**kwargs))
    assert result.returncode == 1
    assert message in result.stderr and "Nothing was installed." in result.stderr
    assert not (tmp_path / "mac").exists()
    assert "tar -xzf" not in logged(tmp_path, "sudo.log")


def test_the_model_is_downloaded_checked_and_owned_by_the_role_account(tmp_path, release_server):
    env = serve_model(tmp_path)
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 0, result.stdout + result.stderr
    state = tmp_path / "mac/state-root/node"
    assert (state / "model/model.safetensors").read_bytes() == b"w" * 4096
    assert (state / "model/config.json").read_bytes() == b"{}"
    assert not (state / "model/.gitattributes").exists()
    assert (state / "drafter/model.safetensors").read_bytes() == b"drafter-weights"
    assert (state / "drafter/sparse-head/model.safetensors").read_bytes() == b"sparse-head-bytes"
    assert not list(state.rglob("*.part"))
    # The role account makes them itself: root changes nothing where that account can put a link.
    changes = [
        line
        for line in logged(tmp_path, "sudo.log").splitlines()
        if re.search(r"/node[/ ].*\b(model|drafter)\b", line) or "fake-hub" in line
        if re.search(r"\b(curl|mv|rm|mkdir|chown|chmod|install -d)\b", line)
    ]
    assert len(changes) >= 4 and all(line.startswith("[as _ragon] ") for line in changes), changes
    assert (state / "model").stat().st_mode & 0o777 == 0o750
    assert (state / "model/model.safetensors").stat().st_mode & 0o777 == 0o640
    assert "✅ model: RadixArk/Qwen3.8-27B-NVFP4" in result.stdout


@pytest.mark.parametrize(
    "place", ["model", "drafter/sparse-head", "model/model.safetensors.part", "model/config.json"]
)
def test_a_model_folder_that_leads_elsewhere_is_not_followed(tmp_path, release_server, place):
    """#4203: the role account can put a link where the model goes; what it leads to stays as it was."""
    env = serve_model(tmp_path)
    theirs = tmp_path / "theirs"
    theirs.mkdir()
    for name in ("model.safetensors", "model.safetensors.part", "config.json"):
        (theirs / name).write_text("theirs", encoding="utf-8")
    link = tmp_path / "mac/state-root/node" / place
    link.parent.mkdir(parents=True)
    link.symlink_to(theirs / link.name if "." in link.name else theirs)
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 1, result.stdout
    assert "❌ model:" in result.stdout
    assert sorted(path.name for path in theirs.iterdir()) == [
        "config.json",
        "model.safetensors",
        "model.safetensors.part",
    ]
    assert {path.read_text(encoding="utf-8") for path in theirs.iterdir()} == {"theirs"}
    assert link.is_symlink()


def test_a_model_path_outside_the_folder_is_refused(tmp_path, release_server):
    env = serve_model(tmp_path)
    env["RAGON_MAC_ASSETS"] = env["RAGON_MAC_ASSETS"].replace("drafter/model", "../../outside", 1)
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 1, result.stdout
    assert not list(tmp_path.rglob("outside.safetensors*"))


@pytest.mark.skipif(
    getattr(os, "getuid", int)() == 0, reason="the stand-in root is this test's user"
)
def test_a_download_that_an_older_release_left_to_root_goes_on(tmp_path, release_server):
    """Root's own unfinished files become the role account's in a folder that is closed to it."""
    env = serve_model(tmp_path)
    state = tmp_path / "mac/state-root/node"
    (state / "model").mkdir(parents=True)
    (state / "model/model.safetensors.part").write_bytes(b"w" * 1000)
    result = installed(tmp_path, release_server, FAKE_ROLE_UID="401", **env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert (state / "model/model.safetensors").read_bytes() == b"w" * 4096
    given = [
        line for line in logged(tmp_path, "sudo.log").splitlines() if "chown -R _ragon" in line
    ]
    assert len(given) == 1 and "/node/" not in given[0], given
    assert "/state-root/.step." in given[0]
    assert not list((tmp_path / "mac/state-root").glob(".step*"))


def test_a_failed_adoption_keeps_the_model(tmp_path, release_server, monkeypatch):
    chown = MAC_TOOLS["chown"]
    monkeypatch.setitem(
        MAC_TOOLS,
        "chown",
        'case "$*" in *"/state-root/.step."*"/model") exit 1;; esac\n' + chown,
    )
    model = tmp_path / "mac/state-root/node/model"
    model.mkdir(parents=True)
    weights = model / "model.safetensors"
    weights.write_bytes(b"local weights")
    first = installed(tmp_path, release_server, "--no-model", FAKE_ROLE_UID="401")
    assert first.returncode == 1, first.stdout
    assert "chown -R _ragon" in logged(tmp_path, "sudo.log")
    monkeypatch.setitem(MAC_TOOLS, "chown", chown)
    retry = installed(tmp_path, release_server, "--no-model", FAKE_ROLE_UID="401")
    assert retry.returncode == 0, retry.stdout
    assert weights.read_bytes() == b"local weights"


def test_reinstall_clears_interrupted_update_journal(tmp_path, release_server):
    initial = installed(tmp_path, release_server, "--no-model")
    assert initial.returncode == 0, initial.stdout + initial.stderr
    prefix = tmp_path / "mac/lib"
    stale = (
        prefix / ".engine-update-pending",
        prefix / "bin/ragon.previous",
        prefix / "bin/ragon-telemetry-export.previous",
    )
    stale[0].write_text('{"previous":"0.9.9","target":"0.9.10","moved":{}}', encoding="utf-8")
    for backup in stale[1:]:
        backup.write_bytes(b"old executable")
    retry = installed(tmp_path, release_server, "--no-model")
    assert retry.returncode == 0, retry.stdout + retry.stderr
    assert (prefix / "bin/ragon").is_file() and (prefix / "engine").is_symlink()
    assert [path for path in stale if path.exists()] == []


@pytest.mark.parametrize(
    ("tool", "target", "said"),
    [
        ("tar", '/mac/lib/.step."*"/ragon-engine-macos', "❌ engine:"),
        ("install", "/mac/lib/bin/ragon-telemetry-export", "❌ ragon for the node daemon"),
    ],
)
def test_a_reinstall_that_replaced_ragon_and_then_failed_clears_the_update_journal(
    tmp_path, release_server, monkeypatch, tool, target, said
):
    """#6612: the journal belongs to the replaced ragon; a later update must not apply it."""
    release = mac_release(also=("ragon-telemetry-export",))
    initial = installed(tmp_path, release_server, "--no-model", release=release)
    assert initial.returncode == 0, initial.stdout + initial.stderr
    prefix = tmp_path / "mac/lib"
    stale = (
        prefix / ".engine-update-pending",
        prefix / "bin/ragon.previous",
        prefix / "bin/ragon-telemetry-export.previous",
    )
    stale[0].write_text('{"previous":"0.9.9","target":"0.9.10","moved":{}}', encoding="utf-8")
    for backup in stale[1:]:
        backup.write_bytes(b"old executable")
    real = MAC_TOOLS[tool]
    monkeypatch.setitem(MAC_TOOLS, tool, f'case "$*" in *"{target}"*) exit 1;; esac\n' + real)
    retry = installed(tmp_path, release_server, "--no-model", release=release)
    assert retry.returncode == 1 and said in retry.stdout, retry.stdout
    assert [path for path in stale if path.exists()] == []


def test_a_failed_engine_retry_restores_the_only_copy(tmp_path, release_server, monkeypatch):
    prefix = tmp_path / "mac/lib"
    backup = prefix / ".step.previous/engine.old"
    backup.mkdir(parents=True)
    (backup / "old").write_bytes(b"previous engine")
    (prefix / "engine").symlink_to("engine-0.9.10")
    tar = MAC_TOOLS["tar"]
    monkeypatch.setitem(
        MAC_TOOLS,
        "tar",
        'case "$*" in *"/mac/lib/.step."*"/ragon-engine-macos"*) exit 1;; esac\n' + tar,
    )
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 1 and "❌ engine:" in result.stdout, result.stdout
    assert (prefix / "engine/old").read_bytes() == b"previous engine"


def test_a_stopped_download_resumes_and_a_finished_file_is_not_fetched_again(
    tmp_path, release_server
):
    env = serve_model(tmp_path)
    state = tmp_path / "mac/state-root/node"
    (state / "model").mkdir(parents=True)
    (state / "model/model.safetensors.part").write_bytes(b"w" * 1000)
    (state / "model/config.json").write_bytes(b"{}")
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert (state / "model/model.safetensors").read_bytes() == b"w" * 4096
    fetched = logged(tmp_path, "curl.log")
    assert "config.json" not in fetched and "model.safetensors" in fetched


def test_an_oversized_part_file_is_dropped_and_the_file_fetched_whole(tmp_path, release_server):
    env = serve_model(tmp_path)
    state = tmp_path / "mac/state-root/node"
    (state / "model").mkdir(parents=True)
    (state / "model/model.safetensors.part").write_bytes(b"z" * 9000)
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert (state / "model/model.safetensors").read_bytes() == b"w" * 4096


def test_a_download_that_does_not_match_its_checksum_is_removed_and_reported(
    tmp_path, release_server
):
    env = serve_model(tmp_path)
    # The Hub says one thing, the server holds another.
    (tmp_path / "serve/model.safetensors").write_bytes(b"v" * 4096)
    result = installed(tmp_path, release_server, **env)
    assert result.returncode == 1
    state = tmp_path / "mac/state-root/node"
    assert not (state / "model/model.safetensors").exists()
    assert not (state / "model/model.safetensors.part").exists()
    assert "❌ model:" in result.stdout


def test_too_little_free_disk_stops_before_any_change(tmp_path, release_server):
    env = serve_model(tmp_path)
    result = installed(tmp_path, release_server, FAKE_FREE_GB="3", **env)
    assert result.returncode == 1
    assert "more disk" in result.stderr and "Nothing was installed." in result.stderr
    assert not (tmp_path / "mac").exists()
    assert "dscl" not in logged(tmp_path, "sudo.log")


def test_the_constants_equal_the_recipes_the_fit_table_and_the_registry():
    text = INSTALL_SH.read_text(encoding="utf-8")

    def value(name):
        return re.search(rf'^{name}="?([^"\s#]+)"?', text, re.MULTILINE).group(1)

    recipes = json.loads(
        (REPO_ROOT / "ragon-rs/vectors/metal-recipes.json").read_text(encoding="utf-8")
    )
    assert int(value("MAC_SMALL_BELOW_GB")) == recipes["small_memory_below_gb"]
    assert (
        re.search(r'^MAC_SMALL_WARNING="(.*)"$', text, re.MULTILINE).group(1)
        == recipes["small_memory_warning"]
    )
    fit = (REPO_ROOT / "scripts/fit/fit.sh").read_text(encoding="utf-8")
    min_os = re.search(r'"id": "apple-m5".*?"min_os": "(\d+\.\d+)"', fit).group(1)
    assert value("MAC_MIN_MACOS") == min_os
    older = re.search(
        r'"id": "apple-silicon".*?"min_os": "(\d+\.\d+)".*?"min_memory_gb": (\d+)', fit
    )
    assert older.group(1) == min_os
    assert int(older.group(2)) == int(value("MAC_SLOWER_MIN_GB"))
    table = json.loads((REPO_ROOT / "release/fit-table.json").read_text())
    family = next(f for f in table["families"] if f["id"] == "apple-silicon")
    assert family["min_os"] == value("MAC_MIN_MACOS")
    assert family["min_memory_gb"] == int(value("MAC_SLOWER_MIN_GB"))
    # the size that is admitted with the little-room warning, and its words, are the fit check's
    for apple in (f for f in table["families"] if f["match"].get("os") == "macos" and f["engine"]):
        assert apple["warn_memory_gb"] == int(value("MAC_TIGHT_GB")), apple["id"]
    assert installer_constant("MAC_TIGHT_WARNING") == re.search(
        r'^MAC_TIGHT_WARNING="(.*)"$', fit, re.MULTILINE
    ).group(1)

    from dreamference.hardware import model_matrix_registry as registry

    spec = registry.ModelMatrixRegistry.MATRIX[registry.DEFAULT_MODEL_ALIAS]
    assert value("MAC_MODEL_REPO") == spec.hf_repo_id
    assert value("MAC_MODEL_REVISION") == spec.launch_overrides["revision"]
    hosted = registry.RELEASE_HOSTED_MODELS
    drafter = hosted[registry.QWEN38_DRAFTER_REPO]["files"]
    head = hosted[registry.QWEN38_SPARSE_HEAD_ASSET["repo"]]["files"]
    expected = [f"drafter/{name} {item['url']} {item['sha256']}" for name, item in drafter.items()]
    expected += [f"drafter/sparse-head/{n} {i['url']} {i['sha256']}" for n, i in head.items()]
    block = re.search(r'^MAC_ASSETS="\$\{RAGON_MAC_ASSETS:-(.*?)\}"$', text, re.M | re.S).group(1)
    assert block.split("\n") == expected


def test_the_model_goes_where_the_daemon_looks():
    """The installer's model folder is the state directory `ragon server install` gives the daemon.

    The daemon runs with `--state-dir` = `STATE_DIR` (ragon-rs/supervisor/src/macos_launchd.rs) and
    looks for `model` and `drafter` there (ragon-rs/src/mac_engine.rs), so a model downloaded
    anywhere else leaves `server install` refusing "no weights" after a good download.
    """
    launchd = (REPO_ROOT / "ragon-rs/supervisor/src/macos_launchd.rs").read_text(encoding="utf-8")
    state_dir = re.search(r'pub const STATE_DIR: &str = "([^"]+)";', launchd).group(1)
    installer = INSTALL_SH.read_text(encoding="utf-8")
    root = re.search(r'^MAC_STATE="\$\{RAGON_MAC_STATE:-([^}]+)\}"$', installer, re.M).group(1)
    assert f"{root}/node" == state_dir
    assert '"$MAC_STATE/node"' in installer and "$MAC_STATE/state" not in installer
    engine = (REPO_ROOT / "ragon-rs/src/mac_engine.rs").read_text(encoding="utf-8")
    assert 'pub const MODEL_DIR: &str = "model";' in engine
    assert 'pub const DRAFTER_DIR: &str = "drafter";' in engine


UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")


def test_the_node_id_is_written_once_where_the_daemon_reads_it(tmp_path, release_server):
    """The daemon's HOME is the node home; its supervisor advertises with the id found there."""
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    node_id = tmp_path / "mac/state-root/.config/dreamference/node-id"
    first = node_id.read_text(encoding="utf-8").strip()
    assert UUID.match(first), first
    assert f"advertised on the local network as node {first}" in result.stdout
    written = [
        line
        for line in logged(tmp_path, "sudo.log").splitlines()
        if "dreamference/node-id" in line and first in line
    ]
    assert written and all(line.startswith("[as _ragon] ") for line in written), written
    again = installed(tmp_path, release_server, "--no-model")
    assert again.returncode == 0, again.stdout + again.stderr
    assert node_id.read_text(encoding="utf-8").strip() == first
    # Where the daemon looks: NODE_HOME is its HOME, and the supervisor reads .config/dreamference/node-id.
    launchd = (REPO_ROOT / "ragon-rs/supervisor/src/macos_launchd.rs").read_text(encoding="utf-8")
    home = re.search(r'pub const NODE_HOME: &str = "([^"]+)";', launchd).group(1)
    root = re.search(
        r'^MAC_STATE="\$\{RAGON_MAC_STATE:-([^}]+)\}"$',
        INSTALL_SH.read_text(encoding="utf-8"),
        re.M,
    ).group(1)
    assert home == root
    supervisor = (REPO_ROOT / "ragon-rs/src/supervisor_macos.rs").read_text(encoding="utf-8")
    assert 'self.home.join(".config/dreamference/node-id")' in supervisor


REFUSING_LAUNCHER = b"""#!/bin/sh
if [ "$1 $2" = "server install" ]; then
    echo "ragon server: the service was not installed" >&2
    exit 1
fi
"""


@pytest.mark.parametrize("model", [False, True], ids=["no-model", "a-model-from-before"])
def test_a_node_without_its_service_is_not_called_advertised(tmp_path, release_server, model):
    """Tracker #5258: the service announces the node, so without it nothing is advertised."""
    if model:
        (tmp_path / "mac/state-root/node/model").mkdir(parents=True)
    result = installed(
        tmp_path, release_server, "--no-model", release=mac_release(launcher=REFUSING_LAUNCHER)
    )
    out = result.stdout + result.stderr
    assert result.returncode != 0, out
    assert "❌ node daemon: " in result.stdout, out
    assert "advertised on the local network" not in out
    # The id stays for the run that installs the service.
    assert (tmp_path / "mac/state-root/.config/dreamference/node-id").is_file()
    missing = "there is no model yet" in result.stdout and "without --no-model" in result.stdout
    assert missing is not model, out
    assert ("may not have it" in result.stdout) is model, out


def test_the_node_id_follows_no_link_of_the_role_accounts(tmp_path, release_server):
    theirs = tmp_path / "theirs"
    theirs.mkdir()
    config = tmp_path / "mac/state-root/.config"
    config.mkdir(parents=True)
    (config / "dreamference").symlink_to(theirs)
    result = installed(tmp_path, release_server, "--no-model")
    assert result.returncode == 1, result.stdout
    assert "could not write the node id" in result.stdout
    assert not list(theirs.iterdir())


def test_a_manual_run_opens_the_pairing_socket_only_once_it_is_allowed():
    """A refused `sudo ragon server run` leaves the running daemon's socket alone (tracker #2002)."""
    supervisor = (REPO_ROOT / "ragon-rs/src/supervisor_macos.rs").read_text(encoding="utf-8")
    makes_the_hooks = "mac::MacNode::new(&opts)"
    assert supervisor.count(makes_the_hooks) == 1
    allowed = r"serve_if_allowed\(&opts, \|\| \{\s*ragon_supervisor::cli::run_with\(&args, &mut "
    assert re.search(allowed + re.escape(makes_the_hooks), supervisor)


def test_no_advertise_writes_no_node_id(tmp_path, release_server):
    result = installed(tmp_path, release_server, "--no-model", "--no-advertise")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not (tmp_path / "mac/state-root/.config/dreamference/node-id").exists()
    assert "--no-advertise (no node id" in result.stdout


def test_an_enabled_firewall_is_named_and_left_alone(tmp_path, release_server):
    tool = tmp_path / "socketfilterfw"
    tool.write_text(
        '#!/bin/bash\necho "$*" >> "$HOME/firewall.log"\necho "Firewall is enabled. (State = 1)"\n',
        encoding="utf-8",
    )
    tool.chmod(0o755)
    result = installed(tmp_path, release_server, "--no-model", RAGON_MAC_FIREWALL=str(tool))
    assert result.returncode == 0, result.stdout + result.stderr
    assert "macOS's firewall is on; allow incoming connections for ragon-serve" in result.stdout
    assert (tmp_path / "firewall.log").read_text().split() == ["--getglobalstate"]


def test_mac_node_installer_propagates_packed_sidecar_install_failure(
    tmp_path, release_server, remote_login
):
    # The next release's signed engine includes the packed sidecars. Record the
    # invocation and fail as a failed launchctl bootstrap would.
    tarball = engine_tarball(
        {
            "bin/ragon-serve": b"#!/bin/sh\n",
            "sidecars/python/bin/python3": b'#!/bin/sh\necho "$*" > "$HOME/sidecars.args"\nexit 1\n',
        }
    )
    state, calls = remote_login
    write_pairing_switch(tmp_path, "true")
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=mac_release(tarball=tarball),
        terminal_input="y\n",
    )
    assert result.returncode != 0
    assert "Enable Remote Login (SSH)?" not in result.stdout
    assert state.read_text() == "off\n"
    assert not calls.exists()
    args = (tmp_path / "sidecars.args").read_text().split()
    assert args[:5] == ["-I", "-B", "-m", "dreamference.chat.mac_sidecars", "install"]
    assert args[5:] == ["--bundle", str(tmp_path / "mac/lib/engine/sidecars")]


def test_a_mac_node_payload_without_sidecars_fails_loudly(tmp_path, release_server):
    # An engine payload with no sidecars/ used to skip all three sidecars and still exit 0
    # (fake-tests audit row 11): the install must now say so and exit non-zero.
    release = mac_release(tarball=engine_tarball({"bin/ragon-serve": b"#!/bin/sh\n"}))
    result = installed(tmp_path, release_server, "--no-model", release=release)
    assert result.returncode != 0, result.stdout + result.stderr
    assert "sidecar" in result.stdout and "❌" in result.stdout
    assert "no sidecars/" in result.stdout


def _release_packed_engine(tmp_path):
    """The engine tarball the release packer writes (not a hand-made one).

    A stage with the serve, and the sidecar runtime a Python venv has, symlinked `python3` included.
    """
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "mac_engine_tarball_real",
        Path(base.__file__).resolve().parent.parent / "scripts" / "mac_engine_tarball.py",
    )
    packer = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(packer)
    stage = tmp_path / "stage"
    (stage / "bin").mkdir(parents=True)
    (stage / "lib").mkdir()
    (stage / "bin/ragon-serve").write_bytes(b"#!/bin/sh\n")
    runtime = tmp_path / "runtime"
    (runtime / "python/bin").mkdir(parents=True)
    real = runtime / "python/bin/python3.12"
    real.write_text('#!/bin/sh\necho "$*" > "$HOME/sidecars.args"\nexit 0\n')
    real.chmod(0o755)
    (runtime / "python/bin/python3").symlink_to("python3.12")
    (runtime / "platform.json").write_text("{}")
    packer.stage_sidecars(runtime, stage)
    tarball = tmp_path / "engine.tar.gz"
    packer.check_members(packer.pack(stage, tarball))
    return tarball.read_bytes()


def test_the_release_packed_engine_with_sidecars_installs_them(tmp_path, release_server):
    """Row 11 of the fake-tests audit: the real packer's engine is accepted by install.sh.

    The engine has sidecars and a symlinked python3 in it, and the packed runtime is the one that installs them.
    """
    (tmp_path / "home").mkdir()
    result = installed(
        tmp_path / "home",
        release_server,
        "--no-model",
        release=mac_release(tarball=_release_packed_engine(tmp_path)),
    )
    assert result.returncode == 0, result.stdout + result.stderr
    args = ((tmp_path / "home") / "sidecars.args").read_text().split()
    assert args[:5] == ["-I", "-B", "-m", "dreamference.chat.mac_sidecars", "install"]


@pytest.fixture
def remote_login(tmp_path, monkeypatch):
    """Record the service adapter's writes without invoking the host's systemsetup."""
    state = tmp_path / "remote-login-state"
    state.write_text("off\n")
    calls = tmp_path / "remote-login-calls"
    systemsetup = tmp_path / "record-systemsetup"
    systemsetup.write_text(
        """#!/bin/bash
echo "$*" >> "$HOME/remote-login-calls"
case "$*" in
    '-setremotelogin on') next=on ;;
    '-f -setremotelogin off') next=off ;;
    *) exit 2 ;;
esac
if [ "${FAKE_SSH_DENIED:-0}" = 1 ]; then
    echo "setremotelogin: Turning Remote Login on or off requires Full Disk Access privileges." >&2
    exit 1
fi
[ "${FAKE_SSH_NO_CHANGE:-0}" = 1 ] || echo "$next" > "$HOME/remote-login-state"
# The change took effect and the installer stopped there, as at a power loss.
[ "${FAKE_SSH_CUT:-0}" = 1 ] && kill -9 "$PPID"
exit 0
"""
    )
    systemsetup.chmod(0o755)
    installer = tmp_path / "install.sh"
    script = base.KEYS["installer"].read_text()
    installer.write_text(script.replace("/usr/sbin/systemsetup", str(systemsetup)))
    monkeypatch.setitem(base.KEYS, "installer", installer)
    monkeypatch.setitem(base.FAKE_TOOLS, "python3", f'exec {shlex.quote(sys.executable)} "$@"')
    monkeypatch.setitem(
        MAC_TOOLS,
        "launchctl",
        """
if [ "$*" = "print-disabled system" ]; then
    case "$(cat "$HOME/remote-login-state")" in
        on) echo '"com.openssh.sshd" => enabled' ;;
        off) echo '"com.openssh.sshd" => disabled' ;;
    esac
fi
""",
    )
    return state, calls


def write_pairing_switch(home, value):
    """Set the pairing switch in the fixture user's configuration."""
    config = home / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(f"[features]\nnode_pairing_v2 = {value}\n")


def undo_remote_login(home, release_server, answer, **extra):
    """Run standalone undo against the same disposable Mac."""
    return run_install(
        home,
        release_server(mac_release()),
        "--role",
        "node",
        "--undo-remote-login",
        terminal_input=answer,
        capture_terminal=True,
        uname_s="Darwin",
        uname_m="arm64",
        env_extra={**prepare(home), **extra},
    )


def test_mac_remote_login_consent_and_undo(tmp_path, release_server, remote_login):
    state, calls = remote_login
    write_pairing_switch(tmp_path, "true")
    result = installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    access = result.stdout.index("macOS Remote Login (SSH) lets accounts allowed")
    network = result.stdout.index("sign in over the network", access)
    question = result.stdout.index("Enable Remote Login (SSH)? [y/N]")
    assert access < network < question
    assert "--undo-remote-login" in result.stdout
    assert state.read_text() == "on\n"
    assert calls.read_text().splitlines() == ["-setremotelogin on"]

    result = installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Enable Remote Login (SSH)?" not in result.stdout
    assert calls.read_text().splitlines() == ["-setremotelogin on"]

    write_pairing_switch(tmp_path, "false")
    result = undo_remote_login(tmp_path, release_server, "n\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert state.read_text() == "on\n"
    assert calls.read_text().splitlines() == ["-setremotelogin on"]

    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Remote Login (SSH) restored to off." in result.stdout
    assert state.read_text() == "off\n"
    assert calls.read_text().splitlines() == [
        "-setremotelogin on",
        "-f -setremotelogin off",
    ]

    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "no Remote Login (SSH) change to undo" in result.stdout
    assert len(calls.read_text().splitlines()) == 2

    write_pairing_switch(tmp_path, "true")
    result = installed(tmp_path, release_server, "--no-model", terminal_input="\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Enable Remote Login (SSH)? [y/N]" in result.stdout
    assert state.read_text() == "off\n"
    assert len(calls.read_text().splitlines()) == 2


@pytest.mark.parametrize(
    "scenario",
    [
        pytest.param((None, "off", "n\n", (), True), id="default-on"),
        pytest.param(("false", "off", "y\n", (), False), id="explicit-off"),
        pytest.param(('"true"', "off", "y\n", (), False), id="wrong-type"),
        pytest.param(("true", "off", "n\n", (), True), id="decline"),
        pytest.param(("true", "off", None, (), False), id="unattended"),
        pytest.param(("true", "off", "y\n", ("--dry-run",), False), id="dry-run"),
        pytest.param(("true", "unknown", "y\n", (), False), id="unknown"),
        pytest.param(("true", "on", "y\n", (), False), id="already-on"),
    ],
)
def test_mac_remote_login_preserves_state(tmp_path, release_server, remote_login, scenario):
    switch, prior, answer, args, asked = scenario
    state, calls = remote_login
    if switch is not None:
        write_pairing_switch(tmp_path, switch)
    set_up_before(tmp_path)
    state.write_text(f"{prior}\n")
    result = installed(tmp_path, release_server, "--no-model", *args, terminal_input=answer)
    assert result.returncode == 0, result.stdout + result.stderr
    assert ("Enable Remote Login (SSH)?" in result.stdout) == asked
    assert state.read_text() == f"{prior}\n"
    assert not calls.exists()

    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "no Remote Login (SSH) change to undo" in result.stdout
    assert not calls.exists()


@pytest.mark.parametrize("target", ["on", "off"])
def test_a_remote_login_change_cut_short_can_still_be_undone(
    tmp_path, release_server, remote_login, target
):
    """#376: the installer dies right after macOS made the change; nothing it held blocks undo."""
    state, _ = remote_login
    write_pairing_switch(tmp_path, "true")
    cut = {"FAKE_SSH_CUT": "1"} if target == "on" else {}
    installed(tmp_path, release_server, "--no-model", terminal_input="y\n", **cut)
    assert state.read_text() == "on\n"
    receipt = tmp_path / "mac/lib/remote-login-enabled"
    assert receipt.is_dir()
    if target == "off":
        assert undo_remote_login(tmp_path, release_server, "y\n", FAKE_SSH_CUT="1").returncode != 0
        assert receipt.is_dir()
    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Remote Login (SSH) restored to off." in result.stdout
    assert state.read_text() == "off\n"
    assert not receipt.exists()


def test_a_lock_folder_left_by_an_earlier_installer_does_not_block_undo(
    tmp_path, release_server, remote_login
):
    state, _ = remote_login
    write_pairing_switch(tmp_path, "true")
    installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    old = tmp_path / "mac/lib/remote-login.lock"
    old.mkdir()
    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert state.read_text() == "off\n"
    assert not old.exists()


def test_undo_waits_for_no_one_and_keeps_its_receipt_until_off_is_confirmed(
    tmp_path, release_server, remote_login
):
    state, calls = remote_login
    write_pairing_switch(tmp_path, "true")
    installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    receipt = tmp_path / "mac/lib/remote-login-enabled"
    with (tmp_path / "mac/lib/remote-login.flock").open() as other:
        import fcntl

        fcntl.flock(other, fcntl.LOCK_EX)
        result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode != 0
    assert calls.read_text().splitlines() == ["-setremotelogin on"]
    assert receipt.is_dir()

    refused = undo_remote_login(tmp_path, release_server, "y\n", FAKE_SSH_NO_CHANGE="1")
    assert refused.returncode != 0
    assert state.read_text() == "on\n"
    assert receipt.is_dir()

    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert state.read_text() == "off\n"
    assert not receipt.exists()


@pytest.mark.parametrize(
    ("config", "offered"),
    [
        pytest.param("[features]\nnode_pairing_v2 = true\n", True, id="on"),
        pytest.param(
            'name = "[features]"\n[features] # preview\nnode_pairing_v2 = true # on\n[other]\n',
            True,
            id="comments",
        ),
        pytest.param("[features]\nnode_pairing_v2 = false\n", False, id="off"),
        pytest.param('[features]\nnode_pairing_v2 = "true"\n', False, id="string"),
        pytest.param("# [features]\n# node_pairing_v2 = true\n", True, id="commented-out"),
        pytest.param('x = """\n[features]\nnode_pairing_v2 = false\n"""\n', True, id="in-a-string"),
        pytest.param("[other]\nnode_pairing_v2 = false\n", True, id="other-table"),
        pytest.param(
            'note = """ends with a quote""""\n[features]\nnode_pairing_v2 = true\n[other]\nlabel = "other"\n',
            True,
            id="four-closing-quotes",
        ),
        # As Ragon reads it: every spelling counts, and a file that is broken anywhere is off.
        pytest.param("features.node_pairing_v2 = true\n", True, id="dotted-key"),
        pytest.param("features = { node_pairing_v2 = true }\n", True, id="inline-table"),
        pytest.param("features = { other = true }\n", True, id="another-switch-inline"),
        pytest.param("n = 0b2\n", False, id="binary-number-with-a-wrong-digit"),
        pytest.param("n = { a = 1, a = 2 }\n", False, id="name-twice-in-an-inline-table"),
        pytest.param('["features"]\n"node_pairing_v2" = false\n', False, id="quoted-opt-out"),
        pytest.param("features.node_pairing_v2 = false\n", False, id="dotted-opt-out"),
        pytest.param("features = { node_pairing_v2 = false }\n", False, id="inline-opt-out"),
        pytest.param("[features]\nnode_pairing_v2 = true\n[broken\n", False, id="broken-elsewhere"),
    ],
)
def test_the_offer_follows_the_switch_as_ragon_reads_it(
    tmp_path, release_server, remote_login, config, offered
):
    state, _ = remote_login
    path = tmp_path / ".config" / "dreamference" / "config.toml"
    path.parent.mkdir(parents=True)
    path.write_text(config)
    set_up_before(tmp_path)
    result = installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert ("Enable Remote Login (SSH)?" in result.stdout) == offered
    assert state.read_text() == ("on\n" if offered else "off\n")


@pytest.mark.parametrize("variable", ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY", "SUDO_USER"])
def test_undo_is_refused_where_it_could_cut_the_session_it_runs_in(
    tmp_path, release_server, remote_login, variable
):
    state, calls = remote_login
    write_pairing_switch(tmp_path, "true")
    result = installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    assert result.returncode == 0, result.stdout + result.stderr

    result = undo_remote_login(tmp_path, release_server, "y\n", **{variable: "someone"})
    assert result.returncode != 0, result.stdout + result.stderr
    assert "Restore Remote Login (SSH) to off?" not in result.stdout
    assert state.read_text() == "on\n"
    assert calls.read_text().splitlines() == ["-setremotelogin on"]

    # The receipt is kept: the same undo works at the Mac.
    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert state.read_text() == "off\n"


def test_undo_without_administrator_permission_changes_nothing(
    tmp_path, release_server, remote_login, monkeypatch
):
    state, calls = remote_login
    denied = 'if [ "$*" = -v ] && [ "${FAKE_SUDO_DENIED:-0}" = 1 ]; then exit 1; fi\n'
    monkeypatch.setitem(base.FAKE_TOOLS, "sudo", denied + MAC_SUDO)
    write_pairing_switch(tmp_path, "true")
    result = installed(tmp_path, release_server, "--no-model", terminal_input="y\n")
    assert result.returncode == 0, result.stdout + result.stderr

    result = undo_remote_login(tmp_path, release_server, "y\n", FAKE_SUDO_DENIED="1")
    assert result.returncode != 0, result.stdout + result.stderr
    assert "Undo needs administrator permission" in result.stdout + result.stderr
    assert state.read_text() == "on\n"
    assert calls.read_text().splitlines() == ["-setremotelogin on"]

    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert state.read_text() == "off\n"


@pytest.mark.parametrize("refusal", ["FAKE_SSH_DENIED", "FAKE_SSH_NO_CHANGE"])
def test_a_refused_remote_login_change_leaves_the_finished_install_a_success(
    tmp_path, release_server, remote_login, refusal
):
    state, calls = remote_login
    write_pairing_switch(tmp_path, "true")
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        terminal_input="y\n",
        **{refusal: "1"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    (line,) = [x for x in result.stdout.splitlines() if "could not be confirmed" in x]
    assert line.startswith("  👉 Remote Login (SSH)"), line
    assert "System Settings > General > Sharing > Remote Login" in line
    assert "❌" not in result.stdout and "🎉 Done." in result.stdout
    assert state.read_text() == "off\n"
    assert calls.read_text().splitlines() == ["-setremotelogin on"]
    result = undo_remote_login(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "no Remote Login (SSH) change to undo" in result.stdout


# The supervisor's own test holds the built program's help response to this file.
SERVER_HELP = json.loads(
    (REPO_ROOT / "ragon-rs/supervisor/tests/server-help.json").read_text(encoding="utf-8")
)
# Older releases wrote usage to stderr and exited 2, before they offered server setup.
OLD_USAGE = 'unknown server command "--help"\n' + "\n".join(
    line for line in SERVER_HELP["stdout"].splitlines() if "server setup" not in line
)


def setup_launcher(
    usage: str = SERVER_HELP["stdout"], *, status: int = SERVER_HELP["exit"], stream: int = 1
) -> bytes:
    """Stand in for the placed launcher and record the setup call and terminal state."""
    answer = f"printf %s {shlex.quote(usage)} >&{stream}; exit {status}"
    return SETUP_LAUNCHER.replace("ANSWER_HELP", answer).encode()


SETUP_LAUNCHER = """#!/bin/bash
if [ "$1 $2" = "server --help" ]; then ANSWER_HELP; fi
[ "$1 $2" = "server setup" ] || exit 0
[ -t 0 ] && [ -t 1 ] && at=terminal || at=nobody
echo "$* ($at)" >> "$HOME/setup-calls"
echo "What this node needs of its computer:"
[ "$at" = nobody ] || {
  printf 'Type yes to change this now: '; read -r answer; echo "answered $answer" >> "$HOME/setup-calls"
}
exit "${FAKE_SETUP_EXIT:-0}"
"""


def setup_calls(home):
    calls = home / "setup-calls"
    return calls.read_text().splitlines() if calls.exists() else []


@pytest.mark.parametrize(
    ("flags", "answer", "called"),
    [
        pytest.param([], None, ["server setup --plan (nobody)"], id="nobody-there"),
        pytest.param([], "yes\n", ["server setup (terminal)", "answered yes"], id="asked"),
        pytest.param(["--host-setup"], None, ["server setup --yes (nobody)"], id="flag"),
        pytest.param(["--no-host-setup"], "yes\n", [], id="left-out"),
    ],
)
def test_the_mac_install_changes_settings_only_with_a_yes(
    tmp_path, release_server, flags, answer, called
):
    set_up_before(tmp_path)
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        *flags,
        release=mac_release(launcher=setup_launcher()),
        terminal_input=answer,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert setup_calls(tmp_path) == called
    assert ("What this node needs of its computer:" in result.stdout) == bool(called)
    # Root does what changes the Mac; the look alone needs no rights.
    as_root = "server setup" in logged(tmp_path, "sudo.log")
    assert as_root == (bool(called) and "--plan" not in called[0])


@pytest.mark.parametrize(
    ("flags", "answer"),
    [
        pytest.param([], None, id="nobody-there"),
        pytest.param([], "yes\n", id="terminal"),
        pytest.param(["--host-setup"], None, id="flag"),
    ],
)
def test_a_mac_release_without_the_set_up_is_passed_over_quietly(
    tmp_path, release_server, flags, answer
):
    assert OLD_USAGE.count("\n") > 3
    set_up_before(tmp_path)
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        *flags,
        release=mac_release(launcher=setup_launcher(OLD_USAGE, status=2, stream=2)),
        terminal_input=answer,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert setup_calls(tmp_path) == []
    assert "server command" not in result.stdout + result.stderr
    assert "this Mac's settings" not in result.stdout


@pytest.mark.parametrize(
    ("code", "line", "exit_code"),
    [
        ("0", "✅ this Mac's settings are as the node needs them", 0),
        ("3", "👉 this Mac's settings: nothing was changed.", 0),
        ("4", "👉 this Mac's settings: something is missing that Ragon cannot set", 0),
        ("1", "❌ this Mac's settings were not all set", 1),
    ],
)
def test_the_summary_says_how_the_mac_set_up_ended(tmp_path, release_server, code, line, exit_code):
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        "--host-setup",
        release=mac_release(launcher=setup_launcher()),
        FAKE_SETUP_EXIT=code,
    )
    assert result.returncode == exit_code, result.stdout + result.stderr
    assert line in result.stdout


# Stands in for the launcher: what the installer asked it, and what it was answered on the terminal.
PAIRING_LAUNCHER = b"""#!/bin/bash
echo "$*" >> "$FAKE_LAUNCHER_LOG"
if [ "$1 $2" = "node request" ]; then
    printf 'Request pairing with an existing primary? [y/N] '
    read -r answer
    [ -t 0 ] && [ -t 1 ] && echo "answered $answer" >> "$FAKE_LAUNCHER_LOG"
    echo "Comparison code: ABCD-EFGH-JKMN-PQRS"
    exit "${FAKE_REQUEST_EXIT:-0}"
fi
"""


def set_up_before(home):
    """An earlier install's engine: this Mac is not asked what it is."""
    engine = home / "mac/lib/engine-0.9.9"
    engine.mkdir(parents=True)
    (home / "mac/lib/engine").symlink_to(engine.name)


def pairing_calls(home):
    calls = (home / "launcher-calls").read_text().splitlines()
    return [call for call in calls if call.startswith(("node request", "answered"))]


@pytest.mark.parametrize(
    ("settings", "code"),
    [
        (None, "0"),
        ("model = 'x'\n", "0"),
        ("[features]\nnode_pairing_v2 = true\n", "0"),
        (None, "1"),
        (None, "130"),
    ],
)
def test_mac_node_install_offers_the_pairing_request_on_the_terminal(
    tmp_path, release_server, remote_login, settings, code
):
    state, _ = remote_login
    state.write_text("on\n")
    if settings is not None:
        config = tmp_path / ".config" / "dreamference" / "config.toml"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text(settings)
    set_up_before(tmp_path)
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=mac_release(launcher=PAIRING_LAUNCHER),
        terminal_input="yes\n",
        FAKE_REQUEST_EXIT=code,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert pairing_calls(tmp_path) == ["node request --installer", "answered yes"]
    assert "Comparison code: ABCD-EFGH-JKMN-PQRS" in result.stdout
    assert "🎉 Done." in result.stdout and "❌" not in result.stdout
    logs = [path for path in tmp_path.rglob("*.log") if path.is_file()]
    assert logs and not any("Comparison code" in path.read_text(errors="replace") for path in logs)


@pytest.mark.parametrize(
    ("switch", "remote", "answer"),
    [
        pytest.param("false", "on", "yes\n", id="explicit-off"),
        pytest.param("true", "on", None, id="unattended"),
        pytest.param("true", "off", "n\n", id="remote-login-declined"),
        pytest.param("true", "unknown", "yes\n", id="remote-login-unknown"),
    ],
)
def test_mac_node_install_asks_for_no_pairing(
    tmp_path, release_server, remote_login, switch, remote, answer
):
    state, _ = remote_login
    state.write_text(f"{remote}\n")
    if switch is not None:
        write_pairing_switch(tmp_path, switch)
    set_up_before(tmp_path)
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=mac_release(launcher=PAIRING_LAUNCHER),
        terminal_input=answer,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert pairing_calls(tmp_path) == []
    assert ("then run `ragon node request`" in result.stdout) == (remote != "on")
    assert "Request pairing" not in result.stdout


WORDS = json.loads((REPO_ROOT / "contracts/install-question.json").read_text(encoding="utf-8"))
# Stands in for `ragon node request --join`; with 0 it keeps the primary's key, as a paired Mac does.
JOIN_LAUNCHER = b"""#!/bin/bash
echo "$*" >> "$FAKE_LAUNCHER_LOG"
if [ "$1 $2" = "node request" ]; then
    [ -t 0 ] && [ -t 1 ] || exit 1
    echo "Comparison code: ABCD-EFGH-JKMN-PQRS"
    [ "${FAKE_REQUEST_EXIT:-0}" = 0 ] && echo key > "$HOME/.config/dreamference/primary-jwt.pub.pem"
    exit "${FAKE_REQUEST_EXIT:-0}"
fi
"""
# As above, with the key where the installed daemon keeps it, in a folder closed to the person here.
DAEMON_KEEPS = JOIN_LAUNCHER.replace(
    b"""[ "${FAKE_REQUEST_EXIT:-0}" = 0 ] && echo key > "$HOME/.config/dreamference/primary-jwt.pub.pem"
""",
    b"""if [ "${FAKE_FOLLOWS:-0}" = 1 ]; then
        kept="$RAGON_MAC_STATE/node/.config/dreamference"
        mkdir -p "$kept" && echo key > "$kept/primary-jwt.pub.pem" && chmod 0 "$kept"
    fi
""",
)
# Root sees into that folder, and it is closed again afterwards.
ROOT_SEES = MAC_SUDO.replace(
    'exec "$@"',
    """kept="$RAGON_MAC_STATE/node/.config/dreamference"
[ -d "$kept" ] || exec "$@"
chmod 700 "$kept"; "$@"; code=$?; chmod 0 "$kept"; exit $code""",
)
REQUEST = "node request --join"
BY_HAND = "run `ragon node request` here"


def saved(home, name):
    file = home / ".config/dreamference" / name
    return file.read_text() if file.exists() else None


def join(home, server, answers, **extra):
    """Runs the install at a terminal; a Mac that is asked what it is gets "Add to my cluster"."""
    release = mac_release(launcher=JOIN_LAUNCHER)
    kind = "" if saved(home, "joins-cluster") is not None else "2\n"
    return installed(
        home, server, "--no-model", release=release, kind=kind, terminal_input=answers, **extra
    )


def test_a_mac_is_asked_in_the_words_of_every_installer(tmp_path, release_server):
    """FRONTDOOR R2, OP25: a first Mac works alone, as before, and is told that it does."""
    release = mac_release(launcher=JOIN_LAUNCHER)
    write_pairing_switch(tmp_path, "true")
    result = installed(tmp_path, release_server, "--no-model", release=release, terminal_input="")
    assert result.returncode == 0, result.stdout + result.stderr
    for key in ("question", "first", "alone_note", "join", "join_note"):
        assert WORDS[key] in result.stdout, key
    # Not true of a Mac: it keeps no accounts for others, and no machine can be added to it.
    assert WORDS["first_note"] not in result.stdout and WORDS["grow_note"] not in result.stdout
    assert pairing_calls(tmp_path) == []
    assert (saved(tmp_path, "install-kind"), saved(tmp_path, "joins-cluster")) == ("first\n", None)


@pytest.mark.parametrize(
    ("code", "kind", "said"),
    [
        ("0", "join\n", "✅ added to the cluster"),
        ("4", "first\n", "🎉 Done."),
        ("1", "join\n", BY_HAND),
        ("130", "join\n", BY_HAND),
    ],
)
def test_a_mac_added_to_a_cluster_asks_a_primary(
    tmp_path, release_server, remote_login, code, kind, said
):
    result = join(tmp_path, release_server, "y\n", FAKE_REQUEST_EXIT=code)
    assert result.returncode == 0, result.stdout + result.stderr
    assert pairing_calls(tmp_path) == [REQUEST]
    assert said in result.stdout
    assert ("✅ added to the cluster" in result.stdout) == (code == "0")
    # The last line agrees with the steps above it.
    assert ("This machine works for its primary now" in result.stdout) == (code == "0")
    assert ("works alone until it is added" in result.stdout) == (code in ("1", "130"))
    assert saved(tmp_path, "install-kind") == kind
    # Kept until it is paired, or the first machine after all.
    assert (saved(tmp_path, "joins-cluster") is None) == (code in ("0", "4"))
    # The answer stood for the switch: no setting was written, and the code is in no log.
    assert saved(tmp_path, "config.toml") is None
    logs = [path for path in tmp_path.rglob("*.log") if path.is_file()]
    assert logs and not any("Comparison code" in path.read_text(errors="replace") for path in logs)


@pytest.mark.parametrize("resumed", [False, True], ids=["fresh", "resumed"])
@pytest.mark.parametrize(
    "config",
    [
        "[features]\nnode_pairing_v2 = false\n",
        "n = 0b2\n",
        pytest.param(None, marks=pytest.mark.skipif(os.geteuid() == 0, reason="root reads it")),
    ],
    ids=["opted out", "broken", "unreadable"],
)
def test_a_mac_with_pairing_off_joins_nothing_until_it_is_on(
    tmp_path, release_server, remote_login, config, resumed
):
    """Tracker #385: "Add to my cluster" does not stand for the switch, also when it was answered before."""
    state, changes = remote_login
    calls = []
    if resumed:
        stopped = join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="1")
        assert stopped.returncode == 0, stopped.stdout + stopped.stderr
        calls = [REQUEST]
        assert pairing_calls(tmp_path) == calls
    write_pairing_switch(tmp_path, "true")
    file = tmp_path / ".config/dreamference/config.toml"
    if config is None:
        file.chmod(0)
    else:
        file.write_text(config)
    result = join(tmp_path, release_server, "y\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Enable Remote Login (SSH)?" not in result.stdout
    assert state.read_text() == "off\n" and not changes.exists()
    assert pairing_calls(tmp_path) == calls
    assert "not paired yet: node pairing is off in" in result.stdout
    assert "--switched-on" not in result.stdout
    assert saved(tmp_path, "joins-cluster") is not None
    # Turned on again, the next run goes on with the answer.
    file.chmod(0o600)
    write_pairing_switch(tmp_path, "true")
    again = join(tmp_path, release_server, "y\n")
    assert again.returncode == 0, again.stdout + again.stderr
    assert "Going on with" in again.stdout and state.read_text() == "on\n"
    assert pairing_calls(tmp_path) == [*calls, REQUEST]
    assert saved(tmp_path, "joins-cluster") is None


@pytest.mark.parametrize("joining", [True, False], ids=["join", "offer"])
def test_a_yes_to_remote_login_changes_nothing_once_pairing_is_off(
    tmp_path, release_server, remote_login, joining
):
    """Tracker #385: the switch is read again after the last question, before the change is made."""
    state, changes = remote_login
    installer = base.KEYS["installer"]
    whole = installer.read_text()
    # Somebody turns it off while the question stands there.
    answered = "IFS= read -r answer && {"
    off = 'printf "[features]\\nnode_pairing_v2 = false\\n" > "$NODE_CONFIG/config.toml" && {'
    assert whole.count(answered) == 1
    installer.write_text(whole.replace(answered, "IFS= read -r answer && " + off))
    write_pairing_switch(tmp_path, "true")
    if joining:
        result = join(tmp_path, release_server, "y\n")
    else:
        set_up_before(tmp_path)
        release = mac_release(launcher=PAIRING_LAUNCHER)
        result = installed(
            tmp_path, release_server, "--no-model", release=release, terminal_input="y\n"
        )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Enable Remote Login (SSH)?" in result.stdout
    assert "node_pairing_v2 = false" in saved(tmp_path, "config.toml")
    assert state.read_text() == "off\n" and not changes.exists()
    assert "Remote Login (SSH) was left off: node pairing was switched off" in result.stdout
    assert pairing_calls(tmp_path) == []


def test_a_mac_without_remote_login_goes_on_with_the_join_once_it_is_on(
    tmp_path, release_server, remote_login
):
    state, _ = remote_login
    result = join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="1")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "then run `ragon node request` here" in result.stdout
    assert pairing_calls(tmp_path) == [REQUEST] and saved(tmp_path, "joins-cluster") is not None
    state.write_text("on\n")
    # Nobody to ask: it stays as answered, with a command that works.
    release = mac_release(launcher=JOIN_LAUNCHER)
    unattended = installed(tmp_path, release_server, "--no-model", release=release)
    assert unattended.returncode == 0, unattended.stdout + unattended.stderr
    assert BY_HAND in unattended.stdout and pairing_calls(tmp_path) == [REQUEST]
    again = join(tmp_path, release_server, "")
    assert WORDS["question"] not in again.stdout and "Going on with" in again.stdout
    assert pairing_calls(tmp_path) == [REQUEST] * 2 and saved(tmp_path, "joins-cluster") is None


@pytest.mark.parametrize("terminal", [True, False])
def test_a_mac_without_a_node_id_is_told_how_to_get_one(
    tmp_path, release_server, remote_login, terminal
):
    """Tracker #1455: the request would refuse again, so the command alone is no way on."""
    remote_login[0].write_text("on\n")
    release = mac_release(launcher=JOIN_LAUNCHER)
    if not terminal:
        (tmp_path / ".config/dreamference").mkdir(parents=True)
        (tmp_path / ".config/dreamference/joins-cluster").touch()
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        "--no-advertise",
        release=release,
        kind="2\n",
        terminal_input="" if terminal else None,
        FAKE_REQUEST_EXIT="1",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Run this installer again without --no-advertise" in result.stdout
    assert BY_HAND not in result.stdout and saved(tmp_path, "joins-cluster") is not None
    calls = pairing_calls(tmp_path)
    assert calls == ([REQUEST] if terminal else [])
    # What it says works: the next run has the id, and goes on with the answer.
    again = join(tmp_path, release_server, "")
    assert again.returncode == 0, again.stdout + again.stderr
    assert WORDS["question"] not in again.stdout and "Going on with" in again.stdout
    assert (tmp_path / "mac/state-root/.config/dreamference/node-id").stat().st_size
    assert pairing_calls(tmp_path) == [*calls, REQUEST]
    assert "✅ added to the cluster" in again.stdout and saved(tmp_path, "joins-cluster") is None


@pytest.mark.parametrize("resumed", [False, True])
def test_a_mac_with_no_primary_around_can_be_the_first_machine_without_remote_login(
    tmp_path, release_server, remote_login, resumed
):
    if resumed:
        join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="1")
        assert saved(tmp_path, "joins-cluster") is not None
    result = join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="4")
    assert result.returncode == 0, result.stdout + result.stderr
    assert ("Going on with" in result.stdout) == resumed
    assert pairing_calls(tmp_path)[-1:] == [REQUEST]
    assert (saved(tmp_path, "install-kind"), saved(tmp_path, "joins-cluster")) == ("first\n", None)
    # Nothing is left to do, and nobody is asked again.
    assert "👉 not paired yet" not in result.stdout and "🎉 Done." in result.stdout
    calls = pairing_calls(tmp_path)
    again = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=mac_release(launcher=JOIN_LAUNCHER),
        terminal_input="",
    )
    assert again.returncode == 0, again.stdout + again.stderr
    assert WORDS["question"] not in again.stdout and "Going on with" not in again.stdout
    assert pairing_calls(tmp_path) == calls


@pytest.mark.parametrize(
    "stop_before",
    [
        'INSTALLED=""\nfor name in $REQUIRED',
        "    # The role account runs the daemon",
        "    # Offer this only once the node can be used",
        '    case "$request" in\n        0) ',
    ],
    ids=["before downloads", "after engine", "before request", "after request"],
)
def test_a_stopped_add_to_my_cluster_goes_on_on_a_mac(
    tmp_path, release_server, remote_login, stop_before
):
    """It never turns into a first machine, and a Mac that was paired is not paired again."""
    state, _ = remote_login
    state.write_text("on\n")
    installer = base.KEYS["installer"]
    whole = installer.read_text()
    assert whole.count(stop_before) == 1
    installer.write_text(whole.replace(stop_before, "kill -9 $$\n" + stop_before))
    stopped = join(tmp_path, release_server, "")
    assert stopped.returncode != 0 and saved(tmp_path, "joins-cluster") is not None
    installer.write_text(whole)
    again = join(tmp_path, release_server, "")
    assert again.returncode == 0, again.stdout + again.stderr
    assert WORDS["question"] not in again.stdout
    assert pairing_calls(tmp_path) == [REQUEST]
    assert saved(tmp_path, "joins-cluster") is None


@pytest.mark.parametrize(
    ("code", "stopped"),
    [("0", False), ("1", False), ("1", True)],
    ids=["complete", "certificate to come", "paired since"],
)
def test_a_mac_whose_daemon_keeps_the_primarys_key_ends_the_join(
    tmp_path, release_server, remote_login, monkeypatch, code, stopped
):
    """Tracker #1568: the key is in the daemon's folder, which the person here cannot look into."""
    assert b"FAKE_FOLLOWS" in DAEMON_KEEPS and "chmod 700" in ROOT_SEES
    monkeypatch.setitem(base.FAKE_TOOLS, "sudo", ROOT_SEES)
    remote_login[0].write_text("on\n")
    release = mac_release(launcher=DAEMON_KEEPS)
    kept = tmp_path / "mac/state-root/node/.config/dreamference"

    def run(**extra):
        kind = "" if saved(tmp_path, "joins-cluster") is not None else "2\n"
        return installed(
            tmp_path,
            release_server,
            "--no-model",
            release=release,
            kind=kind,
            terminal_input="",
            **extra,
        )

    try:
        if stopped:
            # Not approved in this run, and by the command it names afterwards.
            waits = run(FAKE_REQUEST_EXIT="1")
            assert BY_HAND in waits.stdout and saved(tmp_path, "joins-cluster") is not None
            kept.mkdir(parents=True)
            (kept / "primary-jwt.pub.pem").write_text("key\n")
            kept.chmod(0)
        result = run(FAKE_REQUEST_EXIT=code, FAKE_FOLLOWS="1")
        assert result.returncode == 0, result.stdout + result.stderr
        assert pairing_calls(tmp_path) == [REQUEST]
        assert saved(tmp_path, "joins-cluster") is None and "Going on with" not in result.stdout
        assert saved(tmp_path, "install-kind") == "join\n" and BY_HAND not in result.stdout
        renew = "ragon-admin node certificates --renew" in result.stdout
        assert renew == (code == "1" and not stopped)
        # The last line agrees with the steps above it.
        assert ("works for its primary once the certificate" in result.stdout) == renew
        assert ("This machine works for its primary now" in result.stdout) != renew
        assert "works alone until it is added" not in result.stdout
        assert ("This Mac was added to the cluster." in result.stdout) == stopped
        # The access to the folder is as the daemon left it.
        assert kept.stat().st_mode & 0o777 == 0
        # Nothing is left to go on with.
        again = run()
        assert again.returncode == 0, again.stdout + again.stderr
        assert "Going on with" not in again.stdout and WORDS["question"] not in again.stdout
        assert pairing_calls(tmp_path) == [REQUEST]
    finally:
        if kept.exists():
            kept.chmod(0o700)


def test_the_way_out_of_a_join_that_a_mac_names_works(tmp_path, release_server, remote_login):
    join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="1")
    again = join(tmp_path, release_server, "n\n", FAKE_REQUEST_EXIT="1")
    calls = pairing_calls(tmp_path)
    (named,) = re.findall(r"works alone: rm (\S+)\)", again.stdout)
    Path(named).unlink()
    release = mac_release(launcher=JOIN_LAUNCHER)
    alone = installed(tmp_path, release_server, "--no-model", release=release, terminal_input="")
    assert alone.returncode == 0, alone.stdout + alone.stderr
    assert "Going on with" not in alone.stdout and WORDS["question"] not in alone.stdout
    assert pairing_calls(tmp_path) == calls


def test_a_mac_is_asked_once_and_never_without_a_terminal(tmp_path, release_server):
    unattended = installed(tmp_path, release_server, "--no-model")
    assert unattended.returncode == 0, unattended.stdout + unattended.stderr
    assert WORDS["question"] not in unattended.stdout
    # Not answered: the desktop app asks at its first start.
    assert saved(tmp_path, "install-kind") is None
    again = installed(tmp_path, release_server, "--no-model", terminal_input="2\n")
    assert again.returncode == 0, again.stdout + again.stderr
    assert WORDS["question"] not in again.stdout and saved(tmp_path, "install-kind") is None


def test_a_retry_restores_a_model_left_in_the_state_step(tmp_path, release_server):
    # #5932: an interrupted adoption left the only model aside; the next run puts it back.
    state = tmp_path / "mac/state-root"
    left = state / ".step.previous/model"
    left.mkdir(parents=True)
    (left / "model.safetensors").write_bytes(b"local weights")
    (state / "node").mkdir()
    done = installed(tmp_path, release_server, "--no-model", FAKE_ROLE_UID="401")
    assert done.returncode == 0, done.stdout
    assert (state / "node/model/model.safetensors").read_bytes() == b"local weights"
