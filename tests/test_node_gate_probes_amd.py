"""Feed AMD evidence probes the reports of successful and broken measurements."""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

PROBES: Final = Path(__file__).resolve().parents[1] / "scripts" / "node_gate_probes"
SPLIT_ROWS: Final = {"G4", "G5", "G6", "G8"}
CANDIDATE: Final = "0.9.12-rc.1"
KEYS: Final = {
    "G3": "pair_ok wrong_key_refused api_chat_ok fresh_0910_only",
    "G4": (
        "candidate determinism_pass graph_check_pass spec_check_pass prefix_check_pass "
        "chunk_check_pass batch_check_pass ctest_passed ctest_failed c3_reps "
        "sparse_head_verified drafter_off_lines decode_tok_s c3_tau gb10_tau_mean"
    ),
    "G5": "prefill_prompt_tokens prefill_tok_s",
    "G6": "candidate c2_ppl_ratio c4_needle_tokens c4_depths_total c4_ref_depths c4_depths_matched",
    "G7": "ask_ok work_ok",
    "G8": (
        "candidate structured_server_tests_pass structured_tests_failed "
        "structured_tests_skipped batch_check_pass"
    ),
    "G9": "job_run_ok disconnect_survived shell_refused gpu_masked_in_sandbox",
    "G10": "model_present drafter_present sparse_head_present",
    "G11": "worktree_commit_ok nothing_pushed",
    "G13": "forge_ok",
    "G14": "web_policy_ok",
    "G18": "update_ok rolled_back models_ok_after",
}
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX probes")


def lines(*records: dict) -> str:
    """Encode the raw JSON Lines emitted by a product command."""
    return "".join(json.dumps(record) + "\n" for record in records)


def reports(row: str, broken: bool) -> dict[str, str]:
    """Build raw measurements with one concrete regression per row."""
    model = {"data": [{"id": "test-model", "owned_by": "ragon-engine"}]}
    if row == "G3":
        paired = {"node": "gate-node"}
        chat = {"choices": [{"message": {"content": "OK"}}]}
        return {
            "client.before.json": "[]",
            "gb10.before.json": "[]",
            "client.after.json": json.dumps([paired]),
            "gb10.after.json": json.dumps([paired] if not broken else []),
            "node.version": f"ragon {CANDIDATE}\n",
            "chat.json": json.dumps(chat),
            "wrong-key.json": json.dumps(
                {"error": {"code": "invalid_api_key"}} if not broken else chat
            ),
            "wrong-key.status": "401" if not broken else "200",
        }
    if row == "G4":
        sample = (
            "drafter head: sparse\ndecode: 64 tokens in 1.200 s (53.33 tok/s)\n"
            "spec: 16 steps, 4.00 tokens/step, 1.0 ms/step\n"
            "sparse head: 16 of 16 steps, 0 fallbacks to the full head\n"
        )
        result = {f"c3-amd-{i}.log": sample for i in range(1, 4)}
        result["c3-gb10.log"] = sample
        result.update(
            {f"{check}.log": f"{check} check passed\n" for check in ("graph", "spec", "prefix", "chunk", "batch")}
        )
        ids = lines({"ids": [1, 2], "text": "ab", "prompt_ids": [15], "prefill_s": 1})
        result["greedy-1.jsonl"] = ids
        result["greedy-2.jsonl"] = ids if not broken else ids.replace('"ab"', '"ac"')
        result["ctest.xml"] = "<testsuite>" + "".join(
            f'<testcase name="kernel-{i}" status="run"/>' for i in range(25)
        ) + "</testsuite>"
        return result
    if row == "G5":
        tokens = 31999 if broken else 32768
        return {"prefill.log": f"prefill: {tokens} tokens in 2.000 s (16384 tok/s); 0 image tokens, the tower 0.000 s on 0 images\n"}
    if row == "G6":
        plan = {"prompt": 0, "cont": [7, 8]}
        scores = {"pos": [{"lp": {"7": -1.0}}, {"lp": {"8": -2.0}}]}
        cases = [
            {"depth": depth, "tokens": 120000, "prompt_tokens": 120100,
             "passed": True, "found": True, "corrupted": None}
            for depth in (0.1, 0.5, 0.9)
        ]
        amd_cases = [dict(case) for case in cases]
        if broken:
            amd_cases[1]["found"] = amd_cases[1]["passed"] = False
        return {
            "force.jsonl": lines(plan),
            "force-amd.jsonl": lines(scores),
            "force-gb10.jsonl": lines(scores),
            "needle-amd.json": json.dumps({"model": "test-model", "cases": amd_cases}),
            "needle-gb10.json": json.dumps({"model": "test-model", "cases": cases}),
        }
    if row == "G7":
        answer = {"type": "item.completed", "item": {"type": "agent_message", "text": "gate-answer"}}
        tool = {"type": "item.completed", "item": {"type": "command_execution", "exit_code": 0,
                "aggregated_output": "gate-work-proof"}}
        done = {"type": "turn.completed", "usage": {"input_tokens": 32000}}
        return {
            "ask.jsonl": lines(answer, done),
            "work.jsonl": lines(answer, done) if broken else lines(tool, answer, done),
        }
    if row == "G8":
        return {
            "server.xml": (
                '<testsuites><testsuite><testcase classname="test_structured" name="test_json_schema_greedy">'
                + ("<skipped/>" if broken else "")
                + '</testcase><testcase classname="test_vision" name="test_vision_chat"/>'
                  "</testsuite></testsuites>"
            ),
            "batch.log": "batch check passed\n",
        }
    if row == "G9":
        return {
            "running.json": json.dumps({"id": "example", "status": "running"}),
            "finished.json": json.dumps({"id": "example", "status": "done", "exit_code": 0}),
            "fetched.txt": "sandbox-gpu=visible\n" if broken else "sandbox-gpu=masked\n",
            "shell.status": "1",
            "shell.stderr": "Only Ragon node operations are allowed.\n",
            "cancelled.json": json.dumps({"id": "cancel-example", "status": "cancelled"}),
        }
    if row == "G10":
        weights = {"model/model.safetensors": "model", "drafter/model.safetensors": "drafter",
                   "sparse-head/model.safetensors": "sparse"}
        manifest = "".join(
            f"{hashlib.sha256(value.encode()).hexdigest()}  {name}\n"
            for name, value in weights.items()
        )
        return {
            **{f"installed/{name}": val for name, val in weights.items()},
            "gb10.sha256": manifest if not broken else manifest.replace(
                hashlib.sha256(b"sparse").hexdigest(), "0" * 64
            ),
            "models.json": json.dumps(model),
        }
    if row == "G11":
        best = {"n": 3, "chosen": 2, "attempts": [{"attempt": n} for n in range(1, 4)]}
        task = {"status": "done", "result": {"branch": "night/probe", "best_of": best}}
        return {"task.json": json.dumps(task), "report.md": "Best of 3; chose attempt 2\n"}
    if row == "G13":
        head = "b" * 40
        return {
            "local.commit": head,
            "remote.refs": f"{'c' * 40 if broken else head}\trefs/heads/gate-probe\n",
            "forge-health.json": '{"status":"pass"}',
            "forge.browse": "=;eth0;IPv4;Gate Forge;_ragon-forge._tcp;local;gate.local;192.0.2.1;2222;\n",
        }
    if row == "G14":
        def exchange(route: str, status: int) -> dict:
            return {"request": {"url": f"https://gate.invalid{route}"}, "response": {"status": status}}

        phone = [exchange("/signin", 200), exchange("/account", 401), exchange("/account", 200)]
        desktop = [exchange("/ragon/v1/users/me", 200),
                   exchange("/ragon/v1/users/me", 200 if broken else 401)]
        return {
            "phone.har": json.dumps({"log": {"entries": phone}}),
            "desktop.har": json.dumps({"log": {"entries": desktop}}),
        }
    assert row == "G18"
    return {
        "before.version": "ragon 0.9.11\n",
        "updated.version": f"ragon {CANDIDATE}\n",
        "after-failure.version": "ragon 0.9.12-rc.2\n" if broken else f"ragon {CANDIDATE}\n",
        "failed-update.log": f"the node did not come up healthy on v0.9.12-rc.2 (startup); rolled back to v{CANDIDATE}\n",
        "updated.models.json": json.dumps(model),
        "after-failure.models.json": json.dumps(model),
    }


def setup_git(tmp_path: Path, broken: bool) -> None:
    """Create a real Git worktree result and a disposable remote that must stay unchanged."""
    repo = tmp_path / "repo"
    remote = tmp_path / "remote"
    tree = tmp_path / "tree"

    def git(*args: str) -> str:
        return subprocess.check_output(
            ["git", "-c", "user.name=Gate Test", "-c", "user.email=gate@example.invalid", *args],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()

    git("init", "--bare", str(remote))
    git("init", "-b", "main", str(repo))
    git("-C", str(repo), "commit", "--allow-empty", "-m", "base")
    git("-C", str(repo), "remote", "add", "origin", str(remote))
    git("-C", str(repo), "push", "origin", "main")
    inputs = tmp_path / "run-amd" / "G11"
    (inputs / "base.commit").write_text(git("-C", str(repo), "rev-parse", "HEAD"))
    (inputs / "remote.before").write_text(git("-C", str(repo), "ls-remote", "--refs", "origin") + "\n")
    git("-C", str(repo), "worktree", "add", "-b", "night/probe", str(tree))
    (tree / "result.txt").write_text("night result\n")
    git("-C", str(tree), "add", "result.txt")
    git("-C", str(tree), "commit", "-m", "night: fixture")
    if broken:
        git("-C", str(tree), "push", "origin", "night/probe")
    (inputs / "repo.path").write_text(str(repo))


@pytest.mark.parametrize("row", KEYS)
@pytest.mark.parametrize("broken", [False, True], ids=["passing", "broken-measurement"])
def test_probe_measures_row(tmp_path: Path, row: str, broken: bool) -> None:
    """The executable has to read the underlying measurements and refuse the regression."""
    probe = PROBES / f"{row}{'-amd' if row in SPLIT_ROWS else ''}.sh"
    assert os.access(probe, os.X_OK), f"missing executable AMD probe for {row}"
    row_dir = tmp_path / "run-amd" / row
    row_dir.mkdir(parents=True)
    (row_dir / "candidate").write_text(CANDIDATE + "\n")
    for name, content in reports(row, broken).items():
        path = row_dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    if row == "G11":
        setup_git(tmp_path, broken)
    if row == "G13":
        import zipfile

        with zipfile.ZipFile(row_dir / "forge-backup.zip", "w") as archive:
            archive.writestr("gitea-db.sql", "CREATE TABLE repository (id INTEGER);")
            archive.writestr("repos/gate.git/HEAD", "ref: refs/heads/main\n")
    env = {
        **os.environ,
        "NODE_GATE_AMD_INPUTS": str(tmp_path),
        "NODE_GATE_RUN_ID": "run-amd",
        "NODE_GATE_CANDIDATE": CANDIDATE,
    }
    result = subprocess.run([str(probe)], env=env, text=True, capture_output=True, timeout=30, check=False)
    if broken:
        assert result.returncode != 0
        assert result.stderr.strip()
        assert not result.stdout
        return
    assert result.returncode == 0, result.stderr
    evidence = dict(line.split("=", 1) for line in result.stdout.splitlines())
    assert evidence.keys() == set(KEYS[row].split())
    if "candidate" in evidence:
        assert evidence["candidate"] == CANDIDATE
    if row == "G5":
        assert evidence == {"prefill_prompt_tokens": "32768", "prefill_tok_s": "16384"}
