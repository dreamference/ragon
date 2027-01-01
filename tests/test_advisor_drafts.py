"""`[features] advisor_drafts`: both halves of the pair draft, or neither, and never silently without."""

import json
import sys
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection, RemoteDisconnected
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_box import NODES, PLAIN, AdvisorBox
from test_advisor_real import _chat, _tokenizer_json, needs_proc
from test_advisor_two_boxes import _verdicts, boxes  # noqa: F401  (a fixture)

from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState

pytestmark = needs_proc

DRAFT = ["--draft", "3"]
SWITCH = "[features] advisor_drafts"


def switch(box: AdvisorBox, on: bool) -> None:
    said = f"advisor_drafts = {str(on).lower()}"
    (box.home / "ragon.toml").write_text(PLAIN.replace("advisor_drafts = false", said))


def drafting(pair: list[AdvisorBox], **traits: object) -> None:
    """Both boxes with the switch on and a checkpoint that has the draft layer."""
    for box in pair:
        box.traits = {"draft_layer": True, **traits}
        box.write()
        switch(box, True)


def running(box: AdvisorBox) -> list[str]:
    """The command of the process that setup started, without its interpreter."""
    pid = (box.root / "engine.pid").read_text().split()[0]
    return Path(f"/proc/{pid}/cmdline").read_text().split("\0")[1:-1]


def started(box: AdvisorBox) -> list[list[str]]:
    """Every command that the box's stage program got."""
    log = box.home / "argv.jsonl"
    return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


def set_up(box: AdvisorBox) -> tuple[int, str]:
    done = box.run(
        "setup", "--half", str(box.half), "--peer", NODES[1 - box.half], "--keep-desktop"
    )
    return done.returncode, done.stdout


def ask(pair: list[AdvisorBox]) -> tuple[int, dict]:
    return _chat(f"http://127.0.0.1:{pair[0].ports['front']}")


def post(pair: list[AdvisorBox], stream: bool) -> tuple[int, str, str]:
    """A direct question: the status, the content type and the raw answer."""
    body = {"messages": [{"role": "user", "content": "hi"}], "stream": stream}
    request = urllib.request.Request(
        f"http://127.0.0.1:{pair[0].ports['front']}/v1/chat/completions",
        json.dumps(body).encode(),
        {"Content-Type": "application/json"},
    )
    try:
        response = urllib.request.urlopen(request, timeout=30)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        return response.status, response.headers["Content-Type"], response.read().decode()


def post_after_previous(
    pair: list[AdvisorBox], stream: bool, seconds: float = 5
) -> tuple[int, str, str]:
    """Ask again if the previous response has arrived before its slot was released."""
    deadline = time.monotonic() + seconds
    response = post(pair, stream)
    while response[0] == 429 and time.monotonic() < deadline:
        time.sleep(0.01)
        response = post(pair, stream)
    assert response[0] != 429, f"the slot was still taken after {seconds} seconds"
    return response


def test_a_slot_that_is_never_released_is_a_failure(monkeypatch: pytest.MonkeyPatch) -> None:
    busy = (429, "application/json", '{"error": "busy"}')
    monkeypatch.setitem(globals(), "post", lambda pair, stream: busy)
    with pytest.raises(AssertionError, match="the slot was still taken"):
        post_after_previous([], True, seconds=0.05)


def test_the_next_draft_request_waits_for_the_previous_slot(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    checking = threading.Event()
    sent_busy = threading.Event()
    send = AdvisorHttpHandler._send

    def refusal() -> str:
        if not checking.is_set():
            checking.set()
            sent_busy.wait(10)
        return "the halves differ"

    def send_and_end_check(handler: AdvisorHttpHandler, status: int, body: dict) -> None:
        send(handler, status, body)
        if status == 429:
            sent_busy.set()

    monkeypatch.setattr(AdvisorHttpHandler, "_send", send_and_end_check)
    generator = StageGenerator([], tmp_path)
    server = AdvisorHttpServer(generator, lambda: True, 0, refusal=refusal)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    pair = [SimpleNamespace(ports={"front": server.port})]
    try:
        expected = (503, "application/json", '{"error": "the halves differ"}')
        with ThreadPoolExecutor(max_workers=1) as pool:
            previous = pool.submit(post, pair, False)
            try:
                assert checking.wait(5)
                assert post_after_previous(pair, True) == expected
                assert sent_busy.is_set()
            finally:
                sent_busy.set()
            assert previous.result() == expected
    finally:
        server.httpd.shutdown()
        thread.join()
        server.httpd.server_close()


def refused_as_in_status(pair: list[AdvisorBox]) -> None:
    """Both kinds of question get the text of `status` in place of an answer; no stage is started."""
    before = started(pair[0])
    for stream in (False, True):
        status, kind, body = post_after_previous(pair, stream)
        assert (status, kind) == (503, "application/json"), body
        error = json.loads(body)["error"]
        assert "so the pair does not answer" in error and SWITCH in error
        assert error in pair[0].run("status").stdout.splitlines()
    assert started(pair[0]) == before


def finds_nobody(pair: list[AdvisorBox]) -> None:
    """A front without drafts that cannot learn of a difference: its stage starts, and nobody is there."""
    before = len(started(pair[0]))
    whole, streamed = post_after_previous(pair, False), post_after_previous(pair, True)
    assert whole == (503, "application/json", json.dumps({"error": "the stage program exited 1"}))
    assert streamed == (200, "text/event-stream", "")  # no word of an answer, and no [DONE]
    assert len(started(pair[0])) == before + 2


def asks_for_records(box: AdvisorBox) -> Path:
    """A file that exists once this box has asked the other one for anything over ssh."""
    asked, ssh = box.home / "asked", box.home / "bin" / "ssh"
    ssh.write_text(ssh.read_text().replace("others =", f"open({str(asked)!r}, 'w')\nothers =", 1))
    return asked


def until_a_stage_starts(box: AdvisorBox, count: int) -> None:
    """Returns once the box has started more than `count` stages."""
    deadline = time.monotonic() + 20
    while len(started(box)) == count and time.monotonic() < deadline:
        time.sleep(0.05)
    assert len(started(box)) == count + 1


def without_records(box: AdvisorBox) -> None:
    """The other half's record cannot be had any more, while the stage link goes on."""
    ssh = box.home / "bin" / "ssh"
    ssh.write_text(ssh.read_text().replace("others =", "sys.exit(255)\nothers =", 1))


def stage_command(box: AdvisorBox, drafts: bool = False) -> list[str]:
    """The stage command of a half as it was before the switch existed, or with the link of drafts."""
    link, half0 = str(box.ports["link"] + drafts), box.half == 0
    return [
        str(box.program), "--ckpt", str(box.root / "model"), "--stage", str(box.half),
        "--layers", "0-23" if half0 else "24-44",
        *(["--peer", f"localhost:{link}"] if half0 else ["--listen", link]),
        "--link-key", str(box.root / "link.key"), "--link-peers", str(box.root / "link.peers"),
    ]  # fmt: skip


def front_command(box: AdvisorBox, stage: list[str]) -> list[str]:
    return [
        "-m", "dreamference.advisor.http_server", "--stage-argv", json.dumps(stage),
        "--ckpt", str(box.root / "model"), "--root", str(box.root),
        "--zoneinfo", str(box.home / "no-zoneinfo"), "--port", str(box.ports["front"]),
    ]  # fmt: skip


def test_without_the_switch_both_halves_run_the_command_of_before(boxes) -> None:  # noqa: F811
    for box in (boxes[1], boxes[0]):
        switch(box, False)
        box.setup()
    assert running(boxes[1]) == [str(boxes[1].program), *stage_command(boxes[1])[1:]]
    assert running(boxes[0]) == front_command(boxes[0], stage_command(boxes[0]))
    assert not started(boxes[0])  # setup of half 0 asks nothing and starts no stage
    assert _verdicts(boxes) == (0, "ready", 0)
    assert "drafts: off\n" in boxes[0].run("status").stdout
    assert ask(boxes)[0] == 200


@pytest.mark.parametrize("stream", [False, True])
def test_without_the_switch_a_half_that_returns_during_the_load_answers(
    boxes,  # noqa: F811
    tmp_path: Path,
    stream: bool,
) -> None:
    """Half 1 is away and gives no record: the stage starts all the same, and a stream has its headers at once."""
    loads = tmp_path / "loads"
    boxes[0].traits["loads_at"] = str(loads)
    boxes[0].write()
    for box in (boxes[1], boxes[0]):
        box.setup()
    boxes[1].run("remove")
    asked = asks_for_records(boxes[0])
    body = {"messages": [{"role": "user", "content": "hi"}], "stream": stream}
    front = HTTPConnection("127.0.0.1", boxes[0].ports["front"], timeout=60)
    with closing(front):
        front.request("POST", "/v1/chat/completions", json.dumps(body))
        try:
            until_a_stage_starts(boxes[0], 0)
            assert asked.exists()  # a silent half is asked for its record, and there is none
            if stream:  # the stage still loads
                front.sock.settimeout(10)
                reply = front.getresponse()
                assert reply.status == 200
            boxes[1].setup()
        finally:
            loads.touch()
        reply = reply if stream else front.getresponse()
        answer = reply.read().decode()
    assert reply.status == 200, answer
    assert answer.endswith("data: [DONE]\n\n") if stream else json.loads(answer)["choices"]


def test_with_the_switch_both_halves_draft_three_tokens(boxes) -> None:  # noqa: F811
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        code, said = set_up(box)
        assert code == 0, said
        assert "Drafts are on (3 tokens a step)" in said
    assert _verdicts(boxes) == (0, "ready", 0), boxes[0].run("status").stdout
    assert ask(boxes)[0] == 200
    for box in boxes:
        commands = started(box)
        assert commands
        for command in commands:
            assert command[command.index("--draft") + 1] == "3"
        assert "drafts: on (3 tokens a step)\n" in box.run("status").stdout


@pytest.mark.parametrize("on", [0, 1])
def test_a_pair_with_drafts_on_one_half_only_does_not_answer_and_says_why(boxes, on: int) -> None:  # noqa: F811
    drafting(boxes)
    switch(boxes[1 - on], False)
    for box in (boxes[1], boxes[0]):
        assert set_up(box)[0] == 0
    assert _verdicts(boxes) == (1, "loading", 1)
    for box in boxes:
        said = box.run("status").stdout
        here, there = ("on", "off") if box.half == on else ("off", "on")
        assert f"has drafts {here} and {NODES[1 - box.half]} has them {there}, so" in said
        assert SWITCH in said and "setup again on both" in said
    refused_as_in_status(boxes)
    switch(boxes[1 - on], True)
    assert set_up(boxes[1 - on])[0] == 0
    end = time.monotonic() + 60
    state = _verdicts(boxes)
    while state != (0, "ready", 0):
        assert time.monotonic() < end, state
        time.sleep(0.05)
        state = _verdicts(boxes)
    assert ask(boxes)[0] == 200


@pytest.mark.parametrize("half", [0, 1])
def test_halves_that_differ_only_after_the_ready_check_do_not_answer(
    boxes,  # noqa: F811
    half: int,
) -> None:
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert _verdicts(boxes) == (0, "ready", 0)
    switch(boxes[half], False)
    assert set_up(boxes[half])[0] == 0
    refused_as_in_status(boxes)


def test_a_pair_with_drafts_has_a_stage_link_of_its_own(boxes) -> None:  # noqa: F811
    """So that no question ever reaches a half that differs, whatever anybody knew before."""
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        box.setup()
    listening = running(boxes[1])
    assert listening[listening.index("--listen") + 1] == str(boxes[1].ports["link"] + 1)
    assert ask(boxes)[0] == 200
    asking = started(boxes[0])[-1]
    assert asking[asking.index("--peer") + 1] == f"localhost:{boxes[0].ports['link'] + 1}"


@pytest.mark.parametrize("stream", [False, True])
@pytest.mark.parametrize("before", [False, True])
def test_a_half_that_changes_its_drafts_after_the_check_answers_nothing(
    boxes,  # noqa: F811
    tmp_path: Path,
    before: bool,
    stream: bool,
) -> None:
    """The last check is over and stage 0 loads: half 1 is set up anew before it is dialled."""
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        switch(box, before)
        box.setup()
    loads = tmp_path / "loads"
    boxes[0].traits["loads_at"] = str(loads)
    boxes[0].write()
    count = len(started(boxes[0]))
    with ThreadPoolExecutor(1) as pool:
        asked = pool.submit(post, boxes, stream)
        until_a_stage_starts(boxes[0], count)
        try:
            switch(boxes[1], not before)
            assert set_up(boxes[1])[0] == 0
        finally:
            loads.touch()
        status, kind, body = asked.result()
    if stream and not before:  # its headers had left, as ever without drafts
        assert (status, kind, body) == (200, "text/event-stream", "")
    else:
        assert (status, kind) == (503, "application/json"), body
        error = json.loads(body)["error"]
        if before:
            assert error in boxes[0].run("status").stdout.splitlines() and SWITCH in error
        else:
            assert error == "the stage program exited 1"
    assert len(started(boxes[0])) == count + 1


def test_halves_that_come_to_differ_while_memory_is_given_back_start_no_stage(
    tmp_path: Path,
) -> None:
    why = [""]
    ran = tmp_path / "ran"

    class Memory:
        def give_back(self, note: object) -> str:
            why[0] = "they differ"
            return ""

    _tokenizer_json(tmp_path / "tokenizer.json")
    argv = [sys.executable, "-c", f"open({str(ran)!r}, 'w')"]
    generator = StageGenerator(argv, tmp_path, memory=Memory())
    server = AdvisorHttpServer(generator, lambda: True, 0, refusal=lambda: why[0])
    threading.Thread(target=server.serve_forever, daemon=True).start()
    pair = [SimpleNamespace(ports={"front": server.port})]
    try:
        for stream in (False, True):
            why[0] = ""
            status, kind, body = post_after_previous(pair, stream)
            assert (status, kind) == (503, "application/json")
            assert json.loads(body) == {"error": "they differ"}
    finally:
        server.httpd.shutdown()
        server.httpd.server_close()
    assert not ran.exists()


@pytest.mark.parametrize("on", [0, 1])
def test_halves_that_differ_do_not_answer_though_nobody_can_ask_for_the_record(
    boxes,  # noqa: F811
    on: int,
) -> None:
    drafting(boxes)
    switch(boxes[1 - on], False)
    for box in (boxes[1], boxes[0]):
        assert set_up(box)[0] == 0
    without_records(boxes[0])
    if on:
        finds_nobody(boxes)
        return
    before = started(boxes[0])
    for stream in (False, True):
        status, kind, body = post_after_previous(boxes, stream)
        assert (status, kind) == (503, "application/json"), body
        error = json.loads(body)["error"]
        assert NODES[1] in error and "advisor status" in error
    assert started(boxes[0]) == before


@pytest.mark.parametrize("drafts", [True, False])
def test_equal_halves_answer_though_nobody_can_ask_for_the_record(boxes, drafts: bool) -> None:  # noqa: F811
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        switch(box, drafts)
        box.setup()
    without_records(boxes[0])
    assert post_after_previous(boxes, False)[0] == 200
    status, kind, body = post_after_previous(boxes, True)
    assert (status, kind) == (200, "text/event-stream") and body.endswith("data: [DONE]\n\n")


@pytest.mark.parametrize("fits", [True, False])
def test_no_question_is_taken_before_the_drafts_are_known_to_fit(
    boxes,  # noqa: F811
    tmp_path: Path,
    fits: bool,
) -> None:
    drafting(boxes)
    boxes[1].setup()
    judges = tmp_path / "judges"
    boxes[0].traits |= {"judges_at": str(judges), "short": not fits}
    boxes[0].write()
    with ThreadPoolExecutor(1) as pool:
        setup = pool.submit(set_up, boxes[0])
        until = time.monotonic() + 60
        while not started(boxes[0]) and time.monotonic() < until:
            time.sleep(0.05)
        try:
            with pytest.raises(urllib.error.URLError, match="refused"):
                post_after_previous(boxes, True)
            assert len(started(boxes[0])) == 1
        finally:
            judges.touch()
        assert setup.result()[0] == (0 if fits else 1)
    assert not fits or ask(boxes)[0] == 200


def test_a_running_pair_keeps_its_drafts_until_setup_runs_again(boxes) -> None:  # noqa: F811
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        box.setup()
    before = [running(box) for box in boxes]
    for box in boxes:
        switch(box, False)
        said = box.run("status").stdout
        assert "drafts: on (3 tokens a step)" in said
        assert f"{SWITCH} is off now" in said and "keeps its drafts until" in said
    assert [running(box) for box in boxes] == before
    assert _verdicts(boxes) == (0, "ready", 0)
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert "--draft" not in " ".join(running(boxes[0]) + running(boxes[1]))
    assert _verdicts(boxes) == (0, "ready", 0)
    for box in boxes:
        switch(box, True)
        said = box.run("status").stdout
        assert "drafts: off" in said and f"{SWITCH} is on now" in said


def test_a_failed_setup_brings_the_earlier_half_back_with_its_own_drafts(boxes) -> None:  # noqa: F811
    box = boxes[1]
    drafting(boxes)
    switch(box, False)
    box.setup()
    earlier = running(box)
    box.traits["short"] = True
    box.write()
    switch(box, True)
    code, said = set_up(box)
    assert code == 1
    assert "not enough free memory" in said.lower() and "100143 MiB" in said
    assert f"{SWITCH} = false" in said and "both" in said
    assert running(box) == earlier
    assert AdvisorState.read(box.root).draft == 0


@pytest.mark.parametrize("other_half", [True, False])
def test_setup_of_half_0_fails_when_drafts_do_not_fit_and_brings_the_earlier_one_back(
    boxes,  # noqa: F811
    other_half: bool,
) -> None:
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        switch(box, False)
        box.setup()
    assert ask(boxes)[0] == 200
    earlier = running(boxes[0])
    boxes[0].traits["short"] = True
    boxes[0].write()
    for box in boxes:
        switch(box, True)
    if other_half:
        assert set_up(boxes[1])[0] == 0
    else:
        boxes[1].run("remove")
    code, said = set_up(boxes[0])
    assert code == 1, said
    assert "not enough free memory" in said.lower() and "100143 MiB" in said
    assert f"{SWITCH} = false" in said and "both" in said
    assert "are as they were before" in said
    assert running(boxes[0]) == earlier
    assert AdvisorState.read(boxes[0].root).draft == 0
    for box in (boxes[1], boxes[0]):  # what the message says to do
        switch(box, False)
        box.setup()
    assert _verdicts(boxes) == (0, "ready", 0)
    assert ask(boxes)[0] == 200


def test_a_first_setup_of_half_0_without_room_for_drafts_leaves_nothing_set_up(boxes) -> None:  # noqa: F811
    drafting(boxes, short=True)
    code, said = set_up(boxes[0])
    assert code == 1 and "100143 MiB" in said
    assert not (boxes[0].root / "engine.pid").exists()
    assert not AdvisorState.read(boxes[0].root).installed


def test_an_earlier_half_0_with_drafts_comes_back_though_memory_is_short_now(boxes) -> None:  # noqa: F811
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        box.setup()
    earlier = running(boxes[0])
    boxes[0].traits["short"] = True
    boxes[0].write()
    code, said = set_up(boxes[0])
    assert code == 1 and "are as they were before" in said
    assert running(boxes[0]) == earlier
    assert AdvisorState.read(boxes[0].root).draft == 3


def test_setup_of_half_0_learns_whether_drafts_fit_without_a_load(boxes) -> None:  # noqa: F811
    drafting(boxes)
    boxes[0].traits["load_s"] = 90
    boxes[0].write()
    began = time.monotonic()
    code, said = set_up(boxes[0])  # half 1 is not there, and is not asked
    assert code == 0, said
    assert time.monotonic() - began < 60
    (command,) = started(boxes[0])
    asked = stage_command(boxes[0], drafts=True)[1:-4]
    assert command[1 : len(asked) + 1] == asked
    assert command[command.index("--draft") + 1] == "3"


@pytest.mark.parametrize("drafts", [True, False])
def test_a_question_without_memory_says_so_with_drafts_and_ends_as_before_without(
    boxes,  # noqa: F811
    drafts: bool,
) -> None:
    drafting(boxes)
    for box in (boxes[1], boxes[0]):
        switch(box, drafts)
        box.setup()
    boxes[0].traits["short" if drafts else "short_plain"] = True  # only after the setup
    boxes[0].write()
    whole, streamed = post_after_previous(boxes, False), post_after_previous(boxes, True)
    assert whole[0] == 503
    answer = json.loads(whole[2])
    if not drafts:  # as before there were any
        assert answer == {"error": "the stage program exited 75"}
        assert streamed == (200, "text/event-stream", "")
        return
    error = answer["error"]
    assert "exited 75" in error and answer["reason"] == "low_memory"
    assert f"{SWITCH} = false" in error
    assert streamed == whole  # nothing was sent before the stage began to answer
    assert all("--draft" in command for command in started(boxes[0]))  # not tried without


def says(boxes, text: str) -> None:  # noqa: F811
    """From now on the stage of half 0 writes `text`, no token before it, and ends with exit code 0."""
    source = boxes[0].program.read_text()
    for good, bad in (
        ('out.write(json.dumps(row) + "\\n")', f"out.write({text!r})"),
        ('row["ids"] if streamed else ()', "()"),
    ):
        assert good in source
        source = source.replace(good, bad)
    boxes[0].program.write_text(source)


def of_release(content: str) -> tuple[int, str, str]:
    """The release's whole answer with `content`, to the byte."""
    message = {"role": "assistant", "content": content}
    answer = {"model": "glm-5.3-advisor", "choices": [{"index": 0, "message": message}]}
    return 200, "application/json", json.dumps(answer)


@pytest.mark.parametrize(
    ("record", "release"),
    [
        ("{", None),
        ('{"end": "stop"}', None),
        ("[7]", None),
        ('{"ids": null}', None),
        ('{"ids": {}}', ""),
        ('{"ids": ["x"]}', None),
        ('{"ids": [true]}', "advice"),
        ('{"ids": [-1]}', None),
        ('{"ids": [4294967296]}', None),
        ('{"ids": [1267650600228229401496703205376]}', None),
    ],
)
def test_an_answer_that_is_no_record_is_told_with_drafts_and_ends_as_before_without(
    boxes,  # noqa: F811
    record: str,
    release: str | None,
) -> None:
    """The last line is cut off or holds no token ids; `release` is what the release answers to it, if it does."""
    for drafts in (True, False):
        drafting(boxes)
        for box in (boxes[1], boxes[0]):
            switch(box, drafts)
            box.setup()
        says(boxes, record + "\n")
        if drafts:
            for stream in (False, True):
                status, kind, body = post_after_previous(boxes, stream)
                assert (status, kind) == (503, "application/json"), body
                assert json.loads(body)["error"]
        elif release is None:
            with pytest.raises(RemoteDisconnected):
                post_after_previous(boxes, False)
        else:
            assert post_after_previous(boxes, False) == of_release(release)
        if not drafts:
            assert post_after_previous(boxes, True) == (200, "text/event-stream", "")
        boxes[0].write()
        assert post_after_previous(boxes, False)[0] == 200  # the one place is free again


@pytest.mark.parametrize(
    ("text", "answers"),
    [
        ('{"ids": [1]}\n{"ids": [1]}\n', False),  # a second record
        ('2\n{"ids": [1]}\n', False),  # a token that is not in the record
        ('{"ids": [1]}', False),  # cut off before the end of its line
        (json.dumps({"ids": [1] * 1025}) + "\n", False),  # more than the 1,024 that were asked for
        ("", False),
        ('{"ids": []}\n', True),
        ('{"ids": [1]}\n', True),  # no end mark
        ('{"ids": [1], "error": "x"}\n', True),
    ],
)
def test_with_drafts_a_whole_answer_takes_the_records_that_a_stream_takes(
    boxes,  # noqa: F811
    text: str,
    answers: bool,
) -> None:
    for drafts in (True, False):
        drafting(boxes)
        for box in (boxes[1], boxes[0]):
            switch(box, drafts)
            box.setup()
        says(boxes, text)
        assert post_after_previous(boxes, True)[2].endswith("data: [DONE]\n\n") == answers
        status, kind, body = post_after_previous(boxes, False)
        assert kind == "application/json"
        # Without drafts as in the release, which looks at the last line alone.
        assert status == (200 if answers or (text and not drafts) else 503), body
        assert ("error" in json.loads(body)) == (status == 503)


@pytest.mark.parametrize("half", [0, 1])
def test_an_engine_without_drafts_is_refused_before_anything_changes(boxes, half: int) -> None:  # noqa: F811
    drafting(boxes, no_draft=True)
    code, said = set_up(boxes[half])
    assert code == 1
    assert "does not know --draft" in said and "Nothing was changed" in said
    assert f"{SWITCH} = false" in said
    assert not started(boxes[half]) and not (boxes[half].root / "state.json").exists()
    assert not (boxes[half].root / "model" / "config.json").exists()  # nothing was fetched


@pytest.mark.parametrize("half", [0, 1])
def test_a_model_without_the_draft_layer_is_refused_before_anything_loads(boxes, half: int) -> None:  # noqa: F811
    drafting(boxes)
    boxes[half].traits = {}
    boxes[half].write()
    code, said = set_up(boxes[half])
    assert code == 1
    assert "draft layer" in said and f"{SWITCH} = false" in said
    assert not started(boxes[half]) and not (boxes[half].root / "engine.pid").exists()


def test_the_record_names_the_drafts_only_when_there_are_some() -> None:
    plain = StageRecord(1, "b", "m", "0-23/24-44")
    assert json.loads(plain.to_json()).keys() == {"half", "build", "manifest", "split"}
    drafted = StageRecord(1, "b", "m", "0-23/24-44", 3)
    assert StageRecord.from_json(drafted.to_json().encode()) == drafted
    assert StageRecord.from_json(plain.to_json().encode()) == plain
    assert not plain.matches(drafted) and not drafted.matches(plain)
    assert StageRecord.from_json(plain.to_json().replace("}", ', "draft": "3"}').encode()) is None


@pytest.mark.parametrize("draft", [True, "3", -1, 65, 3.0, None])
def test_a_recorded_count_that_is_none_is_a_damaged_record(tmp_path: Path, draft: object) -> None:
    (tmp_path / "state.json").write_text(json.dumps({"peer": "box", "draft": draft}))
    assert AdvisorState.damaged(tmp_path)


def test_three_macs_say_that_the_switch_is_not_for_them(tmp_path: Path, monkeypatch) -> None:
    from dreamference.cli.advisor_command import AdvisorCommand

    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    settings = tmp_path / "ragon.toml"
    settings.write_text("[features]\nadvisor_drafts = true\nadvisor_mac_chain = true\n")
    # A pair's env with the chain beside it: the command builds that only on a Mac, which drafts nothing.
    monkeypatch.setattr(AdvisorCommand, "chain_enabled", classmethod(lambda cls, path=None: True))
    env = AdvisorCommand.default_env(str(settings))
    assert env.draft == 3
    assert env.chain is not None and env.chain.draft == 0
    monkeypatch.setattr(sys, "platform", "win32")
    assert env.__class__(**{**vars(env), "windows": True}).draft == 0
