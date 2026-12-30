"""Run #179's stored-log test through a real node monitor and the pinned Linux engine image."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time
import uuid


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def records(directory):
    rows = []
    for path in sorted((directory / "traces").glob("*.jsonl")):
        for line in path.read_bytes().splitlines(keepends=True):
            if line.endswith(b"\n"):
                row = json.loads(line)
                if row.get("operation") == "engine.request":
                    rows.append(row)
    return rows


def check_rows(rows, mode):
    expected = (
        []
        if mode == "off"
        else [("ok", None), ("error", "internal"), ("cancelled", None), ("ok", None)]
    )
    actual = [(row["outcome"], row.get("error_kind")) for row in rows]
    require(actual == expected, f"{mode}: expected {expected}, stored {actual}")
    require(len({row["span_id"] for row in rows}) == len(rows), "repeated span ID")
    require(all(row["component"] == "engine" for row in rows), "wrong producer")


class StoredWriter:
    path = "/ragon-telemetry/engine.sock"

    def __init__(self, directory):
        self.directory = directory

    def spans(self, count):
        deadline = time.monotonic() + 15
        while len(rows := records(self.directory)) < count and time.monotonic() < deadline:
            time.sleep(0.1)
        require(len(rows) == count, f"wanted {count} records, saw {len(rows)}")
        return rows


def run_mode(args, mode, golden):
    work = args.output / mode
    work.mkdir(mode=0o700)
    model = work / "fixture"
    model.mkdir()
    config = work / "config"
    config.mkdir()
    (config / "config.toml").write_text(f"[features]\ntelemetry = {str(mode == 'on').lower()}\n")
    home = work / "home"
    home.mkdir()
    os.environ.update(
        HOME=str(home),
        CODEX_HOME=str(config),
        XDG_CONFIG_HOME=str(work / "xdg-config"),
        XDG_DATA_HOME=str(work / "xdg-data"),
        XDG_STATE_HOME=str(work / "state"),
    )
    from dreamference.config.setup_logging import telemetry_dir
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder

    directory = telemetry_dir()
    supports = RagonServeLaunchBuilder.takes_telemetry(args.image)
    require(
        supports, "the release registry has not enabled the telemetry feature for this exact image"
    )
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, ENGINE_RAGON
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    launch = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON
    )
    image_at = launch.index(args.image)
    prefix, engine_args = launch[:image_at], launch[image_at + 1 :]
    require(engine_args[0] == "ragon-serve", "unexpected executable in the registry launch")
    mounts = ModelGate.telemetry_volumes()
    require(bool(mounts) == (mode == "on"), f"{mode}: unexpected product mount decision")
    if mode == "on":
        offset = prefix.index(mounts[1]) - 1
        require(
            prefix[offset : offset + len(mounts)] == mounts, "product launch lacks the writer mount"
        )
        require(
            engine_args.count("--telemetry") == 1
            and engine_args[engine_args.index("--telemetry") + 1] == StoredWriter.path,
            "missing product span flag",
        )
    else:
        require(
            "--telemetry" not in engine_args and not any("/ragon-telemetry" in a for a in prefix),
            "writer flag or mount on the off command",
        )
    # Keep the launcher's device, user and resource settings. Replace the production model by the golden fixture.
    options = {
        "--gpus",
        "--device",
        "--group-add",
        "--user",
        "-u",
        "--userns",
        "--ipc",
        "--memory",
        "--memory-swap",
        "--cpus",
        "--oom-score-adj",
        "--ulimit",
        "--security-opt",
    }
    device = []
    for i, arg in enumerate(prefix):
        if arg.split("=", 1)[0] in options:
            device.append(arg)
            if "=" not in arg:
                device.append(prefix[i + 1])
    require(
        any("gpus" in a for a in device)
        if args.backend == "gb10"
        else any("/dev/kfd" in a for a in device),
        "backend differs from the native registry launch",
    )
    name = "ragon-span-" + uuid.uuid4().hex
    wrapper = work / "serve"
    cmd = [
        "docker",
        "run",
        "--rm",
        "--pull=never",
        "--name",
        name,
        "--network=host",
        *device,
        "-v",
        f"{model}:{model}:ro",
        *mounts,
        args.image,
        "ragon-serve",
    ]
    wrapper.write_text("#!/bin/sh\nexec " + shlex.join(cmd) + ' "$@"\n')
    wrapper.chmod(0o700)
    os.environ["RAGON_SERVE_BIN"] = str(wrapper)
    monitor_cmd = [
        str(args.monitor),
        "run",
        "--port",
        "1",
        "--engine-port",
        "2",
        "--root",
        str(work / "root"),
        "--db",
        str(work / "monitor.db"),
    ]
    env = os.environ.copy()
    env.pop("NOTIFY_SOCKET", None)
    with (work / "monitor.log").open("wb") as log:
        proc = subprocess.Popen(monitor_cmd, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            if mode == "on":
                deadline = time.monotonic() + 20
                while (
                    not (directory / "engine.sock").is_socket()
                    and time.monotonic() < deadline
                    and proc.poll() is None
                ):
                    time.sleep(0.1)
                require(
                    (directory / "engine.sock").is_socket(),
                    "ordinary user's real writer did not listen",
                )
            require(proc.poll() is None, "monitor exited before requests")
            golden.test_the_log_is_the_stored_one(model, StoredWriter(directory), mode)
            require(proc.poll() is None, "monitor exited during requests")
        finally:
            proc.terminate()
            try:
                proc.wait(15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise RuntimeError("monitor did not stop in 15 seconds")
            finally:
                subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=30)
    rows = records(directory)
    (work / "engine-rows.json").write_text(json.dumps(rows, indent=2))
    check_rows(rows, mode)
    if mode == "off":
        require(not directory.exists(), "writer state was created with telemetry off")
    else:
        require(
            not json.loads((directory / "counters.json").read_text())["dropped"],
            "writer reported drops",
        )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("product", "engine", "monitor", "output"):
        parser.add_argument("--" + name, type=lambda s: Path(s).resolve(), required=True)
    parser.add_argument(
        "--image", required=True, help="exact product registry reference with @sha256 digest"
    )
    parser.add_argument(
        "--monitor-sha256", required=True, help="digest from the reviewed build receipt"
    )
    parser.add_argument("--backend", choices=("gb10", "hip"), required=True)
    args = parser.parse_args(argv)
    require(
        sys.platform == "linux" and os.getuid() != 0,
        "use the ordinary node account on booked Linux",
    )
    require(bool(os.getenv("RAGON_NATIVE_BOOKING")), "set the planner booking ID")
    require(not sys.flags.optimize, "the engine test needs Python assertions")
    require(
        "@sha256:" in args.image and sha(args.monitor) == args.monitor_sha256,
        "image or monitor identity",
    )
    product = subprocess.check_output(
        ["git", "-C", args.product, "rev-parse", "HEAD"], text=True
    ).strip()
    pin = subprocess.check_output(
        ["git", "-C", args.product, "rev-parse", "HEAD:ragon-engine"], text=True
    ).strip()
    engine = subprocess.check_output(
        ["git", "-C", args.engine, "rev-parse", "HEAD"], text=True
    ).strip()
    require(pin == engine, "engine checkout differs from the product submodule")
    subprocess.run(["git", "-C", args.engine, "diff", "--quiet", "HEAD", "--", "tests"], check=True)
    image_check = subprocess.run(
        ["docker", "image", "inspect", args.image], capture_output=True, timeout=30, check=False
    )
    if image_check.returncode:
        from native_candidate import Blocked

        raise Blocked("stage the candidate image on the booked host")
    args.output.mkdir(mode=0o700, exist_ok=False)
    identity = {
        "product": product,
        "engine": engine,
        "monitor_sha256": args.monitor_sha256,
        "image": args.image,
        "backend": args.backend,
        "booking": os.environ["RAGON_NATIVE_BOOKING"],
    }
    (args.output / "identity.json").write_text(json.dumps(identity, indent=2))
    sys.path[:0] = [str(args.product), str(args.engine / "tests" / "server")]
    import tiny_request_span

    for mode in ("off", "on"):
        run_mode(args, mode, tiny_request_span)
    print("PASS stored logs matched, off stored zero, on stored ok/error/cancelled/ok")


if __name__ == "__main__":
    main()
