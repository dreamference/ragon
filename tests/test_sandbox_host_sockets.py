"""A sandboxed command at `/airgapped on` never reaches the host's control sockets.

Once a command in `ragon exec`'s workspace-write sandbox ran `docker restart` on the host:
the user is in the `docker` group, and a read-only bind of `/` does not stop a `connect()` to
`/run/docker.sock`, which is root on the host. Codex's sandbox helper denies every host control
socket that exists at `on` (`ragon_airgapped::host_sockets_at`, patch 0019), and bubblewrap masks each
one. At `off` the sandbox is Codex's own and the sockets stay reachable (owner's decision):
anything that can use Docker is root on the host. Full Access has no sandbox at either level, so
it reaches them too.
"""

import contextlib
import errno
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from collections.abc import Callable, Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

from dreamference.node.cluster_door import WEB_SOCKET
from dreamference.runner.codex_branded_builder import CODEX_SUBMODULE_DIR, CodexBrandedBuilder
from dreamference.vllm_server.model_gate import RELAY_SOCKET, RUNTIME_DIR
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL

REPO: Final[Path] = Path(__file__).resolve().parent.parent
LEAF_RS: Final[Path] = REPO / "ragon-rs" / "airgapped" / "src" / "lib.rs"
RELEASE_YML: Final[Path] = REPO / ".github" / "workflows" / "release.yml"
AIRGAPPED_NET_TEST_RS: Final[Path] = REPO / "ragon-rs" / "tests" / "airgapped_sandbox_network.rs"
POST_BUILD_AIRGAPPED_NET: Final[Path] = (
    REPO / "scripts" / "qa" / "post_build_airgapped_sandbox_network.sh"
)
RELEASE_BUILD_YML: Final[Path] = REPO / ".github" / "workflows" / "release-build.yml"
RELEASE_DRY_RUN_YML: Final[Path] = REPO / ".github" / "workflows" / "release-dry-run.yml"
POST_BUILD_WRAPPER: Final[Path] = REPO / "scripts" / "qa" / "post_build_sandbox_host_sockets.sh"
SUBMODULE_PRESENT: Final[bool] = (Path(CODEX_SUBMODULE_DIR) / "codex-rs").is_dir()
PROBE_SCRIPT: Final[str] = """
import errno
import json
import os
import socket
import stat
import sys
from pathlib import Path

targets = json.loads(sys.argv[1])
seal_path = sys.argv[2]
out_path = Path(sys.argv[3])
report = {"seal_readable": os.path.isfile(seal_path)}
for name, raw_path in targets.items():
    entry = {}
    try:
        st = os.stat(raw_path)
        entry["mode"] = oct(stat.S_IMODE(st.st_mode))
        entry["is_socket"] = stat.S_ISSOCK(st.st_mode)
    except OSError as exc:
        entry["stat_errno"] = errno.errorcode.get(exc.errno or -1, str(exc.errno))
        entry["is_socket"] = False
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3.0)
    try:
        sock.connect(raw_path)
        entry["connected"] = True
        entry["reply"] = sock.recv(64).decode("utf-8", "replace").strip()
    except OSError as exc:
        entry["connected"] = False
        entry["errno"] = errno.errorcode.get(exc.errno or -1, str(exc.errno))
    finally:
        sock.close()
    report[name] = entry
out_path.write_text(json.dumps(report), encoding="utf-8")
"""


def listed(name: str) -> list[str]:
    """The strings of one `pub const NAME: [&str; N]` array in the leaf crate."""
    text = LEAF_RS.read_text(encoding="utf-8")
    match = re.search(rf"pub const {name}: \[&str; \d+\] =\s*\[(.*?)\];", text, re.S)
    assert match, name
    return re.findall(r'"([^"]+)"', match.group(1))


def _require_built() -> bool:
    return os.environ.get("RAGON_REQUIRE_BUILT", "").strip().lower() in ("1", "true", "yes")


def _skip_or_fail(message: str) -> None:
    if _require_built():
        pytest.fail(message)
    pytest.skip(message)


def _check_bwrap_userns(bwrap: str) -> None:
    argv = [
        bwrap,
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--unshare-user",
        "--cap-drop",
        "ALL",
        "--",
        "/bin/true",
    ]
    preflight = subprocess.run(argv, capture_output=True, text=True, timeout=10, check=False)
    if preflight.returncode != 0:
        detail = (preflight.stderr or preflight.stdout).strip()
        _skip_or_fail(f"unprivileged bubblewrap user namespaces are unavailable: {detail}")


def _resolve_sandbox_prereqs() -> Path:
    """Resolve the built `ragon` binary and check Linux bubblewrap support."""
    if sys.platform != "linux":
        _skip_or_fail("Linux bubblewrap host-socket masking proof requires Linux")

    raw_bin = os.environ.get("RAGON_BIN", "").strip()
    if not raw_bin:
        _skip_or_fail("RAGON_BIN is not set; set it to a built ragon binary")

    ragon_bin = Path(raw_bin)
    if not (ragon_bin.is_file() and os.access(ragon_bin, os.X_OK)):
        _skip_or_fail(f"RAGON_BIN does not name an executable file: {ragon_bin}")

    bwrap = shutil.which("bwrap")
    if not bwrap:
        _skip_or_fail("bubblewrap (bwrap) is required for the live sandbox socket proof")

    assert bwrap is not None
    _check_bwrap_userns(bwrap)
    return ragon_bin.resolve()


@contextlib.contextmanager
def _short_runtime_dir() -> Iterator[Path]:
    """Create a disposable scratch root outside `/tmp` with short AF_UNIX socket paths.

    Codex's arg0 helper refuses `CODEX_HOME` inside `/tmp`, and AF_UNIX `sun_path` is capped at
    108 bytes on Linux, so we prefer `/var/tmp` or the parent of the current working directory.
    """
    candidates = [Path("/var/tmp"), Path.cwd().resolve().parent]
    base = next((p for p in candidates if p.is_dir() and os.access(p, os.W_OK)), None)
    with tempfile.TemporaryDirectory(prefix="rgn-sk-", dir=base) as raw:
        yield Path(raw).resolve()


def _accept_unix_loop(
    listener: socket.socket,
    key: str,
    hits: dict[str, int],
    stop_event: threading.Event,
) -> None:
    while not stop_event.is_set():
        try:
            conn, _ = listener.accept()
        except OSError:
            break
        with conn:
            if stop_event.is_set():
                break
            hits[key] += 1
            with contextlib.suppress(OSError):
                conn.sendall(f"SYNTHETIC-ACK:{key}\n".encode())


def _wake_and_join_unix_listener(
    srv: socket.socket,
    sock_path: Path,
    stop_event: threading.Event,
    thread: threading.Thread,
) -> None:
    stop_event.set()
    if thread.is_alive():
        with (
            contextlib.suppress(OSError),
            socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as wake,
        ):
            wake.settimeout(1.0)
            wake.connect(str(sock_path))
    with contextlib.suppress(OSError):
        srv.shutdown(socket.SHUT_RDWR)
    thread.join(timeout=5.0)
    with contextlib.suppress(OSError):
        srv.close()
    with contextlib.suppress(OSError):
        sock_path.unlink()
    if thread.is_alive():
        raise RuntimeError(f"disposable AF_UNIX listener thread did not exit: {thread.name}")


@contextlib.contextmanager
def _managed_unix_listener(
    sock_path: Path,
    key: str,
    hits: dict[str, int],
) -> Iterator[socket.socket]:
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        srv.bind(str(sock_path))
    except BaseException:
        srv.close()
        raise
    try:
        srv.listen(8)
    except BaseException:
        srv.close()
        with contextlib.suppress(OSError):
            sock_path.unlink()
        raise
    stop_event = threading.Event()
    thread = threading.Thread(
        target=_accept_unix_loop,
        args=(srv, key, hits, stop_event),
        name=f"disposable-unix-{key}",
        daemon=True,
    )
    thread.start()
    try:
        yield srv
    finally:
        _wake_and_join_unix_listener(srv, sock_path, stop_event, thread)


@contextlib.contextmanager
def _disposable_unix_sockets(
    runtime_dir: Path,
    more: dict[str, Path] | None = None,
) -> Iterator[tuple[dict[str, Path], dict[str, int], Path]]:
    """Bind disposable AF_UNIX listeners in `runtime_dir` and the `home` beside it (never real ones).

    `more` names further ones by their full path, which the caller chose in its own folder.
    """
    systemd_dir = runtime_dir / "systemd"
    systemd_dir.mkdir(parents=True, exist_ok=True)
    gate_dir = runtime_dir.parent / "home" / GATE_DIR_REL / RUNTIME_DIR
    gate_dir.mkdir(parents=True, exist_ok=True)
    door_socket = runtime_dir.parent / "home" / WEB_SOCKET.removeprefix("~/")
    door_socket.parent.mkdir(parents=True, exist_ok=True)
    codex_home = runtime_dir.parent / "home" / ".ragon"
    ext_dir = codex_home / "browser" / "ext"
    ext_dir.mkdir(parents=True, exist_ok=True)
    ext_dir.chmod(0o700)
    (codex_home / "jobs").mkdir(parents=True, exist_ok=True)
    seal_dir = runtime_dir / "ragon-airgapped"
    seal_dir.mkdir(parents=True, exist_ok=True)
    seal_file = seal_dir / "00000000-0000-0000-0000-000000000107"
    seal_file.write_text(f"{os.getpid()}\n", encoding="utf-8")

    paths = {
        "docker": runtime_dir / "docker.sock",
        "systemd": systemd_dir / "private",
        "unmasked": runtime_dir / "unmasked-peer.sock",
        "gate": gate_dir / RELAY_SOCKET,
        "door": door_socket,
        "browser": ext_dir / "link.sock",
        "supervisor": codex_home / "jobs" / "supervisor.sock",
        "app_server": codex_home / "app-server-control" / "app-server-control.sock",
        "web": codex_home / "web" / "run" / "app-server.sock",
    }
    for name in ("app_server", "web"):
        paths[name].parent.mkdir(parents=True, exist_ok=True)
    for name, path in (more or {}).items():
        path.parent.mkdir(parents=True, exist_ok=True)
        paths[name] = path
    hits = dict.fromkeys(paths, 0)
    with contextlib.ExitStack() as stack:
        for name, path in paths.items():
            stack.enter_context(_managed_unix_listener(path, name, hits))
        yield paths, hits, seal_file


def _sse_turn_payload(turn: int, cmd_str: str) -> bytes:
    if turn % 2 == 1:
        item: dict[str, Any] = {
            "type": "function_call",
            "id": f"fc_{turn}",
            "call_id": f"call_{turn}",
            "name": "exec_command",
            "arguments": json.dumps({"cmd": cmd_str}),
        }
    else:
        item = {
            "type": "message",
            "role": "assistant",
            "id": f"msg_{turn}",
            "content": [{"type": "output_text", "text": "probe complete"}],
        }
    events = [
        {"type": "response.created", "response": {"id": f"resp_{turn}"}},
        {"type": "response.output_item.done", "item": item},
        {
            "type": "response.completed",
            "response": {"id": f"resp_{turn}", "status": "completed", "output": [item]},
        },
    ]
    return "".join(f"data: {json.dumps(ev)}\n\n" for ev in events).encode("utf-8")


@contextlib.contextmanager
def _standin_model_server(cmd_str: str) -> Iterator[tuple[str, list[str]]]:
    """Run a loopback stand-in model server that asks `ragon exec` to run one shell command."""
    seen_paths: list[str] = []
    post_count = 0

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args: Any) -> None:
            return

        def do_GET(self) -> None:
            seen_paths.append(self.path)
            model = {
                "id": "stand-in/socket-model",
                "object": "model",
                "owned_by": "ragon",
                "max_model_len": 32768,
            }
            payload = json.dumps({"object": "list", "data": [model]}).encode("utf-8")
            self.send_response(200 if self.path.startswith("/v1/models") else 404)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_POST(self) -> None:
            nonlocal post_count
            seen_paths.append(self.path)
            length = int(self.headers.get("Content-Length", "0") or "0")
            _ = self.rfile.read(length)
            post_count += 1
            stream = _sse_turn_payload(post_count, cmd_str)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(stream)))
            self.end_headers()
            self.wfile.write(stream)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server_thread = threading.Thread(
        target=server.serve_forever,
        name="standin-socket-model-server",
        daemon=True,
    )
    server_thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}", seen_paths
    finally:
        server.shutdown()
        server.server_close()
        server_thread.join(timeout=5.0)


def _run_probe_at_level(
    ragon_bin: Path,
    scratch: Path,
    vllm_url: str,
    level: str,
    proxy_unix_sockets_allowed: bool,
    machine: list[str],
) -> dict[str, Any]:
    home = scratch / "home"
    codex_home = home / ".ragon"
    runtime_dir = scratch / "rt"
    workspace = scratch / "ws"
    out_file = workspace / "socket_probe.json"
    if out_file.exists():
        out_file.unlink()

    (workspace / "dreamference.toml").write_text(
        f'ragon_airgapped = "{level}"\n',
        encoding="utf-8",
    )
    config_text = (
        "[features.network_proxy]\nenabled = true\ndangerously_allow_all_unix_sockets = true\n"
        if proxy_unix_sockets_allowed
        else ""
    )
    (codex_home / "config.toml").write_text(config_text, encoding="utf-8")
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home),
        "CODEX_HOME": str(codex_home),
        "XDG_RUNTIME_DIR": str(runtime_dir),
        "DREAMFERENCE_VLLM_HOST": vllm_url,
        "DREAMFERENCE_RAGON_DOCS": "0",
        "DREAMFERENCE_RAGON_CODE_INDEX": "0",
    }
    completed = subprocess.run(
        [
            *machine,
            str(ragon_bin),
            "exec",
            "--ephemeral",
            "-s",
            "workspace-write",
            "-c",
            "features.code_mode=false",
            "run the socket probe",
        ],
        cwd=str(workspace),
        env=env,
        capture_output=True,
        text=True,
        timeout=45,
        check=False,
    )
    assert completed.returncode == 0, (
        f"ragon exec failed at level={level} (rc={completed.returncode}):\n{completed.stderr}"
    )
    assert out_file.is_file(), (
        f"sandboxed probe did not write output at level={level}:\n{completed.stderr}"
    )
    return json.loads(out_file.read_text(encoding="utf-8"))


def _assert_socket_probe_results(
    results: dict[str, dict[str, Any]],
    hit_counts: dict[str, dict[str, int]],
) -> None:
    # At `/airgapped off`, every user-reachable socket connects and exchanges bytes.
    names = set(results["off"]) - {"seal_readable"}
    assert names == set(results["on"]) - {"seal_readable"} == set(hit_counts["on"])
    assert names >= {
        *("docker", "systemd", "unmasked", "gate", "door"),
        *("browser", "supervisor", "app_server", "web"),
    }
    for name in sorted(names):
        assert results["off"][name]["connected"] is True, results["off"]
        assert results["off"][name]["reply"] == f"SYNTHETIC-ACK:{name}"
        assert results["off"][name]["is_socket"] is True
        assert hit_counts["off"][name] == 1
    assert results["off"]["seal_readable"] is True

    # At `/airgapped on`, the host control sockets (`docker.sock`, `systemd/private`, the model
    # gate's relay, #2166, the front door's `web.sock`, #2409, the browser pairing's `link.sock`, the
    # job supervisor's socket and both of the app-server's, #3563, and in a machine of the test's own
    # NetBird's daemon and the login manager of the user's login, #3561) are masked by bubblewrap
    # (mode 000 file/tmpfs, not a socket: `is_socket` proves the mask on its own) and connect() is
    # refused with 0 hits, by the mask (EACCES) or by seccomp before it (EPERM).
    allowed_errnos = (errno.errorcode[errno.EACCES], errno.errorcode[errno.EPERM])
    for name in sorted(names - {"unmasked"}):
        assert results["on"][name]["connected"] is False, results["on"]
        assert hit_counts["on"][name] == 0
        assert results["on"][name]["is_socket"] is False, results["on"][name]
        assert results["on"][name]["errno"] in allowed_errnos

    # Seals under `$XDG_RUNTIME_DIR/ragon-airgapped` stay readable inside the sandbox, and an
    # unmasked peer socket in the same runtime dir remains a visible socket inode.
    assert results["on"]["seal_readable"] is True
    assert results["on"]["unmasked"]["is_socket"] is True

    # No managed network proxy is given to a command started at `on` (patch 0058, #389), so its
    # `dangerously_allow_all_unix_sockets` opens nothing there: seccomp refuses the unmasked peer too.
    assert results["on"]["unmasked"]["connected"] is False, results["on"]
    assert results["on"]["unmasked"]["errno"] == errno.errorcode[errno.EPERM]
    assert hit_counts["on"]["unmasked"] == 0


def test_the_host_control_sockets_are_listed():
    host = listed("HOST_SOCKETS")
    for path in (
        "run/docker.sock",
        "run/containerd/containerd.sock",
        "run/podman",
        "run/dbus/system_bus_socket",
    ):
        assert path in host
    runtime = listed("HOST_SOCKETS_IN_RUNTIME_DIR")
    for name in ("bus", "systemd", "docker.sock", "podman", "ragon"):
        assert name in runtime
    # The model gate's relays to the app-server and `ragon web` (#2166), where the gate keeps them,
    # and the folder of the front door's web socket (#2409), where `cluster_door.py` expects it.
    assert listed("HOST_SOCKETS_IN_HOME") == [
        f"{GATE_DIR_REL}/{RUNTIME_DIR}",
        Path(WEB_SOCKET.removeprefix("~/")).parent.as_posix(),
    ]
    # The overlay network's daemon (#3563), at the address `node_pairing.py` asks it.
    assert {"run/netbird.sock", "var/run/netbird.sock"} <= set(host)
    # The air-gap seals stay readable: commands resolve their level from them.
    assert "ragon-airgapped" not in runtime


def test_the_sockets_of_the_ragon_home_are_listed_where_their_owners_keep_them():
    """#3563: the leaf crate cannot depend on the crates that make the sockets, so a moved one shows here."""
    rust = REPO / "ragon-rs"
    broker = (rust / "browser" / "src" / "ext_broker.rs").read_text(encoding="utf-8")
    assert 'home.join("browser").join("ext")' in broker
    assert 'broker_dir(home).join("link.sock")' in broker
    job_socket = (rust / "supervisor" / "src" / "job_socket.rs").read_text(encoding="utf-8")
    name = re.search(r'pub const SOCKET_NAME: &str = "([^"]+)";', job_socket)
    assert name
    live = (rust / "sync" / "src" / "live.rs").read_text(encoding="utf-8")
    assert 'join("app-server-control").join("app-server-control.sock")' in live
    web = (rust / "web" / "src" / "app_server.rs").read_text(encoding="utf-8")
    assert 'state_dir.join("run").join("app-server.sock")' in web
    assert listed("HOST_SOCKETS_IN_CODEX_HOME") == [
        "browser/ext",
        f"jobs/{name.group(1)}",
        "app-server-control/app-server-control.sock",
        "web/run/app-server.sock",
    ]


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_the_sandbox_helper_denies_them_at_on_only(tmp_path):
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "src"))
    helper = (
        tmp_path / "src" / "codex-rs" / "linux-sandbox" / "src" / "linux_run_main.rs"
    ).read_text(encoding="utf-8")
    body = helper[helper.index("fn resolve_permission_profile(") :]
    body = body[: body.index("Ok(EffectivePermissions")]
    # The command's level is resolved once, and both the network and the sockets follow it.
    assert "let on = ragon_airgapped::sealed_for_command();" in body
    assert "&mut permission_profile && on {" in body
    assert "NetworkSandboxPolicy::Restricted" in body
    # After the runtime permissions are derived, before they are used, whatever the profile.
    assert "ragon_airgapped::host_sockets_at(on)" in body
    assert "ragon_airgapped::host_sockets()" not in body
    # The sockets are sealed by the helper that denies them in the file-system policy.
    assert (
        "seal_file_system(&mut file_system_sandbox_policy, on, ragon_airgapped::host_sockets_at(on))"
        in body
    )
    assert "FileSystemAccessMode::Deny" in helper[helper.index("fn seal_file_system(") :]
    assert body.index("let on =") < body.index("to_runtime_permissions()")
    assert body.index("to_runtime_permissions()") < body.index(
        "ragon_airgapped::host_sockets_at(on)"
    )


def test_the_leaf_crate_masks_at_on_and_leaves_off_alone():
    text = LEAF_RS.read_text(encoding="utf-8")
    body = text[text.index("pub fn host_sockets_at(on: bool)") :]
    body = body[: body.index("\n}\n")]
    assert "if on { host_sockets() } else { Vec::new() }" in body


def test_the_patch_denies_the_sockets_only_at_on_without_the_submodule():
    # The check above needs the Codex submodule, which a test run's copy of the tree lacks, so the
    # patch's own lines are pinned here: the command's level is resolved once; at `on` its network
    # is cut, a full-write disk becomes a bubblewrap root that can still write (or bwrap would be
    # skipped, and with it the denials) and every socket found is denied; at `off` nothing changes.
    patch = (REPO / "codex-patches" / "0019-airgapped.patch").read_text(encoding="utf-8")
    helper = patch.split("+++ b/codex-rs/linux-sandbox/src/linux_run_main.rs\n", 1)[1]
    helper = helper.split("\ndiff --git ", 1)[0]
    added = [line[1:].strip() for line in helper.splitlines() if line.startswith("+")]
    assert "let on = ragon_airgapped::sealed_for_command();" in added
    cut = added.index(
        "if let PermissionProfile::Managed { network, .. } | PermissionProfile::External { network }"
        " = &mut permission_profile && on {"
    )
    assert added[cut + 1] == "*network = NetworkSandboxPolicy::Restricted;"
    assert (
        "seal_file_system(&mut file_system_sandbox_policy, on, ragon_airgapped::host_sockets_at(on));"
        in added
    )
    start = next(i for i, line in enumerate(added) if line.startswith("fn seal_file_system("))
    seal = added[start:]
    assert seal[1] == (
        "if on && matches!(policy.kind, codex_protocol::protocol::FileSystemSandboxKind::Unrestricted) {"
    )
    assert seal[2] == (
        "*policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry::new("
        "FileSystemPath::Special { value: FileSystemSpecialPath::Root }, FileSystemAccessMode::Write)]);"
    )
    assert seal[4].startswith("policy.entries.extend(sockets.into_iter()")
    assert seal[4].endswith(
        ".map(|p| FileSystemSandboxEntry::new(p.into(), FileSystemAccessMode::Deny)));"
    )


def test_airgapped_sandbox_network_post_build_wrapper_and_dry_run_wiring(tmp_path: Path) -> None:
    assert AIRGAPPED_NET_TEST_RS.is_file()
    assert POST_BUILD_AIRGAPPED_NET.is_file() and os.access(POST_BUILD_AIRGAPPED_NET, os.X_OK)
    missing = subprocess.run(
        ["bash", str(POST_BUILD_AIRGAPPED_NET), str(tmp_path / "missing-ragon")],
        capture_output=True,
        text=True,
        check=False,
    )
    assert missing.returncode == 2
    assert "not an executable file" in missing.stderr

    build = yaml.safe_load(RELEASE_BUILD_YML.read_text(encoding="utf-8"))
    on_block = build.get("on") or build.get(True)
    inputs = on_block["workflow_call"]["inputs"]
    assert inputs["check_airgapped_sandbox_network"]["type"] == "boolean"
    assert inputs["check_airgapped_sandbox_network"]["default"] is False
    steps = build["jobs"]["ragon"]["steps"]
    step = next(s for s in steps if s.get("if") == "${{ inputs.check_airgapped_sandbox_network }}")
    assert "scripts/qa/post_build_airgapped_sandbox_network.sh" in step["run"]

    dry_run = yaml.safe_load(RELEASE_DRY_RUN_YML.read_text(encoding="utf-8"))
    assert dry_run["jobs"]["build"]["with"]["check_airgapped_sandbox_network"] is True


class _UniqueKeyLoader(yaml.SafeLoader):
    pass


def _construct_unique_mapping(loader: _UniqueKeyLoader, node: yaml.MappingNode) -> dict[Any, Any]:
    loader.flatten_mapping(node)
    mapping: dict[Any, Any] = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=False)
        assert key not in mapping, f"duplicate YAML key {key!r}"
        mapping[key] = loader.construct_object(value_node, deep=False)
    return mapping


_UniqueKeyLoader.add_constructor(
    yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG,
    _construct_unique_mapping,
)


def _load_yaml_strict(path: Path) -> dict[str, Any]:
    loaded = yaml.load(path.read_text(encoding="utf-8"), Loader=_UniqueKeyLoader)
    assert isinstance(loaded, dict)
    return loaded


def test_prereqs_fail_closed_when_built_binary_is_required(monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setenv("RAGON_BIN", "")
    monkeypatch.delenv("RAGON_REQUIRE_BUILT", raising=False)
    with pytest.raises((pytest.skip.Exception, pytest.fail.Exception)) as skipped:
        _resolve_sandbox_prereqs()
    assert isinstance(skipped.value, pytest.skip.Exception)
    assert "RAGON_BIN is not set" in str(skipped.value)

    monkeypatch.setenv("RAGON_REQUIRE_BUILT", "1")
    with pytest.raises((pytest.skip.Exception, pytest.fail.Exception)) as failed:
        _resolve_sandbox_prereqs()
    assert isinstance(failed.value, pytest.fail.Exception)
    assert "RAGON_BIN is not set" in str(failed.value)


def test_post_build_wrapper_and_nightly_dry_run_wiring(tmp_path):
    assert POST_BUILD_WRAPPER.is_file()
    if os.name == "posix":
        assert os.access(POST_BUILD_WRAPPER, os.X_OK)
        bash_bin = shutil.which("bash")
        assert bash_bin is not None
        missing = subprocess.run(
            [bash_bin, str(POST_BUILD_WRAPPER), str(tmp_path / "missing-ragon")],
            capture_output=True,
            text=True,
            check=False,
        )
        assert missing.returncode == 2
        assert "not an executable file" in missing.stderr

        dummy_bin = tmp_path / "dummy-ragon"
        dummy_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        dummy_bin.chmod(0o755)
        no_bwrap = subprocess.run(
            [bash_bin, str(POST_BUILD_WRAPPER), str(dummy_bin)],
            env={"PATH": str(tmp_path)},
            capture_output=True,
            text=True,
            check=False,
        )
        assert no_bwrap.returncode == 2
        assert "bwrap is required" in no_bwrap.stderr

    build = _load_yaml_strict(RELEASE_BUILD_YML)
    on_block = build.get("on") or build.get(True)
    inputs = on_block["workflow_call"]["inputs"]
    assert inputs["check_sandbox_host_sockets"]["type"] == "boolean"
    assert inputs["check_sandbox_host_sockets"]["default"] is False
    steps = build["jobs"]["ragon"]["steps"]
    names = [s.get("name") for s in steps]
    step = next(s for s in steps if s.get("if") == "${{ inputs.check_sandbox_host_sockets }}")
    assert names.index("Build ragon") < steps.index(step) < names.index("Package")
    assert "apt-get update" in step["run"]
    assert "scripts/qa/post_build_sandbox_host_sockets.sh" in step["run"]

    dry_run = _load_yaml_strict(RELEASE_DRY_RUN_YML)
    assert dry_run["jobs"]["build"]["with"]["check_sandbox_host_sockets"] is True

    release = _load_yaml_strict(RELEASE_YML)
    assert release["jobs"]["build"]["with"]["check_sandbox_host_sockets"] is True


@pytest.mark.skipif(os.name != "posix", reason="disposable AF_UNIX socket listeners require POSIX")
def test_disposable_unix_sockets_wakes_and_joins_listener_threads_on_exit() -> None:
    before = set(threading.enumerate())
    with _short_runtime_dir() as scratch:
        runtime_dir = scratch / "rt"
        with _disposable_unix_sockets(runtime_dir) as (paths, hits, seal_file):
            assert seal_file.is_file()
            during = [t for t in threading.enumerate() if t not in before and t.is_alive()]
            assert len(during) == len(paths) == 9
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(3.0)
                client.connect(str(paths["docker"]))
                reply = client.recv(64)
            assert reply == b"SYNTHETIC-ACK:docker\n"
            assert hits == dict.fromkeys(paths, 0) | {"docker": 1}

        leaked = [t for t in during if t.is_alive()]
        assert leaked == []
        assert hits == dict.fromkeys(paths, 0) | {"docker": 1}
        for path in paths.values():
            assert not path.exists()


@pytest.mark.skipif(os.name != "posix", reason="disposable AF_UNIX socket listeners require POSIX")
def test_disposable_unix_sockets_cleans_up_earlier_listeners_when_later_bind_fails() -> None:
    before = set(threading.enumerate())
    with _short_runtime_dir() as scratch:
        runtime_dir = scratch / "rt"
        runtime_dir.mkdir(parents=True, exist_ok=True)
        colliding = runtime_dir / "unmasked-peer.sock"
        colliding.mkdir()

        with pytest.raises(OSError), _disposable_unix_sockets(runtime_dir):
            pytest.fail("fixture should fail when the third AF_UNIX bind collides")

        leaked = [t for t in threading.enumerate() if t not in before and t.is_alive()]
        assert leaked == []
        assert colliding.is_dir()
        for rel in ("docker.sock", "systemd/private"):
            sock_path = runtime_dir / rel
            assert not sock_path.exists()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as rebind:
                rebind.bind(str(sock_path))
            sock_path.unlink()


def _run_two_level_probe(
    ragon_bin: Path,
    scratch: Path,
    probe_file: Path,
    out_file: Path,
    proxy_unix_sockets_allowed: bool,
    machine: tuple[list[str], dict[str, tuple[Path, str]]] = ([], {}),
) -> tuple[dict[str, dict[str, Any]], dict[str, dict[str, int]], list[str]]:
    """Look at the disposable sockets from a sandboxed command at both levels.

    `machine` is what every program is started under, and the further sockets there: where each one is
    made and where it is found in that machine.
    """
    runtime_dir = scratch / "rt"
    prefix, further = machine
    with contextlib.ExitStack() as stack:
        sockets, hits, seal_file = stack.enter_context(
            _disposable_unix_sockets(
                runtime_dir, {name: made for name, (made, _) in further.items()}
            )
        )
        targets = {k: str(v) for k, v in sockets.items()}
        targets |= {name: found for name, (_, found) in further.items()}
        targets_json = json.dumps(targets)
        args_str = subprocess.list2cmdline([targets_json, str(seal_file), str(out_file)])
        cmd_str = f"{sys.executable} {probe_file} {args_str}"
        # Before any sandbox: each of them is there and answers, by the name that the command is given.
        before = scratch / "before.json"
        subprocess.run(
            [*prefix, sys.executable, str(probe_file), targets_json, str(seal_file), str(before)],
            check=True, timeout=60,
        )  # fmt: skip
        there = json.loads(before.read_text(encoding="utf-8"))
        for name in targets:
            assert there[name].get("reply") == f"SYNTHETIC-ACK:{name}", (name, there[name])
        vllm_url, seen_paths = stack.enter_context(_standin_model_server(cmd_str))
        results: dict[str, dict[str, Any]] = {}
        hit_counts: dict[str, dict[str, int]] = {}
        for level in ("off", "on"):
            hits.update(dict.fromkeys(hits, 0))
            results[level] = _run_probe_at_level(
                ragon_bin,
                scratch,
                vllm_url,
                level,
                proxy_unix_sockets_allowed,
                prefix,
            )
            hit_counts[level] = dict(hits)
            # Outside the sandbox, where the session and the gate run, the relay still answers.
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as outside:
                outside.settimeout(3.0)
                outside.connect(str(sockets["gate"]))
                assert outside.recv(64) == b"SYNTHETIC-ACK:gate\n"
        return results, hit_counts, seen_paths


@pytest.mark.installed_binary
@pytest.mark.parametrize("proxy_unix_sockets_allowed", [False, True])
def test_sandboxed_command_refuses_host_control_sockets_only_at_airgapped_on(
    proxy_unix_sockets_allowed: bool,
):
    """Run a real sandboxed command through `ragon exec` at `off` and `on` against disposable sockets.

    Two configurations are exercised:
    - `proxy_unix_sockets_allowed=False`: standard default session (`ragon exec -s workspace-write`).
    - `proxy_unix_sockets_allowed=True`: managed network proxy with
      `dangerously_allow_all_unix_sockets = true`. At `on` the proxy is withheld (patch 0058), so
      that setting opens no socket. That `docker.sock` and `systemd/private` are masked by patch
      0019's `seal_file_system` shows in their inode, which is no socket any more, while the
      unmasked peer's still is.
    """
    _shown_at_both_levels(proxy_unix_sockets_allowed)


def _shown_at_both_levels(
    proxy_unix_sockets_allowed: bool,
    a_machine: Callable[[Path], tuple[list[str], dict[str, tuple[Path, str]]]] | None = None,
) -> None:
    ragon_bin = _resolve_sandbox_prereqs()
    with _short_runtime_dir() as scratch:
        for rel in ("home", "home/.ragon", "rt", "ws"):
            (scratch / rel).mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "init", "-q"], cwd=str(scratch / "ws"), check=True)
        probe_file = scratch / "probe_client.py"
        probe_file.write_text(PROBE_SCRIPT, encoding="utf-8")
        out_file = scratch / "ws" / "socket_probe.json"
        results, hit_counts, seen_paths = _run_two_level_probe(
            ragon_bin,
            scratch,
            probe_file,
            out_file,
            proxy_unix_sockets_allowed,
            a_machine(scratch) if a_machine else ([], {}),
        )
        assert any(p.startswith("/v1/models") for p in seen_paths)
        assert any(p.startswith("/v1/responses") for p in seen_paths)
        _assert_socket_probe_results(results, hit_counts)


def _a_machine_with_a_login(scratch: Path) -> tuple[list[str], dict[str, tuple[Path, str]]]:
    """A `/run` of the test's own, with a login of this user and NetBird's daemon, both disposable.

    No socket of the real `/run` is in it, so nothing here can reach the real login manager.
    """
    login, found = scratch / "login", f"/run/user/{os.getuid()}"
    netbird = scratch / "netbird" / "netbird.sock"
    login.mkdir()
    netbird.parent.mkdir()
    login.chmod(0o700)
    bwrap = shutil.which("bwrap") or "bwrap"
    whole = [bwrap, "--dev-bind", "/", "/", "--die-with-parent", "--tmpfs", "/run"]
    nested = [bwrap, "--unshare-user", "--unshare-pid", "--ro-bind", "/", "/", "--proc", "/proc"]
    asked = subprocess.run(
        [*whole, "--", *nested, "--", "/bin/true"], capture_output=True, text=True, timeout=20
    )
    if asked.returncode != 0:
        _skip_or_fail(f"no machine of the test's own here, so nothing is shown: {asked.stderr}")
    machine = [
        *whole,
        "--bind",
        str(login),
        found,
        "--bind",
        str(netbird),
        "/run/netbird.sock",
        "--",
    ]
    return machine, {
        "login": (login / "systemd" / "private", f"{found}/systemd/private"),
        "netbird": (netbird, "/run/netbird.sock"),
    }


@pytest.mark.installed_binary
def test_a_command_at_airgapped_on_reaches_no_login_manager_and_no_netbird():
    """#3561, #3563: the environment names a runtime folder of its own, and the login's is masked too."""
    _shown_at_both_levels(False, _a_machine_with_a_login)
