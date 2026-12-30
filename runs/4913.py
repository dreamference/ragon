"""Exercise the packaged Mac supervisor against real power settings."""

import errno
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import time
from contextlib import suppress
from pathlib import Path

PROMPT = b"Type yes to change this now: "
REPORT = b"What this node needs of its computer:"
DECLINED = 3
SLEEP = "sleep"
WANTED = {"sleep": "0", "autorestart": "1", "womp": "1"}


def _ac_settings(output):
    match = re.search(r"^AC Power:\s*\n((?:[ \t]+[^\n]+\n?)+)", output, re.MULTILINE)
    if not match:
        raise ValueError("pmset did not report AC Power settings")
    return dict(tuple(line.split(maxsplit=1)) for line in match[1].splitlines() if line.strip())


def _proof_report(output, expected):
    for text, count in ((PROMPT, 1), (REPORT, 1)):
        if output.count(text) != count:
            raise ValueError(f"Wanted exactly one {text.decode().strip()}")
    for key in expected:
        if f"(pmset {key})".encode() not in output:
            raise ValueError(f"Setup report omitted {key}")


def _terminal_read(fd):
    try:
        return os.read(fd, 4096)
    except OSError as error:
        if error.errno != errno.EIO:
            raise
        return b""


def _collect_terminal(fd, output, answer):
    sent = False
    until = time.monotonic() + 60
    while (
        time.monotonic() < until
        and select.select([fd], [], [], max(0, until - time.monotonic()))[0]
    ):
        chunk = _terminal_read(fd)
        if not chunk:
            return
        output.extend(chunk)
        if not sent and PROMPT in output:
            os.write(fd, answer + b"\n")
            sent = True
    raise TimeoutError("Host setup did not finish")


def _interactive_setup(ragon, answer, log):
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(ragon, [ragon, "server", "setup"])
    output = bytearray()
    done = False
    try:
        _collect_terminal(fd, output, answer)
        done = True
    finally:
        os.close(fd)
        if not done:
            with suppress(ProcessLookupError):
                os.kill(pid, 9)
        _, status = os.waitpid(pid, 0)
        log.write_bytes(output)
    return os.waitstatus_to_exitcode(status), bytes(output)


def _power(log):
    output = subprocess.check_output(["/usr/bin/pmset", "-g", "custom"], text=True, timeout=30)
    log.write_text(output, encoding="utf-8")
    return _ac_settings(output)


def _set_power(settings):
    words = [word for key, value in settings.items() for word in (key, value)]
    if words:
        subprocess._run(["/usr/bin/pmset", "-c", *words], check=True, timeout=30)


def _run(ragon, evidence, node_root):
    original = _power(evidence / "original-power.log")
    if SLEEP not in original:
        raise ValueError("The guest does not expose an AC sleep setting")
    expected = WANTED.keys() & original.keys()
    fixture_values = {SLEEP: "15" if original[SLEEP] == WANTED[SLEEP] else original[SLEEP]}
    state = node_root / "node"
    node_root.mkdir(mode=0o755)
    try:
        state.mkdir(mode=0o755)
        _set_power(fixture_values)
        before = _power(evidence / "before.log")
        status, output = _interactive_setup(ragon, b"no", evidence / "decline.log")
        _proof_report(output, expected)
        if status != DECLINED or _power(evidence / "declined-power.log") != before:
            raise ValueError(
                "Declining setup changed a power setting or gave the wrong exit status"
            )
        status, output = _interactive_setup(ragon, b"yes", evidence / "consent.log")
        _proof_report(output, expected)
        after = _power(evidence / "applied-power.log")
        if status != 0 or after != before | {key: WANTED[key] for key in expected}:
            raise ValueError("Accepted setup did not apply exactly the reported AC changes")
        with (evidence / "uninstall.log").open("wb") as stream:
            subprocess._run(
                [ragon, "server", "uninstall"],
                stdin=subprocess.DEVNULL,
                stdout=stream,
                stderr=subprocess.STDOUT,
                check=True,
                timeout=60,
            )
        if (state / "pmset-before.txt").exists() or _power(
            evidence / "uninstalled-power.log"
        ) != before:
            raise ValueError("Uninstall did not put back the pre-setup AC settings")
    finally:
        try:
            actual = _power(evidence / "cleanup-power-before.log")
            _set_power({key: original[key] for key in expected if original[key] != actual.get(key)})
            if _power(evidence / "cleanup-power-after.log") != original:
                raise ValueError("Fixture cleanup did not restore original AC settings")
        finally:
            # The root was absent at placement. The exercise only creates its state.
            shutil.rmtree(node_root)


if __name__ == "__main__":
    binary, logs, root = sys.argv[1:]
    _run(binary, Path(logs), Path(root))
