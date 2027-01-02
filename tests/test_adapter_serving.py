"""Serving adapters: the recipe's flags, the runtime patch, the gate's list, the gate's rules.

specs/DREAMFERENCE_RAGON_ADAPTERS.md §16 (Gate, Recipe). No docker, no engine: the image's file
comes from a replaced `docker` call, and the engine behind the gate is a stand-in on a scratch port.
"""

import argparse
import asyncio
import concurrent.futures
import contextlib
import errno
import gc
import hashlib
import http.client
import itertools
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import threading
import time
import types
import urllib.error
import urllib.request
import warnings
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import ClassVar, Final

import pytest
from test_model_gate import _quiet_start, stop_gate

from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.cli.adapter_command import AdapterCommand
from dreamference.config import file_lock
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_SGLANG,
    QWEN38_LORA_RECIPE,
    ModelMatrixRegistry,
)
from dreamference.vllm_server import adapter_serving, model_gate_service
from dreamference.vllm_server import model_gate_compat as gate_compat
from dreamference.vllm_server.adapter_generations import AdapterGenerations
from dreamference.vllm_server.adapter_intents import AdapterIntents
from dreamference.vllm_server.adapter_lists import AdapterLists
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_adapters import (
    KEY_FILE,
    LIST_FILE,
    REFUSED_PATHS,
    ModelGateAdapters,
)
from dreamference.vllm_server.model_gate_auth import ModelGateAuth
from dreamference.vllm_server.model_gate_service import (
    BODY_LIMIT,
    READ_ONLY_PATHS,
    ModelGateService,
)
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

BASE = "RadixArk/Qwen3.8-27B-NVFP4"
# Adapters are served by SGLang alone for now (ragon-serve is the default engine since 0.9.0).
SGLANG = ENGINE_SGLANG
MINIMA = "qwen3.8-27b-minima-nvfp4-dflash2"
COMMIT = "2" * 40


def flat(text):
    """Text without its white space: the console breaks a line at its width, in a word as well."""
    return "".join(text.split())


def gate_list(port=8000):
    """The list of the gate on a port."""
    return AdapterServing.list_path(port)


def in_the_hub(answer):
    """A start that was not refused, and has the hub for its library if it has one."""
    return not answer.refused and answer.library is None


@pytest.fixture(autouse=True)
def _docker_is_present(monkeypatch):
    """The launch line is asserted, never run: a build host without docker gives the same answer."""
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)


def install(name="rust", base_revision=None, files=None, commit=COMMIT):
    """An installed adapter whose files exist in the test's hub cache."""
    snapshot = f"models--dreamference--ragon-{name}/snapshots/{commit}"
    folder = ModelDownloader.get_hf_cache_dir() / snapshot
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "adapter_model.safetensors").write_bytes(b"x" * (3 << 20))
    (folder / "manifest.json").write_bytes(b"{}")
    (folder / "manifest.json.sig").write_bytes(b"stands for one")
    digest = "sha256:" + hashlib.sha256(b"x" * (3 << 20)).hexdigest()
    entry = {
        "name": name,
        "version": "1.0.0",
        "display_name": name.title(),
        "description": "d",
        "trust": "dreamference",
        "repo": f"dreamference/ragon-{name}",
        "commit": commit,
        "snapshot": snapshot,
        "manifest_sha256": "sha256:" + "0" * 64,
        "base_repo": BASE,
        "base_revision": base_revision
        or ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS)["revision"],
        "files": files or {"adapter_model.safetensors": digest},
    }
    AdapterStore.put(entry)
    return entry


@pytest.fixture
def verified(monkeypatch):
    """Every installed adapter passes its check (the checks have their own tests)."""
    AdapterServing.checked.clear()
    monkeypatch.setattr(
        "dreamference.hardware.adapter_installer.AdapterInstaller.verify",
        classmethod(lambda cls, entry, base: None),
    )


def memory_cap(cmd):
    return int(
        next(a for a in cmd if a.startswith("--memory=")).removeprefix("--memory=").rstrip("g")
    )


def flag(cmd, name):
    return cmd[cmd.index(name) + 1]


# -- the recipe ----------------------------------------------------------------------------------


def test_without_an_installed_adapter_the_launch_line_is_unchanged(verified):
    mgr = VLLMServerManager()
    assert "--enable-lora" not in mgr.build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True
    )


def test_an_installed_adapter_turns_on_the_recipes_lora_flags_behind_the_gate(
    verified, monkeypatch
):
    # A GB10's memory: on a smaller host (a CI runner) the cap is clamped by the host reserve with
    # and without the adapters, and their extra gigabyte cannot show.
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry

    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=True,
                gpu_name="NVIDIA GB10",
                driver_version="0",
                arch="aarch64",
                total_unified_memory_gb=128.0,
                available_memory_gb=128.0,
                used_memory_gb=0.0,
                vram_gb=0.0,
            )
        ),
    )
    install()
    mgr = VLLMServerManager()
    plain = mgr.build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True, serve_adapters=False
    )
    cmd = mgr.build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True)
    assert flag(cmd, "--max-lora-rank") == str(QWEN38_LORA_RECIPE["max_lora_rank"]) == "16"
    assert (flag(cmd, "--max-loras-per-batch"), flag(cmd, "--max-loaded-loras")) == ("4", "8")
    assert "--lora-strict-loading" in cmd and "--lora-target-modules" not in cmd
    assert flag(cmd, "--lora-paths") == (
        f"rust=/root/.cache/huggingface/hub/models--dreamference--ragon-rust/snapshots/{COMMIT}"
    )
    assert flag(cmd, "--api-key") == AdapterServing.engine_key()
    if os.name != "nt":
        assert (AdapterServing.gate_dir() / KEY_FILE).stat().st_mode & 0o777 == 0o600
    image = next(a for a in cmd if a.startswith("lmsysorg/sglang@sha256:"))
    (mount,) = [
        argument
        for argument in cmd[: cmd.index(image)]
        if argument.endswith(
            "/sgl-workspace/sglang/python/sglang/srt/entrypoints/openai/serving_responses.py:ro"
        )
    ]
    # The file with the adapters' patch, never the recipe's own alone.
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, SGLANG)
    with_lora, plain_patch = (
        SGLangRuntimePatcher.mount_args(SGLangRuntimePatcher.for_launch(recipe, lora=lora))[1]
        for lora in (True, False)
    )
    assert mount == with_lora != plain_patch
    # The loaded adapters are host memory the container's cap counts.
    assert memory_cap(cmd) == memory_cap(plain) + 1
    # Behind no gate, or with a caller's API key, nothing is served: the engine's key is the gate's.
    assert "--enable-lora" not in mgr.build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=SGLANG)
    assert "--enable-lora" not in mgr.build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True, api_key="k"
    )


@pytest.mark.parametrize("adapters", [False, True])
def test_sglangs_idle_check_warns_instead_of_ending_the_server(verified, adapters):
    # Strict (the image's default), one request that fills the context ended the server at idle:
    # "pool memory leak detected!" over 8 of 390,167 tokens, then about 10 minutes of loading.
    if adapters:
        install()
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True
    )
    assert ("--enable-lora" in cmd) is adapters
    image = next(i for i, a in enumerate(cmd) if a.startswith("lmsysorg/sglang@sha256:"))
    setting = cmd.index("SGLANG_ENABLE_STRICT_MEM_CHECK_DURING_IDLE=false")
    assert cmd[setting - 1] == "-e" and setting < image


def test_minima_never_serves_adapters(verified):
    # Installed for Minima's own checkpoint: its recipe has no `lora` key, so nothing is chosen.
    base = AdapterVerifier.base_for(MINIMA)
    AdapterStore.put({**install(), "base_repo": base["repo"], "base_revision": base["revision"]})
    assert AdapterServing.launch_adapters(MINIMA) == []
    assert "--enable-lora" not in VLLMServerManager().build_launch_command(model=MINIMA, gate=True)


def test_an_adapter_of_another_base_revision_or_a_model_with_no_base_is_not_served(
    verified, monkeypatch
):
    install(base_revision="f" * 40)
    assert AdapterServing.launch_adapters(DEFAULT_MODEL_ALIAS) == []
    install()
    assert [e["name"] for e in AdapterServing.launch_adapters(DEFAULT_MODEL_ALIAS)] == ["rust"]
    monkeypatch.setattr(AdapterVerifier, "base_for", classmethod(lambda cls, key: None))
    assert AdapterServing.launch_adapters(DEFAULT_MODEL_ALIAS) == []


def test_an_adapters_check_is_remembered_until_its_files_pin_or_base_change(monkeypatch):
    AdapterServing.checked.clear()
    calls = []
    monkeypatch.setattr(
        "dreamference.hardware.adapter_installer.AdapterInstaller.verify",
        classmethod(lambda cls, entry, base: calls.append(entry["name"])),
    )
    entry = install()
    base = AdapterVerifier.base_for(DEFAULT_MODEL_ALIAS)
    AdapterServing.problem(entry, base)
    AdapterServing.problem(entry, base)
    assert len(calls) == 1
    # The same size, written later.
    weights = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    stat = weights.stat()
    os.utime(weights, ns=(stat.st_atime_ns, stat.st_mtime_ns + 10**9))
    AdapterServing.problem(entry, base)
    assert len(calls) == 2
    AdapterServing.problem({**entry, "manifest_sha256": "sha256:" + "1" * 64}, base)
    assert len(calls) == 3
    AdapterServing.problem(entry, {**base, "revision": "f" * 40})
    assert len(calls) == 4
    AdapterServing.problem(entry, base)
    assert len(calls) == 4


def test_an_adapter_with_a_missing_file_is_checked_at_every_look(monkeypatch):
    AdapterServing.checked.clear()
    entry = install()
    seen = []
    monkeypatch.setattr(
        "dreamference.hardware.adapter_installer.AdapterInstaller.verify",
        classmethod(lambda cls, item, base: seen.append(item["name"]) or "gone is missing"),
    )
    base = AdapterVerifier.base_for(DEFAULT_MODEL_ALIAS)
    missing = {**entry, "files": {**entry["files"], "gone": "x"}}
    for looks in (1, 2):
        assert AdapterServing.problem(missing, base) == "gone is missing"
        assert len(seen) == looks
    assert AdapterServing.checked == {}


def test_the_engine_is_given_at_start_only_as_many_adapters_as_it_holds():
    recipe = {"lora": {"max_lora_rank": 16, "max_loras_per_batch": 1, "max_loaded_loras": 1}}
    args = AdapterServing.server_args(
        recipe, [{"name": "cpp", "snapshot": "c"}, {"name": "rust", "snapshot": "r"}]
    )
    assert args[args.index("--lora-paths") + 1 : args.index("--api-key")] == [
        "cpp=/root/.cache/huggingface/hub/c"
    ]


def test_the_containers_cap_grows_by_the_loaded_cache_of_the_largest_adapter(monkeypatch):
    sizes = {"rust": 1 << 28, "cpp": 1 << 26}
    monkeypatch.setattr(
        AdapterServing, "size", classmethod(lambda cls, entry: sizes[entry["name"]])
    )
    recipe = {"container_headroom_gb": 1.5, "lora": {"max_loaded_loras": 8}}
    adapters = [{"name": "rust"}, {"name": "cpp"}]
    # 8 loaded x 0.25 GiB, the largest of the two.
    assert AdapterServing.with_headroom(recipe, adapters)["container_headroom_gb"] == 3.5
    assert recipe["container_headroom_gb"] == 1.5
    assert AdapterServing.with_headroom(recipe, []) is recipe


def test_adapter_serving_size_sums_the_files_it_can_stat_and_skips_the_rest(monkeypatch, tmp_path):
    # Sums every file its manifest lists; a file that cannot be statted (removed under the
    # entry) is skipped, not an error, so a half-torn-down snapshot still measures what is
    # left on disk.
    entry = install()
    real_folder = AdapterInstaller.folder_of(entry)
    real_size = (real_folder / "adapter_model.safetensors").stat().st_size
    assert AdapterServing.size(entry) == real_size

    class MissingFolder:
        def __init__(self, path):
            self.path = path

        def __truediv__(self, relative):
            if str(relative) == "gone":
                raise FileNotFoundError(str(relative))
            return real_folder / relative

    monkeypatch.setattr(
        AdapterInstaller,
        "folder_of",
        classmethod(lambda cls, item: MissingFolder(item["snapshot"])),
    )
    # "gone" is in the manifest but raises on stat: it is skipped, the real file still counts.
    assert AdapterServing.size({**entry, "files": {**entry["files"], "gone": "x"}}) == real_size


def test_an_adapter_that_fails_its_check_is_not_served(monkeypatch, capsys):
    AdapterServing.checked.clear()
    install()
    monkeypatch.setattr(
        "dreamference.hardware.adapter_installer.AdapterInstaller.verify",
        classmethod(lambda cls, entry, base: "adapter_model.safetensors does not match"),
    )
    assert "--enable-lora" not in VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=SGLANG, gate=True
    )
    assert flat("rust is not served") in flat(capsys.readouterr().out)


# -- the runtime patch ---------------------------------------------------------------------------


ORIGINAL = """        x = GenerateReqInput(
                        require_reasoning=require_reasoning,
                    )

                    generator = self._generate_with_builtin_tools(
"""


def patch_for(text):
    return {
        "path": "/sgl/serving_responses.py",
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
        "substitutions": [
            [
                "require_reasoning=require_reasoning,\n",
                "require_reasoning=require_reasoning,\n    lora_path=None,\n",
            ]
        ],
    }


@pytest.fixture
def image_file(monkeypatch):
    calls = []

    def docker(cls, command):
        calls.append(command[:2])

        class Done:
            returncode = 0
            stdout = "container-id\n"

        if command[1] == "cp":
            with pathlib.Path(command[3]).open("w", encoding="utf-8", newline="\n") as handle:
                handle.write(ORIGINAL)
        return Done()

    monkeypatch.setattr(SGLangRuntimePatcher, "_docker", classmethod(docker))
    return calls


def test_the_runtime_patch_is_applied_to_the_images_own_file_and_mounted_read_only(image_file):
    patch = patch_for(ORIGINAL)
    assert SGLangRuntimePatcher.prepare("image@sha256:x", [patch]) is None
    written = SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(patch)
    assert "lora_path=None" in written.read_text(encoding="utf-8")
    assert image_file == [["docker", "create"], ["docker", "cp"], ["docker", "rm"]]
    assert SGLangRuntimePatcher.mount_args([patch]) == [
        "-v",
        f"{written}:/sgl/serving_responses.py:ro",
    ]


def test_a_file_that_is_not_the_one_the_patch_was_written_for_is_never_patched(image_file):
    assert "not the file" in SGLangRuntimePatcher.prepare("image", [patch_for("another file")])
    stale = dict(patch_for(ORIGINAL), substitutions=[["no such anchor", "x"]])
    assert "no longer match" in SGLangRuntimePatcher.prepare("image", [stale])


def test_the_recipes_patch_passes_lora_path_at_both_places_responses_builds_a_request():
    patch = QWEN38_LORA_RECIPE["runtime_patches"][0]
    assert patch["path"].endswith("entrypoints/openai/serving_responses.py")
    replacements = [new for _, new in patch["substitutions"]]
    assert "lora_path=self._resolve_lora_path(request.model, None)" in replacements[0]
    assert "lora_path=adapted_request.lora_path" in replacements[1]


def test_prepare_mounts_the_recipes_patch_together_with_the_adapters(verified, monkeypatch):
    given = []
    monkeypatch.setattr(
        SGLangRuntimePatcher,
        "prepare",
        classmethod(lambda cls, image, patches: given.append(patches)),
    )
    install()
    assert in_the_hub(
        AdapterServing.prepare(DEFAULT_MODEL_ALIAS, "image", gated=True, port=8000, engine=SGLANG)
    )
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, SGLANG)
    assert given == [SGLangRuntimePatcher.for_launch(recipe, lora=True)]
    assert given != [SGLangRuntimePatcher.for_launch(recipe, lora=False)]


def test_a_start_writes_the_gates_list_or_removes_it(verified, monkeypatch):
    monkeypatch.setattr(
        SGLangRuntimePatcher, "prepare", classmethod(lambda cls, image, patches: None)
    )
    assert in_the_hub(taking_the_port(engine=SGLANG))
    assert not gate_list().exists()
    assert AdapterServing.gate_mounts() == []
    install()
    assert in_the_hub(taking_the_port(engine=SGLANG))
    if os.name != "nt":
        assert gate_list().stat().st_mode & 0o777 == 0o600
    listing = json.loads(gate_list().read_text())
    assert listing["base"] == BASE and listing["max_loaded"] == 8
    assert listing["adapters"]["rust"]["path"].startswith(
        "/root/.cache/huggingface/hub/models--dreamference"
    )
    assert any(
        part.endswith(":/root/.cache/huggingface/hub:ro")
        for part in ModelGate.run_command(8000, "image", True)
    )
    AdapterServing.withdraw("rust")
    assert json.loads(gate_list().read_text(encoding="utf-8"))["adapters"] == {}
    # Behind no gate the list a former start wrote is removed, and the gate mounts nothing.
    assert in_the_hub(taking_the_port(engine=SGLANG, gated=False))
    assert not gate_list().exists()
    assert AdapterServing.gate_mounts() == []
    monkeypatch.setattr(
        SGLangRuntimePatcher, "prepare", classmethod(lambda cls, image, patches: "no file")
    )
    assert taking_the_port(engine=SGLANG).refused
    assert not gate_list().exists()


# -- the gate's rules ----------------------------------------------------------------------------


LISTING = {
    "base": BASE,
    "max_loaded": 2,
    "adapters": {
        "rust": {
            "path": "/x",
            "files": {},
            "trust": "dreamference",
            "display_name": "Rust",
            "version": "1.0.0",
        }
    },
}


@pytest.mark.parametrize(
    ("body", "expected"),
    [
        ({"model": BASE}, None),
        ({"model": f"{BASE}+rust"}, "rust"),
        ({"model": f"{BASE}+cpp"}, (404, "adapter_not_installed")),
        ({"model": "Other/Model+rust"}, (404, "adapter_base_mismatch")),
        ({"model": f"{BASE}:rust"}, (400, "adapter_not_allowed")),
        ({"model": BASE, "lora_path": "/etc"}, (400, "adapter_not_allowed")),
    ],
)
def test_the_gate_decides_what_a_request_names(body, expected):
    decision = ModelGateAdapters("/nonexistent", ("127.0.0.1", 9)).check(body, LISTING)
    if isinstance(decision, tuple):
        decision = (decision[0], decision[1]["error"]["code"])
    assert decision == expected


def test_the_model_list_shows_the_installed_adapters_and_never_the_engines_bare_names():
    engine = json.dumps(
        {
            "object": "list",
            "data": [
                {
                    "id": BASE,
                    "root": BASE,
                    "max_model_len": 262144,
                    "owned_by": "sglang",
                    "created": 1,
                },
                {"id": "rust", "root": "/x", "parent": BASE, "max_model_len": None},
            ],
        }
    ).encode()
    data = ModelGateAdapters.models(engine, LISTING)["data"]
    assert [entry["id"] for entry in data] == [BASE, f"{BASE}+rust"]
    assert data[1] | {"ragon_adapter": None} == {
        "id": f"{BASE}+rust",
        "object": "model",
        "created": 1,
        "owned_by": "sglang",
        "root": BASE,
        "parent": BASE,
        "max_model_len": 262144,
        "ragon_adapter": None,
    }
    assert data[1]["ragon_adapter"] == {
        "name": "rust",
        "version": "1.0.0",
        "display_name": "Rust",
        "description": None,
        "trust": "dreamference",
    }


@pytest.mark.parametrize("cut", range(1, 30))
def test_an_id_split_across_reads_is_still_swapped(cut):
    stream = b'data: {"model":"' + BASE.encode() + b':rust","x":1}\n\n'
    out, carry = ModelGateAdapters.replace_stream(
        stream[:cut], b"", f"{BASE}:rust".encode(), f"{BASE}+rust".encode()
    )
    more, carry = ModelGateAdapters.replace_stream(
        stream[cut:], carry, f"{BASE}:rust".encode(), f"{BASE}+rust".encode()
    )
    assert out + more + carry == stream.replace(b":rust", b"+rust")


# -- the gate, live ------------------------------------------------------------------------------


class Engine(BaseHTTPRequestHandler):
    """A stand-in SGLang: its model list, the load endpoints and a streamed /v1/responses.

    Like the engine it holds `limit` adapters at most, loads none twice and refuses a generation
    for one that it does not hold.
    """

    protocol_version = "HTTP/1.1"
    seen: ClassVar[list] = []
    loaded: ClassVar[list] = []
    load_seconds: ClassVar[float] = 0.0
    load_status: ClassVar[int] = 200
    unload_status: ClassVar[int] = 200
    models: ClassVar[bytes | None] = None
    raw: ClassVar[dict[str, bytes]] = {}
    limit: ClassVar[int] = 2
    list_status: ClassVar[int] = 200
    list_seconds: ClassVar[float] = 0.0

    def log_message(self, *args):
        pass

    def answer(self, body, content_type="application/json", status=200):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def refuse(self, status, reason):
        self.send_response(status)
        self.send_header("Content-Length", str(len(reason)))
        self.end_headers()
        self.wfile.write(reason)

    def sends_raw(self):
        """Whether this path has an answer written as it is, after which the engine closes."""
        if self.path not in Engine.raw:
            return False
        self.wfile.write(Engine.raw[self.path])
        self.close_connection = True
        return True

    def generation(self, body):
        return f'data: {{"model":"{body.get("model")}"}}\n\n'.encode()

    def do_GET(self):
        # A body left unread resets the connection when it closes, and Windows then drops the
        # answer on its way (#3911).
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        Engine.seen.append(("GET", self.path, self.headers.get("Authorization")))
        if self.sends_raw():
            return
        data = [{"id": BASE, "root": BASE, "max_model_len": 262144}]
        data += [{"id": name, "parent": BASE} for name in Engine.loaded]
        time.sleep(Engine.list_seconds)
        listed = json.dumps({"data": data}).encode() if Engine.models is None else Engine.models
        self.answer(listed, status=Engine.list_status)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        Engine.seen.append(("POST", self.path, self.headers.get("Authorization"), body))
        if self.sends_raw():
            return
        if self.path == "/load_lora_adapter":
            time.sleep(Engine.load_seconds)
            if Engine.load_status != 200:
                self.refuse(Engine.load_status, b"no gpu")
                return
            if body["lora_name"] in Engine.loaded or len(Engine.loaded) >= Engine.limit:
                self.refuse(400, b"already loaded, or no room")
                return
            Engine.loaded.append(body["lora_name"])
        elif self.path == "/unload_lora_adapter":
            if Engine.unload_status != 200:
                self.refuse(Engine.unload_status, b"")
                return
            Engine.loaded.remove(body["lora_name"])
        elif str(body.get("model")).partition(":")[2] not in ["", *Engine.loaded]:
            self.refuse(400, b"not loaded")
            return
        self.answer(self.generation(body), "text/event-stream")


@pytest.fixture
def gate(tmp_path, monkeypatch):
    async def accept(self, bearer):
        return {
            "name": "someone",
            "sub": "u1",
            "claims": None,
        }  # AUTH §10: a credential the account check refuses gets 401

    monkeypatch.setattr(ModelGateAuth, "lookup", accept)
    Engine.seen, Engine.loaded, Engine.load_seconds = [], [], 0.0
    Engine.load_status = Engine.unload_status = Engine.list_status = 200
    Engine.models, Engine.raw = None, {}
    Engine.list_seconds = 0.0
    engine = ThreadingHTTPServer(("127.0.0.1", 0), Engine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    state = tmp_path / "gate"
    state.mkdir()
    folders = {}
    for name in ("rust", "cpp", "ts"):
        folder = tmp_path / name
        folder.mkdir()
        (folder / "adapter_model.safetensors").write_bytes(name.encode())
        folders[name] = {
            "path": str(folder),
            "trust": "dreamference",
            "display_name": name,
            "version": "1.0.0",
            "files": {
                "adapter_model.safetensors": "sha256:" + hashlib.sha256(name.encode()).hexdigest()
            },
        }
    (state / LIST_FILE).write_text(
        json.dumps({"base": BASE, "max_loaded": 2, "adapters": folders}), encoding="utf-8"
    )
    (state / KEY_FILE).write_text("engine-secret\n", encoding="utf-8")
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0), ("127.0.0.1", engine.server_address[1]), str(state)
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    yield {
        "port": port,
        "folders": folders,
        "tmp": tmp_path,
        "state": state,
        "adapters": service.adapters,
    }
    stop_gate(loop, thread, service)
    engine.shutdown()


def call(port, path, body=None, method="POST"):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json", "Authorization": "Bearer client"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return response.read()


def test_an_adapter_is_loaded_once_from_the_list_and_its_id_rewritten_both_ways(gate):
    answer = call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust", "input": "hi"})
    assert answer == f'data: {{"model":"{BASE}+rust"}}\n\n'.encode()
    loads = [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]
    assert [entry[3] for entry in loads] == [
        {"lora_name": "rust", "lora_path": gate["folders"]["rust"]["path"]}
    ]
    forwarded = [entry for entry in Engine.seen if entry[1] == "/v1/responses"]
    assert forwarded[-1][3]["model"] == f"{BASE}:rust"
    assert {entry[2] for entry in Engine.seen} == {"Bearer engine-secret"}
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust", "input": "again"})
    assert len([entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]) == 1


def test_ragon_serve_is_asked_for_an_adapter_by_its_name_in_the_library(gate):
    # The engine refuses a path; the gate's own hash check still reads the absolute one.
    listing = json.loads((gate["state"] / LIST_FILE).read_text(encoding="utf-8"))
    listing["engine"] = "ragon"
    listing["adapters"]["rust"]["library_name"] = "lora.rust"
    (gate["state"] / LIST_FILE).write_text(json.dumps(listing), encoding="utf-8")
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust", "input": "hi"})
    loads = [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]
    assert [entry[3] for entry in loads] == [{"lora_name": "rust", "lora_path": "lora.rust"}]


def test_past_the_engines_limit_the_least_recently_used_adapter_is_unloaded(gate):
    for name in ("rust", "cpp", "rust", "ts"):
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+{name}"})
    unloads = [entry[3]["lora_name"] for entry in Engine.seen if entry[1] == "/unload_lora_adapter"]
    assert unloads == ["cpp"] and sorted(Engine.loaded) == ["rust", "ts"]


def test_an_adapter_whose_files_changed_is_refused_and_never_loaded(gate):
    (gate["tmp"] / "rust" / "adapter_model.safetensors").write_bytes(b"tampered")
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert (
        refused.value.code == 503
        and json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    )
    assert not [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]


def test_an_adapter_the_engine_fails_to_load_is_refused_and_tried_again_next_time(gate):
    Engine.load_status = 500
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    error = json.load(refused.value)["error"]
    assert refused.value.code == 503 and error["type"] == "service_unavailable"
    assert "no gpu" in error["message"]
    assert not [entry for entry in Engine.seen if entry[1] == "/v1/responses"]
    Engine.load_status = 200
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert len([entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]) == 2


def test_an_adapter_the_engine_holds_that_the_list_does_not_name_is_unloaded(gate):
    Engine.loaded = ["removed", "cpp"]
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+cpp"})
    unloads = [entry[3]["lora_name"] for entry in Engine.seen if entry[1] == "/unload_lora_adapter"]
    # cpp is on the list and was given at the engine's start: it is used, never loaded again.
    assert unloads == ["removed"] and Engine.loaded == ["cpp"]
    assert not [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]


def test_an_unload_the_engine_refuses_is_a_503_and_no_load(gate):
    port = gate["port"]
    for name in ("rust", "cpp"):
        call(port, "/v1/responses", {"model": f"{BASE}+{name}"})
    Engine.unload_status = 500
    Engine.seen = []
    # Two held: ts needs room, and the engine refuses to unload rust.
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(port, "/v1/responses", {"model": f"{BASE}+ts"})
    assert refused.value.code == 503
    assert json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/unload_lora_adapter"]
    assert Engine.loaded == ["rust", "cpp"]
    # Still held, so it is asked for again without a load.
    Engine.seen = []
    assert b"rust" in call(port, "/v1/responses", {"model": f"{BASE}+rust"})
    assert [entry[:2] for entry in Engine.seen] == [
        ("GET", "/v1/models"),
        ("POST", "/v1/responses"),
    ]
    Engine.unload_status = 200
    assert b"ts" in call(port, "/v1/responses", {"model": f"{BASE}+ts"})
    assert Engine.loaded == ["rust", "ts"]


def test_an_unlisted_adapter_the_engine_keeps_still_takes_its_place(gate):
    Engine.loaded = ["removed", "cpp"]
    Engine.unload_status = 500
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert refused.value.code == 503
    assert not [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]
    # A listed one that is held is served all the same.
    assert b"cpp" in call(gate["port"], "/v1/responses", {"model": f"{BASE}+cpp"})


@pytest.mark.parametrize("path", ["/v1/chat/completions", "/v1/completions", "/v1/responses"])
def test_every_generation_endpoint_has_its_adapter_id_rewritten(gate, path):
    answer = call(gate["port"], path, {"model": f"{BASE}+rust"})
    assert answer == f'data: {{"model":"{BASE}+rust"}}\n\n'.encode()
    assert [entry[3]["model"] for entry in Engine.seen if entry[1] == path] == [f"{BASE}:rust"]


def test_with_adapters_every_body_is_read_and_without_only_a_whole_one_within_the_limit():
    assert ModelGateService.body_is_read({"adapters": {}}, ("chunked", 0))
    assert not ModelGateService.body_is_read(None, ("chunked", 0))
    assert ModelGateService.body_is_read(None, ("length", BODY_LIMIT))
    assert not ModelGateService.body_is_read(None, ("length", BODY_LIMIT + 1))


def test_the_stand_in_engine_reads_a_gets_body():
    """#3911: left unread, it is taken for the next request, or resets the connection."""
    engine = ThreadingHTTPServer(("127.0.0.1", 0), Engine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    connection = http.client.HTTPConnection("127.0.0.1", engine.server_address[1], timeout=10)
    try:
        statuses = []
        for body in (b'{"model": "x"}', None):
            connection.request("GET", "/v1/models", body=body)
            response = connection.getresponse()
            response.read()
            statuses.append(response.status)
    finally:
        connection.close()
        engine.shutdown()
        engine.server_close()
    assert statuses == [200, 200]


def test_only_a_posts_body_is_read_for_an_adapter(gate):
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"}, method="GET")
    assert not [entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]


@pytest.mark.parametrize(
    "record",
    [
        {"base": BASE, "adapters": []},
        ["not", "a", "list"],
    ],
)
def test_a_list_that_names_no_adapters_serves_none(tmp_path, record):
    (tmp_path / LIST_FILE).write_text(json.dumps(record), encoding="utf-8")
    assert ModelGateAdapters(str(tmp_path), ("127.0.0.1", 1)).listing() == {"adapters": {}}


@pytest.mark.parametrize("how", ["denied", "cut off", "no list", "not text"])
def test_a_gate_that_cannot_read_its_list_serves_the_base_and_keeps_every_refusal(
    gate, monkeypatch, how
):
    spoil(monkeypatch, gate["state"] / LIST_FILE, how)
    call(gate["port"], "/v1/responses", {"model": BASE, "input": "hi"})
    sent = [entry for entry in Engine.seen if entry[1] == "/v1/responses"]
    assert [entry[2] for entry in sent] == ["Bearer engine-secret"]
    for body, status in (
        ({"model": f"{BASE}+rust"}, 503),
        ({"model": f"{BASE}:rust"}, 400),
        ({"model": BASE, "lora_path": "/etc"}, 400),
    ):
        with pytest.raises(urllib.error.HTTPError) as refused:
            call(gate["port"], "/v1/responses", body)
        assert refused.value.code == status
    with pytest.raises(urllib.error.HTTPError) as settings:
        call(gate["port"], "/server_info", method="GET")
    assert settings.value.code == 403
    assert len([entry for entry in Engine.seen if entry[0] == "POST"]) == 1


@pytest.mark.parametrize("entry", [{"path": "/x"}, {"path": "/x", "files": ["a"]}, "rust"])
def test_an_entry_that_names_no_files_is_never_loaded(entry):
    assert ModelGateAdapters.files_problem(entry) == "its entry names no files"


@pytest.mark.parametrize(
    ("framing", "data"),
    [
        (("length", 9), b"012345678"),
        (("chunked", 0), b"5\r\n01234\r\n4\r\n5678\r\n0\r\n\r\n"),
    ],
)
def test_a_body_past_the_gates_limit_is_not_read(framing, data):
    async def read(limit):
        reader = asyncio.StreamReader()
        reader.feed_data(data)
        reader.feed_eof()
        return await ModelGateAdapters.read_body(reader, framing, limit)

    assert asyncio.run(read(9)) == b"012345678"
    assert asyncio.run(read(8)) is None


def test_concurrent_first_requests_for_an_adapter_wait_on_one_load(gate):
    Engine.load_seconds = 0.5
    answers = []

    def ask():
        answers.append(call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"}))

    threads = [threading.Thread(target=ask) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=20)
    assert answers == [f'data: {{"model":"{BASE}+rust"}}\n\n'.encode()] * 4
    assert len([entry for entry in Engine.seen if entry[1] == "/load_lora_adapter"]) == 1


def test_engine_restart_reloads_on_demand_adapter(gate):
    port = gate["port"]
    expected = f'data: {{"model":"{BASE}+rust"}}\n\n'.encode()
    assert call(port, "/v1/responses", {"model": f"{BASE}+rust"}) == expected
    assert Engine.loaded == ["rust"]

    # A new upstream process at the same endpoint has no on-demand adapters.
    Engine.loaded = []
    Engine.seen = []
    started = threading.Barrier(2)

    def ask(prompt):
        started.wait(timeout=5)
        return call(port, "/v1/responses", {"model": f"{BASE}+rust", "input": prompt})

    with ThreadPoolExecutor(max_workers=2) as workers:
        assert list(workers.map(ask, ["first", "second"])) == [expected, expected]

    paths = [entry[1] for entry in Engine.seen if entry[0] == "POST"]
    assert paths == ["/load_lora_adapter", "/v1/responses", "/v1/responses"], (
        "the restarted engine must receive one adapter reload before either request is forwarded"
    )
    assert Engine.loaded == ["rust"]


def test_the_load_endpoints_are_never_read_only_probes():
    assert not set(REFUSED_PATHS) & set(READ_ONLY_PATHS)
    assert not [path for path in REFUSED_PATHS if path.startswith("/v1/models/")]


@pytest.mark.parametrize(
    ("networks", "status"), [(["127.0.0.0/8", "::1/128"], 403), (["192.0.2.0/24"], 503)]
)
def test_the_load_endpoints_are_refused_while_a_run_holds_the_gate(
    gate, monkeypatch, networks, status
):
    held = {"state": "closed", "run": "night", "networks": networks}
    monkeypatch.setattr(ModelGateService, "state", classmethod(lambda cls, *args, **kw: held))
    for path in REFUSED_PATHS:
        with pytest.raises(urllib.error.HTTPError) as refused:
            call(gate["port"], path, {"lora_name": "evil", "lora_path": "/tmp/evil"})
        assert refused.value.code == status
    assert not [entry for entry in Engine.seen if entry[0] == "POST"]


@pytest.mark.parametrize("path", ["/server_info", "/get_server_info", "/server_%69nfo"])
def test_the_routes_that_print_the_engine_settings_never_go_out_with_the_key(gate, path):
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], path, method="GET")
    assert refused.value.code == 403
    assert b"engine-secret" not in refused.value.read()
    assert not [entry for entry in Engine.seen if "server" in entry[1]]


def test_a_refused_load_request_with_a_large_body_still_gets_a_clean_403(gate):
    body = {"lora_name": "evil", "lora_path": "/tmp/" + "x" * 20000}
    for path in REFUSED_PATHS:
        with pytest.raises(urllib.error.HTTPError) as refused:
            call(gate["port"], path, body)
        assert refused.value.code == 403
    assert not [entry for entry in Engine.seen if entry[0] == "POST"]


@pytest.mark.parametrize(
    "path", ["/load_lora_adapter", "/load_lora_adapter_from_tensors", "/unload_lora_adapter"]
)
def test_the_load_endpoints_are_refused_on_the_public_port(gate, path):
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], path, {"lora_name": "evil", "lora_path": "/tmp/evil"})
    assert refused.value.code == 403
    assert not [entry for entry in Engine.seen if entry[1] == path]


def test_an_unknown_adapter_is_a_404_and_the_engine_never_sees_it(gate):
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+evil"})
    assert (
        refused.value.code == 404
        and json.load(refused.value)["error"]["code"] == "adapter_not_installed"
    )
    assert not [entry for entry in Engine.seen if entry[0] == "POST"]


def test_the_gates_model_list_names_the_adapters_as_base_plus_name(gate):
    Engine.loaded = ["rust"]
    ids = [
        entry["id"] for entry in json.loads(call(gate["port"], "/v1/models", method="GET"))["data"]
    ]
    # The Codex aliases (model_gate_compat.ALIASES) follow the served ids.
    assert ids[:4] == [BASE, f"{BASE}+cpp", f"{BASE}+rust", f"{BASE}+ts"]
    assert ids[4:] == list(gate_compat.ALIASES)


# -- a name the gate's kept model list does not hold (#4932) ------------------------


@pytest.fixture
def kept(gate, monkeypatch):
    """A gate with no list of adapters that has just read and kept the engine's model list.

    The list is kept for the whole test, so every question after it is one for a missing name.
    """
    (gate["state"] / LIST_FILE).unlink()
    (gate["state"] / "node.json").write_text('{"claude_api": true}', encoding="utf-8")
    monkeypatch.setattr(model_gate_service, "IDS_TTL_S", 1000.0)
    assert said(gate, BASE) == (200, None)
    Engine.seen.clear()
    return gate


def asks_again_after(monkeypatch, seconds):
    monkeypatch.setattr(model_gate_service, "ASK_AGAIN_S", seconds, raising=False)


def said(gate, model, path="/v1/responses"):
    """The status and the error code of a request for a model."""
    try:
        call(gate["port"], path, {"model": model, "input": "hi"})
    except urllib.error.HTTPError as refused:
        return refused.code, json.load(refused)["error"].get("code")
    return 200, None


def said_by_messages(gate, model):
    """The status of a Messages request for a model, and the models the engine was asked for."""
    before = len(Engine.seen)
    body = {"model": model, "max_tokens": 8, "messages": [{"role": "user", "content": "hi"}]}
    status = 200
    try:
        call(gate["port"], "/v1/messages", body)
    except urllib.error.HTTPError as refused:
        status = refused.code
    asked = [entry for entry in Engine.seen[before:] if entry[1] == "/v1/chat/completions"]
    return status, [entry[3]["model"] for entry in asked]


def questions():
    """How often the engine was asked for its model list."""
    return len([entry for entry in Engine.seen if entry[:2] == ("GET", "/v1/models")])


LATE_NAMES = [f"{BASE}+valid", "tuned-model"]


@pytest.mark.parametrize("name", LATE_NAMES)
def test_a_name_the_engine_serves_since_the_kept_list_is_no_404(kept, name):
    Engine.loaded.append(name)
    assert said(kept, name) == (200, None)
    assert [entry[3]["model"] for entry in Engine.seen if entry[0] == "POST"] == [name]
    assert questions() == 1


@pytest.mark.parametrize("name", LATE_NAMES)
def test_a_messages_request_for_a_name_served_since_the_kept_list_is_no_404(kept, name):
    Engine.loaded.append(name)
    status, asked = said_by_messages(kept, name)
    assert status != 404 and asked == [name]
    assert questions() == 1


@pytest.mark.parametrize("age", ["kept", "too old"])
def test_an_engine_that_does_not_answer_is_no_proof_that_an_adapter_is_absent(
    kept, monkeypatch, age
):
    if age == "too old":
        monkeypatch.setattr(model_gate_service, "IDS_TTL_S", 0.0)
    Engine.list_status = 500
    assert said(kept, f"{BASE}+valid") == (503, "adapter_unavailable")
    assert not [entry for entry in Engine.seen if entry[0] == "POST"]


def test_a_failed_question_makes_no_404_of_a_models_name(kept):
    """The request goes to the engine, as while the gate has no list at all."""
    Engine.list_status = 500
    assert said(kept, "tuned-model") == (200, None)


@pytest.mark.parametrize("name", LATE_NAMES)
def test_a_failed_question_makes_no_404_of_a_messages_request(kept, name):
    Engine.list_status = 500
    status, asked = said_by_messages(kept, name)
    assert status in (503, 529) and asked == []


@pytest.mark.parametrize("route", ["OpenAI", "Messages"])
@pytest.mark.parametrize("name", LATE_NAMES)
def test_a_name_loaded_right_after_its_404_is_found_at_once(kept, monkeypatch, name, route):
    """The answer that made the 404 is older than the second request, so it proves nothing for it."""
    asks_again_after(monkeypatch, 3.0)

    def status():
        return (said if route == "OpenAI" else said_by_messages)(kept, name)[0]

    assert status() == 404
    Engine.loaded.append(name)
    assert status() != 404
    assert [entry[3]["model"] for entry in Engine.seen if entry[0] == "POST"] == [name]


def test_an_answer_to_an_earlier_question_is_no_404_for_a_request_that_waited_for_it(
    kept, monkeypatch
):
    asks_again_after(monkeypatch, 2.0)
    Engine.list_seconds = 1.5
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        earlier = pool.submit(said, kept, f"{BASE}+wrong")
        while not questions():
            time.sleep(0.01)
        time.sleep(0.2)  # the engine has made its answer and is about to give it
        Engine.loaded.append(f"{BASE}+valid")
        assert said(kept, f"{BASE}+valid") == (200, None)
        assert earlier.result() == (404, "adapter_not_installed")


def test_wrong_names_in_a_row_are_no_more_than_one_question_an_interval(kept, monkeypatch):
    asks_again_after(monkeypatch, 0.5)
    begun = time.monotonic()
    for number in range(3):
        assert said(kept, f"{BASE}+wrong{number}") == (404, "adapter_not_installed")
        assert said(kept, f"wrong{number}") == (404, "model_not_found")
        assert said_by_messages(kept, f"wrong{number}") == (404, [])
    assert questions() <= 1 + (time.monotonic() - begun) / 0.5


def test_many_wrong_names_at_once_share_their_questions(kept, monkeypatch):
    """One question is under way when most of them come, and the next one is for all of these."""
    asks_again_after(monkeypatch, 2.0)
    Engine.list_seconds = 0.5
    Engine.loaded.append(f"{BASE}+valid")
    names = [f"{BASE}+wrong{number}" for number in range(24)] + [f"{BASE}+valid"]
    with concurrent.futures.ThreadPoolExecutor(len(names)) as pool:
        answers = list(pool.map(lambda name: said(kept, name), names))
    assert answers == [(404, "adapter_not_installed")] * 24 + [(200, None)]
    assert questions() <= 3


def test_many_names_while_the_engine_does_not_answer_share_their_questions(kept, monkeypatch):
    asks_again_after(monkeypatch, 2.0)
    Engine.list_status, Engine.list_seconds = 500, 0.5
    names = [f"{BASE}+name{number}" for number in range(24)]
    with concurrent.futures.ThreadPoolExecutor(len(names)) as pool:
        answers = list(pool.map(lambda name: said(kept, name), names))
    assert answers == [(503, "adapter_unavailable")] * 24
    assert questions() <= 3


def test_a_name_served_later_than_the_last_question_is_found_by_the_next(kept, monkeypatch):
    asks_again_after(monkeypatch, 0.2)
    assert said(kept, f"{BASE}+valid") == (404, "adapter_not_installed")
    Engine.loaded.append(f"{BASE}+valid")
    time.sleep(0.3)
    assert said(kept, f"{BASE}+valid") == (200, None)
    assert questions() == 2


# -- ragon-serve serves them itself [key]


def _ragon_without_feature(monkeypatch):
    real = ModelMatrixRegistry.get_launch_overrides.__func__

    def overrides(cls, model_key, engine=None):
        recipe = dict(real(cls, model_key, engine))
        if recipe.get("engine") == "ragon":
            recipe["engine_features"] = [
                feature for feature in recipe["engine_features"] if feature != "lora-adapters"
            ]
        return recipe

    monkeypatch.setattr(ModelMatrixRegistry, "get_launch_overrides", classmethod(overrides))


def test_ragon_serve_is_given_the_library_the_adapters_and_the_gates_key(verified):
    install()
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="ragon", gate=True, serve_adapters=True
    )
    # One name inside the library each: the engine exits 2 on `--lora-paths` without a library and
    # refuses a name with a slash in it.
    assert flag(cmd, "--lora-library") == "/root/.cache/huggingface/hub"
    assert flag(cmd, "--lora-paths") == "rust=lora.rust"
    assert flag(cmd, "--api-key") == AdapterServing.engine_key()
    assert "--enable-lora" not in cmd


def test_ragon_serve_without_the_feature_or_the_gate_gets_no_adapter_flags(verified, monkeypatch):
    install()
    mgr = VLLMServerManager()
    cmd = mgr.build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="ragon", gate=False, serve_adapters=False
    )
    assert "--lora-paths" not in cmd
    _ragon_without_feature(monkeypatch)
    cmd = mgr.build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="ragon", gate=True, serve_adapters=True
    )
    assert "--lora-paths" not in cmd and "--lora-library" not in cmd and "--api-key" not in cmd


def test_prepare_for_ragon_serve_links_the_adapters_into_the_library(verified):
    entry = install()
    hub = ModelDownloader.get_hf_cache_dir()
    (hub / "lora.unrecorded").symlink_to("models--removed")
    assert in_the_hub(taking_the_port())
    # Relative, so it resolves in the container's mount of the hub as it does here.
    assert (hub / "lora.rust").readlink() == pathlib.Path(entry["snapshot"])
    assert (hub / "lora.rust" / "adapter_model.safetensors").is_file()
    assert (hub / "lora.unrecorded").readlink() == pathlib.Path("models--removed")
    listed = json.loads(gate_list().read_text(encoding="utf-8"))["adapters"]["rust"]
    assert listed["library_name"] == "lora.rust"
    assert listed["path"] == AdapterServing.container_path(entry)


def prepare(port=8000, engine="ragon", gated=True):
    return AdapterServing.prepare(
        DEFAULT_MODEL_ALIAS, "image", gated=gated, port=port, engine=engine
    )


def taking_the_port(port=8000, **how):
    """A start whose old engine is gone: what it goes on with once the gate's list is its own."""
    answer = prepare(port, **how)
    return AdapterServing.confirm(answer, port) or answer


def names_and_list(port=8000):
    """What a running engine and its gate live on: the names in the hub, the gate's list."""
    links = (
        path for path in ModelDownloader.get_hf_cache_dir().glob("lora.*") if path.is_symlink()
    )
    return {link.name: str(link.readlink()) for link in links}, gate_list(port).read_bytes()


def listed(port=8000):
    """The adapters on the gate's list, each with the files the list gives for it."""
    record = json.loads(gate_list(port).read_text(encoding="utf-8"))
    return {name: adapter["path"] for name, adapter in record["adapters"].items()}


def start(port=8000) -> bool:
    """A start that got as far as the launch and then ended."""
    answer = taking_the_port(port)
    AdapterServing.release(answer)
    return not answer.refused


@pytest.fixture(autouse=True)
def engines(monkeypatch):
    """The engine containers `docker ps -a` lists, by name: the command each was started with."""
    there, real = {}, subprocess.run

    def run(command, *args, **kwargs):
        if list(command[:3]) != ["docker", "ps", "-a"]:
            return real(command, *args, **kwargs)
        label = flag(command, "--filter").removeprefix("label=")
        found = [
            part.removeprefix(f"{label}=")
            for started in there.values()
            for part in started
            if part.startswith(f"{label}=")
        ]
        return subprocess.CompletedProcess(command, 0, "\n".join(found), "")

    monkeypatch.setattr(subprocess, "run", run)
    return there


def published(name="rust", port=8000):
    """The weights under the library name the gate's list gives out now."""
    record = json.loads(gate_list(port).read_text(encoding="utf-8"))
    library = own_folder() / record.get("library", "")
    return library / f"lora.{name}" / "adapter_model.safetensors"


def refused(number):
    raise OSError(number, os.strerror(number))


def tree(folder):
    """Every entry below a folder, with what a file holds and where a link leads."""
    return {
        str(path.relative_to(folder)): str(path.readlink())
        if path.is_symlink()
        else path.read_bytes()
        if path.is_file()
        else None
        for path in folder.rglob("*")
    }


@pytest.fixture
def ordinary_account(monkeypatch, request):
    """Windows for an account without the right to make symbolic links (also stood in for)."""
    monkeypatch.setattr(adapter_serving, "WINDOWS_OS", os.name, raising=False)
    request.getfixturevalue("no_symlinks")


def lead(name, target):
    """Has a name lead to a folder without the right to make symbolic links."""
    if sys.platform == "win32":
        import _winapi

        _winapi.CreateJunction(str(target), str(name))
    else:
        subprocess.run(["ln", "-s", str(target), str(name)], check=True)


def own_folder():
    return AdapterServing.gate_dir() / "adapter-library"


def launch_line(port=8000):
    return VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="ragon", gate=True, serve_adapters=True, port=port
    )


@pytest.mark.parametrize("how", ["hard links", "copies", "read-only"])
def test_an_account_without_the_symlink_privilege_gets_its_adapters(
    verified, ordinary_account, monkeypatch, how
):
    """Bugs #1400, #1706: they are served from a folder of the gate's own, anew at each start."""
    entry = install()
    source = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    if how == "copies":
        monkeypatch.setattr(os, "link", lambda *_a, **_k: refused(errno.EXDEV))
    if how == "read-only":
        source.chmod(0o444)
        real = os.access  # root may write it all the same
        monkeypatch.setattr(os, "access", lambda p, m: m != os.W_OK and real(p, m))
    install("removed")
    assert start() is True and published("removed").is_file()
    AdapterStore.drop("removed")
    for _again in range(2):
        (own_folder() / ".killed.part").mkdir()
        assert start() is True
        AdapterServing.sweep_libraries()
        weights = published()
        assert [path.name for path in own_folder().iterdir()] == [weights.parent.parent.name]
        assert [path.name for path in weights.parent.parent.iterdir()] == ["lora.rust"]
        assert weights.read_bytes() == source.read_bytes()
        assert weights.samefile(source) is (how == "hard links")
    cmd = launch_line()
    assert flag(cmd, "--lora-library") == "/ragon-adapters"
    assert flag(cmd, "--lora-paths") == "rust=lora.rust"
    mount = cmd.index(f"{published().parent.parent}:/ragon-adapters:ro")
    assert cmd[mount - 1] == "-v" and mount < cmd.index("--lora-library")
    # The gate still hashes the hub's file and names the adapter as before.
    listing = json.loads(gate_list().read_text(encoding="utf-8"))
    assert listing["adapters"]["rust"]["library_name"] == "lora.rust"
    assert listing["adapters"]["rust"]["path"] == AdapterServing.container_path(entry)
    unserved = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="ragon", gate=True, serve_adapters=False
    )
    assert not [part for part in unserved if "ragon-adapters" in part]


def windows_error(winerror, number, text):
    error = OSError(number, text)
    error.winerror = winerror
    return error


@pytest.mark.parametrize("why", ["the hub's drive has no links", "a full disk"])
def test_what_the_hub_itself_says_about_a_link_decides(verified, monkeypatch, capsys, why):
    """#1706: the gate's drive may link where the hub's cannot; another error is shown as it is."""
    install()
    hub = str(ModelDownloader.get_hf_cache_dir())
    real = os.symlink

    def symlink(source, link, *args, **kwargs):
        if not str(link).startswith(hub):
            return real(source, link, *args, **kwargs)
        if why == "a full disk":
            raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC), str(link))
        raise windows_error(1, errno.EINVAL, "Incorrect function")

    monkeypatch.setattr(adapter_serving, "WINDOWS_OS", os.name, raising=False)
    monkeypatch.setattr(os, "symlink", symlink)
    served = why != "a full disk"
    assert start() is served
    assert bool(list(own_folder().rglob("adapter_model.safetensors"))) is served
    if not served:
        assert flat(os.strerror(errno.ENOSPC)) in flat(capsys.readouterr().out)


def test_a_start_without_the_symlink_privilege_changes_nothing_in_the_hub(
    verified, monkeypatch, request
):
    """#2006: whatever a user keeps there, also under an adapter's name, stays as it is."""
    install()
    hub = ModelDownloader.get_hf_cache_dir()
    for name in ("lora.rust", "lora.backup", ".lora.rust.backup"):
        (hub / name).mkdir()
        (hub / name / "notes.txt").write_text("mine")
    if sys.platform != "win32":  # made by an administrator there
        (hub / "lora.shortcut").symlink_to("lora.backup")
    request.getfixturevalue("ordinary_account")
    before = tree(hub)
    assert start() is True and start() is True
    monkeypatch.setattr(os, "link", lambda *_a, **_k: refused(errno.EXDEV))
    monkeypatch.setattr(shutil, "copyfile", lambda *_a, **_k: refused(errno.ENOSPC))
    assert start() is False
    assert tree(hub) == before


@pytest.mark.parametrize("listed", ["missing", "../../../../outside"])
def test_an_adapter_that_cannot_be_placed_whole_is_not_served(
    verified, ordinary_account, capsys, listed
):
    """#2007, #2008: a file of its list is missing, or is not one of the hub's."""
    digest = "sha256:" + "0" * 64
    install(files={"adapter_model.safetensors": digest, listed: digest})
    (ModelDownloader.get_hf_cache_dir().parent / "outside").write_bytes(b"x")
    assert start() is False
    assert flat("not served at this start") in flat(capsys.readouterr().out)
    assert not list(own_folder().glob("*")) and AdapterServing.gate_mounts() == []


@pytest.mark.skipif(sys.platform == "win32", reason="the test itself needs a symbolic link")
@pytest.mark.parametrize("where", ["blobs", "outside"])
def test_a_snapshots_link_is_followed_to_the_hubs_blobs_only(verified, request, tmp_path, where):
    """#2008: the snapshot's links lead to the hub's blobs, and to nowhere else."""
    weights = AdapterInstaller.folder_of(install()) / "adapter_model.safetensors"
    hub = ModelDownloader.get_hf_cache_dir()
    blob = (hub / "blobs" if where == "blobs" else tmp_path / "elsewhere") / "blob"
    blob.parent.mkdir()
    weights.rename(blob)
    weights.symlink_to(blob)
    request.getfixturevalue("ordinary_account")
    assert start() is (where == "blobs")
    placed = list(own_folder().rglob(weights.name))
    assert bool(placed) is (where == "blobs") and not any(path.is_symlink() for path in placed)


@pytest.mark.parametrize("step", ["lock", "file", "list"])
def test_a_start_after_a_full_disk_serves_the_adapters_again(
    verified, ordinary_account, monkeypatch, step
):
    """#2019, #2058: the base model starts alone, and what is left does not stop the next start."""
    install()
    with monkeypatch.context() as patch:
        if step == "lock":
            real = pathlib.Path.open

            def full(path, *args, **kwargs):
                return (
                    refused(errno.ENOSPC)
                    if path.name.endswith(".lock")
                    else real(path, *args, **kwargs)
                )

            patch.setattr(pathlib.Path, "open", full)
        elif step == "file":
            patch.setattr(os, "link", lambda *_a, **_k: refused(errno.EXDEV))
            patch.setattr(shutil, "copyfile", lambda *_a, **_k: refused(errno.ENOSPC))
        else:
            patch.setattr(AdapterServing, "_write", lambda *_a: refused(errno.ENOSPC))
        assert start() is False
    assert not list(own_folder().glob("*")) and AdapterServing.gate_mounts() == []
    assert start() is True
    assert published().is_file()


def test_a_start_that_dies_while_it_copies_leaves_the_published_adapters_whole(
    verified, ordinary_account, monkeypatch
):
    """#2211: the list keeps naming a complete library while the next start prepares."""
    source = AdapterInstaller.folder_of(install()) / "adapter_model.safetensors"
    monkeypatch.setattr(os, "link", lambda *_a, **_k: refused(errno.EXDEV))
    assert start() is True

    def dies(_source, target, **_kwargs):
        pathlib.Path(target).write_bytes(b"x" * 512)
        assert published().read_bytes() == source.read_bytes()
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(shutil, "copyfile", dies)
        with pytest.raises(KeyboardInterrupt):
            start()
    assert published().read_bytes() == source.read_bytes()


@pytest.mark.parametrize("first_fails", [False, True])
def test_two_starts_of_one_gate_take_turns(verified, ordinary_account, monkeypatch, first_fails):
    """#2016: a start that fails late does not take the list of the one after it."""
    install()
    first_copies, go_on = threading.Event(), threading.Event()
    real, results = os.link, {}

    def link(*args, **kwargs):
        if threading.current_thread().name == "first":
            first_copies.set()
            assert go_on.wait(10)
            if first_fails:
                refused(errno.EXDEV)
        return real(*args, **kwargs)

    def copy(*_args, **_kwargs):
        refused(errno.ENOSPC)

    monkeypatch.setattr(os, "link", link)
    monkeypatch.setattr(shutil, "copyfile", copy)

    def run():
        results[threading.current_thread().name] = start()

    first, second = (threading.Thread(target=run, name=name) for name in ("first", "second"))
    first.start()
    try:
        assert first_copies.wait(10)
        second.start()
        second.join(0.5)
        assert second.is_alive() and results == {}
    finally:
        go_on.set()
        first.join(10)
        second.join(10)
    assert results == {"first": not first_fails, "second": True}
    assert published().is_file()


def test_two_starts_take_turns_where_links_work_too(verified, monkeypatch):
    """#2016: the second start no longer finds the first one's links half made."""
    if sys.platform == "win32":
        pytest.skip("it needs the right to make symbolic links")
    install()
    first_links, go_on = threading.Event(), threading.Event()
    real, results = os.symlink, {}

    def symlink(*args, **kwargs):
        if threading.current_thread().name == "first":
            first_links.set()
            assert go_on.wait(10)
        return real(*args, **kwargs)

    monkeypatch.setattr(os, "symlink", symlink)

    def run():
        results[threading.current_thread().name] = start()

    first, second = (threading.Thread(target=run, name=name) for name in ("first", "second"))
    first.start()
    try:
        assert first_links.wait(10)
        second.start()
        second.join(0.5)
    finally:
        go_on.set()
        first.join(10)
        second.join(10)
    assert results == {"first": True, "second": True}
    assert gate_list().is_file()


def test_a_start_that_fails_before_the_lock_leaves_the_other_starts_list(
    verified, ordinary_account, monkeypatch
):
    """#2016: the list another start published while this one came to the lock stays."""
    install()
    real_open, real_exists = pathlib.Path.open, pathlib.Path.exists
    second = []

    def the_other_start_wins():
        if not second:
            second.append(None)
            second[0] = start()

    def exists(path, *args, **kwargs):
        found = real_exists(path, *args, **kwargs)
        if path.name == "adapter-library.lock" and not second:
            the_other_start_wins()
        return found

    def opening(path, *args, **kwargs):
        if path.name == "adapter-library.lock" and second != [
            None
        ]:  # not the other start's own open
            the_other_start_wins()
            refused(errno.ENOSPC)
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(pathlib.Path, "exists", exists)
    monkeypatch.setattr(pathlib.Path, "open", opening)
    assert start() is False
    assert second == [True] and published().is_file()


def test_a_start_that_cannot_open_the_lock_stops_advertising_the_adapters(
    verified, ordinary_account, monkeypatch
):
    """#2212: the gate of a base-only engine lists only the base."""
    install()
    assert start() is True
    real = pathlib.Path.open

    def denied(path, *args, **kwargs):
        if path.name == "adapter-library.lock":
            refused(errno.EACCES)
        return real(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(pathlib.Path, "open", denied)
        assert start() is False
    assert not gate_list().exists()
    assert AdapterServing.gate_mounts() == []
    assert start() is True and published().is_file()


def test_two_gates_on_one_hub_have_a_library_each(
    verified, ordinary_account, monkeypatch, tmp_path
):
    install()
    for gate_dir in (tmp_path / "one", tmp_path / "two"):
        monkeypatch.setattr(AdapterServing, "gate_dir", classmethod(lambda _cls, d=gate_dir: d))
        assert start() is True
    for gate_dir in (tmp_path / "one", tmp_path / "two"):
        monkeypatch.setattr(AdapterServing, "gate_dir", classmethod(lambda _cls, d=gate_dir: d))
        assert published().is_file() and published().is_relative_to(gate_dir)


def in_threads(first, second, entered, go_on):
    """Runs `first` until `entered`, then `second` for a while, then both to their ends."""
    results = {}
    workers = [
        threading.Thread(target=lambda n=name, c=call: results.update({n: c()}), name=name)
        for name, call in (("first", first), ("second", second))
    ]
    workers[0].start()
    try:
        assert entered.wait(10)
        workers[1].start()
        workers[1].join(0.5)
    finally:
        go_on.set()
        for worker in workers:
            if worker.ident:
                worker.join(20)
    return results


@pytest.mark.parametrize("unlisted", ["extra", "."])
def test_a_folder_that_cannot_be_listed_is_still_published_whole(
    verified, ordinary_account, monkeypatch, unlisted
):
    """#2007: the files are taken from the adapter's list, so a skipped scan loses none."""
    names = ("adapter_model.safetensors", "adapter_config.json", "extra/tokens.json")
    source = AdapterInstaller.folder_of(install(files=dict.fromkeys(names, "sha256:" + "0" * 64)))
    (source / "extra").mkdir()
    for name in names[1:]:
        (source / name).write_text(f"what {name} holds")

    closed = source / unlisted

    def denied(real):
        def scan(path=".", *args):
            if not isinstance(path, int) and pathlib.Path(os.fsdecode(path)).is_relative_to(closed):
                refused(errno.EACCES)
            return real(path, *args)

        return scan

    for name in ("scandir", "listdir"):
        monkeypatch.setattr(os, name, denied(getattr(os, name)))
    with pytest.raises(PermissionError):
        os.scandir(closed)
    assert start() is True
    library = published().parent
    for name in names:
        assert (library / name).is_file(), f"{name} is published nowhere"
        assert (library / name).read_bytes() == (source / name).read_bytes()


@pytest.mark.parametrize("files", [{}, None])
def test_an_adapter_that_names_no_files_is_not_published_as_an_empty_folder(
    verified, ordinary_account, capsys, files
):
    """#2007: what is not known to be whole is said, and the base starts alone."""
    AdapterStore.put({**install(), "files": files})
    assert start() is False
    assert flat("rust names no files") in flat(capsys.readouterr().out)
    assert not gate_list().exists()
    assert not list(own_folder().iterdir())


def test_a_list_published_while_an_old_one_is_withdrawn_stays(
    verified, ordinary_account, monkeypatch
):
    """#2016, #2212: the look at the list and its removal are one step for every other start."""
    install()
    assert start() is True
    old = published()
    removing, go_on = threading.Event(), threading.Event()
    real_open, real_unlink = pathlib.Path.open, pathlib.Path.unlink

    def is_first():
        return threading.current_thread().name == "first"

    def opening(path, *args, **kwargs):
        if path.name == "adapter-library.lock" and is_first():
            refused(errno.EACCES)
        return real_open(path, *args, **kwargs)

    def unlink(path, *args, **kwargs):
        if path == gate_list() and is_first():
            removing.set()
            assert go_on.wait(10)
        return real_unlink(path, *args, **kwargs)

    monkeypatch.setattr(pathlib.Path, "open", opening)
    monkeypatch.setattr(pathlib.Path, "unlink", unlink)
    assert in_threads(start, start, removing, go_on) == {"first": False, "second": True}
    assert gate_list().is_file(), "the second start's list is gone"
    assert published().is_file() and published() != old


@pytest.fixture
def two_gates(monkeypatch, tmp_path):
    """Two gates with one hub: the second thread, or whoever sets `now`, is the second gate."""
    now = {"gate": "one"}

    def gate_dir(_cls):
        second = threading.current_thread().name == "second"
        return tmp_path / ("two" if second else now["gate"])

    monkeypatch.setattr(AdapterServing, "gate_dir", classmethod(gate_dir))
    return now


@pytest.mark.skipif(sys.platform == "win32", reason="it needs the right to make symbolic links")
def test_two_gates_take_turns_at_the_names_in_their_hub(verified, monkeypatch, two_gates):
    """#2016: one lock per hub, whichever gate the start is for."""
    install()
    linking, go_on = threading.Event(), threading.Event()
    real = os.symlink

    def symlink(*args, **kwargs):
        if threading.current_thread().name == "first":
            linking.set()
            assert go_on.wait(10)
        return real(*args, **kwargs)

    monkeypatch.setattr(os, "symlink", symlink)
    assert in_threads(start, start, linking, go_on) == {"first": True, "second": True}
    for two_gates["gate"] in ("one", "two"):
        assert gate_list().is_file()


@pytest.mark.skipif(sys.platform == "win32", reason="it needs the right to make symbolic links")
@pytest.mark.parametrize("other", ["another version", "another adapter"])
def test_a_gate_never_changes_a_name_another_gate_serves(verified, two_gates, other):
    """#2016: the first gate's engine reads `lora.rust` whenever it loads the adapter again."""
    hub = ModelDownloader.get_hf_cache_dir()
    served = AdapterInstaller.folder_of(install())
    assert start() is True
    two_gates["gate"] = "two"
    if other == "another adapter":
        AdapterStore.drop("rust")
        install("cpp")
    else:
        newer = AdapterInstaller.folder_of(install(commit="3" * 40))
    assert start() is True
    assert (hub / "lora.rust").resolve() == served.resolve()
    if other == "another version":
        # The name is taken, so this gate serves its version from a library of its own.
        assert published().samefile(newer / published().name)
        assert flag(launch_line(), "--lora-library") == "/ragon-adapters"


@pytest.mark.skipif(sys.platform == "win32", reason="it needs the right to make symbolic links")
@pytest.mark.parametrize("other", ["another version", "another adapter"])
def test_a_start_leaves_a_name_that_the_list_of_another_port_gives_out(verified, other):
    """#2016: two ports of one home share the record of the links, so it says nothing of use."""
    hub = ModelDownloader.get_hf_cache_dir()
    served = AdapterInstaller.folder_of(install())
    assert start(8000) is True
    listing = gate_list(8000).read_bytes()
    if other == "another adapter":
        AdapterStore.drop("rust")
        newer = AdapterInstaller.folder_of(install("cpp"))
    else:
        newer = AdapterInstaller.folder_of(install(commit="3" * 40))
    for _again in range(2):  # The record must still know the name as Ragon's after the first.
        assert start(8001) is True
        assert (hub / "lora.rust").resolve() == served.resolve()
        assert gate_list(8000).read_bytes() == listing
    if other == "another version":
        assert published(port=8001).samefile(newer / published(port=8001).name)
    # The name is free again once the first port's list no longer gives it out.
    gate_list(8000).unlink()
    assert start(8001) is True
    if other == "another adapter":
        assert not (hub / "lora.rust").is_symlink()
    else:
        assert (hub / "lora.rust").resolve() == newer.resolve()


# A start in a process of its own: it prepares, says so, and lives until its input ends.
LIVING_START = """
import os, subprocess, sys
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.vllm_server import adapter_serving

AdapterInstaller.verify = classmethod(lambda cls, entry, base: None)
subprocess.run = lambda command, *a, **k: subprocess.CompletedProcess(command, 0, "", "")
if sys.argv[2] == "its own":
    def symlink(source, link, *args, **kwargs):
        error = OSError(22, "A required privilege is not held by the client", str(source))
        error.winerror = 1314
        raise error
    adapter_serving.WINDOWS_OS = os.name
    os.symlink = symlink
answer = adapter_serving.AdapterServing.prepare(
    sys.argv[1], "image", gated=True, port=8000, engine="ragon"
)
answer = adapter_serving.AdapterServing.confirm(answer, 8000) or answer
print("refused" if answer.refused or not answer.adapters else "served")
print("prepared", flush=True)
sys.stdin.read()
"""


@contextlib.contextmanager
def living_start(library):
    """A start on port 8000 that has prepared and still runs, in another process."""
    child = subprocess.Popen(
        [sys.executable, "-c", LIVING_START, DEFAULT_MODEL_ALIAS, library],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env={**os.environ, "PYTHONIOENCODING": "utf-8"},
        cwd=pathlib.Path(__file__).parent.parent,
    )
    try:
        said = list(itertools.takewhile(lambda line: line != "prepared\n", child.stdout))
        assert "served\n" in said, said
        yield
        assert child.poll() is None, "the case needs the first start alive"
    finally:
        child.kill()
        child.communicate()


def no_lock_opens(patch):
    real = pathlib.Path.open

    def opening(path, *args, **kwargs):
        if path.name.endswith(".lock"):
            refused(errno.EACCES)
        return real(path, *args, **kwargs)

    patch.setattr(pathlib.Path, "open", opening)


@pytest.fixture(params=["the hub", "its own"])
def living_library(request):
    """Where the first start's engine finds its adapters; both kinds of account are stood in for."""
    if request.param == "its own":
        request.getfixturevalue("ordinary_account")
    elif sys.platform == "win32":
        pytest.skip("it needs the right to make symbolic links")
    return request.param


@pytest.mark.parametrize("second", ["another version", "the base alone", "no lock"])
def test_a_second_start_leaves_the_list_of_a_start_in_another_living_process(
    verified, monkeypatch, capsys, living_library, second
):
    """#1706, #2019, #2212: whatever becomes of the second one, the first keeps what it serves."""
    source = AdapterInstaller.folder_of(install())
    with living_start(living_library), monkeypatch.context() as patch:
        listing, weights = gate_list(8000).read_bytes(), published(port=8000)
        if living_library == "the hub":
            weights = ModelDownloader.get_hf_cache_dir() / "lora.rust" / weights.name
        assert weights.samefile(source / weights.name)
        newer = AdapterInstaller.folder_of(install(commit="3" * 40))
        if second == "the base alone":
            AdapterStore.drop("rust")
        if second == "no lock":
            no_lock_opens(patch)
        answer = taking_the_port(8001)
        AdapterServing.sweep_libraries(answer)
        AdapterServing.release(answer)
        assert gate_list(8000).read_bytes() == listing
        assert weights.samefile(source / weights.name), "the first start's files are others now"
    told = flat("Adapters are not served at this start") in flat(capsys.readouterr().out)
    assert (answer.refused, told) == ((True, True) if second == "no lock" else (False, False))
    if second == "another version":
        assert published(port=8001).samefile(newer / weights.name)
    else:
        assert not answer.adapters and not gate_list(8001).exists()


def quiet_server(monkeypatch, engines, meanwhile=lambda: None):
    """`server start` with a stand-in for docker; answers with the gate's commands it ran."""
    mgr, gates = VLLMServerManager(), []
    listing = subprocess.run
    _quiet_start(monkeypatch, mgr, gate_starts=True)
    monkeypatch.delattr(mgr, "build_launch_command")

    def gate_start(_cls, *args):
        gates.append(ModelGate.run_command(*args))
        return True

    def docker(command, *args, **kwargs):
        if command[:3] == ["docker", "ps", "-a"]:
            return listing(command, *args, **kwargs)
        if command[:2] == ["docker", "run"]:
            meanwhile()
            engines[flag(command, "--name")] = command
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(ModelGate, "start", classmethod(gate_start))
    monkeypatch.setattr(subprocess, "run", docker)
    return mgr, gates


@pytest.mark.usefixtures("airgap_off")
def test_an_engines_library_stays_whole_from_its_preparation_to_its_removal(
    verified, ordinary_account, monkeypatch, engines
):
    """#2211: another start takes over its list and sweeps before the first one's engine runs."""
    source = AdapterInstaller.folder_of(install()) / "adapter_model.safetensors"
    chosen = []

    def another_start():
        chosen.append(published(port=8001))
        answer = taking_the_port(8001)
        AdapterServing.sweep_libraries(answer)
        AdapterServing.release(answer)
        assert chosen[0].is_file(), "the other start removed the library this engine is given"

    mgr, _ = quiet_server(monkeypatch, engines, another_start)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8001, background=False)
    (name, command) = next(iter(engines.items()))
    assert f"{chosen[0].parent.parent}:/ragon-adapters:ro" in command
    AdapterServing.sweep_libraries()
    assert chosen[0].read_bytes() == source.read_bytes(), "its engine still runs"
    del engines[name]
    AdapterServing.sweep_libraries()
    assert not chosen[0].exists() and published(port=8001).is_file()


# -- the engine that runs on the port ------------------------------------------------------------


@pytest.mark.parametrize(
    "replacement", ["another version", "another adapter", "the base alone", "refused"]
)
def test_a_start_that_has_not_taken_the_port_changes_nothing_of_the_engine_on_it(
    verified, monkeypatch, living_library, replacement
):
    """#4932: what it prepares lies beside the names and the list; they are replaced after it."""
    source = AdapterInstaller.folder_of(install()) / "adapter_model.safetensors"
    assert start() is True
    names, listing = names_and_list()
    weights = published()
    if living_library == "the hub":
        weights = ModelDownloader.get_hf_cache_dir() / "lora.rust" / weights.name
    if replacement != "another version":
        AdapterStore.drop("rust")
    if replacement in ("another version", "another adapter"):
        name = "rust" if replacement == "another version" else "cpp"
        wanted = {name: AdapterServing.container_path(install(name, commit="3" * 40))}
    if replacement == "refused":
        install("cpp", commit="3" * 40)
        monkeypatch.setattr(AdapterServing, "_links_refused", lambda *_a: refused(errno.ENOSPC))

    answer = prepare()
    AdapterServing.sweep_libraries(answer)
    AdapterServing.release(answer)
    names_now, listing_now = names_and_list()
    assert names.items() <= names_now.items(), "a name the running engine reads leads elsewhere"
    assert listing_now == listing, "the running engine's gate reads another list"
    assert weights.samefile(source)

    assert start() is (replacement != "refused")
    if replacement in ("another version", "another adapter"):
        assert listed() == wanted
    else:
        assert not gate_list().exists(), "the base alone is served, and the gate lists adapters"


def cut_off(*_args, **_kwargs):
    raise SystemExit("cut off")


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("where", ["admission", "_replace_old_engine", "_remove_old_engine"])
def test_a_start_that_breaks_off_before_it_has_the_port_leaves_the_running_engine_its_adapters(
    verified, monkeypatch, engines, living_library, where
):
    """#4932: the old engine runs on, so its names and its gate's list are as they were."""
    source = AdapterInstaller.folder_of(install()) / "adapter_model.safetensors"
    mgr, _ = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    running, before = dict(engines), names_and_list()
    assert list(running) == ["dreamference-vllm-8000"] and "--lora-paths" in str(running)
    newer = install(commit="3" * 40)
    with monkeypatch.context() as patch:
        patch.setattr(AdvisorServeOnly if where == "admission" else mgr, where, cut_off)
        with pytest.raises(SystemExit, match="cut off"):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    assert engines == running
    assert names_and_list() == before
    if living_library == "its own":
        assert published().samefile(source)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    assert listed() == {"rust": AdapterServing.container_path(newer)}


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("docker_says", ["it is gone", "it runs", "nothing"])
@pytest.mark.parametrize("where", ["the record", "the gate", "the engine"])
def test_a_start_that_breaks_off_after_it_took_the_port_leaves_no_list_of_an_engine_that_is_gone(
    verified, monkeypatch, engines, living_library, where, docker_says
):
    """#4932: only when docker says that no engine runs; the list may be a running one's."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    first = gate_list().read_bytes()
    newer = install(commit="3" * 40)
    docker = subprocess.run

    def cut_docker(command, *args, **kwargs):
        if where == "the engine" and command[:2] == ["docker", "run"]:
            cut_off()
        if command[:3] == ["docker", "ps", "-q"]:
            if docker_says == "nothing":
                raise subprocess.TimeoutExpired(command, 10)
            running = "c0ffee\n" if docker_says == "it runs" else ""
            return subprocess.CompletedProcess(command, 0, running, "")
        return docker(command, *args, **kwargs)

    def record(_name, *, after_removal=False):
        return cut_off() if after_removal else False

    with monkeypatch.context() as patch:
        patch.setattr(subprocess, "run", cut_docker)
        if where == "the record":
            patch.setattr(mgr, "_prepare_record", record)
        if where == "the gate":
            patch.setattr(ModelGate, "start", cut_off)
        with pytest.raises(SystemExit, match="cut off"):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    if docker_says == "it is gone":
        assert not gate_list().exists(), "the gate would give out what no engine has"
    elif where == "the record":
        assert gate_list().read_bytes() == first
    else:
        assert listed() == {"rust": AdapterServing.container_path(newer)}


def killed(*_args, **_kwargs):
    os.kill(os.getpid(), signal.SIGKILL)


def interrupted(*_args, **_kwargs):
    raise KeyboardInterrupt


def once_it_wrote_the_list(patch, what, port=8000):
    """Has `what` happen when the gate's list is in place and its writer does not know it yet."""
    real = pathlib.Path.replace

    def replacing(path, target):
        done = real(path, target)
        if pathlib.Path(target) == gate_list(port):
            what()
        return done

    patch.setattr(pathlib.Path, "replace", replacing)


def once_docker_runs(patch, what):
    """Has `what` happen when a start is about to have its engine."""
    docker = subprocess.run

    def running(command, *args, **kwargs):
        if command[:2] == ["docker", "run"]:
            what()
        return docker(command, *args, **kwargs)

    patch.setattr(subprocess, "run", running)


def once_the_old_engine_is_gone(patch, what):
    """Has `what` happen when a start has removed the port's engine and written nothing yet."""
    real = VLLMServerManager._remove_old_engine

    def removing(self, *args):
        real(self, *args)
        what()

    patch.setattr(VLLMServerManager, "_remove_old_engine", removing)


@contextlib.contextmanager
def in_a_process(work):
    """Runs `work` in a process of its own, with this test's stand-ins; answers with its number."""
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", DeprecationWarning)  # Threads of the test runner.
        child = os.fork()
    if not child:
        try:
            work()
        finally:
            os._exit(3)
    try:
        yield child
    finally:
        # Only a child nobody has reaped is signalled: its number is still its own.
        with contextlib.suppress(ChildProcessError):
            if os.waitpid(child, os.WNOHANG) == (0, 0):
                os.kill(child, signal.SIGKILL)
                os.waitpid(child, 0)


def ends_killed(work):
    """Runs `work` in a process of its own that kills itself on the way."""
    with in_a_process(work) as child:
        _, status = os.waitpid(child, 0)
        assert os.WIFSIGNALED(status) and os.WTERMSIG(status) == signal.SIGKILL, status


def docker_answers(patch, what):
    """What docker says of the port's engine from now on: "it is gone", "it runs" or "nothing"."""
    docker = subprocess.run

    def answering(command, *args, **kwargs):
        if command[:3] != ["docker", "ps", "-q"]:
            return docker(command, *args, **kwargs)
        if what == "nothing":
            raise subprocess.TimeoutExpired(command, 10)
        running = "c0ffee\n" if what == "it runs" else ""
        return subprocess.CompletedProcess(command, 0, running, "")

    patch.setattr(subprocess, "run", answering)


def comes_next(monkeypatch, mgr, what, ends="cut off"):
    """The next command on the port; a start that ends before it has changed anything there."""
    if what != "a start":
        (mgr.stop_server if what == "a stop" else mgr.remove_server)(8000)
        return
    with monkeypatch.context() as patch:
        patch.setattr(AdvisorServeOnly, "admission", cut_off)
        with pytest.raises(SystemExit, match=ends):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)


def serve(mgr):
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)


needs_fork = pytest.mark.skipif(not hasattr(os, "fork"), reason="it needs a process it can fork")
NEXT = ["a start", "a stop", "a removal"]


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("docker_says", ["it is gone", "it runs", "nothing"])
def test_a_start_interrupted_as_it_writes_its_list_leaves_none_without_an_engine(
    verified, monkeypatch, engines, living_library, docker_says
):
    """#4932: the list is in place, and the interrupt comes before the start knows it."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    newer = install(commit="3" * 40)
    with monkeypatch.context() as patch:
        docker_answers(patch, docker_says)
        once_it_wrote_the_list(patch, interrupted)
        with pytest.raises(KeyboardInterrupt):
            serve(mgr)
    if docker_says == "it is gone":
        assert not gate_list().exists(), "the gate would give out what no engine has"
        return
    assert listed() == {"rust": AdapterServing.container_path(newer)}
    # What docker could not say then, it says to the next command.
    comes_next(monkeypatch, mgr, "a stop")
    assert gate_list().exists() is (docker_says == "it runs")


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
@pytest.mark.parametrize(
    "where", [once_the_old_engine_is_gone, once_it_wrote_the_list, once_docker_runs]
)
def test_whoever_comes_after_a_killed_start_withdraws_the_list_no_engine_has(
    verified, monkeypatch, engines, living_library, where, following
):
    """#4932: the old engine's list or the new one's; the next start may end before the port."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    newer = install(commit="3" * 40)
    with monkeypatch.context() as patch:
        where(patch, killed)
        ends_killed(lambda: serve(mgr))
    engines.clear()
    assert gate_list().exists(), "the case needs the list the killed start left"
    comes_next(monkeypatch, mgr, following)
    assert not gate_list().exists(), "the gate would give out what no engine has"
    serve(mgr)
    assert listed() == {"rust": AdapterServing.container_path(newer)}


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_a_killed_start_of_the_base_alone_leaves_no_list_of_the_engine_it_removed(
    verified, monkeypatch, engines, following
):
    """#4932: it writes no list, and the one of the engine before it has no engine any more."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    AdapterStore.drop("rust")
    with monkeypatch.context() as patch:
        once_the_old_engine_is_gone(patch, killed)
        ends_killed(lambda: serve(mgr))
    comes_next(monkeypatch, mgr, following)
    assert not gate_list().exists()


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_the_list_of_a_killed_start_is_known_after_an_adapter_was_taken_off_it(
    verified, monkeypatch, engines, following
):
    """#4932: `adapter remove` writes the list again; it is still the one no engine has."""
    install()
    install("cpp", commit="4" * 40)
    mgr, _ = quiet_server(monkeypatch, engines)
    with monkeypatch.context() as patch:
        once_it_wrote_the_list(patch, killed)
        ends_killed(lambda: serve(mgr))
    AdapterServing.withdraw("rust")
    assert list(listed()) == ["cpp"]
    comes_next(monkeypatch, mgr, following)
    assert not gate_list().exists()


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_a_silent_docker_leaves_a_killed_starts_list_to_the_command_after(
    verified, monkeypatch, engines, following
):
    """#4932: its engine may run, so nothing is decided until docker answers."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    with monkeypatch.context() as patch:
        once_it_wrote_the_list(patch, killed)
        ends_killed(lambda: serve(mgr))
    listing = gate_list().read_bytes()
    with monkeypatch.context() as patch:
        docker_answers(patch, "nothing")
        comes_next(monkeypatch, mgr, following)
        assert gate_list().read_bytes() == listing
    comes_next(monkeypatch, mgr, following)
    assert not gate_list().exists()


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_a_killed_start_whose_engine_runs_keeps_its_list(verified, monkeypatch, engines, following):
    """#4932: the engine came all the same; its list is no more in question from then on."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    with monkeypatch.context() as patch:
        once_docker_runs(patch, killed)
        ends_killed(lambda: serve(mgr))
    listing = gate_list().read_bytes()
    with monkeypatch.context() as patch:
        docker_answers(patch, "it runs")
        comes_next(monkeypatch, mgr, following)
    assert gate_list().read_bytes() == listing
    comes_next(monkeypatch, mgr, following)
    assert gate_list().read_bytes() == listing


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_the_list_of_a_start_that_still_runs_is_left_to_it(
    verified, monkeypatch, engines, following
):
    """#4932: its engine is not there yet, and docker says so; the start is alive."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    told, tell = os.pipe()

    def about_to_run():
        os.write(tell, b".")
        signal.pause()

    with monkeypatch.context() as patch:
        once_docker_runs(patch, about_to_run)
        with in_a_process(lambda: serve(mgr)) as child:
            os.close(tell)
            assert os.read(told, 1) == b".", "the start ended early"
            os.close(told)
            listing = gate_list().read_bytes()
            # #4349: a second start ends before it asks for anything, not where the others are cut off.
            patch.setattr(adapter_serving, "START_WAIT_S", 0.0, raising=False)
            comes_next(monkeypatch, mgr, following, "Another start is running on port 8000")
            assert os.waitpid(child, os.WNOHANG) == (0, 0), "the case needs the start alive"
            assert gate_list().read_bytes() == listing


def start_file(port=8000):
    """What a start on a port keeps open and locked."""
    return gate_list(port).with_name(f"{gate_list(port).name}.start")


def as_it_prepares(patch, what):
    """Has `what` happen when a start is about to make its library, its old engine still there."""
    patch.setattr(AdapterServing, "prepare", classmethod(lambda *_a, **_k: what()))


@contextlib.contextmanager
def a_start_that_is_held(monkeypatch, mgr, where, ended=None):
    """A start on port 8000 in a process of its own, waiting at `where`; yields how to let it go."""
    (told, tell), (going, go) = os.pipe(), os.pipe()

    def waits():
        os.write(tell, b".")
        os.read(going, 1)

    def start():
        with monkeypatch.context() as patch:
            where(patch, waits)
            serve(mgr)
            if ended is not None:
                ended.write_text("ended well", encoding="utf-8")

    try:
        with in_a_process(start) as child:
            os.close(tell)
            tell = None
            assert os.read(told, 1) == b".", "the start ended early"
            yield lambda: os.write(go, b".")
            assert ended is not None or os.waitpid(child, os.WNOHANG) == (0, 0), "it is not held"
    finally:
        for end in (told, tell, going, go):
            if end is not None:
                os.close(end)


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("where", [as_it_prepares, once_docker_runs])
def test_a_second_start_on_a_port_ends_before_it_changes_anything(
    verified, monkeypatch, engines, living_library, where
):
    """#4349: both would remove one container and run another under its name."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    running, prepared = dict(engines), []
    monkeypatch.setattr(adapter_serving, "START_WAIT_S", 0.2, raising=False)
    with a_start_that_is_held(monkeypatch, mgr, where):
        listing = gate_list().read_bytes()
        between(monkeypatch, lambda: prepared.append("a library"))
        with pytest.raises(SystemExit, match="Another start is running on port 8000"):
            serve(mgr)
        assert engines == running and not prepared
        assert gate_list().read_bytes() == listing


@needs_fork
@pytest.mark.usefixtures("airgap_off")
def test_a_second_start_on_a_port_goes_on_once_the_first_has_ended(
    verified, monkeypatch, tmp_path, capsys, engines, living_library
):
    """#4349: it says what it waits for, and its engine comes after the first one's."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    ended, seen = tmp_path / "ended", []
    with a_start_that_is_held(monkeypatch, mgr, once_docker_runs, ended) as let_go:
        once_docker_runs(monkeypatch, lambda: seen.append(ended.exists()))
        later = threading.Timer(0.5, let_go)
        later.start()
        serve(mgr)
        later.join()
    assert seen == [True], "both had their engines at once"
    assert flat("Another start is running on port 8000") in flat(capsys.readouterr().out)
    assert not start_file().exists()


@needs_fork
@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("where", [as_it_prepares, once_docker_runs])
def test_a_killed_start_leaves_its_port_to_the_next_one(
    verified, monkeypatch, engines, living_library, where
):
    """#4349: the system ends the lock with the process, and the next start clears the file away."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    monkeypatch.setattr(adapter_serving, "START_WAIT_S", 0.0, raising=False)
    with monkeypatch.context() as patch:
        where(patch, killed)
        ends_killed(lambda: serve(mgr))
    assert start_file().exists(), "a start is on record from before it prepares anything"
    serve(mgr)
    assert "dreamference-vllm-8000" in engines and not start_file().exists()


@needs_fork
@pytest.mark.usefixtures("airgap_off")
def test_a_start_does_not_keep_the_one_of_another_port_waiting(
    verified, monkeypatch, engines, living_library
):
    """#4349: each port has an engine, a list and a start of its own."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    monkeypatch.setattr(adapter_serving, "START_WAIT_S", 0.0, raising=False)
    with a_start_that_is_held(monkeypatch, mgr, as_it_prepares):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8001, background=False)
    assert "dreamference-vllm-8001" in engines


@pytest.mark.usefixtures("airgap_off")
def test_a_start_that_took_a_removed_start_file_takes_the_new_one(
    verified, monkeypatch, engines, living_library
):
    """#4349: the start before it removed the file between this one's opening and locking it."""
    install()
    real, left, open_to_others = file_lock.FileLock.lock, [start_file()], []

    def locking(_cls, handle, wait=True):
        if left and pathlib.Path(handle.name) == left[0]:
            left.pop().unlink()
        real(handle, wait)

    def asks():
        with start_file().open("a+", encoding="utf-8") as other:
            try:
                real(other, False)
            except BlockingIOError:
                return
        open_to_others.append("a second start would run too")

    mgr, _ = quiet_server(monkeypatch, engines, asks)
    monkeypatch.setattr(file_lock.FileLock, "lock", classmethod(locking))
    serve(mgr)
    assert not left and not open_to_others


def its_file_does_not_open(_patch):
    """A start file that nobody can open."""
    start_file().mkdir(parents=True)


def its_file_takes_no_lock(patch):
    """A start file on a disk that knows no locks."""
    real = file_lock.FileLock.lock

    def locking(_cls, handle, wait=True):
        if pathlib.Path(handle.name) == start_file():
            refused(errno.ENOLCK)
        real(handle, wait)

    patch.setattr(file_lock.FileLock, "lock", classmethod(locking))


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("adapters", [False, True])
@pytest.mark.parametrize("fails", [its_file_does_not_open, its_file_takes_no_lock])
def test_a_start_that_cannot_lock_its_port_ends_before_it_changes_anything(
    verified, monkeypatch, engines, living_library, fails, adapters
):
    """#4349: with no lock it might run beside another start, also when it serves no adapter."""
    if adapters:
        install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    running, folder, docker = dict(engines), tree(gate_list().parent), subprocess.run
    assert running and gate_list().exists() is adapters
    did = []

    def recording(command, *args, **kwargs):
        if command[:2] in (["docker", "rm"], ["docker", "stop"], ["docker", "run"]):
            did.append(command[:2])
        return docker(command, *args, **kwargs)

    with monkeypatch.context() as patch:
        fails(patch)
        patch.setattr(subprocess, "run", recording)
        patch.setattr(mgr, "_patch_engine_files", lambda *_a: did.append("the patched files"))
        as_it_prepares(patch, lambda: did.append("the library"))
        with pytest.raises(SystemExit, match="before it changed anything") as ended:
            serve(mgr)
    assert str(start_file()) in str(ended.value)
    assert not did and engines == running
    if start_file().is_dir():
        start_file().rmdir()
    start_file().unlink(missing_ok=True)
    assert tree(gate_list().parent) == folder
    serve(mgr)


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("adapters", [False, True])
@pytest.mark.parametrize("left", [b"\xff", b"\n[1, 2, \xc3", b"\x00\xfe\n", b"[" * 200_000])
def test_a_start_file_that_is_no_text_stops_no_start(
    verified, monkeypatch, engines, living_library, left, adapters
):
    """#4349: nobody holds it, so the next start takes the port and clears the file away."""
    if adapters:
        install()
    start_file().parent.mkdir(parents=True, exist_ok=True)
    start_file().write_bytes(left)
    open_to_others = []

    def asks():
        with start_file().open("ab") as other, contextlib.suppress(BlockingIOError):
            file_lock.FileLock.lock(other, wait=False)
            open_to_others.append("a second start would run too")

    mgr, _ = quiet_server(monkeypatch, engines, asks)
    serve(mgr)
    assert ("--lora-paths" in engines["dreamference-vllm-8000"]) is adapters
    assert not open_to_others and not start_file().exists()


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_a_list_named_beside_bytes_that_are_no_text_is_still_in_question(
    verified, monkeypatch, engines, living_library, following
):
    """#4349: what is spoilt counts for nothing, and what can be read counts as before."""
    install()
    install("cpp", commit="4" * 40)
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    stamp = json.dumps(AdapterLists.stamp(gate_list())).encode()
    start_file().write_bytes(b"\xff\xfe\n" + stamp + b"\n[1, \xc3")
    engines.clear()
    AdapterServing.withdraw("rust")
    assert list(listed()) == ["cpp"]
    comes_next(monkeypatch, mgr, following)
    assert not gate_list().exists() and not start_file().exists()


@pytest.mark.parametrize("fails", ["_is_at", "_keep_first_byte"])
def test_a_start_file_that_was_locked_and_not_kept_is_closed(monkeypatch, fails):
    """#4349: a handle left open would keep the port from every start after this one."""
    real, taken = AdapterIntents._free, []

    def taking(path):
        taken.append(real(path))
        return taken[-1]

    monkeypatch.setattr(AdapterIntents, "_free", taking)
    monkeypatch.setattr(AdapterIntents, fails, lambda *_a: refused(errno.EACCES))
    with pytest.raises(PermissionError):
        AdapterIntents.hold(gate_list(), 0, lambda: None)
    assert [handle.closed for handle in taken] == [True]


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("following", NEXT)
def test_a_start_that_ended_well_has_nothing_of_its_list_in_question(
    verified, monkeypatch, engines, following
):
    """#4932: only a start that broke off is looked after; an ordinary stop changes no list."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    listing = gate_list().read_bytes()
    comes_next(monkeypatch, mgr, following)
    assert gate_list().read_bytes() == listing


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("serving", ["adapters", "the base alone"])
def test_a_start_that_cannot_record_the_list_it_found_leaves_the_old_engine(
    verified, monkeypatch, engines, living_library, serving
):
    """#4932: without the intent, a start cut off after the removal would strand the list."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    listing, running = gate_list().read_bytes(), engines["dreamference-vllm-8000"]
    if serving == "adapters":
        install(commit="3" * 40)
    else:
        AdapterStore.drop("rust")
    removed, opening = [], pathlib.Path.open

    def denied(path, *args, **kwargs):
        if path.name.endswith(".start"):
            raise PermissionError(errno.EACCES, "Permission denied", str(path))
        return opening(path, *args, **kwargs)

    monkeypatch.setattr(pathlib.Path, "open", denied)
    once_the_old_engine_is_gone(monkeypatch, lambda: removed.append(True))
    with pytest.raises(SystemExit, match="not replaced"):
        serve(mgr)
    assert not removed and engines["dreamference-vllm-8000"] is running
    assert gate_list().read_bytes() == listing


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("serving", ["adapters", "the base alone"])
def test_the_list_is_on_record_also_when_its_lock_is_refused(
    verified, monkeypatch, engines, living_library, serving
):
    """#4932: the start goes on (#2212), so a cut off one must leave its list to the next."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    serve(mgr)
    if serving == "the base alone":
        AdapterStore.drop("rust")
    opening = pathlib.Path.open

    def denied(path, *args, **kwargs):
        if path.name.endswith(".lock") and path.parent == AdapterServing.gate_dir():
            refused(errno.EACCES)
        return opening(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(pathlib.Path, "open", denied)
        once_the_old_engine_is_gone(patch, interrupted)
        with pytest.raises(KeyboardInterrupt):
            serve(mgr)
    assert gate_list().exists(), "the case needs the list that could not be withdrawn"
    comes_next(monkeypatch, mgr, "a stop")
    assert not gate_list().exists(), "nobody is left to withdraw it"


@needs_fork
def test_the_helper_signals_no_child_it_has_already_reaped(monkeypatch):
    """#4932: the number of a reaped process may be another's by then."""
    send, signalled = os.kill, []

    def sending(number, what):
        signalled.append(number)
        send(number, what)

    monkeypatch.setattr(os, "kill", sending)
    ends_killed(lambda: send(os.getpid(), signal.SIGKILL))
    assert signalled == []


@pytest.mark.usefixtures("airgap_off")
def test_an_engine_whose_gate_did_not_start_has_no_adapters_and_no_list(
    verified, monkeypatch, engines, living_library
):
    """#4932: the engine then holds the public port itself, where nothing checks an adapter."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    monkeypatch.setattr(ModelGate, "start", lambda *_a: False)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    assert "--lora-paths" not in engines["dreamference-vllm-8000"]
    assert not gate_list().exists()


@pytest.mark.usefixtures("airgap_off")
def test_a_list_that_cannot_be_written_once_the_port_is_taken_has_the_base_served_alone(
    verified, monkeypatch, capsys, engines, living_library
):
    """#4932: neither the old engine's list nor an engine with adapters that no gate checks."""
    install()
    mgr, gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    install(commit="3" * 40)
    capsys.readouterr()

    def disk_is_full():
        monkeypatch.setattr(AdapterServing, "_write", lambda *_a: refused(errno.ENOSPC))

    between(monkeypatch, disk_is_full)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    assert "--lora-paths" not in engines["dreamference-vllm-8000"]
    assert "--base-only" in gates[-1] and not gate_list().exists()
    assert flat("Adapters are not served at this start") in flat(capsys.readouterr().out)


@pytest.mark.filterwarnings("ignore::ResourceWarning")
def test_the_hold_on_a_library_is_in_its_starts_answer(verified, ordinary_account):
    """#2016: nothing but the answer keeps it, so it ends with the answer, released or not."""
    install()
    answer = prepare()
    folder, token = AdapterServing.gate_dir(), answer.library.name
    assert AdapterGenerations.leased(folder, token)
    del answer
    gc.collect()
    assert not AdapterGenerations.leased(folder, token)


def test_a_killed_start_and_a_silent_docker_decide_what_a_sweep_removes(
    verified, ordinary_account, monkeypatch
):
    """#2211: the lease ends with its process; what Docker does not answer is not guessed."""
    install()
    assert start() is True
    generation = own_folder() / ("a" * 16)
    generation.mkdir()
    code = (
        "import sys, pathlib\n"
        "from dreamference.vllm_server.adapter_generations import AdapterGenerations\n"
        "held = AdapterGenerations.lease(pathlib.Path(sys.argv[1]), 'a' * 16)\n"
        "print('leased', flush=True)\n"
        "sys.stdin.read()\n"
    )
    child = subprocess.Popen(
        [sys.executable, "-c", code, str(AdapterServing.gate_dir())],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        cwd=pathlib.Path(__file__).parent.parent,
    )
    try:
        assert child.stdout.readline().strip() == "leased"
        AdapterServing.sweep_libraries()
        assert generation.is_dir(), "its start still runs"
    finally:
        child.kill()
        child.communicate()
    for answer in (OSError("no docker"), subprocess.TimeoutExpired("docker", 1), None):

        def silent(command, *_args, answer=answer, **_kwargs):
            if answer is not None:
                raise answer
            return subprocess.CompletedProcess(command, 1, "", "cannot connect")

        with monkeypatch.context() as patch:
            patch.setattr(subprocess, "run", silent)
            AdapterServing.sweep_libraries()
        assert generation.is_dir(), "removed although Docker did not answer"
    AdapterServing.sweep_libraries()
    assert not generation.exists() and published().is_file()
    assert not list((AdapterServing.gate_dir() / "adapter-library.starts").iterdir())


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("why", ["preparation fails", "nothing to serve"])
def test_the_gate_of_a_base_only_engine_reads_no_list_an_earlier_start_left(
    verified, ordinary_account, monkeypatch, engines, why
):
    """#2212: neither the lock nor the list can be touched; the gate goes by this start's answer."""
    install()
    assert start() is True
    if why == "nothing to serve":
        AdapterStore.drop("rust")
    real_open, real_unlink = pathlib.Path.open, pathlib.Path.unlink

    def opening(path, *args, **kwargs):
        # The gate's own locks: without the advisor's, a start is refused as a whole.
        if path.name.endswith(".lock") and path.parent == AdapterServing.gate_dir():
            refused(errno.EACCES)
        return real_open(path, *args, **kwargs)

    def unlink(path, *args, **kwargs):
        if path == gate_list():
            refused(errno.EACCES)
        return real_unlink(path, *args, **kwargs)

    mgr, gates = quiet_server(monkeypatch, engines)
    with monkeypatch.context() as patch:
        patch.setattr(pathlib.Path, "open", opening)
        patch.setattr(pathlib.Path, "unlink", unlink)
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=False)
    (engine,) = engines.values()
    assert "--lora-paths" not in engine
    assert gate_list().is_file(), "the case needs the old list"
    hub = f"{ModelDownloader.get_hf_cache_dir()}:{ModelDownloader.CONTAINER_HF_HUB_DIR}:ro"
    assert hub not in gates[0], "the gate mounts the hub for adapters its engine lacks"
    # The gate itself, given that command line, on that folder.
    seen = []

    async def serve(service):
        seen.append(service.adapters.listing())

    monkeypatch.setattr(ModelGateService, "serve", serve)
    line = ["--listen", "127.0.0.1:0", "--upstream", "127.0.0.1:9"]
    line += ["--state", str(AdapterServing.gate_dir())]
    own = ["--adapter-list", gate_list().name]
    model_gate_service.main([*line, *own])
    assert seen.pop() is not None, "without the flag the old list would be served"
    model_gate_service.main([*line, *own, *(part for part in gates[0] if part == "--base-only")])
    assert seen == [None], "the gate advertises adapters its engine lacks"


@pytest.mark.usefixtures("airgap_off")
def test_the_gate_of_an_engine_with_adapters_reads_their_list(
    verified, ordinary_account, monkeypatch, engines
):
    install()
    mgr, gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=False)
    (engine,) = engines.values()
    assert flag(engine, "--lora-paths") == "rust=lora.rust"
    hub = f"{ModelDownloader.get_hf_cache_dir()}:{ModelDownloader.CONTAINER_HF_HUB_DIR}:ro"
    assert hub in gates[0] and "--base-only" not in gates[0]


@pytest.mark.parametrize("number", [errno.EACCES, errno.EIO])
@pytest.mark.parametrize("step", ["base only", "with adapters"])
def test_a_start_ends_where_windows_never_grants_a_lock(
    verified, ordinary_account, monkeypatch, step, number
):
    """#1706: old adapter state must not hold up a start, with adapters or without."""
    install()
    assert start() is True
    over = threading.Event()

    def locking(_fileno, mode, _length):
        if mode != 0 and not over.is_set():
            refused(number)

    fake = types.SimpleNamespace(LK_UNLCK=0, LK_LOCK=1, LK_NBLCK=2, locking=locking)
    monkeypatch.setattr(file_lock, "fcntl", None)
    monkeypatch.setattr(file_lock, "msvcrt", fake)
    for name in ("LIBRARY_WAIT_S", "LIST_WAIT_S"):
        monkeypatch.setattr(adapter_serving, name, 0.2, raising=False)
    if step == "base only":
        AdapterStore.drop("rust")
    answers = []

    def run():
        answers.append(prepare())
        AdapterServing.sweep_libraries(answers[0])

    worker = threading.Thread(target=run, daemon=True)
    worker.start()
    try:
        worker.join(5)
        assert not worker.is_alive(), "the start still waits for the lock"
    finally:
        over.set()
        worker.join(10)
    assert [not answer.refused for answer in answers] == [step == "base only"]


@pytest.mark.parametrize("named", ["../../outside", "", "earlier", "absolute", "a link"])
def test_a_library_the_list_names_is_mounted_only_when_it_is_the_gates_own(
    verified, ordinary_account, tmp_path, named
):
    """#4059: the record is a file; a folder it names is checked like a new one."""
    install()
    assert start() is True
    outside = AdapterServing.gate_dir().parent / "outside"
    for folder in (outside, own_folder() / "earlier"):
        folder.mkdir()
    if named == "a link":
        named = "b" * 16
        lead(own_folder() / named, outside)
    path = gate_list()
    record = json.loads(path.read_text(encoding="utf-8"))
    record["library"] = str(outside) if named == "absolute" else named
    path.write_text(json.dumps(record), encoding="utf-8")
    with pytest.raises(OSError, match="this gate"):
        launch_line()


def test_a_removal_does_not_bring_back_the_list_of_before(verified, monkeypatch):
    """#2016: `adapter remove` changes the list a start may be writing at the same moment."""
    entries = [install(), install("cpp", commit="4" * 40)]
    recipe = {"max_loaded_loras": 2}
    AdapterServing.publish(BASE, entries[:1], recipe, port=8000)
    writing, go_on = threading.Event(), threading.Event()
    real = AdapterServing._write

    def write(*args):
        if threading.current_thread().name == "first":
            writing.set()
            assert go_on.wait(10)
        real(*args)

    monkeypatch.setattr(AdapterServing, "_write", write)
    in_threads(
        lambda: AdapterServing.withdraw("rust"),
        lambda: AdapterServing.publish(BASE, entries[1:], recipe, port=8000),
        writing,
        go_on,
    )
    record = json.loads(gate_list().read_text(encoding="utf-8"))
    assert list(record["adapters"]) == ["cpp"]


@pytest.mark.skipif(sys.platform == "win32", reason="it needs the right to make symbolic links")
def test_where_links_work_the_hub_is_the_library_as_before(verified, monkeypatch):
    install()
    hub = ModelDownloader.get_hf_cache_dir()
    assert start() is True
    listing, line = gate_list().read_bytes(), launch_line()
    assert {path.name for path in AdapterServing.gate_dir().iterdir()} == {
        gate_list().name,
        KEY_FILE,
        "library-links.json",
        "adapter-library.starts",
        "adapter-library.lock",
        f"{gate_list().name}.lock",
        f"{KEY_FILE}.lock",
    }
    # The same on Windows once the right is there; a library of an earlier start goes.
    monkeypatch.setattr(adapter_serving, "WINDOWS_OS", os.name)
    (own_folder() / "earlier" / "lora.rust").mkdir(parents=True)
    assert start() is True
    AdapterServing.sweep_libraries(True)
    assert (hub / "lora.rust").is_symlink() and not list(own_folder().iterdir())
    assert gate_list().read_bytes() == listing
    assert launch_line() == line and "/ragon-adapters" not in " ".join(line)


@pytest.mark.parametrize("links", ["links", "no links"])
def test_a_snapshot_outside_the_hub_is_not_served_by_ragon_serve(
    monkeypatch, capsys, request, links
):
    if links == "no links":
        request.getfixturevalue("ordinary_account")
    monkeypatch.setattr(
        AdapterServing,
        "launch_adapters",
        classmethod(lambda cls, key: [{"name": "far", "snapshot": "/elsewhere/far"}]),
    )
    assert AdapterServing.prepare(
        DEFAULT_MODEL_ALIAS, "image", gated=True, port=8000, engine="ragon"
    ).refused
    assert flat("far is outside the hub") in flat(capsys.readouterr().out)
    assert not gate_list().exists()


def test_prepare_for_ragon_serve_names_the_engine_and_patches_nothing(
    verified, monkeypatch, tmp_path
):
    # The product makes a symbolic link here, which an ordinary Windows user may not (#2872).
    try:
        (tmp_path / "may-link").symlink_to(tmp_path, target_is_directory=True)
    except (OSError, pytest.skip.Exception):
        pytest.skip("#1706: the product makes a symlink this Windows account may not make")
    monkeypatch.setattr(
        SGLangRuntimePatcher, "prepare", classmethod(lambda cls, image, patches: "never called")
    )
    install()
    assert in_the_hub(taking_the_port())
    listing = json.loads(gate_list().read_text(encoding="utf-8"))
    assert listing["engine"] == "ragon" and "rust" in listing["adapters"]
    # The same adapters on SGLang carry no engine name: the gate rewrites the id as before.
    monkeypatch.setattr(
        SGLangRuntimePatcher, "prepare", classmethod(lambda cls, image, patches: None)
    )
    taking_the_port(engine=SGLANG)
    assert "engine" not in json.loads(gate_list().read_text(encoding="utf-8"))


def test_adapter_serving_withdraw_removes_only_the_named_adapter(monkeypatch, tmp_path):
    # A withdraw reads the list from disk and pops only the named adapter. A missing list is no
    # list; one that cannot be read, or whose adapters are not a dict, is refused and untouched.
    state = tmp_path / "gate"
    state.mkdir()
    monkeypatch.setattr(AdapterServing, "gate_dir", classmethod(lambda cls: state))
    AdapterServing.withdraw("rust")
    assert not (state / LIST_FILE).exists()
    (state / LIST_FILE).write_text("not json", encoding="utf-8")
    with pytest.raises(OSError, match=LIST_FILE):
        AdapterServing.withdraw("rust")
    assert (state / LIST_FILE).read_text(encoding="utf-8") == "not json"
    (state / LIST_FILE).write_text(json.dumps({"base": BASE, "adapters": []}), encoding="utf-8")
    with pytest.raises(OSError, match=LIST_FILE):
        AdapterServing.withdraw("rust")
    assert json.loads((state / LIST_FILE).read_text(encoding="utf-8"))["adapters"] == []
    listing = {"base": BASE, "adapters": {"rust": {"path": "/x"}, "cpp": {"path": "/y"}}}
    (state / LIST_FILE).write_text(json.dumps(listing), encoding="utf-8")
    AdapterServing.withdraw("rust")
    assert json.loads((state / LIST_FILE).read_text(encoding="utf-8")) == {
        "base": BASE,
        "adapters": {"cpp": {"path": "/y"}},
    }


def _require_symlinks(tmp_path: pathlib.Path) -> None:
    try:
        probe = tmp_path / "may-link"
        probe.symlink_to(tmp_path, target_is_directory=True)
        probe.unlink()
    except (OSError, pytest.skip.Exception):
        pytest.skip("#1706: the product makes a symlink this Windows account may not make")


def _record_protected_unlinks(monkeypatch, protected: set[pathlib.Path]) -> list[str]:
    attempted: list[str] = []
    real_path_unlink = pathlib.Path.unlink
    real_os_unlink = os.unlink

    def observe_path_unlink(self: pathlib.Path, missing_ok: bool = False) -> None:
        if self in protected:
            attempted.append(self.name)
            return
        real_path_unlink(self, missing_ok=missing_ok)

    def observe_os_unlink(path, *args, **kwargs) -> None:
        candidate = pathlib.Path(os.fsdecode(path))
        if candidate in protected:
            attempted.append(candidate.name)
            return
        real_os_unlink(path, *args, **kwargs)

    monkeypatch.setattr(pathlib.Path, "unlink", observe_path_unlink)
    monkeypatch.setattr(os, "unlink", observe_os_unlink)
    return attempted


def test_prepare_for_ragon_serve_keeps_user_backups_and_unlisted_shortcuts(
    verified, monkeypatch, tmp_path
):
    _require_symlinks(tmp_path)
    entry = install()
    install("cpp")
    hub = ModelDownloader.get_hf_cache_dir()

    backup = hub / "lora.backup"
    backup.mkdir()
    (backup / ".ragon-linked").write_bytes(b"1")
    (backup / "notes.txt").write_bytes(b"personal")

    unfinished = hub / ".lora.rust.backup.ragon-unfinished"
    unfinished.mkdir()
    (unfinished / ".ragon-linked").write_bytes(b"1")
    (unfinished / "weights").write_bytes(b"backup")

    source = AdapterInstaller.folder_of(entry)
    personal = hub / "lora.personal-shortcut"
    personal.symlink_to(source, target_is_directory=True)
    original_target = personal.readlink()
    backup_link = hub / "lora.backup-shortcut"
    backup_link.symlink_to("lora.backup", target_is_directory=True)
    offline_link = hub / "lora.offline-shortcut"
    offline_link.symlink_to("../offline-backup", target_is_directory=True)
    short_link = hub / "lora.short-shortcut"
    short_link.symlink_to("models--removed", target_is_directory=True)

    protected = {personal, backup_link, offline_link, short_link}
    attempted = _record_protected_unlinks(monkeypatch, protected)
    assert start() is True
    assert (hub / "lora.cpp").is_symlink()

    # Drop cpp from the store while leaving its snapshot folder on disk, then refresh.
    AdapterStore.drop("cpp")
    # The first start leaves the names of the engine it replaces; the next one finds them free.
    assert start() is True and start() is True

    assert attempted == [], f"startup attempted to unlink unlisted user shortcuts: {attempted}"
    assert personal.readlink() == original_target
    assert personal.samefile(source)
    assert backup_link.readlink() == pathlib.Path("lora.backup")
    assert offline_link.readlink() == pathlib.Path("../offline-backup")
    assert {p.name: p.read_bytes() for p in backup.iterdir()} == {
        ".ragon-linked": b"1",
        "notes.txt": b"personal",
    }
    assert {p.name: p.read_bytes() for p in unfinished.iterdir()} == {
        ".ragon-linked": b"1",
        "weights": b"backup",
    }
    assert (hub / "lora.rust").readlink() == pathlib.Path(entry["snapshot"])
    assert not (hub / "lora.cpp").is_symlink()
    assert short_link.readlink() == pathlib.Path("models--removed")


def test_prepare_for_ragon_serve_keeps_a_user_shortcut_to_a_missing_snapshot(verified, tmp_path):
    _require_symlinks(tmp_path)
    install()
    install("cpp")
    hub = ModelDownloader.get_hf_cache_dir()
    shortcut = hub / "lora.personal-offline"
    target = pathlib.Path("models--other--adapter") / "snapshots" / ("3" * 40)
    shortcut.symlink_to(target, target_is_directory=True)
    assert start() is True
    assert shortcut.is_symlink() and shortcut.readlink() == target

    # A recorded alias goes when its adapter does, also when its snapshot is already missing.
    AdapterStore.drop("cpp")
    shutil.rmtree(hub / "models--dreamference--ragon-cpp")
    assert (hub / "lora.cpp").is_symlink()
    # The first start leaves the names of the engine it replaces; the next one finds them free.
    assert start() is True and start() is True
    assert not (hub / "lora.cpp").is_symlink()
    assert shortcut.is_symlink() and shortcut.readlink() == target


@pytest.mark.parametrize("legacy", [False, True])
def test_switching_hubs_keeps_a_live_shortcut_listed_by_the_previous_hub(
    verified, monkeypatch, tmp_path, legacy
):
    _require_symlinks(tmp_path)
    entry = install()
    assert start() is True
    if legacy:
        gate = AdapterServing.gate_dir()
        (gate / "library-links.json").unlink()
        listing = gate_list()
        record = json.loads(listing.read_text(encoding="utf-8"))
        record.pop("library_hub", None)
        listing.write_text(json.dumps(record), encoding="utf-8")

    hub = tmp_path / "second-hub"
    monkeypatch.setenv("HF_HUB_CACHE", str(hub))
    AdapterStore.drop("rust")
    install("cpp")
    target = pathlib.Path(entry["snapshot"])
    (hub / target).mkdir(parents=True)
    shortcut = hub / "lora.rust"
    shortcut.symlink_to(target, target_is_directory=True)

    assert start() is True
    assert shortcut.readlink() == target
    assert shortcut.is_dir()
    assert (hub / "lora.cpp").is_dir()


def test_an_unscoped_gate_list_cannot_replace_an_occupied_alias(verified, tmp_path):
    _require_symlinks(tmp_path)
    old = install()
    assert start() is True
    gate = AdapterServing.gate_dir()
    (gate / "library-links.json").unlink()
    listing = gate_list()
    record = json.loads(listing.read_text(encoding="utf-8"))
    record.pop("library_hub", None)
    listing.write_text(json.dumps(record), encoding="utf-8")

    newer = install(commit="4" * 40)
    assert start() is True
    alias = ModelDownloader.get_hf_cache_dir() / "lora.rust"
    assert alias.readlink() == pathlib.Path(old["snapshot"])
    assert published().is_relative_to(own_folder())
    assert published().samefile(AdapterInstaller.folder_of(newer) / published().name)


def recorded_links():
    """The names in the hub that this gate's folder has on record as made here."""
    records = json.loads((AdapterServing.gate_dir() / "library-links.json").read_text("utf-8"))
    return records.get(str(ModelDownloader.get_hf_cache_dir().resolve()), {})


def served_beside_the_hub(entry, port=8000):
    """A start that leaves the hub's name alone and has the entry's files in its own library."""
    answer = prepare(port)
    AdapterServing.confirm(answer, port)
    AdapterServing.release(answer)
    assert not answer.refused and answer.adapters
    assert answer.library is not None, "the engine is given a name in the hub that is not Ragon's"
    weights = answer.library / "lora.rust" / "adapter_model.safetensors"
    return weights.samefile(AdapterInstaller.folder_of(entry) / weights.name)


def test_a_link_found_at_the_wanted_name_stays_the_users(verified, tmp_path):
    """#2006: where it leads does not say who made it; what 0.9.0 to 0.9.11 left counts so too."""
    _require_symlinks(tmp_path)
    entry = install()
    alias = ModelDownloader.get_hf_cache_dir() / "lora.rust"
    alias.symlink_to(entry["snapshot"], target_is_directory=True)
    assert not (AdapterServing.gate_dir() / "library-links.json").exists()

    # The same version twice, a new one, and that one again after a restart.
    newer = "4" * 40
    for commit in (None, None, newer, newer):
        wanted = entry if commit is None else install(commit=commit)
        assert served_beside_the_hub(wanted)
        assert alias.readlink() == pathlib.Path(entry["snapshot"]), "the user's link was replaced"
        assert "lora.rust" not in recorded_links(), "the user's link is on record as Ragon's"
    # Nor does it go with the adapter.
    AdapterStore.drop("rust")
    install("cpp")
    assert start() is True
    assert alias.readlink() == pathlib.Path(entry["snapshot"])


def test_a_second_home_never_takes_over_the_link_of_a_living_start(verified, two_gates, tmp_path):
    """#2016: two homes share the hub and nothing else, so neither sees what the other serves."""
    _require_symlinks(tmp_path)
    entry = install()
    alias = ModelDownloader.get_hf_cache_dir() / "lora.rust"
    first = prepare(8000)
    try:
        assert not first.refused and first.library is None, "the case needs the hub's name in use"
        two_gates["gate"] = "two"
        for commit in (None, "3" * 40):
            wanted = entry if commit is None else install(commit=commit)
            assert served_beside_the_hub(wanted, 8001)
            assert alias.readlink() == pathlib.Path(entry["snapshot"]), "a living start reads it"
            assert "lora.rust" not in recorded_links()
    finally:
        AdapterServing.release(first)


@pytest.mark.parametrize("old_snapshot", ["present", "missing"])
def test_the_first_start_after_an_update_replaces_the_alias_of_an_older_adapter(
    verified, tmp_path, old_snapshot
):
    _require_symlinks(tmp_path)
    install()
    hub = ModelDownloader.get_hf_cache_dir()
    alias = hub / "lora.rust"
    assert start() is True
    # The older version kept the gate's list and had no link record.
    (AdapterServing.gate_dir() / "library-links.json").unlink()
    newer = install(commit="4" * 40)
    if old_snapshot == "missing":
        shutil.rmtree(hub / "models--dreamference--ragon-rust" / "snapshots" / COMMIT)

    # The first start leaves the names of the engine it replaces; the next one finds them free.
    assert start() is True and start() is True
    assert alias.readlink() == pathlib.Path(newer["snapshot"])


def test_the_list_from_before_the_ports_does_not_hold_its_names_for_ever(verified, tmp_path):
    """#2006, #2016: an update leaves `adapters.json` there; it is no other gate's list."""
    _require_symlinks(tmp_path)
    install()
    assert start() is True
    gate_list().replace(AdapterServing.gate_dir() / LIST_FILE)
    alias = ModelDownloader.get_hf_cache_dir() / "lora.rust"
    # At the first start after the update, and when this gate has a list of its own beside it.
    for commit in ("4" * 40, "5" * 40):
        newer = install(commit=commit)
        # The names on this gate's own list are free from the second start on.
        assert start() is True and start() is True
        assert (AdapterServing.gate_dir() / LIST_FILE).is_file(), "the case needs the old list"
        assert alias.readlink() == pathlib.Path(newer["snapshot"])


@pytest.mark.parametrize("kind", ["user-shortcut", "user-folder"])
def test_prepare_for_ragon_serve_refuses_to_replace_user_entry_at_adapter_name(
    verified, tmp_path, kind
):
    """#2006: the user's entry stays; #1706: the adapter is served from the gate's own library."""
    _require_symlinks(tmp_path)
    entry = install()
    hub = ModelDownloader.get_hf_cache_dir()
    assert start() is True

    alias = hub / "lora.rust"
    alias.unlink()
    if kind == "user-shortcut":
        (hub / "lora.backup").mkdir()
        alias.symlink_to("lora.backup", target_is_directory=True)
    else:
        alias.mkdir()
        (alias / "notes.txt").write_text("mine", encoding="utf-8")

    assert start() is True
    assert published().is_relative_to(own_folder())
    assert published().samefile(AdapterInstaller.folder_of(entry) / published().name)
    if kind == "user-shortcut":
        assert alias.readlink() == pathlib.Path("lora.backup")
    else:
        assert (alias / "notes.txt").read_text(encoding="utf-8") == "mine"


def test_prepare_for_ragon_serve_refuses_corrupt_link_record(verified, capsys, tmp_path):
    _require_symlinks(tmp_path)
    install()
    hub = ModelDownloader.get_hf_cache_dir()
    hub.mkdir(parents=True, exist_ok=True)
    (hub / "lora.backup").mkdir()
    shortcut = hub / "lora.personal-shortcut"
    shortcut.symlink_to("lora.backup", target_is_directory=True)

    state = AdapterServing.gate_dir()
    state.mkdir(parents=True, exist_ok=True)
    record_path = state / "library-links.json"
    record_path.write_text('{"unfinished":', encoding="utf-8")

    assert start() is False
    assert "Adapters are not served at this start" in " ".join(capsys.readouterr().out.split())
    assert not (hub / "lora.rust").is_symlink()
    assert shortcut.readlink() == pathlib.Path("lora.backup")
    assert record_path.read_text(encoding="utf-8") == '{"unfinished":'
    assert not gate_list().exists()


def test_after_an_engine_restart_room_is_made_from_what_the_new_engine_holds(gate):
    for name in ("rust", "cpp"):
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+{name}"})
    # The new process was started with another pair; the engine holds two at most.
    Engine.loaded = ["cpp", "ts"]
    Engine.seen = []
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert [entry[1] for entry in Engine.seen if entry[0] == "POST"] == [
        "/unload_lora_adapter",
        "/load_lora_adapter",
        "/v1/responses",
    ]
    assert len(Engine.loaded) == 2 and "rust" in Engine.loaded


def test_an_adapter_the_restarted_engine_was_given_is_not_loaded_again(gate):
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    Engine.loaded = ["cpp"]
    Engine.seen = []
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+cpp"})
    assert [entry[1] for entry in Engine.seen if entry[0] == "POST"] == ["/v1/responses"]


def test_a_loaded_adapter_does_not_wait_behind_another_adapters_load(gate):
    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    Engine.load_seconds = 3.0
    Engine.seen = []
    with ThreadPoolExecutor(max_workers=1) as workers:
        loading = workers.submit(call, gate["port"], "/v1/responses", {"model": f"{BASE}+cpp"})
        deadline = time.monotonic() + 10
        while not any(entry[1] == "/load_lora_adapter" for entry in list(Engine.seen)):
            assert time.monotonic() < deadline, "the load never began"
            time.sleep(0.01)
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
        assert "cpp" not in Engine.loaded, "the loaded adapter waited for the other's load"
        loading.result(timeout=20)
    assert Engine.loaded == ["rust", "cpp"]


@pytest.mark.parametrize("remembered", [True, False], ids=["remembered", "first-use"])
@pytest.mark.parametrize(
    "answer",
    [b"broken", b"{}", b'{"data":null}', b'{"data":42}', b'{"data":["rust"]}', b'{"data":[{}]}'],
    ids=["no-json", "no-data", "data-null", "data-a-number", "card-a-string", "card-without-id"],
)
def test_an_unusable_list_of_models_is_a_503_and_nothing_is_sent(gate, answer, remembered):
    if remembered:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    held = list(Engine.loaded)
    Engine.models, Engine.seen = answer, []
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert refused.value.code == 503
    assert json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    assert {entry[0] for entry in Engine.seen} == {"GET"} and Engine.loaded == held
    # The engine says it again: the next request is served.
    Engine.models = None
    assert b"rust" in call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})


def test_an_engine_with_an_empty_list_is_given_the_adapter(gate):
    Engine.models = b'{"data":[]}'
    assert b"rust" in call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert [entry[1] for entry in Engine.seen] == [
        "/v1/models",
        "/load_lora_adapter",
        "/v1/responses",
    ]


def test_an_adapter_that_made_room_is_loaded_again_when_it_is_asked_for(gate):
    for name in ("rust", "cpp", "ts", "rust"):
        answer = call(gate["port"], "/v1/responses", {"model": f"{BASE}+{name}"})
        assert answer == f'data: {{"model":"{BASE}+{name}"}}\n\n'.encode()
    changes = [
        (entry[1], entry[3]["lora_name"])
        for entry in Engine.seen
        if entry[1] in ("/load_lora_adapter", "/unload_lora_adapter")
    ]
    assert changes == [
        ("/load_lora_adapter", "rust"),
        ("/load_lora_adapter", "cpp"),
        ("/unload_lora_adapter", "rust"),
        ("/load_lora_adapter", "ts"),
        ("/unload_lora_adapter", "cpp"),
        ("/load_lora_adapter", "rust"),
    ]


def test_the_answer_comes_from_the_weights_of_the_adapter_that_was_asked_for(gate, monkeypatch):
    def from_weights(self, body):
        # The weights of the load, not the name in the request, make the answer.
        name = body.get("model", "").partition(":")[2]
        loads = [entry[3] for entry in Engine.seen if entry[1] == "/load_lora_adapter"]
        path = next(
            (load["lora_path"] for load in reversed(loads) if load["lora_name"] == name), ""
        )
        if not path:
            return b"base"
        return b"weights of " + (pathlib.Path(path) / "adapter_model.safetensors").read_bytes()

    monkeypatch.setattr(Engine, "generation", from_weights)

    def ask(name):
        return call(gate["port"], "/v1/responses", {"model": f"{BASE}+{name}"})

    assert [ask("rust"), ask("cpp")] == [b"weights of rust", b"weights of cpp"]
    # A new process holds neither, and knows nothing of the loads before it.
    Engine.loaded, Engine.seen = [], []
    assert [ask("cpp"), ask("rust")] == [b"weights of cpp", b"weights of rust"]


def test_an_engine_that_refuses_the_adapter_at_the_last_moment_is_heard(gate, monkeypatch):
    listed = Engine.do_GET

    def restart_after_the_list(self):
        listed(self)
        Engine.loaded = []

    call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    monkeypatch.setattr(Engine, "do_GET", restart_after_the_list)
    Engine.seen = []
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert (refused.value.code, refused.value.read()) == (400, b"not loaded")
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/v1/responses"]


@pytest.mark.parametrize(
    "answer",
    [
        b'{"object":"list","data":42,"more":1}',
        b'{"object":"list","data":"rust","more":1}',
        b'{"object":"list","more":1}',
    ],
    ids=["data-a-number", "data-a-string", "no-data"],
)
def test_the_public_list_without_a_list_of_models_is_that_of_an_unreadable_answer(gate, answer):
    lists = []
    for body in (b"broken", answer):
        Engine.models = body
        lists.append(json.loads(call(gate["port"], "/v1/models", method="GET")))
    assert lists[1] == lists[0] == {"object": "list", "data": []}


OK: Final[bytes] = b"HTTP/1.1 200 OK\r\nConnection: close\r\n"
REFUSED: Final[bytes] = b'{"success": false, "message": "in use"}'


def cut_answers(body):
    """A 200 whose sender closes before the end, once in each place where an answer can be cut."""
    length = OK + b"Content-Length: %d\r\n\r\n" % len(body)
    chunked = OK + b"Transfer-Encoding: chunked\r\n\r\n%x\r\n" % len(body)
    return {
        "in-the-head": length[:-4],
        "length-no-body": length,
        "length": length + body[:-1],
        "chunked-no-body": OK + b"Transfer-Encoding: chunked\r\n\r\n",
        "chunked-in-a-chunk": chunked + body[:-1],
        "chunked-without-its-end": chunked + body + b"\r\n",
    }


@pytest.mark.parametrize("where", cut_answers(b""))
def test_an_unload_answer_that_ends_early_is_a_503_and_no_load(gate, where):
    port = gate["port"]
    for name in ("rust", "cpp"):
        call(port, "/v1/responses", {"model": f"{BASE}+{name}"})
    Engine.raw, Engine.seen = {"/unload_lora_adapter": cut_answers(REFUSED)[where]}, []
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(port, "/v1/responses", {"model": f"{BASE}+ts"})
    assert refused.value.code == 503
    assert json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/unload_lora_adapter"]
    # Its place stayed occupied: it is served without a load, and room is made when it can be.
    Engine.raw, Engine.seen = {}, []
    assert b"rust" in call(port, "/v1/responses", {"model": f"{BASE}+rust"})
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/v1/responses"]
    assert b"ts" in call(port, "/v1/responses", {"model": f"{BASE}+ts"})
    assert Engine.loaded == ["rust", "ts"]


@pytest.mark.parametrize("where", cut_answers(b""))
def test_a_load_answer_that_ends_early_is_a_503_and_nothing_is_generated(gate, where):
    Engine.raw = {"/load_lora_adapter": cut_answers(REFUSED)[where]}
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert refused.value.code == 503
    assert json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/load_lora_adapter"]
    # The load went through all the same: the engine says so, and it is not loaded again.
    Engine.raw, Engine.loaded, Engine.seen = {}, ["rust"], []
    assert b"rust" in call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert [entry[1] for entry in Engine.seen] == ["/v1/models", "/v1/responses"]


@pytest.mark.parametrize("where", cut_answers(b""))
def test_a_list_of_models_that_ends_early_is_a_503_and_nothing_is_sent(gate, where):
    # Cut before its last byte or chunk, it still reads as an engine without adapters.
    Engine.raw = {"/v1/models": cut_answers(b'{"data":[]}\n')[where]}
    with pytest.raises(urllib.error.HTTPError) as refused:
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+rust"})
    assert refused.value.code == 503
    assert json.load(refused.value)["error"]["code"] == "adapter_unavailable"
    assert {entry[1] for entry in Engine.seen} == {"/v1/models"}


@pytest.mark.parametrize(
    "answer",
    [
        OK + b"Content-Length: 0\r\n\r\n",
        OK + b"Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        OK + b"\r\n",
    ],
    ids=["length", "chunked", "until-the-close"],
)
def test_a_whole_answer_without_a_body_is_a_success(gate, monkeypatch, answer):
    # An answer written as it is changes nothing in the stand-in, so its own limit must not refuse.
    monkeypatch.setattr(Engine, "limit", 3)
    for name in ("rust", "cpp"):
        call(gate["port"], "/v1/responses", {"model": f"{BASE}+{name}"})
    Engine.raw, Engine.seen = {"/unload_lora_adapter": answer}, []
    assert b"ts" in call(gate["port"], "/v1/responses", {"model": f"{BASE}+ts"})
    assert [entry[1] for entry in Engine.seen] == [
        "/v1/models",
        "/unload_lora_adapter",
        "/load_lora_adapter",
        "/v1/responses",
    ]


# -- one list per gate, and what cannot be read is not absent -------------------------------------


@pytest.fixture
def gate_of(monkeypatch):
    """Runs the gate service on a gate's own command line; answers with its `listing`."""
    services = []

    async def serve(service):
        services.append(service)

    monkeypatch.setattr(ModelGateService, "serve", serve)

    def run(command):
        line = command[command.index("--listen") :]
        line[line.index("--state") + 1] = str(AdapterServing.gate_dir())
        model_gate_service.main(line)
        return services.pop().adapters.listing

    return run


@pytest.mark.usefixtures("airgap_off", "verified")
@pytest.mark.parametrize("why", ["nothing to serve", "preparation fails"])
@pytest.mark.parametrize("library", ["the hub", "the gate's own"])
def test_a_start_on_another_port_ends_nothing_a_gate_serves(
    request, monkeypatch, engines, gate_of, why, library
):
    """#2016, #2212: all gates share a folder; each has a list of its own in it."""
    if library == "the gate's own":
        request.getfixturevalue("ordinary_account")
    elif sys.platform == "win32":
        pytest.skip("it needs the right to make symbolic links")
    install()
    mgr, gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    first = gate_of(gates[0])
    assert list(first()["adapters"]) == ["rust"]
    with monkeypatch.context() as patch:
        if why == "nothing to serve":
            patch.setattr(AdapterServing, "launch_adapters", classmethod(lambda _cls, _model: []))
        else:
            patch.setattr(AdapterServing, "_links_refused", lambda *_a: refused(errno.ENOSPC))
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8010, background=False)
    served = first()
    assert served is not None, "the other port's start took this gate's list"
    assert list(served["adapters"]) == ["rust"]
    assert gate_of(gates[1])() is None, "a base-only gate lists adapters"
    if library == "the gate's own":
        assert published().is_file()


@pytest.mark.usefixtures("airgap_off")
def test_two_gates_serve_the_adapters_each_was_started_with(
    verified, ordinary_account, monkeypatch, engines, gate_of
):
    """#2016: a later start on another port does not change what the first gate lists."""
    install()
    mgr, gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    AdapterStore.drop("rust")
    install("cpp", commit="4" * 40)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8010, background=False)
    listed = [list(gate_of(command)()["adapters"]) for command in gates]
    assert listed == [["rust"], ["cpp"]]
    engines.clear()  # Both libraries stay by their lists alone.
    AdapterServing.sweep_libraries()
    assert published().is_file() and published("cpp", 8010).is_file()


def gate_running(monkeypatch, command, engine):
    """The gate service of a gate's own command line, listening, its engine the stand-in one."""
    services = []

    async def serve(service):
        services.append(service)

    monkeypatch.setattr(ModelGateService, "serve", serve)
    line = command[command.index("--listen") :]
    line[line.index("--listen") + 1] = "127.0.0.1:0"
    line[line.index("--upstream") + 1] = f"{engine[0]}:{engine[1]}"
    line[line.index("--state") + 1] = str(AdapterServing.gate_dir())
    model_gate_service.main(line)
    (service,) = services
    loop = asyncio.new_event_loop()
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    return port, lambda: stop_gate(loop, thread, service)


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("path", ["/v1/chat/completions", "/v1/responses", "/v1/completions"])
def test_a_removed_adapters_name_is_refused_after_the_next_start(
    verified, monkeypatch, engines, gate, path
):
    """#1706: the engine starts without it and answers any name with the base; the gate refuses it."""
    install()
    mgr, gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=False)
    root = argparse.ArgumentParser()
    AdapterCommand.add_parser(root.add_subparsers(dest="command"))
    assert AdapterCommand._remove(root.parse_args(["adapter", "remove", "rust"]), None) == 0
    engines.clear()
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=False)
    (engine,) = engines.values()
    assert "--lora-paths" not in engine and "--base-only" in gates[-1]
    port, stop = gate_running(monkeypatch, gates[-1], gate["adapters"].upstream)
    Engine.seen = []
    try:
        with pytest.raises(urllib.error.HTTPError) as refused:
            call(port, path, {"model": f"{BASE}+rust", "input": "hi", "prompt": "hi"})
        assert refused.value.code == 404
        assert json.load(refused.value)["error"]["code"] == "adapter_not_installed"
        assert not [entry for entry in Engine.seen if entry[0] == "POST"], "the base answered it"
        # The base, a request without a name and the names an upstream client sends still go on.
        for asked in [{"model": BASE}, {}, *({"model": alias} for alias in gate_compat.ALIASES)]:
            call(port, path, {**asked, "input": "hi", "prompt": "hi"})
            assert Engine.seen[-1][3].get("model") == (BASE if asked else None)
    finally:
        stop()


@pytest.mark.usefixtures("airgap_off")
def test_a_gate_from_before_the_lists_had_ports_goes_on_serving(
    verified, ordinary_account, monkeypatch, engines, gate_of
):
    """#2016: its command line names no list, also when it starts again on this code."""
    install()
    assert start() is True
    old = AdapterServing.gate_dir() / LIST_FILE
    gate_list().rename(old)
    before = ["--listen", "0.0.0.0:8000", "--upstream", "127.0.0.1:18000", "--state", "/ragon-gate"]
    listing = gate_of(before)
    weights = own_folder() / json.loads(old.read_text())["library"] / "lora.rust"
    assert f"{weights.parent}:/ragon-adapters:ro" in launch_line()  # the drift check's rebuild
    mgr, _gates = quiet_server(monkeypatch, engines)
    for adapters in (True, False):
        if not adapters:
            AdapterStore.drop("rust")
        for port in (8010, 8000):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=port, background=False)
    assert list(listing()["adapters"]) == ["rust"] and list(gate_of(before)()["adapters"])
    assert (weights / "adapter_model.safetensors").is_file(), "its library was removed"
    AdapterServing.withdraw("rust")
    assert listing()["adapters"] == {}


def spoil(monkeypatch, path, how):
    """Makes a list one that may be there but is not known."""
    if how == "cut off":
        path.write_bytes(path.read_bytes()[:40])
    elif how == "no list":
        path.write_text(json.dumps({"adapters": []}), encoding="utf-8")
    elif how == "not text":
        path.write_bytes(b"\xff\xfe\x00")
    else:
        real_text, real_open = pathlib.Path.read_text, pathlib.Path.open

        def text(this, *args, **kwargs):
            return refused(errno.EACCES) if this == path else real_text(this, *args, **kwargs)

        def opening(this, *args, **kwargs):
            return refused(errno.EACCES) if this == path else real_open(this, *args, **kwargs)

        monkeypatch.setattr(pathlib.Path, "read_text", text)
        monkeypatch.setattr(pathlib.Path, "open", opening)


UNKNOWN = ["denied", "cut off", "no list", "not text"]


@pytest.mark.parametrize("which", ["this gate's", "another gate's", "the old one"])
@pytest.mark.parametrize("how", UNKNOWN)
def test_a_list_that_cannot_be_read_keeps_every_library(
    verified, ordinary_account, monkeypatch, capsys, how, which
):
    """#2211: neither a lease nor a container holds this library; only the list names it."""
    install()
    assert start() is True
    weights, held = published(), published().read_bytes()
    path = gate_list()
    if which != "this gate's":
        path = gate_list(8010) if which == "another gate's" else path.with_name(LIST_FILE)
        gate_list().rename(path)
    spoil(monkeypatch, path, how)
    AdapterServing.sweep_libraries()
    assert weights.is_file(), "a library was removed although its list is not known"
    assert weights.read_bytes() == held
    assert flat(path.name) in flat(capsys.readouterr().out)


def test_lists_that_cannot_be_looked_for_keep_every_library(
    verified, ordinary_account, monkeypatch
):
    """#2211: a folder that cannot be listed is not one without lists."""
    install()
    assert start() is True
    weights = published()
    real = os.listdir

    def denied(path=".", *args):
        if pathlib.Path(path) == AdapterServing.gate_dir():
            refused(errno.EACCES)
        return real(path, *args)

    monkeypatch.setattr(os, "listdir", denied)
    AdapterServing.sweep_libraries()
    assert weights.is_file()


@pytest.mark.parametrize("how", UNKNOWN)
def test_a_base_only_start_keeps_a_list_it_cannot_read(
    verified, ordinary_account, monkeypatch, how
):
    """#2211: the list goes with nothing known about the library it names; so neither goes."""
    install()
    assert start() is True
    weights = published()
    spoil(monkeypatch, gate_list(), how)
    AdapterStore.drop("rust")
    assert start() is True
    AdapterServing.sweep_libraries(True)
    assert gate_list().exists() and weights.is_file()


@pytest.mark.parametrize("how", [*UNKNOWN, "its library is gone", "its library is a file"])
def test_a_launch_line_is_refused_when_what_it_mounts_is_not_known(
    verified, ordinary_account, monkeypatch, how
):
    """#4059: the hub is the library only where the list says so."""
    install()
    assert start() is True
    library = published().parent.parent
    if how.startswith("its library"):
        shutil.rmtree(library)
        if how.endswith("a file"):
            library.write_bytes(b"")
    else:
        spoil(monkeypatch, gate_list(), how)
    with pytest.raises(OSError, match=r"adapters-8000\.json|adapter-library"):
        launch_line()


def test_a_list_that_names_no_library_still_means_the_hub(verified, ordinary_account):
    """#4059: what every list said before there were libraries of a gate's own."""
    install()
    assert start() is True
    for path in (gate_list(), gate_list().with_name(LIST_FILE)):
        record = json.loads(gate_list().read_text(encoding="utf-8"))
        record.pop("library", None)
        path.write_text(json.dumps(record), encoding="utf-8")
        line = launch_line()
        assert flag(line, "--lora-library") == ModelDownloader.CONTAINER_HF_HUB_DIR
        assert "/ragon-adapters" not in " ".join(line)


@pytest.mark.parametrize("folder", ["adapter-library", "adapter-library.starts"])
def test_a_library_folder_that_leads_elsewhere_is_not_used(
    verified, ordinary_account, tmp_path, folder
):
    """#4059: not mounted, not filled, not swept; what it leads to stays as it is."""
    install()
    assert start() is True
    elsewhere = tmp_path / "elsewhere"
    root = AdapterServing.gate_dir() / folder
    shutil.copytree(root, elsewhere)
    (elsewhere / ("c" * 16)).mkdir()
    (elsewhere / "theirs").write_bytes(b"theirs")
    shutil.rmtree(root)
    lead(root, elsewhere)
    before = tree(elsewhere)
    if folder == "adapter-library":
        with pytest.raises(OSError, match="leads out"):
            launch_line()
    AdapterServing.sweep_libraries()
    assert tree(elsewhere) == before, "the sweep removed what is not the gate's"
    assert start() is False
    assert tree(elsewhere) == before, "the start wrote where the folder leads"


@pytest.mark.parametrize("taken", ["its lease", "its list's staging file"])
def test_a_start_whose_random_name_is_taken_leaves_the_other_start_whole(
    verified, ordinary_account, monkeypatch, taken
):
    """#4060: only what a start made itself is removed when it fails."""
    install()
    monkeypatch.setattr(adapter_serving.secrets, "token_hex", lambda size: "d" * 2 * size)
    answer = taking_the_port()
    weights = published()
    staging = gate_list().with_name(f".{gate_list().name}.{'d' * 16}.tmp")
    if taken != "its lease":
        AdapterServing.release(answer)
        shutil.rmtree(own_folder())
        staging.write_bytes(b"another writer's")
    assert start() is False
    if taken == "its lease":
        assert weights.is_file(), "the failed start removed the other one's library"
        gate_list().unlink(missing_ok=True)
        AdapterServing.sweep_libraries()
        assert weights.is_file(), "the failed start ended the other one's lease"
    else:
        assert staging.read_bytes() == b"another writer's"


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("engine", ["ragon", SGLANG])
def test_a_launch_line_names_only_what_its_start_prepared(verified, monkeypatch, engines, engine):
    """#4128: an adapter installed between the preparation and the launch line waits a start."""
    if sys.platform == "win32":
        pytest.skip("it needs the right to make symbolic links")
    monkeypatch.setattr(
        SGLangRuntimePatcher, "prepare", classmethod(lambda _cls, _image, _patches: None)
    )
    monkeypatch.setattr(SGLangRuntimePatcher, "mount_args", classmethod(lambda _cls, _patches: []))
    entry = install()

    def installed_meanwhile():
        install("cpp", commit="4" * 40)
        install(commit="3" * 40)  # and another version of the one it has

    between(monkeypatch, installed_meanwhile)
    mgr, _gates = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=False, engine=engine)
    (command,) = engines.values()
    path = "lora.rust" if engine == "ragon" else AdapterServing.container_path(entry)
    assert [part for part in command if part.startswith("rust=")] == [f"rust={path}"]
    assert not [part for part in command if "cpp" in part]


def test_a_key_that_cannot_be_read_is_not_replaced(verified, ordinary_account, monkeypatch):
    """The engines that run were started with it; another gate's would refuse this machine."""
    install()
    key = AdapterServing.engine_key()
    path = AdapterServing.gate_dir() / KEY_FILE
    with monkeypatch.context() as patch:
        spoil(patch, path, "denied")
        assert start() is False
    assert path.read_text(encoding="utf-8").strip() == key == AdapterServing.engine_key()


# -- what a start prepared is its own, and the machine's one engine key ---------------------------


ENGINES = ["ragon", SGLANG]


def version(name, commit, content):
    """An installed version of an adapter, told apart from another by its weights."""
    entry = install(name, commit=commit)
    (AdapterInstaller.folder_of(entry) / "adapter_model.safetensors").write_bytes(content)
    return entry


def given(command):
    """The adapters on an engine's launch line, each with the weights the engine finds there."""
    if "--lora-paths" not in command:
        return {}
    rest = command[command.index("--lora-paths") + 1 :]
    named = rest[: next(at for at, part in enumerate(rest) if part.startswith("--"))]
    mounts = {}
    for at, part in enumerate(command):
        if part == "-v":
            host, inside = command[at + 1].removesuffix(":ro").rsplit(":", 1)
            mounts[inside] = pathlib.Path(host)
    library = f"{flag(command, '--lora-library')}/" if "--lora-library" in command else ""
    found = {}
    for name, path in (pair.split("=", 1) for part in named for pair in part.split(",")):
        inside = f"{library}{path}/adapter_model.safetensors"
        root = max((at for at in mounts if inside.startswith(f"{at}/")), key=len)
        weights = mounts[root] / inside.removeprefix(f"{root}/")
        found[name] = weights.read_bytes() if weights.is_file() else None
    return found


@pytest.fixture
def server(monkeypatch, engines, verified):
    """`server start` on either engine, without docker or the image's own files."""
    monkeypatch.setattr(SGLangRuntimePatcher, "mount_args", classmethod(lambda _cls, _patches: []))
    mgr, gates = quiet_server(monkeypatch, engines)

    def run(engine, port=8000):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=port, engine=engine, background=False)
        return engines[f"dreamference-vllm-{port}"]

    return types.SimpleNamespace(start=run, gates=gates)


def between(monkeypatch, meanwhile):
    """Has something happen once, after a start prepared and before its launch line is built."""
    real, waiting = AdapterServing.prepare, [meanwhile]

    def preparing(_cls, *args, **kwargs):
        answer = real(*args, **kwargs)
        if waiting:
            waiting.pop()()
        return answer

    monkeypatch.setattr(AdapterServing, "prepare", classmethod(preparing))


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize(
    ("first", "second", "library"),
    [
        ("ragon", "ragon", "the hub"),
        ("ragon", "ragon", "the gate's own"),
        (SGLANG, SGLANG, "the hub"),
        ("ragon", SGLANG, "the gate's own"),
        (SGLANG, "ragon", "the gate's own"),
    ],
)
def test_two_starts_on_one_port_each_launch_what_they_prepared(
    request, monkeypatch, server, first, second, library
):
    """#4214: the names on a launch line and the files behind them are one start's.

    #4349: the second start is refused while the first one runs, and has its turn after it.
    """
    if library == "the gate's own":
        request.getfixturevalue("ordinary_account")
    elif sys.platform == "win32" and first == "ragon":
        pytest.skip("it needs the right to make symbolic links")
    version("rust", "2" * 40, b"the first start's")
    monkeypatch.setattr(adapter_serving, "START_WAIT_S", 0.0, raising=False)
    refusals = []

    def another_start():
        version("rust", "3" * 40, b"the second start's")
        version("cpp", "4" * 40, b"cpp")
        with pytest.raises(SystemExit, match="Another start is running on port 8000") as refusal:
            server.start(second)
        refusals.append(refusal)

    between(monkeypatch, another_start)
    assert given(server.start(first)) == {"rust": b"the first start's"}
    assert len(refusals) == 1
    assert given(server.start(second)) == {"rust": b"the second start's", "cpp": b"cpp"}


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("other", ["another set", "the base alone"])
def test_the_gate_lists_what_the_engine_behind_it_was_given(
    monkeypatch, server, gate_of, engine, other
):
    """#4233: another start on the port would write or withdraw the list before this engine ran.

    #4349: it is refused before it touches the list.
    """
    entry = version("rust", "2" * 40, b"the first start's")
    monkeypatch.setattr(adapter_serving, "START_WAIT_S", 0.0, raising=False)
    refusals = []

    def refused_start():
        with pytest.raises(SystemExit, match="Another start is running on port 8000") as refusal:
            server.start(engine)
        refusals.append(refusal)

    def another_start():
        if other == "another set":
            version("rust", "3" * 40, b"the second start's")
            version("cpp", "4" * 40, b"cpp")
            refused_start()
            return
        with monkeypatch.context() as patch:
            patch.setattr(AdapterServing, "launch_adapters", classmethod(lambda _cls, _model: []))
            refused_start()

    between(monkeypatch, another_start)
    assert given(server.start(engine)) == {"rust": b"the first start's"}
    assert len(refusals) == 1
    listing = gate_of(server.gates[-1])()
    assert listing is not None, "the engine wants its key and its gate knows of none"
    paths = {name: adapter["path"] for name, adapter in listing["adapters"].items()}
    assert paths == {"rust": AdapterServing.container_path(entry)}


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
def test_an_adapter_removed_while_a_start_runs_stays_off_its_list(
    monkeypatch, server, gate_of, engine
):
    """A start puts its own list back, but not an adapter that was taken off it."""
    install()
    install("cpp", commit="4" * 40)

    def removed():
        AdapterServing.withdraw("rust")
        AdapterStore.drop("rust")

    between(monkeypatch, removed)
    server.start(engine)
    assert list(gate_of(server.gates[-1])()["adapters"]) == ["cpp"]


def content(path):
    """A file's bytes, past what `spoil` denies the product."""
    with os.fdopen(os.open(path, os.O_RDONLY), "rb") as handle:
        return handle.read()


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("how", UNKNOWN)
def test_a_start_with_adapters_keeps_a_list_it_cannot_read(
    monkeypatch, capsys, server, engine, how
):
    """#4213: what the list names is not known, so nothing is written in its place."""
    install()
    server.start(engine)
    with monkeypatch.context() as patch:
        spoil(patch, gate_list(), how)
        before = content(gate_list())
        libraries = {path.name for path in own_folder().glob("*")}
        capsys.readouterr()
        command = server.start(engine)
        said = capsys.readouterr().out
    assert content(gate_list()) == before, "the list was replaced"
    assert {path.name for path in own_folder().glob("*")} == libraries
    assert given(command) == {} and "--api-key" not in command
    assert "--base-only" in server.gates[-1]
    assert gate_list().name in said.replace("\n", "")


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("failed_read", [1, 2], ids=["prepare", "publish"])
def test_a_single_failed_read_keeps_the_gate_list(monkeypatch, server, engine, failed_read):
    """The refused start keeps the previous record. A fresh start can use it again."""
    install()
    assert "rust" in given(server.start(engine))
    path = gate_list()
    before = path.read_bytes()
    read_text = pathlib.Path.read_text
    reads = 0
    denial = None

    def read_once_denied(file, *args, **kwargs):
        nonlocal reads, denial
        if file != path:
            return read_text(file, *args, **kwargs)
        reads += 1
        if reads != failed_read:
            return read_text(file, *args, **kwargs)
        if sys.platform == "win32":
            # The second handle cannot read the locked byte. Closing the first ends the denial.
            with file.open("r+b") as handle:
                file_lock.FileLock.lock(handle, wait=False)
                with pytest.raises(OSError) as failure:
                    read_text(file, *args, **kwargs)
            denial = failure.value
        else:
            denial = PermissionError(errno.EACCES, "read denied", str(file))
        raise denial

    monkeypatch.setattr(pathlib.Path, "read_text", read_once_denied)
    command = server.start(engine)
    assert denial is not None
    assert given(command) == {} and "--api-key" not in command
    assert "--base-only" in server.gates[-1]
    assert path.read_bytes() == before
    assert "rust" in given(server.start(engine))


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("name", ["the list", "the key"])
def test_a_link_that_leads_nowhere_is_not_an_absent_file(server, tmp_path, engine, name):
    """#4213, #4217: the drive it leads to may only be away."""
    if sys.platform == "win32":
        pytest.skip("it needs the right to make symbolic links")
    install()
    path = gate_list() if name == "the list" else AdapterServing.gate_dir() / KEY_FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    subprocess.check_call(["ln", "-s", str(tmp_path / "away"), str(path)])  # `run` is stood in for
    assert path.is_symlink()
    assert given(server.start(engine)) == {}
    assert path.readlink() == tmp_path / "away" and not (tmp_path / "away").exists()


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("found", ["no key", "an empty file"])
@pytest.mark.parametrize("first", ENGINES)
@pytest.mark.parametrize("second", ENGINES)
def test_two_first_starts_and_their_gates_use_one_key(monkeypatch, server, first, second, found):
    """#4217: the first start is held where it has drawn a key and not yet written it."""
    install()
    path = AdapterServing.gate_dir() / KEY_FILE
    if found == "an empty file":
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    drawn, go_on = threading.Event(), threading.Event()
    real = adapter_serving.secrets.token_hex

    def token_hex(size):
        token = real(size)
        if size > 8 and threading.current_thread().name == "first":
            drawn.set()
            assert go_on.wait(10)
        return token

    monkeypatch.setattr(adapter_serving.secrets, "token_hex", token_hex)
    commands = in_threads(
        lambda: server.start(first, 8000), lambda: server.start(second, 8010), drawn, go_on
    )
    used = {name: flag(command, "--api-key") for name, command in commands.items()}
    held = ModelGateAdapters(str(AdapterServing.gate_dir()), ("127.0.0.1", 0)).key()
    assert held and used == {"first": held, "second": held}
    if os.name != "nt":
        assert path.stat().st_mode & 0o777 == 0o600


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("broken", [b"\xff\xfe\x00", b"two\nlines\n"])
def test_a_broken_key_is_not_replaced_and_not_used(server, engine, broken):
    """#4217: an engine may still run with what it was."""
    install()
    path = AdapterServing.gate_dir() / KEY_FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(broken)
    command = server.start(engine)
    assert given(command) == {} and "--api-key" not in command
    assert path.read_bytes() == broken


def test_a_gate_whose_key_is_not_text_goes_on_without_one(tmp_path):
    """#4217: the engine then refuses it; the gate itself does not end the request."""
    (tmp_path / KEY_FILE).write_bytes(b"\xff\xfe\x00")
    assert ModelGateAdapters(str(tmp_path), ("127.0.0.1", 0)).key() is None


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("now", [None, "another"])
def test_a_start_whose_key_changed_before_its_launch_line_is_refused(
    monkeypatch, server, engines, engine, now
):
    """#4217: its gate would send the engine a key that is not the engine's."""
    install()
    path = AdapterServing.gate_dir() / KEY_FILE

    def change():
        path.unlink()
        if now:
            path.write_text(now, encoding="utf-8")

    between(monkeypatch, change)
    with pytest.raises(OSError, match=KEY_FILE):
        server.start(engine)
    assert not engines and not server.gates
    assert (path.read_text(encoding="utf-8") if path.exists() else None) == now


@pytest.mark.usefixtures("airgap_off", "ordinary_account")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_start_says_when_the_installed_set_cannot_be_read(capsys, server, engine):
    """#4208: it serves the base alone, which is not the same as nothing installed."""
    install()
    AdapterStore.path().write_text('{"adapters": {"ru', encoding="utf-8")
    assert given(server.start(engine)) == {}
    assert "installed.json" in capsys.readouterr().out.replace("\n", "")
    assert AdapterStore.path().read_text(encoding="utf-8") == '{"adapters": {"ru'


def test_a_patched_file_is_staged_under_a_name_of_its_own(image_file):
    """Two first starts patch one file; neither writes into the other's staging file."""
    patch = patch_for(ORIGINAL)
    target = SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(patch)
    target.parent.mkdir(parents=True, exist_ok=True)
    theirs = target.with_name(f".{target.name}.tmp")
    theirs.write_bytes(b"half of it")
    assert SGLangRuntimePatcher.prepare("image", [patch]) is None
    assert theirs.read_bytes() == b"half of it"
    assert {path.name for path in target.parent.iterdir()} == {target.name, theirs.name}


@pytest.mark.usefixtures("airgap_off")
@pytest.mark.parametrize("registered", [True, False], ids=["container left", "no container"])
def test_a_failed_launch_keeps_the_list_only_while_its_container_is_registered(
    verified, monkeypatch, engines, living_library, registered
):
    """#4932: a stopped container still counts as the port's engine."""
    install()
    mgr, _ = quiet_server(monkeypatch, engines)
    mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    install(commit="3" * 40)
    docker = subprocess.run

    def failing(command, *args, **kwargs):
        if command[:2] == ["docker", "run"]:
            raise subprocess.CalledProcessError(125, command)
        if command[:3] == ["docker", "ps", "-q"]:
            left = "c0ffee\n" if registered and "--all" in command else ""
            return subprocess.CompletedProcess(command, 0, left, "")
        return docker(command, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(subprocess, "run", failing)
        with pytest.raises((SystemExit, subprocess.CalledProcessError)):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, port=8000, background=False)
    assert gate_list().exists() is registered
