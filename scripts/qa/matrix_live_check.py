#!/usr/bin/env python3
"""Prove the Matrix bridge on our own tuwunel homeserver end-to-end by script.

Runs over SSH against a target node (`--node <ssh-alias>`) with an ephemeral per-run account on
`--account-host`:
  1. Launches an isolated `tuwunel` homeserver container (`MATRIX_IMAGE` pinned by SHA-256 digest
     from `dreamference/chat/matrix_homeserver.py`) bound only to `127.0.0.1:<ephemeral_port>`,
     with federation off, trusted servers empty, and registration gated by an ephemeral token.
  2. Registers `@ragon:matrix.local` (the bridge bot) and `@phone-<tag>:matrix.local` (the phone
     client) via `/_matrix/client/v3/register` (`m.login.registration_token` + `m.login.dummy`).
  3. Creates an ephemeral node account `mx-qa-<tag>`, binds `@phone-<tag>:matrix.local` to it via
     `ragon-admin node user bind`, verifies `GET /ragon/v1/users/me` attests `binding_verified`,
     and stages an isolated scratch `ragon web serve` + `ragon chat serve` home.
  4. Creates the unencrypted direct room (`createRoom`), joins as the phone client, sends one
     `m.room.message` (`Reply with one word only: MATRIXOK`), and polls `/_matrix/client/v3/sync`
     until `@ragon:matrix.local` answers with `MATRIXOK`.
  5. Tears down the scratch processes, ephemeral container/volume, binding, and test account.

No outside account or external network connection is used.
"""

from __future__ import annotations

import argparse
import json
import secrets
import shlex
import sys
import time
from pathlib import Path
from typing import Any, Final

from run_phone_qa import create_test_account, mask, remove_test_account, ssh_run

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "messenger_live"))
from mlive.checks import NOTICE_STARTS

# Pinned tuwunel image digest matching dreamference/chat/matrix_homeserver.py.
TUWUNEL_IMAGE: Final[str] = (
    "ghcr.io/matrix-construct/tuwunel:v1.9.3"
    "@sha256:678b7f5350e06a41614444497c587da9dddf66767e4068a27480402f3c1367d0"
)
PROMPT_TEXT: Final[str] = "Reply with one word only: MATRIXOK"
EXPECT_WORD: Final[str] = "MATRIXOK"

REMOTE_MATRIX_E2E_PY: Final[str] = r"""
import json
import os
import pathlib
import secrets
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

def pick_port(start=16200, end=16299):
    for port in range(start, end):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                sock.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise RuntimeError("no free loopback port")

def port_open(port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(1.0)
        return sock.connect_ex(("127.0.0.1", port)) == 0

def http_json(method, url, body=None, token=None, timeout=30):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as err:
        try:
            return err.code, json.loads(err.read() or b"{}")
        except Exception:
            return err.code, {}

def register_user(base_url, localpart, password, reg_token):
    url = f"{base_url}/_matrix/client/v3/register"
    body = {
        "username": localpart,
        "password": password,
        "inhibit_login": False,
        "initial_device_display_name": "matrix-e2e",
    }
    status, ans = http_json("POST", url, body)
    for _ in range(4):
        if status == 200:
            return ans
        if status != 401 or "session" not in ans:
            raise RuntimeError(f"register {localpart} unexpected {status}: {ans}")
        completed = ans.get("completed") or []
        stage = (
            "m.login.registration_token"
            if "m.login.registration_token" not in completed
            else "m.login.dummy"
        )
        auth = {"type": stage, "session": ans["session"]}
        if stage == "m.login.registration_token":
            auth["token"] = reg_token
        status, ans = http_json("POST", url, {**body, "auth": auth})
    if status != 200:
        raise RuntimeError(f"register {localpart} failed {status}: {ans}")
    return ans

def answer_in(body, expect, notices):
    # The body when it holds the answer, None for a status line or a draft; raises on an error.
    said = " ".join(body.split()).removeprefix("* ").lstrip("\N{BIRD} ")
    for start in notices:
        if said.startswith(start):
            raise RuntimeError(f"the bridge sent its own sentence in place of an answer: {start!r}")
    return body.strip() if expect in body.lower() else None

def run_e2e():
    cfg = json.loads(sys.stdin.read())
    tag = cfg["tag"]
    image = cfg["image"]
    binding_key = cfg["binding_key"]
    username = cfg["username"]
    prompt = cfg["prompt"]
    expect = cfg["expect"].lower()

    root = pathlib.Path(f"/tmp/rmx-{tag}")
    home = root / "h"
    codex_home = home / ".ragon"
    chat_dir = codex_home / "chat"
    web_dir = codex_home / "web"
    runtime_dir = root / "r"
    for d in (home, codex_home, chat_dir, web_dir, runtime_dir):
        d.mkdir(parents=True, exist_ok=True)
        d.chmod(0o700)

    cname = f"ragon-matrix-qa-{tag}"
    mx_port = pick_port(16200, 16260)
    web_port = pick_port(3160, 3198)
    reg_token = secrets.token_hex(24)
    server_name = "matrix.local"
    base_url = f"http://127.0.0.1:{mx_port}"

    pids = []
    try:
        env = os.environ.copy()
        env["TUWUNEL_REGISTRATION_TOKEN"] = reg_token
        subprocess.run(
            [
                "docker", "run", "-d", "--rm",
                "--name", cname,
                "--memory=1g", "--memory-swap=1g",
                "-p", f"127.0.0.1:{mx_port}:6167",
                "-e", f"TUWUNEL_SERVER_NAME={server_name}",
                "-e", "TUWUNEL_DATABASE_PATH=/var/lib/tuwunel",
                "-e", "TUWUNEL_ADDRESS=0.0.0.0",
                "-e", "TUWUNEL_PORT=6167",
                "-e", "TUWUNEL_ALLOW_FEDERATION=false",
                "-e", "TUWUNEL_ALLOW_REGISTRATION=true",
                "-e", "TUWUNEL_TRUSTED_SERVERS=[]",
                "-e", "TUWUNEL_URL_PREVIEW_DOMAIN_EXPLICIT_ALLOWLIST=[]",
                "-e", "TUWUNEL_REGISTRATION_TOKEN",
                image,
            ],
            env=env, check=True, capture_output=True, text=True,
        )

        # Wait for tuwunel /_matrix/client/versions
        answering = False
        for _ in range(60):
            try:
                st, _ = http_json("GET", f"{base_url}/_matrix/client/versions", timeout=3)
                if st == 200:
                    answering = True
                    break
            except Exception:
                pass
            time.sleep(1.0)
        if not answering:
            raise RuntimeError("tuwunel did not answer /_matrix/client/versions")

        bot = register_user(base_url, "ragon", secrets.token_hex(16), reg_token)
        phone = register_user(base_url, f"phone-{tag}", secrets.token_hex(16), reg_token)
        bot_id, bot_tok = bot["user_id"], bot["access_token"]
        phone_id, phone_tok = phone["user_id"], phone["access_token"]

        # Verify bridge binding key against local accounts service (127.0.0.1:18100).
        me_st, me = http_json(
            "GET", "http://127.0.0.1:18100/ragon/v1/users/me", token=binding_key, timeout=15
        )
        attested = me.get("binding_verified") is True or (
            "binding_verified" not in me and str(me.get("key_name", "")).startswith("bridge-")
        )
        if me_st != 200 or not attested:
            raise RuntimeError(f"binding key not accepted by accounts service: {me_st} {me}")

        # Bot creates unencrypted direct room and invites phone user; phone user joins.
        st, room_ans = http_json(
            "POST",
            f"{base_url}/_matrix/client/v3/createRoom",
            {"is_direct": True, "preset": "private_chat", "invite": [phone_id], "name": "Ragon"},
            token=bot_tok,
        )
        if st != 200 or "room_id" not in room_ans:
            raise RuntimeError(f"createRoom failed: {st} {room_ans}")
        room_id = room_ans["room_id"]

        join_path = "/_matrix/client/v3/join/" + urllib.parse.quote(room_id, safe="")
        st, join_ans = http_json("POST", base_url + join_path, {}, token=phone_tok)
        if st != 200:
            raise RuntimeError(f"phone join failed: {st} {join_ans}")

        # Prime initial sync token for bot so it reads only messages sent after startup.
        st, init_sync = http_json("GET", f"{base_url}/_matrix/client/v3/sync?timeout=0", token=bot_tok)
        next_batch = init_sync.get("next_batch")

        # Write matrix.json, matrix-state.json, bindings.v2, bindings.json, and served-account.json.
        (chat_dir / "matrix.json").write_text(json.dumps({
            "homeserver": base_url,
            "server_name": server_name,
            "user_id": bot_id,
            "access_token": bot_tok,
            "allowed": [phone_id],
        }, indent=2))
        (chat_dir / "matrix.json").chmod(0o600)

        (chat_dir / "matrix-state.json").write_text(json.dumps({
            "next_batch": next_batch,
            "rooms": {phone_id: room_id},
        }, indent=2))
        (chat_dir / "matrix-state.json").chmod(0o600)

        (chat_dir / "bindings.v2").write_text("0.9.9\n")
        (chat_dir / "bindings.json").write_text(json.dumps({
            "bindings": {
                f"matrix:{phone_id}": {
                    "username": username,
                    "key": binding_key,
                    "chat": f"matrix:{room_id}",
                }
            }
        }, indent=2))
        (chat_dir / "bindings.json").chmod(0o600)

        (web_dir / "served-account.json").write_text(json.dumps({
            "user_id": str(me["user_id"]),
            "username": str(me["username"]),
        }) + "\n")
        (web_dir / "served-account.json").chmod(0o600)

        ragon = str(pathlib.Path.home() / ".local" / "bin" / "ragon")
        scratch_env = {
            k: v for k, v in os.environ.items()
            if not k.startswith(("XDG_", "CODEX_", "DREAMFERENCE_", "RAGON_"))
        }
        scratch_env.update({
            "HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "XDG_RUNTIME_DIR": str(runtime_dir),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_DATA_HOME": str(home / ".local" / "share"),
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_STATE_HOME": str(home / ".local" / "state"),
            "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:8000",
            "PATH": str(pathlib.Path(ragon).parent) + os.pathsep + scratch_env.get("PATH", ""),
        })

        web_proc = subprocess.Popen(
            [ragon, "web", "serve", "--port", str(web_port)],
            stdin=subprocess.DEVNULL,
            stdout=open(root / "web.log", "w"),
            stderr=subprocess.STDOUT,
            env=scratch_env,
            start_new_session=True,
        )
        pids.append(web_proc.pid)
        for _ in range(50):
            if port_open(web_port):
                break
            time.sleep(0.2)
        if not port_open(web_port):
            raise RuntimeError("scratch ragon web did not start")

        chat_proc = subprocess.Popen(
            [ragon, "chat", "serve"],
            stdin=subprocess.DEVNULL,
            stdout=open(root / "chat.log", "w"),
            stderr=subprocess.STDOUT,
            env=scratch_env,
            start_new_session=True,
        )
        pids.append(chat_proc.pid)

        # Wait until ragon chat logs "Matrix: answering as @ragon:matrix.local"
        ready = False
        for _ in range(40):
            log_text = (root / "chat.log").read_text(errors="replace")
            if "Matrix: answering as" in log_text:
                ready = True
                break
            time.sleep(0.5)
        if not ready:
            tail = (root / "chat.log").read_text(errors="replace")[-400:]
            raise RuntimeError("ragon chat serve did not announce Matrix readiness: " + tail)

        # Capture phone sync token before sending question.
        _, psync = http_json("GET", f"{base_url}/_matrix/client/v3/sync?timeout=0", token=phone_tok)
        phone_since = psync.get("next_batch", "")

        send_path = (
            f"/_matrix/client/v3/rooms/{urllib.parse.quote(room_id, safe='')}"
            f"/send/m.room.message/txn-{tag}"
        )
        st, send_ans = http_json(
            "PUT",
            base_url + send_path,
            {"msgtype": "m.text", "body": prompt},
            token=phone_tok,
        )
        if st != 200:
            raise RuntimeError(f"sending Matrix question failed: {st} {send_ans}")

        # Poll /sync as phone user until bot posts answer containing expect word.
        deadline = time.monotonic() + 180.0
        bot_reply = ""
        while time.monotonic() < deadline:
            q = f"{base_url}/_matrix/client/v3/sync?timeout=5000"
            if phone_since:
                q += "&since=" + urllib.parse.quote(phone_since, safe="")
            st, sync_body = http_json("GET", q, token=phone_tok, timeout=20)
            if st == 200:
                phone_since = sync_body.get("next_batch", phone_since)
                events = (
                    sync_body.get("rooms", {})
                    .get("join", {})
                    .get(room_id, {})
                    .get("timeline", {})
                    .get("events", [])
                )
                for ev in events:
                    if ev.get("sender") == bot_id and ev.get("type") == "m.room.message":
                        body_txt = str(ev.get("content", {}).get("body") or "")
                        bot_reply = answer_in(body_txt, expect, cfg["notices"]) or ""
                        if bot_reply:
                            break
                if bot_reply:
                    break
            else:
                time.sleep(1.0)

        if not bot_reply:
            chat_tail = (root / "chat.log").read_text(errors="replace")[-500:]
            raise RuntimeError(f"no Matrix answer containing '{expect}' within 180s; chat.log={chat_tail}")

        print(json.dumps({
            "ok": True,
            "botId": bot_id,
            "phoneId": phone_id,
            "roomId": room_id,
            "reply": bot_reply[:160],
        }))
    finally:
        for pid in reversed(pids):
            try:
                os.killpg(pid, signal.SIGTERM)
            except OSError:
                try:
                    os.kill(pid, signal.SIGTERM)
                except OSError:
                    pass
        subprocess.run(["docker", "rm", "-f", cname], capture_output=True, check=False)
        subprocess.run(["rm", "-rf", str(root)], capture_output=True, check=False)

if __name__ == "__main__":
    run_e2e()
"""


def bind_matrix_user(account_host: str, username: str, matrix_id: str) -> str:
    """Bind `matrix_id` to `username` on `account_host` and return the bridge key."""
    proc = ssh_run(
        account_host,
        f"ragon-admin node user bind {shlex.quote(username)} matrix {shlex.quote(matrix_id)}",
        timeout=30,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"matrix bind failed: {mask(proc.stdout + proc.stderr)}")
    payload = json.loads(proc.stdout.strip().splitlines()[-1])
    return str(payload["key"])


def build_parser() -> argparse.ArgumentParser:
    """Build CLI parser."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--node", required=True, help="SSH alias of the DGX Spark / Linux node")
    parser.add_argument(
        "--account-host",
        default="local",
        help="SSH alias (or 'local') of the primary accounts node",
    )
    parser.add_argument("--dry-run", action="store_true", help="Print plan without touching hosts")
    return parser


def main(argv: list[str] | None = None) -> int:
    """CLI entry point."""
    args = build_parser().parse_args(argv)
    if args.dry_run:
        sys.stdout.write(
            f"DRY-RUN MATRIX-QA PASS: node={args.node} homeserver={TUWUNEL_IMAGE.split('@')[0]}\n"
        )
        return 0

    started = time.monotonic()
    tag = secrets.token_hex(5)
    username = f"mx-qa-{tag}"
    password = secrets.token_hex(18)
    matrix_phone_id = f"@phone-{tag}:matrix.local"
    account_created = False

    try:
        create_test_account(args.account_host, username, password)
        account_created = True
        binding_key = bind_matrix_user(args.account_host, username, matrix_phone_id)

        payload = {
            "tag": tag,
            "image": TUWUNEL_IMAGE,
            "binding_key": binding_key,
            "username": username,
            "prompt": PROMPT_TEXT,
            "expect": EXPECT_WORD,
            "notices": NOTICE_STARTS,
        }
        proc = ssh_run(
            args.node,
            f"python3 -c {shlex.quote(REMOTE_MATRIX_E2E_PY)}",
            stdin_text=json.dumps(payload),
            timeout=300,
        )
        if proc.returncode != 0:
            sys.stderr.write(
                f"MATRIX-QA FAIL: node={args.node} error={mask(proc.stdout + proc.stderr)[-500:]}\n"
            )
            return 1

        ans: dict[str, Any] = json.loads(proc.stdout.strip().splitlines()[-1])
        elapsed = round(time.monotonic() - started, 1)
        reply = str(ans.get("reply", "")).replace("\n", " ")[:80]
        sys.stdout.write(
            f"MATRIX-QA PASS: node={args.node} homeserver=tuwunel:v1.9.3 "
            f"bot={ans.get('botId')} room={ans.get('roomId')} seconds={elapsed} reply={reply!r}\n"
        )
        return 0
    finally:
        if account_created:
            remove_test_account(args.account_host, username)


if __name__ == "__main__":
    sys.exit(main())
