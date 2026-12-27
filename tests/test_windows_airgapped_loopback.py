"""The native loopback check judges a row by the probes that were made (tracker #2840)."""

import base64
import importlib.util
import json
import re
import shutil
import socket
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "qa" / "windows_airgapped_loopback.py"
# What PowerShell printed for every probe in the read-only sandbox of hosted run 51777692846.
CONSTRAINED = "Method invocation is supported only on core types in this language mode."
NO_SETUP = "windows sandbox failed: orchestrator_helper_launch_failed"
POWERSHELL = shutil.which("powershell.exe") or shutil.which("pwsh")


class Windows:
    """Stands in for the programs the script starts; `sandboxed` says how a sealed probe ends."""

    def __init__(self, sandboxed: str = "refused", filters: bool = True, bare: str = NO_SETUP):
        self.sandboxed, self.filters, self.bare = sandboxed, filters, bare
        self.home = self.asked = None

    @staticmethod
    def powershell(text: str) -> str:
        """What a real PowerShell prints for the probe script."""
        encoded = base64.b64encode(text.encode("utf-16-le")).decode("ascii")
        command = [POWERSHELL, "-NoProfile", "-EncodedCommand", encoded]
        return subprocess.run(command, capture_output=True, text=True, timeout=120).stdout

    def probe(self, encoded: str, open_ports: set[str] | None, how: str) -> str:
        """Makes the probes of the encoded script: `open_ports` None opens every port."""
        text = base64.b64decode(encoded).decode("utf-16-le")
        if self.sandboxed == "no socket" and open_ports is None:
            return self.powershell(text)
        if how == "no socket":
            # A kind of address for which no machine gives out a socket.
            return self.powershell(re.sub(r'(?m)^(Reach "\S+") "\S+"', r'\1 "AppleTalk"', text))
        calls = re.findall(r'^Reach "(\S+)" "\S+" "(\S+)" "\S+" (\d+)$', text, re.MULTILINE)
        assert len(calls) == 20
        lines = []
        for number, (name, kind, port) in enumerate(calls):
            if open_ports is None or (kind == "Stream" and port in open_ports):
                self.arrive(name, kind, int(port))
                lines.append(f"{name} sent")
            elif how == "constrained":
                lines.append(CONSTRAINED)
            elif how == "one missing" and number == 0:
                continue
            else:
                # A blocked datagram is dropped without an error.
                lines.append(f"{name} refused: 10013" if kind == "Stream" else f"{name} sent")
        return "\n".join(lines) + "\n"

    @staticmethod
    def arrive(name: str, kind: str, port: int) -> None:
        with socket.socket(socket.AF_INET, getattr(socket, f"SOCK_{kind.upper()}")) as out:
            out.connect(("127.0.0.1", port))
            out.sendall(f"{name}\n".encode())

    def run(self, command, env=None, **_kwargs):
        """Answers `subprocess.run`."""
        program, code, out = Path(command[0]).name, 0, ""
        if program == "whoami":
            out = "pc\\user\n"
        elif program == "netsh":
            named = "ragon_wfp_loopback_v4 ragon_wfp_loopback_v6" if self.filters else ""
            Path(command[-1].removeprefix("file=")).write_text(named, encoding="utf-8")
        elif program == "powershell.exe":
            out = "pc\\user\n" + self.probe(command[-1], None, "refused")
        elif "--version" in command:
            out = "ragon 0.9.12\n"
        elif "setup" in command:
            self.home = Path(command[-1])
            self.mark([])
        elif Path(command[0]).parent.name == "bare":
            code, out = 1, self.bare
        elif "exec" in command:
            ran = "pc\\codexsandboxoffline\n" + self.probe(self.asked[1], set(), self.sandboxed)
            Path(self.asked[0]).write_text(ran, encoding="utf-8")
            out = ran
        else:
            sealed = env["DREAMFERENCE_RAGON_AIRGAPPED"] == "on"
            ports = set() if sealed else {env["HTTP_PROXY"].rpartition(":")[2]}
            self.mark([int(port) for port in ports])
            how = self.sandboxed if sealed else "refused"
            out = "pc\\codexsandboxoffline\n" + self.probe(command[-1], ports, how)
        return SimpleNamespace(returncode=code, stdout=out, stderr="")

    def popen(self, command, **_kwargs):
        """Answers `subprocess.Popen`, which starts the stub model server."""
        line = command[command.index("--shell-call") + 1]
        self.asked = (command[command.index("--record") + 1], line.split()[-1])
        return SimpleNamespace(kill=lambda: None)

    def mark(self, ports: list[int]) -> None:
        marker = self.home / ".sandbox" / "setup_marker.json"
        marker.parent.mkdir(exist_ok=True)
        marker.write_text(json.dumps({"version": 1005, "proxy_ports": ports}), encoding="utf-8")


@pytest.fixture
def check(monkeypatch, tmp_path, capsys):
    """Runs the script's own `main` against a stand-in Windows: its exit code and its rows."""
    spec = importlib.util.spec_from_file_location("windows_airgapped_loopback", SCRIPT)
    script = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(script)
    binaries = tmp_path / "bin"
    binaries.mkdir()
    pause = script.time.sleep

    def run(windows: Windows) -> tuple[int, dict[str, bool]]:
        monkeypatch.setattr(script.sys, "argv", ["check", str(binaries)])
        monkeypatch.setattr(script.tempfile, "tempdir", str(tmp_path))
        monkeypatch.setattr(script, "own_address", lambda: "127.0.0.1")
        # Long enough for this machine's own packets to be counted.
        monkeypatch.setattr(script.time, "sleep", lambda _seconds: pause(0.1))
        fake = SimpleNamespace(
            run=windows.run,
            Popen=windows.popen,
            DEVNULL=subprocess.DEVNULL,
            list2cmdline=subprocess.list2cmdline,
        )
        monkeypatch.setattr(script, "subprocess", fake)
        code = script.main()
        printed = capsys.readouterr().out
        rows = re.findall(r"^(ok  |FAIL) (.+?)(?:: exit .*)?$", printed, re.MULTILINE)
        return code, {title: word == "ok  " for word, title in rows}

    return run


SEALED = {
    "airgapped on",
    "airgapped on, HTTP_PROXY set",
    "airgapped on after that setup",
    "ragon exec, airgapped on",
}


def test_the_check_passes_when_every_probe_was_made_and_none_arrived(check):
    code, rows = check(Windows())
    assert set(rows) > SEALED
    assert (code, [title for title, good in rows.items() if not good]) == (0, [])


@pytest.mark.parametrize("sandboxed", ["constrained", "one missing"])
def test_a_row_in_which_a_probe_was_not_made_fails(check, sandboxed):
    code, rows = check(Windows(sandboxed))
    assert {title for title, good in rows.items() if not good} == SEALED
    assert code == 1


@pytest.mark.skipif(POWERSHELL is None, reason="no PowerShell on this machine")
def test_a_probe_that_got_no_socket_was_not_made(check):
    code, rows = check(Windows("no socket"))
    assert {title for title, good in rows.items() if not good} == SEALED
    assert code == 1


def test_a_command_that_fails_for_another_reason_is_not_the_missing_setup(check):
    code, rows = check(Windows(bare="ragon: the configuration could not be read"))
    assert [title for title, good in rows.items() if not good] == ["the setup cannot run"]
    assert code == 1


def test_filters_windows_does_not_list_fail_the_check(check):
    assert check(Windows(filters=False))[0] == 1
