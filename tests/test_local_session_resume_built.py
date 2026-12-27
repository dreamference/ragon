"""Start a local session with the built ragon and resume it in a new process (#2000)."""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import subprocess
from pathlib import Path
from typing import Any, Final

import pytest

from tests.built_ragon import built_here
from tests.remote_conform import MockModel, environment

pytestmark = [pytest.mark.installed_binary, built_here(shutil.which("ragon"))]

FIRST_USER: Final[str] = "Remember local session marker alpha-731."
FIRST_ASSISTANT: Final[str] = "Stored marker beta-942."
SECOND_USER: Final[str] = "Recall the stored marker now."
SECOND_ASSISTANT: Final[str] = "Recalled alpha-731 and beta-942."
THIRD_USER: Final[str] = "Confirm the resumed thread again."
THIRD_ASSISTANT: Final[str] = "Confirmed gamma-518."
UNKNOWN_SESSION: Final[str] = "00000000-0000-0000-0000-000000000000"


def _binary() -> str:
    found = os.environ.get("RAGON_BIN") or shutil.which("ragon")
    if found:
        return found
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN) was given")
    pytest.skip("no ragon binary: set RAGON_BIN")


def _assistant_item(index: int, text: str) -> list[dict[str, Any]]:
    return [
        {
            "type": "message",
            "role": "assistant",
            "id": f"msg_{index}",
            "content": [{"type": "output_text", "text": text}],
        }
    ]


def _set_up(home: Path, port: int) -> tuple[dict[str, str], Path]:
    env = environment(home, port)
    (home / "codex" / "config.toml").write_text("[features]\nmemories = false\n", encoding="utf-8")
    work = home / "work"
    work.mkdir(exist_ok=True)
    return env, work


def _run_exec(
    binary: str, work: Path, env: dict[str, str], *args: str
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [binary, "exec", *args],
        cwd=work,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=90,
        encoding="utf-8",
        check=False,
    )


def _saved_session_id(home: Path) -> str:
    rollouts = sorted((home / "codex" / "sessions").rglob("rollout-*.jsonl"))
    assert len(rollouts) == 1, f"expected one saved rollout, found {rollouts}"
    first_line = json.loads(rollouts[0].read_text(encoding="utf-8").splitlines()[0])
    payload = first_line.get("payload") if isinstance(first_line, dict) else None
    if isinstance(payload, dict) and isinstance(payload.get("id"), str):
        return payload["id"]
    return rollouts[0].stem[-36:]


def _content_texts(content: Any) -> list[str]:
    if isinstance(content, str):
        return [content]
    if not isinstance(content, list):
        return []
    return [
        part["text"]
        for part in content
        if isinstance(part, dict) and isinstance(part.get("text"), str)
    ]


def _request_messages(raw_request: bytes) -> list[tuple[str, str]]:
    payload = json.loads(raw_request.decode("utf-8"))
    found: list[tuple[str, str]] = []
    for item in payload.get("input") or []:
        if not isinstance(item, dict):
            continue
        role = str(item.get("role") or "")
        for text in _content_texts(item.get("content")):
            found.append((role, text))
    return found


def _assert_ordered_subsequence(
    messages: list[tuple[str, str]],
    expected: list[tuple[str, str]],
) -> None:
    cursor = 0
    for role, text in messages:
        want_role, want_text = expected[cursor]
        if role == want_role and want_text in text:
            cursor += 1
            if cursor == len(expected):
                return
    pytest.fail(f"missing {expected[cursor]!r} in order within model input: {messages!r}")


def test_exec_resume_in_a_new_process_sends_prior_turn_history_to_the_model(
    tmp_path: Path,
) -> None:
    """Turn 1 starts a local session; process 2 resumes by ID and process 3 resumes with --last."""
    binary = _binary()
    model = MockModel(
        items=[
            _assistant_item(0, FIRST_ASSISTANT),
            _assistant_item(1, SECOND_ASSISTANT),
            _assistant_item(2, THIRD_ASSISTANT),
        ]
    )
    asyncio.run(model.start())
    try:
        env, work = _set_up(tmp_path, model.port)

        first = _run_exec(binary, work, env, "--skip-git-repo-check", FIRST_USER)
        assert first.returncode == 0, first.stdout
        assert FIRST_ASSISTANT in first.stdout, first.stdout
        assert len(model.requests) == 1
        _assert_ordered_subsequence(
            _request_messages(model.requests[0]),
            [("user", FIRST_USER)],
        )

        session_id = _saved_session_id(tmp_path)

        second = _run_exec(
            binary,
            work,
            env,
            "resume",
            "--skip-git-repo-check",
            session_id,
            SECOND_USER,
        )
        assert second.returncode == 0, second.stdout
        assert SECOND_ASSISTANT in second.stdout, second.stdout
        assert len(model.requests) == 2
        _assert_ordered_subsequence(
            _request_messages(model.requests[1]),
            [
                ("user", FIRST_USER),
                ("assistant", FIRST_ASSISTANT),
                ("user", SECOND_USER),
            ],
        )

        third = _run_exec(
            binary,
            work,
            env,
            "resume",
            "--skip-git-repo-check",
            "--last",
            THIRD_USER,
        )
        assert third.returncode == 0, third.stdout
        assert THIRD_ASSISTANT in third.stdout, third.stdout
        assert len(model.requests) == 3
        _assert_ordered_subsequence(
            _request_messages(model.requests[2]),
            [
                ("user", FIRST_USER),
                ("assistant", FIRST_ASSISTANT),
                ("user", SECOND_USER),
                ("assistant", SECOND_ASSISTANT),
                ("user", THIRD_USER),
            ],
        )
    finally:
        asyncio.run(model.stop())


def test_exec_resume_unknown_session_exits_nonzero_with_message_and_no_traceback(
    tmp_path: Path,
) -> None:
    """Resuming a nonexistent session ID fails cleanly without calling the model or panicking."""
    binary = _binary()
    model = MockModel()
    asyncio.run(model.start())
    try:
        env, work = _set_up(tmp_path, model.port)
        done = _run_exec(
            binary,
            work,
            env,
            "resume",
            "--skip-git-repo-check",
            UNKNOWN_SESSION,
            "hello",
        )
        assert done.returncode != 0, done.stdout
        assert done.stdout.strip(), "expected an error message for unknown session resume"
        assert "panicked at" not in done.stdout, done.stdout
        assert "Traceback" not in done.stdout, done.stdout
        assert model.requests == []
    finally:
        asyncio.run(model.stop())
