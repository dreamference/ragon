"""Start the release launcher in an isolated state directory, twice, with its pinned Mac or Windows engine."""

import argparse
import hashlib
import http.client
import json
import os
import platform
import re
import socket
import subprocess
import time
from pathlib import Path

SERVED = "RadixArk/Qwen3.8-27B-NVFP4"
DIAGNOSTIC = "telemetry: the engine runs without --telemetry: its requests leave no span"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def request(port, path, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=90)
    try:
        conn.request(
            "GET" if body is None else "POST",
            path,
            None if body is None else json.dumps(body),
            {"Content-Type": "application/json"},
        )
        response = conn.getresponse()
        data = response.read()
        if response.status != 200:
            raise RuntimeError(f"{path}: HTTP {response.status}")
        return data
    finally:
        conn.close()


def judge(on, capable, log, rows, answer, writer_exists):
    if log.count(DIAGNOSTIC) != int(on and not capable):
        raise ValueError("unexpected number of unsupported-engine diagnostics")
    if writer_exists != on:
        raise ValueError("telemetry writer directory does not follow the switch")
    if capable and on:
        if [(r["outcome"], r["component"]) for r in rows] != [("ok", "engine"), ("ok", "engine")]:
            raise ValueError("expected exactly the launcher canary and the measured request")
        if (
            rows[-1]["count"] != answer["usage"]["completion_tokens"]
            or rows[0]["span_id"] == rows[-1]["span_id"]
        ):
            raise ValueError("unexpected token count or duplicate span ID")
    elif rows:
        raise ValueError("unexpected engine request span")
    if not answer["choices"] or not answer["id"].startswith("chatcmpl-"):
        raise ValueError("unexpected completion shape")
    return answer["choices"][0]["message"], answer["usage"]["completion_tokens"]


def run(args, system, mode, capable):
    on = mode == "on"
    home = args.output / mode
    state = home / "state"
    state.mkdir(parents=True)
    windows = system == "Windows"
    config = (home / "web" if windows else home) / ".ragon"
    config.mkdir(parents=True)
    (config / "config.toml").write_text(f"[features]\ntelemetry = {str(on).lower()}\n")
    env = os.environ.copy()
    env.update(
        HOME=str(home),
        USERPROFILE=str(home),
        CODEX_HOME=str(config),
        XDG_STATE_HOME=str(home / "xdg"),
        LOCALAPPDATA=str(home / "local"),
        APPDATA=str(home / "roaming"),
    )
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    command = [
        str(args.launcher),
        "server",
        "run",
        "--state-dir",
        str(state),
        "--port",
        str(port),
        "--host",
        "127.0.0.1",
    ]
    if windows:
        # The foreground service command from Get-DefaultEngineArgs, with the job's paths and port.
        command.extend(
            [
                "--",
                str(args.binary),
                "--model",
                str(args.model),
                "--served-model-name",
                SERVED,
                "--host",
                "127.0.0.1",
                "--port",
                str(port),
                "--max-context",
                "131072",
                "--draft",
                str(args.draft),
                "--draft-block",
                "12",
                "--sessions",
                "2",
                "--sparse-head-dir",
                str(args.sparse),
            ]
        )
    else:
        if args.binary.name != "ragon-serve" or args.binary.parent.name != "bin":
            raise ValueError("Mac requires unpacked package/bin/ragon-serve")
        (state / "engine").symlink_to(args.binary.parent.parent, target_is_directory=True)
        (state / "model").symlink_to(args.model, target_is_directory=True)
        (state / "drafter").symlink_to(args.draft, target_is_directory=True)
        if (state / "drafter/sparse-head").resolve(strict=True) != args.sparse:
            raise ValueError("Mac recipe expects its sparse head at drafter/sparse-head")
    (home / "command.json").write_text(json.dumps(command))
    logfile = home / "launcher.log"
    with logfile.open("wb") as stream:
        proc = subprocess.Popen(command, env=env, cwd=home, stdout=stream, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 300
            while "canary: ok (" not in logfile.read_text(errors="replace"):
                if proc.poll() is not None or time.monotonic() >= until:
                    raise RuntimeError(
                        f"{mode}: launcher exited or its tool-call canary did not pass"
                    )
                time.sleep(0.25)
            answer = json.loads(
                request(
                    port,
                    "/v1/chat/completions",
                    {
                        "model": SERVED,
                        "messages": [
                            {"role": "user", "content": "Reply with only the number: 17*3."}
                        ],
                        "temperature": 0,
                        "max_tokens": 24,
                        "chat_template_kwargs": {"enable_thinking": False},
                    },
                )
            )
            (home / "answer.json").write_text(json.dumps(answer))
            metrics = request(port, "/metrics").decode()
            (home / "metrics.txt").write_text(metrics)
        finally:
            (state / "stop").touch()
            try:
                code = proc.wait(40)
            except subprocess.TimeoutExpired:
                proc.terminate()
                try:
                    proc.wait(12)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
                raise RuntimeError("supervisor did not finish its normal stop")
    if code != 0:
        raise RuntimeError(f"{mode}: supervisor exit {code}")
    folders = list(home.glob("**/logs/telemetry"))
    rows = [
        r
        for directory in folders
        for path in (directory / "traces").glob("*.jsonl")
        for r in map(json.loads, path.read_text().splitlines())
        if r.get("operation") == "engine.request"
    ]
    result = judge(on, capable, logfile.read_text(errors="replace"), rows, answer, bool(folders))
    names = {
        re.split(r"[{\s]", s, 1)[0] for s in metrics.splitlines() if s and not s.startswith("#")
    }
    if not names:
        raise ValueError("no metric names")
    return result, names


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("product", "launcher", "binary", "model", "draft", "sparse", "output"):
        parser.add_argument("--" + name, type=lambda s: Path(s).resolve(), required=True)
    parser.add_argument(
        "--launcher-sha256", required=True, help="digest from the matching product build receipt"
    )
    args = parser.parse_args(argv)
    system = platform.system()
    if system not in ("Windows", "Darwin") or not os.getenv("RAGON_NATIVE_BOOKING"):
        parser.error("native mode requires a booked Mac or Windows node")
    mac = system == "Darwin"
    pin_path = (
        args.product
        / ".github"
        / ("release-engine-macos.json" if mac else "release-engine-windows.json")
    )
    pin = json.loads(pin_path.read_text())
    expected = pin["ragon_serve_sha256"] if mac else pin["files"]["ragon-serve.exe"]
    if digest(args.binary) != expected or digest(args.launcher) != args.launcher_sha256:
        parser.error("binary differs from package pin or launcher from build receipt")
    # Read capability from the actual package. On Mac this leg requires
    # automatic wiring, so an unsupported package cannot pass.
    help_result = subprocess.run([str(args.binary), "--help"], capture_output=True, timeout=30)
    capable = b"--telemetry" in help_result.stdout + help_result.stderr
    if mac and not capable:
        from native_candidate import Blocked

        raise Blocked("stage a telemetry-capable Mac package")
    args.output.mkdir(mode=0o700, exist_ok=False)
    identity = {
        "product": subprocess.check_output(
            ["git", "-C", args.product, "rev-parse", "HEAD"], text=True
        ).strip(),
        "engine": pin["engine_commit"],
        "binary_sha256": expected,
        "launcher_sha256": args.launcher_sha256,
        "system": system,
        "booking": os.environ["RAGON_NATIVE_BOOKING"],
    }
    (args.output / "identity.json").write_text(json.dumps(identity, indent=2))
    results = [run(args, system, mode, capable) for mode in ("off", "on")]
    if results[0] != results[1]:
        raise RuntimeError("answer, token count or metric names changed between starts")
    print("PASS: both native starts, switch diagnostics, writer records, answers and metric names")


if __name__ == "__main__":
    main()
