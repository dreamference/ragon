"""#1350: the scheduler inside the installed `ragon web` server starts a due automation by itself.

    python3 runs/1350_tick.py <installed ragon> <new evidence folder>

It uses the account's own ~/.ragon, so only on a computer that is thrown away (RUN_DISPOSABLE=1). On Windows
install.ps1 must have set the sandbox up. The model is a stand-in on loopback; the server, the scheduler, the
packaged runner and the app-server are real. Exit 0: the run is in the automation's list of runs as done.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final

MODEL: Final = "fixture/automation-model"
PROMPT: Final = "TICK-PROOF-1350: answer with one line."
ANSWER: Final = "Tick answered."
NAME: Final = "tick-proof"
PORT: Final = 18350
SETTINGS: Final = 'approval_policy = "never"\nsandbox_mode = "danger-full-access"\n'


class Model(BaseHTTPRequestHandler):
    """The two requests of a turn; anything else is not found."""

    prompts = 0

    def reply(self, status: int, kind: str, body: bytes) -> None:
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:  # noqa: N802 (the stdlib's name)
        if self.path != "/v1/models":
            self.reply(404, "application/json", b"{}")
            return
        model = {"id": MODEL, "object": "model", "owned_by": "ragon-engine", "max_model_len": 65536}
        self.reply(200, "application/json", json.dumps({"object": "list", "data": [model]}).encode())

    def do_POST(self) -> None:  # noqa: N802 (the stdlib's name)
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path != "/v1/responses":
            self.reply(404, "application/json", b"{}")
            return
        Model.prompts += PROMPT.encode() in body
        text = [{"type": "output_text", "text": ANSWER}]
        item = {"type": "message", "id": "message", "role": "assistant", "content": text}
        usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        events = (
            {"type": "response.created", "response": {"id": "fixture"}},
            {"type": "response.output_item.done", "item": item},
            {
                "type": "response.completed",
                "response": {"id": "fixture", "status": "completed", "usage": usage},
            },
        )
        stream = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events)
        self.reply(200, "text/event-stream", stream.encode())

    def log_message(self, *_: object) -> None:
        """Say nothing."""


def git(project: Path, *words: str) -> None:
    """Run git with an author of its own."""
    author = ("-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid")
    subprocess.run(["git", *author, *words], cwd=project, check=True)


def wait(what: str, seconds: float, server: subprocess.Popen[bytes], seen: object) -> object:
    """Return what `seen` finds, as long as the server runs."""
    until = time.monotonic() + seconds
    while not (found := seen()):  # type: ignore[operator]
        if server.poll() is not None:
            raise SystemExit(f"the server ended with {server.returncode} before: {what}")
        if time.monotonic() > until:
            raise SystemExit(f"no {what} within {seconds:.0f} s")
        time.sleep(1)
    return found


def main() -> None:
    """Start the server, save an automation that is due within the next minutes, and wait for its record."""
    if os.environ.get("RUN_DISPOSABLE") != "1":
        raise SystemExit("this uses the account's own ~/.ragon: set RUN_DISPOSABLE=1 on a throw-away computer")
    ragon, evidence = Path(sys.argv[1]).resolve(), Path(sys.argv[2])
    evidence.mkdir(parents=True)
    home = Path.home() / ".ragon"
    folder = home / "automations" / NAME
    if folder.exists():
        raise SystemExit(f"{folder} is there already")
    home.mkdir(exist_ok=True)
    config = home / "config.toml"
    installed = config.read_text(encoding="utf-8-sig") if config.exists() else ""
    for key in ("approval_policy", "sandbox_mode"):
        if any(line.split("=")[0].strip() == key for line in installed.splitlines()):
            raise SystemExit(f"{config} sets {key} already")
    config.write_text(SETTINGS + installed, encoding="utf-8")

    project = evidence.resolve().parent / "tick-project"
    project.mkdir()
    git(project, "init", "-q")
    (project / "note.txt").write_text("original\n", encoding="utf-8")
    git(project, "add", "note.txt")
    git(project, "commit", "-qm", "Initial fixture")

    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    env = {
        **os.environ,
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_port}",
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }
    with (evidence / "server.log").open("wb") as log:
        server = subprocess.Popen(
            [ragon, "web", "serve", "--port", str(PORT)], stdin=subprocess.DEVNULL,
            stdout=log, stderr=log, cwd=project, env=env,
        )  # fmt: skip
        try:
            ticks = home / "ragon-automations" / "scheduler.json"
            wait("tick of the scheduler", 120, server, ticks.is_file)
            # The scheduler reads the rule in the computer's local time.
            due = (time.time() + 20) // 60 * 60 + 60
            at = time.localtime(due)
            now = int(time.time() * 1000)
            rule = f"RRULE:FREQ=DAILY;BYHOUR={at.tm_hour};BYMINUTE={at.tm_min}"
            fields = {
                "id": NAME, "kind": "cron", "name": "Tick proof", "prompt": PROMPT, "status": "ACTIVE",
                "rrule": rule, "cwds": [str(project)], "created_at": now, "updated_at": now,
            }  # fmt: skip
            # A JSON string, number or list of strings is the same in TOML.
            text = "version = 1\n" + "".join(f"{key} = {json.dumps(value)}\n" for key, value in fields.items())
            folder.mkdir(parents=True)
            (folder / "automation.toml").write_text(text, encoding="utf-8")
            print(f"due at {time.strftime('%H:%M', at)}: {rule}", flush=True)

            def ended() -> list[dict[str, object]]:
                records = []
                for path in (home / "ragon-automations").rglob("run-*.json"):
                    try:
                        record = json.loads(path.read_text(encoding="utf-8"))
                    except (OSError, ValueError):
                        continue  # being written
                    if record.get("automation_id") == NAME and record.get("ended_at_ms"):
                        shutil.copy(path, evidence)
                        records.append(record)
                return records

            [record] = wait("ended run", 420, server, ended)  # type: ignore[misc]
        finally:
            server.terminate()
            server.wait(30)
            model.shutdown()
    print(json.dumps(record, indent=1))
    # The rule names a minute; the second in it is that of the time the automation was saved.
    late = (record["started_at_ms"] - record["scheduled_at_ms"]) / 1000
    assert record["state"] == "done", record["state"]
    assert record["final_message"] == ANSWER, record["final_message"]
    assert due <= record["scheduled_at_ms"] / 1000 < due + 60, record["scheduled_at_ms"]
    assert 0 <= late < 90, f"started {late:.0f} s after its time"
    assert Model.prompts >= 1, "the model never saw the prompt"
    print(f"pass: the server started the run {late:.1f} s after its time and recorded it as done")


if __name__ == "__main__":
    main()
