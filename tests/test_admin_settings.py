"""Admin settings (row A42): safe ranges, help, the restart note, the raw view; no real machine."""

import copy
from pathlib import Path

import pytest

from dreamference.admin.catalogue import AdminRefusalError, load_catalogue, vet_action_inputs
from dreamference.config import AdminSettings
from dreamference.config.admin_settings import SECTIONS


def _section() -> dict:
    section = copy.deepcopy(load_catalogue())
    section["settingsFields"] = AdminSettings.settings_fields()
    return section


def _cases():
    for name, fields in SECTIONS.items():
        for field in fields:
            if field.kind == "bool":
                yield name, field, True, ["yes", 0]
            else:
                low, high = (int(n) for n in field.kind.removeprefix("int:").split(".."))
                yield name, field, low, [high + 1, low - 1, True, "3"]


def _values(name: str, field, value) -> dict:
    return {"section": name, "values": {field.name: value}}


@pytest.mark.parametrize(("name", "field", "good", "bad"), list(_cases()))
def test_the_catalogue_checker_refuses_every_out_of_range_value(name, field, good, bad):
    section = _section()
    vet_action_inputs("settings.set", _values(name, field, good), section=section)
    for value in bad:
        with pytest.raises(AdminRefusalError):
            vet_action_inputs("settings.set", _values(name, field, value), section=section)
        assert AdminSettings.why_not(field, value)


def test_set_refuses_out_of_range_and_writes_nothing(tmp_path: Path):
    path = tmp_path / "config.toml"
    assert AdminSettings.set("nightShift", {"bestOf": 10}, path)["error"]
    assert (
        AdminSettings.set("nightShift", {"autofillMax": 5, "bestOf": 0}, path)["field"] == "bestOf"
    )
    assert AdminSettings.set("server", {"nope": 1}, path)["field"] == "nope"
    assert AdminSettings.set("web", {"port": 1}, path)["error"]
    assert not path.exists()


def test_set_writes_and_tells_whether_a_restart_is_needed(tmp_path: Path):
    path = tmp_path / "config.toml"
    night = AdminSettings.set("nightShift", {"bestOf": 2}, path)
    assert night["restart"] is False
    server = AdminSettings.set("server", {"numSpeculativeTokens": 4}, path)
    assert server["restart"] is True
    got = AdminSettings.get("nightShift", path)
    assert {f["name"]: f["value"] for f in got["fields"]}["bestOf"] == 2
    assert {f["name"]: f["value"] for f in AdminSettings.get("server", path)["fields"]}[
        "numSpeculativeTokens"
    ] == 4


def test_get_gives_help_ranges_defaults_and_a_raw_view_without_secrets(tmp_path: Path):
    path = tmp_path / "config.toml"
    path.write_text('hf_token = "x"\nnum_scheduler_steps = 4\n', encoding="utf-8")
    got = AdminSettings.get("server", path)
    assert all(f["help"] and f["kind"] and "default" in f for f in got["fields"])
    assert "num_scheduler_steps = 4" in got["raw"] and "hf_token" not in got["raw"]
    assert AdminSettings.get("web", path)["note"]
    assert AdminSettings.get("bogus", path)["error"]


def test_settings_runner_applies_safe_values_and_reads_redacted_file(tmp_path, monkeypatch):
    from dreamference.admin.runner import AdminRunner
    from dreamference.config.config_path_resolver import ConfigPathResolver

    path = tmp_path / "config.toml"
    monkeypatch.setattr(ConfigPathResolver, "user_path", staticmethod(lambda: path))
    path.write_text('client_secret = "fixture-secret-value"\n', encoding="utf-8")
    inputs = {"section": "server", "values": {"numSpeculativeTokens": 4}}
    saved = AdminRunner.run({"action": "settings.set", "inputs": inputs}, airgapped=False)
    assert saved["ok"], (saved.get("refused"), saved.get("summary"))
    answer = AdminRunner.run(
        {"action": "settings.get", "inputs": {"section": "server"}}, airgapped=False
    )
    assert answer["ok"]
    assert {f["name"]: f["value"] for f in answer["fields"]["fields"]}["numSpeculativeTokens"] == 4
    assert "fixture-secret-value" not in str(answer)


@pytest.mark.parametrize(
    ("stored", "shown"),
    [
        ("", None),
        ('num_speculative_tokens = "8"\n', 8),
        ("num_speculative_tokens = true\n", 1),
        ("num_speculative_tokens = false\n", 0),
        ("num_speculative_tokens = 8.5\n", 8),
    ],
    ids=["recipe-default", "legacy-string", "legacy-true", "legacy-false", "legacy-fraction"],
)
def test_legacy_draft_depth_and_off_match_effective_launch(tmp_path, stored, shown):
    from dreamference.config import DreamferenceConfig

    path = tmp_path / "config.toml"
    path.write_text(stored, encoding="utf-8")
    fields = {f["name"]: f for f in AdminSettings.get("server", path)["fields"]}
    if stored:
        assert DreamferenceConfig(config_file=path).num_speculative_tokens == shown
    value = fields["numSpeculativeTokens"]["value"]
    # A Boolean equals its number in Python, and the form takes only a whole number.
    assert (type(value), value) == (type(shown), shown)


def test_a_depth_the_launch_refuses_does_not_break_the_settings_read(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text("num_speculative_tokens = inf\n", encoding="utf-8")
    fields = {f["name"]: f for f in AdminSettings.get("server", path)["fields"]}
    assert fields["numSpeculativeTokens"]["value"] == float("inf")


@pytest.mark.parametrize(
    ("model", "engine", "draft_model", "draft_flag"),
    [
        ("qwen3.8-27b-nvfp4-dflash2", "ragon", None, "--draft"),
        ("qwen3.8-27b-nvfp4-dflash2", "sglang", None, "--speculative-algorithm"),
        ("test-vllm-dflash", "vllm", "test-vllm-dflash-draft", "--speculative-config"),
    ],
    ids=["ragon", "sglang", "vllm-external-draft"],
)
@pytest.mark.usefixtures("airgap_off", "vllm_recipes")
def test_saved_zero_does_not_launch_a_recipe_drafter(
    tmp_path, monkeypatch, model, engine, draft_model, draft_flag
):
    from dreamference.config import DEFAULT_SPECULATIVE_TOKENS, DreamferenceConfig
    from dreamference.vllm_server import VLLMServerManager

    path = tmp_path / "config.toml"
    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_docker_available", lambda: True)
    launch = {"model": model, "engine": engine, "draft_model": draft_model}
    assert draft_flag in manager.build_launch_command(**launch)
    assert AdminSettings.set("server", {"numSpeculativeTokens": 0}, path)["restart"] is True
    config = DreamferenceConfig(config_file=path)
    assert config.num_speculative_tokens == 0
    command = manager.build_launch_command(
        **launch, num_speculative_tokens=config.num_speculative_tokens
    )
    assert draft_flag not in command
    # Back from zero: the default depth saved from the form starts exactly what an unset depth starts.
    unset = DreamferenceConfig(config_file=tmp_path / "absent.toml")
    AdminSettings.set("server", {"numSpeculativeTokens": DEFAULT_SPECULATIVE_TOKENS}, path)
    saved = DreamferenceConfig(config_file=path)
    commands = [
        manager.build_launch_command(**launch, num_speculative_tokens=c.num_speculative_tokens)
        for c in (unset, saved)
    ]
    assert draft_flag in commands[0]
    assert commands[0] == commands[1]


@pytest.mark.usefixtures("airgap_off", "vllm_recipes")
def test_blank_draft_depth_help_names_the_depth_the_launch_uses(tmp_path, monkeypatch):
    import json

    from dreamference.config import DreamferenceConfig
    from dreamference.vllm_server import VLLMServerManager

    path = tmp_path / "config.toml"
    fields = {f["name"]: f for f in AdminSettings.get("server", path)["fields"]}
    assert fields["numSpeculativeTokens"]["value"] is None
    unset = DreamferenceConfig(config_file=path).num_speculative_tokens
    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_docker_available", lambda: True)

    def depth(draft_model):
        command = manager.build_launch_command(
            model="test-vllm-dflash",
            engine="vllm",
            draft_model=draft_model,
            num_speculative_tokens=unset,
        )
        drafter = json.loads(command[command.index("--speculative-config") + 1])
        return drafter["num_speculative_tokens"]

    explicit, recipe = depth("test-vllm-dflash-draft"), depth(None)
    assert explicit != recipe
    words = fields["numSpeculativeTokens"]["help"]
    assert f"Blank gives an explicit vLLM drafter a depth of {explicit}." in words
    assert "Without an explicit vLLM drafter, the launch recipe sets the depth." in words


def test_the_scheduler_steps_setting_is_refused_because_no_engine_takes_it(tmp_path: Path):
    path = tmp_path / "config.toml"
    answer = AdminSettings.set("server", {"numSchedulerSteps": 4}, path)
    assert "No engine Ragon starts takes a scheduler-step count" in answer["error"]
    assert not path.exists()
    offered = [f["name"] for f in AdminSettings.get("server", path)["fields"]]
    assert "numSchedulerSteps" not in offered
