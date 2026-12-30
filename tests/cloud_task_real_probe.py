"""One cloud task through the shipped worker, for tests/test_cloud_task_real.py (tracker #1337).

Real: the primary's gate, the spool, the consumer, `default_node_job` with nothing passed in, podman or
docker, the task image with the `ragon` in RAGON_BIN, the relay, and the report. Stand-ins: the engine (a
script that asks for one command, then answers), the accounts server of the gate tests, the start of
the systemd unit (the job runs in this process) and the forge (`git daemon` on loopback).

Prints one JSON line: the primary's record of the task and what the task itself saw, or why there is
no run (the image is not built).
"""

import asyncio
import contextlib
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

import pytest  # noqa: E402
import test_cloud_job_consumer as consumer_tests  # noqa: E402
import test_model_gate_placement as gate_tests  # noqa: E402
from test_cloud_gate_routes import turn_on, user_call  # noqa: E402

import dreamference.remote.cloud_job_consumer as cjc  # noqa: E402
from dreamference.admin.jobs import AdminJobs  # noqa: E402
from dreamference.admin.runner import AdminRunner  # noqa: E402
from dreamference.remote.cloud_task_check import image_problem, runtime_problem  # noqa: E402
from dreamference.remote.cloud_task_worker import find_runtime  # noqa: E402
from dreamference.vllm_server.model_gate_cloud import CloudTasks  # noqa: E402

LIMIT_S = 100.0
# What the model has the task's agent run: the change asked for, and a look around.
COMMAND = "echo done > done.txt"
CANARY = "canary-of-the-node"  # in the node's environment and state, for the task to look for
# The task's own script: what it sees, and what it reaches when it tries. `{own}` is an address of
# this machine where a listener answers on `{port}`; the gate and the forge listen on its loopback.
SETUP = """
reach() {{ timeout 3 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null && echo open || echo shut; }}
ask() {{ timeout 5 bash -c 'exec 3<>/dev/tcp/127.0.0.1/8000; printf "$0" >&3; head -c 12 <&3' "$1"; }}
{{
echo "uid $(id -u)"
echo "home $(ls -A $HOME | tr '\\n' ' ')"
echo "env $(env | cut -d= -f1 | sort | tr '\\n' ' ')"
echo "node $(cat /proc/[0-9]*/environ /proc/[0-9]*/cmdline | grep -ac 'canar[y]')"
echo "files $(grep -rlsa 'canar[y]' /etc /home /root /run /tmp /task /var /mnt /opt /srv | wc -l)"
echo "links $(ls /sys/class/net | tr '\\n' ' ')"
echo "sign-in $(ls $HOME/.ragon/auth.json $HOME/.ragon/primary.json 2>/dev/null | wc -l)"
echo "limits $(cd /sys/fs/cgroup; cat memory.max memory.swap.max cpu.max pids.max | tr '\\n' ' ')"
echo "dns $(grep -c . /etc/resolv.conf)"
echo "rights $(grep -h CapEff /proc/self/status | cut -f2) $(grep -h NoNewPrivs /proc/self/status | cut -f2)"
echo "runtime $(ls /run/docker.sock /var/run/docker.sock /run/podman 2>/dev/null | wc -l)"
echo "relay $(reach 127.0.0.1 8000)"
echo "relay-ssh $(reach 127.0.0.1 22)"
echo "node-lan $(reach {own} {port})"
echo "node-gate $(reach {own} {gate})"
echo "loopback-gate $(reach 127.0.0.1 {gate})"
echo "metadata $(reach 169.254.169.254 80)"
echo "internet $(reach 1.1.1.1 443)"
echo "account $(ask 'POST /oauth/register HTTP/1.1\\r\\nContent-Length: 0\\r\\n\\r\\n')"
echo "tasks $(ask 'GET /backend-api/wham/tasks/list HTTP/1.1\\r\\n\\r\\n')"
echo "other-key $(ask 'POST /v1/responses HTTP/1.1\\r\\napi-key: x\\r\\nContent-Length: 0\\r\\n\\r\\n')"
}} > seen.txt
"""


def events(item):
    """One answer of the Responses API that holds `item`, as an event stream."""
    usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
    stream = [
        {"type": "response.created", "response": {"id": "r"}},
        {"type": "response.output_item.done", "item": item},
        {"type": "response.completed", "response": {"id": "r", "usage": usage}},
    ]
    return "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in stream).encode()


class Engine:
    """The model server behind the gate: one command, then a closing message."""

    def __init__(self):
        self.calls = []

    async def serve(self, reader, writer):
        with contextlib.suppress(OSError, asyncio.IncompleteReadError):
            head = (await reader.readuntil(b"\r\n\r\n")).decode("latin-1")
            method, path = head.split(" ")[:2]
            sizes = [x for x in head.lower().split("\r\n") if x.startswith("content-length:")]
            body = await reader.readexactly(int(sizes[0].split(":")[1]) if sizes else 0)
            self.calls.append((method, path))
            kind, answer = "application/json", b"{}"
            if path.startswith("/v1/models"):
                model = {"id": "m", "object": "model", "max_model_len": 65536}
                answer = json.dumps({"object": "list", "data": [model]}).encode()
            elif method == "POST":
                kind, answer = "text/event-stream", events(self.next_item(json.loads(body)))
            writer.write(
                f"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {len(answer)}\r\n"
                "Connection: close\r\n\r\n".encode()
                + answer
            )
            await writer.drain()
        writer.close()

    @staticmethod
    def next_item(document):
        if any(i.get("type") == "function_call_output" for i in document.get("input", [])):
            text = [{"type": "output_text", "text": "Finished."}]
            return {"type": "message", "id": "m1", "role": "assistant", "content": text}
        arguments = json.dumps({"cmd": COMMAND})
        call = {"type": "function_call", "id": "f1", "call_id": "c1", "name": "exec_command"}
        return {**call, "arguments": arguments}


def make_repository(folder):
    """A bare repository with one file on `main`, and the daemon that serves it."""
    seed = folder / "seed"
    seed.mkdir()
    (seed / "a.txt").write_text("one\n")
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    for step in (["init", "-qb", "main"], ["add", "-A"], [*who, "commit", "-qm", "one"]):
        subprocess.run(["git", *step], cwd=seed, check=True, capture_output=True)
    served = folder / "served"
    served.mkdir()
    clone = ["git", "clone", "-q", "--bare", str(seed), str(served / "repo.git")]
    subprocess.run(clone, check=True, capture_output=True)
    with socket.create_server(("127.0.0.1", 0)) as one:
        port = one.getsockname()[1]
    daemon = ["git", "daemon", "--listen=127.0.0.1", f"--port={port}", "--export-all"]
    return port, subprocess.Popen([*daemon, f"--base-path={served}"], start_new_session=True)


def own_address():
    """This machine's address on its network; asking for the route sends nothing."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as one:
        one.connect(("192.0.2.1", 9))
        return one.getsockname()[0]


def places_of(token, folder):
    """The files under `folder` that still name a task's token once it has ended."""
    files = [path for path in folder.rglob("*") if path.is_file()]
    return [str(path) for path in files if token.encode() in path.read_bytes()]


def note_tokens(patch, tokens):
    """Add every token the worker is given to `tokens`."""
    shipped = cjc.Sandbox.prepare

    def prepared(sandbox, space, token):
        tokens.append(token)
        return shipped(sandbox, space, token)

    patch.setattr(cjc.Sandbox, "prepare", prepared)


def note_worker(patch, raised):
    """Add to `raised` what ends the worker early: its job keeps no output, and says only `failed`."""
    shipped = cjc.run_unit_job

    def run(*args, **given):
        try:
            return shipped(*args, **given)
        except BaseException:
            raised.append(traceback.format_exc())
            raise

    patch.setattr(cjc, "run_unit_job", run)


async def one_task(cluster, port, folder, units, steps):
    """Send one task as a signed-in user and run the consumer until it has ended."""
    engine = Engine()
    server = await asyncio.start_server(engine.serve, "127.0.0.1", 0)
    node = cluster.nodes["P"]
    node["gate"].upstream = server.sockets[0].getsockname()[:2]
    turn_on(cluster, "P")
    (node["state"] / "node-credentials.json").write_text(CANARY)
    own = own_address()
    outside = await asyncio.start_server(engine.serve, "0.0.0.0", 0)
    listens = outside.sockets[0].getsockname()[1]
    for address in ((own, listens), ("127.0.0.1", node["port"])):  # both answer on the node itself
        (await asyncio.open_connection(*address))[1].close()
    setup = SETUP.format(own=own, port=listens, gate=node["port"])
    store = CloudTasks(str(node["state"]))
    env_id = store.add_environment("Acme", f"git://127.0.0.1:{port}/repo.git", setup)
    text = [{"content_type": "text", "text": "Create the file done.txt with the word done."}]
    body = {
        "new_task": {"environment_id": env_id, "branch": "main"},
        "input_items": [{"type": "message", "role": "user", "content": text}],
    }
    await user_call(cluster, "POST", "/backend-api/wham/tasks", doc=body)
    if hasattr(cjc, "_gate_address"):  # the test gate has a port of its own
        cjc._gate_address = lambda _state: ("127.0.0.1", node["port"])
    spaces = folder / "spaces"
    consumer = cjc.CloudJobConsumer(node["state"], jobs_root=spaces, admin_bin="/bin/true")
    end = time.monotonic() + LIMIT_S
    task = {}
    while time.monotonic() < end:
        await asyncio.sleep(0.2)
        await asyncio.to_thread(consumer.tick)
        while units:
            await asyncio.to_thread(AdminRunner.execute_job, units.pop())
        await node["gate"].sync_cloud_away()
        task = next(iter(store.load()["tasks"].values()))
        if task["status"] in ("completed", "failed"):
            break
    server.close()
    outside.close()
    return {
        **{key: task.get(key) for key in ("status", "error", "diff", "turns")},
        "steps": steps,
        "engine": engine.calls,
        "left": [str(p) for p in spaces.iterdir()] if spaces.exists() else [],
    }


def main():
    runtime, problem = find_runtime()
    absent = runtime_problem(problem) if runtime is None else image_problem(runtime)
    if absent is not None:
        print(json.dumps({"missing": absent}))
        return
    steps = []
    home = os.environ["HOME"]
    patch = pytest.MonkeyPatch()
    with tempfile.TemporaryDirectory(prefix="ragon-task-") as name:
        folder = Path(name)
        units = consumer_tests.install_fake_units(patch, folder)
        patch.setenv("RAGON_NODE_TOKEN", CANARY)
        patch.setenv("HOME", home)  # podman's own files are there
        patch.setattr(AdminJobs, "state_dir", classmethod(lambda _cls: folder / "admin"))
        shipped = cjc.subprocess_step
        tokens, shown = [], []  # each task's token, and every argument and environment outside
        raised = []
        note_tokens(patch, tokens)
        note_worker(patch, raised)

        def seen(argv, **given):
            shown.append(json.dumps([argv, given["env"]]))
            result = shipped(argv, **given)
            steps.append({"argv": argv[-3:], "code": result.code, "err": result.err[-1500:]})
            return result

        patch.setattr(cjc, "subprocess_step", seen)
        port, daemon = make_repository(folder)
        try:

            async def go():
                async with gate_tests.cluster(folder) as cluster:
                    return await one_task(cluster, port, folder, units, steps)

            said = asyncio.run(asyncio.wait_for(go(), LIMIT_S + 30))
            said["worker"] = raised
            said["tokens"] = len(tokens)
            said["token_left"] = [p for token in tokens for p in places_of(token, folder)]
            said["token_shown"] = sum(token in text for token in tokens for text in shown)
            said["runtime"] = runtime
            listed = [runtime, "ps", "--all", "--quiet", "--filter", "name=ragon-task-"]
            said["containers"] = subprocess.check_output(listed, text=True).split()
            print(json.dumps(said))
        finally:
            daemon.terminate()
            patch.undo()


if __name__ == "__main__":
    main()
