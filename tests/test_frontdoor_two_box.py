"""The FrontDoor's two-box suite (scripts/frontdoor_two_box.py), run whole against a cluster here.

The primary's door, its gate, two nodes' gates, their certificates and the accounts service are the
real ones, each gate and the door in a process of its own; "killing a box" is SIGKILL to its gate.
The engines are stand-ins that read a prompt and write an answer at a given speed. So this shows that
the suite works and is red when the product is not right. It is no two-box run: that needs machines.
"""

import collections
import contextlib
import http.client
import json
import math
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import threading
import time
import types
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_certificate import NodeCertificate
from dreamference.vllm_server.model_gate_compat import ModelGateCompat
from dreamference.vllm_server.model_gate_placement import SETTINGS_FILE
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_cluster_door import DOOR, HOST
from tests.test_front_door_gate import PRIMARY, USAGE, Engine, Machine, listed
from tests.test_node_report import end_process, left_running, started  # noqa: F401 - a fixture

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / "scripts" / "frontdoor_two_box.py"
sys.path.insert(0, str(SCRIPT.parent))
import frontdoor_two_box as suite  # noqa: E402

USER_CAP, SEATS_EACH = 2, 2
USERS = ("t-anna", "t-ben", "t-carla", "t-dora")
ENDED = "not shown: an answer that takes a seat ended by itself"
FREED = "an answer once a seat is free"
CONTROL = "import sys, urllib.request; urllib.request.urlopen(sys.argv[1], timeout=30).read()"


class PacedEngine(Engine):
    """An engine that reads 40 kB of prompt a second and writes 50 tokens a second."""

    READS, WRITES = 40_000, 50
    ROOM = 200_000
    THINKS_S = 0  # before it says anything
    LASTS_S = math.inf  # a long answer ends by itself after this
    EARLY = 0  # how many first long answers end by themselves after `EARLY_S`
    EARLY_S = 1.5
    SLOT_S = 0  # a request beside another one waits so long for its session slot
    FIRST_LATE_S = 0  # the first long answer begins so much later, as on a busy machine
    ONE_A_PROMPT = False  # a request waits for the answer to the same prompt

    def __init__(self, *args):
        super().__init__(*args)
        self.busy, self.prompts = 0, collections.defaultdict(threading.Lock)
        self.longs, self.late, self.counter = 0, False, threading.Lock()

    def answer(self, call, body):
        prompt = json.loads(body)["input"]
        turn = self.prompts[prompt] if self.ONE_A_PROMPT else contextlib.nullcontext()
        self.busy += 1
        try:
            time.sleep(self.SLOT_S if self.busy > 1 else 0)
            with turn:
                self.write(call, body)
        finally:
            self.busy -= 1

    def write(self, call, body):
        asked = json.loads(body)
        short = "yes" in asked["input"]
        tokens = 3 if short else asked["max_output_tokens"]
        if not short and (counted := re.search(r"Count from 1 to (\d+)", asked["input"])):
            tokens = min(tokens, int(counted.group(1)))
        lasts_s = self.LASTS_S
        if not short and self.EARLY:
            with self.counter:
                self.longs += 1
                if self.longs <= self.EARLY:
                    lasts_s = self.EARLY_S
        tokens = min(tokens, lasts_s * self.WRITES)
        time.sleep(self.THINKS_S)
        with self.counter:
            first, self.late = not (short or self.late), self.late or not short
        if first:
            time.sleep(self.FIRST_LATE_S)
        call.send_response(200)
        call.send_header("Content-Type", "text/event-stream")
        call.end_headers()
        try:
            self.say(call, {"type": "response.created", "response": {"model": self.model}})
            time.sleep(len(body) / self.READS)
            for _ in range(int(tokens)):
                self.say(call, {"type": "response.output_text.delta", "delta": "1 "})
                time.sleep(1 / self.WRITES)
            self.say(
                call,
                {"type": "response.completed", "response": {"status": "completed", "usage": USAGE}},
            )
        except OSError:
            self.left += 1

    @staticmethod
    def say(call, event):
        call.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())


class Control:
    """What the operator's stop and start commands reach."""

    def __init__(self, boxes):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                _, order, node_id = self.path.split("/")
                box = boxes[node_id]
                if order == "stop":
                    box.process.kill()
                    box.process.wait(10)
                elif box.process.poll() is not None:
                    box.start()
                    box.until(lambda: box.is_open(box.link))
                self.send_response(200)
                self.end_headers()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def command(self, order, node_id):
        url = f"http://127.0.0.1:{self.server.server_port}/{order}/{node_id}"
        return [sys.executable, "-c", CONTROL, url]


class Elsewhere:
    """A client on another machine, for a node that has only this one: it names its address."""

    def __init__(self, box):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def relay(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                headers = {**dict(self.headers.items()), "X-Ragon-Peer": "192.0.2.9"}
                link = http.client.HTTPConnection("127.0.0.1", box.port, timeout=30)
                link.request(self.command, self.path, body, headers)
                answer = link.getresponse()
                said = answer.read()
                link.close()
                self.send_response(answer.status)
                self.send_header("Content-Length", str(len(said)))
                self.end_headers()
                self.wfile.write(said)

            do_GET = do_POST = relay  # noqa: N815 - the server's names for it

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_port}"


# The rig's limit for a step. The cases measure order and answers, not how fast a busy machine
# fills the seats; one that is about the limit sets its own (tracker #3953, #4211).
PATIENT_S = 120


class Rig:
    """The cluster and its cluster file."""

    def __init__(self, front, boxes, door_port, folder):
        self.front, self.boxes, self.folder = front, boxes, folder
        self.control = Control(boxes)
        self.elsewhere = {node_id: Elsewhere(box) for node_id, box in boxes.items()}
        self.data = {
            "door": f"https://{HOST}",
            "connect": f"127.0.0.1:{door_port}",
            "ca": str(ClusterTls.directory() / "trust.pem"),
            "keys": [str(folder / f"{user}.key") for user in USERS],
            "user_cap": USER_CAP,
            "seats": SEATS_EACH * 3,
            "routing_log": ["cat", str(front.folder / "runtime" / "routing.jsonl")],
            "nodes": {
                node_id: {
                    "stop": self.control.command("stop", node_id),
                    "start": self.control.command("start", node_id),
                    "direct": self.elsewhere[node_id].url,
                }
                for node_id in boxes
            },
            "slow_prompt_words": 20_000,
            "limit_s": PATIENT_S,
        }

    def run(self, *scenarios):
        """The suite as an operator starts it: its exit code, its results and what it printed."""
        cluster, out = self.folder / "cluster.json", self.folder / "report.json"
        cluster.write_text(json.dumps(self.data))
        command = [sys.executable, "-I", "-S", str(SCRIPT), str(cluster), "--out", str(out)]
        if scenarios:
            command += ["--only", ",".join(scenarios)]
        done = subprocess.run(command, capture_output=True, text=True, timeout=300)
        said = done.stdout + done.stderr
        assert out.exists(), said
        return done.returncode, json.loads(out.read_text())["scenarios"], said

    def change(self, name, before, after):
        """Break the primary's gate: its own copy of a file, and a new start."""
        (path,) = self.front.folder.rglob(name)
        text = path.read_text()
        assert text.count(before) == 1
        self.front.stop()
        path.write_text(text.replace(before, after))
        # Python takes the compiled file for the new one when both the size and the second are equal.
        shutil.rmtree(path.parent / "__pycache__", ignore_errors=True)
        self.front.start()


def two_boxes(nodes, tmp_path):  # noqa: F811 - the fixture
    with contextlib.ExitStack() as cleanup:  # undone in reverse, each one (#2979)
        for node_id in (NODE, OTHER):
            assert nodes[node_id].certify() == ""
        NodeCertificate.ensure_primary(ClusterName.names())
        # Short: a Unix socket's path has room for about 100 characters.
        folder = Path(
            subprocess.check_output(["mktemp", "-d", "/tmp/fd2XXXXXX"], text=True).strip()
        )
        cleanup.callback(shutil.rmtree, folder)
        store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
        for user in USERS:
            store.create_user(user, "correct horse battery")
            (tmp_path / f"{user}.key").write_text(store.mint_key(user, "work") + "\n")
        accounts = AccountsService.server(AccountsService.build(store), port=0)
        threading.Thread(target=accounts.serve_forever, daemon=True).start()
        cleanup.callback(accounts.server_close)
        cleanup.callback(accounts.shutdown)

        (folder / "g/runtime").mkdir(parents=True)
        front = Machine(folder / "g", PRIMARY, PacedEngine("m", SEATS_EACH), ClusterTls.directory())
        cleanup.callback(front.close)
        boxes = {}
        for node_id, name in ((NODE, "a"), (OTHER, "b")):
            boxes[node_id] = Machine(
                tmp_path / name, node_id, PacedEngine(name, SEATS_EACH), nodes[node_id].folder
            )
            cleanup.callback(boxes[node_id].close)
        for node_id, box in boxes.items():
            paired = {"node_id": node_id, "secondary": True, "follows_name": "the primary"}
            (box.folder / "node.json").write_text(json.dumps(paired))
            box.until(lambda box=box: box.is_open(box.link))
        front.stop()
        front.accounts = accounts.server_address[1]
        settings = {"version": 1, "user_cap": USER_CAP, "nodes": {}}
        (front.folder / SETTINGS_FILE).write_text(json.dumps(settings))
        listed(front, *boxes.values())
        front.start()

        listener = socket.create_server(("127.0.0.1", 0))
        cleanup.callback(listener.close)
        with (folder / "door.log").open("w") as log:
            door = subprocess.Popen(
                [
                    sys.executable,
                    "-c",
                    DOOR,
                    str(listener.fileno()),
                    str(front.port),
                    str(folder / "g"),
                ],
                pass_fds=[listener.fileno()],
                env={**os.environ, "PYTHONPATH": str(REPO)},
                stderr=log,
            )
        cleanup.callback(end_process, door, 20)
        made = Rig(front, boxes, listener.getsockname()[1], tmp_path)
        for server in (made.control.server, *(client.server for client in made.elsewhere.values())):
            cleanup.callback(server.server_close)
            cleanup.callback(server.shutdown)
        yield made


@pytest.fixture
def rig(nodes, tmp_path):  # noqa: F811 - the fixture above
    yield from two_boxes(nodes, tmp_path)


def test_a_rig_that_fails_while_it_is_set_up_leaves_no_process(
    nodes,  # noqa: F811
    tmp_path,
    monkeypatch,
    started,  # noqa: F811 - the fixture
):
    """#2979: three gates and a door run before the rig is whole."""

    def broken(*_):
        raise RuntimeError("no rig")

    monkeypatch.setitem(globals(), "Rig", broken)
    with pytest.raises(RuntimeError, match="no rig"):
        next(two_boxes(nodes, tmp_path))
    assert left_running(started) == [False] * 4  # the primary's gate starts twice
    assert [p.poll() is None for p in started if DOOR in p.args] == [False]


# Each part has a cluster of its own, so that they can run side by side.
PARTS = {
    "a node dies": ("node-dies-before-the-first-token", "node-dies-in-the-answer"),
    "seats": ("queue-when-all-seats-are-taken", "queue-position"),
    "users and ports": ("user-cap", "node-takes-the-primary-only"),
}


@pytest.mark.parametrize("part", PARTS)
def test_the_suite_passes_and_names_what_has_not_landed(rig, part):
    """A scenario whose issue has landed is red here: take it out of `OPEN_ISSUES`."""
    code, results, said = rig.run(*PARTS[part])
    expected = {name: suite.OPEN_ISSUES.get(name) for name in PARTS[part]}
    assert {row["scenario"]: row.get("issue") for row in results} == expected
    for row in results:
        assert row["result"] == ("expected-fail" if "issue" in row else "pass"), said
    assert code == suite.GOOD
    for path in rig.data["keys"]:
        assert Path(path).read_text().strip() not in said
    assert "127.0.0.1" not in said and not re.search(f"{NODE}|{OTHER}", said)


def test_every_scenario_is_run_here_and_by_a_run_without_only(monkeypatch, tmp_path):
    assert sorted(name for part in PARTS.values() for name in part) == sorted(suite.SCENARIOS)
    ran = []
    monkeypatch.setattr(suite, "Suite", lambda _: None)
    monkeypatch.setattr(suite, "Cluster", lambda _: None)
    monkeypatch.setattr(
        suite, "run_scenario", lambda _, name: ran.append(name) or {"result": "pass", "seconds": 0}
    )
    assert suite.main([str(tmp_path / "cluster.json")]) == suite.GOOD
    assert ran == list(suite.SCENARIOS)


BROKEN = {
    "no retry": (
        "node-dies-before-the-first-token",
        ("forward.py", "RETRIES: Final[int] = 1", "RETRIES: Final[int] = 0"),
        "the client noticed that the node died: status 502",
    ),
    "a cut answer just stops": (
        "node-dies-in-the-answer",
        (
            "forward_events.py",
            'return b"event: response.failed\\ndata: " + json.dumps(failed).encode() + b"\\n\\n"',
            'return b""',
        ),
        "a cut answer must end with the error event answer_interrupted",
    ),
    "a cut answer ends with another error": (
        "node-dies-in-the-answer",
        ("forward_events.py", '"answer_interrupted"', '"invalid_prompt"'),
        "a cut answer must end with the error event answer_interrupted: status 200, invalid_prompt",
    ),
    "no user cap": (
        "user-cap",
        ("front_door.py", 'found.get("user_cap") or DEFAULT_USER_SESSIONS', "1000"),
        "a request ran although its user was at the cap",
    ),
    "a place in the queue for a request at the user cap": (
        "user-cap",
        (
            "placement.py",
            "if self._at_user_cap(request):\n                return False",
            "if self._at_user_cap(request):\n                return True",
        ),
        "the door gives a request place 1 although its user was at the cap",
    ),
}


@pytest.mark.parametrize("name", BROKEN)
def test_a_scenario_is_red_when_the_primary_is_wrong(rig, name):
    scenario, change, why = BROKEN[name]
    rig.change(*change)
    code, (row,), said = rig.run(scenario)
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert why in row["detail"], said


def test_a_machine_slow_to_fill_the_seats_is_not_red(rig):
    """Tracker #3953: the first answer of each machine begins later than the rig's 15 s limit."""
    engines(rig, FIRST_LATE_S=16.0)
    test_the_suite_passes_and_names_what_has_not_landed(rig, "seats")


@pytest.mark.parametrize("thinks_s", [0, suite.WATCH_S + 0.5])
def test_the_queue_scenario_is_red_when_more_requests_run_than_there_are_seats(rig, thinks_s):
    """Also when an engine says nothing for longer than the suite watches: that is not a wait."""
    for machine in (rig.front, *rig.boxes.values()):
        machine.engine.THINKS_S = thinks_s
    for box in rig.boxes.values():
        box.engine.cap = SEATS_EACH + 1
    code, (row,), said = rig.run("queue-when-all-seats-are-taken")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "a request ran although all seats were taken" in row["detail"], said


def engines(rig, **how):
    """Changes how each machine's engine answers."""
    for machine in (rig.front, *rig.boxes.values()):
        vars(machine.engine).update(how)


@pytest.mark.parametrize("name", ["queue-when-all-seats-are-taken", "queue-position", "user-cap"])
def test_a_held_answer_that_ends_by_itself_shows_nothing(rig, name):
    """The door gave the free seat to the request that waited, as it must (issue 2503)."""
    engines(rig, LASTS_S=1.5)
    code, (row,), said = rig.run(name)
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert row["detail"] == ENDED, said


@pytest.mark.parametrize(
    "how", [{"ONE_A_PROMPT": True, "LASTS_S": 10}, {"SLOT_S": 3, "LASTS_S": 11}]
)
def test_answers_that_an_engine_begins_late_still_hold_the_seats(rig, how):
    """As a real engine does with equal prompts, and with a session slot it protects."""
    engines(rig, **how)
    code, (row,), said = rig.run("queue-when-all-seats-are-taken")
    assert (code, row["result"]) == (suite.GOOD, "pass"), said


@pytest.mark.parametrize(
    "how",
    [
        {"WRITES": 4500},
        {"EARLY": 1, "EARLY_S": 1.5, "SLOT_S": 2.5},
        {"EARLY": 2, "EARLY_S": 1.5},
    ],
)
def test_queue_position_keeps_its_seats_when_answers_end_early(rig, how):
    """Issue 3812: early-ending seat holders are replaced or the scenario starts over in time."""
    engines(rig, **how)
    code, (row,), said = rig.run("queue-position")
    assert (code, row["result"]) == (suite.GOOD, "pass"), said


def test_queue_position_passes_when_an_engine_begins_the_second_answer_late(rig):
    """The engine has the second request, but every held answer ends before it says anything.

    A try lasts three of the engine's waits and both watches, 24 s; the seats are needed for 18 s.
    """
    engines(rig, SLOT_S=6, LASTS_S=21)
    code, (row,), said = rig.run("queue-position")
    assert (code, row["result"], row.get("detail")) == (suite.GOOD, "pass", None), said


@pytest.mark.parametrize(
    ("name", "how"),
    [
        ("queue-when-all-seats-are-taken", {"WRITES": 8000}),
        ("queue-when-all-seats-are-taken", {"EARLY": 2, "EARLY_S": 1.5}),
        ("user-cap", {"WRITES": 8000}),
        ("user-cap", {"EARLY": 2, "EARLY_S": 1.5}),
        ("node-dies-in-the-answer", {"EARLY": 1, "EARLY_S": 0.2}),
    ],
)
def test_other_scenarios_keep_their_seats_when_answers_end_early(rig, name, how):
    """The other scenarios that rely on a long answer recover from an early finish the same way."""
    if name == "node-dies-in-the-answer":
        for node in rig.data["nodes"].values():
            node["stop"] = [
                sys.executable,
                "-c",
                f"import time; time.sleep(0.6); {CONTROL}",
                node["stop"][-1],
            ]
    engines(rig, **how)
    code, (row,), said = rig.run(name)
    assert (code, row["result"]) == (suite.GOOD, "pass"), said


def test_queue_position_is_red_when_the_door_gives_a_wrong_position(rig):
    """A wrong queue position fails even when early seat holders trigger a restart."""
    engines(rig, EARLY=2, EARLY_S=1.5)
    rig.change(
        "front_door.py",
        "self._placement.position(request_id)",
        "(1 if self._placement.position(request_id) else None)",
    )
    code, (row,), said = rig.run("queue-position")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "a request has position 1, not 2" in row["detail"], said


def test_queue_position_is_red_when_the_door_gives_no_position(rig):
    """A door that omits the waiting position fails even when early seat holders restart."""
    engines(rig, EARLY=2, EARLY_S=1.5)
    rig.change(
        "front_door.py",
        "return min((place for place in places if place is not None), default=None)",
        "return None",
    )
    code, (row,), said = rig.run("queue-position")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert (
        "the door says that a request does not wait although all seats were taken"
        in (row["detail"])
    ), said


@pytest.mark.parametrize("fill_s", [0.0, 6.0], ids=["seats at once", "seats after 6 s"])
def test_queue_position_is_red_when_a_waiter_never_gets_its_seat(rig, fill_s, monkeypatch, capsys):
    """A waiter left queued after a seat frees up fails within `limit_s` without retrying.

    The suite runs here, not as a process: the short limit is for the step this case is about, and
    filling the seats before it has `PATIENT_S` (tracker #4211). No held answer ends by itself: one
    that did while the seats were still filling would never be replaced by this door.
    """
    rig.data["limit_s"] = 5
    take_seats, running = suite.Suite.take_seats, suite.Suite.seats_running
    began: list[float] = []

    def filled_late(self, held):
        began.append(time.monotonic())
        return time.monotonic() - began[0] >= fill_s and running(self, held)

    def patient(self, keys, what):
        step, self.cluster.limit_s = self.cluster.limit_s, PATIENT_S
        self.deadline = time.monotonic() + PATIENT_S
        try:
            return take_seats(self, keys, what)
        finally:
            self.cluster.limit_s = step
            self.deadline = time.monotonic() + suite.TRIES * step

    monkeypatch.setattr(suite.Suite, "seats_running", filled_late)
    monkeypatch.setattr(suite.Suite, "take_seats", patient)
    rig.change(
        "placement.py",
        "        elif self._queue.remove(request_id, now) is None and request_id in self._running:\n"
        "            self._release(request_id)\n"
        "        return self._run(now)",
        "        if request_id > 1:\n"
        "            return PlacementStep((), ())\n"
        "        if self._queue.remove(request_id, now) is None and request_id in self._running:\n"
        "            self._release(request_id)\n"
        "        return self._run(now)",
    )
    cluster, out = rig.folder / "cluster.json", rig.folder / "report.json"
    cluster.write_text(json.dumps(rig.data))
    code = suite.main([str(cluster), "--out", str(out), "--only", "queue-position"])
    (row,), said = json.loads(out.read_text())["scenarios"], capsys.readouterr().out
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "not within 5 s: an answer once a seat is free" in row["detail"], said


def test_routing_log_keeps_complete_rows_when_the_last_row_is_still_being_written(tmp_path):
    """The log read may include a partial write following the rows the scenario needs."""
    log = tmp_path / "routing.jsonl"
    row = {"session": "complete", "node": "node-a"}
    log.write_text(json.dumps(row) + '\n{"session":', encoding="utf-8")
    cluster = types.SimpleNamespace(
        routing_log=[
            sys.executable,
            "-c",
            "from pathlib import Path; import sys; sys.stdout.write(Path(sys.argv[1]).read_text())",
            str(log),
        ],
        limit_s=2,
    )

    assert suite.Suite(cluster).rows() == [row]


def test_a_node_that_answers_a_client_is_red(rig):
    for node_id, box in rig.boxes.items():  # as a machine that is no paired node
        (box.folder / "node.json").write_text(json.dumps({"node_id": node_id}))
    code, (row,), said = rig.run("node-takes-the-primary-only")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "a node answers a client" in row["detail"], said


def test_a_node_whose_stop_reports_a_failure_is_started_again(rig):
    for node in rig.data["nodes"].values():
        node["stop"] = [sys.executable, "-c", f"{CONTROL}; sys.exit(3)", node["stop"][-1]]
    code, (row,), said = rig.run("node-dies-in-the-answer")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "a command of the cluster file ended with 3" in row["detail"], said
    for box in rig.boxes.values():
        assert box.process.poll() is None and box.is_open(box.link)


def test_a_killed_node_is_started_again_when_the_scenario_has_no_time_left(tmp_path, monkeypatch):
    """Issue 3891: the way back has its own time, and what it takes is not the scenario's."""
    came_back = tmp_path / "started"
    touch = [sys.executable, "-c", "import pathlib, sys; pathlib.Path(sys.argv[1]).touch()"]
    node = {"stop": [*touch, str(tmp_path / "stopped")], "start": [*touch, str(came_back)]}
    one = suite.Suite(types.SimpleNamespace(nodes={"node": node}, limit_s=30))
    monkeypatch.setattr(one, "takes_requests", lambda _node: came_back.exists())
    one.deadline = time.monotonic() + 30
    with pytest.raises(suite.TooLateError, match="a step"), one.killed("node"):
        one.deadline = time.monotonic()
        one.until("a step", lambda: False)
    assert came_back.exists()
    assert one.deadline < math.inf, "the scenario's own limit is back"


def test_an_answer_that_comes_while_the_stop_command_still_returns_is_no_output_of_the_dead_node(
    rig,
):
    for node in rig.data["nodes"].values():
        node["stop"] = [
            sys.executable,
            "-c",
            f"{CONTROL}; import time; time.sleep(8)",
            node["stop"][-1],
        ]
    code, (row,), said = rig.run("node-dies-before-the-first-token")
    assert (code, row["result"]) == (suite.GOOD, "pass"), said


def test_a_retry_shows_nothing_when_the_answer_began_before_the_node_died(rig):
    rig.data["slow_prompt_words"] = 1
    code, (row,), said = rig.run("node-dies-before-the-first-token")
    assert (code, row["result"]) == (suite.RED, "fail"), said
    assert "not shown: the answer began first" in row["detail"], said


# -- the marks and the input ----------------------------------------------------------------------------


class NoCluster:
    """What `run_scenario` needs of a suite."""

    model = "m"

    def leave_all(self):
        pass


@pytest.mark.parametrize(
    ("name", "raised", "result"),
    [
        ("queue-position", suite.MissingError("no route"), "expected-fail"),
        ("queue-position", suite.NotAsAskedError("position 7"), "fail"),
        ("queue-position", ConnectionResetError(), "fail"),
        ("queue-position", None, "unexpected-pass"),
        ("node-dies-in-the-answer", suite.MissingError("gone"), "fail"),
        ("node-dies-in-the-answer", None, "pass"),
    ],
)
def test_only_a_missing_feature_with_an_issue_fails_as_expected(monkeypatch, name, raised, result):
    monkeypatch.setattr(suite, "OPEN_ISSUES", {"queue-position": 1112})

    def scenario(_):
        if raised:
            raise raised

    monkeypatch.setitem(suite.SCENARIOS, name, scenario)
    assert suite.run_scenario(NoCluster(), name)["result"] == result


class Waiting:
    """A request that waits; leaving frees its seat."""

    def __init__(self, key="key"):
        self.key, self.session, self.left = key, object(), False
        self.began = threading.Event()
        self.began.set()
        self.heard = getattr(self, "heard", None) or threading.Event()
        self.ended = getattr(self, "ended", None) or threading.Event()

    def leave(self):
        self.left = True


class Told(suite.Suite):
    """All seats taken at a door that answers the question for the position from a list."""

    def __init__(self, *answers):
        self.model, self.turns, self.sent, self.answers = "m", [], [], list(answers)

    @contextlib.contextmanager
    def full(self):
        yield [Waiting()], Waiting()

    def hold(self, key):
        return Waiting(key)

    def get(self, *_):
        return self.answers.pop(0)

    def must_wait(self, *_, **__):
        pass

    def until(self, what, done):
        assert done(), what

    def still_held(self, *_):
        pass


def no_route(path=suite.QUEUE):
    """What the engine behind the door says to a route nobody has."""
    return (404, {"error": {"message": f"no route for GET {path}", "type": "not_found"}})


def unknown_url(path=suite.QUEUE):
    """What the door's gate says to a route it knows it has not."""
    return (404, ModelGateCompat.unknown_url(path))


def places(*positions):
    return [(200, {"position": position}) for position in positions]


@pytest.mark.parametrize(
    ("answers", "result"),
    [
        (places(1, 2, 1, None, 1, None, None), "unexpected-pass"),
        (places(1, 1, 1, None, 1, None), "fail"),  # the same for everybody who waits
        (places(1, 2, 1, None, 2, None), "fail"),  # it does not move up
        (places(1, 2, 1, 1, 1, None), "fail"),  # one that runs still has a position
        ([no_route()], "expected-fail"),
        ([unknown_url()], "expected-fail"),
        ([no_route("/ragon/v1/another")], "fail"),
        ([unknown_url("/ragon/v1/another")], "fail"),
        ([(404, {"error": {"code": "session_not_found"}})], "fail"),
        ([(404, {"error": {"code": "not_found"}})], "fail"),
        ([(404, None)], "fail"),
        ([(404, {"error": {"code": "no_queue"}})], "fail"),
        ([(500, None)], "fail"),
        ([(401, {"error": {"code": "invalid_api_key"}})], "fail"),
        ([(200, {})], "fail"),
    ],
)
def test_only_a_position_that_moves_counts_and_only_a_missing_route_is_expected(
    monkeypatch, answers, result
):
    monkeypatch.setattr(suite, "OPEN_ISSUES", {"queue-position": 1112})
    assert suite.run_scenario(Told(*answers), "queue-position")["result"] == result


class Silent(Waiting):
    """A request whose answer has no head yet."""

    status, heard, ended = 0, threading.Event(), threading.Event()


def test_a_request_that_the_door_does_not_know_as_waiting_does_not_wait(monkeypatch):
    monkeypatch.setattr(Silent.heard, "wait", lambda _: False)
    held = [type("Held", (), {"heard_s": 0.1})]
    assert suite.Suite.must_wait(Told(*places(1)), Silent(), held, "all is full") is True
    assert suite.Suite.must_wait(Told(no_route()), Silent(), held, "all is full") is False
    with pytest.raises(suite.NotAsAskedError, match="does not wait although all is full"):
        suite.Suite.must_wait(Told(*places(None)), Silent(), held, "all is full")
    with pytest.raises(suite.NotAsAskedError, match="status 404"):
        lost = (404, {"error": {"code": "session_not_found"}})
        suite.Suite.must_wait(Told(lost), Silent(), held, "all is full")


class Late(Told):
    """A door without the route, where the one request too many only has a late head."""

    must_wait = suite.Suite.must_wait

    def __init__(self):
        super().__init__(no_route())
        self.cluster = type("Cluster", (), {"user_cap": 1, "keys": ["a", "b"]})

    @contextlib.contextmanager
    def full(self):
        yield [self.holder()], self.excess()

    def hold(self, key):
        self.held_before = getattr(self, "held_before", 0) + 1
        return self.holder() if self.held_before == 1 else self.excess()

    def send(self, *_):
        other = Waiting()
        other.completed, other.ended = True, threading.Event()
        other.ended.set()
        return other

    @staticmethod
    def holder():
        held = Waiting()
        held.heard_s, held.ended = 0.1, threading.Event()
        return held

    @staticmethod
    def excess():
        late = Silent()
        late.heard = threading.Event()
        late.heard.wait = lambda _: False
        return late


LIMIT = {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}}
LOOP = {"status": "incomplete", "incomplete_details": {"reason": "repetition"}}


def turn_after(kind, response):
    turn = suite.Turn.__new__(suite.Turn)
    turn.completed, turn.error, turn.status = False, "", suite.OK
    turn.ended = threading.Event()
    turn.ended.set()
    turn.event(json.dumps({"type": kind, "response": response}).encode())
    return turn


def short_answer(turn):
    """The suite's own check of a short request, with `turn` as its answer."""
    self = suite.Suite.__new__(suite.Suite)
    rows = [["before"], ["before", {"node": "a"}]]
    self.settled = lambda: 1
    self.send = lambda *_: turn
    self.until = lambda what, done: done()
    self.rows = lambda: rows[-1]
    return self.answered("key")


@pytest.mark.parametrize(
    ("kind", "response"),
    [
        ("response.completed", {"status": "completed"}),
        ("response.completed", LIMIT),
        ("response.incomplete", LIMIT),
    ],
    ids=["finished", "limit-older-engine", "limit"],
)
def test_a_whole_answer_or_one_at_its_token_limit_ended_well(kind, response):
    turn = turn_after(kind, {"usage": USAGE, **response})
    assert turn.completed and not turn.error
    assert short_answer(turn) == {"node": "a"}


@pytest.mark.parametrize(
    ("kind", "response"),
    [
        ("response.incomplete", {"usage": USAGE, **LOOP}),
        ("response.completed", {"usage": USAGE, **LOOP}),
        ("response.completed", {"status": "completed", "stop_reason": "repetition"}),
        ("response.incomplete", {**LIMIT, "stop_reason": "repetition"}),
        (
            "response.completed",
            {"status": "completed", "stop_reason": "repetition", "incomplete_details": {}},
        ),
        ("response.incomplete", {"status": "incomplete", "stop_reason": "max_output_tokens"}),
        ("response.completed", {}),
        ("response.incomplete", {**LOOP, "incomplete_details": {"reason": "other"}}),
        ("response.incomplete", {**LIMIT, "status": "completed"}),
        ("response.incomplete", {"status": "incomplete"}),
        (
            "response.incomplete",
            {"status": "incomplete", "incomplete_details": "max_output_tokens"},
        ),
        ("response.incomplete", {"usage": USAGE}),
        ("response.incomplete", None),
    ],
    ids=[
        "repetition",
        "repetition-older-engine",
        "repetition-as-completed",
        "limit-with-repetition-stop",
        "completed-with-repetition-and-empty-details",
        "limit-only-in-stop-reason",
        "completed-without-status",
        "unknown",
        "status-completed",
        "no-reason",
        "no-details",
        "usage-only",
        "no-response",
    ],
)
def test_an_answer_cut_for_another_reason_did_not_end_well(kind, response):
    turn = turn_after(kind, response)
    assert not turn.completed and turn.error
    with pytest.raises(suite.NotAsAskedError, match="was not answered"):
        short_answer(turn)


@pytest.mark.parametrize("name", ["queue-when-all-seats-are-taken", "user-cap"])
def test_late_headers_alone_do_not_show_that_a_request_waited(monkeypatch, name):
    monkeypatch.setattr(suite, "OPEN_ISSUES", {name: 1112})
    row = suite.run_scenario(Late(), name)
    assert (row["result"], row.get("issue")) == ("expected-fail", 1112), row


class Ending(Told):
    """Two seats, and an answer that ends by itself at a moment of the scenario."""

    full, still_held = suite.Suite.full, staticmethod(suite.Suite.still_held)

    def __init__(self, moment, which, *positions):
        super().__init__(*places(*positions))
        self.cluster = type("Cluster", (), {"user_cap": 1, "seats": 2, "keys": ["a", "b", "c"]})
        self.moment, self.which, self.made = moment, which, []

    def hold(self, key):
        self.made.append(Waiting(key))
        return self.made[-1]

    def must_wait(self, *_, **__):
        self.comes("the watch")
        return True

    def until(self, what, done):
        self.comes(what)
        super().until(what, done)

    def comes(self, moment):
        if moment == self.moment:
            self.made[self.which].ended.set()


@pytest.mark.parametrize(
    ("name", "moment", "which", "positions"),
    [
        ("queue-position", "the watch", 1, [None]),  # it runs, so it has no place any more
        ("queue-position", FREED, 1, [1, 2, 1, None, None]),
        ("queue-position", FREED, 2, [1, 2, 1, None, None]),  # the first waiter's own answer
        ("queue-position", "the second request's seat", 1, [1, 2, 1, None, 1, None]),
        ("queue-when-all-seats-are-taken", FREED, 1, []),  # whose seat did it get?
        ("user-cap", "an answer once the user is below the cap", 1, []),
    ],
)
def test_no_verdict_stands_when_a_held_answer_ended_by_itself(name, moment, which, positions):
    door = Ending(moment, which, *positions)
    if name == "user-cap":
        door.cluster.user_cap = 2
        door.send = Late.send.__get__(door)
    row = suite.run_scenario(door, name)
    assert (row["result"], row.get("detail")) == ("fail", ENDED), row


def test_a_waiter_that_gets_no_seat_is_a_fault_also_when_the_held_answers_ended():
    """A door that leaves a free seat unused must not be excused (issue 2503)."""
    held = [Waiting()]
    held[0].ended.set()
    with pytest.raises(suite.NotAsAskedError, match="not within 0 s: a seat"):
        door = Told()
        door.cluster = type("Cluster", (), {"limit_s": 0})
        with suite.Suite.holding(door, held):
            suite.Suite.until(door, "a seat", lambda: False)


class Early(Told):
    """A door that says a request waits, and lets it run while it says so."""

    def __init__(self, lookup, waiter):
        super().__init__(*places(1, 2, 1, None, 1, None))
        self.lookup, self.waiter, self.asked, self.waiters = lookup, waiter, 0, []

    @contextlib.contextmanager
    def full(self):
        self.waiters = [Waiting()]
        yield [Waiting()], self.waiters[0]

    def hold(self, key):
        self.waiters.append(Waiting(key))
        return self.waiters[-1]

    def must_wait(self, *_, **__):
        self.answer_lookup()
        return True

    def get(self, *_):
        self.answer_lookup()
        return super().get()

    def answer_lookup(self):
        self.asked += 1
        if self.asked == self.lookup:
            self.waiters[self.waiter].heard.set()


# The lookups of `queue-position`: two of them are the watch of each waiter, so the seventh is the
# second waiter's position after the first one got a seat.
@pytest.mark.parametrize(
    ("name", "lookup", "waiter"),
    [
        ("queue-when-all-seats-are-taken", 1, 0),
        ("queue-position", 1, 0),
        ("queue-position", 5, 1),
        ("queue-position", 7, 1),
    ],
)
def test_a_waiter_that_runs_before_a_seat_is_free_is_red(name, lookup, waiter):
    row = suite.run_scenario(Early(lookup, waiter), name)
    assert row["result"] == "fail", row
    assert "a request ran although all seats were taken" in row["detail"], row


@pytest.fixture
def self_signed(tmp_path):
    def make(name):
        key, cert = tmp_path / f"{name}.key", tmp_path / f"{name}.pem"
        config = tmp_path / f"{name}.cnf"
        config.write_text(
            "[req]\ndistinguished_name = name\nx509_extensions = leaf\n[name]\n[leaf]\n"
            "subjectAltName = IP:127.0.0.1\n"
            "subjectKeyIdentifier = hash\nauthorityKeyIdentifier = keyid:always\n",
            encoding="utf-8",
        )
        command = ["openssl", "req", "-x509", "-sha256", "-newkey", "rsa:2048", "-nodes"]
        command += ["-days", "2", "-subj", "/CN=node", "-config", str(config)]
        command += ["-keyout", str(key), "-out", str(cert)]
        subprocess.run(command, check=True, capture_output=True)
        return key, cert

    return make


@pytest.mark.parametrize("url", ["https://192.0.2.7", "https://[2001:db8::7]"])
def test_a_node_without_a_port_in_its_address_is_asked_again_on_443(monkeypatch, self_signed, url):
    asked, there = [], Told()
    there.cluster = type("Cluster", (), {"nodes": {}, "keys": ["k"], "limit_s": 5})

    class Link:
        def __init__(self, host, port=None, **_):
            asked.append((host, port))
            self.sock = None

        def connect(self):
            raise ConnectionResetError

        def close(self):
            pass

    monkeypatch.setattr(suite.http.client, "HTTPSConnection", Link)
    monkeypatch.setattr(suite.http.client, "HTTPConnection", Link)
    node = {"direct": url, "direct_ca": str(self_signed("node")[1])}
    assert there.asked_directly(node, "GET", "/health") == 0
    host = suite.urlsplit(url).hostname
    assert asked == [(host, None), (host, 443)]


@pytest.mark.parametrize(
    ("trusted", "tls", "result"),
    [("node", True, "expected-fail"), ("old", True, "fail"), ("node", False, "expected-fail")],
)
def test_a_certificate_that_fails_its_check_is_no_refusal(
    monkeypatch, self_signed, trusted, tls, result
):
    """The node answers clients; with an outdated `direct_ca` the probe never gets that far.

    A node that answers them in plain HTTP on the address of its TLS port is seen as well.
    """
    monkeypatch.setattr(suite, "OPEN_ISSUES", {"node-takes-the-primary-only": 1118})

    class Open(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            self.rfile.read(int(self.headers.get("Content-Length", 0)))
            self.send_response(200)
            self.end_headers()

        do_POST = do_GET  # noqa: N815 - the server's name for it

    certificates = {name: self_signed(name) for name in ("node", "old")}
    server = ThreadingHTTPServer(("127.0.0.1", 0), Open)
    server.handle_error = lambda *_: None
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    key, cert = certificates["node"]
    context.load_cert_chain(cert, key)
    if tls:
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    node = {
        "direct": f"https://127.0.0.1:{server.server_port}",
        "direct_ca": str(certificates[trusted][1]),
    }
    asked = Told()
    asked.cluster = type("Cluster", (), {"nodes": {"n": node}, "keys": ["k"], "limit_s": 5})
    asked.takes_requests = lambda _: True
    try:
        row = suite.run_scenario(asked, "node-takes-the-primary-only")
    finally:
        server.shutdown()
        server.server_close()
    assert row["result"] == result, row
    assert "127.0.0.1" not in row["detail"], row


@pytest.mark.parametrize(
    ("lists", "answers", "result"),
    [
        (0, 0, "unexpected-pass"),
        (403, 401, "unexpected-pass"),
        (200, 200, "expected-fail"),
        (403, 200, "expected-fail"),  # no list, but answers all the same
        (403, 500, "fail"),
    ],
)
def test_a_node_must_refuse_a_model_request_too(monkeypatch, lists, answers, result):
    monkeypatch.setattr(suite, "OPEN_ISSUES", {"node-takes-the-primary-only": 1118})
    asked = Told()
    asked.cluster = type("Cluster", (), {"nodes": {"n": {"direct": "https://n"}}, "limit_s": 1})
    asked.takes_requests = lambda _: True
    asked.asked_directly = lambda _, method, path: {"GET": lists, "POST": answers}[method]
    assert suite.run_scenario(asked, "node-takes-the-primary-only")["result"] == result


@pytest.mark.parametrize(
    ("change", "why"),
    [
        ({"door": "http://ragon.local"}, "https"),
        ({"nodes": {}}, "at least one node"),
        ({"seats": 8}, "need 5 keys"),
        ({"seats": 2}, "more than `user_cap`"),
        ({"routing_log": "cat routing.jsonl"}, "ValueError"),
        ({"keys": ["same.key"] * 4}, "another user"),
    ],
)
def test_a_cluster_file_that_would_prove_nothing_is_refused(
    primary,  # noqa: F811
    tmp_path,
    capsys,
    change,
    why,
):
    NodeCertificate.ensure_primary()
    names = [str(tmp_path / f"{number}.key") for number in range(4)]
    for name in names:
        Path(name).write_text(name)
    (tmp_path / "same.key").write_text("same")
    change = {k: [str(tmp_path / n) for n in v] if k == "keys" else v for k, v in change.items()}
    node = {"stop": ["true"], "start": ["true"]}
    data = {
        "door": f"https://{HOST}",
        "ca": str(ClusterTls.directory() / "trust.pem"),
        "keys": names,
    }
    data |= {"user_cap": 2, "seats": 6, "routing_log": ["true"], "nodes": {"n": node}, **change}
    (tmp_path / "cluster.json").write_text(json.dumps(data))
    assert suite.main([str(tmp_path / "cluster.json")]) == suite.BAD_INPUT
    assert why in capsys.readouterr().err
