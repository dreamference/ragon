"""Reject incomplete rounds before calculating a capacity or an energy figure."""

import math
import statistics

from power import LOAD, SECONDS
from replay import LEVELS, ROUNDS, positive_count


def elapsed(row):
    return row["end"] - row["start"]


def wait(row):
    return row["first"] - row["start"]


def pace(row):
    return row["output_tokens"] / elapsed(row)


def checked(rows):
    for row in rows:
        positive_count(row["input_tokens"])
        positive_count(row["output_tokens"])
        if not (0 < wait(row) <= elapsed(row) < 181):
            raise ValueError("invalid turn clock")
    return rows


def seats(rows):
    records, warm = {}, set()
    background = {}
    for row in checked(rows):
        prefix = row["level"], row["round"], row["seat"]
        if row["phase"] == "background":
            background.setdefault(prefix, []).append(row)
            continue
        key = (*prefix, row["turn"])
        if key in records or (row["phase"], row["turn"] == 0) not in {
            ("warm", True),
            ("measured", False),
        }:
            raise ValueError("duplicate or misclassified turn")
        records[key] = row
        if row["turn"] == 0:
            warm.add(prefix)
    expected = {
        (n, r, s, t)
        for n in LEVELS
        for r in ROUNDS
        for s in range(10 if n == 1 else n)
        for t in range(6)
    }
    if records.keys() != expected or not background.keys() <= warm:
        raise ValueError("missing or unexpected seat, turn, round or level")
    tables = {}
    cap = 0
    contiguous = True
    for level in LEVELS:
        table = []
        passed = True
        for rnd in ROUNDS:
            groups = []
            for seat in range(10 if level == 1 else level):
                turns = [records[level, rnd, seat, t] for t in range(1, 6)]
                previous = records[level, rnd, seat, 0]
                for turn in turns:
                    gap = turn["start"] - previous["end"] - turn["pause_s"]
                    if gap < -0.001 or (turn["turn"] > 1 and gap > 1):
                        raise ValueError("recorded tool pause differs")
                    previous = turn
                controls = [records[1, rnd, seat, t] for t in range(1, 6)]
                over = sum(wait(a) > 1.25 * wait(b) for a, b in zip(turns, controls))
                slow = sum(pace(a) < 0.75 * pace(b) for a, b in zip(turns, controls))
                tokens = sum(a["output_tokens"] for a in turns)
                solo_tokens = sum(b["output_tokens"] for b in controls)
                differ = sum(
                    a["output_tokens"] != b["output_tokens"] for a, b in zip(turns, controls)
                )
                latency = sorted(map(wait, turns))
                table.append(
                    dict(
                        round=rnd,
                        seat=seat + 1,
                        ttft_median_s=statistics.median(latency),
                        ttft_p95_s=latency[-1],
                        tok_per_s=tokens / sum(map(elapsed, turns)),
                        output_tokens=tokens,
                        solo_output_tokens=solo_tokens,
                        tokens_differ_turns=differ,
                        tokens_mark="DIFFERS" if differ else "",
                        wait_over_share=over / len(turns),
                        pace_under_share=slow / len(turns),
                        background_tokens=sum(
                            r["output_tokens"] for r in background.get((level, rnd, seat), ())
                        ),
                    )
                )
                groups.append((turns[0]["start"] - turns[0]["pause_s"], turns[-1]["end"], tokens))
                passed = passed and over == slow == 0
            duration = (
                sum(end - start for start, end, _ in groups)
                if level == 1
                else max(g[1] for g in groups) - min(g[0] for g in groups)
            )
            measured = sum(g[2] for g in groups)
            extra = [
                row
                for (n, r, _), group in background.items()
                if (n, r) == (level, rnd)
                for row in group
            ]
            extra_end = max((row["end"] for row in extra), default=0)
            tail = max(0, extra_end - max(g[1] for g in groups))
            total = (measured + sum(row["output_tokens"] for row in extra)) / (duration + tail)
            for entry in table:
                if entry["round"] == rnd:
                    entry["round_total_tok_per_s"] = total
                    entry["measured_tok_per_s"] = measured / duration
        tables[level] = {
            "served": passed,
            "rows": table,
            "wait_over_share": statistics.mean(r["wait_over_share"] for r in table),
            "pace_under_share": statistics.mean(r["pace_under_share"] for r in table),
        }
        contiguous = contiguous and passed
        if contiguous:
            cap = level
    return {
        "developers": cap,
        "developers_means": "coding-agent sessions running at once with their tool pauses",
        "solo_spread": solo_spread(records),
        "levels": tables,
    }


def solo_spread(records):
    """Largest relative gap between the two solo rounds, per turn: noise a level-2 failure must beat."""
    gaps = {"wait": 0.0, "pace": 0.0}
    for seat in range(10):
        for turn in range(1, 6):
            a, b = (records[1, rnd, seat, turn] for rnd in ROUNDS[:2])
            for name, f in (("wait", wait), ("pace", pace)):
                gaps[name] = max(gaps[name], abs(f(a) - f(b)) / min(f(a), f(b)))
    return {"wait_max_relative": gaps["wait"], "pace_max_relative": gaps["pace"]}


def power(rows, mode, device, loads):
    if len(rows) != SECONDS + 1:
        raise ValueError("incomplete outlet hour")
    energy = 0
    first = rows[0]
    for i, row in enumerate(rows):
        offset = row["at"] - first["at"]
        if not (
            row["index"] == i
            and row["mode"] == mode
            and row["meter"] == device
            and row["model"] == "S3PL-00112EU"
            and math.isfinite(row["watts"])
            and row["watts"] > 0
            and abs(row["at"] - row["due"]) <= 0.45
            and abs(row["due"] - first["due"] - i) < 1e-5
            and abs(row["utc"] - first["utc"] - offset) <= 0.45
        ):
            raise ValueError("invalid wall series")
        if i:
            prev = rows[i - 1]
            energy += (row["at"] - prev["at"]) * (prev["watts"] + row["watts"]) / 2
    if rows[-1]["at"] - first["at"] < SECONDS:
        raise ValueError("short outlet hour")
    clients = list(range(LOAD[mode]))
    if set(x["seat"] for x in loads) != set(clients):
        raise ValueError("wrong number of active power clients")
    for seat in clients:
        stream = [r for r in checked(loads) if r["seat"] == seat]
        if stream[0]["phase"] != "warm" or stream[0]["end"] > first["at"]:
            raise ValueError("load was not warm at sample zero")
        prev = stream[0]
        for k, r in enumerate(stream[1:], 1):
            if (
                r["phase"] != "load"
                or r["turn"] != k % 6
                or (k > 1 and not -0.001 <= r["start"] - prev["end"] - r["pause_s"] <= 1)
                or (k == 1 and r["start"] > first["at"] + r["pause_s"] + 1)
            ):
                raise ValueError("gap in replay load")
            prev = r
        if prev["end"] < rows[-1]["at"] - 1:
            raise ValueError("load ended before sample window")
    return dict(
        mean_W=energy / (rows[-1]["at"] - first["at"]),
        peak_sample_W=max(r["watts"] for r in rows),
        samples=len(rows),
        start_utc=first["utc"],
        end_utc=rows[-1]["utc"],
    )


def annual(hours):
    idle = hours["idle"]["mean_W"]
    return {
        mode: {
            "office_kWh": (1760 * hours[mode]["mean_W"] + 7000 * idle) / 1000,
            "continuous_kWh": 8760 * hours[mode]["mean_W"] / 1000,
        }
        for mode in ("one", "several")
    }
