"""Real tests for Linux packaged `.deb` `ragon-app` startup, CDP `.composer`, and AppArmor sandbox.

Covers `scripts/ci/linux_deb_app_smoke.py`, `.github/workflows/release-build.yml`, and
`scripts/qa/desktop_linux_qa.sh` (tracker #19 / fake-tests audit row 98).
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import subprocess
import sys
import textwrap
import time
from collections.abc import Callable
from pathlib import Path
from types import ModuleType
from typing import Any, Final

import pytest
import yaml

if sys.platform == "win32":
    pytest.skip("the smoke run needs a Linux .deb, Xvfb and AppArmor", allow_module_level=True)

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
SMOKE_SCRIPT: Final[Path] = ROOT / "scripts" / "ci" / "linux_deb_app_smoke.py"
QA_SCRIPT: Final[Path] = ROOT / "scripts" / "qa" / "desktop_linux_qa.sh"
RELEASE_BUILD_YML: Final[Path] = ROOT / ".github" / "workflows" / "release-build.yml"
WS_GUID: Final[str] = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
# A loaded machine takes many seconds to start the synthetic app. A run that succeeds or sees
# its fault returns at once, so this allowance costs nothing unless something hangs.
STARTUP_ALLOWANCE_S: Final[float] = 120.0
# How long a control whose fault only shows as a timeout keeps checking a started app.
CHECK_WINDOW_S: Final[float] = 5.0


def _load_smoke_module() -> ModuleType:
    spec = importlib.util.spec_from_file_location("linux_deb_app_smoke", SMOKE_SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def _write_exec(path: Path, body: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)
    return path


def _build_synthetic_deb_rig(  # noqa: PLR0913 - one knob per negative control
    tmp_path: Path,
    *,
    exit_at_bootstrap: bool = False,
    dom_payload: dict[str, Any] | None = None,
    emit_exception: str | None = None,
    query_models: bool = True,
    write_catalog: bool = True,
    spawn_bundled_app_server: bool = True,
    use_external_ragon: bool = False,
    renderer_seccomp: int = 2,
    renderer_nspid: str = "204\t1",
    inject_child_no_sandbox: bool = False,
    inject_renderer_flag: str | None = None,
    apparmor_profile_text: str | None = None,
    kernel_apparmor_active: bool = True,
    app_attr_current: str = "ragon (unconfined)",
    caller_attr_current: str = "unconfined",
    ship_suid_helper: bool = False,
    audit_exit_code: int = 0,
    startup_delay_s: float = 0.0,
) -> dict[str, Any]:
    """Create a disposable packaged `.deb` layout, fake `/proc`, `xvfb-run`, and loopback CDP app."""
    usr_lib = tmp_path / "pkg" / "usr" / "lib" / "ragon"
    usr_bin = tmp_path / "pkg" / "usr" / "bin"
    bin_dir = tmp_path / "bin"
    proc_root = tmp_path / "proc"
    apparmor_dir = tmp_path / "apparmor.d"
    securityfs = tmp_path / "securityfs" / "apparmor"
    userns_sysctl = tmp_path / "apparmor_restrict_unprivileged_userns"

    apparmor_dir.mkdir(parents=True)
    proc_root.mkdir(parents=True)
    (proc_root / "self" / "attr").mkdir(parents=True)
    (proc_root / "self" / "attr" / "current").write_text(
        f"{caller_attr_current}\n", encoding="utf-8"
    )
    userns_sysctl.write_text("1\n", encoding="utf-8")
    if kernel_apparmor_active:
        securityfs.mkdir(parents=True)
        (securityfs / "profiles").write_text("ragon (unconfined)\n", encoding="utf-8")

    app_binary = usr_lib / "Ragon"
    bundled_ragon = usr_lib / "resources" / "ragon"
    external_ragon = tmp_path / "external" / "ragon"
    wrapper = usr_bin / "ragon-app"

    if ship_suid_helper:
        usr_lib.mkdir(parents=True, exist_ok=True)
        (usr_lib / "chrome-sandbox").write_text("", encoding="utf-8")

    _write_exec(
        bundled_ragon,
        "#!/bin/sh\nexit 0\n",
    )
    _write_exec(
        external_ragon,
        "#!/bin/sh\nexit 0\n",
    )

    dom_json = json.dumps(
        dom_payload
        if dom_payload is not None
        else {
            "url": "app://-/index.html",
            "readyState": "complete",
            "hasComposer": True,
            "hasTextarea": True,
            "hasUnreachable": False,
            "width": 680,
            "height": 116,
            "errorBanner": False,
        }
    )
    server_exe = str(external_ragon.resolve() if use_external_ragon else bundled_ragon.resolve())

    app_script = f"#!{sys.executable}\n" + textwrap.dedent(
        f"""\
            import base64
            import hashlib
            import json
            import os
            import signal
            import socket
            import struct
            import sys
            import time
            import urllib.request
            from pathlib import Path

            PROC_ROOT = Path({str(proc_root)!r})
            APP_BIN = Path({str(app_binary)!r}).resolve()
            SERVER_EXE = Path({server_exe!r})
            DOM_PAYLOAD = json.loads({dom_json!r})
            EMIT_EXCEPTION = {emit_exception!r}
            EXIT_AT_BOOTSTRAP = {exit_at_bootstrap!r}
            QUERY_MODELS = {query_models!r}
            WRITE_CATALOG = {write_catalog!r}
            SPAWN_APP_SERVER = {spawn_bundled_app_server!r}
            RENDERER_SECCOMP = {renderer_seccomp!r}
            RENDERER_NSPID = {renderer_nspid!r}
            INJECT_NO_SANDBOX = {inject_child_no_sandbox!r}
            RENDERER_FLAGS = {[inject_renderer_flag] if inject_renderer_flag else []!r}
            APP_ATTR = {app_attr_current!r}
            AUDIT_EXIT_CODE = {audit_exit_code!r}
            WS_GUID = {WS_GUID!r}

            if os.environ.get("RAGON_APP_AUDIT"):
                if EXIT_AT_BOOTSTRAP:
                    sys.exit(1)
                if QUERY_MODELS:
                    host = os.environ["DREAMFERENCE_VLLM_HOST"]
                    urllib.request.urlopen(f"{{host}}/v1/models", timeout=5).read()
                sys.exit(AUDIT_EXIT_CODE)

            if EXIT_AT_BOOTSTRAP:
                sys.exit(1)

            time.sleep({startup_delay_s!r})

            my_pid = os.getpid()
            parent_pid = os.getppid()

            def write_proc(pid, ppid, cmdline, exe_target, seccomp=0, nspid=None, attr="unconfined", sep=b"\\0"):
                entry = PROC_ROOT / str(pid)
                (entry / "attr").mkdir(parents=True, exist_ok=True)
                (entry / "cmdline").write_bytes(sep.join(s.encode() for s in cmdline) + b"\\0")
                status_lines = [
                    f"Pid:\\t{{pid}}",
                    f"PPid:\\t{{ppid}}",
                    f"Seccomp:\\t{{seccomp}}",
                    f"NSpid:\\t{{nspid or pid}}",
                ]
                (entry / "status").write_text("\\n".join(status_lines) + "\\n", encoding="utf-8")
                (entry / "attr" / "current").write_text(f"{{attr}}\\n", encoding="utf-8")
                exe_link = entry / "exe"
                if exe_link.exists() or exe_link.is_symlink():
                    exe_link.unlink()
                exe_link.symlink_to(exe_target)

            write_proc(parent_pid, 1, ["xvfb-run", "-a", str(APP_BIN)], Path("/bin/sh"))
            main_cmd = [str(APP_BIN), *sys.argv[1:]]
            if INJECT_NO_SANDBOX:
                main_cmd.append("--no-sandbox")
            write_proc(my_pid, parent_pid, main_cmd, APP_BIN, attr=APP_ATTR)
            write_proc(
                my_pid + 100000,
                my_pid,
                [str(APP_BIN), "--type=renderer", *RENDERER_FLAGS, "--lang=en-US"],
                APP_BIN,
                seccomp=RENDERER_SECCOMP,
                nspid=RENDERER_NSPID,
                attr=APP_ATTR,
                sep=b" ",  # Chromium rewrites its children's argv into one spaced string
            )
            if SPAWN_APP_SERVER:
                write_proc(
                    my_pid + 100001,
                    my_pid,
                    [str(SERVER_EXE), "-c", "features.code_mode_host=true", "app-server"],
                    SERVER_EXE,
                )

            if QUERY_MODELS:
                host = os.environ["DREAMFERENCE_VLLM_HOST"]
                raw = urllib.request.urlopen(f"{{host}}/v1/models", timeout=5).read()
                data = json.loads(raw.decode("utf-8"))
                model_id = data["data"][0]["id"]
                if WRITE_CATALOG:
                    codex_home = Path(os.environ["CODEX_HOME"])
                    codex_home.mkdir(parents=True, exist_ok=True)
                    (codex_home / "model_catalog.json").write_text(
                        json.dumps({{"models": [{{"id": model_id, "slug": model_id}}]}}),
                        encoding="utf-8",
                    )

            listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("127.0.0.1", 0))
            listener.listen(4)
            port = listener.getsockname()[1]
            sys.stderr.write(
                f"DevTools listening on ws://127.0.0.1:{{port}}/devtools/browser/test-browser\\n"
            )
            sys.stderr.flush()

            def recv_exact(conn, n):
                buf = bytearray()
                while len(buf) < n:
                    chunk = conn.recv(n - len(buf))
                    if not chunk:
                        raise EOFError
                    buf.extend(chunk)
                return bytes(buf)

            def recv_ws_json(conn):
                b0, b1 = recv_exact(conn, 2)
                opcode = b0 & 0x0F
                if opcode == 0x8:
                    raise EOFError
                masked = bool(b1 & 0x80)
                length = b1 & 0x7F
                if length == 126:
                    (length,) = struct.unpack("!H", recv_exact(conn, 2))
                elif length == 127:
                    (length,) = struct.unpack("!Q", recv_exact(conn, 8))
                mask = recv_exact(conn, 4) if masked else b""
                payload = recv_exact(conn, length)
                if masked:
                    payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
                return json.loads(payload.decode("utf-8"))

            def send_ws_json(conn, obj):
                raw = json.dumps(obj).encode("utf-8")
                header = bytearray([0x81])
                if len(raw) < 126:
                    header.append(len(raw))
                elif len(raw) < 65536:
                    header.extend(struct.pack("!BH", 126, len(raw)))
                else:
                    header.extend(struct.pack("!BQ", 127, len(raw)))
                conn.sendall(bytes(header) + raw)

            signal.signal(signal.SIGTERM, lambda *_a: sys.exit(0))
            conn, _addr = listener.accept()
            req = b""
            while b"\\r\\n\\r\\n" not in req:
                chunk = conn.recv(4096)
                if not chunk:
                    sys.exit(0)
                req += chunk
            key = ""
            for line in req.decode("iso-8859-1").split("\\r\\n"):
                if line.lower().startswith("sec-websocket-key:"):
                    key = line.split(":", 1)[1].strip()
            accept = base64.b64encode(
                hashlib.sha1((key + WS_GUID).encode("ascii")).digest()
            ).decode("ascii")
            conn.sendall(
                (
                    "HTTP/1.1 101 Switching Protocols\\r\\n"
                    "Upgrade: websocket\\r\\n"
                    "Connection: Upgrade\\r\\n"
                    f"Sec-WebSocket-Accept: {{accept}}\\r\\n\\r\\n"
                ).encode("ascii")
            )
            try:
                while True:
                    msg = recv_ws_json(conn)
                    cid = msg["id"]
                    method = msg["method"]
                    sid = msg.get("sessionId")
                    if method == "Target.getTargets":
                        res = {{
                            "targetInfos": [
                                {{
                                    "targetId": "page-1",
                                    "type": "page",
                                    "url": DOM_PAYLOAD.get("url", "app://-/index.html"),
                                }}
                            ]
                        }}
                    elif method == "Target.attachToTarget":
                        res = {{"sessionId": "sess-1"}}
                    elif method == "Runtime.enable":
                        if EMIT_EXCEPTION:
                            send_ws_json(
                                conn,
                                {{
                                    "method": "Runtime.exceptionThrown",
                                    "sessionId": sid,
                                    "params": {{
                                        "exceptionDetails": {{"text": EMIT_EXCEPTION}}
                                    }},
                                }},
                            )
                        res = {{}}
                    elif method == "Runtime.evaluate":
                        res = {{"result": {{"type": "object", "value": DOM_PAYLOAD}}}}
                    else:
                        res = {{}}
                    reply = {{"id": cid, "result": res}}
                    if sid:
                        reply["sessionId"] = sid
                    send_ws_json(conn, reply)
            except EOFError:
                pass
            while True:
                time.sleep(0.2)
            """
    )
    _write_exec(app_binary, app_script)
    _write_exec(
        wrapper,
        f'#!/bin/sh\nexec "{app_binary}" "$@"\n',
    )

    resolved_app = app_binary.resolve()
    if apparmor_profile_text is None:
        (apparmor_dir / "ragon").write_text(
            f'abi <abi/4.0>,\nprofile ragon "{resolved_app}" flags=(unconfined) {{\n  userns,\n}}\n',
            encoding="utf-8",
        )
    elif apparmor_profile_text:
        (apparmor_dir / "ragon").write_text(apparmor_profile_text, encoding="utf-8")

    aa_marker = tmp_path / "aa_exec_called"
    _write_exec(
        bin_dir / "aa-exec",
        textwrap.dedent(
            f"""\
            #!/bin/sh
            echo "$*" > "{aa_marker}"
            while [ $# -gt 0 ]; do
              if [ "$1" = "--" ]; then shift; break; fi
              shift
            done
            exec "$@"
            """
        ),
    )
    _write_exec(
        bin_dir / "xvfb-run",
        textwrap.dedent(
            """\
            #!/bin/sh
            while [ $# -gt 0 ]; do
              case "$1" in
                -a) shift ;;
                -s) shift 2 ;;
                *) break ;;
              esac
            done
            export DISPLAY=:99
            exec "$@"
            """
        ),
    )

    base_env = {"PATH": f"{bin_dir}:{os.environ.get('PATH', '/usr/bin:/bin')}"}
    return {
        "wrapper": wrapper,
        "app_binary": resolved_app,
        "apparmor_dir": apparmor_dir,
        "securityfs": securityfs,
        "userns_sysctl": userns_sysctl,
        "proc_root": proc_root,
        "base_env": base_env,
        "aa_marker": aa_marker,
    }


def test_smoke_passes_when_deb_app_renders_composer_initializes_app_server_and_sandboxes(
    tmp_path: Path,
) -> None:
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path)
    summary = smoke.LinuxDebAppSmoke.run(
        rig["wrapper"],
        require_apparmor=True,
        audit_seconds=1,
        timeout_s=STARTUP_ALLOWANCE_S,
        apparmor_dir=rig["apparmor_dir"],
        apparmor_securityfs=rig["securityfs"],
        userns_sysctl=rig["userns_sysctl"],
        proc_root=rig["proc_root"],
        base_env=rig["base_env"],
    )
    assert summary["ok"] is True
    assert summary["url"] == "app://-/index.html"
    assert summary["composer_width"] == 680
    assert summary["composer_height"] == 116
    assert summary["models_hits"] >= 2


def test_smoke_drops_permissive_caller_profile_via_aa_exec(tmp_path: Path) -> None:
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path, caller_attr_current="pycharm (unconfined)")
    summary = smoke.LinuxDebAppSmoke.run(
        rig["wrapper"],
        require_apparmor=True,
        timeout_s=STARTUP_ALLOWANCE_S,
        apparmor_dir=rig["apparmor_dir"],
        apparmor_securityfs=rig["securityfs"],
        userns_sysctl=rig["userns_sysctl"],
        proc_root=rig["proc_root"],
        base_env=rig["base_env"],
    )
    assert summary["ok"] is True
    assert rig["aa_marker"].read_text(encoding="utf-8").startswith("-p unconfined --")


def test_smoke_fails_on_bootstrap_exit_1_mutation(tmp_path: Path) -> None:
    """Negative control matching tracker #19: `app.exit(1)` at `bootstrap.ts:23` fails loudly."""
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path, exit_at_bootstrap=True)
    with pytest.raises(smoke.SmokeFailureError, match=r"exited \(1\) before opening its CDP"):
        smoke.LinuxDebAppSmoke.run(
            rig["wrapper"],
            require_apparmor=True,
            timeout_s=STARTUP_ALLOWANCE_S,
            apparmor_dir=rig["apparmor_dir"],
            apparmor_securityfs=rig["securityfs"],
            userns_sysctl=rig["userns_sysctl"],
            proc_root=rig["proc_root"],
            base_env=rig["base_env"],
        )


@pytest.mark.parametrize(
    ("kwargs", "pattern"),
    [
        ({"apparmor_profile_text": ""}, "no AppArmor userns profile"),
        (
            {"apparmor_profile_text": 'profile ragon "/usr/lib/ragon/Ragon" {\n}\n'},
            "no AppArmor userns profile",
        ),
        (
            {"app_attr_current": "unconfined"},
            "did not attach to a loaded AppArmor profile",
        ),
        ({"ship_suid_helper": True}, "unexpectedly ships SUID sandbox helper"),
        ({"inject_child_no_sandbox": True}, "forbidden sandbox-disabling flag"),
        ({"inject_renderer_flag": "--no-sandbox"}, "forbidden sandbox-disabling flag"),
        ({"inject_renderer_flag": "--disable-gpu-sandbox"}, "forbidden sandbox-disabling flag"),
        ({"renderer_seccomp": 0}, "not running in seccomp\\+userns sandbox"),
        ({"renderer_nspid": "204"}, "not running in seccomp\\+userns sandbox"),
        ({"emit_exception": "ReferenceError: broken bundle"}, "uncaught renderer exception"),
        (
            {
                "dom_payload": {
                    "url": "app://-/index.html",
                    "readyState": "complete",
                    "hasComposer": False,
                    "hasTextarea": False,
                    "hasUnreachable": False,
                    "width": 0,
                    "height": 0,
                    "errorBanner": False,
                }
            },
            r"timed out waiting for \.composer",
        ),
        (
            {
                "dom_payload": {
                    "url": "app://-/index.html",
                    "readyState": "complete",
                    "hasComposer": True,
                    "hasTextarea": True,
                    "hasUnreachable": True,
                    "width": 640,
                    "height": 100,
                    "errorBanner": False,
                }
            },
            "error banner",
        ),
        ({"query_models": False}, "never queried GET /v1/models"),
        ({"write_catalog": False}, "model_catalog\\.json"),
        ({"use_external_ragon": True}, "bundled app-server .* was not found"),
    ],
)
def test_smoke_fails_each_negative_control(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, kwargs: dict[str, Any], pattern: str
) -> None:
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path, **kwargs)
    _start_check_window_when_app_listens(smoke, monkeypatch)
    with pytest.raises(smoke.SmokeFailureError, match=pattern):
        _run_negative_control(smoke, rig)


def _start_check_window_when_app_listens(
    smoke: ModuleType, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Give each check after the CDP endpoint its own window, so start-up time is not taken from it.

    The smoke run has one deadline, taken before launch. Both checks receive it as their last
    argument; here each gets a fresh one when it begins.
    """
    app_smoke = smoke.LinuxDebAppSmoke

    def windowed(check: Callable[..., Any]) -> Callable[..., Any]:
        return lambda *args: check(*args[:-1], time.monotonic() + CHECK_WINDOW_S)

    for name in ("_verify_over_cdp", "_verify_app_server_initialized"):
        monkeypatch.setattr(app_smoke, name, windowed(getattr(app_smoke, name)))


def _run_negative_control(smoke: ModuleType, rig: dict[str, Any]) -> None:
    smoke.LinuxDebAppSmoke.run(
        rig["wrapper"],
        require_apparmor=True,
        timeout_s=STARTUP_ALLOWANCE_S,
        apparmor_dir=rig["apparmor_dir"],
        apparmor_securityfs=rig["securityfs"],
        userns_sysctl=rig["userns_sysctl"],
        proc_root=rig["proc_root"],
        base_env=rig["base_env"],
    )


@pytest.mark.parametrize(
    ("kwargs", "pattern"),
    [
        (
            {
                "dom_payload": {
                    "url": "app://-/index.html",
                    "readyState": "complete",
                    "hasComposer": True,
                    "hasTextarea": True,
                    "hasUnreachable": True,
                    "width": 640,
                    "height": 100,
                    "errorBanner": False,
                }
            },
            "error banner",
        ),
        ({"write_catalog": False}, "model_catalog\\.json"),
    ],
    ids=["error_banner", "model_catalog"],
)
def test_smoke_negative_controls_wait_out_a_slow_start(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, kwargs: dict[str, Any], pattern: str
) -> None:
    """A loaded machine starts the app later than the check window is long (tracker #1536)."""
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path, startup_delay_s=CHECK_WINDOW_S + 1.0, **kwargs)
    _start_check_window_when_app_listens(smoke, monkeypatch)
    began = time.monotonic()
    with pytest.raises(smoke.SmokeFailureError, match=pattern):
        _run_negative_control(smoke, rig)
    # A control whose fault shows only as a timeout ends with its window, not the start allowance.
    assert time.monotonic() - began < STARTUP_ALLOWANCE_S / 2


@pytest.mark.parametrize(
    ("extra_env", "pattern"),
    [
        ({"ELECTRON_DISABLE_SANDBOX": "1"}, "ELECTRON_DISABLE_SANDBOX"),
        ({"CHROME_DEVEL_SANDBOX": "/opt/google/chrome/chrome-sandbox"}, "CHROME_DEVEL_SANDBOX"),
        ({"RAGON_E2E_APP_ARGS": "--no-sandbox"}, "RAGON_E2E_APP_ARGS"),
    ],
)
def test_smoke_refuses_sandbox_bypass_environment(
    tmp_path: Path, extra_env: dict[str, str], pattern: str
) -> None:
    smoke = _load_smoke_module()
    rig = _build_synthetic_deb_rig(tmp_path)
    env = {**rig["base_env"], **extra_env}
    with pytest.raises(smoke.SmokeFailureError, match=pattern):
        smoke.LinuxDebAppSmoke.run(
            rig["wrapper"],
            require_apparmor=True,
            timeout_s=5.0,
            apparmor_dir=rig["apparmor_dir"],
            apparmor_securityfs=rig["securityfs"],
            userns_sysctl=rig["userns_sysctl"],
            proc_root=rig["proc_root"],
            base_env=env,
        )


def test_release_build_workflow_launches_installed_deb_over_cdp_without_no_sandbox() -> None:
    workflow = yaml.safe_load(RELEASE_BUILD_YML.read_text(encoding="utf-8"))
    steps = workflow["jobs"]["desktop"]["steps"]
    by_name = {step.get("name"): step for step in steps if "name" in step}

    version_step = by_name["ragon-app answers after an install"]["run"]
    assert "--no-sandbox" not in version_step
    assert "ELECTRON_DISABLE_SANDBOX" not in version_step
    assert "apparmor_parser -r -T -W /etc/apparmor.d/ragon" in version_step
    assert "kernel.apparmor_restrict_unprivileged_userns=1" in version_step
    assert "/usr/bin/ragon-app --version" in version_step

    audit_step = by_name["Installed app starts, mounts its window and reaches ragon"]["run"]
    smoke_step = by_name["Installed app renders its composer over CDP inside the sandbox"]["run"]
    for step in (audit_step, smoke_step):
        assert "--no-sandbox" not in step
        assert "ELECTRON_DISABLE_SANDBOX" not in step
    assert "RAGON_APP_AUDIT=12" in audit_step
    assert (
        "python3 scripts/ci/linux_deb_app_smoke.py --require-apparmor /usr/bin/ragon-app"
        in smoke_step
    )


def _run_qa_app_leg(  # noqa: PLR0913 - one knob per QA-leg case
    tmp_path: Path,
    *,
    create_fresh: bool = False,
    profile_fresh: bool = False,
    create_system: bool = False,
    profile_system: bool = False,
    smoke_exit: int = 0,
    userns_restricted: str = "1",
) -> dict[str, Any]:
    text = QA_SCRIPT.read_text(encoding="utf-8")
    helpers = "\n".join(
        re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)  # type: ignore[union-attr]
        for name in ("result", "started", "since", "app_covered", "app_leg")
    )
    scratch_home = tmp_path / "scratch-home"
    real_home = tmp_path / "real-home"
    apparmor_dir = tmp_path / "apparmor.d"
    sysctl_file = tmp_path / "sysctl"
    apparmor_dir.mkdir(parents=True)
    sysctl_file.write_text(f"{userns_restricted}\n", encoding="utf-8")

    fresh_bin = scratch_home / ".local" / "share" / "ragon" / "app" / "Ragon"
    fresh_link = scratch_home / ".local" / "bin" / "ragon-app"
    if create_fresh:
        _write_exec(fresh_bin.parent / "resources" / "ragon", "#!/bin/sh\nexit 0\n")
        _write_exec(fresh_bin, "#!/bin/sh\nexit 0\n")
        fresh_link.parent.mkdir(parents=True, exist_ok=True)
        fresh_link.symlink_to(fresh_bin)
        if profile_fresh:
            (apparmor_dir / "ragon-unpacked").write_text(
                f'profile ragon-unpacked "{fresh_bin.resolve()}" flags=(unconfined) {{\n  userns,\n}}\n',
                encoding="utf-8",
            )

    sys_bin = tmp_path / "usr" / "lib" / "ragon" / "Ragon"
    sys_wrapper = tmp_path / "usr" / "bin" / "ragon-app"
    if create_system:
        _write_exec(sys_bin.parent / "resources" / "ragon", "#!/bin/sh\nexit 0\n")
        _write_exec(sys_bin, "#!/bin/sh\nexit 0\n")
        _write_exec(sys_wrapper, f'#!/bin/sh\nexec {sys_bin} "$@"\n')
        if profile_system:
            (apparmor_dir / "ragon").write_text(
                f'profile ragon "{sys_bin.resolve()}" flags=(unconfined) {{\n  userns,\n}}\n',
                encoding="utf-8",
            )

    fake_smoke = _write_exec(
        tmp_path / "fake_smoke.py",
        textwrap.dedent(
            f"""\
            import sys
            print("ARGS=" + " ".join(sys.argv[1:]))
            if {smoke_exit} == 0:
                print("ragon-app smoke passed: url=app://-/index.html composer=680x116 models_hits=1")
            else:
                print("ragon-app smoke failed: bootstrap exit 1", file=sys.stderr)
            sys.exit({smoke_exit})
            """
        ),
    )

    driver = (
        f'SCRATCH_HOME="{scratch_home}" REAL_HOME="{real_home}" HOME="{real_home}"\n'
        f'QA_SYSTEM_RAGON_APP="{sys_wrapper}" QA_APPARMOR_DIR="{apparmor_dir}" QA_USERNS_SYSCTL="{sysctl_file}"\n'
        f"{helpers}\n"
        f'app_leg "{fake_smoke}"\n'
    )
    done = subprocess.run(
        ["bash", "-uo", "pipefail", "-c", driver],
        capture_output=True,
        text=True,
        check=True,
    )
    line = next(row for row in done.stdout.splitlines() if row.startswith("QA-RESULT "))
    record = dict(json.loads(line[len("QA-RESULT ") :]))
    record["raw_stdout"] = done.stdout
    return record


@pytest.mark.skipif(
    sys.platform == "darwin",
    reason="desktop_linux_qa.sh is Linux-only: app_covered needs GNU `xargs -d`, BSD xargs has none",
)
def test_desktop_linux_qa_app_leg_prefers_profiled_install_and_passes(tmp_path: Path) -> None:
    record = _run_qa_app_leg(
        tmp_path,
        create_fresh=True,
        profile_fresh=False,
        create_system=True,
        profile_system=True,
        smoke_exit=0,
    )
    assert record["status"] == "pass"
    assert "the system .deb install" in record["detail"]
    assert "--require-apparmor" in record["raw_stdout"]


def test_desktop_linux_qa_app_leg_fails_when_smoke_fails_or_unprofiled(tmp_path: Path) -> None:
    record = _run_qa_app_leg(
        tmp_path,
        create_fresh=True,
        profile_fresh=False,
        create_system=False,
        smoke_exit=1,
    )
    assert record["status"] == "fail"
    assert "unprofiled" in record["detail"]
    assert "bootstrap exit 1" in record["detail"]


def test_desktop_linux_qa_app_leg_skips_only_when_no_app_installed(tmp_path: Path) -> None:
    record = _run_qa_app_leg(tmp_path)
    assert record["status"] == "skip"
    assert "no packaged ragon-app installed" in record["detail"]


@pytest.mark.installed_binary
def test_installed_linux_deb_app_starts_sandboxed_and_renders_composer_over_cdp() -> None:
    app_bin = os.environ.get("RAGON_DEB_APP_BIN", "")
    if not app_bin:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("RAGON_RELEASE_GATE=1 requires RAGON_DEB_APP_BIN")
        pytest.skip("set RAGON_DEB_APP_BIN to verify a packaged Linux .deb ragon-app")
    smoke = _load_smoke_module()
    summary = smoke.LinuxDebAppSmoke.run(
        Path(app_bin),
        require_apparmor=os.environ.get("RAGON_DEB_REQUIRE_APPARMOR", "1") == "1",
    )
    assert summary["ok"] is True
    assert summary["composer_width"] > 0 and summary["composer_height"] > 0
