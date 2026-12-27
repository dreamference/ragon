"""Exercise the composite steps with a disposable Git repository and recorded node."""

from __future__ import annotations

import json
import os
import shlex
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any

import yaml

ACTION = Path(__file__).resolve().parents[1] / ".github/actions/ragon-review/action.yml"
LOOPBACK = socket.gethostbyname("localhost")
FINDING = "sample.py:1 changes the result from 1 to 2."


class RecordedNode(BaseHTTPRequestHandler):
    """Serve the model metadata and a fixed Responses API turn on loopback."""

    server: ReviewNodeServer

    def do_GET(self) -> None:
        """Return discovery metadata for the recorded model."""
        if self.path == "/v1/models":
            self.reply({"data": [{"id": "recorded-review", "max_model_len": 32768}]})
        elif self.path == "/ragon/v1/info":
            self.reply({"node_id": "recorded-node", "accounts": True})
        else:
            self.send_error(404)

    def do_POST(self) -> None:
        """Record the request and replay a completed review message."""
        if self.path != "/v1/responses":
            self.send_error(404)
            return
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append((json.loads(body), self.headers.get("Authorization")))
        message = {
            "id": "msg-review",
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": FINDING, "annotations": []}],
        }
        events: list[dict[str, Any]] = [
            {"type": "response.created", "response": {"id": "resp-review"}},
            {"type": "response.output_item.added", "output_index": 0, "item": message},
            {"type": "response.output_item.done", "output_index": 0, "item": message},
            {"type": "response.completed", "response": {"id": "resp-review"}},
        ]
        data = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events)
        self.reply(data, "text/event-stream")

    def reply(self, body: dict[str, Any] | str, content_type: str = "application/json") -> None:
        """Send a finite HTTP body."""
        data = (body if isinstance(body, str) else json.dumps(body)).encode()
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, _format: str, *args: object) -> None:
        """Keep fixture HTTP traffic out of test output."""


class ReviewNodeServer(HTTPServer):
    """Track model requests for the current test."""

    def __init__(self) -> None:
        super().__init__((LOOPBACK, 0), RecordedNode)
        self.requests: list[tuple[dict[str, Any], str | None]] = []


@contextmanager
def recorded_node() -> Iterator[ReviewNodeServer]:
    """Run the HTTP replay fixture for a single action invocation."""
    with ReviewNodeServer() as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


@unittest.skipIf(sys.platform == "win32", "runs Linux and macOS composite bash steps")
class ReviewActionTest(unittest.TestCase):
    """Run each real Bash step while substituting the GitHub CLI boundary."""

    def setUp(self) -> None:
        """Set up a synthetic pull request and CLI shims."""
        temp = self.enterContext(tempfile.TemporaryDirectory())
        self.root = Path(temp)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.metadata = yaml.safe_load(ACTION.read_text())
        self.steps = self.metadata["runs"]["steps"]
        self.env = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": temp,
            "RUNNER_TEMP": temp,
            "GITHUB_EVENT_NAME": "pull_request_target",
            "GITHUB_REPOSITORY": "example/review-test",
            "PR_NUMBER": "7",
        }
        self.diff = self.make_diff()
        self.install_gh()
        self.install_ragon()

    def make_diff(self) -> str:
        """Generate the pull request diff from an actual local Git repository."""
        repo = self.root / "repo"
        repo.mkdir()

        def git(*args: str) -> str:
            return subprocess.check_output(["git", "-C", str(repo), *args], env=self.env, text=True)

        git("init", "--quiet")
        source = repo / "sample.py"
        for result in (1, 2):
            source.write_text(f"result = {result}\n")
            git("add", "sample.py")
            git(
                "-c",
                "user.name=Review Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "Fixture",
            )
        self.env["PR_HEAD"] = git("rev-parse", "HEAD").strip()
        diff = git("diff", "HEAD^", "HEAD", "--", "sample.py")
        (self.root / "patch").write_text(diff)
        return diff

    def install_gh(self) -> None:
        """Give the synthetic repository exactly the action's GitHub API surface."""
        self.executable(
            "gh",
            r"""
            set -eu
            [[ "$GH_TOKEN" == test-github-token ]]
            printf '%s\n' "$*" >> "$HOME/gh.log"
            pull=repos/example/review-test/pulls/7
            publish="api --hostname github.com --method POST $pull/reviews"
            review_fields="--raw-field event=COMMENT --raw-field commit_id=$PR_HEAD --field body=@"
            case "$*" in
              "api --hostname github.com $pull --header Accept: application/vnd.github.diff")
                cat "$HOME/patch" ;;
              "api --hostname github.com $pull --jq .head.sha")
                printf '%s\n' "$PR_HEAD" ;;
              "$publish $review_fields"*)
                field=${!#}
                cp "${field#body=@}" "$HOME/published" ;;
              *) exit 9 ;;
            esac
            """,
        )

    def install_ragon(self) -> None:
        """Use a CLI stand-in by default and allow a traced installed binary for proof."""
        real = os.environ.get("REVIEW_ACTION_REAL_RAGON")
        if real:
            trace = shlex.quote(str(self.root / "network.trace"))
            binary = shlex.quote(real)
            self.executable(
                "ragon",
                f'exec strace -f -qq -e connect,sendto,sendmsg,sendmmsg -o {trace} {binary} "$@"',
            )
            return

        driver = self.root / "review.py"
        driver.write_text(
            """
import json
import os
import sys
import urllib.request
from pathlib import Path
from typing import Any, Iterator

assert not os.environ.keys() & {"GH_TOKEN", "GITHUB_TOKEN"}
assert os.environ["DREAMFERENCE_RAGON_AIRGAPPED"] == "on"
assert os.environ["DREAMFERENCE_RAGON_APPLY_PATCH"] == "off"
assert "features.shell_tool=false" in sys.argv
assert "features.unified_exec=false" in sys.argv
assert "features.code_mode_host=false" in sys.argv
assert 'web_search="disabled"' in sys.argv
assert sys.argv[1:7] == ["-a", "never", "exec", "--sandbox", "read-only", "--skip-git-repo-check"]
request = urllib.request.Request(
    os.environ["DREAMFERENCE_VLLM_HOST"] + "/v1/responses",
    data=json.dumps({"input": sys.stdin.read()}).encode(),
    headers={"Authorization": "Bearer " + os.environ["RAGON_API_KEY"]},
)
with urllib.request.urlopen(request, timeout=5) as response:
    for line in response:
        if line.startswith(b"data: "):
            event = json.loads(line[6:])
            if event["type"] == "response.output_item.done":
                Path(sys.argv[-2]).write_text(event["item"]["content"][0]["text"] + "\\n")
"""
        )
        self.executable(
            "ragon", f'exec {shlex.quote(sys.executable)} {shlex.quote(str(driver))} "$@"'
        )

    def executable(self, name: str, script: str) -> None:
        """Write a Bash shim into the disposable runner path."""
        command = self.bin / name
        command.write_text("#!/bin/bash\n" + script + "\n")
        command.chmod(0o700)

    def step(self, index: int, **env: str) -> str:
        """Execute the actual action run block as an Actions Bash step."""
        result = subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", self.steps[index]["run"]],
            env=self.env | env,
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        log = Path(env.get("REVIEW_DIR", self.root)) / "review.log"
        self.assertEqual(
            result.returncode,
            0,
            result.stderr + result.stdout + (log.read_text() if log.exists() else ""),
        )
        return result.stdout

    def fetch(
        self, enabled: str = "true", token: str = "test-github-token"
    ) -> tuple[str, dict[str, str]]:
        """Run the fetch step and parse its GitHub Actions outputs."""
        output = self.root / "step-output"
        log = self.step(0, REVIEW_ENABLED=enabled, GH_TOKEN=token, GITHUB_OUTPUT=str(output))
        values = (
            dict(line.split("=", 1) for line in output.read_text().splitlines())
            if output.exists()
            else {}
        )
        return log, values

    def test_default_off(self) -> None:
        """The default switch stops before the action calls either service."""
        log, outputs = self.fetch(enabled=self.metadata["inputs"]["enabled"]["default"])
        self.assertIn("Ragon review disabled.", log)
        self.assertEqual(outputs, {})
        self.assertFalse((self.root / "gh.log").exists())

    def test_missing_token(self) -> None:
        """Missing credentials skip both fetch and publish with exit zero."""
        log, outputs = self.fetch(token="")
        self.assertIn("no GitHub token", log)
        self.assertEqual(outputs, {})
        self.assertIn("publish skipped", self.step(2, GH_TOKEN="", REVIEW_DIR=str(self.root)))
        self.assertFalse((self.root / "gh.log").exists())

    def test_enabled_review(self) -> None:
        """Send the Git diff to the recorded node and post the expected review."""
        self.assertEqual(self.steps[1]["if"], "steps.fetch.outputs.ready == 'true'")
        self.assertEqual(self.steps[2]["if"], self.steps[1]["if"])
        _, outputs = self.fetch()
        self.assertEqual(outputs["ready"], "true")
        review_dir = outputs["dir"]
        with recorded_node() as node:
            node_url = f"http://{LOOPBACK}:{node.server_port}"
            self.step(
                1,
                REVIEW_DIR=review_dir,
                DREAMFERENCE_VLLM_HOST=node_url,
                RAGON_API_KEY="test-node-key",
                GH_TOKEN="test-github-token",
            )
            ((request, bearer),) = node.requests
            self.assertEqual(bearer, "Bearer test-node-key")
            prompt = request["input"]
            if isinstance(prompt, list):
                prompt = "\n".join(
                    item["text"]
                    for message in prompt
                    if message["role"] == "user"
                    for item in message["content"]
                )
            self.assertIn(self.diff, prompt)
            self.assertNotIn("test-github-token", json.dumps(request))
            if os.environ.get("REVIEW_ACTION_REAL_RAGON"):
                tools = {tool.get("name", tool["type"]) for tool in request.get("tools", [])}
                self.assertLessEqual(tools, {"update_plan", "request_user_input"})
                self.verify_egress(node.server_port)
        self.step(2, GH_TOKEN="test-github-token", REVIEW_DIR=review_dir)
        head = self.env["PR_HEAD"]
        self.assertEqual(
            (self.root / "published").read_text().rstrip("\n"),
            f"Ragon review for `{head}`.\n\n    {FINDING}",
        )
        self.assertEqual(len((self.root / "gh.log").read_text().splitlines()), 3)
        self.step(3, REVIEW_DIR=review_dir)
        self.assertFalse(Path(review_dir).exists())

    def verify_egress(self, node_port: int) -> None:
        """Allow only the replay server for real CLI network syscalls."""
        trace = (self.root / "network.trace").read_text()
        addresses = [line for line in trace.splitlines() if "sa_family=AF_INET" in line]
        self.assertTrue(addresses)
        for address in addresses:
            self.assertIn(f"sin_port=htons({node_port})", address)
            self.assertIn(f'inet_addr("{LOOPBACK}")', address)


if __name__ == "__main__":
    unittest.main()
