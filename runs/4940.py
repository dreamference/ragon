"""Drill the real watchdog against already installed, fixture-owned Spark units."""

import hashlib
import json
import os
import pwd
import re
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
from contextlib import suppress
from pathlib import Path

SERVICES = {
    "ragon-web": "web",
    "ragon-code-index": "code index",
    "ragon-node-monitor": "node monitor",
    "ragon-chat": "chat",
    "ragon-signal": "signal",
}
SYSTEMCTL = ("systemctl",)
FEATURES = "features"
SIGNAL = "ragon-signal"
CACHE_ACTION = "removal of caches"
WEB_HEALTHY = "<li>web: passing</li>"
DISK_HEALTHY = "<li>disk: passing</li>"
LOOPBACK = socket.inet_ntoa(struct.pack("!I", socket.INADDR_LOOPBACK))
WATCHDOG = "ragon-primary-watchdog"
WATCHDOG_DATA = Path("/var/lib/ragon-primary-watchdog")
GIB = 1024**3
MIB = 1024**2
MAX_FILL = 8 * GIB
SHARED_RESTART_LIMIT = 3
REPAIR_ACTION = re.compile(r"<li>[^\n]*: restart of (?:one service|the services)</li>")


class BlockedError(Exception):
    """The placement does not have the installed-node prerequisites."""


def _command(*args, check=True, data=None, timeout=40):
    return subprocess.run(
        args, input=data, capture_output=True, text=True, timeout=timeout, check=check
    ).stdout.strip()


def _digest(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _switch(text):
    before = tomllib.loads(text)
    if FEATURES not in before:
        return text + "\n[features]\nprimary_watchdog = true\n"
    section = re.search(r"^\[features\][^\n]*\n[^\[]*", text, re.MULTILINE)
    if not section:
        raise BlockedError("a standard [features] section in the installed node config")
    change = re.compile(
        r"^([ \t]*primary_watchdog[ \t]*=[ \t]*)(?:true|false)([ \t]*(?:#.*)?)$", re.MULTILINE
    )
    replacement, count = change.subn(r"\g<1>true\g<2>", section[0])
    if not count:
        replacement = (
            replacement.split("\n", 1)[0]
            + "\nprimary_watchdog = true\n"
            + replacement.split("\n", 1)[1]
        )
    enabled = text[: section.start()] + replacement + text[section.end() :]
    before[FEATURES]["primary_watchdog"] = True
    if tomllib.loads(enabled) != before:
        raise BlockedError(
            "watchdog feature switch that can be enabled without changing other settings"
        )
    return enabled


def _disk_fill(total, free):
    threshold = min(total // 20, 15 * GIB)
    if threshold <= 4 * MIB or free < threshold or free - threshold > MAX_FILL:
        raise BlockedError(
            "healthy disposable home volume that can be filled within the drill limit"
        )
    return free - threshold + MIB


def _snapshot(paths):
    return {
        str(path): (
            path.stat().st_uid,
            path.stat().st_gid,
            stat.S_IMODE(path.stat().st_mode),
            _digest(path),
        )
        for path in paths
    }


def _page():
    try:
        # Never route a loopback status request through a caller's proxy.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"http://{LOOPBACK}:3197/", timeout=3) as response:
            return response.read(64 * 1024).decode()
    except (OSError, urllib.error.URLError):
        return ""


def _until(seconds, condition, message):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if condition():
            return
        time.sleep(2)
    raise ValueError(message)


def _pid(manager, unit):
    output = _command(*manager, "show", "-P", "MainPID", unit)
    return int(output or 0)


def _recovery_answer(owned, current, page, label):
    return current not in (0, owned) and f"<li>{label}: passing</li>" in page


def _drill(manager, unit, label, sig, evidence, owned):
    if owned <= 1:
        raise ValueError(f"{unit} is not running after fixture startup")
    initial_restarts = int(_command(*manager, "show", "-P", "NRestarts", unit))
    descriptor = os.pidfd_open(owned)
    repair_seen = False
    previous_actions = set(REPAIR_ACTION.findall(_page()))

    def recovered():
        nonlocal repair_seen
        page = _page()
        if set(REPAIR_ACTION.findall(page)) - previous_actions:
            repair_seen = True
            (evidence / f"{unit}-{sig.name}-repair.html").write_text(page, encoding="utf-8")
        (evidence / f"{unit}-{sig.name}.html").write_text(page, encoding="utf-8")
        return _recovery_answer(owned, _pid(manager, unit), page, label) and (
            sig != signal.SIGSTOP or repair_seen
        )

    sent = False
    try:
        if _pid(manager, unit) != owned:
            raise ValueError(f"{unit} changed process before the drill")
        signal.pidfd_send_signal(descriptor, sig)
        sent = True
        _until(210, recovered, f"{unit} did not recover from {sig.name} within the bound")
        restarts = int(_command(*manager, "show", "-P", "NRestarts", unit))
        if restarts - initial_restarts > SHARED_RESTART_LIMIT:
            raise ValueError(f"{unit} exceeded the restart bound")
        (evidence / f"{unit}-{sig.name}.json").write_text(
            json.dumps(
                {
                    "original_pid": owned,
                    "recovered_pid": _pid(manager, unit),
                    "manager_restarts": restarts,
                    "watchdog_action_observed": repair_seen,
                }
            ),
            encoding="utf-8",
        )
    finally:
        if sent and sig == signal.SIGSTOP:
            with suppress(ProcessLookupError):
                signal.pidfd_send_signal(descriptor, signal.SIGCONT)
        os.close(descriptor)


def _pressure(home, account, evidence):
    cache = home / ".cache/dreamference/tmp"
    filesystem = os.statvfs(home)
    size = _disk_fill(
        filesystem.f_blocks * filesystem.f_frsize, filesystem.f_bavail * filesystem.f_frsize
    )
    descriptor, name = tempfile.mkstemp(dir=cache)
    fill = Path(name)

    def reclaimed():
        page = _page()
        (evidence / "disk-pressure.html").write_text(page, encoding="utf-8")
        return not fill.exists() and DISK_HEALTHY in page and CACHE_ACTION in page

    try:
        try:
            os.fchown(descriptor, account.pw_uid, account.pw_gid)
            os.posix_fallocate(descriptor, 0, size)
        finally:
            os.close(descriptor)
        _until(
            120, reclaimed, "Watchdog did not reclaim the fixture cache and report disk recovery"
        )
    finally:
        fill.unlink(missing_ok=True)


def _inventory(home, account, evidence):
    user = (
        "runuser",
        "-u",
        account.pw_name,
        "--",
        "env",
        f"XDG_RUNTIME_DIR=/run/user/{account.pw_uid}",
        *SYSTEMCTL,
        "--user",
    )
    inventory = {name: SYSTEMCTL if name == SIGNAL else user for name in SERVICES}
    with (evidence / "inventory.log").open("w", encoding="utf-8") as log:
        for unit, manager in inventory.items():
            properties = _command(
                *manager, "show", "-p", "LoadState,UnitFileState,ActiveState,FragmentPath", unit
            )
            log.write(f"{unit}\n{properties}\n")
            expected = {"LoadState=loaded", "UnitFileState=enabled", "ActiveState=inactive"}
            if not expected.issubset(properties.splitlines()):
                raise BlockedError(
                    "all shipped native services installed, enabled and stopped by the guest provisioner"
                )
    config = home / ".config/dreamference/config.toml"
    if config.resolve() != config or not config.is_file():
        raise BlockedError("installed node configuration")
    return inventory, config


def _prepare(kit, home, evidence):
    if _command("systemd-detect-virt", "--vm", check=False) in ("", "none"):
        raise BlockedError("throwaway virtual Spark guest")
    mount = _command("findmnt", "-rn", "-o", "SOURCE,TARGET", "--target", home)
    if not re.fullmatch(r"/dev/loop\d+ " + re.escape(str(home)), mount):
        raise BlockedError("node home on its own disposable loop volume")
    cache = home / ".cache/dreamference/tmp"
    if cache.resolve() != cache or not cache.is_dir() or cache.stat().st_dev != home.stat().st_dev:
        raise BlockedError("installed regenerable cache on the disposable home volume")
    account = pwd.getpwuid(home.stat().st_uid)
    if account.pw_uid == 0 or Path(account.pw_dir) != home:
        raise BlockedError("dedicated installed node service account")
    program = home / ".local/share/dreamference/ragon/bin" / WATCHDOG
    reference = kit / "bin" / WATCHDOG
    if not program.is_file() or not reference.is_file():
        raise BlockedError("released watchdog installed on the guest and staged in the kit")
    if _digest(program) != _digest(reference):
        raise ValueError("Installed watchdog differs from the requested kit")
    locations = (
        WATCHDOG_DATA,
        Path("/usr/local/lib/ragon") / WATCHDOG,
        Path("/etc/systemd/system") / f"{WATCHDOG}.service",
    )
    if any(path.exists() or path.is_symlink() for path in locations) or _page():
        raise BlockedError("guest with no separate watchdog instance")
    inventory, config = _inventory(home, account, evidence)
    return account, program, inventory, config


def _exercise(program, home, account, inventory, config, evidence):
    original = config.read_bytes().decode("utf-8")
    enabled = _switch(original)
    protected = [Path("/etc/passwd"), Path("/etc/group"), config, program]
    started = {}
    watchdog_touched = False
    try:
        config.write_text(enabled, encoding="utf-8")
        baseline = _snapshot(protected)
        for unit, manager in inventory.items():
            started[unit] = 0
            _command(*manager, "start", unit)
            started[unit] = _pid(manager, unit)
        now = int(time.time())
        expiry = now + 3600
        setup = {
            "sender": {
                "id": "drill",
                "homeserver": f"http://{LOOPBACK}:9",
                "access_token": "fixture",
                "expires_at": expiry,
            },
            "recipients": {"issued_at": now, "expires_at": expiry, "recipients": []},
        }
        watchdog_touched = True
        _command(program, "setup", "--home", home, data=json.dumps(setup))
        _command(program, "install")
        for unit, label in SERVICES.items():
            _until(
                120,
                lambda label=label: f"<li>{label}: passing</li>" in _page(),
                f"{unit} never became healthy",
            )
            _drill(inventory[unit], unit, label, signal.SIGKILL, evidence, started[unit])
            if _snapshot(protected) != baseline:
                raise ValueError(f"Protected identity or files changed in the {unit} drill")
        web = "ragon-web"
        _command(*inventory[web], "restart", web)
        web_pid = _pid(inventory[web], web)
        _until(
            120,
            lambda: WEB_HEALTHY in _page(),
            "Web never became healthy after fixture restart",
        )
        _drill(inventory[web], web, "web", signal.SIGSTOP, evidence, web_pid)
        if _snapshot(protected) != baseline:
            raise ValueError("Protected identity or files changed in the web hang drill")
        (evidence / "hang-coverage.log").write_text(
            "Web hang recovered. The installed watchdog has no hang probe for the other four services.\n",
            encoding="utf-8",
        )
        _pressure(home, account, evidence)
        if _snapshot(protected) != baseline:
            raise ValueError("Protected identity or files changed in the hang or disk drill")
    finally:
        try:
            if watchdog_touched:
                _command(program, "uninstall", "--purge")
        finally:
            config.write_bytes(original.encode("utf-8"))
            for unit in reversed(started):
                _command(*inventory[unit], "stop", unit, check=False)
            if any(_pid(inventory[unit], unit) for unit in started):
                raise ValueError("Fixture cleanup left a service running")


def _main(kit, home, evidence):
    try:
        account, program, inventory, config = _prepare(kit, home, evidence)
        _exercise(program, home, account, inventory, config, evidence)
    except BlockedError as error:
        sys.stdout.write(f"BLOCKED issue=4940 needs={error}\n")
        return 75
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.stderr.write(f"Proof failed: {error}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(_main(*(Path(value).resolve() for value in sys.argv[1:])))
