#!/usr/bin/env python3
"""Drive the automated phone gate checks (Android emulator Chrome + WebKit iPhone profile).

Runs from the coordinator/QA host over SSH:
  1. Stages an isolated scratch `ragon web serve --lan` on each target node (`--node label=host`),
     creating a per-run test account on the primary (`--account-host`), minting a pairing link via
     `ragon web pair` (no camera), and tearing everything down on exit.
  2. Drives the desktop's headless Android emulator Chrome (over adb + DevTools port) and
     Playwright WebKit (`iPhone 14` device profile) through `phone_browser_drive.mjs` inside a
     low-priority resource-bounded scope:
       - probes `<node>.local` by name and records the exact result,
       - opens the node's web address by LAN address (verifies 401 unpaired),
       - pairs via the handed-over pairing link,
       - signs in on `/signin` with the per-run test account,
       - runs one Ask turn and checks the answer arrives,
       - unpairs via `ragon web revoke` on the node and checks the phone loses access (401),
       - removes the per-run test account and checks it is gone from `node user list`.
  3. Checks commits since the last recorded real-phone check against `PAIRING_AND_DISCOVERY_PATHS`:
     whenever any pairing or name-discovery path changed, the result line appends
     `real phone needed (<paths>)` so the gate ledger shows it.

No hostnames, usernames, IP addresses, or home paths live in this script; all hosts are passed at
run time by CLI flags or systemd user unit arguments.
"""

from __future__ import annotations

import argparse
import base64
import datetime
import json
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable, Final

DRIVER_SCRIPT: Final[Path] = Path(__file__).with_name("phone_browser_drive.mjs")
DEFAULT_REPORTS: Final[Path] = Path.home() / ".local" / "state" / "dreamference" / "qa" / "phone"
INBOX_BIN: Final[Path] = Path.home() / ".local" / "bin" / "coord-inbox"

ASK_PROMPT: Final[str] = "Reply with one word only: PHONEOK"
ASK_EXPECT: Final[str] = "PHONEOK"

# Paths whose modification requires a real Wi-Fi phone re-check (owner ruling 2026-12-15).
PAIRING_AND_DISCOVERY_PATHS: Final[tuple[str, ...]] = (
    "ragon-rs/web/src/qr.rs",
    "ragon-rs/web/src/devices.rs",
    "ragon-rs/web/src/auth.rs",
    "ragon-rs/web/src/cli.rs",
    "ragon-rs/web/src/server.rs",
    "ragon-rs/web/static/pair.html",
    "ragon-rs/web/static/pair.js",
    "ragon-rs/web/static/devices.js",
    "ragon-rs/node-locator/",
    "ragon-web-rs/src/node_locator.rs",
    "ragon-rs/src/auth/commands.rs",
    "ragon-rs/chat/src/bindings.rs",
    "dreamference/node/node_advertiser.py",
    "dreamference/node/node_browser.py",
    "dreamference/node/node_service_file.py",
    "dreamference/node/node_pairing.py",
    "dreamference/node/join_code.py",
    "dreamference/accounts/accounts_bindings.py",
)

MASKS: Final[tuple[tuple[re.Pattern[str], str], ...]] = (
    (re.compile(r"(?i)(bearer\s+)\S+"), r"\1***"),
    (re.compile(r"sk-ragon-[A-Za-z0-9_\-]+"), "sk-ragon-***"),
    (re.compile(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+(\.[A-Za-z0-9_\-]*)?"), "eyJ***"),
    (re.compile(r"([?&]code=)[0-9A-Za-z]{8,64}\b"), r"\1********"),
    (
        re.compile(
            r'(?i)("?(?:access_token|refresh_token|id_token|password|pairLink|ownerLoginUrl)"?\s*[:=]\s*"?)[^"\s,}]+'
        ),
        r"\1***",
    ),
)

# Remote Python helper run on the node to discover LAN IP / hostname, optionally forward
# 127.0.0.1:18100 to the primary's HTTPS gate when the node has no local accounts service (macOS),
# and start an isolated scratch `ragon web serve --lan`.
NODE_HELPER_PY: Final[str] = r"""
import errno
import http.server
import json
import os
import pathlib
import re
import signal
import socket
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request

def pick_free_port(start=3140, end=3199):
    for port in range(start, end):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                sock.bind(("0.0.0.0", port))
                return port
            except OSError:
                continue
    raise RuntimeError("no free web port")

def port_open(host, port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(1.0)
        return sock.connect_ex((host, port)) == 0

def lan_ipv4():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.connect(("224.0.0.251", 5353))
        ip = sock.getsockname()[0]
        if ip and not ip.startswith("127."):
            return ip
    raise RuntimeError("could not determine LAN IPv4")

def local_label():
    if sys.platform == "darwin" and pathlib.Path("/usr/sbin/scutil").exists():
        proc = subprocess.run(
            ["/usr/sbin/scutil", "--get", "LocalHostName"],
            capture_output=True, text=True, check=False
        )
        if proc.returncode == 0 and proc.stdout.strip():
            return proc.stdout.strip().lower().removesuffix(".local")
    host = socket.gethostname().strip().lower().split(".")[0]
    return host

def find_ragon(override=""):
    if override:
        p = pathlib.Path(override).expanduser()
        if p.is_file() and os.access(p, os.X_OK):
            return str(p)
        raise RuntimeError(f"override ragon binary not executable: {override}")
    candidates = [
        pathlib.Path.home() / ".local" / "bin" / "ragon",
        pathlib.Path("/usr/local/lib/ragon/bin/ragon"),
    ]
    for path in candidates:
        if path.is_file() and os.access(path, os.X_OK):
            return str(path)
    raise RuntimeError("ragon binary not found on node")

def serve_accounts_proxy(run_dir):
    cfg = json.loads((pathlib.Path(run_dir) / "proxy.json").read_text())
    primary_url = cfg["primary_url"].rstrip("/")
    ca_file = cfg["ca_file"]
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.load_verify_locations(cafile=ca_file)
    ctx.check_hostname = False

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.0"
        def log_message(self, fmt, *args):
            return
        def do_request(self):
            length = int(self.headers.get("Content-Length") or "0")
            body = self.rfile.read(length) if length > 0 else None
            fwd_headers = {}
            for key in ("Content-Type", "Accept", "Authorization"):
                val = self.headers.get(key)
                if val:
                    fwd_headers[key] = val
            req = urllib.request.Request(
                primary_url + self.path,
                data=body,
                headers=fwd_headers,
                method=self.command,
            )
            try:
                with urllib.request.urlopen(req, timeout=15, context=ctx) as resp:
                    status, raw = resp.status, resp.read()
                    ctype = resp.headers.get("Content-Type", "application/json")
            except urllib.error.HTTPError as err:
                status, raw = err.code, err.read()
                ctype = err.headers.get("Content-Type", "application/json")
            except Exception as exc:
                raw = json.dumps({"error": "server_error", "error_description": str(exc)}).encode()
                status, ctype = 502, "application/json"
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
        do_GET = do_request
        do_POST = do_request
        do_DELETE = do_request

    server = http.server.HTTPServer(("127.0.0.1", 18100), Handler)
    server.serve_forever()

def stage(run_dir, primary_url="", ragon_override=""):
    root = pathlib.Path(run_dir)
    home = root / "h"
    codex_home = home / ".ragon"
    runtime_dir = root / "r"
    cfg_dir = home / ".config" / "dreamference"
    remote_dir = cfg_dir / "remote"
    bin_dir = home / ".local" / "bin"
    for d in (home, codex_home, runtime_dir, cfg_dir, remote_dir, bin_dir):
        d.mkdir(parents=True, exist_ok=True)
        d.chmod(0o700)
    (cfg_dir / "node-advertise.json").write_text('{"advertise": true, "web": true}\n')
    (remote_dir / "remote.json").write_text(
        '{"node_peer": true, "overlay_name": "ragon-qa.overlay.invalid"}\n'
    )
    stub_admin = bin_dir / "ragon-admin"
    stub_admin.write_text(
        "#!/usr/bin/env python3\n"
        "import json, pathlib, sys\n"
        "if sys.argv[1:4] != ['remote', 'code', '--bundle-file']:\n"
        "    raise SystemExit(2)\n"
        "pathlib.Path(sys.argv[4]).write_text(json.dumps({\n"
        "    'management_url': 'https://ragon-qa.overlay.invalid:443',\n"
        "    'setup_key': 'QA-SETUP-KEY',\n"
        "    'overlay_name': 'ragon-qa.overlay.invalid',\n"
        "}))\n"
    )
    stub_admin.chmod(0o755)

    proxy_pid = 0
    if not port_open("127.0.0.1", 18100) and primary_url:
        ca_path = root / "ca.pem"
        (root / "proxy.json").write_text(json.dumps({
            "primary_url": primary_url,
            "ca_file": str(ca_path),
        }))
        proc = subprocess.Popen(
            [sys.executable, str(root / "helper.py"), "proxy", run_dir],
            stdin=subprocess.DEVNULL,
            stdout=open(root / "proxy.log", "w"),
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        proxy_pid = proc.pid
        for _ in range(30):
            if port_open("127.0.0.1", 18100):
                break
            time.sleep(0.2)

    ragon = find_ragon(ragon_override)
    port = pick_free_port()
    env = {
        k: v for k, v in os.environ.items()
        if not k.startswith(("XDG_", "CODEX_", "DREAMFERENCE_", "RAGON_"))
    }
    ragon_dir = str(pathlib.Path(ragon).parent)
    env.update({
        "HOME": str(home),
        "CODEX_HOME": str(codex_home),
        "XDG_RUNTIME_DIR": str(runtime_dir),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "XDG_STATE_HOME": str(home / ".local" / "state"),
        "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:8000",
        "PATH": ragon_dir + os.pathsep + env.get("PATH", ""),
    })
    web_proc = subprocess.Popen(
        [ragon, "web", "serve", "--lan", "--port", str(port)],
        stdin=subprocess.DEVNULL,
        stdout=open(root / "web.log", "w"),
        stderr=subprocess.STDOUT,
        env=env,
        start_new_session=True,
    )
    ready = False
    for _ in range(50):
        if port_open("127.0.0.1", port):
            ready = True
            break
        time.sleep(0.2)
    if not ready:
        raise RuntimeError(f"ragon web serve did not listen on {port}")
    version = subprocess.run(
        [ragon, "--version"], capture_output=True, text=True, check=False
    ).stdout.strip().splitlines()[-1]
    state = {
        "web_pid": web_proc.pid,
        "proxy_pid": proxy_pid,
        "port": port,
        "lan_ip": lan_ipv4(),
        "local_name": f"{local_label()}.local",
        "ragon": ragon,
        "ragon_version": version,
    }
    (root / "state.json").write_text(json.dumps(state))
    print(json.dumps(state))

def mint_pair(run_dir):
    root = pathlib.Path(run_dir)
    state = json.loads((root / "state.json").read_text())
    home = root / "h"
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["CODEX_HOME"] = str(home / ".ragon")
    proc = subprocess.run(
        [state["ragon"], "web", "pair"],
        capture_output=True, text=True, env=env, check=True
    )
    match = re.search(r"Pairing code:\s*(\d{4})\s*(\d{4})", proc.stdout)
    if not match:
        raise RuntimeError(f"could not parse pairing code from: {proc.stdout}")
    code = match.group(1) + match.group(2)
    print(json.dumps({"code": code}))

def mint_owner_login(run_dir):
    root = pathlib.Path(run_dir)
    state = json.loads((root / "state.json").read_text())
    home = root / "h"
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["CODEX_HOME"] = str(home / ".ragon")
    proc = subprocess.run(
        [state["ragon"], "web", "open", "--print-url"],
        capture_output=True, text=True, env=env, check=True
    )
    match = re.search(r"[?&]code=([0-9A-Za-z]+)", proc.stdout)
    if not match:
        raise RuntimeError(f"could not parse login code from: {proc.stdout}")
    print(json.dumps({"code": match.group(1)}))

def revoke_all(run_dir):
    root = pathlib.Path(run_dir)
    state = json.loads((root / "state.json").read_text())
    home = root / "h"
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["CODEX_HOME"] = str(home / ".ragon")
    proc = subprocess.run(
        [state["ragon"], "web", "devices"],
        capture_output=True, text=True, env=env, check=True
    )
    revoked = []
    for line in proc.stdout.splitlines():
        parts = line.strip().split()
        if parts and re.fullmatch(r"[0-9a-f]{8,64}", parts[0]):
            dev_id = parts[0]
            subprocess.run(
                [state["ragon"], "web", "revoke", dev_id],
                capture_output=True, text=True, env=env, check=True
            )
            revoked.append(dev_id)
    print(json.dumps({"revoked": revoked}))

def teardown(run_dir):
    root = pathlib.Path(run_dir)
    if (root / "state.json").exists():
        state = json.loads((root / "state.json").read_text())
        for key in ("web_pid", "proxy_pid"):
            pid = int(state.get(key) or 0)
            if pid > 0:
                try:
                    os.killpg(pid, signal.SIGTERM)
                except OSError:
                    try:
                        os.kill(pid, signal.SIGTERM)
                    except OSError:
                        pass
        time.sleep(0.5)
    subprocess.run(["rm", "-rf", str(root)], check=False)

if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "proxy":
        serve_accounts_proxy(sys.argv[2])
    elif cmd == "stage":
        stage(
            sys.argv[2],
            sys.argv[3] if len(sys.argv) > 3 else "",
            sys.argv[4] if len(sys.argv) > 4 else "",
        )
    elif cmd == "pair":
        mint_pair(sys.argv[2])
    elif cmd == "owner_login":
        mint_owner_login(sys.argv[2])
    elif cmd == "revoke":
        revoke_all(sys.argv[2])
    elif cmd == "teardown":
        teardown(sys.argv[2])
"""

# Helper run on the primary accounts host to add/remove an ephemeral test user via a local PTY
# so passwords travel only on stdin and never appear in argv.
ACCOUNT_PTY_PY: Final[str] = r"""
import os
import pty
import select
import subprocess
import sys
import time

username = sys.argv[1]
password = sys.stdin.readline().rstrip("\r\n")
pid, master = pty.fork()
if pid == 0:
    os.execvp("ragon-admin", ["ragon-admin", "node", "user", "add", username])
prompts_answered = 0
output = bytearray()
deadline = time.monotonic() + 30.0
while time.monotonic() < deadline:
    rlist, _, _ = select.select([master], [], [], 0.2)
    if rlist:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        output.extend(chunk)
        text = output.decode("utf-8", errors="replace")
        if prompts_answered == 0 and "Password" in text:
            os.write(master, (password + "\n").encode())
            prompts_answered = 1
        elif prompts_answered == 1 and "Again:" in text:
            os.write(master, (password + "\n").encode())
            prompts_answered = 2
    wpid, status = os.waitpid(pid, os.WNOHANG)
    if wpid == pid:
        os.close(master)
        sys.stdout.write(output.decode("utf-8", errors="replace"))
        sys.exit(os.waitstatus_to_exitcode(status))
os.close(master)
_, status = os.waitpid(pid, 0)
sys.stdout.write(output.decode("utf-8", errors="replace"))
sys.exit(os.waitstatus_to_exitcode(status))
"""


def mask(text: str) -> str:
    """Mask bearer tokens, API keys, JWTs, passwords, and pairing codes."""
    out = text
    for pattern, repl in MASKS:
        out = pattern.sub(repl, out)
    return out


def matches_pairing_or_discovery(changed_path: str) -> bool:
    """Return True when `changed_path` touches pairing or name-discovery code."""
    norm = changed_path.strip().lstrip("./")
    for entry in PAIRING_AND_DISCOVERY_PATHS:
        if entry.endswith("/"):
            if norm.startswith(entry):
                return True
        elif norm == entry:
            return True
    return False


def detect_pairing_or_discovery_changes(
    repo: Path,
    since_commit: str | None,
    head_ref: str = "HEAD",
) -> list[str]:
    """Return sorted pairing/discovery paths changed in `since_commit..head_ref`."""
    if not since_commit:
        return []
    proc = subprocess.run(
        ["git", "-C", str(repo), "diff", "--name-only", f"{since_commit}..{head_ref}"],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return ["<since-commit-unresolved>"]
    return sorted(
        {
            line.strip()
            for line in proc.stdout.splitlines()
            if line.strip() and matches_pairing_or_discovery(line)
        }
    )


def format_result_line(
    results: list[dict[str, Any]],
    touched_paths: list[str],
) -> str:
    """Build the single-line summary written to stdout, reports, and gate ledgers."""
    parts: list[str] = []
    all_ok = bool(results)
    for item in results:
        ok = bool(item.get("ok"))
        all_ok = all_ok and ok
        by_addr = "pass" if ok else "FAIL"
        by_name_obj = item.get("byName") or {}
        by_name = (
            "pass(200)"
            if by_name_obj.get("ok")
            else f"fail({by_name_obj.get('detail', 'unreachable')})"
        )
        parts.append(f"{item['node']}/{item['engine']}:by-addr={by_addr},by-name={by_name}")
    verdict = "PASS" if all_ok else "FAIL"
    real_note = (
        f"; real phone needed ({', '.join(touched_paths)})"
        if touched_paths
        else "; emulator sufficient (no pairing/discovery diff)"
    )
    return f"PHONE-QA {verdict}: " + "; ".join(parts) + real_note


def render_units(
    script_path: Path,
    desktop: str,
    nodes: list[str],
    account_host: str | None,
    ledgers: list[str],
) -> str:
    """Render `ragon-phone-qa.service` and `ragon-phone-qa.timer` user unit contents."""
    cmd = [sys.executable, str(script_path), "--desktop", desktop, "--notify"]
    if account_host:
        cmd += ["--account-host", account_host]
    for node in nodes:
        cmd += ["--node", node]
    for ledger in ledgers:
        cmd += ["--ledger", ledger]
    exec_line = " ".join(shlex.quote(part) for part in cmd)
    return (
        "# ~/.config/systemd/user/ragon-phone-qa.service\n"
        "[Unit]\n"
        "Description=Daily phone-emulator (Android Chrome + WebKit iPhone) gate check\n"
        "After=network-online.target\n\n"
        "[Service]\n"
        "Type=oneshot\n"
        "Slice=mightling-batch.slice\n"
        "Nice=10\n"
        "TimeoutStartSec=45min\n"
        f"ExecStart={exec_line}\n\n"
        "# ~/.config/systemd/user/ragon-phone-qa.timer\n"
        "[Unit]\n"
        "Description=Daily phone-emulator gate check against Mac and DGX Spark nodes\n\n"
        "[Timer]\n"
        "OnCalendar=*-*-* 07:45:00 UTC\n"
        "Persistent=true\n\n"
        "[Install]\n"
        "WantedBy=timers.target\n"
    )


# A Windows node (`--windows-node LABEL`) has no bash and no python of its own: the scratch
# `ragon web serve --lan` is staged by PowerShell (WIN_SERVE_PS mirrors NODE_HELPER_PY's stage()),
# inside ONE long-lived ssh session that also forwards the driving host's accounts service to the
# node's 127.0.0.1:18100 (`ssh -R`; a Windows node runs no accounts service). Windows OpenSSH ends a
# session's processes with the session, so the scratch server lives exactly as long as that session.
WIN_RAGON_CANDIDATES: Final[tuple[str, ...]] = (
    r"$env:ProgramFiles\Ragon\current\bin\ragon.exe",
    r"$env:LOCALAPPDATA\Programs\Ragon\bin\ragon.exe",
)

WIN_PRELUDE_PS: Final[str] = r"""
$ProgressPreference = 'SilentlyContinue'
# Continue: PowerShell 5.1 turns a native command's stderr line into a terminating error under Stop.
$ErrorActionPreference = 'Continue'
$root = Join-Path $env:TEMP '__RUN__'
$ragon = '__RAGON__'
if (-not $ragon) { $ragon = (@(__CANDIDATES__) | ? { Test-Path $_ } | Select-Object -First 1) }
if (-not $ragon -or -not (Test-Path $ragon)) { [Console]::Error.WriteLine('ragon.exe not found on node'); exit 2 }
$home2 = Join-Path $root 'h'
"""

WIN_SERVE_PS: Final[str] = (
    WIN_PRELUDE_PS
    + r"""
if (Test-Path $root) { Remove-Item -Recurse -Force $root }
$codex = Join-Path $home2 '.ragon'
$cfg = Join-Path $home2 '.config\dreamference'
New-Item -ItemType Directory -Force -Path $codex, $cfg | Out-Null
Set-Content -Path (Join-Path $cfg 'node-advertise.json') -Value '{"advertise": true, "web": true}' -Encoding ascii
Get-ChildItem env: | ? { $_.Name -match '^(XDG_|CODEX_|DREAMFERENCE_|RAGON_)' } | % { Remove-Item ('env:' + $_.Name) }
$env:HOME = $home2; $env:USERPROFILE = $home2; $env:CODEX_HOME = $codex
$env:DREAMFERENCE_VLLM_HOST = 'http://127.0.0.1:8000'
$env:PATH = (Split-Path $ragon) + ';' + $env:PATH
$used = (Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue).LocalPort
$port = (__PORTS__ | ? { $used -notcontains $_ } | Select-Object -First 1)
if (-not $port) { [Console]::Error.WriteLine('no free web port on the node'); exit 3 }
$p = Start-Process -FilePath $ragon -ArgumentList @('web', 'serve', '--lan', '--port', "$port") -WorkingDirectory $root `
     -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $root 'web.out') -RedirectStandardError (Join-Path $root 'web.err')
$ready = $false
for ($i = 0; $i -lt 240; $i++) {
  if ($p.HasExited) { break }
  if (Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction SilentlyContinue) { $ready = $true; break }
  Start-Sleep -Milliseconds 500
}
if (-not $ready) { [Console]::Error.WriteLine("ragon web serve did not listen on $($port): " + (Get-Content (Join-Path $root 'web.err') -Tail 5 -ErrorAction SilentlyContinue)); exit 3 }
$ip = Get-NetIPConfiguration | ? { $_.IPv4DefaultGateway -and $_.NetAdapter.Status -eq 'Up' } | % { $_.IPv4Address.IPAddress } | Select-Object -First 1
if (__OPEN_PORT__) {
  New-NetFirewallRule -Name '__RUN__' -DisplayName "phone QA scratch web (TCP $port)" -Direction Inbound -Protocol TCP -LocalPort $port -Action Allow -Profile Private | Out-Null
}
$state = [ordered]@{ web_pid = $p.Id; proxy_pid = 0; port = $port; lan_ip = "$ip"; local_name = ($env:COMPUTERNAME.ToLower() + '.local');
  ragon = $ragon; ragon_version = "$(& $ragon --version 2>$null | Select-Object -Last 1)" }
Write-Output ('STATE ' + ($state | ConvertTo-Json -Compress))
$stop = Join-Path $root 'stop'
$deadline = (Get-Date).AddMinutes(40)
while (-not (Test-Path $stop) -and (Get-Date) -lt $deadline -and -not $p.HasExited) { Start-Sleep -Seconds 1 }
if (-not $p.HasExited) { & taskkill.exe /PID $p.Id /T /F | Out-Null }
Write-Output 'STOPPED'
"""
)

WIN_WEBCMD_PS: Final[str] = (
    WIN_PRELUDE_PS
    + r"""
$env:HOME = $home2; $env:USERPROFILE = $home2; $env:CODEX_HOME = (Join-Path $home2 '.ragon')
if ('__MODE__' -eq 'pair') {
  $out = (& $ragon web pair 2>&1 | Out-String)
  if ($out -match 'Pairing code:\s*(\d{4})\s*(\d{4})') { Write-Output (@{ code = $Matches[1] + $Matches[2] } | ConvertTo-Json -Compress) }
  else { [Console]::Error.WriteLine("could not parse pairing code from: $out"); exit 1 }
} elseif ('__MODE__' -eq 'owner_login') {
  $out = (& $ragon web open --print-url 2>&1 | Out-String)
  if ($out -match '[?&]code=([0-9A-Za-z]+)') { Write-Output (@{ code = $Matches[1] } | ConvertTo-Json -Compress) }
  else { [Console]::Error.WriteLine("could not parse login code from: $out"); exit 1 }
} elseif ('__MODE__' -eq 'revoke') {
  $rev = @()
  foreach ($line in (& $ragon web devices 2>&1)) {
    $parts = ("$line".Trim() -split '\s+')
    if ($parts[0] -match '^[0-9a-f]{8,64}$') { & $ragon web revoke $parts[0] | Out-Null; if ($LASTEXITCODE -ne 0) { exit 1 }; $rev += $parts[0] }
  }
  Write-Output (@{ revoked = $rev } | ConvertTo-Json -Compress)
} elseif ('__MODE__' -eq 'stop') {
  New-Item -ItemType File -Force -Path (Join-Path $root 'stop') | Out-Null
} else {
  Remove-NetFirewallRule -Name '__RUN__' -ErrorAction SilentlyContinue
  for ($i = 0; $i -lt 20 -and (Test-Path $root); $i++) { Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500 }
  Write-Output (@{ removed = -not (Test-Path $root) } | ConvertTo-Json -Compress)
}
"""
)


def win_script(template: str, run_name: str, ragon_bin: str, **extra: str) -> str:
    """Fills a Windows PowerShell template for one run."""
    candidates = ", ".join(f'"{c}"' for c in WIN_RAGON_CANDIDATES)
    text = template.replace("__RUN__", run_name).replace("__RAGON__", ragon_bin.replace("'", "''"))
    text = text.replace("__CANDIDATES__", candidates)
    for key, value in extra.items():
        text = text.replace(f"__{key}__", value)
    return text


def win_ssh_argv(host: str, script: str, forward_accounts: bool = False) -> list[str]:
    """`ssh host powershell -EncodedCommand ...` (no quoting through cmd or PowerShell)."""
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    argv = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
    if forward_accounts:
        argv += [
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=30",
            "-R",
            "127.0.0.1:18100:127.0.0.1:18100",
        ]
    return argv + [host, f"powershell -NoProfile -NonInteractive -EncodedCommand {encoded}"]


def win_run(host: str, script: str, timeout: int = 60) -> subprocess.CompletedProcess[str]:
    """Runs one PowerShell script on a Windows node."""
    return subprocess.run(
        win_ssh_argv(host, script), capture_output=True, text=True, timeout=timeout, check=False
    )


def ssh_run(
    host: str,
    remote_cmd: str,
    stdin_text: str | None = None,
    timeout: int = 120,
) -> subprocess.CompletedProcess[str]:
    """Run `remote_cmd` inside `bash -lc` on `host` (or locally if `host == 'local'`)."""
    argv = (
        ["bash", "-lc", remote_cmd]
        if host == "local"
        else [
            "ssh",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            host,
            f"bash -lc {shlex.quote(remote_cmd)}",
        ]
    )
    return subprocess.run(
        argv,
        input=stdin_text,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )


def primary_ca_and_url(account_host: str) -> tuple[str, str]:
    """Fetch the primary node's LAN IPv4 (`https://<ip>:8000`) and `ca.pem` over SSH."""
    code = (
        "import json, socket, ssl, urllib.request\n"
        's = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.connect(("224.0.0.251", 5353))\n'
        "ip = s.getsockname()[0]; s.close()\n"
        "ctx = ssl._create_unverified_context()\n"
        'u = "https://127.0.0.1:8000/ragon/v1/ca.pem"\n'
        "ca = urllib.request.urlopen(u, context=ctx, timeout=10).read().decode()\n"
        'print(json.dumps({"url": f"https://{ip}:8000", "ca": ca}))\n'
    )
    proc = ssh_run(account_host, f"python3 -c {shlex.quote(code)}", timeout=30)
    if proc.returncode != 0:
        raise RuntimeError(f"could not read primary CA from {account_host}: {mask(proc.stderr)}")
    data = json.loads(proc.stdout.strip().splitlines()[-1])
    return str(data["url"]), str(data["ca"])


def create_test_account(account_host: str, username: str, password: str) -> None:
    """Create ephemeral test user `username` on `account_host`."""
    cmd = f"python3 -c {shlex.quote(ACCOUNT_PTY_PY)} {shlex.quote(username)}"
    proc = ssh_run(account_host, cmd, stdin_text=password + "\n", timeout=60)
    if proc.returncode != 0:
        raise RuntimeError(
            f"failed creating test account {username} on {account_host}: "
            f"{mask(proc.stdout + proc.stderr)}"
        )


def remove_test_account(account_host: str, username: str) -> None:
    """Remove ephemeral test user `username` and verify removal from `user list`."""
    proc = ssh_run(
        account_host,
        f"ragon-admin node user remove {shlex.quote(username)} && ragon-admin node user list",
        timeout=60,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"failed removing test account {username}: {mask(proc.stdout + proc.stderr)}"
        )
    for line in proc.stdout.splitlines():
        if line.split("\t", 1)[0].strip() == username:
            raise RuntimeError(f"test account {username} still present after remove")


def run_browser_engine(
    desktop: str,
    node_host: str,
    run_dir: str,
    node_label: str,
    engine: str,
    state: dict[str, Any],
    username: str,
    password: str,
    node_call: Callable[[str], subprocess.CompletedProcess[str]] | None = None,
) -> dict[str, Any]:
    """Run one phone browser engine (`android` or `webkit`) end-to-end including unpair.

    `node_call(mode)` runs the node-side `pair` / `revoke` step (default: the POSIX helper)."""
    if node_call is None:

        def node_call(mode: str) -> subprocess.CompletedProcess[str]:
            return ssh_run(
                node_host,
                f"python3 {shlex.quote(run_dir + '/helper.py')} {mode} {shlex.quote(run_dir)}",
                timeout=30,
            )

    started = time.monotonic()
    login_proc = node_call("owner_login")
    if login_proc.returncode != 0:
        raise RuntimeError(
            f"ragon web open --print-url failed on {node_label}: {mask(login_proc.stderr)}"
        )
    login_code = json.loads(login_proc.stdout.strip().splitlines()[-1])["code"]

    port = state["port"]
    base_url = f"http://{state['lan_ip']}:{port}"
    name_pair_url = f"http://{state['local_name']}:{port}/pair"
    owner_login_url = f"{base_url}/login?code={login_code}"
    pair_link = f"{base_url}/pair"

    # Stage the driver script on the desktop host under ~/.cache/ragon-phone-emu/driver.mjs
    stage_driver = ssh_run(
        desktop,
        "mkdir -p ~/.cache/ragon-phone-emu && cat > ~/.cache/ragon-phone-emu/phone_browser_drive.mjs",
        stdin_text=DRIVER_SCRIPT.read_text(encoding="utf-8"),
        timeout=30,
    )
    if stage_driver.returncode != 0:
        raise RuntimeError(f"failed staging browser driver on {desktop}: {stage_driver.stderr}")

    remote_drive_cmd = (
        'export PATH="$HOME/.nvm/versions/node/v22.23.3/bin:$PATH"; '
        'export ANDROID_SDK_ROOT="$HOME/android-sdk"; '
        "export PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=ubuntu24.04-x64; "
        "if command -v systemd-run >/dev/null 2>&1; then "
        "  exec systemd-run --user --scope --quiet -p MemoryMax=8G -p CPUQuota=400% "
        "    nice -n 15 ionice -c 3 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        "else "
        "  exec nice -n 15 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        "fi"
    )
    argv = (
        ["bash", "-lc", remote_drive_cmd]
        if desktop == "local"
        else [
            "ssh",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            desktop,
            f"bash -lc {shlex.quote(remote_drive_cmd)}",
        ]
    )
    proc = subprocess.Popen(
        argv,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None and proc.stderr is not None
    try:
        req = {
            "cmd": "flow",
            "engine": engine,
            "baseUrl": base_url,
            "namePairUrl": name_pair_url,
            "pairLink": pair_link,
            "ownerLoginUrl": owner_login_url,
            "username": username,
            "password": password,
            "deviceName": f"qa-{node_label}-{engine}",
            "askPrompt": ASK_PROMPT,
            "expectWord": ASK_EXPECT,
        }
        proc.stdin.write(json.dumps(req) + "\n")
        proc.stdin.flush()

        first_raw = ""
        while True:
            line = proc.stdout.readline()
            if not line:
                err = proc.stderr.read()
                raise RuntimeError(
                    f"driver exited early ({node_label}/{engine}): {mask(err)[-500:]}"
                )
            line_s = line.strip()
            if line_s.startswith("{"):
                first_raw = line_s
                break
        first_msg = json.loads(first_raw)
        if first_msg.get("phase") != "ready_for_unpair":
            err = proc.stderr.read()
            raise RuntimeError(
                f"{node_label}/{engine} failed before unpair: "
                f"{mask(json.dumps(first_msg) + ' ' + err)[-600:]}"
            )

        # Verify browser /devices/revoke already removed the paired device on the node (or revoke via CLI fallback).
        rev_proc = node_call("revoke")
        if rev_proc.returncode != 0:
            raise RuntimeError(f"revoke check failed on {node_label}: {mask(rev_proc.stderr)}")
        revoked = json.loads(rev_proc.stdout.strip().splitlines()[-1]).get("revoked", [])
        browser_revoked = int(first_msg.get("devicesRevokedInBrowser") or 0)
        if browser_revoked > 0:
            if revoked:
                raise RuntimeError(
                    f"browser /devices/revoke left {len(revoked)} paired device(s) on {node_label}"
                )
            revoked_count = browser_revoked
        else:
            if not revoked:
                raise RuntimeError(f"no paired device found to revoke on {node_label}")
            revoked_count = len(revoked)

        proc.stdin.write(json.dumps({"cmd": "verify_unpaired"}) + "\n")
        proc.stdin.flush()

        second_raw = ""
        while True:
            line = proc.stdout.readline()
            if not line:
                err = proc.stderr.read()
                raise RuntimeError(
                    f"driver EOF during unpair check ({node_label}/{engine}): {mask(err)[-500:]}"
                )
            line_s = line.strip()
            if line_s.startswith("{"):
                second_raw = line_s
                break
        done_msg = json.loads(second_raw)
        rc = proc.wait(timeout=30)
        if rc != 0 or not done_msg.get("ok"):
            err = proc.stderr.read()
            raise RuntimeError(
                f"{node_label}/{engine} unpair check failed: "
                f"{mask(json.dumps(done_msg) + ' ' + err)[-600:]}"
            )
        return {
            "node": node_label,
            "engine": engine,
            "ok": True,
            "seconds": round(time.monotonic() - started, 1),
            "browserVersion": done_msg.get("browserVersion", ""),
            "nodeVersion": state.get("ragon_version", ""),
            "byAddress": done_msg.get("byAddress", {"ok": True}),
            "byName": done_msg.get("byName", {}),
            "pairMethod": done_msg.get("pairMethod", "html-form"),
            "devicesMethod": done_msg.get("devicesMethod", "cli"),
            "formOriginNull403": bool(done_msg.get("formOriginNull403")),
            "answerPreview": first_msg.get("answerPreview", ""),
            "revokedDevices": revoked_count,
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def check_one_node(
    desktop: str,
    node_label: str,
    node_host: str,
    account_host: str,
    engines: list[str],
    primary_url: str,
    primary_ca: str,
    ragon_bin: str = "",
) -> list[dict[str, Any]]:
    """Run all requested phone browser engines against one node with full setup/cleanup."""
    tag = secrets.token_hex(5)
    username = f"phone-qa-{tag}"
    password = secrets.token_hex(18)
    run_dir = f"/tmp/rpe-{tag}"
    account_created = False
    staged = False
    results: list[dict[str, Any]] = []

    try:
        create_test_account(account_host, username, password)
        account_created = True

        prep = ssh_run(
            node_host,
            f"umask 077 && mkdir -p {shlex.quote(run_dir)} && cat > {shlex.quote(run_dir + '/helper.py')}",
            stdin_text=NODE_HELPER_PY,
            timeout=30,
        )
        if prep.returncode != 0:
            raise RuntimeError(f"could not stage helper on {node_label}: {mask(prep.stderr)}")
        staged = True

        if primary_ca:
            ca_put = ssh_run(
                node_host,
                f"umask 077 && cat > {shlex.quote(run_dir + '/ca.pem')}",
                stdin_text=primary_ca,
                timeout=20,
            )
            if ca_put.returncode != 0:
                raise RuntimeError(f"could not stage CA on {node_label}: {mask(ca_put.stderr)}")

        stage_cmd = (
            f"python3 {shlex.quote(run_dir + '/helper.py')} stage "
            f"{shlex.quote(run_dir)} {shlex.quote(primary_url)} {shlex.quote(ragon_bin)}"
        )
        stage_proc = ssh_run(node_host, stage_cmd, timeout=60)
        if stage_proc.returncode != 0:
            raise RuntimeError(
                f"could not start scratch ragon web on {node_label}: "
                f"{mask(stage_proc.stdout + stage_proc.stderr)}"
            )
        state = json.loads(stage_proc.stdout.strip().splitlines()[-1])

        for engine in engines:
            try:
                res = run_browser_engine(
                    desktop=desktop,
                    node_host=node_host,
                    run_dir=run_dir,
                    node_label=node_label,
                    engine=engine,
                    state=state,
                    username=username,
                    password=password,
                )
                results.append(res)
            except Exception as exc:
                results.append(
                    {
                        "node": node_label,
                        "engine": engine,
                        "ok": False,
                        "error": mask(str(exc)),
                        "byName": {"ok": False, "detail": "skipped-or-failed"},
                    }
                )
    finally:
        if staged:
            ssh_run(
                node_host,
                f"python3 {shlex.quote(run_dir + '/helper.py')} teardown {shlex.quote(run_dir)} || rm -rf {shlex.quote(run_dir)}",
                timeout=30,
            )
        if account_created:
            remove_test_account(account_host, username)

    return results


def check_one_node_windows(
    desktop: str,
    node_label: str,
    node_host: str,
    account_host: str,
    engines: list[str],
    ragon_bin: str = "",
    open_port: bool = False,
    port: int = 0,
) -> list[dict[str, Any]]:
    """`check_one_node` for a Windows node: PowerShell staging, accounts forwarded over ssh -R.

    A port the node's firewall blocks is a FAIL ("not reachable"), not something to work around,
    unless `open_port` asks for a temporary rule (named after the run, removed at teardown).
    `port` serves on that port only (3100: the one a node's own rule opens); 0 takes a free one."""
    if account_host != "local":
        raise RuntimeError("a Windows node needs --account-host local (its accounts are forwarded)")
    tag = secrets.token_hex(5)
    run_name = f"rpe-{tag}"
    username = f"phone-qa-{tag}"
    password = secrets.token_hex(18)
    results: list[dict[str, Any]] = []
    session: subprocess.Popen[str] | None = None
    account_created = False

    def node_call(mode: str) -> subprocess.CompletedProcess[str]:
        return win_run(
            node_host, win_script(WIN_WEBCMD_PS, run_name, ragon_bin, MODE=mode), timeout=60
        )

    try:
        create_test_account(account_host, username, password)
        account_created = True
        serve = win_script(
            WIN_SERVE_PS,
            run_name,
            ragon_bin,
            OPEN_PORT="$true" if open_port else "$false",
            PORTS=str(port) if port else "3140..3199",
        )
        session = subprocess.Popen(
            win_ssh_argv(node_host, serve, forward_accounts=True),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert session.stdout is not None and session.stderr is not None
        state: dict[str, Any] | None = None
        for line in session.stdout:
            if line.startswith("STATE "):
                state = json.loads(line[len("STATE ") :])
                break
        if state is None:
            raise RuntimeError(
                f"could not start scratch ragon web on {node_label}: "
                f"{mask(session.stderr.read())[-400:]}"
            )
        reach = ssh_run(
            desktop,
            f"curl -s -o /dev/null -m 8 -w '%{{http_code}}' http://{state['lan_ip']}:{state['port']}/pair",
            timeout=30,
        )
        if reach.stdout.strip() in ("", "000"):
            raise RuntimeError(
                f"{node_label}: port {state['port']} is not reachable from {desktop} "
                "(the node's firewall has no inbound rule for the web port)"
            )
        for engine in engines:
            try:
                results.append(
                    run_browser_engine(
                        desktop=desktop,
                        node_host=node_host,
                        run_dir=run_name,
                        node_label=node_label,
                        engine=engine,
                        state=state,
                        username=username,
                        password=password,
                        node_call=node_call,
                    )
                )
            except Exception as exc:
                results.append(
                    {
                        "node": node_label,
                        "engine": engine,
                        "ok": False,
                        "error": mask(str(exc)),
                        "byName": {"ok": False, "detail": "skipped-or-failed"},
                    }
                )
    finally:
        if session is not None:
            node_call("stop")
            try:
                session.wait(timeout=60)
            except subprocess.TimeoutExpired:
                session.kill()
                session.wait(timeout=10)
            node_call("teardown")
        if account_created:
            remove_test_account(account_host, username)
    return results


def append_ledger_line(ledger_path: Path, stamp: str, summary_line: str) -> None:
    """Append one dated phone-check result line to `ledger_path`."""
    ledger_path.parent.mkdir(parents=True, exist_ok=True)
    entry = f"- {stamp} {summary_line}\n"
    with ledger_path.open("a", encoding="utf-8") as handle:
        handle.write(entry)


def parse_node_spec(spec: str) -> tuple[str, str]:
    """Parse `label=host` (or `host`, using `host` as both label and SSH alias)."""
    if "=" in spec:
        label, host = spec.split("=", 1)
        if label.strip() and host.strip():
            return label.strip(), host.strip()
    clean = spec.strip()
    if not clean:
        raise ValueError("empty --node specification")
    return clean, clean


def build_parser() -> argparse.ArgumentParser:
    """Build the CLI parser."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "subcommand",
        nargs="?",
        choices=("run", "units"),
        default="run",
        help="'run' executes the checks (default); 'units' prints systemd user units",
    )
    parser.add_argument("--desktop", default="desktop", help="SSH alias of the QA desktop")
    parser.add_argument(
        "--node",
        action="append",
        default=[],
        help="Target node as label=ssh_alias (repeatable)",
    )
    parser.add_argument(
        "--account-host",
        default="local",
        help="SSH alias (or 'local') of the primary accounts node for ephemeral test users",
    )
    parser.add_argument(
        "--engines",
        default="android,webkit",
        help="Comma-separated phone engines to run (default: android,webkit)",
    )
    parser.add_argument(
        "--windows-node",
        action="append",
        default=[],
        help="Label of a --node that is a Windows node (PowerShell staging; repeatable)",
    )
    parser.add_argument(
        "--windows-open-port",
        action="store_true",
        help="Add a temporary inbound firewall rule for the scratch port on Windows nodes",
    )
    parser.add_argument(
        "--windows-port",
        type=int,
        default=0,
        help="Serve on this port on Windows nodes (3100: the node's own firewall rule opens it)",
    )
    parser.add_argument(
        "--ragon-bin",
        default="",
        help="Optional path to a branch-built ragon binary on the target node (defaults to installed ragon)",
    )
    parser.add_argument(
        "--repo",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="Repository checkout to inspect for pairing/discovery code changes",
    )
    parser.add_argument(
        "--since-commit",
        default=None,
        help="Commit SHA of the last real-phone check (overrides stamp file if given)",
    )
    parser.add_argument(
        "--real-phone-stamp",
        type=Path,
        default=None,
        help="File storing the last real-phone check commit SHA",
    )
    parser.add_argument(
        "--mark-real-phone",
        default=None,
        help="Record this commit SHA into the real-phone stamp file and exit",
    )
    parser.add_argument(
        "--report-dir",
        type=Path,
        default=DEFAULT_REPORTS,
        help="Directory for JSON and Markdown run reports",
    )
    parser.add_argument(
        "--ledger",
        action="append",
        default=[],
        help="Gate ledger file to append the one-line result to (repeatable)",
    )
    parser.add_argument(
        "--notify",
        action="store_true",
        help="Send a coordinator inbox action line if any check fails",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print planned checks and code-change status without touching any machine",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    """CLI entry point."""
    args = build_parser().parse_args(argv)
    stamp_file: Path = args.real_phone_stamp or (args.report_dir / "last-real-phone-commit")

    if args.mark_real_phone:
        stamp_file.parent.mkdir(parents=True, exist_ok=True)
        stamp_file.write_text(args.mark_real_phone.strip() + "\n", encoding="utf-8")
        print(f"Recorded real-phone check commit: {args.mark_real_phone.strip()}")
        return 0

    if args.subcommand == "units":
        sys.stdout.write(
            render_units(
                Path(__file__).resolve(),
                args.desktop,
                args.node or ["mac=mac-node", "spark=spark-node"],
                args.account_host,
                args.ledger,
            )
        )
        return 0

    engines = [e.strip() for e in args.engines.split(",") if e.strip()]
    for eng in engines:
        if eng not in ("android", "webkit"):
            sys.stderr.write(f"Unsupported engine: {eng}\n")
            return 2

    since = args.since_commit
    if not since and stamp_file.is_file():
        since = stamp_file.read_text(encoding="utf-8").strip() or None
    touched = detect_pairing_or_discovery_changes(args.repo, since)

    nodes = [parse_node_spec(item) for item in args.node]
    if not nodes:
        sys.stderr.write("At least one --node label=host is required.\n")
        return 2

    if args.dry_run:
        planned = [
            {
                "node": label,
                "engine": eng,
                "ok": True,
                "byName": {"ok": True, "detail": "dry-run"},
            }
            for label, _ in nodes
            for eng in engines
        ]
        print("DRY-RUN " + format_result_line(planned, touched))
        return 0

    try:
        primary_url, primary_ca = primary_ca_and_url(args.account_host)
    except Exception as exc:
        sys.stderr.write(f"blocked: {mask(str(exc))}\n")
        return 3

    all_results: list[dict[str, Any]] = []
    for label, host in nodes:
        try:
            if label in args.windows_node:
                all_results.extend(
                    check_one_node_windows(
                        desktop=args.desktop,
                        node_label=label,
                        node_host=host,
                        account_host=args.account_host,
                        engines=engines,
                        ragon_bin=args.ragon_bin,
                        open_port=args.windows_open_port,
                        port=args.windows_port,
                    )
                )
                continue
            node_res = check_one_node(
                desktop=args.desktop,
                node_label=label,
                node_host=host,
                account_host=args.account_host,
                engines=engines,
                primary_url=primary_url,
                primary_ca=primary_ca,
                ragon_bin=args.ragon_bin,
            )
            all_results.extend(node_res)
        except Exception as exc:
            for eng in engines:
                all_results.append(
                    {
                        "node": label,
                        "engine": eng,
                        "ok": False,
                        "error": mask(str(exc)),
                        "byName": {"ok": False, "detail": "stage-failed"},
                    }
                )

    now = datetime.datetime.now(datetime.timezone.utc)
    iso_stamp = now.strftime("%Y-%m-%dT%H:%M:%SZ")
    day_stamp = now.strftime("%Y-%m-%d")
    summary = format_result_line(all_results, touched)

    args.report_dir.mkdir(parents=True, exist_ok=True)
    report_payload = {
        "timestamp": iso_stamp,
        "summary": summary,
        "sinceCommit": since,
        "pairingOrDiscoveryTouched": touched,
        "realPhoneNeeded": bool(touched),
        "results": all_results,
    }
    json_text = json.dumps(report_payload, indent=2) + "\n"
    (args.report_dir / f"{day_stamp}.json").write_text(json_text, encoding="utf-8")
    (args.report_dir / "latest.json").write_text(json_text, encoding="utf-8")

    md_lines = [
        f"# Phone Emulator Gate Report ({iso_stamp})",
        "",
        f"`{summary}`",
        "",
        "What the Android emulator does NOT prove: link-local Wi-Fi mDNS (`.local`) name",
        "resolution on a physical phone, because QEMU SLIRP isolates the guest on `10.0.2.0/24`",
        "behind a virtual NAT/DNS forwarder rather than bridging multicast `224.0.0.251:5353`.",
        "",
        "| Node | Engine | By address | By `.local` name | Seconds | Browser |",
        "|---|---|---|---|---|---|",
    ]
    for item in all_results:
        by_addr = "PASS" if item.get("ok") else f"FAIL ({item.get('error', '')[:80]})"
        bn = item.get("byName") or {}
        by_name = "PASS (200)" if bn.get("ok") else f"FAIL ({bn.get('detail', 'n/a')})"
        md_lines.append(
            f"| {item['node']} | {item['engine']} | {by_addr} | {by_name} | "
            f"{item.get('seconds', '-')} | {item.get('browserVersion', '-')} |"
        )
    md_text = "\n".join(md_lines) + "\n"
    (args.report_dir / f"{day_stamp}.md").write_text(md_text, encoding="utf-8")
    (args.report_dir / "latest.md").write_text(md_text, encoding="utf-8")

    for ledger in args.ledger:
        append_ledger_line(Path(ledger), iso_stamp, summary)

    all_ok = all(bool(r.get("ok")) for r in all_results)
    if not all_ok and args.notify and shutil.which(str(INBOX_BIN)):
        subprocess.run(
            [str(INBOX_BIN), "add", "--action", f"phone-qa FAILED: {summary}"],
            check=False,
        )

    print(summary)
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main())
