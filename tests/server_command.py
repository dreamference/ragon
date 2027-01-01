"""`ragon-admin server start` and `server stop` on a machine without a GPU, for accounts_unit_session.py.

The commands are the shipped ones, from their command line to their end. Stand-ins: what the machine has
(its hardware, its free memory, the model's files), Docker and the engine. This `docker` starts the gate's
own command as a process of this machine, with the folders that its container would mount.

Usage: server_command.py admin <arguments of ragon-admin> | docker <arguments of docker> | engine <port>
"""

import json
import os
import signal
import subprocess
import sys
import time
import uuid
from http.server import ThreadingHTTPServer
from pathlib import Path

CONTAINERS = Path.home() / "containers"
NONE = "Error: No such container: "


def admin(arguments):
    """Runs `ragon-admin` as its entry point does, where a model server can start."""
    from unittest.mock import patch

    from dreamference.cli import main
    from dreamference.hardware.hardware_manager import HardwareManager
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry
    from dreamference.hardware.model_downloader import ModelDownloader
    from dreamference.vllm_server import VLLMServerManager
    from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher

    machine = HardwareTelemetry(
        is_gb10=True, gpu_name="NVIDIA GB10", driver_version="0", arch="aarch64",
        total_unified_memory_gb=128.0, available_memory_gb=128.0, used_memory_gb=0.0, vram_gb=0.0,
    )  # fmt: skip
    sys.argv = ["ragon-admin", *arguments]
    with (
        patch.object(HardwareManager, "detect_gb10_hardware", lambda: machine),
        patch.object(VLLMServerManager, "check_host_safety", lambda *_: None),
        patch.object(VLLMServerManager, "_evict_model_page_cache", lambda *_: 0.0),
        patch.object(VLLMServerManager, "_guard_load", lambda *_: None),
        patch.object(ModelDownloader, "is_model_complete", lambda *_, **__: True),
        patch.object(ChatTemplatePatcher, "prepare", lambda *_: "template"),
        patch("dreamference.hardware.download_model", lambda *_, **__: None),
        patch("dreamference.hardware.download_recipe_companions", lambda *_, **__: None),
    ):
        main()


def container(name):
    """The record of the container with this name or ID."""
    for path in CONTAINERS.glob("*.json"):
        record = json.loads(path.read_text())
        if name in (record["name"], record["id"]):
            return record
    raise SystemExit(NONE + name)


def end(record):
    """Ends a container's process, as `docker stop` does, and waits until its port is free."""
    try:
        os.kill(record["pid"], signal.SIGTERM)
        while Path(f"/proc/{record['pid']}").exists():
            time.sleep(0.02)
    except ProcessLookupError:
        pass


def run(words):
    """`docker run -d` of the gate or of the engine; any other container does not start."""
    name = words[words.index("--name") + 1] if "--name" in words else "container without a name"
    if name.startswith("dreamference-vllm-"):
        port = words[words.index("--port") + 1]
        command = ["-m", "tests.server_command", "engine", port]
    elif "--entrypoint" in words and name.startswith("dreamference-gate-"):
        mounts = [words[at + 1].split(":") for at, word in enumerate(words) if word == "-v"]
        first = next(at for at, word in enumerate(words) if word.endswith("model_gate_service.py"))
        command = words[first:]
        for host, inside, *_ in sorted(mounts, key=lambda each: -len(each[1])):
            command = [host + word[len(inside) :] if word.startswith(inside) else word for word in command]  # fmt: skip
    else:
        raise SystemExit(f"this stand-in starts no {name}")
    log = CONTAINERS / f"{name}.log"
    with log.open("wb") as out:
        made = subprocess.Popen(
            [sys.executable, *command], stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=True
        )  # fmt: skip
    record = {"name": name, "id": uuid.uuid4().hex * 2, "pid": made.pid, "log": str(log)}
    (CONTAINERS / f"{name}.json").write_text(json.dumps(record))
    print(record["id"])


def docker(words):
    """One `docker` command."""
    CONTAINERS.mkdir(exist_ok=True)
    with (CONTAINERS / "argv").open("a") as said:
        said.write(json.dumps(words) + "\n")
    verb = words[0]
    if verb == "run":
        run(words)
    elif verb in ("stop", "rm"):
        record = container(words[-1])
        end(record)
        if verb == "rm":
            (CONTAINERS / f"{record['name']}.json").unlink()
    elif verb == "inspect":
        names = [word for word in words[1:] if not word.startswith("-") and "{" not in word]
        record = container(names[0])
        wanted = next(word for word in words if "{" in word)
        for field, value in {
            "{{.Id}}": record["id"], "{{.State.Pid}}": str(record["pid"]),
            "{{.State.Running}}": "true", "{{.State.Status}}": "running",
        }.items():  # fmt: skip
            wanted = wanted.replace(field, value)
        print(wanted)
    elif verb == "logs":
        record = container(words[-1])
        follow = ["-f", f"--pid={record['pid']}"] if "-f" in words else []
        os.execvp("tail", ["tail", "-n", "+1", *follow, record["log"]])
    elif verb == "image":
        print("[{}]")
    elif verb not in ("ps", "info", "version"):
        raise SystemExit(f"this stand-in knows no docker {verb}")


def engine(port):
    """The engine: it lists its model and answers every request."""
    from tests.ragon_stand_in import _Handler

    class Answers(_Handler):
        def do_POST(self):  # noqa: N802
            if not self.path.endswith("/completions"):
                super().do_POST()
                return
            self.rfile.read(int(self.headers["Content-Length"]))
            said = {"index": 0, "message": {"role": "assistant", "content": "done"}, "text": "done"}
            said["finish_reason"] = "stop"
            self._reply(json.dumps({"choices": [said]}).encode())

    served = ThreadingHTTPServer(("127.0.0.1", port), Answers)
    served.requests, served.probes = [], []
    served.serve_forever()


if __name__ == "__main__":
    part, *given = sys.argv[1:]
    {"admin": admin, "docker": docker, "engine": lambda port: engine(int(port[0]))}[part](given)
