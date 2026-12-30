"""`ragon uninstall --node` of the actual release-mode launcher.

A Linux node is installed from a synthetic release first. A Mac node is laid out as `install.sh` leaves
it, in the scratch home (`RAGON_MAC_PREFIX`, as that script's own tests do), with stand-ins for macOS's
tools, so its removal runs here too.
"""

import ast
import gzip
import hashlib
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from test_release_install import FAKE_TOOLS, binaries, run_install, sign
from test_release_install import release_keys as release_keys
from test_release_install import release_server as release_server

from dreamference.cli import code_index_setup
from dreamference.runner import docs_index_setup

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
VENV = Path(".local/share/dreamference/venv")
NODE_ID = "00000000-0000-4000-8000-000000000001"
HAND = "To remove the rest by hand, look at it first, then: "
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
[ "$*" != "${{FAKE_ADMIN_FAILS:-}}" ] || {{ echo "no container" >&2; exit 1; }}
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
        for asset in lib/ragon-docs/libpdfium.so models/snowflake-arctic-embed-m-v2.0-int8/model.onnx \\
            models/rapidocr-3.9.2/tessdata/osd.traineddata; do
            mkdir -p "$(dirname "$install/$asset")"
            touch "$install/$asset"
        done
        ;;
    "node disable")
        # Exercise rotation after uninstall initially looks at the installed files.
        touch "$log_state/logs/admin.1.log" "$log_state/logs/admin.2.log.gz" "$log_state/logs/admin.lock"
        printf '%s\n' '{{"advertise": false, "web": true}}' > "$state/node-advertise.json"
        ;;
esac
"""


@pytest.fixture(autouse=True)
def folders_only_the_owner_writes():
    """As on a Mac, whatever this machine's umask: the uninstaller refuses a node in a folder of others."""
    before = os.umask(0o022)
    yield
    os.umask(before)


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


def real_venv(venv):
    """Make the stand-in venv one of this Python's, with `ragon-admin`'s package as pip lists it."""
    (venv / "bin/python").unlink()
    # The stand-in's pip wrote its own `lib/python3.12`, which may be this Python's folder too.
    shutil.rmtree(venv / "lib")
    subprocess.run([sys.executable, "-m", "venv", str(venv)], check=True, capture_output=True)
    site = next((venv / "lib").glob("python*/site-packages"))
    info = site / "dreamference-9.9.9.dist-info"
    info.mkdir()
    (info / "METADATA").write_text("Metadata-Version: 2.4\nName: dreamference\n")
    (info / "REQUESTED").touch()
    names = ("METADATA", "REQUESTED", "RECORD")
    lines = ["../../../bin/ragon-admin", *(f"{info.name}/{name}" for name in names)]
    (info / "RECORD").write_text("".join(f"{line},,\n" for line in lines))


def test_the_stand_in_venv_becomes_one_of_this_python(tmp_path):
    """Tracker #4266: the stand-in python3 lists its own package, in a folder of a fixed Python version."""
    venv, python3 = tmp_path / "venv", tmp_path / "python3"
    python3.write_text(f"#!/bin/sh\n{FAKE_TOOLS['python3'].strip()}\n", encoding="utf-8")
    python3.chmod(0o755)
    env = {"HOME": str(tmp_path), "PATH": "/usr/bin:/bin"}
    subprocess.run([python3, "-m", "venv", venv], env=env, check=True)
    subprocess.run([venv / "bin/python", "-m", "pip", "install", "x.whl"], env=env, check=True)
    assert list(venv.glob("lib/python3.12/site-packages/dreamference-9.9.9.dist-info/METADATA"))

    real_venv(venv)

    show = "import importlib.metadata as m; print(*sorted(map(str, m.files('dreamference'))))"
    listed = subprocess.run(
        [venv / "bin/python", "-I", "-c", show], capture_output=True, text=True, check=True
    )
    info = "dreamference-9.9.9.dist-info"
    names = [
        "../../../bin/ragon-admin",
        *(f"{info}/{n}" for n in ("METADATA", "RECORD", "REQUESTED")),
    ]
    assert listed.stdout.split() == names
    assert len(list(venv.glob("lib/python*"))) == 1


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
    assert (tmp_path / "admin.log").read_text(encoding="utf-8").splitlines() == INSTALL_CALLS
    assert {path.name for path in (home / INSTALL / "bin").iterdir()} == {*RELEASE_BINARIES, ".install.lock"}
    assert (home / INSTALL / MIRROR).read_bytes() == node_assets[MIRROR]
    assert (home / ".config/dreamference/node-id").read_text(encoding="utf-8").strip() == NODE_ID
    assert not (home / ".config/dreamference/node-advertise.json").exists()
    assert list((home / STATE / "dreamference").glob("install-*.log"))
    assert (home / STATE / "dreamference/logs/admin.log").is_file()
    # Optional code setup installs indexers under the same prefix.
    indexers = home / INSTALL / "indexers"
    (indexers / "node_modules").mkdir(parents=True)
    (indexers / "node_modules/runtime").touch()
    # Updates and sibling repair leave a lock. Interrupted updates can also leave a staged mirror.
    (home / INSTALL / "bin/.install.lock").touch()
    (home / INSTALL / f".{MIRROR}.new").write_bytes(b"staged mirror")
    real_venv(home / VENV)
    # Keep the installation harness's own inputs and logs outside the tree being tested.
    for name in ("fakebin", "fakepci", "gh.log", "pip.log"):
        (home / name).rename(tmp_path / name)
    return home


def uninstall(home, *args, **kwargs):
    """Remove a node with its installed launcher."""
    return installed_cli(home, "uninstall", "--node", "--yes", *args, **kwargs)


def installed_cli(home, *args, as_root=False, ragon=None, mounted=None, **env):
    """Invoke the installed CLI in an isolated filesystem and network namespace.

    `as_root` maps the test's user to root in there, so the test's files are root's. `mounted` is a
    folder that is a mount point in there, of the same file system.
    """
    # Keep the scratch home outside TMPDIR so arg0 would use ~/.ragon if it ran.
    temp_dir = home.parent / "tmp"
    temp_dir.mkdir(exist_ok=True)
    system = ["--ro-bind", "/", "/"]
    if as_root:
        # The machine's own `/` and `/tmp` are nobody's in the namespace; a Mac's are root's.
        system = ["--tmpfs", "/", "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc"]
        for name in ("bin", "sbin", "lib", "lib64"):
            system.extend(("--symlink", f"usr/{name}", f"/{name}"))
    sandbox = [
        "bwrap",
        *(("--unshare-user", "--uid", "0", "--gid", "0") if as_root else ()),
        "--unshare-net",
        *system,
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/run",
        "--bind",
        str(home.parent),
        str(home.parent),
        *(("--bind", str(mounted), str(mounted)) if mounted else ()),
    ]
    for store in ("/usr/local/share/ca-certificates", "/etc/pki/ca-trust/source/anchors"):
        if Path(store).is_dir():
            sandbox.extend(("--tmpfs", store))
    return subprocess.run(
        [
            *sandbox,
            "--",
            str(ragon or home / ".local/bin/ragon"),
            *args,
        ],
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


def test_the_install_record_and_packaging_modules_read_their_files_as_utf8():
    """The files these tests read hold non-ASCII text; Windows reads without a name as cp1252."""
    tests = Path(__file__).parent
    bare = []
    for name in (
        "test_node_uninstall",
        "test_mac_install_record",
        "test_telemetry_export_packaging",
    ):
        path = tests / f"{name}.py"
        for call in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            is_read = isinstance(call, ast.Call) and getattr(call.func, "attr", "") == "read_text"
            if is_read and not (call.args or any(w.arg == "encoding" for w in call.keywords)):
                bare.append(f"{name}.py:{call.lineno}")
    assert not bare, bare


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
    assert (node_home.parent / "admin.log").read_text(
        encoding="utf-8"
    ).splitlines() == INSTALL_CALLS


@pytest.mark.parametrize("unfinished", [True, False])
def test_partial_node_install_can_be_removed_before_node_id(node_home, unfinished):
    """A first install that linked Admin can be resumed without losing the client."""
    (node_home / ".config/dreamference/config.toml").write_text(
        "[features]\nnode_uninstall = true\n"
    )
    (node_home / ".config/dreamference/node-id").unlink()
    if unfinished:
        (node_home / VENV / "first-install-unfinished").touch()
    before = home_tree(node_home)

    result = uninstall(node_home)

    assert result.returncode == 1, result.stdout + result.stderr
    assert home_tree(node_home) == before
    if unfinished:
        assert "Run the node installer again" in result.stderr
        assert "removes the client" not in result.stderr
    else:
        assert "this machine is not a Ragon node" in result.stderr
        assert "removes the client" in result.stderr


@pytest.mark.parametrize(
    "owned",
    [
        pytest.param(True, marks=pytest.mark.xfail(strict=True, reason="bug #5745: unit survives")),
        False,
    ],
)
def test_linux_client_uninstall_removes_owned_web_unit(
    tmp_path, release_server, node_assets, owned
):
    home = tmp_path / "home"
    home.mkdir()
    install = run_install(
        home,
        release_server(node_assets),
        "--role",
        "client",
        "--no-app",
        uname_m=platform.machine(),
    )
    assert install.returncode == 0, install.stdout + install.stderr
    tools = home / "fakebin"
    tools.rename(tmp_path / "fakebin")
    systemctl = tmp_path / "fakebin/systemctl"
    systemctl.write_text(
        """#!/bin/sh
unit="$HOME/.config/systemd/user/ragon-web.service"
case "$*" in
    "--user daemon-reload") ;;
    "--user restart ragon-web.service") touch "$HOME/web-active";;
    "--user show --property=FragmentPath --value ragon-web.service") printf '%s\n' "$unit";;
    "--user disable --now ragon-web.service")
        test -f "$unit" && test -x "$HOME/.local/bin/ragon" || exit 1
        rm "$HOME/web-active" "$HOME/web-enabled";;
    *) exit 1;;
esac
""",
        encoding="utf-8",
    )
    systemctl.chmod(0o755)
    started = installed_cli(home, "web", "start", "--port", "3107")
    assert started.returncode == 0, started.stdout + started.stderr
    assert (home / "web-active").is_file()
    (home / "web-enabled").touch()
    unit = home / ".config/systemd/user/ragon-web.service"
    if not owned:
        text = unit.read_text(encoding="utf-8")
        unit.write_text(
            re.sub(r"(?m)^ExecStart=.*$", "ExecStart=/usr/bin/true", text), encoding="utf-8"
        )

    removed = installed_cli(home, "uninstall", "--yes")

    assert removed.returncode == 0, removed.stdout + removed.stderr
    assert not (home / ".local/bin/ragon").exists()
    assert (unit.exists(), (home / "web-enabled").exists(), (home / "web-active").exists()) == (
        not owned,
        not owned,
        not owned,
    )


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
    assert (node_home.parent / "admin.log").read_text(
        encoding="utf-8"
    ).splitlines() == INSTALL_CALLS + UNINSTALL_CALLS
    for relative, content in preserved.items():
        assert (node_home / relative).read_text(encoding="utf-8") == content


def switch_on(home):
    """Turn the user switch on and return the files that a finished uninstall leaves."""
    config = home / ".config/dreamference/config.toml"
    config.write_text("[features]\nnode_uninstall = true\n")
    return {config.relative_to(home)}


def files(home):
    """Name every file and link."""
    return {path for path in home_tree(home) if not (home / path).is_dir()}


def test_node_uninstall_keeps_a_folder_of_others_that_the_variable_names(node_home):
    """Issue #2540: `RAGON_VENV` names a folder with other files, which is not the node's venv."""
    switch_on(node_home)
    work = node_home / "work"
    work.mkdir()
    (work / "thesis.txt").write_text("mine")
    before = home_tree(node_home)

    result = uninstall(node_home, RAGON_VENV=str(work))

    assert result.returncode == 1, result.stdout + result.stderr
    assert f"RAGON_VENV={node_home / VENV}" in result.stderr
    assert home_tree(node_home) == before


def test_node_uninstall_keeps_what_others_put_in_the_venv(node_home):
    """Issue #2540: only what the installer put in the venv goes, and what stays is named."""
    stays = switch_on(node_home) | {VENV / "bin/mytool", VENV / "thesis/chapter.txt"}
    (node_home / VENV / "thesis").mkdir()
    (node_home / VENV / "bin/mytool").write_text("mine")
    (node_home / VENV / "thesis/chapter.txt").write_text("mine")

    result = uninstall(node_home)

    assert result.returncode == 0, result.stdout + result.stderr
    assert files(node_home) == stays
    for path in (VENV / "bin/mytool", VENV / "thesis"):
        assert f"Kept: {node_home / path} " in result.stdout


def test_node_uninstall_does_not_enter_a_mount_point(node_home):
    """Issue #2540: a bind mount of the same file system, which has the same device number."""
    stays = switch_on(node_home) | {path for path in files(node_home) if path.is_relative_to(VENV)}

    result = uninstall(node_home, mounted=node_home / VENV)

    assert result.returncode == 0, result.stdout + result.stderr
    assert f"Kept: {node_home / VENV} (it is a mount point)." in result.stdout
    assert files(node_home) == stays | {Path(".local/bin/ragon-admin")}


@pytest.mark.parametrize("step", ["server stop", "node disable"])
def test_node_uninstall_with_a_failed_step_can_be_run_again(node_home, step):
    """Issue #2541: the node id, `ragon` and `ragon-admin` stay, and the second run finishes."""
    stays = switch_on(node_home)
    before = files(node_home)

    failed = uninstall(node_home, FAKE_ADMIN_FAILS=step)

    assert failed.returncode == 1, failed.stdout + failed.stderr
    assert f"ragon-admin {step}: no container" in failed.stderr
    assert "you can run `ragon uninstall --node` again" in failed.stderr
    assert before <= files(node_home)
    again = uninstall(node_home)
    assert again.returncode == 0, again.stdout + again.stderr
    assert files(node_home) == stays


def test_the_uninstall_knows_every_file_of_the_set_ups():
    """The names in `uninstall_venv.rs` are those that the docs and code set-ups write."""
    program = Path(__file__).parents[1] / "ragon-rs/src/uninstall_venv.rs"
    source = program.read_text(encoding="utf-8")
    table = source.split("pub const TREES", 1)[1].split("\n];", 1)[0]
    rows = re.findall(r'\("([^"]+)", &\[(.*?)\]\)', table, re.S)
    known = {folder: set(re.findall(r'"([^"]+)"', names)) for folder, names in rows}
    root = Path(docs_index_setup.INSTALL_DIR)
    libraries = (docs_index_setup.LIBRARIES, docs_index_setup.TESSERACT_PACKAGES)
    assert known == {
        "indexers": {
            "package.json",
            "package-lock.json",
            "node_modules",
            "node",
            code_index_setup.DOTNET_TOOL_DIR,
            *code_index_setup.TOOLCHAIN_OF.values(),
            *code_index_setup.BUILD_TOOLS,
        },
        str(Path(docs_index_setup.DOCS_LIB_DIR).relative_to(root)): {
            row[3] for table in libraries for row in table["aarch64"] + table["x86_64"]
        },
        str(Path(docs_index_setup.DOCS_MODEL_DIR).relative_to(root)): {
            row[2] for row in docs_index_setup.MODEL_FILES
        },
        str(Path(docs_index_setup.OCR_DIR).relative_to(root)): {
            row[2] for row in docs_index_setup.OCR_FILES
        },
    }


MAC_LABELS = (
    "ai.dreamference.ragon-node",
    "ai.dreamference.ragon-searxng",
    "ai.dreamference.ragon.images",
    "ai.dreamference.ragon.speech",
)
INSTALLER = Path(__file__).parents[1] / "install.sh"
# The install record's name, as the installer has it.
RECORD = re.search(
    r'^MAC_RECORD="\$MAC_PREFIX/([^"]+)"', INSTALLER.read_text(encoding="utf-8"), re.M
).group(1)
SWITCH = "[features]\nnode_uninstall = true\n"
MAC_TOOLS = {
    # The run is root's in its sandbox, so nothing goes through sudo; what removes is written down.
    "rm": """echo "rm $*" >> "$MAC/root.log"
case "$*" in *"${FAILS:-nothing fails}"*) echo "no can do" >&2; exit 1 ;; esac
exec /usr/bin/rm "$@"
""",
    "rmdir": """echo "rmdir $*" >> "$MAC/root.log"
[ "$*" != "${FAILS_RMDIR:-nothing}" ] || { echo "no can do" >&2; exit 1; }
exec /usr/bin/rmdir "$@"
""",
    "launchctl": """[ "$1" = print ] || echo "launchctl $*" >> "$MAC/root.log"
case "$1" in
    print) cat "$MAC/loaded/${2#system/}" 2>/dev/null || exit 113 ;;
    bootout) /usr/bin/rm "$MAC/loaded/${2#system/}" ;;
esac
""",
    "dscl": """case "$2" in
    -list) ls "$MAC$3" ;;
    -read) grep "^$4:" "$MAC$3" || echo "No such key: $4" ;;
    -delete) /usr/bin/rm "$MAC$3" ;;
esac
""",
}


def note_mac(mac):
    """Write the record of the scratch node, as install.sh does; the person's files have no line."""
    prefix, state = mac / "lib/ragon", mac / "Library/Application Support/Ragon"
    header = "ragon-install-record\t1"
    lines = [header, f"root\tprefix\t{prefix}", f"root\tstate\t{state}"]
    lines += [f"root\tlibrary\t{mac}/Library", "account\t401\t_ragon", "group\t401\t_ragon"]
    lines += [f"link\tengine-9.9.9\t{prefix}/engine"]
    folders = ["node", "node/model", ".config", ".config/dreamference", "images"]
    folders = [prefix, prefix / "bin", state, mac / "Library/Logs/Ragon"] + [
        state / name for name in folders
    ]
    lines += [f"dir\t-\t{path}" for path in folders]
    for name in (".config/dreamference/node-id", "node/engine.log"):
        lines.append(f"data\t-\t{state / name}")
    lines.append(f"data\t-\t{mac}/Library/Logs/Ragon/images.log")
    for path in (prefix / "bin/ragon", state / "node/model/weights"):
        lines.append(f"file\t{hashlib.sha256(path.read_bytes()).hexdigest()}\t{path}")
    (prefix / RECORD).write_text("\n".join(lines) + "\n")
    engine = prefix / "engine-9.9.9"
    sha = hashlib.sha256((engine / "bin/ragon-serve").read_bytes()).hexdigest()
    (engine / ".install-record").write_text(
        f"{header}\ndir\t-\tbin\nfile\t{sha}\tbin/ragon-serve\n"
    )
    for path in (prefix / RECORD, engine / ".install-record"):
        path.chmod(0o644)
    engine.chmod(0o755)


def mac_daemon(program, folder):
    """A daemon's property list, and what `launchctl print` says of it."""
    plist = (
        f"<key>ProgramArguments</key>\n<array>\n<string>{program}</string>\n</array>\n"
        f"<key>UserName</key>\n<string>_ragon</string>\n"
        f"<key>WorkingDirectory</key>\n<string>{folder}</string>\n"
    )
    return plist, f"\tprogram = {program}\n\tworking directory = {folder}\n"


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
        state / "node/engine.log": "",
        mac / "Library/Logs/Ragon/images.log": "",
        mac / "Users/_ragon": (
            f"IsHidden: 1\nNFSHomeDirectory: {state}/node\nUniqueID: 401\nPrimaryGroupID: 401\n"
        ),
        mac / "Groups/_ragon": "PrimaryGroupID: 401\n",
        mac / "Users/person": "",
    }
    for label, name in zip(MAC_LABELS, ("node", "searxng", "images", "speech"), strict=True):
        program = "bin/ragon" if name == "node" else "engine/sidecars/python/bin/python3"
        plist, loaded = mac_daemon(mac / "lib/ragon" / program, state / name)
        files[mac / "loaded" / label] = loaded
        files[mac / f"Library/LaunchDaemons/{label}.plist"] = plist
    for path, content in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    (mac / "lib/ragon/engine").symlink_to("engine-9.9.9")
    tools = {f"{tmp_path}/fakebin/{name}": text for name, text in MAC_TOOLS.items()}
    # The node's own ragon, of which the uninstall uses `server uninstall`.
    tools[f"{mac}/lib/ragon/bin/ragon"] = (
        f'/usr/bin/rm "$MAC/loaded/{MAC_LABELS[0]}" "$MAC/Library/LaunchDaemons/{MAC_LABELS[0]}.plist"\n'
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
    for path in (mac / "lib/ragon", mac / "lib/ragon/bin"):
        path.chmod(0o755)
    (state / "images").mkdir()
    note_mac(mac)
    return home, mac


def uninstall_mac(home, mac, *args, **env):
    """`ragon uninstall --node --yes` on the scratch Mac."""
    return uninstall(
        home,
        *args,
        as_root=True,
        **{
            "RAGON_MAC_PREFIX": str(mac / "lib/ragon"),
            "RAGON_MAC_STATE": str(mac / "Library/Application Support/Ragon"),
            "RAGON_MAC_LIBRARY": str(mac / "Library"),
            **env,
        },
    )


def mac_files(mac):
    """The files the uninstall left, without the test's own notes."""
    return {
        str(path.relative_to(mac))
        for path in mac.rglob("*")
        if path.is_file() and path.name != "root.log"
    }


def test_mac_node_uninstall_rejects_disabled_switch(mac_node):
    """Without the switch nothing of a Mac node is touched."""
    home, mac = mac_node
    (home / ".config/dreamference/config.toml").unlink()
    before = mac_files(mac), home_tree(home)

    result = uninstall_mac(home, mac)

    assert result.returncode == 2, result.stdout + result.stderr
    assert "--node is disabled" in result.stderr
    assert (mac_files(mac), home_tree(home)) == before
    assert not (mac / "root.log").exists()


def test_mac_node_uninstall_removes_the_node_then_the_client(mac_node):
    """The node and the client go; the model, a person's file and other accounts stay."""
    home, mac = mac_node

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    model = "Library/Application Support/Ragon/node/model/weights"
    record = f"lib/ragon/{RECORD}"  # It names the model, for a later --purge.
    assert mac_files(mac) == {model, record, "lib/ragon/notes.txt", "Users/person"}
    assert f"{mac}/lib/ragon/notes.txt (not the installer's)" in result.stdout
    # The list came before anything ran as root.
    for line in (
        "the daemon ai.dreamference.ragon-node",
        "engine-9.9.9",
        "the hidden account _ragon and its group",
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
    log = (mac / "root.log").read_text(encoding="utf-8")
    # Another user's ragon, or a fresh client.
    again = home / INSTALL / "bin/ragon"
    again.parent.mkdir(parents=True, exist_ok=True)
    again.write_bytes(ragon)
    again.chmod(0o755)
    (home / INSTALL / "VERSION").write_text("9.9.9\n")
    (home / ".local/bin").mkdir(parents=True, exist_ok=True)
    (home / ".local/bin/ragon").symlink_to(again)

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    assert "no Ragon node is left" in result.stdout
    assert (mac / "root.log").read_text(encoding="utf-8") == log


def refused_mac(home, mac, *args, **env):
    """The run ends with 1 and leaves every file, link and daemon where it was."""
    before = mac_files(mac), home_tree(home)
    result = uninstall_mac(home, mac, *args, **env)
    assert result.returncode == 1, result.stdout + result.stderr
    assert (mac_files(mac), home_tree(home)) == before
    assert not (mac / "root.log").exists()
    return result.stderr


def test_mac_node_uninstall_refuses_a_relative_or_linked_folder(mac_node):
    """A folder that may lead elsewhere ends the run before a daemon is stopped."""
    home, mac = mac_node
    prefix = os.path.relpath(mac / "lib/ragon", home)
    assert "not a full path" in refused_mac(home, mac, RAGON_MAC_PREFIX=prefix)

    (mac / "Library/Logs").rename(mac / "sentinel")
    (mac / "Library/Logs").symlink_to(mac / "sentinel")
    assert f"{mac}/Library/Logs: a link" in refused_mac(home, mac)


def test_mac_node_uninstall_leaves_the_daemon_of_another_install(mac_node):
    """A half-installed second prefix does not stop the node that works."""
    home, mac = mac_node
    plist, loaded = mac_daemon("/opt/ragon/bin/ragon", "/srv/ragon/node")
    (mac / "Library/LaunchDaemons" / f"{MAC_LABELS[0]}.plist").write_text(plist)
    (mac / "loaded" / MAC_LABELS[0]).write_text(loaded)

    assert "runs /opt/ragon/bin/ragon, which is not of this install" in refused_mac(home, mac)


def test_mac_node_uninstall_purge_keeps_a_codex_home_of_others(mac_node):
    """With `CODEX_HOME` elsewhere `--purge` takes neither folder; the list names every file of the client."""
    home, mac = mac_node
    (home / ".codex").mkdir()
    (home / ".codex/auth.json").write_text("codex")

    result = uninstall_mac(home, mac, "--purge", CODEX_HOME=str(home / ".codex"))

    assert result.returncode == 0, result.stdout + result.stderr
    assert (home / ".codex/auth.json").read_text(encoding="utf-8") == "codex"
    assert (home / ".ragon/config.toml").is_file()
    assert (
        f"Kept: {home}/.codex (it may not be Ragon's alone: --purge removes only ~/.ragon, when that is "
        "a real folder and CODEX_HOME names no other)."
    ) in result.stdout.splitlines()
    assert (
        f"Kept: {home}/.ragon (--purge did not remove it: CODEX_HOME names another folder;"
        in result.stdout
    )
    for path in (".local/bin/ragon", INSTALL / "bin/ragon", INSTALL / "VERSION"):
        assert f"  {home / path} (this user's client)" in result.stdout


def test_mac_node_uninstall_leaves_a_package_managers_ragon(mac_node):
    """A `bin` that install.sh did not make keeps its files, and the node stays with it."""
    home, mac = mac_node
    (home / INSTALL / "VERSION").unlink()
    (home / INSTALL / "bin/codex-code-mode-host").write_text("installed separately")

    assert "was not made by install.sh" in refused_mac(home, mac)


def test_mac_node_uninstall_by_the_nodes_own_ragon_can_be_run_again(mac_node):
    """With the client gone, a failed run keeps the ragon that runs it."""
    home, mac = mac_node
    own = mac / "lib/ragon/bin/ragon"
    # The daemon is down already, so the real launcher can stand where the stand-in was.
    own.write_bytes((home / INSTALL / "bin/ragon").read_bytes())
    note_mac(mac)
    for label in MAC_LABELS:
        (mac / "loaded" / label).unlink()
        (mac / f"Library/LaunchDaemons/{label}.plist").unlink()
    (home / ".local/bin/ragon").unlink()

    failed = uninstall_mac(home, mac, ragon=own, FAILS="images.log")

    assert failed.returncode == 1, failed.stdout + failed.stderr
    assert f"run this again: {own} uninstall --node" in failed.stderr
    again = uninstall_mac(home, mac, ragon=own)
    assert again.returncode == 0, again.stdout + again.stderr
    assert not own.exists()


def test_mac_node_uninstall_keeps_what_a_person_put_under_the_nodes_names(mac_node):
    """Settings that the installer found, and files added to the runtime and the speech cache."""
    home, mac = mac_node
    state = mac / "Library/Application Support/Ragon"
    mine = (
        state / "searxng/settings.yml",
        state / "speech/models--Systran--faster-whisper-small/mine.txt",
        mac / "lib/ragon/engine-9.9.9/sidecars/python/lib/mine.py",
    )
    for path in mine:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("a person's")

    # A program of the client that is not the installed one any more.
    (home / INSTALL / RECORD).write_text(
        f"ragon-install-record\t1\nolder\t-\tbin\nfile\t{'0' * 64}\tbin/ragon-search\n"
    )
    (home / INSTALL / "bin/ragon-search").write_text("built here")

    result = uninstall_mac(home, mac, "--purge")

    assert result.returncode == 0, result.stdout + result.stderr
    for path in mine:
        assert path.is_file() and path.read_text(encoding="utf-8") == "a person's", path
    # One line for each owner says how to remove the rest, and a shell reads it as it is.
    by_hand = [
        shlex.split(line.partition(HAND)[2]) for line in result.stdout.splitlines() if HAND in line
    ]
    # The highest folder that is not the installer's stands for what is in it.
    folders = (mine[0].parent, state / "speech", mac / "lib/ragon/engine-9.9.9/sidecars")
    kept = {str(mac / "lib/ragon/notes.txt"), *map(str, folders)}
    assert len(by_hand) == 2, result.stdout
    assert by_hand[0][:3] == ["sudo", "rm", "-rf"] and set(by_hand[0][3:]) == kept
    assert by_hand[1] == ["rm", "-f", str(home / INSTALL / "bin/ragon-search")]


def test_a_mac_node_uninstall_that_keeps_nothing_says_nothing_of_the_rest(mac_node):
    """No line without a rest; what `--purge` or a second run takes is not one to remove by hand."""
    home, mac = mac_node
    (mac / "lib/ragon/notes.txt").unlink()

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    assert "--purge removes" in result.stdout and HAND not in result.stdout


def test_mac_node_uninstall_leaves_a_search_sidecar_with_another_state_folder(mac_node):
    """One prefix, two state folders: the sidecar that works with the other one is not stopped."""
    home, mac = mac_node
    for gone in (mac / "loaded", mac / "Library/LaunchDaemons"):
        for path in gone.iterdir():
            path.unlink()
    python = mac / "lib/ragon/engine/sidecars/python/bin/python3"
    plist, loaded = mac_daemon(python, mac / "other/searxng")
    (mac / f"Library/LaunchDaemons/{MAC_LABELS[1]}.plist").write_text(plist)
    (mac / "loaded" / MAC_LABELS[1]).write_text(loaded)

    assert f"{mac}/other/searxng" in refused_mac(home, mac)


def test_mac_node_uninstall_leaves_another_packages_prefix(mac_node):
    """A shared prefix has a one-word VERSION and a program of a release's name, neither Ragon's."""
    home, mac = mac_node
    tools = home / "opt/tools"
    (tools / "bin").mkdir(parents=True)
    shutil.copy2(home / INSTALL / "bin/ragon", tools / "bin/ragon")
    (tools / "bin/codex-code-mode-host").write_text("installed separately")
    (tools / "VERSION").write_text("4.2.0\n")

    assert str(tools) in refused_mac(home, mac, ragon=tools / "bin/ragon")


def test_mac_node_uninstall_names_an_empty_folder_that_stays(mac_node):
    """The program is gone by then, so an empty folder is named and the run is a success."""
    home, mac = mac_node
    prefix = mac / "lib/ragon"
    (prefix / "notes.txt").unlink()

    result = uninstall_mac(home, mac, "--purge", FAILS_RMDIR=str(prefix))

    assert result.returncode == 0, result.stdout + result.stderr
    assert f"Kept: {prefix}" in result.stdout
    assert prefix.is_dir() and not any(prefix.iterdir())


def test_mac_node_uninstall_prints_no_command_for_a_folder_above_the_nodes(mac_node):
    """An empty folder for the logs from before the install stays, and nothing above it is named."""
    home, mac = mac_node
    logs = mac / "Library/Logs/Ragon"
    record = mac / "lib/ragon" / RECORD
    lines = record.read_text(encoding="utf-8").splitlines(keepends=True)
    record.write_text("".join(line for line in lines if not line.endswith(f"\t{logs}\n")))

    result = uninstall_mac(home, mac)

    assert result.returncode == 0, result.stdout + result.stderr
    assert logs.is_dir() and f"Kept: {logs}" in result.stdout
    by_hand = [
        shlex.split(line.partition(HAND)[2]) for line in result.stdout.splitlines() if HAND in line
    ]
    assert by_hand == [["sudo", "rm", "-rf", str(mac / "lib/ragon/notes.txt")]], result.stdout
