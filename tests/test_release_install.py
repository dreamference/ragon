"""Installing Ragon from a release, with no checkout.

Covers install.sh, `ragon-admin host`, and the builder on a machine that has no source.

`install.sh` runs for real against a stand-in for GitHub's release API on loopback, into the
test's own HOME. Nothing here runs sudo, docker, cargo or pip.
"""

import contextlib
import fnmatch
import gzip
import hashlib
import json
import os
import platform
import re
import runpy
import select
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference import release_signature
from dreamference.chat.desktop_installer import DesktopInstaller
from dreamference.chat.desktop_runner import DesktopRunner
from dreamference.node import (
    fleet_bundle,
    node_provisioner,
    node_push_session,
    secondary_pairing,
)
from dreamference.node.fleet_bundle import FleetBundle
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.runner import codex_branded_builder
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from dreamference.runner.codex_installer import CodexInstaller
from dreamference.vllm_server import (
    HostSafetySetup,
    SandboxPrerequisite,
    VLLMServerManager,
    host_safety_setup,
)
from tests.conftest import UPDATE_CONTAINER_BINARIES

# The full fixture includes shell startup, local downloads, and stand-in tools.
INSTALL_FIXTURE_TIMEOUT = 240
INSTALL_SH = Path(__file__).resolve().parent.parent / "install.sh"

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="install.sh is a POSIX shell installer"
)
TARGET = "aarch64-unknown-linux-gnu"


# -- a stand-in for GitHub's releases API ----------------------------------------------------------

RATE_LIMIT_BODY = b'{"message":"API rate limit exceeded for 203.0.113.7.","documentation_url":"https://docs.github.com/rest"}'


class FakeRelease:
    """Serves one release the way api.github.com prints it.

    pretty JSON, an asset's `url` before its `name`, and the uploader's own `url` between them.
    """

    def __init__(self, assets, tag="v9.9.9", need_token=None, indent=2, rate_limited=False):
        self.indent = indent
        self.rate_limited = rate_limited
        self.browser_base = None
        self.public_location = None
        self.rate_limit_assets = False
        self.assets_gone = False
        self.assets = dict(assets)
        self.tag = tag
        self.need_token = need_token
        self.requests = []
        release = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                release.requests.append((self.path, self.headers.get("Authorization")))
                if self.path == "/dreamference/ragon/releases/latest" and release.public_location:
                    self.send_response(302)
                    self.send_header("Location", release.public_location)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                code, body = release._reply(
                    self.path, self.headers.get("Authorization"), self.server
                )
                self._send(code, body)

            def _send(self, code, body):
                self.send_response(code)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        # A short poll, so that `shutdown()` at teardown returns at once (the default half second
        # was most of these tests' time).
        threading.Thread(
            target=lambda: self.server.serve_forever(poll_interval=0.02), daemon=True
        ).start()

    def _reply(self, path, auth, server):
        if self.rate_limited:
            return 403, RATE_LIMIT_BODY
        if self.need_token and auth != f"Bearer {self.need_token}":
            return 404, b'{"message": "Not Found"}'
        if path.endswith(("/releases/latest", f"/releases/tags/{self.tag}")):
            return 200, self.document(server.server_address[1]).encode()
        return self._asset_reply(path)

    def _asset_reply(self, path):
        if "/releases/assets/" in path:
            if self.rate_limit_assets:
                return 403, RATE_LIMIT_BODY
            index = int(path.rsplit("/", 1)[1])
            name = list(self.assets)[index]
            body = list(self.assets.values())[index]
        elif f"/releases/download/{self.tag}/" in path:
            name = path.split(f"/releases/download/{self.tag}/", 1)[1]
            if name not in self.assets:
                return 404, b'{"message": "Not Found"}'
            body = self.assets[name]
        else:
            return 404, b'{"message": "Not Found"}'
        if self.assets_gone and "code-mode-host" in name:
            return 404, b'{"message": "Not Found"}'
        return 200, body

    def requested_assets(self):
        names = list(self.assets)
        download_prefix = f"/releases/download/{self.tag}/"
        requested = []
        for path, _ in self.requests:
            if "/releases/assets/" in path:
                requested.append(names[int(path.rsplit("/", 1)[1])])
            elif download_prefix in path:
                requested.append(path.split(download_prefix, 1)[1])
        return requested

    def document(self, port):
        base = f"http://127.0.0.1:{port}/repos/test/ragon"
        dl_base = self.browser_base or f"http://127.0.0.1:{port}"
        return json.dumps(
            {
                "url": f"{base}/releases/1",
                "tag_name": self.tag,
                "draft": False,
                "assets": [
                    {
                        "url": f"{base}/releases/assets/{index}",
                        "id": index,
                        "name": name,
                        "uploader": {"login": "bot", "url": "http://127.0.0.1/users/bot"},
                        "size": len(body),
                        "browser_download_url": (
                            f"{dl_base}/test/ragon/releases/download/{self.tag}/{name}"
                        ),
                    }
                    for index, (name, body) in enumerate(self.assets.items())
                ],
            },
            indent=self.indent,
            separators=None if self.indent else (",", ":"),
        )

    def close(self):
        self.server.shutdown()


# -- release signing (specs/DREAMFERENCE_RELEASE_SIGNING.md) -----------------------------------------
#
# The tests sign with keys of their own, made once per session, and run a copy of install.sh whose
# trusted key is the test key: the release key's private half never leaves its owner's machine.

KEYS = {}
RELEASE_KEYS_LINE = re.compile(r"^RELEASE_KEYS='[^']*'$", re.MULTILINE)


@pytest.fixture(scope="session", autouse=True)
def release_keys(tmp_path_factory):
    folder = tmp_path_factory.mktemp("release-keys")
    for name in ("release", "next", "attacker"):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(folder / name)],
            check=True,
        )
        KEYS[name] = folder / name
    installer = folder / "install.sh"
    public = KEYS["release"].with_suffix(".pub").read_text(encoding="utf-8").strip()
    installer.write_text(
        RELEASE_KEYS_LINE.sub(
            f"RELEASE_KEYS='{public}'", INSTALL_SH.read_text(encoding="utf-8"), count=1
        ),
        encoding="utf-8",
    )
    KEYS["installer"] = installer
    yield KEYS


def ssh_sign(data, key="release", namespace="ragon-release"):
    """What the release job does: `ssh-keygen -Y sign` of `data`, returned as the .sig bytes."""
    folder = Path(KEYS[key]).parent / f"sign-{os.getpid()}-{threading.get_ident()}"
    folder.mkdir(exist_ok=True)
    message = folder / "message"
    message.write_bytes(data)
    Path(f"{message}.sig").unlink(missing_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(KEYS[key]), "-n", namespace, str(message)],
        check=True,
        capture_output=True,
    )
    return Path(f"{message}.sig").read_bytes()


def sign(assets, key="release", listed=None):
    """Adds SHA256SUMS over every asset (`listed` overrides a file's checksum) and its signature."""
    listed = listed or {}
    lines = [
        f"{listed.get(name) or hashlib.sha256(body).hexdigest()}  {name}"
        for name, body in sorted(assets.items())
        if name not in ("SHA256SUMS", "SHA256SUMS.sig")
    ]
    assets["SHA256SUMS"] = ("\n".join(lines) + "\n").encode()
    assets["SHA256SUMS.sig"] = ssh_sign(assets["SHA256SUMS"], key)
    return assets


def binaries(
    names=("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch"),
    corrupt=None,
    signed=True,
    target=TARGET,
    node_fit=False,
    launcher=None,
):
    """Release assets for `names`.

    gzipped scripts that print their own name (or the supplied launcher bytes), the per-target
    sums file and, unless `signed` is false, SHA256SUMS signed by the test's release key.
    """
    assets, sums = {}, []
    for name in names:
        payload = (
            launcher
            if name == "ragon" and launcher is not None
            else (f"#!/bin/sh\necho {name} from the release\n".encode())
        )
        archive = gzip.compress(payload)
        sums.append(f"{hashlib.sha256(archive).hexdigest()}  {name}-{target}.gz")
        assets[f"{name}-{target}.gz"] = archive + (b"tampered" if name == corrupt else b"")
    assets[f"ragon-{target}.sha256sums"] = ("\n".join(sums) + "\n").encode()
    if node_fit:
        assets["fit.sh"] = b"""echo '{"schema":1,"tier":"full","chip":"Fixture","disk_short_gb":0}'
"""
    return sign(assets) if signed else assets


@pytest.fixture
def release_server():
    servers = []

    def start(*args, **kwargs):
        servers.append(FakeRelease(*args, **kwargs))
        return servers[-1]

    yield start
    for server in servers:
        server.close()


# The machine's root tools, as stand-ins in the test's own HOME. Nothing real is ever run as root:
# the fake sudo runs only programs under HOME (these stand-ins and the fake virtualenv's
# ragon-admin) and only records anything else. Each stand-in records its arguments in HOME.
FAKE_TOOLS = {
    # FAKE_SUDO: nopasswd (the default), password (asks once, on standard input: "secret").
    "sudo": r"""
log="$HOME/sudo.log"; nonint=0; validate=0
while [ $# -gt 0 ]; do
    case "$1" in -n) nonint=1; shift;; -v) validate=1; shift;;
      -u|-g) shift 2;; --) shift; break;; -*) shift;; *) break;; esac
done
if [ "${FAKE_SUDO:-nopasswd}" != nopasswd ] && [ ! -f "$HOME/.sudo-stamp" ]; then
    if [ "$nonint" = 1 ]; then echo "sudo: a password is required" >&2; exit 1; fi
    printf '[sudo] password: ' >&2
    IFS= read -r password || exit 1
    [ "$password" = secret ] || { echo "Sorry, try again." >&2; exit 1; }
    touch "$HOME/.sudo-stamp"
fi
[ $# -eq 0 ] && exit 0
echo "$*" >> "$log"
# A command run without -n could stop to ask for the password again.
[ "$nonint" = 1 ] || echo "$*" >> "$HOME/sudo-could-ask.log"
if [ "$1" = env ]; then
    shift
    while :; do case "$1" in *=*) export "$1"; shift;; *) break;; esac; done
fi
case "$(command -v "$1")" in "$HOME"/*) exec "$@";; esac
exit 0
""",
    # FAKE_GROUPS: this login's groups; $HOME/groups-db: the group database's (usermod adds to it).
    "id": r"""
case "$1" in
    -u) echo 1000;; -un) echo tester;;
    -nG) if [ -n "$2" ]; then cat "$HOME/groups-db" 2>/dev/null || echo tester; else echo "${FAKE_GROUPS:-tester}"; fi;;
    *) echo "uid=1000(tester)";;
esac
""",
    "getent": r"""[ "$1" = group ] || exit 2
case "$2" in
    docker) [ -z "$FAKE_NO_DOCKER_GROUP" ] || exit 2;;
    video|render) ;;
    *) exit 2;;
esac
echo "$2:x:999:"
""",
    "usermod": r'''echo "usermod $*" >> "$HOME/root.log";
    echo "$(cat "$HOME/groups-db" 2>/dev/null || echo tester) $2" > "$HOME/groups-db"''',
    "loginctl": r'''echo "loginctl $*" >> "$HOME/root.log";
    [ "$1" = enable-linger ] && mkdir -p "$RAGON_LINGER_DIR" && touch "$RAGON_LINGER_DIR/$2"''',
    "sg": r'''echo "sg $*" >> "$HOME/sg.log"; [ "$1" = docker ] && [ "$2" = -c ] && exec sh -c "$3"''',
    # A Mac's disk-image tools. `attach` "mounts" the dmg at its -mountpoint as a Ragon.app
    # whose Info.plist holds the dmg's bytes (FAKE_HDIUTIL_FAIL: the attach fails); each call is
    # recorded in $HOME/hdiutil.log, and xattr's in $HOME/xattr.log.
    "hdiutil": r"""
echo "hdiutil $*" >> "$HOME/hdiutil.log"
if [ "$1" = attach ]; then
    [ -n "$FAKE_HDIUTIL_FAIL" ] && { echo "hdiutil: attach failed - image not recognized" >&2; exit 1; }
    dmg="$2"; mount=""
    while [ $# -gt 0 ]; do [ "$1" = -mountpoint ] && mount="$2"; shift; done
    mkdir -p "$mount/Ragon.app/Contents"
    cp "$dmg" "$mount/Ragon.app/Contents/Info.plist"
fi
exit 0
""",
    # A Linux box's dpkg-deb: `-x DEB DIR` "unpacks" the .deb as /usr/lib/ragon/Ragon, a script that
    # answers --version with the .deb's own bytes, beside a sandbox-profile script that logs
    # to $HOME/sandbox.log (FAKE_DPKG_FAIL: unpacking fails).
    "dpkg-deb": r"""
[ -n "$REAL_DPKG_DEB" ] && exec "$REAL_DPKG_DEB" "$@"
[ -n "$FAKE_DPKG_FAIL" ] && { echo "dpkg-deb: error: not a Debian format archive" >&2; exit 2; }
[ "$1" = -x ] || exit 1
mkdir -p "$3/usr/lib/ragon" "$3/usr/share/icons/hicolor/256x256/apps"
printf '#!/bin/sh\n[ "$1" = --version ] && echo "Ragon %s"\n' "$(cat "$2")" > "$3/usr/lib/ragon/Ragon"
printf '#!/bin/sh\necho "profile for $0" >> "$HOME/sandbox.log"\n' > "$3/usr/lib/ragon/install-sandbox-profile.sh"
chmod 755 "$3/usr/lib/ragon/Ragon" "$3/usr/lib/ragon/install-sandbox-profile.sh"
printf 'png' > "$3/usr/share/icons/hicolor/256x256/apps/ragon.png"
""",
    "ditto": r'''cp -R "$1" "$2"''',
    "xattr": r'''echo "xattr $*" >> "$HOME/xattr.log"''',
    # $HOME/upgrades: the `Inst` lines of `apt-get -s full-upgrade`; $HOME/apt-fail: the upgrade fails.
    "apt-get": r"""
echo "apt-get $*" >> "$HOME/apt.log"
case " $* " in
    *" -s "*)
        if [ -f "$HOME/apt-simulation-error" ]; then
            cat "$HOME/apt-simulation-error" >&2
            exit 100
        fi
        if [ -f "$HOME/upgrades" ]; then cat "$HOME/upgrades"; fi;;
    *" -y full-upgrade "*) [ -f "$HOME/apt-fail" ] && exit 100;;
    *" install "*python3-venv*) touch "$HOME/venv-installed";;
esac
exit 0
""",
    # $HOME/firmware.json: what `get-updates --json` prints; without it, nothing to update (exit 2).
    # $HOME/firmware-query-error: `get-updates` fails; $HOME/fwupd-fail: `update` fails.
    "fwupdmgr": r"""
echo "fwupdmgr $*" >> "$HOME/fwupd.log"
case "$1" in
    get-updates)
        if [ -f "$HOME/firmware-query-error" ]; then
            cat "$HOME/firmware-query-error" >&2
            exit 1
        fi
        [ -f "$HOME/firmware.json" ] && cat "$HOME/firmware.json" || exit 2;;
esac
case "$1" in update) [ -f "$HOME/fwupd-fail" ] && exit 1;; esac
exit 0
""",
    # A logged-in gh when FAKE_GH_TOKEN is set (its token), logged out otherwise; each call is logged.
    "gh": r"""
echo "gh $*" >> "$HOME/gh.log"
[ "$1 $2" = "auth token" ] && [ -n "$FAKE_GH_TOKEN" ] && { echo "$FAKE_GH_TOKEN"; exit 0; }
exit 1
""",
    # `-m venv DIR` makes a virtualenv whose pip installs a ragon-admin that records its arguments
    # ($HOME/admin.log), fails the commands FAKE_ADMIN_FAIL names and hangs up the script (SIGHUP) on
    # the one FAKE_ADMIN_HANGUP names (FAKE_ADMIN_KILL: SIGKILL); FAKE_NO_VENV is a python3
    # without ensurepip until python3-venv is installed.
    "python3": r"""
[ -n "$REAL_PYTHON3" ] && exec "$REAL_PYTHON3" "$@"
if [ "$1 $2" = "-m venv" ]; then
    if [ -n "$FAKE_NO_VENV" ] && [ ! -f "$HOME/venv-installed" ]; then
        mkdir -p "$3";
        echo "The virtual environment was not created successfully because ensurepip is not available." >&2; exit 1
    fi
    mkdir -p "$3/bin"
    echo "home = /usr/bin" > "$3/pyvenv.cfg"
    cat > "$3/bin/python" <<EOF
#!/bin/sh
[ "\$*" = "-m pip --version" ] && exit 0
echo "\$*" >> "\$HOME/pip.log"
mkdir -p "$3/lib/python3.12/site-packages/dreamference-9.9.9.dist-info"
echo "Name: dreamference" > "$3/lib/python3.12/site-packages/dreamference-9.9.9.dist-info/METADATA"
cat > "$3/bin/ragon-admin" <<'ADMIN'
#!/bin/sh
echo "\$*" >> "\$HOME/admin.log"
[ -n "\${FAKE_NAME_TAKEN:-}" ] && case "\$*" in "node door --install --yes"|*"--name ragon") exit 3;; esac
case ",\${FAKE_ADMIN_FAIL:-}," in *",\$1 \$2,"*) echo "ragon-admin \$1 \$2 failed"; exit 1;; esac
[ "\$1 \$2" = "\${FAKE_ADMIN_HANGUP:-}" ] && kill -HUP \$PPID
[ "\$1 \$2" = "\${FAKE_ADMIN_KILL:-}" ] && kill -KILL \$PPID
[ "\$1 \$2" = "node id" ] && echo 0123456789abcdef
if [ "\$1 \$2" = "node features" ]; then
    if grep -q '^node_pairing_v2 = false' "\$HOME/.config/dreamference/config.toml" 2>/dev/null; then
        echo '{"node_pairing_v2": false}'
    else
        echo '{"node_pairing_v2": true}'
    fi
fi
[ "\$1 \$2" = "node request" ] && exit "\${FAKE_REQUEST:-0}"
[ "\$*" = "node upgrade" ] && exit "\${FAKE_UPGRADE:-0}"
[ "\$*" = "node upgrade --notice" ] && echo "what the update changed"
[ -t 0 ] && echo "ragon-admin had a terminal on its standard input" >> "\$HOME/admin.log"
exit 0
ADMIN
[ -z "\$FAKE_ADMIN_SCRIPT" ] || printf '%s\n' "\$FAKE_ADMIN_SCRIPT" > "$3/bin/ragon-admin"
chmod +x "$3/bin/ragon-admin"
EOF
    chmod +x "$3/bin/python"
    exit 0
fi
exit 0
""",
}


@contextlib.contextmanager
def stand_in_terminal(typed):
    """A pseudo-terminal fed `typed`, and what was printed on it, complete once the block ends.

    It is read while the installer runs, as a person's screen does: unread output blocks a writer
    once the buffer is full, and macOS holds a process at its exit until its terminal output is
    read, where not even a timeout can end it.
    """
    import pty
    import termios

    controller, terminal = pty.openpty()
    printed = bytearray()
    finished = threading.Event()

    def read():
        while True:
            # After teardown starts, poll again so a timeout from before teardown cannot
            # discard output written just before the session ended.
            draining = finished.is_set()
            ready, _, _ = select.select([controller], [], [], 0 if draining else 0.05)
            text = os.read(controller, 65536) if ready else b""
            printed.extend(text)
            if not text:
                if draining:
                    return
                # macOS can keep reporting EOF as readable until teardown starts.
                if ready:
                    finished.wait(0.05)

    reader = threading.Thread(target=read, daemon=True)
    try:
        # Echoed input can stall PTY teardown on macOS.
        attrs = termios.tcgetattr(terminal)
        attrs[3] &= ~termios.ECHO
        # With its buffer full, macOS gives "\r\r\n" for a line end: an empty line too many.
        attrs[1] &= ~termios.ONLCR
        termios.tcsetattr(terminal, termios.TCSANOW, attrs)
        os.write(controller, typed.encode())
        reader.start()
        yield terminal, printed
    finally:
        finished.set()
        if reader.ident is not None:
            reader.join()
        os.close(terminal)
        os.close(controller)


@pytest.mark.skipif(sys.platform == "win32", reason="needs a POSIX pseudo-terminal")
def test_stand_in_terminal_drains_output_after_the_last_select_timeout(monkeypatch):
    polled_empty = threading.Event()
    teardown_started = threading.Event()
    real_select = select.select
    real_join = threading.Thread.join

    def select_with_teardown(readable, writable, exceptional, timeout):
        if polled_empty.is_set():
            return real_select(readable, writable, exceptional, timeout)
        ready = real_select(readable, writable, exceptional, 0)
        if not ready[0]:
            polled_empty.set()
            teardown_started.wait(timeout=5)
        return ready

    def join_after_finished(thread, *args, **kwargs):
        # The helper sets its finished event just before joining the reader.
        teardown_started.set()
        return real_join(thread, *args, **kwargs)

    monkeypatch.setattr(select, "select", select_with_teardown)
    monkeypatch.setattr(threading.Thread, "join", join_after_finished)
    with stand_in_terminal("") as (terminal, printed):
        assert polled_empty.wait(timeout=5)
        os.write(terminal, b"last terminal output")

    assert printed == b"last terminal output"


# Makes standard input the terminal of this session, so that /dev/tty opens it, then runs the command.
TAKE_TERMINAL = """
import fcntl, os, sys, termios
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
os.execvp(sys.argv[1], sys.argv[1:])
"""


def run_on_terminal(command, typed, *, env=None, limit=120, screen=False, before_wait=None):
    """Runs a command with a stand-in terminal as its standard input, and as its output for `screen`.

    With `screen="tee"` the output is a pipe, as in `command | tee log`, and /dev/tty is the terminal.

    If given, `before_wait` runs after launch and before the completion timeout starts.

    Returns its result and what it printed on the terminal. A command that is not done after `limit`
    seconds is ended with everything it started, and the test fails with the output so far.
    """
    piped = screen == "tee"
    screen = screen and not piped
    started = [sys.executable, "-I", "-c", TAKE_TERMINAL, *command] if piped else command
    with stand_in_terminal(typed) as (terminal, printed):
        child = subprocess.Popen(
            started,
            env=env,
            stdin=terminal,
            stdout=terminal if screen else subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        late = False
        try:
            if before_wait is not None:
                before_wait(child)
            stdout, stderr = child.communicate(timeout=limit)
        except subprocess.TimeoutExpired:
            late = True
            # The whole session: a process left behind would keep the pipes open.
            os.killpg(child.pid, signal.SIGKILL)
            stdout, stderr = child.communicate()
        except BaseException:
            os.killpg(child.pid, signal.SIGKILL)
            child.communicate()
            raise
    shown = printed.decode(errors="replace")
    stdout = shown if screen else stdout
    if late:
        pytest.fail(
            f"{command[0]} was not done after {limit} s. Its output so far:\n{stdout}{stderr}\n"
            f"On the terminal:\n{shown}"
        )
    return subprocess.CompletedProcess(command, child.returncode, stdout, stderr), shown


@pytest.mark.skipif(sys.platform == "win32", reason="pseudo-terminals are POSIX")
def test_a_child_that_fills_the_terminal_just_before_its_exit_ends():
    """More than any terminal buffer holds, with nobody else reading it (ragon-tracker#1234)."""
    lines = 20_000
    script = f"""
import os
os.write(1, b"done")
text = b"0123456789\\n" * {lines}
while text:
    text = text[os.write(0, text):]
"""
    result, shown = run_on_terminal([sys.executable, "-I", "-c", script], "y\n", limit=60)
    assert (result.returncode, result.stdout) == (0, "done"), result.stderr
    assert shown.count("0123456789") == lines


@pytest.mark.skipif(sys.platform == "win32", reason="pseudo-terminals are POSIX")
def test_a_child_that_never_ends_fails_the_test_with_its_output_so_far():
    """Also when the process that hangs is a grandchild that keeps the pipes open."""
    script = "echo on the pipe; echo on the terminal >&0; sleep 300 & echo ready >&2; wait"

    def wait_for_child(child):
        assert select.select([child.stderr], [], [], 30)[0], "the child did not reach its wait"
        assert child.stderr.readline() == "ready\n"

    started = time.monotonic()
    with pytest.raises(pytest.fail.Exception, match="not done after 2 s") as failure:
        run_on_terminal(["bash", "-c", script], "", limit=2, before_wait=wait_for_child)
    assert time.monotonic() - started < 60
    assert "on the pipe" in str(failure.value) and "on the terminal" in str(failure.value)


def run_install(
    home,
    server,
    *args,
    token=None,
    uname_m="aarch64",
    uname_r="6.11.0-1016-nvidia",
    gpu="Some Other GPU",
    pci=(),
    nvidia_smi=True,
    uname_s="Linux",
    env_extra=None,
    terminal_input=None,
    capture_terminal=False,
    screen=False,
    piped=False,
    installer=None,
    output_file=None,
):
    """Runs install.sh against a stand-in machine.

    It gets a `uname`, an `nvidia-smi` and a PCI bus that report the machine the test wants,
    whatever runs the tests (on a GB10 the real bus has the GB10's GPU on it), the
    stand-in root tools above, and no controlling terminal (its own session), unless
    `terminal_input` is given: then standard input is a pseudo-terminal that is fed that text.
    Set capture_terminal to include prompts written directly to the PTY in stdout, and screen to
    make the terminal the output too, for a command that asks only when it has both.
    """
    if sys.platform == "win32":
        pytest.skip(
            "install.sh is the Linux/macOS POSIX shell installer (Windows uses install.ps1)"
        )
    fake_bin = Path(home) / "fakebin"
    fake_bin.mkdir(exist_ok=True)
    # Without a driver nvidia-smi fails; it is never left out of the fake bin, where the real one
    # in /usr/bin would answer for this machine's GPU.
    tools = [
        (
            "uname",
            f'case "$1" in -s) echo {uname_s};; -m) echo {uname_m};; -r) echo {uname_r};; '
            f"-n) echo spark-test;; *) echo {uname_s};; esac",
        ),
        (
            "nvidia-smi",
            f'echo "{gpu}"' if nvidia_smi else 'echo "NVIDIA-SMI has failed" >&2; exit 9',
        ),
        *FAKE_TOOLS.items(),
    ]
    if sys.platform != "darwin" and uname_s == "Darwin":
        tools.append(("osascript", 'printf "%s\n" "$FAKE_DESKTOP_EXECUTABLE"'))
    for name, script in tools:
        (fake_bin / name).write_text(f"#!/bin/sh\n{script.strip()}\n", encoding="utf-8")
        (fake_bin / name).chmod(0o755)
    pci_dir = Path(home) / "fakepci"
    shutil.rmtree(pci_dir, ignore_errors=True)
    pci_dir.mkdir()
    for number, (vendor, device) in enumerate(pci):
        slot_name = f"0000-0{number}-00.0" if os.name == "nt" else f"0000:0{number}:00.0"
        slot = pci_dir / slot_name
        slot.mkdir()
        (slot / "vendor").write_text(vendor + "\n", encoding="utf-8")
        (slot / "device").write_text(device + "\n", encoding="utf-8")
    system_path = "/usr/bin:/bin:/usr/sbin:/sbin" if sys.platform == "darwin" else "/usr/bin:/bin"
    env = {
        "HOME": str(home),
        "PATH": f"{fake_bin}:{system_path}",
        "RAGON_MAC_PATH": f"{fake_bin}:{system_path}",
        "RAGON_PCI_DEVICES": str(pci_dir),
        "RAGON_RELEASE_API": server.url,
        "RAGON_RELEASE_REPO": "test/ragon",
        "RAGON_APP_DIR": str(Path(home) / "Applications"),
        "RAGON_LINGER_DIR": str(Path(home) / "linger"),
        # Not this machine's own kernel setting: a test that wants the restriction writes one.
        "RAGON_USERNS_SYSCTL": str(Path(home) / "no-userns-sysctl"),
        # Nor its network route and power supply: see `network_and_power`.
        "RAGON_NET_ROUTE": str(Path(home) / "no-route"),
        "RAGON_NET_CLASS": str(Path(home) / "no-net"),
        "RAGON_POWER_SUPPLY": str(Path(home) / "no-power"),
        **(env_extra or {}),
    }
    if token:
        env["GH_TOKEN"] = token
    if terminal_input is None:
        # A session of its own: no /dev/tty, as under `ssh host 'bash install.sh'`, whatever
        # terminal runs the tests.
        installer = installer or KEYS["installer"]
        command = ["bash", "-s", "--"] if piped else ["bash", str(installer)]
        return subprocess.run(
            [*command, *args],
            env=env,
            capture_output=True,
            text=True,
            **(
                {"input": installer.read_text(encoding="utf-8")}
                if piped
                else {"stdin": subprocess.DEVNULL}
            ),
            timeout=INSTALL_FIXTURE_TIMEOUT,
            check=False,
            start_new_session=True,
        )
    command = ["bash", str(KEYS["installer"]), *args]
    if output_file is not None:
        command = [
            "bash",
            "-c",
            'log=$1; shift; exec "$@" > "$log" 2>&1',
            "bash",
            str(output_file),
            *command,
        ]
        screen = "tee"  # Give the wrapper a controlling terminal before it redirects output.
    result, printed = run_on_terminal(
        command, terminal_input, env=env, limit=INSTALL_FIXTURE_TIMEOUT, screen=screen
    )
    if output_file is not None:
        result.stdout = output_file.read_text(encoding="utf-8")
    if capture_terminal:
        result.stdout += printed
    return result


def node_release(**kwargs):
    """A signed node release with binaries, a passing fit check and a wheel."""
    assets = binaries(signed=False, node_fit=True, **kwargs)
    assets["dreamference-9.9.9-py3-none-any.whl"] = b"a wheel"
    return sign(assets)


def logged(home, name):
    path = Path(home) / name
    return path.read_text(encoding="utf-8") if path.exists() else ""


@pytest.mark.skipif(sys.platform != "linux", reason="the update state mount uses Linux namespaces")
@pytest.mark.xfail(strict=True, reason="bug #4758: installer ignores the shared update lock")
def test_install_stops_before_a_download_when_the_shared_update_lock_is_held(
    tmp_path, release_server
):
    """Run the real installer with the system update directory mapped to a disposable directory."""
    import fcntl

    bwrap = shutil.which("bwrap")
    if not bwrap:
        pytest.skip("bubblewrap is required to isolate the system update directory")
    state = tmp_path / "update-state"
    state.mkdir()
    sandbox = [
        bwrap,
        "--ro-bind",
        "/",
        "/",
        "--bind",
        str(tmp_path),
        str(tmp_path),
        "--dev",
        "/dev",
        "--tmpfs",
        "/var/lib",
        "--bind",
        str(state),
        "/var/lib/ragon-update",
        "--",
    ]
    probe = subprocess.run([*sandbox, "/usr/bin/true"], capture_output=True, text=True, timeout=10)
    if probe.returncode:
        pytest.skip(f"cannot isolate the system update directory: {probe.stderr.strip()}")
    wrapper = tmp_path / "install-in-namespace.sh"
    wrapper.write_text(
        f'export TMPDIR="$HOME"\nexec {shlex.join([*sandbox, "bash", str(KEYS["installer"])])} "$@"\n',
        encoding="utf-8",
    )
    server = release_server(node_release())
    with (state / "update.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        result = run_install(
            tmp_path,
            server,
            "--role",
            "node",
            "--no-app",
            "--no-model",
            "--no-advertise",
            gpu="NVIDIA GB10",
            env_extra={"FAKE_GROUPS": "tester docker"},
            installer=wrapper,
        )

    output = result.stdout + result.stderr
    assert server.requests == [], output
    assert result.returncode != 0, output
    assert "another update or rollback is running" in output.lower(), output


def test_the_client_is_installed_from_the_release_checked_and_linked(tmp_path, release_server):
    server = release_server(binaries())
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    bin_dir = tmp_path / ".local/share/dreamference/ragon/bin"
    # `.install.lock` is the lock of the install and `ragon update`; it stays (tracker #2703).
    assert sorted(path.name for path in bin_dir.iterdir() if path.name != ".install.lock") == [
        "codex-code-mode-host",
        "ragon",
        "ragon-fetch",
        "ragon-search",
    ]
    for name in ("ragon", "ragon-search", "ragon-fetch"):
        link = tmp_path / ".local/bin" / name
        assert link.is_symlink() and str(link.readlink()) == str(bin_dir / name)
        assert (
            subprocess.run([str(link)], capture_output=True, text=True).stdout
            == f"{name} from the release\n"
        )
    # Codex finds its Code Mode host beside its own executable; it is not a command to type.
    assert not (tmp_path / ".local/bin/codex-code-mode-host").exists()
    assert "v9.9.9" in result.stdout and "role: client" in result.stdout
    assert "signed by Ragon's release key" in result.stdout
    # Nothing of the node: no virtualenv, no ragon-admin.
    assert not (tmp_path / ".local/share/dreamference/venv").exists()


@pytest.mark.parametrize(
    ("held", "asked"), [((), False), (("auth.json",), False), (("primary.json",), True)]
)
def test_the_primarys_ca_is_trusted_only_for_a_home_whose_record_names_a_primary(
    tmp_path, release_server, held, asked
):
    """A sign-in file without its record belongs to no primary: it reads as signed out."""
    folder = tmp_path / ".ragon"
    folder.mkdir()
    for name in held:
        (folder / name).write_text("{}", encoding="utf-8")
    launcher = b'#!/bin/sh\necho "$*" >> "$HOME/ragon.log"\n'
    server = release_server(binaries(launcher=launcher))
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    log = tmp_path / "ragon.log"
    called = log.read_text(encoding="utf-8") if log.exists() else ""
    assert ("node remote trust-ca" in called) is asked
    assert ("After ragon login, run: ragon node remote trust-ca" in result.stdout) is not asked


def test_the_link_folder_is_named_when_it_is_not_on_the_path(tmp_path, release_server):
    result = run_install(tmp_path, release_server(binaries()), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"{tmp_path / '.local/bin'} is not on your PATH" in result.stdout
    home = tmp_path / "on-path"
    home.mkdir()
    path = f"{home / 'fakebin'}:{home / '.local/bin'}:/usr/bin:/bin"
    result = run_install(
        home, release_server(binaries()), "--role", "client", env_extra={"PATH": path}
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "is not on your PATH" not in result.stdout


def test_the_path_hint_names_the_shell_profile_and_the_line_to_add(tmp_path, release_server):
    result = run_install(
        tmp_path,
        release_server(binaries()),
        "--role",
        "client",
        env_extra={"SHELL": "/bin/zsh"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    line = 'export PATH="$HOME/.local/bin:$PATH"'
    assert f"echo '{line}' >> ~/.zprofile" in result.stdout


def test_path_hint_parses_with_apostrophe_in_home(tmp_path, release_server):
    home = tmp_path / "tester's home"
    home.mkdir()
    result = run_install(
        home,
        release_server(mac_release()),
        "--role",
        "client",
        "--no-app",
        uname_s="Darwin",
        env_extra={"SHELL": "/bin/zsh"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    (hint,) = (
        line.strip() for line in result.stdout.splitlines() if line.endswith(">> ~/.zprofile")
    )
    env = {**os.environ, "HOME": str(home), "PATH": "/usr/bin:/bin"}
    written = subprocess.run(["sh", "-c", hint], env=env, capture_output=True, text=True)
    assert written.returncode == 0, written.stderr
    found = subprocess.run(
        ["sh", "-c", '. "$HOME/.zprofile"; command -v ragon'],
        env=env,
        capture_output=True,
        text=True,
    )
    assert found.returncode == 0, found.stderr
    assert found.stdout.strip() == str(home / ".local/bin/ragon")


def test_a_client_done_message_names_the_mac_node_and_a_next_step(tmp_path, release_server):
    result = run_install(tmp_path, release_server(binaries()), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "a Mac" in result.stdout and "--role node" in result.stdout
    assert "ragon login --primary <address>" in result.stdout
    assert "ragon node use" not in result.stdout


def test_a_release_with_the_code_index_installs_it_too(tmp_path, release_server):
    names = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
    result = run_install(tmp_path, release_server(binaries(names)), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon-code").is_symlink()


def test_an_old_release_without_the_optional_commands_still_installs(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(binaries(("ragon", "codex-code-mode-host"))), "--role", "client"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert not (tmp_path / ".local/bin/ragon-search").exists()


def test_the_signal_bridge_is_installed_beside_ragon_without_a_link(tmp_path, release_server):
    # `ragon signal …` and the automations scheduler find their sibling binaries beside ragon, as
    # Codex finds its Code Mode host (specs/DREAMFERENCE_SETUP.md §3.2).
    names = (
        "ragon",
        "codex-code-mode-host",
        "ragon-signal",
        "ragon-delegate",
        "ragon-automation-run-one",
        "ragon-automations",
    )
    result = run_install(tmp_path, release_server(binaries(names)), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    for name in names:
        assert (tmp_path / ".local/share/dreamference/ragon/bin" / name).is_file(), name
    assert not (tmp_path / ".local/bin/ragon-signal").exists()
    assert not (tmp_path / ".local/bin/ragon-automation-run-one").exists()
    assert not (tmp_path / ".local/bin/ragon-automations").exists()
    assert not (tmp_path / ".local/bin/codex-code-mode-host").exists()
    assert (tmp_path / ".local/bin/ragon-delegate").is_symlink()


def test_omitting_runner_archive_listed_in_signed_manifest_fails_without_partial_install(
    tmp_path, release_server
):
    names = (
        "ragon",
        "codex-code-mode-host",
        "ragon-signal",
        "ragon-automation-run-one",
    )
    assets = binaries(names)
    del assets[f"ragon-automation-run-one-{TARGET}.gz"]
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert f"missing ragon-automation-run-one-{TARGET}.gz" in result.stderr
    assert "nothing was installed" in result.stderr
    assert nothing_installed(tmp_path)

    # An existing client installation is not partially replaced when the signed runner archive is missing.
    existing = tmp_path / "existing"
    existing.mkdir()
    bin_dir = existing / ".local/share/dreamference/ragon/bin"
    bin_dir.mkdir(parents=True)
    (bin_dir / "ragon").write_text("#!/bin/sh\necho old-ragon\n", encoding="utf-8")
    result_existing = run_install(existing, release_server(assets), "--role", "client")
    assert result_existing.returncode == 1
    assert (bin_dir / "ragon").read_text(encoding="utf-8") == "#!/bin/sh\necho old-ragon\n"
    assert not (bin_dir / "ragon-automation-run-one").exists()


def test_corrupt_runner_archive_in_signed_release_fails_without_partial_install(
    tmp_path, release_server
):
    names = ("ragon", "codex-code-mode-host", "ragon-automation-run-one")
    assets = binaries(names, corrupt="ragon-automation-run-one")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert f"ragon-automation-run-one-{TARGET}.gz does not match its checksum" in result.stderr
    assert nothing_installed(tmp_path)


def test_omitting_automations_cli_archive_listed_in_signed_manifest_fails_without_partial_install(
    tmp_path, release_server
):
    names = (
        "ragon",
        "codex-code-mode-host",
        "ragon-automation-run-one",
        "ragon-automations",
    )
    assets = binaries(names)
    del assets[f"ragon-automations-{TARGET}.gz"]
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert f"missing ragon-automations-{TARGET}.gz" in result.stderr
    assert "nothing was installed" in result.stderr
    assert nothing_installed(tmp_path)


def test_corrupt_automations_cli_archive_in_signed_release_fails_without_partial_install(
    tmp_path, release_server
):
    names = ("ragon", "codex-code-mode-host", "ragon-automations")
    assets = binaries(names, corrupt="ragon-automations")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert f"ragon-automations-{TARGET}.gz does not match its checksum" in result.stderr
    assert nothing_installed(tmp_path)


def test_older_signed_release_manifest_without_runner_still_installs(tmp_path, release_server):
    names = ("ragon", "codex-code-mode-host", "ragon-signal")
    result = run_install(tmp_path, release_server(binaries(names)), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    bin_dir = tmp_path / ".local/share/dreamference/ragon/bin"
    assert (bin_dir / "ragon").is_file()
    assert (bin_dir / "ragon-signal").is_file()
    assert not (bin_dir / "ragon-automation-run-one").exists()
    assert not (bin_dir / "ragon-automations").exists()


@pytest.mark.parametrize(
    "repo, env_token, sent",
    [
        ("", None, None),  # the public repository: gh's login is not asked
        ("test/ragon", None, "Bearer from-gh"),  # a fork: a logged-in gh's token is used
        ("test/ragon", "from-env", "Bearer from-env"),  # GH_TOKEN wins over gh
    ],
    ids=["public", "fork", "env-token"],
)
def test_a_gh_login_is_used_only_for_a_fork(tmp_path, release_server, repo, env_token, sent):
    # A gh login carries far more access than reading a release (specs/DREAMFERENCE_SETUP.md §3.2).
    server = release_server(binaries())
    result = run_install(
        tmp_path,
        server,
        "--role",
        "client",
        token=env_token,
        env_extra={"RAGON_RELEASE_REPO": repo, "FAKE_GH_TOKEN": "from-gh"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert {auth for _, auth in server.requests} == {sent}
    assert (tmp_path / "gh.log").exists() == (sent == "Bearer from-gh")


def test_github_token_is_used_when_gh_token_is_not_set(tmp_path, release_server):
    # GitHub Actions sets GITHUB_TOKEN; with it, gh is not asked.
    server = release_server(binaries())
    result = run_install(
        tmp_path, server, "--role", "client", env_extra={"GITHUB_TOKEN": "from-actions"}
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert {auth for _, auth in server.requests} == {"Bearer from-actions"}
    assert not (tmp_path / "gh.log").exists()


def test_a_download_that_fails_its_checksum_installs_nothing(tmp_path, release_server):
    # The last archive is the tampered one: the ones before it passed, and must not be placed.
    result = run_install(
        tmp_path, release_server(binaries(corrupt="ragon-fetch")), "--role", "client"
    )
    assert result.returncode == 1
    assert "does not match its checksum" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/ragon").exists()
    assert not (tmp_path / ".local/bin").exists()


def test_a_binary_its_sums_file_does_not_list_installs_nothing(tmp_path, release_server):
    assets = binaries(signed=False)
    sums = f"ragon-{TARGET}.sha256sums"
    assets[sums] = b"".join(
        line + b"\n" for line in assets[sums].splitlines() if b"ragon-search" not in line
    )
    result = run_install(tmp_path, release_server(sign(assets)), "--role", "client")
    assert result.returncode == 1
    assert f"{sums} has no checksum for ragon-search-{TARGET}.gz" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_release_without_a_required_binary_installs_nothing(tmp_path, release_server):
    server = release_server(binaries(names=("ragon", "ragon-search", "ragon-fetch")))
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1
    assert f"release v9.9.9 is missing codex-code-mode-host-{TARGET}.gz." in result.stderr
    assert nothing_installed(tmp_path)


def test_sums_written_in_binary_mode_are_read(tmp_path, release_server):
    # `sha256sum --binary`, and shasum on a Mac, mark each file name with a `*`.
    assets = binaries(signed=False)
    sums = f"ragon-{TARGET}.sha256sums"
    assets[sums] = assets[sums].replace(b"  ", b" *")
    sign(assets)
    assets["SHA256SUMS"] = assets["SHA256SUMS"].replace(b"  ", b" *")
    assets["SHA256SUMS.sig"] = ssh_sign(assets["SHA256SUMS"])
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_symlink()


def test_a_machine_the_release_has_no_binaries_for_is_told_which_exist(tmp_path, release_server):
    result = run_install(tmp_path, release_server(binaries()), "--role", "client", uname_m="x86_64")
    assert result.returncode == 1
    assert "no binaries for x86_64-unknown-linux-gnu" in result.stderr
    assert TARGET in result.stderr


def test_a_private_repository_without_a_token_says_what_to_set(tmp_path, release_server):
    server = release_server(binaries(), need_token="s3cret")
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1
    assert "GH_TOKEN" in result.stderr and "private" in result.stderr
    # With the token the same release installs, and the token goes to the API and the assets.
    result = run_install(tmp_path, server, "--role", "client", token="s3cret")
    assert result.returncode == 0, result.stdout + result.stderr
    assert all(auth == "Bearer s3cret" for _, auth in server.requests[1:])


@pytest.mark.parametrize("indent", [2, None, 0], ids=["pretty", "compact", "newlines-only"])
def test_the_release_parses_whether_the_api_prints_it_pretty_or_compact(
    tmp_path, release_server, indent
):
    """Finds the tag and the assets when a proxy re-prints the API's answer as one line."""
    server = release_server(binaries(), tag="v0.9.2", indent=indent)
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Ragon v0.9.2" in result.stdout
    assert (
        "ragon from the release"
        in subprocess.run(
            [str(tmp_path / ".local/bin/ragon")], capture_output=True, text=True, check=False
        ).stdout
    )


def test_a_compact_answer_with_spaced_colons_still_has_its_tag(tmp_path, release_server):
    server = release_server(binaries(), tag="v0.9.2")
    base = server.document
    server.document = lambda port: re.sub(r'"\s*:\s*', '" :   ', json.dumps(json.loads(base(port))))
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "Ragon v0.9.2" in result.stdout


def test_a_rate_limited_api_is_named_not_reported_as_a_missing_tag(tmp_path, release_server):
    server = release_server(binaries(), rate_limited=True)
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1
    assert "rate limit" in result.stderr and "GH_TOKEN" in result.stderr
    assert "no tag" not in result.stderr


def test_an_answer_without_a_tag_installs_nothing(tmp_path, release_server):
    server = release_server(binaries())
    server.document = lambda port: FakeRelease.document(server, port).replace('"tag_name"', '"tag"')
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1 and "has no tag" in result.stderr
    assert nothing_installed(tmp_path)


@pytest.mark.parametrize("version", [("--version", "0.9.0"), ("--version=0.9.0",)])
def test_a_named_version_is_fetched_by_its_tag(tmp_path, release_server, version):
    server = release_server(binaries(), tag="v0.9.0")
    result = run_install(tmp_path, server, "--role", "client", *version)
    assert result.returncode == 0, result.stdout + result.stderr
    assert server.requests[0][0].endswith("/releases/tags/v0.9.0")


def test_a_real_file_on_the_path_is_left_alone(tmp_path, release_server):
    (tmp_path / ".local/bin").mkdir(parents=True)
    (tmp_path / ".local/bin/ragon").write_text("mine", encoding="utf-8")
    result = run_install(tmp_path, release_server(binaries()), "--role", "client")
    assert result.returncode == 0
    assert (tmp_path / ".local/bin/ragon").read_text(encoding="utf-8") == "mine"
    assert "is not a link; leaving it" in result.stdout


def test_reinstalling_replaces_the_binaries_in_place(tmp_path, release_server):
    assert run_install(tmp_path, release_server(binaries()), "--role", "client").returncode == 0
    assert run_install(tmp_path, release_server(binaries()), "--role", "client").returncode == 0
    bin_dir = tmp_path / ".local/share/dreamference/ragon/bin"
    hidden = {path.name for path in bin_dir.iterdir() if path.name.startswith(".")}
    assert hidden <= {".install.lock"}, "something staged was left"


def test_installing_again_ends_an_admin_update_that_could_not_be_undone(tmp_path, release_server):
    """#1305: Admin names this as the way out, so nothing may hold up the next update after it."""
    state = tmp_path / ".local/share/dreamference/admin"
    state.mkdir(parents=True)
    (state / "update-pending.json").write_text('{"installing": true}', encoding="utf-8")
    (state / "update-status.json").write_text("{}", encoding="utf-8")
    assert run_install(tmp_path, release_server(binaries()), "--role", "client").returncode == 0
    assert [path.name for path in state.iterdir()] == ["update-status.json"]


def test_an_unknown_role_is_refused_before_anything_is_downloaded(tmp_path, release_server):
    server = release_server(binaries())
    result = run_install(tmp_path, server, "--role", "server")
    assert result.returncode == 1 and "--role is client or node" in result.stderr
    assert server.requests == []


def test_an_unknown_argument_is_refused_before_anything_is_downloaded(tmp_path, release_server):
    server = release_server(binaries())
    result = run_install(tmp_path, server, "--roll", "client")
    assert result.returncode == 1 and "unknown argument: --roll" in result.stderr
    assert server.requests == []


def _a_small_m3_mac(home):
    """A stand-in sysctl for an Apple M3 Max with 32 GB, which the Mac node checks refuse on any host."""
    if os.name == "nt":
        pytest.skip("install.sh targets POSIX hosts (Linux/macOS); Windows uses install.ps1")
    fake_bin = Path(home) / "fakebin"
    fake_bin.mkdir(exist_ok=True)
    (fake_bin / "sysctl").write_text(
        "#!/bin/bash\n"
        'case "$*" in *brand_string*) echo "Apple M3 Max";; *arm64*) echo 1;;'
        " *memsize*) echo 34359738368;; *) exit 1;; esac\n"
    )
    (fake_bin / "sysctl").chmod(0o755)


def test_role_both_is_the_node(tmp_path, release_server):
    # A node is a client of itself too, so `both` is taken as the node: the Mac node checks run.
    _a_small_m3_mac(tmp_path)
    server = release_server(binaries(target="aarch64-apple-darwin", node_fit=True))
    result = run_install(tmp_path, server, "--role", "both", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 1 and "this Mac cannot be a Ragon node" in result.stderr
    assert server.requested_assets() == []


def test_the_machine_decides_the_role(tmp_path, release_server):
    # A GB10 gets the node (which then needs the release's wheel); anything else, the client.
    server = release_server(binaries(node_fit=True))
    assert "role: client" in run_install(tmp_path, server).stdout
    on_gb10 = run_install(tmp_path, server, gpu="NVIDIA GB10")
    assert "role: node" in on_gb10.stdout and "not a GB10" not in on_gb10.stdout
    assert (
        "role: client"
        in run_install(tmp_path, server, "--role", "client", gpu="NVIDIA GB10").stdout
    )
    assert (
        "role: client" in run_install(tmp_path, server, "--role=client", gpu="NVIDIA GB10").stdout
    )
    # An x86 machine with some NVIDIA GPU is not one.
    assert (
        "no binaries for x86_64"
        in run_install(tmp_path, server, uname_m="x86_64", gpu="NVIDIA GB10").stderr
    )


def test_a_gb10_without_a_driver_is_still_found_by_its_pci_id(tmp_path, release_server):
    # Every GB10 machine (DGX Spark, Acer, ASUS, Dell, Gigabyte, HP, Lenovo, MSI) has the same GPU,
    # 10de:2e12; on a fresh Ubuntu install there is no nvidia-smi to ask yet.
    server = release_server(binaries(node_fit=True))
    gb10 = [("0x10de", "0x22ce"), ("0x10de", "0x2e12")]
    assert "role: node" in run_install(tmp_path, server, nvidia_smi=False, pci=gb10).stdout
    # A driver that answers for another GPU is overruled by the bus only for the GB10's id.
    assert "role: node" in run_install(tmp_path, server, gpu="Some Other GPU", pci=gb10).stdout
    assert (
        "role: client"
        in run_install(
            tmp_path, server, nvidia_smi=False, pci=[("0x10de", "0x2e13"), ("0x8086", "0x2e12")]
        ).stdout
    )
    assert "role: client" in run_install(tmp_path, server, nvidia_smi=False).stdout


@pytest.mark.parametrize(
    "uname_s, uname_m, target",
    [
        ("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
        # Some systems name it amd64.
        ("Linux", "amd64", "x86_64-unknown-linux-gnu"),
        # macOS's uname says arm64 where the asset says aarch64.
        ("Darwin", "arm64", "aarch64-apple-darwin"),
        ("Darwin", "x86_64", "x86_64-apple-darwin"),
    ],
)
def test_a_laptop_that_is_not_a_gb10_gets_the_client_built_for_it(
    tmp_path, release_server, uname_s, uname_m, target
):
    # Intel/AMD Linux and both kinds of Mac are clients of a GB10 node: the same assets, named after
    # their own target, as `ragon update` names them (update.rs `target_for`).
    names = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")
    server = release_server(binaries(names, target=target))
    result = run_install(tmp_path, server, uname_s=uname_s, uname_m=uname_m, gpu="NVIDIA GB10")
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"for {target}, role: client" in result.stdout
    for name in ("ragon", "ragon-search", "ragon-fetch", "ragon-code"):
        link = tmp_path / ".local/bin" / name
        assert (
            subprocess.run([str(link)], capture_output=True, text=True).stdout
            == f"{name} from the release\n"
        )
    assert not (tmp_path / ".local/share/dreamference/venv").exists()


def test_a_mac_that_fails_the_node_checks_is_refused_before_the_release_is_asked(
    tmp_path, release_server
):
    # No opt-in variable since the node gate G1 passed (tests/test_install_mac_node.py has the rest):
    # the checks run first, and a refusal asks nothing of the release.
    _a_small_m3_mac(tmp_path)
    server = release_server(binaries(target="aarch64-apple-darwin", node_fit=True))
    result = run_install(tmp_path, server, "--role", "node", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 1
    assert "older Apple silicon needs at least 48 GB" in result.stdout + result.stderr
    assert "Nothing was installed." in result.stderr
    assert server.requested_assets() == []


@pytest.mark.parametrize(
    "uname_s, uname_m, said",
    [
        ("MINGW64_NT-10.0-26100", "x86_64", "on Windows use install.ps1"),
        ("Linux", "riscv64", "unsupported processor: riscv64"),
    ],
)
def test_a_system_or_processor_without_binaries_is_refused_before_anything_is_downloaded(
    tmp_path, release_server, uname_s, uname_m, said
):
    server = release_server(binaries())
    result = run_install(tmp_path, server, "--role", "client", uname_s=uname_s, uname_m=uname_m)
    assert result.returncode == 1 and said in result.stderr
    assert server.requests == []


# -- the desktop app on a Mac ------------------------------------------------------------------


def mac_release(target="aarch64-apple-darwin", listed=None):
    """A Mac client's release: its binaries and both dmgs that mac-preview.yml builds, signed."""
    assets = binaries(signed=False, target=target)
    for arch in ("arm64", "x64"):
        assets[f"Ragon-9.9.9-{arch}-preview.dmg"] = f"the {arch} app".encode()
    return sign(assets, listed=listed)


def linux_release(target=TARGET, deb="ragon_9.9.9_arm64.deb", listed=None):
    """A Linux client's release: its binaries and the .deb of the desktop job, signed."""
    assets = binaries(signed=False, target=target)
    assets[deb] = b"app 9.9.9 arm64"
    return sign(assets, listed=listed)


@pytest.mark.parametrize("mac", [False, True], ids=["linux", "macos"])
@pytest.mark.parametrize(
    "running",
    ["target", "unrelated", "closed"],
)
def test_desktop_install_defers_while_app_is_running(tmp_path, release_server, mac, running):
    if sys.platform == "darwin" and not mac and running == "target":
        pytest.skip("detecting the running Linux app requires /proc/<pid>/exe")
    install = tmp_path / ".local/share/dreamference/ragon"
    app = tmp_path / "Applications/Ragon.app" if mac else install / "app"
    rollback_name = ".Ragon.app.old" if mac else ".app.old"
    rollback = app.parent / rollback_name
    rollback.mkdir(parents=True)
    (rollback / "recovery").write_text("recovery copy", encoding="utf-8")
    app.mkdir()
    (app / "old").write_text("current copy", encoding="utf-8")
    record = install / "desktop-app"
    record.parent.mkdir(parents=True, exist_ok=True)
    old_record = f"path={app}\nversion=v1.0.0\n"
    record.write_text(old_record, encoding="utf-8")

    active_app = app if running == "target" else app.with_name(app.name + "-unrelated")
    active = active_app / ("Contents/MacOS/Ragon" if mac else "Ragon")
    child = None
    if running != "closed":
        active.parent.mkdir(parents=True, exist_ok=True)
        if sys.platform == "darwin":
            # Use an owned Mach-O that the linker can sign when it creates it.
            subprocess.run(
                ["/usr/bin/cc", "-x", "c", "-o", str(active), "-"],
                input="#include <unistd.h>\nint main(void) { sleep(90); return 0; }\n",
                text=True,
                check=True,
                capture_output=True,
            )
        else:
            shutil.copyfile(shutil.which("sleep") or "/bin/sleep", active)
            active.chmod(0o755)
        child = subprocess.Popen([str(active), "90"])
    try:
        assets = mac_release() if mac else linux_release()
        result = run_install(
            tmp_path,
            release_server(assets),
            "--role",
            "client",
            uname_s="Darwin" if mac else "Linux",
            env_extra={"FAKE_DESKTOP_EXECUTABLE": str(active)} if mac and child else None,
        )
        assert result.returncode == 0, result.stdout + result.stderr
        assert (tmp_path / ".local/bin/ragon").is_symlink()
        if child:
            assert child.poll() is None
        retry = "Close Ragon and rerun the installer"
        if running == "target":
            assert (app / "old").is_file(), "bug #5744: replaced the running application"
            assert (rollback / "recovery").read_text(encoding="utf-8") == "recovery copy"
            assert record.read_text(encoding="utf-8") == old_record
            assert result.stdout.count(retry) == 1
        else:
            assert not (app / "old").exists()
            assert record.read_text(encoding="utf-8") == f"path={app}\nversion=v9.9.9\n"
            assert retry not in result.stdout
    finally:
        if child and child.poll() is None:
            child.terminate()
            child.wait(timeout=5)


def asset_requested(server, name):
    return name in server.requested_assets()


@pytest.mark.parametrize(
    "uname_m, target, arch",
    [
        ("arm64", "aarch64-apple-darwin", "arm64"),
        ("x86_64", "x86_64-apple-darwin", "x64"),
    ],
)
def test_a_mac_gets_the_desktop_app_from_its_own_dmg_with_no_quarantine(
    tmp_path, release_server, uname_m, target, arch
):
    server = release_server(mac_release(target))
    result = run_install(tmp_path, server, uname_s="Darwin", uname_m=uname_m)
    assert result.returncode == 0, result.stdout + result.stderr
    app = tmp_path / "Applications/Ragon.app"
    assert (app / "Contents/Info.plist").read_text(encoding="utf-8") == f"the {arch} app"
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    other = "x64" if arch == "arm64" else "arm64"
    assert not asset_requested(server, f"Ragon-9.9.9-{other}-preview.dmg")
    attach = logged(tmp_path, "hdiutil.log").splitlines()[0]
    assert attach.startswith("hdiutil attach ") and f"-{arch}-preview.dmg" in attach
    for flag in ("-nobrowse", "-readonly", "-noautoopen", "-mountpoint"):
        assert flag in attach.split()
    assert "hdiutil detach" in logged(tmp_path, "hdiutil.log")
    # Downloaded with curl, nothing carries the mark; it is cleared anyway, never added.
    assert f"xattr -dr com.apple.quarantine {app}" in logged(tmp_path, "xattr.log")
    assert not (tmp_path / "Applications/.Ragon.app.new").exists()
    assert f"Installed the desktop app: {app}" in result.stdout
    # The record `ragon update` reads to update the app too (update.rs, APP_RECORD).
    record = tmp_path / ".local/share/dreamference/ragon/desktop-app"
    assert record.read_text(encoding="utf-8") == f"path={app}\nversion=v9.9.9\n"


def test_a_mac_gets_the_automations_runner_and_no_linux_sibling(tmp_path, release_server):
    names = ("ragon", "codex-code-mode-host", "ragon-automation-run-one", "ragon-automations")
    server = release_server(binaries(names, target="aarch64-apple-darwin"))
    result = run_install(tmp_path, server, "--no-app", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    installed = tmp_path / ".local/share/dreamference/ragon/bin"
    assert (installed / "ragon-automation-run-one").is_file()
    assert not (installed / "ragon-automations").exists()
    assert not (tmp_path / ".local/bin/ragon-automation-run-one").exists()


def test_mac_client_install_names_the_web_restart_commands(tmp_path, release_server):
    server = release_server(mac_release())
    result = run_install(
        tmp_path, server, "--role", "client", "--no-app", uname_s="Darwin", uname_m="arm64"
    )

    assert result.returncode == 0, result.stdout + result.stderr
    assert "ragon web stop" in result.stdout
    assert "ragon web start" in result.stdout
    assert "ai.dreamference.ragon-automations" in result.stdout


def test_running_it_again_replaces_the_app_in_place(tmp_path, release_server):
    stale = tmp_path / "Applications/Ragon.app/Contents"
    stale.mkdir(parents=True)
    (stale / "left-over").write_text("from the last release", encoding="utf-8")
    result = run_install(tmp_path, release_server(mac_release()), uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (stale / "Info.plist").read_text(encoding="utf-8") == "the arm64 app"
    assert not (stale / "left-over").exists()
    assert sorted(path.name for path in (tmp_path / "Applications").iterdir()) == ["Ragon.app"]


def test_a_dmg_that_fails_its_checksum_installs_nothing(tmp_path, release_server):
    server = release_server(mac_release(listed={"Ragon-9.9.9-arm64-preview.dmg": "0" * 64}))
    result = run_install(tmp_path, server, uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 1
    assert "Ragon-9.9.9-arm64-preview.dmg does not match its checksum" in result.stderr
    assert nothing_installed(tmp_path) and not (tmp_path / "Applications").exists()
    assert logged(tmp_path, "hdiutil.log") == ""


def test_no_app_installs_the_terminal_agent_alone(tmp_path, release_server):
    server = release_server(mac_release())
    result = run_install(tmp_path, server, "--no-app", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert not (tmp_path / "Applications").exists()
    assert not asset_requested(server, "Ragon-9.9.9-arm64-preview.dmg")
    assert not (tmp_path / ".local/share/dreamference/ragon/desktop-app").exists()


def test_a_release_without_a_mac_app_installs_the_terminal_agent(tmp_path, release_server):
    # A Mac build is optional in release.yml: its absence is said, and is no failure.
    result = run_install(
        tmp_path,
        release_server(binaries(target="aarch64-apple-darwin")),
        uname_s="Darwin",
        uname_m="arm64",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "carries no desktop app for this Mac" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()


def test_the_dmg_is_told_from_its_blockmap(tmp_path, release_server):
    # electron-builder writes a .dmg.blockmap beside each dmg, for updates; here it is listed first.
    assets = binaries(signed=False, target="aarch64-apple-darwin")
    assets["Ragon-9.9.9-arm64-preview.dmg.blockmap"] = b"the blockmap"
    assets["Ragon-9.9.9-arm64-preview.dmg"] = b"the arm64 app"
    result = run_install(tmp_path, release_server(sign(assets)), uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / "Applications/Ragon.app/Contents/Info.plist").read_text(
        encoding="utf-8"
    ) == "the arm64 app"


def test_a_dmg_with_no_sha256sums_to_check_it_against_is_left_out(tmp_path, release_server):
    # A release from before signing has no release-wide SHA256SUMS.
    assets = binaries(signed=False, target="aarch64-apple-darwin")
    assets["Ragon-0.8.1-arm64.dmg"] = b"the arm64 app"
    server = release_server(assets, tag="v0.8.1")
    result = run_install(tmp_path, server, "--version", "0.8.1", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (
        "has no SHA256SUMS to check Ragon-0.8.1-arm64.dmg against; the desktop app is left out."
        in result.stdout
    )
    assert (tmp_path / ".local/bin/ragon").is_symlink() and not (tmp_path / "Applications").exists()


def test_a_dmg_that_does_not_mount_leaves_the_terminal_agent_installed(tmp_path, release_server):
    result = run_install(
        tmp_path,
        release_server(mac_release()),
        uname_s="Darwin",
        uname_m="arm64",
        env_extra={"FAKE_HDIUTIL_FAIL": "1"},
    )
    assert result.returncode == 1, result.stdout + result.stderr
    assert "🎉 Done." not in result.stdout
    assert "the desktop app was not installed" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert not (tmp_path / "Applications/Ragon.app").exists()


def test_linux_never_downloads_the_mac_app(tmp_path, release_server):
    assets = binaries(signed=False)
    assets["Ragon-9.9.9-arm64-preview.dmg"] = b"the arm64 app"
    server = release_server(sign(assets))
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not asset_requested(server, "Ragon-9.9.9-arm64-preview.dmg")
    assert logged(tmp_path, "hdiutil.log") == ""


# -- the node, unattended -----------------------------------------------------------------------

UPGRADES = (
    "Inst dgx-dashboard [1.0] (1.1 NVIDIA DGX:noble [arm64])\n"
    "Inst nvidia-modprobe [580.65] (580.82 cuda-ubuntu2404-sbsa [arm64])\n"
    "Inst libc6 [2.39-0ubuntu8.4] (2.39-0ubuntu8.5 Ubuntu:24.04/noble-updates [arm64])\n"
)
FIRMWARE_JSON = """{
  "Devices" : [
    {
      "Name" : "UEFI Device Firmware",
      "DeviceId" : "4b9e",
      "Version" : "0.8.4",
      "Releases" : [
        {
          "Name" : "UEFI Firmware",
          "Version" : "0.9.1"
        }
      ]
    },
    {
      "Name" : "USB-C PD Controller",
      "Version" : "1.20",
      "Releases" : [
        {
          "Version" : "1.22"
        }
      ]
    }
  ]
}
"""


def fresh_gb10(home):
    """What a GX10 out of the box has: updates waiting, no python3-venv, not in the docker group."""
    (home / "upgrades").write_text(UPGRADES, encoding="utf-8")
    (home / "firmware.json").write_text(FIRMWARE_JSON, encoding="utf-8")
    return {"FAKE_NO_VENV": "1", "FAKE_GROUPS": "tester adm sudo"}


def test_a_taken_cluster_name_is_asked_for_again_or_named_as_a_step(tmp_path, release_server):
    """FRONTDOOR OP20: exit code 3 of `node door` is a name another machine has."""
    env = {"FAKE_NAME_TAKEN": "1", "FAKE_GROUPS": "tester docker"}
    server = release_server(node_release())
    asked = tmp_path / "asked"
    asked.mkdir()
    # First machine, then two names: a taken one is asked for again.
    result = run_install(
        asked, server, gpu="NVIDIA GB10", env_extra=env, terminal_input="1\nragon\noffice\n"
    )
    doors = [line for line in logged(asked, "admin.log").splitlines() if "node door" in line]
    assert doors == [
        "node door --install --yes",
        "node door --install --yes --name ragon",
        "node door --install --yes --name office",
    ], result.stdout + result.stderr
    assert "✅ the web page, sign-in and the models on one address, port 443" in result.stdout
    alone = tmp_path / "alone"
    alone.mkdir()
    result = run_install(alone, server, gpu="NVIDIA GB10", env_extra=env)
    doors = [line for line in logged(alone, "admin.log").splitlines() if "node door" in line]
    assert doors == ["node door --install --yes"]
    assert "--name <name>` takes another" in result.stdout
    assert result.returncode == 1
    left = tmp_path / "left"
    left.mkdir()
    result = run_install(left, server, gpu="NVIDIA GB10", env_extra=env, terminal_input="\n\n\n")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "\u26aa the cluster's name: the machine this one joins has it" in result.stdout
    # It is no first machine then: it is paired, and gets its model from its primary.
    assert "node request --installer" in logged(left, "admin.log")
    assert "model download" not in logged(left, "admin.log")


def test_an_update_settles_the_role_before_the_door_and_says_what_changed(tmp_path, release_server):
    """FRONTDOOR R56, R57: only for a machine that was set up before; the notice comes last."""
    server, env = release_server(node_release()), {"FAKE_GROUPS": "tester docker"}

    def update(code=0, **extra):
        (tmp_path / "admin.log").unlink(missing_ok=True)
        result = run_install(tmp_path, server, gpu="NVIDIA GB10", env_extra={**env, **extra})
        assert result.returncode == code, result.stdout + result.stderr
        asked = logged(tmp_path, "admin.log").splitlines()
        return result.stdout, [line for line in asked if line.startswith(("node door", "node up"))]

    said, asked = update()
    assert asked == ["node door --install --yes"] and "what the update changed" not in said
    said, asked = update()
    assert asked == ["node upgrade", "node door --install --yes", "node upgrade --notice"]
    summary = said.index("━━ Ragon")
    assert summary < said.index("what the update changed") < said.index("🎉 Done")
    # A machine that is no primary keeps working and opens no door.
    said, asked = update(FAKE_UPGRADE="4")
    assert asked == ["node upgrade", "node upgrade --notice"]
    assert "⚪ the cluster's door: not opened on this machine" in said
    # Its accounts could not be read: no door before the role is decided, and it says what to run.
    said, asked = update(1, FAKE_UPGRADE="5")
    assert asked == ["node upgrade", "node upgrade --notice"]
    assert "\u274c the update is not finished" in said and "ragon-admin node upgrade" in said
    # `node push` adds the machine to a cluster and settles its role itself.
    said, asked = update(RAGON_JOINS_CLUSTER="1")
    assert asked == ["node door --install --yes"] and "what the update changed" not in said
    # A join that was stopped before `node wait` goes on; the upgrade would make it a primary.
    folder = tmp_path / ".config/dreamference"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "joins-cluster").touch()
    (folder / "node-id").write_text("5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11\n", encoding="utf-8")
    said, asked = update()
    assert asked == [] and "what the update changed" not in said


def test_an_install_that_stopped_halfway_is_no_machine_that_was_set_up_before(
    tmp_path, release_server
):
    """It leaves `ragon-admin`; the next run is still the first one and tells of no change."""
    server, env = release_server(node_release()), {"FAKE_GROUPS": "tester docker"}

    def install(code, **extra):
        (tmp_path / "admin.log").unlink(missing_ok=True)
        result = run_install(tmp_path, server, gpu="NVIDIA GB10", env_extra={**env, **extra})
        assert (result.returncode != 0) == bool(code), result.stdout + result.stderr
        return "what the update changed" in result.stdout, logged(tmp_path, "admin.log")

    told, asked = install(1, FAKE_ADMIN_KILL="node id")
    assert (tmp_path / ".local/share/dreamference/venv/bin/ragon-admin").exists() and not told
    told, asked = install(0)
    assert not told and "node upgrade" not in asked
    told, asked = install(0)
    assert told and "node upgrade" in asked, "the finished machine is updated as any other"


@pytest.mark.parametrize("terminal", [None, "\n"])
def test_a_machine_that_node_push_adds_leaves_the_name_to_its_primary(
    tmp_path, release_server, terminal
):
    """The primary has the cluster's name, so the pushed install asks for none and succeeds."""
    line = next(
        row
        for row in node_push_session.INSTALL.splitlines()
        if '"$installer"' in row and "--role" in row
    )
    words = shlex.split(line.removesuffix("</dev/null"))
    at = words.index("bash")
    env = {"FAKE_NAME_TAKEN": "1", "FAKE_GROUPS": "tester docker"}
    env |= dict(word.split("=", 1) for word in words[:at])
    result = run_install(
        tmp_path,
        release_server(node_release()),
        *words[at + 2 :],
        gpu="NVIDIA GB10",
        env_extra=env,
        terminal_input=terminal,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    doors = [row for row in logged(tmp_path, "admin.log").splitlines() if "node door" in row]
    assert doors == ["node door --install --yes"]
    assert "Another name for this cluster" not in result.stdout
    assert "the machine this one joins has it" in result.stdout


WORDS = json.loads(
    (Path(__file__).resolve().parents[1] / "contracts/install-question.json").read_text("utf-8")
)
DOCKER_USER = {"FAKE_GROUPS": "tester docker"}


def admin_calls(home):
    """The `ragon-admin` commands of an install, without the look at the pairing switch."""
    rows = logged(home, "admin.log").splitlines()
    return [row for row in rows if row != "node features" and "had a terminal" not in row]


def test_the_question_has_the_words_every_installer_shows():
    script = KEYS["installer"].read_text(encoding="utf-8")
    shown = {
        "ASK_QUESTION": "question",
        "ASK_FIRST": "first",
        "ASK_FIRST_NOTE": "first_note",
        "ASK_JOIN": "join",
        "ASK_JOIN_NOTE": "join_note",
        "ASK_CHOOSE": "choose",
        "GROW_NOTE": "grow_note",
    }
    for name, key in shown.items():
        assert f'\n{name}="{WORDS[key]}"\n' in script
    assert WORDS["found"] == secondary_pairing.FOUND
    assert WORDS["none_found"] == secondary_pairing.NONE_FOUND
    assert WORDS["offer_first"] == secondary_pairing.OFFER_FIRST
    assert all(text.isascii() for text in WORDS.values()), "install.ps1 is ASCII"


@pytest.mark.parametrize("answer", ["1\n", "\n", "what\n1\n"])
def test_a_first_machine_shows_nothing_of_a_cluster_but_the_quiet_line(
    tmp_path, release_server, answer
):
    """FRONTDOOR R2, R3: today's install, one question, and one line at the end."""
    server = release_server(node_release())
    result = run_install(
        tmp_path, server, gpu="NVIDIA GB10", env_extra=DOCKER_USER, terminal_input=answer
    )
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert admin_calls(tmp_path) == [
        "host setup --yes",
        "node id",
        "node door --install --yes",
        "node enable --yes",
        "model download",
        "server start",
    ]
    assert out.count(WORDS["question"]) == 1
    assert out.rstrip().endswith(WORDS["grow_note"])
    _, _, rest = out.partition(WORDS["choose"])
    rest = rest.replace(FIRST_ADVICE, "")  # FRONTDOOR 2.1.1: the one line it is told of its role
    # The hint about the certificate for an unmodified Codex is older than the cluster, and stays.
    rest = "\n".join(line for line in rest.splitlines() if "trust-ca" not in line).lower()
    for word in ("cluster", "primary", "frontdoor", "pairing"):
        assert word not in rest, word
    assert not (tmp_path / ".config/dreamference/config.toml").exists()


# FRONTDOOR 2.1.1: what a machine that becomes the primary is told (#5572).
FIRST_ADVICE = (
    "The first node is the primary until an administrator moves it."
    " Choose a machine connected by cable that stays on."
)
ON_WIFI = "This machine is on Wi-Fi."
ON_BATTERY = "This machine is on battery."
ON_BOTH = "This machine is on Wi-Fi and on battery."
# As in /proc/net/route, whose addresses are hexadecimal; the last column but three is the metric.
ROUTES = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n"
DEFAULT_ROUTE = "{} 00000000 0100A8C0 {} 0 0 {} 00000000 0 0 0\n"
ONLY_LINUX = pytest.mark.skipif(
    sys.platform != "linux", reason="a primary is a Linux machine, looked at with Linux's tools"
)


def network_and_power(home, routes, supplies):
    """A machine's route table, its two adapters (eth0 wired, wlan0 Wi-Fi) and its power supplies."""
    root = Path(home) / "machine"
    (root / "net/eth0").mkdir(parents=True)
    (root / "net/wlan0/phy80211").mkdir(parents=True)
    (root / "power").mkdir()
    table = ROUTES + "wlan0 0000A8C0 00000000 0001 0 0 1 00FFFFFF 0 0 0\n"
    table += "".join(DEFAULT_ROUTE.format(*route) for route in routes)
    (root / "route").write_text(table, encoding="utf-8")
    for name, values in supplies.items():
        (root / "power" / name).mkdir()
        for key, value in values.items():
            (root / "power" / name / key).write_text(value + "\n", encoding="utf-8")
    return {
        **DOCKER_USER,
        "RAGON_NET_ROUTE": str(root / "route"),
        "RAGON_NET_CLASS": str(root / "net"),
        "RAGON_POWER_SUPPLY": str(root / "power"),
    }


WIRED = [("eth0", "0003", 100), ("wlan0", "0003", 600)]
WIFI = [("eth0", "0003", 700), ("wlan0", "0003", 600)]
MAINS = {
    "AC": {"type": "Mains", "online": "1"},
    "BAT0": {"type": "Battery", "status": "Discharging"},
}
UNPLUGGED = {
    "AC": {"type": "Mains", "online": "0"},
    "BAT0": {"type": "Battery", "status": "Discharging"},
}
# A mouse has a battery too, and a desktop may have no supply of its own in the list.
MOUSE = {"hid0": {"type": "Battery", "scope": "Device", "status": "Discharging"}}


@ONLY_LINUX
@pytest.mark.parametrize("terminal", ["1\n", None], ids=["asked", "unattended"])
@pytest.mark.parametrize(
    "routes, supplies, seen",
    [
        (WIRED, MAINS, None),
        (WIFI, MAINS, ON_WIFI),
        (WIRED, UNPLUGGED, ON_BATTERY),
        (WIFI, UNPLUGGED, ON_BOTH),
        (WIFI, MOUSE, ON_WIFI),
        # A route that is down or refuses is not the active one.
        ([("wlan0", "0002", 1), ("wlan0", "0201", 2), ("eth0", "0003", 100)], {}, None),
        ([], {}, None),
    ],
    ids=["cable", "wifi", "battery", "both", "mouse", "inactive", "unknown"],
)
def test_a_first_machine_is_advised_to_be_on_a_cable_and_to_stay_on(
    tmp_path, release_server, routes, supplies, seen, terminal
):
    """FRONTDOOR 2.1.1: once it is to be the first, before anything is changed; it changes nothing."""
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=network_and_power(tmp_path, routes, supplies),
        terminal_input=terminal,
    )
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    # Its door is what makes it the primary.
    assert "node door --install --yes" in admin_calls(tmp_path)
    assert out.count(FIRST_ADVICE) == 1, out
    assert [text for text in (ON_WIFI, ON_BATTERY, ON_BOTH) if text in out] == [seen] * bool(seen)
    assert out.count(WORDS["question"]) == (terminal is not None)
    if terminal is not None:
        # Not before the answer, which may be "Add to my cluster".
        assert out.index(WORDS["choose"]) < out.index(FIRST_ADVICE)
    # The first thing the installer does once the role is known is to look for updates.
    assert out.index(seen or FIRST_ADVICE) < out.index("Checking for system updates")


@ONLY_LINUX
@pytest.mark.parametrize("stuck", ["RAGON_NET_ROUTE", "RAGON_POWER_SUPPLY"])
def test_a_machine_that_does_not_say_how_it_is_connected_is_set_up_all_the_same(
    tmp_path, release_server, stuck
):
    """A file that never answers (a pipe nobody writes to) ends the look, never the setup."""
    env = network_and_power(tmp_path, WIFI, UNPLUGGED)
    pipe = Path(env[stuck])
    if stuck == "RAGON_POWER_SUPPLY":
        pipe = pipe / "AC/online"
    pipe.unlink()
    os.mkfifo(pipe)
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "node door --install --yes" in admin_calls(tmp_path)
    assert out.count(FIRST_ADVICE) == 1, out
    assert "This machine is on" not in out


@pytest.mark.parametrize("kind", ["client", "joins", "again"])
def test_only_a_first_machine_is_advised_on_its_network(tmp_path, release_server, kind):
    """FRONTDOOR 2.1.1: not a client, not a node somebody pairs, not one that was set up before."""
    env = network_and_power(tmp_path, WIFI, UNPLUGGED)
    args = ["--role", "client"] if kind == "client" else []
    if kind == "joins":
        env["RAGON_JOINS_CLUSTER"] = "1"
    if kind == "again":
        (tmp_path / ".config/dreamference").mkdir(parents=True)
        (tmp_path / ".config/dreamference/node-id").write_text("5f0c1f5e\n", encoding="utf-8")
    server = release_server(node_release())
    result = run_install(
        tmp_path, server, *args, gpu="NVIDIA GB10", env_extra=env, terminal_input="1\n"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "The first node is the primary" not in result.stdout
    assert "This machine is on" not in result.stdout


@pytest.mark.parametrize("request_code, paired", [("0", True), ("1", False), ("130", False)])
def test_add_to_my_cluster_requests_pairing_and_serves_nothing(
    tmp_path, release_server, request_code, paired
):
    server = release_server(node_release())
    result = run_install(
        tmp_path,
        server,
        gpu="NVIDIA GB10",
        env_extra={
            **network_and_power(tmp_path, WIFI, UNPLUGGED),
            "FAKE_REQUEST": request_code,
        },
        terminal_input="2\n",
    )
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    # FRONTDOOR 2.1.1: a machine that joins is not told what a first one should be.
    assert "The first node is the primary" not in out and "This machine is on" not in out
    # No door, no model and no server: the primary sends its model once the machine is paired.
    assert admin_calls(tmp_path) == [
        "host setup --yes",
        "node id",
        "node wait",
        "node enable --yes",
        "node request --installer",
    ]
    assert ("✅ added to the cluster" in out) is paired
    assert ("👉 not paired yet: run `ragon-admin node request`" in out) is not paired
    assert WORDS["grow_note"] not in out
    assert not (tmp_path / ".config/dreamference/config.toml").exists(), "on with no setting"


@pytest.mark.parametrize("stop_after_answer", [False, True], ids=["uninterrupted", "stopped"])
def test_add_to_my_cluster_with_no_primary_becomes_the_first_machine(
    tmp_path, release_server, stop_after_answer
):
    """The installer with the real `node request` and `node features`, and no node on the network."""
    server = release_server(node_release())
    package = Path(__file__).resolve().parents[1]
    real = f"PYTHONPATH={shlex.quote(str(package))} {shlex.quote(sys.executable)} -P -c"
    script = f"""#!/bin/sh
echo "$*" >> "$HOME/admin.log"
case "$1 $2" in
"node request")
    {real} 'from dreamference.cli import main; main()' "$@"
    code=$?
    if [ "$code" = 4 ] && [ "${{STOP_AFTER_ANSWER:-0}}" = 1 ]; then kill -TERM 0; fi
    exit "$code";;
"node features"|"node wait")
    {real} 'from dreamference.cli import main; main()' "$@";;
"node id") mkdir -p "$HOME/.config/dreamference"
    echo 5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11 | tee "$HOME/.config/dreamference/node-id";;
esac"""
    fake_bin = tmp_path / "fakebin"
    fake_bin.mkdir()
    (fake_bin / "avahi-browse").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    (fake_bin / "avahi-browse").chmod(0o755)
    result = run_install(
        tmp_path,
        server,
        gpu="NVIDIA GB10",
        env_extra={
            **DOCKER_USER,
            "FAKE_ADMIN_SCRIPT": script,
            "STOP_AFTER_ANSWER": str(int(stop_after_answer)),
        },
        terminal_input="2\ny\n",
        screen=True,
    )
    if stop_after_answer:
        assert result.returncode == -signal.SIGTERM, result.stdout + result.stderr
        assert "node request --installer" in admin_calls(tmp_path)
        assert "node door --install --yes" not in admin_calls(tmp_path)
        assert (tmp_path / ".config/dreamference/joins-cluster").exists()
        (tmp_path / "admin.log").unlink()
        again = run_install(
            tmp_path,
            server,
            gpu="NVIDIA GB10",
            env_extra={**DOCKER_USER, "FAKE_ADMIN_SCRIPT": script},
            terminal_input="\n",
            screen=True,
        )
        assert again.returncode == 0, again.stdout + again.stderr
        assert WORDS["offer_first"] not in again.stdout + again.stderr
        assert WORDS["question"] not in again.stdout
        assert 'Going on with "Add to my cluster"' not in again.stdout
        calls = admin_calls(tmp_path)
        assert "node request --installer" not in calls
        assert "node door --install --yes" in calls and "server start" in calls
        assert not (tmp_path / ".config/dreamference/joins-cluster").exists()
        return

    assert result.returncode == 0, result.stdout + result.stderr
    # Python writes the prompt of `input` to standard error.
    shown = result.stdout + result.stderr
    assert WORDS["none_found"] in shown and WORDS["offer_first"] in shown
    # `node wait` made it an unpaired node, which refuses to serve; the first machine is none.
    assert "waiting for a primary" not in result.stdout
    role = tmp_path / ".config/dreamference/node-advertise.json"
    assert json.loads(role.read_text(encoding="utf-8"))["unpaired"] is False
    calls = admin_calls(tmp_path)
    assert calls[calls.index("node request --installer") + 1 :] == [
        "node door --install --yes",
        "model download",
        "server start",
    ], result.stdout
    # FRONTDOOR 2.1.1: it is the first machine after all, so it is told now.
    assert result.stdout.count(FIRST_ADVICE) == 1
    assert result.stdout.index(WORDS["none_found"]) < result.stdout.index(FIRST_ADVICE)
    assert result.stdout.rstrip().endswith(WORDS["grow_note"])


@pytest.mark.parametrize("terminal", [None, "2\n"])
@pytest.mark.parametrize(
    "role, waiting",
    [
        (None, False),
        ({"unpaired": True}, True),
        # The setting stays in the file, and the role chosen later overrides it.
        ({"unpaired": True, "primary": "0f0e0d0c-1111-4222-8333-444455556666"}, False),
        ({"unpaired": True, "auth": "primary"}, False),
    ],
)
def test_a_machine_that_was_set_up_before_is_not_asked(
    tmp_path, release_server, role, waiting, terminal
):
    """An update keeps what the machine is: a node that waits for its primary goes on waiting."""
    folder = tmp_path / ".config/dreamference"
    folder.mkdir(parents=True)
    (folder / "node-id").write_text("5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11\n", encoding="utf-8")
    if role:
        text = json.dumps(role, indent=2) + "\n"
        (folder / "node-advertise.json").write_text(text, encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=DOCKER_USER,
        terminal_input=terminal,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert WORDS["question"] not in result.stdout and WORDS["grow_note"] not in result.stdout
    calls = admin_calls(tmp_path)
    assert ("server start" in calls) is not waiting
    assert ("node door --install --yes" in calls) is not waiting
    assert "node request --installer" not in calls
    assert not (folder / "config.toml").exists(), "an update turns no switch on"
    hint = "👉 not paired yet: run `ragon-admin node request` here, in a terminal"
    assert (hint in result.stdout) is waiting


def test_an_update_of_a_waiting_machine_with_the_switch_on_names_the_request(
    tmp_path, release_server
):
    folder = tmp_path / ".config/dreamference"
    folder.mkdir(parents=True)
    (folder / "node-id").write_text("5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11\n", encoding="utf-8")
    (folder / "node-advertise.json").write_text('{"unpaired": true}\n', encoding="utf-8")
    (folder / "config.toml").write_text("[features]\nnode_pairing_v2 = true\n", encoding="utf-8")
    server = release_server(node_release())
    result = run_install(
        tmp_path, server, gpu="NVIDIA GB10", env_extra=DOCKER_USER, terminal_input="2\n"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "👉 not paired yet: run `ragon-admin node request`" in result.stdout
    assert "node request --installer" not in admin_calls(tmp_path)


# Writes what the real commands write, and ends the whole installer in front of or after one of them.
STOPPING_ADMIN = """#!/bin/sh
stop() { [ "$1" = "${STOP_AT:-}" ] && { kill -TERM 0; sleep 5; }; }
echo "$*" >> "$HOME/admin.log"
folder="$HOME/.config/dreamference"
mkdir -p "$folder"
stop "before $1 $2"
case "$1 $2" in
"node id") echo 5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11 | tee "$folder/node-id";;
"node wait") echo '{"unpaired": true}' > "$folder/node-advertise.json";;
"node features")
    if grep -q '^node_pairing_v2 = false' "$folder/config.toml" 2>/dev/null; then
        echo '{"node_pairing_v2": false}'
    else
        echo '{"node_pairing_v2": true}'
    fi;;
"node request")
    [ "${FAKE_REQUEST:-0}" = 0 ] || exit "$FAKE_REQUEST"
    echo '{"unpaired": true, "primary": "0f0e0d0c-1111-4222-8333-444455556666"}' \\
        > "$folder/node-advertise.json";;
esac
stop "after $1 $2"
exit 0"""


@pytest.mark.parametrize(
    "stop_at",
    [
        "before host setup",
        "after node id",
        "after node wait",
        "after node enable",
        "before node request",
        "after node request",
    ],
)
def test_a_stopped_add_to_my_cluster_goes_on_when_it_is_run_again(
    tmp_path, release_server, stop_at
):
    """It never turns into a first machine, and a machine that was paired is not paired again."""
    server = release_server(node_release())
    env = {**DOCKER_USER, "FAKE_ADMIN_SCRIPT": STOPPING_ADMIN}
    marker = tmp_path / ".config/dreamference/joins-cluster"

    def install(**extra):
        (tmp_path / "admin.log").unlink(missing_ok=True)
        return run_install(
            tmp_path, server, gpu="NVIDIA GB10", env_extra={**env, **extra}, terminal_input="2\n"
        )

    stopped = install(STOP_AT=stop_at)
    assert stopped.returncode != 0 and marker.exists(), stopped.stdout + stopped.stderr
    paired = stop_at == "after node request"
    again = install()
    assert again.returncode == 0, again.stdout + again.stderr
    assert WORDS["question"] not in again.stdout
    calls = admin_calls(tmp_path)
    if not paired:
        assert "model download" not in calls and "server start" not in calls
        assert not [call for call in calls if call.startswith("node door")]
        assert calls.index("node wait") < calls.index("node request --installer")
        assert "✅ added to the cluster" in again.stdout
    assert ("node request --installer" in calls) is not paired
    assert not marker.exists()


@pytest.mark.parametrize("code", ["0", "4"])
def test_add_to_my_cluster_works_on_a_machine_kept_off_the_network(tmp_path, release_server, code):
    """Tracker #1455: here --no-advertise leaves out the advert only, so the request has its id."""
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--no-advertise",
        gpu="NVIDIA GB10",
        env_extra={**DOCKER_USER, "FAKE_ADMIN_SCRIPT": STOPPING_ADMIN, "FAKE_REQUEST": code},
        terminal_input="2\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    calls = admin_calls(tmp_path)
    assert calls.index("node id") < calls.index("node request --installer")
    assert not [call for call in calls if call.startswith("node enable")]
    assert ("server start" in calls) == (code == "4")
    assert not (tmp_path / ".config/dreamference/joins-cluster").exists()


def test_a_stopped_add_to_my_cluster_can_still_become_the_first_machine(tmp_path, release_server):
    server = release_server(node_release())
    env = {**DOCKER_USER, "FAKE_ADMIN_SCRIPT": STOPPING_ADMIN}
    marker = tmp_path / ".config/dreamference/joins-cluster"
    for extra in ({"STOP_AT": "after node id"}, {"FAKE_REQUEST": "4"}):
        (tmp_path / "admin.log").unlink(missing_ok=True)
        assert marker.exists() is ("FAKE_REQUEST" in extra)
        result = run_install(
            tmp_path, server, gpu="NVIDIA GB10", env_extra={**env, **extra}, terminal_input="2\n"
        )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "server start" in admin_calls(tmp_path)
    assert not marker.exists()


def test_a_stopped_add_to_my_cluster_without_a_terminal_names_a_command_that_works(
    tmp_path, release_server
):
    server = release_server(node_release())
    env = {**DOCKER_USER, "FAKE_ADMIN_SCRIPT": STOPPING_ADMIN}
    stop = {**env, "STOP_AT": "after node wait"}
    run_install(tmp_path, server, gpu="NVIDIA GB10", env_extra=stop, terminal_input="2\n")
    result = run_install(tmp_path, server, gpu="NVIDIA GB10", env_extra=env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "👉 not paired yet: run `ragon-admin node request` here, in a terminal" in result.stdout
    assert not (tmp_path / ".config/dreamference/config.toml").exists(), "on with no setting"
    assert (tmp_path / ".config/dreamference/joins-cluster").exists()


def test_new_node_with_terminal_input_and_output_to_a_file_takes_the_default(
    tmp_path, release_server
):
    """A regular output file with terminal input must not hide an interactive question."""
    (tmp_path / "upgrades").write_text(UPGRADES, encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--role",
        "node",
        gpu="NVIDIA GB10",
        env_extra=DOCKER_USER,
        terminal_input="y\n2\n",
        output_file=tmp_path / "redirected.log",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert WORDS["question"] not in result.stdout
    assert "System updates available:" in result.stdout
    assert "Install them after Ragon" not in result.stdout
    assert "System updates skipped because output goes to a file." in result.stdout
    assert "-y full-upgrade" not in logged(tmp_path, "sudo.log")
    calls = admin_calls(tmp_path)
    assert "node request --installer" not in calls
    assert "node door --install --yes" in calls and "server start" in calls


def test_taken_cluster_name_with_output_to_a_file_is_reported_without_prompt(
    tmp_path, release_server
):
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra={**DOCKER_USER, "FAKE_NAME_TAKEN": "1"},
        terminal_input="office\n",
        output_file=tmp_path / "redirected.log",
    )
    assert "Another name for this cluster" not in result.stdout
    assert result.returncode == 1, result.stdout + result.stderr
    assert "--name <name>` takes another" in result.stdout
    doors = [call for call in admin_calls(tmp_path) if call.startswith("node door")]
    assert doors == ["node door --install --yes"]
    assert "node request --installer" not in admin_calls(tmp_path)


@pytest.mark.skipif(sys.platform != "linux", reason="the question is the Linux installer's")
def test_the_request_has_the_terminal_when_the_output_goes_to_tee(tmp_path, release_server):
    """`install.sh | tee log`: `node request` refuses unless its input and output are a terminal."""
    script = STOPPING_ADMIN.replace(
        '"node request")',
        '"node request")\n    [ -t 0 ] && [ -t 1 ] || exit 1\n    echo the list of primaries',
    )
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra={**DOCKER_USER, "FAKE_ADMIN_SCRIPT": script},
        terminal_input="2\n",
        screen="tee",
        capture_terminal=True,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "✅ added to the cluster" in result.stdout
    assert "the list of primaries" in result.stdout


@pytest.mark.parametrize(
    "settings, asks",
    [
        ("[features]\nother = 1\n[night]\n", True),
        ("model = 'x'\n", True),
        ("[features]\nnode_pairing_v2 = false\n", False),
    ],
)
def test_the_installer_leaves_the_settings_and_honours_the_opt_out(
    tmp_path, release_server, settings, asks
):
    folder = tmp_path / ".config/dreamference"
    folder.mkdir(parents=True)
    (folder / "config.toml").write_text(settings, encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=DOCKER_USER,
        terminal_input="2\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert (folder / "config.toml").read_text(encoding="utf-8") == settings
    assert ("node request --installer" in admin_calls(tmp_path)) is asks
    assert ("node pairing is off in" in result.stdout) is not asks


def test_pairing_does_not_depend_on_an_installer_config_edit(tmp_path, release_server):
    config = tmp_path / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    before = b"[features]\nother = 1\n[night]\n"
    config.write_bytes(before)
    tools = tmp_path / "fakebin"
    tools.mkdir()
    cat = tools / "cat"
    cat.write_text(
        '#!/bin/sh\ncase "$1" in */config.after) exit 1;; esac\nexec /bin/cat "$@"\n',
        encoding="utf-8",
    )
    cat.chmod(0o755)
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=DOCKER_USER,
        terminal_input="2\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "node request --installer" in admin_calls(tmp_path)
    assert config.read_bytes() == before


def test_a_client_install_asks_nothing_and_serves_nothing(tmp_path, release_server):
    """FRONTDOOR R1: also on a machine that could be a node."""
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--role",
        "client",
        gpu="NVIDIA GB10",
        terminal_input="2\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert WORDS["question"] not in result.stdout
    assert logged(tmp_path, "admin.log") == "" and logged(tmp_path, "sudo.log") == ""
    assert not (tmp_path / ".local/share/dreamference/venv").exists()
    assert not (tmp_path / ".config/dreamference/node-id").exists()


def test_a_fresh_gb10_with_no_terminal_gets_every_step_and_asks_nothing(tmp_path, release_server):
    # Installing on a fresh GB10 over ssh: with no terminal, host setup and
    # advertising were silently left out, lingering was never turned on, and a missing
    # python3-venv stopped the script. Now a sudo that needs no password means no interaction.
    env = fresh_gb10(tmp_path)
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    admin = logged(tmp_path, "admin.log").splitlines()
    assert admin == [
        "host setup --yes",
        "node id",
        "node door --install --yes",
        "node enable --yes",
        "model download",
        "server start",
    ]
    root = logged(tmp_path, "sudo.log")
    assert "apt-get -o DPkg::Lock::Timeout=600 install -y python3-venv" in root
    assert "usermod -aG docker tester" in root and "loginctl enable-linger tester" in root
    assert (tmp_path / "linger" / "tester").exists()
    # This login predates the group, so Docker is reached through sg (the model, not the rest).
    assert "server start" in logged(tmp_path, "sg.log") and "node enable" not in logged(
        tmp_path, "sg.log"
    )
    # Updates are listed, never installed, with no terminal; phased ones never reach the list.
    assert "-y full-upgrade" not in logged(tmp_path, "apt.log") and "update -y" not in logged(
        tmp_path, "fwupd.log"
    )
    assert "available, not installed" in out and "dgx-dashboard nvidia-modprobe" in out
    assert (
        "sudo apt-get update && sudo apt-get full-upgrade" in out and "sudo fwupdmgr update" in out
    )
    assert (
        "USB-C PD Controller: 1.20 -> 1.22" in out and "UEFI Device Firmware: 0.8.4 -> 0.9.1" in out
    )
    for line in (
        "python3-venv installed",
        "host settings applied",
        "docker group: tester added",
        "lingering turned on",
        "advertised on the local network",
        "default model downloaded",
        "model server started",
    ):
        assert f"✅ {line}" in out, line
    assert "skipped" not in out.lower() and "❌" not in out and "[y/N]" not in out
    logs = list((tmp_path / ".local/state/dreamference").glob("install-*.log"))
    assert len(logs) == 1 and str(logs[0]) in out


def test_no_terminal_and_a_sudo_that_wants_a_password_stops_before_anything(
    tmp_path, release_server
):
    server = release_server(node_release())
    result = run_install(tmp_path, server, gpu="NVIDIA GB10", env_extra={"FAKE_SUDO": "password"})
    assert result.returncode == 1
    assert "no terminal" in result.stderr and "bash install.sh" in result.stderr
    # Only the fit preflight reads release metadata. No install payload was downloaded.
    assert server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS", "fit.sh"]
    assert not (tmp_path / ".local/share/dreamference").exists()


def test_the_terminal_is_read_while_the_installer_runs(tmp_path, release_server, monkeypatch):
    # More than a pseudo-terminal buffers: unread, the installer blocks here (Linux) or at its exit (macOS).
    talker = tmp_path / "talker.sh"
    talker.write_text(
        'read -r answer\nfor i in $(seq 3000); do echo "line $i for $answer, sixty characters or so" >&0; done\n'
        "echo finished\n"
    )
    monkeypatch.setitem(KEYS, "installer", talker)
    result = run_install(
        tmp_path, release_server(node_release()), terminal_input="me\n", capture_terminal=True
    )
    assert result.returncode == 0, result.stderr
    lines = result.stdout.splitlines()
    assert lines[0] == "finished"
    assert lines[1:] == [f"line {i} for me, sixty characters or so" for i in range(1, 3001)]


def test_a_wrong_password_at_the_terminal_stops_before_anything(tmp_path, release_server):
    server = release_server(node_release())
    result = run_install(
        tmp_path,
        server,
        gpu="NVIDIA GB10",
        env_extra={"FAKE_SUDO": "password"},
        terminal_input="1\nwrong\n",
    )
    assert result.returncode == 1
    assert "sudo did not accept the password; nothing was changed." in result.stderr
    assert (
        server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS", "fit.sh"]
        and logged(tmp_path, "sudo.log") == ""
    )


def test_at_a_terminal_the_password_and_the_updates_are_asked_once_at_the_start(
    tmp_path, release_server
):
    env = {**fresh_gb10(tmp_path), "FAKE_SUDO": "password"}
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=env,
        terminal_input="1\nsecret\ny\n",
    )
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert result.stderr.count("[sudo] password") == 1 and out.count("[y/N]") == 1
    root = logged(tmp_path, "sudo.log")
    assert (
        "env DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 -o Dpkg::Options::=--force-confdef "
        "-o Dpkg::Options::=--force-confold -y full-upgrade"
    ) in root
    assert "fwupdmgr update -y --no-reboot-check" in root
    # After everything else, and never a reboot: the summary says when.
    assert root.index("loginctl") < root.index("full-upgrade")
    assert "reboot" not in logged(tmp_path, "admin.log") and "sudo reboot" in out
    assert "✅ system packages upgraded (3)" in out and "✅ firmware staged" in out
    # Every command after the password ran with sudo -n, which never asks.
    assert logged(tmp_path, "sudo-could-ask.log") == ""
    # No ragon-admin ever had the terminal, so none of them could have asked anything.
    assert "terminal" not in logged(tmp_path, "admin.log")


@pytest.mark.parametrize(
    "failing, reboot",
    [(("apt-fail", "fwupd-fail"), False), (("apt-fail",), True), (("fwupd-fail",), True)],
)
def test_the_reboot_is_asked_for_only_when_an_update_went_in(
    tmp_path, release_server, failing, reboot
):
    # Both updates failing used to end with "Reboot now to finish the updates" all the same.
    env = {**fresh_gb10(tmp_path), "FAKE_SUDO": "password"}
    for name in failing:
        (tmp_path / name).write_text("", encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=env,
        terminal_input="1\nsecret\ny\n",
    )
    out = result.stdout
    assert result.returncode == 1, out + result.stderr
    for name in failing:
        assert {"apt-fail": "❌ system packages", "fwupd-fail": "❌ firmware"}[name] in out
    assert ("sudo reboot" in out) == reboot, out


def test_the_update_question_defaults_to_no(tmp_path, release_server):
    env = {**fresh_gb10(tmp_path), "FAKE_SUDO": "password"}
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra=env,
        terminal_input="1\nsecret\n\n",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "-y full-upgrade" not in logged(tmp_path, "sudo.log")
    assert "available, not installed" in result.stdout


def test_failed_apt_simulation_does_not_report_no_system_updates(tmp_path, release_server):
    diagnostic = "E: Unable to correct problems, you have held broken packages."
    (tmp_path / "apt-simulation-error").write_text(diagnostic + "\n", encoding="utf-8")
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10")
    output = result.stdout + result.stderr
    assert "apt-get -o DPkg::Lock::Timeout=300 -qq update" in logged(tmp_path, "apt.log")
    assert "apt-get -s -o Debug::NoLocking=1 full-upgrade" in logged(tmp_path, "apt.log")
    assert "get-updates" in logged(tmp_path, "fwupd.log")
    assert "No system updates." not in output, output
    assert diagnostic in output, output


@pytest.mark.parametrize("packages_available", [False, True])
def test_failed_firmware_query_is_reported_as_unknown(tmp_path, release_server, packages_available):
    diagnostic = "Failed to connect to the firmware service"
    (tmp_path / "firmware-query-error").write_text(diagnostic + "\n", encoding="utf-8")
    if packages_available:
        (tmp_path / "upgrades").write_text("Inst example [1] (2)\n", encoding="utf-8")

    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10")
    output = result.stdout + result.stderr
    assert "get-updates --json" in logged(tmp_path, "fwupd.log")
    assert "No system updates." not in output, output
    if packages_available:
        assert "System updates available: 1 package(s); firmware updates unknown." in output
    assert diagnostic in result.stderr, output
    assert result.returncode == 1, output


def test_firmware_query_with_nothing_to_do_reports_no_system_updates(tmp_path, release_server):
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10")
    output = result.stdout + result.stderr
    assert "get-updates --json" in logged(tmp_path, "fwupd.log")
    assert result.returncode == 0, output
    assert "No system updates." in output, output


def test_firmware_updates_alone_are_listed_too(tmp_path, release_server):
    # A machine whose packages are all current can still have firmware waiting.
    env = fresh_gb10(tmp_path)
    (tmp_path / "upgrades").unlink()
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "System updates available: 0 package(s), 2 firmware update(s)." in out
    assert "available, not installed: 2 firmware update(s); install: sudo fwupdmgr refresh" in out


def test_a_cuda_package_is_named_among_nvidias_updates(tmp_path, release_server):
    env = fresh_gb10(tmp_path)
    (tmp_path / "upgrades").write_text(
        "Inst cuda-compat-13-0 [13.0.1-1] (13.0.2-1 cuda-ubuntu2404-sbsa [arm64])\n"
        "Inst libc6 [2.39-0ubuntu8.4] (2.39-0ubuntu8.5 Ubuntu:24.04/noble-updates [arm64])\n",
        encoding="utf-8",
    )
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "NVIDIA (DGX, CUDA, driver): cuda-compat-13-0\n" in result.stdout


def test_a_device_with_several_newer_firmware_releases_is_one_update(tmp_path, release_server):
    # fwupd lists every newer release of a device; `fwupdmgr update` installs one of them.
    env = fresh_gb10(tmp_path)
    one = '          "Version" : "1.22"\n        }\n'
    two = '          "Version" : "1.22"\n        },\n        {\n          "Version" : "1.21"\n        }\n'
    assert one in FIRMWARE_JSON
    (tmp_path / "firmware.json").write_text(FIRMWARE_JSON.replace(one, two), encoding="utf-8")
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "2 firmware update(s)" in out and out.count("USB-C PD Controller:") == 1


def test_a_failed_step_is_named_in_the_summary_and_the_exit_code(tmp_path, release_server):
    (tmp_path / "groups-db").write_text("tester docker\n", encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release()),
        gpu="NVIDIA GB10",
        env_extra={"FAKE_ADMIN_FAIL": "server start,host setup", "FAKE_GROUPS": "tester docker"},
    )
    out = result.stdout
    assert result.returncode == 1
    assert "❌ model server: `ragon-admin server start` failed, see" in out
    assert "❌ host settings" in out and "✅ advertised on the local network" in out
    assert "docker group: tester is in it" in out and not logged(tmp_path, "sg.log")


def test_a_hangup_does_not_stop_the_node_install_halfway(tmp_path, release_server):
    # From the virtualenv on, an ssh session that drops leaves the install to run to its summary.
    env = {**fresh_gb10(tmp_path), "FAKE_ADMIN_HANGUP": "host setup"}
    result = run_install(tmp_path, release_server(node_release()), gpu="NVIDIA GB10", env_extra=env)
    assert result.returncode == 0, result.stdout + result.stderr
    assert logged(tmp_path, "admin.log").splitlines()[-1] == "server start"
    assert "✅ model server started" in result.stdout


def test_opt_outs_are_said_as_such_and_need_no_root(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(node_release()), "--no-advertise", gpu="NVIDIA GB10"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "node enable" not in logged(tmp_path, "admin.log")
    assert "⚪ advertising: --no-advertise" in result.stdout
    assert (
        "🎉 Done. `ragon` is the terminal agent." in result.stdout
        and "other computers" not in result.stdout
    )
    # What `node provision` runs: no root at all, so no password and no update check, and no model.
    home = tmp_path / "provisioned"
    home.mkdir()
    result = run_install(
        home,
        release_server(node_release()),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
        env_extra={"FAKE_SUDO": "password"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert logged(home, "sudo.log") == "" and logged(home, "apt.log") == ""
    assert logged(home, "admin.log").splitlines() == ["node id"]
    assert "skipped" not in result.stdout.lower()


def test_without_host_setup_python3_venv_is_installed_only_by_a_sudo_that_asks_nothing(
    tmp_path, release_server
):
    # What `node provision` runs, with no terminal: a sudo that wants a password is not asked,
    # and the missing python3-venv is named instead.
    env = {"FAKE_NO_VENV": "1", "FAKE_SUDO": "password"}
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
        env_extra=env,
    )
    assert result.returncode == 1
    assert "install python3-venv (sudo apt install python3-venv)" in result.stderr
    assert logged(tmp_path, "apt.log") == ""


WITH_DOCS = (
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-docs",
)


def test_a_node_installs_the_file_index_and_what_it_loads(tmp_path, release_server):
    # ragon-docs is a binary of the release; its PDFium, ONNX Runtime and model (about 320 MB)
    # come from `ragon-admin docs setup`, before the main model.
    (tmp_path / "groups-db").write_text("tester docker\n", encoding="utf-8")
    result = run_install(
        tmp_path,
        release_server(node_release(names=WITH_DOCS)),
        gpu="NVIDIA GB10",
        env_extra={"FAKE_GROUPS": "tester docker"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon-docs").is_symlink()
    admin = logged(tmp_path, "admin.log").splitlines()
    assert admin == [
        "host setup --yes",
        "node id",
        "node door --install --yes",
        "node enable --yes",
        "docs setup",
        "model download",
        "server start",
    ]
    assert (
        "✅ local file index: PDFium, ONNX Runtime and its embedding model installed"
        in result.stdout
    )
    # A failed download is a failed step, named, and the rest goes on.
    home = tmp_path / "failing"
    home.mkdir()
    (home / "groups-db").write_text("tester docker\n", encoding="utf-8")
    result = run_install(
        home,
        release_server(node_release(names=WITH_DOCS)),
        gpu="NVIDIA GB10",
        env_extra={"FAKE_GROUPS": "tester docker", "FAKE_ADMIN_FAIL": "docs setup"},
    )
    assert result.returncode == 1
    assert "❌ local file index: `ragon-admin docs setup` failed, see" in result.stdout
    assert "server start" in logged(home, "admin.log")
    # --no-model (node provision) leaves it to `ragon-admin docs setup`, and says so.
    home = tmp_path / "provisioned"
    home.mkdir()
    result = run_install(
        home,
        release_server(node_release(names=WITH_DOCS)),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert logged(home, "admin.log").splitlines() == ["node id"]
    assert "⚪ local file index: --no-model" in result.stdout


def test_a_mac_never_asks_for_the_file_index(tmp_path, release_server):
    server = release_server(binaries(WITH_DOCS, target="aarch64-apple-darwin"))
    result = run_install(tmp_path, server, "--role", "client", uname_s="Darwin", uname_m="arm64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not any("ragon-docs" in request for request in server.requests)
    assert not (tmp_path / ".local/bin/ragon-docs").exists()


def test_a_client_needs_no_root(tmp_path, release_server):
    result = run_install(
        tmp_path,
        release_server(binaries()),
        "--role",
        "client",
        env_extra={"FAKE_SUDO": "password"},
    )
    assert (
        result.returncode == 0
        and logged(tmp_path, "sudo.log") == ""
        and logged(tmp_path, "apt.log") == ""
    )


def test_a_node_reinstalls_a_wheel_of_the_same_version(tmp_path, release_server):
    # `node provision` reinstalls whenever the bundle differs, and a bundle of a checkout carries
    # setup.py's version, the one already installed: `pip install --upgrade` alone keeps the old
    # code then ("is already installed with the same version"), so the wheel itself is forced.
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    pip = [
        line.split()
        for line in logged(tmp_path, "pip.log").splitlines()
        if line.startswith("-m pip install")
    ]
    wheel = [args for args in pip if args[-1].endswith("/dreamference-9.9.9-py3-none-any.whl")]
    assert any("--upgrade" in args and "--no-deps" not in args for args in wheel), pip
    assert any("--force-reinstall" in args and "--no-deps" in args for args in wheel), pip


def _real_wheel(folder):
    """The repository's real wheel, built by setuptools from a copy of what setup.py packages.

    The build writes `build/` and `*.egg-info/`; in the checkout they would make tests that run
    beside this one read the package version as None, so it builds from a copy.
    """
    root = INSTALL_SH.parent
    source = folder / "source"
    source.mkdir(parents=True)
    for name in ("setup.py", "pyproject.toml", "README.md"):
        shutil.copy2(root / name, source / name)
    shutil.copytree(
        root / "dreamference", source / "dreamference", ignore=shutil.ignore_patterns("__pycache__")
    )
    subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys; from setuptools.build_meta import __legacy__; "
            "__legacy__.build_wheel(sys.argv[1])",
            str(folder.resolve()),
        ],
        cwd=source,
        check=True,
        capture_output=True,
    )
    shutil.rmtree(source)
    return next(folder.glob("dreamference-*.whl"))


def test_the_real_wheel_is_built_without_writing_into_the_checkout(tmp_path):
    """Bug #4029: a build in the checkout left build/ and egg-info beside the importing workers."""
    root = INSTALL_SH.parent
    watched = [root / "build", root / "dreamference.egg-info"]
    before = {path: path.stat().st_mtime_ns if path.exists() else None for path in watched}
    wheel = _real_wheel(tmp_path / "wheel")
    after = {path: path.stat().st_mtime_ns if path.exists() else None for path in watched}
    assert wheel.name.startswith("dreamference-")
    assert after == before, "the wheel build wrote into the checkout"


def test_the_real_wheel_can_be_built_without_pip(tmp_path, monkeypatch):
    # Hide pip from the real build subprocess even when the suite's venv ships it.
    imports = tmp_path / "imports"
    imports.mkdir()
    (imports / "pip.py").write_text('raise ModuleNotFoundError("No module named pip")\n')
    monkeypatch.setenv("PYTHONPATH", str(imports), prepend=os.pathsep)

    wheel = _real_wheel(tmp_path / "wheel")
    assert wheel.name.startswith("dreamference-")
    assert zipfile.is_zipfile(wheel)


def test_the_dev_extra_does_not_require_macos_13_wheels_on_macos_12(tmp_path):
    from packaging.requirements import Requirement

    wheel = _real_wheel(tmp_path / "wheel")
    with zipfile.ZipFile(wheel) as archive:
        metadata = next(name for name in archive.namelist() if name.endswith(".dist-info/METADATA"))
        requirements = [
            Requirement(line.removeprefix("Requires-Dist:").strip())
            for line in archive.read(metadata).decode().splitlines()
            if line.startswith("Requires-Dist:")
        ]

    macos_12_dev = {
        "extra": "dev",
        "os_name": "posix",
        "platform_machine": "arm64",
        "platform_release": "21.4.0",
        "platform_system": "Darwin",
        "sys_platform": "darwin",
    }

    def selected(env):
        return [
            str(requirement.specifier)
            for requirement in requirements
            if requirement.name == "pypdfium2"
            and (requirement.marker is None or requirement.marker.evaluate(env))
        ]

    assert selected(macos_12_dev) == ["==5.11.0"]
    assert selected({**macos_12_dev, "platform_release": "22.0.0"}) == ["==5.15.2"]
    assert selected(
        {
            "extra": "dev",
            "os_name": "posix",
            "platform_machine": "aarch64",
            "platform_release": "6.21.0",
            "platform_system": "Linux",
            "sys_platform": "linux",
        }
    ) == ["==5.15.2"]


def _installed_satisfies(metadata, requirement):
    try:
        return requirement.specifier.contains(metadata.version(requirement.name), prereleases=True)
    except metadata.PackageNotFoundError:
        return False


@pytest.mark.skipif(sys.platform == "win32", reason="install.sh is POSIX")
def test_a_node_installs_the_real_wheel_and_the_real_ragon_admin_runs(tmp_path, release_server):
    wheel = _real_wheel(tmp_path / "wheel")
    # The venv install.sh would make, made by the real python; a .pth hands it this interpreter's
    # packages as the offline wheelhouse of a release bundle would hand it the dependencies.
    venv = tmp_path / "venv"
    subprocess.run([sys.executable, "-m", "venv", str(venv)], check=True, capture_output=True)
    (venv / "first-install-unfinished").touch()  # install.sh's own mark: the venv is one of its own
    site = next((venv / "lib").glob("python*/site-packages"))
    (site / "deps.pth").write_text(
        "\n".join(p for p in sys.path if p.endswith("site-packages")) + "\n"
    )
    # Every dependency the wheel declares must exist: it is installed in the test's own environment
    # (the dev install), at a version that satisfies the wheel's specifier.
    from importlib import metadata

    from packaging.requirements import Requirement

    with zipfile.ZipFile(wheel) as archive:
        meta = next(n for n in archive.namelist() if n.endswith(".dist-info/METADATA"))
        declared = [
            Requirement(line.split(":", 1)[1].strip())
            for line in archive.read(meta).decode().splitlines()
            if line.startswith("Requires-Dist:")
        ]
    unmet = [
        str(r)
        for r in declared
        if r.marker is None or r.marker.evaluate({"extra": ""})
        if not _installed_satisfies(metadata, r)
    ]
    assert not unmet, f"the wheel declares dependencies this environment lacks: {unmet}"
    assets = binaries(signed=False, node_fit=True)
    assets[wheel.name] = wheel.read_bytes()
    bundle = tmp_path / "bundle"
    (bundle / "wheelhouse").mkdir(parents=True)
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
        "--no-app",
        env_extra={
            "REAL_PYTHON3": sys.executable,
            "RAGON_VENV": str(venv),
            "PIP_NO_INDEX": "1",
            "PIP_NO_DEPS": "1",
            "PIP_FIND_LINKS": str(bundle / "wheelhouse"),
        },
    )
    assert result.returncode == 0, result.stdout + result.stderr
    admin = tmp_path / ".local/bin/ragon-admin"
    assert admin.is_symlink() and admin.resolve() == (venv / "bin/ragon-admin").resolve()
    env = {"HOME": str(tmp_path), "PATH": "/usr/bin:/bin"}
    for argv in (["--help"], ["host", "check", "--help"], ["node", "id"]):
        done = subprocess.run(
            [str(admin), *argv], env=env, capture_output=True, text=True, cwd=tmp_path
        )
        assert done.returncode == 0, (argv, done.stdout[-300:], done.stderr[-600:])


def test_node_package_upgrade_runs_guarded_migration_after_installing_the_wheel(
    tmp_path, release_server
):
    options = ("--role", "node", "--no-advertise", "--no-host-setup", "--no-model", "--no-app")
    old_release = release_server(node_release(), tag="v9.9.8")
    initial = run_install(tmp_path, old_release, *options)
    assert initial.returncode == 0, initial.stdout + initial.stderr
    assert "night migrate" not in logged(tmp_path, "admin.log")

    new_release = release_server(node_release())
    upgraded = run_install(
        tmp_path, new_release, *options, env_extra={"FAKE_ADMIN_FAIL": "night migrate"}
    )
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    assert "night migrate --from-update" in logged(tmp_path, "admin.log").splitlines()
    assert upgraded.stdout.index("Installed ragon-admin v9.9.9") < upgraded.stdout.index(
        "Night Shift migration did not complete"
    )


def test_existing_node_migrates_night_shift_after_scheduler_is_ready(tmp_path, release_server):
    options = ("--role", "node", "--no-host-setup", "--no-model", "--no-app")
    old_release = release_server(node_release(), tag="v9.9.8")
    initial = run_install(tmp_path, old_release, *options, "--no-advertise")
    assert initial.returncode == 0, initial.stdout + initial.stderr
    (tmp_path / "ragon-night.timer").touch()
    admin = """#!/bin/sh
case "$*" in
    "node enable --yes") touch "$HOME/scheduler-ready";;
    "night migrate --from-update")
        [ -f "$HOME/scheduler-ready" ] || exit 1
        rm "$HOME/ragon-night.timer";;
esac
exit 0
"""
    upgraded = run_install(
        tmp_path, release_server(node_release()), *options, env_extra={"FAKE_ADMIN_SCRIPT": admin}
    )
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    assert (tmp_path / "scheduler-ready").is_file()
    assert not (tmp_path / "ragon-night.timer").exists()


def test_node_package_upgrade_reissues_the_bridge_keys_and_a_failure_only_warns(
    tmp_path, release_server
):
    options = ("--role", "node", "--no-advertise", "--no-host-setup", "--no-model", "--no-app")
    initial = run_install(tmp_path, release_server(node_release(), tag="v9.9.8"), *options)
    assert initial.returncode == 0, initial.stdout + initial.stderr
    assert "rekey-bridges" not in logged(tmp_path, "admin.log")

    upgraded = run_install(
        tmp_path,
        release_server(node_release()),
        *options,
        env_extra={"FAKE_ADMIN_FAIL": "node user"},
    )
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    assert "node user rekey-bridges" in logged(tmp_path, "admin.log").splitlines()
    assert "kept a binding key the accounts service refuses" in upgraded.stdout


@pytest.mark.parametrize("fails", ["", "images renew"])
def test_node_package_upgrade_replaces_a_sidecar_that_reports_usage(
    tmp_path, release_server, fails
):
    """Also without the model steps, whose `server start` would do it (#2279)."""
    options = ("--role", "node", "--no-advertise", "--no-host-setup", "--no-model", "--no-app")
    initial = run_install(tmp_path, release_server(node_release(), tag="v9.9.8"), *options)
    assert initial.returncode == 0, initial.stdout + initial.stderr
    assert "images renew" not in logged(tmp_path, "admin.log")

    upgraded = run_install(
        tmp_path, release_server(node_release()), *options, env_extra={"FAKE_ADMIN_FAIL": fails}
    )
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    assert "images renew" in logged(tmp_path, "admin.log").splitlines()
    assert ("run `ragon-admin images renew`" in upgraded.stdout) is bool(fails)


def test_a_bundle_with_a_wheelhouse_installs_the_node_without_a_package_index(
    tmp_path, release_server
):
    # `node provision` brings the Python dependencies in the bundle: pip asks no index at all.
    bundle = tmp_path / "bundle"
    (bundle / "wheelhouse").mkdir(parents=True)
    for name, body in node_release().items():
        (bundle / name).write_bytes(body)
    server = release_server({})
    result = run_install(
        tmp_path,
        server,
        "--from",
        str(bundle),
        "--role",
        "node",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    pip = [
        line.split()
        for line in logged(tmp_path, "pip.log").splitlines()
        if line.startswith("-m pip install")
    ]
    wheelhouse = str(bundle.resolve() / "wheelhouse")
    assert len(pip) == 2 and all("--no-index" in args and wheelhouse in args for args in pip), pip
    assert server.requests == []


def test_an_option_without_its_value_is_named(tmp_path, release_server):
    # `shift 2` past the end used to end the script under `set -e` with no word.
    for option in ("--role", "--version", "--from"):
        result = run_install(tmp_path, release_server(binaries()), option)
        assert result.returncode == 1
        assert f"{option} needs a value" in result.stderr, result.stderr


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="install.sh is the Linux/macOS POSIX shell installer (Windows uses install.ps1)",
)
def test_help_under_a_pipe_says_where_the_help_is(tmp_path):
    # Under `curl … | bash -s -- --help` there is no file to read the header from: awk was given
    # `bash` and the script ended with awk's error and exit 2.
    with INSTALL_SH.open("rb") as script:
        result = subprocess.run(
            ["bash", "-s", "--", "--help"],
            stdin=script,
            cwd=tmp_path,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    assert result.returncode == 0, result.stderr
    assert "bash install.sh --help" in result.stdout and result.stderr == ""


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="install.sh is the Linux/macOS POSIX shell installer (Windows uses install.ps1)",
)
def test_help_from_the_file_prints_its_header(tmp_path):
    result = subprocess.run(
        ["bash", str(INSTALL_SH), "--help"],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 0 and result.stdout.startswith("Installs Ragon from a release")
    # The whole comment, to its last line: a line without its `#` ended it early.
    script = INSTALL_SH.read_text(encoding="utf-8")
    header = script[: script.index("\nset -")].splitlines()[1:]
    comment = [line.removeprefix("#").removeprefix(" ") for line in header if line.startswith("#")]
    assert result.stdout.splitlines() == comment


def test_the_installer_keeps_to_the_bash_a_mac_has():
    """A Mac ships bash 3.2, where newer syntax fails only when its line runs (ragon-tracker#1394)."""
    newer = {
        "a descriptor bash picks, 4.1": r"\{[A-Za-z_]\w*\}[<>]",
        "an associative array or a name reference, 4.0 and 4.3": r"\b(declare|local|typeset) -\w*[An]",
        "mapfile, readarray or coproc, 4.0": r"\b(mapfile|readarray|coproc)\b",
        "a case-changing expansion, 4.0": r"\$\{\w+(\[[^]]*\])?(\^|,)",
        "&>> or |&, 4.0": r"&>>|\|&",
        "wait -n, 4.3": r"\bwait -n\b",
        "a time from printf, 4.2": r"printf .*%\([^)]*\)T",
    }
    found = [
        f"install.sh:{number}: {what}: {line.strip()}"
        for number, line in enumerate(INSTALL_SH.read_text(encoding="utf-8").splitlines(), 1)
        if not line.lstrip().startswith("#")
        for what, pattern in newer.items()
        if re.search(pattern, line)
    ]
    assert found == []


def test_the_docker_group_note_names_sg_only_when_the_model_used_it(tmp_path, release_server):
    # With --no-model nothing runs through `sg docker`, yet the note said this script had used it.
    result = run_install(
        tmp_path,
        release_server(node_release()),
        "--role",
        "node",
        "--no-model",
        env_extra={"FAKE_GROUPS": "tester"},
    )
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "docker group: tester added" in out and "sg docker" not in out
    assert not logged(tmp_path, "sg.log")


def test_the_node_role_needs_the_wheel(tmp_path, release_server):
    # The binaries are placed first; a release with no wheel then stops the node half by name.
    result = run_install(tmp_path, release_server(binaries(node_fit=True)), "--role", "node")
    assert result.returncode == 1
    assert "no Python wheel" in result.stderr
    assert "not a GB10" in result.stdout


# -- the builder where there is nothing to build from ------------------------------------------------


@pytest.fixture
def release_install(tmp_path, monkeypatch):
    """The package as a wheel leaves it: no patches, no crates, binaries under the install dir."""
    for name in (
        "CODEX_PATCH_DIR",
        "RAGON_CRATE_DIR",
        "CODEX_SUBMODULE_DIR",
        "WEB_CRATE_DIR",
        "CODE_CRATE_DIR",
        "DOCS_CRATE_DIR",
    ):
        monkeypatch.setattr(
            codex_branded_builder, name, str(tmp_path / "site-packages" / name.lower())
        )
    install_dir = tmp_path / "install"
    monkeypatch.setattr(codex_branded_builder, "INSTALL_DIR", str(install_dir))
    for name in (
        "PATH_LINK",
        "ADMIN_PATH_LINK",
        "SEARCH_PATH_LINK",
        "FETCH_PATH_LINK",
        "CODE_PATH_LINK",
        "DOCS_PATH_LINK",
        "DELEGATE_PATH_LINK",
    ):
        monkeypatch.setattr(codex_branded_builder, name, str(tmp_path / "bin" / name.lower()))

    def place(*names):
        (install_dir / "bin").mkdir(parents=True, exist_ok=True)
        for name in names:
            path = install_dir / "bin" / (name + codex_branded_builder.EXE_SUFFIX)
            path.write_text("#!/bin/sh\n")
            path.chmod(0o755)

    return place


def test_a_release_install_is_current_and_never_starts_a_build(release_install, monkeypatch):
    # Measured: `ragon-admin run` installed rustup and then died on the
    # missing ragon-web-rs/ directory.
    def no_build(*args, **kwargs):
        raise AssertionError("a release install must not run cargo or install Rust")

    monkeypatch.setattr(subprocess, "call", no_build)
    monkeypatch.setattr(DesktopInstaller, "install_rust", no_build)

    assert not CodexBrandedBuilder.has_source()
    assert not CodexInstaller.is_installed()
    assert CodexBrandedBuilder.build() is False  # nothing installed: says how to install

    release_install("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch")
    assert CodexBrandedBuilder.is_current() and CodexBrandedBuilder.web_tools_are_current()
    assert CodexInstaller.is_installed() and CodexInstaller.install_if_missing()
    assert CodexBrandedBuilder.build() is True  # nothing to build, links refreshed


def test_building_without_source_says_how_to_install(release_install, capsys):
    assert CodexBrandedBuilder.build(force=True) is False
    output = capsys.readouterr().out
    assert "not a checkout" in output and "install.sh" in output


def test_the_desktop_app_is_not_built_without_its_project(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(
        "dreamference.chat.desktop_runner.DESKTOP_PROJECT_DIR", str(tmp_path / "desktop")
    )
    monkeypatch.setattr(
        "dreamference.chat.desktop_runner.ELECTRON_DIR", tmp_path / "desktop" / "electron"
    )
    monkeypatch.setattr(
        DesktopRunner, "_ensure_toolchain", lambda: pytest.fail("no toolchain is needed")
    )
    assert not DesktopRunner.has_source()
    assert DesktopRunner.build() == 1 and DesktopRunner.install() == 1
    assert "ragon-app" in capsys.readouterr().out
    # With the release's .deb installed, `desktop run` opens that app.
    monkeypatch.setattr(
        "dreamference.chat.desktop_runner.shutil.which", lambda name: "/usr/bin/ragon-app"
    )
    calls = []
    monkeypatch.setattr(
        "dreamference.chat.desktop_runner.subprocess.call",
        lambda command, **kw: calls.append(command) or 0,
    )
    assert DesktopRunner.run() == 0 and calls == [["/usr/bin/ragon-app"]]


# -- ragon-admin host -------------------------------------------------------------------------------


@pytest.fixture
def host(monkeypatch):
    """A host whose readings the test sets; by default one that passes every check."""
    state = {
        "sar": True,
        "oom_problem": None,
        "earlyoom": ["earlyoom", "-m", "5,2", "-s", "100"],
        "swap_gb": 64.0,
        "areas": [{"name": "/swap.img", "type": "file", "size_gb": 64.0, "used_gb": 1.0}],
        "sysctl": {"vm.min_free_kbytes": 1_048_576, "vm.watermark_scale_factor": 200},
        "disk_free_gb": 300.0,
        "mem_available_gb": 60.0,
        "swap_file_exists": True,
        "sandbox": True,
        "missing": set(),
        "docker_access": True,
        "swap_file_is_swap": False,
        "swap_file_gb": 16.0,
    }
    monkeypatch.setattr(
        HostSafetySetup, "is_swap_file", classmethod(lambda cls, path: state["swap_file_is_swap"])
    )
    monkeypatch.setattr(
        HostSafetySetup, "_file_gb", classmethod(lambda cls, path: state["swap_file_gb"])
    )
    monkeypatch.setattr(HostSafetySetup, "sandbox_works", classmethod(lambda cls: state["sandbox"]))
    monkeypatch.setattr(
        host_safety_setup.shutil,
        "which",
        lambda name: (
            None
            if name in state["missing"] or (name == "sar" and not state["sar"])
            else "/usr/bin/" + name
        ),
    )
    monkeypatch.setattr(
        HostSafetySetup, "_may_use_docker", classmethod(lambda cls: state["docker_access"])
    )
    monkeypatch.setattr(HostSafetySetup, "_user", classmethod(lambda cls: "someone"))
    monkeypatch.setattr(
        VLLMServerManager, "_oom_handler_problem", classmethod(lambda cls: state["oom_problem"])
    )
    monkeypatch.setattr(
        VLLMServerManager, "_process_argv", staticmethod(lambda name: state["earlyoom"])
    )
    monkeypatch.setattr(VLLMServerManager, "_swap_total_gb", staticmethod(lambda: state["swap_gb"]))
    monkeypatch.setattr(
        VLLMServerManager, "_sysctl_int", staticmethod(lambda name: state["sysctl"].get(name))
    )
    monkeypatch.setattr(HostSafetySetup, "swap_areas", classmethod(lambda cls: state["areas"]))
    monkeypatch.setattr(
        HostSafetySetup, "_disk_free_gb", classmethod(lambda cls, path: state["disk_free_gb"])
    )
    monkeypatch.setattr(
        HostSafetySetup, "_mem_available_gb", classmethod(lambda cls: state["mem_available_gb"])
    )
    path_exists = host_safety_setup.Path.exists
    monkeypatch.setattr(
        host_safety_setup.Path,
        "exists",
        lambda self: (
            state["swap_file_exists"] if self.as_posix() == "/swap.img" else path_exists(self)
        ),
    )
    # The machine's own /etc/apparmor.d must not decide a test: a CI runner's image has a profile
    # for bwrap where this machine has none, and the fix then loads that one instead of ours.
    monkeypatch.setattr(
        SandboxPrerequisite, "profiles_attaching", classmethod(lambda cls, binary: [])
    )
    return state


def commands_of(step):
    return [" ".join(command) for command in step["commands"]]


def test_a_host_that_passes_needs_nothing_and_runs_no_sudo(host, monkeypatch, capsys):
    monkeypatch.setattr(
        host_safety_setup.subprocess, "run", lambda *a, **k: pytest.fail("sudo must not run")
    )
    assert HostSafetySetup.steps() == []
    assert HostSafetySetup.check() is True and HostSafetySetup.setup() is True
    assert "nothing to do" in capsys.readouterr().out


def test_a_fresh_machine_gets_every_fix_the_check_asks_for(host):
    host.update(
        sar=False,
        oom_problem="No userspace OOM handler is running.",
        earlyoom=None,
        missing={"earlyoom"},
        swap_gb=8.0,
        areas=[{"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 0.5}],
        sysctl={"vm.min_free_kbytes": 45_056, "vm.watermark_scale_factor": 10},
    )
    steps = HostSafetySetup.steps()
    assert [step["name"] for step in steps] == [
        "install sysstat",
        "install and arm earlyoom",
        "raise swap to 64 GB",
        "set vm.min_free_kbytes=1048576",
        "set vm.watermark_scale_factor=200",
    ]
    assert commands_of(steps[0])[0] == "apt-get install -y sysstat"
    # earlyoom is installed, given arguments that can fire on this hardware, then restarted.
    earlyoom = commands_of(steps[1])
    assert (
        earlyoom[0] == "apt-get install -y earlyoom"
        and earlyoom[-1] == "systemctl restart earlyoom"
    )
    assert "-m 5,2 -s 100 -r 60" in earlyoom[1] and "/etc/default/earlyoom" in earlyoom[1]
    swap = commands_of(steps[2])
    assert swap[:5] == [
        "swapoff /swap.img",
        "fallocate -l 64G /swap.img",
        "chmod 600 /swap.img",
        "mkswap /swap.img",
        "swapon /swap.img",
    ]
    assert "/etc/fstab" in swap[5]
    assert commands_of(steps[3])[0] == "sysctl -w vm.min_free_kbytes=1048576"
    assert "/etc/sysctl.d/99-dreamference.conf" in commands_of(steps[3])[1]


@pytest.mark.parametrize("airgapped", [True, False], ids=["airgapped", "open"])
def test_an_installed_earlyoom_that_is_stopped_is_armed_without_a_download(
    host, monkeypatch, airgapped
):
    """Bug #2611: the package is there, so an air-gapped node has nothing to fetch either."""
    monkeypatch.setattr(
        "dreamference.config.airgapped_resolver.AirgappedResolver.node_is_airgapped",
        classmethod(lambda cls: airgapped),
    )
    host.update(oom_problem="No userspace OOM handler is running.", earlyoom=None)
    (step,) = HostSafetySetup.steps()
    assert "manual" not in step and step["name"] == "arm earlyoom"
    assert "-m 5,2 -s 100 -r 60" in commands_of(step)[0]
    assert commands_of(step)[1:] == ["systemctl enable earlyoom", "systemctl restart earlyoom"]


def test_a_misconfigured_earlyoom_is_rearmed_not_reinstalled(host):
    host.update(
        oom_problem="earlyoom is running but is misconfigured", earlyoom=["earlyoom", "-m", "10"]
    )
    (step,) = HostSafetySetup.steps()
    assert step["name"] == "arm earlyoom"
    assert not any("apt-get" in command for command in commands_of(step))


def test_no_swap_at_all_creates_the_file_without_a_swapoff(host):
    host.update(swap_gb=0.0, areas=[], swap_file_exists=False)
    (step,) = HostSafetySetup.steps()
    assert commands_of(step)[0] == "fallocate -l 64G /swap.img"


@pytest.mark.parametrize(
    "change, said",
    [
        (
            {
                "areas": [
                    {"name": "/dev/zram0", "type": "partition", "size_gb": 8.0, "used_gb": 0.0},
                    {"name": "/dev/nvme0n1p3", "type": "partition", "size_gb": 8.0, "used_gb": 0.0},
                ]
            },
            "not resized automatically",
        ),
        (
            {
                "areas": [
                    {"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 0.0},
                    {"name": "/dev/nvme0n1p3", "type": "partition", "size_gb": 8.0, "used_gb": 0.0},
                ]
            },
            "not resized automatically",
        ),
        ({"areas": [], "swap_file_exists": True}, "exists but is not in use"),
        ({"disk_free_gb": 30.0}, "Free some space first"),
        (
            {
                "areas": [{"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 7.5}],
                "mem_available_gb": 6.0,
            },
            "would not fit back into memory",
        ),
    ],
)
def test_swap_that_is_not_safe_to_resize_is_explained_not_touched(host, change, said):
    host.update(
        swap_gb=8.0, areas=[{"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 0.5}]
    )
    host.update(change)
    (step,) = HostSafetySetup.steps()
    assert "commands" not in step and said in step["manual"]


def test_zram_is_neither_counted_nor_in_the_way_of_the_swap_file(host):
    # zram keeps its pages in the RAM a model load is short of; a machine with it beside (or
    # instead of) the swap file still gets the file.
    zram = {"name": "/dev/zram0", "type": "partition", "size_gb": 8.0, "used_gb": 0.0}
    host.update(
        swap_gb=8.0,
        areas=[{"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 0.5}, zram],
    )
    (step,) = HostSafetySetup.steps()
    assert commands_of(step)[:2] == ["swapoff /swap.img", "fallocate -l 64G /swap.img"]
    host.update(swap_gb=0.0, areas=[zram], swap_file_exists=False)
    (step,) = HostSafetySetup.steps()
    assert commands_of(step)[0] == "fallocate -l 64G /swap.img"


def test_the_swap_check_counts_only_swap_on_disk(tmp_path, monkeypatch):
    real_open = Path.open
    (tmp_path / "swaps").write_text(
        "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"
        "/swap.img                               file\t\t67108860\t4334852\t\t-2\n"
        "/dev/zram0                              partition\t67108860\t0\t\t100\n",
        encoding="utf-8",
    )

    def fake_open(self, *a, **k):
        return real_open(tmp_path / "swaps" if self.as_posix() == "/proc/swaps" else self, *a, **k)

    monkeypatch.setattr(Path, "open", fake_open)
    assert round(VLLMServerManager._swap_total_gb()) == 64  # not 128: zram is not counted


def test_a_machine_installed_as_plain_ubuntu_is_told_what_dgx_os_would_have_had(host):
    # DGX OS ships Docker and the NVIDIA Container Toolkit; Ubuntu does not, and installing either
    # adds a vendor repository, so both are explained rather than done.
    host["missing"] = {"docker"}
    (step,) = HostSafetySetup.steps()
    assert (
        "commands" not in step
        and "docs.docker.com" in step["manual"]
        and "container-toolkit" in step["manual"]
    )
    host["missing"] = {"nvidia-ctk", "nvidia-container-runtime-hook", "nvidia-container-cli"}
    (step,) = HostSafetySetup.steps()
    assert (
        step["name"] == "install the NVIDIA Container Toolkit"
        and "nvidia-ctk runtime configure" in step["manual"]
    )
    host["missing"] = {
        "nvidia-container-runtime-hook",
        "nvidia-container-cli",
    }  # nvidia-ctk alone is enough
    assert HostSafetySetup.steps() == []


def test_a_user_outside_the_docker_group_is_added_to_it(host):
    host["docker_access"] = False
    (step,) = HostSafetySetup.steps()
    assert commands_of(step) == ["usermod -aG docker someone"] and "next login" in step["why"]


def test_docker_access_is_read_from_the_socket_then_the_group(monkeypatch, tmp_path):
    socket = tmp_path / "docker.sock"
    socket.write_text("", encoding="utf-8")
    monkeypatch.setattr(host_safety_setup, "DOCKER_SOCKET", str(socket))
    monkeypatch.setattr(HostSafetySetup, "_user", classmethod(lambda cls: "someone"))
    monkeypatch.setattr(host_safety_setup.os, "access", lambda path, mode: False)
    group = type("Group", (), {"gr_mem": ["other"]})
    monkeypatch.setattr(
        host_safety_setup,
        "grp",
        type("Grp", (), {"getgrnam": staticmethod(lambda name: group)})(),
    )
    assert HostSafetySetup._may_use_docker() is False
    group.gr_mem = ["other", "someone"]
    assert HostSafetySetup._may_use_docker() is True
    monkeypatch.setattr(host_safety_setup.os, "access", lambda path, mode: True)
    group.gr_mem = []
    assert HostSafetySetup._may_use_docker() is True
    monkeypatch.setattr(host_safety_setup, "DOCKER_SOCKET", str(tmp_path / "absent.sock"))
    assert HostSafetySetup._may_use_docker() is True  # no daemon here: nothing to join


def test_a_machine_without_bubblewrap_gets_it_and_its_profile(host, monkeypatch):
    # Ubuntu Server has no bubblewrap (on DGX OS, GNOME brings it in).
    host["missing"] = {"bwrap"}
    host["sandbox"] = None
    monkeypatch.setattr(SandboxPrerequisite, "_userns_restricted", classmethod(lambda cls: True))
    (step,) = HostSafetySetup.steps()
    commands = commands_of(step)
    assert step["name"] == "install bubblewrap" and commands[0] == "apt-get install -y bubblewrap"
    assert commands[1].endswith("/etc/apparmor.d/ragon-bwrap") and commands[2].startswith(
        "apparmor_parser -r"
    )
    monkeypatch.setattr(SandboxPrerequisite, "_userns_restricted", classmethod(lambda cls: False))
    (step,) = HostSafetySetup.steps()
    assert commands_of(step) == ["apt-get install -y bubblewrap"]


def test_a_sandbox_that_only_works_under_the_ide_is_fixed_with_an_apparmor_profile(
    host, monkeypatch, capsys
):
    # Measured: bwrap worked from the IDE's terminal (a snap's AppArmor label) and from
    # nowhere else, so a release install typed into a plain terminal had no working sandbox.
    host["sandbox"] = False
    monkeypatch.setattr(SandboxPrerequisite, "_userns_restricted", classmethod(lambda cls: True))
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)
    (step,) = HostSafetySetup.steps()
    install, load = step["commands"]
    assert install[:2] == ["install", "-m"] and install[-1] == "/etc/apparmor.d/ragon-bwrap"
    assert "profile ragon-bwrap" in Path(install[-2]).read_text(encoding="utf-8") and load == [
        "apparmor_parser",
        "-r",
        "/etc/apparmor.d/ragon-bwrap",
    ]
    ran = []

    def fake_run(command, **kwargs):
        ran.append(command)
        if command[-1] == "/etc/apparmor.d/ragon-bwrap" and command[1] == "apparmor_parser":
            host["sandbox"] = True
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setattr(host_safety_setup.subprocess, "run", fake_run)
    SandboxPrerequisite.decision_path().parent.mkdir(parents=True, exist_ok=True)
    SandboxPrerequisite.decision_path().write_text('{"sandbox": "off"}', encoding="utf-8")
    assert HostSafetySetup.setup() is True
    assert ran == [["sudo", *install], ["sudo", *load]]
    assert not SandboxPrerequisite.decision_path().exists()  # the "turn it off" answer is void
    assert "night enable" in capsys.readouterr().out
    host["sandbox"] = None  # cannot be tried (no bwrap, no user systemd): nothing reported
    assert HostSafetySetup.steps() == []


def test_a_sandbox_refused_for_another_reason_is_explained_not_changed(host, monkeypatch):
    host["sandbox"] = False
    monkeypatch.setattr(SandboxPrerequisite, "_userns_restricted", classmethod(lambda cls: False))
    (step,) = HostSafetySetup.steps()
    assert "commands" not in step and "user.max_user_namespaces" in step["manual"]


@pytest.mark.parametrize(
    "stderr, code, expected",
    [
        ("", 0, True),
        ("bwrap: setting up uid map: Permission denied\n", 1, False),
        ("bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted\n", 0, False),
        ("Failed to connect to bus: No medium found\n", 1, None),
    ],
)
def test_the_sandbox_probe_reads_bubblewraps_own_complaint(monkeypatch, stderr, code, expected):
    monkeypatch.setattr(host_safety_setup.shutil, "which", lambda name: "/usr/bin/" + name)
    monkeypatch.setattr(
        host_safety_setup.subprocess,
        "run",
        lambda command, **kw: subprocess.CompletedProcess(command, code, "", stderr),
    )
    assert HostSafetySetup.sandbox_works() is expected


def test_setup_runs_each_command_through_sudo_and_reads_the_host_again(host, monkeypatch, capsys):
    host["sysctl"]["vm.watermark_scale_factor"] = 10
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)
    ran = []

    def fake_run(command, **kwargs):
        ran.append(command)
        if command[:3] == ["sudo", "sysctl", "-w"]:
            host["sysctl"]["vm.watermark_scale_factor"] = 200
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setattr(host_safety_setup.subprocess, "run", fake_run)
    assert HostSafetySetup.setup() is True
    assert [command[:2] for command in ran] == [["sudo", "sysctl"], ["sudo", "sh"]]
    output = capsys.readouterr().out
    assert (
        "sudo sysctl -w vm.watermark_scale_factor=200" in output
        and "now has what a model load" in output
    )


def test_a_failed_command_stops_its_step_and_setup_reports_what_remains(host, monkeypatch, capsys):
    host["sysctl"]["vm.watermark_scale_factor"] = 10
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)
    ran = []
    monkeypatch.setattr(
        host_safety_setup.subprocess,
        "run",
        lambda command, **kw: ran.append(command) or subprocess.CompletedProcess(command, 1),
    )
    assert HostSafetySetup.setup() is False
    assert len(ran) == 1  # the second command of the step did not run
    assert "still to fix: set vm.watermark_scale_factor=200" in capsys.readouterr().out


def test_without_a_terminal_setup_prints_the_commands_and_changes_nothing(
    host, monkeypatch, capsys
):
    host["sar"] = False
    # The level is read through `subprocess.run`, which is stubbed below.
    monkeypatch.setattr(
        "dreamference.config.airgapped_resolver.AirgappedResolver.node_is_airgapped",
        classmethod(lambda cls: False),
    )
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(
        host_safety_setup.subprocess, "run", lambda *a, **k: pytest.fail("sudo must not run")
    )
    assert HostSafetySetup.setup() is False
    output = capsys.readouterr().out
    assert "nothing was changed" in output and "sudo apt-get install -y sysstat" in output


def recording_sudo(host, monkeypatch, ran):
    """A subprocess.run that records each command and makes the sysctl one take effect."""

    def fake_run(command, **kwargs):
        ran.append((command, kwargs))
        if "sysctl" in command and "-w" in command:
            host["sysctl"]["vm.watermark_scale_factor"] = 200
        return subprocess.CompletedProcess(command, 0, "done\n")

    monkeypatch.setattr(host_safety_setup.subprocess, "run", fake_run)


def test_setup_with_yes_runs_through_sudo_n_with_no_terminal(host, monkeypatch, capsys):
    # On a GB10 installed over SSH with no terminal, `host setup` only printed its
    # commands, although sudo needed no password there. --yes is what install.sh runs.
    host["sysctl"]["vm.watermark_scale_factor"] = 10
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: True))
    ran = []
    recording_sudo(host, monkeypatch, ran)
    assert HostSafetySetup.setup(yes=True) is True
    assert [command[:3] for command, _ in ran] == [["sudo", "-n", "sysctl"], ["sudo", "-n", "sh"]]
    # Out of reach of a closed pipe (output collected here) and of any prompt (no stdin); still on
    # the terminal, whose sudo timestamp install.sh keeps fresh.
    assert all(
        kw["stdout"] == subprocess.PIPE
        and kw["stdin"] == subprocess.DEVNULL
        and not kw["start_new_session"]
        for _, kw in ran
    )
    assert "done" in capsys.readouterr().out


def test_setup_with_yes_never_asks_for_a_password_even_at_a_terminal(host, monkeypatch, capsys):
    host["sar"] = False
    # The level is read through `subprocess.run`, which is stubbed below.
    monkeypatch.setattr(
        "dreamference.config.airgapped_resolver.AirgappedResolver.node_is_airgapped",
        classmethod(lambda cls: False),
    )
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)
    monkeypatch.setattr(
        host_safety_setup.subprocess, "run", lambda *a, **k: pytest.fail("sudo must not run")
    )
    assert HostSafetySetup.setup(yes=True) is False
    output = capsys.readouterr().out
    assert "--yes never waits" in output and "sudo apt-get install -y sysstat" in output


def test_without_a_terminal_setup_still_runs_when_sudo_needs_no_password(host, monkeypatch):
    host["sysctl"]["vm.watermark_scale_factor"] = 10
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: True))
    ran = []
    recording_sudo(host, monkeypatch, ran)
    assert HostSafetySetup.setup() is True
    assert ran and all(command[:2] == ["sudo", "-n"] for command, _ in ran)


def test_a_reader_that_goes_away_does_not_stop_setup_between_two_commands(host, monkeypatch):
    # `host setup | head` died of the closed pipe after `swapoff` and `fallocate`,
    # before `mkswap`, and left the machine with no swap.
    host.update(
        swap_gb=16.0, areas=[{"name": "/swap.img", "type": "file", "size_gb": 16.0, "used_gb": 0.0}]
    )
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)

    class ClosedPipe:
        def write(self, text):
            raise BrokenPipeError(32, "Broken pipe")

        def flush(self):
            raise BrokenPipeError(32, "Broken pipe")

    monkeypatch.setattr(host_safety_setup.sys, "stdout", ClosedPipe())
    ran = []
    recording_sudo(host, monkeypatch, ran)
    HostSafetySetup.setup()
    assert [command[1] for command, _ in ran][:5] == [
        "swapoff",
        "fallocate",
        "chmod",
        "mkswap",
        "swapon",
    ]


def test_a_swap_file_left_off_by_an_interrupted_resize_is_finished(host):
    # What the second GB10 was left with: /swap.img grown to 64 GB, its old header, not in use.
    host.update(
        swap_gb=0.0,
        areas=[],
        swap_file_exists=True,
        swap_file_is_swap=True,
        swap_file_gb=64.0,
        disk_free_gb=30.0,
    )
    (step,) = HostSafetySetup.steps()
    assert "not in use" in step["why"]
    assert commands_of(step)[:4] == [
        "fallocate -l 64G /swap.img",
        "chmod 600 /swap.img",
        "mkswap /swap.img",
        "swapon /swap.img",
    ]
    assert not any(command.startswith("swapoff") for command in commands_of(step))


def test_a_swap_file_is_known_by_fstab(tmp_path, monkeypatch):
    fstab = tmp_path / "fstab"
    fstab.write_text(
        "# comment /swap.img none swap\nUUID=1 / ext4 defaults 0 1\n/swap.img\tnone\tswap\tsw\t0\t0\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(host_safety_setup, "FSTAB", str(fstab))
    assert HostSafetySetup.is_swap_file("/swap.img") is True
    fstab.write_text("UUID=1 / ext4 defaults 0 1\n", encoding="utf-8")
    monkeypatch.setattr(host_safety_setup.shutil, "which", lambda name: None)  # and no blkid
    assert HostSafetySetup.is_swap_file("/swap.img") is False


def test_node_enable_with_yes_needs_no_terminal_when_sudo_needs_no_password(monkeypatch, capsys):
    from conftest import REAL_RUN_PRIVILEGED

    from dreamference.node import NodeAdvertiser, node_advertiser

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", REAL_RUN_PRIVILEGED)
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: True, raising=False)
    ran = []
    monkeypatch.setattr(
        node_advertiser.subprocess,
        "run",
        lambda command, **kw: ran.append(command) or subprocess.CompletedProcess(command, 0),
    )
    # sudo would ask: --yes runs nothing, even at a terminal.
    assert NodeAdvertiser.run_privileged(["true"], "test", yes=True) is False and ran == []
    assert "--yes never waits" in capsys.readouterr().out
    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: True))
    assert NodeAdvertiser.run_privileged(["install", "x", "y"], "test", yes=True) is True
    assert ran == [["sudo", "-n", "install", "x", "y"]]
    # Without --yes and with no terminal, a sudo that needs no password is used too.
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    assert NodeAdvertiser.run_privileged(["true"], "test") is True and ran[-1] == [
        "sudo",
        "-n",
        "true",
    ]


def test_the_cli_passes_yes_to_host_setup_and_node_enable(monkeypatch):
    from dreamference.cli import main
    from dreamference.node import NodeAdvertiser

    calls = []
    monkeypatch.setattr(
        HostSafetySetup,
        "setup",
        classmethod(lambda cls, yes=False: calls.append(("setup", yes)) or True),
    )
    monkeypatch.setattr(
        NodeAdvertiser,
        "enable",
        classmethod(lambda cls, no_web=False, yes=False: calls.append(("enable", yes)) or True),
    )
    from dreamference.node.node_monitor_service import NodeMonitorService

    monkeypatch.setattr(NodeMonitorService, "setup", classmethod(lambda cls: True))
    for argv in (["host", "setup", "--yes"], ["node", "enable", "--yes"], ["host", "setup"]):
        monkeypatch.setattr("sys.argv", ["ragon-admin", *argv])
        with pytest.raises(SystemExit):
            main()
    assert calls == [("setup", True), ("enable", True), ("setup", False)]


def test_swap_areas_are_read_from_proc_swaps(tmp_path, monkeypatch):
    real_open = open
    text = (
        "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"
        "/swap.img                               file\t\t67108860\t4334852\t\t-2\n"
        "/dev/zram0                              partition\t8388604\t0\t\t100\n"
    )
    (tmp_path / "swaps").write_text(text, encoding="utf-8")
    monkeypatch.setattr(
        host_safety_setup.Path,
        "open",
        lambda self, *a, **k: real_open(
            tmp_path / "swaps" if self.as_posix() == "/proc/swaps" else self, *a, **k
        ),
    )
    areas = HostSafetySetup.swap_areas()
    assert [(area["name"], area["type"]) for area in areas] == [
        ("/swap.img", "file"),
        ("/dev/zram0", "partition"),
    ]
    assert round(areas[0]["size_gb"]) == 64 and round(areas[0]["used_gb"], 1) == 4.1


def test_the_refusal_names_the_command_that_fixes_it(monkeypatch, capsys):
    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.shutil.which", lambda name: None
    )
    monkeypatch.setattr(VLLMServerManager, "_oom_handler_problem", classmethod(lambda cls: None))
    monkeypatch.setattr(VLLMServerManager, "_swap_total_gb", staticmethod(lambda: 64.0))
    monkeypatch.setattr(VLLMServerManager, "_sysctl_int", staticmethod(lambda name: None))
    with pytest.raises(SystemExit):
        VLLMServerManager.check_host_safety()
    assert "ragon-admin host setup" in capsys.readouterr().out


def test_the_cli_has_the_host_commands(monkeypatch, capsys):
    from dreamference.cli import main

    monkeypatch.setattr(HostSafetySetup, "check", classmethod(lambda cls: True))
    monkeypatch.setattr("sys.argv", ["ragon-admin", "host", "check"])
    with pytest.raises(SystemExit) as exit_info:
        main()
    assert exit_info.value.code == 0


# -- the token stays with the API (security review) ----------------------------------------


def test_the_token_is_not_sent_to_download_urls_on_another_host(tmp_path, release_server):
    # The release JSON names where each asset downloads from. A token sent along to such a URL
    # would reach whoever controls it: a tampered release, or an old repository name taken over.
    downloads = release_server(binaries())
    api = release_server(binaries())
    api.document = lambda port: FakeRelease.document(
        api, downloads.server.server_address[1]
    ).replace(
        f'"url": "http://127.0.0.1:{downloads.server.server_address[1]}/repos/test/ragon/releases/1"',
        f'"url": "{api.url}/repos/test/ragon/releases/1"',
    )
    result = run_install(tmp_path, api, "--role", "client", token="sekret")
    assert result.returncode == 0, result.stderr
    assert any(header == "Bearer sekret" for _, header in api.requests)
    assert downloads.requests and all(header is None for _, header in downloads.requests)


def test_a_logged_in_ghs_token_is_asked_for_only_for_another_repository(tmp_path, release_server):
    # The public repository is read anonymously: a gh login usually carries far more access than
    # reading a release. A fork named by RAGON_RELEASE_REPO may be private and needs it.
    for repo, asked in (("", False), ("dreamference/ragon", False), ("test/ragon", True)):
        home = tmp_path / (repo.replace("/", "-") or "unset")
        home.mkdir()
        server = release_server(binaries())
        result = run_install(
            home,
            server,
            "--role",
            "client",
            env_extra={"RAGON_RELEASE_REPO": repo, "FAKE_GH_TOKEN": "gh-sekret"},
        )
        assert result.returncode == 0, result.stderr
        assert ("gh auth token" in logged(home, "gh.log")) is asked, repo
        assert {header for _, header in server.requests} == {
            "Bearer gh-sekret" if asked else None
        }, repo


def test_a_wheel_that_does_not_match_the_release_sums_is_not_installed(tmp_path, release_server):
    assets = binaries(signed=False, node_fit=True)
    wheel = "dreamference-9.9.9-py3-none-any.whl"
    assets[wheel] = b"not the wheel that was built"
    sign(assets, listed={wheel: hashlib.sha256(b"the wheel that was built").hexdigest()})
    result = run_install(tmp_path, release_server(assets), "--role", "node")
    assert result.returncode == 1
    assert "does not match its checksum in SHA256SUMS" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/venv").exists()


def test_a_node_install_from_before_release_signing_is_refused(tmp_path, release_server):
    server = release_server(binaries(signed=False, node_fit=True), tag="v0.8.1")
    result = run_install(
        tmp_path,
        server,
        "--role",
        "node",
        "--version",
        "0.8.1",
        "--no-advertise",
        "--no-host-setup",
        "--no-model",
    )
    assert result.returncode == 1
    assert "release v0.8.1 has no signed fit.sh" in result.stderr
    assert server.requested_assets() == []
    assert nothing_installed(tmp_path)


# -- signed releases (specs/DREAMFERENCE_RELEASE_SIGNING.md) ----------------------------------------


def nothing_installed(home):
    return (
        not (home / ".local/share/dreamference/ragon").exists()
        and not (home / ".local/bin").exists()
    )


def test_the_installer_trusts_the_keys_ragon_update_compiles_in():
    keys = [
        line
        for line in (INSTALL_SH.parent / "ragon-rs/release-signing.pub")
        .read_text(encoding="utf-8")
        .splitlines()
        if line.strip() and not line.startswith("#")
    ]
    embedded = RELEASE_KEYS_LINE.search(INSTALL_SH.read_text(encoding="utf-8")).group(0)
    assert keys and embedded == f"RELEASE_KEYS='{chr(10).join(keys)}'"


def test_an_unsigned_release_from_the_cut_over_on_is_refused(tmp_path, release_server):
    # 2.0.0: a later major release with a smaller minor number; vnext: a tag that is not a
    # version is never older than signing.
    for tag in ("v0.9.0", "v9.9.9", "v2.0.0", "vnext"):
        server = release_server(binaries(signed=False), tag=tag)
        result = run_install(tmp_path, server, "--role", "client", "--version", tag)
        assert result.returncode == 1, tag
        assert f"release {tag} is not signed" in result.stderr
        assert nothing_installed(tmp_path)


def test_an_unsigned_latest_release_is_refused_whatever_its_tag(tmp_path, release_server):
    # The tag is only a name: whoever can mark a release latest without the signing key could tag
    # it v0.8.9 and have it installed on its checksums alone (found).
    # this-<digest> names a node's own build, which only a --from bundle may be.
    for tag in ("v0.8.1", "v0.9.0", "nightly", "this-0123abc"):
        result = run_install(
            tmp_path, release_server(binaries(signed=False), tag=tag), "--role", "client"
        )
        assert result.returncode == 1, tag
        assert f"the latest release ({tag}) is not signed" in result.stderr
        assert "Pass --version" in result.stderr
        assert nothing_installed(tmp_path)


def test_a_release_without_its_signature_file_is_refused(tmp_path, release_server):
    assets = binaries()
    del assets["SHA256SUMS.sig"]
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1 and "is not signed" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_release_older_than_signing_installs_with_a_warning(tmp_path, release_server):
    server = release_server(binaries(signed=False), tag="v0.8.1")
    result = run_install(tmp_path, server, "--role", "client", "--version", "0.8.1")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "predates signed releases (0.9.0)" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()


def test_a_tampered_checksum_file_fails_the_signature_check(tmp_path, release_server):
    assets = binaries()
    assets["SHA256SUMS"] += b"0000  something-added-after-signing\n"
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert "failed its signature check" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_release_signed_by_another_key_is_refused(tmp_path, release_server):
    assets = binaries(signed=False)
    sign(assets, key="attacker")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert "failed its signature check" in result.stderr
    assert nothing_installed(tmp_path)


def test_binaries_swapped_with_their_sums_file_do_not_pass_the_signed_sums(
    tmp_path, release_server
):
    # Someone who can replace release assets but has no key can make the binaries and their
    # per-target sums agree; the signed SHA256SUMS still names the original sums file.
    assets = binaries()
    replaced = binaries(signed=False)
    replaced[f"ragon-{TARGET}.gz"] = gzip.compress(b"#!/bin/sh\necho not ours\n")
    replaced[f"ragon-{TARGET}.sha256sums"] = replaced[f"ragon-{TARGET}.sha256sums"].replace(
        hashlib.sha256(binaries(signed=False)[f"ragon-{TARGET}.gz"]).hexdigest().encode(),
        hashlib.sha256(replaced[f"ragon-{TARGET}.gz"]).hexdigest().encode(),
    )
    assets.update({name: body for name, body in replaced.items() if name.startswith("ragon-")})
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert f"ragon-{TARGET}.sha256sums does not match its checksum in SHA256SUMS" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_new_key_endorsed_by_the_current_one_is_accepted(tmp_path, release_server):
    next_key = KEYS["next"].with_suffix(".pub").read_bytes()
    assets = binaries(signed=False)
    assets["release-key-transition.pub"] = next_key
    assets["release-key-transition.pub.sig"] = ssh_sign(next_key, "release", "ragon-release-key")
    sign(assets, key="next")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "signed by Ragon's release key" in result.stdout


@pytest.mark.parametrize("corrupt", [None, "ragon"])
def test_programs_that_only_their_target_lists_are_installed_and_checked(
    tmp_path, release_server, corrupt
):
    """From 0.9.12 on SHA256SUMS leaves the programs to the target's list (tracker #5356)."""
    assets = binaries(corrupt=corrupt)
    rows = assets["SHA256SUMS"].decode().splitlines(keepends=True)
    kept = [row for row in rows if not row.endswith(f"-{TARGET}.gz\n")]
    assert len(kept) < len(rows)
    assets["SHA256SUMS"] = "".join(kept).encode()
    assets["SHA256SUMS.sig"] = ssh_sign(assets["SHA256SUMS"])
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    if corrupt:
        assert result.returncode == 1
        assert f"does not match its checksum in ragon-{TARGET}.sha256sums" in result.stderr
        assert nothing_installed(tmp_path)
    else:
        assert result.returncode == 0, result.stdout + result.stderr


def test_the_current_key_still_signs_a_release_that_names_the_next_one(tmp_path, release_server):
    next_key = KEYS["next"].with_suffix(".pub").read_bytes()
    assets = binaries(signed=False)
    assets["release-key-transition.pub"] = next_key
    assets["release-key-transition.pub.sig"] = ssh_sign(next_key, "release", "ragon-release-key")
    sign(assets, key="release")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "signed by Ragon's release key" in result.stdout


def test_a_new_key_that_endorses_itself_is_refused(tmp_path, release_server):
    attacker = KEYS["attacker"].with_suffix(".pub").read_bytes()
    for endorser, namespace in (
        ("attacker", "ragon-release-key"),
        ("release", "ragon-release"),
    ):
        assets = binaries(signed=False)
        assets["release-key-transition.pub"] = attacker
        # Signed by itself, or by the real key but under the checksums' namespace (a signature
        # over checksums must never pass as one over a key).
        assets["release-key-transition.pub.sig"] = ssh_sign(attacker, endorser, namespace)
        sign(assets, key="attacker")
        result = run_install(tmp_path, release_server(assets), "--role", "client")
        assert result.returncode == 1, (endorser, namespace)
        assert "no trusted key has signed" in result.stderr
        assert nothing_installed(tmp_path)


def test_without_ssh_keygen_a_signed_release_stops_and_names_the_package(tmp_path, release_server):
    # No opt-out (§3): a machine without OpenSSH's client is told what to install, never let past
    # the check. Include /bin because macOS keeps bash and other required tools there.
    if os.name == "nt":
        pytest.skip("install.sh targets POSIX hosts (Linux/macOS); Windows uses install.ps1")
    tools = tmp_path / "tools-without-ssh-keygen"
    tools.mkdir()
    for directory in (Path("/usr/bin"), Path("/bin")):
        for tool in directory.iterdir():
            link = tools / tool.name
            if tool.name != "ssh-keygen" and not link.is_symlink():
                link.symlink_to(tool)
    result = run_install(
        tmp_path,
        release_server(binaries()),
        "--role",
        "client",
        env_extra={"PATH": f"{tmp_path / 'fakebin'}:{tools}"},
    )
    assert result.returncode == 1
    assert "ssh-keygen (OpenSSH 8.1 or newer) is needed" in result.stderr
    assert "openssh-client" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_signature_without_the_file_it_signs_is_refused(tmp_path, release_server):
    assets = binaries()
    del assets["SHA256SUMS"]
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert "has SHA256SUMS.sig but no SHA256SUMS" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_new_key_whose_endorsement_is_missing_is_refused(tmp_path, release_server):
    # The new key alone, without the current key's signature over it, earns no trust.
    assets = binaries(signed=False)
    assets["release-key-transition.pub"] = KEYS["next"].with_suffix(".pub").read_bytes()
    sign(assets, key="next")
    result = run_install(tmp_path, release_server(assets), "--role", "client")
    assert result.returncode == 1
    assert "its endorsement could not be downloaded" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_home_that_cannot_be_written_is_named_before_anything_is_downloaded(
    tmp_path, release_server
):
    (tmp_path / ".local").mkdir()
    (tmp_path / ".local").chmod(0o500)
    try:
        server = release_server(binaries())
        result = run_install(tmp_path, server, "--role", "client")
    finally:
        (tmp_path / ".local").chmod(0o700)
    assert result.returncode != 0
    assert "cannot write" in result.stdout + result.stderr
    assert "mkdir:" not in result.stdout + result.stderr
    assert not [r for r in server.requests if "releases" in r]


def test_signing_follows_the_reset_numbering_for_every_tag(tmp_path, release_server):
    # The numbering restarted at 0.9.0: 0.9.x, a pre-release of it and 1.0.0 are all signed
    # releases, and an unsigned one of any of them is refused.
    for tag in ("v0.9.1", "v0.9.1-rc.1", "v1.0.0", "v1.9.0"):
        result = run_install(
            tmp_path, release_server(binaries(signed=False), tag=tag), "--role", "client"
        )
        assert result.returncode == 1, tag
        assert f"the latest release ({tag}) is not signed" in result.stderr, tag
        assert nothing_installed(tmp_path)


def test_an_older_release_installs_over_a_newer_one_in_both_numberings(tmp_path, release_server):
    # Updates and rollbacks do not compare with what is installed: the installer installs the
    # release it is given (the latest, or --version), whatever is there now.
    for first, second in (("v1.0.0", "v0.9.1"), ("v1.9.0", "v0.9.1"), ("v0.9.1", "v1.0.0")):
        assert (
            run_install(
                tmp_path,
                release_server(binaries(), tag=first),
                "--role",
                "client",
                "--version",
                first,
            ).returncode
            == 0
        ), first
        result = run_install(
            tmp_path,
            release_server(binaries(), tag=second),
            "--role",
            "client",
            "--version",
            second,
        )
        assert result.returncode == 0, (first, second, result.stdout + result.stderr)


def test_a_dropped_download_is_a_retry_not_a_missing_asset(tmp_path, release_server):
    server = release_server(binaries())
    real_curl = shutil.which("curl")
    fake_bin = tmp_path / "fakebin"
    fake_bin.mkdir()
    curl = fake_bin / "curl"
    curl.write_text(
        "#!/bin/bash\n"
        'case "$*" in *codex-code-mode-host-*.gz*) exit 92 ;; esac\n'
        f'exec {real_curl} "$@"\n',
        encoding="utf-8",
    )
    curl.chmod(0o755)
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1
    assert f"codex-code-mode-host-{TARGET}.gz: download failed (curl 92), retry" in result.stderr
    assert "is missing" not in result.stderr
    assert nothing_installed(tmp_path)


def test_a_real_404_on_an_asset_says_the_release_is_missing_it(tmp_path, release_server):
    server = release_server(binaries())
    server.assets_gone = True
    result = run_install(tmp_path, server, "--role", "client")
    assert result.returncode == 1
    assert f"release v9.9.9 is missing codex-code-mode-host-{TARGET}.gz." in result.stderr
    assert "download failed" not in result.stderr
    assert nothing_installed(tmp_path)


# -- the desktop app on Linux ------------------------------------------------------------------

SANDBOX_RESTRICTED = "restricted-sysctl"


def restricted_sysctl(home):
    """A stand-in for kernel.apparmor_restrict_unprivileged_userns, set to 1 (Ubuntu 24.04+)."""
    path = Path(home) / SANDBOX_RESTRICTED
    path.write_text("1\n", encoding="utf-8")
    return {"RAGON_USERNS_SYSCTL": str(path)}


def test_a_linux_client_gets_the_desktop_app_unpacked_with_ragon_app_on_the_path(
    tmp_path, release_server
):
    server = release_server(linux_release())
    result = run_install(tmp_path, server)
    assert result.returncode == 0, result.stdout + result.stderr
    app = tmp_path / ".local/share/dreamference/ragon/app"
    assert (app / "Ragon").is_file()
    link = tmp_path / ".local/bin/ragon-app"
    assert link.is_symlink() and link.resolve() == (app / "Ragon").resolve()
    # The app's own check answers, with the version of the release the client came from.
    answer = subprocess.run(
        [str(link), "--version"], capture_output=True, text=True, check=True
    ).stdout
    assert answer.strip() == "Ragon app 9.9.9 arm64"
    record = tmp_path / ".local/share/dreamference/ragon/desktop-app"
    assert record.read_text(encoding="utf-8") == f"path={app}\nversion=v9.9.9\n"
    entry = (tmp_path / ".local/share/applications/ragon-app.desktop").read_text(encoding="utf-8")
    assert f'Exec="{app}/Ragon" %U' in entry and "Icon=ragon-app" in entry
    assert (tmp_path / ".local/share/icons/hicolor/256x256/apps/ragon-app.png").is_file()
    assert "Installed the desktop app" in result.stdout
    # Nothing was asked of root: no sandbox restriction here, so no profile was written.
    assert logged(tmp_path, "sandbox.log") == ""


def test_the_client_and_the_app_are_the_same_release(tmp_path, release_server):
    assets = linux_release()
    result = run_install(tmp_path, release_server(assets))
    assert result.returncode == 0, result.stdout + result.stderr
    record = (tmp_path / ".local/share/dreamference/ragon/desktop-app").read_text(encoding="utf-8")
    assert "version=v9.9.9" in record
    # The deb of release 9.9.9 is what was unpacked, and the client binaries come from the same tag.
    assert (
        "9.9.9"
        in subprocess.run(
            [str(tmp_path / ".local/bin/ragon-app"), "--version"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    )
    assert (tmp_path / ".local/bin/ragon").is_symlink()


def test_a_screenless_node_gets_the_app_too_and_is_told(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(linux_release()), env_extra={"DISPLAY": "", "WAYLAND_DISPLAY": ""}
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon-app").is_symlink()
    assert "no screen" in result.stdout


def _real_deb(tmp_path, app_script='#!/bin/sh\n[ "$1" = --version ] && echo "Ragon 9.9.9"\n'):
    """A .deb made by the real dpkg-deb, laid out as the desktop job's Forge deb maker lays it out.

    The executable's name and the package's folder under /usr/lib come from desktop/electron/app.json
    (`executable`, `packageName`), the file the Forge config reads them from.
    """
    app = json.loads(
        (INSTALL_SH.parent / "desktop" / "electron" / "app.json").read_text(encoding="utf-8")
    )
    tree = tmp_path / "debtree"
    folder = tree / "usr" / "lib" / app["packageName"]
    folder.mkdir(parents=True)
    (folder / app["executable"]).write_text(app_script)
    (folder / "install-sandbox-profile.sh").write_text(
        '#!/bin/sh\necho "profile for $0" >> "$HOME/sandbox.log"\n'
    )
    for name in (app["executable"], "install-sandbox-profile.sh"):
        (folder / name).chmod(0o755)
    icons = tree / "usr/share/icons/hicolor/256x256/apps"
    icons.mkdir(parents=True)
    (icons / "ragon.png").write_bytes(b"png")
    (tree / "DEBIAN").mkdir()
    (tree / "DEBIAN" / "control").write_text(
        "Package: ragon\nVersion: 9.9.9\nArchitecture: arm64\nMaintainer: Ragon <a@example.org>\n"
        "Description: test\n"
    )
    deb = tmp_path / "ragon_9.9.9_arm64.deb"
    subprocess.run(
        ["dpkg-deb", "--build", "--root-owner-group", str(tree), str(deb)],
        check=True,
        capture_output=True,
    )
    return deb.read_bytes()


@pytest.mark.skipif(shutil.which("dpkg-deb") is None, reason="needs the real dpkg-deb")
def test_a_real_deb_is_unpacked_by_the_real_dpkg_deb_and_the_app_answers(tmp_path, release_server):
    assets = binaries(signed=False, target=TARGET)
    assets["ragon_9.9.9_arm64.deb"] = _real_deb(tmp_path)
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        env_extra={"REAL_DPKG_DEB": shutil.which("dpkg-deb"), "DISPLAY": ":0"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    app = tmp_path / ".local/share/dreamference/ragon/app"
    assert (tmp_path / ".local/bin/ragon-app").resolve() == (app / "Ragon").resolve()
    assert (app / "install-sandbox-profile.sh").is_file()
    assert "ragon-app --version: Ragon 9.9.9" in result.stdout
    assert "Installed the desktop app" in result.stdout


@pytest.mark.skipif(shutil.which("dpkg-deb") is None, reason="needs the real dpkg-deb")
def test_client_app_probe_failure_is_reported(tmp_path, release_server, monkeypatch):
    # The fixture executable is a script. Give the installer's external library probe
    # the output an ELF executable with a missing runtime library would produce.
    monkeypatch.setitem(FAKE_TOOLS, "ldd", "echo 'libfixture.so => not found'")
    diagnostic = "Desktop fixture could not load its runtime library"
    assets = binaries(signed=False, target=TARGET)
    assets["ragon_9.9.9_arm64.deb"] = _real_deb(
        tmp_path, f"#!/bin/sh\necho '{diagnostic}' >&2\nexit 127\n"
    )
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        "--role",
        "client",
        env_extra={"REAL_DPKG_DEB": shutil.which("dpkg-deb")},
    )
    assert "The app did not answer" in result.stdout, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert result.returncode == 1, result.stdout
    assert "Done." not in result.stdout
    log = Path(result.stdout.rsplit("Log: ", 1)[1].splitlines()[0])
    assert log.is_relative_to(tmp_path / ".local/state/dreamference")
    assert diagnostic in log.read_text(encoding="utf-8")


def test_the_sandbox_profile_is_written_when_sudo_needs_no_password(tmp_path, release_server):
    result = run_install(
        tmp_path, release_server(linux_release()), env_extra=restricted_sysctl(tmp_path)
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "install-sandbox-profile.sh" in logged(tmp_path, "sandbox.log")
    assert "Wrote the AppArmor profile" in result.stdout


def test_without_passwordless_sudo_the_one_command_is_printed_not_asked_for(
    tmp_path, release_server
):
    env = {**restricted_sysctl(tmp_path), "FAKE_SUDO": "password"}
    result = run_install(tmp_path, release_server(linux_release()), env_extra=env)
    assert result.returncode == 0, result.stdout + result.stderr
    app = tmp_path / ".local/share/dreamference/ragon/app"
    assert (
        f"Run once, at a terminal where sudo can ask: {app}/install-sandbox-profile.sh"
        in result.stdout
    )
    assert logged(tmp_path, "sandbox.log") == ""
    assert logged(tmp_path, "sudo-could-ask.log") == ""


def test_no_app_leaves_the_linux_app_out(tmp_path, release_server):
    server = release_server(linux_release())
    result = run_install(tmp_path, server, "--no-app")
    assert result.returncode == 0, result.stdout + result.stderr
    assert not (tmp_path / ".local/bin/ragon-app").exists()
    assert not (tmp_path / ".local/share/dreamference/ragon/app").exists()
    assert not asset_requested(server, "ragon_9.9.9_arm64.deb")


def test_a_linux_release_without_a_deb_installs_the_client_and_says_so(tmp_path, release_server):
    result = run_install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert "carries no desktop app for this machine" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()


def test_a_deb_that_does_not_match_its_checksum_installs_nothing(tmp_path, release_server):
    listed = {"ragon_9.9.9_arm64.deb": "0" * 64}
    result = run_install(tmp_path, release_server(linux_release(listed=listed)))
    assert result.returncode == 1
    assert "ragon_9.9.9_arm64.deb does not match its checksum" in result.stderr
    assert nothing_installed(tmp_path)


def test_a_deb_that_will_not_unpack_leaves_the_client_installed_and_the_step_failed(
    tmp_path, release_server
):
    result = run_install(
        tmp_path, release_server(linux_release()), env_extra={"FAKE_DPKG_FAIL": "1"}
    )
    assert result.returncode == 1, result.stdout + result.stderr
    assert "🎉 Done." not in result.stdout
    assert "the desktop app was not installed" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert not (tmp_path / ".local/bin/ragon-app").exists()
    assert not (tmp_path / ".local/share/dreamference/ragon/desktop-app").exists()


def test_client_app_swap_failure_reports_error_and_exits_nonzero(tmp_path, release_server):
    fake_bin = tmp_path / "fakebin"
    fake_bin.mkdir()
    mv = fake_bin / "mv"
    mv.write_text(
        '#!/bin/sh\ncase "$1" in */.Ragon.app.new) exit 1 ;; esac\nexec /bin/mv "$@"\n',
        encoding="utf-8",
    )
    mv.chmod(0o755)
    result = run_install(tmp_path, release_server(mac_release()), uname_s="Darwin", uname_m="arm64")
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert not (tmp_path / "Applications/Ragon.app").exists()
    assert result.returncode == 1, result.stdout + result.stderr
    assert "desktop app: could not put" in result.stdout
    assert "🎉 Done." not in result.stdout


@pytest.mark.parametrize("mac", [False, True], ids=["linux", "mac"])
def test_a_failed_app_retry_restores_the_only_copy(tmp_path, release_server, mac):
    if mac:
        app = tmp_path / "Applications/Ragon.app"
        backup = app.with_name(".Ragon.app.old")
        assets = mac_release()
        env = {"FAKE_HDIUTIL_FAIL": "1"}
    else:
        app = tmp_path / ".local/share/dreamference/ragon/app"
        backup = app.with_name(".app.old")
        assets = linux_release()
        env = {"FAKE_DPKG_FAIL": "1"}
    backup.mkdir(parents=True)
    (backup / "old").write_bytes(b"previous release")
    result = run_install(
        tmp_path,
        release_server(assets),
        uname_s="Darwin" if mac else "Linux",
        uname_m="arm64" if mac else "aarch64",
        env_extra=env,
    )
    assert "the desktop app was not installed" in result.stdout
    assert (app / "old").read_bytes() == b"previous release"


def test_running_it_again_replaces_the_linux_app_in_place(tmp_path, release_server):
    app = tmp_path / ".local/share/dreamference/ragon/app"
    app.mkdir(parents=True)
    (app / "stale").write_text("old", encoding="utf-8")
    result = run_install(tmp_path, release_server(linux_release()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert not (app / "stale").exists() and (app / "Ragon").is_file()
    assert sorted(p.name for p in app.parent.iterdir() if p.name.startswith(".app")) == []


# -- the AMD Strix Halo node (x86-64 Ubuntu, PCI 1002:1586, KFD gfx1151) ----------------------------

GIB = 2**30
STRIX_PCI = [("0x1002", "0x1586")]
STRIX_RELEASE_TARGET = "x86_64-unknown-linux-gnu"


def strix_machine(home, **facts):
    """Fake KFD topology, DRM cards, /dev, /proc/meminfo and /proc/cmdline of a Strix Halo.

    `facts` may change gfx, vram, gtt, devices, cmdline and mem_kb from a 128 GB machine's.
    """
    gfx = facts.get("gfx", "110501")
    vram, gtt = facts.get("vram", 64 * GIB), facts.get("gtt", 31 * GIB)
    devices, cmdline = facts.get("devices", True), facts.get("cmdline", "")
    mem_kb = facts.get("mem_kb", 65466940)
    home = Path(home)
    for name in ("kfd", "drm", "dev"):
        shutil.rmtree(home / name, ignore_errors=True)
    for number, target in enumerate(("0", gfx)):
        node = home / "kfd" / str(number)
        node.mkdir(parents=True)
        (node / "properties").write_text(
            f"simd_count 80\ngfx_target_version {target}\n", encoding="utf-8"
        )
    card = home / "drm" / "card0" / "device"
    card.mkdir(parents=True)
    (card / "vendor").write_text("0x1002\n", encoding="utf-8")
    (card / "mem_info_vram_total").write_text(f"{vram}\n", encoding="utf-8")
    (card / "mem_info_gtt_total").write_text(f"{gtt}\n", encoding="utf-8")
    (home / "dev" / "dri").mkdir(parents=True)
    if devices:
        (home / "dev" / "kfd").write_text("", encoding="utf-8")
        (home / "dev" / "dri" / "renderD128").write_text("", encoding="utf-8")
    (home / "meminfo").write_text(
        f"MemTotal:       {mem_kb} kB\nMemAvailable:   {mem_kb - 2000000} kB\n", encoding="utf-8"
    )
    (home / "cmdline").write_text(
        f"BOOT_IMAGE=/vmlinuz root=UUID=x ro {cmdline}\n", encoding="utf-8"
    )
    return {
        "RAGON_KFD_NODES": str(home / "kfd"),
        "RAGON_DRM_DIR": str(home / "drm"),
        "RAGON_DEV_DIR": str(home / "dev"),
        "RAGON_MEMINFO": str(home / "meminfo"),
        "RAGON_CMDLINE": str(home / "cmdline"),
    }


POWER_HINT = (
    'for the node to return after a power loss, set "Restore on AC power loss" / '
    '"Power on after power failure" in the PC\'s firmware; Ragon cannot set it'
)


def run_strix(
    home, release_server, *args, kernel="7.0.0-43-generic", env=None, machine=None, **kwargs
):
    """Runs install.sh on the fake Strix Halo (or what `machine` changes about it)."""
    server = release_server(node_release(target=STRIX_RELEASE_TARGET))
    env_extra = {**strix_machine(home, **(machine or {})), **(env or {})}
    return run_install(
        home,
        server,
        *args,
        uname_m="x86_64",
        uname_r=kernel,
        nvidia_smi=False,
        pci=kwargs.pop("pci", STRIX_PCI),
        env_extra=env_extra,
        **kwargs,
    )


def test_a_strix_halo_is_a_node_by_default_and_prints_its_facts(tmp_path, release_server):
    (tmp_path / "groups-db").write_text("tester docker video render\n", encoding="utf-8")
    result = run_strix(tmp_path, release_server, machine={"cmdline": "ttm.pages_limit=31457280"})
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "role: node" in out and "not a GB10" not in out
    assert "AMD Strix Halo (gfx1151) found" in out
    assert "GPU carve-out 64.0 GiB, GTT 31.0 GiB, RAM seen by Linux 62.4 GiB" in out
    assert "machine 126 GiB" in out and "full speed" in out and "ttm.pages_limit=31457280" in out
    assert "GPU device: " in out and "kfd present" in out
    assert "video group: tester is in it" in out and "render group: tester is in it" in out
    # Host settings are applied (swap, sysctls, earlyoom), then the model is downloaded and started
    # as on the GB10 (its plan lives in the GPU carve-out); no NVIDIA Container Toolkit is named.
    assert "host settings applied" in out
    assert "NVIDIA Container Toolkit" not in out
    admin = logged(tmp_path, "admin.log")
    assert "host setup" in admin and "model download" in admin and "server start" in admin
    assert admin.index("host setup") < admin.index("model download") < admin.index("server start")
    # An AMD node is told once what its firmware needs after a power cut.
    assert out.count(POWER_HINT) == 1


def test_a_strix_halo_user_outside_the_gpu_groups_is_offered_usermod(tmp_path, release_server):
    result = run_strix(tmp_path, release_server)
    out = result.stdout
    assert result.returncode == 0, out + result.stderr
    assert "video group: tester added" in out and "render group: tester added" in out
    root = logged(tmp_path, "root.log")
    assert "usermod -aG video tester" in root and "usermod -aG render tester" in root


def test_a_strix_halo_without_the_gpu_devices_fails_the_step(tmp_path, release_server):
    (tmp_path / "groups-db").write_text("tester docker video render\n", encoding="utf-8")
    result = run_strix(tmp_path, release_server, machine={"devices": False})
    out = result.stdout
    assert result.returncode == 1
    assert "❌ GPU device:" in out and "/kfd is missing" in out and "renderD*" in out


@pytest.mark.parametrize(
    "kernel, accepted",
    [
        ("7.0.0-43-generic", True),
        ("6.19.2-1-generic", True),
        ("6.18.4-061804-generic", True),
        ("6.18.3-1-generic", False),
        ("6.17.0-19-generic", True),
        ("6.17.0-14-generic", False),
        ("6.14.0-1018-oem", True),
        ("6.14.0-1017-oem", False),
        ("6.8.0-31-generic", False),
        ("6.18.4", True),
    ],
)
def test_the_kernel_floor_of_a_strix_halo_node(tmp_path, release_server, kernel, accepted):
    result = run_strix(tmp_path, release_server, kernel=kernel)
    assert result.returncode == 0, result.stdout + result.stderr
    assert ("role: node" in result.stdout) is accepted
    if not accepted:
        # The default role falls back to the client; naming the node is refused with the reason.
        assert (
            f"kernel {kernel} is below the floor" in result.stdout
            and "role: client" in result.stdout
        )
        refused = run_strix(tmp_path, release_server, "--role", "node", kernel=kernel)
        assert refused.returncode == 1
        assert "cannot be a Ragon node" in refused.stderr and "--role client" in refused.stderr


@pytest.mark.parametrize(
    "machine, said",
    [
        ({"vram": 2 * GIB, "gtt": 60 * GIB}, "UMA Frame Buffer Size"),  # factory "Auto" carve-out
        ({"vram": 116 * GIB, "gtt": 4 * GIB, "mem_kb": 10 * 1024 * 1024}, "carve-out is too large"),
        ({"vram": 30 * GIB, "gtt": 20 * GIB, "mem_kb": 30 * 1024 * 1024}, "borrowed system RAM"),
    ],
)
def test_a_strix_halo_with_the_wrong_carve_out_is_refused_as_a_node(
    tmp_path, release_server, machine, said
):
    result = run_strix(tmp_path, release_server, machine=machine)
    assert said in result.stdout and "role: client" in result.stdout
    refused = run_strix(tmp_path, release_server, "--role", "node", machine=machine)
    assert refused.returncode == 1 and said in refused.stderr
    assert "64 GB on a 128 GB machine; a 64 GB machine is client only" in refused.stderr
    assert "never changes firmware" in refused.stderr


def test_a_strix_halo_with_little_ram_beside_the_carve_out_is_an_entry_node(
    tmp_path, release_server
):
    (tmp_path / "groups-db").write_text("tester docker video render\n", encoding="utf-8")
    machine = {"vram": 64 * GIB, "gtt": 10 * GIB, "mem_kb": 20 * 1024 * 1024}
    result = run_strix(tmp_path, release_server, machine=machine)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "role: node" in result.stdout and "an entry node: fewer conversations" in result.stdout


@pytest.mark.parametrize("vram_gib, ram_gib", [(36, 26), (40, 22), (48, 70)])
def test_a_carve_out_that_starts_no_session_installs_no_node(
    tmp_path, release_server, vram_gib, ram_gib
):
    """Tracker #4747: these were installed as nodes whose model server could not start."""
    machine = {"vram": vram_gib * GIB, "gtt": 10 * GIB, "mem_kb": ram_gib * 1024 * 1024}
    result = run_strix(tmp_path, release_server, machine=machine)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "role: client" in result.stdout and "Not installing the node" in result.stdout
    refused = run_strix(tmp_path, release_server, "--role", "node", machine=machine)
    assert refused.returncode == 1 and "cannot be a Ragon node" in refused.stderr


def test_other_amd_and_x86_machines_stay_clients(tmp_path, release_server):
    server = release_server(binaries(target=STRIX_RELEASE_TARGET))
    env = strix_machine(tmp_path)
    for pci, gfx in (
        ([("0x1002", "0x1585")], "110501"),  # another AMD APU
        (STRIX_PCI, "110000"),  # the right chip id, a different gfx target
        ([("0x8086", "0x1586")], "110501"),  # not AMD
        ([], "110501"),
    ):
        env = strix_machine(tmp_path, gfx=gfx)
        result = run_install(
            tmp_path, server, uname_m="x86_64", nvidia_smi=False, pci=pci, env_extra=env
        )
        assert "role: client" in result.stdout, result.stdout + result.stderr
        assert "Strix Halo" not in result.stdout.replace("an AMD Strix Halo", "")
    # Asked for by hand, such a machine gets the warning of every machine that is no node platform.
    result = run_install(
        tmp_path,
        release_server(node_release(target=STRIX_RELEASE_TARGET)),
        "--role",
        "node",
        uname_m="x86_64",
        nvidia_smi=False,
        pci=[("0x1002", "0x1585")],
        env_extra=env,
    )
    assert "This machine is not a GB10" in result.stdout


def test_the_client_message_names_both_node_platforms(tmp_path, release_server):
    server = release_server(binaries())
    result = run_install(tmp_path, server)
    assert "start one on a GB10 or an AMD Strix Halo" in result.stdout


def test_the_memory_thresholds_of_install_and_the_platform_module_agree():
    from dreamference.hardware import gpu_platform

    script = Path(KEYS["installer"]).read_text(encoding="utf-8")
    for name in ("MIN_VRAM_GB", "FULL_MIN_RAM_GB", "ENTRY_MIN_RAM_GB"):
        value = getattr(gpu_platform, f"STRIX_{name}")
        assert f"STRIX_{name}={value:.0f}" in script, name


# -- the fit check is the installer's first step (specs/DREAMFERENCE_FIT_CARD.md section 6.4) -------

FIT_SH = INSTALL_SH.parent / "scripts" / "fit" / "fit.sh"
FIT_FIXTURES = INSTALL_SH.parent / "tests" / "fixtures" / "fit"


def test_the_installer_omits_zero_gb_for_an_8_gb_mac(tmp_path, release_server):
    facts = tmp_path / "fit"
    shutil.copytree(FIT_FIXTURES / "m1-16-macos26", facts)
    (facts / "memsize").write_text("8589934592\n", encoding="utf-8")
    (facts / "sw_vers").write_text("12.3\n", encoding="utf-8")
    assets = binaries(target="aarch64-apple-darwin", signed=False)
    assets["fit.sh"] = FIT_SH.read_bytes()
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        "--role",
        "client",
        uname_s="Darwin",
        uname_m="arm64",
        env_extra={"RAGON_FIT_FIXTURES": str(facts)},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert result.stdout.splitlines()[0] == "🔎 fit: client only (Apple M1)"


@pytest.mark.parametrize(
    ("uname_s", "target", "fixture", "reason"),
    [
        ("Linux", TARGET, "x86-linux-32", "does not run on this chip"),
    ],
)
def test_a_piped_node_install_checks_verified_fit_before_host_preparation(
    tmp_path, release_server, uname_s, target, fixture, reason
):
    assets = binaries(target=target, signed=False)
    assets["fit.sh"] = FIT_SH.read_bytes()
    server = release_server(sign(assets))
    env = {"RAGON_FIT_FIXTURES": str(FIT_FIXTURES / fixture), "FAKE_SUDO": "password"}
    result = run_install(
        tmp_path, server, "--role", "node", env_extra=env, piped=True, uname_s=uname_s
    )
    assert result.returncode == 1
    assert result.stdout.splitlines()[0].startswith("🔎 fit: client only")
    assert reason in result.stderr
    assert "Nothing was installed" in result.stderr
    assert server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS", "fit.sh"]
    assert logged(tmp_path, "sudo.log") == ""
    assert logged(tmp_path, "apt.log") == ""


def run_strix_with_the_release_fit(home, release_server, fixture, *args):
    """Runs install.sh on a fit fixture's Strix Halo, with the fit.sh a release ships."""
    assets = node_release(target=STRIX_RELEASE_TARGET)
    assets["fit.sh"] = FIT_SH.read_bytes()
    server = release_server(sign(assets))
    facts = FIT_FIXTURES / fixture
    machine = strix_machine(
        home,
        vram=int((facts / "vram").read_text(encoding="utf-8")),
        mem_kb=int((facts / "meminfo").read_text(encoding="utf-8").split()[1]),
    )
    result = run_install(
        home,
        server,
        *args,
        uname_m="x86_64",
        uname_r="7.0.0-43-generic",
        nvidia_smi=False,
        pci=STRIX_PCI,
        env_extra={**machine, "RAGON_FIT_FIXTURES": str(facts)},
    )
    return result, server


def test_a_64_gb_strix_halo_installs_the_client_by_default(tmp_path, release_server):
    """Tracker #4747: the fit check's "client only" ended the default install with exit 1."""
    result, _ = run_strix_with_the_release_fit(tmp_path, release_server, "amd-gfx1151-linux-64")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "fit: client only" in result.stdout and "Not installing the node" in result.stdout
    assert "64 GB is not enough" in result.stdout and "role: client" in result.stdout
    assert (tmp_path / ".local/bin/ragon").is_symlink()
    assert logged(tmp_path, "admin.log") == "" and logged(tmp_path, "root.log") == ""


def test_a_64_gb_strix_halo_named_a_node_is_refused_before_any_install(tmp_path, release_server):
    result, server = run_strix_with_the_release_fit(
        tmp_path, release_server, "amd-gfx1151-linux-64", "--role", "node"
    )
    assert result.returncode == 1
    assert "cannot be a Ragon node" in result.stderr and "Nothing was installed" in result.stderr
    assert server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS", "fit.sh"]
    assert not (tmp_path / ".local").exists()
    assert logged(tmp_path, "sudo.log") == ""


def test_a_128_gb_strix_halo_is_a_node_by_default_with_the_release_fit(tmp_path, release_server):
    (tmp_path / "groups-db").write_text("tester docker video render\n", encoding="utf-8")
    result, _ = run_strix_with_the_release_fit(
        tmp_path, release_server, "amd-gfx1151-linux-carveout"
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "fit: full node" in result.stdout and "role: node" in result.stdout
    assert "server start" in logged(tmp_path, "admin.log")


@pytest.mark.parametrize(
    ("failure", "message"),
    [
        ("digest", "does not match its checksum"),
        ("missing", "could not get fit.sh"),
        ("no answer", "no usable answer"),
        ("failed exit", "no usable answer"),
    ],
)
def test_a_listed_fit_check_must_succeed_before_a_node_install(
    tmp_path, release_server, failure, message
):
    assets = binaries(signed=False)
    if failure == "failed exit":
        assets["fit.sh"] = FIT_SH.read_bytes().replace(
            b'if [ "$MODE" = json ]; then print_json;',
            b'if [ "$MODE" = json ]; then print_json; exit 9;',
        )
    else:
        assets["fit.sh"] = b'echo ran > "$HOME/fit-ran"; echo invalid\n'
    sign(assets)
    if failure == "digest":
        assets["fit.sh"] += b"# changed after signing\n"
    if failure == "missing":
        del assets["fit.sh"]
    server = release_server(assets)
    result = run_install(
        tmp_path,
        server,
        "--role",
        "node",
        piped=True,
        env_extra={"RAGON_FIT_FIXTURES": str(FIT_FIXTURES / "gb10-linux")},
    )
    assert result.returncode == 1
    assert message in result.stderr
    assert server.requested_assets()[:2] == ["SHA256SUMS.sig", "SHA256SUMS"]
    assert set(server.requested_assets()) <= {"SHA256SUMS.sig", "SHA256SUMS", "fit.sh"}
    assert logged(tmp_path, "sudo.log") == ""
    assert (tmp_path / "fit-ran").exists() == (failure == "no answer")


@pytest.mark.parametrize("source", ["neighbor", "legacy", "bundle"])
def test_unsigned_fit_scripts_are_never_run(tmp_path, release_server, source):
    assets = binaries(signed=False)
    installer = tmp_path / "install.sh"
    shutil.copy(KEYS["installer"], installer)
    marker = b'echo ran > "$HOME/fit-ran"\n'
    if source == "neighbor":
        (tmp_path / "fit.sh").write_bytes(marker)
        sign(assets)
        args, tag = [], "v9.9.9"
    else:
        assets["fit.sh"] = marker
        sign(assets)
        del assets["SHA256SUMS.sig"]
        args, tag = ["--version", "v0.8.9"], "v0.8.9"
        if source == "bundle":
            bundle = tmp_path / "bundle"
            bundle.mkdir()
            for name, body in assets.items():
                (bundle / name).write_bytes(body)
            (bundle / "VERSION").write_text("this-fixture\n", encoding="utf-8")
            args = ["--from", str(bundle)]
    server = release_server(assets, tag=tag)
    result = run_install(tmp_path, server, *args, installer=installer, piped=source == "legacy")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "fit: not checked" in result.stdout.splitlines()[0]
    assert "fit.sh" not in server.requested_assets()
    assert not (tmp_path / "fit-ran").exists()


def test_a_node_install_stops_on_short_disk_before_the_model_and_no_model_only_warns(
    tmp_path, release_server
):
    fixtures = tmp_path / "short-disk"
    shutil.copytree(FIT_FIXTURES / "gb10-linux", fixtures)
    shutil.copy(FIT_FIXTURES / "fit-table.json", fixtures / "fit-table.json")
    (fixtures / "df").write_text(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n"
        "/dev/nvme0n1p2 976490576 924061776 52428800 95% /home\n",
        encoding="utf-8",
    )
    env = {"RAGON_FIT_FIXTURES": str(fixtures)}
    assets = node_release()
    assets["fit.sh"] = FIT_SH.read_bytes()
    server = release_server(sign(assets))
    stopped = run_install(tmp_path, server, "--role", "node", env_extra=env)
    assert stopped.returncode == 1
    assert "fit: full node" in stopped.stdout.splitlines()[0]
    assert "free at least" in stopped.stderr
    assert server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS", "fit.sh"]
    warned = run_install(
        tmp_path, server, "--role", "node", "--no-model", "--no-host-setup", env_extra=env
    )
    assert warned.returncode == 0, warned.stdout + warned.stderr
    assert "more free disk" in warned.stdout


@pytest.mark.parametrize(
    "cache,free,needed",
    [
        ("complete", 40, 20),
        ("complete", 20, 20),
        ("complete", 19, 20),
        ("old-revision", 20, 42),
        ("short-drafter", 20, 22),
    ],
)
def test_node_update_budgets_only_for_missing_default_model_downloads(
    tmp_path, release_server, monkeypatch, cache, free, needed
):
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_MODEL_ALIAS,
        RELEASE_HOSTED_MODELS,
        ModelMatrixRegistry,
    )
    from scripts import fit_embed, fit_table

    monkeypatch.setitem(
        FAKE_TOOLS,
        "python3",
        f'if [ "$1 $2" = "-I -" ]; then exec {shlex.quote(sys.executable)} "$@"; fi\n'
        + FAKE_TOOLS["python3"],
    )
    registry = ModelMatrixRegistry
    install_dir = tmp_path / "install"
    install_dir.mkdir()
    (install_dir / "VERSION").write_text("v9.9.8\n", encoding="utf-8")
    hub = tmp_path / "hub-cache"
    repo = registry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
    revision = registry.pinned_revision(DEFAULT_MODEL_ALIAS)
    assert revision is not None
    if cache == "old-revision":
        revision = "0" * 40
    snapshot = hub / ("models--" + repo.replace("/", "--")) / "snapshots" / revision
    snapshot.mkdir(parents=True)
    for name in ("config.json", "tokenizer.json", "model.safetensors"):
        (snapshot / name).write_bytes(b"{}")
    for repo, source in RELEASE_HOSTED_MODELS.items():
        repo_dir = hub / ("models--" + repo.replace("/", "--"))
        folder = repo_dir / "snapshots" / source["revision"]
        folder.mkdir(parents=True)
        (repo_dir / "blobs").mkdir()
        for name, pin in source["files"].items():
            blob = repo_dir / "blobs" / pin["sha256"]
            size = fit_table.HOSTED_ASSET_BYTES[pin["url"].rsplit("/", 1)[-1]]
            with blob.open("wb") as stream:
                stream.truncate(1 if cache == "short-drafter" and size > 1_000_000_000 else size)
            (folder / name).symlink_to(Path("../../blobs") / blob.name)
    fixtures = tmp_path / "disk"
    shutil.copytree(FIT_FIXTURES / "gb10-linux", fixtures)
    (fixtures / "df").write_text(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n"
        f"fixture 976490576 934547536 {free * 1048576} 95% /\n",
        encoding="utf-8",
    )
    fit, _ = fit_embed.build_assets(fit_embed.TABLE_PATH, "9.9.9", tmp_path / "dist")
    assets = node_release()
    assets["fit.sh"] = fit.read_bytes()
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        "--role",
        "node",
        "--no-host-setup",
        "--no-advertise",
        "--no-app",
        gpu="NVIDIA GB10",
        env_extra={
            **DOCKER_USER,
            "HF_HUB_CACHE": str(hub),
            "RAGON_FIT_FIXTURES": str(fixtures),
            "RAGON_INSTALL_DIR": str(install_dir),
        },
    )
    if free < needed:
        assert result.returncode == 1, result.stdout + result.stderr
        assert f"About {needed} GB needed, {free} GB free." in result.stderr
        assert "The installed release is untouched." in result.stderr
        assert "ragon-admin server start" in result.stderr
        assert (install_dir / "VERSION").read_text(encoding="utf-8").strip() == "v9.9.8"
        assert "model download" not in admin_calls(tmp_path)
        return
    assert result.returncode == 0, result.stdout + result.stderr
    assert "more free disk" not in result.stdout
    assert (install_dir / "VERSION").read_text(encoding="utf-8").strip() == "v9.9.9"
    assert "model download" in admin_calls(tmp_path)
    assert "server start" in admin_calls(tmp_path)


@pytest.mark.parametrize("answers, request_code", [("1\n", "0"), ("2\n", "0"), ("2\n", "4")])
def test_a_short_disk_stops_only_a_machine_that_downloads_the_model_now(
    tmp_path, release_server, answers, request_code
):
    assets = node_release()
    assets["fit.sh"] = assets["fit.sh"].replace(b'"disk_short_gb":0', b'"disk_short_gb":7')
    result = run_install(
        tmp_path,
        release_server(sign(assets)),
        gpu="NVIDIA GB10",
        env_extra={**DOCKER_USER, "FAKE_REQUEST": request_code},
        terminal_input=answers,
    )
    calls = admin_calls(tmp_path)
    assert "model download" not in calls and "server start" not in calls
    if answers == "1\n":
        assert result.returncode == 1 and "free at least 7 GB" in result.stderr
        assert calls == [] and logged(tmp_path, "sudo.log") == ""
        return
    assert result.returncode == 0, result.stdout + result.stderr
    assert "node request --installer" in calls
    # No primary was found, and it is the first machine after all: the install says what is left.
    left = "👉 no model yet: free at least 7 GB, then run `ragon-admin server start`"
    assert (left in result.stdout) is (request_code == "4")


@pytest.mark.parametrize("tamper", [False, True])
def test_checkout_provision_checks_the_copied_fit_script(
    tmp_path, monkeypatch, release_server, tamper
):
    installed_bin = tmp_path / "source" / "bin"
    installed_bin.mkdir(parents=True)
    for name in ("ragon", "codex-code-mode-host"):
        (installed_bin / name).write_bytes(b"#!/bin/sh\n")
    monkeypatch.setattr(codex_branded_builder, "INSTALL_DIR", str(installed_bin.parent))
    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: True))
    monkeypatch.setattr(fleet_bundle, "BUNDLE_ROOT", str(tmp_path / "bundles"))
    monkeypatch.setattr(FleetBundle, "target", classmethod(lambda cls: TARGET))

    run = subprocess.run

    def wheel(argv, **kwargs):
        if argv[1:4] != ["-m", "pip", "wheel"]:
            return run(argv, **kwargs)
        staging = Path(argv[argv.index("-w") + 1])
        (staging / "dreamference-9.9.9-py3-none-any.whl").write_bytes(b"a wheel")
        return subprocess.CompletedProcess(argv, 0, "", "")

    with monkeypatch.context() as build:
        build.setattr(fleet_bundle.subprocess, "run", wheel)
        bundle = FleetBundle.build()
    assert bundle is not None

    remote = tmp_path / "remote"
    monkeypatch.setattr(node_provisioner, "REMOTE_BUNDLE_DIR", str(remote))
    monkeypatch.setattr(NodeProvisioner, "_reprobe", lambda *args: True)
    server = release_server({})
    home = tmp_path / "node"
    home.mkdir()

    class Session:
        def rsync(self, source, destination):
            shutil.copytree(source, destination)
            if tamper:
                (Path(destination) / "fit.sh").write_text(
                    'touch "$HOME/fit-ran"\n', encoding="utf-8"
                )
            return subprocess.CompletedProcess([], 0, "", "")

        def run(self, command, **kwargs):
            shell, installer, *args = shlex.split(command)
            assert shell == "bash"
            self.result = run_install(
                home,
                server,
                *args,
                installer=installer,
                env_extra={"RAGON_FIT_FIXTURES": str(FIT_FIXTURES / "gb10-linux")},
            )
            return self.result

    provisioner = NodeProvisioner(["test-node"], {})
    provisioner.bundle = bundle
    provisioner.results["test-node"] = {"done": []}
    session = Session()
    assert provisioner._step_install("test-node", session) is not tamper, (
        session.result.stdout + session.result.stderr
    )
    if tamper:
        assert "does not match its checksum in the checkout installer" in session.result.stderr
        assert nothing_installed(home)
        assert not (home / "fit-ran").exists()
    else:
        assert "fit: full node" in session.result.stdout.splitlines()[0]
        assert (home / ".local/bin/ragon-admin").is_symlink()
    assert not server.requests


def test_a_release_fleet_bundle_refreshes_incomplete_caches_and_installs_offline(
    tmp_path, monkeypatch, release_server
):
    bundleroot = tmp_path / "bundles"
    cache = bundleroot / "bundle-v9.9.9"
    cache.mkdir(parents=True)
    (cache / f"ragon-{TARGET}.sha256sums").write_text("incomplete download\n", encoding="utf-8")
    assets = node_release()
    assets["install.sh"] = Path(KEYS["installer"]).read_bytes()
    sign(assets)
    monkeypatch.setattr(fleet_bundle, "BUNDLE_ROOT", str(bundleroot))
    monkeypatch.setattr(FleetBundle, "target", classmethod(lambda cls: TARGET))
    downloads = []

    def download(argv, **kwargs):
        downloads.append(argv)
        destination = Path(argv[argv.index("-D") + 1])
        patterns = [argv[index + 1] for index, value in enumerate(argv) if value == "-p"]
        for name, body in assets.items():
            if any(fnmatch.fnmatchcase(name, pattern) for pattern in patterns):
                (destination / name).write_bytes(body)
        return subprocess.CompletedProcess(argv, 0, "", "")

    with monkeypatch.context() as fetch:
        fetch.setattr(fleet_bundle.shutil, "which", lambda name: "/usr/bin/gh")
        fetch.setattr(fleet_bundle.subprocess, "run", download)
        assert FleetBundle.build("release=9.9.9") == cache
        assert (cache / "fit.sh").read_bytes() == assets["fit.sh"]
        (cache / "fit.sh").unlink()
        assert FleetBundle.build("release=9.9.9") == cache
        assert FleetBundle.build("release=9.9.9") == cache
    # Each download is two calls: the signed list, then what it names.
    assert len(downloads) == 4

    server = release_server({})
    result = run_install(
        tmp_path,
        server,
        "--from",
        str(cache),
        "--role",
        "node",
        "--no-model",
        "--no-host-setup",
        "--no-advertise",
        installer=cache / "install.sh",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "fit: full node" in result.stdout.splitlines()[0]
    assert (tmp_path / ".local/bin/ragon-admin").is_symlink()
    assert not server.requests


def _cached_release_assets(case):
    installer = b'#!/bin/bash\ntouch "$HOME/installer-ran"\n'
    assets = node_release()
    if case == "historical":
        del assets["fit.sh"]
    if case != "unsigned-installer-entry":
        assets["install.sh"] = installer
    signing_key = "release"
    if case in {"rotated-key", "unendorsed-key"}:
        signing_key = "next"
        transition = KEYS["next"].with_suffix(".pub").read_bytes()
        assets["release-key-transition.pub"] = transition
        endorser = "release" if case == "rotated-key" else "attacker"
        assets["release-key-transition.pub.sig"] = ssh_sign(
            transition, endorser, "ragon-release-key"
        )
    sign(assets, key=signing_key)
    if case == "wrong-namespace":
        assets["SHA256SUMS.sig"] = ssh_sign(assets["SHA256SUMS"], namespace="ragon-adapter")
    elif case == "changed-manifest":
        assets["SHA256SUMS"] += b"\n"
    if case == "changed-fit":
        assets["fit.sh"] += b"\n"
    if case == "changed-installer":
        assets["install.sh"] = b'#!/bin/bash\ntouch "$HOME/changed-installer-ran"\n'
    elif case == "unsigned-installer-entry":
        assets["install.sh"] = installer
    return assets


@pytest.fixture
def cached_fleet_release(tmp_path, monkeypatch, case):
    bundleroot = tmp_path / "bundles"
    cache = bundleroot / "bundle-v9.9.9"
    cache.mkdir(parents=True)
    (cache / "VERSION").write_text("v9.9.9\n", encoding="utf-8")
    for name, body in _cached_release_assets(case).items():
        (cache / name).write_bytes(body)

    monkeypatch.setattr(
        release_signature,
        "RELEASE_KEYS",
        (KEYS["release"].with_suffix(".pub").read_text(encoding="utf-8"),),
    )
    monkeypatch.setattr(fleet_bundle, "BUNDLE_ROOT", str(bundleroot))
    monkeypatch.setattr(FleetBundle, "target", classmethod(lambda cls: TARGET))
    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: False))
    monkeypatch.setattr("dreamference.__version__", "9.9.9")
    monkeypatch.setattr(fleet_bundle.shutil, "which", lambda name: "/usr/bin/gh")
    remote = tmp_path / "remote"
    remote.mkdir()
    monkeypatch.setattr(node_provisioner, "REMOTE_BUNDLE_DIR", remote.as_posix())
    monkeypatch.setattr(NodeProvisioner, "_resolve_hosts", lambda self: True)
    monkeypatch.setattr(NodeProvisioner, "_reprobe", lambda *args: True)
    if sys.platform == "win32":
        monkeypatch.setattr(
            node_provisioner.FleetModelPlan, "plan", classmethod(lambda cls, model: {})
        )

    run = subprocess.run

    def no_download(argv, **kwargs):
        assert argv[0] != "gh", "the fixture already has a populated release cache"
        return run(argv, **kwargs)

    monkeypatch.setattr(fleet_bundle.subprocess, "run", no_download)
    actions = []

    class Session:
        def rsync(self, source, destination):
            actions.append("copy")
            shutil.copytree(source, destination)
            if case == "remote-installer":
                (Path(destination) / "install.sh").write_bytes(
                    b'#!/bin/bash\ntouch "$HOME/changed-installer-ran"\n'
                )
            return subprocess.CompletedProcess([], 0, "", "")

        def run(self, command, **kwargs):
            actions.append("install command")
            git_bash = Path(r"C:\Program Files\Git\usr\bin\bash.exe")
            use_git_bash = sys.platform == "win32" and git_bash.is_file()
            bash_bin = str(git_bash) if use_git_bash else "bash"
            child_env = {**os.environ, "HOME": str(tmp_path)}
            if use_git_bash:
                child_env["PATH"] = f"{git_bash.parent}{os.pathsep}{child_env.get('PATH', '')}"
            # shutil.which is patched above, so look through PATH directly.
            if not any(
                os.access(Path(d) / "sha256sum", os.X_OK)
                for d in child_env["PATH"].split(os.pathsep)
            ):
                # The command is written for the Linux node; macOS ships only shasum.
                shim = tmp_path / "sha256sum-shim"
                shim.mkdir(exist_ok=True)
                (shim / "sha256sum").write_text('#!/bin/sh\nexec shasum -a 256 "$@"\n')
                (shim / "sha256sum").chmod(0o755)
                child_env["PATH"] = f"{shim}{os.pathsep}{child_env['PATH']}"
            return run(
                [bash_bin, "-c", command],
                env=child_env,
                capture_output=True,
                text=True,
                check=False,
            )

    def provision(provisioner):
        actions.append("connect")
        provisioner.results["test-node"] = {"done": []}
        installed = provisioner._step_install("test-node", Session())
        provisioner.results["test-node"]["complete"] = installed

    monkeypatch.setattr(NodeProvisioner, "_questions_first", provision)
    return cache, actions


@pytest.mark.parametrize(
    ("case", "error"),
    [
        ("valid", None),
        ("rotated-key", None),
        ("wrong-namespace", "SHA256SUMS.sig could not be verified"),
        ("unendorsed-key", "release-key-transition.pub.sig could not be verified"),
        ("historical", "SHA256SUMS does not list fit.sh"),
        ("unsigned-installer-entry", "SHA256SUMS does not list install.sh"),
        ("changed-installer", "install.sh does not match signed SHA256SUMS"),
        ("changed-fit", "fit.sh does not match signed SHA256SUMS"),
        ("changed-manifest", "SHA256SUMS.sig could not be verified"),
        ("remote-installer", "install.sh: FAILED"),
    ],
)
def test_fleet_provision_authenticates_the_cached_release_before_running_it(
    tmp_path, capsys, cached_fleet_release, case, error
):
    cache, actions = cached_fleet_release
    # "this" on an installed release also resolves to a release. The cached VERSION marker
    # cannot reclassify that bundle as an unsigned checkout.
    source = "this" if case == "changed-installer" else "release=9.9.9"
    if source == "this":
        (cache / "VERSION").write_text("this-fixture\n", encoding="utf-8")
    result = NodeProvisioner(["test-node"], {"source": source}).run()
    if error is None:
        assert result == 0
        assert actions == ["connect", "copy", "install command"]
        assert (tmp_path / "installer-ran").is_file()
    else:
        assert result == 1
        assert error in capsys.readouterr().out
        assert actions == (
            ["connect", "copy", "install command"] if case == "remote-installer" else []
        )
        assert not (tmp_path / "installer-ran").exists()
        assert not (tmp_path / "changed-installer-ran").exists()


def test_a_release_without_fit_sh_is_installed_and_says_the_fit_was_not_checked(
    tmp_path, release_server
):
    server = release_server(binaries())
    result = run_install(tmp_path, server)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "fit: not checked" in result.stdout


@pytest.mark.parametrize(
    ("args", "gpu"),
    [(("--role", "node"), "Some Other GPU"), ((), "NVIDIA GB10")],
    ids=["explicit-node", "default-node"],
)
def test_a_release_without_signed_fit_sh_refuses_node_install(tmp_path, release_server, args, gpu):
    server = release_server(binaries())
    result = run_install(tmp_path, server, *args, gpu=gpu, env_extra={"FAKE_SUDO": "password"})
    assert result.returncode == 1
    assert "fit: not checked" in result.stdout.splitlines()[0]
    assert "cannot install a Ragon node" in result.stderr
    assert "has no signed fit.sh" in result.stderr
    assert "--role client" in result.stderr
    assert server.requested_assets() == ["SHA256SUMS.sig", "SHA256SUMS"]
    assert logged(tmp_path, "sudo.log") == ""
    assert logged(tmp_path, "apt.log") == ""
    assert nothing_installed(tmp_path)


def test_the_plugin_mirror_is_checked_against_sha256sums_and_installed(tmp_path, release_server):
    assets = binaries(signed=False)
    assets["plugins-mirror.tar.zst"] = b"zstd-plugin-mirror-payload"
    result = run_install(tmp_path, release_server(sign(assets)), "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    mirror = tmp_path / ".local/share/dreamference/ragon/plugins-mirror.tar.zst"
    assert mirror.read_bytes() == b"zstd-plugin-mirror-payload"
    expected_mode = 0o644
    mode_mask = 0o777
    assert (mirror.stat().st_mode & mode_mask) == expected_mode


def test_a_corrupt_plugin_mirror_stops_the_install_before_anything_is_placed(
    tmp_path, release_server
):
    assets = binaries(signed=False)
    assets["plugins-mirror.tar.zst"] = b"good-mirror"
    signed = sign(assets)
    signed["plugins-mirror.tar.zst"] = b"tampered-mirror"
    result = run_install(tmp_path, release_server(signed), "--role", "client")
    assert result.returncode == 1
    assert "plugins-mirror.tar.zst does not match its checksum in SHA256SUMS" in result.stderr
    assert nothing_installed(tmp_path)
    assert not (tmp_path / ".local/share/dreamference/ragon/plugins-mirror.tar.zst").exists()


def test_a_plugin_mirror_listed_in_sha256sums_but_missing_from_the_release_stops_the_install(
    tmp_path, release_server
):
    assets = binaries(signed=False)
    assets["plugins-mirror.tar.zst"] = b"good-mirror"
    signed = sign(assets)
    del signed["plugins-mirror.tar.zst"]
    result = run_install(tmp_path, release_server(signed), "--role", "client")
    assert result.returncode == 1
    assert "SHA256SUMS lists plugins-mirror.tar.zst, but release" in result.stderr
    assert nothing_installed(tmp_path)


def test_an_unlisted_plugin_mirror_on_a_signed_release_stops_the_install(tmp_path, release_server):
    signed = binaries()
    signed["plugins-mirror.tar.zst"] = b"unlisted-mirror"
    result = run_install(tmp_path, release_server(signed), "--role", "client")
    assert result.returncode == 1
    assert "SHA256SUMS has no checksum for plugins-mirror.tar.zst" in result.stderr
    assert nothing_installed(tmp_path)


# -- `ragon update` on a node, for real, in a throwaway container (test-gap TG95-2, #95) -------------
#
# Contract (docs/dev/node.md, "Updating a node"): `ragon update` replaces the launcher's binaries and
# then asks the node's EXISTING ragon-admin for `night migrate --from-update`; the Python wheel is not
# touched (a separate install/provision step moves it). So the scenario starts from a prior node
# release (a venv with the real dreamference package, in RAGON_E2E_NODE_IMAGE), seeds real legacy
# Night Shift state (a timer unit and a recurring template), runs the real signed `ragon update`, then
# checks the launcher version, unchanged wheel, migrated state and a tool call through the
# installed node's model gate. A deterministic backend behind the gate keeps this CPU-only.
# The workflow sets the opt-in below via scripts/ci/node_update_container.py, using an ephemeral
# release key and two test-only builds of the real updater. The normal release binary is the candidate.
E2E_WINDOW = "01:30-06:45"


@pytest.fixture
def update_container_inputs(request):
    """Require the named launcher and all other inputs when the release workflow runs the pair."""
    binary_env = UPDATE_CONTAINER_BINARIES[request.node.originalname]
    variables = (
        binary_env,
        "RAGON_E2E_UPDATE_BIN_VERSION",
        "RAGON_E2E_UPDATE_KEY",
        "RAGON_E2E_NODE_IMAGE",
        "RAGON_E2E_NODE_VERSION",
        "RAGON_E2E_UPDATE_CANDIDATE",
        "RAGON_E2E_UPDATE_CANDIDATE_VERSION",
    )
    missing = [name for name in variables if not os.environ.get(name)]
    missing.extend(tool for tool in ("docker", "openssl") if not shutil.which(tool))
    if missing:
        detail = f"missing container update inputs: {', '.join(missing)}"
        if os.environ.get("RAGON_REQUIRE_UPDATE_CONTAINER") == "1":
            pytest.fail(detail)
        pytest.skip(detail)
    return {name: os.environ[name] for name in variables}, binary_env


E2E_SERVER = r"""
import json, ssl, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
release = json.load(open("/fixture/index.json"))
names = release["assets"]
class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_GET(self):
        base = "https://api.github.com/repos/test/ragon"
        if self.path.endswith("/releases/latest"):
            body = json.dumps({"url": base + "/releases/1", "tag_name": release["tag"], "draft": False,
                "assets": [{"url": f"{base}/releases/assets/{i}", "id": i, "name": n, "size": 0}
                           for i, n in enumerate(names)]}).encode()
        elif "/releases/assets/" in self.path:
            body = open("/fixture/assets/" + names[int(self.path.rsplit("/", 1)[1])], "rb").read()
        else:
            self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers(); return
        self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers()
        self.wfile.write(body)
server = HTTPServer(("127.0.0.1", 443), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/fixture/cert.pem", "/fixture/key.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
"""

# Runs with the node venv's python, so every import is the installed (prior release) package.
E2E_NODE_PROBE = r"""
import json, os, socket, sys, time
from importlib import metadata
from pathlib import Path
home = Path(os.path.expanduser("~"))
codex_home = home / ".ragon"
command = sys.argv[1]
if command == "seed":
    from dreamference.night_shift import NightShiftRecurring, NightShiftScheduler
    from dreamference.night_shift.night_shift_scheduler import UNIT
    unit_dir = NightShiftScheduler.unit_dir()
    unit_dir.mkdir(parents=True, exist_ok=True)
    timer, service = NightShiftScheduler.render_units(sys.argv[2], "/usr/bin/ragon-admin")
    (unit_dir / f"{UNIT}.timer").write_text(timer, encoding="utf-8")
    (unit_dir / f"{UNIT}.service").write_text(service, encoding="utf-8")
    NightShiftRecurring.add(codex_home / "night", home, "Tidy imports", "daily")
elif command == "scheduler":  # the live scheduler the migration waits for: a held lock, a fresh tick
    from dreamference.config.file_lock import FileLock
    from dreamference.night_shift import NightShiftAutomations
    sidecars = codex_home / "ragon-automations"
    sidecars.mkdir(parents=True, exist_ok=True, mode=0o700)
    with (sidecars / ".scheduler.lock").open("w", encoding="utf-8") as handle:
        FileLock.lock(handle, wait=False)
        while True:
            (sidecars / "scheduler.json").write_text(
                json.dumps({"last_tick_ms": NightShiftAutomations.now_ms(), "next_due_ms": {}}),
                encoding="utf-8")
            time.sleep(2)
elif command == "backend":  # the model side of the real gate
    from http.server import BaseHTTPRequestHandler, HTTPServer
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass
        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path != "/v1/responses" or request["model"] != "canary-model":
                self.send_error(404)
                return
            item = {"type": "function_call", "name": "get_weather", "call_id": "call_1",
                    "arguments": json.dumps({"city": "Paris"})}
            events = [{"type": "response.output_item.done", "item": item},
                      {"type": "response.completed", "response": {"output": [item]}}]
            body = "".join(f"data: {json.dumps(e)}\n\n" for e in events).encode()
            self.send_response(200); self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body))); self.end_headers()
            self.wfile.write(body)
    HTTPServer(("127.0.0.1", 18000), Handler).serve_forever()
elif command == "wait":
    for _ in range(100):
        try:
            with socket.create_connection(("127.0.0.1", int(sys.argv[2])), timeout=1):
                break
        except OSError:
            time.sleep(0.1)
    else:
        sys.exit(f"port {sys.argv[2]} did not become ready")
elif command == "canary":
    from dreamference.vllm_server.tool_call_canary import ToolCallCanary
    passed, line = ToolCallCanary.run("http://127.0.0.1:8000", "canary-model", timeout=20)
    print(json.dumps({"passed": passed, "line": line}))
elif command == "state":
    from dreamference.night_shift import NightShiftAutomations, NightShiftScheduler
    from dreamference.night_shift.night_shift_scheduler import UNIT
    recurring = codex_home / "night" / "recurring"
    print(json.dumps({
        "package": metadata.version("dreamference"),
        "timer": (NightShiftScheduler.unit_dir() / f"{UNIT}.timer").exists(),
        "templates": len(list(recurring.glob("r*.json"))),
        "saved": len(list((recurring / "migrated").glob("r*.json"))),
        "window": NightShiftAutomations.window_from_automation(codex_home),
    }))
"""

E2E_SCENARIO = r"""set -eu
export HOME=/home/user SSL_CERT_FILE=/fixture/cert.pem RAGON_RELEASE_REPO=test/ragon
NODE=/opt/node-venv; PY=$NODE/bin/python; PROBE="$PY /fixture/probe.py"
BIN=$HOME/.local/share/dreamference/ragon/bin/ragon
mkdir -p $HOME/.local/bin "$(dirname "$BIN")" $HOME/stubbin $HOME/gate
cp /ragon-under-test "$BIN"
chmod +x "$BIN"
ln -s $NODE/bin/ragon-admin $HOME/.local/bin/ragon-admin
# systemd is not running here: a user systemctl that says "enabled" and succeeds
printf '#!/bin/sh\n[ "$2" = is-enabled ] && echo enabled\nexit 0\n' > $HOME/stubbin/systemctl
chmod +x $HOME/stubbin/systemctl; export PATH=$HOME/stubbin:$PATH
$PROBE seed __WINDOW__
$PROBE scheduler & $PROBE backend & $PY /fixture/server.py &
$PROBE wait 443
$PROBE wait 18000
# The model backend already answers, but the canary needs the node's serving port.
canary=$($PROBE canary)
echo "canary without gate: $canary"
$PY -m dreamference.vllm_server.model_gate_service \
    --listen 127.0.0.1:8000 --upstream 127.0.0.1:18000 --state "$HOME/gate" &
$PROBE wait 8000
version=$("$BIN" --version)
echo "version before: $version"
state=$($PROBE state)
echo "state before: $state"
status=0
"$BIN" update > "$HOME/update.log" 2>&1 || status=$?
echo "update exit: $status"
sed 's/^/update> /' "$HOME/update.log"
version=$("$BIN" --version)
echo "version after: $version"
state=$($PROBE state)
echo "state after: $state"
canary=$($PROBE canary)
echo "canary after: $canary"
"""


def _scenario_lines(out, prefix):
    return [line[len(prefix) :] for line in out.splitlines() if line.startswith(prefix)]


def _scenario_json(out, prefix):
    lines = _scenario_lines(out, prefix)
    assert len(lines) == 1, out
    return json.loads(lines[0])


def assert_launcher_updated(out, prior, candidate):
    """The signed candidate was installed over the old launcher."""
    assert _scenario_lines(out, "update exit: ") == ["0"], out
    assert _scenario_lines(out, "version before: ") == [f"ragon {prior}"], out
    assert _scenario_lines(out, "version after: ") == [f"ragon {candidate}"], out
    assert prior != candidate, out


def assert_node_kept_and_serving(out, node_version):
    """The prior release's wheel stayed as it was and the canary is served, in both builds."""
    before = _scenario_json(out, "state before: ")
    after = _scenario_json(out, "state after: ")
    assert before["package"] == node_version, before
    assert after["package"] == before["package"], (before, after)  # the wheel is not updated
    without_gate = _scenario_json(out, "canary without gate: ")
    assert without_gate["passed"] is False, without_gate
    canary = _scenario_json(out, "canary after: ")
    assert canary["passed"] is True and "get_weather" in canary["line"], canary


def assert_night_migration_ran(out):
    """The real admin migrated the seeded Night Shift state.

    The shared positive assertion of both tests: the update test must pass it, and the control
    (a build that skips `run_night_migration`) must fail it.
    """
    before = _scenario_json(out, "state before: ")
    after = _scenario_json(out, "state after: ")
    assert before["timer"] is True and before["templates"] == 1 and before["window"] is None, before
    assert any("Night Shift migrated" in line for line in _scenario_lines(out, "update> ")), out
    assert after["timer"] is False, after
    assert after["window"] == ["ACTIVE", E2E_WINDOW], after
    assert after["templates"] == 0 and after["saved"] == 1, after


def run_update_in_container(tmp_path, inputs):
    """Runs the scenario with `binary` as the node's installed ragon; returns its output."""
    variables, binary_env = inputs
    binary = Path(variables[binary_env]).resolve(strict=True)
    candidate = Path(variables["RAGON_E2E_UPDATE_CANDIDATE"]).read_bytes()
    fixture = tmp_path.resolve() / "fixture"
    (fixture / "assets").mkdir(parents=True)
    target = "x86_64-unknown-linux-gnu" if platform.machine() == "x86_64" else TARGET
    assets = binaries(signed=False, target=target, launcher=candidate)
    KEYS["container-update"] = Path(variables["RAGON_E2E_UPDATE_KEY"])
    try:
        assets = sign(assets, key="container-update")
    finally:
        del KEYS["container-update"]
    for name, body in assets.items():
        (fixture / "assets" / name).write_bytes(body)
    (fixture / "index.json").write_text(
        json.dumps(
            {
                "assets": list(assets),
                "tag": "v" + variables["RAGON_E2E_UPDATE_CANDIDATE_VERSION"],
            }
        )
    )
    (fixture / "server.py").write_text(E2E_SERVER)
    (fixture / "probe.py").write_text(E2E_NODE_PROBE)
    (fixture / "scenario.sh").write_text(E2E_SCENARIO.replace("__WINDOW__", E2E_WINDOW))
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=api.github.com", "-addext", "subjectAltName=DNS:api.github.com",
         "-keyout", str(fixture / "key.pem"), "-out", str(fixture / "cert.pem")],
        check=True,
        capture_output=True,
    )  # fmt: skip
    result = subprocess.run(
        [
            "docker", "run", "--rm", "--pull=never",
            "--network", "none",
            "--platform", "linux/amd64" if target.startswith("x86_64") else "linux/arm64",
            "--add-host", "api.github.com:127.0.0.1",
            "-v", f"{fixture}:/fixture:ro",
            "-v", f"{binary}:/ragon-under-test:ro",
            variables["RAGON_E2E_NODE_IMAGE"], "sh", "/fixture/scenario.sh",
        ],
        capture_output=True,
        text=True,
        timeout=300,
    )  # fmt: skip
    output = result.stdout + result.stderr
    assert result.returncode == 0, output
    return output


@pytest.mark.update_container
def test_ragon_update_on_a_node_installs_a_signed_candidate_and_runs_the_night_migration(
    tmp_path, update_container_inputs
):
    variables, _ = update_container_inputs
    out = run_update_in_container(tmp_path, update_container_inputs)
    assert_launcher_updated(
        out,
        variables["RAGON_E2E_UPDATE_BIN_VERSION"],
        variables["RAGON_E2E_UPDATE_CANDIDATE_VERSION"],
    )
    assert_node_kept_and_serving(out, variables["RAGON_E2E_NODE_VERSION"])
    assert_night_migration_ran(out)


@pytest.mark.update_container
def test_the_same_scenario_notices_a_build_that_skips_the_night_migration(
    tmp_path, update_container_inputs
):
    variables, _ = update_container_inputs
    out = run_update_in_container(tmp_path, update_container_inputs)
    assert_launcher_updated(
        out,
        variables["RAGON_E2E_UPDATE_BIN_VERSION"],
        variables["RAGON_E2E_UPDATE_CANDIDATE_VERSION"],
    )
    assert_node_kept_and_serving(out, variables["RAGON_E2E_NODE_VERSION"])
    with pytest.raises(AssertionError):
        assert_night_migration_ran(out)
    after = _scenario_json(out, "state after: ")
    assert after["timer"] is True and after["templates"] == 1 and after["window"] is None, after
    assert not any("Night Shift migrated" in line for line in _scenario_lines(out, "update> ")), out


@pytest.mark.parametrize("candidate", ["0.9.12", "0.9.12-rc.1", "0.9.0-dev.84"])
def test_the_update_pair_starts_from_a_launcher_older_than_its_candidate(candidate):
    """A dry run's candidate is numbered below the previous release; the pair must still update."""
    from packaging.version import Version

    pair = runpy.run_path(str(Path(__file__).parents[1] / "scripts/ci/node_update_container.py"))
    assert Version(pair["prior_launcher_version"](candidate)) < Version(candidate)
    assert pair["prior_launcher_version"]("0.9.12") == pair["PREVIOUS_VERSION"]


def test_the_update_container_exception_covers_only_the_scenario_argv(monkeypatch, tmp_path):
    import types

    from tests.conftest import _throwaway_update_container as allowed

    monkeypatch.setenv("RAGON_E2E_UPDATE_BIN", "/b/ragon")
    monkeypatch.setenv("RAGON_E2E_UPDATE_BIN_NO_MIGRATION", "/b/ragon-nomig")
    monkeypatch.setenv("RAGON_E2E_NODE_IMAGE", "img:1")
    name = "test_ragon_update_on_a_node_installs_a_signed_candidate_and_runs_the_night_migration"

    def request(originalname=name, marked=True, scratch=tmp_path):
        node = types.SimpleNamespace(
            originalname=originalname,
            get_closest_marker=lambda _n: object() if marked else None,
            funcargs={"tmp_path": scratch},
        )
        return types.SimpleNamespace(node=node)

    good = ["docker", "run", "--rm", "--pull=never", "--network", "none", "--platform", "linux/amd64",
            "--add-host", "api.github.com:127.0.0.1", "-v", f"{tmp_path / 'fixture'}:/fixture:ro",
            "-v", "/b/ragon:/ragon-under-test:ro", "img:1", "sh", "/fixture/scenario.sh"]  # fmt: skip
    assert allowed(request(), good)
    control = [*good[:13], "/b/ragon-nomig:/ragon-under-test:ro", *good[14:]]
    control_name = "test_the_same_scenario_notices_a_build_that_skips_the_night_migration"
    assert allowed(request(control_name), control)
    assert not allowed(request(), control)
    assert not allowed(request(scratch=None), good)
    bad = [
        [*good[:2], "--privileged", *good[2:]],
        [*good[:5], "host", *good[6:]],
        [*good, "-v", "/:/host:ro"],
        [*good[:14], "img:2", *good[15:]],
        [*good[:13], "/other/ragon:/ragon-under-test:ro", *good[14:]],
        [*good[:11], "/other/fixture:/fixture:ro", *good[12:]],
        ["podman", *good[1:]],
    ]
    for argv in bad:
        assert not allowed(request(), argv), argv
    assert not allowed(request("test_other"), good)
    assert not allowed(request(marked=False), good)
    with monkeypatch.context() as options:
        options.setenv("RAGON_E2E_NODE_IMAGE", "--help")
        assert not allowed(request(), [*good[:14], "--help", *good[15:]])
    external = tmp_path / "external"
    external.mkdir()
    (tmp_path / "fixture").symlink_to(external, target_is_directory=True)
    assert not allowed(request(), good)


@pytest.mark.parametrize("indent", [2, None])
def test_anonymous_install_downloads_assets_from_browser_download_url_with_one_api_call(
    tmp_path, release_server, indent
):
    """Bug #2057: anonymous public installs take browser_download_url and use 1 API call."""
    downloads = release_server(binaries())
    api = release_server(binaries(), indent=indent)
    api.browser_base = downloads.url
    api.rate_limit_assets = True
    home = tmp_path / "anon"
    home.mkdir()
    result = run_install(
        home,
        api,
        "--role",
        "client",
        env_extra={"RAGON_RELEASE_REPO": "dreamference/ragon"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert [path for path, _ in api.requests] == ["/repos/dreamference/ragon/releases/latest"]
    assert "ragon-aarch64-unknown-linux-gnu.gz" in downloads.requested_assets()
    assert all(auth is None for _, auth in downloads.requests)

    # Authenticated / private-repo fetches keep api.github.com/releases/assets/<id>.
    auth_downloads = release_server(binaries())
    auth_api = release_server(binaries(), indent=indent, need_token="sekret")
    auth_api.browser_base = auth_downloads.url
    auth_home = tmp_path / "authed"
    auth_home.mkdir()
    authed = run_install(auth_home, auth_api, "--role", "client", token="sekret")
    assert authed.returncode == 0, authed.stdout + authed.stderr
    assert auth_downloads.requests == []
    assert "ragon-aarch64-unknown-linux-gnu.gz" in auth_api.requested_assets()
    assert all(auth == "Bearer sekret" for _, auth in auth_api.requests)


def _public_release(release_server, assets, fault):
    """Serve GitHub's website separately from a rate-limited API."""
    tag = "v9.9.8" if fault == "wrong-tag" else "v9.9.9"
    if fault == "bad-signature":
        assets["SHA256SUMS.sig"] = b"invalid signature"
    api = release_server({}, rate_limited=True)
    public = release_server(assets, tag=tag)
    public.public_location = f"{public.url}/dreamference/ragon/releases/tag/{tag}"
    if fault == "wrong-host":
        public.public_location = f"{api.url}/dreamference/ragon/releases/tag/{tag}"
    elif fault == "no-redirect":
        public.public_location = None
    return api, public


PUBLIC_REFUSALS = ["wrong-tag", "wrong-host", "no-redirect", "bad-signature"]


def _public_install_sh(home, api, public, *args):
    installer = home / "install.sh"
    installer.write_text(
        KEYS["installer"]
        .read_text(encoding="utf-8")
        .replace("https://api.github.com", api.url)
        .replace("https://github.com", public.url),
        encoding="utf-8",
    )
    return run_install(
        home,
        api,
        *args,
        installer=installer,
        env_extra={"RAGON_RELEASE_API": "", "RAGON_RELEASE_REPO": "dreamference/ragon"},
    )


def test_a_public_release_installs_while_the_api_answers_403(tmp_path, release_server):
    assets = sign(binaries() | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, None)
    result = _public_install_sh(tmp_path, api, public, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_file()
    assert api.requests == []
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


@pytest.mark.parametrize("fault", PUBLIC_REFUSALS)
def test_a_refused_public_release_changes_no_node_program(tmp_path, release_server, fault):
    assets = sign(binaries(node_fit=True) | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, fault)
    installed = tmp_path / "installed"
    installed.mkdir()
    program = installed / "ragon"
    program.write_bytes(b"old release")
    result = _public_install_sh(tmp_path, api, public, "--role", "node")
    assert result.returncode != 0
    assert program.read_bytes() == b"old release"
    assert not (tmp_path / ".local/bin/ragon").exists()
    assert "retry" in result.stderr.lower(), result.stdout + result.stderr
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


@pytest.mark.parametrize("fault", [None, *PUBLIC_REFUSALS])
def test_admin_names_only_a_verified_public_release(monkeypatch, tmp_path, release_server, fault):
    from dreamference.admin import update_power_actions as actions

    assets = sign({"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, fault)
    monkeypatch.setattr(actions, "GITHUB_RELEASES_API", api.url)
    monkeypatch.setattr(actions, "GITHUB_RELEASES_WEB", public.url, raising=False)
    monkeypatch.setattr(
        actions,
        "RELEASE_KEYS",
        (KEYS["release"].with_suffix(".pub").read_text(encoding="utf-8"),),
        raising=False,
    )
    for name in ("RAGON_RELEASE_API", "RAGON_RELEASE_REPO", "GH_TOKEN", "GITHUB_TOKEN"):
        monkeypatch.delenv(name, raising=False)
    updates = actions.AdminUpdatePowerActions
    monkeypatch.setattr(updates, "RELEASE_CHECK", None)
    monkeypatch.setattr(updates, "_installed_version", lambda: "9.9.8")
    before = sorted(tmp_path.rglob("*"))
    result = updates.update_check({})
    assert sorted(tmp_path.rglob("*")) == before
    if fault:
        assert not result["ok"] and "retry" in result["summary"].lower(), result
    else:
        assert result["ok"], result
        assert result["fields"]["latestVersion"] == "9.9.9"
        assert result["fields"]["signed"]
        assert api.requests == []
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


@pytest.mark.parametrize("fault", [None, *PUBLIC_REFUSALS])
def test_powershell_names_only_a_verified_public_release(tmp_path, release_server, fault):
    shell = shutil.which("pwsh") or shutil.which("powershell")
    if not shell:
        pytest.skip("PowerShell is required")
    target = "x86_64-pc-windows-msvc"
    assets = sign(binaries(target=target) | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, fault)
    installer = tmp_path / "install.ps1"
    text = INSTALL_SH.with_suffix(".ps1").read_text(encoding="utf-8-sig")
    public_key = KEYS["release"].with_suffix(".pub").read_text(encoding="utf-8").strip()
    text = re.sub(r"ssh-ed25519 [A-Za-z0-9+/=]+ ragon-release-[0-9-]+", public_key, text)
    text = text.replace("https://api.github.com", api.url).replace("https://github.com", public.url)
    # End at the release announcement, before the Windows registry or installation is touched.
    marker = '    Say "Installing Ragon $Tag for $Target (preview)"'
    assert marker in text
    installer.write_text(text.replace(marker, marker + "\n    return", 1), encoding="utf-8")
    tool_dir = tmp_path / "tools"
    tool_dir.mkdir()
    shutil.copyfile(shutil.which("ssh-keygen"), tool_dir / "ssh-keygen.exe")
    (tool_dir / "ssh-keygen.exe").chmod(0o755)
    install_dir = tmp_path / "bin"
    install_dir.mkdir()
    original = install_dir / "ragon.exe"
    original.write_bytes(b"old release")
    env = os.environ | {
        "RAGON_INSTALL_DIR": str(install_dir),
        "RAGON_RELEASE_REPO": "dreamference/ragon",
        "RAGON_RELEASE_API": "",
        "GH_TOKEN": "",
        "GITHUB_TOKEN": "",
        "PROCESSOR_ARCHITECTURE": "AMD64",
        "PROCESSOR_ARCHITEW6432": "",
        "PATH": f"{tool_dir}{os.pathsep}{os.environ['PATH']}",
    }
    result = subprocess.run(
        [shell, "-NoProfile", "-File", str(installer), "-NoApp"],
        env=env,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )
    assert original.read_bytes() == b"old release"
    assert list(install_dir.iterdir()) == [original]
    printed = result.stdout + result.stderr
    if fault:
        assert result.returncode != 0 and "retry" in printed.lower(), printed
    else:
        assert result.returncode == 0 and "Installing Ragon v9.9.9" in printed, printed
        assert api.requests == []
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


def test_spark_downloads_before_asking_for_a_model_server_stop(tmp_path, release_server):
    assets = {name: body for name, body in node_release().items() if not name.endswith(".whl")}
    assets = sign(assets | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, None)
    installer = tmp_path / "install.sh"
    installer.write_text(
        KEYS["installer"]
        .read_text(encoding="utf-8")
        .replace("https://api.github.com", api.url)
        .replace("https://github.com", public.url),
        encoding="utf-8",
    )
    old = tmp_path / ".local/share/dreamference/ragon/bin/ragon"
    old.parent.mkdir(parents=True)
    old.write_bytes(b"old release")
    (old.parent.parent / "VERSION").write_text("v9.9.8\n")
    tools = tmp_path / "fakebin"
    tools.mkdir()
    docker = tools / "docker"
    docker.write_text(
        '#!/bin/sh\n[ "$1" = ps ] || exit 99\n'
        '[ ! -f "$HOME/model-stopped" ] && echo dreamference-vllm-fixture\n'
    )
    docker.chmod(0o755)
    options = {
        "RAGON_RELEASE_API": "",
        "RAGON_RELEASE_REPO": "dreamference/ragon",
        "TMPDIR": str(tmp_path),
        "FAKE_GROUPS": "tester docker",
    }
    args = ("--role", "node", "--no-app", "--no-advertise")
    result = run_install(
        tmp_path, api, *args, gpu="NVIDIA GB10", env_extra=options, installer=installer
    )
    assert result.returncode != 0 and "ragon-admin server stop" in result.stdout, (
        result.stdout + result.stderr
    )
    assert old.read_bytes() == b"old release"
    assert public.requested_assets().index("dreamference-9.9.9-py3-none-any.whl") > (
        public.requested_assets().index("SHA256SUMS.sig")
    )
    assert "dreamference-9.9.9-py3-none-any.whl" in {
        item.name for item in tmp_path.glob("tmp.*/dreamference-*.whl")
    }
    assert api.requests == []
