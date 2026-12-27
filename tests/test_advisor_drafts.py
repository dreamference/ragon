"""`[features] advisor_drafts`: both halves of the pair draft, or neither, and never silently without."""

import json
import sys
from pathlib import Path

import pytest
from advisor_box import NODES, AdvisorBox
from test_advisor_real import _chat, needs_proc
from test_advisor_two_boxes import _verdicts, boxes  # noqa: F401  (a fixture)

from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState

pytestmark = needs_proc

DRAFT = ["--draft", "3"]
SWITCH = "[features] advisor_drafts"


def switch(box: AdvisorBox, on: bool) -> None:
    (box.home / "ragon.toml").write_text(f"[features]\nadvisor_drafts = {str(on).lower()}\n")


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


def stage_command(box: AdvisorBox) -> list[str]:
    """The stage command of a half as it was before the switch existed."""
    link, half0 = str(box.ports["link"]), box.half == 0
    return [
        "ragon-glm53-pair", "--ckpt", str(box.root / "model"), "--stage", str(box.half),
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


@pytest.mark.parametrize("setting", ["", "[features]\nadvisor_drafts = false\n"])
def test_without_the_switch_both_halves_run_the_command_of_before(boxes, setting: str) -> None:  # noqa: F811
    for box in (boxes[1], boxes[0]):
        (box.home / "ragon.toml").write_text(setting)
        box.setup()
    assert running(boxes[1]) == [str(boxes[1].program), *stage_command(boxes[1])[1:]]
    assert running(boxes[0]) == front_command(boxes[0], stage_command(boxes[0]))
    assert _verdicts(boxes) == (0, "ready", 0)
    assert "drafts: off\n" in boxes[0].run("status").stdout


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
    switch(boxes[1 - on], True)
    assert set_up(boxes[1 - on])[0] == 0
    assert _verdicts(boxes) == (0, "ready", 0)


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


def test_half_0_refuses_a_question_when_drafts_do_not_fit_and_says_what_to_do(boxes) -> None:  # noqa: F811
    drafting(boxes)
    boxes[0].traits["short"] = True
    boxes[0].write()
    for box in (boxes[1], boxes[0]):
        box.setup()
    code, answer = ask(boxes)
    assert code == 503
    assert f"{SWITCH} = false" in answer["error"]
    assert all("--draft" in command for command in started(boxes[0]))  # not tried without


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
    env = AdvisorCommand.default_env(str(settings))
    assert env.draft == 3
    assert env.chain is not None and env.chain.draft == 0
    monkeypatch.setattr(sys, "platform", "win32")
    assert env.__class__(**{**vars(env), "windows": True}).draft == 0
