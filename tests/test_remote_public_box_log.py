"""The relay box's connection log: rules before haproxy, seven days, and nothing left (PW-48)."""

import os
import subprocess
from pathlib import Path

import pytest

from dreamference.remote import RemoteBox, RemotePublicRoute
from dreamference.remote.remote_public_box_log import PublicBoxLog
from tests.test_remote_public_route import linux_box_userland

COMMANDS = {
    "sshd": "exit 0",
    "id": "exit 0",
    "haproxy": "exit 0",
    "ufw": "echo 'Status: inactive'",
    "firewall-cmd": "exit 1",
    "logrotate": "exit 0",
    "apt-get": 'echo "$*" >> "$BOX/apt"',
    "rsyslogd": 'test ! -f "$BOX/rules-refused"',
    "systemctl": 'echo "$*" >> "$BOX/systemctl"; test "$*" != "$(cat "$BOX/fails")"',
}


class Box:
    """A private folder the scripts take for the box's root, with stand-ins for its services."""

    def __init__(self, tmp_path: Path) -> None:
        self.root = tmp_path / "box"
        self.upload = tmp_path / "upload"
        self.bin = tmp_path / "bin"
        for folder in ("opt", "etc/haproxy", "etc/ssh/sshd_config.d", "etc/rsyslog.d"):
            (self.root / folder).mkdir(parents=True)
        for folder in ("etc/logrotate.d", "var/lib", "var/log"):
            (self.root / folder).mkdir(parents=True)
        self.bin.mkdir()
        for name, script in COMMANDS.items():
            self.bin.joinpath(name).write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
            self.bin.joinpath(name).chmod(0o700)
        self.config = self.root / "etc/haproxy/haproxy.cfg"
        self.config.write_text("original", encoding="utf-8")
        self.rsyslog = self.root / "etc/rsyslog.d/48-ragon-relay-haproxy.conf"
        self.logrotate = self.root / "etc/logrotate.d/ragon-relay-haproxy"
        self.logs = self.root / "var/log"
        self.fails("")

    def fails(self, command: str) -> None:
        """The one systemctl call that fails."""
        (self.root / "fails").write_text(command, encoding="utf-8")

    def called(self) -> str:
        return (self.root / "systemctl").read_text(encoding="utf-8")

    def visitors(self) -> None:
        for name in ("", ".1", ".2.gz"):
            (self.logs / f"ragon-relay-haproxy.log{name}").write_text("a visitor", encoding="utf-8")

    def _run(self, script: str) -> subprocess.CompletedProcess[str]:
        for path in ("/opt", "/etc", "/var/lib", "/var/log"):
            here = f"{self.root}{path}"
            script = script.replace(f"{path}/", f"{here}/").replace(f"9<{path}\n", f"9<{here}\n")
        env = {
            **os.environ,
            "BOX": str(self.root),
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
        }
        return subprocess.run(
            ["bash"], input=script, env=env, text=True, capture_output=True, check=False
        )

    def setup(self, box_log: bool = True) -> subprocess.CompletedProcess[str]:
        files = {"haproxy.cfg": b"public", "sshd-tunnel.conf": b"", "authorized_keys": b"key"}
        self.upload.mkdir(exist_ok=True)
        (self.upload / "stage.tgz").write_bytes(
            RemoteBox.stage({**files, **(PublicBoxLog.files() if box_log else {})})
        )
        return self._run(RemotePublicRoute.setup_script(str(self.upload)))

    def remove(self) -> subprocess.CompletedProcess[str]:
        return self._run(RemotePublicRoute.remove_script())


@pytest.fixture
def box(tmp_path: Path) -> Box:
    if not linux_box_userland():
        pytest.skip("the relay box scripts need util-linux flock and GNU mv -T: Linux only")
    return Box(tmp_path)


def test_the_log_is_deleted_after_seven_days_also_when_nobody_visits() -> None:
    rules = PublicBoxLog.files()["logrotate.conf"].decode()
    for line in ("    daily", "    rotate 6", "    maxage 7", "    ifempty"):
        assert line in rules.splitlines()


def test_setup_installs_the_rules_before_haproxy_writes_a_log(box: Box) -> None:
    done = box.setup()
    assert done.returncode == 0, done.stderr
    assert "ragon-relay-haproxy.log" in box.rsyslog.read_text(encoding="utf-8")
    assert "maxage 7" in box.logrotate.read_text(encoding="utf-8")
    assert (box.root / "var/lib/ragon-relay-log/dev").stat().st_mode & 0o777 == 0o755
    assert box.called().index("restart rsyslog") < box.called().index("restart haproxy")
    assert not (box.root / "apt").exists(), "rsyslog and logrotate were there"


@pytest.mark.parametrize("fault", ["refused", "restart"])
def test_a_box_that_cannot_delete_the_log_is_not_set_up(box: Box, fault: str) -> None:
    box.logrotate.write_text("original", encoding="utf-8")
    if fault == "refused":
        (box.root / "rules-refused").touch()
    else:
        box.fails("restart rsyslog")
    done = box.setup()
    assert done.returncode != 0 and "--no-box-log" in done.stderr
    assert box.config.read_text(encoding="utf-8") == "original"
    assert not box.rsyslog.exists() and box.logrotate.read_text(encoding="utf-8") == "original"


def test_no_box_log_takes_an_earlier_log_away(box: Box) -> None:
    assert box.setup().returncode == 0
    box.visitors()
    done = box.setup(box_log=False)
    assert done.returncode == 0, done.stderr
    assert list(box.logs.iterdir()) == []
    assert not box.rsyslog.exists() and not box.logrotate.exists()


def test_removal_deletes_the_log_and_puts_the_boxs_own_rules_back(box: Box) -> None:
    box.logrotate.write_text("original", encoding="utf-8")
    assert box.setup().returncode == 0 and box.setup().returncode == 0
    box.visitors()
    done = box.remove()
    assert done.returncode == 0, done.stderr
    assert list(box.logs.iterdir()) == [] and not box.rsyslog.exists()
    assert box.logrotate.read_text(encoding="utf-8") == "original"
    assert not (box.root / "var/lib/ragon-relay-log").exists()
    assert not (box.root / "apt").exists(), "an rsyslog of the box's own stays"


def test_removal_purges_only_an_rsyslog_the_setup_installed(box: Box) -> None:
    (box.root / "opt/ragon-public-route").mkdir()
    (box.root / "opt/ragon-public-route/rsyslog-package").touch()
    assert box.setup().returncode == 0 and box.remove().returncode == 0
    assert (box.root / "apt").read_text(encoding="utf-8") == "purge -y -q rsyslog\n"
