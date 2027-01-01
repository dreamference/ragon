"""The log level: one grammar (LOGGING §4.2) and one precedence (§4.3) in Python and in Rust."""

try:  # POSIX only; the tests that lock a file are skipped on Windows (tests/conftest.py)
    import fcntl
except ImportError:
    fcntl = None
import errno
import gzip
import io
import json
import os
import queue
import re
import threading
import types
from pathlib import Path

import pytest

from dreamference.config import file_lock
from dreamference.config.dreamference_config import DEFAULT_LOG_LEVEL, DreamferenceConfig
from dreamference.config.log_field import LogField
from dreamference.config.log_file_sink import LogFileSink
from dreamference.config.log_level_spec import LogLevelSpec
from dreamference.config.log_line_formatter import LogLineFormatter
from dreamference.config.log_redactor import TOKEN_SHAPES, LogRedactor
from dreamference.config.log_stream_sink import LogStreamSink
from dreamference.config.log_writer import LogWriter
from dreamference.config.setup_logging import setup_logging
from dreamference.config.trace_storage_budget import (
    ClosedTrace,
    record_drop_reason,
    reserve_trace_write,
)

REPO = Path(__file__).resolve().parent.parent
VECTORS = REPO / "ragon-rs" / "vectors" / "log_level_cases.txt"
RUST_TEST = REPO / "ragon-rs" / "log" / "tests" / "vectors.rs"


def _vector_lines() -> list[list[str]]:
    rows = []
    for line in VECTORS.read_text(encoding="utf-8").splitlines():
        if line.startswith("#") or not line.strip():
            continue
        rows.append([field.strip() for field in line.split("|")])
    return rows


@pytest.mark.parametrize("fields", _vector_lines(), ids=lambda fields: fields[0] or "blank")
def test_every_shared_vector_parses_to_the_expected_levels(fields):
    spec_text, want_default, want_overrides, want_warnings = fields
    spec = LogLevelSpec.parse(spec_text)
    assert spec.default == (None if want_default == "-" else want_default)
    got = [f"{component}={level}" for component, level in spec.overrides.items()]
    assert got == ([] if want_overrides == "-" else want_overrides.split(";"))
    assert len(spec.warnings) == int(want_warnings)


def test_the_rust_crate_reads_the_same_vectors():
    # The Rust test includes the same file; a rename of either side must fail here.
    assert "log_level_cases.txt" in RUST_TEST.read_text(encoding="utf-8")
    assert len(_vector_lines()) >= 10


def test_the_level_resolves_through_the_tiers(tmp_path, monkeypatch):
    monkeypatch.delenv("RAGON_LOG", raising=False)
    cfg_file = tmp_path / "tiers.yaml"
    cfg_file.write_text("vllm_host: http://localhost:8000\n", encoding="utf-8")
    assert DreamferenceConfig(config_file=str(cfg_file)).log_level == DEFAULT_LOG_LEVEL

    cfg_file.write_text(
        'vllm_host: http://localhost:8000\nlog_level: "warn,engine=debug"\n', encoding="utf-8"
    )
    assert DreamferenceConfig(config_file=str(cfg_file)).log_level == "warn,engine=debug"

    monkeypatch.setenv("RAGON_LOG", "debug")
    assert DreamferenceConfig(config_file=str(cfg_file)).log_level == "debug"

    monkeypatch.setenv("RAGON_LOG", "   ")
    assert DreamferenceConfig(config_file=str(cfg_file)).log_level == "warn,engine=debug"

    assert DreamferenceConfig(config_file=str(cfg_file), log_level="trace").log_level == "trace"


def test_a_default_log_level_is_not_written_back(tmp_path, monkeypatch):
    monkeypatch.delenv("RAGON_LOG", raising=False)
    cfg_file = tmp_path / "save.yaml"
    cfg_file.write_text("vllm_host: http://localhost:8000\n", encoding="utf-8")
    config = DreamferenceConfig(config_file=str(cfg_file))
    saved = config.save_config(tmp_path / "out.yaml").read_text(encoding="utf-8")
    assert "log_level" not in saved
    config = DreamferenceConfig(config_file=str(cfg_file), log_level="info,engine=debug")
    saved = config.save_config(tmp_path / "out2.yaml").read_text(encoding="utf-8")
    assert "info,engine=debug" in saved


# --- the writer: format, redaction vectors, sampler, rotation, never blocking (LOGGING §5-§7, §11) ---

LOGGING_VECTORS = REPO / "ragon-rs" / "vectors" / "logging"
LINE_RE = re.compile(LOGGING_VECTORS.joinpath("line.re").read_text(encoding="utf-8").strip())
EPOCH = 1794408000.123  # fixed: the fixtures strip the timestamp


class ListSink:
    """A sink that keeps lines, or fails on demand."""

    def __init__(self):
        self.lines: list[str] = []
        self.fail = False
        self.gate: threading.Event | None = None

    def write(self, line):
        if self.gate is not None:
            self.gate.wait()
        if self.fail:
            raise OSError("disk full")
        self.lines.append(line)

    def close(self):
        pass


def _writer(spec="debug", sink=None, component="engine"):
    from dreamference.config.log_level_spec import LogLevelSpec

    clock = [EPOCH]
    writer = LogWriter(clock=lambda: clock[0])
    sink = sink or ListSink()
    writer.configure(
        component, LogLevelSpec.parse(spec), sink, LogRedactor("/home/jane", "box1", "jane", b"s")
    )
    writer.clock_value = clock
    return writer, sink


def _build_field(spec):
    kind, key, value = spec["type"], spec["key"], spec["value"]
    if kind == "error" and "hex" in value:  # a message that is not UTF-8
        return (LogField("error", key, {**value, "message": bytes.fromhex(value["hex"])}),)
    if kind == "error":
        return LogField.error(value, key)
    if kind == "enum":
        return LogField.enum(tuple(spec.get("allowed", ())), **{key: value})
    return getattr(LogField, {"id": "id_", "bytes": "bytes_"}.get(kind, kind))(**{key: value})


def test_the_shared_redaction_fixtures_pass_byte_for_byte():
    cases = [
        c
        for f in sorted((LOGGING_VECTORS / "redact").glob("*.json"))
        for c in json.loads(f.read_text(encoding="utf-8"))
    ]
    assert cases
    for case in cases:
        env = case["env"]
        redactor = LogRedactor(env["home"], env["host"], env["user"], env["salt"].encode())
        fields = tuple(x for spec in case["fields"] for x in _build_field(spec))
        level = ("error", "warn", "info", "debug", "trace").index(case["level"])
        line = LogLineFormatter.format(
            EPOCH, case["component"], level, case["message"], fields, redactor
        )
        assert LINE_RE.match(line), (case["name"], line)
        expected = case["expected"]
        if expected == "PSEUDO":
            expected = f"web INFO chat opened chat={redactor.pseudonym('chat', 'my chat')}"
        assert line.split(" ", 1)[1] == expected, case["name"]


def test_a_pseudonym_is_stable_for_one_salt_and_differs_for_another():
    one, other = LogRedactor(salt=b"a"), LogRedactor(salt=b"b")
    assert one.pseudonym("chat", "x") == one.pseudonym("chat", "x")
    assert one.pseudonym("chat", "x") != other.pseudonym("chat", "x")
    assert re.fullmatch(r"p-[0-9a-f]{12}", one.pseudonym("chat", "x"))


def test_the_token_shapes_file_equals_the_python_shapes():
    rows = [
        ln
        for ln in LOGGING_VECTORS.joinpath("secrets.txt").read_text(encoding="utf-8").splitlines()
        if ln and ln[0] != "#"
    ]
    assert tuple(tuple(r.split("|", 2)) for r in rows) == TOKEN_SHAPES


def _sample(name):
    return {
        "github": "ghp_" + "a1B2" * 6,
        "github-pat": "github_pat_" + "a1B2c3" * 5,
        "slack": "xoxb-" + "1234567890" * 2,
        "openai": "sk-proj-" + "a1B2" * 6,
        "jwt": "eyJhbGciOi.eyJzdWIiOjEyMzQ.SflKxwRJSMeKKF2QT4",
        "aws": "AKIA" + "ABCDEFGH12345678",
        "google": "AIza" + "a" * 35,
        "gitlab": "glpat-" + "a1B2" * 6,
        "npm": "npm_" + "a1B2" * 9,
        "pypi": "pypi-" + "a1B2" * 6,
        "huggingface": "hf_" + "a1B2" * 9,
        "telegram": "123456789:" + "a" * 35,
    }[name]


def test_every_token_shape_is_redacted_and_a_near_miss_stays():
    redactor = LogRedactor()
    for name, _, _ in TOKEN_SHAPES:
        sample = _sample(name)
        assert redactor.redact(f"failed with {sample} twice") == "failed with [secret] twice", name
        assert redactor.redact(f"plain {sample[:6]} word") == f"plain {sample[:6]} word", name


def test_log_redactor_url_keeps_trailing_punctuation_away_from_the_match():
    redactor = LogRedactor()
    assert redactor.redact("see https://h.example/p now") == "see https://h.example/p now"
    assert redactor.redact("see https://h.example/p,.") == "see https://h.example/p,."


def test_log_redactor_url_keeps_the_port_and_brackets_an_ipv6_host():
    redactor = LogRedactor()
    assert redactor.redact("see https://h.example:8443/p") == "see https://h.example:8443/p"
    assert redactor.redact("see http://[2001:db8::1]:8443/p") == "see http://[[addr]]:8443/p"


def test_log_redactor_swap_keeps_a_match_that_is_not_an_address():
    redactor = LogRedactor()
    assert redactor._addresses("loop 127.0.0.1 and 2001:db8::1, not a 999.999.999.999 one") == (
        "loop 127.0.0.1 and [addr], not a 999.999.999.999 one"
    )


def test_log_redactor_url_unsplittable_input_keeps_its_host_down_to_the_user_info():
    redactor = LogRedactor()
    assert redactor.redact("see https://[::zz]/x?q=1#f") == "see https://[::zz]/x"


def test_a_ten_kilobyte_value_is_cut_at_the_last_whole_field():
    redactor = LogRedactor()
    fields = (*LogField.count(a=1), *LogField.error({"class": "E", "message": "x" * 10000}))
    line = LogLineFormatter.format(EPOCH, "web", 2, "big value", fields, redactor)
    assert (
        len(line.encode()) <= 4096
        and line.endswith(" a=1 error=E truncated=1")
        and LINE_RE.match(line)
    )


def test_arbitrary_values_and_keys_always_match_the_line_grammar():
    redactor = LogRedactor("/home/jane", "box1", "jane", b"s")
    nasty = [
        "",
        " ",
        'a"b',
        "a\\b",
        "a\nb\r\tc",
        "\x1b[31m",
        "\u0085",
        "‮",
        "⁦",
        "é" * 3,
        "a=b c",
        "\ud800",
    ]
    nasty += [bytes([0xFF, 0xFE, 0x41]), "x" * 5000]
    for index, value in enumerate(nasty):
        for field in (
            LogField.error({"class": "E", "message": value}, key=f"K y{index}"),
            LogField.path(p=value),
        ):
            line = LogLineFormatter.format(EPOCH, "web", 2, "Bad Message!\n", field, redactor)
            assert LINE_RE.match(line), repr(line)
            assert "\n" not in line and "\r" not in line
    assert "\\x{FF}" in LogLineFormatter.quote(LogLineFormatter.text_of(b"\xff"))


def test_mistyped_and_undeclared_values_are_never_written():
    line = LogLineFormatter.format(
        EPOCH,
        "web",
        2,
        "typed",
        (
            *LogField.count(n="secret text"),
            *LogField.id_(session="free text"),
            *LogField.enum(("stop",), finish="free text"),
        ),
        LogRedactor(),
    )
    assert "free text" not in line and "n=[number] session=[id] finish=other" in line


def test_log_line_formatter_format_wraps_a_failing_field_value_as_an_error_placeholder():
    redactor = LogRedactor()
    broken = LogField("error", "k", {"class": 1, "message": 2})  # value() raises inside the loop
    line = LogLineFormatter.format(
        EPOCH, "web", 2, "boom", (*LogField.count(n=3), broken), redactor
    )
    assert line.endswith(" n=3 k=[error]")
    assert LINE_RE.match(line)


def test_log_line_formatter_number_writes_numbers_and_masks_non_finite_floats():
    number = LogLineFormatter.number
    assert number(0) == "0"
    assert number(-12) == "-12"
    assert number(3.14159) == "3.142"
    assert number(2.0) == "2"
    assert number(0.5) == "0.5"
    assert number(1.0) == "1"
    assert number(float("inf")) == "[number]"
    assert number(float("-inf")) == "[number]"
    assert number(float("nan")) == "[number]"
    assert number(True) == "[number]"
    assert number("3") == "[number]"


def test_log_line_formatter_value_writes_a_type_placeholder_for_unknown_field_types():
    redactor = LogRedactor()
    assert LogLineFormatter.value(LogField("weird", "k", "v"), "info", redactor) == [
        ("k", "[type]")
    ]
    line = LogLineFormatter.format(
        EPOCH, "web", 2, "odd type", (LogField("weird", "k", "v"),), redactor
    )
    assert line.endswith(" k=[type]")


def test_a_thousand_lines_of_one_message_give_ten_and_a_suppressed_line():
    writer, sink = _writer("info")
    for _ in range(1000):
        writer.process((EPOCH, 2, "noisy call", ()))
    writer.process((EPOCH, 0, "another failure", ()))
    writer.process((EPOCH + 1, 2, "next second", ()))
    noisy = [ln for ln in sink.lines if " noisy call" in ln]
    assert len(noisy) == 10
    assert any('log lines suppressed site="noisy call" count=990' in ln for ln in sink.lines)
    assert any("ERROR another failure" in ln for ln in sink.lines)
    assert all(LINE_RE.match(ln) for ln in sink.lines)


def test_the_process_cap_drops_and_the_first_error_of_each_key_passes():
    writer, sink = _writer("info")
    for index in range(80):
        writer.process((EPOCH, 2, f"site {index}", ()))
    writer.process((EPOCH, 0, "late error", ()))
    writer.process((EPOCH + 1, 2, "after", ()))
    assert len([ln for ln in sink.lines if "INFO site" in ln]) == 50
    assert any("ERROR late error" in ln for ln in sink.lines)
    assert any("log lines dropped count=30" in ln for ln in sink.lines)


def test_request_closing_lines_have_their_own_budget_and_a_summary():
    writer, sink = _writer("info")
    for _ in range(300):
        writer.process((EPOCH, 2, "request done", LogField.ms(ms=40)))
    writer.process((EPOCH + 1, 2, "after", ()))
    writer.process((EPOCH + 11, 2, "later", ()))
    assert len([ln for ln in sink.lines if "request done" in ln]) == 200
    assert any("requests summary count=100 errors=0 p50_ms=40 p95_ms=40" in ln for ln in sink.lines)


@pytest.mark.parametrize("event", ["completion", "rate", "queue"])
def test_failed_completion_summary_and_drop_reason_fields(event, monkeypatch):
    writer, sink = _writer("info")
    if event == "completion":
        for _ in range(200):
            writer.process((EPOCH, 2, "request done", ()))
        writer.process((EPOCH, 2, "request done", LogField.enum(("error",), finish="error")))
        writer.process((EPOCH, 2, "request done", LogField.enum(("stop",), finish="stop")))
        writer.process((EPOCH, 2, "request refused", ()))
        expected = "requests summary count=3 errors=2"
    elif event == "rate":
        for index in range(51):
            writer.process((EPOCH, 2, f"site {index}", ()))
        expected = "log lines dropped count=1 reason=rate"
    else:
        writer.queue = queue.Queue(maxsize=1)
        # Drive admission and flush synchronously, with one slot so the second emit overflows.
        monkeypatch.setattr(writer, "_start", lambda: None)
        writer.info("queued")
        writer.info("overflow")
        writer.flush()
        expected = "log lines dropped count=1 reason=queue_full"
    writer.tick(EPOCH + 1)
    assert any(line.endswith(expected) for line in sink.lines), sink.lines[-3:]


def test_debug_lines_are_dropped_below_their_level():
    writer, sink = _writer("warn")
    writer.info("hidden")
    writer.warn("shown")
    writer.flush()
    assert [ln.split(" ", 3)[3] for ln in sink.lines] == ["shown"]


def test_a_failing_sink_drops_counts_and_never_raises():
    writer, sink = _writer("info")
    sink.fail = True
    writer.process((EPOCH, 2, "one", ()))
    writer.process((EPOCH + 0.5, 2, "two", ()))
    sink.fail = False
    writer.process((EPOCH + 3, 2, "three", ()))
    assert sink.lines[0].endswith("log lines dropped count=2 reason=io") and sink.lines[1].endswith(
        "three"
    )


def test_a_stalled_sink_never_blocks_the_caller_and_the_drop_count_is_reported():
    writer, sink = _writer("info")
    sink.gate = threading.Event()
    for _ in range(100_000):
        writer.info("call")
    assert writer.queue_drops > 0
    sink.gate.set()
    writer.flush()
    writer.info("after")
    writer.flush()
    assert any("log lines dropped count=" in ln for ln in sink.lines)


def test_log_writer_flush_drains_without_a_thread_and_waits_with_one_until_the_deadline():
    writer, sink = _writer("info")
    writer.queue.put((EPOCH, 2, "queued", ()))
    writer.queue.put(None)
    writer.flush()
    assert sink.lines[-1].endswith("queued") and writer.queue.unfinished_tasks == 0
    sink.gate = threading.Event()
    writer.info("held")
    writer.flush(timeout=0.05)
    assert writer.queue.unfinished_tasks
    sink.gate.set()
    writer.flush()
    assert sink.lines[-1].endswith("held")


@pytest.mark.xfail(strict=True, reason="bug #7102: busy writer does not recheck its file")
def test_a_busy_writer_notices_a_renamed_file(tmp_path):
    now = [EPOCH]
    sink = LogFileSink(tmp_path, "gate", clock=lambda: now[0])
    try:
        sink.write("before rotation")
        live = tmp_path / "gate.log"
        archived = live.rename(tmp_path / "gate.1.log")
        now[0] += 0.5
        sink.write("before recheck")
        now[0] += 0.5
        sink.write("after recheck")
        assert live.exists()
        assert live.read_text() == "after recheck\n"
        assert archived.read_text() == "before rotation\nbefore recheck\n"
    finally:
        sink.close()


def test_rotation_keeps_every_line_and_compresses_only_past_the_first_rotation(tmp_path):
    now = [EPOCH]
    first = LogFileSink(tmp_path, "gate", max_bytes=300, clock=lambda: now[0])
    second = LogFileSink(tmp_path, "gate", max_bytes=300, clock=lambda: now[0])
    written = []
    for index in range(40):
        sink = first if index % 2 == 0 else second
        now[0] += 0.6
        line = f"2026-11-11T00:00:00.000Z gate INFO line n={index:03d} " + "x" * 20
        sink.write(line)
        written.append(line)
    names = sorted(p.name for p in tmp_path.iterdir() if p.name.endswith(("log", "gz")))
    assert "gate.1.log" in names and any(n.endswith(".gz") for n in names) and len(names) <= 5
    text = ""
    for path in sorted(tmp_path.glob("gate*.log*")):
        opener = gzip.open if path.suffix == ".gz" else open
        with opener(path, "rt") as handle:
            text += handle.read()
    seen = re.findall(r"n=(\d{3})", text)
    assert len(seen) == len(set(seen))  # no duplicates; older files beyond the five kept are gone
    assert seen and seen[-1] != "" and "n=039" in text


def test_the_directory_and_file_modes_are_private(tmp_path):
    logs = tmp_path / "logs"
    sink = LogFileSink(logs, "web")
    sink.write("x")
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(logs) and is_private_path(logs / "web.log")
    else:
        assert (logs.stat().st_mode & 0o777) == 0o700 and (
            (logs / "web.log").stat().st_mode & 0o777
        ) == 0o600


def test_setup_logging_writes_a_start_line_under_the_temporary_home(
    log_in_file, tmp_path, monkeypatch
):
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    writer = setup_logging("admin", "info", environ=dict(__import__("os").environ))
    writer.finish()
    text = (tmp_path / "state" / "dreamference" / "logs" / "admin.log").read_text(encoding="utf-8")
    assert (
        LINE_RE.match(text.splitlines()[0])
        and " admin INFO start version=" in text
        and "log_format=1" in text
    )
    assert "jane" not in text and str(tmp_path) not in text


def test_logs_prune_removes_oldest_closed_archives_across_components(tmp_path, monkeypatch):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.config.log_file_sink import DIAGNOSTICS_MAX_BYTES

    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))
    logs = tmp_path / "dreamference" / "logs"
    logs.mkdir(parents=True)
    oldest = logs / "gate.2.log.gz"
    newer = logs / "engine.4.log.gz"
    for path in (oldest, newer):
        with path.open("wb") as stream:
            stream.truncate(DIAGNOSTICS_MAX_BYTES // 2)
    os.utime(oldest, (1_700_000_000, 1_700_000_000))
    os.utime(newer, (1_700_000_001, 1_700_000_001))
    protected = ("engine.log", "engine.1.log", "engine.rotation.pending", "incident.json")
    for name in protected:
        (logs / name).write_bytes(b"keep")
    (logs / "otlp").mkdir()
    (logs / "otlp" / "closed.jsonl").write_bytes(b"keep traces")

    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["logs", "prune"])
    assert result.value.code == 0
    assert not oldest.exists()
    assert newer.exists()
    assert all((logs / name).read_bytes() == b"keep" for name in protected)
    assert (logs / "otlp" / "closed.jsonl").read_bytes() == b"keep traces"
    assert (
        sum(path.stat().st_size for path in logs.rglob("*") if path.is_file())
        <= DIAGNOSTICS_MAX_BYTES
    )


@pytest.mark.parametrize("hook", ["diag", "server start"])
def test_diag_and_server_start_prune_closed_logs(tmp_path, monkeypatch, hook):
    from argparse import Namespace

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node import NodeIdentity
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.port_transition import PortTransition

    class ReachedError(Exception):
        pass

    def stop(*args, **kwargs):
        raise ReachedError

    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))
    monkeypatch.setattr("dreamference.config.log_file_sink.DIAGNOSTICS_MAX_BYTES", 4)
    logs = tmp_path / "dreamference" / "logs"
    logs.mkdir(parents=True)
    closed = logs / "gate.2.log.gz"
    closed.write_bytes(b"too large")
    monkeypatch.setattr(NodeIdentity, "ensure", stop)
    monkeypatch.setattr(ModelGate, "require_ports", lambda *args: None)
    monkeypatch.setattr(PortTransition, "locked", stop)

    with pytest.raises(ReachedError):
        if hook == "diag":
            DreamferenceCLIController.run_diag(str(tmp_path / "bundle.tar.gz"), [])
        else:
            args = Namespace(port=8000, no_gate=True)
            DreamferenceCLIController._prepare_model_load(None, args, None, None)
    assert not closed.exists()


def test_logs_prune_says_when_live_logs_stay_over_budget(tmp_path, monkeypatch, capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))
    monkeypatch.setattr("dreamference.config.log_file_sink.DIAGNOSTICS_MAX_BYTES", 4)
    logs = tmp_path / "dreamference" / "logs"
    logs.mkdir(parents=True)
    (logs / "engine.log").write_bytes(b"too large")

    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["logs", "prune"])
    assert result.value.code == 1
    assert (logs / "engine.log").exists()
    assert "over budget" in capsys.readouterr().out


def test_no_product_code_builds_its_own_log_handler():
    banned = ("logging.basicConfig", "logging.StreamHandler(", "FileHandler(")
    offenders = []
    for path in (REPO / "dreamference").rglob("*.py"):
        if path.name.startswith("log_") or path.name == "setup_logging.py":
            continue
        text = path.read_text(encoding="utf-8")
        offenders += [f"{path.name}: {b}" for b in banned if b in text]
    assert offenders == [], "move these to the writer (LOGGING §11.2): " + ", ".join(offenders)


def test_log_file_rotate_shifts_compressed_files_and_deletes_the_oldest(tmp_path, monkeypatch):
    import dreamference.config.log_file_sink as sink_module

    now = [EPOCH]
    sink = sink_module.LogFileSink(tmp_path, "rotate", max_bytes=100, clock=lambda: now[0])
    sink.write("a" * 100)  # rotates at 100 bytes
    assert (tmp_path / "rotate.1.log").exists() and (tmp_path / "rotate.lock").exists()
    assert sink.path.exists() and sink.path.stat().st_size == 0  # _open() opened a new file

    now[0] += 2
    sink.write("b" * 100)  # second rotation: .2.log.gz appears, .1.log is re-created
    assert (tmp_path / "rotate.2.log.gz").exists() and (tmp_path / "rotate.1.log").exists()
    assert sink.path.exists() and sink.path.stat().st_size == 0

    now[0] += 2
    sink.write("c" * 100)  # third rotation: .2.log.gz shifts to .3.log.gz
    assert (tmp_path / "rotate.3.log.gz").exists() and (tmp_path / "rotate.2.log.gz").exists()
    assert sink.path.exists() and sink.path.stat().st_size == 0


def test_rotation_write_failure_preserves_retained_archives(tmp_path, monkeypatch):
    sink = LogFileSink(tmp_path, "rotate", max_bytes=1, clock=lambda: EPOCH)
    originals = {
        "rotate.log": b"current\n",
        "rotate.1.log": b"previous\n",
        **{f"rotate.{number}.log.gz": gzip.compress(bytes([number])) for number in range(2, 5)},
    }
    for name, data in originals.items():
        (tmp_path / name).write_bytes(data)

    def disk_full(_archive, _chunk):
        raise OSError(errno.ENOSPC, "disk full")

    monkeypatch.setattr(gzip.GzipFile, "write", disk_full)
    for _ in range(2):
        with pytest.raises(OSError) as exc:
            sink.rotate()
        assert exc.value.errno == errno.ENOSPC
        actual = {
            path.name: path.read_bytes() for path in tmp_path.iterdir() if path.suffix != ".lock"
        }
        assert actual == originals


def test_rotation_archive_rename_failure_keeps_previous_log(tmp_path):
    sink = LogFileSink(tmp_path, "rotate", max_bytes=8, clock=lambda: EPOCH)
    current, previous = tmp_path / "rotate.log", tmp_path / "rotate.1.log"
    pending = tmp_path / "rotate.rotation.pending"
    current.write_bytes(b"current\n")
    previous.write_bytes(b"previous\n")
    obstacles = [tmp_path / f"rotate.{number}.log.gz" for number in range(2, 5)]
    for obstacle in obstacles:
        obstacle.mkdir()
        (obstacle / "keep").touch()

    # A blocked archive delays the rotation: writing raises nothing and loses no line.
    sink.write("during failure")
    sink.write("during retry")
    assert previous.read_bytes() == b"current\nduring failure\n"
    assert current.read_bytes() == b"during retry\n"
    assert not sink.rotate()
    assert pending.exists()
    for obstacle in obstacles:
        (obstacle / "keep").unlink()
        obstacle.rmdir()

    with current.open("ab") as peer:
        peer.write(b"peer line\n")
    assert sink.rotate()
    assert not pending.exists()
    assert gzip.decompress(obstacles[0].read_bytes()) == b"previous\n"
    assert current.read_bytes() == b"during retry\npeer line\n"
    sink.close()


def test_a_live_log_that_cannot_be_moved_is_tried_once_a_second_and_loses_no_line(
    tmp_path, monkeypatch
):
    """Tracker #6601: a handle that keeps the live log in place on Windows only delays the rotation."""
    now = [EPOCH]
    sink = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: now[0])
    previous = tmp_path / "held.1.log"
    previous.write_bytes(b"previous\n")
    tried, held = [], [True]
    real_replace = Path.replace

    def replace(self, target):
        if self == sink.path:
            tried.append(now[0])
            if held[0]:
                raise PermissionError(errno.EACCES, "a reader holds it")
        return real_replace(self, target)

    monkeypatch.setattr(Path, "replace", replace)
    for line, step in (("first line", 0), ("same second", 0.5), ("next second", 0.5)):
        now[0] += step
        sink.write(line)
    assert tried == [EPOCH, EPOCH + 1.0]
    assert previous.read_bytes() == b"previous\n"
    assert not (tmp_path / "held.rotation.pending").exists()

    held[0] = False
    now[0] += 1
    sink.write("released")
    assert previous.read_bytes() == b"first line\nsame second\nnext second\nreleased\n"
    assert gzip.decompress((tmp_path / "held.2.log.gz").read_bytes()) == b"previous\n"
    sink.close()


def test_a_compression_that_is_refused_is_an_error_and_not_a_delay(tmp_path, monkeypatch):
    """Tracker #6601: only a live log that cannot be moved delays the rotation quietly."""
    import dreamference.config.log_file_sink as sink_module

    files = {"held.log": b"over the limit\n", "held.1.log": b"previous\n"}
    real_open, real_replace = Path.open, Path.replace

    def refuse_read(self, *args, **kwargs):
        if self.name == "held.1.log":
            raise PermissionError(errno.EACCES, "read")
        return real_open(self, *args, **kwargs)

    def refuse_archive(*_args, **_kwargs):
        raise PermissionError(errno.EACCES, "create")

    def refuse_staging(self, target):
        if Path(target).name == "held.rotation.pending":
            raise PermissionError(errno.EACCES, "stage")
        return real_replace(self, target)

    for owner, name, refuse in (
        (Path, "open", refuse_read),
        (sink_module.gzip, "open", refuse_archive),
        (Path, "replace", refuse_staging),
    ):
        for file, data in files.items():
            (tmp_path / file).write_bytes(data)
        sink = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: EPOCH)
        with monkeypatch.context() as patch:
            patch.setattr(owner, name, refuse)
            with pytest.raises(PermissionError):
                sink.rotate()
        sink.close()
        found = {p.name: p.read_bytes() for p in tmp_path.iterdir() if p.suffix != ".lock"}
        assert found == files


def test_a_staged_archive_that_stays_behind_is_not_a_generation(tmp_path, monkeypatch):
    """Tracker #6601: the live log and the staged copy are both held; the next writer starts afresh."""
    now = [EPOCH]
    previous, pending = tmp_path / "held.1.log", tmp_path / "held.rotation.pending"
    previous.write_bytes(b"previous\n")
    for number, data in ((2, b"second"), (3, b"third"), (4, b"fourth")):
        (tmp_path / f"held.{number}.log.gz").write_bytes(gzip.compress(data))
    real_replace, real_unlink = Path.replace, Path.unlink

    def replace(self, target):
        if self.name == "held.log":
            raise PermissionError(errno.EACCES, "a reader holds it")
        return real_replace(self, target)

    def unlink(self, missing_ok=False):
        if self == pending:
            raise PermissionError(errno.EACCES, "a scanner holds it")
        return real_unlink(self, missing_ok=missing_ok)

    def generations():
        return [
            gzip.decompress((tmp_path / f"held.{number}.log.gz").read_bytes())
            for number in range(2, 5)
        ]

    first = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: now[0])
    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", replace)
        patch.setattr(Path, "unlink", unlink)
        first.write("first line")
        assert pending.exists()
        now[0] += 1
        first.write("second line")  # still held: a delay, and nothing moves
    first.close()
    assert previous.read_bytes() == b"previous\n"
    assert generations() == [b"second", b"third", b"fourth"]

    other = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: now[0])
    other.write("other process")
    other.close()
    assert previous.read_bytes() == b"first line\nsecond line\nother process\n"
    assert generations() == [b"previous\n", b"second", b"third"]
    assert not pending.exists()


def _stage_and_interrupt(folder, live):
    """Rotate `live` while no archive can be moved: the archive of the previous log stays pending."""
    obstacles = [folder / f"held.{number}.log.gz" for number in range(2, 5)]
    for obstacle in obstacles:
        obstacle.mkdir()
        (obstacle / "keep").write_bytes(b"obstacle")
    (folder / "held.log").write_bytes(live)
    sink = LogFileSink(folder, "held", max_bytes=8, clock=lambda: EPOCH)
    assert sink.rotate() is False
    sink.close()
    assert (folder / "held.1.log").read_bytes() == live
    assert (folder / "held.rotation.pending").exists()
    for obstacle in obstacles:
        (obstacle / "keep").unlink()
        obstacle.rmdir()


@pytest.mark.parametrize("live", [b"same line\nmore\n", b"same line\n"], ids=["prefix", "equal"])
@pytest.mark.parametrize("named", [True, False], ids=["named", "older-version"])
def test_a_pending_generation_is_kept_when_the_next_one_begins_with_its_bytes(
    tmp_path, live, named
):
    """Tracker #6601: after the live rename the pending archive is the only copy of its generation."""
    previous, pending = tmp_path / "held.1.log", tmp_path / "held.rotation.pending"
    previous.write_bytes(b"same line\n")
    _stage_and_interrupt(tmp_path, live)
    if not named:
        pending.write_bytes(gzip.compress(b"same line\n"))
    peer = LogFileSink(tmp_path, "held", max_bytes=1, clock=lambda: EPOCH)
    peer.write("peer")
    peer.close()
    assert gzip.decompress((tmp_path / "held.2.log.gz").read_bytes()) == b"same line\n"
    assert previous.read_bytes() == live
    assert not pending.exists()


def test_a_pending_archive_names_its_source_as_the_rust_writer_does(tmp_path):
    """Tracker #6601: the gzip header names the file the archive was made of; both writers read it."""
    previous, pending = tmp_path / "held.1.log", tmp_path / "held.rotation.pending"
    previous.write_bytes(b"previous\n")
    source = b"source-%d\0" % previous.stat().st_ino
    _stage_and_interrupt(tmp_path, b"over the limit\n")
    head = pending.read_bytes()
    assert head[3] == 8  # only the name is in the header
    assert head[10:].startswith(source)

    # The Rust writer's header has no time and another system byte.
    kept = b"source-%d\0" % previous.stat().st_ino
    body = gzip.compress(b"over the limit\n", mtime=0)[10:]
    pending.write_bytes(b"\x1f\x8b\x08\x08\0\0\0\0\0\xff" + kept + body)
    sink = LogFileSink(tmp_path, "held", max_bytes=1000, clock=lambda: EPOCH)
    sink.rotate()
    sink.close()
    assert not pending.exists()
    assert not (tmp_path / "held.2.log.gz").exists()
    assert previous.read_bytes() == b"over the limit\n"


@pytest.mark.parametrize(
    "left",
    [b"", b"\x1f\x8b\x08", gzip.compress(b"different\n")[:-1]],
    ids=["empty", "cut-header", "cut-trailer"],
)
def test_a_pending_archive_that_was_never_finished_does_not_evict_a_generation(tmp_path, left):
    previous, pending = tmp_path / "held.1.log", tmp_path / "held.rotation.pending"
    previous.write_bytes(b"previous\n")
    pending.write_bytes(left)
    archives = {tmp_path / f"held.{n}.log.gz": gzip.compress(bytes([n])) for n in range(2, 5)}
    for path, data in archives.items():
        path.write_bytes(data)
    (tmp_path / "held.log").write_bytes(b"under the limit\n")
    sink = LogFileSink(tmp_path, "held", max_bytes=1000, clock=lambda: EPOCH)
    sink.rotate()
    sink.close()
    assert not pending.exists()
    assert previous.read_bytes() == b"previous\n"
    assert {path: path.read_bytes() for path in archives} == archives


@pytest.mark.parametrize("code", [errno.EACCES, errno.EIO])
def test_a_pending_copy_that_cannot_be_removed_is_a_delay_only_when_refused(
    tmp_path, monkeypatch, code
):
    """Tracker #6601: an error that no other handle causes is not a quiet delay."""
    folder = tmp_path / "other"
    folder.mkdir()
    previous, pending = tmp_path / "held.1.log", tmp_path / "held.rotation.pending"
    previous.write_bytes(b"previous\n")
    os.link(previous, folder / "held.1.log")
    _stage_and_interrupt(folder, b"over the limit\n")
    (folder / "held.rotation.pending").replace(pending)
    (tmp_path / "held.log").write_bytes(b"over the limit\n")
    real_unlink = Path.unlink

    def unlink(self, missing_ok=False):
        if self == pending:
            raise OSError(code, "unlink")  # a PermissionError for EACCES
        return real_unlink(self, missing_ok=missing_ok)

    sink = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: EPOCH)
    monkeypatch.setattr(Path, "unlink", unlink)
    if code == errno.EACCES:
        assert sink.rotate() is False
    else:
        with pytest.raises(OSError, match="unlink"):
            sink.rotate()
    sink.close()
    assert pending.exists()
    assert previous.read_bytes() == b"previous\n"


@pytest.mark.skipif(os.name != "nt", reason="only Windows keeps a file in place for a reader")
@pytest.mark.parametrize("during", [False, True], ids=["before", "during"])
def test_on_windows_a_reader_never_makes_the_previous_log_compressed_for_nothing(
    tmp_path, monkeypatch, during
):
    """Tracker #6601: a reader without delete sharing, there before the rotation or during it."""
    now = [EPOCH]
    sink = LogFileSink(tmp_path, "held", max_bytes=8, clock=lambda: now[0])
    previous = tmp_path / "held.1.log"
    previous.write_bytes(b"previous\n")
    sink.path.write_bytes(b"")
    compressed, readers = [], []
    real_open = gzip.open

    def compress(*args, **kwargs):
        compressed.append(now[0])
        if during:
            with pytest.raises(PermissionError):
                readers.append(sink.path.open("rb"))  # Python opens without delete sharing
        return real_open(*args, **kwargs)

    monkeypatch.setattr(gzip, "open", compress)
    if not during:
        readers.append(sink.path.open("rb"))
    sink.write("first line")
    if not during:
        sink.write("second line")
        assert compressed == [] and previous.read_bytes() == b"previous\n"
        readers.pop().close()
        now[0] += 1
        sink.write("released")
        assert previous.read_bytes() == b"first line\nsecond line\nreleased\n"
    else:
        assert previous.read_bytes() == b"first line\n"
    assert compressed == [now[0]]
    assert not readers
    sink.close()


def test_log_file_rotate_reopens_when_the_lock_is_held_elsewhere(tmp_path, monkeypatch):
    import dreamference.config.log_file_sink as sink_module

    now = [EPOCH]
    sink = sink_module.LogFileSink(tmp_path, "blocked", max_bytes=100, clock=lambda: now[0])
    sink.write("a" * 100)  # rotation already happened; the file is empty and _fd is None
    lock_fd = os.open(tmp_path / "blocked.lock", os.O_RDWR | os.O_CREAT, 0o600)
    fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    try:
        assert sink.rotate() is False  # the lock is held elsewhere
    finally:
        fcntl.flock(lock_fd, fcntl.LOCK_UN)
        os.close(lock_fd)


@pytest.mark.parametrize("held", [True, False])
def test_log_file_rotate_on_windows_takes_the_lock_the_other_writers_take(
    tmp_path, monkeypatch, held
):
    """Bug #2318: with no `fcntl`, two processes could rotate one log at once and lose a file.

    The Rust sink locks all of `<component>.lock`, so a lock on its first byte excludes it.
    """
    import dreamference.config.log_file_sink as sink_module

    sink = sink_module.LogFileSink(tmp_path, "win", max_bytes=100, clock=lambda: EPOCH)
    sink.path.write_bytes(b"a" * 100)
    calls: list[str] = []

    def state() -> str:
        return "shifted" if (tmp_path / "win.1.log").exists() else "unshifted"

    def locking(fileno: int, mode: int, length: int) -> None:
        assert os.path.samestat(os.fstat(fileno), (tmp_path / "win.lock").stat())
        assert os.lseek(fileno, 0, os.SEEK_CUR) == 0 and length == 1
        if mode == 0:
            calls.append("unlock:" + state())
            return
        assert mode == 2, "a logging process must not wait for the lock"
        if held:
            raise OSError("another process holds the lock")
        calls.append("lock:" + state())

    fake = types.SimpleNamespace(LK_UNLCK=0, LK_LOCK=1, LK_NBLCK=2, locking=locking)
    monkeypatch.setattr(file_lock, "fcntl", None)
    monkeypatch.setattr(file_lock, "msvcrt", fake)
    monkeypatch.setattr(sink_module, "fcntl", None, raising=False)

    assert sink.rotate() is not held
    sink.close()
    assert (tmp_path / "win.1.log").exists() is not held
    assert calls == ([] if held else ["lock:unshifted", "unlock:shifted"])


def test_log_file_sink_rotate_aborts_when_the_file_is_smaller_or_gone(tmp_path, monkeypatch):
    import dreamference.config.log_file_sink as sink_module

    now = [EPOCH]
    sink = sink_module.LogFileSink(tmp_path, "shrunken", max_bytes=100, clock=lambda: now[0])
    line = "a" * 20
    sink.write(line)  # below max_bytes: no rotation
    assert sink.path.stat().st_size == len(line) + 1 and sink._fd is not None
    assert sink.rotate() is False  # another process rotated first (or the file is smaller)
    assert sink._fd is not None and sink.path.stat().st_size == len(line) + 1

    now[0] += 2
    if os.name == "nt":
        sink.close()
    sink.path.unlink()  # the file is gone: stat() fails under the lock
    assert sink.rotate() is False
    assert sink.path.exists() and sink.path.stat().st_size == 0  # _open() recreated it


def test_log_file_sink_shift_deletes_only_files_older_than_the_cutoff(tmp_path, monkeypatch):
    import dreamference.config.log_file_sink as sink_module

    now = [EPOCH]
    sink = sink_module.LogFileSink(tmp_path, "aged", max_bytes=100, clock=lambda: now[0])
    old = tmp_path / "aged.9.log.gz"
    old.write_bytes(b"\x1f\x8b")  # older than MAX_AGE_S: deleted by _shift
    recent = tmp_path / "aged.8.log.gz"
    recent.write_bytes(b"\x1f\x8b")  # newer than the cutoff: kept
    for path in (old, recent):
        os.utime(path, (now[0] - sink_module.MAX_AGE_S - 60, now[0] - sink_module.MAX_AGE_S - 60))
    os.utime(recent, (now[0] - 60, now[0] - 60))

    sink.path.write_text("x", encoding="utf-8")
    real_unlink = Path.unlink

    def fake_unlink(self, *args, **kwargs):
        if self == old:
            raise OSError("gone")  # the file vanishes between stat() and unlink()
        return real_unlink(self, *args, **kwargs)

    monkeypatch.setattr(Path, "unlink", fake_unlink)
    sink._shift()  # the vanished file must not stop the shift

    assert old.exists()  # the failed unlink was swallowed; the file remains
    assert recent.exists()


def test_log_stream_sink_prefixes_the_priority_under_journald_and_defaults_to_stderr(capsys):
    stream = io.StringIO()
    sink = LogStreamSink(stream, journald=True)
    sink.write("2026-01-01T00:00:00Z 1 ERROR boom")
    sink.write("2026-01-01T00:00:00Z 1 TRACE deep")
    sink.write("short")
    sink.write("2026-01-01T00:00:00Z 1 BOGUS odd")
    assert stream.getvalue().splitlines() == [
        "<3>2026-01-01T00:00:00Z 1 ERROR boom",
        "<7>2026-01-01T00:00:00Z 1 TRACE deep",
        "<6>short",
        "<6>2026-01-01T00:00:00Z 1 BOGUS odd",
    ]
    LogStreamSink().write("plain line")
    assert capsys.readouterr().err == "plain line\n"


def test_log_field_error_takes_an_exception_class_and_message():
    (field,) = LogField.error(ValueError("boom"))
    assert field.type == "error"
    assert field.key == "error"
    assert field.value == {"class": "ValueError", "message": "boom"}


def test_log_line_formatter_url_invalid_port_is_masked():
    assert LogLineFormatter.url("http://host:99999999/p", "info", LogRedactor()) == "[url]"


def test_log_line_formatter_url_brackets_an_ipv6_host():
    assert (
        LogLineFormatter.url("http://[::1]:8000/p?q=1", "info", LogRedactor())
        == "http://[::1]:8000/p"
    )


def test_log_writer_write_without_a_sink_writes_nothing():
    writer = LogWriter(clock=lambda: EPOCH)
    writer.sink = None
    writer._write(EPOCH, 2, "hello", ())
    assert writer.io_drops == 0


def test_log_writer_write_keeps_the_drop_count_when_the_notice_fails():
    writer, sink = _writer("info")
    sink.fail = True
    writer.queue_drops = 3
    writer._write(EPOCH, 2, "hello", ())
    assert writer.queue_drops == 3
    assert writer.io_drops == 1
    assert writer.retry_at == EPOCH + 1.0
    assert sink.lines == []


@pytest.mark.parametrize(
    "switch", [{}, {"telemetry_enabled": False}], ids=["default", "explicit-off"]
)
def test_telemetry_off_refuses_admission_without_touching_storage(tmp_path, switch):
    assert record_drop_reason(b"x", **switch) == "telemetry_disabled"
    expired = ClosedTrace(tmp_path / "expired", EPOCH - 15 * 24 * 3600, 1, 1)
    expired.path.write_bytes(b"x")

    accepted, drops = reserve_trace_write(
        b"x",
        trace_bytes=64 * 1024 * 1024,
        diagnostics_bytes=256 * 1024 * 1024,
        closed_traces=[expired],
        now=EPOCH,
        remove=lambda _: pytest.fail("disabled telemetry must not remove traces"),
        **switch,
    )

    assert not accepted
    assert not drops
    assert expired.path.read_bytes() == b"x"


def test_telemetry_rejects_an_oversized_framed_record():
    assert record_drop_reason(b"x" * 4096, telemetry_enabled=True) is None
    record = b"x" * 4097
    accepted, drops = reserve_trace_write(
        record,
        trace_bytes=0,
        diagnostics_bytes=0,
        closed_traces=[],
        now=EPOCH,
        telemetry_enabled=True,
        remove=lambda _: None,
    )
    assert not accepted
    assert drops == {"record_too_large": 1}


def test_telemetry_caps_the_aggregate_queue_bytes():
    cap = 8 * 1024 * 1024
    assert record_drop_reason(b"xx", queued_bytes=cap - 2, telemetry_enabled=True) is None
    assert record_drop_reason(b"xx", queued_bytes=cap - 1, telemetry_enabled=True) == "queue_full"


@pytest.mark.parametrize(
    ("trace_mib", "diagnostics_mib"),
    [(64, 128), (32, 256)],
    ids=["trace-sublimit", "diagnostics-total"],
)
def test_trace_storage_evicts_oldest_to_fit_both_budgets(tmp_path, trace_mib, diagnostics_mib):
    oldest = ClosedTrace(tmp_path / "oldest", EPOCH - 2, 4, 2)
    newest = ClosedTrace(tmp_path / "newest", EPOCH - 1, 4, 1)
    for segment in (oldest, newest):
        segment.path.write_bytes(b"xxxx")

    accepted, drops = reserve_trace_write(
        b"x",
        trace_bytes=trace_mib * 1024 * 1024,
        diagnostics_bytes=diagnostics_mib * 1024 * 1024,
        closed_traces=[newest, oldest],
        now=EPOCH,
        telemetry_enabled=True,
        remove=lambda segment: segment.path.unlink(),
    )

    assert accepted
    assert not oldest.path.exists()
    assert newest.path.exists()
    assert drops == {"storage_evicted": 2}


def test_trace_storage_expires_at_fourteen_days_even_when_there_is_room(tmp_path):
    cutoff = EPOCH - 14 * 24 * 3600
    expired = ClosedTrace(tmp_path / "expired", cutoff, 5, 3)
    current = ClosedTrace(tmp_path / "current", cutoff + 1, 5, 2)
    for segment in (expired, current):
        segment.path.write_bytes(b"xxxxx")

    accepted, drops = reserve_trace_write(
        b"x",
        trace_bytes=10,
        diagnostics_bytes=10,
        closed_traces=[current, expired],
        now=EPOCH,
        telemetry_enabled=True,
        remove=lambda segment: segment.path.unlink(),
    )

    assert accepted
    assert not expired.path.exists()
    assert current.path.exists()
    assert drops == {"expired": 3}


def test_trace_storage_counts_a_dropped_write_when_no_segment_can_be_evicted():
    cap = 256 * 1024 * 1024
    accepted, drops = reserve_trace_write(
        b"xx",
        trace_bytes=0,
        diagnostics_bytes=cap - 1,
        closed_traces=[],
        now=EPOCH,
        telemetry_enabled=True,
        remove=lambda _: pytest.fail("the writer can only remove closed traces"),
    )
    assert not accepted
    assert drops == {"storage_full": 1}


def test_trace_storage_does_not_credit_an_unsuccessful_removal(tmp_path):
    missing = ClosedTrace(tmp_path / "missing", EPOCH - 1, 4, 1)
    accepted, drops = reserve_trace_write(
        b"x",
        trace_bytes=64 * 1024 * 1024,
        diagnostics_bytes=64 * 1024 * 1024,
        closed_traces=[missing],
        now=EPOCH,
        telemetry_enabled=True,
        remove=lambda segment: segment.path.unlink(),
    )
    assert not accepted
    assert drops == {"storage_error": 1}
