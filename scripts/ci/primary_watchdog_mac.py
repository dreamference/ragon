"""Run the built primary watchdog against real launchd services of a Mac that holds nothing of Ragon's.

    sudo python3 scripts/ci/primary_watchdog_mac.py <folder with ragon-primary-watchdog> [alerts]

A Mac has no containers with a launchd of their own, so this Mac itself gets stand-ins for Ragon's
services under their real names, and an installation's home on a small disk image. It refuses to start
where a service, a folder or a port of Ragon's is there already, and it removes all that it made.
It takes about seven minutes: a web server is hung only after a minute of silence, and a service that
launchd starts again and again is dead only after a minute too.
"""

from __future__ import annotations

import itertools
import json
import os
import plistlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

import primary_watchdog_homeserver as homeserver

DAEMONS: Final = Path("/Library/LaunchDaemons")
RAGON: Final = Path("/usr/local/lib/ragon")
STATE: Final = Path("/Library/Application Support/ragon-primary-watchdog")
SERVICES: Final = ("web", "chat", "signal", "node-monitor", "code-index")
WATCHDOG: Final = "primary-watchdog"
WEB_PORT: Final = 3100
PAGE_PORT: Final = 3197
# `ragon web serve` answers each request; every other service only runs. With a file `brief` beside it the
# node monitor ends by itself with an error, late enough for launchd to start it again at once.
STAND_IN: Final = """#!/usr/bin/python3 -S
import os, socket, sys, time
def note(word):
    with open("/usr/local/lib/ragon/lives", "a") as lives:
        lives.write(word + "\\n")
if sys.argv[1] == "run" and os.path.exists("/usr/local/lib/ragon/brief"):
    note("start")
    time.sleep(11)
    note("end")
    sys.exit(1)
if sys.argv[1] != "web":
    time.sleep(1e6)
server = socket.create_server(("127.0.0.1", 3100))
while True:
    client, _ = server.accept()
    client.recv(4096)
    client.sendall(b"HTTP/1.1 200 OK\\r\\nContent-Length: 2\\r\\nConnection: close\\r\\n\\r\\nok")
    client.close()
"""


def label(service: str) -> str:
    """Return the service's name in launchd."""
    return f"ai.dreamference.ragon-{service}"


def plist(service: str) -> Path:
    """Return where the service is defined."""
    return DAEMONS / f"{label(service)}.plist"


def launchctl(*arguments: str) -> subprocess.CompletedProcess[str]:
    """Ask launchd; a refusal is an answer too."""
    command = ["/bin/launchctl", *arguments]
    return subprocess.run(command, capture_output=True, text=True, timeout=60, check=False)


def shown(service: str) -> dict[str, str]:
    """Return the first level of what launchd says about the service, or nothing if it has none."""
    said = launchctl("print", f"system/{label(service)}")
    lines = said.stdout.splitlines() if said.returncode == 0 else []
    first = (line[1:] for line in lines if line.startswith("\t") and line[1:2] != "\t")
    return {key: value for key, _, value in (line.partition(" = ") for line in first) if value}


def is_open(port: int) -> bool:
    """Whether something listens on this port."""
    with socket.socket() as probe:
        probe.settimeout(2)
        return probe.connect_ex(("127.0.0.1", port)) == 0


def page() -> str:
    """Return the status page, or nothing while there is none."""
    try:
        with socket.create_connection(("127.0.0.1", PAGE_PORT), 5) as client:
            client.sendall(b"GET / HTTP/1.1\r\nHost: 127.0.0.1:3197\r\n\r\n")
            text = b""
            while part := client.recv(65536):
                text += part
    except OSError:
        return ""
    return text.decode()


def wait(what: str, seconds: float, seen: Callable[[], bool]) -> None:
    """Wait for something that has to happen."""
    start = time.monotonic()
    while not seen():
        if time.monotonic() > start + seconds:
            found = {service: shown(service) for service in (*SERVICES, WATCHDOG)}
            raise AssertionError(f"no {what} after {seconds} s\n{found}\n{page()}")
        time.sleep(1)
    print(f"  {what}: {time.monotonic() - start:.0f} s", flush=True)


class Fixture:
    """The stand-ins, the installation's home on its own volume, and their removal."""

    def __init__(self, programs: Path) -> None:
        """Refuse a Mac that has something of Ragon's."""
        self.brought = programs.resolve() / "ragon-primary-watchdog"
        assert self.brought.is_file(), f"{self.brought} is missing"
        assert os.geteuid() == 0, "run it with sudo"
        self.user = int(os.environ["SUDO_UID"])
        assert self.user, "run it with sudo from an ordinary account"
        there = [str(path) for path in (RAGON, STATE) if path.exists()]
        there += [str(plist(name)) for name in (*SERVICES, WATCHDOG) if plist(name).exists()]
        there += [label(name) for name in (*SERVICES, WATCHDOG) if shown(name)]
        there += [f"port {port}" for port in (WEB_PORT, PAGE_PORT) if is_open(port)]
        assert not there, f"this Mac is in use, nothing was done: {there}"
        self.above = [path for path in (RAGON.parent.parent, RAGON.parent) if not path.exists()]
        self.folder = Path(tempfile.mkdtemp(prefix="ragon-watchdog-"))
        self.home = self.folder / "home"
        self.cache = self.home / ".cache/dreamference/tmp"

    def __enter__(self) -> Fixture:
        """Make the home, the programs and nothing else."""
        self.folder.chmod(0o755)
        image = self.folder / "home.dmg"
        self.home.mkdir()
        size = ("-size", "64m", "-fs", "HFS+", "-volname", "ragon-watchdog")
        subprocess.run(["hdiutil", "create", "-quiet", *size, image], check=True)
        place = ("-nobrowse", "-owners", "on", "-mountpoint", self.home)
        subprocess.run(["hdiutil", "attach", "-quiet", *place, image], check=True)
        os.chown(self.home, self.user, -1)
        RAGON.mkdir(parents=True)
        for name in ("ragon", "ragon-signal", "ragon-node-monitor"):
            (RAGON / name).write_text(STAND_IN, encoding="utf-8")
            (RAGON / name).chmod(0o755)
        for file in (self.cache / "deep/x", self.cache.parent / "keep", self.home / "keep"):
            self.write(file, "mine")
        return self

    def __exit__(self, *_: object) -> None:
        """Remove what was made here, and what the watchdog's own removal left if it failed."""
        for name in (WATCHDOG, *SERVICES):
            launchctl("bootout", f"system/{label(name)}")
            plist(name).unlink(missing_ok=True)
        # launchd keeps a note that it is on, which is how a service without a note is, too.
        launchctl("enable", f"system/{label('node-monitor')}")
        for folder in (RAGON, STATE):
            shutil.rmtree(folder, ignore_errors=True)
        for folder in reversed(self.above):
            if folder.exists() and not any(folder.iterdir()):
                folder.rmdir()
        subprocess.run(["hdiutil", "detach", "-quiet", "-force", self.home], check=False)
        if not self.home.is_mount():
            shutil.rmtree(self.folder)

    def write(self, path: Path, text: str) -> None:
        """Write a file of the installation's account."""
        for folder in reversed(path.parents):
            if self.home in folder.parents and not folder.exists():
                folder.mkdir()
                os.chown(folder, self.user, -1)
        path.write_text(text, encoding="utf-8")
        os.chown(path, self.user, -1)

    def switch(self, on: bool, airgapped: str = "off") -> None:
        """Turn the watchdog's switch and the air-gap of this installation."""
        text = (
            f'ragon_airgapped = "{airgapped}"\n[features]\nprimary_watchdog = {str(on).lower()}\n'
        )
        self.write(self.home / ".config/dreamference/config.toml", text)

    def start(self, service: str, words: list[str], **more: object) -> None:
        """Define and start a stand-in."""
        definition = {
            "Label": label(service),
            "ProgramArguments": words,
            "RunAtLoad": True,
            **more,
        }
        plist(service).write_bytes(plistlib.dumps(definition))
        plist(service).chmod(0o644)
        done = launchctl("bootstrap", "system", str(plist(service)))
        assert done.returncode == 0, done.stderr

    def call(self, *arguments: str, given: str = "") -> subprocess.CompletedProcess[str]:
        """Run the program that the release brings."""
        command = [self.brought, *arguments]
        return subprocess.run(
            command, input=given, capture_output=True, text=True, timeout=180, check=False
        )

    def set_up(self) -> None:
        """Write the watchdog's key and recipients, as the owner does."""
        later = int(time.time()) + 7200
        sender = {"id": "one", "homeserver": "http://127.0.0.1:9", "access_token": "t"}
        people = {"issued_at": int(time.time()), "expires_at": later, "recipients": []}
        given = {"sender": {**sender, "expires_at": later}, "recipients": people}
        done = self.call("setup", "--home", str(self.home), given=json.dumps(given))
        assert done.returncode == 0, done.stderr

    def install(self) -> str:
        """Install the watchdog, and return its process."""
        done = self.call("install")
        assert done.returncode == 0, done.stderr
        wait("watchdog", 30, lambda: "pid" in shown(WATCHDOG))
        return shown(WATCHDOG)["pid"]

    def refuses(self, reason: str) -> None:
        """The install changes nothing and says why."""
        done = self.call("install")
        assert done.returncode == 1 and reason in done.stderr, done
        assert not shown(WATCHDOG) and not plist(WATCHDOG).exists()
        assert not (RAGON / "ragon-primary-watchdog").exists()


def access(path: Path, entry: str = "") -> None:
    """Give the file or folder this one entry in its access list, or none."""
    subprocess.run(["/bin/chmod", "-N", path], check=True)
    if entry:
        mode = path.stat().st_mode
        subprocess.run(["/bin/chmod", "+a", entry, path], check=True)
        assert path.stat().st_mode == mode, "the mode shows it"


def alerts(mac: Fixture) -> None:
    """No other service: the test alert arrives and the page loads; air-gap and revocation stop it."""
    log = mac.folder / "alerts-sent"
    log.touch()
    server = socket.create_server(("127.0.0.1", homeserver.PORT))
    threading.Thread(target=homeserver.serve, args=(server, log), daemon=True).start()

    def sent() -> int:
        return log.read_bytes().count(b"PUT /_matrix/")

    def page_says(words: str) -> None:
        wait(words, 90, lambda: words in page())

    def give(recipients: list[dict[str, str]], home: bool = False, **more: object) -> None:
        later = int(time.time()) + 7200
        people = {"issued_at": int(time.time()), "expires_at": later, "recipients": recipients}
        words = ["setup", "--home", str(mac.home)] if home else ["setup"]
        done = mac.call(*words, given=json.dumps({"recipients": people, **more}))
        assert done.returncode == 0, done.stderr

    def test_alert() -> None:
        done = mac.call("test-alert")
        assert done.returncode == 0, done.stderr

    ada = [{"account": homeserver.ACCOUNT, "room": homeserver.ROOM}]
    sender = {"id": "one", "homeserver": homeserver.ADDRESS, "access_token": "t"}
    mac.switch(True)
    give(ada, home=True, sender={**sender, "expires_at": int(time.time()) + 7200})
    mac.install()
    test_alert()
    wait("test alert", 90, lambda: sent() == 1)
    assert b"this is a test alert" in log.read_bytes()
    page_says("administrators reached: 1")

    mac.switch(True, airgapped="on")
    test_alert()
    page_says("Not sending: air-gap is on.")
    assert sent() == 1, sent()
    give([])
    mac.switch(True)
    page_says("Not sending: no administrator is authorized to receive alerts.")
    assert sent() == 1, sent()
    # The same channel still works: what was held goes out once somebody may receive it.
    give(ada)
    wait("held alert", 90, lambda: sent() == 2)
    done = mac.call("uninstall", "--purge")
    assert done.returncode == 0 and not STATE.exists(), done
    server.close()
    wait("end of the page", 30, lambda: page() == "")
    print("  alerts: sent with nothing else running, held by air-gap and revocation", flush=True)


def installed(mac: Fixture) -> None:
    """Only the primary with the switch on gets the service; a second install takes its place."""
    mac.set_up()
    mac.switch(False)
    mac.refuses("the switch primary_watchdog is off")
    mac.switch(True)
    advertise = mac.home / ".config/dreamference/node-advertise.json"
    mac.write(advertise, '{"primary": "another"}')
    mac.refuses("this node is not the primary")
    advertise.unlink()
    RAGON.parent.chmod(0o777)
    mac.refuses("another account can change /usr/local/lib")
    RAGON.parent.chmod(0o755)
    # An access list opens a folder while its mode stays as it was. One that takes rights away does not.
    for folder, right, reason in (
        (RAGON.parent, "add_file", "another account can change /usr/local/lib"),
        (DAEMONS, "delete_child", f"another account can change {DAEMONS}"),
        (STATE, "list", "another account can open the watchdog's folder"),
        (STATE.parent, "add_subdirectory", "what leads to the watchdog's folder"),
    ):
        access(folder, f"everyone allow {right}")
        try:
            mac.refuses(reason)
        finally:
            access(folder)
    access(RAGON.parent, "everyone deny delete")
    # What an install that was cut off can leave.
    plist(WATCHDOG).write_text("<plist/>", encoding="utf-8")
    first = mac.install()
    assert mac.install() != first
    access(RAGON.parent)
    program = RAGON / "ragon-primary-watchdog"
    assert (program.stat().st_uid, program.stat().st_mode & 0o777) == (0, 0o755)
    wait("status page", 30, lambda: page() != "")
    # launchd brings the watchdog itself back.
    before = shown(WATCHDOG)["pid"]
    os.kill(int(before), signal.SIGKILL)
    wait("watchdog that was killed", 30, lambda: shown(WATCHDOG).get("pid", before) != before)


def break_all(mac: Fixture) -> dict[str, str]:
    """Kill, hang and fill, and return the processes before."""
    ragon = str(RAGON / "ragon")
    mac.start("web", [ragon, "web", "serve"], KeepAlive={"SuccessfulExit": False})
    # Nothing but the watchdog starts these two again within the time of this test.
    mac.start("chat", [ragon, "chat", "serve"])
    signal_words = [str(RAGON / "ragon-signal"), "serve"]
    mac.start("signal", signal_words)
    mac.start("node-monitor", [str(RAGON / "ragon-node-monitor"), "run"])
    mac.start("code-index", ["/bin/sleep", "1000000"])
    wait("stand-ins", 20, lambda: is_open(WEB_PORT) and all("pid" in shown(s) for s in SERVICES))
    before = {service: shown(service)["pid"] for service in SERVICES}
    for service in ("chat", "signal", "node-monitor", "code-index"):
        os.kill(int(before[service]), signal.SIGKILL)
    launchctl("disable", f"system/{label('node-monitor')}")
    os.kill(int(before["web"]), signal.SIGSTOP)
    with (mac.cache / "deep/fill").open("wb") as fill:
        os.fchown(fill.fileno(), mac.user, -1)
        free = shutil.disk_usage(mac.home).free
        fill.write(bytes(free - 2 * 1024 * 1024))
    return before


def looked(mac: Fixture) -> list[object]:
    """What a repair would change."""
    files = [(str(path), path.stat().st_size) for path in sorted(mac.cache.rglob("*"))]
    services = [(s, shown(s).get("pid"), shown(s).get("runs")) for s in SERVICES]
    return [files, services]


def opened(mac: Fixture) -> None:
    """A service whose program another account can change is left alone for as long as it can."""
    program = RAGON / "ragon-signal"

    def is_left_alone() -> bool:
        section = page().partition("Services left alone")[2].partition("</ul>")[0]
        return "signal" in section

    assert not is_left_alone(), page()
    access(program, "everyone allow write")
    wait("Signal left alone", 40, is_left_alone)
    access(program)
    wait("Signal watched again", 40, lambda: page() != "" and not is_left_alone())


def restarts() -> int:
    """How often the node monitor was started before it had ended by itself."""
    noted = RAGON / "lives"
    lives = noted.read_text(encoding="utf-8").split() if noted.exists() else []
    return sum(pair == ("start", "start") for pair in itertools.pairwise(lives))


def short_lives(mac: Fixture) -> None:
    """A service that runs at every look, each time as another process, gets its one restart."""
    # The repairs of the first part are spent, and only a new watchdog has new ones.
    mac.set_up()
    mac.install()
    launchctl("bootout", f"system/{label('node-monitor')}")
    launchctl("enable", f"system/{label('node-monitor')}")
    wait("end of the old node monitor", 20, lambda: not shown("node-monitor"))
    (RAGON / "brief").touch()
    words = [str(RAGON / "ragon-node-monitor"), "run"]
    mac.start("node-monitor", words, KeepAlive={"SuccessfulExit": False})
    wait("restart of a service with short lives", 150, lambda: restarts() > 0)
    # Long enough for it to count as dead again.
    time.sleep(100)
    assert restarts() == 1, (RAGON / "lives").read_text(encoding="utf-8")


def main() -> None:
    """Install, switch off with everything broken, switch on, remove."""
    with Fixture(Path(sys.argv[1])) as mac:
        alerts(mac)
        if sys.argv[2:] == ["alerts"]:
            return
        installed(mac)
        mac.switch(False)
        wait("end of the page", 30, lambda: page() == "")
        before = break_all(mac)
        still = looked(mac)
        # Six steps of the watchdog.
        time.sleep(30)
        assert looked(mac) == still, f"switched off, and something changed: {still}, {looked(mac)}"
        print("  switched off: nothing was touched", flush=True)

        mac.switch(True)
        wait(
            "web server that hung",
            150,
            lambda: shown("web").get("pid") not in {before["web"], None},
        )
        # These wait for the web server that they need.
        wait("chat that was killed", 90, lambda: "pid" in shown("chat"))
        wait("Signal that was killed", 90, lambda: "pid" in shown("signal"))
        wait("room on the full disk", 120, lambda: not any(mac.cache.rglob("fill")))
        assert (mac.home / "keep").read_text(encoding="utf-8") == "mine"
        assert (mac.cache.parent / "keep").read_text(encoding="utf-8") == "mine"
        for service in ("node-monitor", "code-index"):
            now = shown(service)
            assert "pid" not in now and now["runs"] == "1", f"{service} was touched: {now}"
        text = page()
        for said in (
            "Services left alone",
            "code index",
            "locked memory for the watchdog",
            "protection of the watchdog when memory runs out",
            "safety check of the model start",
        ):
            assert said in text, f"{said}\n{text}"
        assert "memory pressure reading" not in text, text
        # The switch update_rollback is off, and all of this went without the rollback's program or record.
        for path in (RAGON.with_name("ragon-generations"), STATE.with_name("Ragon Update")):
            assert not path.exists(), f"{path} is there"
        opened(mac)
        assert shown(WATCHDOG)["runs"] == "2", f"the watchdog fell: {shown(WATCHDOG)}"

        done = mac.call("uninstall")
        assert done.returncode == 0 and STATE.exists(), done
        assert not shown(WATCHDOG) and not plist(WATCHDOG).exists()
        assert not (RAGON / "ragon-primary-watchdog").exists() and RAGON.exists()
        done = mac.call("uninstall", "--purge")
        assert done.returncode == 0 and not STATE.exists(), done
        short_lives(mac)
        done = mac.call("uninstall", "--purge")
        assert done.returncode == 0 and not STATE.exists(), done
    print(
        "pass: killed and hung services came back, a full disk has room; an off and a foreign one did not"
    )


if __name__ == "__main__":
    main()
