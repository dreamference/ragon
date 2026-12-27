#!/usr/bin/env python3
"""The checkout's own gate, accounts and services beside a node that serves, for services_921.py.

    beside.py run STATE --repo CHECKOUT [--minutes 40] [--only STEP,...]   everything, then `back`
    beside.py back STATE                                    puts the box back; may be run again
    beside.py switch on|off                                 only from within a run

The node's model server, gate, settings and accounts are left alone. The run has a HOME of its own in
STATE, with a node id, an account, a key and a certificate, and its gate listens on a free loopback
port. What it shares with the node: the engine (asked for the three routes while the switch is off),
the speech-to-text container (stopped once and started again), the image, and the document index's
model (read only). `switch` does what `ragon-admin server start` does for this feature: it writes the
switch, `node.json` by `ModelGate.write_node_info` and the containers by `ApiSidecars.ensure_on_node`.
A speech-to-text container without its model is first repaired by the step of `server start` for it,
`SpeechSidecar.ensure_on_node`. `back` removes a model that came that way.

Exit codes: those of services_921.py; 2 a condition is missing and nothing was changed; 3 it was
stopped (time or memory); 4 the box is not as before.
"""

import argparse
import contextlib
import fcntl
import getpass
import hashlib
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
from datetime import UTC, datetime
from pathlib import Path

HERE = Path(__file__).resolve()
STT = "dreamference-stt"
NEW = ("dreamference-embeddings", "dreamference-tts")
VOLUME = "dreamference-tts-cache"
IMAGE = "ghcr.io/speaches-ai/speaches:latest-cpu"
STT_URL = "http://127.0.0.1:8100/v1/models"
MODEL = Path(".local/share/dreamference/ragon/models/snowflake-arctic-embed-m-v2.0-int8")
SETTINGS = Path(".config/dreamference/config.toml")
GIB = 2**20  # of the kB in /proc/meminfo
FLOOR = 8  # GiB free, always
STT_MODEL = "Systran/faster-whisper-small"
STT_FETCH_S = 600  # one download of about 0.5 GB
CAPS = 4  # GiB, what the two new containers may take together


def say(line):
    print(f"{datetime.now(UTC):%H:%M:%SZ} {line}", flush=True)


def docker(*arguments, timeout=120):
    ran = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=timeout)
    return ran.returncode, ran.stdout.strip()


def free():
    lines = Path(os.environ.get("MEMINFO", "/proc/meminfo")).read_text().splitlines()
    return next(int(line.split()[1]) for line in lines if line.startswith("MemAvailable")) / GIB


def answers(url):
    try:
        return urllib.request.urlopen(url, timeout=5).status
    except urllib.error.HTTPError as error:
        return error.code
    except (OSError, ValueError):
        return 0


def the_box(home, engine):
    """What must be the same afterwards."""
    code, names = docker("ps", "-a", "--format", "{{.Names}}")
    if code != 0:
        raise SystemExit("docker does not answer")
    look = "{{.Id}} {{.State.Status}} {{.State.StartedAt}}"
    boxes = {}
    for name in sorted(names.split()):
        ident, status, begun = docker("inspect", name, "--format", look)[1].split()
        boxes[name] = [ident, status, "" if name == STT else begun]
    settings = home / SETTINGS
    return {
        "containers": boxes,
        "volumes": sorted(docker("volume", "ls", "--format", "{{.Name}}")[1].split()),
        "image": docker("image", "inspect", IMAGE, "--format", "{{.Id}}")[1],
        "settings": hashlib.sha256(settings.read_bytes()).hexdigest() if settings.is_file() else "",
        "engine": answers(f"{engine}/health"),
        "speech to text": answers(STT_URL),
    }


def missing(box, home, args):
    """Why this box cannot be used, one line each."""
    level = subprocess.run(
        [sys.executable, "-c", "from dreamference.config.dreamference_config import DreamferenceConfig as C; "
         "print(C.resolve_airgapped_level())"],
        capture_output=True, text=True, env={**os.environ, "PYTHONPATH": str(args.repo)}, timeout=60,
    )  # fmt: skip
    model = home / MODEL
    rules = {
        "the checkout has no services (it needs 7b08d2381f)": (
            args.repo / "dreamference/chat/api_sidecars.py"
        ).is_file(),
        f"the engine does not answer at {args.engine}": box["engine"] == 200,
        f"{STT} does not run and answer": box["speech to text"] == 200
        and box["containers"].get(STT, ["", ""])[1] == "running",
        "one of the two new containers is here already": not set(NEW) & set(box["containers"]),
        "port 8201 or 8202 is taken": not any(answers_at(p) for p in (8201, 8202)),
        f"the image {IMAGE} is not here": docker("image", "inspect", IMAGE)[0] == 0,
        "the document index's model is not here (`ragon-admin docs setup`)": all(
            (model / name).is_file() for name in ("model.onnx", "tokenizer.json")
        ),
        f"this box is air-gapped or does not say ({level.stdout.strip()[-40:]!r})": (
            level.stdout.strip() == "off"
        ),
        "this user's service manager ends with the login (no linger), and the guard timer with it": (
            Path("/var/lib/systemd/linger", os.environ.get("USER") or getpass.getuser()).exists()
            or "NO_LINGER_LOOK" in os.environ
        ),
        f"{free():.1f} GiB free, {FLOOR + CAPS + 1} are needed": free() >= FLOOR + CAPS + 1,
    }
    return [why for why, held in rules.items() if not held]


def answers_at(port):
    with socket.socket() as probe:
        probe.settimeout(2)
        return probe.connect_ex(("127.0.0.1", port)) == 0


def lists_the_speech_model():
    with contextlib.suppress(OSError, ValueError):
        return STT_MODEL in [m["id"] for m in json.load(urllib.request.urlopen(STT_URL, timeout=5))["data"]]
    return False


def speech_cache():
    """What the speech-to-text container keeps in its model cache; None when it cannot be read."""
    look = 'cd "${HF_HOME:-$HOME/.cache/huggingface}" && ls -A . hub'
    code, names = docker("exec", STT, "sh", "-c", look)
    return names.split() if code == 0 else None


def repair_speech(repo):
    """The product's own repair of a running speech-to-text container without its model."""
    asked = subprocess.run(
        [sys.executable, "-c", "from dreamference.chat.speech_sidecar import SpeechSidecar as S; "
         "print(S.ensure_on_node(), S.problem)"],
        capture_output=True, text=True, env={**os.environ, "PYTHONPATH": str(repo)}, timeout=120,
    )  # fmt: skip
    begun = time.monotonic()
    while not lists_the_speech_model():
        if asked.returncode != 0 or time.monotonic() - begun > STT_FETCH_S:
            say(f"RED speech to text was not repaired: {(asked.stdout + asked.stderr).strip()[-300:]}")
            return False
        time.sleep(1)
    say(f"right: speech to text had no model; repaired by the product after {time.monotonic() - begun:.0f} s")
    return True


def as_run(state):
    """This process, from here on, lives in the run's own HOME."""
    os.environ["HOME"] = str(state / "home")
    os.environ.pop("CODEX_HOME", None)
    sys.path[:0] = [os.environ["REPO"], str(Path(os.environ["REPO"]) / "tests" / "fixtures")]


def switch(to):
    if not os.environ.get("RUN_STATE"):
        raise SystemExit("only from within a run")
    as_run(Path(os.environ["RUN_STATE"]))
    from dreamference.chat.api_sidecars import ApiSidecars
    from dreamference.vllm_server.model_gate import ModelGate

    settings = Path.home() / SETTINGS
    settings.write_text(f"[features]\nclaude_api = {'true' if to == 'on' else 'false'}\n")
    problems = ApiSidecars.ensure_on_node(airgapped=False)
    ModelGate.write_node_info()
    aside = ", ".join(f"{gb:.2f} GB for {name}" for name, gb in ApiSidecars.allowances())
    print(" ".join(problems) or f"set aside at a start: {aside or 'nothing'}")
    return 1 if problems else 0


def gate_up(state, engine):
    """The gate with its accounts; its process, address, certificate and key."""
    from recorded_engine import with_accounts

    from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
    from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate
    from dreamference.vllm_server.model_gate_tls import STAGED_DIR, ModelGateTls

    GATE_DIR.mkdir(parents=True)
    made = ModelGateTls.ensure(state / "home" / "tls", ["localhost", "127.0.0.1"])
    if not ModelGateTls.stage(made, GATE_DIR):
        raise SystemExit("no certificate")
    AccountsStore.default_path().parent.mkdir(parents=True)
    store = AccountsStore(AccountsStore.default_path(), primary_name="box", audit_sink=id)
    signer = AccountsJwt(state / "home" / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("sample", uuid.uuid4().hex)
    key = store.mint_key("sample", "proof")
    service = AccountsService.server(AccountsOauth(store, signer, log=id), port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    ModelGate.write_node_info()
    (GATE_DIR / "auth.json").write_text(json.dumps({"enforce": True}))
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    folder = Path(os.environ["REPO"]) / "dreamference" / "vllm_server"
    upstream = engine.removeprefix("http://")
    log = (state / "gate.log").open("w")
    process = subprocess.Popen(
        [sys.executable, "-c", with_accounts(folder, service.server_address[1]),
         "--listen", f"127.0.0.1:{port}", "--upstream", upstream, "--state", str(GATE_DIR)],
        stdout=log, stderr=log, env={**os.environ, "PYTHONPATH": os.environ["REPO"]},
    )  # fmt: skip
    for _ in range(60):
        if answers_at(port):
            return process, f"https://127.0.0.1:{port}", GATE_DIR / STAGED_DIR / "ca.pem", key
        time.sleep(0.5)
    process.kill()
    raise SystemExit("the gate does not listen; see gate.log")


def run(args):
    home, state = Path.home(), args.state.resolve()
    if state.exists():
        raise SystemExit(f"{state} is there already: `back` it, then name a new folder")
    box = the_box(home, args.engine)
    if why := missing(box, home, args):
        print("\n".join(f"NOT STARTED: {line}" for line in why))
        return 2
    os.umask(0o077)
    (state / "home" / SETTINGS.parent).mkdir(parents=True)
    cache = speech_cache()
    # Only an empty cache is repaired: what is in another one is not this run's to remove.
    repair = not lists_the_speech_model() and cache is not None and set(cache) == {".:", "hub", "hub:"}
    box |= {"repair": repair}
    box |= {"home": str(home), "address": args.engine, "repo": str(args.repo), "pid": os.getpid()}
    (state / "before.json").write_text(json.dumps(box, indent=1))
    (state / "home" / ".config/dreamference/node-id").write_text(f"{uuid.uuid4()}\n")
    model = state / "home" / MODEL
    model.parent.mkdir(parents=True)
    model.symlink_to((home / MODEL).resolve())
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(3))
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    # Also when this process is killed: the user's service manager puts the box back.
    guard = ["systemd-run", "--user", "--quiet", "--collect", "--unit=back921",
             f"--on-active={args.minutes * 60 + 30}", f"--setenv=PATH={os.environ['PATH']}",
             sys.executable, str(HERE), "back", str(state)]  # fmt: skip
    if subprocess.run(guard).returncode != 0:
        shutil.rmtree(state)
        print("NOT STARTED: no guard timer")
        return 2
    say(f"started, {free():.1f} GiB free, at most {args.minutes} min and then `back`")
    ended, gate, child = 3, None, None
    repaired = True
    try:
        if repair:
            repaired = repair_speech(args.repo)
        os.environ |= {"REPO": str(args.repo), "RUN_STATE": str(state)}
        as_run(state)
        gate, url, ca, key = gate_up(state, args.engine)
        command = [sys.executable, str(HERE.with_name("services_921.py")), "--url", url, "--ca", str(ca),
                   "--out", str(state / "result.json"), "--only", args.only,
                   "--switch", args.switch or f"{sys.executable} {HERE} switch", *args.more]  # fmt: skip
        child = subprocess.Popen(
            command, env={**os.environ, "RAGON_API_KEY": key}, start_new_session=True
        )
        del key
        until, least = time.monotonic() + args.minutes * 60, free()
        while child.poll() is None:
            least = min(least, free())
            if least < FLOOR or time.monotonic() > until:
                say(f"STOPPED: {least:.1f} GiB free at the least, floor {FLOOR}; or the time is up")
                break
            time.sleep(1)
        else:
            ended = child.returncode
        say(f"least free memory {least:.1f} GiB")
    finally:
        if child and child.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
            child.wait()
        if gate:
            gate.terminate()
            gate.wait(10)
        as_before = back(state)
    return (ended or int(not repaired)) if as_before else 4


def back(state):
    """Removes what the run made, starts speech to text and compares; True when all is as before."""
    state = state.resolve()
    with (state / "back.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if (state / "restored").exists():
            return True
        box = json.loads((state / "before.json").read_text())
        if box["pid"] != os.getpid():
            with contextlib.suppress(OSError):
                if b"beside.py\0run" in Path(f"/proc/{box['pid']}/cmdline").read_bytes():
                    os.kill(box["pid"], signal.SIGKILL)
            end(state)
        # By name: `missing` saw that neither was here, so both are this run's.
        for name in NEW:
            docker("rm", "-f", "-v", name)
        if VOLUME not in box["volumes"]:
            docker("volume", "rm", VOLUME)
        if docker("inspect", STT, "--format", "{{.State.Status}}")[1] != "running":
            docker("start", STT)
        if box.get("repair"):
            # The cache was empty: the model, the fetch's folder and the hub client's `xet` are this run's.
            made = "ragon-fetch xet hub/models--" + STT_MODEL.replace("/", "--") + " hub/.locks"
            # The restart first: it ends a fetch that still runs.
            docker("restart", STT)
            docker("exec", STT, "sh", "-c", f'cd "${{HF_HOME:-$HOME/.cache/huggingface}}" && rm -rf {made}')
        until = time.monotonic() + 180
        while answers(STT_URL) != 200 and time.monotonic() < until:
            time.sleep(1)
        now = the_box(Path(box["home"]), box["address"])
        wrong, others = compare(box, now)
        if box.get("repair") and set(speech_cache() or ["unread"]) != {".:", "hub", "hub:"}:
            wrong.append("the model cache of speech to text is not empty again")
        (state / "after.json").write_text(json.dumps(now, indent=1))
        for line in others:
            say(f"changed meanwhile, not by this run: {line}")
        for line in wrong:
            say(f"NOT AS BEFORE: {line}")
        shutil.rmtree(state / "home", ignore_errors=True)  # the key and the account
        if not wrong:
            (state / "restored").touch()
            subprocess.run(["systemctl", "--user", "stop", "back921.timer"], capture_output=True)
            say("restored: the node's containers, settings, engine and speech to text as before")
        return not wrong


def compare(box, now):
    """What this run may have changed and is not as before; and what others changed meanwhile."""
    wrong = [f"{w}: {box[w]} -> {now[w]}" for w in ("settings", "engine", "speech to text", "image") if box[w] != now[w]]
    others = []
    for name in sorted({*box["containers"], *now["containers"]}):
        was, is_now = box["containers"].get(name), now["containers"].get(name)
        if was != is_now:
            ours = name.startswith("dreamference-")  # the node's own, and the two of this run
            (wrong if ours else others).append(f"{name}: {was} -> {is_now}")
    for name in sorted({*box["volumes"]} ^ {*now["volumes"]}):
        (wrong if name == VOLUME else others).append(f"volume {name}")
    return wrong, others


def end(state):
    """Ends what a killed run left: every process that carries this run's mark, by its number."""
    mark = f"RUN_STATE={state}".encode()
    for entry in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if int(entry.name) != os.getpid() and mark in (entry / "environ").read_bytes().split(b"\0"):
                os.kill(int(entry.name), signal.SIGKILL)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("do", choices=("run", "back", "switch"))
    parser.add_argument("state")
    parser.add_argument("--repo", type=lambda p: Path(p).resolve())
    parser.add_argument("--engine", default="http://127.0.0.1:18000")
    parser.add_argument("--minutes", type=float, default=40)
    parser.add_argument("--only", default="off,on,down,memory,back")
    parser.add_argument("--switch", help="another switch command, for the rehearsal")
    args, args.more = parser.parse_known_args()
    if args.do == "switch":
        return switch(args.state)
    args.state = Path(args.state)
    if args.do == "back":
        return 0 if back(args.state) else 4
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
