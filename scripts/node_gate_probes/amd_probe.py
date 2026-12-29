"""Measure AMD gate rows from the raw artifacts of this candidate's trial.

The trial runner keeps the platform and client outputs under
NODE_GATE_AMD_INPUTS/NODE_GATE_RUN_ID/G<n>. See amd-inputs.md for the source
of each artifact. Separate the trial from evidence recording so that the gate
does not pair clients, push to a forge, update a node, or start a second
engine on an already serving GPU.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import re
import statistics
import subprocess
import sys
import tarfile
import xml.etree.ElementTree as ET
from datetime import datetime
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

# Protocol values are named where they are shared or enforce a gate threshold.
DECIMAL: Final = r"(?:[0-9]+(?:\.[0-9]+)?)"
RUN_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]*")
COMMIT = re.compile(r"[0-9a-f]{40}")
VERSION = r"[0-9]+(?:\.[0-9]+){2,}(?:[-+][\w.+-]+)?"
AGENTLONG_TURNS: Final = 16
MIN_KERNEL_TESTS: Final = 25
LONG_TURN_TOKENS: Final = 32_000
NEEDLE_TOKENS: Final = 120_000
# The needle generator estimates the filler length before the server tokenizes it.
NEEDLE_PROMPT_FLOOR: Final = 118_800
MIN_REFERENCE_DEPTHS: Final = 3
MIN_PPL_RATIO: Final = 0.99
MAX_PPL_RATIO: Final = 1.01
ASK_REPLY: Final = "gate-answer"
WORK_PROOF: Final = "gate-work-proof"
TURN_COMPLETED: Final = "turn.completed"
ITEM_COMPLETED: Final = "item.completed"
AGENT_MESSAGE: Final = "agent_message"
COMMAND_EXECUTION: Final = "command_execution"
GPU_CONTROL: Final = "/dev/kfd"
FORGE_SERVICE: Final = "_ragon-forge._tcp"
FORGE_REF: Final = "refs/heads/gate-probe"
THREE_ATTEMPTS: Final = frozenset({1, 2, 3})
JOB_DONE: Final = "done"
JOB_FAILED: Final = "failed"
JOB_RUNNING: Final = "running"
JOB_CANCELLED: Final = "cancelled"
SSH_AUTH_REFUSED: Final = "255"
FORCED_COMMAND_REFUSED: Final = "2"
FORCED_COMMAND_MESSAGE: Final = "this key may only ask for Ragon node operations"
HTTP_UNAUTHORIZED: Final = "401"
INVALID_API_KEY: Final = "invalid_api_key"
AUTH_CHAT_REPLY: Final = "OK"
SUCCESS_STATUS: Final = "0"
CTEST_RAN: Final = "run"
NULL_DEVICE: Final = "/dev/null"
PARENT_DIRECTORY: Final = ".."
COMPONENT_PATH_PARTS: Final = 2
WEIGHTS_SUFFIX: Final = ".safetensors"
FORGE_HEALTHY: Final = "pass"
AVAHI_RESOLVED: Final = "="
AVAHI_RESOLVED_MIN_FIELDS: Final = 9
MAX_PORT: Final = 65535
FORGE_DATABASE_DUMP: Final = "forgejo-db.sql"
USER_AGENT: Final = "user-agent"
WEB_SCHEMES: Final = {"http", "https"}
MOBILE_AGENT: Final = "Mobile"
DESKTOP_AGENT: Final = "Electron/"
ASK_TURN_COMPLETED: Final = "turn/completed"
ASK_ITEM_COMPLETED: Final = "item/completed"
ASK_AGENT_MESSAGE: Final = "agentMessage"
ASK_COMPLETED: Final = "completed"
SPARSE = re.compile(r"^sparse head: ([1-9]\d*) of ([1-9]\d*) steps,", re.MULTILINE)
DRAFTER_OFF = re.compile(r"^drafter[- ]off", re.MULTILINE | re.IGNORECASE)


class ProbeError(Exception):
    """The trial was missing or did not prove the check."""


def require(condition, reason):
    """Stop the row and publish a diagnostic if an observation is missing or bad."""
    if not condition:
        raise ProbeError(reason)


def read(path):
    """Read one UTF-8 trial result."""
    return path.read_text(encoding="utf-8").strip()


def document(path):
    """Read a JSON result."""
    return json.loads(read(path))


def records(path):
    """Read a nonempty stream of JSONL records."""
    rows = [json.loads(line) for line in read(path).splitlines() if line.strip()]
    require(
        bool(rows) and all(isinstance(row, dict) for row in rows), f"empty or invalid {path.name}"
    )
    return rows


def match(pattern, text, label):
    """Read one unambiguous observation from a command's output."""
    found = re.findall(pattern, text, re.MULTILINE)
    require(len(found) == 1, f"expected one {label} observation, found {len(found)}")
    return found[0]


def model_ids(path):
    """Return the model IDs actually listed by the node."""
    models = document(path)["data"]
    ids = {entry["id"] for entry in models}
    require(
        ids and all(isinstance(model, str) and model for model in ids), f"no models in {path.name}"
    )
    return ids


def version(path):
    """Read the real launcher version from ragon --version."""
    return match(rf"^ragon v?({VERSION})$", read(path), path.name)


def names(observed, expected):
    """Whether a launcher version is the expected one, or its promoted candidate build."""
    return expected in (observed, re.sub(r"\+g[0-9a-f]{12}$", "", observed))


def candidate_version(directory, candidate):
    """Resolve the candidate's version, using the release manifest for a commit pin."""
    expected = candidate.removeprefix("v")
    if re.fullmatch(r"[a-f0-9]{7,40}", expected):
        expected = read(directory / "candidate.version")
    require(re.fullmatch(VERSION, expected), "invalid candidate launcher version")
    return expected


def pairing(directory, candidate):
    """Check fresh pairing records and both sides of the authenticated chat case."""
    observed = []
    for source in ("client", "gb10"):
        before = document(directory / f"{source}.before.json")
        after = document(directory / f"{source}.after.json")
        require(isinstance(before, list) and isinstance(after, list), "pair records must be arrays")
        added = {row["node"] for row in after} - {row["node"] for row in before}
        require(len(added) == 1, f"{source} did not make exactly one fresh pairing")
        observed.extend(added)
    require(observed[0] and observed[0] == observed[1], "the clients paired different nodes")
    require(
        names(version(directory / "node.version"), candidate_version(directory, candidate)),
        "fresh pairing is for another kit",
    )
    require(
        read(directory / "wrong-ssh.status") == SSH_AUTH_REFUSED
        and re.search(
            r"Permission denied \(publickey(?:,[a-z-]+)*\)\.?$",
            read(directory / "wrong-ssh.stderr"),
        ),
        "the SSH server did not refuse the unpaired key",
    )
    wrong = document(directory / "wrong-key.json")
    require(
        read(directory / "wrong-key.status") == HTTP_UNAUTHORIZED
        and wrong["error"]["code"] == INVALID_API_KEY,
        "the wrong API key was not explicitly refused",
    )
    chat = document(directory / "chat.json")
    require(
        any(
            choice["message"]["content"].strip().upper() == AUTH_CHAT_REPLY
            for choice in chat["choices"]
        ),
        "the paired API key did not complete chat",
    )
    return {"pair_ok": 1, "wrong_key_refused": 1, "api_chat_ok": 1, "fresh_0910_only": 1}


def native_check(directory, check):
    """Read the concluding line of an engine equality check."""
    lines = read(directory / f"{check}.log").splitlines()
    require(
        bool(lines) and lines[-1] == f"{check} check passed",
        f"{check} did not complete successfully",
    )


def junit(path, *, ctest=False):
    """Count unique real test cases and refuse failures, errors, disabled cases and skips."""
    entries = ET.parse(path).findall(".//testcase")
    names = {(item.get("classname", item.get("class", "")), item.get("name")) for item in entries}
    require(
        bool(entries) and len(names) == len(entries), f"no cases or duplicate cases in {path.name}"
    )
    require(
        all(
            item.get("name")
            and (not ctest or item.get("status") == CTEST_RAN)
            and all(item.find(tag) is None for tag in ("failure", "error", "skipped"))
            for item in entries
        ),
        f"{path.name} records a failure, error or skip",
    )
    return names


def greedy(path):
    """Compare exact prompt and completion bytes, excluding timing telemetry."""
    result = []
    rows = records(path)
    require(len(rows) == AGENTLONG_TURNS, f"{path.name} did not cover all agentlong turns")
    for row in rows:
        ids, prompt_ids, text = row["ids"], row["prompt_ids"], row["text"]
        require(
            bool(ids)
            and bool(prompt_ids)
            and all(type(value) is int and value >= 0 for value in [*ids, *prompt_ids])
            and isinstance(text, str)
            and bool(text),
            f"missing greedy token IDs or text in {path.name}",
        )
        result.append((prompt_ids, ids, text))
    return result


def decode_samples(path, *, amd):
    """Read throughput and drafter acceptance for every completed decode in a repetition."""
    log = read(path)
    rates = re.findall(
        rf"^decode: [1-9]\d* tokens in {DECIMAL} s \(({DECIMAL}) tok/s\)$", log, re.MULTILINE
    )
    tau = re.findall(rf"^spec: [1-9]\d* steps, ({DECIMAL}) tokens/step,", log, re.MULTILINE)
    require(len(rates) == len(tau) > 0, f"{path.name} lacks complete speculative decode samples")
    require(all(float(rate) > 0 for rate in rates), f"{path.name} has an empty decode sample")
    require(all(float(value) >= 1 for value in tau), f"{path.name} has invalid drafter acceptance")
    if amd:
        require(
            re.search(r"^drafter head: sparse(?:,|$)", log, re.MULTILINE),
            f"{path.name} did not load the sparse head",
        )
        require(
            len(SPARSE.findall(log)) == len(rates),
            f"{path.name} did not use the sparse head every time",
        )
        require(not DRAFTER_OFF.search(log), f"{path.name} disabled the drafter")
    return list(map(float, rates)), list(map(float, tau))


def decode(directory, candidate):
    """Read all strict engine checks and the three AMD C3 repetitions."""
    require(
        greedy(directory / "greedy-1.jsonl") == greedy(directory / "greedy-2.jsonl"),
        "greedy outputs differ",
    )
    checks = ("graph", "spec", "prefix", "chunk", "batch")
    for check in checks:
        native_check(directory, check)
    ctest = junit(directory / "ctest.xml", ctest=True)
    require(len(ctest) >= MIN_KERNEL_TESTS, "fewer than 25 CTest cases actually ran")
    repeats = [decode_samples(directory / f"c3-amd-{index}.log", amd=True) for index in (1, 2, 3)]
    _, reference = decode_samples(directory / "c3-gb10.log", amd=False)
    require(
        len(reference) == AGENTLONG_TURNS
        and all(len(rates) == AGENTLONG_TURNS for rates, _ in repeats),
        "C3 did not run the full agentlong set for each repetition and reference",
    )
    return dict(
        candidate=candidate,
        determinism_pass=1,
        **{f"{check}_check_pass": 1 for check in checks},
        ctest_passed=len(ctest),
        ctest_failed=0,
        c3_reps=len(repeats),
        sparse_head_verified=1,
        drafter_off_lines=0,
        decode_tok_s=statistics.mean(rate for rates, _ in repeats for rate in rates),
        c3_tau=statistics.mean(tau for _, values in repeats for tau in values),
        gb10_tau_mean=statistics.mean(reference),
    )


def prefill(directory, _candidate):
    """Use the engine's own prefill timer and actual token count."""
    tokens, seconds, rate = match(
        rf"^prefill: (\d+) tokens in ({DECIMAL}) s \(({DECIMAL}) tok/s\); 0 image tokens,",
        read(directory / "prefill.log"),
        "text prefill",
    )
    require(
        int(tokens) >= LONG_TURN_TOKENS and float(seconds) > 0 and float(rate) > 0,
        "no completed 32K prefill",
    )
    return {"prefill_prompt_tokens": int(tokens), "prefill_tok_s": rate}


def log_probs(plan, path):
    """Extract the log probability of every teacher-forced continuation token."""
    result = []
    for prompt, output in zip(plan, records(path), strict=True):
        tokens = prompt["cont"]
        require(
            type(prompt["prompt"]) is int and prompt["prompt"] >= 0 and bool(tokens),
            "invalid force plan",
        )
        for token, score in zip(tokens, output["pos"], strict=True):
            require(type(token) is int and token >= 0, "invalid forced token ID")
            log_probability = score["lp"][str(token)]
            require(
                type(log_probability) in (float, int)
                and math.isfinite(log_probability)
                and log_probability <= 0,
                f"invalid log probability in {path.name}",
            )
            result.append(log_probability)
    return result


def depths(path):
    """Read the measured pass/fail for every distinct 120K needle depth."""
    report = document(path)
    measured = {}
    for case in report["cases"]:
        depth = case["depth"]
        require(
            type(depth) in (int, float)
            and 0 < depth < 1
            and depth not in measured
            and case["tokens"] == NEEDLE_TOKENS
            and type(case["prompt_tokens"]) is int
            and case["prompt_tokens"] >= NEEDLE_PROMPT_FLOOR
            and type(case["found"]) is bool
            and type(case["passed"]) is bool
            and case["passed"] == (case["found"] and not case["corrupted"]),
            f"invalid or short needle case in {path.name}",
        )
        measured[depth] = case["passed"]
    return report["model"], measured


def quality(directory, candidate):
    """Compute C2 perplexity ratio and C4 matched reference depths."""
    plan = records(directory / "force.jsonl")
    amd = log_probs(plan, directory / "force-amd.jsonl")
    reference = log_probs(plan, directory / "force-gb10.jsonl")
    ratio = math.exp(statistics.mean(reference) - statistics.mean(amd))
    model, got = depths(directory / "needle-amd.json")
    ref_model, want = depths(directory / "needle-gb10.json")
    require(
        bool(model) and model == ref_model and got.keys() == want.keys(), "needle trials differ"
    )
    ref_pass = {depth for depth, ok in want.items() if ok}
    matched = sum(got[depth] for depth in ref_pass)
    require(
        len(ref_pass) >= MIN_REFERENCE_DEPTHS and matched == len(ref_pass),
        "failed to retrieve a GB10 reference needle",
    )
    require(
        MIN_PPL_RATIO <= ratio <= MAX_PPL_RATIO, "perplexity ratio is outside the platform band"
    )
    return {
        "candidate": candidate,
        "c2_ppl_ratio": ratio,
        "c4_needle_tokens": NEEDLE_TOKENS,
        "c4_depths_total": len(got),
        "c4_ref_depths": len(ref_pass),
        "c4_depths_matched": matched,
    }


def session(directory, _candidate):
    """Require two completed turns and the long Work turn's successful tool result."""
    ask, work = (records(directory / f"{mode}.jsonl") for mode in ("ask", "work"))
    done = [event["params"] for event in ask if event.get("method") == ASK_TURN_COMPLETED]
    require(len(done) == 1 and done[0]["turn"]["status"] == ASK_COMPLETED, "Ask did not finish")
    require(
        any(
            event.get("method") == ASK_ITEM_COMPLETED
            and event["params"]["threadId"] == done[0]["threadId"]
            and event["params"]["turnId"] == done[0]["turn"]["id"]
            and event["params"]["item"]["type"] == ASK_AGENT_MESSAGE
            and event["params"]["item"]["text"].strip() == ASK_REPLY
            for event in ask
        ),
        "Ask did not return the requested answer in the completed turn",
    )
    require(work[-1]["type"] == TURN_COMPLETED, "Work did not finish")
    require(
        any(
            event.get("type") == ITEM_COMPLETED
            and event.get("item", {}).get("type") == AGENT_MESSAGE
            and event["item"]["text"].strip() == ASK_REPLY
            for event in work
        ),
        "Work did not return the requested answer",
    )
    # The client totals input tokens across requests. The isolated server log is request-scoped.
    log = read(directory / "work-server.log")
    first_request = next(
        (line for line in log.splitlines() if line.startswith("request: session ")), ""
    )
    summary = re.match(
        r"request: session \d+(?: \(new\))?(?:, drafter .+?)?, (\d+) prompt tokens "
        rf"\(\d+ reused(?:, from the prefix KV store)?\), prefill {DECIMAL} s \(",
        first_request,
    )
    require(summary, "missing or invalid first Work request summary")
    tokens = int(summary[1])
    require(
        tokens >= LONG_TURN_TOKENS,
        f"first Work request was shorter than 32K ({tokens} prompt tokens)",
    )
    require(
        any(
            event.get("type") == ITEM_COMPLETED
            and event.get("item", {}).get("type") == COMMAND_EXECUTION
            and event["item"]["exit_code"] == 0
            and event["item"]["aggregated_output"].strip() == WORK_PROOF
            for event in work
        ),
        "Work turn did not execute its tool successfully",
    )
    return {"ask_ok": 1, "work_ok": 1}


def structured(directory, candidate):
    """Require the engine's structured and vision tests and its two-session batch check."""
    names = junit(directory / "server.xml")
    cases = {(module.rsplit(".", 1)[-1], name.split("[", 1)[0]) for module, name in names}
    require(
        {
            ("test_structured", "test_json_schema_greedy"),
            ("test_vision", "test_the_model_sees_the_colour"),
        }
        <= cases,
        "server JUnit lacks the live structured decoding or vision inference cases",
    )
    native_check(directory, "batch")
    return {
        "candidate": candidate,
        "structured_server_tests_pass": 1,
        "structured_tests_failed": 0,
        "structured_tests_skipped": 0,
        "batch_check_pass": 1,
    }


def job_limit(directory, kind, expected_result):
    """Require the failed node record and its matching systemd unit result."""
    record = document(directory / f"over-{kind}.json")
    job_id = record["id"]
    # The node's settled record shares a note for both limits and for a restart.
    note = (
        f"the job was stopped without a result: it passed its time limit ({record['time']}), "
        f"its memory cap ({record['memory']}), or the node was restarted"
    )
    require(
        job_id
        and record["status"] == JOB_FAILED
        and record["finished"]
        and record["exit_code"] is None
        and record["note"] == note,
        f"over-{kind} job record does not show a stop without a result",
    )
    result = f"ragon-job-{job_id}.service: Failed with result '{expected_result}'."
    require(
        result in read(directory / f"over-{kind}.log").splitlines(),
        f"over-{kind} unit result did not show {expected_result}",
    )
    return job_id


def job(directory, _candidate):
    """Check forced-command jobs, including cancellation and both limit failures."""
    running, finished, cancelled = [
        document(directory / f"{state}.json") for state in ("running", "finished", "cancelled")
    ]
    require(
        running["id"]
        and running["id"] == finished["id"]
        and running["status"] == JOB_RUNNING
        and finished["status"] == JOB_DONE
        and finished["exit_code"] == 0
        and finished["fetched"],
        "the in-flight job did not finish after the client disconnected",
    )
    seen = datetime.fromisoformat(read(directory / "running.at"))
    disconnected = datetime.fromisoformat(read(directory / "sender-disconnected.at"))
    ended = datetime.fromisoformat(finished["finished"])
    require(seen <= disconnected < ended, "the sender did not disconnect while the job was running")
    require(
        cancelled["id"]
        and cancelled["id"] != finished["id"]
        and cancelled["status"] == JOB_CANCELLED,
        "no independent job was cancelled",
    )
    require(
        read(directory / "shell.status") == FORCED_COMMAND_REFUSED
        and FORCED_COMMAND_MESSAGE in read(directory / "shell.stderr"),
        "the forced command did not explicitly refuse an ordinary SSH command",
    )
    visible = document(directory / "fetched-devices.json")
    host = document(directory / "host-devices.json")
    require(
        isinstance(visible, list)
        and isinstance(host, list)
        and NULL_DEVICE in visible
        and GPU_CONTROL in host
        and any(path.startswith("/dev/dri/render") for path in host)
        and not any(path == GPU_CONTROL or path.startswith("/dev/dri/") for path in visible),
        "GPU devices were absent in the host control or visible in the sandbox",
    )
    memory_job = job_limit(directory, "memory", "oom-kill")
    time_job = job_limit(directory, "time", "timeout")
    job_ids = (memory_job, time_job, finished["id"], cancelled["id"])
    require(
        len(set(job_ids)) == len(job_ids),
        "normal, cancelled and limit jobs must be distinct",
    )
    return {
        "job_run_ok": 1,
        "disconnect_survived": 1,
        "shell_refused": 1,
        "gpu_masked_in_sandbox": 1,
    }


def sha256(path):
    """Hash a model or launcher in bounded memory."""
    with path.open("rb") as source:
        digest = hashlib.sha256()
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def sync(directory, _candidate):
    """Compare each transferred component against its GB10 file hashes."""
    required = {"model", "drafter", "sparse-head"}
    install = (directory / "installed").resolve(strict=True)
    seen = set()
    weights = set()
    for entry in read(directory / "gb10.sha256").splitlines():
        expected, relative = match(r"^([0-9a-f]{64}) [ *](.+)$", entry, "SHA-256 manifest line")
        path = Path(relative)
        require(
            not path.is_absolute()
            and PARENT_DIRECTORY not in path.parts
            and len(path.parts) >= COMPONENT_PATH_PARTS
            and path.parts[0] in required
            and path not in seen,
            "invalid or duplicate model manifest path",
        )
        actual = (install / path).resolve(strict=True)
        require(
            actual.is_relative_to(install) and actual.is_file(),
            "model manifest refers outside the installed tree",
        )
        require(sha256(actual) == expected, f"{path.parts[0]} does not match the GB10 hash")
        seen.add(path)
        if path.suffix == WEIGHTS_SUFFIX and actual.stat().st_size:
            weights.add(path.parts[0])
    require(weights == required, "one or more transferred weight sets are missing")
    require(
        model_ids(directory / "gb10.models.json") <= model_ids(directory / "models.json"),
        "the AMD node did not serve the transferred GB10 model after restart",
    )
    return {"model_present": 1, "drafter_present": 1, "sparse_head_present": 1}


def git(repo, *args):
    """Inspect the fixture repository or its remote without printing transport diagnostics."""
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
    )
    require(result.returncode == 0, f"git {args[0]} failed for the Night Shift trial")
    return result.stdout.strip()


def night(directory, _candidate):
    """Verify the chooser report, actual worktree commit and unchanged remote refs."""
    task = document(directory / "task.json")
    result = task["result"]
    best = result["best_of"]
    branch = result["branch"]
    require(
        task["status"] == JOB_DONE
        and re.fullmatch(r"night/[A-Za-z0-9_-]+", branch)
        and best["n"] == len(THREE_ATTEMPTS)
        and {item["attempt"] for item in best["attempts"]} == THREE_ATTEMPTS
        and best["chosen"] in THREE_ATTEMPTS,
        "Night Shift did not finish and choose a worktree branch from three attempts",
    )
    report = read(directory / "report.md").lower()
    require(
        f"best of {len(THREE_ATTEMPTS)}" in report and f"chose attempt {best['chosen']}" in report,
        "chooser report is missing",
    )
    repo = Path(read(directory / "repo.path"))
    base = read(directory / "base.commit")
    require(COMMIT.fullmatch(base), "invalid pre-run Git commit")
    head = git(repo, "rev-parse", f"refs/heads/{branch}^{{commit}}")
    require(
        head != base and git(repo, "merge-base", base, head) == base,
        "no commit on the Night Shift branch",
    )
    require(
        bool(git(repo, "diff", "--name-only", base, head)),
        "Night Shift branch has no worktree change",
    )
    require(git(repo, "rev-parse", "HEAD") == base, "Night Shift changed the original checkout")
    before = read(directory / "remote.before").splitlines()
    require(
        bool(before)
        and sorted(git(repo, "ls-remote", "--refs", "origin").splitlines()) == sorted(before),
        "Night Shift changed upstream refs",
    )
    return {"worktree_commit_ok": 1, "nothing_pushed": 1}


def forge(directory, _candidate):
    """Verify a pushed ref, the web health response, LAN advertisement and backup."""
    head = read(directory / "local.commit")
    require(COMMIT.fullmatch(head), "invalid forge source commit")
    refs = read(directory / "remote.refs").splitlines()
    require(any(line == f"{head}\t{FORGE_REF}" for line in refs), "SSH push is absent on the forge")
    require(
        document(directory / "forge-health.json")["status"] == FORGE_HEALTHY,
        "Forgejo is not healthy through /forge/",
    )
    services = [line.split(";") for line in read(directory / "forge.browse").splitlines()]
    require(
        any(
            len(parts) >= AVAHI_RESOLVED_MIN_FIELDS
            and parts[0] == AVAHI_RESOLVED
            and parts[4] == FORGE_SERVICE
            and parts[8].isdigit()
            and 0 < int(parts[8]) <= MAX_PORT
            for parts in services
        ),
        "the forge mDNS service did not resolve",
    )
    backup = directory / "forge-backup"
    manifest = document(backup / "manifest.json")
    repositories = [name for name, refs in manifest["refs"].items() if refs.get(FORGE_REF) == head]
    require(len(repositories) == 1, "the forge backup manifest does not contain the pushed ref")
    with tarfile.open(backup / "dump.tar.gz", mode="r|gz") as archive:
        names = {
            item.name.removeprefix("./") for item in archive if item.isfile() and item.size > 0
        }
        require(
            FORGE_DATABASE_DUMP in names and f"repos/{repositories[0]}.git/HEAD" in names,
            "the forge dump does not contain the database and pushed repository",
        )
    return {"forge_ok": 1}


def har(path):
    """Read the origin, client type, route and response status from a sanitized HAR."""
    entries = document(path)["log"]["entries"]
    result = []
    for entry in entries:
        request = entry["request"]
        url = urlsplit(request["url"])
        agent = next(
            (
                header["value"]
                for header in request["headers"]
                if header["name"].lower() == USER_AGENT
            ),
            "",
        )
        if url.scheme in WEB_SCHEMES and url.hostname:
            result.append((url.netloc, agent, url.path, entry["response"]["status"]))
    return result


def web_policy(directory, _candidate):
    """Require paired positive and negative policy responses on independently captured clients."""
    phone_entries = [entry for entry in har(directory / "phone.har") if MOBILE_AGENT in entry[1]]
    desktop_entries = [
        entry for entry in har(directory / "desktop.har") if DESKTOP_AGENT in entry[1]
    ]
    origins = {origin for origin, _, _, _ in [*phone_entries, *desktop_entries]}
    require(len(origins) == 1, "phone and desktop did not exercise the same LAN web endpoint")
    phone = {(route, status) for _, _, route, status in phone_entries}
    desktop = {(route, status) for _, _, route, status in desktop_entries}
    require(
        ("/signin", 200) in phone and ("/account", 401) in phone and ("/account", 200) in phone,
        "phone did not see both signed-out refusal and signed-in access",
    )
    require(
        ("/ragon/v1/users/me", 200) in desktop and ("/ragon/v1/users/me", 401) in desktop,
        "desktop account API did not accept the member and refuse the wrong credential",
    )
    return {"web_policy_ok": 1}


def update(directory, candidate):
    """Require a successful update, forced failure and return to serving the candidate."""
    before = version(directory / "before.version")
    updated = version(directory / "updated.version")
    after = version(directory / "after-failure.version")
    expected = candidate_version(directory, candidate)
    require(
        not names(before, expected) and names(updated, expected),
        "the running node did not update to the candidate",
    )
    require(
        read(directory / "update.status") == SUCCESS_STATUS
        and int(read(directory / "failed-update.status")) > 0,
        "the healthy and forced-failure update exit codes did not differ",
    )
    attempted, restored = match(
        rf"Ragon v?({VERSION}) was not installed, and version v?({VERSION}) is back: [^\n]+",
        read(directory / "failed-update.log"),
        "failed update rollback",
    )
    require(
        not names(updated, attempted) and names(updated, restored) and updated == after,
        "the forced failure did not restore the candidate",
    )
    require(
        model_ids(directory / "updated.models.json")
        == model_ids(directory / "after-failure.models.json"),
        "different models served after rollback",
    )
    return {"update_ok": 1, "rolled_back": 1, "models_ok_after": 1}


ROWS = {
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


def main(row):
    """Validate trial identity and print only this row's gate keys."""
    try:
        run = os.environ.get("NODE_GATE_RUN_ID", "")
        candidate = os.environ.get("NODE_GATE_CANDIDATE", "")
        require(
            RUN_ID.fullmatch(run) and candidate and candidate.isprintable(),
            "set the gate run ID and candidate",
        )
        root = os.environ.get("NODE_GATE_AMD_INPUTS", "")
        require(bool(root), "set NODE_GATE_AMD_INPUTS to this trial's raw output directory")
        directory = Path(root) / run / row
        require(read(directory / "candidate") == candidate, "trial candidate does not match")
        result = ROWS[row](directory, candidate)
    except OSError as error:
        missing = Path(error.filename).name if error.filename else "artifact"
        sys.stderr.write(f"{row}: cannot read {missing}: {error.strerror or 'I/O error'}\n")
        return 2
    except ProbeError as error:
        sys.stderr.write(f"{row}: {error}\n")
        return 1
    except (
        ValueError,
        KeyError,
        TypeError,
        AttributeError,
        IndexError,
        OverflowError,
        ET.ParseError,
        tarfile.TarError,
        subprocess.TimeoutExpired,
    ) as error:
        sys.stderr.write(f"{row}: invalid or incomplete trial artifact ({type(error).__name__})\n")
        return 2
    for name, value in result.items():
        formatted = f"{value:.10g}" if isinstance(value, float) else str(value)
        sys.stdout.write(f"{name}={formatted}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
