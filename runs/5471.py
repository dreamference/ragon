"""Removes a paired Windows node whose sshd starts PowerShell (runs/5471.ps1).

Usage: 5471.py FIXTURE RAGON EVIDENCE

The node is RAGON behind an sshd on loopback; the primary is this checkout's Python. Both keep
their files in FIXTURE. Only what a primary has on Linux alone is stood in for: the authority that
revokes the certificate, and the timers.
"""

import getpass
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path

from mac_login import key, wait

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
fixture, ragon, evidence = (Path(word).resolve() for word in sys.argv[1:4])
NODE = "aaaaaaaa-0123-4abc-8abc-0123456789ab"
NAME = "windows-node"
account = {"USERPROFILE": f"{fixture / 'node/home'}", "ProgramData": f"{fixture / 'node/data'}"}
authorized = fixture / "node/home/.ssh/authorized_keys"
node_environment = {**os.environ, **account}
primary = fixture / "primary"
os.environ.update(HOME=f"{primary}", USERPROFILE=f"{primary}", CODEX_HOME=f"{primary / '.ragon'}")

from dreamference.accounts.accounts_store import AccountsStore  # noqa: E402
from dreamference.node.node_admin_runtime import NodeAdminRuntime  # noqa: E402
from dreamference.node.node_certificate import NodeCertificate  # noqa: E402
from dreamference.node.node_identity import NodeIdentity  # noqa: E402
from dreamference.node.node_pairing import NodePairing  # noqa: E402
from dreamference.node.node_pool_timer import NodePoolTimer  # noqa: E402
from dreamference.node.node_remove import NodeRemove  # noqa: E402
from dreamference.node.node_serve import NodeServe  # noqa: E402
from dreamference.node.node_settings import NodeSettings  # noqa: E402
from dreamference.node.removed_nodes import LEAVE_OPERATION, RemovedNodes  # noqa: E402
from dreamference.vllm_server import model_gate  # noqa: E402


start = subprocess.run


def run(words: list[str], **options: object) -> subprocess.CompletedProcess:
    """Runs a program; the ssh of Windows waits for ever on a pipe, so it gets files."""
    if words[0] != "ssh" or not options.pop("capture_output", False):
        return start(words, **options)
    files = [fixture / name for name in ("sent", "out", "err")]
    files[0].write_text(options.pop("input", None) or "", encoding="utf-8")
    with files[0].open("rb") as sent, files[1].open("wb") as out, files[2].open("wb") as err:
        code = start(words, stdin=sent, stdout=out, stderr=err, **options).returncode
    said = [file.read_text(encoding="utf-8", errors="replace") for file in files[1:]]
    done = subprocess.CompletedProcess(words[-1:], code, *said)
    print(f"   {done}", flush=True)
    return done


def step(name: str, right: bool, said: object) -> None:
    """Prints a step, and ends the run at the first that is wrong."""
    print(f"{'ok' if right else 'FAIL'} {name}: {said}", flush=True)
    if not right:
        sys.exit(1)


def ask(request: str) -> subprocess.CompletedProcess:
    """Sends the node one request with the pairing key."""
    # The removal forgets the node's host key; a refused login has to be told from an unknown host.
    hosts = NodePairing.known_hosts()
    hosts.parent.mkdir(parents=True, exist_ok=True)
    hosts.write_text(f"{NodePairing.host_alias(NODE)} {host}\n")
    return NodePairing.run(record, request, input_text="\n", timeout=60)


for folder in (authorized.parent, fixture / "node/data/Ragon", primary):
    folder.mkdir(parents=True)
(fixture / "node/data/Ragon/node-id").write_text(f"{NODE}\n")
host = key(fixture / "node/host")
with socket.socket() as free:
    free.bind(("127.0.0.1", 0))
    port = free.getsockname()[1]
(fixture / "node/config").write_text(
    f"ListenAddress 127.0.0.1\nPort {port}\nHostKey {fixture}/node/host\nPidFile none\n"
    "StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
    f"AuthorizedKeysFile {authorized}\n"
    f"SetEnv {' '.join(f'{name}={value}' for name, value in account.items())}\n"
)

subprocess.run = run
# This machine is the primary of a cluster, and the node takes its key as in a pairing.
NodeCertificate.revoke = classmethod(lambda cls, node_id: None)
NodePoolTimer.install = NodePoolTimer.look_now = classmethod(lambda cls: True)
model_gate.GATE_DIR = primary / "gate"
NodeIdentity.ensure()
NodeSettings.set_self_primary()
public = key(NodePairing.key_path())
paired = subprocess.run(
    [ragon, "node", "authorize"],
    input=NodeAdminRuntime.pairing_key(public, NODE),
    capture_output=True,
    text=True,
    env=node_environment,
)
step("the node takes the key", paired.returncode == 0, paired.stdout + paired.stderr)
record = {"node": NODE, "name": NAME, "user": getpass.getuser(), "ssh_port": port}
record |= {"address": "127.0.0.1", "address_fixed": True}
NodePairing._save(record)

log = (evidence / "sshd.log").open("wb")
server = subprocess.Popen(
    [shutil.which("sshd"), "-D", "-e", "-f", fixture / "node/config"],
    stdin=subprocess.DEVNULL,
    stdout=log,  # not the output of this run, which would then stay open with a session of it
    stderr=log,
)
try:
    wait(port)
    info = ask("info")
    step("the key lets in", NodePairing._matches_info(info, NODE), info.returncode)
    refused = ask(LEAVE_OPERATION)
    step("PowerShell ends the refusal with 1", refused.returncode == 1, refused.returncode)

    store = AccountsStore(primary / "accounts.db", primary_name="primary")
    result = NodeRemove.remove(NODE, store)
    ended = result["removed"] and not result["failed"] and not result["unconfirmed"]
    step("the node is removed", ended, result)
    step("the removal has ended", not RemovedNodes.path(NODE).exists(), RemovedNodes.lines())
    kept = authorized.read_text()
    step("the key's line is gone", NodeServe.key_tag(public) not in kept, repr(kept))
    after = ask("info")
    step("the key is refused", NodePairing.key_refused(after), after.returncode)
finally:
    # With the sessions it started, which may still have the files open.
    start(["taskkill", "/F", "/T", "/PID", f"{server.pid}"], capture_output=True)
    server.wait()
