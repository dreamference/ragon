"""Asks a real forced command on this Mac for the advisor's answers (runs/2961.sh)."""

import getpass
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

from mac_login import key, serve, tag, wait

from dreamference.advisor.link_authorization import STATE_REL
from dreamference.advisor.native_model_server import NativeModelServer
from dreamference.advisor.process_engine import LINK_PORT, ProcessAdvisorEngine
from dreamference.advisor.state import AdvisorState

FRONT_PORT = 8730
REFUSED = 2
NODE = "0123abcd-0123-4abc-8abc-0123456789ab"
# A stand-in for a stage: it listens, and as stage 0's front it says that all three stages answer.
STAGE = """
import http.server, sys
class Front(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers()
        self.wfile.write(b'{"data": [{"id": "m", "state": "ready"}]}')
http.server.HTTPServer(("127.0.0.1", int(sys.argv[1])), Front).serve_forever()
"""
# The node program answers on an installed Mac only, where setup writes a start time in one form. This
# Mac has no node, so the setup's own code is told that it has.
NativeModelServer.installed_mac = staticmethod(lambda: True)
fixture = Path(sys.argv[1])
chain = json.loads((Path(sys.argv[2]) / "ragon-rs/vectors/advisor/node-requests.json").read_text())[
    "chain"
]
home, sshd = fixture / "home", fixture / "sshd"
root, ragon = home / STATE_REL, fixture / "prefix/bin/ragon"
program = fixture / "prefix/engine/bin/ragon-mac-stage"
program.write_text(chain["program"])
program.chmod(0o755)


own = key(home / ".ssh/ragon-node_ed25519")
keys = [key(sshd / f"mini-{each}") for each in range(4)]  # the last one is paired and no member
# What `ragon node pair` runs on this Mac in the login of ssh, whose PATH leads to no ragon.
bare = {"HOME": f"{home}", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}
(home / ".config/dreamference").mkdir(parents=True)
(home / ".config/dreamference/node-id").write_text(NODE)
said = subprocess.run([ragon, "node", "id"], env=bare, capture_output=True, text=True, check=True)
assert said.stdout.startswith(f"{NODE}\n") and said.stdout.split("\n")[1], said.stdout
for each in keys:
    subprocess.run(
        [ragon, "node", "authorize"],
        env=bare,
        input=each,
        text=True,
        check=True,
        capture_output=True,
    )
let_in = (home / ".ssh/authorized_keys").read_text()
assert all(f'command="{ragon} node serve-job --key {tag(each)}",' in let_in for each in keys), (
    let_in
)
sys.stdout.write("ok   ragon node id and ragon node authorize, as another Mac asks for them\n")


def ask(asker: int, request: str) -> tuple[int, bytes]:
    """Sends `request` with the key of one of the four; the exit code and the answer."""
    options = [
        "IdentitiesOnly=yes",
        "StrictHostKeyChecking=no",
        "BatchMode=yes",
        f"UserKnownHostsFile={sshd}/known",
    ]
    done = subprocess.run(
        ["ssh", "-F", "none", "-p", f"{port}", "-i", sshd / f"mini-{asker}",
         *[word for option in options for word in ("-o", option)], f"{getpass.getuser()}@127.0.0.1", request],
        capture_output=True, timeout=60, check=False,
    )  # fmt: skip
    return done.returncode, done.stdout


def expect(name: str, asker: int, request: str, wanted: tuple[int, bytes]) -> None:
    """Ends the run unless the answer is the `wanted` one."""
    got = ask(asker, request)
    sys.stdout.write(f"{'ok  ' if got == wanted else 'FAIL'} {name}: {shlex.quote(request)}\n")
    sys.stdout.flush()
    if got != wanted:
        sys.exit(f"wanted {wanted[0]} {wanted[1][:200]!r}, got {got[0]} {got[1][:200]!r}")


def set_up(stage: int, pid: int) -> None:
    """This Mac as a setup leaves it, with `pid` as its stage."""
    machines = [
        {"name": f"mini-{each}", "node": f"node-{each}", "key": "" if each == stage else keys[each]}
        for each in range(3)
    ]
    AdvisorState(
        installed=True, half=stage, files={"w.safetensors": 3}, build=chain["build"],
        manifest=chain["manifest"], split=chain["split"], machines=machines,
    ).write(root)  # fmt: skip
    (root / "model").mkdir(exist_ok=True)
    (root / "model/w.safetensors").write_bytes(b"www")
    # As setup records it on an installed Mac, whatever the language and time zone of this shell.
    (root / "engine.pid").write_text(f"{pid} {ProcessAdvisorEngine._start_identity(pid)}")


none, zeros = (0, b"not ready\n"), bytes(1048577)
server, port = serve(sshd, home)
stages: list[subprocess.Popen] = []
try:
    expect("before a setup", 1, "advisor-key", (0, f"{own}\n".encode()))
    expect("before a setup", 1, f"advisor-probe {len(zeros)}", (0, zeros))
    expect("before a setup", 1, "advisor-status", none)
    expect("before a setup", 1, "advisor-record", none)
    for stage in range(3):
        listen = FRONT_PORT if stage == 0 else LINK_PORT
        os.environ["LANG"] = "de_DE.UTF-8"  # a Terminal in another language than ssh's
        process = subprocess.Popen(
            [sys.executable, "-c", STAGE, f"{listen}"], stderr=subprocess.DEVNULL
        )
        stages.append(process)
        wait(listen)
        set_up(stage, process.pid)
        record = {"half": stage, **{name: chain[name] for name in ("build", "manifest", "split")}}
        member = (stage + 1) % 3
        expect(f"stage {stage}", member, "advisor-status", (0, b"ready\n") if stage == 0 else none)
        expect(f"stage {stage}", member, "advisor-record", (0, f"{json.dumps(record)}\n".encode()))
        expect(f"stage {stage}, no member", 3, "advisor-status", none)
        expect(f"stage {stage}, no member", 3, "advisor-record", none)
        for request in (
            "advisor-record all",
            "advisor-probe -1",
            "advisor-stage",
            "cat /etc/passwd",
            "",
        ):
            expect(f"stage {stage}, refused", member, request or "sh", (REFUSED, b""))
        process.kill()
        process.wait()
        expect(f"stage {stage} down", member, "advisor-status", none)
        expect(f"stage {stage} down", member, "advisor-record", none)
finally:
    for process in (*stages, server):
        process.kill()
        process.wait()
    if sys.exc_info()[0]:
        sys.stdout.write((sshd / "log").read_text()[-3000:])
