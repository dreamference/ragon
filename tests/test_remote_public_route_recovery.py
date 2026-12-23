"""A public route whose first set-up fails, on a bare relay box and on one with haproxy (#565).

The generated scripts run against a private folder with stand-ins that keep state: haproxy exists
once its package is installed, the tunnel account once it is made, a firewall rule once added.
"""

import os
import subprocess
from pathlib import Path

import pytest

from dreamference.remote import RemoteBox, RemotePublicRoute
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
        for folder in ("opt", "etc/ssh/sshd_config.d", "var/lib", "var/log"):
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

    def _run(self, script: str, fault: str = "none") -> subprocess.CompletedProcess[str]:
        (self.root / "fault").write_text(fault, encoding="utf-8")
        for path in ("/opt", "/etc", "/var/lib", "/var/log"):
            here = f"{self.root}{path}"
            script = script.replace(f"{path}/", f"{here}/").replace(f"9<{path}\n", f"9<{here}\n")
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
