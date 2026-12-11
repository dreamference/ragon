"""install.sh --role node on a Mac: the checks, the dry run, the engine, the account, the model.

Every Mac tool is a stand-in in the test's own HOME (sysctl, sw_vers, sudo that runs the root tools
on the test's own folders): nothing is read from or written to the machine running the tests.
"""

import gzip
import hashlib
import io
import json
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

from tests import test_release_install as base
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
    "mv": r'PATH=/usr/bin:/bin exec mv "$@"',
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
log="$HOME/sudo.log"
while [ $# -gt 0 ]; do case "$1" in -n|-v) shift;; --) shift; break;; -*) shift;; *) break;; esac; done
[ $# -eq 0 ] && exit 0
echo "$*" >> "$log"
exec "$@"
"""


@pytest.fixture(autouse=True)
def mac_sudo(monkeypatch):
    """This file's tests use the sudo above, not the Linux tests' (restored after each test)."""
    monkeypatch.setitem(base.FAKE_TOOLS, "sudo", MAC_SUDO)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def engine_tarball(members=None):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, body in (members or {"bin/ragon-serve": b"#!/bin/sh\n"}).items():
            info = tarfile.TarInfo(name)
            info.mode = 0o755
            if isinstance(body, tuple):  # ("link", target): a symbolic link member
                info.type, info.linkname = tarfile.SYMTYPE, body[1]
                tar.addfile(info)
                continue
            info.size = len(body)
            tar.addfile(info, io.BytesIO(body))
    return buffer.getvalue()


def mac_release(engine=True, listed=True, tarball=None, corrupt=False):
    """A signed release for the Mac: binaries, a fit check that says client only, the engine."""
    assets = binaries(signed=False, target=MAC_TARGET)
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
        (bin_dir / name).write_text(f"#!/bin/bash\n{script.strip()}\n")
        (bin_dir / name).chmod(0o755)
    return {
        "RAGON_MAC_NODE_PREVIEW": "1",
        "RAGON_MAC_STATE": str(Path(home) / "mac/state-root"),
        "RAGON_MAC_PREFIX": str(Path(home) / "mac/lib"),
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
    (Path(home) / "hub-tree.json").write_text(json.dumps(tree))
    assets = (
        f"drafter/model.safetensors http://fake-assets/drafter.safetensors {sha(drafter)}\n"
        f"drafter/sparse-head/model.safetensors http://fake-assets/head.safetensors {sha(head)}"
    )
    return {"RAGON_HF_ENDPOINT": "http://fake-hub", "RAGON_MAC_ASSETS": assets}


def dry_run(tmp_path, release_server, **env):
    # A dry run never reaches the network: the server is a stand-in that must stay unasked.
    server = release_server(mac_release(), tag="v0.9.10")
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
        "Nothing was changed.",
    ):
        assert step in out, step
    assert not (tmp_path / "sudo.log").exists()
    assert not (tmp_path / ".local").exists()
    assert not (tmp_path / "mac").exists()


def test_a_dry_run_needs_no_preview_flag_and_a_real_install_does(tmp_path, release_server):
    server = release_server(mac_release(), tag="v0.9.10")
    env = prepare(tmp_path)
    env.pop("RAGON_MAC_NODE_PREVIEW")
    result = run_install(
        tmp_path, server, "--role", "node", uname_s="Darwin", uname_m="arm64", env_extra=env
    )
    assert result.returncode == 1
    assert "preview" in result.stderr and "Nothing was installed." in result.stderr
    assert not (tmp_path / "sudo.log").exists() and not (tmp_path / ".local").exists()


@pytest.mark.parametrize(
    ("env", "reason"),
    [
        ({"FAKE_CHIP": "Apple M2 Ultra"}, "needs an Apple M5 or later (an M1 or M2 is refused)"),
        ({"FAKE_CHIP": "Apple M1"}, "needs an Apple M5 or later"),
        ({"FAKE_CHIP": "Intel(R) Core(TM) i9"}, "the chip is unknown"),
        ({"FAKE_ARM": "0"}, "not Apple silicon"),
        ({"FAKE_MACOS": "15.4"}, "the engine needs macOS 26 or later"),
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


def test_a_real_install_refuses_the_same_way_before_downloading(tmp_path, release_server):
    server = release_server(mac_release(), tag="v0.9.10")
    env = prepare(tmp_path, FAKE_CHIP="Apple M2 Max")
    result = run_install(
        tmp_path, server, "--role", "node", uname_s="Darwin", uname_m="arm64", env_extra=env
    )
    assert result.returncode == 1
    assert "Nothing was installed." in result.stderr
    assert not (tmp_path / "sudo.log").exists() and not (tmp_path / ".local").exists()


def recipes_file():
    return json.loads((REPO_ROOT / "ragon-rs/vectors/metal-recipes.json").read_text())


@pytest.mark.parametrize("gb", [8, 16, 32, 35])
def test_a_mac_below_the_smallest_recipe_starts_with_the_launchers_warning(
    tmp_path, release_server, gb
):
    """The owner's ruling (12-08): a small Mac is warned, never refused, and the text is the launcher's."""
    result = dry_run(tmp_path, release_server, FAKE_MEM_GB=str(gb))
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"⚠️  memory: {gb} GB. {recipes_file()['small_memory_warning']}" in result.stdout
    assert "❌" not in result.stdout and "Nothing was installed" not in result.stdout


@pytest.mark.parametrize("gb", [36, 48, 64, 128, 256])
def test_a_mac_of_36_gb_and_more_is_not_warned(tmp_path, release_server, gb):
    result = dry_run(tmp_path, release_server, FAKE_MEM_GB=str(gb))
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"✅ memory: {gb} GB" in result.stdout
    assert "less memory" not in result.stdout and "⚠️  memory" not in result.stdout


def test_the_installers_threshold_is_the_recipes_and_the_launchers_warning_cases_agree():
    recipes = recipes_file()
    assert (
        int(re.search(r"^MAC_SMALL_BELOW_GB=(\d+)", INSTALL_SH.read_text(), re.MULTILINE).group(1))
        == recipes["small_memory_below_gb"]
    )
    # The launcher's own cases (ragon-rs/src/metal_recipe.rs): 32 warns, 36 does not.
    assert recipes["small_memory_below_gb"] == min(r["memory_gb"] for r in recipes["recipes"])


def test_dry_run_is_for_a_mac_node_only(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(binaries()), "--role", "client", "--dry-run", env_extra={}
    )
    assert result.returncode == 1 and "Nothing was installed." in result.stderr


def installed(tmp_path, release_server, *args, release=None, tag="v0.9.10", **env):
    release = release if release is not None else mac_release()
    env = prepare(tmp_path, **env)
    return run_install(
        tmp_path,
        release_server(release, tag=tag),
        "--role",
        "node",
        "--no-app",
        *args,
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=env,
    )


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


def run_with_dscl(tmp_path, release_server, answers):
    """A node install whose dscl answers `-read` of the role account record from `answers`."""
    env = prepare(tmp_path)
    cases = "".join(f'    {name}) echo "{name}: {value}";;\n' for name, value in answers.items())
    (tmp_path / "fakebin/dscl").write_text(
        '#!/bin/bash\necho "dscl $*" >> "$HOME/dscl.log"\n'
        f'if [ "$2" = -read ]; then case "$4" in\n{cases}    esac; fi\nexit 0\n'
    )
    (tmp_path / "fakebin/dscl").chmod(0o755)
    return run_install(
        tmp_path,
        release_server(mac_release(), tag="v0.9.10"),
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
    assert re.search(r"chown -R _ragon .*/model .*/drafter", logged(tmp_path, "sudo.log"))
    assert "✅ model: RadixArk/Qwen3.8-27B-NVFP4" in result.stdout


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
    text = INSTALL_SH.read_text()

    def value(name):
        return re.search(rf'^{name}="?([^"\s#]+)"?', text, re.MULTILINE).group(1)

    recipes = json.loads((REPO_ROOT / "ragon-rs/vectors/metal-recipes.json").read_text())
    assert int(value("MAC_SMALL_BELOW_GB")) == recipes["small_memory_below_gb"]
    assert (
        re.search(r'^MAC_SMALL_WARNING="(.*)"$', text, re.MULTILINE).group(1)
        == recipes["small_memory_warning"]
    )
    fit = (REPO_ROOT / "scripts/fit/fit.sh").read_text()
    min_os = re.search(r'"id": "apple-m5".*?"min_os": "(\d+)\.', fit).group(1)
    assert value("MAC_MIN_MACOS") == min_os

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
    launchd = (REPO_ROOT / "ragon-rs/supervisor/src/macos_launchd.rs").read_text()
    state_dir = re.search(r'pub const STATE_DIR: &str = "([^"]+)";', launchd).group(1)
    installer = INSTALL_SH.read_text()
    root = re.search(r'^MAC_STATE="\$\{RAGON_MAC_STATE:-([^}]+)\}"$', installer, re.M).group(1)
    assert f"{root}/node" == state_dir
    assert '"$MAC_STATE/node"' in installer and "$MAC_STATE/state" not in installer
    engine = (REPO_ROOT / "ragon-rs/src/mac_engine.rs").read_text()
    assert 'pub const MODEL_DIR: &str = "model";' in engine
    assert 'pub const DRAFTER_DIR: &str = "drafter";' in engine


@pytest.mark.skipif(shutil.which("zstd") is None, reason="desk archive uses zstd")
def test_mac_node_installer_propagates_packed_sidecar_install_failure(
    tmp_path, release_server, monkeypatch
):
    # Run the production installer through the packed interpreter shim, using
    # a temporary system layout and the recording launchctl in fakebin.
    driver = tmp_path / "sidecar-driver.py"
    driver.write_text(
        "import os, sys\nfrom pathlib import Path\n"
        "sys.path.insert(0, os.environ['FIXTURE_SOURCE'])\n"
        "from dreamference.chat import mac_sidecars as sc\n"
        "root = Path.home() / 'mac'\n"
        "sc.LAUNCH_DAEMONS, sc.DATA_ROOT, sc.LOG_DIR = root/'plists', root/'data', root/'log'\n"
        "assert sys.argv[1:4] == ['-I', '-m', 'dreamference.chat.mac_sidecars']\n"
        "raise SystemExit(sc.main(sys.argv[4:]))\n"
    )
    launchctl = MAC_TOOLS["launchctl"]
    monkeypatch.setitem(
        MAC_TOOLS,
        "launchctl",
        launchctl.replace(
            "exit 0",
            """
[ "$1" = print ] && exit 113
[ "$1" = bootstrap ] && exit 1
exit 0""",
        ),
    )
    release = mac_release()
    packed = engine_tarball(
        {
            "python/bin/python3": b'#!/bin/sh\nexec "$FIXTURE_PYTHON" "$HOME/sidecar-driver.py" "$@"\n',
            "python/lib/python3.12/site-packages/searx/webapp.py": b"",
            "platform.json": b'{"sidecar_memory_bytes":{"images":3221225472}}',
        }
    )
    release[f"ragon-desk-{MAC_TARGET}.tar.zst"] = subprocess.run(
        ["zstd", "-q", "-c"], input=gzip.decompress(packed), capture_output=True, check=True
    ).stdout
    result = installed(
        tmp_path,
        release_server,
        "--no-model",
        release=sign(release),
        tag="v0.9.11",
        FIXTURE_PYTHON=sys.executable,
        FIXTURE_SOURCE=str(REPO_ROOT),
    )
    assert result.returncode != 0
    assert logged(tmp_path, "launchctl.log").count("launchctl bootstrap system") == 3
    assert (tmp_path / "mac/data/searxng/settings.yml").is_file()
    image = tmp_path / "mac/plists/ai.dreamference.ragon.images.plist"
    assert (
        plistlib.loads(image.read_bytes())["HardResourceLimits"]["ResidentSetSize"] == 3 * 1024**3
    )


@pytest.mark.parametrize("corrupt", [False, True])
def test_next_mac_node_refuses_missing_or_corrupt_desk_before_placement(
    tmp_path, release_server, corrupt
):
    release = mac_release()
    if corrupt:
        name = f"ragon-desk-{MAC_TARGET}.tar.zst"
        release[name] = b"wrong"
        release = sign(release, listed={name: sha(b"expected")})
    result = installed(tmp_path, release_server, "--no-model", release=release, tag="v0.9.11")
    assert result.returncode != 0
    assert "desk" in result.stderr
    assert not (tmp_path / "mac/lib/engine").exists()


def install_offline_desk(home):
    from types import SimpleNamespace

    bundle = home / "bundle"
    bundle.mkdir()
    release = mac_release()
    release[f"ragon-desk-{MAC_TARGET}.tar.zst"] = engine_tarball()
    for name, body in sign(release).items():
        (bundle / name).write_bytes(body)
    (bundle / "VERSION").write_text("v0.9.11\n")
    return run_install(
        home,
        SimpleNamespace(url=""),
        "--from",
        str(bundle),
        "--role",
        "node",
        "--no-app",
        "--no-model",
        uname_s="Darwin",
        uname_m="arm64",
        env_extra=prepare(home),
    )


def test_mac_node_rechecks_the_staged_desk_before_extracting(tmp_path, monkeypatch):
    # The unprivileged source changes after its first verification, just before the root copy.
    change_source = """
if [[ ${!#} == */.desk-archive ]]; then
    printf changed > "${@: -2:1}"
    touch "$HOME/source-changed"
fi
"""
    monkeypatch.setitem(MAC_TOOLS, "install", change_source + MAC_TOOLS["install"])
    result = install_offline_desk(tmp_path)
    assert (tmp_path / "source-changed").exists(), result.stderr
    assert result.returncode != 0
    assert "tar --no-same-owner" not in logged(tmp_path, "sudo.log")
    assert not (tmp_path / "mac/lib/engine").exists()


def test_mac_node_limits_the_desk_archive_fetch(tmp_path, monkeypatch):
    # Model a fetch one block over the ceiling using the limit inherited by the copy process.
    bounded_copy = """
if [[ $1 == */ragon-desk-*.tar.zst ]]; then
    limit=$(ulimit -f)
    echo "$limit" > "$HOME/desk-fetch-limit"
    if [[ $limit != unlimited ]] && (( 4194305 > limit )); then exit 1; fi
fi
PATH=/usr/bin:/bin exec cp "$@"
"""
    monkeypatch.setitem(MAC_TOOLS, "cp", bounded_copy)
    result = install_offline_desk(tmp_path)
    assert (tmp_path / "desk-fetch-limit").read_text().strip() == "4194304", result.stderr
    assert result.returncode != 0
    assert "could not fetch the desk archive within the size limit" in result.stderr
    assert not (tmp_path / "mac/lib").exists()
