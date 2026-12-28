"""The cap of parallel requests per hardware tier, and the script that measures it (FRONTDOOR OP17, M4)."""

import http.server
import importlib.util
import io
import json
import re
import threading
import time
from pathlib import Path
from types import MappingProxyType, SimpleNamespace

import pytest

from dreamference.hardware import gpu_platform, seat_caps
from dreamference.hardware.gpu_platform import StrixHaloMemory
from dreamference.hardware.model_matrix_registry import QWEN38_RAGON_BATCH, QWEN38_RAGON_SESSIONS
from dreamference.hardware.seat_caps import SEAT_CAPS, SeatCaps

ROOT = Path(__file__).resolve().parents[1]
RECORDS = ROOT / "docs/dev/seats"
SPEC = importlib.util.spec_from_file_location("measure_seats", ROOT / "scripts/measure_seats.py")
measure_seats = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(measure_seats)

GB = 10**9
ANSWERS = {
    "essay": "The printing press changed how people read. " * 60,
    "red-black": "```python\nclass Tree:\n    def insert(self):\n        pass\n```\n"
    + "# done\n" * 200,
    "JSON": json.dumps([{"id": n, "name": "Ann", "age": 30} for n in range(75)]),
}


@pytest.mark.parametrize("tier", sorted(SEAT_CAPS))
def test_a_tiers_cap_is_what_was_measured_or_else_what_its_recipe_runs(tier):
    record = RECORDS / f"{tier}.json"
    found = json.loads(record.read_text(encoding="utf-8")) if record.exists() else {}
    if found:
        assert found["tier"] == tier and found["build"]
        assert all(len(level["runs"]) >= 3 for level in found["levels"])
        measurement = measure_seats.SeatMeasurement("", found["floor_tok_s"], 3, 0)
        measurement.levels, measurement.at_once = found["levels"], found["engine_sessions"]
        assert measurement.cap() == (found["seats"], found["limited_by"])
    # A record without a floor names no cap, nor does one whose floor one session misses.
    recipe = min(QWEN38_RAGON_SESSIONS, QWEN38_RAGON_BATCH)
    assert SEAT_CAPS[tier] == (found.get("seats") or recipe)


def test_every_record_has_a_row():
    assert {path.stem for path in RECORDS.glob("*.json")} <= set(SEAT_CAPS)


@pytest.mark.parametrize(
    ("platform", "vram", "ram", "tier"),
    [
        ("gb10", 0, 0, "gb10"),
        ("strix-halo-linux", 68 * GB, 60 * GB, "strix-halo-linux-full"),
        ("strix-halo-linux", 68 * GB, 20 * GB, "strix-halo-linux-entry"),
        ("strix-halo-linux", 38 * GB, 28 * GB, None),  # tracker #4747: starts no session
        ("strix-halo-linux", 8 * GB, 56 * GB, None),
        ("a typing error", 0, 0, None),
    ],
)
def test_a_machine_finds_its_own_row(monkeypatch, platform, vram, ram, tier):
    monkeypatch.setenv(gpu_platform.PLATFORM_ENV, platform)
    memory = StrixHaloMemory(vram, 0, 0, 0, ram, ram)
    monkeypatch.setattr(seat_caps, "read_strix_memory", lambda: memory)
    assert SeatCaps.tier() == tier
    assert SeatCaps.here() == (None if tier is None else SEAT_CAPS[tier])


def chunk(text, tokens):
    """One chunk of a stream that lists its tokens, as ragon-serve sends it."""
    listed = [{"token": "x", "logprob": -0.1}] * tokens
    return {"delta": {"content": text}, "logprobs": {"content": listed}}


class Engine:
    """An engine whose sessions slow down together: the fourth is one too many."""

    SPEEDS = MappingProxyType({1: 2000, 2: 1800, 3: 1600})
    SLOW = 400
    BATCH = 6

    def __init__(self):
        self.lock, self.writing, self.asked, self.busy = threading.Lock(), 0, [], 0
        self.warmed, self.wave = 0, threading.Barrier(1)
        self.answers, self.speeds, self.unlisted = dict(ANSWERS), dict(self.SPEEDS), 0
        self.clocks, self.step_s = threading.local(), 0.0
        engine = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/metrics":
                    load = f"sglang:num_running_reqs {engine.busy}\nsglang:num_queue_reqs 0\n"
                    self.reply(f"{load}ragon:sessions 10\nragon:batch {engine.BATCH}\n")
                else:
                    with engine.lock:
                        engine.warmed = 0
                        engine.wave = threading.Barrier(1)
                    self.reply(json.dumps({"data": [{"id": "m", "max_model_len": 65536}]}))

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                assert body["logprobs"], "without it no chunk tells its tokens"
                self.send_response(200)
                self.end_headers()
                engine.write(body["messages"], self.wfile)

            def reply(self, text):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(text.encode())

            def log_message(self, *_):
                pass

        class Server(http.server.ThreadingHTTPServer):
            # macOS resets a connect that finds the queue full, and the usual one holds five (#1496).
            request_queue_size = 64

        self.server = Server(("127.0.0.1", 0), Handler)
        self.host = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def prepare_level(self, count):
        """Sets a level's clock (tracker #1708).

        What a session reads between two chunks is what the engine means them to take, however late
        this machine runs the threads.
        """
        self.step_s = 20 / self.speeds.get(count, self.SLOW)
        self.clocks = threading.local()

    def monotonic(self):
        self.clocks.now = getattr(self.clocks, "now", 0.0) + self.step_s
        return self.clocks.now

    def write(self, messages, out):
        def line(chunk):
            out.write(f"data: {json.dumps(chunk)}\n\n".encode())
            out.flush()

        if len(messages) == 1:  # the history, which nobody times
            with self.lock:
                self.warmed += 1
                self.wave = threading.Barrier(self.warmed)
            line({"choices": [chunk("yes", 1)], "usage": {"completion_tokens": 1}})
            return
        with self.lock:
            self.writing += 1
            self.asked.append(messages)
            wave = self.wave
        try:
            if wave.parties > 1:
                wave.wait(5)
            text = next(
                text for word, text in self.answers.items() if word in messages[-1]["content"]
            )
            words = re.findall(r"\S+\s*", text)  # a word is a token here
            for at in range(0, len(words), 20):
                some = words[at : at + 20]
                line({"choices": [chunk("".join(some), len(some))]})
        finally:
            with self.lock:
                self.writing -= 1
        line(
            {
                "choices": [],
                "usage": {"completion_tokens": len(words) + self.unlisted, "prompt_tokens": 900},
            }
        )
        out.write(b"data: [DONE]\n\n")


@pytest.fixture
def engine(monkeypatch):
    monkeypatch.setenv(gpu_platform.PLATFORM_ENV, "gb10")
    made = Engine()
    real_once = measure_seats.SeatMeasurement.once

    def timed_once(measurement, model, count):
        made.prepare_level(count)
        return real_once(measurement, model, count)

    clock = SimpleNamespace(
        monotonic=made.monotonic, sleep=time.sleep, strftime=time.strftime, gmtime=time.gmtime
    )
    monkeypatch.setattr(measure_seats.SeatMeasurement, "once", timed_once)
    monkeypatch.setattr(measure_seats, "time", clock)
    yield made
    made.server.shutdown()
    made.server.server_close()


def measure(engine, *more):
    return measure_seats.main(["--host", engine.host, "--history", "100", *more])


def test_without_a_floor_the_whole_curve_is_written_and_no_cap(engine, tmp_path, capsys):
    assert measure(engine, "--build", "abc", "--out", str(tmp_path)) == 0
    said = capsys.readouterr().out
    assert "not measured: [8, 12] sessions; the engine runs 6 at once" in said
    assert "limited by" not in said
    record = json.loads((tmp_path / "gb10.json").read_text())
    assert [record[key] for key in ("tier", "seats", "floor_tok_s", "limited_by")] == [
        "gb10",
        None,
        None,
        None,
    ]
    assert (record["engine_sessions"], record["not_measured"]) == (6, [8, 12])
    assert (record["build"], record["model"], record["prompt_tokens"]) == ("abc", "m", 900)
    levels = record["levels"]
    assert [(level["sessions"], len(level["runs"])) for level in levels] == [
        (1, 3),
        (2, 3),
        (4, 3),
        (6, 3),
    ]
    assert levels[1]["tok_s"] >= 800 > levels[2]["tok_s"]
    histories = [messages[0]["content"] for messages in engine.asked]
    assert (len(histories), len(set(histories))) == (3 * (1 + 2 + 4 + 6), 6)


def test_a_floor_names_the_cap_and_the_curve_goes_on_behind_it(engine, tmp_path, capsys):
    out = ["--build", "abc", "--out", str(tmp_path)]
    assert measure(engine, "--floor", "800", *out) == 0
    assert "gb10: 2 sessions (limited by the floor)" in capsys.readouterr().out
    record = json.loads((tmp_path / "gb10.json").read_text())
    assert (record["seats"], record["floor_tok_s"]) == (2, 800)
    assert [level["sessions"] for level in record["levels"]] == [1, 2, 4, 6]


def test_a_session_is_as_fast_as_the_tokens_that_the_engine_sent(monkeypatch):
    """Neither the letters of the text count nor what it would be as a prompt: 200 in 10 s are 20."""
    chunks = [chunk("a", 1), chunk("bbbbbbbb", 150), chunk("", 50), chunk("a", 600)]
    lines = [{"choices": [one]} for one in chunks]
    lines.append({"choices": [], "usage": {"completion_tokens": 801, "prompt_tokens": 9}})
    answer = io.BytesIO(b"".join(f"data: {json.dumps(one)}\n".encode() for one in lines))
    monkeypatch.setattr(measure_seats.urllib.request, "urlopen", lambda *_, **__: answer)
    clock = iter([10.0, 15.0, 20.0, 30.0])
    monkeypatch.setattr(measure_seats.time, "monotonic", lambda: next(clock))
    session = measure_seats.Session("http://engine", "m", 0, 100)
    assert session.ask(900) == "abbbbbbbba"
    assert session.speed(10.0, 20.0) == 20


def test_an_engine_that_does_not_list_every_token_is_not_measured(engine):
    engine.unlisted = 1
    with pytest.raises(measure_seats.MeasureError, match="420 tokens came for an answer of 421"):
        measure_seats.SeatMeasurement(engine.host, 100, 1, 100).run()


def test_a_speed_just_under_the_floor_is_under_it(engine, monkeypatch):
    speeds = {1: 20.0, 2: 19.996, 4: 25.0, 6: 5.0}
    monkeypatch.setattr(
        measure_seats.SeatMeasurement, "once", lambda _self, _model, count: (speeds[count], 900)
    )
    record = measure_seats.SeatMeasurement(engine.host, 20, 3, 100).run()
    assert (record["seats"], record["limited_by"]) == (1, "floor")
    assert record["levels"][1]["tok_s"] < 20, "the record says so too"


@pytest.mark.parametrize(
    ("at_once", "said"),
    [(6, "6 sessions (limited by the engine)"), (7, "6 sessions (highest measured)")],
)
def test_the_engine_is_the_limit_only_when_it_runs_no_more(
    engine, monkeypatch, capsys, at_once, said
):
    monkeypatch.setattr(engine, "BATCH", at_once, raising=False)
    assert measure(engine, "--floor", "100") == 0
    assert said in capsys.readouterr().out


def test_a_floor_that_no_number_holds_keeps_the_curve(engine, tmp_path, capsys):
    assert measure(engine, "--floor", "9000", "--build", "abc", "--out", str(tmp_path)) == 0
    assert "one session misses the floor of 9000.0 tok/s: no cap" in capsys.readouterr().out
    record = json.loads((tmp_path / "gb10.json").read_text())
    assert (record["seats"], record["limited_by"], record["floor_tok_s"]) == (None, "floor", 9000)
    assert [level["sessions"] for level in record["levels"]] == [1, 2, 4, 6]


def test_a_floor_that_no_number_holds_keeps_the_curve_when_one_session_starts_late(
    engine, tmp_path, capsys, monkeypatch
):
    real_write = engine.write
    delayed = False

    def write_with_one_stalled_arrival(messages, out):
        nonlocal delayed
        if len(messages) > 1 and not delayed and engine.writing == 1:
            delayed = True
            time.sleep(0.25)
        return real_write(messages, out)

    monkeypatch.setattr(engine, "write", write_with_one_stalled_arrival)
    assert measure(engine, "--floor", "9000", "--build", "abc", "--out", str(tmp_path)) == 0
    assert "one session misses the floor of 9000.0 tok/s: no cap" in capsys.readouterr().out


def test_a_cap_needs_three_runs_also_without_a_record(engine, capsys):
    with pytest.raises(SystemExit):
        measure(engine, "--floor", "100", "--runs", "2")
    assert "a cap needs 3 --runs or more" in capsys.readouterr().err
    assert measure(engine, "--runs", "1") == 0, "a curve alone may be a quick look"


@pytest.mark.parametrize("floor", ["nan", "inf", "0", "-5"])
def test_a_floor_is_a_positive_finite_number(engine, capsys, floor):
    with pytest.raises(SystemExit):
        measure(engine, f"--floor={floor}")
    assert "--floor must be a number above 0" in capsys.readouterr().err
    assert engine.asked == []


def test_a_measurement_that_means_nothing_writes_no_record(engine, tmp_path, capsys):
    out = ["--build", "abc", "--out", str(tmp_path / "records")]
    engine.busy = 1
    assert measure(engine, "--floor", "800", *out) == 1
    assert "somebody else" in capsys.readouterr().err
    engine.busy, engine.answers["essay"] = 0, "la " * 500
    assert measure(engine, "--floor", "800", *out) == 1
    assert "a wrong prose answer" in capsys.readouterr().err
    for too_little in (["--runs", "2", *out], ["--out", str(tmp_path / "records")]):
        with pytest.raises(SystemExit):
            measure(engine, "--floor", "800", *too_little)
    assert not (tmp_path / "records").exists()


def test_a_loaded_machine_measures_the_same_curve(engine, tmp_path, capsys, monkeypatch):
    real_write, real_sleep = engine.write, time.sleep

    def write_late(messages, out):
        # A busy host: every line leaves late, by several times what the engine would take.
        def flush():
            real_flush()
            real_sleep(0.05)

        real_flush, out.flush = out.flush, flush
        real_write(messages, out)

    monkeypatch.setattr(engine, "write", write_late)
    assert measure(engine, "--floor", "800", "--build", "abc", "--out", str(tmp_path)) == 0
    assert "gb10: 2 sessions (limited by the floor)" in capsys.readouterr().out
