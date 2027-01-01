"""The install record of a Mac node: what install.sh notes, and an uninstall that goes by it.

install.sh runs on the test's own folders with the stand-ins of `test_install_mac_node`. The last test
gives the record it wrote to the release's own `ragon uninstall --node`.
"""

import os
import re
import shutil
import sys
from pathlib import Path

import pytest

from tests import test_release_install as base
from tests.test_install_mac_node import (
    MAC_SUDO,
    ROLE_RECORD,
    engine_tarball,
    installed,
    mac_release,
    reads_the_switch,
    serve_model,
    sha,
)
from tests.test_node_uninstall import MAC_TOOLS as UNINSTALL_TOOLS
from tests.test_node_uninstall import SWITCH, uninstall
from tests.test_release_install import INSTALL_SH

release_keys = base.release_keys
release_server = base.release_server

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="install.sh is a POSIX shell installer"
)

HEADER = "ragon-install-record\t1"
# The record's name, the client's and the node's, as the installer has it.
RECORD = re.search(
    r'^MAC_RECORD="\$MAC_PREFIX/([^"]+)"', INSTALL_SH.read_text(encoding="utf-8"), re.M
).group(1)
ROOT = INSTALL_SH.parent
GROUP_RECORD = "/Groups/_ragon"

# `dscl` with a memory: a file for each account and group, one `key: value` a line.
DSCL = r"""
echo "dscl $*" >> "$HOME/dscl.log"
file="$HOME/mac$3"
case "$2" in
    -list)
        for one in "$file"/*; do
            [ ! -f "$one" ] || echo "$(basename "$one") $(sed -n "s/^$4: //p" "$one")"
        done ;;
    -read) grep "^$4:" "$file" 2>/dev/null || echo "No such key: $4" >&2 ;;
    -create)
        [ "$4" = "$FAKE_DSCL_STOPS_AT" ] && exit 1
        mkdir -p "$(dirname "$file")"; touch "$file"
        sed -i.bak "/^$4:/d" "$file"; rm -f "$file.bak"
        echo "$4: $5" >> "$file" ;;
    -delete) rm "$file" ;;
esac
"""

# The packed runtime's python3: the real sidecar installer, on the test's folders.
SIDECAR_INSTALLER = """#!/bin/sh
exec '{python}' '{script}' "$@"
"""
SIDECAR_SCRIPT = """
import plistlib, subprocess, sys
from pathlib import Path

sys.path.insert(0, {root!r})
from dreamference.chat import mac_sidecars

mac = Path({mac!r})
loaded = mac / "loaded"
loaded.mkdir(exist_ok=True)


def run(words):
    code = 0
    if words[1] == "bootstrap":
        plist = plistlib.loads(Path(words[3]).read_bytes())
        said = "\\tprogram = " + plist["ProgramArguments"][0] + "\\n\\targuments = {{\\n"
        said += "".join("\\t\\t" + word + "\\n" for word in plist["ProgramArguments"]) + "\\t}}\\n"
        if "WorkingDirectory" in plist:
            said += "\\tworking directory = " + plist["WorkingDirectory"] + "\\n"
        (loaded / plist["Label"]).write_text(said)
    elif words[1] == "print":
        code = 113
    return subprocess.CompletedProcess(words, code, "", "")


class Bundle(mac_sidecars.Layout):
    def check(self):
        return Path({mac!r}) / "lib/engine/sidecars/python/bin/python3"


library = mac / "Library"
mac_sidecars.MacSidecars.install(
    Bundle(Path("/unused")),
    mac_sidecars.PlatformCaps.parse(None),
    run,
    library / "LaunchDaemons",
    library / "Application Support/Ragon",
    library / "Logs/Ragon",
    owner="_ragon",
    client_secret="secret",
    chown=lambda fd: None,
)
"""

# The node's own ragon: `server install` and `server uninstall` as the release's do them.
LAUNCHER = """#!/bin/sh
MAC='{mac}'
label=ai.dreamference.ragon-node
plist="$MAC/Library/LaunchDaemons/$label.plist"
node="$MAC/Library/Application Support/Ragon/node"
case "$1 $2" in
    "server install")
        mkdir -p "$MAC/loaded" "$(dirname "$plist")"
        cat > "$plist" <<EOF
<key>ProgramArguments</key>
<array>
<string>$0</string>
</array>
<key>UserName</key>
<string>_ragon</string>
<key>WorkingDirectory</key>
<string>$node</string>
EOF
        printf '\\tprogram = %s\\n\\tworking directory = %s\\n' "$0" "$node" > "$MAC/loaded/$label"
        echo saved > "$node/pmset-before.txt"; echo started > "$node/engine.log"
        echo null > "$node/follows.json" ;;
    "server uninstall") rm -f "$plist" "$MAC/loaded/$label" "$node/pmset-before.txt" ;;
esac
"""


def folders(home):
    mac = home / "mac"
    return mac, mac / "lib", mac / "Library/Application Support/Ragon"


def install(home, release_server, *args, body=b"#!/bin/sh\n", launcher=None, **env):
    """install.sh with the real sidecar installer and an account directory that remembers."""
    mac, _, state = folders(home)
    script = home.parent / "sidecars.py"
    script.write_text(SIDECAR_SCRIPT.format(root=str(ROOT), mac=str(mac)))
    python = SIDECAR_INSTALLER.format(python=sys.executable, script=script).encode()
    tarball = engine_tarball(
        {
            "bin/ragon-serve": body,
            "lib/libone.dylib": b"library",
            "sidecars/python/bin/python3": python,
            "sidecars/python/lib/with space.py": b"pass\n",
        }
    )
    launcher = launcher if launcher is not None else LAUNCHER.format(mac=mac).encode()
    fakes = {
        "dscl": DSCL,
    }
    before = dict(base.FAKE_TOOLS)
    base.FAKE_TOOLS["sudo"] = MAC_SUDO
    # The stand-in root is this test's user, who owns the test's folders, whatever number that is here.
    base.FAKE_TOOLS["id"] = before["id"].replace("1000", str(os.getuid() or 1000))
    from tests import test_install_mac_node as node

    tools = dict(node.MAC_TOOLS)
    node.MAC_TOOLS.update(fakes)
    try:
        return installed(
            home,
            release_server,
            *args,
            release=mac_release(tarball=tarball, launcher=launcher),
            RAGON_MAC_STATE=str(state),
            RAGON_MAC_LIBRARY=str(mac / "Library"),
            **env,
        )
    finally:
        base.FAKE_TOOLS.clear()
        base.FAKE_TOOLS.update(before)
        node.MAC_TOOLS.clear()
        node.MAC_TOOLS.update(tools)


def entries(path):
    """The record's lines as (kind, value, path)."""
    lines = path.read_text(encoding="utf-8").split("\n")
    assert lines[0] == HEADER and lines[-1] == ""
    return [tuple(line.split("\t")) for line in lines[1:-1]]


@pytest.fixture(autouse=True)
def folders_only_the_owner_writes():
    """As on a Mac, whatever this machine's umask: the uninstaller refuses a node in a folder of others."""
    before = os.umask(0o022)
    yield
    os.umask(before)


@pytest.fixture
def home(tmp_path):
    path = tmp_path / "home"
    path.mkdir()
    return path


def test_a_fresh_install_notes_everything_it_made(home, release_server):
    """Every file and folder below the node's folders is in a record, and so are daemons and account."""
    result = install(home, release_server, **serve_model(home))
    assert result.returncode == 0, result.stdout + result.stderr
    mac, prefix, state = folders(home)
    noted = entries(prefix / RECORD)
    names = {path for _, _, path in noted}
    engine = prefix / "engine-0.9.10"
    for _, _, path in entries(engine / ".install-record"):
        names.add(str(engine / path))
    names |= {str(engine), str(engine / ".install-record"), str(prefix / RECORD)}
    made = [
        str(path)
        for top in (prefix, state, mac / "Library/Logs/Ragon")
        for path in (top, *top.rglob("*"))
    ]
    assert [path for path in made if path not in names] == []
    assert ("root", "prefix", str(prefix)) in noted and ("root", "state", str(state)) in noted
    own = (prefix / "bin/ragon").read_bytes()
    assert ("file", sha(own), str(prefix / "bin/ragon")) in noted
    assert ("file", sha(b"w" * 4096), str(state / "node/model/model.safetensors")) in noted
    assert ("link", "engine-0.9.10", str(prefix / "engine")) in noted
    assert ("account", "401", "_ragon") in noted and ("group", "401", "_ragon") in noted
    for label, name in (
        ("ai.dreamference.ragon-node", "node"),
        ("ai.dreamference.ragon-searxng", "searxng"),
        ("ai.dreamference.ragon.images", "images"),
        ("ai.dreamference.ragon.speech", "speech"),
    ):
        assert ("daemon", label, str(state / name)) in noted
    lines = entries(engine / ".install-record")
    assert ("file", sha(b"pass\n"), "sidecars/python/lib/with space.py") in lines
    assert not (prefix / RECORD).stat().st_mode & 0o022


def test_what_was_there_before_is_not_noted(home, release_server):
    """A person's settings, a shared state folder and an account of before the install stay theirs."""
    mac, prefix, state = folders(home)
    (state / "searxng").mkdir(parents=True)
    (state / "searxng/settings.yml").write_text("a person's")
    (mac / "Users").mkdir()
    (mac / "Users/_ragon").write_text("UniqueID: 433\nUserShell: /bin/zsh\n")
    result = install(home, release_server, "--no-model")
    assert result.returncode == 0, result.stdout + result.stderr
    noted = entries(prefix / RECORD)
    names = {path for kind, _, path in noted if kind not in ("root", "daemon")}
    for path in (state, state / "searxng", state / "searxng/settings.yml"):
        assert str(path) not in names, path
    assert "account" not in {kind for kind, _, _ in noted}
    assert (state / "searxng/settings.yml").read_text(encoding="utf-8") == "a person's"
    assert str(state / "node") in names


def test_a_second_run_keeps_the_record_and_notes_the_new_files(home, release_server):
    """What the first run made stays noted, and the program and the engine of the second are too."""
    _, prefix, state = folders(home)
    assert install(home, release_server, "--no-model").returncode == 0
    first = entries(prefix / RECORD)
    launcher = LAUNCHER.format(mac=home / "mac").encode() + b"# newer\n"
    with (prefix / RECORD).open("a") as record:
        record.write("file\tcut sho")
    again = install(
        home, release_server, "--no-model", body=b"#!/bin/sh\n# newer\n", launcher=launcher
    )
    assert again.returncode == 0, again.stdout + again.stderr
    noted = entries(prefix / RECORD)
    assert noted[: len(first)] == first
    assert ("file", sha(reads_the_switch(launcher)), str(prefix / "bin/ragon")) in noted
    assert ("dir", "-", str(state)) in noted and "older" not in {kind for kind, _, _ in noted}
    serve = sha(b"#!/bin/sh\n# newer\n")
    assert ("file", serve, "bin/ragon-serve") in entries(prefix / "engine/.install-record")


def test_a_record_begun_over_an_older_install_says_so(home, release_server):
    """An older node had no record: what it made is not noted as this run's."""
    _, prefix, state = folders(home)
    assert install(home, release_server, "--no-model").returncode == 0
    (prefix / RECORD).unlink(missing_ok=True)
    assert install(home, release_server, "--no-model").returncode == 0
    noted = entries(prefix / RECORD)
    assert "older" in {kind for kind, _, _ in noted}
    assert not {"account", "group"} & {kind for kind, _, _ in noted}
    assert str(state) not in {path for kind, _, path in noted if kind == "dir"}
    assert str(prefix / "bin/ragon") in {path for kind, _, path in noted if kind == "file"}


def test_an_account_is_noted_before_it_is_made(home, release_server):
    """An install cut short leaves its half-made account in the record, and the next run finishes it."""
    _, prefix, _ = folders(home)
    stopped = install(home, release_server, "--no-model", FAKE_DSCL_STOPS_AT="NFSHomeDirectory")
    assert stopped.returncode != 0
    assert ("account", "401", "_ragon") in entries(prefix / RECORD)
    assert install(home, release_server, "--no-model").returncode == 0
    accounts = [line for line in entries(prefix / RECORD) if line[0] == "account"]
    assert accounts == [("account", "401", "_ragon")]


def test_the_client_has_a_record_of_its_programs(home, release_server):
    """A sha256 for each program and for VERSION, new with every install."""
    client = home / ".local/share/dreamference/ragon"
    for extra in (b"", b"# newer\n"):
        launcher = LAUNCHER.format(mac=home / "mac").encode() + extra
        assert install(home, release_server, "--no-model", launcher=launcher).returncode == 0
        noted = entries(client / RECORD)
        for path in (client / "VERSION", *(client / "bin").iterdir()):
            if path.is_file() and not path.name.startswith("."):
                line = ("file", sha(path.read_bytes()), str(path.relative_to(client)))
                assert line in noted, path


def test_the_installer_names_the_files_the_daemon_writes():
    """The names in install.sh are the constants of the supervisor, the updater and the sidecars."""
    script = INSTALL_SH.read_text(encoding="utf-8")
    listed = re.search(r'^MAC_NODE_DATA="([^"]*)"', script, re.M).group(1).split()
    crates = ROOT / "ragon-rs"
    source = "".join(
        (crates / path).read_text(encoding="utf-8")
        for path in (
            "supervisor/src/cli.rs",
            "supervisor/src/sidecar_run.rs",
            "supervisor/src/macos_power.rs",
            "supervisor/src/macos_launchd.rs",
        )
    )
    constants = dict(re.findall(r'pub const ([A-Z_]+): &str = "([^"]+)";', source))
    for name in (
        "ENGINE_LOG",
        "SUPERVISOR_LOG",
        "STATUS_FILE",
        "STOP_FILE",
        "STATUS_LINES",
        "SAVED_FILE",
    ):
        assert constants[name] in listed, name
    # The service says in both folders whom the node follows.
    settings = re.search(r'^MAC_NODE_CONFIG="([^"]*)"', script, re.M).group(1).split()
    assert constants["COMMON_DIR"].endswith("/Ragon/.config/dreamference")
    for names in (listed, settings):
        assert constants["FACT_FILE"] in names
    record = (crates / "src/install_record.rs").read_text(encoding="utf-8")
    assert f'"{HEADER}"'.replace("\t", "\\t") in record
    assert f'pub const NAME: &str = "{RECORD}";' in record
    assert f'CLIENT_RECORD="$INSTALL_DIR/{RECORD}"' in script


def test_the_installer_and_the_uninstaller_put_a_record_in_place_the_same_way():
    """One piece of shell, in install.sh and for root's record in the launcher."""
    rust = (ROOT / "ragon-rs/src/install_record.rs").read_text(encoding="utf-8")
    put = re.search(r'^pub const PUT: &str = r#"(.*)"#;$', rust, re.M).group(1)
    assert f"\nRECORD_PUT='{put}'\n" in INSTALL_SH.read_text(encoding="utf-8")


def test_another_packages_record_in_a_shared_folder_stays(home, release_server):
    """Another package may keep an `install-record` where the client and the node are put."""
    _, prefix, _ = folders(home)
    shared = home / "opt/tools"
    foreign = [shared / "install-record", prefix / "install-record"]
    for path in foreign:
        path.parent.mkdir(parents=True)
        path.write_text("another package's\nlines")
    result = install(home, release_server, "--no-model", RAGON_INSTALL_DIR=str(shared))
    assert result.returncode == 0, result.stdout + result.stderr
    for path in foreign:
        assert path.read_text(encoding="utf-8") == "another package's\nlines", path
    # Ragon's own stand beside them.
    assert ("root", "prefix", str(prefix)) in entries(prefix / RECORD)
    assert "bin/ragon" in {path for _, _, path in entries(shared / RECORD)}


@pytest.mark.parametrize(
    "text",
    [
        b"another package's\nlines",
        b"",
        b"ragon-install-record\t2\n",
        b"ragon-install-record\t1",
        b"ragon-install-record\t1\0\n",
        b"\0ragon-install-record\t1\n",
        b"ragon-install\0-record\t1\nfile\ta\tb\n",
        b"ragon-install-record\t1\r\n",
    ],
)
def test_a_file_of_the_records_name_without_its_header_stays(home, release_server, text):
    """No line goes into it: the client is installed all the same, and the node is not."""
    _, prefix, _ = folders(home)
    client = home / ".local/share/dreamference/ragon"
    foreign = [client / RECORD, prefix / RECORD]
    for path in foreign:
        path.parent.mkdir(parents=True)
        path.write_bytes(text)
    result = install(home, release_server, "--no-model")
    for path in foreign:
        assert path.read_bytes() == text, path
        assert str(path) in result.stdout + result.stderr
    assert (client / "bin/ragon").is_file()
    assert result.returncode != 0 and "❌" in result.stdout


def test_a_link_in_the_records_place_gets_no_line(home, release_server):
    """The uninstaller refuses one, so nothing is written through it."""
    _, prefix, _ = folders(home)
    client = home / ".local/share/dreamference/ragon"
    other = home / "other"
    other.write_text(f"{HEADER}\n")
    for path in (client / RECORD, prefix / RECORD):
        path.parent.mkdir(parents=True)
        path.symlink_to(other)
    assert install(home, release_server, "--no-model").returncode != 0
    assert other.read_text(encoding="utf-8") == f"{HEADER}\n"
    assert (client / RECORD).is_symlink() and (prefix / RECORD).is_symlink()


@pytest.mark.parametrize("linked", [False, True], ids=["file", "link"])
def test_a_file_beside_the_record_stays(home, release_server, linked):
    """Neither a first install nor one that ends a line cut short writes over a name that is taken."""
    _, prefix, _ = folders(home)
    shared = home / "opt/tools"
    records = [shared / RECORD, prefix / RECORD]
    mine = [
        home / f"mine-{number}" if linked else path.with_name(f"{RECORD}.new")
        for number, path in enumerate(records)
    ]
    for record, path in zip(records, mine, strict=True):
        record.parent.mkdir(parents=True)
        path.write_text("a person's")
        if linked:
            record.with_name(f"{RECORD}.new").symlink_to(path)
    for cut in (False, True):
        for record in records if cut else []:
            record.write_text(record.read_text(encoding="utf-8") + "file\tcut sho")
        result = install(home, release_server, "--no-model", RAGON_INSTALL_DIR=str(shared))
        assert result.returncode == 0, result.stdout + result.stderr
        for record, path in zip(records, mine, strict=True):
            assert path.read_text(encoding="utf-8") == "a person's", (path, cut)
            assert record.with_name(f"{RECORD}.new").is_symlink() == linked
            names = {one.name for one in record.parent.glob(f"*{RECORD}*")}
            assert names == {RECORD, f"{RECORD}.new"}, "nothing of the writing is left"
            assert record.stat().st_mode & 0o777 == 0o644
            assert "cut sho" not in record.read_text(encoding="utf-8")
            assert entries(record)


@pytest.mark.parametrize("cut", ["file\tcut sho", "file\ta\tbin/cut\0"])
def test_a_line_that_was_cut_short_does_not_run_into_the_next(home, release_server, cut):
    """The first program that a client's next install notes keeps its line, and so does the node's."""
    _, prefix, _ = folders(home)
    client = home / ".local/share/dreamference/ragon"
    records = [client / RECORD, prefix / RECORD]
    assert install(home, release_server, "--no-model").returncode == 0
    before = [entries(record) for record in records]
    for record in records:
        with record.open("a") as file:
            file.write(cut)
    launcher = LAUNCHER.format(mac=home / "mac").encode() + b"# newer\n"
    assert install(home, release_server, "--no-model", launcher=launcher).returncode == 0
    for record, first in zip(records, before, strict=True):
        noted = entries(record)
        assert noted[: len(first)] == first
        assert all(len(line) == 3 and "bin/cut" not in line[2] for line in noted), noted
        assert "cut sho" not in record.read_text(encoding="utf-8")
        assert sha(reads_the_switch(launcher)) in {value for _, value, _ in noted}


def node_with_a_client(home, release_server):
    """A node that install.sh made on the stand-in Mac, and a user with the release's ragon."""
    binary = os.environ.get("RAGON_TEST_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_BINARY to the Linux release candidate")
    result = install(home, release_server, **serve_model(home))
    assert result.returncode == 0, result.stdout + result.stderr
    mac, _, _ = folders(home)
    user = home.parent / "user"
    client = user / ".local/share/dreamference/ragon"
    (client / "bin").mkdir(parents=True)
    shutil.copy(binary, client / "bin/ragon")
    (client / "VERSION").write_text("9.9.9\n")
    (user / ".local/bin").mkdir(exist_ok=True)
    (user / ".local/bin/ragon").symlink_to(client / "bin/ragon")
    (user / ".config/dreamference").mkdir(parents=True, exist_ok=True)
    (user / ".config/dreamference/config.toml").write_text(SWITCH)
    tools = home.parent / "fakebin"
    tools.mkdir(exist_ok=True)
    for name, text in UNINSTALL_TOOLS.items():
        (tools / name).write_text(f"#!/bin/sh\nMAC='{mac}'\n{text}")
        (tools / name).chmod(0o755)
    return user


def uninstall_node(home, user, *options, **env):
    mac, prefix, state = folders(home)
    places = {
        "RAGON_MAC_PREFIX": prefix,
        "RAGON_MAC_STATE": state,
        "RAGON_MAC_LIBRARY": mac / "Library",
    }
    return uninstall(
        user, *options, as_root=True, **{key: str(path) for key, path in places.items()} | env
    )


def files_left(mac):
    return {path for path in mac.rglob("*") if not path.is_dir() and path.name != "root.log"}


@pytest.mark.parametrize("purge", [False, True], ids=["keeps-the-model", "purge"])
def test_an_uninstall_goes_by_the_record_install_sh_wrote(home, release_server, purge):
    """install.sh's own record drives the release's ragon: the node goes and a person's files stay."""
    user = node_with_a_client(home, release_server)
    mac, prefix, state = folders(home)
    mine = [state / "images/holiday.jpg", prefix / "engine-0.9.10/lib/mine.dylib"]
    for path in mine:
        path.write_text("a person's")

    done = uninstall_node(home, user, *(["--purge"] if purge else []))

    assert done.returncode == 0, done.stdout + done.stderr
    left = files_left(mac)
    model = {path for path in left if path.is_relative_to(state / "node")}
    assert left - model == {*mine, *([] if purge else [prefix / RECORD])}
    assert {path.name for path in model} == (
        set() if purge else {"config.json", "model.safetensors"}
    )
    for path in mine:
        assert str(path) in done.stdout
    assert not Path(f"{mac}{ROLE_RECORD}").exists() and not Path(f"{mac}{GROUP_RECORD}").exists()
    assert not (state / "searxng").exists() and not (mac / "Library/Logs/Ragon").exists()
    assert not (user / ".local/share/dreamference/ragon").exists()


def test_a_node_installed_again_beside_its_kept_model_goes_whole(home, release_server):
    """The record that stays with the model serves the next install: it still tells the node's folders."""
    user = node_with_a_client(home, release_server)
    mac, prefix, state = folders(home)
    first = uninstall_node(home, user)
    assert first.returncode == 0, first.stdout + first.stderr
    assert (state / "node/model/config.json").is_file()

    node_with_a_client(home, release_server)
    noted = entries(prefix / RECORD)
    assert {value for kind, value, _ in noted if kind == "root"} == {"prefix", "state", "library"}
    assert "older" not in {kind for kind, _, _ in noted}
    other = uninstall_node(home, user, "--purge", RAGON_MAC_STATE=str(mac / "Library/Other"))
    assert other.returncode == 1 and "RAGON_MAC_STATE" in other.stderr + other.stdout
    done = uninstall_node(home, user, "--purge")
    assert done.returncode == 0, done.stdout + done.stderr
    assert files_left(mac) == set()
    assert not prefix.exists() and not state.exists()


def test_an_account_from_before_an_older_install_stays(home, release_server):
    """install.sh gives an account that it finds its own marks; it is still not the installer's."""
    mac, prefix, _ = folders(home)
    (mac / "Users").mkdir(parents=True)
    (mac / "Groups").mkdir()
    before = Path(f"{mac}{ROLE_RECORD}")
    before.write_text("UniqueID: 433\nUserShell: /bin/zsh\n")
    # An install of a release that kept no record, and then this release's over it.
    assert install(home, release_server, "--no-model").returncode == 0
    (prefix / RECORD).unlink()
    user = node_with_a_client(home, release_server)
    assert "older" in {kind for kind, _, _ in entries(prefix / RECORD)}
    assert "IsHidden: 1" in before.read_text(encoding="utf-8")

    done = uninstall_node(home, user)

    assert done.returncode == 0, done.stdout + done.stderr
    assert "UniqueID: 433" in before.read_text(encoding="utf-8")
    assert Path(f"{mac}{GROUP_RECORD}").exists()
    assert "Kept: the account _ragon" in done.stdout


def test_a_client_beside_another_packages_record_can_be_uninstalled(home, release_server):
    """Ragon goes from the shared folder by its own record, and the other package's stays."""
    binary = os.environ.get("RAGON_TEST_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_BINARY to the Linux release candidate")
    shared = home / "opt/tools"
    shared.mkdir(parents=True)
    (shared / "install-record").write_text("another package's\n")
    ragon = Path(binary).read_bytes()
    result = install(home, release_server, "--no-model", RAGON_INSTALL_DIR=str(shared))
    assert result.returncode == 0, result.stdout + result.stderr
    # The release's own program, as an update puts it there.
    (shared / "bin/ragon").write_bytes(ragon)
    with (shared / RECORD).open("a") as record:
        record.write(f"file\t{sha(ragon)}\tbin/ragon\n")
    user = node_with_a_client(home, release_server)
    shutil.copytree(user / ".config", home / ".config", dirs_exist_ok=True)

    done = uninstall_node(home, home, ragon=shared / "bin/ragon")

    assert done.returncode == 0, done.stdout + done.stderr
    assert files_left(shared) == {shared / "install-record"}
    assert (shared / "install-record").read_text(encoding="utf-8") == "another package's\n"


def _run_put(record, text):
    import subprocess

    rust = (ROOT / "ragon-rs/src/install_record.rs").read_text(encoding="utf-8")
    put = re.search(r'^pub const PUT: &str = r#"(.*)"#;$', rust, re.M).group(1)
    subprocess.run(["sh", "-c", put, "sh", str(record)], input=text.encode(), check=True)


def test_putting_a_record_in_place_keeps_the_mode_of_the_record_it_replaces(tmp_path):
    """Tracker #4327: a private record stayed 0600; a new one is 0644."""
    import os

    old = tmp_path / "install-record"
    old.write_text("old\n", encoding="utf-8")
    old.chmod(0o600)
    _run_put(old, "new\n")
    assert old.read_text(encoding="utf-8") == "new\n"
    assert (old.stat().st_mode & 0o7777) == 0o600
    fresh = tmp_path / "fresh-record"
    previous = os.umask(0o077)
    try:
        _run_put(fresh, "x\n")
    finally:
        os.umask(previous)
    assert (fresh.stat().st_mode & 0o7777) == 0o644
    assert sorted(p.name for p in tmp_path.iterdir()) == ["fresh-record", "install-record"]


@pytest.mark.parametrize("mode", [0o400, 0o440, 0o444, 0o600])
def test_putting_a_record_in_place_replaces_a_read_only_record_and_keeps_its_mode(tmp_path, mode):
    """Tracker #4327: the new file was given the old mode before it was written; 0400 refused the write."""
    old = tmp_path / "install-record"
    old.write_text("old\n", encoding="utf-8")
    old.chmod(mode)
    _run_put(old, "new\n")
    assert old.read_text(encoding="utf-8") == "new\n"
    assert (old.stat().st_mode & 0o7777) == mode
    assert sorted(p.name for p in tmp_path.iterdir()) == ["install-record"]


def test_putting_a_record_in_place_keeps_the_group_of_the_record_it_replaces(tmp_path):
    import os

    other = [g for g in os.getgroups() if g != os.getgid()]
    if not other:
        pytest.skip("the user has no second group to hand the record to")
    old = tmp_path / "install-record"
    old.write_text("old\n", encoding="utf-8")
    try:
        os.chown(old, -1, other[0])
    except OSError as error:
        # In a sandbox with its own user namespace the second groups have no number.
        pytest.skip(f"no file can be handed to the user's second group here: {error}")
    _run_put(old, "new\n")
    assert old.stat().st_gid == other[0]


def test_putting_a_record_in_place_does_not_follow_a_link_at_the_record(tmp_path):
    """Tracker #4327: in a shared folder a link at the record's name must not lend its mode (or content)."""
    target = tmp_path / "target"
    target.write_text("theirs\n", encoding="utf-8")
    target.chmod(0o400)
    link = tmp_path / "install-record"
    link.symlink_to(target)
    _run_put(link, "new\n")
    assert not link.is_symlink()
    assert link.read_text(encoding="utf-8") == "new\n"
    assert (link.stat().st_mode & 0o7777) == 0o644
    assert target.read_text(encoding="utf-8") == "theirs\n"


def test_a_record_that_root_owns_is_read_through_sudo_when_the_installer_runs_as_an_admin(tmp_path):
    """Tracker #4327: is_record and record_lines read $MAC_RECORD as the user, which a 0600 root record refuses."""
    import subprocess

    script = INSTALL_SH.read_text(encoding="utf-8")
    start = script.index("probe() {")
    end = script.index("RECORD_PUT=")
    record = tmp_path / "install-record"
    record.write_text("ragon-install-record\t1\nline\n", encoding="utf-8")
    seen = tmp_path / "seen"
    shell = (
        f'fakesudo() {{ echo "$1" >> {seen}; "$@"; }}\n{script[start:end]}\n'
        f'is_record "$1" fakesudo && record_lines "$1" fakesudo\n'
    )
    done = subprocess.run(
        ["bash", "-c", shell, "bash", str(record)], capture_output=True, text=True
    )
    assert done.returncode == 0, done.stderr
    assert done.stdout == "ragon-install-record\t1\nline\n"
    words = seen.read_text(encoding="utf-8").split()
    assert words == ["test", "test", "head", "test", "tail", "cat"]


def _begin_record(tmp_path, sudo):
    """install.sh's own mac_record_begin and its notes, with `sudo` as the body of the stand-in for $SUDO."""
    import subprocess

    script = INSTALL_SH.read_text(encoding="utf-8")

    def part(first, after):
        start = script.index(first)
        return script[start : script.index(after, start)]

    prefix = tmp_path / "prefix"
    shell = "\n".join(
        [
            f"MAC_PREFIX='{prefix}'; MAC_RECORD=\"$MAC_PREFIX/{RECORD}\"; MAC_RECORDED=0",
            f"MAC_STATE='{tmp_path}/state'; MAC_LIBRARY='{tmp_path}/library'",
            f"WORK='{tmp_path}'; LOG='{tmp_path}/log'; SUDO=fakesudo",
            'say() { echo "$*"; }',
            f"fakesudo() {{ {sudo}\n}}",
            part("probe() {", "# Read the current setting"),
            part("mac_absent() {", "# mac_note_state:"),
            re.search(r"^mac_root\(\) .*$", script, re.M).group(0),
            'mac_record_begin && mac_note_new dir "$MAC_PREFIX/bin"',
        ]
    )
    return subprocess.run(["bash", "-c", shell], capture_output=True, text=True)


_AS_ROOT = os.getuid() == 0 if hasattr(os, "getuid") else False


@pytest.mark.skipif(_AS_ROOT, reason="root reads and writes whatever the mode says")
def test_the_record_is_begun_through_sudo_in_a_folder_the_admin_cannot_search(tmp_path):
    """Tracker #4327: the probes of the record ran as the admin, who may not look into the prefix before sudo."""
    prefix = tmp_path / "prefix"
    prefix.mkdir()
    record = prefix / RECORD
    record.write_text(f"{HEADER}\nfile\tabc\t/kept\n", encoding="utf-8")
    # The folder opens for what goes through sudo, and for nothing else.
    sudo = (
        f"chmod 0700 '{prefix}'\n"
        '[ "$1" = install ] && set -- true\n'
        '"$@"; local rc=$?\n'
        f"chmod 0000 '{prefix}'; return $rc"
    )
    prefix.chmod(0o000)
    try:
        done = _begin_record(tmp_path, sudo)
    finally:
        prefix.chmod(0o755)
    assert done.returncode == 0, done.stdout + done.stderr
    noted = entries(record)
    assert noted[0] == ("file", "abc", "/kept")
    assert ("root", "prefix", str(prefix)) in noted
    assert ("dir", "-", f"{prefix}/bin") in noted


@pytest.mark.skipif(_AS_ROOT, reason="root reads and writes whatever the mode says")
@pytest.mark.parametrize("mode", [0o400, 0o440, 0o444])
def test_lines_go_into_a_record_that_was_read_only(tmp_path, mode):
    """Tracker #4327: the mode was kept, and the first line appended to the record was then refused."""
    prefix = tmp_path / "prefix"
    prefix.mkdir()
    record = prefix / RECORD
    record.write_text(f"{HEADER}\n", encoding="utf-8")
    record.chmod(mode)
    done = _begin_record(tmp_path, '[ "$1" = install ] && return 0\n"$@"')
    assert done.returncode == 0, done.stdout + done.stderr
    assert ("root", "prefix", str(prefix)) in entries(record)
    assert ("dir", "-", f"{prefix}/bin") in entries(record)
    # Who may read it stays as it was; only its owner gets to write it.
    assert (record.stat().st_mode & 0o7777) == mode | 0o200
