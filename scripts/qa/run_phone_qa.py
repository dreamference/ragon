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
import hashlib
import ipaddress
import json
import re
import secrets
import select
import shlex
import shutil
import subprocess
import sys
import time
import urllib.parse
from collections.abc import Callable
from contextlib import suppress
from pathlib import Path
from typing import Any, Final

from cryptography import x509
from cryptography.hazmat.primitives import serialization

DRIVER_SCRIPT: Final[Path] = Path(__file__).with_name("phone_browser_drive.mjs")
DEFAULT_REPORTS: Final[Path] = Path.home() / ".local" / "state" / "dreamference" / "qa" / "phone"
DEFAULT_OVERLAY_REPORTS: Final[Path] = DEFAULT_REPORTS / "overlay"
DEFAULT_OVERLAY_AUTH_STAMP: Final[Path] = (
    Path.home() / ".config" / "dreamference" / "qa" / "phone-overlay-staging-authorised"
)
INBOX_BIN: Final[Path] = Path.home() / ".local" / "bin" / "coord-inbox"

OVERLAY_SCHEDULE_ENABLED_BY_DEFAULT: Final[bool] = False
OVERLAY_SCHEDULE_AUTHORISED_MARKER: Final[str] = "authorised-staging-overlay-qa"
OVERLAY_SERVICE_NAME: Final[str] = "ragon-phone-overlay-qa.service"
OVERLAY_TIMER_NAME: Final[str] = "ragon-phone-overlay-qa.timer"
DEFAULT_OVERLAY_WEB_PORT: Final[int] = 3140
NETBIRD_PACKAGE: Final[str] = "io.netbird.client"
STAGING_ISSUER_RE: Final[re.Pattern[str]] = re.compile(
    r"(staging|fake le|pretend pear)",
    re.IGNORECASE,
)
HEX64_RE: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{64}$")
VERSION_RE: Final[re.Pattern[str]] = re.compile(r"^\d+\.\d+")
OVERLAY_CGNAT: Final[ipaddress.IPv4Network] = ipaddress.IPv4Network("100.64.0.0/10")
IPHONE_UNCONFIRMED_DETAIL: Final[str] = (
    "iOS profile CA full-trust flow requires a physical iPhone and stays unconfirmed"
)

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
    "dreamference/node/pairing_requests.py",
    "dreamference/accounts/accounts_bindings.py",
)

MASKS: Final[tuple[tuple[re.Pattern[str], str], ...]] = (
    (re.compile(r"(?i)(bearer\s+)\S+"), r"\1***"),
    (re.compile(r"sk-ragon-[A-Za-z0-9_\-]+"), "sk-ragon-***"),
    (re.compile(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+(\.[A-Za-z0-9_\-]*)?"), "eyJ***"),
    (re.compile(r"([?&]code=)[0-9A-Za-z]{8,64}\b"), r"\1********"),
    (
        re.compile(
            r'(?i)("?(?:access_token|refresh_token|id_token|password|pairLink|ownerLoginUrl|setup_key|setupKey)"?\s*[:=]\s*"?)[^"\s,}]+'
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


def x509_der_sha256(pem_text: str) -> str:
    """Return the canonical lowercase SHA-256 hex digest of the first PEM X.509 certificate's DER."""
    match = re.search(
        r"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----",
        pem_text,
        re.DOTALL,
    )
    if not match:
        return ""
    cert = x509.load_pem_x509_certificate(match.group(0).encode("utf-8"))
    der = cert.public_bytes(serialization.Encoding.DER)
    return hashlib.sha256(der).hexdigest().lower()


def is_overlay_dns_host(host: str) -> bool:
    """Return True when `host` is a non-LAN, non-literal overlay DNS hostname."""
    clean = host.strip().lower()
    if not clean or "." not in clean or clean == "localhost" or clean.endswith(".local"):
        return False
    try:
        ipaddress.ip_address(clean)
    except ValueError:
        return True
    return False


def is_overlay_schedule_authorised(auth_stamp: Path) -> bool:
    """Return True only when an explicit staging-run authorisation stamp exists at `auth_stamp`."""
    if not auth_stamp.is_file():
        return OVERLAY_SCHEDULE_ENABLED_BY_DEFAULT
    text = auth_stamp.read_text(encoding="utf-8").strip()
    return text.startswith(OVERLAY_SCHEDULE_AUTHORISED_MARKER)


def authorise_overlay_schedule(auth_stamp: Path, note: str = "staging-authorised") -> None:
    """Write the explicit staging-run authorisation stamp with restricted permissions."""
    auth_stamp.parent.mkdir(parents=True, exist_ok=True)
    auth_stamp.parent.chmod(0o700)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    auth_stamp.write_text(
        f"{OVERLAY_SCHEDULE_AUTHORISED_MARKER} {stamp} {note}\n",
        encoding="utf-8",
    )
    auth_stamp.chmod(0o600)


def build_scheduled_overlay_argv(
    script_path: Path,
    args: argparse.Namespace,
    auth_stamp: Path,
    report_dir: Path,
) -> list[str]:
    """Construct the exact scheduled `overlay --scheduled` command line for systemd `ExecStart=`."""
    cmd = [
        sys.executable,
        str(script_path),
        "overlay",
        "--scheduled",
        "--auth-stamp",
        str(auth_stamp),
        "--desktop",
        args.desktop,
        "--report-dir",
        str(report_dir),
    ]
    if args.notify:
        cmd.append("--notify")
    nodes = args.node or (["spark=spark-node"] if not args.overlay_fixture else [])
    for node in nodes:
        cmd += ["--node", node]
    for ledger in args.ledger:
        cmd += ["--ledger", ledger]
    optional_pairs: tuple[tuple[str, str], ...] = (
        ("--staging-root-ca", str(args.staging_root_ca) if args.staging_root_ca else ""),
        ("--netbird-apk", str(args.netbird_apk) if args.netbird_apk else ""),
        ("--netbird-apk-sha256", args.netbird_apk_sha256),
        ("--ragon-admin-bin", args.ragon_admin_bin),
        ("--ragon-bin", args.ragon_bin),
        ("--staging-web-cert", str(args.staging_web_cert or "")),
        ("--staging-web-key", str(args.staging_web_key or "")),
        ("--remote-dir", str(args.remote_dir) if args.remote_dir else ""),
        ("--android-sdk-root", str(args.android_sdk_root) if args.android_sdk_root else ""),
        ("--tls-connect-host", args.tls_connect_host),
        ("--overlay-fixture", str(args.overlay_fixture) if args.overlay_fixture else ""),
    )
    for flag, value in optional_pairs:
        if value:
            cmd += [flag, value]
    if args.overlay_web_port != DEFAULT_OVERLAY_WEB_PORT:
        cmd += ["--overlay-web-port", str(args.overlay_web_port)]
    if args.cdp_port != 9222:
        cmd += ["--cdp-port", str(args.cdp_port)]
    return cmd


def render_overlay_units(
    script_path: Path,
    args: argparse.Namespace,
    auth_stamp: Path,
    report_dir: Path,
    *,
    authorised: bool = OVERLAY_SCHEDULE_ENABLED_BY_DEFAULT,
) -> str:
    """Render `ragon-phone-overlay-qa.service` and `.timer` (disabled until staging is authorised)."""
    cmd = build_scheduled_overlay_argv(script_path, args, auth_stamp, report_dir)
    exec_line = " ".join(shlex.quote(part) for part in cmd)
    state_header = (
        "# Scheduling authorised for staging Android overlay check.\n"
        if authorised
        else "# Scheduling disabled until the staging run is authorised.\n"
    )
    timer_tail = (
        "\n[Install]\nWantedBy=timers.target\n"
        if authorised
        else "\n# Disabled by default: timer install target omitted until staging is authorised.\n"
    )
    return (
        f"# ~/.config/systemd/user/{OVERLAY_SERVICE_NAME}\n"
        f"{state_header}"
        "[Unit]\n"
        "Description=Scheduled Android emulator NetBird overlay proof against staging certificate\n"
        "After=network-online.target\n"
        f"ConditionPathExists={auth_stamp}\n\n"
        "[Service]\n"
        "Type=oneshot\n"
        "Slice=ragon-batch.slice\n"
        "Nice=10\n"
        "TimeoutStartSec=45min\n"
        f"ExecStart={exec_line}\n\n"
        f"# ~/.config/systemd/user/{OVERLAY_TIMER_NAME}\n"
        "[Unit]\n"
        "Description=Scheduled Android emulator NetBird overlay proof timer\n"
        f"ConditionPathExists={auth_stamp}\n\n"
        "[Timer]\n"
        "OnCalendar=*-*-* 08:15:00 UTC\n"
        "Persistent=false\n"
        f"{timer_tail}"
    )


def split_rendered_overlay_units(rendered: str) -> tuple[str, str]:
    """Split rendered `ragon-phone-overlay-qa` text into `(service_text, timer_text)`."""
    marker = f"# ~/.config/systemd/user/{OVERLAY_TIMER_NAME}\n"
    if marker not in rendered:
        raise ValueError("rendered overlay units missing timer section")
    service_part, timer_body = rendered.split(marker, 1)
    return service_part.rstrip() + "\n", marker + timer_body.lstrip("\n")


def configure_overlay_schedule(
    unit_dir: Path,
    rendered: str,
    *,
    authorised: bool,
    enable: bool,
) -> int:
    """Write overlay unit files into `unit_dir`; refuse enabling while unauthorised."""
    wants_link = unit_dir / "timers.target.wants" / OVERLAY_TIMER_NAME
    if enable and not authorised:
        if wants_link.is_symlink() or wants_link.exists():
            wants_link.unlink()
        sys.stderr.write(
            "PHONE-OVERLAY-QA SCHEDULE REFUSED: staging run is not authorised; "
            "scheduling stays disabled.\n"
        )
        return 2

    service_text, timer_text = split_rendered_overlay_units(rendered)
    unit_dir.mkdir(parents=True, exist_ok=True)
    (unit_dir / OVERLAY_SERVICE_NAME).write_text(service_text, encoding="utf-8")
    (unit_dir / OVERLAY_TIMER_NAME).write_text(timer_text, encoding="utf-8")

    if enable and authorised:
        wants_dir = unit_dir / "timers.target.wants"
        wants_dir.mkdir(parents=True, exist_ok=True)
        if wants_link.is_symlink() or wants_link.exists():
            wants_link.unlink()
        wants_link.symlink_to(Path("..") / OVERLAY_TIMER_NAME)
    elif wants_link.is_symlink() or wants_link.exists():
        wants_link.unlink()
    return 0


def _is_true_bool(val: Any) -> bool:
    return isinstance(val, bool) and val is True


def _is_false_bool(val: Any) -> bool:
    return isinstance(val, bool) and val is False


def _is_exact_int(val: Any, target: int) -> bool:
    return isinstance(val, int) and not isinstance(val, bool) and val == target


def _validate_app_pillar(
    evidence: dict[str, Any],
    expected_apk_sha256: str,
) -> list[str]:
    errors: list[str] = []
    app = evidence.get("appInstallation")
    if not isinstance(app, dict):
        return ["appInstallation: missing evidence block"]
    if not _is_true_bool(app.get("ok")):
        errors.append("appInstallation: driver reported failure")
    if app.get("packageName") != NETBIRD_PACKAGE:
        errors.append(f"appInstallation: expected package {NETBIRD_PACKAGE}")
    apk_path = str(app.get("apkDevicePath") or "")
    if not (
        (apk_path.startswith("/data/app/") or apk_path.startswith("/system/app/"))
        and apk_path.endswith(".apk")
    ):
        errors.append("appInstallation: missing device APK path under /data/app or /system/app")
    version = str(app.get("versionName") or "")
    if not VERSION_RE.match(version):
        errors.append("appInstallation: missing installed NetBird versionName")
    apk_sha = str(app.get("apkSha256") or "").lower()
    if not HEX64_RE.match(apk_sha):
        errors.append("appInstallation: missing 64-hex apkSha256")
    elif expected_apk_sha256 and apk_sha != expected_apk_sha256.lower():
        errors.append("appInstallation: apkSha256 does not match pinned NetBird APK digest")
    return errors


def _validate_overlay_pillar(
    evidence: dict[str, Any],
    expected_overlay_host: str,
) -> list[str]:
    errors: list[str] = []
    ov = evidence.get("overlayPath")
    if not isinstance(ov, dict):
        return ["overlayPath: missing evidence block"]
    if not _is_true_bool(ov.get("ok")):
        errors.append("overlayPath: driver reported failure")
    vpn_if = str(ov.get("vpnInterface") or "")
    if not vpn_if.startswith("tun"):
        errors.append("overlayPath: missing active tun* VPN interface")
    route_dev = str(ov.get("routeDevice") or "")
    if not route_dev or route_dev != vpn_if:
        errors.append("overlayPath: route to node does not traverse the active tun* interface")
    if not _is_true_bool(ov.get("clientOverlayCgnat")):
        errors.append("overlayPath: emulator VPN interface lacks a 100.64.0.0/10 CGNAT address")
    if not _is_true_bool(ov.get("nodeOverlayCgnat")):
        errors.append("overlayPath: overlay host did not resolve to a 100.64.0.0/10 CGNAT address")
    host = str(ov.get("overlayHost") or "").strip().lower()
    if not is_overlay_dns_host(host):
        errors.append("overlayPath: overlayHost is missing or not an overlay DNS hostname")
    elif expected_overlay_host and host != expected_overlay_host.strip().lower():
        errors.append("overlayPath: overlayHost does not match node overlay_name")
    if not _is_true_bool(ov.get("nodePeerSeen")):
        errors.append("overlayPath: node control plane did not observe the enrolled Android peer")
    if not _is_true_bool(ov.get("peerRevoked")):
        errors.append("overlayPath: ephemeral Android peer was not confirmed revoked on teardown")
    return errors


def _validate_staging_cert_pillar(
    evidence: dict[str, Any],
    expected_staging_root_sha256: str,
    forbidden_node_ca_sha256: str,
) -> list[str]:
    errors: list[str] = []
    cert = evidence.get("stagingCertTrust")
    if not isinstance(cert, dict):
        return ["stagingCertTrust: missing evidence block"]
    if not _is_true_bool(cert.get("ok")):
        errors.append("stagingCertTrust: driver reported failure")
    for field, what in (
        ("systemStoreScanned", "the system certificate store was not scanned"),
        ("userStoreScanned", "the user certificate store was not scanned"),
        ("logcatRead", "logcat could not be read"),
    ):
        if not _is_true_bool(cert.get(field)):
            errors.append(f"stagingCertTrust: {what}")
    if not _is_false_bool(cert.get("chromeIgnoreCertErrors")):
        errors.append(
            "stagingCertTrust: Chrome ran with certificate-error bypass or unverified flags"
        )
    store_path = str(cert.get("systemStoreCertPath") or "")
    valid_store = (
        store_path.startswith("/system/etc/security/cacerts/")
        or store_path.startswith("/apex/com.android.conscrypt/cacerts/")
    ) and store_path.endswith(".0")
    if not valid_store:
        errors.append("stagingCertTrust: staging root CA not found in Android system trust store")
    root_sha = str(cert.get("stagingRootSha256") or "").lower()
    if not HEX64_RE.match(root_sha):
        errors.append("stagingCertTrust: missing 64-hex stagingRootSha256")
    else:
        if expected_staging_root_sha256 and root_sha != expected_staging_root_sha256.lower():
            errors.append(
                "stagingCertTrust: stagingRootSha256 does not match expected staging root"
            )
        if forbidden_node_ca_sha256 and root_sha == forbidden_node_ca_sha256.lower():
            errors.append("stagingCertTrust: staging root matches forbidden private node CA")
    if not _is_true_bool(cert.get("privateNodeCaAbsent")):
        errors.append("stagingCertTrust: private node CA or user CA store was not clean")
    if not _is_exact_int(cert.get("userCaCount"), 0):
        errors.append("stagingCertTrust: Android user CA store must be empty")
    if not _is_true_bool(cert.get("managementTlsVerified")) or not STAGING_ISSUER_RE.search(
        str(cert.get("managementIssuer") or "")
    ):
        errors.append("stagingCertTrust: management TLS handshake did not verify a staging issuer")
    if not _is_true_bool(cert.get("relayTlsVerified")) or not STAGING_ISSUER_RE.search(
        str(cert.get("relayIssuer") or "")
    ):
        errors.append("stagingCertTrust: relay TLS handshake did not verify a staging issuer")
    if not _is_exact_int(cert.get("tlsHandshakeErrors"), 0):
        errors.append("stagingCertTrust: TLS handshake or unknown-authority errors were observed")
    return errors


def _validate_page_load_pillar(
    evidence: dict[str, Any],
    expected_overlay_host: str,
) -> list[str]:
    errors: list[str] = []
    page = evidence.get("pageLoad")
    if not isinstance(page, dict):
        return ["pageLoad: missing evidence block"]
    if not _is_true_bool(page.get("ok")):
        errors.append("pageLoad: driver reported failure")
    if not _is_exact_int(page.get("httpStatus"), 200):
        errors.append("pageLoad: overlay node page did not return HTTP 200")
    if not _is_exact_int(page.get("signedOutLockStatus"), 401):
        errors.append("pageLoad: overlay signed-out lock screen did not verify HTTP 401 first")
    raw_url = str(page.get("url") or "")
    parsed = urllib.parse.urlsplit(raw_url)
    url_host = (parsed.hostname or "").lower()
    final_host = str(page.get("finalHost") or "").strip().lower()
    final_scheme = str(page.get("finalScheme") or "")
    ov = evidence.get("overlayPath")
    overlay_host = str(ov.get("overlayHost") or "").strip().lower() if isinstance(ov, dict) else ""
    target_host = expected_overlay_host.strip().lower() or overlay_host
    if parsed.scheme != "https" or final_scheme != "https:":
        errors.append("pageLoad: node page was not loaded over https://")
    if not is_overlay_dns_host(url_host) or not is_overlay_dns_host(final_host):
        errors.append("pageLoad: URL or finalHost is not an overlay DNS hostname")
    elif not target_host or url_host != target_host or final_host != target_host:
        errors.append("pageLoad: final page host did not match the node overlay hostname")
    if page.get("referrerPolicy") != "no-referrer":
        errors.append("pageLoad: missing Referrer-Policy: no-referrer on node page")
    if not _is_true_bool(page.get("signedInUnlocked")):
        errors.append("pageLoad: node page remained signed out")
    if page.get("signInMethod") != "real-form-submit(/login.js)":
        errors.append("pageLoad: sign-in did not use real /signin form submission")
    if not str(page.get("domMarker") or "").strip():
        errors.append("pageLoad: missing rendered Ragon web UI DOM marker")
    return errors


def validate_overlay_evidence(
    evidence: Any,
    *,
    expected_overlay_host: str = "",
    expected_staging_root_sha256: str = "",
    expected_apk_sha256: str = "",
    forbidden_node_ca_sha256: str = "",
) -> dict[str, Any]:
    """Validate all four independent Android overlay proof pillars from observed fields."""
    ev_dict = evidence if isinstance(evidence, dict) else {}
    app_errors = _validate_app_pillar(ev_dict, expected_apk_sha256)
    overlay_errors = _validate_overlay_pillar(ev_dict, expected_overlay_host)
    cert_errors = _validate_staging_cert_pillar(
        ev_dict,
        expected_staging_root_sha256,
        forbidden_node_ca_sha256,
    )
    page_errors = _validate_page_load_pillar(ev_dict, expected_overlay_host)
    all_errors = app_errors + overlay_errors + cert_errors + page_errors
    return {
        "ok": not all_errors,
        "pillars": {
            "appInstallation": {"ok": not app_errors, "errors": app_errors},
            "overlayPath": {"ok": not overlay_errors, "errors": overlay_errors},
            "stagingCertTrust": {"ok": not cert_errors, "errors": cert_errors},
            "pageLoad": {"ok": not page_errors, "errors": page_errors},
        },
        "errors": all_errors,
    }


def format_overlay_result_line(
    results: list[dict[str, Any]],
    iphone_record: dict[str, Any],
) -> str:
    """Build the single-line summary recording Android proof pillars and iPhone separately."""
    iphone_unconfirmed = iphone_record.get("status") == "unconfirmed" and _is_false_bool(
        iphone_record.get("confirmed")
    )
    parts: list[str] = []
    all_ok = bool(results) and iphone_unconfirmed
    for item in results:
        val = item.get("validation") or {}
        pillars = val.get("pillars") or {}
        item_ok = _is_true_bool(item.get("ok")) and _is_true_bool(val.get("ok"))
        all_ok = all_ok and item_ok
        p_app = "pass" if (pillars.get("appInstallation") or {}).get("ok") else "FAIL"
        p_ov = "pass" if (pillars.get("overlayPath") or {}).get("ok") else "FAIL"
        p_cert = "pass" if (pillars.get("stagingCertTrust") or {}).get("ok") else "FAIL"
        p_page = "pass" if (pillars.get("pageLoad") or {}).get("ok") else "FAIL"
        parts.append(
            f"{item['node']}/android:app={p_app},overlay={p_ov},staging-cert={p_cert},page={p_page}"
        )
    iphone_label = (
        "unconfirmed" if iphone_unconfirmed else "INVALID(claimed-confirmed-without-device)"
    )
    verdict = "PASS" if all_ok else "FAIL"
    body = "; ".join(parts) if parts else "no-nodes:FAIL"
    return f"PHONE-OVERLAY-QA {verdict}: {body}; iphone={iphone_label}"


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


def _ssh_argv(host: str, remote_cmd: str) -> list[str]:
    return (
        ["bash", "-c", remote_cmd]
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


def ssh_run(
    host: str,
    remote_cmd: str,
    stdin_text: str | None = None,
    timeout: int = 120,
) -> subprocess.CompletedProcess[str]:
    """Run `remote_cmd` inside `bash -lc` on `host` (or locally with preserved env if `host == 'local'`)."""
    argv = _ssh_argv(host, remote_cmd)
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
        'export ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-$HOME/android-sdk}"; '
        "export PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=ubuntu24.04-x64; "
        'if [ "${RAGON_PHONE_QA_NO_SCOPE:-0}" != "1" ] '
        "&& command -v systemd-run >/dev/null 2>&1 "
        "&& systemctl --user show-environment >/dev/null 2>&1; then "
        "  exec systemd-run --user --scope --quiet -p MemoryMax=8G -p CPUQuota=400% "
        "    nice -n 15 ionice -c 3 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        "else "
        "  exec nice -n 15 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        "fi"
    )
    argv = (
        ["bash", "-c", remote_drive_cmd]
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


OVERLAY_NODE_HELPER_PY: Final[str] = r"""
import json
import os
import pathlib
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager

from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import RemoteSettings


def wait_for_web(web, state, port, overlay_name, staging_root):
    # The per-process state record distinguishes our listener from an occupied port.
    context = ssl.create_default_context(cadata=staging_root)
    # A process that ends is seen at once, so the limit only has to outlast a slow start on a busy node.
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        if web.poll() is not None:
            raise RuntimeError(
                f"disposable web listener ended with exit code {web.returncode} before it served"
                f" port {port}: is the port taken?")
        record = state / "server.json"
        if record.is_file() and json.loads(record.read_text()).get("pid") == web.pid:
            try:
                with socket.create_connection(("localhost", port), timeout=1) as conn:
                    with context.wrap_socket(conn, server_hostname=overlay_name):
                        return
            except ssl.SSLCertVerificationError as exc:
                raise RuntimeError(
                    f"disposable web listener has not the expected staging certificate: {exc.verify_message}")
            except OSError:
                pass
        time.sleep(0.1)
    raise RuntimeError("disposable web listener did not start within 60 seconds")


@contextmanager
def serve_web(root, req, overlay_name, staging_root):
    home = root / "home"
    codex_home = home / ".ragon"
    state = codex_home / "web"
    state.mkdir(parents=True)
    config = home / ".config" / "dreamference"
    (config / "remote").mkdir(parents=True)
    (config / "remote" / "remote.json").write_text(json.dumps({
        "node_peer": True, "overlay_name": overlay_name,
    }))
    (config / "node-advertise.json").write_text('{"advertise": true, "web": true}')
    tls = home / ".local" / "share" / "dreamference" / "tls"
    tls.mkdir(parents=True)
    for source, name in ((req["web_cert"], "server.pem"), (req["web_key"], "server.key")):
        dest = tls / name
        shutil.copyfile(pathlib.Path(source).expanduser(), dest)
        dest.chmod(0o600)
    env = {
        key: value for key, value in os.environ.items()
        if not key.startswith(("XDG_", "CODEX_", "DREAMFERENCE_", "RAGON_"))
    }
    env.update(HOME=str(home), CODEX_HOME=str(codex_home))
    if req["ragon_bin"]:
        ragon = str(pathlib.Path(req["ragon_bin"]).expanduser().resolve(strict=True))
    else:
        ragon = shutil.which("ragon")
        if not ragon:
            raise RuntimeError("ragon is required on the staging node")
    store = AccountsStore(root / "accounts.db", "phone-overlay-qa", audit_sink=lambda _line: None)
    account = store.create_user(req["username"], req["password"])
    (state / "served-account.json").write_text(json.dumps({
        "user_id": account["user_id"], "username": req["username"],
    }))
    with AccountsService.server(AccountsService.build(store), 0) as accounts:
        worker = threading.Thread(target=accounts.serve_forever)
        worker.start()
        try:
            with subprocess.Popen(
                [ragon, "web", "serve", "--lan", "--port", str(req["web_port"]),
                 "--accounts-port", str(accounts.server_address[1])],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                env=env,
            ) as web:
                try:
                    wait_for_web(web, state, req["web_port"], overlay_name, staging_root)
                    yield
                finally:
                    if web.poll() is None:
                        web.terminate()
                        try:
                            web.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            web.kill()
        finally:
            accounts.shutdown()
            worker.join()


def finish(request, key_id):
    # NetBird records the setup-key ID as initiator and the enrolled peer ID as target.
    # An event from any other key cannot authorise deletion, regardless of peer name.
    events = request("GET", "/api/events", list)
    owned = {
        event["target_id"] for event in events
        if event.get("activity_code") == "peer.setupkey.add"
        and event.get("initiator_id") == key_id
        and re.fullmatch(r"[A-Za-z0-9_-]+", str(event.get("target_id") or ""))
    }
    if len(owned) != 1:
        return {"nodePeerSeen": False, "peerRevoked": False}
    peer_id = owned.pop()
    peers = request("GET", "/api/peers", list)
    seen = any(peer.get("id") == peer_id for peer in peers)
    if not seen:
        return {"nodePeerSeen": False, "peerRevoked": False}
    request("DELETE", f"/api/peers/{peer_id}")
    peers = request("GET", "/api/peers", list)
    return {
        "nodePeerSeen": True,
        "peerRevoked": all(peer.get("id") != peer_id for peer in peers),
    }


def run(req):
    remote_dir = pathlib.Path(req["remote_dir"]).expanduser() if req["remote_dir"] else RemoteSettings.folder()
    remote_cfg = json.loads((remote_dir / "remote.json").read_text())
    overlay_name = remote_cfg.get("overlay_name")
    if not remote_cfg.get("node_peer") or not overlay_name:
        raise RuntimeError("staging node has no enrolled overlay name")
    token = (remote_dir / "admin-token").read_text().strip()
    if not token:
        raise RuntimeError("staging management credential is missing")
    dns_name = remote_cfg["dns_name"]

    def request(method, path, shape=None, body=None):
        status, response = RemoteControlPlane._request(dns_name, method, path, body=body, token=token)
        if status != 200 or (shape is not None and not isinstance(response, shape)):
            raise RuntimeError(f"staging management {method} failed (HTTP {status})")
        return response

    staging_root = req["staging_root"] or (remote_dir / "acme-staging" / "root.pem").read_text()
    ca_path = remote_dir / "ca" / "ca.crt"
    node_ca = ca_path.read_text() if ca_path.is_file() else ""
    with tempfile.TemporaryDirectory(prefix="phone-overlay-") as work:
        with serve_web(pathlib.Path(work), req, overlay_name, staging_root):
            # Require the audit API before enrolling. Ephemeral peers also expire if a run is
            # interrupted before management can return its ownership event.
            request("GET", "/api/events", list)
            key = request("POST", "/api/setup-keys", dict, {
                "name": req["username"], "type": "one-off", "expires_in": 1800,
                "auto_groups": [], "usage_limit": 1, "ephemeral": True,
            })
            key_id = key["id"]
            if not isinstance(key_id, str) or not re.fullmatch(r"[A-Za-z0-9_-]+", key_id):
                raise RuntimeError("staging management returned an invalid setup-key ID")
            try:
                print(json.dumps({
                    "overlay_name": overlay_name,
                    "management_url": RemoteSettings.management_url(dns_name),
                    "relay_url": RemoteSettings.relay_address(dns_name),
                    "setup_key": key["key"],
                    "node_overlay_ip": remote_cfg.get("node_overlay_ip", ""),
                    "node_ca_pem": node_ca,
                    "staging_ca_pem": staging_root,
                }), flush=True)
                sys.stdin.readline()  # Explicit finish or EOF both clean up.
            finally:
                # Close enrolment before inspecting the audit trail.
                request("DELETE", f"/api/setup-keys/{key_id}")
                print(json.dumps(finish(request, key_id)), flush=True)


if __name__ == "__main__":
    try:
        run(json.loads(sys.stdin.readline()))
    except (OSError, RuntimeError, ValueError, KeyError) as exc:
        # Send only controlled diagnostics from the helper over its JSON protocol.
        print(json.dumps({"error": str(exc) if isinstance(exc, RuntimeError) else type(exc).__name__}), flush=True)
        sys.exit(1)
"""


def overlay_node_command(args: argparse.Namespace) -> str:
    """Run the node helper with the Python environment that supplies ragon-admin."""
    admin = args.ragon_admin_bin or "ragon-admin"
    # Resolve the console script into the install's bin directory, next to its Python.
    return (
        f"admin=$(command -v {shlex.quote(admin)}) && "
        'admin=$(readlink -f "$admin") && '
        f'exec "${{admin%/*}}/python" -c {shlex.quote(OVERLAY_NODE_HELPER_PY)}'
    )


def overlay_node_message(node: subprocess.Popen[str]) -> dict[str, Any]:
    """Read one JSON message, bounding startup and teardown independently."""
    assert node.stdout is not None
    if not select.select([node.stdout], [], [], 90)[0]:
        raise RuntimeError("disposable staging node did not respond")
    line = node.stdout.readline()
    if not line:
        assert node.stderr is not None
        raise RuntimeError(f"disposable staging node exited: {mask(node.stderr.read())[-400:]}")
    message = dict(json.loads(line))
    if "error" in message:
        raise RuntimeError(mask(str(message["error"])))
    return message


def check_one_node_overlay(
    desktop: str,
    node_label: str,
    node_host: str,
    args: argparse.Namespace,
) -> dict[str, Any]:
    """Run against a staging web process and accounts store scoped to this SSH session."""
    if not args.staging_web_cert or not args.staging_web_key:
        raise ValueError("live overlay proof requires --staging-web-cert and --staging-web-key")
    username = f"phone-qa-{secrets.token_hex(5)}"
    password = secrets.token_urlsafe(27) + "aA9!"
    started = time.monotonic()
    with subprocess.Popen(
        _ssh_argv(node_host, overlay_node_command(args)),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as node:
        assert node.stdin is not None
        try:
            node.stdin.write(
                json.dumps(
                    {
                        "remote_dir": str(args.remote_dir or ""),
                        "ragon_bin": args.ragon_bin,
                        "web_cert": str(args.staging_web_cert),
                        "web_key": str(args.staging_web_key),
                        "web_port": args.overlay_web_port,
                        "staging_root": args.staging_root_ca.read_text(encoding="utf-8")
                        if args.staging_root_ca
                        else "",
                        "username": username,
                        "password": password,
                    }
                )
                + "\n"
            )
            node.stdin.flush()
            node_info = overlay_node_message(node)
            return _run_overlay_proof(
                desktop, node_label, args, username, password, node, node_info, started
            )
        finally:
            with suppress(BrokenPipeError):
                node.stdin.close()
            try:
                node.wait(timeout=90)
            except subprocess.TimeoutExpired:
                node.kill()
                node.wait()


def _run_overlay_proof(
    desktop: str,
    node_label: str,
    args: argparse.Namespace,
    username: str,
    password: str,
    node: subprocess.Popen[str],
    node_info: dict[str, Any],
    started: float,
) -> dict[str, Any]:
    """Run the Android emulator NetBird overlay proof against one staging node."""
    staging_root_pem = str(node_info["staging_ca_pem"])
    expected_staging_sha = x509_der_sha256(staging_root_pem) if staging_root_pem else ""
    forbidden_node_sha = (
        x509_der_sha256(str(node_info.get("node_ca_pem") or ""))
        if node_info.get("node_ca_pem")
        else ""
    )
    expected_apk_sha = args.netbird_apk_sha256.strip().lower()
    if not expected_apk_sha and args.netbird_apk and args.netbird_apk.is_file():
        expected_apk_sha = hashlib.sha256(args.netbird_apk.read_bytes()).hexdigest().lower()

    overlay_host = str(node_info["overlay_name"]).strip()
    overlay_web_url = f"https://{overlay_host}:{args.overlay_web_port}"

    stage_driver = ssh_run(
        desktop,
        "mkdir -p ~/.cache/ragon-phone-emu && cat > ~/.cache/ragon-phone-emu/phone_browser_drive.mjs",
        stdin_text=DRIVER_SCRIPT.read_text(encoding="utf-8"),
        timeout=30,
    )
    if stage_driver.returncode != 0:
        raise RuntimeError(f"failed staging browser driver on {desktop}: {stage_driver.stderr}")

    sdk_export = (
        f"export ANDROID_SDK_ROOT={shlex.quote(str(args.android_sdk_root))}; "
        if args.android_sdk_root
        else 'export ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-$HOME/android-sdk}"; '
    )
    remote_drive_cmd = (
        'export PATH="$HOME/.nvm/versions/node/v22.23.3/bin:$PATH"; '
        + sdk_export
        + "export PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=ubuntu24.04-x64; "
        + 'if [ "${RAGON_PHONE_QA_NO_SCOPE:-0}" != "1" ] '
        + "&& command -v systemd-run >/dev/null 2>&1 "
        + "&& systemctl --user show-environment >/dev/null 2>&1; then "
        + "  exec systemd-run --user --scope --quiet -p MemoryMax=8G -p CPUQuota=400% "
        + "    nice -n 15 ionice -c 3 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        + "else "
        + "  exec nice -n 15 node ~/.cache/ragon-phone-emu/phone_browser_drive.mjs; "
        + "fi"
    )
    argv = (
        ["bash", "-c", remote_drive_cmd]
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
            "cmd": "overlay_flow",
            "cdpPort": args.cdp_port,
            "overlayHost": overlay_host,
            "overlayWebUrl": overlay_web_url,
            "nodeOverlayIp": node_info.get("node_overlay_ip", ""),
            "managementUrl": node_info["management_url"],
            "relayUrl": node_info.get("relay_url", ""),
            "setupKey": node_info["setup_key"],
            "username": username,
            "password": password,
            "deviceName": f"qa-overlay-{node_label}-android",
            "stagingRootCaPem": staging_root_pem,
            "expectedStagingRootSha256": expected_staging_sha,
            "forbiddenNodeCaSha256": forbidden_node_sha,
            "netbirdApkPath": str(args.netbird_apk) if args.netbird_apk else "",
            "expectedApkSha256": expected_apk_sha,
            "tlsConnectHost": args.tls_connect_host,
        }
        proc.stdin.write(json.dumps(req) + "\n")
        proc.stdin.flush()

        first_raw = ""
        while True:
            line = proc.stdout.readline()
            if not line:
                err = proc.stderr.read()
                raise RuntimeError(
                    f"overlay driver exited early ({node_label}): {mask(err)[-500:]}"
                )
            line_s = line.strip()
            if line_s.startswith("{"):
                first_raw = line_s
                break
        first_msg = json.loads(first_raw)
        if first_msg.get("phase") != "overlay_ready_for_cleanup":
            err = proc.stderr.read()
            raise RuntimeError(
                f"{node_label}/android overlay driver failed: "
                f"{mask(json.dumps(first_msg) + ' ' + err)[-600:]}"
            )

        assert node.stdin is not None
        node.stdin.write("finish\n")
        node.stdin.flush()
        peer_info = overlay_node_message(node)
        if node.wait(timeout=15) != 0:
            raise RuntimeError("disposable staging node teardown failed")

        proc.stdin.write(json.dumps({"cmd": "finish_overlay"}) + "\n")
        proc.stdin.flush()

        second_raw = ""
        while True:
            line = proc.stdout.readline()
            if not line:
                err = proc.stderr.read()
                raise RuntimeError(
                    f"overlay driver EOF on finish ({node_label}): {mask(err)[-500:]}"
                )
            line_s = line.strip()
            if line_s.startswith("{"):
                second_raw = line_s
                break
        done_msg = json.loads(second_raw)
        proc.wait(timeout=30)

        evidence = done_msg.get("evidence")
        if not isinstance(evidence, dict):
            evidence = {}
        ov_block = evidence.get("overlayPath")
        if isinstance(ov_block, dict):
            node_seen = bool(peer_info.get("nodePeerSeen"))
            peer_rev = bool(peer_info.get("peerRevoked"))
            ov_block["nodePeerSeen"] = node_seen
            ov_block["peerRevoked"] = peer_rev
            ov_block["ok"] = bool(ov_block.get("ok") and node_seen and peer_rev)

        validation = validate_overlay_evidence(
            evidence,
            expected_overlay_host=overlay_host,
            expected_staging_root_sha256=expected_staging_sha,
            expected_apk_sha256=expected_apk_sha,
            forbidden_node_ca_sha256=forbidden_node_sha,
        )
        return {
            "node": node_label,
            "engine": "android",
            "ok": validation["ok"],
            "seconds": round(time.monotonic() - started, 2),
            "browserVersion": done_msg.get("browserVersion", ""),
            "evidence": evidence,
            "validation": validation,
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def evaluate_overlay_fixture_file(
    fixture_path: Path,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Evaluate an offline overlay evidence fixture bundle without touching any machine."""
    raw = json.loads(fixture_path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise ValueError("overlay fixture root must be a JSON object")
    expected_staging_sha = str(raw.get("expectedStagingRootSha256") or "")
    expected_apk_sha = str(raw.get("expectedApkSha256") or "")
    forbidden_node_sha = str(raw.get("forbiddenNodeCaSha256") or "")
    raw_nodes = raw.get("nodes")
    results: list[dict[str, Any]] = []
    if isinstance(raw_nodes, list):
        for index, entry in enumerate(raw_nodes):
            if not isinstance(entry, dict):
                entry = {"node": f"invalid-fixture-node-{index}"}
            node_name = str(entry.get("node") or "fixture-node")
            expected_host = str(entry.get("expectedOverlayHost") or "")
            evidence = entry.get("evidence")
            val = validate_overlay_evidence(
                evidence,
                expected_overlay_host=expected_host,
                expected_staging_root_sha256=expected_staging_sha,
                expected_apk_sha256=expected_apk_sha,
                forbidden_node_ca_sha256=forbidden_node_sha,
            )
            results.append(
                {
                    "node": node_name,
                    "engine": "android",
                    "ok": val["ok"],
                    "seconds": float(entry.get("seconds") or 0.0),
                    "browserVersion": str(entry.get("browserVersion") or "fixture"),
                    "evidence": evidence if isinstance(evidence, dict) else {},
                    "validation": val,
                }
            )
    raw_iphone = raw.get("iphone")
    iphone_record = (
        dict(raw_iphone)
        if isinstance(raw_iphone, dict)
        else {
            "status": "unconfirmed",
            "confirmed": False,
            "detail": IPHONE_UNCONFIRMED_DETAIL,
        }
    )
    return results, iphone_record


def write_overlay_reports(
    report_dir: Path,
    results: list[dict[str, Any]],
    iphone_record: dict[str, Any],
    *,
    scheduled: bool,
    ledgers: list[str],
    notify: bool,
    source: str = "live-run",
) -> int:
    """Persist Android overlay proof JSON/Markdown reports separately from unconfirmed iPhone.

    Only a `live-run` report confirms Android. An offline fixture is named, labelled and filed
    apart, so nothing that reads `overlay-latest.json` can take it for a box run.
    """
    now = datetime.datetime.now(datetime.timezone.utc)
    iso_stamp = now.strftime("%Y-%m-%dT%H:%M:%SZ")
    day_stamp = now.strftime("%Y-%m-%d")
    live = source == "live-run"
    stem = "overlay" if live else "overlay-fixture"
    summary = format_overlay_result_line(results, iphone_record)
    if not live:
        summary = summary.replace("PHONE-OVERLAY-QA", "PHONE-OVERLAY-FIXTURE", 1)
    iphone_ok = iphone_record.get("status") == "unconfirmed" and _is_false_bool(
        iphone_record.get("confirmed")
    )
    android_ok = bool(results) and all(_is_true_bool(item.get("ok")) for item in results)
    all_ok = android_ok and iphone_ok

    report_dir.mkdir(parents=True, exist_ok=True)
    payload = {
        "timestamp": iso_stamp,
        "scheduled": scheduled,
        "source": source,
        "summary": summary,
        "ok": all_ok,
        "platforms": {
            "android": {
                "status": ("" if live else "fixture-") + ("pass" if android_ok else "fail"),
                "confirmed": live and android_ok,
                "results": results,
            },
            "iphone": iphone_record,
        },
    }
    json_text = json.dumps(payload, indent=2) + "\n"
    (report_dir / f"{stem}-{day_stamp}.json").write_text(json_text, encoding="utf-8")
    (report_dir / f"{stem}-latest.json").write_text(json_text, encoding="utf-8")

    md_lines = [
        f"# Phone Remote-Access Overlay Proof Report ({iso_stamp})",
        "",
        f"`{summary}`",
        "",
        f"Source: `{source}`" + ("" if live else " (not a box run; Android stays unconfirmed)"),
        "",
        "## Platform Status",
        f"- **Android (emulator + NetBird app + staging public certificates):** "
        f"{'PASS' if android_ok else 'FAIL'}",
        f"- **iPhone:** `{iphone_record.get('status', 'unknown')}` "
        f"(confirmed=`{iphone_record.get('confirmed')}` — {iphone_record.get('detail', '')})",
        "",
        "| Node | App installation | Overlay path | Staging cert trust | Page load | Browser |",
        "|---|---|---|---|---|---|",
    ]
    for item in results:
        pillars = ((item.get("validation") or {}).get("pillars")) or {}
        cols = [
            "PASS" if (pillars.get(k) or {}).get("ok") else "FAIL"
            for k in ("appInstallation", "overlayPath", "stagingCertTrust", "pageLoad")
        ]
        md_lines.append(
            f"| {item['node']} | {cols[0]} | {cols[1]} | {cols[2]} | {cols[3]} | "
            f"{item.get('browserVersion', '-')} |"
        )
    md_text = "\n".join(md_lines) + "\n"
    (report_dir / f"{stem}-{day_stamp}.md").write_text(md_text, encoding="utf-8")
    (report_dir / f"{stem}-latest.md").write_text(md_text, encoding="utf-8")

    for ledger in ledgers:
        append_ledger_line(Path(ledger), iso_stamp, summary)

    if not all_ok and notify and shutil.which(str(INBOX_BIN)):
        subprocess.run(
            [str(INBOX_BIN), "add", "--action", f"phone-overlay-qa FAILED: {summary}"],
            check=False,
        )

    print(summary)
    return 0 if all_ok else 1


def run_overlay_subcommand(args: argparse.Namespace) -> int:
    """Execute `overlay`, `overlay-units`, or `overlay-schedule`."""
    auth_stamp: Path = args.auth_stamp or DEFAULT_OVERLAY_AUTH_STAMP
    overlay_report_dir: Path = (
        DEFAULT_OVERLAY_REPORTS if args.report_dir == DEFAULT_REPORTS else args.report_dir
    )
    script_path = Path(__file__).resolve()

    if args.subcommand == "overlay-units":
        authorised = bool(args.authorise_staging or is_overlay_schedule_authorised(auth_stamp))
        sys.stdout.write(
            render_overlay_units(
                script_path,
                args,
                auth_stamp,
                overlay_report_dir,
                authorised=authorised,
            )
        )
        return 0

    if args.subcommand == "overlay-schedule":
        if args.authorise_staging:
            authorise_overlay_schedule(auth_stamp)
        authorised = is_overlay_schedule_authorised(auth_stamp)
        unit_dir: Path = args.unit_dir or (Path.home() / ".config" / "systemd" / "user")
        rendered = render_overlay_units(
            script_path,
            args,
            auth_stamp,
            overlay_report_dir,
            authorised=authorised,
        )
        return configure_overlay_schedule(
            unit_dir,
            rendered,
            authorised=authorised,
            enable=bool(args.enable_schedule),
        )

    # subcommand == "overlay"
    if (
        args.engines
        and any(e.strip() != "android" for e in args.engines.split(",") if e.strip())
        and args.engines != "android,webkit"
    ):
        sys.stderr.write(
            "Overlay proof runs on Android only; iPhone remains unconfirmed on physical hardware.\n"
        )
        return 2

    live_run = not args.overlay_fixture and not args.dry_run
    if (args.scheduled or live_run) and not is_overlay_schedule_authorised(auth_stamp):
        msg = (
            "PHONE-OVERLAY-QA DISABLED: scheduling stays disabled until the staging run "
            "is authorised."
        )
        sys.stderr.write(msg + "\n")
        print(msg)
        return 3

    iphone_default: dict[str, Any] = {
        "status": "unconfirmed",
        "confirmed": False,
        "detail": IPHONE_UNCONFIRMED_DETAIL,
    }

    if args.overlay_fixture:
        if not args.overlay_fixture.is_file():
            sys.stderr.write(f"Overlay fixture not found: {args.overlay_fixture}\n")
            return 2
        results, iphone_rec = evaluate_overlay_fixture_file(args.overlay_fixture)
        return write_overlay_reports(
            overlay_report_dir,
            results,
            iphone_rec,
            scheduled=bool(args.scheduled),
            ledgers=args.ledger,
            notify=bool(args.notify),
            source="offline-fixture",
        )

    nodes = [parse_node_spec(item) for item in args.node]
    if not nodes:
        sys.stderr.write("At least one --node label=host is required for overlay.\n")
        return 2

    if args.dry_run:
        dry_items = [
            {
                "node": label,
                "ok": True,
                "validation": {
                    "ok": True,
                    "pillars": {
                        "appInstallation": {"ok": True, "errors": []},
                        "overlayPath": {"ok": True, "errors": []},
                        "stagingCertTrust": {"ok": True, "errors": []},
                        "pageLoad": {"ok": True, "errors": []},
                    },
                },
            }
            for label, _ in nodes
        ]
        print("DRY-RUN " + format_overlay_result_line(dry_items, iphone_default))
        return 0

    all_results: list[dict[str, Any]] = []
    for label, host in nodes:
        try:
            all_results.append(check_one_node_overlay(args.desktop, label, host, args))
        except Exception as exc:
            all_results.append(
                {
                    "node": label,
                    "engine": "android",
                    "ok": False,
                    "error": mask(str(exc)),
                    "evidence": {},
                    "validation": validate_overlay_evidence({}),
                }
            )
    return write_overlay_reports(
        overlay_report_dir,
        all_results,
        iphone_default,
        scheduled=bool(args.scheduled),
        ledgers=args.ledger,
        notify=bool(args.notify),
    )


def build_parser() -> argparse.ArgumentParser:
    """Build the CLI parser."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "subcommand",
        nargs="?",
        choices=("run", "units", "overlay", "overlay-units", "overlay-schedule"),
        default="run",
        help=(
            "'run' executes LAN checks (default); 'units' prints LAN systemd units; "
            "'overlay' executes the Android NetBird overlay staging proof; "
            "'overlay-units' / 'overlay-schedule' render or configure its schedule "
            "(disabled by default until the staging run is authorised)"
        ),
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
    parser.add_argument(
        "--scheduled",
        action="store_true",
        help="Mark an automated timer run; refuses execution unless staging schedule is authorised",
    )
    parser.add_argument(
        "--auth-stamp",
        type=Path,
        default=None,
        help="Path to the explicit staging authorisation stamp file for scheduled overlay runs",
    )
    parser.add_argument(
        "--authorise-staging",
        action="store_true",
        help="Explicitly authorise the scheduled staging Android overlay check",
    )
    parser.add_argument(
        "--unit-dir",
        type=Path,
        default=None,
        help="Target systemd user unit directory for overlay-schedule",
    )
    parser.add_argument(
        "--enable-schedule",
        action="store_true",
        help="Link ragon-phone-overlay-qa.timer into timers.target.wants (requires authorisation)",
    )
    parser.add_argument(
        "--staging-root-ca",
        type=Path,
        default=None,
        help="PEM file of the expected staging public root CA trusted on the Android emulator",
    )
    parser.add_argument(
        "--staging-web-cert",
        type=Path,
        help="Staging TLS chain for the overlay DNS name, on the staging node",
    )
    parser.add_argument(
        "--staging-web-key",
        type=Path,
        help="Private key for --staging-web-cert, on the staging node",
    )
    parser.add_argument(
        "--netbird-apk",
        type=Path,
        default=None,
        help="Optional NetBird Android APK to install/verify on the emulator",
    )
    parser.add_argument(
        "--netbird-apk-sha256",
        default="",
        help="Pinned SHA-256 hex digest of the NetBird Android APK",
    )
    parser.add_argument(
        "--overlay-web-port",
        type=int,
        default=DEFAULT_OVERLAY_WEB_PORT,
        help="HTTPS port for the disposable staging web listener (default: 3140)",
    )
    parser.add_argument(
        "--ragon-admin-bin",
        default="",
        help="Optional path to ragon-admin on the target node",
    )
    parser.add_argument(
        "--remote-dir",
        type=Path,
        default=None,
        help="Optional remote-access config directory on the target node",
    )
    parser.add_argument(
        "--android-sdk-root",
        type=Path,
        default=None,
        help="Optional ANDROID_SDK_ROOT override on the desktop host",
    )
    parser.add_argument(
        "--cdp-port",
        type=int,
        default=9222,
        help="TCP port forwarded to Android Chrome DevTools (default: 9222)",
    )
    parser.add_argument(
        "--tls-connect-host",
        default="",
        help="Optional TCP connect host override for local TLS verification while keeping SNI/SAN checks",
    )
    parser.add_argument(
        "--overlay-fixture",
        type=Path,
        default=None,
        help="Offline JSON fixture bundle to validate through the overlay command without SSH/emulator",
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

    if args.subcommand in ("overlay", "overlay-units", "overlay-schedule"):
        return run_overlay_subcommand(args)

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
