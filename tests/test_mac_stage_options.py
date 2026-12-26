"""The node's commands for an advisor on three Macs fit the engine's program, `ragon-mac-stage` (tracker #3063).

Every case is judged by the agreed list (`mac_stage_options`, which the stand-in stages use too) and by the
engine's program itself where one is at hand: on the PATH, or named in RAGON_MAC_STAGE_PROGRAM (the engine's
CPU test build `ragon-mac-stage-chain-cli` serves on Linux). With its switch off the program opens nothing: it
refuses wrong options with 64 and leaves with 75 when it takes them.
"""

import os
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path

import mac_stage_options as options
import pytest

from dreamference.advisor import ProcessAdvisorEngine
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_layout import MAC_CHAIN

PROGRAM = os.environ.get("RAGON_MAC_STAGE_PROGRAM") or shutil.which(MAC_CHAIN.program)
Judge = Callable[[list[str]], bool]


def _by_the_program(words: list[str]) -> bool:
    assert PROGRAM is not None
    env = {k: v for k, v in os.environ.items() if k != options.AGREED["switch"]}
    done = subprocess.run(
        [PROGRAM, *words], env=env, capture_output=True, text=True, timeout=30, check=False
    )
    assert done.returncode in (options.USAGE_EXIT, options.OFF_EXIT), (words, done)
    return done.returncode == options.OFF_EXIT


@pytest.fixture(
    params=[
        pytest.param(lambda words: not options.refusal(words), id="agreed"),
        pytest.param(
            _by_the_program,
            id="program",
            marks=pytest.mark.skipif(
                PROGRAM is None,
                reason="no ragon-mac-stage here; name one in RAGON_MAC_STAGE_PROGRAM",
            ),
        ),
    ]
)
def taken(request) -> Judge:
    """Whether a command's options are taken."""
    return request.param


@pytest.fixture
def commands(tmp_path: Path) -> dict[str, list[str]]:
    """The options of every command that the node starts, as its own code makes them."""
    for name in ("link.key", "link.peers", "link.next"):
        (tmp_path / name).write_text("key")
    engine = ProcessAdvisorEngine(tmp_path, lambda: "10.0.0.9")
    engine.layout = MAC_CHAIN
    made = {f"stage {stage}": engine.argv(tmp_path, stage) for stage in range(MAC_CHAIN.stages)}
    start, prompts = made.pop("stage 0"), tmp_path / "prompts.jsonl"

    def answered(argv: list[str], **_: object) -> "subprocess.CompletedProcess[bytes]":
        made["whole answer"] = argv
        Path(argv[-1]).write_text('{"ids": [1]}\n')
        return subprocess.CompletedProcess(argv, 0)

    generator = StageGenerator(start, tmp_path, run=answered, decode=lambda *_: "")
    generator.complete([], 64)
    made["streamed answer"] = generator._command(prompts, [], 64)
    for effort in ("low", "high"):  # what scripts/advisor_answer_gate.py runs
        asking = StageGenerator.asking(tmp_path, prompts, effort, 2048)
        made[f"gate {effort}"] = [*start, *asking, "--out", str(tmp_path / "out.jsonl")]
    return {name: argv[1:] for name, argv in made.items()}


def test_every_command_of_the_node_is_taken(commands, taken: Judge) -> None:
    assert len(commands) == 6
    assert {name: taken(words) for name, words in commands.items()} == dict.fromkeys(commands, True)


@pytest.mark.parametrize(
    ("name", "change"),
    [
        ("stage 1", {"--layers": "0-15"}),
        ("stage 2", {"--layers": "32-44"}),
        ("stage 2", {"--stage-cuts": "24"}),
        ("stage 2", {"--stage-cuts": "16,33"}),
        ("stage 2", {"--peer": "10.0.0.9:7611"}),
        ("stage 2", {"--next-link-peers": "k"}),
        ("stage 2", {"--out": "o"}),
        ("stage 2", {"--draft": "4"}),
        ("stage 2", {"--listen": "none"}),
        ("stage 2", {"--stage": "3"}),
        ("stage 1", {"--next-link-peers": None}),
        ("stage 1", {"--prompts": "p"}),
        ("stage 1", {"--up-wait": "0"}),
        ("whole answer", {"--listen": "7611"}),
        ("whole answer", {"--link-key": None}),
        ("whole answer", {"--link-peers": ""}),
        ("whole answer", {"--prompts": None}),
        ("whole answer", {"--tokenizer": None}),
        ("whole answer", {"--tokens": "1,2"}),
        ("whole answer", {"--efforts": "max"}),
        ("whole answer", {"--max-new": "0"}),
        ("whole answer", {"--weights": "w8"}),
    ],
)
def test_a_command_that_does_not_fit_is_refused(commands, taken: Judge, name, change) -> None:
    words = commands[name]
    given = dict(zip(words[::2], words[1::2], strict=True)) | change
    wrong = [word for item in given.items() if item[1] is not None for word in item]
    assert taken(words) and not taken(wrong)


def test_a_word_given_twice_or_without_a_value_is_refused(commands, taken: Judge) -> None:
    words = commands["stage 2"]
    assert not taken([*words, "--listen", "7611"]) and not taken([*words, "--up-wait"])


def test_prompts_as_token_ids_are_taken_too(commands, taken: Judge) -> None:
    """The engine's own way to ask; the node does not use it."""
    words = commands["whole answer"]
    start = words[: words.index("--prompts")]
    assert taken([*start, "--tokens", "1,2;3", "--max-new", "4"])
    assert not taken([*start, "--tokens", "1,2;3"])
