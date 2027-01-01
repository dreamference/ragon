"""Exercise the whitepaper replay and meter against ordinary HTTP streams."""

from __future__ import annotations

import hashlib
import itertools
import json
import socket
import struct
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest

KIT = Path(__file__).resolve().parents[1] / "scripts" / "developer_load"


@pytest.fixture(autouse=True)
def own_modules():
    """The kit's modules, not another kit's `run`: a shared worker may have imported one before."""
    names = [path.stem for path in KIT.glob("*.py")]
    others = {name: sys.modules.pop(name) for name in names if name in sys.modules}
    yield
    for name in names:
        sys.modules.pop(name, None)
    sys.modules.update(others)


class StandIn(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, value, kind="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.end_headers()
        self.wfile.write(value)

    def do_GET(self):
        routes = {
            "/v1/models": {"data": [{"id": getattr(self.server, "model", "test")}]},
            "/rpc/Shelly.GetDeviceInfo": {"id": "socket", "model": "S3PL-00112EU"},
            "/rpc/Switch.GetStatus?id=0": {"output": True, "apower": 88},
        }
        self.send(json.dumps(routes[self.path]).encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.path == "/v1/responses"
        assert body["stream"] and body["tools"] and body["input"]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.event(type="response.created")
        self.event(type="response.output_text.delta", delta="")
        time.sleep(0.003)
        if body.get("model") != "empty":
            self.event(
                type="response.output_item.added", item={"type": "function_call", "arguments": "{}"}
            )
        if body.get("model") != "truncated":
            usage = {"input_tokens": 40, "output_tokens": 6}
            answer = {"usage": usage, "status": "completed", "model": body["model"]}
            self.event(
                **ENDS.get(body["model"], {"type": "response.completed", "response": answer})
            )

    def event(self, **fields):
        self.wfile.write(b"data: " + json.dumps(fields).encode() + b"\n\n")
        self.wfile.flush()


def cut(kind, model, reason):
    """The last event of an answer that ended early."""
    details = {"status": "incomplete", "incomplete_details": {"reason": reason}}
    usage = {"input_tokens": 40, "output_tokens": 6}
    return {"type": kind, "response": {"usage": usage, "model": model, **details}}


ENDS = {
    "cut": cut("response.incomplete", "cut", "max_output_tokens"),
    "cut-older-engine": cut("response.completed", "cut-older-engine", "max_output_tokens"),
    "filtered": cut("response.incomplete", "filtered", "content_filter"),
    "contradicting": cut("response.incomplete", "contradicting", "max_output_tokens"),
}
ENDS["contradicting"]["response"]["status"] = "completed"


class Server(ThreadingHTTPServer):
    request_queue_size = 64


@pytest.fixture
def endpoint(request):
    loop = socket.inet_ntoa(struct.pack("!I", socket.INADDR_LOOPBACK))
    with Server((loop, 0), StandIn) as server:
        server.model = getattr(request, "param", "test")
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://{loop}:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


@pytest.fixture
def rig(tmp_path):
    items = [{"role": "user", "content": str(i)} for i in range(6)]
    turns = [
        {"end": i + 1, "pause_s": 0.005 if i else 0, "input_tokens": 42, "output_tokens": 6}
        for i in range(6)
    ]
    corpus = {
        "tools": {"f": [{"type": "function", "name": "read"}]},
        "sessions": [
            {"trace": str(i), "items": items, "turns": turns, "instructions": "Read", "tools": "f"}
            for i in range(10)
        ],
    }
    path = tmp_path / "sessions.json"
    path.write_text(json.dumps(corpus))
    data = {
        "kit_head": "a" * 40,
        "model": "test",
        "machine": "DGX Spark",
        "open_utc": time.time() - 120,
        "close_utc": time.time() + 900,
        "release": "test",
        "corpus_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "meter_id": "socket",
        "launch_argv": ["test"],
        "batch": 10,
        "sessions": 10,
    }
    data.update(
        dict.fromkeys(
            ("image_sha256", "weights_sha256", "drafter_sha256", "sparse_sha256"), "b" * 64
        )
    )
    ident = tmp_path / "rig.json"
    ident.write_text(json.dumps(data))
    return ["--out", str(tmp_path / "out"), "--identity", str(ident), "--corpus", str(path)]


def cli(args):
    return subprocess.run(
        [sys.executable, str(KIT / "run.py"), *args], capture_output=True, text=True, timeout=60
    )


def test_curve_entrypoint_counts_every_turn_and_refuses_retry(endpoint, rig, tmp_path, monkeypatch):
    args = ["curve", *rig, "--server", endpoint]
    result = cli(args)
    assert result.returncode == 0, result.stderr
    saved = json.loads((tmp_path / "out/curve/table.json").read_text())
    assert len(saved["levels"]) == 6
    assert cli(args).returncode != 0
    assert cli(["report", *rig]).returncode != 0
    monkeypatch.syspath_prepend(str(KIT))
    import summarize

    rows = [
        json.loads(line) for line in (tmp_path / "out/curve/turns.jsonl").read_text().splitlines()
    ]
    result = summarize.seats(rows)
    assert list(result["levels"]) == [1, 2, 4, 6, 8, 10]
    assert len(result["levels"][10]["rows"]) == 20
    assert all(r["first"] - r["start"] >= 0.002 for r in rows)
    session = [r for r in rows if (r["seat"], r["round"], r["level"]) == (0, 1, 1)]
    for prev, curr in itertools.pairwise(session):
        assert curr["start"] - prev["end"] >= curr["pause_s"] - 0.001
    with pytest.raises(ValueError, match="missing"):
        summarize.seats(rows[1:])
    with pytest.raises(ValueError, match="duplicate"):
        summarize.seats([*rows, rows[0]])


def test_a_turn_within_one_coarse_clock_tick_has_a_valid_receipt(endpoint, monkeypatch):
    """The replay and receipt validator keep the timing of a real HTTP stream."""
    monkeypatch.syspath_prepend(str(KIT))
    import replay
    import summarize

    clock = SimpleNamespace(monotonic=lambda: 10.0, perf_counter=time.perf_counter, time=time.time)
    monkeypatch.setattr(replay, "time", clock)
    ask = {"model": "test", "stream": True, "tools": [{"type": "function"}], "input": "x"}
    row = replay.answer(endpoint, "test", ask)
    assert summarize.checked([row]) == [row]


@pytest.mark.parametrize("model", ["cut", "cut-older-engine"])
def test_a_turn_cut_at_its_recorded_length_counts(endpoint, monkeypatch, model):
    monkeypatch.syspath_prepend(str(KIT))
    import replay

    ask = {"model": model, "stream": True, "tools": [{"type": "function"}], "input": "x"}
    row = replay.answer(endpoint, model, ask)
    assert (row["input_tokens"], row["output_tokens"]) == (40, 6)
    for other in ("filtered", "contradicting"):
        with pytest.raises(ValueError, match="unexpected completion status"):
            replay.answer(endpoint, other, {**ask, "model": other})


@pytest.mark.parametrize("endpoint", ["empty", "truncated"], indirect=True)
def test_stream_gap_keeps_raw_and_exits_nonzero(endpoint, rig, tmp_path):
    import urllib.request

    with urllib.request.urlopen(endpoint + "/v1/models", timeout=2) as reply:
        model = json.load(reply)["data"][0]["id"]
    path = tmp_path / "rig.json"
    ident = json.loads(path.read_text())
    path.write_text(json.dumps({**ident, "model": model}))
    result = cli(["curve", *rig, "--server", endpoint])
    assert result.returncode != 0
    assert "missing output, usage or completion" in result.stderr
    assert json.loads((tmp_path / "out/curve/turns.jsonl").read_text())["error"] == "ValueError"
    assert not (tmp_path / "out/curve/complete.json").exists()


@pytest.mark.parametrize(
    ("delay", "tokens", "capacity"), [(1.25, 75, 10), (1.251, 100, 2), (1, 74, 2)]
)
def test_both_paired_limits_and_contiguous_capacity(monkeypatch, delay, tokens, capacity):
    monkeypatch.syspath_prepend(str(KIT))
    import summarize

    rows = []
    for n in (1, 2, 4, 6, 8, 10):
        for r, s, t in itertools.product((1, 2), range(10 if n == 1 else n), range(6)):
            bad = (n, r, s, t) == (4, 2, 3, 5)
            start = 10.0 * t
            rows.append(
                {
                    "start": start,
                    "first": start + (delay if bad else 1),
                    "end": start + 2,
                    "input_tokens": 20,
                    "output_tokens": tokens if bad else 100,
                    "phase": "measured" if t else "warm",
                    "seat": s,
                    "round": r,
                    "level": n,
                    "turn": t,
                    "pause_s": 8 if t else 0,
                }
            )
    result = summarize.seats(rows)
    assert result["developers"] == capacity
    row = result["levels"][4]["rows"][-1]
    assert row["wait_over_share"] == (0.2 if delay > 1.25 else 0)
    assert row["pace_under_share"] == (0.2 if tokens < 75 else 0)
    # Four parallel sessions finish twenty timed answers over 50 seconds, including the first pause.
    assert row["round_total_tok_per_s"] == pytest.approx((1900 + tokens) / 50)


def test_three_power_windows_and_raw_receipts(endpoint, rig, tmp_path, monkeypatch):
    monkeypatch.syspath_prepend(str(KIT))
    import power
    import replay
    import run
    import summarize

    # Keep monotonic apart from perf_counter, as on native Windows: the power samples and the
    # turn records pass the window checks only while both modules read the same clock.
    apart = SimpleNamespace(
        monotonic=lambda: time.perf_counter() + 1000.0,
        perf_counter=time.perf_counter,
        sleep=time.sleep,
        time=time.time,
    )
    monkeypatch.setattr(power, "time", apart)
    monkeypatch.setattr(replay, "time", apart)
    monkeypatch.setattr(power, "SECONDS", 2)
    monkeypatch.setattr(summarize, "SECONDS", 2)
    for phase in ["idle", "one", "several", "curve"]:
        monkeypatch.setattr(
            sys, "argv", ["run", phase, *rig, "--server", endpoint, "--meter", endpoint]
        )
        run.main()
    ident = tmp_path / "rig.json"
    out = tmp_path / "out"
    (out / "before.txt").write_text("service identity")
    (out / "after.txt").write_text("changed")
    with pytest.raises(ValueError, match="restoration"):
        run.report(out, run.identity(ident), run.digest(ident))
    (out / "after.txt").write_text("service identity")
    output = run.report(tmp_path / "out", run.identity(ident), run.digest(ident))
    assert output["wall"]["one"]["mean_W"] == pytest.approx(88)
    assert output["wall"]["several"]["peak_sample_W"] == 88
    assert output["annual"]["one"]["office_kWh"] == pytest.approx(88 * 8.76)
    assert summarize.annual(
        {"idle": {"mean_W": 20}, "one": {"mean_W": 80}, "several": {"mean_W": 100}}
    )["several"] == {"office_kWh": 316, "continuous_kWh": 876}
    path = tmp_path / "out/one/watts.jsonl"
    path.write_text(path.read_text().splitlines()[0] + "\n")
    with pytest.raises(ValueError, match="raw journal"):
        run.report(tmp_path / "out", run.identity(ident), run.digest(ident))


def test_missing_or_late_wall_sample_invalidates_hour(monkeypatch):
    monkeypatch.syspath_prepend(str(KIT))
    import summarize

    rows = [
        {
            "index": i,
            "mode": "idle",
            "meter": "meter",
            "model": "S3PL-00112EU",
            "watts": 120,
            "at": i,
            "due": i,
            "utc": i,
        }
        for i in range(3601)
    ]
    assert summarize.power(rows, "idle", "meter", [])["mean_W"] == 120
    with pytest.raises(ValueError, match="incomplete"):
        summarize.power(rows[:-1], "idle", "meter", [])
    rows[200]["at"] += 0.6
    rows[200]["utc"] += 0.6
    with pytest.raises(ValueError, match="invalid"):
        summarize.power(rows, "idle", "meter", [])


def test_collection_refuses_expired_booking(rig, tmp_path):
    path = tmp_path / "rig.json"
    ident = json.loads(path.read_text())
    path.write_text(json.dumps({**ident, "open_utc": 1, "close_utc": 2}))
    result = cli(["curve", *rig, "--server", "unused"])
    assert result.returncode != 0 and "outside booking" in result.stderr
    assert not (tmp_path / "out/curve").exists()


def seat_rows(change=lambda row: row):
    rows = []
    for n in (1, 2, 4, 6, 8, 10):
        for r, s, t in itertools.product((1, 2), range(10 if n == 1 else n), range(6)):
            start = 10.0 * t
            rows.append(
                change(
                    {
                        "start": start,
                        "first": start + 1,
                        "end": start + 2,
                        "input_tokens": 20,
                        "output_tokens": 100,
                        "phase": "measured" if t else "warm",
                        "seat": s,
                        "round": r,
                        "level": n,
                        "turn": t,
                        "pause_s": 8 if t else 0,
                    }
                )
            )
    return rows


def at_turn(turn, **fields):
    def change(row):
        hit = (row["level"], row["round"], row["seat"], row["turn"]) == (4, 2, 1, turn)
        return {**row, **{k: row[k] + v for k, v in fields.items()}} if hit else row

    return change


def test_recorded_pause_is_checked_in_both_directions(monkeypatch):
    monkeypatch.syspath_prepend(str(KIT))
    import summarize

    assert summarize.seats(seat_rows())["developers"] == 10
    # The recorded pause is 10 ms longer than the gap actually left before the turn.
    with pytest.raises(ValueError, match="recorded tool pause"):
        summarize.seats(seat_rows(at_turn(3, pause_s=0.01)))
    # The turn started 2 s after its recorded pause ended, beyond the 1 s allowance.
    with pytest.raises(ValueError, match="recorded tool pause"):
        summarize.seats(seat_rows(at_turn(3, pause_s=-2)))
    # Within the allowance passes, and the first turn after warm-up has no upper bound.
    summarize.seats(seat_rows(at_turn(3, pause_s=-0.9)))
    summarize.seats(seat_rows(at_turn(1, pause_s=-5)))


def test_table_shows_loaded_and_solo_tokens_solo_spread_and_meaning(monkeypatch):
    monkeypatch.syspath_prepend(str(KIT))
    import summarize

    def vary(row):
        row = at_turn(2, output_tokens=7)(row)
        if (row["level"], row["round"], row["seat"], row["turn"]) == (1, 2, 1, 4):
            row = {**row, "first": row["first"] + 0.5}
        return row

    result = summarize.seats(seat_rows(vary))
    rows = result["levels"][4]["rows"]
    assert (rows[5]["output_tokens"], rows[5]["solo_output_tokens"]) == (507, 500)
    assert rows[5]["tokens_differ_turns"] == 1 and rows[5]["tokens_mark"] == "DIFFERS"
    assert rows[0]["tokens_mark"] == "" and rows[0]["tokens_differ_turns"] == 0
    assert result["solo_spread"]["wait_max_relative"] == pytest.approx(0.5)
    assert result["solo_spread"]["pace_max_relative"] == 0
    assert "coding-agent sessions" in result["developers_means"]
    assert result["developers"] == 10


def power_case(clients, monkeypatch, change=lambda streams: streams):
    import summarize

    monkeypatch.setattr(summarize, "SECONDS", 20)
    base = 1000.0
    rows = [
        {
            "index": i,
            "mode": "one" if clients == 1 else "several",
            "meter": "meter",
            "model": "S3PL-00112EU",
            "watts": 90,
            "at": base + i,
            "due": base + i,
            "utc": base + i,
        }
        for i in range(21)
    ]
    streams = []
    for seat in range(clients):
        stream = [
            {
                "seat": seat,
                "phase": "warm",
                "turn": 0,
                "start": base - 2,
                "first": base - 1.9,
                "end": base - 1,
                "pause_s": 0,
            }
        ]
        for k in range(1, 30):
            start = stream[-1]["end"] + 0.5
            stream.append(
                {
                    "seat": seat,
                    "phase": "load",
                    "turn": k % 6,
                    "start": start,
                    "first": start + 0.1,
                    "end": start + 1,
                    "pause_s": 0.5,
                }
            )
        streams.append(stream)
    streams = change(streams)
    loads = [r for stream in streams for r in stream]
    for r in loads:
        r.update(input_tokens=20, output_tokens=5)
    return summarize, rows, rows[0]["mode"], loads


def shift_after(streams, k, by):
    for r in streams[0][k:]:
        r["start"] += by
        r["first"] += by
        r["end"] += by
    return streams


def reorder(streams):
    streams[0][5]["turn"] = 4
    return streams


DEFECTS = [
    ("gap in replay load", lambda s: shift_after(s, 5, 2)),
    ("gap in replay load", lambda s: shift_after(s, 5, -0.01)),
    ("gap in replay load", reorder),
    ("gap in replay load", lambda s: shift_after(s, 1, 5)),
    (
        "load was not warm at sample zero",
        lambda s: [[{**s[0][0], "phase": "load"}, *s[0][1:]], *s[1:]],
    ),
    ("load ended before sample window", lambda s: [s[0][:12], *s[1:]]),
    (
        "load was not warm at sample zero",
        lambda s: [[{**s[0][0], "start": 1000, "first": 1000.1, "end": 1001}, *s[0][1:]], *s[1:]],
    ),
    ("wrong number of active power clients", lambda s: s[:-1]),
]


@pytest.mark.parametrize("clients", [1, 6])
def test_power_hour_needs_continuous_warm_complete_load(clients, monkeypatch):
    monkeypatch.syspath_prepend(str(KIT))
    summarize, rows, mode, loads = power_case(clients, monkeypatch)
    assert summarize.power(rows, mode, "meter", loads)["mean_W"] == 90
    for message, defect in DEFECTS:
        summarize, rows, mode, loads = power_case(clients, monkeypatch, defect)
        with pytest.raises(ValueError, match=message):
            summarize.power(rows, mode, "meter", loads)
    # one client too many is also the wrong number
    summarize, rows, mode, loads = power_case(clients, monkeypatch)
    extra = [{**r, "seat": clients} for r in loads if r["seat"] == 0]
    with pytest.raises(ValueError, match="wrong number"):
        summarize.power(rows, mode, "meter", [*loads, *extra])
