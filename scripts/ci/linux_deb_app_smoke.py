#!/usr/bin/env python3
"""Verify that a packaged Linux `.deb` `ragon-app` starts sandboxed and initializes over CDP.

Launches `ragon-app` under `xvfb-run -a` without `--no-sandbox` against a disposable loopback
synthetic model server, connects to Chromium's DevTools browser endpoint over RFC 6455 WebSocket,
and asserts that:
1. No `--no-sandbox`, `--disable-setuid-sandbox`, `--disable-gpu-sandbox`, or `--no-zygote` switch
   is passed or present on any child process, no SUID `chrome-sandbox` helper is shipped beside the
   binary, and an AppArmor `userns,` profile covers and attaches to the resolved binary whenever
   unprivileged user namespaces are restricted (or `--require-apparmor` is given).
2. `app://-/` loads with zero uncaught renderer exceptions or startup/unreachable error banners, and
   `.composer` plus `.composer textarea` render with non-zero layout bounds.
3. The bundled `resources/ragon app-server` child process runs from the package's own `resources/`
   directory, queries `/v1/models` on the disposable stub, writes `model_catalog.json` into the
   scratch `CODEX_HOME`, and completes the app-server protocol handshake with the window.
4. At least one `--type=renderer` descendant runs inside Chromium's sandbox (`Seccomp: 2` and a
   nested PID/user namespace in `NSpid`).
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import hashlib
import http.server
import json
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlparse

WS_GUID: Final[str] = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
STUB_MODEL_ID: Final[str] = "stub-model"
FORBIDDEN_SANDBOX_FLAGS: Final[tuple[str, ...]] = (
    "--no-sandbox",
    "--disable-setuid-sandbox",
    "--disable-gpu-sandbox",
    "--no-zygote",
)
DEVTOOLS_STDERR_RE: Final[re.Pattern[str]] = re.compile(
    r"DevTools listening on (ws://127\.0\.0\.1:\d+/devtools/browser/\S+)"
)
DOM_PROBE_EXPRESSION: Final[str] = """(() => {
  const composer = document.querySelector(".composer");
  const textarea = document.querySelector(".composer textarea");
  const unreachable = document.querySelector(".unreachable");
  const rect = composer ? composer.getBoundingClientRect() : null;
  const bodyText = document.body ? (document.body.innerText || "") : "";
  return {
    url: location.href,
    readyState: document.readyState,
    hasComposer: Boolean(composer),
    hasTextarea: Boolean(textarea),
    hasUnreachable: Boolean(unreachable),
    width: rect ? rect.width : 0,
    height: rect ? rect.height : 0,
    errorBanner: /unknown (variant|method)|invalid request|could not start|app-server (exited|stopped)/i.test(bodyText),
  };
})()"""


class SmokeFailureError(RuntimeError):
    """Raised when any packaged-app startup, CDP, app-server, or sandbox assertion fails."""


@dataclass
class SyntheticModelStub:
    """Disposable loopback `/v1/models` and `/v1/responses` server for `ragon app-server`."""

    server: http.server.ThreadingHTTPServer
    thread: threading.Thread
    models_hits: int = 0
    responses_hits: int = 0
    lock: threading.Lock = field(default_factory=threading.Lock)

    @property
    def url(self) -> str:
        """Return the base loopback HTTP URL suitable for `DREAMFERENCE_VLLM_HOST`."""
        host, port = self.server.server_address[:2]
        return f"http://{host!s}:{port}"

    def close(self) -> None:
        """Stop the loopback HTTP server and join its background thread."""
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5.0)


class _CdpWebSocket:
    """Minimal RFC 6455 WebSocket client for loopback Chromium DevTools Protocol connections."""

    def __init__(self, endpoint: str, timeout: float = 10.0) -> None:
        parsed = urlparse(endpoint)
        if parsed.scheme != "ws" or parsed.hostname != "127.0.0.1" or not parsed.port:
            raise SmokeFailureError(f"refusing non-loopback CDP endpoint: {endpoint}")
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"
        self._sock = socket.create_connection(("127.0.0.1", parsed.port), timeout=timeout)
        self._sock.settimeout(timeout)
        self._buf = bytearray()
        self._next_id = 0
        self.page_exceptions: list[str] = []
        self._handshake(parsed.port, path)

    def _handshake(self, port: int, path: str) -> None:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        request = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: 127.0.0.1:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode("ascii")
        self._sock.sendall(request)
        while b"\r\n\r\n" not in self._buf:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise SmokeFailureError("CDP socket closed during WebSocket upgrade")
            self._buf.extend(chunk)
        split_at = self._buf.index(b"\r\n\r\n")
        raw_headers = bytes(self._buf[:split_at]).decode("iso-8859-1")
        del self._buf[: split_at + 4]
        lines = raw_headers.split("\r\n")
        if not lines or " 101 " not in lines[0]:
            raise SmokeFailureError(f"CDP WebSocket upgrade failed: {lines[0] if lines else ''}")
        headers: dict[str, str] = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()
        expected = base64.b64encode(
            hashlib.sha1((key + WS_GUID).encode("ascii")).digest()
        ).decode("ascii")
        if headers.get("sec-websocket-accept") != expected:
            raise SmokeFailureError("CDP WebSocket upgrade returned invalid Sec-WebSocket-Accept")

    def _read_exact(self, count: int) -> bytes:
        while len(self._buf) < count:
            chunk = self._sock.recv(max(4096, count - len(self._buf)))
            if not chunk:
                raise SmokeFailureError("CDP WebSocket closed unexpectedly")
            self._buf.extend(chunk)
        out = bytes(self._buf[:count])
        del self._buf[:count]
        return out

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask_key = os.urandom(4)
        length = len(payload)
        header = bytearray([0x80 | (opcode & 0x0F)])
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.extend(struct.pack("!BH", 0x80 | 126, length))
        else:
            header.extend(struct.pack("!BQ", 0x80 | 127, length))
        masked = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + mask_key + masked)

    def _recv_message(self) -> dict[str, Any]:
        fragments = bytearray()
        while True:
            b0, b1 = self._read_exact(2)
            fin = bool(b0 & 0x80)
            opcode = b0 & 0x0F
            masked = bool(b1 & 0x80)
            length = b1 & 0x7F
            if length == 126:
                (length,) = struct.unpack("!H", self._read_exact(2))
            elif length == 127:
                (length,) = struct.unpack("!Q", self._read_exact(8))
            mask_key = self._read_exact(4) if masked else b""
            payload = self._read_exact(length)
            if masked:
                payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode == 0x8:
                raise SmokeFailureError("CDP WebSocket closed by browser")
            if opcode in (0x0, 0x1):
                fragments.extend(payload)
                if fin:
                    return dict(json.loads(fragments.decode("utf-8")))

    def call(
        self,
        method: str,
        params: dict[str, Any] | None = None,
        session_id: str | None = None,
    ) -> dict[str, Any]:
        """Send one CDP command and wait for its matching response while recording exceptions."""
        self._next_id += 1
        call_id = self._next_id
        payload: dict[str, Any] = {"id": call_id, "method": method}
        if params is not None:
            payload["params"] = params
        if session_id is not None:
            payload["sessionId"] = session_id
        self._send_frame(0x1, json.dumps(payload).encode("utf-8"))
        while True:
            message = self._recv_message()
            if message.get("method") == "Runtime.exceptionThrown":
                details = message.get("params", {}).get("exceptionDetails", {})
                text = str(
                    details.get("exception", {}).get("description")
                    or details.get("text")
                    or "uncaught renderer exception"
                )
                self.page_exceptions.append(text)
            if message.get("id") == call_id:
                if "error" in message:
                    raise SmokeFailureError(f"CDP {method} failed: {message['error']}")
                result = message.get("result")
                return dict(result) if isinstance(result, dict) else {}

    def close(self) -> None:
        """Close the WebSocket connection cleanly."""
        with contextlib.suppress(OSError):
            self._send_frame(0x8, b"")
        with contextlib.suppress(OSError):
            self._sock.close()


class LinuxDebAppSmoke:
    """End-to-end CDP, app-server, and AppArmor sandbox verifier for Linux `ragon-app`."""

    @classmethod
    def start_synthetic_model_server(cls) -> SyntheticModelStub:
        """Start a disposable loopback synthetic `/v1/models` and `/v1/responses` server.

        Returns:
            A running `SyntheticModelStub` bound to `127.0.0.1:0`.
        """
        holder: list[SyntheticModelStub] = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0].rstrip("/")
                if path == "/v1/models":
                    with holder[0].lock:
                        holder[0].models_hits += 1
                    body = json.dumps(
                        {
                            "object": "list",
                            "data": [
                                {
                                    "id": STUB_MODEL_ID,
                                    "object": "model",
                                    "owned_by": "ci",
                                    "max_model_len": 32768,
                                }
                            ],
                        }
                    ).encode("utf-8")
                    self._reply(200, body, "application/json")
                else:
                    self._reply(404, b"{}", "application/json")

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length") or 0)
                if length > 0:
                    self.rfile.read(length)
                path = self.path.split("?", 1)[0].rstrip("/")
                if path == "/v1/responses":
                    with holder[0].lock:
                        holder[0].responses_hits += 1
                    events = [
                        {"type": "response.created", "response": {"id": "resp-1"}},
                        {
                            "type": "response.output_item.done",
                            "item": {
                                "type": "message",
                                "role": "assistant",
                                "id": "msg-1",
                                "content": [{"type": "output_text", "text": "pong"}],
                            },
                        },
                        {
                            "type": "response.completed",
                            "response": {
                                "id": "resp-1",
                                "usage": {
                                    "input_tokens": 1,
                                    "input_tokens_details": None,
                                    "output_tokens": 1,
                                    "output_tokens_details": None,
                                    "total_tokens": 2,
                                },
                            },
                        },
                    ]
                    sse = "".join(
                        f"event: {event['type']}\ndata: {json.dumps(event)}\n\n"
                        for event in events
                    ).encode("utf-8")
                    self._reply(200, sse, "text/event-stream")
                else:
                    self._reply(404, b"{}", "application/json")

            def _reply(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, fmt: str, *args: Any) -> None:
                return

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, name="deb-smoke-stub", daemon=True)
        stub = SyntheticModelStub(server=server, thread=thread)
        holder.append(stub)
        thread.start()
        return stub

    @classmethod
    def covering_apparmor_profile(cls, binary: Path, apparmor_dir: Path) -> Path | None:
        """Return the AppArmor profile file granting `userns,` to `binary`, if any.

        Args:
            binary: Resolved filesystem path of the packaged `Ragon` binary.
            apparmor_dir: Directory containing AppArmor profiles (`/etc/apparmor.d`).

        Returns:
            Matching profile `Path`, or `None` when uncovered.
        """
        if not apparmor_dir.is_dir():
            return None
        quoted = f'"{binary}"'
        bare = f" {binary} "
        for entry in sorted(apparmor_dir.iterdir()):
            if not entry.is_file():
                continue
            try:
                text = entry.read_text(encoding="utf-8", errors="ignore")
            except OSError:
                continue
            if (quoted in text or bare in text) and re.search(r"(?m)^\s*userns\s*,", text):
                return entry
        return None

    @classmethod
    def endpoint_from_active_port(cls, text: str) -> str | None:
        """Parse Chromium's `DevToolsActivePort` two-line file into a `ws://` browser URL."""
        lines = text.splitlines()
        if len(lines) < 2:
            return None
        port, ws_path = lines[0].strip(), lines[1].strip()
        if not port.isdigit() or not ws_path.startswith("/devtools/browser/"):
            return None
        return f"ws://127.0.0.1:{port}{ws_path}"

    @classmethod
    def find_active_port_endpoint(cls, root: Path) -> str | None:
        """Search `root` for the newest valid `DevToolsActivePort` file."""
        candidates: list[tuple[float, Path]] = []
        for dirpath, _dirnames, filenames in os.walk(root):
            if "DevToolsActivePort" in filenames:
                full = Path(dirpath) / "DevToolsActivePort"
                with contextlib.suppress(OSError):
                    candidates.append((full.stat().st_mtime, full))
        for _mtime, file in sorted(candidates, reverse=True):
            with contextlib.suppress(OSError):
                endpoint = cls.endpoint_from_active_port(file.read_text(encoding="utf-8"))
                if endpoint:
                    return endpoint
        return None

    @classmethod
    def verify_package_and_apparmor(
        cls,
        app_command: Path,
        *,
        require_apparmor: bool,
        apparmor_dir: Path,
        userns_sysctl: Path,
    ) -> tuple[Path, Path, bool]:
        """Validate the packaged `.deb` layout, absence of SUID fallback, and AppArmor profile.

        Args:
            app_command: Path to `ragon-app` launcher or binary.
            require_apparmor: Always require a covering AppArmor `userns,` profile.
            apparmor_dir: AppArmor profile directory.
            userns_sysctl: Path to `kernel.apparmor_restrict_unprivileged_userns`.

        Returns:
            Tuple of `(resolved_app_binary, bundled_ragon_binary, apparmor_required)`.
        """
        if not app_command.is_file() or not os.access(app_command, os.X_OK):
            raise SmokeFailureError(f"ragon-app is missing or not executable: {app_command}")
        resolved_binary = cls._resolve_packaged_binary(app_command)
        app_dir = resolved_binary.parent
        bundled_ragon = app_dir / "resources" / "ragon"
        if not bundled_ragon.is_file() or not os.access(bundled_ragon, os.X_OK):
            raise SmokeFailureError(
                f"packaged app is missing executable bundled ragon at {bundled_ragon}"
            )
        suid_helper = app_dir / "chrome-sandbox"
        if suid_helper.exists():
            raise SmokeFailureError(
                f"packaged app unexpectedly ships SUID sandbox helper: {suid_helper}"
            )
        restricted = False
        with contextlib.suppress(OSError):
            restricted = userns_sysctl.read_text(encoding="utf-8").strip() == "1"
        apparmor_required = require_apparmor or restricted
        if apparmor_required:
            profile = cls.covering_apparmor_profile(resolved_binary, apparmor_dir)
            if profile is None:
                raise SmokeFailureError(
                    f"no AppArmor userns profile in {apparmor_dir} covers {resolved_binary}"
                )
        return resolved_binary, bundled_ragon.resolve(), apparmor_required

    @classmethod
    def _resolve_packaged_binary(cls, app_command: Path) -> Path:
        """Resolve `/usr/bin/ragon-app` wrapper script or symlink to the real `Ragon` binary."""
        resolved = app_command.resolve()
        if (resolved.parent / "resources" / "ragon").exists():
            return resolved
        try:
            head = resolved.read_bytes()[:512].decode("utf-8", errors="ignore")
        except OSError:
            return resolved
        if head.startswith("#!"):
            match = re.search(r'(?m)^\s*exec\s+"?([^"\s]+)"?\s', head)
            if match:
                target = Path(match.group(1))
                if target.is_file():
                    return target.resolve()
        return resolved

    @staticmethod
    def _split_cmdline(raw_cmd: bytes) -> list[str]:
        """Split `/proc/<pid>/cmdline`, also when Chromium rewrote it as one spaced string."""
        parts = [part.decode("utf-8", errors="replace") for part in raw_cmd.split(b"\0") if part]
        if parts and " --" in parts[0]:
            return [*parts[0].split(), *parts[1:]]
        return parts

    @classmethod
    def descendant_processes(
        cls, root_pid: int, proc_root: Path
    ) -> list[tuple[int, list[str], str]]:
        """Collect `(pid, cmdline, status_text)` for `root_pid` and all its descendants."""
        children_by_ppid: dict[int, list[int]] = {}
        info: dict[int, tuple[list[str], str]] = {}
        if not proc_root.is_dir():
            return []
        for entry in proc_root.iterdir():
            if not entry.name.isdigit():
                continue
            pid = int(entry.name)
            try:
                raw_cmd = (entry / "cmdline").read_bytes()
                status = (entry / "status").read_text(encoding="utf-8", errors="ignore")
            except OSError:
                continue
            cmdline = cls._split_cmdline(raw_cmd)
            ppid_match = re.search(r"(?m)^PPid:\s*(\d+)\s*$", status)
            if ppid_match:
                children_by_ppid.setdefault(int(ppid_match.group(1)), []).append(pid)
            info[pid] = (cmdline, status)

        visited: list[int] = []
        queue = [root_pid]
        seen = {root_pid}
        while queue:
            current = queue.pop(0)
            if current in info:
                visited.append(current)
            for child in children_by_ppid.get(current, []):
                if child not in seen:
                    seen.add(child)
                    queue.append(child)
        return [(pid, info[pid][0], info[pid][1]) for pid in visited]

    @classmethod
    def verify_process_tree(
        cls,
        root_pid: int,
        resolved_app_binary: Path,
        bundled_ragon: Path,
        proc_root: Path,
        *,
        require_loaded_apparmor: bool = False,
    ) -> None:
        """Assert bundled `ragon app-server`, AppArmor attachment, and renderer sandbox."""
        descendants = cls.descendant_processes(root_pid, proc_root)
        if not descendants:
            raise SmokeFailureError(f"no live process tree under pid {root_pid} in {proc_root}")

        for pid, cmdline, _status in descendants:
            for arg in cmdline:
                flag = arg.split("=", 1)[0]
                if flag in FORBIDDEN_SANDBOX_FLAGS:
                    raise SmokeFailureError(
                        f"process {pid} ran with forbidden sandbox-disabling flag {arg!r}"
                    )

        app_server_ok = False
        app_attrs: list[str] = []
        renderer_statuses: list[tuple[int, str]] = []
        for pid, cmdline, status in descendants:
            if not cmdline:
                continue
            exe_target: Path | None = None
            with contextlib.suppress(OSError):
                exe_link = proc_root / str(pid) / "exe"
                if exe_link.exists():
                    exe_target = exe_link.resolve()
            argv0_resolved: Path | None = None
            with contextlib.suppress(OSError):
                argv0_path = Path(cmdline[0])
                if argv0_path.is_absolute():
                    argv0_resolved = argv0_path.resolve()
            is_type_child = any(arg.startswith("--type=") for arg in cmdline)
            if not is_type_child and (
                exe_target == resolved_app_binary or argv0_resolved == resolved_app_binary
            ):
                with contextlib.suppress(OSError):
                    attr = (
                        (proc_root / str(pid) / "attr" / "current")
                        .read_text(encoding="utf-8", errors="ignore")
                        .strip()
                    )
                    if attr:
                        app_attrs.append(attr)
            if "app-server" in cmdline and (
                exe_target == bundled_ragon or argv0_resolved == bundled_ragon
            ):
                app_server_ok = True
            if any(
                arg == "--type=renderer" or arg.startswith("--type=renderer") for arg in cmdline
            ):
                renderer_statuses.append((pid, status))

        if require_loaded_apparmor and (
            not app_attrs or all(attr == "unconfined" for attr in app_attrs)
        ):
            raise SmokeFailureError(
                f"packaged app process did not attach to a loaded AppArmor profile "
                f"(/proc/<pid>/attr/current={app_attrs or ['unreadable']})"
            )
        if not app_server_ok:
            raise SmokeFailureError(
                f"bundled app-server ({bundled_ragon} app-server) was not found in process tree"
            )
        if not renderer_statuses:
            raise SmokeFailureError("no Chromium --type=renderer child process found")

        sandboxed_renderer = False
        for _pid, status in renderer_statuses:
            seccomp_match = re.search(r"(?m)^Seccomp:\s*(\d+)\s*$", status)
            nspid_match = re.search(r"(?m)^NSpid:\s*(.+)$", status)
            seccomp = int(seccomp_match.group(1)) if seccomp_match else 0
            nspids = nspid_match.group(1).split() if nspid_match else []
            if seccomp == 2 and len(nspids) >= 2:
                sandboxed_renderer = True
                break
        if not sandboxed_renderer:
            details = "; ".join(
                f"pid={pid} "
                + ", ".join(
                    line.strip()
                    for line in st.splitlines()
                    if line.startswith(("Seccomp:", "NSpid:"))
                )
                for pid, st in renderer_statuses
            )
            raise SmokeFailureError(
                f"Chromium renderer is not running in seccomp+userns sandbox ({details})"
            )

    @classmethod
    def _build_clean_env(
        cls, scratch: Path, stub_url: str, base_env: dict[str, str]
    ) -> dict[str, str]:
        """Construct a synthetic environment free of ambient credentials and sandbox bypasses."""
        raw_extra = base_env.get("RAGON_E2E_APP_ARGS", "")
        for token in raw_extra.split():
            if token.split("=", 1)[0] in FORBIDDEN_SANDBOX_FLAGS:
                raise SmokeFailureError(f"RAGON_E2E_APP_ARGS contains forbidden flag {token!r}")
        if base_env.get("ELECTRON_DISABLE_SANDBOX") in ("1", "true", "TRUE"):
            raise SmokeFailureError("ELECTRON_DISABLE_SANDBOX must not be set")
        if base_env.get("CHROME_DEVEL_SANDBOX"):
            raise SmokeFailureError("CHROME_DEVEL_SANDBOX fallback must not be set")

        codex_home = scratch / ".ragon"
        xdg_config = scratch / ".config"
        xdg_data = scratch / ".local" / "share"
        xdg_cache = scratch / ".cache"
        xdg_runtime = scratch / "runtime"
        prefs_dir = xdg_data / "dev.dreamference.ragon"
        for folder in (codex_home, xdg_config, xdg_data, xdg_cache, prefs_dir):
            folder.mkdir(parents=True, exist_ok=True)
        xdg_runtime.mkdir(parents=True, exist_ok=True)
        os.chmod(xdg_runtime, 0o700)
        (prefs_dir / "prefs.json").write_text(json.dumps({"welcomed": True}), encoding="utf-8")

        env: dict[str, str] = {
            "PATH": base_env.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
            "HOME": str(scratch),
            "CODEX_HOME": str(codex_home),
            "XDG_CONFIG_HOME": str(xdg_config),
            "XDG_DATA_HOME": str(xdg_data),
            "XDG_CACHE_HOME": str(xdg_cache),
            "XDG_RUNTIME_DIR": str(xdg_runtime),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "DREAMFERENCE_VLLM_HOST": stub_url,
            "DREAMFERENCE_RAGON_DOCS": "0",
            "ELECTRON_ENABLE_LOGGING": "1",
            "NO_COLOR": "1",
        }
        for passthrough in ("LD_LIBRARY_PATH", "LIBGL_DRIVERS_PATH"):
            if passthrough in base_env:
                env[passthrough] = base_env[passthrough]
        return env

    @classmethod
    def _terminate_group(cls, proc: subprocess.Popen[bytes], proc_root: Path) -> None:
        descendant_pids = [
            pid for pid, _cmd, _st in cls.descendant_processes(proc.pid, proc_root) if pid != proc.pid
        ]
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGTERM)
            for pid in descendant_pids:
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.kill(pid, signal.SIGTERM)
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    break
                time.sleep(0.1)
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGKILL)
            with contextlib.suppress(subprocess.TimeoutExpired):
                proc.wait(timeout=2.0)
        for pid in descendant_pids:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.kill(pid, signal.SIGKILL)

    @classmethod
    def _log_tail(cls, log_file: Path, max_lines: int = 25) -> str:
        try:
            lines = log_file.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return ""
        return "\n".join(lines[-max_lines:])

    @classmethod
    def _unconfined_prefix(cls, path_env: str | None, proc_root: Path) -> list[str]:
        """Drop any permissive caller AppArmor profile (such as an IDE terminal) before launch."""
        with contextlib.suppress(OSError):
            self_attr = (proc_root / "self" / "attr" / "current").read_text(
                encoding="utf-8", errors="ignore"
            )
            if self_attr.strip() and self_attr.strip() != "unconfined":
                aa_exec = shutil.which("aa-exec", path=path_env)
                if aa_exec:
                    return [aa_exec, "-p", "unconfined", "--"]
        return []

    @classmethod
    def run(
        cls,
        app_command: Path,
        *,
        require_apparmor: bool = False,
        audit_seconds: int | None = None,
        timeout_s: float = 90.0,
        xvfb_bin: str = "xvfb-run",
        xvfb_server_args: str | None = None,
        apparmor_dir: Path = Path("/etc/apparmor.d"),
        apparmor_securityfs: Path = Path("/sys/kernel/security/apparmor"),
        userns_sysctl: Path = Path("/proc/sys/kernel/apparmor_restrict_unprivileged_userns"),
        proc_root: Path = Path("/proc"),
        base_env: dict[str, str] | None = None,
    ) -> dict[str, Any]:
        """Launch `app_command` under `xvfb-run` without `--no-sandbox` and verify via CDP.

        Args:
            app_command: Path to `ragon-app` executable.
            require_apparmor: Require an AppArmor `userns,` profile even if sysctl is unreadable.
            audit_seconds: Optional `RAGON_APP_AUDIT` duration to verify after the CDP check.
            timeout_s: Overall verification deadline in seconds.
            xvfb_bin: `xvfb-run` executable name or path.
            xvfb_server_args: Optional `-s` arguments for `Xvfb` (e.g. `-xkbdir` in scratch tests).
            apparmor_dir: Directory holding AppArmor profiles.
            apparmor_securityfs: Kernel AppArmor securityfs directory.
            userns_sysctl: Sysctl file controlling unprivileged userns restriction.
            proc_root: `/proc` filesystem root for descendant & sandbox inspection.
            base_env: Environment dictionary to read `PATH` from (defaults to `os.environ`).

        Returns:
            Summary dictionary with verified DOM metrics and model stub hit counts.
        """
        inh_env = dict(os.environ if base_env is None else base_env)
        xvfb_resolved = shutil.which(xvfb_bin, path=inh_env.get("PATH"))
        if xvfb_resolved is None:
            raise SmokeFailureError(f"{xvfb_bin} is not installed on PATH")

        resolved_binary, bundled_ragon, apparmor_required = cls.verify_package_and_apparmor(
            app_command,
            require_apparmor=require_apparmor,
            apparmor_dir=apparmor_dir,
            userns_sysctl=userns_sysctl,
        )
        require_loaded_apparmor = apparmor_required and (apparmor_securityfs / "profiles").exists()
        prefix = cls._unconfined_prefix(inh_env.get("PATH"), proc_root)

        stub = cls.start_synthetic_model_server()
        try:
            with tempfile.TemporaryDirectory(prefix="ragon-deb-smoke-") as scratch_str:
                scratch = Path(scratch_str)
                env = cls._build_clean_env(scratch, stub.url, inh_env)
                log_path = scratch / "ragon-app.log"
                cmd = [*prefix, xvfb_resolved, "-a"]
                if xvfb_server_args:
                    cmd.extend(["-s", xvfb_server_args])
                cmd.extend([str(app_command), "--remote-debugging-port=0"])
                for token in cmd:
                    if token.split("=", 1)[0] in FORBIDDEN_SANDBOX_FLAGS:
                        raise SmokeFailureError(f"refusing forbidden launch flag: {token}")

                deadline = time.monotonic() + timeout_s
                with log_path.open("wb") as log_handle:
                    proc = subprocess.Popen(
                        cmd,
                        stdin=subprocess.DEVNULL,
                        stdout=log_handle,
                        stderr=subprocess.STDOUT,
                        env=env,
                        start_new_session=True,
                    )
                    try:
                        endpoint = cls._wait_for_cdp_endpoint(proc, scratch, log_path, deadline)
                        dom = cls._verify_over_cdp(proc, endpoint, log_path, deadline)
                        cls._verify_app_server_initialized(
                            proc,
                            scratch / ".ragon",
                            stub,
                            resolved_binary,
                            bundled_ragon,
                            proc_root,
                            require_loaded_apparmor,
                            log_path,
                            deadline,
                        )
                    finally:
                        cls._terminate_group(proc, proc_root)

            if audit_seconds is not None:
                cls._run_audit_session(
                    app_command,
                    prefix=prefix,
                    xvfb_resolved=xvfb_resolved,
                    xvfb_server_args=xvfb_server_args,
                    stub_url=stub.url,
                    inh_env=inh_env,
                    audit_seconds=audit_seconds,
                    timeout_s=max(30.0, float(audit_seconds) + 45.0),
                    proc_root=proc_root,
                )

            return {
                "ok": True,
                "url": dom["url"],
                "composer_width": dom["width"],
                "composer_height": dom["height"],
                "models_hits": stub.models_hits,
            }
        finally:
            stub.close()

    @classmethod
    def _run_audit_session(
        cls,
        app_command: Path,
        *,
        prefix: list[str],
        xvfb_resolved: str,
        xvfb_server_args: str | None,
        stub_url: str,
        inh_env: dict[str, str],
        audit_seconds: int,
        timeout_s: float,
        proc_root: Path,
    ) -> None:
        with tempfile.TemporaryDirectory(prefix="ragon-deb-audit-") as audit_str:
            audit_scratch = Path(audit_str)
            env = cls._build_clean_env(audit_scratch, stub_url, inh_env)
            env["RAGON_APP_AUDIT"] = str(audit_seconds)
            log_path = audit_scratch / "ragon-app-audit.log"
            cmd = [*prefix, xvfb_resolved, "-a"]
            if xvfb_server_args:
                cmd.extend(["-s", xvfb_server_args])
            cmd.append(str(app_command))
            with log_path.open("wb") as log_handle:
                proc = subprocess.Popen(
                    cmd,
                    stdin=subprocess.DEVNULL,
                    stdout=log_handle,
                    stderr=subprocess.STDOUT,
                    env=env,
                    start_new_session=True,
                )
                try:
                    rc = proc.wait(timeout=timeout_s)
                except subprocess.TimeoutExpired as exc:
                    cls._terminate_group(proc, proc_root)
                    tail = cls._log_tail(log_path)
                    raise SmokeFailureError(
                        f"RAGON_APP_AUDIT={audit_seconds} timed out after {timeout_s:.0f}s:\n{tail}"
                    ) from exc
                finally:
                    cls._terminate_group(proc, proc_root)
            if rc != 0:
                tail = cls._log_tail(log_path)
                raise SmokeFailureError(
                    f"RAGON_APP_AUDIT={audit_seconds} exited ({rc}):\n{tail}"
                )

    @classmethod
    def _wait_for_cdp_endpoint(
        cls,
        proc: subprocess.Popen[bytes],
        scratch: Path,
        log_path: Path,
        deadline: float,
    ) -> str:
        while time.monotonic() < deadline:
            rc = proc.poll()
            if rc is not None:
                tail = cls._log_tail(log_path)
                raise SmokeFailureError(
                    f"ragon-app exited ({rc}) before opening its CDP endpoint:\n{tail}"
                )
            with contextlib.suppress(OSError):
                match = DEVTOOLS_STDERR_RE.search(
                    log_path.read_text(encoding="utf-8", errors="replace")
                )
                if match:
                    return match.group(1)
            endpoint = cls.find_active_port_endpoint(scratch)
            if endpoint:
                return endpoint
            time.sleep(0.15)
        tail = cls._log_tail(log_path)
        raise SmokeFailureError(f"timed out waiting for ragon-app CDP endpoint:\n{tail}")

    @classmethod
    def _verify_over_cdp(
        cls,
        proc: subprocess.Popen[bytes],
        endpoint: str,
        log_path: Path,
        deadline: float,
    ) -> dict[str, Any]:
        ws = _CdpWebSocket(endpoint, timeout=max(2.0, min(10.0, deadline - time.monotonic())))
        try:
            session_id: str | None = None
            attached_target: str | None = None
            last_dom: dict[str, Any] = {}
            while time.monotonic() < deadline:
                rc = proc.poll()
                if rc is not None:
                    tail = cls._log_tail(log_path)
                    raise SmokeFailureError(
                        f"ragon-app exited ({rc}) during CDP verification:\n{tail}"
                    )
                targets = ws.call("Target.getTargets").get("targetInfos", [])
                page_target = next(
                    (
                        t
                        for t in targets
                        if isinstance(t, dict)
                        and t.get("type") == "page"
                        and str(t.get("url", "")).startswith("app://-/")
                    ),
                    None,
                )
                if page_target is None:
                    time.sleep(0.2)
                    continue
                target_id = str(page_target["targetId"])
                if session_id is None or attached_target != target_id:
                    attached = ws.call(
                        "Target.attachToTarget",
                        {"targetId": target_id, "flatten": True},
                    )
                    session_id = str(attached["sessionId"])
                    attached_target = target_id
                    ws.call("Runtime.enable", session_id=session_id)

                try:
                    evaluated = ws.call(
                        "Runtime.evaluate",
                        {"expression": DOM_PROBE_EXPRESSION, "returnByValue": True},
                        session_id=session_id,
                    )
                except SmokeFailureError:
                    session_id = None
                    attached_target = None
                    time.sleep(0.2)
                    continue

                if ws.page_exceptions:
                    raise SmokeFailureError(
                        f"uncaught renderer exception: {ws.page_exceptions[0]}"
                    )
                value = evaluated.get("result", {}).get("value")
                if isinstance(value, dict):
                    last_dom = value
                    if value.get("errorBanner") or value.get("hasUnreachable"):
                        raise SmokeFailureError(
                            f"window rendered an app-server/startup error banner: {value}"
                        )
                    if (
                        str(value.get("url", "")).startswith("app://-/")
                        and value.get("hasComposer") is True
                        and value.get("hasTextarea") is True
                        and float(value.get("width") or 0) > 0
                        and float(value.get("height") or 0) > 0
                    ):
                        return value
                time.sleep(0.25)

            tail = cls._log_tail(log_path)
            raise SmokeFailureError(
                f"timed out waiting for .composer to render over CDP (last={last_dom}):\n{tail}"
            )
        finally:
            ws.close()

    @classmethod
    def _verify_app_server_initialized(
        cls,
        proc: subprocess.Popen[bytes],
        codex_home: Path,
        stub: SyntheticModelStub,
        resolved_app_binary: Path,
        bundled_ragon: Path,
        proc_root: Path,
        require_loaded_apparmor: bool,
        log_path: Path,
        deadline: float,
    ) -> None:
        catalog_path = codex_home / "model_catalog.json"
        last_error = "app-server initialization checks did not run"
        while time.monotonic() < deadline:
            rc = proc.poll()
            if rc is not None:
                tail = cls._log_tail(log_path)
                raise SmokeFailureError(
                    f"ragon-app exited ({rc}) before app-server checks completed:\n{tail}"
                )
            try:
                if stub.models_hits < 1:
                    raise SmokeFailureError("bundled ragon app-server never queried GET /v1/models")
                if not catalog_path.is_file():
                    raise SmokeFailureError(f"missing {catalog_path}")
                catalog_text = catalog_path.read_text(encoding="utf-8")
                if STUB_MODEL_ID not in catalog_text:
                    raise SmokeFailureError(
                        f"{catalog_path} does not list synthetic model {STUB_MODEL_ID!r}"
                    )
                cls.verify_process_tree(
                    proc.pid,
                    resolved_app_binary,
                    bundled_ragon,
                    proc_root,
                    require_loaded_apparmor=require_loaded_apparmor,
                )
                return
            except SmokeFailureError as exc:
                last_error = str(exc)
                time.sleep(0.2)
        tail = cls._log_tail(log_path)
        raise SmokeFailureError(f"{last_error}:\n{tail}")


def _parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Launch packaged Linux ragon-app under xvfb without --no-sandbox "
            "and verify .composer + app-server over CDP."
        )
    )
    parser.add_argument("app", help="Path or command name of ragon-app (e.g. /usr/bin/ragon-app)")
    parser.add_argument(
        "--require-apparmor",
        action="store_true",
        help="Require an AppArmor userns profile covering the resolved binary.",
    )
    parser.add_argument(
        "--audit-seconds",
        type=int,
        default=None,
        help="Optional RAGON_APP_AUDIT duration to verify after the CDP check.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=90.0,
        help="Overall verification timeout in seconds (default: 90).",
    )
    parser.add_argument(
        "--xvfb-server-args",
        default=os.environ.get("RAGON_SMOKE_XVFB_ARGS"),
        help="Optional server flags forwarded to xvfb-run -s.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """CLI entry point returning 0 on green CDP + sandbox verification and 1 on failure."""
    args = _parse_args(sys.argv[1:] if argv is None else argv)
    app_arg = Path(args.app)
    if not app_arg.is_absolute():
        found = shutil.which(args.app)
        if found is None:
            print(f"ragon-app smoke failed: {args.app!r} not found on PATH", file=sys.stderr)
            return 1
        app_arg = Path(found)
    try:
        summary = LinuxDebAppSmoke.run(
            app_arg,
            require_apparmor=args.require_apparmor,
            audit_seconds=args.audit_seconds,
            timeout_s=args.timeout,
            xvfb_server_args=args.xvfb_server_args,
        )
    except SmokeFailureError as exc:
        print(f"ragon-app smoke failed: {exc}", file=sys.stderr)
        return 1
    print(
        f"ragon-app smoke passed: url={summary['url']} "
        f"composer={summary['composer_width']:.0f}x{summary['composer_height']:.0f} "
        f"models_hits={summary['models_hits']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
