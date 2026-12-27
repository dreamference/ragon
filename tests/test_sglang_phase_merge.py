"""SGLang v0.5.21's phase-gated history merge, and the recipe's runtime patch that removes the gate.

`/v1/responses` tags the text before a tool call `phase: "commentary"`; rebuilding the history it
merged consecutive assistant items only when their phases were equal, and a function_call has none,
so every announcement rendered as an assistant turn of its own (models-and-engines.md, the SGLang
traps). No docker: the pinned file's conversion is a verbatim excerpt in tests/fixtures/sglang/, and
the image's file comes from a replaced `docker` call.
"""

import ast
import hashlib
import itertools
import json
import pathlib
import subprocess
import types
from pathlib import Path
from textwrap import dedent
from typing import Any, Optional

import pytest
from test_adapter_serving import install, verified  # noqa: F401 - fixtures

from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    QWEN38_LORA_RECIPE,
    QWEN38_SGLANG_IMAGE,
    QWEN38_SGLANG_RECIPE,
    SGLANG_IMAGE_BUDGET_PATCH,
    SGLANG_PHASE_MERGE_PATCH,
    SGLANG_SERVING_RESPONSES,
    SGLANG_STREAM_PHASE_PATCH,
    ModelMatrixRegistry,
)
from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher
from dreamference.vllm_server.sglang_runtime_patcher import (
    DOCKER_TIMEOUT_S,
    SGLangRuntimePatcher,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

FIXTURES = pathlib.Path(__file__).parent / "fixtures" / "sglang"
EXCERPT = (FIXTURES / "serving_responses_v0.5.21_excerpt.py.txt").read_text(encoding="utf-8")
# An earlier night's SGLang arm, django__django-15268: the response items Codex sent back on its last
# request (ids dropped, outputs shortened, the task text replaced). Three announcements before a
# tool call, then the early stop itself, an announcement with no call.
ROLLOUT = FIXTURES / "django-15268-items.jsonl"
MINIMA = "qwen3.8-27b-minima-nvfp4-dflash2"
PHASE_GATE = 'and merged[-1].get("phase") == msg.get("phase")'


def patched(text: str) -> str:
    """The text with the recipe's phase-merge substitution applied, every anchor exactly once."""
    out, failed = ChatTemplatePatcher.apply(
        text, [tuple(pair) for pair in SGLANG_PHASE_MERGE_PATCH["substitutions"]]
    )
    assert failed == []
    return out


def conversion(source: str) -> Any:
    """The excerpt's class, executed with stand-ins for what the module imports."""
    namespace: dict[str, Any] = {
        "Any": Any,
        "Optional": Optional,
        "ResponsesRequest": object,
        "ResponsesResponse": object,
        "ChatCompletionMessageParam": dict,
        "orjson": types.SimpleNamespace(
            JSONDecodeError=ValueError,
            loads=json.loads,
            dumps=lambda value: json.dumps(value).encode(),
        ),
        "label_developer_content": lambda content: content,
        "encode_custom_tool_input": lambda text: json.dumps({"input": text}),
        "decode_reasoning_state": lambda state: None,
    }
    exec(compile(ast.parse(source), "serving_responses_excerpt", "exec"), namespace)
    return namespace["OpenAIServingResponses"]


def history(source: str) -> list[dict[str, Any]]:
    """The chat messages the conversion builds from the rollout's items."""
    items = [json.loads(line) for line in ROLLOUT.read_text(encoding="utf-8").splitlines()]
    serving = conversion(source)
    instance = serving.__new__(serving)
    instance.msg_store = {}
    request = types.SimpleNamespace(instructions="SYSTEM", previous_response_id=None, input=items)
    return serving._construct_input_messages(instance, request)


def shape(messages: list[dict[str, Any]]) -> dict[str, int]:
    """Counts of assistant blocks: text alone, text with its calls, and splits.

    A split is a text-only assistant block followed directly by an assistant block of tool calls:
    the announcement rendered as a turn of its own.
    """
    assistant = [m for m in messages if m["role"] == "assistant"]
    return {
        "text_only": sum(1 for m in assistant if m.get("content") and not m.get("tool_calls")),
        "text_and_calls": sum(1 for m in assistant if m.get("content") and m.get("tool_calls")),
        "split": sum(
            1
            for first, then in itertools.pairwise(messages)
            if first["role"] == then["role"] == "assistant"
            and first.get("content")
            and not first.get("tool_calls")
            and then.get("tool_calls")
        ),
    }


# -- the patch against the pinned file -----------------------------------------------------------


def test_the_substitution_applies_once_to_the_pinned_files_merge_and_removes_the_phase_gate():
    assert EXCERPT.count(PHASE_GATE) == 1
    out = patched(EXCERPT)
    assert PHASE_GATE not in out
    # Nothing else of the merge changes: the role checks stay.
    assert out.count('merged[-1].get("role") == "assistant"') == 1
    ast.parse(out)


def test_the_patch_is_pinned_to_the_recipes_image_and_the_images_own_file():
    assert SGLANG_PHASE_MERGE_PATCH["image"] == QWEN38_SGLANG_RECIPE["docker_image"]
    assert SGLANG_PHASE_MERGE_PATCH["path"] == SGLANG_SERVING_RESPONSES
    assert len(SGLANG_PHASE_MERGE_PATCH["sha256"]) == 64
    for model in (DEFAULT_MODEL_ALIAS, MINIMA):
        recipe = ModelMatrixRegistry.get_launch_overrides(model, "sglang")
        patches = [SGLANG_PHASE_MERGE_PATCH, SGLANG_STREAM_PHASE_PATCH, SGLANG_IMAGE_BUDGET_PATCH]
        *same_file, model_list = recipe["runtime_patches"]
        assert same_file == patches, model
        assert model_list["path"].endswith("/srt/entrypoints/http_server.py"), model
        assert model_list["image"] == QWEN38_SGLANG_IMAGE, model
        assert recipe["docker_image"] == QWEN38_SGLANG_IMAGE, model
    # All substitutions for that file pin the same original and share one mount.
    (lora,) = QWEN38_LORA_RECIPE["runtime_patches"]
    for key in ("path", "sha256", "image"):
        assert lora[key] == SGLANG_PHASE_MERGE_PATCH[key]
        assert SGLANG_IMAGE_BUDGET_PATCH[key] == lora[key]


def test_the_rollout_that_stopped_early_renders_its_announcements_with_their_calls():
    before = shape(history(EXCERPT))
    after = shape(history(patched(EXCERPT)))
    # Unpatched: three announcements each end an assistant turn before their call, plus the final
    # text (the early stop). Patched: each announcement shares its block with its call; the final
    # text, which has no call, is the one text-only block left.
    assert before == {"text_only": 4, "text_and_calls": 0, "split": 3}
    assert after == {"text_only": 1, "text_and_calls": 3, "split": 0}


# SGLang v0.5.21 excerpts, copyright the SGLang authors, Apache License 2.0.

# Responses budget calculation (serving_responses.py, lines 452 to 489).
RESPONSES_BUDGET = """
                    # Calculate default max tokens from context length minus prompt length
                    if isinstance(engine_prompt, list):
                        prompt_length = len(engine_prompt)
                    elif isinstance(engine_prompt, str):
                        prompt_length = len(tokenizer.encode(engine_prompt))
                    else:
                        prompt_length = 0

                    context_len = (
                        self.tokenizer_manager.model_config.context_len
                        if hasattr(self.tokenizer_manager.model_config, "context_len")
                        else 4096
                    )
                    # Account for reserved tokens (e.g., EAGLE speculative decoding slots)
                    # that the tokenizer_manager adds during validation
                    num_reserved_tokens = self.tokenizer_manager.num_reserved_tokens
                    default_max_tokens = max(
                        context_len - prompt_length - num_reserved_tokens, 512
                    )  # Ensure minimum 512 tokens
                    sampling_params = request.to_sampling_params(
                        default_max_tokens,
                        self.default_sampling_params,
                        stop=(
                            processed_messages.stop
                            if processed_messages
                            else request.stop
                        ),
                        tool_call_constraint=(
                            processed_messages.tool_call_constraint
                            if processed_messages
                            else None
                        ),
                    )
                    if processed_messages is not None:
                        set_request_reasoning_end_token_ids(
                            sampling_params,
                            processed_messages.reasoning_end_token_ids,
                        )
"""

# Prompt and total length checks (tokenizer_manager.py, lines 1286 to 1331).
TOKENIZER_VALIDATION = """
        _max_req_len = self.context_len
        input_token_num = len(input_ids) if input_ids is not None else 0
        input_token_num += self.num_reserved_tokens

        # Validate input length
        if input_token_num >= self.context_len:
            if self.allow_auto_truncate:
                logger.warning(
                    f"The input ({input_token_num} tokens) is longer than the "
                    f"model's context length ({self.context_len} tokens). "
                    "Truncating the input."
                )
                del input_ids[_max_req_len:]
                input_token_num = len(input_ids)
            else:
                raise ValueError(
                    f"The input ({input_token_num} tokens) is longer than the "
                    f"model's context length ({self.context_len} tokens)."
                )

        # Validate total tokens (input + max_new_tokens)
        max_new_tokens = obj.sampling_params.get("max_new_tokens")
        if (
            self.validate_total_tokens
            and max_new_tokens is not None
            and (max_new_tokens + input_token_num) > _max_req_len
        ):
            if self.allow_auto_truncate:
                logger.warning(
                    f"Requested token count ({input_token_num} input + {max_new_tokens} new) "
                    f"exceeds the model's context length ({self.context_len} tokens). "
                    "Truncating max_new_tokens."
                )
                obj.sampling_params["max_new_tokens"] = max(
                    0, _max_req_len - input_token_num
                )
            else:
                total_tokens = max_new_tokens + input_token_num
                error_msg = (
                    f"Requested token count exceeds the model's maximum context length "
                    f"of {self.context_len} tokens. You requested a total of {total_tokens} "
                    f"tokens: {input_token_num} tokens from the input messages and "
                    f"{max_new_tokens} tokens for the completion. Please reduce the number "
                    f"of tokens in the input messages or the completion to fit within the limit."
                )
                raise ValueError(error_msg)
"""

# Scheduler context limit (scheduler.py, lines 2516 to 2538).
SCHEDULER_BUDGET = """
        input_len = len(req.origin_input_ids)
        max_new_tokens = (
            req.sampling_params.max_new_tokens
            if req.sampling_params.max_new_tokens is not None
            else 1 << 30
        )
        if self.max_new_tokens_limit is not None and self.max_new_tokens_limit > 0:
            if max_new_tokens > self.max_new_tokens_limit:
                logger.warning(
                    f"Capping max_new_tokens of request {req.rid} to "
                    f"SGLANG_MAX_NEW_TOKENS_LIMIT={self.max_new_tokens_limit} "
                    f"(requested: {req.sampling_params.max_new_tokens})."
                )
            max_new_tokens = min(max_new_tokens, self.max_new_tokens_limit)

        # Keep this bound consistent with PrefillAdder's admission budget.
        max_new_tokens = max(
            0,
            min(
                max_new_tokens,
                self.max_req_len - input_len - 1,
            ),
        )
"""

CONTEXT_LEN = 262_144
TEXT_TOKENS = 18_665
IMAGE_PROMPT_TOKENS = 18_754


def response_budget(
    source: str, processed_messages: types.SimpleNamespace | None, cap: int | None
) -> dict[str, int | None]:
    def to_sampling_params(default_max_tokens: int, *_args: Any, **_kwargs: Any) -> dict[str, int]:
        # ResponsesRequest.to_sampling_params in protocol.py:1997-2003.
        limit = default_max_tokens if cap is None else min(cap, default_max_tokens)
        return {"max_new_tokens": limit - 2}

    namespace = {
        "self": types.SimpleNamespace(
            tokenizer_manager=types.SimpleNamespace(
                model_config=types.SimpleNamespace(context_len=CONTEXT_LEN),
                num_reserved_tokens=0,
            ),
            default_sampling_params={},
        ),
        "request": types.SimpleNamespace(
            max_output_tokens=cap, stop=None, to_sampling_params=to_sampling_params
        ),
        "engine_prompt": [0] * TEXT_TOKENS,
        "processed_messages": processed_messages,
        "set_request_reasoning_end_token_ids": lambda *_args: None,
    }
    exec(dedent(source), namespace)
    return namespace["sampling_params"]


@pytest.fixture
def budget_source() -> str:
    patches = SGLangRuntimePatcher.for_launch(QWEN38_SGLANG_RECIPE, lora=False)
    (patch,) = [p for p in patches if p["path"] == SGLANG_IMAGE_BUDGET_PATCH["path"]]
    ((anchor, replacement),) = SGLANG_IMAGE_BUDGET_PATCH["substitutions"]
    assert [anchor, replacement] in patch["substitutions"]
    source, failed = ChatTemplatePatcher.apply(RESPONSES_BUDGET, [(anchor, replacement)])
    assert failed == []
    return source


@pytest.fixture
def image_messages() -> types.SimpleNamespace:
    return types.SimpleNamespace(
        stop=None, tool_call_constraint=None, image_data=[object()], reasoning_end_token_ids=None
    )


def validate_budget(params: dict[str, int | None], prompt_tokens: int) -> None:
    manager = types.SimpleNamespace(
        context_len=CONTEXT_LEN,
        num_reserved_tokens=0,
        allow_auto_truncate=False,
        validate_total_tokens=True,
    )
    exec(
        dedent(TOKENIZER_VALIDATION),
        {
            "self": manager,
            "obj": types.SimpleNamespace(sampling_params=params),
            "input_ids": [0] * prompt_tokens,
        },
    )


def test_default_image_requests_use_the_expanded_prompt_for_the_completion_budget(
    budget_source: str, image_messages: types.SimpleNamespace
) -> None:
    original = response_budget(RESPONSES_BUDGET, image_messages, cap=None)
    with pytest.raises(ValueError, match="262231"):
        validate_budget(original, IMAGE_PROMPT_TOKENS)

    patched_budget = response_budget(budget_source, image_messages, cap=None)
    assert patched_budget["max_new_tokens"] is None
    validate_budget(patched_budget, IMAGE_PROMPT_TOKENS)
    namespace = {
        "self": types.SimpleNamespace(max_new_tokens_limit=None, max_req_len=CONTEXT_LEN),
        "req": types.SimpleNamespace(
            origin_input_ids=[0] * IMAGE_PROMPT_TOKENS,
            sampling_params=types.SimpleNamespace(**patched_budget),
        ),
    }
    exec(dedent(SCHEDULER_BUDGET), namespace)
    assert namespace["max_new_tokens"] == 243_389


@pytest.mark.parametrize("processed", [False, True])
def test_default_text_only_requests_keep_the_original_budget(
    budget_source: str, image_messages: types.SimpleNamespace, processed: bool
) -> None:
    image_messages.image_data = []
    messages = image_messages if processed else None
    assert response_budget(budget_source, messages, cap=None) == {"max_new_tokens": 243_477}


def test_image_prompt_that_fills_context_is_still_rejected(
    budget_source: str, image_messages: types.SimpleNamespace
) -> None:
    params = response_budget(budget_source, image_messages, cap=None)
    with pytest.raises(ValueError, match=r"The input \(262144 tokens\)"):
        validate_budget(params, CONTEXT_LEN)


def test_image_requests_keep_explicit_output_caps(
    budget_source: str, image_messages: types.SimpleNamespace
) -> None:
    params = response_budget(budget_source, image_messages, cap=4096)
    assert params == {"max_new_tokens": 4094}
    validate_budget(params, IMAGE_PROMPT_TOKENS)


# -- the launch ----------------------------------------------------------------------------------


def mounts(cmd: list[str]) -> list[str]:
    return [
        cmd[i + 1]
        for i, arg in enumerate(cmd)
        if arg == "-v" and SGLANG_SERVING_RESPONSES in cmd[i + 1]
    ]


def test_every_sglang_launch_mounts_the_patched_file_without_adapters(verified):  # noqa: F811
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "sglang")
    patch, _ = SGLangRuntimePatcher.for_launch(recipe, lora=False)
    written = SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(patch)
    expected = f"{written}:{SGLANG_SERVING_RESPONSES}:ro"
    mgr = VLLMServerManager()
    for kwargs in ({}, {"gate": True}, {"gate": True, "api_key": "k"}):
        cmd = mgr.build_launch_command(model=DEFAULT_MODEL_ALIAS, engine="sglang", **kwargs)
        assert "--enable-lora" not in cmd
        assert mounts(cmd) == [expected], kwargs
    assert len(mounts(mgr.build_launch_command(model=MINIMA, gate=True))) == 1


def test_with_adapters_the_one_mounted_file_carries_all_patches(verified):  # noqa: F811
    install()
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "sglang")
    both, model_list = SGLangRuntimePatcher.for_launch(recipe, lora=True)
    assert both["substitutions"] == [
        *SGLANG_PHASE_MERGE_PATCH["substitutions"],
        *SGLANG_STREAM_PHASE_PATCH["substitutions"],
        *SGLANG_IMAGE_BUDGET_PATCH["substitutions"],
        *QWEN38_LORA_RECIPE["runtime_patches"][0]["substitutions"],
    ]
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine="sglang", gate=True
    )
    assert "--enable-lora" in cmd
    (mount,) = mounts(cmd)
    assert mount.startswith(
        f"{SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(both)}:"
    )
    alone, same_list = SGLangRuntimePatcher.for_launch(recipe, lora=False)
    assert same_list == model_list
    assert SGLangRuntimePatcher.file_name(alone) != SGLangRuntimePatcher.file_name(both)


def test_two_patches_of_one_file_that_pin_different_originals_are_a_registry_error():
    recipe = {
        "runtime_patches": [SGLANG_PHASE_MERGE_PATCH],
        "lora": {"runtime_patches": [{**SGLANG_PHASE_MERGE_PATCH, "sha256": "0" * 64}]},
    }
    assert len(SGLangRuntimePatcher.for_launch(recipe, lora=False)) == 1
    with pytest.raises(ValueError, match="different originals"):
        SGLangRuntimePatcher.for_launch(recipe, lora=True)


# -- failing closed ------------------------------------------------------------------------------


@pytest.fixture
def image_holds(monkeypatch):
    """The image's file is the given text; records the docker commands run."""
    state: dict[str, Any] = {"text": EXCERPT, "calls": []}

    def docker(cls, command):
        state["calls"].append(command[:2])
        if command[1] == "cp":
            pathlib.Path(command[3]).write_text(state["text"], encoding="utf-8", newline="\n")
        return types.SimpleNamespace(returncode=0, stdout="container-id\n")

    monkeypatch.setattr(SGLangRuntimePatcher, "_docker", classmethod(docker))
    return state


def pinned_to(text: str) -> dict[str, Any]:
    """The recipe's patch, pinned to a stand-in file's sha256."""
    return {**SGLANG_PHASE_MERGE_PATCH, "sha256": hashlib.sha256(text.encode()).hexdigest()}


def test_the_patched_file_is_written_from_the_images_own_copy(image_holds):
    patch = pinned_to(EXCERPT)
    assert SGLangRuntimePatcher.prepare(QWEN38_SGLANG_IMAGE, [patch]) is None
    written = SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(patch)
    assert PHASE_GATE not in written.read_text(encoding="utf-8")


def test_a_missing_target_fails_loud_and_writes_nothing(image_holds):
    # As after an image bump whose file no longer has the gate (or has it reworded).
    image_holds["text"] = EXCERPT.replace(
        PHASE_GATE, 'and merged[-1].get("phase") is msg.get("phase")'
    )
    patch = pinned_to(image_holds["text"])
    problem = SGLangRuntimePatcher.prepare(QWEN38_SGLANG_IMAGE, [patch])
    assert problem == "1 anchor(s) of the patch to serving_responses.py no longer match"
    assert not (SGLangRuntimePatcher.host_dir() / SGLangRuntimePatcher.file_name(patch)).exists()


def test_a_file_that_is_not_the_pinned_one_is_never_patched(image_holds):
    problem = SGLangRuntimePatcher.prepare(QWEN38_SGLANG_IMAGE, [SGLANG_PHASE_MERGE_PATCH])
    assert (
        problem
        == f"serving_responses.py in {QWEN38_SGLANG_IMAGE} is not the file the patch was written for"
    )


def test_another_image_is_refused_before_docker_runs_even_with_a_cached_file(image_holds):
    patch = pinned_to(EXCERPT)
    assert SGLangRuntimePatcher.prepare(QWEN38_SGLANG_IMAGE, [patch]) is None
    image_holds["calls"].clear()
    other = "lmsysorg/sglang@sha256:" + "f" * 64
    assert SGLangRuntimePatcher.prepare(other, [patch]) == (
        f"the patch to serving_responses.py is pinned to {QWEN38_SGLANG_IMAGE}, not {other}"
    )
    assert image_holds["calls"] == []
    # A file written for one image is never the name another image's launch would mount.
    assert SGLangRuntimePatcher.file_name(patch) != SGLangRuntimePatcher.file_name(
        {**patch, "image": other}
    )


# -- _docker ------------------------------------------------------------------------------------


def test_sglang_runtime_patcher_prepare_reports_when_the_patch_cannot_be_written(
    image_holds, monkeypatch
):
    # A cache directory that exists but refuses the write (an immutable or read-only cache).
    patch = pinned_to(EXCERPT)
    SGLangRuntimePatcher.host_dir().mkdir(parents=True, exist_ok=True)

    def refuse(cls, *args, **kwargs):
        raise OSError("read-only file system")

    monkeypatch.setattr(Path, "mkdir", refuse)
    problem = SGLangRuntimePatcher.prepare(QWEN38_SGLANG_IMAGE, [patch])
    assert problem is not None
    assert "could not write" in problem
    assert "read-only file system" in problem


@pytest.fixture
def docker_subprocess(monkeypatch):
    """A `subprocess.run` stand-in for `SGLangRuntimePatcher._docker`'s one command."""
    calls: list[tuple[list[str], dict[str, Any]]] = []
    result = types.SimpleNamespace(returncode=0, stdout="id\n", stderr="")

    def run(command, **kwargs):
        calls.append((list(command), dict(kwargs)))
        return result

    monkeypatch.setattr(subprocess, "run", run)
    return calls


def test_sglang_runtime_patcher_docker_runs_the_command_and_returns_its_result(
    docker_subprocess,
):
    command = ["docker", "version"]
    result = SGLangRuntimePatcher._docker(command)
    assert result.returncode == 0
    assert result.stdout == "id\n"
    (ran,) = docker_subprocess
    assert ran[0] == command
    assert ran[1] == {
        "capture_output": True,
        "text": True,
        "timeout": DOCKER_TIMEOUT_S,
        "check": False,
    }


def test_sglang_runtime_patcher_docker_returns_none_when_the_command_cannot_run(
    docker_subprocess, monkeypatch
):
    def run(command, **kwargs):
        raise subprocess.TimeoutExpired(command, kwargs["timeout"])

    monkeypatch.setattr(subprocess, "run", run)
    assert SGLangRuntimePatcher._docker(["docker", "create", "image"]) is None
