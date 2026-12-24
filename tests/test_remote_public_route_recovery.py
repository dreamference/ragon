"""A public route whose first set-up fails, on a bare relay box and on one with haproxy (#565).

The generated scripts run against a private folder with stand-ins that keep state: haproxy exists
once its package is installed, the tunnel account once it is made, a firewall rule once added.
"""

import os
import shlex
import subprocess
from pathlib import Path

import pytest

from dreamference.remote import RemoteBox, RemotePublicRoute
from dreamference.remote.remote_box import NO_IPV6_MARK
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_public_route import PUBLIC_READY_MARK, PUBLIC_REMOVED_MARK
from tests.test_remote_public_route import linux_box_userland

HAPROXY = """case "$1" in
-v) echo "HAProxy version 2.8.0";;
*) test "$(cat "$BOX/fault")" != config;;
esac"""
COMMANDS = {
    "apt-get": """case "$*" in
install*) test "$(cat "$BOX/fault")" != package || exit 100
    cp "$BOX/haproxy" "$BIN/haproxy"; mkdir -p "$BOX/etc/haproxy"
    echo packaged > "$BOX/etc/haproxy/haproxy.cfg"; touch "$BOX/active" "$BOX/enabled";;
purge*) rm -r "$BIN/haproxy" "$BOX/etc/haproxy"; rm -f "$BOX/active" "$BOX/enabled";;
esac""",
    "systemctl": """case "$1" in
is-active) test -f "$BOX/active";;
is-enabled) test -f "$BOX/enabled";;
enable) touch "$BOX/enabled";;
disable) rm "$BOX/enabled";;
stop) rm -f "$BOX/active";;
restart) if [ "$(cat "$BOX/fault")" = restart ] && grep -q route "$BOX/etc/haproxy/haproxy.cfg"
    then rm -f "$BOX/active"; exit 1; fi; touch "$BOX/active";;
esac""",
    "id": 'test -d "$BOX/var/lib/ragon-tunnel"',
    "useradd": 'mkdir "$BOX/var/lib/ragon-tunnel"',
    "userdel": 'rm -r "$BOX/var/lib/ragon-tunnel"',
    "sshd": 'test "$1" != -t || test "$(cat "$BOX/fault")" != sshd',
    "ufw": r"""case "$1" in
status) echo "Status: active";;
show) sed 's/^/ufw allow /' "$BOX/rules";;
allow) echo "$2" >> "$BOX/rules";;
delete) sed -i "\|^$3$|d" "$BOX/rules";;
esac""",
}
FAULTS = ["package", "config", "restart", "sshd"]


class Box:
    """A relay box in a folder; `bare` is one with neither haproxy nor the tunnel account."""

    def __init__(self, tmp_path: Path, bare: bool) -> None:
        self.root, self.bin, self.upload = (tmp_path / name for name in ("box", "bin", "upload"))
        for folder in (
            "opt",
            "etc/ssh/sshd_config.d",
            "etc/systemd/system",
            "var/lib",
            "var/log",
        ):
            (self.root / folder).mkdir(parents=True)
        self.bin.mkdir()
        self.upload.mkdir()
        for name, script in COMMANDS.items():
            self._command(self.bin / name, script)
        self._command(self.root / "haproxy", HAPROXY)
        (self.root / "rules").write_text("" if bare else "443/tcp\n", encoding="utf-8")
        if not bare:
            self._command(self.bin / "haproxy", HAPROXY)
            for path, text in {
                "etc/haproxy/haproxy.cfg": "their own",
                "etc/ssh/sshd_config.d/ragon-tunnel.conf": "their drop-in",
                "var/lib/ragon-tunnel/.profile": "their account",
                "opt/ragon-relay/MANIFEST": "haproxy=present\n",
                "etc/systemd/system/haproxy.service.d/ragon-ipv6.conf": self._here(
                    RemoteBox.start_drop_in()
                ),
            }.items():
                (self.root / path).parent.mkdir(parents=True, exist_ok=True)
                (self.root / path).write_text(text, encoding="utf-8")
            for name in ("active", "enabled"):
                (self.root / name).touch()

    @staticmethod
    def _command(path: Path, script: str) -> None:
        path.write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
        path.chmod(0o700)

    def state(self) -> dict[str, str | None]:
        """Every file and folder of the box, and whether haproxy is installed."""
        found = {
            str(path.relative_to(self.root)): path.read_text(encoding="utf-8")
            if path.is_file()
            else None
            for path in self.root.rglob("*")
            if path.name != "fault"
        }
        return found | {"installed": str((self.bin / "haproxy").exists())}

    def _here(self, text: str) -> str:
        """A script or a file of the box with this folder's paths in place of the machine's."""
        for path in ("/opt", "/etc", "/var/lib", "/var/log"):
            here = f"{self.root}{path}"
            text = text.replace(f"{path}/", f"{here}/").replace(f"9<{path}\n", f"9<{here}\n")
        return text

    def _run(self, script: str, fault: str = "none") -> subprocess.CompletedProcess[str]:
        (self.root / "fault").write_text(fault, encoding="utf-8")
        script = self._here(script)
        # Not the machine's own PATH: a haproxy installed here must not stand in for the box's.
        env = {
            **os.environ,
            "BOX": str(self.root),
            "BIN": str(self.bin),
            "PATH": f"{self.bin}:/usr/bin:/bin",
        }
        return subprocess.run(
            ["bash"], input=script, env=env, text=True, capture_output=True, check=False
        )

    def setup(self, fault: str = "none") -> subprocess.CompletedProcess[str]:
        self.upload.mkdir(exist_ok=True)
        files = {
            "haproxy.cfg": b"# ragon-public-route",
            "sshd-tunnel.conf": b"Match User ragon-tunnel\n",
            "authorized_keys": b"key",
        }
        (self.upload / "stage.tgz").write_bytes(RemoteBox.stage(files))
        return self._run(RemotePublicRoute.setup_script(str(self.upload)), fault)

    def remove(self) -> None:
        done = self._run(RemotePublicRoute.remove_script())
        assert done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout, done.stderr


@pytest.fixture(params=[True, False], ids=["bare", "with-haproxy"])
def box(request: pytest.FixtureRequest, tmp_path: Path) -> Box:
    if not linux_box_userland():
        pytest.skip("the relay box scripts need util-linux flock and GNU mv -T: Linux only")
    return Box(tmp_path, request.param)


def _fail(box: Box, fault: str) -> None:
    if fault == "package" and (box.bin / "haproxy").exists():
        pytest.skip("a box that has haproxy installs no package")
    done = box.setup(fault)
    assert done.returncode != 0 and PUBLIC_READY_MARK not in done.stdout


@pytest.mark.parametrize("fault", FAULTS)
def test_the_retry_after_a_failure_sets_the_route_up_whole(box: Box, fault: str) -> None:
    before = box.state()
    _fail(box, fault)
    done = box.setup()
    assert done.returncode == 0 and PUBLIC_READY_MARK in done.stdout, done.stderr
    now = box.state()
    assert now["etc/haproxy/haproxy.cfg"] == "# ragon-public-route"
    assert "active" in now and "enabled" in now
    # A bare box still counts as bare on the retry: nothing else has opened its HTTPS port.
    assert sorted((now["rules"] or "").split()) == ["443/tcp", "80/tcp"]
    box.remove()
    assert box.state() == before


@pytest.mark.parametrize("fault", FAULTS)
def test_removing_a_half_made_route_leaves_the_box_as_it_was(box: Box, fault: str) -> None:
    before = box.state()
    _fail(box, fault)
    box.remove()
    assert box.state() == before


def test_a_failure_leaves_the_haproxy_that_was_running_as_it_was(box: Box) -> None:
    if not (box.bin / "haproxy").exists():
        pytest.skip("a bare box runs no haproxy")
    for fault in ("config", "restart"):
        _fail(box, fault)
        now = box.state()
        assert now["etc/haproxy/haproxy.cfg"] == "their own" and "active" in now, fault
        assert now["etc/ssh/sshd_config.d/ragon-tunnel.conf"] == "their drop-in"
        assert now["rules"] == "443/tcp\n"


@pytest.mark.parametrize("ipv6", [True, False], ids=["ipv6", "no-ipv6"])
def test_the_relay_gets_the_ipv6_lines_only_when_its_kernel_has_ipv6(
    tmp_path: Path, ipv6: bool
) -> None:
    """Tracker #1775: without AF_INET6 haproxy cannot start on a `:::` line, IPv4 included."""
    if not linux_box_userland():
        pytest.skip("the relay box scripts need util-linux flock and GNU mv -T: Linux only")
    box = Box(tmp_path, bare=True)
    probe = box.root / "if_inet6"  # the box's /proc/net/if_inet6
    if ipv6:
        probe.touch()
    config = RemotePublicRoute.haproxy_config(
        "relay.example.org", "home.example.net", box_log=False, route_secret="0123456789abcdef" * 4
    )
    files = {"haproxy.cfg": config.encode(), "sshd-tunnel.conf": b"", "authorized_keys": b"key"}
    (box.upload / "stage.tgz").write_bytes(RemoteBox.stage(files))
    script = RemotePublicRoute.setup_script(str(box.upload))

    done = box._run(script.replace("/proc/net/if_inet6", str(probe)))

    assert done.returncode == 0, done.stderr
    written = (box.root / "etc/haproxy/haproxy.cfg").read_text(encoding="utf-8")
    ipv4_only = "".join(
        line for line in config.splitlines(True) if not line.startswith("    bind :::")
    )
    assert written == (config if ipv6 else ipv4_only)
    assert (NO_IPV6_MARK in done.stdout) is not ipv6


def _boot(box: Box, ipv6: bool) -> str:
    """Starts haproxy as systemd does after a reboot; what its configuration is then."""
    probe = box.root / "if_inet6"
    probe.unlink(missing_ok=True)
    if ipv6:
        probe.touch()
    drop_in = box.root / "etc/systemd/system/haproxy.service.d/ragon-ipv6.conf"
    if drop_in.exists():
        section, _, commands = drop_in.read_text(encoding="utf-8").partition("[Service]\n")
        assert section.startswith("# Written by")
        for line in commands.splitlines():
            key, _, command = line.partition("=")
            assert key == "ExecStartPre" and command.startswith("-+/")
            # systemd's quoting, as far as it is used here, is the shell's.
            argv = shlex.split(command.removeprefix("-+"))
            assert not {"%", "$", "\\"} & set(command), "systemd reads those itself"
            subprocess.run(argv, check=True)
    return (box.root / "etc/haproxy/haproxy.cfg").read_text(encoding="utf-8")


@pytest.mark.parametrize("route", ["public-setup", "remote-setup"])
def test_a_relay_that_loses_ipv6_after_its_setup_starts_on_ipv4_and_gets_it_back(
    tmp_path: Path, route: str
) -> None:
    """Tracker #1776: booted with `ipv6.disable=1` later, a `:::` line keeps haproxy from starting."""
    if not linux_box_userland():
        pytest.skip("the relay box scripts need util-linux flock and GNU mv -T: Linux only")
    box = Box(tmp_path, bare=True)
    probe = box.root / "if_inet6"  # the box's /proc/net/if_inet6
    probe.touch()
    if route == "public-setup":
        config = RemotePublicRoute.haproxy_config(
            "relay.example.org",
            "home.example.net",
            box_log=False,
            route_secret="0123456789abcdef" * 4,
        )
        files = {"haproxy.cfg": config.encode(), "sshd-tunnel.conf": b"", "authorized_keys": b"key"}
        (box.upload / "stage.tgz").write_bytes(RemoteBox.stage(files))
        script = RemotePublicRoute.setup_script(str(box.upload))
    else:
        # Of the whole script the lines about haproxy alone; the relay's binary is 20 MB.
        config = RemoteBox.haproxy_config("relay.example.org")
        (box.root / "etc/haproxy").mkdir(parents=True)
        (box.root / "etc/haproxy/haproxy.cfg").write_text(config, encoding="utf-8")
        whole = RemoteBox.install_script("amd64", "apt", "folder")
        start = whole.index("install -d -m 0755 /etc/systemd/system/haproxy.service.d")
        assert whole.index('"$stage"/haproxy.cfg /etc') < start < whole.index("restart haproxy")
        script = whole[start : whole.index("systemctl daemon-reload", start)]
    done = box._run(script.replace("/proc/net/if_inet6", str(probe)))
    assert done.returncode == 0, done.stderr

    assert _boot(box, ipv6=True) == config
    for _ in range(2):  # a second start changes nothing more
        started = _boot(box, ipv6=False)
        assert [line for line in started.splitlines() if line.startswith("    bind :::")] == []
        kept = [line for line in config.splitlines() if not line.startswith("    bind :::")]
        assert [line for line in started.splitlines() if "bind :::" not in line] == kept
    assert _boot(box, ipv6=True) == config, "the next boot with IPv6 serves it again"


def test_the_start_step_is_in_every_script_and_goes_with_the_last_that_needs_it(
    tmp_path: Path,
) -> None:
    step = RemoteBox.start_step()
    for text in (
        RemoteBox.install_script("amd64", "apt", "folder"),
        RemotePublicRoute.setup_script("folder"),
        RemoteHooks.box_script("folder"),
    ):
        assert text.count(step) == 1
        assert text.index(step) < text.rindex("systemctl restart haproxy")
    if not linux_box_userland():
        pytest.skip("the relay box scripts need util-linux flock and GNU mv -T: Linux only")
    drop_in = "etc/systemd/system/haproxy.service.d/ragon-ipv6.conf"
    whole = RemoteBox.remove_script()
    start = whole.index("if [ ! -d /opt/ragon-public-route/original ]")
    remote_remove = whole[start : whole.index("fi\n", start) + 3]
    box = Box(tmp_path, bare=True)
    assert box.setup().returncode == 0
    assert drop_in in box.state()
    assert box._run(remote_remove).returncode == 0
    assert drop_in in box.state(), "the public page's route still needs it"
    box.remove()
    assert box._run(remote_remove).returncode == 0, "nothing there to remove"
    assert "etc/systemd/system/haproxy.service.d" not in box.state()


@pytest.mark.parametrize(
    "script",
    [
        lambda: RemoteBox.install_script("amd64", "apt", "folder"),
        lambda: RemotePublicRoute.setup_script("folder"),
        lambda: RemoteHooks.box_script("folder"),
    ],
    ids=["remote-setup", "public-setup", "hooks"],
)
def test_every_script_that_writes_the_configuration_asks_the_relay_first(script) -> None:
    text = script()
    step = RemoteBox.ipv4_only_step()
    assert text.count(step) == 1
    assert text.index(step) < text.index('"$stage"/haproxy.cfg', text.index(step) + len(step))


@pytest.mark.parametrize("ipv6", [True, False], ids=["ipv6", "no-ipv6"])
def test_setup_says_in_one_line_that_the_relay_has_no_ipv6(capsys, ipv6: bool) -> None:
    mark = "" if ipv6 else f"{NO_IPV6_MARK}\n"
    RemoteBox.report_ipv6(subprocess.CompletedProcess([], 0, f"{mark}{PUBLIC_READY_MARK}\n", ""))
    said = capsys.readouterr().out.splitlines()
    assert said == [] if ipv6 else len(said) == 1 and "IPv4 only" in said[0]
