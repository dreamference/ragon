"""Run the built primary watchdog against real services in throw-away computers of its own.

    scripts/ci/primary_watchdog_container.py <folder with the two built programs> [case ...]

Each case is a container without a network, with its own systemd, its own account and stand-ins for
Ragon's services under their real names. No service, file or port of this computer is touched. The
programs under test are `ragon-primary-watchdog` and the `ragon-node-monitor` that it asks. Needs
podman; a missing one is a failure, never a skip.
"""

import concurrent.futures
import json
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Final

import primary_watchdog_homeserver as homeserver

IMAGE: Final = "localhost/ragon-watchdog-fixture"
USER: Final = 1500
HOME: Final = "/home/user"
PROGRAMS: Final = f"{HOME}/.local/share/dreamference/ragon/bin"
UNITS: Final = f"{HOME}/.config/systemd/user"
CACHE: Final = f"{HOME}/.cache/dreamference/tmp"
STATE: Final = "/var/lib/ragon-primary-watchdog"
UNIT: Final = "ragon-primary-watchdog.service"
WATCHDOG: Final = "/usr/local/lib/ragon/ragon-primary-watchdog"
# As the release brings it.
BROUGHT: Final = f"{PROGRAMS}/ragon-primary-watchdog"
SIGNAL: Final = "/usr/local/lib/ragon/ragon-signal"
CONTAINERFILE: Final = f"""FROM docker.io/library/ubuntu:24.04
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -yq \\
    --no-install-recommends systemd systemd-sysv libpam-systemd dbus dbus-user-session \\
    python3-minimal && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u {USER} user && mkdir -p /var/lib/systemd/linger && touch /var/lib/systemd/linger/user
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
"""
# `ragon web serve` answers and notes each request; every other service only runs, or ends by itself with
# an error where a file `brief` is.
STAND_IN: Final = f"""#!/usr/bin/python3 -S
import os, socket, sys, time
if sys.argv[1] != "web" and os.path.exists("{HOME}/brief"):
    time.sleep(6)
    sys.exit(1)
if sys.argv[1] != "web":
    time.sleep(1e6)
server = socket.create_server(("127.0.0.1", 3100))
while True:
    client, _ = server.accept()
    line = client.recv(4096).split(b"\\r\\n")[0]
    with open("{HOME}/asked", "ab") as asked:
        asked.write(line + b"\\n")
    client.sendall(b"HTTP/1.1 200 OK\\r\\nContent-Length: 2\\r\\nConnection: close\\r\\n\\r\\nok")
    client.close()
"""
PAGE: Final = """import socket
s = socket.create_connection(("127.0.0.1", 3197), 5)
s.sendall(b"GET / HTTP/1.1\\r\\nHost: 127.0.0.1:3197\\r\\n\\r\\n")
text = b""
while part := s.recv(65536):
    text += part
print(text.decode())
"""


class Computer:
    """One container with systemd, removed at the end."""

    def __init__(self, programs: Path, *options: str) -> None:
        """Name the container and keep what it is started with."""
        self.name = f"ragon-watchdog-{uuid.uuid4().hex[:12]}"
        self.programs = programs
        self.options = options

    def __enter__(self) -> "Computer":
        """Start it, and put the programs and the stand-ins where Ragon has its own."""
        subprocess.run(
            [
                *("podman", "run", "-d", "--name", self.name, "--network=none", "--systemd=always"),
                *("-v", f"{self.programs}:/programs:ro", *self.options, IMAGE),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        self.wait("the account's service manager", 40, lambda: self.user("is-system-running") != "")
        # A home on a volume of its own starts as root's.
        self.run(["chown", f"{USER}:{USER}", HOME])
        for folder in (PROGRAMS, UNITS, f"{HOME}/.config/dreamference"):
            self.run(["setpriv", *self.rights(), "mkdir", "-p", folder])
        for name in ("ragon-node-monitor", "ragon-primary-watchdog"):
            self.run(["install", "-m755", f"/programs/{name}", PROGRAMS])
        self.write(f"{PROGRAMS}/ragon", STAND_IN, mode="755")
        self.write(SIGNAL, STAND_IN, mode="755")
        return self

    def __exit__(self, *_: object) -> None:
        """Remove this container and no other."""
        subprocess.run(
            ["podman", "rm", "-f", "-t", "1", self.name], check=False, stdout=subprocess.DEVNULL
        )

    @staticmethod
    def rights() -> list[str]:
        """Return `setpriv`'s options for the account."""
        return [f"--reuid={USER}", f"--regid={USER}", "--clear-groups"]

    def run(self, command: list[str], given: str = "", check: bool = True) -> str:
        """Run a command as the container's root and return its output."""
        done = subprocess.run(
            ["podman", "exec", "-i", self.name, *command],
            input=given,
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if check and done.returncode:
            raise AssertionError(f"{command}: {done.returncode}\n{done.stdout}{done.stderr}")
        return done.stdout.strip()

    def user(self, *arguments: str) -> str:
        """Run `systemctl --user` as the account; a refusal is an answer too."""
        environment = ["env", f"XDG_RUNTIME_DIR=/run/user/{USER}"]
        command = ["setpriv", *self.rights(), *environment, "systemctl", "--user", *arguments]
        return self.run(command, check=False)

    def write(self, path: str, text: str, mode: str = "644") -> None:
        """Write a file as root, readable by all, whole or not at all."""
        script = 'mkdir -p "$(dirname "$1")" && cat > "$1.new" && chmod "$2" "$1.new" && mv "$1.new" "$1"'
        self.run(["sh", "-c", script, "sh", path, mode], given=text)

    def unit(self, folder: str, name: str, command: str, target: str) -> None:
        """Write a unit as Ragon writes it, where the watchdog looks at it."""
        self.write(
            f"{folder}/{name}",
            f"[Unit]\nDescription=stand-in\n[Service]\nExecStart={command}\n"
            f"Restart=on-failure\nRestartSec=1\n[Install]\nWantedBy={target}\n",
        )

    def switch(self, on: bool, airgapped: str = "off") -> None:
        """Turn the watchdog's switch and the air-gap of this installation."""
        path = f"{HOME}/.config/dreamference/config.toml"
        text = (
            f'ragon_airgapped = "{airgapped}"\n[features]\nprimary_watchdog = {str(on).lower()}\n'
        )
        self.write(path, text)

    def kill(self, ask: Callable[..., str], unit: str) -> None:
        """Kill a service until its own manager gives up on it."""
        end = time.monotonic() + 40
        while ask("is-failed", unit) != "failed":
            assert time.monotonic() < end, f"{unit} does not stay dead"
            ask("kill", "-s", "KILL", unit)
            ask("start", unit)

    def system(self, *arguments: str) -> str:
        """Run `systemctl` on the system's manager."""
        return self.run(["systemctl", *arguments], check=False)

    def set_up(self) -> None:
        """Write the watchdog's key and recipients, as the owner does."""
        later = int(time.time()) + 7200
        sender = {"id": "one", "homeserver": "http://127.0.0.1:9", "access_token": "t"}
        people = {"issued_at": int(time.time()), "expires_at": later, "recipients": []}
        given = {"sender": {**sender, "expires_at": later}, "recipients": people}
        self.run([BROUGHT, "setup", "--home", HOME], given=json.dumps(given))

    def refuses(self, reason: str) -> None:
        """The install changes nothing and says why."""
        before = self.installed()
        said = self.run(["sh", "-c", f"{BROUGHT} install 2>&1; echo $?"])
        assert reason in said and said.endswith("\n1"), said
        assert self.installed() == before

    def installed(self) -> str:
        """All files where the watchdog and its service could be."""
        folders = ["/etc/systemd/system", "/usr/local/lib", STATE]
        return self.run(["find", *folders, "-printf", "%p %m %U %l\\n"], check=False)

    def wait(self, what: str, seconds: float, seen: Callable[[], bool]) -> None:
        """Wait for something that has to happen."""
        end = time.monotonic() + seconds
        while not seen():
            if time.monotonic() > end:
                log = self.run(["journalctl", "-u", UNIT, "--no-pager"], check=False)
                raise AssertionError(f"no {what} after {seconds} s\n{self.page()}\n{log}")
            time.sleep(1)

    def page(self) -> str:
        """Return the status page, or nothing while there is none."""
        return self.run(["python3", "-c", PAGE], check=False)

    def within_its_memory(self) -> None:
        """The program and what it starts share 16 MB, and none of them was killed for memory."""
        folder = "/sys/fs/cgroup" + self.system("show", "-P", "ControlGroup", UNIT)
        events = dict(
            line.split() for line in self.run(["cat", f"{folder}/memory.events"]).splitlines()
        )
        assert events["oom_kill"] == "0" and events["max"] == "0", events
        assert self.system("show", "-P", "NRestarts", UNIT) == "0"


def killed_and_hung(programs: Path) -> str:
    """One hangs, two are killed: they come back. One is off and one is not Ragon's: both stay."""
    with Computer(programs) as node:
        for name, command in (
            ("ragon-web", f"{PROGRAMS}/ragon web serve"),
            ("ragon-chat", f"{PROGRAMS}/ragon chat serve"),
            ("ragon-node-monitor", f"{PROGRAMS}/ragon-node-monitor run"),
            ("ragon-code-index", "/bin/false"),
        ):
            node.unit(UNITS, f"{name}.service", command, "default.target")
        signal = f"{SIGNAL} serve --state /var/lib/ragon-signal --runtime /run/ragon-signal"
        node.unit("/etc/systemd/system", "ragon-signal.service", signal, "multi-user.target")
        node.user("daemon-reload")
        node.user("enable", "--now", "ragon-web", "ragon-chat")
        node.user("enable", "ragon-code-index")
        node.system("daemon-reload")
        node.system("enable", "--now", "ragon-signal")
        node.wait("web server", 20, lambda: node.user("is-active", "ragon-web") == "active")
        node.kill(node.user, "ragon-chat")
        node.kill(node.user, "ragon-code-index")
        node.kill(node.system, "ragon-signal")
        before = node.user("show", "-P", "MainPID", "ragon-web")
        node.user("kill", "-s", "STOP", "ragon-web")
        left_alone = ("show", "-p", "ActiveState,InvocationID,NRestarts")
        still = [
            node.user(*left_alone, unit) for unit in ("ragon-node-monitor", "ragon-code-index")
        ]
        node.set_up()
        node.switch(True)
        node.run([BROUGHT, "install"])

        node.wait(
            "answer of the web server that hung",
            150,
            lambda: node.user("show", "-P", "MainPID", "ragon-web") not in {before, "0"},
        )
        node.wait("chat", 60, lambda: node.user("is-active", "ragon-chat") == "active")
        node.wait("Signal", 60, lambda: node.system("is-active", "ragon-signal") == "active")
        node.wait(
            "healthy web server", 20, lambda: "GET /healthz" in node.run(["cat", f"{HOME}/asked"])
        )
        now = [node.user(*left_alone, unit) for unit in ("ragon-node-monitor", "ragon-code-index")]
        assert now == still, f"{still} became {now}"
        page = node.page()
        assert "Services left alone" in page and "code index" in page, page
        assert "safety check of the model start" in page, page
        # The switch update_rollback is off, and all of this went without the rollback's program or record.
        rollback = (
            "ls -d /usr/local/lib/ragon-generations /var/lib/ragon-update 2>&1 | grep -v 'No such'"
        )
        assert not node.run(["sh", "-c", rollback], check=False), (
            "something of the rollback is there"
        )
        node.within_its_memory()
    return "killed and hung services came back; an off and a foreign one were left alone"


class Restarts:
    """When a service was restarted by somebody else than its own manager.

    systemd counts its own starts, and from zero again after one that was asked for.
    """

    def __init__(self, ask: Callable[..., str], unit: str) -> None:
        """Begin to count."""
        self.ask, self.unit = ask, unit
        self.begin = time.monotonic()
        self.own = 0
        self.at: list[int] = []

    def look(self) -> None:
        """Note a restart since the last look."""
        assert self.ask("is-failed", self.unit) != "failed", f"systemd gave up on {self.unit}"
        own = int(self.ask("show", "-P", "NRestarts", self.unit) or 0)
        if own < self.own:
            self.at.append(round(time.monotonic() - self.begin))
        self.own = own


def alerts_with_all_down(programs: Path) -> str:
    """No other service: the test alert arrives and the page loads; air-gap and revocation stop it."""
    with Computer(programs) as node:
        log = "/var/log/alerts-sent"
        stand_in = Path(homeserver.__file__).read_text(encoding="utf-8")
        node.write("/opt/homeserver.py", stand_in)
        node.run(["systemd-run", "--unit=homeserver", "python3", "-S", "/opt/homeserver.py", log])

        def sent() -> list[str]:
            text = node.run(["cat", log], check=False)
            return [line for line in text.splitlines() if line.startswith("PUT /_matrix/")]

        def page_says(words: str) -> None:
            node.wait(words, 90, lambda: words in node.page())

        def give(recipients: list[dict[str, str]], **more: object) -> None:
            later = int(time.time()) + 7200
            people = {"issued_at": int(time.time()), "expires_at": later, "recipients": recipients}
            home = [] if not more else ["--home", HOME]
            node.run([BROUGHT, "setup", *home], given=json.dumps({"recipients": people, **more}))

        ada = [{"account": homeserver.ACCOUNT, "room": homeserver.ROOM}]
        sender = {"id": "one", "homeserver": homeserver.ADDRESS, "access_token": "t"}
        node.switch(True)
        give(ada, sender={**sender, "expires_at": int(time.time()) + 7200})
        node.run([BROUGHT, "install"])
        node.run([WATCHDOG, "test-alert"])
        node.wait("test alert", 90, lambda: len(sent()) == 1)
        assert "this is a test alert" in node.run(["cat", log])
        page_says("administrators reached: 1")

        node.switch(True, airgapped="on")
        node.run([WATCHDOG, "test-alert"])
        page_says("Not sending: air-gap is on.")
        assert len(sent()) == 1, sent()
        give([])
        node.switch(True)
        page_says("Not sending: no administrator is authorized to receive alerts.")
        assert len(sent()) == 1, sent()
        # The same channel still works: what was held goes out once somebody may receive it.
        give(ada)
        node.wait("held alert", 90, lambda: len(sent()) == 2)
        node.run([WATCHDOG, "uninstall", "--purge"])
    return "one alert with nothing else running; air-gap and a revoked recipient held the next one"


def short_life(programs: Path, unit: str) -> str:
    """A service that systemd starts again and again, too slowly to give up, gets one restart."""
    with Computer(programs) as node:
        for name in ("web", "chat"):
            node.unit(
                UNITS, f"ragon-{name}.service", f"{PROGRAMS}/ragon {name} serve", "default.target"
            )
        signal = f"{SIGNAL} serve --state /var/lib/ragon-signal --runtime /run/ragon-signal"
        node.unit("/etc/systemd/system", "ragon-signal.service", signal, "multi-user.target")
        node.user("daemon-reload")
        node.system("daemon-reload")
        node.user("enable", "--now", "ragon-web")
        node.set_up()
        node.switch(True)
        node.run([BROUGHT, "install"])
        node.write(f"{HOME}/brief", "")
        ask = node.system if unit == "ragon-signal" else node.user
        ask("enable", "--now", unit)
        restarts = Restarts(ask, unit)
        # Long enough for it to count as dead again after the first one.
        while time.monotonic() < restarts.begin + 270:
            restarts.look()
            time.sleep(1)
        assert len(restarts.at) == 1, f"{unit}: {restarts.at}\n{node.page()}"
        node.within_its_memory()
    return f"one restart, after {restarts.at[0]} s"


def short_life_chat(programs: Path) -> str:
    """A service of the account."""
    return short_life(programs, "ragon-chat")


def short_life_signal(programs: Path) -> str:
    """The one service of the computer."""
    return short_life(programs, "ragon-signal")


def off_then_on(programs: Path) -> str:
    """Switch off: nothing is asked, started or deleted. On, in the same process: both repairs."""
    with Computer(programs, "--tmpfs", f"{HOME}:size=64m,mode=755") as node:
        node.set_up()
        node.switch(True)
        node.run([BROUGHT, "install"])
        node.wait("page", 20, lambda: node.page() != "")
        node.switch(False)
        node.wait("end of the page", 20, lambda: node.page() == "")
        node.unit(UNITS, "ragon-web.service", f"{PROGRAMS}/ragon web serve", "default.target")
        node.unit(UNITS, "ragon-chat.service", f"{PROGRAMS}/ragon chat serve", "default.target")
        node.user("daemon-reload")
        node.user("enable", "--now", "ragon-web", "ragon-chat")
        node.kill(node.user, "ragon-chat")
        kept = [f"{HOME}/.cache/dreamference/keep", f"{HOME}/.cache/other/tmp/keep", f"{HOME}/keep"]
        kept += [f"{HOME}/.local/share/dreamference/tmp/keep"]
        script = (
            f"mkdir -p {CACHE}/deep && ln -s {HOME}/keep {CACHE}/link && echo x > {CACHE}/deep/x"
        )
        node.run(["setpriv", *node.rights(), "sh", "-c", script])
        for path in kept:
            node.write(path, "mine")
        fill = f"dd if=/dev/zero of={CACHE}/deep/fill bs=64k 2>/dev/null; test -s {CACHE}/deep/fill"
        node.run(["setpriv", *node.rights(), "sh", "-c", fill])
        # Room for the small files of the repair itself, and still a full disk.
        node.run(["truncate", "-s", "-2M", f"{CACHE}/deep/fill"])

        def everything() -> str:
            """The files, the services and the watchdog's own folder."""
            files = node.run(["find", HOME, STATE, "-printf", "%p %s %T@ %i\\n"])
            shown = [
                node.user("show", "-p", "ActiveState,InvocationID,NRestarts", unit)
                for unit in ("ragon-web", "ragon-chat")
            ]
            return "\n".join([files, *shown])

        still = everything()
        # The repair below is done within this time.
        time.sleep(40)
        assert everything() == still, "something changed while the switch is off"
        assert node.page() == ""
        assert "asked" not in still, "the web server was asked while the switch is off"

        node.switch(True)
        node.wait("chat", 40, lambda: node.user("is-active", "ragon-chat") == "active")
        node.wait("room", 40, lambda: node.run(["find", CACHE, "-type", "f"]) == "")
        for path in kept:
            assert node.run(["cat", path]) == "mine", path
        assert node.run(["readlink", f"{CACHE}/link"]) == f"{HOME}/keep"
        node.within_its_memory()
    return "switch off: nothing touched; on: chat came back and only the listed cache was emptied"


def installed_and_removed(programs: Path) -> str:
    """Only the primary with the switch on gets the service, and the removal leaves nothing."""
    with Computer(programs) as node:
        before = node.installed()
        node.set_up()
        node.switch(False)
        node.refuses("the switch primary_watchdog is off")
        node.switch(True)
        advertise = f"{HOME}/.config/dreamference/node-advertise.json"
        node.write(advertise, '{"primary": "another"}')
        node.refuses("this node is not the primary")
        node.run(["rm", advertise])
        node.run(["chmod", "o+w", "/usr/local/lib"])
        node.refuses("another account can change /usr/local/lib")
        node.run(["chmod", "o-w", "/usr/local/lib"])

        # What an install that was cut off can leave.
        node.write("/etc/systemd/system/ragonwatchdog.slice", "[Slice]\n")
        node.run([BROUGHT, "install"])
        first = node.system("show", "-P", "MainPID", UNIT)
        assert node.system("is-enabled", UNIT) == "enabled"
        assert node.run(["readlink", f"/proc/{first}/exe"]) == WATCHDOG
        assert node.run(["stat", "-c", "%U %a", WATCHDOG]) == "root 755"
        node.wait("page", 20, lambda: node.page() != "")
        # After an update of Ragon: the new program runs.
        node.run(["sh", "-c", f"echo >> {BROUGHT}"])
        node.run([BROUGHT, "install"])
        node.run(["cmp", BROUGHT, WATCHDOG])
        assert node.system("show", "-P", "MainPID", UNIT) not in {first, "0"}

        said = node.run([WATCHDOG, "uninstall"])
        assert STATE in said, said
        assert node.system("is-active", UNIT) == "inactive"
        left = node.run(["find", STATE, "-type", "f", "-printf", "%f\\n"]).split()
        assert {"sender.json", "recipients.json", "ledger", "install.json"} <= set(left), left
        node.run([BROUGHT, "install"])
        node.run([WATCHDOG, "uninstall", "--purge"])
        assert node.installed() == before
        node.run([BROUGHT, "uninstall", "--purge"])
    return "refused while off and on a secondary; installed, renewed, and removed without a trace"


CASES: Final = (
    alerts_with_all_down,
    killed_and_hung,
    short_life_chat,
    short_life_signal,
    off_then_on,
    installed_and_removed,
)


def main() -> int:
    """Build the image once and run every case, or the named ones, at the same time."""
    folder = Path(sys.argv[1]).resolve(strict=True)
    if not shutil.which("podman"):
        print("podman is needed and is not installed", file=sys.stderr)
        return 1
    chosen = [case for case in CASES if not sys.argv[2:] or case.__name__ in sys.argv[2:]]
    failed = 0 if chosen else 1
    with tempfile.TemporaryDirectory(prefix="ragon-watchdog-") as scratch:
        programs = Path(scratch) / "programs"
        programs.mkdir()
        for name in ("ragon-primary-watchdog", "ragon-node-monitor"):
            shutil.copy2(folder / name, programs / name)
        subprocess.run(
            ["podman", "build", "-q", "-t", IMAGE, "-"], input=CONTAINERFILE, text=True, check=True
        )
        with concurrent.futures.ThreadPoolExecutor() as pool:
            runs = {case.__name__: pool.submit(case, programs) for case in chosen}
            for name, run in runs.items():
                try:
                    print(f"ok {name}: {run.result()}")
                except (AssertionError, subprocess.SubprocessError) as error:
                    failed += 1
                    print(f"FAILED {name}: {error}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
