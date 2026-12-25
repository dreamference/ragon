"""scripts/check_model_pins.py: a pinned revision the Hub no longer has fails, a silent Hub does not."""

import importlib.util
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
import yaml

from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS, ModelMatrixRegistry

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "check_model_pins", ROOT / "scripts/check_model_pins.py"
)
sys.path.insert(0, str(ROOT / "scripts"))
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

FLASH_NEXT = "local-inference-lab/Qwen3.8-Flash-Next-NVFP4"


@pytest.fixture
def hub(monkeypatch):
    """A Hub on loopback: 200 for every path but those in `answers`, whose statuses it gives in turn."""
    answers: dict[str, list[int]] = {}
    asked: list[str] = []

    class Hub(BaseHTTPRequestHandler):
        def do_GET(self):
            asked.append(self.path)
            left = answers.get(self.path, [200])
            self.send_response(left.pop(0) if len(left) > 1 else left[0])
            self.end_headers()

        def log_message(self, *_args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Hub)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The list is made from the real Hub's addresses; only the questions go to the stand-in.
    pins = check.pinned_downloads()
    monkeypatch.setattr(check, "pinned_downloads", lambda: pins)
    monkeypatch.setattr(check, "HUB", f"http://127.0.0.1:{server.server_port}")
    monkeypatch.setattr(check, "WAIT_S", 0.0)
    yield answers, asked
    server.shutdown()
    server.server_close()


def path_of(repo: str) -> str:
    revision = ModelMatrixRegistry.pinned_revision(repo)
    return f"/api/models/{repo}/revision/{revision}"


def test_every_pinned_hub_download_is_asked_for_and_nothing_release_hosted(hub, capsys):
    _, asked = hub
    assert check.main() == 0
    assert "NOT CHECKED" not in capsys.readouterr().out
    wanted = {
        path_of(spec.hf_repo_id)
        for key, spec in ModelMatrixRegistry.MATRIX.items()
        if ModelMatrixRegistry.pinned_revision(key)
        and ModelMatrixRegistry.get_release_source(key) is None
    }
    assert path_of(FLASH_NEXT) in wanted and wanted < set(asked)
    named = {"/".join(path.split("/")[2:5]) for path in asked}
    assert named >= {
        "models/nvidia/GLM-5.3-Flash-NVFP4",
        "models/Snowflake/snowflake-arctic-embed-m-v2.0",
        "models/nomic-ai/nomic-embed-text-v1.5",
        "models/Xenova/siglip-base-patch16-224",
        "models/ggerganov/whisper.cpp",
        "datasets/SWE-bench/SWE-bench_Multilingual",
    }
    assert not any("/dreamference/" in path for path in asked)


@pytest.mark.parametrize("status", [401, 404, 410])
def test_a_revision_the_hub_no_longer_has_fails_and_is_named(hub, capsys, status):
    answers, _ = hub
    answers[path_of(FLASH_NEXT)] = [status]
    assert check.main() == 1
    errors = [line for line in capsys.readouterr().out.splitlines() if "::error::" in line]
    assert len(errors) == 1 and FLASH_NEXT in errors[0] and f"HTTP {status}" in errors[0]


def test_a_busy_hub_is_asked_again(hub, capsys):
    answers, asked = hub
    answers[path_of(FLASH_NEXT)] = [429, 503, 404]
    assert check.main() == 1
    assert asked.count(path_of(FLASH_NEXT)) == 3


def test_a_hub_that_gives_no_answer_is_a_warning_and_not_a_pass(hub, capsys):
    answers, _ = hub
    repo = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
    answers[path_of(repo)] = [503]
    assert check.main() == 0
    lines = [line for line in capsys.readouterr().out.splitlines() if repo in line]
    assert len(lines) == 1 and lines[0].startswith("::warning::") and "NOT CHECKED" in lines[0]


def test_the_workflow_that_checks_our_pins_online_runs_it():
    workflow = yaml.safe_load(
        (ROOT / ".github/workflows/engine-flags.yml").read_text(encoding="utf-8")
    )
    steps = [step.get("run", "") for step in workflow["jobs"]["engine-flags"]["steps"]]
    assert "python scripts/check_model_pins.py" in steps
