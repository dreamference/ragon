"""The packaged Linux app's egress audit for the release build (b-desktop-11).

    xvfb-run -a python .github/scripts/app_egress_ci.py <clean|fetch> <app-binary> <ragon-binary>

Runs `ragon-admin audit egress --app` (`EgressAudit.run(app=True, ...)`) on the packaged Electron
app under `strace`, against the loopback stand-in model server.

- `clean` expects the audit to pass (`exit 0`) with zero non-loopback destinations, zero DNS
  queries, a completed app audit session (`replied`), the loopback model server reached by
  `ragon`, and the audit preview tab loaded (`/seen`).
- `fetch` is the negative control: the packaged app itself is configured in its throwaway home to
  allow `192.0.2.1` (RFC 5737 TEST-NET-1, IP literal) in `previewSites` at `/airgapped off`, and
  the loopback preview page triggers a browser `fetch` to `http://192.0.2.1/audit`. No external
  `curl` or pre-exec network call runs. The audit must fail (`exit 1`) specifically on
  `192.0.2.1:80` originated after `execve` of the packaged app, while still completing the app
  session, loading `/seen`, and reaching the loopback model server.

Exit 0 means the requested mode produced its required evidence; exit 1 means the audit or its
evidence check failed; exit 2 means bad CLI usage.
"""

import contextlib
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Final
from unittest import mock

from dreamference.audit import egress_audit as egress_audit_mod
from dreamference.audit import preview_page as preview_page_mod
from dreamference.audit.egress_audit import EgressAudit
from dreamference.audit.egress_trace import EgressTrace
from dreamference.audit.egress_verdict import FAIL, PASS, EgressVerdict
from dreamference.audit.ide_editor_session import CREATION_SYSCALLS, IdeEditorSession
from dreamference.audit.strace_parser import StraceParser

APP_DATA_ID: Final[str] = "dev.dreamference.ragon"
CLEAN_MODE: Final[str] = "clean"
FETCH_MODE: Final[str] = "fetch"
EXPECTED: Final[dict[str, int]] = {CLEAN_MODE: 0, FETCH_MODE: 1}
EXPECTED_VERDICT: Final[dict[str, str]] = {CLEAN_MODE: PASS, FETCH_MODE: FAIL}
EXPECTED_ARGC: Final[int] = 3
USAGE_EXIT: Final[int] = 2

LOOPBACK: Final[str] = "127.0.0.1"
CONTROL_HOST: Final[str] = "192.0.2.1"
CONTROL_PORT: Final[int] = 80
CONTROL_DESTINATION: Final[str] = f"{CONTROL_HOST}:{CONTROL_PORT}"
EXTERNAL_URL: Final[str] = f"http://{CONTROL_HOST}/audit"
SEEN_CALL: Final[str] = 'fetch("/seen");'
# The control runs at `/airgapped off`, where the app's own `ragon advise --status` may look for a
# paired node on the local network. Only these packets of that process are set aside: the multicast
# question for `_ragon-node._tcp.local`, and the browse library waking its own thread, which is
# proven by the process's own `getsockname` of the socket it sends to.
NODE_STATUS_ARGS: Final[list[str]] = ["advise", "--status"]
NODE_QUESTION: Final[re.Pattern[str]] = re.compile(
    r'sendto\(\d+<UDP(?:v6)?:\[[^>]*\]>, "[\\0-9]*\\v_ragon-node\\4_tcp\\5local\\0\\0\\f\\0\\1", '
    r"\d+, [\w|]+, \{(?:"
    r'sa_family=AF_INET, sin_port=htons\(5353\), sin_addr=inet_addr\("224\.0\.0\.251"\)'
    r"|sa_family=AF_INET6, sin6_port=htons\(5353\), sin6_flowinfo=[^,]*, "
    r'inet_pton\(AF_INET6, "ff02::fb", &sin6_addr\), [^}]*)\}'
)
NODE_WAKE: Final[re.Pattern[str]] = re.compile(
    r'sendto\(\d+<UDP:\[127\.0\.0\.1:\d+\]>, "Command (?:Browse|StopBrowse|Exit)", \d+, [\w|]+, '
    r'\{sa_family=AF_INET, sin_port=htons\((\d+)\), sin_addr=inet_addr\("127\.0\.0\.1"\)\}'
)
OWN_SOCKET: Final[str] = "getsockname"
# The socket's own address is in its label, so a call another thread's line interrupted counts too.
OWN_LOOPBACK_UDP: Final[re.Pattern[str]] = re.compile(
    r"getsockname\(\d+<UDP:\[127\.0\.0\.1:(\d+)\]>, "
)
FORBIDDEN_FETCHERS: Final[frozenset[str]] = frozenset({"curl", "wget", "nc", "ncat"})

STUB: Final[Path] = Path(__file__).with_name("stub_model_server.py")
PORT: Final[str] = os.environ.get("APP_EGRESS_STUB_PORT", "8799")
STUB_READY_ATTEMPTS: Final[int] = 50
STUB_READY_SLEEP_S: Final[float] = 0.2
HTTP_OK: Final[int] = 200


@dataclass(frozen=True)
class AuditRun:
    """Captured outcome and trace evidence from one `EgressAudit.run(app=True)` execution."""

    exit_code: int
    verdict: EgressVerdict
    trace: EgressTrace
    allowed_ports: dict[int, str]
    replied: bool
    preview_loaded: bool
    preview_port: int | None
    model_port: int
    raw_trace: str


def _say(text: str) -> None:
    """Write a status line to stdout."""
    sys.stdout.write(f"{text}\n")


def fetch_launcher_text(app_bin: str) -> str:
    """Build a non-networking launcher that configures preview prefs and execs the packaged app.

    The launcher makes no network calls. It writes `previewSites` in the throwaway `HOME` created
    by `EgressAudit.trace_session`, sets `DREAMFERENCE_RAGON_AIRGAPPED=off`, and replaces its own
    process image with `app_bin` via `os.execv`.

    Args:
        app_bin: Path to the packaged Electron executable.

    Returns:
        Executable Python launcher script text.
    """
    prefs_rel = f".local/share/{APP_DATA_ID}/prefs.json"
    prefs_json = json.dumps({"previewSites": {CONTROL_HOST: "allow"}})
    return (
        f"#!{sys.executable}\n"
        "import os, pathlib, sys\n"
        f"prefs = pathlib.Path(os.environ['HOME'], {prefs_rel!r})\n"
        "prefs.parent.mkdir(parents=True, exist_ok=True)\n"
        f"prefs.write_text({prefs_json!r}, encoding='utf-8')\n"
        "os.environ['DREAMFERENCE_RAGON_AIRGAPPED'] = 'off'\n"
        f"os.execv({app_bin!r}, [{app_bin!r}, *sys.argv[1:]])\n"
    )


def control_preview_html() -> str:
    """Build the loopback preview page HTML that makes the packaged app fetch `EXTERNAL_URL`.

    Uses an IPv4 documentation literal (`192.0.2.1`, RFC 5737 TEST-NET-1) with no hostname or
    WebRTC ICE servers so the packaged app's preview tab produces deterministic TCP connect
    evidence to `CONTROL_DESTINATION` without external DNS queries, then marks `/seen`.

    Returns:
        HTML document served by `PreviewPage` during `fetch` mode.
    """
    return (
        "<!doctype html>\n"
        "<html><head><title>Ragon egress control page</title></head><body>\n"
        "<h1>The egress audit's negative-control page</h1>\n"
        "<script>\n"
        f'fetch({EXTERNAL_URL!r}, {{ mode: "no-cors", signal: AbortSignal.timeout(3000) }})'
        ".catch(() => {});\n"
        f"{SEEN_CALL}\n"
        "</script>\n"
        "</body></html>\n"
    )


@contextlib.contextmanager
def _preview_page_for_mode(mode: str) -> Iterator[None]:
    """Serve the control page only during `fetch` mode; it makes no frames, so none are awaited."""
    if mode != FETCH_MODE:
        yield
        return
    # Process creations and socket names too: they tell whose a packet is (`_without_node_search`).
    syscalls = f"{egress_audit_mod.TRACED_SYSCALLS},{CREATION_SYSCALLS},{OWN_SOCKET}"
    with (
        mock.patch.multiple(preview_page_mod, PAGE=control_preview_html(), FRAMES=()),
        mock.patch.object(egress_audit_mod, "TRACED_SYSCALLS", syscalls),
    ):
        yield


def default_run(mode: str, app_bin: str, ragon_bin: str, port: str = PORT) -> AuditRun:
    """Run `EgressAudit.run(app=True)` and capture its full trace, completion, and preview state.

    Args:
        mode: `clean` or `fetch`.
        app_bin: Path to the packaged Electron executable (or fetch launcher).
        ragon_bin: Path to the `ragon` binary.
        port: Loopback port of the stand-in model server.

    Returns:
        The captured `AuditRun`.
    """
    captured: dict[str, object] = {}
    orig_trace_session = EgressAudit.trace_session
    orig_judge = EgressAudit.judge
    orig_preview_stop = preview_page_mod.PreviewPage.stop

    def record_trace(
        cls: type[EgressAudit],
        traced_ragon: str,
        vllm_host: str,
        prompt: str,
        *rest: str | None,
    ) -> tuple[EgressTrace, bool, str]:
        trace, replied, trace_path = orig_trace_session(traced_ragon, vllm_host, prompt, *rest)
        raw = ""
        if Path(trace_path).is_file():
            raw = Path(trace_path).read_text(encoding="utf-8", errors="replace")
        captured["trace"] = trace
        captured["replied"] = replied
        captured["raw_trace"] = raw
        return trace, replied, trace_path

    def record_judge(
        cls: type[EgressAudit],
        trace: EgressTrace,
        allowed: dict[int, str],
        replied: bool,
        bridge_hosts: tuple[str, ...] = (),
        remote_allowed: frozenset[str] = frozenset(),
    ) -> EgressVerdict:
        verdict = orig_judge(trace, allowed, replied, bridge_hosts, remote_allowed)
        captured["verdict"] = verdict
        captured["allowed"] = dict(allowed)
        return verdict

    def record_preview_stop(page: preview_page_mod.PreviewPage) -> None:
        captured["preview_port"] = page.port
        captured["preview_loaded"] = page.loaded()
        orig_preview_stop(page)

    vllm_host = f"http://{LOOPBACK}:{port}"
    with (
        _preview_page_for_mode(mode),
        mock.patch.object(EgressAudit, "trace_session", classmethod(record_trace)),
        mock.patch.object(EgressAudit, "judge", classmethod(record_judge)),
        mock.patch.object(preview_page_mod.PreviewPage, "stop", record_preview_stop),
    ):
        exit_code = EgressAudit.run(
            app=True, app_bin=app_bin, ragon_bin=ragon_bin, vllm_host=vllm_host
        )

    verdict = captured.get("verdict")
    trace = captured.get("trace")
    allowed = captured.get("allowed")
    preview_port = captured.get("preview_port")
    return AuditRun(
        exit_code=exit_code,
        verdict=verdict if isinstance(verdict, EgressVerdict) else EgressVerdict("trace failed"),
        trace=trace if isinstance(trace, EgressTrace) else EgressTrace(),
        allowed_ports=allowed if isinstance(allowed, dict) else {},
        replied=bool(captured.get("replied", False)),
        preview_loaded=bool(captured.get("preview_loaded", False)),
        preview_port=preview_port if isinstance(preview_port, int) else None,
        model_port=int(port),
        raw_trace=str(captured.get("raw_trace", "")),
    )


def _has_loopback_port(destinations: dict[str, int], port: int | None) -> bool:
    """Return True when `destinations` records at least one loopback connection to `port`."""
    if port is None:
        return False
    for target in destinations:
        address, _, raw_port = target.rpartition(":")
        if StraceParser.is_loopback(address.strip("[]")) and int(raw_port) == port:
            return True
    return False


def _unexpected_destinations(
    destinations: dict[str, int], allowed_ports: dict[int, str], exempt: frozenset[str]
) -> list[str]:
    """Return sorted destinations that are neither exempt nor allowlisted loopback ports."""
    unexpected: list[str] = []
    for target in sorted(destinations):
        if target in exempt:
            continue
        address, _, raw_port = target.rpartition(":")
        if not StraceParser.is_loopback(address.strip("[]")) or int(raw_port) not in allowed_ports:
            unexpected.append(target)
    return unexpected


def _node_search_threads(raw_trace: str, ragon_bin: str) -> dict[str, tuple[str, int]]:
    """Find the threads of each `ragon advise --status` process, without its child processes.

    Args:
        raw_trace: The strace output of the whole session, process creations included.
        ragon_bin: Path to the bundled `ragon`.

    Returns:
        Thread id to its process id and the trace line that started the command. An id the system
        used twice, or a process that ran another program later, cannot be placed and is left out.
    """
    created, reused = IdeEditorSession.creations(raw_trace)
    runs: dict[str, list[tuple[int, bool]]] = {}
    for _, end, tid, path, argv, _ in IdeEditorSession.exec_records(raw_trace):
        status = path == ragon_bin and argv[1:] == NODE_STATUS_ARGS
        runs.setdefault(tid, []).append((end, status))
    threads: dict[str, tuple[str, int]] = {}
    for root, started in runs.items():
        end, status = started[-1]
        if not status or root in reused:
            continue
        for tid in IdeEditorSession.scope(root, created) - reused:
            if IdeEditorSession.process_of(tid, created) == root:
                threads[tid] = (root, end)
    return threads


def _without_node_search(raw_trace: str, ragon_bin: str) -> str:
    """Drop the node search of the bundled `ragon advise --status` from a trace, and nothing else.

    Args:
        raw_trace: The strace output of the whole session, process creations included.
        ragon_bin: Path to the bundled `ragon`.

    Returns:
        The trace without the search packets that command's own threads sent.
    """
    threads = _node_search_threads(raw_trace, ragon_bin)
    lines = raw_trace.splitlines(keepends=True)
    owners: dict[str, set[str | None]] = {}
    for line in lines:
        own = OWN_LOOPBACK_UDP.search(line)
        if own:
            root, _ = threads.get(IdeEditorSession.thread_of(line) or "", (None, 0))
            owners.setdefault(own.group(1), set()).add(root)
    kept: list[str] = []
    for index, line in enumerate(lines):
        root, started = threads.get(IdeEditorSession.thread_of(line) or "", (None, 0))
        wake = NODE_WAKE.search(line)
        search = NODE_QUESTION.search(line) or (wake and owners.get(wake.group(1)) == {root})
        if root is None or index <= started or not search:
            kept.append(line)
    return "".join(kept)


def _find_app_exec_index(lines: list[str], app_bin: str) -> int | None:
    """Return the first trace line index executing `app_bin` (or its resolved path)."""
    candidates = {f'execve("{app_bin}"', f'execve("{Path(app_bin).resolve()}"'}
    for index, line in enumerate(lines):
        if any(token in line for token in candidates):
            return index
    return None


def _app_lineage_problems(raw_trace: str, app_bin: str, mode: str) -> list[str]:
    """Verify no network traffic happened before `app_bin` started, and `app_bin` made the fetch."""
    lines = raw_trace.splitlines(keepends=True)
    start = _find_app_exec_index(lines, app_bin)
    if start is None:
        return [f"raw trace never recorded execve of {app_bin}"]
    before = StraceParser.parse("".join(lines[:start]))
    after = StraceParser.parse("".join(lines[start:]))
    problems: list[str] = []
    if before.destinations or before.dns_names or before.dns_servers or before.local_resolvers:
        problems.append("network activity occurred before the packaged app executable started")
    if Path(app_bin).name not in after.processes:
        problems.append(f"execve of {Path(app_bin).name} did not succeed in the trace")
    if mode == FETCH_MODE and CONTROL_DESTINATION not in after.destinations:
        problems.append(
            f"control destination {CONTROL_DESTINATION} was not produced after {Path(app_bin).name} started"
        )
    return problems


def _session_problems(outcome: AuditRun, app_bin: str, ragon_bin: str) -> list[str]:
    """Check session-completion and process evidence required in both `clean` and `fetch` modes."""
    problems: list[str] = []
    if not outcome.replied:
        problems.append("packaged app audit session did not finish cleanly (replied is False)")
    if not outcome.preview_loaded:
        problems.append("preview tab did not load and execute the audit preview page (/seen)")
    for binary in (app_bin, ragon_bin):
        name = Path(binary).name
        if name not in outcome.trace.processes:
            problems.append(f"traced session never executed {name}")
    forbidden = sorted(FORBIDDEN_FETCHERS.intersection(outcome.trace.processes))
    if forbidden:
        problems.append(f"external network helper ran in trace: {', '.join(forbidden)}")
    if not _has_loopback_port(outcome.trace.destinations, outcome.model_port):
        problems.append(
            f"session never connected to the loopback model server on port {outcome.model_port}"
        )
    if not _has_loopback_port(outcome.trace.destinations, outcome.preview_port):
        problems.append("session never connected to the loopback audit preview page")
    if (
        outcome.trace.dns_names
        or outcome.trace.dns_servers
        or outcome.trace.local_resolvers
        or outcome.trace.networked_git
    ):
        problems.append("unexpected DNS lookup or networked git command in traced session")
    return problems


def verify_outcome(mode: str, outcome: AuditRun, app_bin: str, ragon_bin: str) -> list[str]:
    """Return every reason `outcome` fails to prove `mode`, or an empty list when proven.

    Args:
        mode: `clean` or `fetch`.
        outcome: Captured result from running the audit.
        app_bin: Path to the real packaged Electron executable.
        ragon_bin: Path to the `ragon` binary.

    Returns:
        Human-readable failure reasons; empty when all assertions hold.
    """
    problems: list[str] = []
    if outcome.exit_code != EXPECTED[mode]:
        problems.append(f"exit {outcome.exit_code}, expected {EXPECTED[mode]}")
    if outcome.verdict.status != EXPECTED_VERDICT[mode]:
        problems.append(f"verdict {outcome.verdict.status!r}, expected {EXPECTED_VERDICT[mode]!r}")
    problems.extend(_session_problems(outcome, app_bin, ragon_bin))
    problems.extend(_app_lineage_problems(outcome.raw_trace, app_bin, mode))
    if mode == CLEAN_MODE:
        if outcome.verdict.problems:
            problems.append(f"unexpected verdict problems: {outcome.verdict.problems}")
        unexpected = _unexpected_destinations(
            outcome.trace.destinations, outcome.allowed_ports, frozenset()
        )
        if unexpected:
            problems.append(f"unexpected destinations in clean run: {', '.join(unexpected)}")
        return problems

    rest = StraceParser.parse(_without_node_search(outcome.raw_trace, ragon_bin))
    count = outcome.trace.destinations.get(CONTROL_DESTINATION, 0)
    if count < 1:
        problems.append(f"missing control destination {CONTROL_DESTINATION} in trace")
    else:
        expected_finding = f"connected to {CONTROL_DESTINATION} ({count}x): not on this machine"
        if expected_finding not in outcome.verdict.problems:
            problems.append(f"verdict problems {outcome.verdict.problems!r} lack the control's own")
        judged = EgressAudit.judge(rest, outcome.allowed_ports, outcome.replied).problems
        if judged != [expected_finding]:
            problems.append(f"verdict problems {judged!r} != [{expected_finding!r}]")
    unexpected = _unexpected_destinations(
        rest.destinations, outcome.allowed_ports, frozenset({CONTROL_DESTINATION})
    )
    if unexpected:
        problems.append(f"unexpected extra destinations in fetch control: {', '.join(unexpected)}")
    return problems


def main(
    argv: list[str],
    run: Callable[[str, str, str], AuditRun] = default_run,
) -> int:
    """Run the `clean` or `fetch` packaged-app egress gate and check its trace evidence.

    Args:
        argv: Command-line arguments (`[mode, app_bin, ragon_bin]`).
        run: Audit runner returning an `AuditRun` (defaults to `default_run`).

    Returns:
        0 when the mode passes all checks, 1 on any audit or evidence failure, 2 on bad usage.
    """
    if len(argv) != EXPECTED_ARGC or argv[0] not in EXPECTED:
        _say(__doc__ or "")
        return USAGE_EXIT
    mode, app_bin, ragon_bin = argv
    target = app_bin
    with tempfile.TemporaryDirectory(prefix="app-egress-ci-") as folder:
        if mode == FETCH_MODE:
            launcher = Path(folder, "ragon-app-fetch-control")
            launcher.write_text(fetch_launcher_text(app_bin), encoding="utf-8")
            launcher.chmod(launcher.stat().st_mode | stat.S_IXUSR)
            target = str(launcher)
        outcome = run(mode, target, ragon_bin)
    reasons = verify_outcome(mode, outcome, app_bin, ragon_bin)
    if reasons:
        _say(f"app egress audit ({mode}) failed: {'; '.join(reasons)}")
        return 1
    _say(f"app egress audit ({mode}): exit {outcome.exit_code}, verified")
    return 0


def _stub_ready_once(url: str) -> bool:
    """Return True if a single `GET /v1/models` probe answers HTTP 200."""
    try:
        with urllib.request.urlopen(url, timeout=1) as response:
            return response.status == HTTP_OK
    except (OSError, urllib.error.URLError):
        return False


def wait_for_stub(port: str) -> bool:
    """Wait until the stand-in model server answers `GET /v1/models` on loopback.

    Args:
        port: Loopback port string.

    Returns:
        True once the stub answered HTTP 200, False after exhausting retries.
    """
    url = f"http://{LOOPBACK}:{port}/v1/models"
    for _ in range(STUB_READY_ATTEMPTS):
        if _stub_ready_once(url):
            return True
        time.sleep(STUB_READY_SLEEP_S)
    return False


if __name__ == "__main__":
    server = subprocess.Popen([sys.executable, str(STUB), PORT])
    try:
        if not wait_for_stub(PORT):
            _say(f"stand-in model server on {LOOPBACK}:{PORT} did not become ready")
            sys.exit(1)
        sys.exit(main(sys.argv[1:]))
    finally:
        server.terminate()
        server.wait(timeout=10)
