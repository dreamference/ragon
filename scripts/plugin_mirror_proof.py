#!/usr/bin/env python3
"""T18 with a real Codex: list the plugin catalogue and install one plugin from a primary that serves the mirror.

Run it through scripts/plugin_mirror_proof.sh, which puts it in a network namespace with loopback only.
An UNMODIFIED `codex` (its `chatgpt_base_url` set to the primary, as Codex allows) talks to an accounts
primary that serves a built mirror archive; the vendor host has no route. HTTPS_PROXY names a recorder, so a
connection attempt to the vendor is counted even though it cannot succeed.
"""

import argparse
import base64
import contextlib
import json
import queue
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from http.server import HTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO))

from dreamference.accounts.accounts_jwt import AccountsJwt  # noqa: E402
from dreamference.accounts.accounts_oauth import AccountsOauth  # noqa: E402
from dreamference.accounts.accounts_plugin_mirror import AccountsPluginMirror  # noqa: E402
from dreamference.accounts.accounts_service import AccountsService  # noqa: E402
from dreamference.accounts.accounts_store import AccountsStore  # noqa: E402
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls  # noqa: E402

PASSWORD = "Correct-Horse-Battery-Staple-91!"
RPC_WAIT_S = 60


def say(*parts: object) -> None:
    """Print one line of the transcript."""
    sys.stdout.write(" ".join(str(part) for part in parts) + "\n")


class Recorder:
    """The vendor side: a proxy that records the first line of every connection and serves nothing."""

    def __init__(self) -> None:
        """Listen on a loopback port."""
        self.lines: list[str] = []
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(16)
        self.port = self.sock.getsockname()[1]
        threading.Thread(target=self.loop, daemon=True).start()

    def loop(self) -> None:
        """Accept, record the first line, drop."""
        while True:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                return
            with contextlib.suppress(OSError):
                self.lines.append(conn.recv(2000).split(b"\r\n")[0].decode("latin-1"))
            conn.close()


def external_route_exists() -> bool:
    """True when a connection to a public address does not fail at once with 'unreachable'."""
    probe = socket.socket()
    probe.settimeout(3)
    try:
        probe.connect(("192.0.2.1", 443))  # TEST-NET-1: never a real host
    except OSError as error:
        return error.errno not in (101, 113)  # ENETUNREACH, EHOSTUNREACH
    finally:
        probe.close()
    return True


def sign_in(home: Path, token: str) -> None:
    """Write an auth.json of a signed-in account; only the access token is real."""

    def part(data: dict) -> str:
        return base64.urlsafe_b64encode(json.dumps(data).encode()).rstrip(b"=").decode()

    claims = {
        "exp": int(time.time()) + 86400,
        "email": "t@example.test",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "plus",
            "chatgpt_account_id": "acct1",
            "chatgpt_user_id": "u1",
        },
    }
    fake = f"{part({'alg': 'none'})}.{part(claims)}.sig"
    body = {
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": None,
        "tokens": {
            "id_token": fake,
            "access_token": token,
            "refresh_token": "r",
            "account_id": "acct1",
        },
        "last_refresh": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    (home / "auth.json").write_text(json.dumps(body))


def read_answer(proc: subprocess.Popen, number: int) -> dict | None:
    """The frame answering request `number`, or None when the server closes or stays silent."""
    assert proc.stdout is not None
    stdout = proc.stdout
    deadline = time.time() + RPC_WAIT_S
    # one reader per process: readline blocks without a timeout, so a silent server would
    # hold the proof for ever; the frames a reader took are kept for the next call
    lines: queue.Queue[str] | None = getattr(proc, "frames", None)
    if lines is None:
        lines = queue.Queue()
        proc.frames = lines  # type: ignore[attr-defined]

        def pump(into: queue.Queue[str]) -> None:
            for line in stdout:
                into.put(line)
            into.put("")

        threading.Thread(target=pump, args=(lines,), daemon=True).start()
    while (left := deadline - time.time()) > 0:
        try:
            line = lines.get(timeout=left)
        except queue.Empty:
            return None
        if not line:
            return None
        frame = json.loads(line)
        if frame.get("id") == number:
            return frame
    return None


def rpc(codex: str, env: dict, calls: list) -> list:
    """Start `codex app-server` on stdio, initialize, send each (method, params) in turn, return the answers."""
    proc = subprocess.Popen(
        [codex, "app-server"],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    init = {"clientInfo": {"name": "t18", "version": "1"}, "capabilities": {}}
    answers = []

    def send(frame: dict) -> None:
        assert proc.stdin is not None
        proc.stdin.write(json.dumps(frame) + "\n")
        proc.stdin.flush()

    try:
        send({"id": 1, "method": "initialize", "params": init})
        send({"method": "initialized"})
        for number, (method, params) in enumerate(calls, start=2):
            send({"id": number, "method": method, "params": params})
            answer = read_answer(proc, number)
            if answer is not None:
                answers.append(answer)
    finally:
        proc.kill()
        proc.wait()
    return answers


def main() -> int:
    """Run the proof; 0 when the catalogue is listed, a plugin installed and no route existed."""
    ap = argparse.ArgumentParser()
    ap.add_argument("--codex", required=True, help="the unmodified codex binary")
    ap.add_argument(
        "--archive",
        required=True,
        help="plugins-mirror.tar.zst from scripts/plugin_mirror.py build",
    )
    ap.add_argument(
        "--plugin", default="", help="plugin to install (default: the first one listed)"
    )
    args = ap.parse_args()
    work = Path(tempfile.mkdtemp(prefix="t18-real-codex-"))
    state = work / "accounts"
    state.mkdir()
    store = AccountsStore(state / "accounts.db", primary_name="primary", audit_sink=lambda _: None)
    signer = AccountsJwt(state / "signing-key.pem", "https://127.0.0.1", "node-p1", "primary")
    oauth = AccountsOauth(store, signer)
    local = work / "local"
    local.mkdir()
    oauth.plugins = AccountsPluginMirror(
        oauth, archive_path=Path(args.archive), local_index_dir=local, airgapped=lambda: False
    )
    user = store.create_user("t-alice", PASSWORD)
    token = oauth.new_session(user, "codex-cli", "client-1")["access_token"]
    tls_dir = ModelGateTls.ensure(work / "tls", ["localhost", "127.0.0.1"])
    server = HTTPServer(("127.0.0.1", 0), AccountsService.handler_class(oauth))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls_dir / SERVER_CERT, tls_dir / SERVER_KEY)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    primary = f"https://127.0.0.1:{server.server_address[1]}"
    recorder = Recorder()

    home = work / "home"
    (home / "codex").mkdir(parents=True)
    (home / "codex" / "config.toml").write_text(f'chatgpt_base_url = "{primary}/backend-api/"\n')
    sign_in(home / "codex", token)
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home / "codex"),
        "RUST_LOG": "off",
        "SSL_CERT_FILE": str(tls_dir / CA_CERT),
        "HTTPS_PROXY": f"http://127.0.0.1:{recorder.port}",
        "HTTP_PROXY": f"http://127.0.0.1:{recorder.port}",
        "NO_PROXY": "127.0.0.1,localhost",
    }

    routed = external_route_exists()
    say(f"external route present: {routed}")
    listed = rpc(args.codex, env, [("plugin/list", {})])
    market = listed[0]["result"]["marketplaces"][0]
    names = [plugin["name"] for plugin in market["plugins"]]
    say(
        f"catalogue listed by codex: marketplace {market['name']}, {len(names)} plugins, first: {names[:5]}"
    )
    target = args.plugin or names[0]
    install = [("plugin/install", {"pluginName": target, "remoteMarketplaceName": market["name"]})]
    done = rpc(args.codex, env, [*install, ("plugin/list", {})])
    say("plugin/install answer:", json.dumps(done[0])[:600])
    after = done[1]["result"]["marketplaces"][0]["plugins"] if len(done) > 1 else []
    installed = [plugin["name"] for plugin in after if plugin.get("installed")]
    on_disk = sorted(
        str(path.relative_to(home)) for path in (home / "codex").glob("plugins/**/plugin.json")
    )
    say("installed per codex:", installed)
    say("plugin manifests on disk:", on_disk)
    say("vendor connection attempts (recorded, none could connect):", recorder.lines)
    ok = bool(names) and target in installed and not routed and bool(on_disk)
    say("T18 real-codex proof:", "PASS" if ok else "FAIL")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
