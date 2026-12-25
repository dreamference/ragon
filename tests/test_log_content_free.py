"""No text from outside in any store while telemetry is on (OBSERVABILITY O4, tracker #181).

The sentinels are the prompt, the code and the file of `telemetry-v1.json`. `_leaks` looks for each
one's own word in every store, unpacked and decoded. `test_the_scan_finds_a_leak_...` puts them
past the boundary and shows that the same scan then fails.
"""

import ast
import base64
import gzip
import io
import json
import os
import re
import sqlite3
import subprocess
import sys
import tarfile
import urllib.parse
from collections.abc import Callable
from pathlib import Path

import pytest
from conftest import only_its_user_reads

from dreamference.config.log_content_guard import COMPONENTS, LogContentGuard
from dreamference.config.log_field import LogField
from dreamference.config.log_file_sink import LogFileSink
from dreamference.config.log_level_spec import LogLevelSpec
from dreamference.config.log_line_formatter import LogLineFormatter
from dreamference.config.log_redactor import LogRedactor
from dreamference.config.log_stream_sink import LogStreamSink
from dreamference.config.log_writer import LogWriter
from dreamference.config.setup_logging import ragon_log, setup_logging, state_logs_dir
from dreamference.hardware.support_bundle import SupportBundle
from dreamference.hardware.support_bundle_error import SupportBundleError

REPO = Path(__file__).resolve().parent.parent
VECTORS = REPO / "ragon-rs" / "vectors" / "logging"
CASES = json.loads((VECTORS / "content-free.json").read_text(encoding="utf-8"))
CONTENT = json.loads((VECTORS / "telemetry-v1.json").read_text(encoding="utf-8"))["content"]
SENTINELS = {case["name"]: case["input"] for case in CONTENT}
WORDS = {"prompt": "marigold", "code": "maple", "file": "sequoia"}
EPOCH = 1794408000.123
ENCODINGS = {
    "raw": lambda text: text,
    "json": lambda text: json.dumps({"text": text}),
    "quoted": LogLineFormatter.quote,
    "unicode-escapes": lambda text: "".join(f"\\u{ord(c):04x}" for c in text),
    "hex-escapes": lambda text: "".join(f"\\x{{{b:02X}}}" for b in text.encode()),
    "base64": lambda text: base64.b64encode(text.encode()).decode(),
    "base64url": lambda text: base64.urlsafe_b64encode(b"ab" + text.encode()).decode(),
    "hex": lambda text: text.encode().hex(),
    "percent": lambda text: "".join(f"%{b:02X}" for b in text.encode()),
    "upper": str.upper,
}


def _build_field(spec):
    kind, key, value = spec["type"], spec["key"], spec["value"]
    if kind == "error" and "hex" in value:
        value = {"class": value["class"], "message": bytes.fromhex(value["hex"])}
    return LogField(kind, key, value, tuple(spec.get("allowed", ())))


def _decoded(data: bytes):
    """The bytes, and what they are when unpacked or decoded."""
    if data[:2] == b"\x1f\x8b":
        data = gzip.decompress(data)
        yield from _decoded(data)
        return
    if data[257:262] == b"ustar":
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            for member in archive.getmembers():
                yield member.name
                yield from _decoded(archive.extractfile(member).read())
        return
    text = data.decode("utf-8", "replace")
    yield text
    text = text.replace("\\\\", "\\")  # an escape that was escaped again
    yield re.sub(
        r"\\u\{?([0-9A-Fa-f]{4,6})\}?|\\x\{?([0-9A-Fa-f]{2})\}?",
        lambda m: chr(int(m[1] or m[2], 16)),
        text,
    )
    yield urllib.parse.unquote(text)
    for run in re.findall(r"[0-9A-Fa-f]{10,}", text):
        for start in (0, 1):
            even = run[start : start + (len(run) - start) // 2 * 2]
            yield bytes.fromhex(even).decode("latin-1")
    for run in re.findall(r"[A-Za-z0-9+/_-]{8,}", text):
        plain = run.replace("-", "+").replace("_", "/")
        for start in range(4):
            part = plain[start : start + (len(plain) - start) // 4 * 4]
            yield base64.b64decode(part).decode("latin-1")


def _leaks(data: bytes) -> set[str]:
    """The sentinels a store holds, in any form."""
    texts = [text.lower() for text in _decoded(data)]
    return {name for name, word in WORDS.items() if any(word in text for text in texts)}


def _files(directory: Path) -> dict[str, bytes]:
    return {
        str(path.relative_to(directory)): path.read_bytes()
        for path in sorted(directory.rglob("*"))
        if path.is_file()
    }


def _writer(sink, component="gate", spec="trace", content_free=True):
    writer = LogWriter(clock=lambda: EPOCH)
    writer.configure(
        component,
        LogLevelSpec.parse(spec),
        sink,
        LogRedactor("/home/jane", "box1", "jane", b"s"),
        content_free=content_free,
    )
    return writer


def _log_all(writer) -> int:
    """One line for each sentinel, form and kind of field, as a failure would log them."""
    lines = 0
    for text in SENTINELS.values():
        for encode in ENCODINGS.values():
            form = encode(text)
            for fields in (
                LogField.path(path=form),
                LogField.url(url="https://h/" + urllib.parse.quote(form)),
                LogField.pseudo(who=form),
                LogField.version(version=form),
                LogField.id_(session=form),
                LogField.addr(client=form),
                LogField.count(count=form),
                LogField.enum(("stop",), finish=form),
                LogField.error(ValueError(form)),
                LogField.error({"class": form, "message": form}, key="cause"),
                (LogField("quoted", "note", form), LogField("prompt", "text", form)),
                LogField.size_of(bytes=form),
            ):
                writer.process((EPOCH + lines, 0, "request failed", fields))
                lines += 1
    return lines


@pytest.mark.parametrize("case", CASES["fields"], ids=lambda case: case["name"])
def test_a_field_is_written_without_content(case):
    level = ("error", "warn", "info", "debug").index(case["level"])
    redactor = LogRedactor()
    redactor.content_free = True
    line = LogLineFormatter.format(
        EPOCH,
        case["component"],
        level,
        case["message"],
        tuple(_build_field(f) for f in case["fields"]),
        redactor,
    )
    assert line.split(" ", 1)[1] == case["expected"]
    assert LogContentGuard.allows(line)


@pytest.mark.parametrize("case", CASES["lines"], ids=lambda case: case["name"])
def test_the_guard_judges_a_line(case):
    assert LogContentGuard.allows(case["line"]) is case["allowed"]


def test_the_guard_knows_the_shared_components():
    rows = (VECTORS / "components.txt").read_text(encoding="utf-8").splitlines()
    assert {row for row in rows if row and not row.startswith("#")} == COMPONENTS


def test_no_file_nor_compressed_rotation_holds_content(tmp_path):
    writer = _writer(LogFileSink(tmp_path, "gate", max_bytes=8_000))
    lines = _log_all(writer)
    writer.sink.close()
    files = _files(tmp_path)
    assert {"gate.log", "gate.1.log", "gate.2.log.gz", "gate.3.log.gz"} <= set(files)
    for name, data in files.items():
        assert not _leaks(data), name
    kept = "".join(
        (gzip.decompress(data) if name.endswith(".gz") else data).decode()
        for name, data in files.items()
    )
    assert lines > 300
    assert "path_bytes=" in kept and "error=ValueError error_bytes=" in kept
    assert "refused" not in kept  # the formatter's own lines all pass the guard
    assert all(LogContentGuard.allows(line) for line in kept.splitlines())


def test_the_sizes_of_the_content_are_kept(tmp_path):
    writer = _writer(LogFileSink(tmp_path, "gate"))
    for case in CONTENT:
        writer.process((EPOCH, 0, "request failed", LogField.error(ValueError(case["input"]))))
    writer.sink.close()
    kept = (tmp_path / "gate.log").read_text(encoding="utf-8")
    assert re.findall(r"error_bytes=(\d+)", kept) == ["42", "34", "30"]


@pytest.mark.parametrize("journald", [True, False], ids=["journal", "container"])
def test_no_stream_holds_content(journald):
    stream = io.StringIO()
    writer = _writer(LogStreamSink(stream, journald=journald))
    _log_all(writer)
    written = stream.getvalue()
    assert "error_bytes=42" in written
    assert not _leaks(written.encode())
    if journald:
        assert all(line.startswith(("<3>", "<4>")) for line in written.splitlines())


def test_a_line_past_the_formatter_is_replaced_by_its_size(tmp_path):
    guard = LogContentGuard("gate", LogFileSink(tmp_path, "gate"), clock=lambda: EPOCH)
    for text in SENTINELS.values():
        for encode in ENCODINGS.values():
            guard.write(encode(text))
    guard.close()
    data = (tmp_path / "gate.log").read_bytes()
    assert not _leaks(data)
    lines = data.decode().splitlines()
    assert len(lines) == len(SENTINELS) * len(ENCODINGS)
    assert lines[0].endswith("gate WARN log line refused reason=content bytes=42")
    assert all(LogContentGuard.allows(line) for line in lines)


def _gate_lines(tmp_path, monkeypatch, on):
    """The gate log of the process-wide writer, as a test run alone would find it."""
    monkeypatch.setenv("HOME", str(tmp_path))
    env = {"CODEX_HOME": str(tmp_path / ".ragon"), "XDG_STATE_HOME": str(tmp_path / "state")}
    (tmp_path / ".ragon").mkdir()
    if on:
        (tmp_path / ".ragon" / "config.toml").write_text("[features]\ntelemetry = true\n")
    logs = state_logs_dir(env)
    before = (ragon_log.component, ragon_log.sink, ragon_log.limit, ragon_log.redactor)
    ragon_log.flush()  # a straggler of an earlier test would count its drop after the reset
    for counter in ("queue_drops", "io_drops", "retry_at"):  # the writer is process-wide: start clean
        monkeypatch.setattr(ragon_log, counter, 0)
    try:
        setup_logging("gate", spec="info", sink=LogFileSink(logs, "gate"), environ=env)
        ragon_log.error("request failed", LogField.error(ValueError("bad maple")))
        ragon_log.error("model loaded", LogField.path(path="/srv/maple"))
        ragon_log.flush()
        ragon_log.sink.close()
    finally:
        ragon_log.component, ragon_log.sink, ragon_log.limit, ragon_log.redactor = before
    lines = [line.split(" ", 1)[1] for line in (logs / "gate.log").read_text().splitlines()]
    return lines


@pytest.mark.parametrize("on", [True, False], ids=["on", "off"])
def test_the_switch_chooses_the_lines(tmp_path, monkeypatch, on):
    """Off, the default: today's lines, byte for byte the ones of the shared vectors."""
    lines = _gate_lines(tmp_path, monkeypatch, on)
    assert lines[0].startswith("gate INFO start version=")
    assert lines[1:] == (
        [
            "gate ERROR request failed error=ValueError error_bytes=9",
            "gate ERROR model loaded path_bytes=10",
        ]
        if on
        else [
            'gate ERROR request failed error=ValueError error_msg="bad maple"',
            "gate ERROR model loaded path=/srv/maple",
        ]
    )


def test_a_drop_an_earlier_test_left_does_not_head_the_gate_log(tmp_path, monkeypatch):
    """The writer is process-wide: its drop counts belong to the test that caused them."""
    monkeypatch.setattr(ragon_log, "io_drops", 2)  # a late write to an earlier test's sink
    lines = _gate_lines(tmp_path, monkeypatch, on=False)
    assert lines[0].startswith("gate INFO start version=")
    assert not any("log lines dropped" in line for line in lines)


def test_the_note_about_suppressed_lines_keeps_its_form():
    for content_free in (False, True):
        stream = io.StringIO()
        writer = _writer(LogStreamSink(stream), spec="info", content_free=content_free)
        for _ in range(50):
            writer.process((EPOCH, 1, "queue is full", ()))
        writer.tick(EPOCH + 1)
        assert re.search(r'log lines suppressed site="queue is full" count=\d+', stream.getvalue())


def _node(home: Path, on: bool) -> Path:
    """A home whose logs hold the sentinels, as they were written before the switch was on."""
    config = home / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text("node-alpha", encoding="utf-8")
    (home / ".ragon").mkdir()
    (home / ".ragon" / "config.toml").write_text(f"[features]\ntelemetry = {str(on).lower()}\n")
    state = home / ".local" / "state" / "dreamference"
    logs = state / "logs"
    old = _writer(LogFileSink(logs, "gate"), content_free=False)
    new = _writer(LogFileSink(logs, "gate"))
    for text in SENTINELS.values():
        for writer in (old, new):
            writer.process((EPOCH, 0, "request failed", LogField.error(ValueError(text))))
    old.sink.close()
    new.sink.close()
    everything = "\n".join(encode(t) for t in SENTINELS.values() for encode in ENCODINGS.values())
    # The raw output of a child, a folder and a file named after the content, and structured files.
    for name in ("app-server.log", "logs/code-index.log", "logs/maple.log", "sequoia/web.log"):
        path = state / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(everything, encoding="utf-8")
    (state / "job.json").write_text(json.dumps({"text": everything}), encoding="utf-8")
    (state / "turns.jsonl").write_text(json.dumps({"text": everything}) + "\n", encoding="utf-8")
    (logs / "gate.2.log.gz").write_bytes(gzip.compress(everything.encode()))
    for name in ("logs_2.sqlite", "logs/old.db"):
        with sqlite3.connect(state / name) as db:
            db.execute("CREATE TABLE logs (body TEXT)")
            db.execute("INSERT INTO logs VALUES (?)", (everything,))
        db.close()
    return state


def _bundle(home: Path, records=()) -> bytes:
    destination = home / "out" / "bundle.tar.gz"
    destination.parent.mkdir()
    SupportBundle.build_for_job(
        destination, expected_node="node-alpha", home=home, content_records=records
    )
    return destination.read_bytes()


def _members(data: bytes) -> dict[str, str]:
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        return {m.name: archive.extractfile(m).read().decode() for m in archive.getmembers()}


@pytest.fixture
def _quiet_probes(monkeypatch):
    monkeypatch.setattr(SupportBundle, "_probe_binary_version", staticmethod(lambda _: "present"))
    monkeypatch.setattr(SupportBundle, "_collect_host_checks", staticmethod(lambda: {"ok": True}))


@pytest.mark.usefixtures("_quiet_probes")
def test_a_support_bundle_holds_no_content(tmp_path):
    _node(tmp_path, on=True)
    data = _bundle(tmp_path)
    assert not _leaks(data)
    gate = _members(data)["logs/state/logs/gate.log"].splitlines()
    assert len(gate) == 4  # the three lines without content, and the count of the others
    assert gate[0].endswith("request failed error=ValueError error_bytes=42")
    assert gate[3].endswith("gate WARN log lines left out reason=content count=3")
    assert "logs/state/app-server.log" in _members(data)


RECORDS = ("1798000000000-00000001", "1798000000001-00000002")


def _debug_records(home: Path) -> None:
    """Two records of `ragon content-debug`, in the Ragon home and in one inside the state folder."""
    lines = [{"ts_ms": 1, "kind": "input", "content": text} for text in SENTINELS.values()]
    lines.append({"ts_ms": 2, "kind": "answer", "content": "password=hunter2secret"})
    for root in (home / ".ragon", home / ".local" / "state" / "dreamference" / "night"):
        store = root / "content-debug"
        store.mkdir(parents=True)
        (store / "on").touch()
        for name in RECORDS:
            (store / f"{name}.jsonl").write_text("".join(json.dumps(line) + "\n" for line in lines))


@pytest.mark.usefixtures("_quiet_probes")
@pytest.mark.parametrize("on", [True, False])
def test_a_bundle_has_no_debug_record_unless_the_user_names_it(tmp_path, on):
    _node(tmp_path, on=on)
    _debug_records(tmp_path)
    data = _bundle(tmp_path)
    names = _members(data)
    assert not any("debug" in name or "1798" in name or "sqlite" in name for name in names)
    assert not on or not _leaks(data)

    (tmp_path / "out" / "bundle.tar.gz").unlink()
    (tmp_path / "out").rmdir()
    data = _bundle(tmp_path, records=RECORDS[:1])
    members = _members(data)
    assert set(members) - set(names) == {f"debug-records/{RECORDS[0]}.jsonl"}
    assert _leaks(data) == set(WORDS)
    assert "hunter2secret" not in members[f"debug-records/{RECORDS[0]}.jsonl"]


@pytest.mark.usefixtures("_quiet_probes")
def test_a_long_debug_record_keeps_its_end(tmp_path):
    _node(tmp_path, on=True)
    _debug_records(tmp_path)
    path = tmp_path / ".ragon" / "content-debug" / f"{RECORDS[0]}.jsonl"
    path.write_text("".join(json.dumps({"n": n, "content": "x" * 1000}) + "\n" for n in range(400)))
    kept = _members(_bundle(tmp_path, records=RECORDS))[f"debug-records/{RECORDS[0]}.jsonl"]
    numbers = [json.loads(line)["n"] for line in kept.splitlines()]
    assert len(kept) <= 256 * 1024
    assert numbers == list(range(400 - len(numbers), 400)) and len(numbers) > 200


@pytest.mark.usefixtures("_quiet_probes")
@pytest.mark.parametrize(
    "name",
    [
        "on",
        "../../elsewhere",
        "HOME/elsewhere",
        "1798000000000-00000009",
        "",
        "1798000000002-00000003",
    ],
)
def test_a_record_that_is_none_writes_no_bundle(tmp_path, monkeypatch, name):
    # Windows has no O_NOFOLLOW, so the open cannot be what refuses a linked record (#1569).
    monkeypatch.delattr(os, "O_NOFOLLOW", raising=False)
    _node(tmp_path, on=True)
    _debug_records(tmp_path)
    secret = tmp_path / "elsewhere.jsonl"
    secret.write_text("the marigold plan\n")
    (tmp_path / ".ragon" / "content-debug" / "1798000000002-00000003.jsonl").symlink_to(secret)
    with pytest.raises(SupportBundleError):
        _bundle(tmp_path, records=(RECORDS[0], name.replace("HOME", str(tmp_path))))
    assert not list((tmp_path / "out").iterdir())


def _symlink(source: Path, link: Path) -> None:
    link.symlink_to(source, target_is_directory=True)


def _junction(source: Path, link: Path) -> None:
    import _winapi

    _winapi.CreateJunction(str(source), str(link))


@pytest.fixture(
    params=[
        _symlink,
        pytest.param(
            _junction, marks=pytest.mark.skipif(sys.platform != "win32", reason="Windows only")
        ),
    ]
)
def link_folder(request) -> Callable[[Path, Path], None]:
    """Links a folder: by a symbolic link, and on Windows also by a junction."""
    return request.param


@pytest.mark.usefixtures("_quiet_probes")
def test_a_linked_content_debug_folder_writes_no_bundle(tmp_path, link_folder):
    """Tracker #2157: `Path.is_symlink` is false for a junction, so its record was packed."""
    _node(tmp_path, on=True)
    _debug_records(tmp_path)
    outside = tmp_path / "outside"
    (tmp_path / ".ragon" / "content-debug").rename(outside)
    link_folder(outside, tmp_path / ".ragon" / "content-debug")
    with pytest.raises(SupportBundleError):
        _bundle(tmp_path, records=RECORDS[:1])
    assert not list((tmp_path / "out").iterdir())


@pytest.mark.usefixtures("_quiet_probes")
def test_a_bundle_has_no_log_from_behind_a_linked_folder(tmp_path, link_folder):
    """Tracker #2157: the log folders are walked, and a link in one of them led outside."""
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "gate.log").write_text("the marigold plan\n")
    _node(tmp_path, on=False)
    state = tmp_path / ".local" / "state" / "dreamference"
    (state / "own").mkdir()
    (state / "own" / "gate.log").write_text("a line of the node\n")
    link_folder(outside, state / "elsewhere")
    cache = tmp_path / ".cache" / "dreamference" / "logs"
    cache.parent.mkdir(parents=True, exist_ok=True)
    link_folder(outside, cache)
    names = _members(_bundle(tmp_path))
    assert "logs/state/own/gate.log" in names
    assert not [name for name in names if "elsewhere" in name or name.startswith("logs/cache/")]


@pytest.mark.usefixtures("_quiet_probes")
def test_a_home_behind_a_link_still_gives_its_records_and_logs(tmp_path, link_folder):
    home = tmp_path / "home"
    home.mkdir()
    _node(home, on=False)
    _debug_records(home)
    link_folder(home, tmp_path / "by-link")
    names = _members(_bundle(tmp_path / "by-link", records=RECORDS[:1]))
    assert f"debug-records/{RECORDS[0]}.jsonl" in names
    assert "logs/state/logs/gate.log" in names


@pytest.mark.usefixtures("_quiet_probes")
def test_ragon_admin_diag_adds_only_the_records_named_to_it(tmp_path, monkeypatch, capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    _node(tmp_path, on=True)
    _debug_records(tmp_path)
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("CODEX_HOME", raising=False)
    diag = tmp_path / ".local" / "state" / "dreamference" / "diag"

    def run(*arguments):
        monkeypatch.setattr(sys, "argv", ["ragon-admin", "diag", *arguments])
        with pytest.raises(SystemExit) as end:
            DreamferenceCLIController.run_cli()
        return end.value.code, capsys.readouterr().out

    code, said = run()
    (plain,) = diag.iterdir()
    assert code == 0 and "Nothing was sent" in said and "the text of the records" not in said
    assert not _leaks(plain.read_bytes())
    assert only_its_user_reads(plain)

    out = tmp_path / "mine.tar.gz"
    code, said = run("--out", str(out), "--content-record", RECORDS[1])
    assert code == 0 and "the text of the records" in said
    assert f"debug-records/{RECORDS[1]}.jsonl" in _members(out.read_bytes())
    # An earlier file is not replaced, and a wrong name writes nothing.
    before = out.read_bytes()
    assert run("--out", str(out))[0] == 1 and out.read_bytes() == before
    other = tmp_path / "other.tar.gz"
    assert run("--out", str(other), "--content-record", "1")[0] == 1 and not other.exists()


def test_the_log_page_shows_no_text_of_an_old_codex_store(tmp_path, monkeypatch):
    """An upgraded node keeps the rows an older version wrote; the page names servers and states."""
    from dreamference.admin.local_reads import AdminLocalReads

    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    everything = " ".join(SENTINELS.values())
    with sqlite3.connect(tmp_path / "logs_2.sqlite") as db:
        db.execute("CREATE TABLE logs (feedback_log_body TEXT)")
        for body in (
            f'Submission sub=Turn {{ text: "{everything}" }}',
            f"serve{{server_name=files cwd={everything}}}: Service initialized as client {everything}",
            "serve{server_name=notes}: MCP server startup failed error=[23 bytes]",
        ):
            db.execute("INSERT INTO logs VALUES (?)", (body,))
    db.close()
    lines = [row["text"] for row in AdminLocalReads._read_mcp_log_lines(50, [])]
    assert lines[0] == "files: Service initialized as client"
    assert len(lines) == 2 and lines[1].startswith("notes: ")
    assert not _leaks("\n".join(lines).encode())


@pytest.mark.usefixtures("_quiet_probes")
def test_with_the_switch_off_the_bundle_is_todays(tmp_path):
    _node(tmp_path, on=False)
    data = _bundle(tmp_path)
    members = _members(data)
    assert "logs/state/job.json" in members and "logs/state/turns.jsonl" in members
    assert 'error_msg="' in members["logs/state/logs/gate.log"]
    assert not any("sqlite" in name or name.endswith((".db", ".gz")) for name in members)
    assert _leaks(data) == set(WORDS)  # the scan reads inside a bundle


@pytest.mark.parametrize("form", ENCODINGS)
@pytest.mark.parametrize("store", ["file", "rotation", "journal", "sqlite", "bundle", "record"])
def test_the_scan_finds_a_leak_in_every_store_and_form(tmp_path, store, form):
    """A deliberately leaky emitter: the same scan that passes above must fail here."""
    leaked = [ENCODINGS[form](text) for text in SENTINELS.values()]
    if store in ("file", "rotation"):
        sink = LogFileSink(tmp_path, "gate", max_bytes=1 if store == "rotation" else 1 << 20)
        for line in (*leaked, "end"):
            sink.write(line)
        sink.close()
        files = _files(tmp_path)
        if store == "rotation":
            files = {name: data for name, data in files.items() if name.endswith(".gz")}
        assert set().union(*map(_leaks, files.values())) == set(WORDS)
        return
    if store == "journal":
        stream = io.StringIO()
        for line in leaked:
            LogStreamSink(stream, journald=True).write(line)
        data = stream.getvalue().encode()
    elif store == "sqlite":
        with sqlite3.connect(tmp_path / "x.sqlite") as db:
            db.execute("CREATE TABLE logs (body TEXT)")
            db.executemany("INSERT INTO logs VALUES (?)", [(line,) for line in leaked])
        db.close()
        data = (tmp_path / "x.sqlite").read_bytes()
    elif store == "bundle":
        archive = SupportBundle._pack_entries(
            [("logs/state/web.log", "\n".join(leaked))], extra_secrets=()
        )
        data = archive
    else:
        data = b"\n".join(json.dumps({"operation": line}).encode() for line in leaked)
    assert _leaks(data) == set(WORDS)


def test_a_log_message_is_a_literal():
    """The one text no type covers: a message is written as it is, so no call site may build one."""
    calls = 0
    for path in sorted((REPO / "dreamference").rglob("*.py")):
        source = path.read_text(encoding="utf-8")
        if "ragon_log" not in source:
            continue
        for node in ast.walk(ast.parse(source)):
            if (
                isinstance(node, ast.Call)
                and isinstance(node.func, ast.Attribute)
                and node.func.attr in ("error", "warn", "info", "debug", "trace")
                and isinstance(node.func.value, ast.Name)
                and node.func.value.id == "ragon_log"
            ):
                calls += 1
                first = node.args[0]
                assert isinstance(first, ast.Constant), f"{path.name}:{node.lineno}"
    assert calls >= 1


def test_a_failing_command_leaves_no_content(tmp_path):
    """A real process with the switch on: its exception's text is in none of its files."""
    (tmp_path / ".ragon").mkdir()
    (tmp_path / ".ragon" / "config.toml").write_text("[features]\ntelemetry = true\n")
    program = (
        "import json, sys\n"
        "from dreamference.config.log_field import LogField\n"
        "from dreamference.config.setup_logging import command_span, setup_logging\n"
        "log = setup_logging('admin')\n"
        "with command_span():\n"
        "    for text in json.load(sys.stdin):\n"
        "        try:\n"
        "            raise ValueError(text)\n"
        "        except ValueError as error:\n"
        "            log.error('command failed', LogField.error(error))\n"
    )
    env = {
        "HOME": str(tmp_path),
        "XDG_STATE_HOME": str(tmp_path / "state"),
        "PATH": "/usr/bin:/bin",
        "PYTHONPATH": str(REPO),
        "RAGON_LOG": "trace",
    }
    ran = subprocess.run(
        [sys.executable, "-c", program],
        input=json.dumps(list(SENTINELS.values())),
        env=env,
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    )
    logs = tmp_path / "state" / "dreamference" / "logs"
    files = _files(logs)
    assert files["admin.log"].count(b"command failed error=ValueError error_bytes=") == 3
    for data in (*files.values(), ran.stderr.encode()):
        assert not _leaks(data)
