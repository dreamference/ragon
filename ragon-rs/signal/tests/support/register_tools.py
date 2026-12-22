#!/usr/bin/env python3
"""Stand-ins for every program `ragon signal setup --number` starts: sudo, curl, sha256sum, ragon,
hostname and the bridge binary, and behind `sudo` a signal-cli that keeps the registration state
signal-cli keeps (nothing may follow `register` before the code is verified). `init` is the real
bridge's own, under the scratch root; as `signal-cli` this file serves the bridge that starts then."""

import json
import os
import subprocess
import sys
from pathlib import Path

NAME = Path(sys.argv[0]).name
# signal-cli is started by the bridge, which hands on no variable of this test.
HOME = Path(os.environ.get("REGISTER_PEER_HOME") or Path(sys.argv[0]).parent.parent)
ARGS = sys.argv[1:]
CODE = "123456"


def note(*words):
    with (HOME / "calls.jsonl").open("a") as log:
        log.write(json.dumps(list(words)) + "\n")


def signal_cli(args):
    config, account, command = args[1], args[3], args[4:]
    note("signal-cli", config, account, *command)
    marker = HOME / "state.json"
    state = json.loads(marker.read_text()) if marker.exists() else {}
    verb = command[0]
    if verb == "register":
        if "--captcha" not in command:
            sys.exit("Captcha required for verification, use --captcha CAPTCHA")
        state = {"account": account, "registered": True}
    elif verb == "verify":
        if not state.get("registered") or state["account"] != account:
            sys.exit("User is not registered.")
        if command[1:] != [CODE]:
            sys.exit("Verification failed: wrong code")
        state["verified"] = True
    elif not state.get("verified"):
        sys.exit("User is not registered.")
    marker.write_text(json.dumps(state))


def init(args):
    """Write the bridge's settings with the real program, its folders under the scratch root."""
    args = list(args)
    state = args.index("--state") + 1
    args[state] = str(HOME / "root" / args[state].lstrip("/"))
    args[args.index("--signal-cli") + 1] = str(HOME / "bin/signal-cli")
    Path(args[state]).mkdir(parents=True, exist_ok=True)
    subprocess.run([os.environ["REGISTER_BRIDGE"], *args], check=True)


def serve(args):
    """Answer a started bridge as signal-cli does, for the registered account only."""
    account = args[args.index("-a") + 1]
    state = json.loads((HOME / "state.json").read_text())
    if account != state["account"] or not state.get("verified"):
        sys.exit(f"User {account} is not registered.")
    note("signal-cli serves", args[args.index("--config") + 1], account)
    for line in sys.stdin:
        call = json.loads(line)
        print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": []}), flush=True)


def sudo(args):
    if args[:1] != ["-u"]:
        note("sudo", *args)
        return
    command = args[2:]
    if command[0] == "env":
        command = command[1:]
        while "=" in command[0]:
            command = command[1:]
    if Path(command[0]).name == "signal-cli":
        signal_cli(command[1:])
    elif command[0] == "sh":
        target = command[2].split("cat > ", 1)[1]
        kept = HOME / "kept" / target.lstrip("/")
        kept.parent.mkdir(parents=True, exist_ok=True)
        kept.write_text(sys.stdin.read())
    else:
        given = sys.stdin.read().strip() if command[1] == "pair" else ""
        note("bridge", *command[1:], *([given] if given else []))
        if command[1] == "init":
            init(command[1:])
        if command[1] == "bind":
            status = HOME / "root/run/ragon-signal/status.json"
            status.parent.mkdir(parents=True, exist_ok=True)
            status.write_text('{"ownerPaired": true}')
            print("OWNER-CODE-42")


if NAME == "sudo":
    sudo(ARGS)
elif NAME == "signal-cli":
    serve(ARGS)
elif NAME == "ragon":
    note("ragon", *ARGS)
    if ARGS == ["web", "status"]:
        print("ragon web is running on port 3177")
    elif ARGS == ["web", "pair"]:
        print("Pairing code: 1234 5678")
    elif ARGS[:2] == ["pair", "signal"]:
        sys.exit(3)  # a node without accounts
    else:
        sys.exit(f"unexpected: ragon {ARGS}")
elif NAME == "hostname":
    print("test-node")
else:
    note(NAME, *ARGS)
