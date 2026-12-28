"""Feed AMD evidence probes the reports of successful and broken measurements."""

from __future__ import annotations

import hashlib
import io
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path
from typing import Final

import pytest

PROBES: Final = Path(__file__).resolve().parents[1] / "scripts" / "node_gate_probes"
CANDIDATE: Final = "0.9.12-rc.1"
HOTFIX: Final = "0.9.12.1"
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


MODEL: Final = {"data": [{"id": "test-model", "owned_by": "ragon-engine"}]}


def pairing(broken: bool) -> dict[str, str]:
    paired = {"node": "gate-node"}
    chat = {"choices": [{"message": {"content": "OK"}}]}
    return {
        "client.before.json": "[]",
        "gb10.before.json": "[]",
        "client.after.json": json.dumps([paired]),
        "gb10.after.json": json.dumps([paired]),
        "node.version": f"ragon {CANDIDATE}\n",
        "chat.json": json.dumps(chat),
        "wrong-key.json": json.dumps(
            {"error": {"code": "invalid_api_key"}} if not broken else chat
        ),
        "wrong-key.status": "401" if not broken else "200",
        "wrong-ssh.status": "255",
        "wrong-ssh.stderr": "Pairing target: Permission denied (publickey).",
    }


def decode(broken: bool) -> dict[str, str]:
    sample = (
        "decode: 64 tokens in 1.200 s (53.33 tok/s)\n"
        "spec: 16 steps, 4.00 tokens/step, 1.0 ms/step\n"
        "sparse head: 16 of 16 steps, 0 fallbacks to the full head\n"
    ) * 16
    sample = "drafter head: sparse, 256 fixed\n" + sample
    result = {f"c3-amd-{i}.log": sample for i in range(1, 4)}
    result["c3-gb10.log"] = sample
    result.update(
        {
            f"{check}.log": f"{check} check passed\n"
            for check in ("graph", "spec", "prefix", "chunk", "batch")
        }
    )
    ids = lines(
        *(
            {"ids": [1, 2], "text": "ab", "prompt_ids": [token], "prefill_s": 1}
            for token in range(16)
        )
    )
    result["greedy-1.jsonl"] = ids
    result["greedy-2.jsonl"] = ids if not broken else ids.replace('"ab"', '"ac"')
    result["ctest.xml"] = (
        "<testsuite>"
        + "".join(f'<testcase name="kernel-{i}" status="run"/>' for i in range(25))
        + "</testsuite>"
    )
    return result


def prefill(broken: bool) -> dict[str, str]:
    tokens = 31999 if broken else 32768
    return {
        "prefill.log": f"prefill: {tokens} tokens in 2.000 s (16384 tok/s); "
        "0 image tokens, the tower 0.000 s on 0 images\n"
    }


def quality(broken: bool) -> dict[str, str]:
    plan = {"prompt": 0, "cont": [7, 8]}
    scores = {"pos": [{"lp": {"7": -1.0}}, {"lp": {"8": -2.0}}]}
    cases = [
        {
            "depth": depth,
            "tokens": 120000,
            "prompt_tokens": 119210,
            "passed": True,
            "found": True,
            "corrupted": None,
        }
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


def work_request(tokens: int, *, session_note: str = " (new)", reuse: str = "0") -> str:
    """Format the request summary emitted by the candidate server."""
    return (
        f"request: session 0{session_note}, {tokens} prompt tokens ({reuse} reused), "
        "prefill 2.00 s (1 chunks, 0 beside a decode, 16000 tok/s of compute); "
        "8 tokens in 0.20 s (40.0 tok/s), stop; 8 passes (0 batched)\n"
    )


def session(broken: bool) -> dict[str, str]:
    ask = lines(
        {
            "method": "item/completed",
            "params": {
                "threadId": "ask",
                "turnId": "turn",
                "item": {"type": "agentMessage", "text": "gate-answer"},
            },
        },
        {
            "method": "turn/completed",
            "params": {"threadId": "ask", "turn": {"id": "turn", "status": "completed"}},
        },
    )
    answer = {"type": "item.completed", "item": {"type": "agent_message", "text": "gate-answer"}}
    tool = {
        "type": "item.completed",
        "item": {
            "type": "command_execution",
            "exit_code": 0,
            "aggregated_output": "gate-work-proof",
        },
    }
    done = {"type": "turn.completed", "usage": {"input_tokens": 66000}}
    return {
        "ask.jsonl": ask,
        "work-server.log": work_request(32000) + work_request(34000, session_note=""),
        "work.jsonl": lines(answer, done) if broken else lines(tool, answer, done),
    }


def structured(broken: bool) -> dict[str, str]:
    return {
        "server.xml": (
            '<testsuites><testsuite><testcase classname="test_structured" name="test_json_schema_greedy">'
            + ("<skipped/>" if broken else "")
            + '</testcase><testcase classname="test_vision" name="test_the_model_sees_the_colour"/>'
            "</testsuite></testsuites>"
        ),
        "batch.log": "batch check passed\n",
    }


def limit_record(kind: str) -> str:
    return json.dumps(
        {
            "id": f"example-{kind}",
            "status": "failed",
            "finished": "2026-01-01T00:00:05Z",
            "exit_code": None,
            "time": "10s",
            "memory": "128M",
            "note": "the job was stopped without a result: it passed its time limit (10s), "
            "its memory cap (128M), or the node was restarted",
        }
    )


def limit_log(kind: str, result: str) -> str:
    return f"ragon-job-example-{kind}.service: Failed with result '{result}'.\n"


def job(broken: bool) -> dict[str, str]:
    return {
        "running.json": json.dumps({"id": "example", "status": "running"}),
        "finished.json": json.dumps(
            {
                "id": "example",
                "status": "done",
                "exit_code": 0,
                "fetched": "2026-01-01T00:00:06Z",
                "finished": "2026-01-01T00:00:05Z",
            }
        ),
        "running.at": "2026-01-01T00:00:02Z",
        "sender-disconnected.at": "2026-01-01T00:00:03Z",
        "host-devices.json": json.dumps(["/dev/null", "/dev/kfd", "/dev/dri/renderD128"]),
        "fetched-devices.json": json.dumps(["/dev/null", "/dev/kfd"] if broken else ["/dev/null"]),
        "shell.status": "2",
        "shell.stderr": "this key may only ask for Ragon node operations\n",
        "cancelled.json": json.dumps({"id": "cancel-example", "status": "cancelled"}),
        "over-memory.json": limit_record("memory"),
        "over-memory.log": limit_log("memory", "oom-kill"),
        "over-time.json": limit_record("time"),
        "over-time.log": limit_log("time", "timeout"),
    }


def sync(broken: bool) -> dict[str, str]:
    weights = {
        "model/model.safetensors": "model",
        "drafter/model.safetensors": "drafter",
        "sparse-head/model.safetensors": "sparse",
    }
    manifest = "".join(
        f"{hashlib.sha256(value.encode()).hexdigest()}  {name}\n" for name, value in weights.items()
    )
    return {
        **{f"installed/{name}": val for name, val in weights.items()},
        "gb10.sha256": manifest
        if not broken
        else manifest.replace(hashlib.sha256(b"sparse").hexdigest(), "0" * 64),
        "models.json": json.dumps(MODEL),
        "gb10.models.json": json.dumps(MODEL),
    }


def night(_broken: bool) -> dict[str, str]:
    best = {"n": 3, "chosen": 2, "attempts": [{"attempt": n} for n in range(1, 4)]}
    task = {"status": "done", "result": {"branch": "night/probe", "best_of": best}}
    return {"task.json": json.dumps(task), "report.md": "Best of 3; chose attempt 2\n"}


def forge(broken: bool) -> dict[str, str]:
    head = "b" * 40
    return {
        "local.commit": head,
        "remote.refs": f"{'c' * 40 if broken else head}\trefs/heads/gate-probe\n",
        "forge-health.json": '{"status":"pass"}',
        "forge.browse": "=;eth0;IPv4;Gate Forge;_ragon-forge._tcp;local;forge.invalid;;2222;\n",
        "forge-backup/manifest.json": json.dumps(
            {"refs": {"fixture/gate": {"refs/heads/gate-probe": head}}}
        ),
    }


def web_policy(broken: bool) -> dict[str, str]:
    def exchange(route: str, status: int, agent: str) -> dict:
        return {
            "request": {
                "url": f"https://gate.invalid{route}",
                "headers": [{"name": "User-Agent", "value": agent}],
            },
            "response": {"status": status},
        }

    phone = [
        exchange(route, status, "Firefox Mobile")
        for route, status in (("/signin", 200), ("/account", 401), ("/account", 200))
    ]
    desktop = [
        exchange("/ragon/v1/users/me", status, "Electron/40")
        for status in (200, 200 if broken else 401)
    ]
    return {
        "phone.har": json.dumps({"log": {"entries": phone}}),
        "desktop.har": json.dumps({"log": {"entries": desktop}}),
    }


def update(broken: bool) -> dict[str, str]:
    return {
        "before.version": "ragon 0.9.11\n",
        "updated.version": f"ragon {CANDIDATE}\n",
        "after-failure.version": "ragon 0.9.12-rc.2\n" if broken else f"ragon {CANDIDATE}\n",
        "failed-update.log": "Error: Ragon 0.9.12-rc.2 was not installed, "
        f"and version {CANDIDATE} is back: it failed its health check\n",
        "update.status": "0",
        "failed-update.status": "1",
        "updated.models.json": json.dumps(MODEL),
        "after-failure.models.json": json.dumps(MODEL),
    }


REPORTS: Final = {
    "G3": pairing,
    "G4": decode,
    "G5": prefill,
    "G6": quality,
    "G7": session,
    "G8": structured,
    "G9": job,
    "G10": sync,
    "G11": night,
    "G13": forge,
    "G14": web_policy,
    "G18": update,
}


def setup_git(tmp_path: Path, fault: str | None) -> None:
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
    (inputs / "remote.before").write_text(
        git("-C", str(repo), "ls-remote", "--refs", "origin") + "\n"
    )
    git("-C", str(repo), "worktree", "add", "-b", "night/probe", str(tree))
    (tree / "result.txt").write_text("night result\n")
    git("-C", str(tree), "add", "result.txt")
    if fault != "no-commit":
        git("-C", str(tree), "commit", "-m", "night: fixture")
    if fault == "upstream-ref":
        git("-C", str(tree), "push", "origin", "night/probe")
    (inputs / "repo.path").write_text(str(repo))


def run_probe(
    tmp_path: Path,
    row: str,
    artifacts: dict[str, str],
    *,
    candidate: str = CANDIDATE,
    night_fault: str | None = None,
) -> subprocess.CompletedProcess[str]:
    """Stage a single evidence bundle and run its public probe."""
    probe = PROBES / f"{row}.sh"
    assert os.access(probe, os.X_OK), f"missing executable AMD probe for {row}"
    row_dir = tmp_path / "run-amd" / row
    row_dir.mkdir(parents=True)
    (row_dir / "candidate").write_text(candidate + "\n")
    for name, content in artifacts.items():
        path = row_dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    if row == "G11":
        setup_git(tmp_path, night_fault)
    if row == "G13":
        with tarfile.open(row_dir / "forge-backup" / "dump.tar.gz", "w:gz") as archive:
            for name, body in (
                ("forgejo-db.sql", b"CREATE TABLE repository (id INTEGER);"),
                ("repos/fixture/gate.git/HEAD", b"ref: refs/heads/main\n"),
            ):
                member = tarfile.TarInfo(name)
                member.size = len(body)
                archive.addfile(member, io.BytesIO(body))
    env = {
        **os.environ,
        "NODE_GATE_AMD_INPUTS": str(tmp_path),
        "NODE_GATE_RUN_ID": "run-amd",
        "NODE_GATE_CANDIDATE": candidate,
    }
    return subprocess.run(
        [str(probe)], env=env, text=True, capture_output=True, timeout=30, check=False
    )


def assert_refused(result: subprocess.CompletedProcess[str], reason: str) -> None:
    assert result.returncode != 0
    assert reason in result.stderr
    assert not result.stdout


@pytest.mark.parametrize("row", KEYS)
@pytest.mark.parametrize("broken", [False, True], ids=["passing", "broken-measurement"])
def test_probe_measures_row(tmp_path: Path, row: str, broken: bool) -> None:
    """The executable has to read the underlying measurements and refuse the regression."""
    result = run_probe(
        tmp_path, row, REPORTS[row](broken), night_fault="upstream-ref" if broken else None
    )
    if broken:
        assert_refused(result, f"{row}:")
        return
    assert result.returncode == 0, result.stderr
    evidence = dict(line.split("=", 1) for line in result.stdout.splitlines())
    assert evidence.keys() == set(KEYS[row].split())
    if "candidate" in evidence:
        assert evidence["candidate"] == CANDIDATE
    if row == "G5":
        assert evidence == {"prefill_prompt_tokens": "32768", "prefill_tok_s": "16384"}
    if row == "G4":
        assert evidence["decode_tok_s"] == "53.33"
        assert evidence["c3_tau"] == "4"
        assert evidence["ctest_passed"] == "25"
    if row == "G6":
        assert evidence["c2_ppl_ratio"] == "1"
        assert evidence["c4_depths_matched"] == "3"


@pytest.mark.parametrize("row", ["G3", "G18"])
def test_probe_accepts_hotfix_versions(tmp_path: Path, row: str) -> None:
    artifacts = {
        name: content.replace(CANDIDATE, HOTFIX) for name, content in REPORTS[row](False).items()
    }
    if row == "G18":
        artifacts["before.version"] = "ragon 0.9.10.1\n"
    result = run_probe(tmp_path, row, artifacts, candidate=HOTFIX)
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize("field, value", [("tokens", 119_000), ("prompt_tokens", 117_000)])
def test_needle_rejects_short_request_or_measurement(
    tmp_path: Path, field: str, value: int
) -> None:
    artifacts = quality(False)
    report = json.loads(artifacts["needle-amd.json"])
    report["cases"][1][field] = value
    artifacts["needle-amd.json"] = json.dumps(report)
    assert_refused(run_probe(tmp_path, "G6", artifacts), "invalid or short needle case")


@pytest.mark.parametrize("missing_depth", [False, True], ids=["reference-count", "depth-set"])
def test_needle_requires_matching_depths_and_enough_reference_passes(
    tmp_path: Path, missing_depth: bool
) -> None:
    artifacts = quality(False)
    report = json.loads(artifacts["needle-gb10.json"])
    if missing_depth:
        report["cases"].pop()
        reason = "needle trials differ"
    else:
        case = report["cases"][-1]
        case["found"] = case["passed"] = False
        reason = "failed to retrieve a GB10 reference needle"
    artifacts["needle-gb10.json"] = json.dumps(report)
    assert_refused(run_probe(tmp_path, "G6", artifacts), reason)


@pytest.mark.parametrize("followup", [16000, 34000], ids=["two-short", "long-followup"])
def test_work_rejects_cumulative_short_requests(tmp_path: Path, followup: int) -> None:
    artifacts = session(False)
    artifacts["work.jsonl"] = artifacts["work.jsonl"].replace("66000", str(16000 + followup))
    first = work_request(
        16000, session_note=" (new), drafter sparse (auto, changed)", reuse="128"
    ).replace("128 reused", "128 reused, from the prefix KV store")
    artifacts["work-server.log"] = first + work_request(followup, session_note="")
    assert_refused(
        run_probe(tmp_path, "G7", artifacts),
        "first Work request was shorter than 32K (16000 prompt tokens)",
    )


def test_work_rejects_malformed_first_request_before_valid_followup(tmp_path: Path) -> None:
    artifacts = session(False)
    artifacts["work-server.log"] = "request: session 0 (new), incomplete\n" + work_request(34000)
    assert_refused(
        run_probe(tmp_path, "G7", artifacts), "missing or invalid first Work request summary"
    )


def test_night_requires_worktree_commit(tmp_path: Path) -> None:
    assert_refused(
        run_probe(tmp_path, "G11", night(False), night_fault="no-commit"),
        "no commit on the Night Shift branch",
    )


@pytest.mark.parametrize(
    "kind, artifact, contents, reason",
    [
        ("memory", "json", limit_record("memory").replace('"failed"', '"done"'), "job record"),
        ("time", "json", limit_record("time").replace('"failed"', '"done"'), "job record"),
        (
            "memory",
            "json",
            limit_record("memory").replace("its memory cap", "another cause"),
            "job record",
        ),
        (
            "time",
            "json",
            limit_record("time").replace("its time limit", "another cause"),
            "job record",
        ),
        ("memory", "log", limit_log("memory", "timeout"), "unit result"),
        ("time", "log", limit_log("time", "oom-kill"), "unit result"),
        ("time", "log", limit_log("another", "timeout"), "unit result"),
    ],
    ids=[
        "memory-status",
        "time-status",
        "memory-note",
        "time-note",
        "memory-result",
        "time-result",
        "wrong-unit",
    ],
)
def test_job_requires_distinct_limit_failures(
    tmp_path: Path, kind: str, artifact: str, contents: str, reason: str
) -> None:
    artifacts = job(False)
    artifacts[f"over-{kind}.{artifact}"] = contents
    assert_refused(run_probe(tmp_path, "G9", artifacts), reason)


@pytest.mark.parametrize(
    "row, artifact", [("G4", "graph.log"), ("G7", "work-server.log"), ("G9", "over-time.json")]
)
def test_probe_rejects_missing_artifact(tmp_path: Path, row: str, artifact: str) -> None:
    artifacts = REPORTS[row](False)
    del artifacts[artifact]
    assert_refused(run_probe(tmp_path, row, artifacts), f"cannot read {artifact}")


@pytest.mark.parametrize(
    "row, artifact, old, new, reason",
    [
        ("G3", "gb10.after.json", "gate-node", "other-node", "clients paired different nodes"),
        ("G3", "wrong-key.status", "401", "200", "wrong API key"),
        ("G3", "wrong-ssh.status", "255", "0", "unpaired key"),
        ("G3", "chat.json", '"OK"', '"wrong"', "paired API key did not complete chat"),
        ("G3", "node.version", CANDIDATE, "0.9.11", "another kit"),
        *[
            ("G4", f"{check}.log", "passed", "failed", f"{check} did not complete")
            for check in ("graph", "spec", "prefix", "chunk", "batch")
        ],
        ("G4", "ctest.xml", '<testcase name="kernel-24" status="run"/>', "", "fewer than 25"),
        (
            "G4",
            "ctest.xml",
            'status="run"/>',
            'status="run"><failure/></testcase>',
            "records a failure",
        ),
        (
            "G4",
            "c3-amd-1.log",
            "drafter head: sparse",
            "drafter head: full",
            "did not load the sparse head",
        ),
        (
            "G4",
            "c3-amd-1.log",
            "sparse head: 16 of 16 steps,",
            "full head:",
            "did not use the sparse head",
        ),
        (
            "G4",
            "c3-amd-1.log",
            "drafter head: sparse",
            "drafter off\ndrafter head: sparse",
            "disabled the drafter",
        ),
        ("G4", "c3-amd-3.log", "1.200 s (53.33", "1.200 s (0", "empty decode sample"),
        (
            "G4",
            "c3-amd-3.log",
            "4.00 tokens/step",
            "0.99 tokens/step",
            "invalid drafter acceptance",
        ),
        ("G4", "c3-gb10.log", "4.00 tokens/step", "0.99 tokens/step", "invalid drafter acceptance"),
        ("G5", "prefill.log", "(16384 tok/s)", "(0 tok/s)", "no completed 32K prefill"),
        ("G6", "force-amd.jsonl", '"7": -1.0', '"7": -3.0', "perplexity ratio"),
        ("G6", "needle-amd.json", "test-model", "other-model", "needle trials differ"),
        ("G7", "ask.jsonl", "gate-answer", "wrong-answer", "Ask did not return"),
        ("G8", "server.xml", "test_the_model_sees_the_colour", "test_other", "lacks the live"),
        ("G8", "server.xml", "</testcase>", "<failure/></testcase>", "records a failure"),
        ("G8", "batch.log", "passed", "failed", "batch did not complete"),
        ("G9", "sender-disconnected.at", "00:00:03", "00:00:06", "sender did not disconnect"),
        ("G9", "shell.status", "2", "0", "forced command did not explicitly refuse"),
        ("G9", "finished.json", '"done"', '"failed"', "did not finish after"),
        ("G9", "cancelled.json", '"cancelled"', '"done"', "no independent job was cancelled"),
        ("G10", "installed/model/model.safetensors", "model", "altered", "model does not match"),
        (
            "G10",
            "installed/drafter/model.safetensors",
            "drafter",
            "altered",
            "drafter does not match",
        ),
        ("G10", "models.json", "test-model", "other-model", "did not serve the transferred"),
        ("G18", "update.status", "0", "1", "update exit codes did not differ"),
        ("G18", "updated.version", CANDIDATE, "0.9.11", "did not update to the candidate"),
        (
            "G18",
            "failed-update.log",
            f"version {CANDIDATE} is back",
            "version 0.9.11 is back",
            "did not restore",
        ),
        (
            "G18",
            "after-failure.models.json",
            "test-model",
            "other-model",
            "different models served",
        ),
    ],
    ids=[
        "pair",
        "api-refusal",
        "ssh-refusal",
        "chat",
        "pair-version",
        "graph",
        "spec",
        "prefix",
        "chunk",
        "batch",
        "ctest-count",
        "ctest-failure",
        "sparse-loaded",
        "sparse-used",
        "drafter-off",
        "decode-rate",
        "amd-tau",
        "gb10-tau",
        "prefill-rate",
        "perplexity",
        "needle-model",
        "ask",
        "structured-cases",
        "structured-failure",
        "structured-batch",
        "disconnect",
        "shell",
        "job-state",
        "cancel",
        "model-hash",
        "drafter-hash",
        "served-model",
        "update-status",
        "update-version",
        "rollback-log",
        "rollback-models",
    ],
)
def test_probe_rejects_independent_bad_measurement(
    tmp_path: Path, row: str, artifact: str, old: str, new: str, reason: str
) -> None:
    artifacts = REPORTS[row](False)
    assert old in artifacts[artifact]
    artifacts[artifact] = artifacts[artifact].replace(old, new, 1)
    assert_refused(run_probe(tmp_path, row, artifacts), reason)


def test_decode_rejects_incomplete_repetition(tmp_path: Path) -> None:
    artifacts = decode(False)
    artifacts["c3-amd-3.log"] = "\n".join(artifacts["c3-amd-3.log"].splitlines()[:-3])
    assert_refused(run_probe(tmp_path, "G4", artifacts), "did not run the full agentlong set")


def test_recorder_runs_the_amd_probe_for_the_same_candidate(tmp_path: Path) -> None:
    """The real recorder accepts the fixed probe and refuses artifacts from a different kit."""
    row_dir = tmp_path / "run-amd" / "G5"
    row_dir.mkdir(parents=True)
    (row_dir / "candidate").write_text(CANDIDATE + "\n")
    (row_dir / "prefill.log").write_text(prefill(False)["prefill.log"])
    out = tmp_path / "evidence"
    cmd = ["bash", str(PROBES.parent / "node_gate_evidence.sh"), "record", str(out), "G5"]
    env = {
        **os.environ,
        "NODE_GATE_AMD_INPUTS": str(tmp_path),
        "NODE_GATE_RUN_ID": "run-amd",
        "NODE_GATE_CANDIDATE": CANDIDATE,
    }
    done = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=30, check=False)
    assert done.returncode == 0, done.stderr
    result = (out / "G5.env").read_text()
    assert "prefill_prompt_tokens=32768\n" in result
    assert "probe_cmd=node_gate_probes/G5.sh\n" in result
    assert "probe_exit=0\n" in result
    done = subprocess.run(
        cmd,
        env={**env, "NODE_GATE_CANDIDATE": "invalid"},
        capture_output=True,
        timeout=30,
        check=False,
    )
    assert done.returncode != 0
    assert "prefill_prompt_tokens=" not in (out / "G5.env").read_text()
