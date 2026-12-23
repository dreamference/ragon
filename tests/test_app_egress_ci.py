"""The release build's packaged-app egress step (.github/scripts/app_egress_ci.py, b-desktop-11)."""

import importlib.util
import json
import os
import stat
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Self

import pytest

from dreamference.audit.egress_audit import EgressAudit

ROOT = Path(__file__).resolve().parents[1]


def _load_ci() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "app_egress_ci", ROOT / ".github/scripts/app_egress_ci.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


CI = _load_ci()


class _LoopbackModelStub:
    """Disposable loopback `/v1/models` stand-in so fixtures never leave the test process."""

    def __init__(self) -> None:
        body = json.dumps(
            {"object": "list", "data": [{"id": "stub-model", "max_model_len": 32768}]}
        ).encode("utf-8")

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                if self.path.rstrip("/") == "/v1/models":
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, *args: object) -> None:
                return

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def port(self) -> str:
        return str(self._server.server_address[1])

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()


def _write_executable(path: Path, content: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


def _install_packaged_app_fixture(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[Path, Path]:
    """Create disposable stand-in `strace`, packaged `Ragon`, and bundled `ragon` executables.

    The stand-in `strace` actually runs the target command (`app_bin` or the fetch launcher),
    records `execve` and socket lines in Linux `strace -f` syntax, and lets `EgressAudit.run`,
    `PreviewPage`, `StraceParser.parse`, and `EgressAudit.judge` execute end to end.
    The stand-in `Ragon` enforces the real app's preview gate: external `fetch("http://...")` calls
    in the loaded preview HTML only connect when `ragon airgapped --json` resolves `"off"` AND
    `$HOME/.local/share/dev.dreamference.ragon/prefs.json` allows that host in `previewSites`.
    """
    strace_bin = _write_executable(
        tmp_path / "bin" / "strace",
        f"""#!{os.sys.executable}
import os, subprocess, sys
args = sys.argv[1:]
out_idx = args.index("-o") + 1
trace_file = args[out_idx]
cmd = args[out_idx + 1:]
open(trace_file, "w", encoding="utf-8").close()
env = dict(os.environ, FAKE_STRACE_OUT=trace_file)
proc = subprocess.run(cmd, env=env)
sys.exit(proc.returncode)
""",
    )
    ragon_bin = _write_executable(
        tmp_path / "deb" / "usr" / "lib" / "ragon" / "resources" / "ragon",
        f"""#!{os.sys.executable}
import json, os, sys, urllib.parse, urllib.request

trace_out = os.environ.get("FAKE_STRACE_OUT")
def emit(line: str) -> None:
    if trace_out:
        with open(trace_out, "a", encoding="utf-8") as handle:
            handle.write(line + "\\n")

pid = os.getpid()
emit(f'{{pid}} execve({{json.dumps(sys.argv[0])}}, {{json.dumps(sys.argv)}}, 0x0 /* vars */) = 0')
if "airgapped" in sys.argv:
    level = os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED", "off")
    if level not in ("on", "off"):
        level = "off"
    sys.stdout.write(json.dumps({{"level": level, "source": "DREAMFERENCE_RAGON_AIRGAPPED"}}) + "\\n")
    sys.exit(0)

if "advise" in sys.argv or os.environ.get("FAKE_SEARCH_BY") in sys.argv:
    # As the real one: a multicast search for nodes at `off`, none at `on`.
    if os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED") == "off" or os.environ.get("FAKE_SEARCH_AT_ON"):
        service = os.environ.get("FAKE_SEARCH_SERVICE", r"\\v_ragon-node\\4_tcp\\5local")
        question = r"\\0\\0\\0\\0\\0\\1\\0\\0\\0\\0\\0\\0" + service + r"\\0\\0\\f\\0\\1"
        address = os.environ.get("FAKE_SEARCH_ADDRESS", "224.0.0.251")
        wake = os.environ.get("FAKE_WAKE", "Command Browse")
        port = os.environ.get("FAKE_SEARCH_PORT", "5353")
        wake_port = os.environ.get("FAKE_WAKE_PORT", "48224")
        # The browse library asks from a thread of its own, and wakes it over a loopback socket it owns.
        tid = pid + 10_000_000
        flags = os.environ.get("FAKE_SEARCH_CLONE", "CLONE_VM|CLONE_FS|CLONE_SIGHAND|CLONE_THREAD")
        emit(
            f'{{pid}} getsockname(22<UDP:[127.0.0.1:48224]>, {{{{sa_family=AF_INET, sin_port=htons(48224), '
            f'sin_addr=inet_addr("127.0.0.1")}}}}, [128 => 16]) = 0'
        )
        emit(f'{{pid}} clone3({{{{flags={{flags}}, exit_signal=0}}}}, 88) = {{tid}}')
        emit(
            f'{{pid}} sendto(23<UDP:[127.0.0.1:40329]>, "{{wake}}", 14, MSG_NOSIGNAL, '
            f'{{{{sa_family=AF_INET, sin_port=htons({{wake_port}}), sin_addr=inet_addr("127.0.0.1")}}}}, 16) = 14'
        )
        emit(
            f'{{tid}} sendto(23<UDP:[0.0.0.0:5353]>, "{{question}}", 40, 0, '
            f'{{{{sa_family=AF_INET, sin_port=htons({{port}}), sin_addr=inet_addr("{{address}}")}}}}, 16) = 40'
        )
        emit(
            f'{{tid}} sendto(25<UDPv6:[[::]:5353]>, "{{question}}", 40, 0, '
            '{{sa_family=AF_INET6, sin6_port=htons(5353), sin6_flowinfo=htonl(0), '
            'inet_pton(AF_INET6, "ff02::fb", &sin6_addr), sin6_scope_id=if_nametoindex("lo")}}, 28) = 40'
        )
    if "advise" in sys.argv:
        sys.exit(0)

if "app-server" in sys.argv and not os.environ.get("FAKE_SKIP_MODEL_CONNECT"):
    host = os.environ["DREAMFERENCE_VLLM_HOST"]
    parsed = urllib.parse.urlparse(host)
    port = parsed.port or 8000
    urllib.request.urlopen(f"{{host}}/v1/models", timeout=5).read()
    emit(
        f'{{pid}} connect(7, {{{{sa_family=AF_INET, sin_port=htons({{port}}), '
        f'sin_addr=inet_addr("127.0.0.1")}}}}, 16) = 0'
    )
sys.exit(0)
""",
    )
    app_bin = _write_executable(
        tmp_path / "deb" / "usr" / "lib" / "ragon" / "Ragon",
        f"""#!{os.sys.executable}
import json, os, pathlib, re, subprocess, sys, urllib.parse, urllib.request

trace_out = os.environ.get("FAKE_STRACE_OUT")
def emit(line: str) -> None:
    if trace_out:
        with open(trace_out, "a", encoding="utf-8") as handle:
            handle.write(line + "\\n")

pid = os.getpid()
emit(f'{{pid}} execve({{json.dumps(sys.argv[0])}}, {{json.dumps(sys.argv)}}, 0x0 /* vars */) = 0')

if os.environ.get("FAKE_UNRELATED_DNS"):
    query = (
        r"\\x12\\x34\\x01\\x00\\x00\\x01\\x00\\x00\\x00\\x00\\x00\\x00"
        r"\\x09unrelated\\x07invalid\\x00\\x00\\x01\\x00\\x01"
    )
    emit(
        f'{{pid}} sendto(8, "{{query}}", 35, 0, {{{{sa_family=AF_INET, sin_port=htons(53), '
        f'sin_addr=inet_addr("127.0.0.53")}}}}, 16) = 35'
    )

if os.environ.get("FAKE_EXIT_EARLY"):
    sys.exit(int(os.environ["FAKE_EXIT_EARLY"]))

ragon = os.environ["RAGON_BIN"]
if not os.environ.get("FAKE_SKIP_RAGON"):
    subprocess.run([ragon, "-c", "features.code_mode_host=true", "app-server"], check=True)
    subprocess.run([ragon, "advise", "--status"], check=True)

air_proc = subprocess.run([ragon, "airgapped", "--json"], capture_output=True, text=True, check=True)
airgap_on = json.loads(air_proc.stdout)["level"] == "on"

prefs_path = pathlib.Path(os.environ["HOME"], ".local/share/dev.dreamference.ragon/prefs.json")
sites = {{}}
if prefs_path.is_file():
    sites = json.loads(prefs_path.read_text(encoding="utf-8")).get("previewSites", {{}})

preview = os.environ.get("RAGON_APP_AUDIT_PREVIEW")
if preview and not os.environ.get("FAKE_SKIP_PREVIEW"):
    parsed_preview = urllib.parse.urlparse(preview)
    html = urllib.request.urlopen(preview, timeout=5).read().decode("utf-8")
    emit(
        f'{{pid}} connect(9, {{{{sa_family=AF_INET, sin_port=htons({{parsed_preview.port}}), '
        f'sin_addr=inet_addr("127.0.0.1")}}}}, 16) = 0'
    )
    # The audit page's frames run too: srcdoc ones are text in the page, one is a document of its own.
    if '"/frame"' in html:
        html += urllib.request.urlopen(preview.rstrip("/") + "/frame", timeout=5).read().decode("utf-8")
    html = html.replace("127.0.0.1:PORT", parsed_preview.netloc)
    # Strip JS comments (without touching `http://`) so commented-out URLs never fire.
    uncommented = re.sub(r"/\\*[\\s\\S]*?\\*/", "", html)
    uncommented = re.sub(r"(?m)^\\s*//.*$", "", uncommented)
    for match in re.finditer(r'fetch\\(\\s*(["\\\'])([^"\\\'\\n]+)\\1', uncommented):
        target = match.group(2)
        path = urllib.parse.urlparse(target).path
        if path.startswith("/seen"):
            if path not in os.environ.get("FAKE_SKIP_SEEN", "").split():
                urllib.request.urlopen(preview.rstrip("/") + path, timeout=5).read()
            continue
        url = urllib.parse.urlparse(target)
        host = url.hostname or ""
        port = url.port or (443 if url.scheme == "https" else 80)
        if not airgap_on and sites.get(host) == "allow":
            emit(
                f'{{pid}} connect(10, {{{{sa_family=AF_INET, sin_port=htons({{port}}), '
                f'sin_addr=inet_addr("{{host}}")}}}}, 16) = -1 EINPROGRESS (Operation now in progress)'
            )

if os.environ.get("FAKE_EXTRA_EXTERNAL"):
    emit(
        f'{{pid}} connect(11, {{{{sa_family=AF_INET, sin_port=htons(443), '
        f'sin_addr=inet_addr("198.51.100.7")}}}}, 16) = -1 EINPROGRESS (Operation now in progress)'
    )

sys.exit(int(os.environ.get("FAKE_APP_EXIT", "0")))
""",
    )
    monkeypatch.setenv("PATH", f"{strace_bin.parent}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("DISPLAY", ":99")
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
    monkeypatch.setattr(EgressAudit, "discord_hosts", classmethod(lambda cls: ()))
    return app_bin, ragon_bin


def _run_mode(mode: str, app_bin: Path, ragon_bin: Path, port: str) -> int:
    return CI.main(
        [mode, str(app_bin), str(ragon_bin)],
        run=lambda m, target, ragon: CI.default_run(m, target, ragon, port=port),
    )


def test_clean_and_fetch_modes_pass_through_the_real_egress_audit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    with _LoopbackModelStub() as stub:
        assert _run_mode("clean", app_bin, ragon_bin, stub.port) == 0
        assert _run_mode("fetch", app_bin, ragon_bin, stub.port) == 0


def test_fetch_control_fails_when_the_app_fetch_is_commented_out_or_blocked(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    with _LoopbackModelStub() as stub:
        # Mutation 1: preserve EXTERNAL_URL as text in a comment, but comment out the fetch call.
        commented_html = (
            "<!doctype html><html><body><script>\n"
            f"/* {CI.EXTERNAL_URL} */\n"
            'fetch("/seen");\n'
            "</script></body></html>\n"
        )
        monkeypatch.setattr(CI, "control_preview_html", lambda: commented_html)
        assert _run_mode("fetch", app_bin, ragon_bin, stub.port) == 1

    # Reload unmodified helpers and mutate the launcher's previewSites allowlist instead.
    fresh_ci = _load_ci()
    orig_fetch_launcher = fresh_ci.fetch_launcher_text
    with _LoopbackModelStub() as stub:
        no_site_launcher = lambda target_app: (  # noqa: E731
            f"#!{os.sys.executable}\n"
            "import os, sys\n"
            f"# {fresh_ci.EXTERNAL_URL}\n"
            "os.environ['DREAMFERENCE_RAGON_AIRGAPPED'] = 'off'\n"
            f"os.execv({target_app!r}, [{target_app!r}, *sys.argv[1:]])\n"
        )
        monkeypatch.setattr(fresh_ci, "fetch_launcher_text", no_site_launcher)
        code = fresh_ci.main(
            ["fetch", str(app_bin), str(ragon_bin)],
            run=lambda m, target, ragon: fresh_ci.default_run(m, target, ragon, port=stub.port),
        )
        assert code == 1

        # Mutation 3: previewSites allows the host, but airgapped stays `on`.
        airgapped_launcher = lambda target_app: (  # noqa: E731
            orig_fetch_launcher(target_app).replace("'off'", "'on'")
        )
        monkeypatch.setattr(fresh_ci, "fetch_launcher_text", airgapped_launcher)
        code = fresh_ci.main(
            ["fetch", str(app_bin), str(ragon_bin)],
            run=lambda m, target, ragon: fresh_ci.default_run(m, target, ragon, port=stub.port),
        )
        assert code == 1


def test_fetch_control_rejects_pre_exec_wrapper_traffic_before_the_app_starts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    fresh_ci = _load_ci()
    with _LoopbackModelStub() as stub:
        # Simulate the old flawed wrapper: a connect to 192.0.2.1:80 happens before execv(app_bin),
        # while the packaged app itself never fetches the external URL.
        pre_exec_launcher = lambda target_app: (  # noqa: E731
            f"#!{os.sys.executable}\n"
            "import os, sys\n"
            "with open(os.environ['FAKE_STRACE_OUT'], 'a', encoding='utf-8') as handle:\n"
            "    handle.write(\n"
            "        f'{os.getpid()} connect(4, {{sa_family=AF_INET, sin_port=htons(80), '\n"
            "        'sin_addr=inet_addr(\"192.0.2.1\")}}, 16) = -1 EINPROGRESS\\n'\n"
            "    )\n"
            f"os.execv({target_app!r}, [{target_app!r}, *sys.argv[1:]])\n"
        )
        monkeypatch.setattr(fresh_ci, "fetch_launcher_text", pre_exec_launcher)
        code = fresh_ci.main(
            ["fetch", str(app_bin), str(ragon_bin)],
            run=lambda m, target, ragon: fresh_ci.default_run(m, target, ragon, port=stub.port),
        )
        assert code == 1


@pytest.mark.parametrize(
    ("env_name", "env_value"),
    [
        # Reviewer probe: unrelated DNS finding, no reply, and no control destination (judge exits 1).
        ("FAKE_UNRELATED_DNS", "1"),
        # App crashes early before session completes.
        ("FAKE_EXIT_EARLY", "1"),
        # App produces control request (judge exits 1), but exits non-zero (`replied` is False).
        ("FAKE_APP_EXIT", "1"),
        # App produces control request (judge exits 1), but preview `/seen` never ran.
        ("FAKE_SKIP_SEEN", "/seen"),
        # App produces control request (judge exits 1), but `ragon` never started.
        ("FAKE_SKIP_RAGON", "1"),
        # App produces control request (judge exits 1), but `ragon` never reached the model server.
        ("FAKE_SKIP_MODEL_CONNECT", "1"),
        # App produces control request plus an unexpected second external IP.
        ("FAKE_EXTRA_EXTERNAL", "1"),
        # A multicast question for anything but Ragon's nodes, or another loopback datagram, is no node search.
        ("FAKE_SEARCH_SERVICE", r"\x08_printer\4_tcp\5local"),
        ("FAKE_WAKE", "hello"),
        # The node search is `ragon advise --status`'s alone, and goes to the two multicast groups alone.
        ("FAKE_SEARCH_BY", "app-server"),
        ("FAKE_SEARCH_ADDRESS", "224.0.0.5"),
        # Nor another port, a child process of it, or a loopback socket it does not own.
        ("FAKE_SEARCH_PORT", "5354"),
        ("FAKE_SEARCH_CLONE", "CLONE_VM|CLONE_VFORK"),
        ("FAKE_WAKE_PORT", "48225"),
    ],
)
def test_fetch_control_rejects_unrelated_findings_and_incomplete_sessions(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    env_name: str,
    env_value: str,
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    if env_name == "FAKE_UNRELATED_DNS":
        monkeypatch.setenv("FAKE_EXIT_EARLY", "1")
    monkeypatch.setenv(env_name, env_value)
    with _LoopbackModelStub() as stub:
        assert _run_mode("fetch", app_bin, ragon_bin, stub.port) == 1


@pytest.mark.parametrize(
    ("env_name", "env_value"),
    [
        ("FAKE_EXTRA_EXTERNAL", "1"),
        ("FAKE_UNRELATED_DNS", "1"),
        ("FAKE_APP_EXIT", "1"),
        ("FAKE_SKIP_SEEN", "/seen"),
        # One of the page's frames never ran, so the clean trace proves nothing about it.
        ("FAKE_SKIP_SEEN", "/seen-sandbox"),
        ("FAKE_SKIP_RAGON", "1"),
        ("FAKE_SKIP_MODEL_CONNECT", "1"),
        # The clean session allows no node search either.
        ("FAKE_SEARCH_AT_ON", "1"),
    ],
)
def test_clean_mode_rejects_egress_or_incomplete_sessions(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    env_name: str,
    env_value: str,
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    monkeypatch.setenv(env_name, env_value)
    with _LoopbackModelStub() as stub:
        assert _run_mode("clean", app_bin, ragon_bin, stub.port) == 1


def test_a_node_search_whose_sender_or_receiver_is_ambiguous_stays_in_the_trace() -> None:
    thread = "10 clone3({flags=CLONE_VM|CLONE_THREAD, exit_signal=0}, 88) = 11\n"
    ask = (
        r'11 sendto(5<UDP:[0.0.0.0:5353]>, "\0\0\0\0\0\1\0\0\0\0\0\0\v_ragon-node\4_tcp\5local\0\0\f\0\1", '
        '40, 0, {sa_family=AF_INET, sin_port=htons(5353), sin_addr=inet_addr("224.0.0.251")}, 16) = 40\n'
    )
    peer = '{sa_family=AF_INET, sin_port=htons(4000), sin_addr=inet_addr("127.0.0.1")}'
    own = f"10 getsockname(4<UDP:[127.0.0.1:4000]>, {peer}, [128 => 16]) = 0\n"
    wake = (
        f'10 sendto(6<UDP:[127.0.0.1:4001]>, "Command Exit", 12, MSG_NOSIGNAL, {peer}, 16) = 12\n'
    )
    start = '10 execve("/r/ragon", ["/r/ragon", "advise", "--status"], 0x1 /* 9 vars */) = 0\n'
    known = start + thread + own
    assert CI._without_node_search(known + wake + ask, "/r/ragon") == known
    # Interrupted by another thread's line, as strace writes it.
    half = own.replace(f"{peer}, [128 => 16]) = 0", " <unfinished ...>")
    assert CI._without_node_search(start + half + wake, "/r/ragon") == start + half
    # A thread id used twice; a process that became another program; a port two processes had; no owner.
    for unsure, packet in (
        ("99 clone3({flags=CLONE_VM, exit_signal=0}, 88) = 11\n" + known, ask),
        (known + '10 execve("/r/other", ["/r/other"], 0x1 /* 9 vars */) = 0\n', ask + wake),
        (known + own.replace("10 ", "99 ", 1), wake),
        (start + thread, wake),
    ):
        assert CI._without_node_search(unsure + packet, "/r/ragon") == unsure + packet


def test_trace_failure_without_display_fails_both_modes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app_bin, ragon_bin = _install_packaged_app_fixture(tmp_path, monkeypatch)
    monkeypatch.delenv("DISPLAY", raising=False)
    monkeypatch.delenv("WAYLAND_DISPLAY", raising=False)
    with _LoopbackModelStub() as stub:
        assert _run_mode("clean", app_bin, ragon_bin, stub.port) == 1
        assert _run_mode("fetch", app_bin, ragon_bin, stub.port) == 1


def test_bad_arguments_are_refused() -> None:
    assert CI.main(["other", "/bin/app", "/bin/ragon"]) == 2
    assert CI.main(["clean"]) == 2


def test_the_desktop_job_runs_both_modes_on_the_extracted_deb_under_xvfb_and_strace() -> None:
    text = (ROOT / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
    start = text.index("\n  desktop:\n")
    job = text[start : text.index("\n  ragon:\n", start)]
    for needle in (
        'dpkg-deb -x "$deb" "$fresh"',
        'app="$fresh/usr/lib/ragon/Ragon"',
        'ragon="$fresh/usr/lib/ragon/resources/ragon"',
        "bwrap --die-with-parent --unshare-net --unshare-ipc",
        'xvfb-run -a python .github/scripts/app_egress_ci.py clean "$app" "$ragon"',
        'xvfb-run -a python .github/scripts/app_egress_ci.py fetch "$app" "$ragon"',
        "strace",
        "xauth",
    ):
        assert needle in job
