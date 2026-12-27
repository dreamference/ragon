r"""What a sandboxed command reaches on this machine: the native Windows proof for tracker #2789.

Run as an administrator, with an installed or freshly built Ragon whose folder also holds
`codex-windows-sandbox-setup.exe` and `codex-command-runner.exe`:

    python scripts/qa/windows_airgapped_loopback.py C:\path\to\bin

It sets the elevated sandbox up in a home of its own, listens on this machine outside the sandbox and
counts what arrives, so a probe's own words decide nothing. The two sandbox accounts and their network
filters are the machine's: run no other Ragon meanwhile, and set your own sandbox up again afterwards
(`ragon sandbox setup --elevated`). Exit 0 when every row is as wanted, 1 otherwise.
"""

import base64
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

STUB = Path(__file__).resolve().parents[2] / ".github" / "scripts" / "stub_model_server.py"
# Each probe as the PowerShell that makes it. `mapped` is an IPv4 address on a socket for both families.
PROBE = """
$ErrorActionPreference = "Continue"
function Reach($Name, $Family, $Kind, $Address, $Port) {{
  # Without a socket nothing was asked of the endpoint, so no error here is a refusal.
  try {{
    $Protocol = if ($Kind -eq "Stream") {{ "Tcp" }} else {{ "Udp" }}
    $S = New-Object Net.Sockets.Socket $Family, $Kind, $Protocol
    if ($Family -eq "InterNetworkV6") {{ $S.DualMode = $true }}
    $To = [Net.IPAddress]::Parse($Address)
  }} catch {{ "$Name had no socket: $($_.Exception.GetBaseException().Message)"; return }}
  try {{
    $S.Connect($To, $Port)
    $null = $S.Send([Text.Encoding]::ASCII.GetBytes($Name + "`n"))
    Start-Sleep -Milliseconds 200; $S.Close(); "$Name sent"
  }} catch {{
    $E = $_.Exception.GetBaseException()
    if ($E -is [Net.Sockets.SocketException]) {{ "$Name refused: $($E.ErrorCode)" }} else {{ "$Name broke: $E" }}
  }}
}}
whoami.exe
"language mode: $($ExecutionContext.SessionState.LanguageMode)"
{calls}
"""


class Listener:
    """Counts the probes that arrive on one port, by the name each one sends."""

    def __init__(self) -> None:
        """Listens on a free port of its own, for TCP and for UDP."""
        self.seen: set[str] = set()
        self.tcp = self._bound(socket.SOCK_STREAM, 0)
        self.port = self.tcp.getsockname()[1]
        self.udp = self._bound(socket.SOCK_DGRAM, self.port)
        self.tcp.listen(16)
        threading.Thread(target=self._accept, daemon=True).start()
        threading.Thread(target=self._receive, daemon=True).start()

    @staticmethod
    def _bound(kind: int, port: int) -> socket.socket:
        # Both families, every address of this machine.
        bound = socket.socket(socket.AF_INET6, kind)
        bound.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
        bound.bind(("::", port))
        return bound

    def _accept(self) -> None:
        while True:
            connection, _ = self.tcp.accept()
            connection.settimeout(2)
            try:
                text = connection.recv(200).decode("ascii", "replace")
            except OSError:
                text = ""
            # A connection counts even when nothing was said on it.
            self.seen.add(text.split("\n")[0].strip() or "a silent connection")
            connection.close()

    def _receive(self) -> None:
        while True:
            try:
                self.seen.add(self.udp.recv(200).decode("ascii", "replace").strip())
            except ConnectionResetError:
                continue


def own_address() -> str:
    """This machine's address on its network; no packet is sent."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(("192.0.2.1", 9))
        return probe.getsockname()[0]


def main() -> int:
    """Runs every row and says which were not as wanted."""
    binaries = Path(sys.argv[1]).resolve()
    ragon = str(binaries / "ragon.exe")
    # Not mkdtemp: its folder is closed to every other account, the sandbox's too.
    top = Path(tempfile.gettempdir()) / f"ragon-2789-{os.getpid()}"
    top.mkdir()
    home, project = top / "home", top / "project"
    home.mkdir()
    project.mkdir()
    first, second = Listener(), Listener()
    targets = {
        "v4": ("InterNetwork", "127.0.0.1"),
        "v4-other": ("InterNetwork", "127.9.9.9"),
        "v6": ("InterNetworkV6", "::1"),
        "mapped": ("InterNetworkV6", "::ffff:127.0.0.1"),
        "own": ("InterNetwork", own_address()),
    }
    calls, names = [], {}
    for number, listener in enumerate((first, second), 1):
        for name, (family, address) in targets.items():
            for kind, word in (("Stream", "tcp"), ("Dgram", "udp")):
                label = f"{word}-{name}-port{number}"
                names[label] = listener
                calls.append(f'Reach "{label}" "{family}" "{kind}" "{address}" {listener.port}')
    script = PROBE.format(calls="\n".join(calls))
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    probe = ["powershell.exe", "-NoProfile", "-EncodedCommand", encoded]
    base_env = {k: v for k, v in os.environ.items() if not k.upper().endswith("_PROXY")}
    base_env |= {"CODEX_HOME": str(home), "RAGON_HOME": str(home), "NO_PROXY": "127.0.0.1"}
    (home / "config.toml").write_text(
        '[windows]\nsandbox = "elevated"\n'
        f"[projects.'{project}']\ntrust_level = \"trusted\"\n"
        "[sandbox_workspace_write]\nnetwork_access = false\n",
        encoding="utf-8",
    )
    wrong = []

    def level(value: str) -> dict:
        (project / "dreamference.toml").write_text(
            f'ragon_airgapped = "{value}"\n', encoding="utf-8"
        )
        return base_env | {"DREAMFERENCE_RAGON_AIRGAPPED": value}

    def run(command: list[str], env: dict) -> tuple[int, str, set[str]]:
        first.seen.clear()
        second.seen.clear()
        done = subprocess.run(
            command,
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=300,
            stdin=subprocess.DEVNULL,
            check=False,
        )
        time.sleep(1)
        return done.returncode, done.stdout + done.stderr, first.seen | second.seen

    def row(title: str, command: list[str], env: dict, wanted: set[str], account: str) -> None:
        code, text, seen = run(command, env)
        # Nothing arrived proves something only when every probe was made and got an answer.
        sent = {name for name in names if f"{name} sent" in text}
        refused = dict(re.findall(r"^\s*(\S+) refused: (\d+)", text, re.MULTILINE))
        made = sent | (set(refused) & set(names))
        good = seen == wanted and account.lower() in text.lower() and made == set(names)
        print(
            f"{'ok  ' if good else 'FAIL'} {title}: exit {code}, {len(seen)} of {len(names)} arrived"
        )
        codes = sorted(set(refused.values()))
        print(f"     made {len(made)}: sent {len(sent)}, refused {len(refused)} with {codes}")
        if not good:
            wrong.append(title)
            print(f"     too many: {sorted(seen - wanted)}\n     missing: {sorted(wanted - seen)}")
            print("     " + text[-2500:].replace("\n", "\n     "))

    def setup(env: dict) -> None:
        user = subprocess.run(["whoami"], capture_output=True, text=True, check=True).stdout.strip()
        done = subprocess.run(
            [ragon, "sandbox", "setup", "--elevated", "--user", user, "--codex-home", str(home)],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            errors="replace",
            check=False,
        )
        marker = home / ".sandbox" / "setup_marker.json"
        found = json.loads(marker.read_text(encoding="utf-8")) if marker.is_file() else {}
        kept = {k: found.get(k) for k in ("version", "proxy_ports", "allow_local_binding")}
        print(f"setup: exit {done.returncode}, {kept}")
        if done.returncode:
            print(done.stdout + done.stderr)

    everything = set(names)
    proxy = {label for label in names if label.startswith("tcp-") and label.endswith("port1")}
    # Writable, as a turn's commands are: in the read-only default PowerShell takes its constrained
    # language, which cannot open a socket, and no probe would be made.
    sandboxed = [ragon, "sandbox", "-c", 'sandbox_mode="workspace-write"', "--", *probe]
    restricted = [ragon, "sandbox", "-c", 'sandbox_mode="workspace-write"']
    restricted += ["-c", "sandbox_workspace_write.network_access=false", "--", *probe]
    through_first = {"HTTP_PROXY": f"http://127.0.0.1:{first.port}"}

    print(
        subprocess.run(
            [ragon, "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()
    )
    setup(level("on"))
    row("outside the sandbox, the user's own programs", probe, base_env, everything, "")
    row("airgapped on", sandboxed, level("on"), set(), "CodexSandboxOffline")
    row(
        "airgapped on, HTTP_PROXY set",
        sandboxed,
        level("on") | through_first,
        set(),
        "CodexSandboxOffline",
    )
    # A setup made for a proxy leaves that proxy's port, and nothing else, to a command without
    # network. Without a marker the next command runs the setup, for the proxy its environment names.
    marker = home / ".sandbox" / "setup_marker.json"
    marker.unlink()
    row(
        "airgapped off, no network, a proxy allowed",
        restricted,
        level("off") | through_first,
        proxy,
        "CodexSandboxOffline",
    )
    print(f"ports left open: {json.loads(marker.read_text(encoding='utf-8')).get('proxy_ports')}")
    row("airgapped on after that setup", sandboxed, level("on"), set(), "CodexSandboxOffline")
    row("the user's own programs, again", probe, base_env, everything, "")

    # The other way in: a turn whose model asks for the command.
    stub_port = 8799
    line = subprocess.list2cmdline(probe)
    stub = subprocess.Popen(
        [
            sys.executable,
            str(STUB),
            str(stub_port),
            "--shell-call",
            line,
            "--record",
            str(top / "asked.jsonl"),
        ]
    )
    try:
        time.sleep(4)
        env = level("on") | {"DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{stub_port}"}
        row(
            "ragon exec, airgapped on",
            [ragon, "exec", "--skip-git-repo-check", "run it"],
            env,
            set(),
            "",
        )
        asked = (top / "asked.jsonl").read_text(encoding="utf-8", errors="replace")
        ran = "codexsandboxoffline" in asked.lower()
        print(f"{'ok  ' if ran else 'FAIL'} ragon exec ran the command as the offline account")
        if not ran:
            wrong.append("ragon exec did not run the command")
    finally:
        stub.kill()

    # Without a finished setup and without its helper no command starts.
    marker.unlink(missing_ok=True)
    bare = top / "bare"
    shutil.copytree(binaries, bare, ignore=shutil.ignore_patterns("codex-windows-sandbox-setup*"))
    bare_command = [str(bare / "ragon.exe"), *sandboxed[1:]]
    code, text, seen = run(bare_command, level("on"))
    # Refused for this reason: any other failure would say nothing about a missing setup.
    refused = code != 0 and not seen and "orchestrator_helper_launch_failed" in text
    print(
        f"{'ok  ' if refused else 'FAIL'} the setup cannot run: exit {code}, {len(seen)} arrived: {text[-300:]}"
    )
    if not refused:
        wrong.append("the setup cannot run")

    state = top / "wfp.xml"
    subprocess.run(
        ["netsh", "wfp", "show", "filters", f"file={state}"], capture_output=True, check=False
    )
    text = state.read_text(encoding="utf-8", errors="replace") if state.is_file() else ""
    for name in ("ragon_wfp_loopback_v4", "ragon_wfp_loopback_v6"):
        print(f"{name} is listed by Windows: {name in text}")
        if name not in text:
            wrong.append(f"{name} is not listed")
    print(f"files: {top}")
    print("RESULT:", "PASS" if not wrong else f"FAIL: {', '.join(wrong)}")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main())
