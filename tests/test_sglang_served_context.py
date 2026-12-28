"""A node serves no more context than its pool holds, and says so (#2489, #2487).

SGLang lists the model with the length it was configured with, also when its KV pool is smaller; it
then refuses a prompt the list allows. The handlers are a verbatim excerpt of the pinned image's file
in tests/fixtures/sglang/, executed with stand-ins for what the module imports. No model, no docker.
"""

import ast
import asyncio
import contextlib
import json
import pathlib
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace
from typing import Optional

import pytest
from test_cli_controller_server_start import _launched

from dreamference.config.port_claim import PortClaim
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, QWEN38_SGLANG_RECIPE
from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher
from dreamference.vllm_server.vllm_server_manager import CONTEXT_SINK

HTTP_SERVER = "/sgl-workspace/sglang/python/sglang/srt/entrypoints/http_server.py"
FIXTURES = pathlib.Path(__file__).parent / "fixtures" / "sglang"
EXCERPT = (FIXTURES / "http_server_v0.5.21_models_excerpt.py.txt").read_text(encoding="utf-8")
LENGTH_CHECK = FIXTURES / "utils_v0.5.21_input_length_excerpt.py.txt"
SETTING = 262_144
# A pool of 213,341 tokens, as measured on a Spark at the default memory share. The scheduler derives
# `max_req_input_len` from it and refuses a prompt of that length: the longest it takes is one less.
POOL = {"max_total_num_tokens": 213_341, "max_req_input_len": 213_335}


def handlers(info, source):
    """The two model-list handlers over a server with `info` as its scheduler's report."""
    adapter = SimpleNamespace(lora_name="served+adapter", lora_path="/adapter")
    manager = SimpleNamespace(
        served_model_name="served",
        model_config=SimpleNamespace(context_len=SETTING),
        lora_registry=SimpleNamespace(get_all_adapters=lambda: {"a": adapter}),
    )
    route = SimpleNamespace(get=lambda *a, **k: lambda handler: handler)
    namespace = {
        "app": route,
        "ORJSONResponse": SimpleNamespace,
        "ModelCard": lambda **card: SimpleNamespace(**card),
        "ModelList": SimpleNamespace,
        "get_lora": lambda: SimpleNamespace(enable_lora=True),
        "_global_state": SimpleNamespace(tokenizer_manager=manager, scheduler_info=info),
    }
    exec(compile(ast.parse(source), "http_server.py", "exec"), namespace)
    listed = asyncio.run(namespace["available_models"]()).data
    one = asyncio.run(namespace["retrieve_model"]("served"))
    return [card.max_model_len for card in listed], one.max_model_len


def served_source():
    """The excerpt as the recipe's launch mounts it."""
    pairs = [
        tuple(pair)
        for patch in QWEN38_SGLANG_RECIPE["runtime_patches"]
        if patch["path"] == HTTP_SERVER
        for pair in patch["substitutions"]
    ]
    text, failed = ChatTemplatePatcher.apply(EXCERPT, pairs)
    assert failed == []
    return text


@pytest.mark.parametrize(
    ("info", "served"),
    [
        (POOL, 213_334),
        ({"max_total_num_tokens": SETTING, "max_req_input_len": SETTING - 6}, SETTING),
        ({"max_total_num_tokens": 468_227, "max_req_input_len": SETTING - 6}, SETTING),
        ({"max_total_num_tokens": 213_341}, SETTING),  # a pool without a limit of its own
        ({}, SETTING),  # an engine that reports no pool keeps its setting
        (None, SETTING),
    ],
)
def test_the_model_list_names_the_smaller_of_the_setting_and_the_pool(info, served):
    # An adapter's card has no length in the image either.
    assert handlers(info, served_source()) == ([served, None], served)


def test_the_listed_length_is_exactly_the_longest_prompt_the_engine_takes():
    upstream = {"Req": SimpleNamespace, "Optional": Optional}
    exec(LENGTH_CHECK.read_text(encoding="utf-8"), upstream)

    def refusal(length):
        request = SimpleNamespace(origin_input_ids=[0] * length)
        return upstream["validate_input_length"](request, POOL["max_req_input_len"], False)

    _, listed = handlers(POOL, served_source())
    assert refusal(listed) is None
    assert "exceeds the maximum allowed length" in refusal(listed + 1)


@pytest.fixture
def listing():
    """A server whose model list names `card["max_model_len"]`, and `/v1/models` alone."""
    card = {"id": "served", "max_model_len": 213_334}

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps({"data": [card, {"id": "served+a", "max_model_len": None}]}).encode()
            with contextlib.suppress(OSError):
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        def log_message(self, *args):
            """Keep the test's output clean."""

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield SimpleNamespace(card=card, port=str(server.server_port))
    server.shutdown()
    server.server_close()


@pytest.fixture
def started(listing, monkeypatch, capsys):
    """`server start --engine sglang` beside `listing`; what it told and what it printed."""
    monkeypatch.setattr(SGLangRuntimePatcher, "prepare", classmethod(lambda cls, *a: None))
    monkeypatch.setattr(SGLangRuntimePatcher, "mount_args", classmethod(lambda cls, *a: []))
    # `listing` stands in for the server this start brings up, so its port is free until then.
    taken = PortClaim.taken
    monkeypatch.setattr(
        PortClaim,
        "taken",
        staticmethod(lambda address, port: str(port) != listing.port and taken(address, port)),
    )

    def run(*flags):
        told = []
        token = CONTEXT_SINK.set(told.append)
        try:
            _launched(
                monkeypatch, "--engine", "sglang", "--port", listing.port, *flags,
                model=DEFAULT_MODEL_ALIAS,
            )  # fmt: skip
        finally:
            CONTEXT_SINK.reset(token)
        return told, capsys.readouterr().out

    return run


def test_a_start_whose_pool_is_smaller_than_the_setting_says_it_once(started):
    told, out = started()
    # None: a start withdraws what an earlier one told before it settles on its own.
    assert told == [None, SETTING, 213_334]
    assert out.count("213,334") == 1
    assert "262,144" in out


def test_a_start_that_serves_its_setting_says_nothing_of_it(started, listing):
    listing.card["max_model_len"] = SETTING
    told, out = started()
    assert told == [None, SETTING]
    assert "KV pool holds" not in out


def test_a_server_that_lists_no_length_leaves_what_the_start_told(started, listing):
    listing.card["max_model_len"] = None
    told, out = started()
    assert told == [None, SETTING]
    assert "KV pool holds" not in out
