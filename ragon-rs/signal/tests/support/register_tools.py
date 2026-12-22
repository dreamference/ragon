#!/usr/bin/env python3
"""Stand-ins for every program `ragon signal setup --number` starts: sudo, curl, sha256sum, ragon,
hostname and the bridge binary, and behind `sudo` a signal-cli that keeps the registration state
signal-cli keeps (nothing may follow `register` before the code is verified)."""

import json
import os
import sys
from pathlib import Path

HOME = Path(os.environ["REGISTER_PEER_HOME"])
NAME = Path(sys.argv[0]).name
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
        if command[1] == "bind":
            status = HOME / "root/run/ragon-signal/status.json"
            status.parent.mkdir(parents=True, exist_ok=True)
            status.write_text('{"ownerPaired": true}')
            print("OWNER-CODE-42")


if NAME == "sudo":
    sudo(ARGS)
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
