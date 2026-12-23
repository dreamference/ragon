"""One cloud task through the shipped worker, for tests/test_cloud_task_real.py (tracker #1337).

Real: the primary's gate, the spool, the consumer, `default_node_job` with nothing passed in, podman, the
task image with the `ragon` in RAGON_BIN, the network fence, and the report. Stand-ins: the engine (a
script that asks for one command, then answers), the accounts server of the gate tests, the start of
the systemd unit (the job runs in this process) and the forge (`git daemon` on loopback).

Prints one JSON line: the primary's record of the task and what the task itself saw.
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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

import pytest  # noqa: E402
import test_cloud_job_consumer as consumer_tests  # noqa: E402
import test_model_gate_placement as gate_tests  # noqa: E402
from test_cloud_gate_routes import turn_on, user_call  # noqa: E402

import dreamference.remote.cloud_job_consumer as cjc  # noqa: E402
from dreamference.admin.runner import AdminRunner  # noqa: E402
from dreamference.vllm_server.model_gate_cloud import CloudTasks  # noqa: E402

LIMIT_S = 100.0
# What the model has the task's agent run: the change asked for, and a look around.
COMMAND = "echo done > done.txt"
SETUP = "id -u > seen.txt; ls -A $HOME >> seen.txt; env | cut -d= -f1 | sort >> seen.txt"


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


async def one_task(cluster, port, folder, units, steps):
    """Send one task as a signed-in user and run the consumer until it has ended."""
    engine = Engine()
    server = await asyncio.start_server(engine.serve, "127.0.0.1", 0)
    node = cluster.nodes["P"]
    node["gate"].upstream = server.sockets[0].getsockname()[:2]
    turn_on(cluster, "P")
    store = CloudTasks(str(node["state"]))
    env_id = store.add_environment("Acme", f"git://127.0.0.1:{port}/repo.git", SETUP)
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
    return {
        **{key: task.get(key) for key in ("status", "error", "diff", "turns")},
        "steps": steps,
        "engine": engine.calls,
        "left": [str(p) for p in spaces.iterdir()] if spaces.exists() else [],
    }


def main():
    steps = []
    home = os.environ["HOME"]
    patch = pytest.MonkeyPatch()
    with tempfile.TemporaryDirectory(prefix="ragon-task-") as name:
        folder = Path(name)
        units = consumer_tests.install_fake_units(patch, folder)
        patch.setenv("HOME", home)  # podman's own files, and the task image, are there
        shipped = cjc.subprocess_step

        def seen(argv, **given):
            result = shipped(argv, **given)
            steps.append({"argv": argv[-3:], "code": result.code, "err": result.err[-1500:]})
            return result

        patch.setattr(cjc, "subprocess_step", seen)
        port, daemon = make_repository(folder)
        try:

            async def go():
                async with gate_tests.cluster(folder) as cluster:
                    return await one_task(cluster, port, folder, units, steps)

            print(json.dumps(asyncio.run(asyncio.wait_for(go(), LIMIT_S + 30))))
        finally:
            daemon.terminate()
            patch.undo()


if __name__ == "__main__":
    main()
