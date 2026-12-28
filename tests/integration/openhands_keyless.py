"""Run on a Linux Docker bridge with the pinned OpenHands image already loaded."""

import os
import subprocess
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer
from tempfile import TemporaryDirectory
from threading import Thread
from types import SimpleNamespace
from unittest.mock import patch

from dreamference.chat.docker_bridge import DockerBridge
from dreamference.runner import openhands_runner as runner

CLIENT = """
import os
from litellm import completion
result = completion(
    model=os.environ["LLM_MODEL"], api_base=os.environ["LLM_BASE_URL"],
    api_key=os.environ["LLM_API_KEY"], messages=[{"role": "user", "content": "ping"}],
    timeout=15, num_retries=0,
)
assert result.choices[0].message.content == "keyless fixture"
"""


class PlainEngine(BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        if (
            self.path != "/v1/chat/completions"
            or self.headers.get("Authorization") != "Bearer unused"
        ):
            self.send_error(HTTPStatus.BAD_REQUEST)
            return
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(
            b'{"choices":[{"index":0,"message":{"role":"assistant","content":"keyless fixture"}}]}'
        )


def check_launch(port: int, home: str) -> None:
    config = SimpleNamespace(vllm_host=f"http://localhost:{port}", model="gpt-4")
    session = runner.OpenHandsRunner(config)
    with (
        patch.dict(os.environ, {"HOME": home, "LLM_API_KEY": "fixture-ambient"}),
        patch.object(session.vllm_manager, "check_health", return_value=True),
        patch.object(session.vllm_manager, "get_models", return_value=["gpt-4"]),
        patch.object(runner.OpenHandsInstaller, "pull_image_if_missing"),
        patch.object(runner, "subprocess") as launch,
    ):
        launch.call.return_value = 0
        assert session.run_session() == 0
    args = launch.call.call_args.args[0]
    environment = launch.call.call_args.kwargs["env"]
    assert environment["LLM_API_KEY"] == "unused"
    # Run the image's client with the runner's model settings, without the UI or Docker socket.
    settings = [v for i, v in enumerate(args) if i and args[i - 1] == "-e" and v.startswith("LLM_")]
    options = [word for value in settings for word in ("-e", value)]
    subprocess.run(
        [
            "docker",
            "run",
            "--pull=never",
            "--rm",
            *options,
            "--entrypoint",
            "python",
            runner.OPENHANDS_IMAGE,
            "-c",
            CLIENT,
        ],
        env={**os.environ, "LLM_API_KEY": environment["LLM_API_KEY"]},
        check=True,
        timeout=90,
    )


if __name__ == "__main__":
    with (
        HTTPServer((DockerBridge.gateway(), 0), PlainEngine) as engine,
        TemporaryDirectory() as home,
    ):
        worker = Thread(target=engine.serve_forever, daemon=True)
        worker.start()
        try:
            check_launch(engine.server_port, home)
        finally:
            engine.shutdown()
            worker.join()
