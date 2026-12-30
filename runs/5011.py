"""Check request spans through the candidate's native launchers and disk writer."""

import json
import platform
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path

import span_desktop
import span_linux
import span_metal_error
from native_candidate import Blocked, candidate, git, need, run


def existing_writer(directory, port, model):
    """Complete one request and disconnect after the first real streamed token."""
    seen = {row["span_id"] for row in span_linux.records(directory)}
    for stream in (False, True):
        conn = HTTPConnection("127.0.0.1", port, timeout=120)
        try:
            request = {
                "model": model,
                "stream": stream,
                "max_tokens": 1024 if stream else 16,
                "messages": [
                    {
                        "role": "user",
                        "content": (
                            "List the numbers from one to one thousand, one per line."
                            if stream
                            else "Reply with OK."
                        ),
                    }
                ],
            }
            conn.request(
                "POST",
                "/v1/chat/completions",
                json.dumps(request),
                {"Content-Type": "application/json"},
            )
            with conn.getresponse() as response:
                if response.status != 200:
                    raise ValueError("the existing Spark engine refused a probe request")
                if stream:
                    for line in response:
                        if line.startswith(b"data: {"):
                            choices = json.loads(line[6:]).get("choices", [])
                            if choices and choices[0].get("delta", {}).get("content"):
                                break
                    else:
                        raise ValueError("no content arrived before disconnect")
                elif not json.load(response).get("choices"):
                    raise ValueError("the completed probe returned no choice")
        finally:
            conn.close()
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        fresh = [row for row in span_linux.records(directory) if row["span_id"] not in seen]
        if len(fresh) >= 2:
            check_existing(fresh)
            print("PASS existing Spark writer stored a completion and a cancellation")
            return
        time.sleep(0.1)
    raise ValueError("the existing writer did not persist both new spans")


def check_existing(rows):
    """Validate identities, producer, terminal outcomes and exact count."""
    span_linux.require(
        sorted((row["outcome"], row.get("error_kind") or "") for row in rows)
        == [("cancelled", ""), ("ok", "")],
        "expected exactly one completion and one cancellation",
    )
    span_linux.require(len({row["span_id"] for row in rows}) == 2, "repeated span ID")
    span_linux.require(all(row["component"] == "engine" for row in rows), "wrong producer")


def check():
    """Choose the matrix leg that matches the booking's native platform."""
    target = need("RUN_PLATFORM")
    system = platform.system()
    if (target, system) not in {
        ("mac", "Darwin"),
        ("windows", "Windows"),
        ("spark", "Linux"),
        ("linux", "Linux"),
    }:
        raise Blocked("book the named native platform")
    root, _, pin = candidate()
    need("RAGON_NATIVE_BOOKING")
    with tempfile.TemporaryDirectory(prefix="s5011-") as directory:
        work = Path(directory)
        if system == "Linux":
            engine = Path(need("RAGON_5011_ENGINE")).resolve()
            if git(engine, "rev-parse", "HEAD") != pin:
                raise ValueError("the engine checkout does not match the candidate pin")
            if target == "spark":
                traces = Path(need("RAGON_5011_WRITER")).resolve()
                if not (traces / "engine.sock").is_socket():
                    raise Blocked("stage the real Spark telemetry writer")
                existing_writer(traces, int(need("RAGON_5011_PORT")), need("RAGON_5011_MODEL_ID"))
            span_linux.main(
                [
                    "--product",
                    str(root),
                    "--engine",
                    str(engine),
                    "--monitor",
                    need("RAGON_5011_MONITOR"),
                    "--monitor-sha256",
                    need("RAGON_5011_MONITOR_SHA256"),
                    "--output",
                    str(work / "launch"),
                    "--image",
                    need("RAGON_5011_IMAGE"),
                    "--backend",
                    "gb10" if target == "spark" else "hip",
                ]
            )
        else:
            span_desktop.main(
                [
                    "--product",
                    str(root),
                    "--launcher",
                    need("RAGON_5011_LAUNCHER"),
                    "--launcher-sha256",
                    need("RAGON_5011_LAUNCHER_SHA256"),
                    "--binary",
                    need("RAGON_5011_BINARY"),
                    "--model",
                    need("RAGON_5011_MODEL"),
                    "--draft",
                    need("RAGON_5011_DRAFT"),
                    "--sparse",
                    need("RAGON_5011_SPARSE"),
                    "--output",
                    str(work / "launch"),
                ]
            )
            if target == "mac":
                engine = Path(need("RAGON_5011_ENGINE")).resolve()
                metal = Path(need("RAGON_5011_METAL_TEST")).resolve()
                if git(engine, "rev-parse", "HEAD") != pin or git(
                    engine, "status", "--porcelain", "--untracked-files=no"
                ):
                    raise ValueError(
                        "the clean Metal fixture source must match the candidate engine"
                    )
                if span_linux.sha(metal) != need("RAGON_5011_METAL_TEST_SHA256"):
                    raise ValueError("the prebuilt Metal fixture differs from its build receipt")
                span_metal_error.execute(metal, engine, work / "metal-error")
                print("PASS Metal streamed visible text before error/internal")


if __name__ == "__main__":
    raise SystemExit(run(5011, "model,gpu", check))
