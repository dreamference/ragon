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


async def begin(node, token, question):
    """The thread a person starts with `question`."""
    rpc = await session(node, token)
    thread = (await rpc.call("thread/start", {"cwd": str(node.home)}))["result"]["thread"]["id"]
    await turn(rpc, thread, question)
    await rpc.close()
    return thread


async def go_on(node, token, thread, question):
    """Resumes `thread` and asks `question` there; the thread as it was before."""
    rpc = await session(node, token)
    resumed = await rpc.call("thread/resume", {"threadId": thread})
    assert "error" not in resumed, resumed
    await turn(rpc, thread, question)
    await rpc.close()
    assert resumed["result"]["thread"]["id"] == thread
    return texts(resumed["result"]["thread"])


@pytest.fixture
def serving(primary, homes):
    """Opens the gate and the app-server behind it, which keeps its threads in one home."""
    home = homes / "app-server"
    port = primary.model.server_port
    write_config(home, port)
    folder = short_socket_dir()
    socket = folder / "app-server.sock"

    def start():
        socket.unlink(missing_ok=True)
        primary.stop_gate()
        primary.start_gate(str(socket))
        listen = ("--listen", f"unix://{socket}")
        return app_server(RAGON, home, *listen, wait_for=socket.exists, model_port=port)

    yield start
    shutil.rmtree(folder, ignore_errors=True)


def restart_accounts(node):
    node.stop_gate()
    node.stop_accounts()
    assert not node.accounts_listens(), "the stopped accounts service still answers"
    node.start_accounts()


def test_a_person_goes_on_in_their_thread_after_the_node_restarted(primary, serving):
    """Sign in, ask, restart the accounts service, the gate and the app-server, resume and ask on."""
    tokens, other = primary.sign_in("alice"), primary.sign_in("bob")
    before = people(primary, tokens, other)
    assert [each["username"] for each in before] == ["alice", "bob"]
    with serving():
        thread = asyncio.run(begin(primary, tokens["access_token"], "the first question"))
    restart_accounts(primary)
    with serving():
        said = asyncio.run(go_on(primary, tokens["access_token"], thread, "the second question"))
        with pytest.raises(ConnectionError, match="401"):
            asyncio.run(session(primary, "not-a-session"))
    assert said == ["the first question", "done"]
    (request,) = asked(primary.model, "the second question")
    assert "the first question" in json.dumps(request["input"]), "the model lost the history"
    assert people(primary, tokens, other) == before
    grant = {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"]}
    status, renewed = primary.call("POST", "/oauth/token", body={**grant, "client_id": "codex-cli"})
    assert status == 200, renewed
    assert people(primary, renewed, other) == before


def test_a_second_person_goes_on_too_and_may_join_the_first_ones_thread(primary, serving):
    """The other account's own turns over the same restart, and one in the first person's thread.

    Any signed-in user may attach to any session (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md, answer 3).
    """
    alice, bob = (primary.sign_in(name)["access_token"] for name in ("alice", "bob"))
    with serving():
        first = asyncio.run(begin(primary, alice, "a question of alice"))
        second = asyncio.run(begin(primary, bob, "a question of bob"))
    restart_accounts(primary)
    with serving():
        own = asyncio.run(go_on(primary, bob, second, "bob goes on"))
        joined = asyncio.run(go_on(primary, bob, first, "bob joins in"))
        after = asyncio.run(go_on(primary, alice, first, "alice goes on"))
    assert own == ["a question of bob", "done"], "a foreign turn is in the thread"
    assert joined == ["a question of alice", "done"]
    assert after == ["a question of alice", "done", "bob joins in", "done"]
    (request,) = asked(primary.model, "bob goes on")
    assert "a question of bob" in json.dumps(request["input"]), "the model lost the history"
    assert "a question of alice" not in json.dumps(request["input"]), "two threads were mixed"
    (request, _) = asked(primary.model, "bob joins in")
    assert "a question of alice" in json.dumps(request["input"]), "the model lost the history"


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
