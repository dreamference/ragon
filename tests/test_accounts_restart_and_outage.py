"""The same person after a restart of the accounts service, and at a secondary whose primary is away (#6890).

The nodes are tests/live_node.py's: the shipped accounts service as its own process, the shipped gate over
TLS, and the built `ragon` as the client and as the app-server. The model's words are the only stand-in.
Gated: RAGON_E2E_RAGON is the built `ragon`; RAGON_E2E_REQUIRE=1 turns a missing one into a failure.
"""

import asyncio
import json
import shutil
import ssl
import urllib.error
import urllib.request
from contextlib import ExitStack

import pytest
from ragon_stand_in import StandInModel
from remote_conform import Rpc, app_server, short_socket_dir, write_config

from tests.live_node import NEEDS_RAGON, RAGON, LiveNode, short_folder

pytestmark = NEEDS_RAGON

UNREACHABLE = "authentication server unreachable"


@pytest.fixture
def stack():
    with ExitStack() as made:
        yield made


@pytest.fixture
def homes(stack):
    return short_folder(stack)


@pytest.fixture
def primary(stack, claim, homes):
    return LiveNode(
        stack, homes / "primary", claim, stack.enter_context(StandInModel()), users=["alice", "bob"]
    )


def asked(model, question):
    """The requests in which the model read `question`."""
    return [each for each in model.requests if question in json.dumps(each["input"])]


async def session(node, token):
    """A client's session at the node's gate, as `ragon --remote` attaches."""
    trust = ssl.create_default_context(cafile=str(node.ca))
    streams = await asyncio.open_connection("localhost", node.port, ssl=trust)
    rpc = await Rpc._upgrade(*streams, f"localhost:{node.port}", token)
    await rpc.initialize()
    return rpc


async def turn(rpc, thread, question):
    """Asks `question` in the thread and waits for the end of its turn."""
    said = [{"type": "text", "text": question, "text_elements": []}]
    started = await rpc.call("turn/start", {"threadId": thread, "input": said})
    assert "error" not in started, started
    done = (await rpc.until("turn/completed"))["params"]["turn"]
    assert done["status"] == "completed", done


def people(node, *sessions):
    """Who the node says each of `sessions` belongs to."""
    said = [node.call("GET", "/ragon/v1/users/me", each["access_token"]) for each in sessions]
    assert all(status == 200 for status, _ in said), said
    return [person for _, person in said]


def texts(thread):
    """What was said in a thread, in order."""
    said = []
    for each in thread["turns"]:
        for item in each["items"]:
            said += [part["text"] for part in item.get("content", []) if "text" in part]
            said += [item["text"]] if item["type"] == "agentMessage" else []
    return said


def test_a_person_goes_on_in_their_thread_after_the_node_restarted(primary, homes):
    """Sign in, ask, restart the accounts service, the gate and the app-server, resume and ask on."""
    home = homes / "app-server"
    write_config(home, primary.model.server_port)
    folder = short_socket_dir()
    socket = folder / "app-server.sock"

    def serving():
        socket.unlink(missing_ok=True)
        listen = ("--listen", f"unix://{socket}")
        return app_server(
            RAGON, home, *listen, wait_for=socket.exists, model_port=primary.model.server_port
        )

    def reopen_gate():
        primary.stop_gate()
        primary.start_gate(str(socket))

    async def first(token):
        rpc = await session(primary, token)
        thread = (await rpc.call("thread/start", {"cwd": str(home)}))["result"]["thread"]["id"]
        await turn(rpc, thread, "the first question")
        await rpc.close()
        return thread

    async def after(token, thread):
        rpc = await session(primary, token)
        resumed = await rpc.call("thread/resume", {"threadId": thread})
        assert "error" not in resumed, resumed
        await turn(rpc, thread, "the second question")
        await rpc.close()
        return resumed["result"]["thread"]

    try:
        tokens, other = primary.sign_in("alice"), primary.sign_in("bob")
        before = people(primary, tokens, other)
        assert [each["username"] for each in before] == ["alice", "bob"]
        reopen_gate()
        with serving():
            thread = asyncio.run(first(tokens["access_token"]))
        primary.stop_gate()
        primary.stop_accounts()
        assert not primary.accounts_listens(), "the stopped accounts service still answers"
        primary.start_accounts()
        reopen_gate()
        with serving():
            resumed = asyncio.run(after(tokens["access_token"], thread))
            with pytest.raises(ConnectionError, match="401"):
                asyncio.run(session(primary, "not-a-session"))
    finally:
        shutil.rmtree(folder, ignore_errors=True)
    assert resumed["id"] == thread and texts(resumed) == ["the first question", "done"]
    (request,) = asked(primary.model, "the second question")
    assert "the first question" in json.dumps(request["input"]), "the model lost the history"
    assert people(primary, tokens, other) == before
    grant = {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"]}
    status, renewed = primary.call("POST", "/oauth/token", body={**grant, "client_id": "codex-cli"})
    assert status == 200, renewed
    assert people(primary, renewed, other) == before


def ask_gate(node, token, question):
    """Asks the model behind a node's gate as a program with a bearer does; the HTTP status and text."""
    said = {"role": "user", "content": [{"type": "input_text", "text": question}]}
    body = {"model": "stand-in-model", "input": [said]}
    request = urllib.request.Request(
        node.url + "/v1/responses",
        json.dumps(body).encode(),
        {"Content-Type": "application/json", "Authorization": f"Bearer {token}"},
    )
    trust = ssl.create_default_context(cafile=str(node.ca))
    try:
        with urllib.request.urlopen(request, timeout=20, context=trust) as answer:
            return answer.status, answer.read().decode()
    except urllib.error.HTTPError as refused:
        return refused.code, refused.read().decode()


def test_a_sign_in_survives_an_absence_of_the_primary(primary, stack, claim, homes):
    """One person, signed in at the primary: through a secondary, while the primary is away, and after."""
    model = stack.enter_context(StandInModel())
    secondary = LiveNode(stack, homes / "secondary", claim, model, primary=primary)
    computer = primary.computer()
    computer.sign_in("alice")
    stored = json.loads((computer.home / ".ragon" / "auth.json").read_text())["tokens"]
    token = stored["access_token"]
    me = primary.call("GET", "/ragon/v1/users/me", token)
    assert me[0] == 200 and me[1]["username"] == "alice"
    other = primary.sign_in("bob")["access_token"]

    # The person's own client goes to the primary and says so at a secondary.
    assert computer.ask("asked at the primary").returncode == 0
    assert asked(primary.model, "asked at the primary")
    at_secondary = computer.run("login", "status", url=secondary.url)
    assert at_secondary.returncode == 1
    assert "This node follows another primary." in at_secondary.stdout
    # A program with that person's session is served by the secondary, as the same person.
    assert secondary.call("GET", "/ragon/v1/users/me", token) == me
    assert ask_gate(secondary, token, "asked at the secondary")[0] == 200
    assert asked(model, "asked at the secondary") and not asked(
        primary.model, "asked at the secondary"
    )

    primary.stop()
    assert ask_gate(secondary, token, "asked while away")[0] == 200, (
        "the answer of 60 s was not kept"
    )
    assert asked(model, "asked while away")
    status, said = ask_gate(secondary, other, "asked by a person not seen")
    assert status == 401 and UNREACHABLE in said
    assert not asked(model, "asked by a person not seen")
    grant = {"grant_type": "refresh_token", "refresh_token": stored["refresh_token"]}
    grant["client_id"] = "codex-cli"
    status, refused = secondary.call("POST", "/oauth/token", body=grant)
    assert status == 503 and refused["error"]["message"] == UNREACHABLE
    gone = computer.run("login", "status")
    assert gone.returncode == 1 and "The primary did not answer." in gone.stdout
    waiting = computer.start("exec", "--skip-git-repo-check", "asked before the return")
    stack.callback(waiting.stop)
    waiting.wait_for("Waiting for the model server")
    assert not asked(model, "asked before the return"), "the client turned to the secondary"

    primary.start_accounts()
    primary.start_gate()
    assert ask_gate(secondary, other, "asked by the other after")[0] == 200
    assert primary.call("GET", "/ragon/v1/users/me", token) == me
    assert waiting.ended(30), waiting.text()
    assert asked(primary.model, "asked before the return")
    kept = json.loads((computer.home / ".ragon" / "auth.json").read_text())["tokens"]
    assert primary.call("GET", "/ragon/v1/users/me", kept["access_token"]) == me
