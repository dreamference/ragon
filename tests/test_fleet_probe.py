"""Unit tests for the read-only fleet state probe."""

import shlex

from dreamference.node.fleet_probe import BASE_SCRIPT, FleetProbe


def _ready() -> dict[str, str]:
    return {
        "docker_group": "1",
        "linger": "1",
        "avahi_file": "1",
        "sandbox_profile": "1",
        "telemetry": "disabled",
    }


def test_script_starts_with_base_and_ends_with_newline():
    script = FleetProbe.script([], [])
    assert script == BASE_SCRIPT.strip() + "\n"


def test_script_appends_a_check_per_folder_and_image():
    script = FleetProbe.script(["models--org--name"], ["example.invalid/img:1"])
    assert "v model:models--org--name 1" in script
    assert "v model:models--org--name 0" in script
    assert "v image:example.invalid/img:1 1" in script
    assert script.count("docker image inspect") == 2


def test_script_quotes_hostile_names():
    name = "a b; echo x"
    script = FleetProbe.script([name], [name])
    assert shlex.quote(name) in script
    assert f'\n[ -d "$hub"/{shlex.quote(name)}/snapshots ]' in script


def test_parse_reads_key_value_lines():
    state = FleetProbe.parse("dgx=1\nhostname= node-a \nmodel:x=0\n")
    assert state == {"dgx": "1", "hostname": "node-a", "model:x": "0"}


def test_parse_skips_noise_and_keeps_empty_values():
    out = "no separator\n=orphan\nbad key=1\ngpu=\nnode_id=a=b\n"
    assert FleetProbe.parse(out) == {"gpu": "", "node_id": "a=b"}


def test_parse_empty_output():
    assert FleetProbe.parse("") == {}


def test_is_gb10_by_release_file_or_gpu_name():
    assert FleetProbe.is_gb10({"dgx": "1"})
    assert FleetProbe.is_gb10({"dgx": "0", "gpu": "NVIDIA GB10"})
    assert not FleetProbe.is_gb10({"dgx": "0", "gpu": "other"})
    assert not FleetProbe.is_gb10({})


def test_is_strix_halo():
    assert FleetProbe.is_strix_halo({"strix": "1"})
    assert not FleetProbe.is_strix_halo({"strix": "0"})
    assert not FleetProbe.is_strix_halo({})


def test_missing_models_and_images():
    state = {"model:a": "1", "model:b": "0", "image:i": "1"}
    assert FleetProbe.missing_models(state, ["a", "b", "c"]) == ["b", "c"]
    assert FleetProbe.missing_images(state, ["i", "j"]) == ["j"]
    assert FleetProbe.missing_models(state, []) == []


def test_prepared_when_everything_is_in_place():
    assert FleetProbe.prepared(_ready())


def test_prepared_false_when_a_step_is_missing():
    for key in ("docker_group", "linger", "avahi_file"):
        assert not FleetProbe.prepared({**_ready(), key: "0"})
    assert not FleetProbe.prepared({})


def test_prepared_sandbox_profile_only_needed_when_userns_restricted():
    state = {**_ready(), "sandbox_profile": "0"}
    assert FleetProbe.prepared({**state, "userns_restricted": "0"})
    assert not FleetProbe.prepared({**state, "userns_restricted": "1"})


def test_prepared_false_while_telemetry_is_enabled():
    for value in ("enabled", "static", "enabled-runtime"):
        assert not FleetProbe.prepared({**_ready(), "telemetry": value})
