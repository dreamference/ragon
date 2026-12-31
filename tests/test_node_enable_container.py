"""`ragon-admin node enable`, `status` and `disable` on a machine of their own (tracker #119).

The machine is a throwaway container with a real `systemd --user` manager, a real Avahi daemon, a
real sudo and the built `ragon` (`RAGON_BIN`). Its only network is a cable (a veth pair) to a second
network namespace, which stands for another computer: the web page is asked for from there, at the
address and port that Avahi resolves. Nothing of `ragon-admin` or of `ragon web` is replaced.

    RAGON_NIGHT_SYSTEMD_CONTAINER_TESTS=1 RAGON_BIN=<ragon> pytest tests/test_node_enable_container.py
"""

from __future__ import annotations

import os
import shutil
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

import pytest
from test_night_shift_timer import (
    ADMIN,
    CONTAINER_HOME,
    CONTAINER_USER,
    NightSystemdContainer,
    enforce_night_systemd_container_gate,
    start_night_systemd_container,
)

from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_service_file import NodeServiceFile

NODE_ADDRESS: Final[str] = "10.77.0.1"
SETTLE_S: Final[float] = 30.0
POLL_S: Final[float] = 0.5
COMMAND_TIMEOUT_S: Final[int] = 180
TOOLS: Final[tuple[str, ...]] = ("avahi-daemon", "avahi-browse", "sudo", "ip", "curl")
WEB_UNIT: Final[str] = "ragon-web.service"
CONNECTION_REFUSED: Final[int] = 7  # curl's exit code
AUTHORITY: Final[str] = f"{CONTAINER_HOME}/.local/share/dreamference/tls/ca.pem"

# What an Ubuntu node has and the bare container has not: the accounts and the settings of the
# system bus, Avahi and sudo, and a network. `lan0` is the node's end of the cable. Its name is not
# `veth…`, because `node status` leaves such interfaces out as Docker's own.
MACHINE: Final[str] = f"""set -e
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
echo 'messagebus:x:901:901::/nonexistent:/usr/sbin/nologin' >> /etc/passwd
echo 'avahi:x:902:902::/run/avahi-daemon:/usr/sbin/nologin' >> /etc/passwd
printf 'messagebus:x:901:\\navahi:x:902:\\nnetdev:x:903:\\n' >> /etc/group
printf 'passwd: files\\ngroup: files\\nhosts: files\\n' > /etc/nsswitch.conf
printf '127.0.0.1 localhost %s\\n' "$(hostname)" > /etc/hosts
mkdir -p /etc/pam.d /etc/avahi/services /run/dbus /run/netns /var/lib
printf 'root ALL=(ALL) ALL\\n{CONTAINER_USER} ALL=(ALL) NOPASSWD: ALL\\n' > /etc/sudoers
chmod 440 /etc/sudoers
for step in auth account session; do echo "$step sufficient pam_permit.so"; done > /etc/pam.d/sudo
printf '[server]\\nuse-ipv4=yes\\nuse-ipv6=no\\n[publish]\\npublish-workstation=no\\n' > /etc/avahi/avahi-daemon.conf
ip link set lo up
ip netns add other
ip link add lan0 type veth peer name lan1 netns other
ip address add {NODE_ADDRESS}/24 dev lan0
ip link set lan0 up
ip -n other address add 10.77.0.2/24 dev lan1
ip -n other link set lan1 up
dbus-daemon --system --fork
avahi-daemon --daemonize --no-chroot
"""


class NodeMachine:
    """The container, seen from its owner's shell and from another computer."""

    def __init__(self, container: NightSystemdContainer) -> None:
        self.container = container

    def root(self, *argv: str) -> subprocess.CompletedProcess[str]:
        """Runs one command as the container's root."""
        return subprocess.run(
            ["docker", "exec", self.container.lease.container, *argv],
            capture_output=True,
            text=True,
            timeout=COMMAND_TIMEOUT_S,
            check=False,
            env=self.container.docker_env,
        )

    def admin(self, *arguments: str) -> str:
        """Runs `ragon-admin` as the owner and returns what it said."""
        result = self.container.exec_user([ADMIN, *arguments], timeout=COMMAND_TIMEOUT_S)
        assert result.returncode == 0, result.stdout + result.stderr
        return result.stdout

    def advertised(self) -> list[dict[str, str]]:
        """What Avahi resolves for `_ragon-node._tcp`."""
        result = self.container.exec_user(["avahi-browse", "-rtp", "_ragon-node._tcp"])
        assert result.returncode == 0, result.stderr
        return NodeBrowser.parse(result.stdout)

    def page(self, address: str, port: str) -> str:
        """The web page's status line and body as the other computer gets them; empty when none.

        The network gets the page over HTTPS only, under the name that the node's certificate holds, so
        the other computer trusts this node's authority and asks for that name at `address`.
        """
        name = f"{self.root('hostname').stdout.strip()}.local"
        result = self.root(
            *("ip", "netns", "exec", "other"),
            *("curl", "-sSi", "--http1.1", "--cacert", AUTHORITY, "--max-time", "5"),
            *("--resolve", f"{name}:{port}:{address}", f"https://{name}:{port}/"),
        )
        return result.stdout

    def closed(self, address: str, port: str) -> bool:
        """Whether the other computer's connection is refused, which no certificate has a part in."""
        result = self.root(
            *("ip", "netns", "exec", "other"),
            *("curl", "-sS", "--max-time", "5", f"http://{address}:{port}/"),
        )
        return result.returncode == CONNECTION_REFUSED

    def web_log(self) -> str:
        """The web unit's state, for a failure's message."""
        return self.container.exec_user(
            ["systemctl", "--user", "status", "--no-pager", WEB_UNIT]
        ).stdout


def _wait_for(what: str, ready: Callable[[], bool], detail: Callable[[], str]) -> None:
    deadline = time.monotonic() + SETTLE_S
    while not ready():
        if time.monotonic() > deadline:
            pytest.fail(f"{what} within {SETTLE_S:.0f} s\n{detail()}")
        time.sleep(POLL_S)


def _built_ragon() -> Path:
    """The `ragon` under test; without one the test is skipped, in a release build it fails."""
    configured = os.environ.get("RAGON_BIN", "")
    missing = [tool for tool in TOOLS if shutil.which(tool) is None]
    reason = "set RAGON_BIN to a built ragon" if not configured else ""
    if missing:
        reason = f"not installed: {', '.join(missing)}"
    if reason and os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(reason)
    if reason:
        pytest.skip(reason)
    return Path(configured).resolve(strict=True)


@pytest.mark.night_systemd_container
def test_an_enabled_node_is_found_and_serves_its_web_page_until_it_is_disabled(request, tmp_path):
    enforce_night_systemd_container_gate()
    ragon = _built_ragon()
    work = tmp_path / "night-systemd-owned" / "work"
    work.mkdir(parents=True)
    shutil.copy2(ragon, work / "ragon")
    with start_night_systemd_container(
        request, tmp_path, extra_capabilities=("NET_ADMIN",)
    ) as container:
        node = NodeMachine(container)
        prepared = node.root("/bin/sh", "-c", MACHINE)
        assert prepared.returncode == 0, prepared.stdout + prepared.stderr
        installed = f"{CONTAINER_HOME}/.local/share/dreamference/ragon/bin"
        placed = container.exec_user(
            ["/bin/sh", "-c", f"mkdir -p {installed} && ln -s /work/ragon {installed}/ragon"]
        )
        assert placed.returncode == 0, placed.stderr

        assert node.advertised() == []
        assert node.closed(NODE_ADDRESS, "3100")
        assert "Advertised: no" in node.admin("node", "status")

        said = node.admin("node", "enable", "--yes")

        _wait_for("no node was found", lambda: bool(node.advertised()), lambda: said)
        [found] = node.advertised()
        assert found["node"] == node.admin("node", "id").strip()
        assert found["address"] == NODE_ADDRESS
        web_port = found["web"]
        _wait_for(
            "the web page did not answer",
            lambda: bool(node.page(found["address"], web_port)),
            lambda: said + node.web_log(),
        )
        # Nobody has signed in on the other computer: Ragon's page asks for it.
        page = node.page(found["address"], web_port)
        assert page.startswith("HTTP/1.1 401"), page[:400]
        assert "Sign in to Ragon</title>" in page, page[-2000:]
        status = node.admin("node", "status")
        assert "Advertised: yes" in status
        assert "(this node)" in status

        said = node.admin("node", "disable")

        _wait_for("the node was still found", lambda: node.advertised() == [], lambda: said)
        _wait_for(
            "the web page still answered the other computer",
            lambda: node.closed(NODE_ADDRESS, web_port),
            lambda: said + node.web_log(),
        )
        assert node.root("test", "-e", str(NodeServiceFile.service_path)).returncode == 1
        assert "Advertised: no" in node.admin("node", "status")
        # The owner's own browser keeps its page: only the network lost it.
        _wait_for(
            "the owner's web page did not come back",
            lambda: node.root("curl", "-sS", f"http://127.0.0.1:{web_port}/").returncode == 0,
            node.web_log,
        )
