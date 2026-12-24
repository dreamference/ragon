"""Run by tests/test_cloud_task_fence_real.py inside a throwaway network and mount namespace.

The namespace stands in for the node, a second one behind a veth for the rest of the network: the
primary's gate, another port on it, another machine. The product's `TaskEgress` makes the task's
namespace with the real `ip` and `nft`, and every connection is then really tried. Prints one JSON
object. Nothing here reaches the machine's own network.
"""

import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.remote.cloud_task_egress import TaskEgress

NODE, GATE, OTHER = "192.0.2.1", "192.0.2.2", "192.0.2.3"
PORT = 9000
TASK = "ragon-task-fence"
TARGETS = {
    "gate": (GATE, PORT),
    "other_port_on_primary": (GATE, PORT + 1),
    "other_machine": (OTHER, PORT),
    "node_service": (NODE, PORT),
}
LISTEN = (
    "import selectors,socket,sys\n"
    "sel = selectors.DefaultSelector()\n"
    "for spec in sys.argv[1:]:\n"
    "    host, port = spec.split(':')\n"
    "    s = socket.socket(); s.bind((host, int(port))); s.listen()\n"
    "    sel.register(s, selectors.EVENT_READ)\n"
    "print('ready', flush=True)\n"
    "while True:\n"
    "    for key, _ in sel.select():\n"
    "        key.fileobj.accept()[0].close()\n"
)
CONNECT = "import socket,sys; socket.create_connection((sys.argv[1], int(sys.argv[2])), 2).close()"


def run(*argv: str) -> None:
    """One setup command; a failure ends the probe."""
    subprocess.run(argv, check=True, capture_output=True, text=True)


def listen(prefix: list[str], *specs: str) -> subprocess.Popen:
    """A listener process (in the namespace `prefix` enters), ready when this returns."""
    process = subprocess.Popen(
        [*prefix, sys.executable, "-c", LISTEN, *specs], stdout=subprocess.PIPE, text=True
    )
    assert process.stdout is not None
    assert process.stdout.readline().strip() == "ready"
    return process


def reach(prefix: list[str]) -> dict[str, bool]:
    """Which targets a connection from there gets through to."""
    return {
        name: subprocess.run(
            [*prefix, sys.executable, "-c", CONNECT, host, str(port)],
            capture_output=True,
            check=False,
        ).returncode
        == 0
        for name, (host, port) in TARGETS.items()
    }


def main() -> None:
    """Build the stand-in network, fence a task, try every target."""
    run("mount", "-t", "tmpfs", "none", "/run")  # `ip netns` keeps its names here
    run("sysctl", "-q", "-w", "net.ipv4.ip_forward=1")
    run("ip", "link", "set", "lo", "up")
    run("ip", "netns", "add", "net")
    far = ["ip", "netns", "exec", "net"]
    run("ip", "link", "add", "up0", "type", "veth", "peer", "name", "up1")
    run("ip", "link", "set", "up1", "netns", "net")
    run("ip", "addr", "add", NODE + "/24", "dev", "up0")
    run("ip", "link", "set", "up0", "up")
    run(*far, "ip", "addr", "add", GATE + "/24", "dev", "up1")
    run(*far, "ip", "addr", "add", OTHER + "/24", "dev", "up1")
    run(*far, "ip", "link", "set", "up1", "up")
    listeners = [
        listen(far, f"{GATE}:{PORT}", f"{GATE}:{PORT + 1}", f"{OTHER}:{PORT}"),
        listen([], f"{NODE}:{PORT}"),
    ]
    out: dict[str, object] = {}
    try:
        out["from_node"] = reach([])
        egress = TaskEgress(GATE, PORT)
        out["made"] = egress.make(TASK)
        if out["made"]:
            task = ["ip", "netns", "exec", TASK]
            out["from_task"] = reach(task)
            # A task that got rid of its own namespace's rules meets the node's rules.
            run(*task, "nft", "flush", "ruleset")
            out["from_task_without_inner_rules"] = reach(task)
            egress.drop(TASK)
            listed = subprocess.run(["ip", "netns", "list"], capture_output=True, text=True)
            tables = subprocess.run(["nft", "list", "tables"], capture_output=True, text=True)
            out["left_behind"] = [
                line for line in (listed.stdout + tables.stdout).splitlines() if "task" in line
            ]
    finally:
        for process in listeners:
            process.kill()
    print(json.dumps(out))


if __name__ == "__main__":
    main()
