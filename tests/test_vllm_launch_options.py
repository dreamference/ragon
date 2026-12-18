"""Tests for VLLMLaunchOptions and VLLMServerStatus defaults.

These tests pin the dataclass defaults so that launch-flag regressions and
status-telemetry regressions are caught early.
"""

from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
from dreamference.vllm_server.vllm_launch_options import VLLMLaunchOptions
from dreamference.vllm_server.vllm_server_status import VLLMServerStatus


def test_launch_options_defaults():
    opts = VLLMLaunchOptions()
    assert opts.model == DEFAULT_MODEL_ALIAS
    assert opts.port == DEFAULT_MODEL_PORT


def test_launch_options_prefix_caching_and_chunked_prefill_defaults():
    opts = VLLMLaunchOptions()
    assert opts.enable_prefix_caching is True
    assert opts.enable_chunked_prefill is True


def test_launch_options_tool_choice_defaults():
    opts = VLLMLaunchOptions()
    assert opts.enable_auto_tool_choice is True
    assert opts.tool_call_parser == "hermes"


def test_launch_options_guided_decoding_backend_defaults_to_none():
    opts = VLLMLaunchOptions()
    assert opts.guided_decoding_backend is None


def test_launch_options_custom_overrides():
    opts = VLLMLaunchOptions(
        model="custom-model",
        port=18000,
        quantization="fp8",
        max_model_len=32768,
        gpu_memory_utilization=0.75,
        draft_model="draft-model",
        num_speculative_tokens=4,
        hf_token="hf-token",
        enable_prefix_caching=False,
        enable_chunked_prefill=False,
        num_scheduler_steps=16,
        attention_backend="flashinfer",
        enable_auto_tool_choice=False,
        tool_call_parser="qwen3",
        max_num_batched_tokens=4096,
        guided_decoding_backend="xgrammar",
    )
    assert opts.model == "custom-model"
    assert opts.port == 18000
    assert opts.quantization == "fp8"
    assert opts.max_model_len == 32768
    assert opts.gpu_memory_utilization == 0.75
    assert opts.draft_model == "draft-model"
    assert opts.num_speculative_tokens == 4
    assert opts.hf_token == "hf-token"
    assert opts.enable_prefix_caching is False
    assert opts.enable_chunked_prefill is False
    assert opts.num_scheduler_steps == 16
    assert opts.attention_backend == "flashinfer"
    assert opts.enable_auto_tool_choice is False
    assert opts.tool_call_parser == "qwen3"
    assert opts.max_num_batched_tokens == 4096
    assert opts.guided_decoding_backend == "xgrammar"


def test_server_status_loading_status_defaults_to_none():
    status = VLLMServerStatus(
        host="http://127.0.0.1:8000",
        healthy=True,
        models=["m"],
        pid=123,
    )
    assert status.loading_status is None


def test_server_status_explicit_loading_status():
    status = VLLMServerStatus(
        host="http://127.0.0.1:8000",
        healthy=False,
        models=[],
        pid=None,
        loading_status="loading weights",
    )
    assert status.loading_status == "loading weights"
