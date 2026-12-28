"""One session for runs/92.sh, held over `ragon app-server` as the terminal and the desktop app hold theirs.

`ragon exec` prints that a hook ran, but not what it told the person, and that sentence is what the run looks for.
Usage: 92.py <ragon> <folder> <task>. It prints what the agent and the hooks say; exit 0 when the turn is completed.
"""

import json
import subprocess
import sys
import threading

LIMIT_S = 1800
COMPLETED = "completed"


def main(ragon: str, folder: str, task: str) -> int:
    """Runs one turn in `folder`."""
    server = subprocess.Popen(
        [ragon, "app-server"], cwd=folder, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    limit = threading.Timer(LIMIT_S, server.kill)
    limit.start()

    def send(**message: object) -> None:
        server.stdin.write(json.dumps(message) + "\n")
        server.stdin.flush()

    def until(wanted) -> dict:
        for line in server.stdout:
            message = json.loads(line)
            method, params = message.get("method"), message.get("params", {})
            if method == "hook/completed":
                for entry in params["run"]["entries"]:
                    print(f"hook {params['run']['eventName']}: {entry['text']}", flush=True)
            elif method == "item/completed" and params["item"]["type"] == "agentMessage":
                print(f"agent: {params['item']['text']}", flush=True)
            if "error" in message:
                sys.exit(f"the app server refused: {message['error']}")
            if wanted(message):
                return message
        sys.exit("the app server ended before the turn did")

    def request(number: int, method: str, **params: object) -> dict:
        send(id=number, method=method, params=params)
        return until(lambda message: message.get("id") == number and "method" not in message)[
            "result"
        ]

    try:
        request(1, "initialize", clientInfo={"name": "run-92", "title": None, "version": "0"})
        send(method="initialized")
        thread = request(
            2, "thread/start", cwd=folder, approvalPolicy="never", sandbox="workspace-write"
        )
        words = [{"type": "text", "text": task}]
        request(3, "turn/start", threadId=thread["thread"]["id"], input=words)
        ended = until(lambda message: message.get("method") == "turn/completed")
    finally:
        server.stdin.close()
        try:
            server.wait(timeout=20)
        except subprocess.TimeoutExpired:
            server.kill()
        limit.cancel()
    status = ended["params"]["turn"]["status"]
    print(f"turn: {status}")
    return 0 if status == COMPLETED else 1


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
