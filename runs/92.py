"""One session for runs/92.sh, held over `ragon app-server` as the terminal and the desktop app hold theirs.

`ragon exec` prints that a hook ran, but not what it told the person, and that sentence is what the run looks for.
Usage: 92.py <ragon> <folder> <node> <stage nodes> [task]. `node` is the name, id or address of the node whose model
the session must use, `stage nodes` the ids and names of the machines that hold a stage. It prints one line for the
node and for each thing that the agent and the hooks say; exit 0 when the node is the right one and the turn is
completed. Without a task it only looks at the node.
"""

import ipaddress
import json
import re
import subprocess
import sys
import threading
import urllib.parse

LIMIT_S = 1800
COMPLETED = "completed"
SESSION_NODE = (
    "RAGON_SESSION_NODE"  # `ragon` hands the node that it chose to the session's commands in it
)


def plain(host: str) -> str:
    """An address in its one short form, a name in small letters."""
    host = urllib.parse.unquote(host).strip("[]").lower()
    try:
        return str(ipaddress.ip_address(host))
    except ValueError:
        return host


def endpoints(node: dict) -> set[tuple[str, str, int]]:
    """Where the client sends the requests of a session with `node`: the model port, or its HTTPS gate.

    The gate is that of `https_gate_for` in ragon-rs/src/auth/mod.rs: the same port, and the host as it
    is when it is a name. For an address it is `<name>.local`, as the node's certificate names no address.
    """
    host, name, port = plain(node["address"]), node.get("name", ""), int(node["model_port"])
    found = {("http", host, port)}
    try:
        ipaddress.ip_address(host)
    except ValueError:
        return found | {("https", host, port)}
    if re.fullmatch(r"(?!-)[A-Za-z0-9-]{1,63}(?<!-)", name):
        found.add(("https", f"{name}.local".lower(), port))
    return found


def session_node(config: dict, provider: str) -> dict:
    """The node that the session's model requests go to, by the settings that the session runs with."""
    url = urllib.parse.urlsplit(config["model_providers"][provider]["base_url"])
    used = url.netloc
    told = ((config.get("shell_environment_policy") or {}).get("set") or {}).get(SESSION_NODE, "")
    if not told.startswith("{"):
        sys.exit(f"the session uses {used}, which is no node that ragon found")
    node = json.loads(told)
    port = url.port or {"http": 80, "https": 443}.get(url.scheme)
    if (url.scheme, plain(url.hostname or ""), port) not in endpoints(node):
        sys.exit(
            f"the session's requests go to {url.scheme}://{used} and not to its node {node.get('name')}"
        )
    return node


def refusal(node: dict, wanted: str, stages: list[str]) -> str:
    """Why `node` is not the one that the run needs, or ""."""
    names = {
        node.get(key, "").lower().removesuffix(".local") for key in ("node", "name", "address")
    }
    if wanted.lower().removesuffix(".local") not in names:
        return f"the session uses the node {node.get('name')} ({node.get('node')}) and not {wanted}"
    if names & {stage.lower().removesuffix(".local") for stage in stages}:
        return f"{wanted} holds a stage of the advisor, and its own model server is off"
    return ""


def show(who: str, text: str) -> None:
    """One line, whatever is in the text, so that nobody's words look like another's."""
    print(f"{who}: " + text.replace("\n", "\\n"), flush=True)


def main(ragon: str, folder: str, wanted: str, stages: str, task: str = "") -> int:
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
                    show(f"hook {params['run']['eventName']}", entry["text"])
            elif method == "item/completed" and params["item"]["type"] == "agentMessage":
                show("agent", params["item"]["text"])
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
        config = request(3, "config/read", cwd=folder)["config"]
        node = session_node(config, thread["modelProvider"])
        show("node", f"{node.get('name')} ({node.get('node')})")
        if why := refusal(node, wanted, stages.split()):
            sys.exit(why)
        if not task:
            return 0
        words = [{"type": "text", "text": task}]
        request(4, "turn/start", threadId=thread["thread"]["id"], input=words)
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
