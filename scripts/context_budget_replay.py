#!/usr/bin/env python3
"""Replays recorded `ragon` rollouts to measure what fills the context.

This is Phase 0 of specs/DREAMFERENCE_RAGON_CONTEXT_BUDGET.md. It reads the session
rollouts a SWE-bench run leaves under its scratch directory and needs nothing running.

    context_budget_replay.py kinds   RUN_DIR...   tool output per kind of call (§1.1)
    context_budget_replay.py rereads RUN_DIR...   re-reads of file regions (§1.4)
    context_budget_replay.py mask    RUN_DIR...   compactions and mask moves under a
                                                  masking policy, per limit (§4.1)
    context_budget_replay.py mask --policy HIGH,LOW,STEP RUN_DIR...
                                                  the same for one policy (fractions of
                                                  the limit, step in tokens), repeatable
    context_budget_replay.py compactions RUN_DIR...
                                                  compactions per task against the grading,
                                                  and how many tasks each restart trigger
                                                  would have stopped (agent survey §3.7,
                                                  SWE_BENCH spec §21)

RUN_DIR is a run directory such as ~/.local/share/dreamference/swe-bench/runs/idx14b-on.
"""

import collections
import json
import re
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Final

# Prefill rate of Qwen3.8-27B on SGLang measured by the cache probe of §1.7 (idle server).
PREFILL_TOKENS_PER_S: Final[int] = 1450
# Median compaction request (96 s) plus the first request after it (8 s), measured from the
# rollouts of idx14b-on/off at three instances at once (§1.8). The 24 s of COMPACTION §9.2
# was one stream at a 14K context.
COMPACTION_S: Final[int] = 104
SUMMARY_TOKENS: Final[int] = 3000
# A placeholder of §4.1: one line naming the saved copy, the exit code and the last line.
PLACEHOLDER_CHARS: Final[int] = 200
KEEP_RECENT: Final[int] = 10
MIN_MASKABLE_CHARS: Final[int] = 600
MIN_STEP_TOKENS: Final[int] = 8000
# (high, low, step): the default of §4.1 first, then v1's policy, its comparison arm.
POLICIES: Final[tuple[tuple[float, float, int], ...]] = ((0.85, 0.50, 16000), (0.82, 0.55, 8000))
LIMITS: Final[tuple[int, ...]] = (44000, 49152, 65536, 94144)
# Codex rollout fields, as recorded under a run's scratch directory.
RECORD_COMPACTED: Final[str] = "compacted"
RECORD_RESPONSE_ITEM: Final[str] = "response_item"
RECORD_EVENT_MSG: Final[str] = "event_msg"
ITEM_FUNCTION_CALL: Final[str] = "function_call"
ITEM_FUNCTION_CALL_OUTPUT: Final[str] = "function_call_output"
ITEM_MESSAGE: Final[str] = "message"
EVENT_TOKEN_COUNT: Final[str] = "token_count"
ROLE_ASSISTANT: Final[str] = "assistant"
TOOL_EXEC_COMMAND: Final[str] = "exec_command"
TOOL_CODE_SHOW: Final[str] = "code_show"
# the command line: its subcommands, the mask policy flag, the fewest arguments
CMD_KINDS: Final[str] = "kinds"
CMD_REREADS: Final[str] = "rereads"
CMD_MASK: Final[str] = "mask"
CMD_COMPACTIONS: Final[str] = "compactions"
POLICY_FLAG: Final[str] = "--policy"
MIN_ARGS: Final[int] = 2


def rollouts(run_dir: str) -> list[str]:
    """Returns the rollout files of every instance in a run, sorted."""
    return sorted(
        str(p) for p in Path(run_dir).glob("scratch/*/codex-home/sessions/**/rollout*.jsonl")
    )


def records(path: str) -> Iterator[dict]:
    """Yields each JSON record of a rollout file."""
    with Path(path).open(encoding="utf-8") as handle:
        for line in handle:
            yield json.loads(line)


def output_text(payload: dict) -> str:
    """Returns a function_call_output's body as the model received it."""
    output = payload.get("output")
    return output if isinstance(output, str) else json.dumps(output)


def command_of(arguments: str) -> str:
    """Returns the shell command of an exec_command call, or an empty string."""
    try:
        command = json.loads(arguments).get("cmd", "")
    except (ValueError, AttributeError):
        return ""
    return command if isinstance(command, str) else " ".join(command)


_SHELL_PREFIX_KINDS: Final[tuple[tuple[str, str], ...]] = (
    (r"(sed -n|cat |head |tail |nl |awk )", "shell: file reads"),
    (r"(grep|rg|git grep|find|ls)\b", "shell: search and listing"),
    (r"git\b", "shell: git"),
    (r"python3? (-c|-|<<)", "shell: python snippets"),
)


def _shell_kind(command: str) -> str:
    """Classifies a stripped shell command into the shell kinds of §1.1."""
    if re.search(r"pytest|runtests\.py|sympy\.test\(|bin/test|unittest|tox|doctest", command):
        return "shell: tests"
    for pattern, label in _SHELL_PREFIX_KINDS:
        if re.match(pattern, command):
            return label
    return "shell: other"


def kind_of(name: str, arguments: str) -> str:
    """Classifies a call into the kinds of §1.1."""
    if name != TOOL_EXEC_COMMAND:
        return f"index: {name}" if name.startswith("code_") else name
    command = re.sub(r"^\s*(cd \S+\s*(&&|;)\s*)+", "", command_of(arguments))
    return _shell_kind(command)


def kinds(run_dir: str) -> None:
    """Prints tool output per kind of call for one run."""
    chars: collections.Counter = collections.Counter()
    calls: collections.Counter = collections.Counter()
    compactions = 0
    for path in rollouts(run_dir):
        names: dict[str, str] = {}
        for record in records(path):
            if record.get("type") == RECORD_COMPACTED:
                compactions += 1
            if record.get("type") != RECORD_RESPONSE_ITEM:
                continue
            payload = record["payload"]
            if payload.get("type") == ITEM_FUNCTION_CALL:
                names[payload["call_id"]] = kind_of(payload["name"], payload.get("arguments") or "")
            elif payload.get("type") == ITEM_FUNCTION_CALL_OUTPUT:
                kind = names.get(payload["call_id"], "?")
                chars[kind] += len(output_text(payload))
                calls[kind] += 1
    total = sum(chars.values())
    print(f"== {run_dir}: {sum(calls.values())} calls, {total} chars, {compactions} compactions")  # noqa: T201 - the run totals line
    for kind, count in chars.most_common():
        print(f"   {kind:30s} {calls[kind]:5d} calls {count:9d} chars {100 * count / total:5.1f}%")  # noqa: T201 - one row of the per-kind table


def regions(name: str, arguments: str, output: str) -> list[tuple[str, int, int]]:
    """Returns the (file, first line, last line) regions a read call showed."""
    found = []
    if name == TOOL_CODE_SHOW:
        match = re.search(r"\(([^:()]+\.\w+):(\d+)-(\d+)\)", output)
        if match:
            found.append((match.group(1), int(match.group(2)), int(match.group(3))))
    elif name == TOOL_EXEC_COMMAND:
        for match in re.finditer(r"sed -n ['\"]?(\d+),(\d+)p['\"]? (\S+)", arguments):
            path = re.sub(r"[\"'\\}]+$", "", match.group(3)).split("/testbed/")[-1]
            found.append((path, int(match.group(1)), int(match.group(2))))
        for match in re.finditer(r"\bcat (\S+\.py)", arguments):
            path = re.sub(r"[\"'\\}]+$", "", match.group(1)).split("/testbed/")[-1]
            found.append((path, 1, 10**6))
    return found


def written_files(name: str, arguments: str) -> set:
    """Returns the files a call plausibly wrote."""
    files = set()
    if name in ("apply_patch", "edit_file"):
        files |= set(re.findall(r"(?:Update|Add) File: (\S+)", arguments))
        files |= set(re.findall(r'"path":\s*"([^"]+)"', arguments))
    elif name == TOOL_EXEC_COMMAND and re.search(
        r"open\([^)]*['\"]w['\"]|write_text|sed -i|cat >|> \S+\.py|tee ", arguments
    ):
        files |= set(re.findall(r"([\w./-]+\.py)", arguments))
    return {path.split("/testbed/")[-1] for path in files}


def _record_function_call(
    payload: dict,
    names: dict[str, tuple[str, str]],
    versions: dict[str, int],
) -> None:
    """Records a function_call's name and arguments and increments written file versions."""
    arguments = payload.get("arguments") or ""
    names[payload["call_id"]] = (payload["name"], arguments)
    for written in written_files(payload["name"], arguments):
        versions[written] = versions.get(written, 0) + 1


def _classify_reread(
    shown: list[tuple[str, int, int]],
    seen: list[tuple[str, int, int, int, int]],
    versions: dict[str, int],
    segment: int,
    length: int,
) -> tuple[int, int, int]:
    """Splits a read output's character count into (same, after_write, across) buckets."""
    hits = [
        old
        for new in shown
        for old in seen
        if old[0] == new[0] and old[1] <= new[2] and old[2] >= new[1]
    ]
    if not hits:
        return 0, 0, 0
    if all(old[3] != segment for old in hits):
        return 0, 0, length
    if any(old[4] != versions.get(old[0], 0) for old in hits):
        return 0, length, 0
    return length, 0, 0


def _is_recent_reread(
    shown: list[tuple[str, int, int]],
    recent: list[tuple[str, int, int, int]],
    versions: dict[str, int],
) -> bool:
    """Returns True when every shown region lies inside one of the last KEEP_RECENT outputs."""
    window = recent[-KEEP_RECENT:]
    return all(
        any(
            old[0] == new[0]
            and old[1] <= new[1]
            and old[2] >= new[2]
            and old[3] == versions.get(new[0], 0)
            for old in window
        )
        for new in shown
    )


def _rollout_rereads(path: str) -> tuple[int, int, int, int, int, int]:
    """Computes (read_chars, same, after_write, across, recent_hits, total) for one rollout."""
    read_chars = same = after_write = across = recent_hits = total = 0
    names: dict[str, tuple[str, str]] = {}
    seen: list[tuple[str, int, int, int, int]] = []
    recent: list[tuple[str, int, int, int]] = []
    versions: dict[str, int] = {}
    segment = 0
    for record in records(path):
        if record.get("type") == RECORD_COMPACTED:
            segment += 1
            recent = []
            continue
        if record.get("type") != RECORD_RESPONSE_ITEM:
            continue
        payload = record["payload"]
        if payload.get("type") == ITEM_FUNCTION_CALL:
            _record_function_call(payload, names, versions)
            continue
        if payload.get("type") != ITEM_FUNCTION_CALL_OUTPUT:
            continue
        output = output_text(payload)
        length = len(output)
        total += length
        name, arguments = names.get(payload["call_id"], ("?", ""))
        shown = regions(name, arguments, output)
        if not shown:
            recent.append(("", 0, 0, -1))
            continue
        read_chars += length
        hit_same, hit_after_write, hit_across = _classify_reread(
            shown, seen, versions, segment, length
        )
        same += hit_same
        after_write += hit_after_write
        across += hit_across
        if _is_recent_reread(shown, recent, versions):
            recent_hits += length
        seen += [(new[0], new[1], new[2], segment, versions.get(new[0], 0)) for new in shown]
        recent.append((shown[0][0], shown[0][1], shown[0][2], versions.get(shown[0][0], 0)))
    return read_chars, same, after_write, across, recent_hits, total


def rereads(run_dir: str) -> None:
    """Prints re-read characters, split as in §1.4, for one run."""
    read_chars = same = after_write = across = recent_hits = total = 0
    for path in rollouts(run_dir):
        r_chars, r_same, r_write, r_across, r_recent, r_total = _rollout_rereads(path)
        read_chars += r_chars
        same += r_same
        after_write += r_write
        across += r_across
        recent_hits += r_recent
        total += r_total
    print(  # noqa: T201 - the re-read totals
        f"== {run_dir}: file-read chars {read_chars}; re-read in the same segment, no write {same}; "
        f"after a write {after_write}; across a compaction {across}; "
        f"fully inside one of the last {KEEP_RECENT} outputs {recent_hits} "
        f"({100 * recent_hits / total:.1f}% of all output)"
    )


def _event_input_tokens(kind: str | None, payload: dict) -> int | None:
    """Extracts a positive input_tokens count from a token_count event record, or None."""
    if kind != RECORD_EVENT_MSG or payload.get("type") != EVENT_TOKEN_COUNT:
        return None
    tokens = ((payload.get("info") or {}).get("last_token_usage") or {}).get("input_tokens")
    return tokens if tokens else None


def _response_item_entry(payload: dict) -> tuple[str, int] | None:
    """Returns the (label, character count) pair for a tracked response_item, or None."""
    item_type = payload.get("type")
    if item_type == ITEM_FUNCTION_CALL_OUTPUT:
        return "out", len(output_text(payload))
    if item_type == ITEM_FUNCTION_CALL:
        return "args", len(payload.get("arguments") or "") + 40
    if item_type == ITEM_MESSAGE and payload.get("role") == ROLE_ASSISTANT:
        return "msg", len(json.dumps(payload.get("content")))
    return None


def trajectory(path: str) -> tuple[int, list[tuple[str, int]], float]:
    """Returns a rollout's first input tokens, its items and its chars-per-token ratio.

    The ratio is calibrated on the stretch before the first compaction: the characters
    of the items recorded there against the growth of the server's input token count.
    """
    items: list[tuple[str, int]] = []
    first: int | None = None
    last: int | None = None
    calibrated = 0
    chars = 0
    compacted = False
    for record in records(path):
        kind = record.get("type")
        payload = record.get("payload") or {}
        if kind == RECORD_COMPACTED:
            compacted = True
        tokens = _event_input_tokens(kind, payload)
        if tokens is not None:
            first = first or tokens
            if not compacted:
                last, calibrated = tokens, chars
        if kind != RECORD_RESPONSE_ITEM:
            continue
        entry = _response_item_entry(payload)
        if entry is None:
            continue
        items.append(entry)
        if not compacted:
            chars += entry[1]
    ratio = calibrated / (last - first) if first and last and last > first and calibrated else 3.5
    return first or 0, items, ratio


def _replay_options(
    mask_args: bool | int = False,
    step: int = MIN_STEP_TOKENS,
) -> tuple[bool, int]:
    """Resolves optional (mask_args, step) arguments for replay()."""
    return bool(mask_args), step


def _entry_tokens(entry: list, ratio: float) -> float:
    """Returns the estimated token count of one context entry, masked or unmasked."""
    return (PLACEHOLDER_CHARS if entry[2] else entry[1]) / ratio


def _context_size(first: int, context: list[list], ratio: float) -> float:
    """Returns the estimated token count of the current context."""
    return first + sum(_entry_tokens(entry, ratio) for entry in context)


def _mask_oldest(
    first: int,
    context: list[list],
    ratio: float,
    low: int | None,
    maskable: tuple[str, ...],
) -> tuple[float, float] | None:
    """Masks eligible entries down to low and returns (newest_s, first_s), or None if unmoved."""
    candidates = [
        i
        for i, entry in enumerate(context)
        if entry[0] in maskable and not entry[2] and entry[1] >= MIN_MASKABLE_CHARS
    ]
    oldest: int | None = None
    for index in candidates[: max(0, len(candidates) - KEEP_RECENT)]:
        if low is not None and _context_size(first, context, ratio) <= low:
            break
        context[index][2] = True
        oldest = index if oldest is None else oldest
    if oldest is None:
        return None
    newest = sum(_entry_tokens(entry, ratio) for entry in context[oldest:]) / PREFILL_TOKENS_PER_S
    first_masked = next(i for i, entry in enumerate(context) if entry[2])
    from_first = (
        sum(_entry_tokens(entry, ratio) for entry in context[first_masked:]) / PREFILL_TOKENS_PER_S
    )
    return newest, from_first


def replay(
    first: int,
    items: list[tuple[str, int]],
    ratio: float,
    limit: int,
    high: int | None,
    low: int | None,
    *extra: int,
    **keywords: int,
) -> tuple[int, int, float, float]:
    """Replays one trajectory; returns compactions, mask moves and two re-prefill estimates.

    The first estimate re-prefills from the oldest item a move masks. The second, which
    the cache probe of §1.7 supports, re-prefills from the first masked item of the
    context: SGLang keeps the hybrid model's state at the branch point the first move
    made and at request ends, none of which lies between it and a later move's items.
    """
    mask_args, step = _replay_options(*extra, **keywords)
    context: list[list] = []
    compactions = moves = 0
    refill_newest = refill_first = 0.0
    next_trigger: float | None = high
    maskable: tuple[str, ...] = ("out", "args") if mask_args else ("out",)
    for label, chars in items:
        context.append([label, chars, False])
        if (
            high is not None
            and next_trigger is not None
            and _context_size(first, context, ratio) > next_trigger
        ):
            refill = _mask_oldest(first, context, ratio, low, maskable)
            if refill is not None:
                moves += 1
                refill_newest += refill[0]
                refill_first += refill[1]
            next_trigger = max(high, _context_size(first, context, ratio) + step)
        if _context_size(first, context, ratio) > limit:
            compactions += 1
            context = [["msg", SUMMARY_TOKENS * ratio, False]]
            next_trigger = high
    return compactions, moves, refill_newest, refill_first


def mask(run_dir: str, policies: tuple[tuple[float, float, int], ...] = POLICIES) -> None:
    """Prints compactions, mask moves and time per limit, unmasked and masked, for one run."""
    runs = [trajectory(path) for path in rollouts(run_dir)]
    print(f"== {run_dir}")  # noqa: T201 - the run header
    for limit in LIMITS:
        variants: list[tuple[str, int | None, int | None, bool, int]] = [
            ("unmasked", None, None, False, MIN_STEP_TOKENS)
        ]
        for high_share, low_share, step in policies:
            name = f"masked {high_share:.2f}/{low_share:.2f}/{step // 1000}K"
            variants.append((name, int(limit * high_share), int(limit * low_share), False, step))
        first_high, first_low, first_step = policies[0]
        variants.append(
            (
                f"+ old commands {first_high:.2f}/{first_low:.2f}/{first_step // 1000}K",
                int(limit * first_high),
                int(limit * first_low),
                True,
                first_step,
            )
        )
        for label, high, low, mask_args, step in variants:
            results = [replay(*run, limit, high, low, mask_args, step) for run in runs]
            compactions = sum(result[0] for result in results)
            moves = sum(result[1] for result in results)
            newest = sum(result[2] for result in results) / 60
            first_masked = sum(result[3] for result in results) / 60
            compacting = compactions * COMPACTION_S / 60
            print(  # noqa: T201 - one limit/variant line
                f"   limit {limit:6d} {label:30s} compactions {compactions:3d} in "
                f"{sum(1 for r in results if r[0]):2d} instances; mask moves {moves:3d}; "
                f"re-prefill {newest:4.1f}-{first_masked:4.1f} min; compaction {compacting:4.1f} min; "
                f"total {compacting + newest:4.1f}-{compacting + first_masked:4.1f} min"
            )


def _count_session_compactions(sessions: Path) -> int:
    """Counts compacted records across every rollout file under an instance's sessions directory."""
    return sum(
        1
        for path in sessions.glob("**/rollout*.jsonl")
        for record in records(str(path))
        if record.get("type") == RECORD_COMPACTED
    )


def instance_compactions(run_dir: str) -> dict[str, int]:
    """Compactions recorded in each instance's rollouts, by instance id (0 for none)."""
    counts: dict[str, int] = {}
    for state_path in sorted(str(p) for p in Path(run_dir).glob("instances/*.json")):
        with Path(state_path).open(encoding="utf-8") as handle:
            instance_id = json.load(handle).get("instance_id") or Path(state_path).stem
        sessions = Path(run_dir) / "scratch" / instance_id / "codex-home" / "sessions"
        counts[instance_id] = _count_session_compactions(sessions)
    return counts


def grading_of(run_dir: str) -> dict[str, bool | None]:
    """Each graded instance's verdict from the run's latest grading, or an empty map."""
    results: dict[str, bool | None] = {}
    for path in sorted(
        (str(p) for p in Path(run_dir).glob("eval/*/grading.json")),
        key=lambda p: int(Path(p).parent.name),
    ):
        with Path(path).open(encoding="utf-8") as handle:
            results = {
                i: bool(r.get("resolved"))
                for i, r in (json.load(handle).get("results") or {}).items()
            }
    return results


def compactions(run_dir: str, triggers: tuple[int, ...] = (1, 2, 3, 4)) -> None:
    """Prints compactions per task against the grading, and what each restart trigger would stop."""
    counts = instance_compactions(run_dir)
    verdicts = grading_of(run_dir)
    graded = sum(1 for i in counts if i in verdicts)
    print(f"== {run_dir}: {len(counts)} instance(s) with a state, {graded} graded")  # noqa: T201 - the graded-instances header
    by_count: dict[int, list[bool | None]] = collections.defaultdict(list)
    for instance_id, count in counts.items():
        by_count[count].append(verdicts.get(instance_id))
    for count in sorted(by_count):
        outcomes = by_count[count]
        print(  # noqa: T201 - one count's outcomes
            f"   {count} compaction(s): {outcomes.count(True):3d} resolved {outcomes.count(False):3d} failed "
            f"{outcomes.count(None):3d} ungraded"
        )
    for trigger in triggers:
        crossed = [i for i, count in counts.items() if count >= trigger]
        resolved = sum(1 for i in crossed if verdicts.get(i) is True)
        failed = sum(1 for i in crossed if verdicts.get(i) is False)
        print(  # noqa: T201 - one restart trigger
            f"   restart after {trigger}: {len(crossed)} task(s) would have restarted "
            f"({resolved} resolved, {failed} failed, {len(crossed) - resolved - failed} ungraded)"
        )
    most = sorted(counts.items(), key=lambda item: -item[1])[:5]
    if most and most[0][1]:
        print("   most compacted: " + ", ".join(f"{i} ({n})" for i, n in most if n))  # noqa: T201 - the most-compacted instances


def main() -> int:
    """Runs one of the reports over the run directories given."""
    commands = {
        CMD_KINDS: kinds,
        CMD_REREADS: rereads,
        CMD_MASK: mask,
        CMD_COMPACTIONS: compactions,
    }
    arguments = sys.argv[1:]
    if len(arguments) < MIN_ARGS or arguments[0] not in commands:
        print(__doc__)  # noqa: T201 - the usage help on a bad command line
        return 1
    command, rest = arguments[0], arguments[1:]
    policies: list[tuple[float, float, int]] = []
    while command == CMD_MASK and len(rest) >= MIN_ARGS and rest[0] == POLICY_FLAG:
        high, low, step = rest[1].split(",")
        policies.append((float(high), float(low), int(step)))
        rest = rest[2:]
    for run_dir in rest:
        if policies:
            mask(run_dir.rstrip("/"), tuple(policies))
        else:
            commands[command](run_dir.rstrip("/"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
