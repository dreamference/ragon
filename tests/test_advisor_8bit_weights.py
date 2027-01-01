"""`[features] advisor_8bit_weights`: both halves of the pair hold them at 8 bits, or neither, drafts or not."""

import json
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_box import NODES, AdvisorBox
from test_advisor_drafts import (
    ask,
    asks_for_records,
    front_command,
    post,
    post_after_previous,
    running,
    says,
    set_up,
    started,
    until_a_stage_starts,
    without_records,
)
from test_advisor_real import needs_proc
from test_advisor_two_boxes import _verdicts, boxes  # noqa: F401  (a fixture)

from dreamference.advisor import env as advisor_env
from dreamference.advisor.pair_readiness import PairReadiness
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import MACHINE_FIELDS, AdvisorState
from dreamference.cli.advisor_command import AdvisorCommand

pytestmark = needs_proc

SWITCH = "[features] advisor_8bit_weights"
DRAFTS = "[features] advisor_drafts"
FIXTURE_SSH_PROBE_S = 10.0
FOUR = [(False, False), (True, False), (False, True), (True, True)]  # drafts, 8-bit weights


def choose(box: AdvisorBox, drafts: bool, eight_bit: bool) -> None:
    """Writes both switches into the box's settings file."""
    lines = [f"advisor_drafts = {drafts}", f"advisor_8bit_weights = {eight_bit}"]
    (box.home / "ragon.toml").write_text("\n".join(["[features]", *lines]).lower() + "\n")


def with_draft_layer(pair: list[AdvisorBox], **traits: object) -> None:
    for box in pair:
        box.traits = {"draft_layer": True, **traits}
        box.write()


def both_set_up(pair: list[AdvisorBox], drafts: bool, eight_bit: bool, **traits: object) -> None:
    """A pair that answers, with the same settings on both boxes."""
    with_draft_layer(pair, **traits)
    for box in (pair[1], pair[0]):
        choose(box, drafts, eight_bit)
        box.setup()
    assert _verdicts(pair) == (0, "ready", 0)


def expected(box: AdvisorBox, drafts: bool, eight_bit: bool) -> list[str]:
    """The stage command of a half, to the word."""
    link, half0 = str(box.ports["link"] + drafts + 2 * eight_bit), box.half == 0
    return [
        str(box.program), "--ckpt", str(box.root / "model"), "--stage", str(box.half),
        "--layers", "0-23" if half0 else "24-44",
        *(["--peer", f"localhost:{link}"] if half0 else ["--listen", link]),
        *(["--draft", "3"] if drafts else []),
        *(["--weights", "w8"] if eight_bit else []),
        "--link-key", str(box.root / "link.key"), "--link-peers", str(box.root / "link.peers"),
    ]  # fmt: skip


def refused_as_in_status(pair: list[AdvisorBox], *named: str) -> None:
    """Both kinds of question get the words of `status`, which name every switch in `named`; no stage starts."""
    before = started(pair[0])
    for stream in (False, True):
        status, kind, body = post_after_previous(pair, stream)
        assert (status, kind) == (503, "application/json"), body
        error = json.loads(body)["error"]
        assert [switch in error for switch in (DRAFTS, SWITCH)] == [
            switch in named for switch in (DRAFTS, SWITCH)
        ], error
        assert error in pair[0].run("status").stdout.splitlines()
    assert started(pair[0]) == before


def test_a_settings_file_that_names_neither_switch_has_8bit_weights_and_drafts(boxes) -> None:  # noqa: F811
    """The one test of the two defaults: 8-bit weights and drafts. It changes with those lines."""
    with_draft_layer(boxes)
    for box in (boxes[1], boxes[0]):
        (box.home / "ragon.toml").write_text("")
        box.setup()
    assert running(boxes[1]) == [str(boxes[1].program), *expected(boxes[1], True, True)[1:]]
    assert running(boxes[0]) == front_command(boxes[0], expected(boxes[0], True, True))
    said = boxes[0].run("status").stdout
    assert (
        "drafts: on (3 tokens a step)\n" in said
        and "weights: 8-bit\n" in said
        and "keeps" not in said
    )
    assert ask(boxes)[0] == 200


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #5243: the stand-in machines get the product's 2 s",
)
def test_a_pair_of_slow_stand_in_machines_answers(boxes) -> None:  # noqa: F811
    """No test of this file asks for a longer wait itself: every pair with a draft layer has it."""
    with_draft_layer(boxes)
    boxes[0].slow_records(3.5)
    for box in (boxes[1], boxes[0]):
        choose(box, True, True)
        box.setup()
    assert _verdicts(boxes) == (0, "ready", 0)


@pytest.mark.parametrize(("drafts", "eight_bit"), FOUR)
def test_each_default_decides_its_own_switch_and_only_where_the_file_is_silent(
    tmp_path: Path, monkeypatch, drafts: bool, eight_bit: bool
) -> None:
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.setattr(advisor_env, "DRAFTS_ON", drafts)
    monkeypatch.setattr(advisor_env, "EIGHT_BIT_ON", eight_bit)
    settings = tmp_path / "ragon.toml"

    def chosen(text: str) -> tuple[int, str]:
        settings.write_text(text)
        env = AdvisorCommand.default_env(str(settings))
        return env.draft, env.weights

    silent = (3 if drafts else 0, "w8" if eight_bit else "")
    assert chosen("") == chosen("[features]\n") == silent
    assert chosen("[features]\nadvisor_drafts = false\nadvisor_8bit_weights = false\n") == (0, "")
    assert chosen("[features]\nadvisor_drafts = true\nadvisor_8bit_weights = true\n") == (3, "w8")
    assert chosen("[features]\nadvisor_drafts = false\n") == (0, silent[1])
    assert chosen("[features]\nadvisor_8bit_weights = false\n") == (silent[0], "")
    assert chosen('[features]\nadvisor_drafts = "true"\nadvisor_8bit_weights = "true"\n') == (0, "")


@pytest.mark.parametrize(("drafts", "eight_bit"), FOUR)
def test_each_of_the_four_combinations_answers(boxes, drafts: bool, eight_bit: bool) -> None:  # noqa: F811
    both_set_up(boxes, drafts, eight_bit, peer_probe_s=FIXTURE_SSH_PROBE_S)
    assert running(boxes[1])[1:] == expected(boxes[1], drafts, eight_bit)[1:]
    stage = expected(boxes[0], drafts, eight_bit)
    assert running(boxes[0]) == front_command(boxes[0], stage)
    for stream in (False, True):
        assert post_after_previous(boxes, stream)[0] == 200
        assert started(boxes[0])[-1][1 : len(stage)] == stage[1:]
    for box in boxes:
        said = box.run("status").stdout
        assert f"weights: {'8-bit' if eight_bit else '16-bit'}\n" in said
        assert f"drafts: {'on (3 tokens a step)' if drafts else 'off'}\n" in said
        assert "keeps its" not in said
        held = json.loads((box.root / "state.json").read_text())
        assert held["draft"] == 3 * drafts
        assert {name: held[name] for name in held if name == "weights"} == (
            {"weights": "w8"} if eight_bit else {}  # without them the file is the one of before
        )
    form = b"w8 weights" if eight_bit else b"bf16 weights"
    assert form in (boxes[1].root / "engine.log").read_bytes()


@pytest.mark.parametrize("half", [0, 1])
def test_setup_says_that_the_other_half_needs_the_switch_too(boxes, half: int) -> None:  # noqa: F811
    """Also the front half, which cannot answer before the other machine is set up."""
    choose(boxes[half], False, True)
    code, said = set_up(boxes[half])
    assert code == 0
    assert ("cannot answer until the other machine is" in said) == (half == 0)
    assert f"The weights are 8-bit. The other half needs {SWITCH} too." in said
    assert "The first reading of a long prompt is slower with them." in said


@pytest.mark.parametrize("drafts", [False, True])
@pytest.mark.parametrize("on", [0, 1])
def test_a_pair_with_8bit_weights_on_one_half_only_does_not_answer_and_says_why(
    boxes,  # noqa: F811
    on: int,
    drafts: bool,
) -> None:
    with_draft_layer(boxes, peer_probe_s=FIXTURE_SSH_PROBE_S)
    for box in (boxes[1], boxes[0]):
        choose(box, drafts, box.half == on)
        assert set_up(box)[0] == 0
    assert _verdicts(boxes) == (1, "loading", 1)
    for box in boxes:
        here, there = ("8-bit", "16-bit") if box.half == on else ("16-bit", "8-bit")
        said = box.run("status").stdout
        other = NODES[1 - box.half]
        assert f"This half has {here} weights and {other} has {there} weights, so" in said
        assert SWITCH in said and "setup again on both" in said and "has drafts" not in said
    refused_as_in_status(boxes, SWITCH)
    choose(boxes[1 - on], drafts, True)
    assert set_up(boxes[1 - on])[0] == 0
    assert _verdicts(boxes) == (0, "ready", 0)
    assert ask(boxes)[0] == 200


@pytest.mark.parametrize("same_weights", [True, False])
def test_slow_fixture_ssh_still_reports_the_pair_state(boxes, same_weights: bool) -> None:  # noqa: F811
    with_draft_layer(boxes, peer_probe_s=FIXTURE_SSH_PROBE_S)
    for box in (boxes[1], boxes[0]):
        choose(box, True, same_weights or box.half == 0)
        code, said = set_up(box)
        assert code == 0, said

    ssh = boxes[0].home / "bin" / "ssh"
    ssh.write_text(
        ssh.read_text().replace(
            "others =",
            'if sys.argv[-1] == "advisor-record":\n    import time\n    time.sleep(3.5)\nothers =',
            1,
        )
    )
    if same_weights:
        assert _verdicts(boxes) == (0, "ready", 0)
    else:
        status, kind, body = post(boxes, False)
        assert (status, kind) == (503, "application/json"), body
        assert SWITCH in json.loads(body)["error"], body


@pytest.mark.parametrize("drafts_on", [0, 1])
def test_halves_that_differ_in_both_settings_name_both(boxes, drafts_on: int) -> None:  # noqa: F811
    """One half has drafts only and the other 8-bit weights only."""
    with_draft_layer(boxes)
    for box in (boxes[1], boxes[0]):
        choose(box, box.half == drafts_on, box.half != drafts_on)
        assert set_up(box)[0] == 0
    assert _verdicts(boxes) == (1, "loading", 1)
    refused_as_in_status(boxes, DRAFTS, SWITCH)


@pytest.mark.parametrize("stream", [False, True])
@pytest.mark.parametrize("before", [False, True])
def test_a_half_that_changes_its_weights_after_the_check_answers_nothing(
    boxes,  # noqa: F811
    tmp_path: Path,
    before: bool,
    stream: bool,
) -> None:
    """The last check is over and stage 0 loads: half 1 is set up anew before it is dialled."""
    both_set_up(boxes, False, before)
    loads = tmp_path / "loads"
    boxes[0].traits["loads_at"] = str(loads)
    boxes[0].write()
    count = len(started(boxes[0]))
    with ThreadPoolExecutor(1) as pool:
        asked = pool.submit(post, boxes, stream)
        until_a_stage_starts(boxes[0], count)
        try:
            choose(boxes[1], False, not before)
            assert set_up(boxes[1])[0] == 0
        finally:
            loads.touch()
        status, kind, body = asked.result()
    if stream and not before:  # its headers had left, as ever without a setting
        assert (status, kind, body) == (200, "text/event-stream", "")
        return
    assert (status, kind) == (503, "application/json"), body
    error = json.loads(body)["error"]
    if before:
        assert error in boxes[0].run("status").stdout.splitlines() and SWITCH in error
    else:
        assert error == "the stage program exited 1"


def test_halves_that_differ_do_not_answer_though_nobody_can_ask_for_the_record(boxes) -> None:  # noqa: F811
    both_set_up(boxes, False, True)
    without_records(boxes[0])
    assert ask(boxes)[0] == 200
    choose(boxes[1], False, False)
    assert set_up(boxes[1])[0] == 0
    before = started(boxes[0])
    for stream in (False, True):
        status, kind, body = post_after_previous(boxes, stream)
        assert (status, kind) == (503, "application/json"), body
        assert "advisor status" in json.loads(body)["error"]
    assert started(boxes[0]) == before


def test_a_running_pair_keeps_its_weights_until_setup_runs_again(boxes) -> None:  # noqa: F811
    both_set_up(boxes, False, True)
    before = [running(box) for box in boxes]
    for box in boxes:
        choose(box, False, False)
        said = box.run("status").stdout
        assert "weights: 8-bit\n" in said
        assert f"{SWITCH} is off now; the pair keeps its weights until" in said
    assert [running(box) for box in boxes] == before
    assert _verdicts(boxes) == (0, "ready", 0)
    for box in (boxes[1], boxes[0]):
        box.setup()
    assert "--weights" not in " ".join(running(boxes[0]) + running(boxes[1]))
    assert _verdicts(boxes) == (0, "ready", 0)


@pytest.mark.parametrize("on", [0, 1])
def test_a_front_knows_of_a_difference_before_anybody_asks_for_the_state(boxes, on: int) -> None:  # noqa: F811
    """No `status` and no look at `/v1/models` since the setups."""
    for box in (boxes[1], boxes[0]):
        choose(box, False, box.half == on)
        assert set_up(box)[0] == 0
    status, kind, body = post_after_previous(boxes, True)
    assert (status, kind) == (503, "application/json"), body
    assert SWITCH in json.loads(body)["error"] and not started(boxes[0])


@pytest.mark.parametrize(("drafts", "eight_bit"), [(True, False), (False, True)])
def test_stream_refuses_newly_drafting_peer_without_status(
    boxes,  # noqa: F811
    drafts: bool,
    eight_bit: bool,
) -> None:
    """Half 1 is set up anew under a running front, and the first to notice is a streamed question."""
    both_set_up(boxes, False, False)
    choose(boxes[1], drafts, eight_bit)
    assert set_up(boxes[1])[0] == 0
    before = started(boxes[0])
    status, kind, body = post(boxes, True)
    assert (status, kind) == (503, "application/json"), (status, kind, body)
    error = json.loads(body)["error"]
    assert (DRAFTS in error, SWITCH in error) == (drafts, eight_bit)
    assert error in boxes[0].run("status").stdout.splitlines()
    assert started(boxes[0]) == before


def test_a_healthy_pair_with_neither_is_not_asked_for_records_before_a_question(boxes) -> None:  # noqa: F811
    both_set_up(boxes, False, False)
    asked = asks_for_records(boxes[0])
    without_records(boxes[0])
    for stream in (False, True):
        assert post_after_previous(boxes, stream)[0] == 200
    assert not asked.exists()


def test_a_front_with_neither_asks_the_link_each_time_and_for_the_record_only_when_it_is_silent(
    tmp_path: Path,
) -> None:
    """Counts what a question costs: one on the stage link for a healthy pair, and nothing is remembered."""
    AdvisorState(installed=True, half=0, peer=NODES[1]).write(tmp_path)
    asked: list[str] = []
    replies = [True]
    records: list[StageRecord | None] = [StageRecord(1, "b", "m", "s", weights="w8")]

    class Hello:
        def answered(self, timeout: float) -> bool:
            asked.append("link")
            return replies[0]

    def others(timeout: float) -> list[StageRecord | None]:
        asked.append("record")
        return records

    def question() -> tuple[str, list[str]]:
        asked.clear()
        return front.known_difference(), list(asked)

    own = SimpleNamespace(root=tmp_path, record=lambda: StageRecord(0, "b", "m", "s"))
    front = PairReadiness(own, Hello(), others)
    assert question() == question() == ("", ["link"])
    replies[0] = False  # the other half was set up anew, with 8-bit weights
    for _ in range(2):
        why, cost = question()
        assert SWITCH in why and cost == ["link", "record"]
    records[0] = None  # it is away: the stage starts and waits for it
    assert question() == ("", ["link", "record"])
    replies[0] = True  # it is back, with the same settings
    assert question() == ("", ["link"])


def test_a_front_of_three_macs_asks_nobody_before_a_question(tmp_path: Path) -> None:
    """Their stages have neither setting, so there is nothing to learn."""
    machines = [dict.fromkeys(MACHINE_FIELDS, name) for name in "abc"]
    AdvisorState(installed=True, half=0, peer="b", machines=machines).write(tmp_path)
    assert AdvisorState.read(tmp_path).machines

    def never(*_: object) -> None:
        raise AssertionError("somebody was asked")

    front = PairReadiness(SimpleNamespace(root=tmp_path), SimpleNamespace(answered=never), never)
    assert front.known_difference() == ""


@pytest.mark.parametrize("empty", [False, True])
@pytest.mark.parametrize("drafts", [False, True])
def test_a_pair_set_up_before_there_was_a_choice_keeps_its_16_bits(
    boxes,  # noqa: F811
    drafts: bool,
    empty: bool,
) -> None:
    """An update: the state file does not name the weights, the pair runs on, and the switch is on now."""
    both_set_up(boxes, drafts, False)
    before = [running(box) for box in boxes]
    for box in boxes:
        path = box.root / "state.json"
        held = json.loads(path.read_text())
        assert "weights" not in held
        path.write_text(json.dumps(held | ({"weights": ""} if empty else {})))  # both are 16-bit
        choose(box, drafts, True)
    assert _verdicts(boxes) == (0, "ready", 0)
    assert ask(boxes)[0] == 200
    assert "--weights" not in started(boxes[0])[-1]
    said = boxes[0].run("status").stdout
    assert "weights: 16-bit\n" in said and f"{SWITCH} is on now" in said
    assert [running(box) for box in boxes] == before


@pytest.mark.parametrize("earlier", [False, True])
@pytest.mark.parametrize("half", [0, 1])
def test_a_setup_that_is_undone_brings_the_earlier_weights_back(
    boxes,  # noqa: F811
    half: int,
    earlier: bool,
) -> None:
    both_set_up(boxes, False, earlier)
    box = boxes[half]
    command, held = running(box), json.loads((box.root / "state.json").read_text())
    box.traits["short"] = True  # there is no memory for the drafts that the new setup has too
    box.write()
    choose(box, True, not earlier)
    code, said = set_up(box)
    assert code == 1 and "not enough free memory" in said.lower(), said
    assert "are as they were before" in said
    assert running(box) == command
    now = json.loads((box.root / "state.json").read_text())
    assert (now["draft"], now.get("weights")) == (held["draft"], held.get("weights"))
    assert _verdicts(boxes) == (0, "ready", 0)
    assert ask(boxes)[0] == 200


@pytest.mark.parametrize("half", [0, 1])
def test_an_engine_without_8bit_weights_is_refused_before_anything_changes(
    boxes,  # noqa: F811
    half: int,
) -> None:
    box = boxes[half]
    box.traits = {"no_weights": True}
    box.write()
    choose(box, False, True)
    code, said = set_up(box)
    assert code == 1
    assert "does not know --weights w8" in said and "Nothing was changed" in said
    assert f"{SWITCH} = false" in said
    assert not started(box) and not (box.root / "state.json").exists()
    assert not (box.root / "model" / "config.json").exists()  # nothing was fetched
    choose(box, False, False)
    assert set_up(box)[0] == 0  # it is asked only for what is switched on


def test_the_engine_judges_the_memory_of_half_0_with_the_weights_it_will_have(boxes) -> None:  # noqa: F811
    with_draft_layer(boxes)
    choose(boxes[0], True, True)
    code, said = set_up(boxes[0])
    assert code == 0, said
    (judged,) = started(boxes[0])
    assert judged[judged.index("--weights") + 1] == "w8" and "--draft" in judged


@pytest.mark.parametrize("drafts", [False, True])
def test_a_question_without_memory_says_so(boxes, drafts: bool) -> None:  # noqa: F811
    both_set_up(boxes, drafts, True)
    boxes[0].traits["short_plain"] = True
    boxes[0].write()
    whole, streamed = post_after_previous(boxes, False), post_after_previous(boxes, True)
    assert whole[:2] == (503, "application/json") and streamed == whole
    answer = json.loads(whole[2])
    assert answer["reason"] == "low_memory" and "not enough free memory" in answer["error"]
    assert (DRAFTS in answer["error"]) == drafts  # the way out names only what is on


@pytest.mark.parametrize(
    ("text", "answers"),
    [
        ("{\n", False),
        ('{"end": "stop"}\n', False),
        ("[7]\n", False),
        ('{"ids": null}\n', False),
        ('{"ids": {}}\n', False),
        ('{"ids": ["x"]}\n', False),
        ('{"ids": [true]}\n', False),
        ('{"ids": [-1]}\n', False),
        ('{"ids": [4294967296]}\n', False),
        ('{"ids": [1]}\n{"ids": [1]}\n', False),  # a second record
        ('2\n{"ids": [1]}\n', False),  # a token that is not in the record
        ('{"ids": [1]}', False),  # cut off before the end of its line
        ("", False),
        ('{"ids": []}\n', True),
        ('{"ids": [1]}\n', True),
    ],
)
def test_a_whole_answer_takes_the_records_that_a_stream_takes(
    boxes,  # noqa: F811
    text: str,
    answers: bool,
) -> None:
    both_set_up(boxes, False, True)
    says(boxes, text)
    assert post_after_previous(boxes, True)[2].endswith("data: [DONE]\n\n") == answers
    status, kind, body = post_after_previous(boxes, False)
    assert (status, kind) == (200 if answers else 503, "application/json"), body
    assert ("error" in json.loads(body)) == (not answers)
    boxes[0].write()
    assert post_after_previous(boxes, False)[0] == 200  # the one place is free again


def test_the_record_names_the_weights_only_when_they_are_8bit() -> None:
    plain = StageRecord(1, "b", "m", "0-23/24-44")
    assert json.loads(plain.to_json()).keys() == {"half", "build", "manifest", "split"}
    eight = StageRecord(1, "b", "m", "0-23/24-44", weights="w8")
    assert json.loads(eight.to_json())["weights"] == "w8"
    assert StageRecord.from_json(eight.to_json().encode()) == eight
    assert not plain.matches(eight) and not eight.matches(plain)
    half0 = StageRecord(0, "b", "m", "0-23/24-44")
    assert StageRecord.complete([half0, plain]) and not StageRecord.complete([half0, eight])
    for other in ("w4", "bf16", 8, None, ["w8"]):
        raw = json.dumps(json.loads(plain.to_json()) | {"weights": other})
        assert StageRecord.from_json(raw.encode()) is None


@pytest.mark.parametrize("weights", ["w4", "bf16", "w8 --force x", 8, True, None, ["w8"]])
def test_recorded_weights_that_are_no_form_are_a_damaged_record(
    tmp_path: Path, weights: object
) -> None:
    (tmp_path / "state.json").write_text(json.dumps({"peer": "box", "weights": weights}))
    assert AdvisorState.damaged(tmp_path)


@pytest.mark.parametrize("chain", [False, True])
def test_a_mac_never_has_8bit_weights_also_before_its_first_setup(
    tmp_path: Path, monkeypatch, chain: bool
) -> None:
    from dreamference.advisor.service import AdvisorService

    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.setattr(sys, "platform", "darwin")
    settings = tmp_path / "ragon.toml"
    on = "advisor_drafts = true\nadvisor_8bit_weights = true\n"
    settings.write_text(f"[features]\nadvisor_mac_chain = {str(chain).lower()}\n{on}")
    env = AdvisorCommand.default_env(str(settings))
    for each in filter(None, (env, env.chain)):
        assert (each.draft, each.weights) == (0, "")
        said: list[str] = []
        AdvisorService(each, said.append)._say_needed(AdvisorState(half=1))
        assert [line.split(" is on")[0] for line in said] == [DRAFTS, SWITCH]
    monkeypatch.setattr(advisor_env, "DRAFTS_ON", True)
    monkeypatch.setattr(advisor_env, "EIGHT_BIT_ON", True)
    settings.write_text("")
    env = AdvisorCommand.default_env(str(settings))
    assert (env.draft, env.weights) == (0, "")


def test_windows_has_no_8bit_switch_and_says_so(tmp_path: Path, monkeypatch) -> None:
    from dreamference.advisor.service import AdvisorService

    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    settings = tmp_path / "ragon.toml"
    settings.write_text("[features]\nadvisor_drafts = true\nadvisor_8bit_weights = true\n")
    env = AdvisorCommand.default_env(str(settings))
    assert (env.draft, env.weights) == (3, "w8")
    windows = env.__class__(**{**vars(env), "windows": True})
    assert (windows.draft, windows.weights) == (0, "")
    said: list[str] = []
    AdvisorService(windows, said.append)._say_not_here()
    assert [line.split(" is on")[0] for line in said] == [DRAFTS, SWITCH]
    windows.drafts = windows.eight_bit = None  # not named: nobody asked for them here
    monkeypatch.setattr(advisor_env, "DRAFTS_ON", True)
    monkeypatch.setattr(advisor_env, "EIGHT_BIT_ON", True)
    said.clear()
    AdvisorService(windows, said.append)._say_not_here()
    assert (windows.draft, windows.weights, said) == (0, "", [])
