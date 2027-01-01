"""One of the Advisor boxes on this machine, each a home folder with its own ports and keys.

Run as a program it is that box: the shipped `ragon-admin advisor` command (`admin ...`) or the shipped
node dispatcher behind the pairing's forced command (`serve`), with only the ports, the checkpoint's
download and the link measurement replaced. The `ssh` in a box's `bin` runs the asked box's dispatcher.
`<home>/box.json` holds the ports, the other homes and what makes this box different, if anything.
"""

import errno
import json
import os
import re
import socket
import subprocess
import sys
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
from dataclasses import replace
from pathlib import Path
from typing import IO

TESTS = Path(__file__).resolve().parent
RUN = {  # what the program says of a run beside its build
    "model": {"config": "c" * 64, "index": "d" * 64},
    "stages": 3,
    "chunk": 512,
    "stop": [248046, 248044],
}
PLAIN = "[features]\nadvisor_drafts = false\nadvisor_8bit_weights = false\n"
NODES = ("a" * 32, "b" * 32)
OPTIONS = [  # the engine's `ragon-glm53-pair` at b11663e0, without `--draft`
    "--check-render", "--ckpt", "--efforts", "--force", "--layers", "--link-key", "--link-peers",
    "--listen", "--max-chunk", "--max-context", "--max-new", "--max-seconds", "--next-link-peers",
    "--only", "--out", "--peer", "--preflight-only", "--prompts", "--reuse-mb", "--stage",
    "--stage-cuts", "--stage-manifest", "--tokenizer", "--tokens", "--up-wait", "--weights",
]  # fmt: skip
SHORT = (
    "ragon-glm53-pair: refused: the stage plans 100143 MiB and must leave 10240 MiB available, "
    "but only 104900 MiB is available: short by 5483 MiB."
)
PORT_TRIES = 5
SSH = """#!{python}
import json, os, sys
others = json.load(open({config!r}))["others"]
home = next(others[node]["home"] for node in others if node in " ".join(sys.argv))
os.environ["HOME"], os.environ["PATH"] = home, home + "/bin"
os.execv({python!r}, [{python!r}, {box!r}, "serve", sys.argv[-1], {tag!r}])
"""
# A stage loads for `load_s` of box.json and, if it listens, says when that is over, in the program's words. Then it
# asks for the stage behind it, for `--up-wait` seconds if the command has them, and says when that one is not there.
# Only then does it listen and speak the stage link, or, as stage 0, answer each question at each effort. So does the
# engine's program. The one of a chain refuses the options that the program refuses (mac_stage_options). As the
# program does, it skips what `--out` holds and refuses a file of another program with exit code 5. The text is the
# same on all boxes: they must run one build. When the next stage is not there it gives its reason and ends `free_s`
# seconds later, as the program does that frees its memory; with `silent` it does not end by itself and gives its
# reason only when it is stopped. `says` is a line it writes before its load; with `ends` it then ends.
# The one of a pair refuses an option it does not have, as the program does, and adds its command to `argv.jsonl`. With
# `no_draft` it is a build before `--draft`, with `no_weights` one before `--weights`; with `short`
# a start with drafts finds too little memory, with `short_plain` any start. One that has enough
# says what it plans to hold before it loads anything, as the program does. `judges_at` and
# `loads_at` name a file: a start with drafts waits for it before it judges the memory, and any
# start of stage 0 waits for it in its load.
STAGE = """#!{python}
import hashlib, json, os, signal, socket, sys, time
sys.path[:0] = {path!r}
a = sys.argv
value = lambda flag: a[a.index(flag) + 1]
if a[0].endswith("ragon-mac-stage"):
    import mac_stage_options as options
    if refused := options.refusal(a[1:]):
        print("ragon-mac-stage:", refused, file=sys.stderr)
        sys.exit(options.USAGE_EXIT)
    if os.environ.get(options.AGREED["switch"]) != "1":
        sys.exit(options.OFF_EXIT)
box = json.load(open(os.path.expanduser("~/box.json")))
if a[0].endswith("ragon-glm53-pair"):
    known = {options!r} + ([] if box.get("no_draft") else ["--draft"])
    if box.get("no_weights"):
        known.remove("--weights")
    if "--help" in a:
        print("usage: ragon-glm53-pair", *(o + " bf16|w8" if o == "--weights" else o for o in known))
        sys.exit(0)
    for option in a[1:]:
        if option.startswith("--") and option not in known:
            print("ragon-glm53-pair: unknown option", option, file=sys.stderr)
            sys.exit(64)
    form = value("--weights") if "--weights" in a else "bf16"
    if form not in ("bf16", "w8"):
        sys.exit(64)
    with open(os.path.expanduser("~/argv.jsonl"), "a") as commands:
        commands.write(json.dumps(a) + "\\n")
    while "--draft" in a and "judges_at" in box and not os.path.exists(box["judges_at"]):
        time.sleep(0.05)
    if box.get("short") and "--draft" in a or box.get("short_plain"):
        print({short!r}, file=sys.stderr)
        sys.exit(75)
    plan = "stage {{}}: plans 97.79 GiB (4 conversations, {{}} weights)"
    print(plan.format(value("--stage"), form), file=sys.stderr, flush=True)
if "says" in box:
    print(box["says"], file=sys.stderr, flush=True)
if box.get("ends"):
    sys.exit(1)
time.sleep(box.get("load_s", 0))
while value("--stage") == "0" and "loads_at" in box and not os.path.exists(box["loads_at"]):
    time.sleep(0.05)
if "--listen" in a:
    loaded = "stage {{}}: layers {{}} of 48 loaded in 1.5 s, a row is 2048 bytes"
    print(loaded.format(value("--stage"), value("--layers")), file=sys.stderr, flush=True)
if "--peer" in a:
    host, port = value("--peer").rsplit(":", 1)
    until = time.monotonic() + (int(value("--up-wait")) if "--up-wait" in a else 0)
    while True:
        try:
            socket.create_connection((host, int(port)), 5).close()
            break
        except OSError as error:
            if time.monotonic() >= until:
                stage = int(value("--stage"))
                why = f"stage {{stage}}: stage {{stage + 1}} is not there: {{error}}"
                if box.get("silent"):
                    signal.signal(signal.SIGTERM, lambda *_: sys.exit(why))
                    time.sleep(120)
                print(why, file=sys.stderr, flush=True)
                time.sleep(box.get("free_s", 0))
                sys.exit(1)
        time.sleep(0.05)
if "--listen" in a:
    from types import SimpleNamespace
    from pathlib import Path
    from advisor_stage_peer import StagePeer, read_key
    far, own = Path(box["far"]) / ".ssh" / {key!r}, read_key(value("--link-key"))
    near = SimpleNamespace(path=far)
    peer = StagePeer(near, key=own, port=int(value("--listen")), host=box["address"])
    time.sleep(120)
else:
    streamed = "--out" not in a and os.environ.get("RAGON_ADVISOR_STREAM_IDS") == "1"
    run, kept = {run!r} | {{"build": hashlib.sha256(open(a[0], "rb").read()).hexdigest()}}, []
    if "--out" in a and os.path.exists(value("--out")):
        kept = [json.loads(line) for line in open(value("--out"))]
        if any(row["run"] != run for row in kept):
            print("refused: --out holds answers of another run", file=sys.stderr)
            sys.exit(5)
    kept = [(row["prompt_id"], row["effort"]) for row in kept]
    out = open(value("--out"), "a") if "--out" in a else sys.stdout
    limit = int(value("--max-new"))
    for asked in map(json.loads, open(value("--prompts"))):
        for effort in value("--efforts").split(","):
            if (asked["id"], effort) in kept:
                continue
            row = {{"prompt_id": asked["id"], "effort": effort, "max_new": limit, "end": "stop"}}
            row["run"] = run
            row |= {{"ids": [1, 2], "gaps": [1.5, 0.25], "digests": ["1a", "2b"]}}
            row |= {{"prompt_sha256": asked["messages"][-1]["content"], "n_prompt": 3}}
            row |= {{"prefill_ms": time.monotonic() * 1000, "decode_ms": 1.5}}
            for token in row["ids"] if streamed else ():
                print(token, flush=True)
            out.write(json.dumps(row) + "\\n")
"""


def _hold(held: ExitStack, port: int) -> int:
    """Binds `port` until `held` ends and returns it, or 0 when another program has it. Port 0 is any free one."""
    kept = held.enter_context(socket.socket())
    kept.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        kept.bind(("127.0.0.1", port))
    except OSError as error:
        if port and error.errno == errno.EADDRINUSE:
            return 0
        raise
    return kept.getsockname()[1]


@contextmanager
def held_ports() -> Iterator[dict[str, int]]:
    """The ports of a pair, kept from every other program until the test ends.

    A pair with drafts or 8-bit weights has its stage link on one of the three ports after `link`. Linux
    gives every other one to outgoing connections (`bind` to port 0 gets the odd ports, `connect` the even
    ones), and a connection that is over still keeps a listener off its port for 60 s. So all five are
    bound here and never listened on: a server that sets SO_REUSEADDR, as every one of a box does, may
    still listen there.
    """
    while True:
        with ExitStack() as held:
            link = _hold(held, 0)
            # when a port after it is taken, all close here and the next four are tried
            if link < 65533 and all(_hold(held, link + after) for after in (1, 2, 3)):
                yield {"link": link, "front": _hold(held, 0)}
                return


class AdvisorBox:
    """The test's hand on one box."""

    program_name = "ragon-glm53-pair"
    program_folder = ".local/share/dreamference/ragon/bin"  # where a release puts it

    def __init__(self, home: Path, far: Path, half: int, ports: dict[str, int]) -> None:
        """Pairs the box with `far`; both homes need this before either is used."""
        self.home, self.far, self.half, self.ports = home, far, half, ports
        self.root = home / ".local/share/dreamference/advisor"
        self.program = home / self.program_folder / self.program_name
        self.traits: dict[str, object] = {}  # more of box.json

    def config(self) -> dict:
        """What this box is: its address, and the other boxes by node id with name, home and address."""
        far = {"name": "far", "home": str(self.far), "address": "localhost"}
        return {
            "far": str(self.far),
            "address": "localhost",
            "others": {NODES[1 - self.half]: far},
        }

    def write(self, other: str = "") -> None:
        """Writes the box; `other` is what differs from the other box: build, manifest or split."""
        from advisor_stage_peer import public_line, read_key
        from test_advisor_real import _tokenizer_json

        from dreamference.node.node_serve import NodeServe

        (self.home / "bin").mkdir(parents=True, exist_ok=True)
        self.program.parent.mkdir(parents=True, exist_ok=True)
        (self.root / "model").mkdir(parents=True, exist_ok=True)
        _tokenizer_json(self.root / "model" / "tokenizer.json")
        config = {**self.ports, "other": other, **self.config(), **self.traits}
        (self.home / "box.json").write_text(json.dumps(config))
        tag = NodeServe.key_tag(public_line(read_key(self.key(self.home))))
        python = sys.executable
        program = STAGE.format(
            python=python,
            path=[str(TESTS), str(TESTS.parent)],
            key=self.key(self.home).name,
            run=RUN,
            options=OPTIONS,
            short=SHORT,
        )
        self.program.write_text(program + ("# another build\n" if other == "build" else ""))
        settings = self.home / "ragon.toml"
        if not settings.exists():  # what a test does not name does not follow the product's default
            settings.write_text(PLAIN)
        ssh = self.home / "bin" / "ssh"
        box = str(self.home / "box.json")
        ssh.write_text(SSH.format(python=python, config=box, box=__file__, tag=tag))
        docker = self.home / "bin" / "docker"  # setup asks it; no model server runs on this box
        docker.write_text("#!/bin/sh\n")
        for path in (self.program, ssh, docker):
            path.chmod(0o755)

    def slow_records(self, seconds: float) -> None:
        """Delays each stage record this box asks for, as a busy test machine does, until the next `write`."""
        ssh = self.home / "bin" / "ssh"
        wait = f'if sys.argv[-1] == "advisor-record":\n    import time\n    time.sleep({seconds})\n'
        ssh.write_text(ssh.read_text().replace("others =", f"{wait}others =", 1))

    @staticmethod
    def key(home: Path) -> Path:
        """The box's pairing key."""
        from dreamference.node.node_pairing import KEY_NAME

        return home / ".ssh" / KEY_NAME

    def run(self, *argv: str) -> "subprocess.CompletedProcess[str]":
        """`ragon-admin advisor ARGV` on this box."""
        return self.start("admin", *argv)

    def start(self, *argv: str) -> "subprocess.CompletedProcess[str]":
        """This file as a program on this box."""
        env = {**os.environ, "HOME": str(self.home), "PATH": str(self.home / "bin")}
        pythonpath = [str(TESTS.parent)]
        if self.half == 0 and "peer_probe_s" in self.traits:
            # The detached HTTP front starts a fresh interpreter, so give it a fixture-local hook.
            probe_s = float(str(self.traits["peer_probe_s"]))
            (self.home / "sitecustomize.py").write_text(
                "import sys\n"
                'if sys.argv[0] == "-m":\n'
                "    from dreamference.advisor import pair_readiness\n"
                f"    pair_readiness.PEER_PROBE_S = {probe_s!r}\n"
            )
            pythonpath.insert(0, str(self.home))
        env["PYTHONPATH"] = os.pathsep.join(pythonpath)
        return subprocess.run(
            [sys.executable, __file__, *argv],
            env=env, capture_output=True, text=True, timeout=120, check=False,
        )  # fmt: skip

    def setup(self) -> None:
        """Sets this box's half up, as its owner would, at another port when its own is taken by now."""
        words = (
            "setup",
            "--half",
            str(self.half),
            "--peer",
            NODES[1 - self.half],
            "--keep-desktop",
        )
        for _ in range(PORT_TRIES + 1):
            earlier = len(self._log())
            done = self.run(*words)
            if done.returncode == 0 or not self._port_taken(done, self._log()[earlier:]):
                break
            self._move_port("link" if self.half else "front")
        assert done.returncode == 0, done.stdout + done.stderr

    def _log(self) -> str:
        """The engine's log of all starts; "" before the first one."""
        path = self.root / "engine.log"
        return path.read_text() if path.exists() else ""

    def _port_taken(self, done: "subprocess.CompletedProcess[str]", logged: str) -> bool:
        """Whether this start failed for its own port: the front's by number, or the stage's one listener."""
        if self.half:  # its log is a traceback, and the link is all that this stage binds
            return bool(re.search(rf"^OSError: \[Errno {errno.EADDRINUSE}\] ", logged, re.M))
        return f"port {self.ports['front']} is already in use." in done.stdout + done.stderr

    def _move_port(self, name: str) -> None:
        """Picks the port again, for this box and for the one that has the same number."""
        with held_ports() as others:
            old, self.ports[name] = self.ports[name], others[name]
        for home in (self.home, self.far):
            path = home / "box.json"
            config = json.loads(path.read_text())
            if config[name] == old:
                path.write_text(json.dumps({**config, name: self.ports[name]}))


def _become(config: dict) -> None:
    """Replaces what a test machine cannot have; everything else is the product."""
    import test_advisor_real as fixtures

    from dreamference.advisor import (
        HuggingFaceSource,
        LinkReading,
        ModelStore,
        SshLinkProbe,
        process_engine,
        stage_layout,
        start_memory,
    )
    from dreamference.cli import advisor_command

    start_memory.ZONEINFO = Path.home() / "no-zoneinfo"  # a raise on the test machine is not read
    process_engine.LINK_PORT, process_engine.DEFAULT_PORT = config["link"], config["front"]
    process_engine.START_WAIT_S = config.get("start_wait_s", process_engine.START_WAIT_S)
    process_engine.NEXT_WAIT_S = config.get("next_wait_s", 1)  # no test waits the product's minutes
    process_engine.GIVE_UP_S = config.get("give_up_s", process_engine.GIVE_UP_S)
    if "peer_probe_s" in config:  # `status` waits for the front, which waits that long for the peer
        process_engine.PROBE_TIMEOUT_S = config["peer_probe_s"] + 1
    if config["other"] == "manifest":
        original = fixtures.blob
        fixtures.blob = lambda name: original(name)[::-1]
    if config["other"] == "split":
        stage_layout.PAIR = replace(stage_layout.PAIR, layers=("0-19", "20-44"))

    if config.get("draft_layer"):
        fixtures.fake_get = _with_draft_layer(fixtures.fake_get)

    def source(layout: stage_layout.StageLayout = stage_layout.PAIR) -> HuggingFaceSource:
        return HuggingFaceSource("r/m", fixtures.fake_get, layout=layout)

    for name in ("PAIR", "MAC_CHAIN"):
        layout = getattr(stage_layout, name)
        layout = replace(layout, manifest=ModelStore.manifest_digest(source(layout).manifest()))
        setattr(stage_layout, name, layout)
        setattr(advisor_command, name, layout)
    advisor_command.HuggingFaceSource = source  # type: ignore[assignment,misc]
    socket.gethostname = lambda: config.get("name", "box")
    SshLinkProbe.measure = lambda self, peer: LinkReading(1.0, 9000.0)  # type: ignore[method-assign]


def _with_draft_layer(get: Callable[[str], IO[bytes]]) -> Callable[[str], IO[bytes]]:
    """The checkpoint with a layer behind its last one, and with its index among the files."""
    index = "model.safetensors.index.json"

    def answer(url: str) -> IO[bytes]:
        from test_advisor_real import Response

        reply = get(url)
        if url.endswith(index):
            weights = json.load(reply)["weight_map"]
            weights["model.language_model.embed_tokens.weight"] = "mixed.safetensors"
            weights["model.language_model.layers.45.eh_proj.weight"] = "b.safetensors"
            return Response(json.dumps({"weight_map": weights}).encode())
        if url.endswith("?recursive=1"):
            size = len(answer(f"/{index}").read())
            entry = {"type": "file", "path": index, "size": size, "lfs": None}
            return Response(json.dumps([*json.load(reply), entry]).encode())
        return reply

    return answer


def _pair(config: dict) -> None:
    """The records and the pinned host keys that the node pairings leave behind."""
    from dreamference.node.node_pairing import NodePairing

    for node, other in config["others"].items():
        path = NodePairing.record_path(node)
        if path.exists():
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(
            json.dumps(
                {"node": node, "name": other["name"], "user": "u",
                 "address": other["address"], "address_fixed": True, "old_way": False}
            )
        )  # fmt: skip
        with NodePairing.known_hosts().open("a") as hosts:
            hosts.write(f"{NodePairing.host_alias(node)} ssh-ed25519 AAAAhost\n")


def main(argv: list[str]) -> int:
    sys.path[:0] = [str(TESTS), str(TESTS.parent)]
    config = json.loads((Path.home() / "box.json").read_text())
    _pair(config)
    _become(config)
    from dreamference.cli.advisor_command import AdvisorCommand

    # A box of a chain plays a Mac: its command offers the chain by the switch alone, whatever this host is.
    AdvisorCommand.chain_enabled = classmethod(
        lambda cls, path=None: cls._enabled("advisor_mac_chain", path)
    )
    if argv[0] == "serve":
        from dreamference.node.node_serve import NodeServe

        return NodeServe.serve(argv[1], argv[2])
    if argv[0] == "leave":  # the local part of a pairing's removal, with the node named
        from dreamference.node.node_pairing import NodePairing

        record = json.loads(NodePairing.record_path(argv[1]).read_text())
        with NodePairing.stage_ended(record, lambda: None):
            return 0
    if argv[0] == "gate":
        import runpy

        gate = runpy.run_path(str(TESTS.parent / "scripts" / "advisor_answer_gate.py"))
        return gate["main"]([*argv[1:], "--config", str(Path.home() / "ragon.toml")])
    return AdvisorCommand.run(argv[1:], AdvisorCommand.default_env(str(Path.home() / "ragon.toml")))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
