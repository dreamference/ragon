#!/usr/bin/env python3
"""Stand-ins for every program `ragon signal setup --number` starts: sudo, curl, sha256sum, ragon,
hostname and the bridge binary, and behind `sudo` a signal-cli that keeps the registration state
signal-cli keeps (nothing may follow `register` before the code is verified).

With REGISTER_LIVE_BRIDGE, the path of the real bridge binary, the node is live: the bridge's own
commands are that binary's, `/var/lib`, `/run` and `/etc` are the scratch root's, and `systemctl`
starts and stops the bridge from its unit file, with the signal-cli below as its signal-cli."""

import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

HOME = Path(os.environ["REGISTER_PEER_HOME"])
NAME = Path(sys.argv[0]).name
ARGS = sys.argv[1:]
CODE = "123456"
LIVE = os.environ.get("REGISTER_LIVE_BRIDGE")
ROOT = HOME / "root"
UNITS = Path("/etc/systemd/system")
BRIDGE = "/usr/local/lib/ragon/ragon-signal"


def note(*words):
    with (HOME / "calls.jsonl").open("a") as log:
        log.write(json.dumps(list(words)) + "\n")


def rooted(path):
    return ROOT / str(path).lstrip("/")


def registration(config):
    """The file of what one bridge's signal-cli folder has registered."""
    return HOME / f"{Path(config).parent.name}.json"


def signal_cli(args):
    config, account, command = args[1], args[3], args[4:]
    note("signal-cli", config, account, *command)
    marker = registration(config)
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
    elif verb == "removePin" and (HOME / "refuse-unlock").exists():
        sys.exit("fixture could not reach Signal")
    marker.write_text(json.dumps(state))


def signal_cli_daemon(args):
    """`signal-cli … jsonRpc`: runs only for the account its folder has registered. The owner's
    phone first sends the pairing code, and `/help` whenever the bridge starts after that."""
    config, account = args[1], args[3]
    folder = Path(config).parent.name
    note("daemon", folder, account)
    marker = registration(config)
    state = json.loads(marker.read_text()) if marker.exists() else {}
    if not state.get("verified") or state["account"] != account:
        sys.exit(f"User {account} is not registered.")
    lock = threading.Lock()

    def say(value):
        with lock:
            print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

    def phone():
        code = HOME / f"{folder}.code"
        text = "/help"
        if code.exists():
            text = code.read_text()
            code.unlink()
        data = {"timestamp": time.time_ns() // 1_000_000}
        envelope = {"sourceUuid": "owner", "sourceDevice": 1, **data}
        envelope["dataMessage"] = {"message": text}
        say({"method": "receive", "params": {"envelope": envelope}})

    threading.Timer(0.5, phone).start()
    for line in sys.stdin:
        call = json.loads(line)
        result = {"timestamp": call["id"]}
        if call["method"] == "listIdentities":
            result = [{"uuid": "owner", "fingerprint": "fp", "trustLevel": "TRUSTED_VERIFIED"}]
        elif call["method"] == "send":
            note("sent", folder, account, call["params"].get("message", ""))
        say({"id": call["id"], "result": result})


def systemctl(verb, unit):
    """What systemd does for `enable --now` and `disable --now`, without the enablement."""
    name, _, instance = unit.removesuffix(".service").partition("@")
    pid_file = HOME / f"{unit}.pid"
    if verb == "enable":
        if pid_file.exists():  # it runs already
            return
        file = rooted(UNITS / (f"{name}@.service" if instance else unit))
        [start] = [
            line.removeprefix("ExecStart=").replace("%i", instance).split()
            for line in file.read_text().splitlines()
            if line.startswith("ExecStart=")
        ]
        if start[0] != BRIDGE:
            sys.exit(f"unexpected ExecStart: {start}")
        with (HOME / f"{unit}.log").open("a") as log:
            bridge = subprocess.Popen(
                [LIVE, *(str(rooted(word)) if word[0] == "/" else word for word in start[1:])],
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
        pid_file.write_text(str(bridge.pid))
    elif pid_file.exists():
        process = Path("/proc") / pid_file.read_text()
        os.kill(int(process.name), signal.SIGTERM)
        deadline = time.monotonic() + 20
        while process.exists() and ") Z " not in (process / "stat").read_text():
            if time.monotonic() > deadline:
                sys.exit(f"{unit} did not stop")
            time.sleep(0.05)
        pid_file.unlink()
        shutil.rmtree(ROOT / "run" / (f"{name}-{instance}" if instance else name))


def live_root(args):
    if args[:2] == ["install", "-d"]:
        rooted(args[-1]).mkdir(parents=True, exist_ok=True)
    elif args[0] == "tee":
        rooted(args[1]).parent.mkdir(parents=True, exist_ok=True)
        rooted(args[1]).write_text(sys.stdin.read())
    elif args[0] == "systemctl" and args[2:3] == ["--now"]:
        systemctl(args[1], args[3])


def live_bridge(args, given):
    state = rooted(args[args.index("--state") + 1])
    words = [str(rooted(word)) if word.startswith("/var/lib/") else word for word in args]
    if args[0] == "init":
        words[words.index("--signal-cli") + 1] = str(HOME / "bin/signal-cli")
    done = subprocess.run(
        [LIVE, *words], input=given, stdout=subprocess.PIPE, text=True, check=False
    )
    if args[0] == "bind":
        (HOME / f"{state.name}.code").write_text(done.stdout.strip())
    print(done.stdout, end="")
    sys.exit(done.returncode)


def sudo(args):
    if args[:1] != ["-u"]:
        note("sudo", *args)
        if LIVE:
            live_root(args)
        return
    command = args[2:]
    if command[0] == "env":
        command = command[1:]
        while "=" in command[0]:
            command = command[1:]
    if Path(command[0]).name == "signal-cli":
        signal_cli(command[1:])
    elif command[0] == "cat":
        if (HOME / "refuse-pin-read").exists():
            sys.exit("fixture could not read PIN")
        print((HOME / "kept" / command[1].lstrip("/")).read_text(), end="")
    elif command[0] == "sh":
        if (HOME / "refuse-pin-write").exists():
            sys.exit("fixture could not save PIN")
        target = command[2].split("cat > ", 1)[1]
        kept = HOME / "kept" / target.lstrip("/")
        kept.parent.mkdir(parents=True, exist_ok=True)
        kept.write_text(sys.stdin.read())
    elif command[:2] == ["ls", "-A"]:
        folders = [rooted(command[2]), HOME / "kept" / command[2].lstrip("/")]
        if not any(folder.is_dir() for folder in folders):
            sys.exit(f"ls: cannot access '{command[2]}': No such file or directory")
        for name in sorted({p.name for f in folders if f.is_dir() for p in f.iterdir()}):
            print(name)
    else:
        given = sys.stdin.read().strip() if command[1] == "account-bind" else ""
        note("bridge", *command[1:], *([given] if given else []))
        if command[1] == "account" and (HOME / "refuse-settings").exists():
            sys.exit("fixture could not read settings")
        if command[1] == "bind" and (HOME / "refuse-code").exists():
            sys.exit("fixture could not make the owner's code")
        # A bridge from 0.9.9 or older has no `credential` command: it prints its usage.
        if command[1] == "credential" and (HOME / "oldest-bridge").exists():
            print("Usage: ragon signal setup [--name NAME] | remove [--name NAME]", file=sys.stderr)
            sys.exit(2)
        # A bridge binary installed before `credential --strict`: what it answers.
        if command[1] == "credential" and "--strict" in command and (HOME / "old-bridge").exists():
            print("`ragon signal credential` takes no `--strict`", file=sys.stderr)
            sys.exit(2)
        if LIVE:
            live_bridge(command[1:], given)
        elif command[1] == "bind":
            status = HOME / "root/run/ragon-signal/status.json"
            status.parent.mkdir(parents=True, exist_ok=True)
            status.write_text('{"ownerPaired": true}')
            print("OWNER-CODE-42")


if NAME == "sudo":
    sudo(ARGS)
elif NAME == "signal-cli":
    signal_cli_daemon(ARGS)
elif NAME == "ragon":
    note("ragon", *ARGS)
    if ARGS == ["web", "status"]:
        print(f"ragon web is running on port {os.environ.get('REGISTER_WEB_PORT', '3177')}")
    elif ARGS == ["login", "status", "--json"]:
        print(json.dumps({"reachable": True, "accounts": True, "setup": False, "signedIn": True}))
    elif ARGS[:3] == ["pair", "signal", "--identity"] and ARGS[4] == "--remove":
        if (HOME / "accounts-off").exists():
            sys.exit("fixture accounts are disabled")
        if (HOME / "switched-account").exists() and ARGS[5:] == ["--owner", "fixture"]:
            sys.exit("Sign in as fixture to remove the binding.")
    elif ARGS[:2] == ["web", "revoke"]:
        # No setup pairs a `ragon web` device any more, so this is what `ragon web` answers.
        sys.exit(f"No paired device is called {ARGS[2]}; `ragon web devices` lists them.")
    elif ARGS[:3] == ["pair", "signal", "--identity"] and ARGS[4] == "--out":
        if (HOME / "refuse-pair").exists():
            sys.exit("fixture refused Signal pairing")
        binding = {"username": "fixture", "key": "sk-ragon-fixture", "identity": ARGS[3]}
        Path(ARGS[5]).write_text(json.dumps(binding))
    else:
        sys.exit(f"unexpected: ragon {ARGS}")
elif NAME == "hostname":
    print("test-node")
else:
    note(NAME, *ARGS)
