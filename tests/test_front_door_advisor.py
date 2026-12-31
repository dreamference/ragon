"""An advisor call of a client goes through the primary, and only there (FRONTDOOR R34, tracker #1122).

A primary's real gate, a coder node's real gate, real certificates. The engines and the advisor
machine are stand-ins. Every machine here is 127.0.0.1, so who called the advisor machine is told
by the certificate of the connection.
"""

import http.server
import json
import socket
import threading
import time

import pytest

from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.door_nodes import NODES_FILE
from dreamference.node.node_certificate import NodeCertificate
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_front_door_gate import (
    CHAT,
    PASSED,
    PRIMARY,
    Engine,
    Machine,
    chatting,  # noqa: F401 - fixture
    hold,
    listed,
    machines,  # noqa: F401 - fixture
    start_all,
)

ADVISOR = "/ragon/v1/advisor"
MODEL = "advisor-model"
ADVICE = "Return early on an empty string."
QUESTION = {
    "model": MODEL,
    "reasoning_effort": "high",
    "max_tokens": 700,
    "temperature": 0,
    "stream": False,
    "messages": [{"role": "system", "content": "s"}, {"role": "user", "content": "SECRET PACKET"}],
}
# The advise client gives its probe 2 s (`Env::probe_timeout` in ragon-rs/advise/src/hook.rs).
PROBE_S = 2.0


class AdvisorMachine:
    """Half 0's two routes at a port that only the primary's certificate opens."""

    consult: str | None = None

    def load_for(self, consult):
        if consult and consult == self.consult:
            return {"consult": consult, "load": "loading", "consult_load": True}
        return {}

    def __init__(self, folder):
        self.callers, self.heads, self.bodies, self.left = [], [], [], threading.Event()
        self.state, self.status, self.hangs, self.free = "ready", 200, False, threading.Event()
        self.free.set()
        machine = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def reply(self, body, status=200):
                raw = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def seen(self):
                machine.callers.append(str(self.connection.getpeercert()["subject"]))
                machine.heads.append((self.raw_requestline + bytes(self.headers)).decode())

            def do_GET(self):
                self.seen()
                if machine.hangs:
                    self.connection.recv(1)
                    return
                assert self.path == "/v1/models"
                model = {"id": MODEL, "object": "model", "state": machine.state}
                model.update(machine.load_for(self.headers.get("X-Ragon-Advisor-Consult")))
                self.reply({"data": [model]})

            def do_POST(self):
                self.seen()
                assert self.path == CHAT
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                machine.consult = self.headers.get("X-Ragon-Advisor-Consult")
                machine.bodies.append(body)
                if machine.hangs:
                    machine.left.set() if not self.connection.recv(1) else None
                    return
                machine.free.wait(20)
                if machine.status != 200:
                    self.reply({"error": "busy"}, machine.status)
                    return
                if body.get("stream"):
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    event = {"choices": [{"index": 0, "delta": {"content": ADVICE}}]}
                    self.wfile.write(f"data: {json.dumps(event)}\n\ndata: [DONE]\n\n".encode())
                    return
                self.reply({"model": MODEL, "choices": [{"message": {"content": ADVICE}}]})

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.server.handle_error = lambda *_: None
        self.server.socket = ClusterTls.node_server_context(folder).wrap_socket(
            self.server.socket, server_side=True
        )
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def stop(self):
        self.free.set()
        self.server.shutdown()
        self.server.server_close()


def ask(front, method, route, body=None, *headers, base=ADVISOR):
    """One call as the advise client sends it (ragon-rs/advise/src/client.rs): status and body."""
    with sent(front, method, route, body, *headers, base=base) as link:
        answer = b"".join(iter(lambda: link.recv(65536), b""))
    head, _, rest = answer.partition(b"\r\n\r\n")
    if b"transfer-encoding: chunked" in head.lower():
        whole = b""
        while size := int(rest.partition(b"\r\n")[0], 16):
            rest = rest.partition(b"\r\n")[2]
            whole, rest = whole + rest[:size], rest[size + 2 :]
        rest = whole
    return int(head.split()[1]), rest


def sent(front, method, route, body=None, *headers, base=ADVISOR):
    data = b"" if body is None else json.dumps(body).encode()
    lines = [f"{method} {base}{route} HTTP/1.1", f"Host: 127.0.0.1:{front.port}", *headers]
    lines += ["Content-Type: application/json", f"Content-Length: {len(data)}"]
    link = socket.create_connection(("127.0.0.1", front.port), timeout=20)
    link.sendall("\r\n".join([*lines, "Connection: close", "", ""]).encode() + data)
    return link


def info(front):
    return json.loads(ask(front, "GET", "/info", base="/ragon/v1")[1])


def advice(answer):
    status, body = answer
    assert status == 200, answer
    return json.loads(body)["choices"][0]["message"]["content"]


def write_list(front, coder, **advisors):
    """The list the node check writes: the coder's node, and the advisor machines apart from it."""
    row = {"host": "127.0.0.1", "port": coder.link, "tested": True, **PASSED}
    places = {name: {"host": "127.0.0.1", "port": port} for name, port in advisors.items()}
    text = json.dumps({"version": 1, "nodes": {NODE: row}, "advisors": places})
    (front.folder / NODES_FILE).write_text(text, encoding="utf-8")


@pytest.fixture
def cluster(nodes, tmp_path):  # noqa: F811 - the fixture above
    """A primary, one coder node, and the advisor machine."""
    for node_id in (NODE, OTHER):
        assert nodes[node_id].certify() == ""
    NodeCertificate.ensure_primary()
    front = Machine(tmp_path / "p", PRIMARY, Engine("m"), ClusterTls.directory())
    coder = Machine(tmp_path / "a", NODE, Engine("a"), nodes[NODE].folder)
    coder.until(lambda: coder.is_open(coder.link))
    advisor = AdvisorMachine(nodes[OTHER].folder)
    write_list(front, coder, **{OTHER: advisor.port})
    yield front, coder, advisor
    advisor.stop()
    for machine in (front, coder):
        machine.close()


def test_an_advisor_call_reaches_the_advisor_through_the_primary_and_no_other_way(cluster):
    front, coder, advisor = cluster
    assert info(front)["advisor"] is True, "how a client learns that there is one"
    status, body = ask(front, "GET", "/v1/models", None, "Authorization: Bearer users-own")
    assert (status, json.loads(body)["data"][0]) == (
        200,
        {"id": MODEL, "object": "model", "state": "ready"},
    )
    assert advice(ask(front, "POST", CHAT, QUESTION, "Authorization: Bearer users-own")) == ADVICE
    assert len(advisor.callers) == 2, "one connection for each call, and no other"
    assert all("ragon-primary" in caller for caller in advisor.callers), advisor.callers
    assert advisor.bodies[0]["messages"][1]["content"] == "SECRET PACKET"
    assert advisor.bodies[0]["reasoning_effort"] == "high"
    # R17: nothing about the user goes on.
    assert "users-own" not in "".join(advisor.heads)
    assert (front.engine.bodies, coder.engine.bodies) == ([], []), "no coder gets the question"


def test_an_advisor_question_that_selects_a_hosted_tool_gets_its_refusal(cluster):
    """#5897: the error left the connection's task, and the client got no answer at all."""
    front, _, advisor = cluster
    hosted = {"type": "web_search"}
    status, body = ask(front, "POST", CHAT, {**QUESTION, "tools": [hosted], "tool_choice": hosted})
    error = json.loads(body)["error"]
    assert (status, error["type"], error["code"]) == (
        400,
        "invalid_request_error",
        "invalid_request",
    )
    assert "tool_choice" in error["message"]
    assert advisor.bodies == []


def test_a_streamed_answer_comes_through(cluster):
    front, _, _ = cluster
    status, body = ask(front, "POST", CHAT, {**QUESTION, "stream": True})
    assert status == 200 and ADVICE.encode() in body and body.endswith(b"data: [DONE]\n\n"), body


def test_a_coder_request_does_not_reach_the_advisor(cluster):
    front, coder, advisor = cluster
    assert {front.turn(f"s{number}") for number in range(4)} <= {"m", "a"}
    # Not one that names the advisor's model at the coder's address either.
    assert ask(front, "POST", CHAT, QUESTION, base="")[0] == 404
    assert len(front.engine.bodies) + len(coder.engine.bodies) == 4
    assert advisor.callers == []


def test_a_cluster_without_an_advisor_says_so_and_sends_the_question_nowhere(cluster):
    front, coder, advisor = cluster
    write_list(front, coder)
    assert "advisor" not in info(front)
    for method, route, body in (("GET", "/v1/models", None), ("POST", CHAT, QUESTION)):
        status, answer = ask(front, method, route, body)
        assert (status, json.loads(answer)["error"]["code"]) == (404, "no_advisor")
    assert (front.engine.bodies, coder.engine.bodies, advisor.callers) == ([], [], [])


def test_a_dead_advisor_is_refused_fast_and_the_coder_goes_on(cluster):
    front, _, advisor = cluster
    advisor.stop()
    began = time.monotonic()
    # 502: the client takes a 429 and a 503 for a queue and would wait in it.
    assert ask(front, "GET", "/v1/models")[0] == 502
    assert ask(front, "POST", CHAT, QUESTION)[0] == 502
    assert time.monotonic() - began < 2 * PROBE_S
    assert front.turn("s1") in ("m", "a")


def test_a_hanging_advisor_holds_up_no_probe_and_no_coder_request(cluster):
    front, _, advisor = cluster
    advisor.hangs = True
    with sent(front, "POST", CHAT, QUESTION) as waiting:
        front.until(lambda: advisor.bodies)
        began = time.monotonic()
        assert ask(front, "GET", "/v1/models")[0] == 502
        assert time.monotonic() - began < PROBE_S, "the client gives its probe no longer"
        assert front.turn("s1") in ("m", "a")
        assert not advisor.left.is_set()
        waiting.shutdown(socket.SHUT_RDWR)
    assert advisor.left.wait(10), "a client that leaves ends the advisor's work"


def test_a_busy_advisor_and_one_that_loads_answer_as_they_do_directly(cluster):
    front, _, advisor = cluster
    advisor.state, advisor.status = "loading", 429
    assert json.loads(ask(front, "GET", "/v1/models")[1])["data"][0]["state"] == "loading"
    assert ask(front, "POST", CHAT, QUESTION)[0] == 429


def test_a_second_advisor_answers_for_a_dead_one(cluster, nodes):  # noqa: F811
    front, coder, advisor = cluster
    dead = AdvisorMachine(nodes[NODE].folder)
    dead.stop()
    write_list(front, coder, **{NODE: dead.port, OTHER: advisor.port})
    for _ in range(3):
        assert ask(front, "GET", "/v1/models")[0] == 200
        assert advice(ask(front, "POST", CHAT, QUESTION)) == ADVICE


def test_a_machine_with_another_certificate_is_no_advisor(cluster, nodes):  # noqa: F811
    front, coder, _ = cluster
    other = AdvisorMachine(nodes[NODE].folder)
    write_list(front, coder, **{OTHER: other.port})
    assert ask(front, "POST", CHAT, QUESTION)[0] == 502
    assert other.bodies == []
    other.stop()


def test_a_run_that_holds_the_coder_holds_no_advice(cluster):
    front, _, _ = cluster
    hold(front)
    assert advice(ask(front, "POST", CHAT, QUESTION)) == ADVICE


def test_an_advisor_beside_a_primary_without_nodes(cluster):
    front, _, advisor = cluster
    text = {"version": 1, "nodes": {}, "advisors": {OTHER: {"host": "127.0.0.1", "port": 1}}}
    text["advisors"][OTHER]["port"] = advisor.port
    (front.folder / NODES_FILE).write_text(json.dumps(text), encoding="utf-8")
    assert advice(ask(front, "POST", CHAT, QUESTION)) == ADVICE
    assert front.turn("s1") == "m"


def test_the_primary_asks_for_the_sign_in_of_every_model_request(chatting, nodes):  # noqa: F811
    front, coder, _ = chatting
    advisor = AdvisorMachine(nodes[OTHER].folder)
    try:
        write_list(front, coder, **{OTHER: advisor.port})
        (front.folder / "auth.json").write_text(json.dumps({"enforce": True}))
        start_all(front, coder)
        for method, route, body in (("GET", "/v1/models", None), ("POST", CHAT, QUESTION)):
            assert ask(front, method, route, body)[0] == 401
            assert ask(front, method, route, body, "Authorization: Bearer sk-ragon-no")[0] == 401
        assert advisor.callers == []
    finally:
        advisor.stop()


def test_a_request_the_advisor_cannot_read_is_refused_at_the_primary(cluster):
    front, _, advisor = cluster
    assert ask(front, "POST", CHAT, ["no object"])[0] == 400
    assert ask(front, "POST", CHAT, {"messages": ["x" * (4 << 20)]})[0] == 413
    assert ask(front, "GET", "/v1/other")[0] == 404
    assert ask(front, "POST", "/v1/completions", QUESTION)[0] == 404
    assert advisor.callers == []


def test_the_list_of_the_nodes_alone_makes_no_advisor(machines):  # noqa: F811
    front, *others = machines
    listed(front, *others)
    assert "advisor" not in info(front)


def test_load_probe_finds_the_admitted_consult_on_the_second_advisor(cluster, nodes):  # noqa: F811
    front, coder, first = cluster
    second = AdvisorMachine(nodes[NODE].folder)
    first_id, second_id = ("a" * 16, "b" * 16)
    header = "X-Ragon-Advisor-Consult: "
    first.free.clear()
    second.free.clear()
    write_list(front, coder, **{OTHER: first.port, NODE: second.port})
    try:
        with sent(front, "POST", CHAT, QUESTION, header + first_id):
            front.until(lambda: first.bodies)
            with sent(front, "POST", CHAT, QUESTION, header + second_id):
                front.until(lambda: second.bodies)
                status, body = ask(front, "GET", "/v1/models", None, header + second_id)
                assert status == 200
                model = json.loads(body)["data"][0]
                assert (model.get("consult"), model.get("load")) == (second_id, "loading")
                assert first.consult == first_id
                assert second.consult == second_id
    finally:
        first.free.set()
        second.stop()
