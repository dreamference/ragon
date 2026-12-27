"""The telemetry store end to end, read back by the stock OpenTelemetry Collector (tracker #4850).

Usage: 4850_prototype.py PROGRAM COLLECTOR OUT

PROGRAM is ragon-node-monitor. 1,000 spans and 1,000 events with known ids go through its private
sockets into files, the Collector's OTLP JSON file receiver reads those, and what it writes has to be
exactly what was sent. The same files with one damaged line have to fail that comparison. The messages
are made here and not by Ragon's encoder. The measurements go to OUT/result.json. Exit 0 or 1.
"""

import json
import os
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from pathlib import Path
from typing import Any

RECORDS = 1000
START = 1_790_000_000_000_000_000
SPANS = (("web", "web.turn"), ("gate", "gate.route"), ("launcher", "tool.call"))
EVENTS = (("app", "desktop.send"), ("gate", "gate.request"), ("engine", "engine.request"))
OUTCOMES = {"ok": {"code": 1}, "error": {"code": 2}, "cancelled": {}, "timeout": {"code": 2}}
LEVELS = {"INFO": 9, "WARN": 13, "ERROR": 17}
CONFIG = """
receivers:
  otlp_json_file/traces: {{include: ["{files}/traces-*.jsonl"], start_at: beginning, include_file_name: false}}
  otlp_json_file/logs: {{include: ["{files}/logs-*.jsonl"], start_at: beginning, include_file_name: false}}
exporters:
  file/traces: {{path: "{out}/traces.json"}}
  file/logs: {{path: "{out}/logs.json"}}
service:
  telemetry: {{metrics: {{level: none}}, logs: {{level: warn}}}}
  pipelines:
    traces: {{receivers: [otlp_json_file/traces], exporters: [file/traces]}}
    logs: {{receivers: [otlp_json_file/logs], exporters: [file/logs]}}
"""


def attribute(key: str, value: Any) -> dict[str, Any]:
    """One attribute; a 64-bit integer is text."""
    kind = {bool: "boolValue", str: "stringValue"}.get(type(value), "intValue")
    return {"key": f"ragon.{key}", "value": {kind: str(value) if kind == "intValue" else value}}


def message(signal_name: str, component: str, record: dict[str, Any]) -> bytes:
    """One record in the envelope of a sender."""
    outer, scopes, inner = {
        "traces": ("resourceSpans", "scopeSpans", "spans"),
        "logs": ("resourceLogs", "scopeLogs", "logRecords"),
    }[signal_name]
    service = {"key": "service.name", "value": {"stringValue": "ragon"}}
    scope = {"scope": {"name": f"ragon.{component}", "version": "1"}, inner: [record]}
    whole = {outer: [{"resource": {"attributes": [service]}, scopes: [scope]}]}
    return json.dumps(whole, separators=(",", ":")).encode()


def span(number: int) -> tuple[str, bytes]:
    """The component and the message of span `number`."""
    component, name = SPANS[number % len(SPANS)]
    outcome = list(OUTCOMES)[number % len(OUTCOMES)]
    attributes = [attribute("outcome", outcome)]
    if outcome == "timeout":
        attributes.append(attribute("error_kind", "unavailable"))
    if number % 5 == 0:
        attributes += [attribute("bytes", 2**63 - 1 - number), attribute("attempt", number + 1)]
    if number % 2:
        attributes.append(attribute("exportable", True))
    record = {
        "traceId": f"{number + 1:032x}",
        "spanId": f"{number + 1:016x}",
        "name": name,
        "kind": 1,
        "startTimeUnixNano": str(START + number),
        "endTimeUnixNano": str(START + number * 1000),
        "attributes": attributes,
        "status": OUTCOMES[outcome],
    }
    if number % 3 == 0:
        record["parentSpanId"] = f"{number + 5000:016x}"
    return component, message("traces", component, record)


def event(number: int) -> tuple[str, bytes]:
    """The component and the message of event `number`."""
    component, name = EVENTS[number % len(EVENTS)]
    level = list(LEVELS)[number % len(LEVELS)]
    attributes = [attribute("operation", name), attribute("count", number)]
    if number % 2:
        attributes.append(attribute("duration_ns", number * 7))
    record = {
        "timeUnixNano": str(START + number),
        "severityNumber": LEVELS[level],
        "severityText": level,
        "body": {"stringValue": name},
        "attributes": attributes,
        "traceId": f"{number + 100_001:032x}",
        "spanId": f"{number + 100_001:016x}",
    }
    return component, message("logs", component, record)


def seen(lines: list[bytes]) -> Counter[str]:
    """Every record of some OTLP lines with its scope, its attributes in one order; a line that is no JSON has none."""
    out: Counter[str] = Counter()
    for line in lines:
        try:
            value = json.loads(line)
        except ValueError:
            continue
        for resources, scopes, inner in (
            ("resourceSpans", "scopeSpans", "spans"),
            ("resourceLogs", "scopeLogs", "logRecords"),
        ):
            for resource in value.get(resources, []):
                for scope in resource[scopes]:
                    for record in scope[inner]:
                        record["attributes"] = sorted(record["attributes"], key=lambda a: a["key"])
                        whole = [resource["resource"], scope["scope"], record]
                        out[json.dumps(whole, sort_keys=True)] += 1
    return out


def memory(pid: int, key: str) -> int:
    """`key` of the process's status in KiB: VmRSS now, VmHWM at its highest."""
    for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
        if line.startswith(f"{key}:"):
            return int(line.split()[1])
    raise ValueError(key)


def network(pid: int) -> list[str]:
    """The TCP and UDP sockets the process holds."""
    held = set()
    for link in Path(f"/proc/{pid}/fd").iterdir():
        try:
            held.add(os.readlink(link))
        except FileNotFoundError:
            continue
    found = []
    for table in ("tcp", "tcp6", "udp", "udp6"):
        for line in Path(f"/proc/net/{table}").read_text(encoding="utf-8").splitlines()[1:]:
            if f"socket:[{line.split()[9]}]" in held:
                found.append(f"{table} {line.split()[1]}")
    return found


class Store:
    """One store process. A thread keeps every line that it tells its owner."""

    def __init__(self, program: str, folder: Path) -> None:
        self.folder = folder
        self.process = subprocess.Popen(
            [program, "telemetry-store", "--dir", str(folder)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        assert self.process.stdout is not None
        assert self.process.stdout.readline() == b"ready\n", "the store did not start"
        self.told: list[bytes] = []
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self) -> None:
        assert self.process.stdout is not None
        self.told.extend(self.process.stdout)

    def send(self, messages: list[tuple[str, bytes]]) -> None:
        """Sends the messages in their order, on one connection for each component."""
        wires: dict[str, socket.socket] = {}
        for component, payload in messages:
            if component not in wires:
                wires[component] = socket.socket(socket.AF_UNIX)
                wires[component].connect(str(self.folder / f"{component}.sock"))
            wires[component].sendall(struct.pack(">I", len(payload)) + payload)
        for wire in wires.values():
            wire.close()

    def stop(self) -> str:
        """Lets go of the leash and gives back what it said on its standard error, and what it dropped."""
        assert self.process.stdin is not None and self.process.stderr is not None
        self.process.stdin.close()
        said = self.process.stderr.read().decode()
        assert self.process.wait(20) == 0, said
        dropped = json.loads((self.folder / "counters.json").read_bytes())["dropped"]
        return said + (json.dumps(dropped) if dropped else "")

    def lines(self) -> list[bytes]:
        """Every line in its files."""
        files = sorted((self.folder / "otlp").iterdir())
        return [line for file in files for line in file.read_bytes().splitlines()]


def collect(collector: str, files: Path, out: Path, wanted: int) -> tuple[Counter[str], list[str]]:
    """What the Collector makes of the files, and the network sockets it held."""
    out.mkdir(parents=True)
    (out / "config.yaml").write_text(CONFIG.format(files=files, out=out), encoding="utf-8")
    results = [out / "traces.json", out / "logs.json"]

    def read() -> Counter[str]:
        return seen([line for f in results if f.exists() for line in f.read_bytes().splitlines()])

    with (out / "collector.log").open("wb") as log:
        command = [collector, "--config", str(out / "config.yaml")]
        process = subprocess.Popen(command, stdout=log, stderr=log)
        try:
            end = time.monotonic() + 40
            while time.monotonic() < end and process.poll() is None:
                if read().total() >= wanted:
                    break
                time.sleep(0.2)
            time.sleep(1)  # one more poll of the files: a record that comes twice is a fault too
            sockets = network(process.pid) if process.poll() is None else ["it did not run"]
        finally:
            process.send_signal(signal.SIGTERM)
            process.wait(20)
    return read(), sockets


def damage(files: Path) -> int:
    """Takes one byte out of the middle line of the spans. Gives back how many records it held."""
    file = min(files.glob("traces-*.jsonl"))
    lines = file.read_bytes().splitlines(keepends=True)
    at = len(lines) // 2
    held = seen([lines[at]]).total()
    lines[at] = lines[at].replace(b'"name":', b'"name"', 1)
    file.write_bytes(b"".join(lines))
    return held


def sizes(program: str, folder: Path) -> dict[str, float]:
    """Bytes of a stored record with its share of the line: alone, and in a batch of 64 of its kind."""
    out: dict[str, float] = {}
    store = Store(program, folder)

    def stored(messages: list[tuple[str, bytes]]) -> int:
        """The bytes of the one line that these messages become."""
        known = len(store.told)
        store.send(messages)
        end = time.monotonic() + 10
        while len(store.told) == known and time.monotonic() < end:
            time.sleep(0.005)
        assert seen(store.told[known:]).total() == len(messages) and len(store.told) == known + 1
        return len(store.told[known])

    for kind, make in (("span", span), ("event", event)):
        messages = [make(n) for n in range(192)]
        # A record alone is stored as it was sent, and its newline: so it need not be done 192 times.
        assert stored(messages[:1]) == len(messages[0][1]) + 1
        out[f"{kind}_alone"] = round(sum(len(m[1]) + 1 for m in messages) / 192, 1)
        out[f"{kind}_in_64"] = round(
            sum(stored(messages[n : n + 64]) for n in (0, 64, 128)) / 192, 1
        )
    store.stop()
    return out


def load(program: str, folder: Path) -> dict[str, Any]:
    """The highest resident memory while 24 connections send as fast as they can for 8 seconds."""
    store = Store(program, folder)
    end = time.monotonic() + 8
    sent = Counter[int]()

    def flood(number: int) -> None:
        messages = [(span if number % 2 else event)(number + 6 * n) for n in range(200)]
        messages = [m for m in messages if m[0] == messages[0][0]]
        while time.monotonic() < end:
            try:
                store.send(messages)
            except OSError:  # refused: the connections before this one are not all closed yet
                continue
            sent[number] += len(messages)

    threads = [threading.Thread(target=flood, args=(n,)) for n in range(24)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    highest = memory(store.process.pid, "VmHWM")
    said = store.stop()
    stored = seen(store.lines()).total()
    return {
        "load_kib": highest,
        "load_sent": sent.total(),
        "load_stored": stored,
        "load_said": said.strip(),
    }


def main() -> int:
    """Runs the proof and the measurements."""
    program, collector, kept = sys.argv[1], sys.argv[2], Path(sys.argv[3])
    result: dict[str, Any] = {}
    with tempfile.TemporaryDirectory(prefix="ragon-4850-") as name:
        work = Path(name)
        store = Store(program, work / "store")
        time.sleep(1)
        result["idle_kib"] = memory(store.process.pid, "VmRSS")
        messages = [make(n) for n in range(RECORDS) for make in (span, event)]
        sent = seen([payload for _, payload in messages])
        assert sent.total() == len(sent) == 2 * RECORDS
        store.send(messages)
        end = time.monotonic() + 20
        while seen(store.lines()).total() < len(sent) and time.monotonic() < end:
            time.sleep(0.2)
        result["store_network"] = network(store.process.pid)
        result["after_2000_kib"] = memory(store.process.pid, "VmHWM")
        result["store_said"] = store.stop()
        result["files_hold_what_was_sent"] = seen(store.lines()) == sent
        files = store.folder / "otlp"
        bad = work / "damaged"
        shutil.copytree(files, bad)
        held = damage(bad)
        clean, sockets = collect(collector, files, work / "clean-out", len(sent))
        broken, _ = collect(collector, bad, work / "damaged-out", len(sent) - held)
        result["collector_network"] = sockets
        result["collector_records"] = clean.total()
        result["collector_gave_back_exactly_what_was_sent"] = clean == sent
        result["damaged_line_held"] = held
        result["damaged_records"] = broken.total()
        result["damaged_line_fails_the_comparison"] = broken != sent
        result["damaged_line_costs_its_own_records_only"] = (
            held > 0 and broken <= sent and broken.total() == len(sent) - held
        )
        result["bytes_per_record"] = sizes(program, work / "sizes")
        result |= load(program, work / "load")
        kept.mkdir(parents=True, exist_ok=True)
        for folder in ("store/otlp", "damaged", "clean-out", "damaged-out"):
            shutil.copytree(work / folder, kept / folder.replace("/", "-"), dirs_exist_ok=True)
    checks = {k: v for k, v in result.items() if isinstance(v, bool)}
    checks["no_network"] = result["store_network"] == result["collector_network"] == []
    checks["nothing_dropped"] = result["store_said"] == ""
    result["passed"] = all(checks.values())
    text = json.dumps(result, indent=1)
    (kept / "result.json").write_text(text + "\n", encoding="utf-8")
    print(text)
    for check, held_true in checks.items():
        print("ok  " if held_true else "FAIL", check)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
