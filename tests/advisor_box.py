"""One of two Advisor boxes on this machine, each a home folder with its own ports and keys.

Run as a program it is that box: the shipped `ragon-admin advisor` command (`admin ...`) or the shipped
node dispatcher behind the pairing's forced command (`serve`), with only the ports, the checkpoint's
download and the link measurement replaced. The `ssh` in a box's `bin` runs the other box's dispatcher.
`<home>/box.json` holds the ports, the other home and what makes this box different, if anything.
"""

import json
import os
import subprocess
import sys
from pathlib import Path

TESTS = Path(__file__).resolve().parent
NODES = ("a" * 32, "b" * 32)
SSH = """#!{python}
import os, sys
os.environ["HOME"], os.environ["PATH"] = {home!r}, {home!r} + "/bin"
os.execv({python!r}, [{python!r}, {box!r}, "serve", sys.argv[-1], {tag!r}])
"""
# Half 1 speaks the stage link; half 0 answers one question, as the engine's program does. The text is the
# same on both boxes, as the two must run the same build.
STAGE = """#!{python}
import json, sys, time
sys.path[:0] = {path!r}
a = sys.argv
value = lambda flag: a[a.index(flag) + 1]
if value("--stage") == "1":
    from types import SimpleNamespace
    from pathlib import Path
    from advisor_stage_peer import StagePeer, read_key
    far = Path(json.loads((Path.home() / "box.json").read_text())["far"]) / ".ssh" / {key!r}
    own = read_key(value("--link-key"))
    peer = StagePeer(SimpleNamespace(path=far), key=own, port=int(value("--listen")))
    time.sleep(120)
else:
    open(value("--out"), "a").write(json.dumps({{"ids": [1, 2]}}) + "\\n")
"""


class AdvisorBox:
    """The test's hand on one box."""

    def __init__(self, home: Path, far: Path, half: int, ports: dict[str, int]) -> None:
        """Pairs the box with `far`; both homes need this before either is used."""
        self.home, self.far, self.half, self.ports = home, far, half, ports
        self.root = home / ".local/share/dreamference/advisor"
        self.program = home / "bin" / "ragon-glm53-pair"

    def write(self, other: str = "") -> None:
        """Writes the box; `other` is what differs from the other box: build, manifest or split."""
        from advisor_stage_peer import public_line, read_key
        from test_advisor_real import _tokenizer_json

        from dreamference.node.node_serve import NodeServe

        (self.home / "bin").mkdir(parents=True, exist_ok=True)
        (self.root / "model").mkdir(parents=True, exist_ok=True)
        _tokenizer_json(self.root / "model" / "tokenizer.json")
        config = {**self.ports, "other": other, "far": str(self.far), "node": NODES[1 - self.half]}
        (self.home / "box.json").write_text(json.dumps(config))
        tag = NodeServe.key_tag(public_line(read_key(self.key(self.home))))
        python = sys.executable
        program = STAGE.format(
            python=python, path=[str(TESTS), str(TESTS.parent)], key=self.key(self.home).name
        )
        self.program.write_text(program + ("# another build\n" if other == "build" else ""))
        ssh = self.home / "bin" / "ssh"
        ssh.write_text(SSH.format(python=python, home=str(self.far), box=__file__, tag=tag))
        for path in (self.program, ssh):
            path.chmod(0o755)

    @staticmethod
    def key(home: Path) -> Path:
        """The box's pairing key."""
        from dreamference.node.node_pairing import KEY_NAME

        return home / ".ssh" / KEY_NAME

    def run(self, *argv: str) -> "subprocess.CompletedProcess[str]":
        """`ragon-admin advisor ARGV` on this box."""
        env = {**os.environ, "HOME": str(self.home), "PATH": str(self.home / "bin")}
        env["PYTHONPATH"] = str(TESTS.parent)
        return subprocess.run(
            [sys.executable, __file__, "admin", *argv],
            env=env, capture_output=True, text=True, timeout=120, check=False,
        )  # fmt: skip

    def setup(self) -> None:
        """Sets this box's half up, as its owner would."""
        done = self.run(
            "setup", "--half", str(self.half), "--peer", NODES[1 - self.half], "--keep-desktop"
        )
        assert done.returncode == 0, done.stdout + done.stderr


def _become(config: dict) -> None:
    """Replaces what a test machine cannot have; everything else is the product."""
    import test_advisor_real as fixtures

    from dreamference.advisor import (
        HuggingFaceSource,
        LinkReading,
        ModelStore,
        SshLinkProbe,
        process_engine,
        start_memory,
    )
    from dreamference.cli import advisor_command

    start_memory.ZONEINFO = Path.home() / "no-zoneinfo"  # a raise on the test machine is not read
    process_engine.LINK_PORT, process_engine.DEFAULT_PORT = config["link"], config["front"]
    if config["other"] == "manifest":
        original = fixtures.blob
        fixtures.blob = lambda name: original(name)[::-1]
    if config["other"] == "split":
        process_engine.FIRST_LAYER_OF_HALF_1 = 20
        process_engine.LAYERS = ("0-19", "20-44")
    source = HuggingFaceSource("r/m", fixtures.fake_get)
    advisor_command.HuggingFaceSource = lambda: source  # type: ignore[assignment,misc]
    advisor_command.MANIFEST_SHA256 = ModelStore.manifest_digest(source.manifest())
    SshLinkProbe.measure = lambda self, peer: LinkReading(1.0, 9000.0)  # type: ignore[method-assign]


def _pair(config: dict) -> None:
    """The record and the pinned host key that a node pairing leaves behind."""
    from dreamference.node.node_pairing import NodePairing

    path = NodePairing.record_path(config["node"])
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(
            json.dumps(
                {"node": config["node"], "name": "far", "user": "u",
                 "address": "localhost", "address_fixed": True, "old_way": False}
            )
        )  # fmt: skip
        with NodePairing.known_hosts().open("a") as hosts:
            hosts.write(f"{NodePairing.host_alias(config['node'])} ssh-ed25519 AAAAhost\n")


def main(argv: list[str]) -> int:
    sys.path[:0] = [str(TESTS), str(TESTS.parent)]
    config = json.loads((Path.home() / "box.json").read_text())
    _pair(config)
    _become(config)
    if argv[0] == "serve":
        from dreamference.node.node_serve import NodeServe

        return NodeServe.serve(argv[1], argv[2])
    from dreamference.cli.advisor_command import AdvisorCommand

    return AdvisorCommand.run(argv[1:])


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
