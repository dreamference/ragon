"""The conformance command for a real node, against the real gate and an engine that acts its part.

`scripts/claude_conformance_node.py` runs as its own process and knows the gate only by its address.
"""

import copy
import hashlib
import importlib.util
import json
import math
import os
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tests" / name) for name in ("fixtures", "claude_api")]
import picture_recipe  # noqa: E402
import public_table  # noqa: E402
from recorded_engine import chunks, completion  # noqa: E402
from test_model_gate_claude import KEY as SUITES_KEY  # noqa: E402
from test_model_gate_claude import Gate  # noqa: E402

import conformance  # noqa: E402
from dreamference.hardware.metal_recipes import MetalRecipes  # noqa: E402
from dreamference.vllm_server import model_gate_claude, model_gate_claude_route  # noqa: E402
from dreamference.vllm_server.model_gate_claude_images import ModelGateClaudeImages  # noqa: E402
from dreamference.vllm_server.model_gate_claude_route import ModelGateClaudeRoute  # noqa: E402
from dreamference.vllm_server.model_gate_service import ModelGateService  # noqa: E402
from dreamference.vllm_server.model_gate_tls import CA_CERT, STAGED_DIR, ModelGateTls  # noqa: E402

KEY = "sk-ragon-of-this-node"  # a real node does not know the suite's own
COMMAND = ROOT / "scripts" / "claude_conformance_node.py"
NO_IMAGES = "no pictures by recipe, and the node refuses them as it should"


def act(body, stops=True, count=0):
    """What a real model answers: it calls a forced tool, stops where it is told, thinks if asked."""
    message, more = {"content": "pong"}, {}
    finish, spent = "stop", 3
    if isinstance(body.get("tool_choice"), dict):
        function = {"name": "weather", "arguments": '{"city": "Oslo"}'}
        call = {"index": 0, "id": "c", "type": "function", "function": function}
        message, finish = {"content": "", "tool_calls": [call]}, "tool_calls"
    elif "7" in (body.get("stop") or ()) and stops:
        message, more = {"content": "1 2 3 4 5 6 "}, {"matched_stop": "7"}
    elif (body.get("max_tokens") or 99) <= 8:
        finish, spent = "length", body["max_tokens"]
    if (body.get("chat_template_kwargs") or {}).get("enable_thinking"):
        message["reasoning_content"] = "17 * 23"
    usage = {"prompt_tokens": len(json.dumps(body["messages"]).split()) + count}
    usage |= {"completion_tokens": spent, "prompt_tokens_details": {"cached_tokens": 0}}
    made = chunks if body.get("stream") else completion
    return made(message, finish=finish, usage=usage, **more)


@pytest.fixture
def gate(tmp_path, monkeypatch):
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: None))
    made = ModelGateTls.ensure(tmp_path / "tls", ["localhost", "127.0.0.1"])
    (tmp_path / "gate").mkdir()
    assert ModelGateTls.stage(made, tmp_path / "gate")
    running = Gate(tmp_path / "gate", tls_dir=str(tmp_path / "gate" / STAGED_DIR))
    known = running.service.auth.cache
    names = [hashlib.sha256(key.encode()).hexdigest() for key in (KEY, SUITES_KEY)]
    known[names[0]] = known[names[1]]
    for wrong in (names[1], hashlib.sha256(conformance.WRONG_KEY.encode()).hexdigest()):
        known[wrong] = (math.inf, None)
    running.engine.server.chat = act
    yield running
    running.stop()


def command(port, *args, key=KEY, scheme="http"):
    """The command against a gate; its exit code and all it printed."""
    done = subprocess.run(
        [
            sys.executable,
            str(COMMAND),
            "--url",
            f"{scheme}://127.0.0.1:{port}",
            "--counts",
            "5",
            *args,
        ],
        env={**os.environ, "RAGON_API_KEY": key},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert key not in done.stdout + done.stderr
    return done.returncode, done.stdout + done.stderr


def stand_on(monkeypatch, system, machine):
    """Has the gate run on a system, by the names Python has for it there."""
    names = SimpleNamespace(system=lambda: system, machine=lambda: machine)
    monkeypatch.setattr(model_gate_claude_route, "platform", names)


def test_a_node_that_does_what_the_table_says_passes(gate, tmp_path, monkeypatch):
    looked_up = []

    async def resolve(cls, host, port):
        looked_up.append(host)
        raise OSError("no name server in a test")

    monkeypatch.setattr(ModelGateClaudeImages, "resolve", classmethod(resolve))
    before = sorted(path.name for path in gate.state.rglob("*"))
    path = tmp_path / "dgx-spark.json"
    code, said = command(
        gate.port, "--out", str(path), "--platform", "dgx-spark", "--counts", "100"
    )
    assert code == 0, said
    report = json.loads(path.read_text())
    observed = ("HTTP", "header", "x-api-key")
    unseen = ("HTTP", "error-type", "overloaded_error")
    fields = public_table.fields_file(
        {observed: "Works", unseen: "Works"}, public_table.native_proof(tmp_path)
    ).splitlines()
    assert fields == [
        "where\tkind\tname\tstatus\tproven",
        "HTTP\theader\tx-api-key\tWorks\tdgx-spark",
        "HTTP\terror-type\toverloaded_error\tWorks\t-",
    ]
    for changed in ({"inventory_sha256": ""}, {"rows": {"disagree": 1}}, {"checks": {}}):
        path.write_text(json.dumps(report | changed))
        with pytest.raises(ValueError, match="native conformance run"):
            public_table.native_proof(tmp_path)
    rows = report["rows"]
    assert sum(rows.values()) == len(conformance.load_rows())
    assert "disagree" not in rows and report["disagreements"] == []
    assert rows["agree"] > 20 * rows["not seen here"] > 0, "most rows are seen from outside"
    assert len(report["checks"]) == 6 and not any(report["checks"].values())
    assert "not seen here" in said, "what was not seen is said"
    assert looked_up == [], "no image is fetched from the web"
    assert "the node would fetch an image from the web" in said
    after = {path.name for path in gate.state.rglob("*")} - set(before)
    assert after <= {"claude-thinking-keys.json"}, "the command writes nothing on the node"


def test_a_node_without_image_input_that_refuses_images_passes(gate, tmp_path, monkeypatch):
    stand_on(monkeypatch, "Darwin", "arm64")
    gate.engine.server.vision = False
    path = tmp_path / "macos.json"
    small_mac = ("--platform", "macos", "--memory-gb", "36")  # its recipe has no image input
    code, said = command(gate.port, "--out", str(path), *small_mac)
    assert code == 0, said
    report = json.loads(path.read_text())
    assert "disagree" not in report["rows"] and report["disagreements"] == []
    assert sum(report["rows"].values()) == len(conformance.load_rows())
    assert report["not seen here"][NO_IMAGES] > 300, "the rows are counted, with their reason"
    assert NO_IMAGES in said
    # A refused image is no proof that the platform takes one.
    seen = {tuple(key) for key in report["observed_fields"]}
    for field, proven in (
        ("messages.<AssistantMessageParam>.content.<TextBlockParam>", True),
        ("messages.<UserMessageParam>.content.<ImageBlockParam>", False),
    ):
        assert (("POST /v1/messages", "body", field) in seen) is proven, field


def test_a_platform_that_has_image_input_fails_without_it(gate, tmp_path):
    gate.engine.server.vision = False
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "dgx-spark")
    assert code == 1
    assert "does not take images" in said and " 0 disagree" not in said


def test_a_mac_that_takes_images_fails_since_its_recipe_is_text_only(gate, tmp_path):
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "macos")
    assert code == 1, said
    assert "The recipe takes no images, but the node says its model takes them." in said


def test_a_run_that_names_no_platform_asks_for_images(gate):
    gate.engine.server.vision = False
    code, said = command(gate.port)
    assert code == 1, said
    assert "does not take images" in said and " 0 disagree" not in said


def test_the_recipe_says_which_platform_takes_images(monkeypatch):
    asked = {platform: picture_recipe.takes_images(platform) for platform in public_table.PLATFORMS}
    without = {platform for platform, images in asked.items() if not images}
    # The HIP build has no vision tower; a Mac takes pictures only when its owner turns them on.
    assert without == {"linux-amd", "windows-amd", "macos"}
    sizes = (16, 36, 48, 128)
    assert not any(picture_recipe.takes_images("macos", memory) for memory in sizes)
    # Once a size's recipe takes images, the answer follows that Mac's memory.
    export = copy.deepcopy(MetalRecipes.export())
    for recipe in export["recipes"]:
        recipe["vision"] = recipe["memory_gb"] >= 48
    monkeypatch.setattr(MetalRecipes, "export", classmethod(lambda cls: export))
    macs = {memory: picture_recipe.takes_images("macos", memory) for memory in sizes}
    assert macs == {16: False, 36: False, 48: True, 128: True}


@pytest.mark.parametrize(
    ("platform", "system", "machine"),
    [("linux-amd", "Linux", "x86_64"), ("windows-amd", "Windows", "AMD64")],
)
def test_a_recipe_without_images_is_named_in_the_receipt(
    gate, tmp_path, monkeypatch, platform, system, machine
):
    stand_on(monkeypatch, system, machine)
    gate.engine.server.vision = False
    path = tmp_path / f"{platform}.json"
    code, said = command(gate.port, "--out", str(path), "--platform", platform)
    assert code == 0, said
    assert "no pictures by recipe" in said
    images = json.loads(path.read_text())["images"]
    assert images == {"recipe": False, "node": False, "memory_gb": None}


@pytest.mark.parametrize(
    ("platform", "system", "machine"),
    [
        ("windows-amd", "Linux", "x86_64"),
        ("linux-amd", "Windows", "AMD64"),
        ("linux-amd", "Linux", "aarch64"),
        ("macos", "Linux", "x86_64"),
    ],
)
def test_a_refusal_that_names_another_platform_fails(
    gate, tmp_path, monkeypatch, platform, system, machine
):
    stand_on(monkeypatch, system, machine)
    gate.engine.server.vision = False
    small = ("--memory-gb", "36") if platform == "macos" else ()
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", platform, *small)
    assert code == 1, said
    assert f"serves on {system} {machine} does not take images" in said
    assert " 0 disagree" not in said


@pytest.mark.parametrize("status", [404, 500])
def test_a_failed_answer_about_the_model_says_nothing_about_images(
    gate, tmp_path, monkeypatch, status
):
    stand_on(monkeypatch, "Linux", "x86_64")
    gate.engine.server.vision = False
    gate.engine.server.info_status = status  # its body still has the boolean
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "linux-amd")
    assert code == 1, said
    assert "does not say whether its model takes images" in said


@pytest.mark.parametrize("value", ["yes", "false", 1, [True]], ids=repr)
def test_a_model_list_whose_capability_is_no_boolean_fails(gate, tmp_path, monkeypatch, value):
    whole = model_gate_claude.ModelGateClaude.model_info.__func__

    def model_info(cls, *args):
        info = whole(cls, *args)
        info["capabilities"]["image_input"] = {"supported": value}
        return info

    monkeypatch.setattr(model_gate_claude.ModelGateClaude, "model_info", classmethod(model_info))
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "dgx-spark")
    assert code == 1, said
    assert "does not say whether its model takes images" in said
    assert "capabilities.image_input.supported: " in said and "seen: malformed" in said


@pytest.mark.parametrize("data", [None, "no"], ids=["missing", "malformed"])
def test_a_node_that_does_not_say_whether_it_takes_images_fails(gate, tmp_path, data):
    gate.engine.server.vision = data
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "linux-amd")
    assert code == 1, said
    assert "does not say whether its model takes images" in said


def test_a_node_that_takes_images_against_its_recipe_fails(gate, tmp_path):
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "linux-amd")
    assert code == 1, said
    assert "The recipe takes no images, but the node says its model takes them." in said


@pytest.mark.parametrize(
    "images",
    [
        None,
        {"recipe": False, "node": False, "memory_gb": 128},
        {"recipe": True, "node": False, "memory_gb": 128},
        {"recipe": True, "node": None, "memory_gb": 128},
        {"recipe": True, "node": True, "memory_gb": "36"},
    ],
)
def test_a_receipt_that_does_not_fit_the_recipe_is_no_proof(tmp_path, images):
    names = ("a text answer", "a forced tool gets a fitting input")
    names += ("the token limit is kept and reported", "a stop sequence is reported")
    names += ("a thinking block verifies on its way back",)
    names += ("the token count is the engine's (100 prompts)",)
    report = {
        "platform": "dgx-spark",
        "inventory_sha256": public_table.inventory_digest(),
        "rows": {"agree": len(conformance.load_rows())},
        "disagreements": [],
        "observed_fields": [["HTTP", "header", "x-api-key"]],
        "checks": dict.fromkeys(names, ""),
    }
    good = report | {"images": {"recipe": True, "node": True, "memory_gb": 128}}
    (tmp_path / "dgx-spark.json").write_text(json.dumps(good))
    assert public_table.native_proof(tmp_path) == {("HTTP", "header", "x-api-key"): ["dgx-spark"]}
    (tmp_path / "dgx-spark.json").write_text(
        json.dumps(report if images is None else report | {"images": images})
    )
    with pytest.raises(ValueError, match="native conformance run"):
        public_table.native_proof(tmp_path)


def test_a_node_that_refuses_the_images_it_says_it_takes_fails(gate, monkeypatch):
    async def sees(self, *, silent=None):
        return silent is None  # the model list asks without it, a request with it

    monkeypatch.setattr(ModelGateClaudeRoute, "sees_images", sees)
    code, said = command(gate.port)
    assert code == 1
    assert "does not take images" in said and " 0 disagree" not in said


def test_a_node_that_takes_the_images_it_says_it_does_not_take_fails(gate, monkeypatch, tmp_path):
    gate.engine.server.vision = False
    stand_on(monkeypatch, "Linux", "x86_64")
    shows = classmethod(lambda cls, chat: False)
    monkeypatch.setattr(model_gate_claude.ModelGateClaude, "shows_images", shows)
    code, said = command(gate.port, "--out", str(tmp_path / "x"), "--platform", "linux-amd")
    assert code == 1
    assert "though its recipe takes no images" in said


def test_a_model_that_does_not_do_as_asked_fails(gate):
    gate.engine.server.chat = lambda body: act(body, stops=False, count=1)
    code, said = command(gate.port)
    assert code == 1
    assert "FAIL: a stop sequence is reported" in said
    assert "FAIL: the token count is the engine's (5 prompts): 5 of 5 differ" in said
    assert "ok: a forced tool gets a fitting input" in said and " 0 disagree" in said


def test_a_node_that_ignores_a_field_in_silence_fails(gate, monkeypatch):
    monkeypatch.setattr(model_gate_claude.ClaudeNotes, "ignore", lambda self, name: None)
    code, said = command(gate.port)
    assert code == 1
    assert "expected ignored" in said and " 0 disagree" not in said


def test_a_field_that_goes_missing_in_every_answer_fails(gate, monkeypatch):
    whole = model_gate_claude.ModelGateClaude.usage.__func__
    monkeypatch.setattr(
        model_gate_claude.ModelGateClaude,
        "usage",
        classmethod(
            lambda cls, usage: {
                name: value
                for name, value in whole(cls, usage).items()
                if name != "output_tokens_details"
            }
        ),
    )
    code, said = command(gate.port)
    assert code == 1
    assert "usage.output_tokens_details: " in said


def test_a_run_that_cannot_start_says_why_in_one_line(gate, tmp_path):
    # Over HTTPS the key is only sent once the certificate fits the CA the node handed out.
    code, said = command(gate.port, key="sk-ragon-wrong", scheme="https")
    assert (code, said) == (2, "The node refuses the key.\n")
    gate.switch(False)
    code, said = command(gate.port)
    assert (code, said.count("\n")) == (2, 1) and "claude_api" in said
    other = ModelGateTls.ensure(tmp_path / "other", ["localhost"])
    code, said = command(gate.port, "--ca", str(other / CA_CERT), scheme="https")
    assert (code, said.count("\n")) == (2, 1) and "certificate verify failed" in said
    code, said = command(1)
    assert (code, said.count("\n")) == (2, 1) and "does not answer" in said
    code, said = command(1, "--url", "http://192.0.2.1:8000")
    assert (code, said.count("\n")) == (2, 1) and "https" in said


def test_the_command_finds_each_rows_rule_without_asking_every_rule(monkeypatch):
    spec = importlib.util.spec_from_file_location("conformance_command", COMMAND)
    script = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(script)
    rows, rules = conformance.load_rows()[::50], conformance.load_rules()
    wanted = {
        (row.place, row.kind, row.plain, row.target): next(
            (rule for rule in rules if rule.match(row)), None
        )
        for row in rows
    }
    compared, used = [], {}

    def fullmatch(pattern, text):
        compared.append(pattern)
        return re.fullmatch(pattern, text)

    def verdict(rule, row):
        used[row.place, row.kind, row.plain, row.target] = rule
        return script.UNSEEN

    suite = SimpleNamespace(
        verdict=verdict, checks=lambda counts: {}, images_problem=str, reasons={}, sent=0, model=""
    )
    monkeypatch.setattr(conformance, "load_rows", lambda: rows)
    monkeypatch.setattr(conformance, "re", SimpleNamespace(**{**vars(re), "fullmatch": fullmatch}))
    script.run(suite, 0)
    assert used == wanted
    assert len(compared) < len(rows) * len(rules) / 2
