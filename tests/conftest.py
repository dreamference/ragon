"""Guards shared by every test: nothing may touch the machine.

Guards shared by every test: nothing may touch the machine's containers, services or the real
home folder.

Below: no real `docker` command that changes something, no sudo and no systemd unit.
"""

import atexit
import contextlib
import errno
import functools
import http.server
import importlib.abc
import ipaddress
import itertools
import os
import re
import shlex
import shutil
import socket
import socketserver
import stat
import subprocess
import sys
import tempfile
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path
from types import ModuleType
from weakref import WeakKeyDictionary

import pytest
from psi_threads import running


def _ask_platform_without_wmi() -> None:
    """Keeps Python's WMI helper thread from closing a handle that is not its own.

    On Windows `platform` asks WMI from a helper thread, which works on its caller's stack frame.
    A query that times out (a loaded machine) leaves that frame, and the thread later closes
    whatever number stands there: pytest's saved stderr, then `OSError: [Errno 9]` in some test.
    Python 3.12 brought the query and 3.13.4 repaired it (its changelog: a race in WMI calls, an
    "invalid handle" under high load). Between them the processor comes from Windows itself, also
    for x64 Python on ARM64, and the rest from `platform`'s own way without WMI. This runs before
    the imports below, because importing argon2 asks for the machine.
    """
    if sys.platform != "win32" or not (3, 12) <= sys.version_info < (3, 13, 4):
        return
    import ctypes
    import platform

    kernel = ctypes.WinDLL("kernel32")
    kernel.GetCurrentProcess.restype = ctypes.c_void_p
    kernel.IsWow64Process2.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
    process, native = ctypes.c_ushort(), ctypes.c_ushort()
    found = kernel.IsWow64Process2(
        kernel.GetCurrentProcess(), ctypes.byref(process), ctypes.byref(native)
    )
    # The machine's PE number to the number WMI's Win32_Processor gives for it.
    codes = {0x014C: "0", 0x8664: "9", 0xAA64: "12"}
    code = codes.get(native.value) if found else None

    def without_wmi(table: str, *keys: str) -> Iterator[str]:
        if (table, keys) == ("CPU", ("Architecture",)) and code:
            return iter((code,))
        raise OSError("not supported")

    platform._wmi_query = without_wmi


_ask_platform_without_wmi()

# Resolved before any test changes HOME. Every dreamference module is imported here, so the
# constants they compute from the home folder at import exist to be redirected below.
REAL_HOME_SPELLING = os.fspath(Path("~").expanduser())
REAL_HOME = os.path.realpath(REAL_HOME_SPELLING)
# The checkout may itself live under the home folder; paths into it (the codex submodule, the
# patch series, the desktop project) are source the tests read, not state they could clobber.
CHECKOUT = os.path.realpath(os.fspath(Path(Path(__file__).parent, os.pardir)))
import dreamference.cli.dreamference_cli_controller  # noqa: E402,F401 - imports every subsystem
import dreamference.mcp_server  # noqa: E402,F401
from dreamference.chat.google_service import GoogleService  # noqa: E402
from tests.port_claims import claim  # noqa: E402,F401 - shared pytest fixture

# `server start` starts the Google service on a node, and `google start` creates its container.
REAL_GOOGLE_SERVICE_START = GoogleService.start
# `node enable` sets up the node's forge (FORGEJO O1): docker, user units, accounts.
from dreamference.forge.forge_oauth_client import ForgeOauthClient  # noqa: E402
from dreamference.forge.forge_service import ForgeService  # noqa: E402

REAL_FORGE_SETUP = ForgeService.setup
from dreamference.chat.image_search_sidecar import ImageSearchSidecar  # noqa: E402
from dreamference.chat.speech_sidecar import SpeechSidecar  # noqa: E402

# `server start` on a node also starts image search and speech-to-text when absent (ASK §19.6).
REAL_IMAGE_SEARCH_START = ImageSearchSidecar.start
REAL_SPEECH_START = SpeechSidecar.start
# It also asks a speech server that runs to fetch a missing model: the machine may have one.
REAL_SPEECH_FETCH = SpeechSidecar._fetch_model_in_background
from dreamference.node.node_advertiser import NodeAdvertiser as _NodeAdvertiser  # noqa: E402

# Runs a command through sudo; the fixture below replaces it, and a test of it restores it.
REAL_RUN_PRIVILEGED = _NodeAdvertiser.run_privileged
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager  # noqa: E402

# `server start` stops the code index's systemd scopes; the fixture below replaces it.
REAL_STOP_INDEX_SCOPES = VLLMServerManager._stop_index_scopes
REAL_MEM_TOTAL_KB = VLLMServerManager._mem_total_kb
# A GB10's MemTotal: the host RAM the host-setup watermarks are sized for is never the test machine's.
GB10_MEM_TOTAL_KB = 127_535_152
from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite  # noqa: E402

# Every `ragon-admin` run checks bubblewrap through a transient unit of the user's systemd and may
# ask a question; the fixture below replaces the check, and its own tests restore this.
REAL_SANDBOX_GATE = SandboxPrerequisite.gate
from dreamference.vllm_server.model_gate import ModelGate  # noqa: E402

# Asks the model server's gate what it does: an HTTP request to the configured server, which in the
# suite would be this machine's live one. The fixture below answers "no gate"; its tests restore it.
REAL_GATE_PROBE = ModelGate.probe
REAL_GATE_IS_STALE = ModelGate.is_stale
# A build through the machine's real sccache would start its server, a daemon outside the test, and
# whether one is installed must not decide a test. The fixture below answers "no compile cache";
# its tests restore it.
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder  # noqa: E402

REAL_COMPILER_CACHE_ENVIRONMENT = CodexBrandedBuilder.compiler_cache_environment
# A release-hosted model (the ScaleSearch drafter) is downloaded from GitHub's release assets,
# possibly gigabytes. `ensure` is stubbed to "complete" so `server start` proceeds, `download` and
# `_fetch` fail the test; a test of the downloader restores all three from these names.
from dreamference.hardware.release_asset_downloader import ReleaseAssetDownloader  # noqa: E402
from dreamference.remote.remote_box import RemoteBox  # noqa: E402
from dreamference.remote.remote_settings import SERVER_IMAGE as REMOTE_SERVER_IMAGE  # noqa: E402

REAL_RELEASE_ENSURE = ReleaseAssetDownloader.ensure
REAL_RELEASE_DOWNLOAD = ReleaseAssetDownloader.download
REAL_RELEASE_FETCH = ReleaseAssetDownloader._fetch
# The name MemoryPressureWatchdog gives its thread, and how long a stopped one may take to exit.
PSI_THREAD_NAME = "psi-watchdog"
LEAK_GRACE_S = 2.0


def _wake_event_loops_without_send() -> None:
    """Lets a thread wake an asyncio loop where the sandbox refuses `send()` on a socketpair.

    Ragon's sandbox with the network off (the task tool's test runner, a workspace-write agent)
    denies the `sendto` syscall by seccomp. asyncio wakes its loop from a worker thread
    (`asyncio.to_thread`, `call_soon_threadsafe`) by `send()` on its self-pipe socketpair and
    swallows the EPERM, so the loop sleeps in `select()` forever: tests/test_mcp_server.py hung
    until the runner's 900 s limit. `write()` on the same socket is allowed. Only when the probe
    below is refused does the wake-up go through it; on the host nothing changes.
    """
    import asyncio.selector_events
    import contextlib
    import socket

    first, second = socket.socketpair()
    with first, second:
        try:
            first.send(b"\0")
        except PermissionError:
            refused = True
        else:
            refused = False
    loop_class = asyncio.selector_events.BaseSelectorEventLoop
    if not refused or not hasattr(loop_class, "_write_to_self"):
        return

    def _write_to_self(self) -> None:
        csock = getattr(self, "_csock", None)
        if csock is not None:
            with contextlib.suppress(OSError):
                os.write(csock.fileno(), b"\0")

    loop_class._write_to_self = _write_to_self


_wake_event_loops_without_send()


@pytest.fixture
def charge_child_startup(monkeypatch):
    """Deduct simulated scheduling time from a real child's first communication deadline."""
    popen = subprocess.Popen

    def charge(seconds, matches):
        def start(*args, **kwargs):
            child = popen(*args, **kwargs)
            if matches(child.args):
                communicate = child.communicate

                def communicate_after_startup(*data, timeout=None, **options):
                    if timeout is not None:
                        if timeout <= seconds:
                            raise subprocess.TimeoutExpired(child.args, timeout)
                        timeout -= seconds
                    return communicate(*data, timeout=timeout, **options)

                monkeypatch.setattr(child, "communicate", communicate_after_startup)
            return child

        monkeypatch.setattr(subprocess, "Popen", start)

    return charge


@pytest.fixture
def fresh_log_writer():
    """The process's log writer as at a program's start; what an earlier test left in it is put back."""
    from dreamference.config.log_sampler import LogSampler
    from dreamference.config.setup_logging import ragon_log

    fresh = {
        "component": "",
        "sink": None,
        "redactor": ragon_log.redactor,
        "limit": -1,
        "sampler": LogSampler(),
        "queue_drops": 0,
        "io_drops": 0,
        "retry_at": 0.0,
    }
    ragon_log.flush()
    saved = {key: getattr(ragon_log, key) for key in fresh}
    for key, value in fresh.items():
        setattr(ragon_log, key, value)
    yield ragon_log
    ragon_log.flush()
    active = ragon_log.sink
    for key, value in saved.items():
        setattr(ragon_log, key, value)
    if active is not None and active is not saved["sink"]:
        active.close()


@pytest.fixture
def log_in_file(fresh_log_writer, monkeypatch):
    """A command logs to its file, as on a terminal, whatever started the tests; flush before looking."""
    for name in ("JOURNAL_STREAM", "RAGON_LOG", "RAGON_LOG_SINK"):
        monkeypatch.delenv(name, raising=False)
    exists = Path.exists
    monkeypatch.setattr(Path, "exists", lambda p: str(p) != "/.dockerenv" and exists(p))
    return fresh_log_writer


@pytest.fixture
def box_may_change(monkeypatch):
    """A relay box without a former relay service, for tests that only fake its change.

    The look itself has its own tests in `test_remote_old_relay_service.py`.
    """
    monkeypatch.setattr(
        RemoteBox, "refusal", classmethod(lambda cls, name, ssh_to=None, *, removal=False: None)
    )


@pytest.fixture(autouse=True)
def _no_compiler_cache(monkeypatch):
    monkeypatch.setattr(
        CodexBrandedBuilder, "compiler_cache_environment", classmethod(lambda cls, environment: {})
    )


@pytest.fixture(autouse=True)
def _gb10_host_ram(monkeypatch):
    monkeypatch.setattr(VLLMServerManager, "_mem_total_kb", staticmethod(lambda: GB10_MEM_TOTAL_KB))


@pytest.fixture(autouse=True)
def _isolate_services(monkeypatch):
    # `server start` stops the code index's scopes and starts the Google service, image search and
    # speech-to-text on a node. None of it may happen for real.
    monkeypatch.setattr(VLLMServerManager, "_stop_index_scopes", classmethod(lambda cls: None))
    monkeypatch.setattr(GoogleService, "start", classmethod(lambda cls: True))
    monkeypatch.setattr(ImageSearchSidecar, "start", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(SpeechSidecar, "start", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(SpeechSidecar, "_fetch_model_in_background", lambda: True)
    monkeypatch.setattr(ForgeService, "setup", classmethod(lambda cls, show_password=True: True))

    # The forge's sign-in step asks the node's own accounts service on loopback; a test never
    # reaches a real one.
    def no_accounts_service(cls, path, payload=None, key=None):
        raise OSError("no accounts service in tests")

    monkeypatch.setattr(ForgeOauthClient, "local_json", classmethod(no_accounts_service))


@pytest.fixture(autouse=True)
def _isolate_node_advert(tmp_path_factory, monkeypatch):
    # `server start` and `server stop` rewrite the node's Avahi service file when one exists
    # (specs/DREAMFERENCE_RAGON_NODE.md §5.2). It lives under /etc, which the home isolation
    # below does not reach: without this, a server test on an advertised node would change what
    # the real node tells the network. sudo is never run from a test either.
    from dreamference.node import NodeAdvertiser, NodeServiceFile

    scratch = tmp_path_factory.mktemp("avahi") / "ragon-node.service"
    monkeypatch.setattr(NodeServiceFile, "service_path", scratch)
    monkeypatch.setattr(NodeServiceFile, "net_interfaces", scratch.parent / "net")
    monkeypatch.setattr(
        NodeAdvertiser,
        "run_privileged",
        classmethod(lambda cls, command, purpose, yes=False: False),
    )
    # Whether this machine has Avahi must not decide a test (it does not on a CI runner).
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: True))


@pytest.fixture(autouse=True)
def _no_browse_wait(monkeypatch):
    # Every connection to a paired node resolves it on the network first and, when no browse shows
    # it, keeps browsing for up to a minute (NodePairing.resolve). A test's browse is a stub, and
    # a test never waits for the network: the budget is zero, and what one test resolved is not
    # another test's answer. The browse itself is stubbed too: an unstubbed one is a real
    # `avahi-browse`, a multicast query on the user's network (ten of them were counted in the
    # suite); a test that wants nodes seen sets its own stub, which lands later and wins.
    from dreamference.node import NodeBrowser, NodePairing

    NodePairing.forget_resolved()
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0.0)
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, service_type, timeout=6: [])
    )
    yield
    NodePairing.forget_resolved()


@pytest.fixture(scope="session", autouse=True)
def _refuse_sudo_in_children(tmp_path_factory: pytest.TempPathFactory) -> Iterator[None]:
    """Make bare sudo calls from child processes fail for the whole test session."""
    with pytest.MonkeyPatch.context() as environment:
        if os.name == "posix":
            folder = tmp_path_factory.mktemp("no-sudo")
            sudo = folder / "sudo"
            sudo.write_text(
                '#!/bin/sh\nprintf "sudo: a password is required\\n" >&2\nexit 1\n',
                encoding="utf-8",
            )
            sudo.chmod(0o755)
            environment.setenv("PATH", os.pathsep.join([str(folder), *os.get_exec_path()]))
        yield


@pytest.fixture(autouse=True)
def _no_passwordless_sudo(monkeypatch):
    # Whether sudo needs a password on this machine must not decide a test, and asking it is a
    # real sudo; a test of the no-password path says so itself. The same for a node's root helper.
    from dreamference.vllm_server import HostSafetySetup

    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: False))

    from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError

    def no_helper(cls, *arguments, request=None):
        raise ClusterAuthorityError("no root helper in tests")

    monkeypatch.setattr(ClusterAuthority, "_ask", classmethod(no_helper))
    monkeypatch.setattr(
        HostSafetySetup, "helper_works", classmethod(lambda cls: False), raising=False
    )


@pytest.fixture(autouse=True)
def _no_boot_target_switch(monkeypatch):
    # The end of an advisor pairing puts the machine's boot target back through sudo systemctl. A test
    # never does that for real; a name that is no target still meets the real refusal.
    from dreamference.advisor.state import valid_target
    from dreamference.advisor.systemd_host import SystemdHost

    real = SystemdHost.set_default_target
    monkeypatch.setattr(
        SystemdHost,
        "set_default_target",
        lambda self, target: None if valid_target(target) else real(self, target),
    )


@pytest.fixture(autouse=True)
def _no_raised_watermark(tmp_path_factory, monkeypatch):
    # An advisor stage's start ends a raise of the kernel's low watermark by filling the file cache.
    # What this machine's kernel holds back must not decide a test, nor be changed by one.
    from dreamference.advisor import start_memory

    nowhere = tmp_path_factory.mktemp("zones")
    monkeypatch.setattr(start_memory, "ZONEINFO", nowhere / "none")
    monkeypatch.setattr(start_memory, "RESERVE_RATIO", nowhere / "ratio", raising=False)


@pytest.fixture(autouse=True)
def _no_wifi_reading(monkeypatch):
    # Whether this machine is on Wi-Fi with power saving on must not decide a test (`host check`,
    # `host setup`, `node enable` and `node prepare` all read it), and the reading is a real
    # nmcli/iw. A test of the Wi-Fi check sets its own `_read`, which lands later and wins.
    from dreamference.vllm_server import WifiPowerSave

    monkeypatch.setattr(WifiPowerSave, "_read", classmethod(lambda cls, argv: None))
    # Likewise NetworkManager's retry limit (vllm_server/network_retry_forever.py).
    from dreamference.vllm_server import NetworkRetryForever

    monkeypatch.setattr(NetworkRetryForever, "_read", classmethod(lambda cls, argv: None))


@pytest.fixture(autouse=True)
def _no_host_strix_sysfs(tmp_path_factory, monkeypatch):
    # Whether this machine is an AMD Strix Halo must not decide a test (`gpu_platform` reads
    # `/sys/bus/pci/devices`, `/sys/class/kfd`, `/sys/class/drm` and `/dev`, none of which hold an
    # AMD GPU on a GB10 or a CI runner). A test of the Strix Halo path sets `DREAMFERENCE_PLATFORM`
    # or its own fake sysfs tree, which lands later and wins.
    from dreamference.hardware import gpu_platform

    empty = tmp_path_factory.mktemp("no-strix-sysfs")
    monkeypatch.setattr(gpu_platform, "PCI_DEVICES_DIR", empty / "pci")
    monkeypatch.setattr(gpu_platform, "KFD_NODES_DIR", empty / "kfd")
    monkeypatch.setattr(gpu_platform, "DRM_ROOT", empty / "drm")
    monkeypatch.setattr(gpu_platform, "DEVICE_ROOT", empty / "dev")
    monkeypatch.delenv(gpu_platform.PLATFORM_ENV, raising=False)


@pytest.fixture(autouse=True)
def _no_real_advisor_machine_folder(tmp_path_factory, monkeypatch):
    # Every unpairing on Windows takes the lock of the box in the Windows folder: a test run by an
    # administrator would make that folder, and would wait for a command that runs there.
    import subprocess

    from dreamference.advisor import native_model_server
    from dreamference.advisor.windows_service_manager import WindowsServiceManager

    native = native_model_server.NativeModelServer
    original = native._command

    def stopped(operation):
        assert operation == "status", f"unexpected native model server {operation}"
        report = "service_state: stopped\nsupervisor: stopped\nprobe: no answer\n"
        return subprocess.CompletedProcess([], 3, report, "")

    if native.here():
        monkeypatch.setattr(native, "_command", staticmethod(stopped))
    missing = Path.home() / "absent-test-node"
    monkeypatch.setattr(native_model_server, "MAC_NODE", missing)
    monkeypatch.setattr(native_model_server, "MAC_HOLD", missing / "advisor-half")

    above = []

    def path():
        above[:] = above or [tmp_path_factory.mktemp("advisor-machine-folder")]
        return above[0] / "RagonAdvisor"

    def folder():
        path().mkdir(exist_ok=True)
        return path()

    monkeypatch.setattr(WindowsServiceManager, "machine_path", staticmethod(path))
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(folder))
    return original


# Modules that run a whole server start and do not care whether this box has the Advisor service.
_SERVER_START_MODULES = frozenset(
    {
        "test_docs_privacy_facts",
        "test_flash_next_recipe",
        "test_server_start_refusals",
        "test_sglang_served_context",
        "test_vllm_server_start_env",
    }
)


@pytest.fixture(autouse=True)
def _no_advisor_service(request, monkeypatch):
    """On Windows a start asks `sc.exe` for the RagonAdvisor service, which these tests do not answer."""
    if sys.platform != "win32" or request.path.stem not in _SERVER_START_MODULES:
        return
    from dreamference.advisor.windows_service_manager import WindowsServiceManager

    monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)


@pytest.fixture(autouse=True)
def _skip_sandbox_gate(monkeypatch):
    monkeypatch.setattr(
        SandboxPrerequisite, "gate", classmethod(lambda cls, command, subcommand: True)
    )


@pytest.fixture(autouse=True)
def _no_model_gate_probe(monkeypatch):
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: None))
    monkeypatch.setattr(ModelGate, "is_stale", classmethod(lambda cls, host, timeout=2.0: False))


# Python asks the built `ragon` for the air-gap level (`AirgappedResolver`, AIRGAPPED §6.5), which a
# test may not run, and without an answer the level is `on`. This stand-in answers
# `ragon airgapped --json` in the tiers' order for the plain forms a test writes (a session file,
# the variable, a `ragon_airgapped = "…"` line before any table, a seal by pid); how the crate
# reads anything less plain is pinned by its own cases (ragon-rs/airgapped/cases.json `resolve`),
# not here. It writes its arguments to `$FAKE_RAGON_AIRGAPPED_LOG` when set.
FAKE_RAGON_AIRGAPPED = r"""#!/bin/sh
[ -n "$FAKE_RAGON_AIRGAPPED_LOG" ] && printf '%s\n' "$*" >> "$FAKE_RAGON_AIRGAPPED_LOG"
shift 2
thread= cwd=$PWD pid=
while [ $# -gt 0 ]; do
  case "$1" in --thread) thread=$2 ;; --cwd) cwd=$2 ;; --sealed-by) pid=$2 ;; esac
  shift 2
done
answer() { printf '{"level":"%s","tier":"%s","source":"stand-in","invalid":[]}\n' "$1" "$2"; exit 0; }
level_of() {
  case $(printf '%s' "$1" | tr -d ' \t\r\n' | tr 'A-Z' 'a-z') in off) echo off ;; *) echo on ;; esac
}
sealed() {
  [ -n "$pid" ] && for seal in "${XDG_RUNTIME_DIR:-/nonexistent}"/ragon-airgapped/*; do
    [ -f "$seal" ] && [ "$(cat "$seal")" = "$pid" ] && return 0
  done
  return 1
}
decided() { if [ "$1" = off ] && sealed; then answer on sealed; fi; answer "$1" "$2"; }
session=${CODEX_HOME:-$HOME/.ragon}/airgapped/$thread
if [ -n "$thread" ] && [ -f "$session" ]; then decided "$(level_of "$(cat "$session")")" session; fi
if [ -n "$DREAMFERENCE_RAGON_AIRGAPPED" ]; then
  decided "$(level_of "$DREAMFERENCE_RAGON_AIRGAPPED")" environment
fi
level=
for file in "${DREAMFERENCE_CONFIG_PATH:-$cwd/dreamference.toml}" "$HOME/.config/dreamference/config.toml"; do
  [ -f "$file" ] || continue
  value=$(sed -n '/^[[:space:]]*\[/q; s/^[[:space:]]*ragon_airgapped[[:space:]]*=[[:space:]]*//p' "$file")
  value=$(printf '%s\n' "$value" | head -n 1)
  [ -n "$value" ] || continue
  value=$(printf '%s' "$value" | sed 's/[[:space:]]*#.*//; s/^"\(.*\)"$/\1/')
  [ "$(level_of "$value")" = on ] && level=on || level=${level:-off}
done
[ -n "$level" ] && decided "$level" config
decided off default
"""
from dreamference.config.airgapped_resolver import AirgappedResolver  # noqa: E402

REAL_AIRGAPPED_BINARY = AirgappedResolver.binary


FAKE_RAGON_AIRGAPPED_PY = """#!python
import json, os, pathlib, re, sys

log_path = os.environ.get("FAKE_RAGON_AIRGAPPED_LOG", "")
if log_path:
    with open(log_path, "a", encoding="utf-8") as handle:
        handle.write(" ".join(sys.argv[1:]) + "\\n")

args = sys.argv[3:]
thread = ""
cwd = os.getcwd()
pid = ""
idx = 0
while idx + 1 < len(args):
    flag, val = args[idx], args[idx + 1]
    if flag == "--thread":
        thread = val
    elif flag == "--cwd":
        cwd = val
    elif flag == "--sealed-by":
        pid = val
    idx += 2

def level_of(raw):
    return "off" if raw.strip().lower() == "off" else "on"

def sealed():
    if not pid:
        return False
    seal_dir = pathlib.Path(os.environ.get("XDG_RUNTIME_DIR") or "/nonexistent") / "ragon-airgapped"
    if not seal_dir.is_dir():
        return False
    return any(p.is_file() and p.read_text(encoding="utf-8").strip() == pid for p in seal_dir.iterdir())

def decided(lvl, tier):
    if lvl == "off" and sealed():
        lvl, tier = "on", "sealed"
    print(json.dumps({"level": lvl, "tier": tier, "source": "stand-in", "invalid": []}))
    sys.exit(0)

home = os.environ.get("HOME") or os.environ.get("USERPROFILE") or str(pathlib.Path.home())
codex_home = os.environ.get("CODEX_HOME") or os.path.join(home, ".ragon")
if thread:
    session_file = pathlib.Path(codex_home) / "airgapped" / thread
    if session_file.is_file():
        decided(level_of(session_file.read_text(encoding="utf-8")), "session")

env_level = os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED", "")
if env_level:
    decided(level_of(env_level), "environment")

level = ""
cfg_paths = [
    os.environ.get("DREAMFERENCE_CONFIG_PATH") or os.path.join(cwd, "dreamference.toml"),
    os.path.join(home, ".config", "dreamference", "config.toml"),
]
for cfg in cfg_paths:
    p = pathlib.Path(cfg)
    if not p.is_file():
        continue
    found = ""
    for line in p.read_text(encoding="utf-8").splitlines():
        if re.match(r"^\\s*\\[", line):
            break
        m = re.match(r"^\\s*ragon_airgapped\\s*=\\s*(.*)", line)
        if m:
            found = re.sub(r"\\s*#.*", "", m.group(1)).strip()
            if len(found) >= 2 and found[0] == '"' and found[-1] == '"':
                found = found[1:-1]
            break
    if not found:
        continue
    if level_of(found) == "on":
        level = "on"
    elif not level:
        level = "off"

if level:
    decided(level, "config")
decided("off", "default")
"""


@pytest.fixture(scope="session")
def fake_ragon_airgapped(tmp_path_factory) -> str:
    folder = tmp_path_factory.mktemp("fake-ragon")
    if os.name == "nt":
        return str(write_python_standin(folder, "ragon", FAKE_RAGON_AIRGAPPED_PY))
    script = folder / "ragon"
    script.write_text(FAKE_RAGON_AIRGAPPED)
    script.chmod(0o755)
    return str(script)


def write_python_standin(directory: Path, name: str, body: str) -> Path:
    """Write a cross-platform stand-in executable backed by `sys.executable`."""
    lines = body.splitlines()
    if lines and lines[0].startswith("#!"):
        lines = lines[1:]
    script_body = "\n".join(lines) + "\n"
    if os.name == "nt":
        import tempfile

        from pip._vendor.distlib.scripts import ScriptMaker

        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory() as src:
            (Path(src) / name).write_text(
                "#!python\n" + script_body, encoding="utf-8", newline="\n"
            )
            maker = ScriptMaker(src, str(directory))
            maker.clobber = True
            maker.executable = sys.executable
            made = maker.make(name)
        exe_candidates = [Path(p) for p in made if p.lower().endswith(".exe")]
        return exe_candidates[0] if exe_candidates else Path(made[0])
    directory.mkdir(parents=True, exist_ok=True)
    script = directory / name
    script.write_text(f"#!{sys.executable}\n" + script_body, encoding="utf-8", newline="\n")
    script.chmod(0o755)
    return script


@pytest.fixture(autouse=True)
def _airgapped_from_a_stand_in(monkeypatch, fake_ragon_airgapped):
    monkeypatch.setattr(AirgappedResolver, "binary", classmethod(lambda cls: fake_ragon_airgapped))


@pytest.fixture
def airgap_off(monkeypatch):
    """A node without the air gap, for tests that answer `subprocess.run` themselves.

    Such a test answers the level's question too, and an answer that is no level reads as `on`.
    """
    from dreamference.node.node_job import NodeJob

    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "off"))


@pytest.fixture(autouse=True)
def _no_model_server_of_this_machine(monkeypatch):
    # A half's setup refuses beside a model server, and the machine that runs the suite may well
    # serve one: a test sees only the servers of its own stand-in.
    import subprocess

    original = subprocess.run

    def run(*args, **kwargs):
        argv = args[0] if args else kwargs.get("args")
        if _asks_for_model_servers(argv):
            return subprocess.CompletedProcess(argv, 0, "", "")
        return original(*args, **kwargs)

    monkeypatch.setattr(subprocess, "run", run)


@pytest.fixture(autouse=True)
def _refuse_real_docker(monkeypatch, request):
    # A test that reached the retired web chat's Gmail start ran `docker rm -f dreamference-gmail`
    # and `docker run` for real, replacing the live Gmail sidecar with one mounting a pytest temp
    # folder and a test secret: Gmail search answered "unauthorised" until it was recreated.
    # A real docker command that changes something fails the test, and one that only reads is
    # answered as an empty docker would; a test that mocks subprocess replaces this guard.
    import subprocess

    def guarded(original):
        def run(*args, **kwargs):
            argv = args[0] if args else kwargs.get("args")
            program = (
                argv[0] if isinstance(argv, (list, tuple)) and argv else str(argv).split(" ")[0]
            )
            args, kwargs = _windows_call(program, args, kwargs)
            _check_overlay_docker_daemon(request, program, argv, kwargs.get("env"))
            _check_night_systemd_docker_daemon(request, program, argv, kwargs.get("env"))
            _check_remote_revoke_docker_daemon(request, program, argv, kwargs.get("env"))
            if (
                Path(str(program)).name == "docker"
                and _changes_something(argv)
                and not _throwaway_overlay(request, argv, kwargs.get("env"))
                and not _throwaway_forge(request, argv)
                and not _throwaway_keycloak(request, argv)
                and not _throwaway_night_systemd(request, argv, kwargs.get("env"))
                and not _throwaway_sshd(request, argv)
                and not _throwaway_remote(request, argv)
                and not _throwaway_update_container(request, argv)
                and not _throwaway_matrix(request, argv)
                and not _throwaway_public_door(request, argv)
            ):
                raise AssertionError(
                    f"a test tried to run a real docker command: {argv!r}; mock it"
                )
            # `server start` stops the code index's scopes before its host-safety pre-flight
            # (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §9.2): a test must never stop, freeze or
            # start a unit of the user's own systemd.
            if (
                Path(str(program)).name in ("systemctl", "systemd-run")
                and _changes_systemd(argv)
                and not _throwaway_user_manager(request, argv)
                and not _stops_own_index_scopes(request, argv, kwargs.get("env"))
            ):
                raise AssertionError(
                    f"a test tried to run a real systemd command: {argv!r}; mock it"
                )
            # On a Mac the page's units carry the product's own labels: a test would load, or stop,
            # the agents of the user who runs it.
            if Path(str(program)).name == "launchctl" and _changes_launchd(argv):
                raise AssertionError(
                    f"a test tried to run a real launchd command: {argv!r}; mock it"
                )
            # Provisioning (specs/DREAMFERENCE_RAGON_FLEET.md §14): no test may reach another
            # machine or become root.
            # Wi-Fi power saving (vllm_server/wifi_power_save.py): a test may never change this
            # machine's network, which a benchmark night or an SSH session depends on.
            if Path(str(program)).name in ("nmcli", "iw") and _changes_network(argv):
                raise AssertionError(f"a test tried to change the network: {argv!r}; mock it")
            _check_sshd_docker_daemon(request, program, argv, kwargs.get("env"))
            loopback_ssh = Path(str(program)).name == "ssh" and _allowed_loopback_ssh(
                request, argv, kwargs.get("env")
            )  # `ssh -G <host>` prints config; live connections may target loopback only
            if (
                Path(str(program)).name in ("ssh", "scp", "rsync", "sudo", "sg")
                and not loopback_ssh
            ):
                raise AssertionError(
                    f"a test tried to run a real {Path(str(program)).name}: {argv!r}; mock it"
                )
            # The suite is offline by construction (AGENTS.md): the installed `ragon` and the other
            # binaries of the install would wait for, and reach, this machine's model server. A
            # test that needs an agent writes a stand-in under its tmp_path (test_night_shift.py).
            installed = _installed_binary(program)
            if installed and not request.node.get_closest_marker(INSTALLED_BINARY_MARK):
                raise AssertionError(
                    f"a test tried to run the installed {installed}: {argv!r}; use a stand-in, "
                    f"or mark the test `{INSTALLED_BINARY_MARK}` if it tests the built binary"
                )
            args, kwargs = _without_docker(request, program, argv, args, kwargs)
            return original(*args, **kwargs)

        return run

    for name in ("run", "call", "check_call", "check_output", "Popen"):
        monkeypatch.setattr(subprocess, name, guarded(getattr(subprocess, name)))


# A read of the real docker is as much this machine's own as a change of it: the pairing, node
# leave and Advisor link tests asked for the machine's search container, so their result was the
# machine's (tracker #4470). Such a command is never run; the test sees a docker with nothing in it.
REAL_WHICH = shutil.which


def _holds_containers(request) -> bool:
    """Whether the test opted in to its container fixture."""
    if _overlay_live_enabled(request) and _active_overlay_lease(request) is not None:
        return True
    opt_ins = {
        FORGE_CONTAINER_MARK: "RAGON_FORGE_CONTAINER_TESTS",
        UPDATE_CONTAINER_MARK: "RAGON_E2E_NODE_IMAGE",
        MATRIX_CONTAINER_MARK: "RAGON_MATRIX_LIVE",
        KEYCLOAK_CONTAINER_MARK: "RAGON_KEYCLOAK_CONTAINER_TESTS",
        NIGHT_SYSTEMD_CONTAINER_MARK: NIGHT_SYSTEMD_CONTAINER_ENV,
        SSHD_CONTAINER_MARK: SSHD_CONTAINER_ENV,
        REMOTE_CONTAINER_MARK: REMOTE_CONTAINER_ENV,
        PUBLIC_DOOR_MARK: "RAGON_PUBLIC_DOOR_RIG",
    }
    return any(
        request.node.get_closest_marker(mark) and os.environ.get(env) not in (None, "", "0")
        for mark, env in opt_ins.items()
    )


def _docker_of_the_test(request, path: str) -> bool:
    """Whether `path` is below this run's own temporary folder, not merely the system's."""
    return (
        Path(path)
        .resolve()
        .is_relative_to(request.config._tmp_path_factory.getbasetemp().resolve())
    )


def _reads_the_machines_docker(request, program, argv, env: Mapping[str, str] | None) -> bool:
    """A `docker` command of a test that has no container of its own, and no stand-in for docker."""
    program = str(program)
    if Path(program).name not in ("docker", "docker.exe") or _holds_containers(request):
        return False
    path = (os.environ if env is None else env).get("PATH", os.defpath)
    found = REAL_WHICH(program, path=path)
    if found:
        return not _docker_of_the_test(request, found)
    # No docker found: a PATH made of the test's own folders means that the test wants it missing.
    # An empty PATH says nothing of the kind.
    entries = [entry for entry in path.split(os.pathsep) if entry]
    missing = entries and all(_docker_of_the_test(request, entry) for entry in entries)
    if missing and sys.platform == "win32" and program in ("docker", "docker.exe"):
        # CreateProcess can search the parent's PATH even when the child PATH has no Docker.
        raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), program)
    return not missing


def _with_stand_in_path(request, args, kwargs, argv, env):
    """The call with the test's own `docker` by path.

    Windows looks for a bare name on the parent's PATH, and never for a batch file.
    """
    found = REAL_WHICH("docker", path=(os.environ if env is None else env).get("PATH", ""))
    if not found or not _docker_of_the_test(request, found):
        return args, kwargs
    named = [found, *argv[1:]]
    if args:
        return (named, *args[1:]), kwargs
    return args, {**kwargs, "args": named}


def _without_docker(request, program, argv, args: tuple, kwargs: dict) -> tuple[tuple, dict]:
    """A read of this machine's docker is given a program that answers as an empty docker."""
    import subprocess

    env = kwargs.get("env")
    if not _reads_the_machines_docker(request, program, argv, env):
        if sys.platform == "win32" and program == "docker" and isinstance(argv, (list, tuple)):
            return _with_stand_in_path(request, args, kwargs, argv, env)
        return args, kwargs
    words = [str(w) for w in argv] if isinstance(argv, (list, tuple)) else str(argv).split()
    verbs = [word for word in words[1:] if not word.startswith("-")][:2]
    empty = bool(verbs) and (verbs[0] in ("info", "version", "ps", "images") or verbs[1:] == ["ls"])
    code = (
        ""
        if empty
        else (
            "import sys; sys.stderr.write('Error: No such object (a test never reaches the real "
            "docker)\\n'); sys.exit(1)"
        )
    )
    stand_in = [sys.executable, "-I", "-S", "-c", code]
    if kwargs.get("shell"):
        stand_in = subprocess.list2cmdline(stand_in) if os.name == "nt" else shlex.join(stand_in)
    kwargs = {key: value for key, value in kwargs.items() if key != "executable"}
    if args:
        return (stand_in, *args[1:]), kwargs
    return args, {**kwargs, "args": stand_in}


# dockerd's control socket, where a connect is a request to the real daemon: the PSI watchdog kills
# and updates containers over it without the `docker` CLI, so `_refuse_real_docker` cannot see it.
# Two watchdog tests sent `kill?signal=SIGKILL` and a restart-policy update for `test-container` to
# the real dockerd.
def _real_docker_sockets() -> set:
    paths = ["/var/run/docker.sock", "/run/docker.sock"]
    if hasattr(os, "getuid"):
        paths.append(f"/run/user/{os.getuid()}/docker.sock")  # rootless dockerd
    docker_host = os.environ.get("DOCKER_HOST", "")
    if docker_host.startswith("unix://"):
        paths.append(docker_host[len("unix://") :])
    return {os.path.realpath(path) for path in paths}


REAL_DOCKER_SOCKETS = _real_docker_sockets()


@pytest.fixture(autouse=True)
def _refuse_real_dockerd_socket(monkeypatch):
    # Refused with the error a stopped dockerd gives, so the code takes its own fallback, and failed
    # after the test: the watchdog's thread swallows every exception, so raising alone would let
    # the test pass.
    import socket

    reached = []
    connect = socket.socket.connect

    def guarded(self, address):
        if (
            self.family == getattr(socket, "AF_UNIX", None)
            and isinstance(address, (str, bytes))
            and os.path.realpath(os.fsdecode(address)) in REAL_DOCKER_SOCKETS
        ):
            reached.append(os.fsdecode(address))
            raise ConnectionRefusedError(111, "a test may not reach the real dockerd")
        return connect(self, address)

    monkeypatch.setattr(socket.socket, "connect", guarded)
    yield
    if reached:
        pytest.fail(f"the test connected to the real dockerd at {reached[0]}; stub the socket")


# The throwaway Forgejo of tests/test_forge_private.py (FORGEJO §5.3): a test marked
# `forge_container`, run only when RAGON_FORGE_CONTAINER_TESTS=1, may run docker commands that
# name its own container, network or image pin, never the node's forge (`ragon-forge`).
FORGE_CONTAINER_MARK: str = "forge_container"
THROWAWAY_FORGE_PREFIX: str = "ragon-forge-test-"
THROWAWAY_FORGE_ID = pytest.StashKey[str]()


UPDATE_CONTAINER_MARK: str = "update_container"


UPDATE_CONTAINER_BINARIES: dict[str, str] = {
    "test_ragon_update_on_a_node_installs_a_signed_candidate_and_runs_the_night_migration": (
        "RAGON_E2E_UPDATE_BIN"
    ),
    "test_the_same_scenario_notices_a_build_that_skips_the_night_migration": (
        "RAGON_E2E_UPDATE_BIN_NO_MIGRATION"
    ),
}


def _throwaway_update_container(request, argv) -> bool:
    """The one `docker run --rm` of the `ragon update` scenario (tests/test_release_install.py).

    Only the two scenario tests, and only this exact argument list: no network, no privileges, no
    published port, read-only mounts of the fixture folder and the binary under test, and the image
    and binary the opt-in variables name. Anything else keeps the offline guard.
    """
    if not request.node.get_closest_marker(UPDATE_CONTAINER_MARK):
        return False
    binary_env = UPDATE_CONTAINER_BINARIES.get(getattr(request.node, "originalname", None))
    binary = os.environ.get(binary_env) if binary_env else None
    image = os.environ.get("RAGON_E2E_NODE_IMAGE")
    scratch = request.node.funcargs.get("tmp_path")
    if not (binary and image and isinstance(scratch, Path) and isinstance(argv, (list, tuple))):
        return False
    words = [str(w) for w in argv]
    if len(words) != 17 or Path(words[0]).name != "docker" or image.startswith("-"):
        return False
    fixture = scratch.resolve() / "fixture"
    return (
        words[1:7] == ["run", "--rm", "--pull=never", "--network", "none", "--platform"]
        and words[7] in ("linux/amd64", "linux/arm64")
        and words[8:11] == ["--add-host", "api.github.com:127.0.0.1", "-v"]
        and words[11] == f"{fixture}:/fixture:ro"
        and not fixture.is_symlink()
        and words[12] == "-v"
        and words[13] == f"{Path(binary).resolve()}:/ragon-under-test:ro"
        and words[14:] == [image, "sh", "/fixture/scenario.sh"]
    )


def _throwaway_forge(request, argv) -> bool:
    if not request.node.get_closest_marker(FORGE_CONTAINER_MARK) or not isinstance(
        argv, (list, tuple)
    ):
        return False
    words = [str(w) for w in argv]
    if any(w == "ragon-forge" or w.startswith("ragon-forge:") for w in words):
        return False
    return (
        any(THROWAWAY_FORGE_PREFIX in w for w in words)
        or words[1:2] == ["pull"]
        or (
            words[1:2] == ["exec"]
            and words[2:3] == [request.node.stash.get(THROWAWAY_FORGE_ID, "")]
        )
    )


# The throwaway Keycloak of tests/test_accounts_enterprise_keycloak.py: a test marked
# `keycloak_container`, run only when RAGON_KEYCLOAK_CONTAINER_TESTS=1, may start, remove and exec into
# containers (and make networks) of its own name, never pulling.
MATRIX_CONTAINER_MARK: str = "matrix_container"
THROWAWAY_MATRIX_PREFIX: str = "ragon-matrix-live-"
KEYCLOAK_CONTAINER_MARK: str = "keycloak_container"
THROWAWAY_KEYCLOAK_PREFIX: str = "ragon-keycloak-test-"


_MATRIX_CONTAINER = pytest.StashKey[tuple[str, int]]()


@pytest.fixture
def matrix_container(request, claim):  # noqa: F811 - shared fixture
    """Allocate this test's container name and loopback port for the Docker guard."""
    import secrets

    container = (THROWAWAY_MATRIX_PREFIX + secrets.token_hex(8), claim())
    request.node.stash[_MATRIX_CONTAINER] = container
    return container


def _throwaway_matrix(request, argv) -> bool:
    """Allow only the fixture's single-container commands, checked independently of run_command."""
    from ipaddress import IPv4Address
    from socket import INADDR_LOOPBACK

    from dreamference.chat import matrix_homeserver as mh
    from dreamference.config.container_log_options import ContainerLogOptions

    scope = request.node.stash.get(_MATRIX_CONTAINER, None)
    if os.environ.get("RAGON_MATRIX_LIVE") != "1" or scope is None:
        return False
    if not request.node.get_closest_marker(MATRIX_CONTAINER_MARK):
        return False
    if not isinstance(argv, (list, tuple)):
        return False
    name, port = scope
    words = list(argv)
    if words == ["docker", "rm", "-f", name]:
        return True
    return words == [
        "docker",
        "run",
        "-d",
        *ContainerLogOptions.args("matrix"),
        "--name",
        name,
        f"--memory={mh.MEMORY_LIMIT}",
        f"--memory-swap={mh.MEMORY_LIMIT}",
        "--stop-timeout",
        "600",
        "-e",
        "TUWUNEL_SERVER_NAME=matrix.test",
        "-e",
        "TUWUNEL_DATABASE_PATH=/var/lib/tuwunel",
        "-e",
        f"TUWUNEL_ADDRESS={IPv4Address(0)}",
        "-e",
        f"TUWUNEL_PORT={mh.MATRIX_PORT}",
        "-e",
        "TUWUNEL_ALLOW_FEDERATION=false",
        "-e",
        "TUWUNEL_ALLOW_REGISTRATION=true",
        "-e",
        "TUWUNEL_TRUSTED_SERVERS=[]",
        "-e",
        "TUWUNEL_URL_PREVIEW_DOMAIN_EXPLICIT_ALLOWLIST=[]",
        "-e",
        mh.TOKEN_ENV,
        "-p",
        f"{IPv4Address(INADDR_LOOPBACK)}:{port}:{mh.MATRIX_PORT}",
        mh.MATRIX_IMAGE,
    ]


def _throwaway_keycloak(request, argv) -> bool:
    if not request.node.get_closest_marker(KEYCLOAK_CONTAINER_MARK) or not isinstance(
        argv, (list, tuple)
    ):
        return False
    words = [str(w) for w in argv]
    named = any(w.startswith(THROWAWAY_KEYCLOAK_PREFIX) for w in words)
    plain = [w for w in words[1:] if not w.startswith("-")][:2]
    networks = plain[:1] == ["network"] and plain[1:] in (["create"], ["rm"])
    return named and (words[1:2] in (["run"], ["rm"], ["logs"], ["exec"], ["stop"]) or networks)


# The public door's rig (tests/public_door_rig.py): a test marked `public_door_containers`, run only when
# RAGON_PUBLIC_DOOR_RIG=1, may run a program in the containers that its own module's rig created, in
# the one form the rig writes, and nothing else. The rig registers their full ids for the module.
PUBLIC_DOOR_MARK: str = "public_door_containers"
PUBLIC_DOOR_EXEC: tuple[str, ...] = (
    *("docker", "--host=unix:///var/run/docker.sock"),
    *("exec", "-i"),
)
_ACTIVE_PUBLIC_DOOR_LEASES: WeakKeyDictionary[object, frozenset[str]] = WeakKeyDictionary()


@contextlib.contextmanager
def register_public_door_containers(request, containers) -> Iterator[None]:
    module = request.node.getparent(pytest.Module)
    ids = frozenset(containers)
    if os.environ.get("RAGON_PUBLIC_DOOR_RIG") != "1":
        raise AssertionError("the public door's rig needs RAGON_PUBLIC_DOOR_RIG=1")
    if not ids or not all(re.fullmatch(r"[0-9a-f]{64}", one) for one in ids):
        raise AssertionError(f"a rig registers the full ids of its containers, not {ids}")
    if module in _ACTIVE_PUBLIC_DOOR_LEASES:
        raise AssertionError("this module already has a public door rig")
    _ACTIVE_PUBLIC_DOOR_LEASES[module] = ids
    try:
        yield
    finally:
        _ACTIVE_PUBLIC_DOOR_LEASES.pop(module, None)


def _throwaway_public_door(request, argv) -> bool:
    if os.environ.get("RAGON_PUBLIC_DOOR_RIG") != "1" or not isinstance(argv, (list, tuple)):
        return False
    if not request.node.get_closest_marker(PUBLIC_DOOR_MARK):
        return False
    words, known = [str(word) for word in argv], len(PUBLIC_DOOR_EXEC)
    if tuple(words[:known]) != PUBLIC_DOOR_EXEC:
        return False
    if words[known : known + 1] not in (["--user=root"], ["--user=primary"]):
        return False
    rest = list(itertools.dropwhile(lambda word: word.startswith("--env="), words[known + 1 :]))
    mine = _ACTIVE_PUBLIC_DOOR_LEASES.get(request.node.getparent(pytest.Module), frozenset())
    return len(rest) > 1 and rest[0] in mine


# The throwaway user-systemd container of tests/test_night_shift_timer.py and
# tests/test_night_shift_migrate.py (tracker #131): a test marked `night_systemd_container`, run
# only when RAGON_NIGHT_SYSTEMD_CONTAINER_TESTS=1, must register an active
# NightSystemdFixtureLease binding exact run resources, owner label, owned scratch root and local
# Unix dockerd.
NIGHT_SYSTEMD_CONTAINER_MARK: str = "night_systemd_container"
NIGHT_SYSTEMD_CONTAINER_ENV: str = "RAGON_NIGHT_SYSTEMD_CONTAINER_TESTS"
REQUIRE_NIGHT_SYSTEMD_CONTAINER_ENV: str = "RAGON_REQUIRE_NIGHT_SYSTEMD_CONTAINER"
THROWAWAY_NIGHT_SYSTEMD_PREFIX: str = "ragon-night-systemd-test-"
THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL: str = "com.dreamference.night-systemd-test.owner"
MIN_NIGHT_SYSTEMD_RUN_HEX_LEN: int = 8
MIN_NIGHT_SYSTEMD_OWNER_HEX_LEN: int = 16


@dataclass(frozen=True)
class NightSystemdFixtureLease:
    run_id: str
    image: str
    container: str
    owned_roots: tuple[Path, ...]
    allowed_ro_mounts: frozenset[str]
    owner_label: str

    @classmethod
    def create(
        cls,
        *,
        run_id: str,
        owned_root: Path,
        allowed_ro_mounts: tuple[str, ...],
        owner_token: str,
    ) -> "NightSystemdFixtureLease":
        return cls(
            run_id=run_id,
            image=f"{run_id}:latest",
            container=run_id,
            owned_roots=(Path(owned_root).resolve(),),
            allowed_ro_mounts=frozenset(allowed_ro_mounts),
            owner_label=f"{THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL}={owner_token}",
        )


_ACTIVE_NIGHT_SYSTEMD_LEASES: WeakKeyDictionary[object, NightSystemdFixtureLease] = (
    WeakKeyDictionary()
)


def _night_systemd_enabled(request) -> bool:
    return (
        os.environ.get(NIGHT_SYSTEMD_CONTAINER_ENV) == "1"
        and request.node.get_closest_marker(NIGHT_SYSTEMD_CONTAINER_MARK) is not None
    )


def _active_night_systemd_lease(request) -> NightSystemdFixtureLease | None:
    return _ACTIVE_NIGHT_SYSTEMD_LEASES.get(request.node)


def _night_systemd_valid_hex(text: str, min_len: int) -> bool:
    return len(text) >= min_len and all(ch in "0123456789abcdef" for ch in text)


def _night_systemd_valid_run_id(value: str) -> bool:
    return value.startswith(THROWAWAY_NIGHT_SYSTEMD_PREFIX) and _night_systemd_valid_hex(
        value.removeprefix(THROWAWAY_NIGHT_SYSTEMD_PREFIX), MIN_NIGHT_SYSTEMD_RUN_HEX_LEN
    )


def _night_systemd_valid_owner_label(label: str) -> bool:
    key, sep, token = label.partition("=")
    return (
        key == THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL
        and bool(sep)
        and _night_systemd_valid_hex(token, MIN_NIGHT_SYSTEMD_OWNER_HEX_LEN)
    )


def _pytest_basetemp(request) -> Path | None:
    factory = getattr(request.config, "_tmp_path_factory", None)
    return factory.getbasetemp().resolve() if factory is not None else None


def _validate_night_systemd_owned_root(request, root: Path) -> None:
    resolved = root.resolve()
    if root != resolved or not resolved.is_dir():
        raise AssertionError(f"night systemd owned_root must be an existing resolved dir: {root}")
    real_home = Path(REAL_HOME).resolve()
    checkout = Path(CHECKOUT).resolve()
    basetemp = _pytest_basetemp(request)
    if real_home.is_relative_to(resolved):
        raise AssertionError(f"night systemd owned_root covers REAL_HOME: {resolved}")
    if checkout.is_relative_to(resolved) or resolved.is_relative_to(checkout):
        raise AssertionError(f"night systemd owned_root overlaps checkout: {resolved}")
    if basetemp is not None and basetemp.is_relative_to(resolved):
        raise AssertionError(f"night systemd owned_root must be per-invocation, not {resolved}")
    for dot_dir in (".docker", ".local", ".config", ".cache", ".ragon"):
        protected = (real_home / dot_dir).resolve()
        if resolved.is_relative_to(protected) or protected.is_relative_to(resolved):
            raise AssertionError(f"night systemd owned_root overlaps {protected}: {resolved}")


def _validate_night_systemd_ro_mount_spec(spec: str) -> bool:
    parts = spec.split(":")
    if len(parts) != 3 or not parts[0].startswith("/") or not parts[1].startswith("/"):
        return False
    if parts[1] == "/" or parts[2] != "ro":
        return False
    src = Path(parts[0]).resolve()
    return str(src) not in REAL_DOCKER_SOCKETS and src != Path("/")


def _validate_night_systemd_lease(request, lease: NightSystemdFixtureLease) -> None:
    if not _night_systemd_valid_run_id(lease.run_id):
        raise AssertionError(f"invalid night systemd run_id: {lease.run_id!r}")
    if lease.container != lease.run_id or lease.image != f"{lease.run_id}:latest":
        raise AssertionError(
            f"invalid night systemd container/image: {lease.container!r} / {lease.image!r}"
        )
    if not _night_systemd_valid_owner_label(lease.owner_label):
        raise AssertionError(f"invalid night systemd owner_label: {lease.owner_label!r}")
    if not lease.owned_roots:
        raise AssertionError("night systemd lease requires at least one owned_root")
    for root in lease.owned_roots:
        _validate_night_systemd_owned_root(request, root)
    if not lease.allowed_ro_mounts or not all(
        _validate_night_systemd_ro_mount_spec(spec) for spec in lease.allowed_ro_mounts
    ):
        raise AssertionError(f"invalid night systemd allowed_ro_mounts: {lease.allowed_ro_mounts}")


@contextlib.contextmanager
def register_night_systemd_fixture(
    request, lease: NightSystemdFixtureLease
) -> Iterator[NightSystemdFixtureLease]:
    if not _night_systemd_enabled(request):
        raise AssertionError(
            f"night systemd fixture requires @{NIGHT_SYSTEMD_CONTAINER_MARK} "
            f"and {NIGHT_SYSTEMD_CONTAINER_ENV}=1"
        )
    if request.node in _ACTIVE_NIGHT_SYSTEMD_LEASES:
        raise AssertionError("a night systemd fixture lease is already active for this test")
    _validate_night_systemd_lease(request, lease)
    _ACTIVE_NIGHT_SYSTEMD_LEASES[request.node] = lease
    try:
        yield lease
    finally:
        _ACTIVE_NIGHT_SYSTEMD_LEASES.pop(request.node, None)


def _local_unix_docker_sockets() -> frozenset[Path]:
    paths = [Path("/var/run/docker.sock"), Path("/run/docker.sock")]
    if hasattr(os, "getuid"):
        paths.append(Path(f"/run/user/{os.getuid()}/docker.sock"))
    return frozenset(path.resolve() for path in paths)


def _path_under_owned_roots(path_text: str, roots: tuple[Path, ...]) -> bool:
    if not path_text or not path_text.startswith("/"):
        return False
    candidate = Path(path_text).resolve()
    return any(candidate.is_relative_to(root) for root in roots)


def _night_systemd_local_docker_env(
    lease: NightSystemdFixtureLease, env: Mapping[str, str] | None = None
) -> bool:
    effective = os.environ if env is None else env
    if not isinstance(effective, Mapping):
        return False
    host = str(effective.get("DOCKER_HOST", "")).strip()
    if host and (
        not host.startswith("unix:///")
        or Path(host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        return False
    context = str(effective.get("DOCKER_CONTEXT", "")).strip()
    if (
        context not in ("", "default")
        or str(effective.get("DOCKER_TLS_VERIFY", "")).strip()
        or str(effective.get("DOCKER_CERT_PATH", "")).strip()
    ):
        return False
    docker_cfg = str(effective.get("DOCKER_CONFIG", "")).strip()
    if docker_cfg:
        return _path_under_owned_roots(docker_cfg, lease.owned_roots)
    return _path_under_owned_roots(str(effective.get("HOME", "")).strip(), lease.owned_roots)


def _night_systemd_local_docker_invocation(
    lease: NightSystemdFixtureLease, argv, env: Mapping[str, str] | None = None
) -> bool:
    if not isinstance(argv, (list, tuple)) or len(argv) < 2 or str(argv[1]).startswith("-"):
        return False
    return _night_systemd_local_docker_env(lease, env)


def _check_night_systemd_docker_daemon(
    request, program, argv, env: Mapping[str, str] | None = None
) -> None:
    if Path(str(program)).name != "docker":
        return
    lease = _active_night_systemd_lease(request)
    if lease is not None and not _night_systemd_local_docker_invocation(lease, argv, env):
        raise AssertionError(
            f"night systemd fixture tried to leave the local docker daemon: {argv!r}"
        )


_NIGHT_SYSTEMD_RUN_BOOL_FLAGS: frozenset[str] = frozenset({"-d", "--detach"})
_NIGHT_SYSTEMD_RUN_ARG_FLAGS: frozenset[str] = frozenset(
    {
        "--name",
        "--network",
        "--net",
        "--pull",
        "--cgroupns",
        "--cap-add",
        "--security-opt",
        "--pids-limit",
        "--memory",
        "--memory-swap",
        "-v",
        "--volume",
        "-e",
        "--env",
        "-l",
        "--label",
    }
)
_NIGHT_SYSTEMD_EXEC_BOOL_FLAGS: frozenset[str] = frozenset({"-i", "--interactive"})
_NIGHT_SYSTEMD_EXEC_ARG_FLAGS: frozenset[str] = frozenset(
    {"-u", "--user", "-e", "--env", "-w", "--workdir"}
)


def _consume_night_docker_flag(
    words: list[str], index: int, bool_flags: frozenset[str], arg_flags: frozenset[str]
) -> tuple[int, str, str] | None:
    word = words[index]
    if word in bool_flags:
        return index + 1, word, ""
    if word.startswith("--") and "=" in word:
        opt, _, val = word.partition("=")
        return (index + 1, opt, val) if opt in arg_flags else None
    if word in arg_flags and index + 1 < len(words):
        return index + 2, word, words[index + 1]
    return None


def _night_systemd_allowed_volume(lease: NightSystemdFixtureLease, spec: str) -> bool:
    if spec in lease.allowed_ro_mounts:
        return True
    parts = spec.split(":")
    if len(parts) != 3 or not parts[0].startswith("/") or not parts[1].startswith("/"):
        return False
    return (
        parts[1] != "/"
        and parts[2] in ("ro", "rw")
        and _path_under_owned_roots(parts[0], lease.owned_roots)
    )


def _night_systemd_check_run_kv(
    lease: NightSystemdFixtureLease, opt: str, val: str, state: dict[str, object]
) -> bool:
    scalar_expected = {
        "--name": ("name", lease.container),
        "--network": ("network", "none"),
        "--net": ("network", "none"),
        "--pull": ("pull", "never"),
        "--cgroupns": ("cgroupns", "private"),
    }
    if opt in scalar_expected:
        key, expected = scalar_expected[opt]
        state[key] = val
        return val == expected
    if opt in ("-l", "--label"):
        labels = state["labels"]
        assert isinstance(labels, set)
        labels.add(val)
        return "=" in val
    if opt in ("-v", "--volume"):
        return _night_systemd_allowed_volume(lease, val)
    fixed_values = {
        # NET_ADMIN: the network is always `none`, so it can only make interfaces inside.
        "--cap-add": ("SYS_ADMIN", "NET_ADMIN"),
        "--security-opt": ("apparmor=unconfined", "no-new-privileges"),
    }
    return val in fixed_values[opt] if opt in fixed_values else bool(val)


def _valid_night_systemd_import(lease: NightSystemdFixtureLease, words: list[str]) -> bool:
    return (
        len(words) == 6
        and words[2] == "--change"
        and words[3] == f"LABEL {lease.owner_label}"
        and words[4] == "-"
        and words[5] == lease.image
    )


def _valid_night_systemd_run(lease: NightSystemdFixtureLease, words: list[str]) -> bool:
    state: dict[str, object] = {
        "name": "",
        "network": "",
        "pull": "",
        "cgroupns": "",
        "labels": set(),
    }
    index = 2
    while index < len(words) and words[index].startswith("-"):
        parsed = _consume_night_docker_flag(
            words, index, _NIGHT_SYSTEMD_RUN_BOOL_FLAGS, _NIGHT_SYSTEMD_RUN_ARG_FLAGS
        )
        if parsed is None:
            return False
        index, opt, val = parsed
        if opt and val and not _night_systemd_check_run_kv(lease, opt, val, state):
            return False
    labels = state["labels"]
    assert isinstance(labels, set)
    image = words[index] if index < len(words) else ""
    return (
        state["name"] == lease.container
        and state["network"] == "none"
        and state["pull"] == "never"
        and state["cgroupns"] == "private"
        and lease.owner_label in labels
        and image == lease.image
        and index + 1 < len(words)
    )


def _valid_night_systemd_exec(lease: NightSystemdFixtureLease, words: list[str]) -> bool:
    index = 2
    while index < len(words) and words[index].startswith("-"):
        parsed = _consume_night_docker_flag(
            words, index, _NIGHT_SYSTEMD_EXEC_BOOL_FLAGS, _NIGHT_SYSTEMD_EXEC_ARG_FLAGS
        )
        if parsed is None:
            return False
        index = parsed[0]
    container = words[index] if index < len(words) else ""
    return container == lease.container and index + 1 < len(words)


def _valid_night_systemd_targets(
    args: list[str], allowed_flags: frozenset[str], expected_target: str
) -> bool:
    targets: list[str] = []
    after_dashdash = False
    for word in args:
        if not after_dashdash and word == "--":
            after_dashdash = True
        elif not after_dashdash and word.startswith("-"):
            if word not in allowed_flags:
                return False
        else:
            targets.append(word)
    return targets == [expected_target]


def _valid_night_systemd_rm(lease: NightSystemdFixtureLease, words: list[str]) -> bool:
    return _valid_night_systemd_targets(
        words[2:], frozenset({"-f", "--force", "-v", "--volumes"}), lease.container
    )


def _valid_night_systemd_rmi(lease: NightSystemdFixtureLease, words: list[str]) -> bool:
    return _valid_night_systemd_targets(words[2:], frozenset({"-f", "--force"}), lease.image)


_NIGHT_SYSTEMD_DOCKER_VERBS = {
    "import": _valid_night_systemd_import,
    "run": _valid_night_systemd_run,
    "exec": _valid_night_systemd_exec,
    "rm": _valid_night_systemd_rm,
    "rmi": _valid_night_systemd_rmi,
}


def _throwaway_night_systemd(request, argv, env: Mapping[str, str] | None = None) -> bool:
    if not _night_systemd_enabled(request) or not isinstance(argv, (list, tuple)):
        return False
    lease = _active_night_systemd_lease(request)
    if lease is None or not _night_systemd_local_docker_invocation(lease, argv, env):
        return False
    words = [str(w) for w in argv]
    if words[1:3] == ["image", "rm"]:
        return _valid_night_systemd_targets(words[3:], frozenset({"-f", "--force"}), lease.image)
    validator = _NIGHT_SYSTEMD_DOCKER_VERBS.get(words[1] if len(words) > 1 else "")
    return validator(lease, words) if validator is not None else False


_SSH_OPTS_WITH_ARG: frozenset[str] = frozenset("BbcDEeFIiJLlmOopPRSWw")
_SSH_FORBIDDEN_OPTS: frozenset[str] = frozenset("DJWw")
_SSH_BOOL_OPTS: frozenset[str] = frozenset("46AaCfGgKkMNnqsTtVvXxYy")
_SSH_USER_RE = __import__("re").compile(r"^[A-Za-z0-9._-]+$")


def _valid_ssh_o_option(raw: str) -> bool:
    stripped = raw.strip()
    if "=" in stripped:
        key, _, value = stripped.partition("=")
    else:
        parts = stripped.split(None, 1)
        key = parts[0] if parts else ""
        value = parts[1] if len(parts) > 1 else ""
    opt_key = key.strip().lower()
    opt_val = value.strip()
    if opt_key in ("proxyjump", "proxycommand"):
        return opt_val.lower() == "none"
    if opt_key == "hostname":
        return opt_val in ("127.0.0.1", "::1")
    return bool(opt_key)


def _valid_ssh_forward_spec(raw: str) -> bool:
    parts = [segment.strip("[]") for segment in raw.strip().split(":")]
    if len(parts) not in (3, 4):
        return False
    hosts = [parts[1]] if len(parts) == 3 else [parts[0], parts[2]]
    ports = [parts[0], parts[2]] if len(parts) == 3 else [parts[1], parts[3]]
    return all(h == "127.0.0.1" for h in hosts) and all(p.isdigit() for p in ports)


def _valid_ssh_arg_option(flag: str, arg: str) -> bool:
    if flag == "o":
        return _valid_ssh_o_option(arg)
    if flag in ("L", "R"):
        return _valid_ssh_forward_spec(arg)
    return bool(arg)


def _consume_ssh_option_word(words: list[str], index: int) -> tuple[int, bool, bool]:
    word = words[index]
    saw_print_config = False
    pos = 1
    while pos < len(word):
        flag = word[pos]
        if flag in _SSH_FORBIDDEN_OPTS:
            return index, False, False
        if flag == "G":
            saw_print_config = True
            pos += 1
            continue
        if flag in _SSH_BOOL_OPTS:
            pos += 1
            continue
        if flag not in _SSH_OPTS_WITH_ARG:
            return index, False, False
        rest = word[pos + 1 :]
        if rest:
            return index + 1, saw_print_config, _valid_ssh_arg_option(flag, rest)
        if index + 1 >= len(words):
            return index, False, False
        return index + 2, saw_print_config, _valid_ssh_arg_option(flag, words[index + 1])
    return index + 1, saw_print_config, True


def _is_loopback_destination(destination: str) -> bool:
    if not destination or destination.startswith("-") or "://" in destination:
        return False
    user, sep, host = destination.rpartition("@")
    if sep and not _SSH_USER_RE.fullmatch(user):
        return False
    return host in ("127.0.0.1", "::1", "[::1]")


def _is_loopback_ssh(argv) -> bool:
    if not isinstance(argv, (list, tuple)) or len(argv) < 2:
        return False
    words = [str(w) for w in argv]
    print_config = False
    destination: str | None = None
    index = 1
    while index < len(words):
        word = words[index]
        if word == "--":
            destination = words[index + 1] if index + 1 < len(words) else None
            break
        if word.startswith("-") and word != "-":
            index, saw_g, valid = _consume_ssh_option_word(words, index)
            if not valid:
                return False
            print_config = print_config or saw_g
            continue
        destination = word
        break
    if not destination:
        return False
    return True if print_config else _is_loopback_destination(destination)


# The throwaway OpenSSH sshd container of tests/test_node_pairing.py: a test marked
# `sshd_container`, run only when RAGON_SSHD_CONTAINER_TESTS=1, must register an active
# SshdFixtureLease binding its loopback listener, isolated ssh client config, container/image
# resources, read-only mount sources and local dockerd.
SSHD_CONTAINER_MARK: str = "sshd_container"
SSHD_CONTAINER_ENV: str = "RAGON_SSHD_CONTAINER_TESTS"
THROWAWAY_SSHD_PREFIX: str = "ragon-sshd-test-"
THROWAWAY_SSHD_OWNER_LABEL: str = "com.dreamference.sshd-test.owner"
MIN_SSHD_RUN_HEX_LEN: int = 8
MIN_SSHD_OWNER_HEX_LEN: int = 16
_SSHD_RUN_BOOL_FLAGS: frozenset[str] = frozenset(
    {"-d", "--detach", "--rm", "--read-only", "--init"}
)
_SSHD_RUN_ARG_FLAGS: frozenset[str] = frozenset(
    {
        "--name",
        "--hostname",
        "--network",
        "--net",
        "-v",
        "--volume",
        "--tmpfs",
        "--cap-drop",
        "--cap-add",
        "--security-opt",
        "--pids-limit",
        "--memory",
        "--memory-swap",
        "-u",
        "--user",
        "-e",
        "--env",
        "-l",
        "--label",
        "--pull",
    }
)
_SSHD_EXEC_BOOL_FLAGS: frozenset[str] = frozenset(
    {"-i", "--interactive", "-t", "--tty", "-d", "--detach"}
)
_SSHD_EXEC_ARG_FLAGS: frozenset[str] = frozenset({"-u", "--user", "-e", "--env", "-w", "--workdir"})
_SSHD_FORBIDDEN_SSH_OPTS: frozenset[str] = frozenset("DJLRWw")


@dataclass(frozen=True)
class SshdFixtureLease:
    run_id: str
    image: str
    container: str
    ssh_user: str
    listen_port: int
    ssh_config: Path
    ssh_wrapper: Path
    owned_roots: tuple[Path, ...]
    allowed_ro_mounts: frozenset[str]
    owner_label: str

    @classmethod
    def create(
        cls,
        *,
        run_id: str,
        ssh_endpoint: tuple[str, int, Path, Path],
        owned_roots: tuple[Path, ...],
        allowed_ro_mounts: tuple[str, ...],
        owner_token: str,
    ) -> "SshdFixtureLease":
        ssh_user, listen_port, ssh_config, ssh_wrapper = ssh_endpoint
        return cls(
            run_id=run_id,
            image=f"{run_id}:latest",
            container=run_id,
            ssh_user=ssh_user,
            listen_port=listen_port,
            ssh_config=Path(ssh_config).resolve(),
            ssh_wrapper=Path(ssh_wrapper).resolve(),
            owned_roots=tuple(Path(root).resolve() for root in owned_roots),
            allowed_ro_mounts=frozenset(allowed_ro_mounts),
            owner_label=f"{THROWAWAY_SSHD_OWNER_LABEL}={owner_token}",
        )


_ACTIVE_SSHD_LEASES: WeakKeyDictionary[object, SshdFixtureLease] = WeakKeyDictionary()


def _sshd_container_enabled(request) -> bool:
    return (
        os.environ.get(SSHD_CONTAINER_ENV) == "1"
        and request.node.get_closest_marker(SSHD_CONTAINER_MARK) is not None
    )


def _active_sshd_lease(request) -> SshdFixtureLease | None:
    return _ACTIVE_SSHD_LEASES.get(request.node)


def _sshd_valid_run_id(value: str) -> bool:
    return value.startswith(THROWAWAY_SSHD_PREFIX) and _night_systemd_valid_hex(
        value.removeprefix(THROWAWAY_SSHD_PREFIX), MIN_SSHD_RUN_HEX_LEN
    )


def _sshd_valid_owner_label(label: str) -> bool:
    key, sep, token = label.partition("=")
    return (
        key == THROWAWAY_SSHD_OWNER_LABEL
        and bool(sep)
        and _night_systemd_valid_hex(token, MIN_SSHD_OWNER_HEX_LEN)
    )


def _validate_sshd_ro_mount_spec(spec: str) -> bool:
    parts = spec.split(":")
    if len(parts) != 3 or not parts[0].startswith("/") or parts[1] != parts[0] or parts[2] != "ro":
        return False
    src = Path(parts[0]).resolve()
    real_home = Path(REAL_HOME).resolve()
    if src == Path("/") or str(src) in REAL_DOCKER_SOCKETS or real_home.is_relative_to(src):
        return False
    for dot_dir in (".ssh", ".docker", ".config", ".ragon", ".gnupg"):
        protected = (real_home / dot_dir).resolve()
        if src.is_relative_to(protected) or protected.is_relative_to(src):
            return False
    return True


def _validate_sshd_lease_identity(lease: SshdFixtureLease) -> None:
    if not _sshd_valid_run_id(lease.run_id):
        raise AssertionError(f"invalid sshd run_id: {lease.run_id!r}")
    if lease.container != lease.run_id or lease.image != f"{lease.run_id}:latest":
        raise AssertionError(f"invalid sshd container/image: {lease.container!r} / {lease.image!r}")
    if not _sshd_valid_owner_label(lease.owner_label):
        raise AssertionError(f"invalid sshd owner_label: {lease.owner_label!r}")
    if not _SSH_USER_RE.fullmatch(lease.ssh_user):
        raise AssertionError(f"invalid sshd ssh_user: {lease.ssh_user!r}")
    if (
        not isinstance(lease.listen_port, int)
        or isinstance(lease.listen_port, bool)
        or not (1024 <= lease.listen_port <= 65535)
        or lease.listen_port in MODEL_SERVER_PORTS
    ):
        raise AssertionError(f"invalid sshd listen_port: {lease.listen_port!r}")


def _validate_sshd_lease_paths(request, lease: SshdFixtureLease) -> None:
    if not lease.owned_roots:
        raise AssertionError("sshd lease requires at least one owned_root")
    for root in lease.owned_roots:
        _validate_night_systemd_owned_root(request, root)
    if (
        lease.ssh_config != lease.ssh_config.resolve()
        or not lease.ssh_config.is_file()
        or not _path_under_owned_roots(str(lease.ssh_config), lease.owned_roots)
    ):
        raise AssertionError(f"invalid sshd ssh_config: {lease.ssh_config}")
    if (
        lease.ssh_wrapper != lease.ssh_wrapper.resolve()
        or not lease.ssh_wrapper.is_file()
        or not os.access(lease.ssh_wrapper, os.X_OK)
        or not _path_under_owned_roots(str(lease.ssh_wrapper), lease.owned_roots)
    ):
        raise AssertionError(f"invalid sshd ssh_wrapper: {lease.ssh_wrapper}")
    if not lease.allowed_ro_mounts or not all(
        _validate_sshd_ro_mount_spec(spec) for spec in lease.allowed_ro_mounts
    ):
        raise AssertionError(f"invalid sshd allowed_ro_mounts: {lease.allowed_ro_mounts}")


@contextlib.contextmanager
def register_sshd_fixture(request, lease: SshdFixtureLease) -> Iterator[SshdFixtureLease]:
    if not _sshd_container_enabled(request):
        raise AssertionError(
            f"sshd fixture requires @{SSHD_CONTAINER_MARK} and {SSHD_CONTAINER_ENV}=1"
        )
    if request.node in _ACTIVE_SSHD_LEASES:
        raise AssertionError("an sshd fixture lease is already active for this test")
    _validate_sshd_lease_identity(lease)
    _validate_sshd_lease_paths(request, lease)
    _ACTIVE_SSHD_LEASES[request.node] = lease
    try:
        yield lease
    finally:
        _ACTIVE_SSHD_LEASES.pop(request.node, None)


def _sshd_local_docker_env(lease: SshdFixtureLease, env: Mapping[str, str] | None = None) -> bool:
    effective = os.environ if env is None else env
    if not isinstance(effective, Mapping):
        return False
    host = str(effective.get("DOCKER_HOST", "")).strip()
    if host and (
        not host.startswith("unix:///")
        or Path(host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        return False
    context = str(effective.get("DOCKER_CONTEXT", "")).strip()
    if (
        context not in ("", "default")
        or str(effective.get("DOCKER_TLS_VERIFY", "")).strip()
        or str(effective.get("DOCKER_CERT_PATH", "")).strip()
    ):
        return False
    docker_cfg = str(effective.get("DOCKER_CONFIG", "")).strip()
    if docker_cfg:
        return _path_under_owned_roots(docker_cfg, lease.owned_roots)
    return _path_under_owned_roots(str(effective.get("HOME", "")).strip(), lease.owned_roots)


def _sshd_local_docker_invocation(
    lease: SshdFixtureLease, argv, env: Mapping[str, str] | None = None
) -> bool:
    if not isinstance(argv, (list, tuple)) or len(argv) < 2 or str(argv[1]).startswith("-"):
        return False
    return _sshd_local_docker_env(lease, env)


def _check_sshd_docker_daemon(request, program, argv, env: Mapping[str, str] | None = None) -> None:
    if Path(str(program)).name != "docker":
        return
    lease = _active_sshd_lease(request)
    if lease is not None and not _sshd_local_docker_invocation(lease, argv, env):
        raise AssertionError(f"sshd fixture tried to leave the local docker daemon: {argv!r}")


def _consume_docker_flag(
    words: list[str], index: int, bool_flags: frozenset[str], arg_flags: frozenset[str]
) -> tuple[int, str, str] | None:
    word = words[index]
    if word in bool_flags:
        return index + 1, word, ""
    if word.startswith("--") and "=" in word:
        opt, _, val = word.partition("=")
        return (index + 1, opt, val) if opt in arg_flags else None
    if word in arg_flags and index + 1 < len(words):
        return index + 2, word, words[index + 1]
    return None


def _sshd_check_run_kv(
    lease: SshdFixtureLease, opt: str, val: str, state: dict[str, object]
) -> bool:
    if opt == "--name":
        state["name"] = val
        return True
    if opt in ("--network", "--net"):
        state["network"] = val
        return True
    if opt == "--pull":
        state["pull"] = val
        return True
    if opt in ("-l", "--label"):
        labels = state["labels"]
        assert isinstance(labels, set)
        labels.add(val)
        return True
    if opt in ("-v", "--volume"):
        return val in lease.allowed_ro_mounts and _validate_sshd_ro_mount_spec(val)
    return True


def _valid_sshd_docker_run(lease: SshdFixtureLease, words: list[str]) -> bool:
    state: dict[str, object] = {"name": "", "network": "", "pull": "", "labels": set()}
    index = 2
    while index < len(words) and words[index].startswith("-"):
        parsed = _consume_docker_flag(words, index, _SSHD_RUN_BOOL_FLAGS, _SSHD_RUN_ARG_FLAGS)
        if parsed is None:
            return False
        index, opt, val = parsed
        if opt and not _sshd_check_run_kv(lease, opt, val, state):
            return False
    labels = state["labels"]
    assert isinstance(labels, set)
    image = words[index] if index < len(words) else ""
    return (
        state["name"] == lease.container
        and state["network"] == "none"
        and state["pull"] == "never"
        and lease.owner_label in labels
        and image == lease.image
        and index + 1 < len(words)
    )


def _valid_sshd_docker_exec(lease: SshdFixtureLease, words: list[str]) -> bool:
    index = 2
    while index < len(words) and words[index].startswith("-"):
        parsed = _consume_docker_flag(words, index, _SSHD_EXEC_BOOL_FLAGS, _SSHD_EXEC_ARG_FLAGS)
        if parsed is None:
            return False
        index = parsed[0]
    container = words[index] if index < len(words) else ""
    return container == lease.container and index + 1 < len(words)


def _valid_sshd_docker_import(lease: SshdFixtureLease, words: list[str]) -> bool:
    return (
        len(words) == 6
        and words[2] == "--change"
        and words[3] == f"LABEL {lease.owner_label}"
        and words[4] == "-"
        and words[5] == lease.image
    )


def _valid_sshd_docker_logs(lease: SshdFixtureLease, words: list[str]) -> bool:
    return _valid_night_systemd_targets(words[2:], frozenset(), lease.container)


def _valid_sshd_docker_rm(lease: SshdFixtureLease, words: list[str]) -> bool:
    return _valid_night_systemd_targets(
        words[2:], frozenset({"-f", "--force", "-v", "--volumes"}), lease.container
    )


def _valid_sshd_docker_rmi(lease: SshdFixtureLease, words: list[str]) -> bool:
    return _valid_night_systemd_targets(words[2:], frozenset({"-f", "--force"}), lease.image)


_SSHD_DOCKER_VERBS = {
    "import": _valid_sshd_docker_import,
    "run": _valid_sshd_docker_run,
    "exec": _valid_sshd_docker_exec,
    "logs": _valid_sshd_docker_logs,
    "rm": _valid_sshd_docker_rm,
    "rmi": _valid_sshd_docker_rmi,
}


def _throwaway_sshd(request, argv, env: Mapping[str, str] | None = None) -> bool:
    if not _sshd_container_enabled(request) or not isinstance(argv, (list, tuple)):
        return False
    lease = _active_sshd_lease(request)
    if lease is None or not _sshd_local_docker_invocation(lease, argv, env):
        return False
    words = [str(w) for w in argv]
    validator = _SSHD_DOCKER_VERBS.get(words[1] if len(words) > 1 else "")
    return validator(lease, words) if validator is not None else False


def _valid_sshd_ssh_client_env(
    lease: SshdFixtureLease, program: str, env: Mapping[str, str] | None
) -> bool:
    effective = os.environ if env is None else env
    if not isinstance(effective, Mapping):
        return False
    for forbidden in ("SSH_AUTH_SOCK", "GIT_SSH", "GIT_SSH_COMMAND"):
        if str(effective.get(forbidden, "")).strip():
            return False
    resolved = (
        shutil.which("ssh", path=str(effective.get("PATH", ""))) if program == "ssh" else program
    )
    return bool(resolved) and Path(resolved).resolve() == lease.ssh_wrapper


def _record_sshd_ssh_o_option(raw: str, state: dict[str, list[str]]) -> bool:
    stripped = raw.strip()
    if "=" in stripped:
        key, _, val = stripped.partition("=")
    else:
        parts = stripped.split(None, 1)
        key = parts[0] if parts else ""
        val = parts[1] if len(parts) > 1 else ""
    opt_key = key.strip().lower()
    opt_val = val.strip().strip('"')
    if opt_key == "include" or not _valid_ssh_o_option(raw):
        return False
    mapping = {
        "port": "ports",
        "user": "users",
        "controlpath": "ctl_paths",
        "identityfile": "key_files",
        "userknownhostsfile": "key_files",
    }
    bucket = mapping.get(opt_key)
    if bucket is not None:
        state[bucket].append(opt_val)
    return True


def _record_sshd_ssh_arg_opt(flag: str, arg: str, state: dict[str, list[str]]) -> bool:
    if flag == "o":
        return _record_sshd_ssh_o_option(arg, state)
    buckets = {
        "p": "ports",
        "l": "users",
        "F": "configs",
        "O": "ctl_cmds",
        "S": "ctl_paths",
        "i": "key_files",
    }
    bucket = buckets.get(flag)
    if bucket is not None:
        state[bucket].append(arg.strip().strip('"'))
    return bool(arg)


def _consume_sshd_ssh_word(
    words: list[str], index: int, state: dict[str, list[str]]
) -> tuple[int, bool]:
    word = words[index]
    pos = 1
    while pos < len(word):
        flag = word[pos]
        if flag in _SSHD_FORBIDDEN_SSH_OPTS:
            return index, False
        if flag == "G":
            state["print_cfg"].append("1")
            pos += 1
            continue
        if flag in _SSH_BOOL_OPTS:
            pos += 1
            continue
        if flag not in _SSH_OPTS_WITH_ARG:
            return index, False
        rest = word[pos + 1 :]
        if rest:
            return index + 1, _record_sshd_ssh_arg_opt(flag, rest, state)
        if index + 1 >= len(words):
            return index, False
        return index + 2, _record_sshd_ssh_arg_opt(flag, words[index + 1], state)
    return index + 1, True


def _valid_sshd_ssh_paths(lease: SshdFixtureLease, state: dict[str, list[str]]) -> bool:
    real_ssh_dir = (Path(REAL_HOME) / ".ssh").resolve()
    for cfg in state["configs"]:
        if cfg != "none" and (not cfg or Path(cfg).resolve() != lease.ssh_config):
            return False
    for path_text in state["key_files"]:
        if path_text in ("none", "/dev/null"):
            continue
        if not path_text or Path(path_text).resolve().is_relative_to(real_ssh_dir):
            return False
    return True


def _valid_sshd_ssh_target(
    lease: SshdFixtureLease, destination: str, state: dict[str, list[str]]
) -> bool:
    if state["print_cfg"]:
        return True
    user, sep, host = destination.rpartition("@")
    users = [user, *state["users"]] if sep else list(state["users"])
    if host != "127.0.0.1" or not users or any(u != lease.ssh_user for u in users):
        return False
    expected_port = str(lease.listen_port)
    if state["ctl_cmds"]:
        valid_cmds = all(c in ("check", "exit", "stop", "cancel") for c in state["ctl_cmds"])
        ctl_paths = [p for p in state["ctl_paths"] if p and p != "none"]
        real_home = Path(REAL_HOME).resolve()
        valid_ctl = bool(ctl_paths) and all(
            _path_under_owned_roots(p, lease.owned_roots)
            or not Path(p).resolve().is_relative_to(real_home)
            for p in ctl_paths
        )
        return valid_cmds and valid_ctl and all(p == expected_port for p in state["ports"])
    return bool(state["ports"]) and all(p == expected_port for p in state["ports"])


def _allowed_sshd_fixture_ssh(
    lease: SshdFixtureLease, argv, env: Mapping[str, str] | None = None
) -> bool:
    if not _is_loopback_ssh(argv):
        return False
    words = [str(w) for w in argv]
    if not _valid_sshd_ssh_client_env(lease, words[0], env):
        return False
    state: dict[str, list[str]] = {
        "print_cfg": [],
        "ports": [],
        "users": [],
        "configs": [],
        "ctl_cmds": [],
        "ctl_paths": [],
        "key_files": [],
    }
    destination = ""
    index = 1
    while index < len(words):
        word = words[index]
        if word == "--":
            destination = words[index + 1] if index + 1 < len(words) else ""
            break
        if word.startswith("-") and word != "-":
            index, ok = _consume_sshd_ssh_word(words, index, state)
            if not ok:
                return False
            continue
        destination = word
        break
    return (
        bool(destination)
        and _valid_sshd_ssh_paths(lease, state)
        and _valid_sshd_ssh_target(lease, destination, state)
    )


def _allowed_loopback_ssh(request, argv, env: Mapping[str, str] | None = None) -> bool:
    if not request.node.get_closest_marker("loopback_ssh") or not _is_loopback_ssh(argv):
        return False
    if request.node.get_closest_marker(SSHD_CONTAINER_MARK) is None:
        return True
    if not _sshd_container_enabled(request):
        return False
    lease = _active_sshd_lease(request)
    return lease is not None and _allowed_sshd_fixture_ssh(lease, argv, env)


from dreamference.remote.remote_settings import (  # noqa: E402
    SERVER_IMAGE as THROWAWAY_OVERLAY_SERVER_IMAGE,
)

# The throwaway NetBird overlay of tests/test_remote_revoke_wire.py (REMOTE_ACCESS §9.3): a test
# marked `remote_container`, run only when RAGON_REMOTE_CONTAINER_TESTS=1, must register an active
# RemoteRevokeFixtureLease binding exact container names, network, mount sources and local dockerd.
REMOTE_CONTAINER_MARK: str = "remote_container"
REMOTE_CONTAINER_ENV: str = "RAGON_REMOTE_CONTAINER_TESTS"
THROWAWAY_REMOTE_PREFIX: str = "ragon-remote-test-"
THROWAWAY_REMOTE_OWNER_LABEL: str = "com.dreamference.remote-revoke-test.owner"
MIN_REMOTE_RUN_HEX_LEN: int = 8
MIN_REMOTE_OWNER_HEX_LEN: int = 16
REMOTE_CLIENT_IMAGE: str = "python:3.12-slim"
REMOTE_NETBIRD_CONTAINER_PATH: str = "/usr/local/bin/netbird"
REMOTE_CA_MOUNT_DEST: str = "/usr/local/share/ca-certificates/ragon-node-ca.crt"
_REMOTE_RUN_VALUE_FLAGS: frozenset[str] = frozenset(
    {
        "--pull",
        "--label",
        "--name",
        "--network",
        "--network-alias",
        "-e",
        "--env",
        "-v",
        "--volume",
        "--cap-add",
        "--device",
    }
)


@dataclass(frozen=True)
class RemoteRevokeFixtureLease:
    run_id: str
    network: str
    server_container: str
    node_container: str
    peer_container: str
    server_dir: Path
    ca_cert: Path
    netbird_binary: Path
    owned_roots: tuple[Path, ...]
    owner_label: str

    @classmethod
    def create(
        cls,
        *,
        run_id: str,
        mounts: tuple[Path, Path, Path],
        owned_roots: tuple[Path, ...],
        owner_token: str,
    ) -> "RemoteRevokeFixtureLease":
        server_dir, ca_cert, netbird_binary = mounts
        return cls(
            run_id=run_id,
            network=f"{run_id}-net",
            server_container=f"{run_id}-server",
            node_container=f"{run_id}-node",
            peer_container=f"{run_id}-peer",
            server_dir=Path(server_dir).resolve(),
            ca_cert=Path(ca_cert).resolve(),
            netbird_binary=Path(netbird_binary).resolve(),
            owned_roots=tuple(Path(root).resolve() for root in owned_roots),
            owner_label=f"{THROWAWAY_REMOTE_OWNER_LABEL}={owner_token}",
        )

    @property
    def owned_containers(self) -> frozenset[str]:
        return frozenset({self.server_container, self.node_container, self.peer_container})

    @property
    def client_containers(self) -> frozenset[str]:
        return frozenset({self.node_container, self.peer_container})


_ACTIVE_REMOTE_REVOKE_LEASES: WeakKeyDictionary[object, RemoteRevokeFixtureLease] = (
    WeakKeyDictionary()
)


def _remote_revoke_enabled(request) -> bool:
    return (
        os.environ.get(REMOTE_CONTAINER_ENV) == "1"
        and request.node.get_closest_marker(REMOTE_CONTAINER_MARK) is not None
    )


def _active_remote_revoke_lease(request) -> RemoteRevokeFixtureLease | None:
    return _ACTIVE_REMOTE_REVOKE_LEASES.get(request.node)


def _remote_valid_run_id(value: str) -> bool:
    return value.startswith(THROWAWAY_REMOTE_PREFIX) and _overlay_valid_hex(
        value.removeprefix(THROWAWAY_REMOTE_PREFIX), MIN_REMOTE_RUN_HEX_LEN
    )


def _remote_valid_owner_label(label: str) -> bool:
    key, sep, token = label.partition("=")
    return (
        key == THROWAWAY_REMOTE_OWNER_LABEL
        and bool(sep)
        and _overlay_valid_hex(token, MIN_REMOTE_OWNER_HEX_LEN)
    )


def _validate_remote_revoke_names(lease: RemoteRevokeFixtureLease) -> None:
    expected = (
        f"{lease.run_id}-net",
        f"{lease.run_id}-server",
        f"{lease.run_id}-node",
        f"{lease.run_id}-peer",
    )
    actual = (
        lease.network,
        lease.server_container,
        lease.node_container,
        lease.peer_container,
    )
    if not _remote_valid_run_id(lease.run_id) or actual != expected:
        raise AssertionError(f"invalid remote revoke resource names: {lease.run_id!r} {actual!r}")
    if not _remote_valid_owner_label(lease.owner_label):
        raise AssertionError(f"invalid remote revoke owner_label: {lease.owner_label!r}")


def _validate_remote_revoke_mounts(request, lease: RemoteRevokeFixtureLease) -> None:
    if not lease.owned_roots:
        raise AssertionError("remote revoke lease requires at least one owned_root")
    for root in lease.owned_roots:
        _validate_overlay_owned_root(request, root)
    if (
        lease.server_dir != lease.server_dir.resolve()
        or not lease.server_dir.is_dir()
        or not _path_under_roots(str(lease.server_dir), lease.owned_roots)
    ):
        raise AssertionError(f"invalid remote revoke server_dir: {lease.server_dir}")
    if (
        lease.ca_cert != lease.ca_cert.resolve()
        or not lease.ca_cert.is_file()
        or not _path_under_roots(str(lease.ca_cert), lease.owned_roots)
    ):
        raise AssertionError(f"invalid remote revoke ca_cert: {lease.ca_cert}")
    binary = lease.netbird_binary
    if (
        not binary.is_absolute()
        or binary != binary.resolve()
        or not binary.is_file()
        or not os.access(binary, os.X_OK)
        or bool(_installed_binary(str(binary)))
    ):
        raise AssertionError(f"invalid remote revoke netbird_binary: {binary}")


@contextlib.contextmanager
def register_remote_revoke_fixture(
    request, lease: RemoteRevokeFixtureLease
) -> Iterator[RemoteRevokeFixtureLease]:
    if not _remote_revoke_enabled(request):
        raise AssertionError(
            f"remote revoke fixture requires @{REMOTE_CONTAINER_MARK} and {REMOTE_CONTAINER_ENV}=1"
        )
    if request.node in _ACTIVE_REMOTE_REVOKE_LEASES:
        raise AssertionError("a remote revoke fixture lease is already active for this test")
    _validate_remote_revoke_names(lease)
    _validate_remote_revoke_mounts(request, lease)
    _ACTIVE_REMOTE_REVOKE_LEASES[request.node] = lease
    try:
        yield lease
    finally:
        _ACTIVE_REMOTE_REVOKE_LEASES.pop(request.node, None)


def _remote_local_docker_env(
    lease: RemoteRevokeFixtureLease, env: Mapping[str, str] | None = None
) -> bool:
    effective = os.environ if env is None else env
    if not isinstance(effective, Mapping):
        return False
    host = str(effective.get("DOCKER_HOST", "")).strip()
    if host and (
        not host.startswith("unix:///")
        or Path(host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        return False
    context = str(effective.get("DOCKER_CONTEXT", "")).strip()
    if (
        context not in ("", "default")
        or str(effective.get("DOCKER_TLS_VERIFY", "")).strip()
        or str(effective.get("DOCKER_CERT_PATH", "")).strip()
    ):
        return False
    docker_cfg = str(effective.get("DOCKER_CONFIG", "")).strip()
    if docker_cfg:
        return _path_under_roots(docker_cfg, lease.owned_roots)
    return _path_under_roots(str(effective.get("HOME", "")).strip(), lease.owned_roots)


def _remote_local_docker_invocation(
    lease: RemoteRevokeFixtureLease, argv, env: Mapping[str, str] | None = None
) -> bool:
    if not isinstance(argv, (list, tuple)) or len(argv) < 2 or str(argv[1]).startswith("-"):
        return False
    return _remote_local_docker_env(lease, env)


def _check_remote_revoke_docker_daemon(
    request, program, argv, env: Mapping[str, str] | None = None
) -> None:
    if Path(str(program)).name != "docker":
        return
    lease = _active_remote_revoke_lease(request)
    if lease is not None and not _remote_local_docker_invocation(lease, argv, env):
        raise AssertionError(
            f"remote revoke fixture tried to leave the local docker daemon: {argv!r}"
        )


def _parse_docker_flags(
    args: list[str],
    bool_flags: frozenset[str],
    value_flags: frozenset[str],
    *,
    stop_at_positional: bool = False,
) -> tuple[dict[str, list[str]], list[str]] | None:
    parsed: dict[str, list[str]] = {}
    positionals: list[str] = []
    idx = 0
    while idx < len(args):
        token = args[idx]
        if not token.startswith("-") or token == "-":
            if stop_at_positional:
                return parsed, args[idx:]
            positionals.append(token)
            idx += 1
            continue
        flag, eq, inline_val = token.partition("=")
        if not eq and flag in bool_flags:
            parsed.setdefault(flag, []).append("1")
            idx += 1
        elif eq and flag in value_flags:
            parsed.setdefault(flag, []).append(inline_val)
            idx += 1
        elif not eq and flag in value_flags and idx + 1 < len(args):
            parsed.setdefault(flag, []).append(args[idx + 1])
            idx += 2
        else:
            return None
    return parsed, positionals


def _remote_run_role_allowed(
    lease: RemoteRevokeFixtureLease,
    *,
    server: bool,
    image: str,
    opts: dict[str, list[str]],
) -> bool:
    caps = opts.get("--cap-add", [])
    devices = opts.get("--device", [])
    aliases = opts.get("--network-alias", [])
    volumes = [*opts.get("-v", []), *opts.get("--volume", [])]
    if server:
        return (
            image == REMOTE_SERVER_IMAGE
            and aliases in ([], ["box.test"])
            and not caps
            and not devices
            and volumes == [f"{lease.server_dir}:/nb"]
        )
    expected_volumes = {
        f"{lease.netbird_binary}:{REMOTE_NETBIRD_CONTAINER_PATH}:ro",
        f"{lease.ca_cert}:{REMOTE_CA_MOUNT_DEST}:ro",
    }
    return (
        image == REMOTE_CLIENT_IMAGE
        and not aliases
        and caps == ["NET_ADMIN"]
        and devices == ["/dev/net/tun"]
        and len(volumes) == len(expected_volumes)
        and set(volumes) == expected_volumes
    )


def _remote_run_allowed(lease: RemoteRevokeFixtureLease, args: list[str]) -> bool:
    parsed_pair = _parse_docker_flags(
        args,
        frozenset({"-d", "--detach"}),
        _REMOTE_RUN_VALUE_FLAGS,
        stop_at_positional=True,
    )
    if parsed_pair is None:
        return False
    opts, positionals = parsed_pair
    detached = bool(opts.get("-d") or opts.get("--detach"))
    names = opts.get("--name", [])
    networks = opts.get("--network", [])
    labels = opts.get("--label", [])
    if (
        not detached
        or opts.get("--pull") != ["never"]
        or labels != [lease.owner_label]
        or len(names) != 1
        or networks != [lease.network]
        or not positionals
        or names[0] not in lease.owned_containers
    ):
        return False
    return _remote_run_role_allowed(
        lease,
        server=names[0] == lease.server_container,
        image=positionals[0],
        opts=opts,
    )


def _remote_network_allowed(lease: RemoteRevokeFixtureLease, args: list[str]) -> bool:
    if not args:
        return False
    action, rest = args[0], args[1:]
    if action == "create":
        parsed = _parse_docker_flags(rest, frozenset({"--internal"}), frozenset({"--label"}))
        return (
            parsed is not None
            and "--internal" in parsed[0]
            and parsed[0].get("--label") == [lease.owner_label]
            and parsed[1] == [lease.network]
        )
    if action == "rm":
        parsed = _parse_docker_flags(rest, frozenset({"-f", "--force"}), frozenset())
        return parsed is not None and parsed[1] == [lease.network]
    return False


def _remote_container_op_allowed(
    lease: RemoteRevokeFixtureLease, subcmd: str, args: list[str]
) -> bool:
    if subcmd == "exec":
        parsed = _parse_docker_flags(
            args, frozenset({"-i", "-d"}), frozenset(), stop_at_positional=True
        )
        return parsed is not None and len(parsed[1]) >= 2 and parsed[1][0] in lease.owned_containers
    if subcmd in ("rm", "stop"):
        flags = frozenset({"-f", "--force", "-v", "--volumes"}) if subcmd == "rm" else frozenset()
        parsed = _parse_docker_flags(args, flags, frozenset())
        return (
            parsed is not None
            and bool(parsed[1])
            and all(target in lease.owned_containers for target in parsed[1])
        )
    if subcmd == "logs":
        parsed = _parse_docker_flags(args, frozenset(), frozenset({"--tail"}))
        return parsed is not None and parsed[1] == [lease.server_container]
    return False


def _throwaway_remote(request, argv, env: Mapping[str, str] | None = None) -> bool:
    if not _remote_revoke_enabled(request) or not isinstance(argv, (list, tuple)):
        return False
    lease = _active_remote_revoke_lease(request)
    if lease is None or not _remote_local_docker_invocation(lease, argv, env):
        return False
    words = [str(w) for w in argv]
    if Path(words[0]).name != "docker" or any(
        w == "dreamference-remote" or w.startswith("dreamference-remote:") for w in words
    ):
        return False
    subcmd, rest = words[1], words[2:]
    if subcmd == "run":
        return _remote_run_allowed(lease, rest)
    if subcmd == "network":
        return _remote_network_allowed(lease, rest)
    return _remote_container_op_allowed(lease, subcmd, rest)


# The throwaway overlay of tests/test_remote_overlay_live.py: a test marked `overlay_containers`, run
# only when RAGON_OVERLAY_LIVE=1, must register an active OverlayFixtureLease binding exact run
# resources, owned paths, checkout-built binary, local dockerd and management endpoint.
OVERLAY_CONTAINER_MARK: str = "overlay_containers"
OVERLAY_LIVE_ENV: str = "RAGON_OVERLAY_LIVE"
THROWAWAY_OVERLAY_PREFIX: str = "ragon-overlay-test-"
THROWAWAY_OVERLAY_IMAGE_PREFIX: str = "ragon-test/overlay-peer:ragon-overlay-test-"
THROWAWAY_OVERLAY_OWNER_LABEL: str = "com.dreamference.overlay-test.owner"
THROWAWAY_OVERLAY_SUBNET: str = "172.31.231.0/24"
THROWAWAY_OVERLAY_SERVER_ADDRESS: str = "172.31.231.10"
THROWAWAY_OVERLAY_SERVER_PORT: int = 443
MIN_OVERLAY_RUN_HEX_LEN: int = 8
MIN_OVERLAY_OWNER_HEX_LEN: int = 16


@dataclass(frozen=True)
class OverlayFixtureLease:
    run_id: str
    peer_image: str
    subnet: str
    management_endpoint: tuple[str, int]
    server_container: str
    node_container: str
    laptop_container: str
    clean_container: str
    owned_roots: tuple[Path, ...]
    ragon_binary: Path
    owner_label: str

    @classmethod
    def create(
        cls,
        *,
        run_id: str,
        owned_root: Path,
        ragon_binary: Path,
        owner_token: str,
    ) -> "OverlayFixtureLease":
        return cls(
            run_id=run_id,
            peer_image=f"ragon-test/overlay-peer:{run_id}",
            subnet=THROWAWAY_OVERLAY_SUBNET,
            management_endpoint=(
                THROWAWAY_OVERLAY_SERVER_ADDRESS,
                THROWAWAY_OVERLAY_SERVER_PORT,
            ),
            server_container=f"{run_id}-server",
            node_container=f"{run_id}-node",
            laptop_container=f"{run_id}-laptop",
            clean_container=f"{run_id}-clean",
            owned_roots=(Path(owned_root).resolve(),),
            ragon_binary=Path(ragon_binary).resolve(),
            owner_label=f"{THROWAWAY_OVERLAY_OWNER_LABEL}={owner_token}",
        )

    @property
    def owned_containers(self) -> frozenset[str]:
        return frozenset(
            {
                self.server_container,
                self.node_container,
                self.laptop_container,
                self.clean_container,
            }
        )

    @property
    def exec_containers(self) -> frozenset[str]:
        return frozenset({self.server_container, self.node_container, self.laptop_container})


_ACTIVE_OVERLAY_LEASES: WeakKeyDictionary[object, OverlayFixtureLease] = WeakKeyDictionary()


def _overlay_live_enabled(request) -> bool:
    return (
        os.environ.get(OVERLAY_LIVE_ENV) == "1"
        and request.node.get_closest_marker(OVERLAY_CONTAINER_MARK) is not None
    )


def _active_overlay_lease(request) -> OverlayFixtureLease | None:
    return _ACTIVE_OVERLAY_LEASES.get(request.node)


def _overlay_valid_hex(text: str, min_len: int) -> bool:
    return len(text) >= min_len and all(ch in "0123456789abcdef" for ch in text)


def _overlay_valid_run_id(value: str) -> bool:
    return value.startswith(THROWAWAY_OVERLAY_PREFIX) and _overlay_valid_hex(
        value.removeprefix(THROWAWAY_OVERLAY_PREFIX), MIN_OVERLAY_RUN_HEX_LEN
    )


def _overlay_valid_owner_label(label: str) -> bool:
    key, sep, token = label.partition("=")
    return (
        key == THROWAWAY_OVERLAY_OWNER_LABEL
        and bool(sep)
        and _overlay_valid_hex(token, MIN_OVERLAY_OWNER_HEX_LEN)
    )


def _pytest_basetemp(request) -> Path | None:
    factory = getattr(request.config, "_tmp_path_factory", None)
    return factory.getbasetemp().resolve() if factory is not None else None


def _validate_overlay_owned_root(request, root: Path) -> None:
    resolved = root.resolve()
    if root != resolved or not resolved.is_dir():
        raise AssertionError(f"overlay owned_root must be an existing resolved dir: {root}")
    real_home = Path(REAL_HOME).resolve()
    checkout = Path(CHECKOUT).resolve()
    basetemp = _pytest_basetemp(request)
    if real_home.is_relative_to(resolved):
        raise AssertionError(f"overlay owned_root covers REAL_HOME: {resolved}")
    if checkout.is_relative_to(resolved) or resolved.is_relative_to(checkout):
        raise AssertionError(f"overlay owned_root overlaps checkout: {resolved}")
    if basetemp is not None and basetemp.is_relative_to(resolved):
        raise AssertionError(f"overlay owned_root must be per-invocation, not {resolved}")
    for dot_dir in (".docker", ".local", ".config", ".cache", ".ragon"):
        protected = (real_home / dot_dir).resolve()
        if resolved.is_relative_to(protected) or protected.is_relative_to(resolved):
            raise AssertionError(f"overlay owned_root overlaps {protected}: {resolved}")


def _validate_overlay_names(lease: OverlayFixtureLease) -> None:
    expected_containers = (
        f"{lease.run_id}-server",
        f"{lease.run_id}-node",
        f"{lease.run_id}-laptop",
        f"{lease.run_id}-clean",
    )
    actual_containers = (
        lease.server_container,
        lease.node_container,
        lease.laptop_container,
        lease.clean_container,
    )
    if not _overlay_valid_run_id(lease.run_id):
        raise AssertionError(f"invalid overlay run_id: {lease.run_id!r}")
    if lease.peer_image != f"ragon-test/overlay-peer:{lease.run_id}":
        raise AssertionError(f"invalid overlay peer_image: {lease.peer_image!r}")
    if actual_containers != expected_containers:
        raise AssertionError(f"invalid overlay container names: {actual_containers!r}")
    if not _overlay_valid_owner_label(lease.owner_label):
        raise AssertionError(f"invalid overlay owner_label: {lease.owner_label!r}")


def _validate_overlay_endpoints_and_paths(request, lease: OverlayFixtureLease) -> None:
    if lease.subnet != THROWAWAY_OVERLAY_SUBNET:
        raise AssertionError(f"invalid overlay subnet: {lease.subnet!r}")
    host, port = lease.management_endpoint
    net = ipaddress.ip_network(lease.subnet)
    ip = ipaddress.ip_address(host)
    if ip not in net or ip in (net.network_address, net.broadcast_address):
        raise AssertionError(f"invalid overlay management host: {host!r}")
    if (
        not isinstance(port, int)
        or isinstance(port, bool)
        or not (1 <= port <= 65535)
        or port in MODEL_SERVER_PORTS
    ):
        raise AssertionError(f"invalid overlay management port: {port!r}")
    if not lease.owned_roots:
        raise AssertionError("overlay lease requires at least one owned_root")
    for root in lease.owned_roots:
        _validate_overlay_owned_root(request, root)
    binary = lease.ragon_binary
    if (
        not binary.is_absolute()
        or binary != binary.resolve()
        or not binary.is_file()
        or not os.access(binary, os.X_OK)
        or binary.name != "ragon"
        or bool(_installed_binary(str(binary)))
    ):
        raise AssertionError(f"invalid overlay ragon_binary: {binary}")


@contextlib.contextmanager
def register_overlay_fixture(request, lease: OverlayFixtureLease) -> Iterator[OverlayFixtureLease]:
    if not _overlay_live_enabled(request):
        raise AssertionError(
            f"overlay fixture requires @{OVERLAY_CONTAINER_MARK} and {OVERLAY_LIVE_ENV}=1"
        )
    if request.node in _ACTIVE_OVERLAY_LEASES:
        raise AssertionError("an overlay fixture lease is already active for this test")
    _validate_overlay_names(lease)
    _validate_overlay_endpoints_and_paths(request, lease)
    _ACTIVE_OVERLAY_LEASES[request.node] = lease
    try:
        yield lease
    finally:
        _ACTIVE_OVERLAY_LEASES.pop(request.node, None)


def _local_unix_docker_sockets() -> frozenset[Path]:
    paths = [Path("/var/run/docker.sock"), Path("/run/docker.sock")]
    if hasattr(os, "getuid"):
        paths.append(Path(f"/run/user/{os.getuid()}/docker.sock"))
    return frozenset(path.resolve() for path in paths)


def _path_under_roots(path_text: str, roots: tuple[Path, ...]) -> bool:
    if not path_text or not path_text.startswith("/"):
        return False
    candidate = Path(path_text).resolve()
    return any(candidate.is_relative_to(root) for root in roots)


def _overlay_local_docker_env(
    lease: OverlayFixtureLease, env: Mapping[str, str] | None = None
) -> bool:
    effective = os.environ if env is None else env
    if not isinstance(effective, Mapping):
        return False
    host = str(effective.get("DOCKER_HOST", "")).strip()
    if host and (
        not host.startswith("unix:///")
        or Path(host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        return False
    context = str(effective.get("DOCKER_CONTEXT", "")).strip()
    if (
        context not in ("", "default")
        or str(effective.get("DOCKER_TLS_VERIFY", "")).strip()
        or str(effective.get("DOCKER_CERT_PATH", "")).strip()
    ):
        return False
    docker_cfg = str(effective.get("DOCKER_CONFIG", "")).strip()
    if docker_cfg:
        return _path_under_roots(docker_cfg, lease.owned_roots)
    return _path_under_roots(str(effective.get("HOME", "")).strip(), lease.owned_roots)


def _overlay_local_docker_invocation(
    lease: OverlayFixtureLease, argv, env: Mapping[str, str] | None = None
) -> bool:
    if not isinstance(argv, (list, tuple)) or len(argv) < 2 or str(argv[1]).startswith("-"):
        return False
    return _overlay_local_docker_env(lease, env)


def _check_overlay_docker_daemon(
    request, program, argv, env: Mapping[str, str] | None = None
) -> None:
    if Path(str(program)).name != "docker":
        return
    lease = _active_overlay_lease(request)
    if lease is not None and not _overlay_local_docker_invocation(lease, argv, env):
        raise AssertionError(f"overlay fixture tried to leave the local docker daemon: {argv!r}")


def _overlay_allowed_volume(lease: OverlayFixtureLease, spec: str, *, allow_repo_ro: bool) -> bool:
    parts = spec.split(":")
    if len(parts) not in (2, 3):
        return False
    src, dst = parts[0], parts[1]
    mode = parts[2] if len(parts) == 3 else "rw"
    if not src.startswith("/") or not dst.startswith("/") or dst == "/":
        return False
    if _path_under_roots(src, lease.owned_roots) and mode in ("rw", "ro"):
        return True
    repo_root = Path(CHECKOUT).resolve()
    return allow_repo_ro and mode == "ro" and Path(src).resolve() == repo_root


def _split_docker_cp_endpoint(endpoint: str) -> tuple[str, str] | None:
    if ":" not in endpoint or endpoint.startswith(("/", ".")):
        return None
    container, _, path = endpoint.partition(":")
    return (container, path)


def _overlay_allowed_cp(lease: OverlayFixtureLease, src: str, dst: str) -> bool:
    src_c, dst_c = _split_docker_cp_endpoint(src), _split_docker_cp_endpoint(dst)
    if (src_c is None) == (dst_c is None):
        return False
    if dst_c is not None:
        container, container_path = dst_c
        if container not in lease.exec_containers or not container_path.startswith("/"):
            return False
        return _path_under_roots(src, lease.owned_roots) or (
            container == lease.laptop_container
            and container_path == "/usr/local/bin/ragon"
            and src.startswith("/")
            and Path(src).resolve() == lease.ragon_binary
        )
    assert src_c is not None
    container, container_path = src_c
    return (
        container in lease.exec_containers
        and container_path.startswith("/")
        and _path_under_roots(dst, lease.owned_roots)
    )


OVERLAY_RUN_BOOL_FLAGS: frozenset[str] = frozenset(
    {"-d", "--detach", "--rm", "-i", "--interactive"}
)
OVERLAY_RUN_PASSTHROUGH_FLAGS: frozenset[str] = frozenset(
    {
        "-e",
        "--env",
        "--memory",
        "--memory-swap",
        "--log-driver",
        "--log-opt",
        "--ulimit",
    }
)


def _overlay_in_subnet(subnet: str, addr: str) -> bool:
    try:
        return ipaddress.ip_address(addr) in ipaddress.ip_network(subnet)
    except ValueError:
        return False


def _overlay_valid_add_host(subnet: str, val: str) -> bool:
    host, sep, addr = val.partition(":")
    return bool(host and sep) and _overlay_in_subnet(subnet, addr)


def _overlay_record_run_list_kv(flag: str, val: str, state: dict[str, object]) -> bool | None:
    list_keys = {
        "--label": ("labels", lambda v: "=" in v),
        "-v": ("volumes", bool),
        "--volume": ("volumes", bool),
        "--cap-add": ("caps", lambda v: v == "NET_ADMIN"),
        "--device": ("devices", lambda v: v == "/dev/net/tun"),
    }
    entry = list_keys.get(flag)
    if entry is None:
        return None
    bucket_name, check = entry
    bucket = state[bucket_name]
    assert isinstance(bucket, list)
    bucket.append(val)
    return check(val)


def _overlay_record_run_kv(
    lease: OverlayFixtureLease, flag: str, val: str, state: dict[str, object]
) -> bool:
    if flag in ("--name", "--network"):
        key = flag.removeprefix("--")
        if key in state:
            return False
        state[key] = val
        return True
    listed = _overlay_record_run_list_kv(flag, val, state)
    if listed is not None:
        return listed
    validators = {
        "--hostname": lambda v: bool(v) and all(ch.isalnum() or ch == "-" for ch in v),
        "--add-host": lambda v: _overlay_valid_add_host(lease.subnet, v),
        "--ip": lambda v: _overlay_in_subnet(lease.subnet, v),
        "--restart": lambda v: v in ("no", "unless-stopped"),
    }
    if flag in validators:
        return validators[flag](val)
    return flag in OVERLAY_RUN_PASSTHROUGH_FLAGS and bool(val)


def _overlay_valid_run_profile(lease: OverlayFixtureLease, state: dict[str, object]) -> bool:
    name = state.get("name")
    network = state.get("network")
    image = state.get("image")
    labels = state["labels"]
    volumes = state["volumes"]
    bool_flags = state["bool_flags"]
    privileged_net = bool(state["caps"]) or bool(state["devices"])
    assert isinstance(labels, list)
    assert isinstance(volumes, list)
    assert isinstance(bool_flags, set)
    if lease.owner_label not in labels:
        return False
    if name == lease.server_container:
        expected = (lease.run_id, THROWAWAY_OVERLAY_SERVER_IMAGE, False, False)
    elif name == lease.node_container:
        expected = (lease.run_id, lease.peer_image, True, True)
    elif name == lease.laptop_container:
        expected = (lease.run_id, lease.peer_image, False, True)
    elif name == lease.clean_container and "--rm" in bool_flags:
        expected = ("none", lease.peer_image, False, False)
    else:
        return False
    exp_net, exp_image, allow_repo_ro, allow_net_admin = expected
    if network != exp_net or image != exp_image or (privileged_net and not allow_net_admin):
        return False
    return all(_overlay_allowed_volume(lease, v, allow_repo_ro=allow_repo_ro) for v in volumes)


def _overlay_allowed_run(lease: OverlayFixtureLease, args: list[str]) -> bool:
    state: dict[str, object] = {
        "bool_flags": set(),
        "labels": [],
        "volumes": [],
        "caps": [],
        "devices": [],
    }
    bool_flags = state["bool_flags"]
    assert isinstance(bool_flags, set)
    idx = 0
    while idx < len(args) and args[idx].startswith("-"):
        token = args[idx]
        if token in OVERLAY_RUN_BOOL_FLAGS:
            bool_flags.add(token)
            idx += 1
            continue
        flag, eq, inline_val = token.partition("=")
        if not eq and idx + 1 >= len(args):
            return False
        val = inline_val if eq else args[idx + 1]
        idx += 1 if eq else 2
        if not _overlay_record_run_kv(lease, flag, val, state):
            return False
    if idx >= len(args) or "name" not in state or "network" not in state:
        return False
    state["image"] = args[idx]
    return _overlay_valid_run_profile(lease, state)


def _overlay_allowed_targets(
    args: list[str], allowed_flags: set[str], allowed_targets: frozenset[str]
) -> bool:
    targets = [t for t in args if t not in allowed_flags]
    return bool(targets) and all(not t.startswith("-") and t in allowed_targets for t in targets)


def _overlay_consume_kv_flag(
    rest: list[str], idx: int, names: tuple[str, ...]
) -> tuple[str | None, int]:
    token = rest[idx]
    if token in names and idx + 1 < len(rest):
        return rest[idx + 1], idx + 2
    for prefix in names:
        if prefix.startswith("--") and token.startswith(f"{prefix}="):
            return token.split("=", 1)[1], idx + 1
    return None, idx


def _overlay_allowed_build(lease: OverlayFixtureLease, rest: list[str]) -> bool:
    tags: list[str] = []
    labels: list[str] = []
    contexts: list[str] = []
    idx = 0
    while idx < len(rest):
        token = rest[idx]
        tag, next_idx = _overlay_consume_kv_flag(rest, idx, ("-t", "--tag"))
        if tag is not None:
            tags.append(tag)
            idx = next_idx
            continue
        label, next_idx = _overlay_consume_kv_flag(rest, idx, ("--label",))
        if label is not None:
            labels.append(label)
            idx = next_idx
            continue
        if token in ("-q", "--quiet"):
            idx += 1
        elif token == "-":
            contexts.append(token)
            idx += 1
        else:
            return False
    return tags == [lease.peer_image] and labels == [lease.owner_label] and contexts == ["-"]


def _overlay_allowed_network_create(lease: OverlayFixtureLease, args: list[str]) -> bool:
    internal = False
    subnets: list[str] = []
    labels: list[str] = []
    names: list[str] = []
    idx = 0
    while idx < len(args):
        token = args[idx]
        subnet, next_idx = _overlay_consume_kv_flag(args, idx, ("--subnet",))
        if subnet is not None:
            subnets.append(subnet)
            idx = next_idx
            continue
        label, next_idx = _overlay_consume_kv_flag(args, idx, ("--label",))
        if label is not None:
            labels.append(label)
            idx = next_idx
            continue
        if token == "--internal":
            internal = True
            idx += 1
        elif token.startswith("-"):
            return False
        else:
            names.append(token)
            idx += 1
    return (
        internal
        and subnets == [lease.subnet]
        and labels == [lease.owner_label]
        and names == [lease.run_id]
    )


def _overlay_allowed_network(lease: OverlayFixtureLease, rest: list[str]) -> bool:
    if rest[:1] == ["create"]:
        return _overlay_allowed_network_create(lease, rest[1:])
    if rest[:1] == ["rm"]:
        return _overlay_allowed_targets(rest[1:], {"-f", "--force"}, frozenset({lease.run_id}))
    return False


def _overlay_allowed_logs(lease: OverlayFixtureLease, rest: list[str]) -> bool:
    names: list[str] = []
    idx = 0
    while idx < len(rest):
        token = rest[idx]
        _, next_idx = _overlay_consume_kv_flag(rest, idx, ("--tail",))
        if next_idx != idx:
            idx = next_idx
        elif token.startswith("-") or token not in lease.exec_containers:
            return False
        else:
            names.append(token)
            idx += 1
    return len(names) == 1


def _overlay_allowed_exec(lease: OverlayFixtureLease, rest: list[str]) -> bool:
    idx = 0
    while idx < len(rest) and rest[idx].startswith("-"):
        token = rest[idx]
        if token in ("-i", "--interactive", "-d", "--detach"):
            idx += 1
            continue
        _, next_idx = _overlay_consume_kv_flag(
            rest, idx, ("-e", "--env", "-w", "--workdir", "-u", "--user")
        )
        if next_idx == idx:
            return False
        idx = next_idx
    return idx + 1 < len(rest) and rest[idx] in lease.exec_containers


def _overlay_allowed_cp_cmd(lease: OverlayFixtureLease, rest: list[str]) -> bool:
    allowed_flags = {"-L", "--follow-link", "-a", "--archive", "-q", "--quiet"}
    positionals = [t for t in rest if t not in allowed_flags]
    return (
        len(positionals) == 2
        and all(not t.startswith("-") for t in positionals)
        and _overlay_allowed_cp(lease, positionals[0], positionals[1])
    )


def _throwaway_overlay(request, argv, env: Mapping[str, str] | None = None) -> bool:
    lease = _active_overlay_lease(request)
    if (
        lease is None
        or not _overlay_live_enabled(request)
        or not _overlay_local_docker_invocation(lease, argv, env)
    ):
        return False
    words = [str(w) for w in argv]
    if any(w == "dreamference-remote" or w.startswith("dreamference-remote:") for w in words):
        return False
    verb, rest = words[1], words[2:]
    image_set = frozenset({lease.peer_image})
    if verb == "image" and rest[:1] == ["rm"]:
        return _overlay_allowed_targets(rest[1:], {"-f", "--force"}, image_set)
    if verb == "container" and rest[:1] == ["rm"]:
        return _overlay_allowed_targets(
            rest[1:], {"-f", "--force", "-v", "--volumes", "-fv", "-vf"}, lease.owned_containers
        )
    handlers = {
        "build": lambda r: _overlay_allowed_build(lease, r),
        "rmi": lambda r: _overlay_allowed_targets(r, {"-f", "--force"}, image_set),
        "network": lambda r: _overlay_allowed_network(lease, r),
        "rm": lambda r: _overlay_allowed_targets(
            r, {"-f", "--force", "-v", "--volumes", "-fv", "-vf"}, lease.owned_containers
        ),
        "logs": lambda r: _overlay_allowed_logs(lease, r),
        "exec": lambda r: _overlay_allowed_exec(lease, r),
        "cp": lambda r: _overlay_allowed_cp_cmd(lease, r),
        "run": lambda r: _overlay_allowed_run(lease, r),
    }
    handler = handlers.get(verb)
    return handler(rest) if handler is not None else False


# The one opt-out of the offline rule: a test of the built `ragon` itself (test_ragon_slash_commands.py)
# may run the installed binary and, when the model server answers, reach it. Registered in pyproject.toml.
INSTALLED_BINARY_MARK: str = "installed_binary"

# Where a release install and `ragon-admin codex build` put the binaries, and the links to them.
INSTALLED_BINARY_DIRS: tuple = tuple(
    os.fspath(Path(REAL_HOME, d))
    for d in (".local/bin", ".local/share/dreamference", ".cache/dreamference/ragon-codex")
)


def _installed_binary(program) -> str:
    """The resolved path when `program` is a binary of the install (or a link to one), else ''."""
    import shutil

    text = str(program)
    if not text:
        return ""
    separators = (os.sep, os.altsep) if os.altsep else (os.sep,)
    located = text if any(sep in text for sep in separators) else (shutil.which(text) or "")
    if not located:
        return ""
    # `~` means the real home here, whatever HOME a test has set.
    if located == "~" or any(located.startswith("~" + sep) for sep in separators):
        located = REAL_HOME + located[1:]
    for candidate in (os.path.abspath(located), os.path.realpath(located)):  # noqa: PTH100
        if any(candidate == d or candidate.startswith(d + os.sep) for d in INSTALLED_BINARY_DIRS):
            return candidate
    return ""


@pytest.fixture(scope="session")
def built_example(tmp_path_factory) -> Callable[[str], str]:
    """Copies a Rust test example out of the build's target directory and returns the copy's path.

    The release build makes its examples in `~/.cache/dreamference/ragon-codex/target`, one of
    INSTALLED_BINARY_DIRS, where no unmarked test may start a program. An example is not the
    installed ragon, and the `installed_binary` mark would also lift the ban on the network.
    """

    @functools.cache
    def staged(binary: str) -> str:
        folder = tmp_path_factory.mktemp("built-example")
        return str(shutil.copy2(binary, folder / Path(binary).name))

    return staged


# The model server's public port and the engine's behind the gate (vllm_server/model_gate.py).
MODEL_SERVER_PORTS: tuple = (8000, 18000)


@pytest.fixture(autouse=True)
def _model_server_ports_are_free(monkeypatch):
    """A start looks whether its ports are free; whether this machine serves a model is not its affair."""
    from dreamference.config.port_claim import PortClaim
    from dreamference.config.ports import DEFAULT_MODEL_PORT, NODE_LINK_PORT_OFFSET

    taken = PortClaim.taken
    ours = {*MODEL_SERVER_PORTS, DEFAULT_MODEL_PORT + NODE_LINK_PORT_OFFSET}
    monkeypatch.setattr(
        PortClaim,
        "taken",
        staticmethod(lambda address, port: port not in ours and taken(address, port)),
    )


# The sign-in tests against the real accounts service (tests/test_web_signin_real.py) must also reach
# the node from an address that is not loopback: the web server limits wrong passwords there and
# never on loopback. A test marked `own_lan_address` may connect to the one port of a server it
# started, at an address of this machine's own interfaces; no such packet leaves the machine.
OWN_LAN_ADDRESS_MARK: str = "own_lan_address"

_OWN_LAN_ENDPOINTS: set[tuple[str, int]] = set()


def own_lan_address() -> str | None:
    """An IPv4 address of this machine that is not loopback, read from its interfaces (Linux)."""
    import socket

    try:
        import fcntl
    except ImportError:
        return None
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        for _, name in socket.if_nameindex():
            try:
                answer = fcntl.ioctl(probe, 0x8915, name.encode().ljust(256, b"\0"))  # SIOCGIFADDR
            except OSError:
                continue  # an interface without an IPv4 address
            found = socket.inet_ntoa(answer[20:24])
            if not ipaddress.ip_address(found).is_loopback:
                return found
    return None


@contextlib.contextmanager
def reach_own_lan_address(request, port: int) -> Iterator[None]:
    """Let this marked test connect to its own server's port at `own_lan_address()`."""
    assert request.node.get_closest_marker(OWN_LAN_ADDRESS_MARK), "mark the test own_lan_address"
    assert port not in MODEL_SERVER_PORTS
    host = own_lan_address()
    assert host, "this machine has no address besides loopback"
    _OWN_LAN_ENDPOINTS.add((host, port))
    try:
        yield
    finally:
        _OWN_LAN_ENDPOINTS.discard((host, port))


@pytest.fixture(autouse=True)
def _no_release_download(monkeypatch):
    def refused(cls, *args, **kwargs):
        raise AssertionError(
            "a test tried to download release assets from the network; stub it "
            "or restore the REAL_RELEASE_* names for a test of the downloader"
        )

    monkeypatch.setattr(ReleaseAssetDownloader, "ensure", classmethod(lambda cls, model_key: True))
    monkeypatch.setattr(ReleaseAssetDownloader, "download", classmethod(refused))
    monkeypatch.setattr(ReleaseAssetDownloader, "_fetch", classmethod(refused))


def _registered_endpoint(request, ip, port) -> bool:
    """A server the marked test itself started: the throwaway overlay's, or one at this machine's address."""
    if (str(ip), port) in _OWN_LAN_ENDPOINTS:
        return True
    lease = _active_overlay_lease(request)
    return (
        lease is not None
        and _overlay_live_enabled(request)
        and ip == ipaddress.ip_address(lease.management_endpoint[0])
        and port == lease.management_endpoint[1]
    )


@pytest.fixture(autouse=True)
def _no_model_server(monkeypatch, request):
    # Nothing in the suite may reach the model server: a test that did would hang behind the gate
    # while a benchmark holds it, or spend the model's time. Connections to its ports fail the
    # test by name; a test that needs a server starts its own on a free port (http.server, a
    # socket it bound). asyncio's sock_connect and http.client both go through socket.connect.
    import socket

    if request.node.get_closest_marker(INSTALLED_BINARY_MARK):
        return

    def refused(address):
        port = address[1] if isinstance(address, tuple) and len(address) >= 2 else None
        if port in MODEL_SERVER_PORTS:
            raise AssertionError(
                f"a test tried to connect to the model server at {address!r}; "
                "stub the request or serve a stand-in on a free port"
            )
        # No outbound traffic either: only loopback (and the unspecified address) is reachable.
        if isinstance(address, tuple) and address and isinstance(address[0], str):
            try:
                ip = ipaddress.ip_address(address[0].split("%")[0])
            except ValueError:
                return  # a name: socket.connect gets resolved addresses, so this is not a connect
            if _registered_endpoint(request, ip, port):
                return
            if not (ip.is_loopback or ip.is_unspecified):
                raise AssertionError(
                    f"a test tried to connect to {address!r}, off this machine; "
                    "stub the request or serve a stand-in on loopback"
                )

    original_connect, original_connect_ex = socket.socket.connect, socket.socket.connect_ex

    def connect(self, address):
        refused(address)
        return original_connect(self, address)

    def connect_ex(self, address):
        refused(address)
        return original_connect_ex(self, address)

    monkeypatch.setattr(socket.socket, "connect", connect)
    monkeypatch.setattr(socket.socket, "connect_ex", connect_ex)


# Docker subcommands that only read. Launch-command tests ask `docker info` and `docker image
# inspect`, which change nothing; anything else touches the machine's containers.
READ_ONLY_DOCKER: tuple = ("info", "version", "inspect", "ps", "images", "port", "logs", "stats")


# systemctl verbs that only read.
READ_ONLY_SYSTEMCTL: tuple = (
    "show",
    "status",
    "is-active",
    "is-enabled",
    "is-failed",
    "list-units",
    "show-environment",
    "cat",
)


def _changes_systemd(argv) -> bool:
    words = [str(w) for w in argv[1:]] if isinstance(argv, (list, tuple)) else str(argv).split()[1:]
    if (
        Path(str(argv[0] if isinstance(argv, (list, tuple)) else str(argv).split()[0])).name
        == "systemd-run"
    ):
        return True
    verbs = [w for w in words if not w.startswith("-")]
    return bool(verbs) and verbs[0] not in READ_ONLY_SYSTEMCTL


# The systemd commands a test may run. Each file of USER_MANAGERS starts a user manager of its
# own, in a scope that ends with it. The words name no unit of the machine's, and the manager's
# runtime folder is one the test made.
USER_MANAGER_SCOPE: tuple = (
    *("systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes", "env"),
    *(r"XDG_RUNTIME_DIR=/tmp/rws-[A-Za-z0-9_]+", r"SYSTEMD_UNIT_PATH=/[^:]+/home/[^:]+:/[^:]+"),
    *("/usr/lib/systemd/systemd", "--user", "--unit=basic.target", "--log-target=console"),
)
# tests/test_accounts_service_unit.py starts its manager behind bubblewrap: no network but its own, no
# process but its own, an empty /run/user, where the sockets of this machine's managers would be, and no
# file it can write but the test's own folder and the control groups.
APART_MANAGER_SCOPE: tuple = (
    *("systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes"),
    *("/usr/bin/bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--unshare-net", "--unshare-pid"),
    *("--die-with-parent", "--proc", "/proc", "--tmpfs", "/run/user"),
    *("--bind", "/sys/fs/cgroup", "/sys/fs/cgroup"),
    *("--bind", r"/tmp/ln[A-Za-z0-9_]+", r"/tmp/ln[A-Za-z0-9_]+"),
    *(r"/\S+", "-m", r"tests\.accounts_unit_session", r"/tmp/ln[A-Za-z0-9_]+"),
)
USER_MANAGERS: dict = {
    "test_web_user_service.py": USER_MANAGER_SCOPE,
    "test_code_index_scope.py": USER_MANAGER_SCOPE,
    "test_accounts_service_unit.py": APART_MANAGER_SCOPE,
}


def _throwaway_user_manager(request, argv) -> bool:
    import re

    allowed = USER_MANAGERS.get(request.node.path.name)
    if allowed is None or not isinstance(argv, (list, tuple)):
        return False
    return len(argv) == len(allowed) and all(
        re.fullmatch(pattern, str(word)) for pattern, word in zip(allowed, argv, strict=True)
    )


# What `server start` runs before a model load (VLLMServerManager._stop_index_scopes).
STOP_INDEX_SCOPES: tuple = ("systemctl", "--user", "stop", "ragon-index-*")


def _stops_own_index_scopes(request, argv, env) -> bool:
    """Whether the command stops index scopes of the user manager the test itself started.

    `systemctl --user` asks the manager of XDG_RUNTIME_DIR, and a session bus address would win.
    """
    import re

    asked = os.environ if env is None else env
    return (
        request.node.path.name == "test_code_index_scope.py"
        and isinstance(argv, (list, tuple))
        and tuple(argv) == STOP_INDEX_SCOPES
        and bool(re.fullmatch(r"/tmp/rws-[A-Za-z0-9_]+", str(asked.get("XDG_RUNTIME_DIR", ""))))
        and "DBUS_SESSION_BUS_ADDRESS" not in asked
    )


# launchctl verbs that only read.
READ_ONLY_LAUNCHCTL: tuple = ("print", "print-disabled", "list", "managername", "version")


def _changes_launchd(argv) -> bool:
    words = [str(w) for w in argv[1:]] if isinstance(argv, (list, tuple)) else str(argv).split()[1:]
    return bool(words) and words[0] not in READ_ONLY_LAUNCHCTL


# nmcli and iw words that change something; a reading (`device status`, `connection show`,
# `get power_save`) has none of them.
NETWORK_CHANGING_WORDS: tuple = (
    "modify",
    "set",
    "up",
    "down",
    "reapply",
    "connect",
    "disconnect",
    "delete",
    "add",
    "edit",
    "reload",
    "radio",
    "networking",
)


def _changes_network(argv) -> bool:
    words = [str(w) for w in argv[1:]] if isinstance(argv, (list, tuple)) else str(argv).split()[1:]
    return any(word in NETWORK_CHANGING_WORDS for word in words)


def _asks_for_model_servers(argv) -> bool:
    words = [str(w) for w in argv] if isinstance(argv, (list, tuple)) else []
    return words[:2] == ["docker", "ps"] and any("name=^dreamference-vllm-" in w for w in words)


def _changes_something(argv) -> bool:
    words = [str(w) for w in argv[1:]] if isinstance(argv, (list, tuple)) else str(argv).split()[1:]
    words = [w for w in words if not w.startswith("-")]
    if not words:
        return False
    if words[0] in READ_ONLY_DOCKER:
        return False
    if words[0] in ("image", "container", "network", "volume") and len(words) > 1:
        return words[1] not in ("inspect", "ls")
    return True


@pytest.fixture(autouse=True)
def _no_page_agent_of_this_mac(monkeypatch):
    # The public page's agents of the user who runs the suite must not decide a test: launchd has
    # none, and a call that would change something is refused by `_refuse_real_docker`.
    from dreamference.remote.remote_public_web_launchd import ABSENT, PublicWebLaunchd

    real = PublicWebLaunchd._run

    def run(argv):
        if argv[:2] == ["launchctl", "print"]:
            import subprocess

            return subprocess.CompletedProcess(argv, ABSENT, "", "no such service in tests")
        return real(argv)

    monkeypatch.setattr(PublicWebLaunchd, "_run", staticmethod(run))


@pytest.fixture
def systemd_page(monkeypatch):
    """The public page's units are systemd's, on a Mac that runs the test too."""
    from dreamference.remote.remote_public_web_launchd import PublicWebLaunchd

    monkeypatch.setattr(PublicWebLaunchd, "here", staticmethod(lambda: False))


@pytest.fixture(autouse=True)
def _no_real_psi_guard_unit(request, monkeypatch):
    # `server start` and `server stop` start and stop the user unit ragon-psi-guard; only its own
    # test (systemd mocked there) runs the real class.
    if request.module.__name__.endswith("test_psi_guard_unit"):
        return
    from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

    monkeypatch.setattr(PsiGuardUnit, "start", classmethod(lambda cls, container: False))
    monkeypatch.setattr(PsiGuardUnit, "stop", classmethod(lambda cls: None))


@pytest.fixture(autouse=True)
def _no_leaked_watchdog(monkeypatch):
    from dreamference.vllm_server import psi_watchdog

    monkeypatch.setattr(psi_watchdog, "which", lambda command: None)
    # A background `start_server` leaves its PSI watchdog running. One test did so against the
    # real /proc/pressure/memory, and the thread's `docker inspect` retries were counted by a
    # later test's fake `subprocess.run`, which then failed only when run after it.
    # A test that starts a watchdog must stop it, or keep it from starting.
    before = running()
    yield
    leaked = []
    for thread in running() - before:
        if thread.name != PSI_THREAD_NAME:
            continue
        thread.join(timeout=LEAK_GRACE_S)  # a stopped watchdog may still be finishing a sample
        if thread.is_alive():
            leaked.append(thread)
    if leaked:
        pytest.fail(f"the test left {len(leaked)} PSI watchdog thread(s) running; stop them")


@pytest.fixture(scope="session")
def _product_paths_in_tests():
    """The names under the real home that the test files took with `from dreamference... import`."""
    # Only the product's own objects: REAL_HOME and what a test made from it stay as they are.
    product = {
        id(value)
        for name, module in list(sys.modules.items())
        if module is not None and name.partition(".")[0] == "dreamference"
        for value in list(vars(module).values())
        if isinstance(value, (str, Path)) and _under_real_home(value)
    }
    tests = Path(CHECKOUT, "tests")
    return [
        (module, attribute, value)
        for module in list(sys.modules.values())
        if isinstance(module, ModuleType)
        and Path(vars(module).get("__file__") or "/").resolve().is_relative_to(tests)
        for attribute, value in list(vars(module).items())
        if id(value) in product
    ]


@pytest.fixture(autouse=True)
def _isolate_home(tmp_path_factory, monkeypatch, _product_paths_in_tests):
    # The product writes under `~`: Codex's home and more. Tests used to run against the real home
    # folder, and every run rewrote a user's agent config there with a test model the machine does
    # not serve. Each test gets its own home.
    home = tmp_path_factory.mktemp("home")
    monkeypatch.setenv("HOME", str(home))
    if sys.platform == "win32":
        from dreamference.node.service_key import is_private_path, set_windows_acl

        basetemp = tmp_path_factory.getbasetemp()
        if not is_private_path(basetemp):
            set_windows_acl(basetemp, private=True)
            set_windows_acl(home, private=True)
        # Windows expands `~` from USERPROFILE (then HOMEDRIVE/HOMEPATH), not HOME, and keeps its
        # per-user state under APPDATA/LOCALAPPDATA: point all of them into the test's home.
        monkeypatch.setenv("USERPROFILE", str(home))
        monkeypatch.delenv("HOMEDRIVE", raising=False)
        monkeypatch.delenv("HOMEPATH", raising=False)
        (home / "AppData" / "Roaming").mkdir(parents=True)
        (home / "AppData" / "Local").mkdir(parents=True)
        monkeypatch.setenv("APPDATA", str(home / "AppData" / "Roaming"))
        monkeypatch.setenv("LOCALAPPDATA", str(home / "AppData" / "Local"))
    # The HuggingFace cache follows these before HOME; a user's own setting would lead a test
    # that builds a docker command into creating folders in the real cache.
    for name in ("HF_HOME", "HF_HUB_CACHE", "HUGGINGFACE_HUB_CACHE", "XDG_CACHE_HOME"):
        monkeypatch.delenv(name, raising=False)
    # `ragon` exports CODEX_HOME to every command it runs, so a suite started by the agent, or by
    # Night Shift's sandboxed test run, resolved `$CODEX_HOME/night` and the rest to the real
    # ~/.ragon whatever HOME said: outside a sandbox it wrote the real `night/runner.lock`, and
    # inside one that write failed a test. A test that needs the variable sets it.
    monkeypatch.delenv("CODEX_HOME", raising=False)
    # `ragon-admin` extends NO_PROXY in its own environment (ProxyBypass), so a test that runs the
    # CLI would leave the value behind for the rest of the suite. Set first, so that it is restored
    # (deleted) even when the developer's shell had none; a test that needs one sets it.
    for name in ("NO_PROXY", "no_proxy"):
        monkeypatch.setenv(name, "")
        monkeypatch.delenv(name)

    # HOME alone does not reach paths a module resolved at import, like VLLM_CACHE_HOME: a test
    # that ran start_server stamped the real ~/.cache/dreamference/vllm/.compile_signature with a
    # test model's signature, so the next real `server start` saw a mismatch and discarded a
    # 467 MB torch.compile cache (an 8-12 minute recompile). Every string or Path attribute of a
    # dreamference module that lies under the real home is re-pointed at the same place under the
    # test's home -- including copies another module took with `from ... import`.
    for module_name, module in list(sys.modules.items()):
        if module is None or not (
            module_name == "dreamference" or module_name.startswith("dreamference.")
        ):
            continue
        for attribute, value in list(vars(module).items()):
            if (
                not attribute.startswith("__")
                and isinstance(value, (str, Path))
                and _under_real_home(value)
            ):
                monkeypatch.setattr(module, attribute, _in_home(home, value))
    # A test file's own copies too: one wrote a made-up identity over that of the gate serving on
    # the machine (#6854).
    for module, attribute, value in _product_paths_in_tests:
        monkeypatch.setattr(module, attribute, _in_home(home, value))


@pytest.fixture(autouse=True)
def _private_runtime_folder(request, monkeypatch):
    # `ragon web serve` finds the app-server's socket in XDG_RUNTIME_DIR, not under HOME. On a
    # machine whose user has Ragon running, a page under test showed that user's own chats, and a
    # turn sent from it would have run there. The folder is short: a socket's path has a limit.
    name = request.path.name
    if not name.endswith("_browser.py") and name not in {
        "test_first_sign_in_terminal.py",
        "test_first_sign_in_by_address.py",
    }:
        yield
        return
    with tempfile.TemporaryDirectory(prefix="rg-", ignore_cleanup_errors=True) as folder:
        monkeypatch.setenv("XDG_RUNTIME_DIR", folder)
        yield


def _real_spelling(value) -> str:
    """`value` as text, with the home's unresolved spelling replaced by the resolved one."""
    text = str(value)
    if text == REAL_HOME_SPELLING or text.startswith(REAL_HOME_SPELLING + os.sep):
        return REAL_HOME + text[len(REAL_HOME_SPELLING) :]
    return text


def _in_home(home: Path, value: str | Path) -> str | Path:
    """The same place under `home` as `value` has under the real home."""
    return type(value)(home / os.path.relpath(_real_spelling(value), REAL_HOME))


def _under_real_home(value) -> bool:
    text = _real_spelling(value)
    if text == CHECKOUT or text.startswith(CHECKOUT + os.sep):
        return False
    return text == REAL_HOME or text.startswith(REAL_HOME + os.sep)


# Test-only vLLM recipes. The registry serves one model, on SGLang, so the vLLM launcher's generic
# machinery (a recipe's speculative config, a pinned image, the KV dtype, self-speculation, env
# vars across the container boundary) is exercised against these instead. Their shapes are those
# of the Qwen 3.5 122B and Qwen 3.6 35B recipes the registry carried until recently.
VLLM_TEST_RECIPES = {
    "test-vllm-dflash": {
        "name": "Test vLLM recipe (INT4 AutoRound + external drafter)",
        "params_b": 122.0,
        "supported_precisions": ["AUTOROUND-INT4"],
        "min_memory_gb": 71.5,
        "max_memory_gb": 120.0,
        "compatible_gb10": True,
        "notes": "Test only.",
        "hf_repo_id": "example/vllm-dflash-int4-AutoRound",
        "supports_vision": True,
        "launch_overrides": {
            "attention_backend": "flash_attn",
            "docker_image": "example-vllm-dflash:1",
            "enable_prefix_caching": True,
            "env": {"VLLM_MARLIN_USE_ATOMIC_ADD": "1"},
            "extra_args": [
                "--max-num-seqs",
                "8",
                "--tensor-parallel-size",
                "1",
                "--dtype",
                "auto",
                "--default-chat-template-kwargs",
                '{"enable_thinking": false}',
            ],
            "gpu_memory_utilization": 0.7,
            "kv_cache_dtype": "auto",
            "max_model_len": 32768,
            "max_num_batched_tokens": 9048,
            "reasoning_parser": "qwen3",
            "speculative_config": {
                "attention_backend": "FLASH_ATTN",
                "method": "dflash",
                "model": "example/vllm-dflash-drafter",
                "num_speculative_tokens": 12,
            },
            "tool_call_parser": "qwen3_xml",
        },
    },
    "test-vllm-nvfp4": {
        "name": "Test vLLM recipe (NVFP4 + self-speculation)",
        "params_b": 35.0,
        "supported_precisions": ["NVFP4"],
        "min_memory_gb": 25.0,
        "max_memory_gb": 60.0,
        "compatible_gb10": True,
        "notes": "Test only.",
        "hf_repo_id": "example/vllm-moe-NVFP4",
        "launch_overrides": {
            "attention_backend": "flashinfer",
            "env": {"VLLM_MARLIN_USE_ATOMIC_ADD": "1"},
            "extra_args": ["--max-num-seqs", "4", "--tensor-parallel-size", "1", "--dtype", "auto"],
            "gpu_memory_utilization": 0.3,
            "kv_cache_dtype": "fp8",
            "max_model_len": 32768,
            "max_num_batched_tokens": 8192,
            "reasoning_parser": "qwen3",
            "speculative_config": {
                "method": "mtp",
                "moe_backend": "triton",
                "num_speculative_tokens": 3,
            },
            "tool_call_parser": "qwen3_xml",
        },
    },
    "test-vllm-dflash-draft": {
        "name": "Test drafter",
        "params_b": 0.8,
        "supported_precisions": ["BF16"],
        "min_memory_gb": 1.5,
        "max_memory_gb": 2.5,
        "compatible_gb10": True,
        "notes": "Test only.",
        "hf_repo_id": "example/vllm-dflash-drafter",
    },
}


# An absolute path that the node's own rules accept for its `ragon-admin` on this platform.
A_RAGON_ADMIN = (
    r"C:\ragon\ragon-admin.exe" if sys.platform == "win32" else "/opt/ragon/bin/ragon-admin"
)


def profile_home() -> Path:
    """The home folder of the account that runs the suite, whatever HOME a test sees."""
    if sys.platform == "win32":
        return Path(REAL_HOME)
    import pwd

    return Path(pwd.getpwuid(os.getuid()).pw_dir)


def only_its_user_reads(path: Path) -> bool:
    """Whether a file has mode 0600 and a folder 0700; on Windows, whether its ACL says the same.

    Windows shows mode bits it does not enforce (always 0666 or 0777).
    """
    if sys.platform == "win32":
        from dreamference.node.service_key import is_private_path

        return is_private_path(path)
    return stat.S_IMODE(path.stat().st_mode) == (0o700 if path.is_dir() else 0o600)


@pytest.fixture
def vllm_recipes(monkeypatch):
    """Adds the test-only vLLM recipes to the model registry for one test."""
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
    from dreamference.hardware.model_spec import ModelSpec

    for key, fields in VLLM_TEST_RECIPES.items():
        monkeypatch.setitem(ModelMatrixRegistry.MATRIX, key, ModelSpec(**fields))
    return VLLM_TEST_RECIPES


# --- macOS: tests that act on Linux-only facilities (see rel11-d-macos-tests) ---
# Each entry names the test functions of one file that need Linux (systemd, /proc, GNU tools, the
# root helper, an OS API Darwin lacks); on Linux they are collected and run exactly as before, on
# any other platform they are skipped with the reason. A test that fails on macOS for another
# reason is NOT listed here: it stays red so a real Mac failure stands out.
LINUX_ONLY_TESTS = {
    "test_cloud_task_token.py": (
        "cloud tasks run on a Linux node (O_DIRECTORY, flock)",
        (
            "test_a_running_tasks_token_asks_the_model_for_its_sender",
            "test_a_task_that_does_not_run_here_has_no_token",
            "test_a_token_ends_at_the_time_limit_though_nobody_has_looked_at_the_task",
            "test_a_token_ends_with_its_task",
            "test_a_token_is_no_good_from_another_machine_or_at_another_gate",
            "test_a_token_opens_nothing_but_the_model_calls",
            "test_each_attempt_of_a_task_has_a_token_that_ends_with_that_attempt",
            "test_one_tasks_end_leaves_the_others_token_and_no_token_opens_another",
            "test_the_plain_token_is_handed_over_once_and_is_in_no_record_or_answer",
        ),
        "darwin",
    ),
    "test_node_primary_only.py": (
        "the gate runs in a Linux container and is reached through its Unix socket",
        (
            "test_a_browser_behind_a_relay_on_the_node_is_not_a_program_of_the_node",
            "test_a_container_on_the_node_is_served_and_no_other_private_address",
            "test_a_program_on_the_node_itself_is_served",
            "test_a_third_machine_is_refused_everywhere_and_told_who_the_primary_is",
            "test_an_old_client_gets_the_message_also_when_it_sends_a_body",
            "test_other_machines_stay_as_they_are",
            "test_the_container_gets_the_folder_that_says_so",
            "test_the_gate_door_socket_fits_the_macos_unix_path_limit",
            "test_the_message_names_the_primary_by_its_id_when_no_name_is_known",
            "test_the_port_closes_at_the_next_request_once_the_node_is_paired",
            "test_who_the_node_is_stays_readable_so_that_a_client_finds_the_primary",
        ),
        "darwin",
    ),
    "test_remote_tunnel_real_ssh.py": (
        "the tunnel is a systemd or launchd unit; sshd runs from a config of its own only there",
        (
            "test_ssh_rejects_an_option_it_does_not_know_so_the_check_above_can_fail",
            "test_the_rendered_unit_opens_a_real_reverse_forward_against_a_loopback_sshd",
        ),
        "darwin",
    ),
    "test_docs_egress_audit_runs.py": (
        "the release step runs on the Linux builder (systemd, bwrap, strace)",
        ("test_the_release_step_hands_the_built_binary_to_the_audit_and_takes_its_verdict",),
        "darwin",
    ),
    "test_egress_audit.py": (
        "the egress audit traces a process with strace",
        ("test_script_passes_only_when_both_modes_pass_and_both_controls_catch_target",),
        "darwin",
    ),
    "test_mac_sidecars_bundle.py": (
        "the bundle of a Mac keeps the execute bit of its programs",
        (
            "test_a_bundle_without_searxng_is_refused",
            "test_the_assembled_bundle_has_the_layout_the_installer_and_packer_need",
        ),
        "darwin",
    ),
    "test_model_gate.py": (
        "the model gate runs in a Linux container (signals, O_NOFOLLOW, docker -v)",
        ("test_a_started_primary_serves_the_distribution_its_operator_staged",),
        "darwin",
    ),
    "test_model_gate_claude_access.py": (
        "the model gate runs in a Linux container (signals, O_NOFOLLOW, docker -v)",
        ("test_a_stopped_gate_process_writes_its_counts",),
        "darwin",
    ),
    "test_phone_qa.py": (
        "the scheduled phone check runs from a systemd timer",
        (
            "test_a_web_listener_that_does_not_come_up_says_why",
            "test_no_other_process_can_take_the_web_port_before_the_check_uses_it",
            "test_scheduled_overlay_command_passes_end_to_end_with_full_synthetic_fixtures",
            "test_scheduled_overlay_preserves_concurrent_peer_without_owned_enrolment",
        ),
        "darwin",
    ),
    "test_app_egress_ci.py": (
        "the egress audit traces a process with strace",
        ("test_clean_and_fetch_modes_pass_through_the_real_egress_audit",),
        "darwin",
    ),
    "test_conftest_guards.py": (
        "the guarded fixtures drive a local Docker daemon, systemd or launchd",
        (
            "test_a_test_sees_no_page_agent_of_this_mac",
            "test_night_systemd_lease_binds_exact_run_resources_and_local_dockerd",
            "test_overlay_guard_binds_exact_run_resources_paths_and_binary",
            "test_overlay_guard_denies_before_and_after_fixture_ownership",
            "test_overlay_guard_keeps_fixture_on_local_docker_daemon",
        ),
        "darwin",
    ),
    "test_fleet_provision.py": (
        "node prepare sets up a Linux node (accounts, apt, systemd)",
        (
            "test_prepare_on_a_ready_machine_changes_nothing",
            "test_prepare_runs_exactly_the_missing_steps",
            "test_the_real_steps_never_touch_ssh_the_network_accounts_or_apt",
        ),
        "darwin",
    ),
    "test_messenger_acceptance.py": (
        "the acceptance recorder needs directory descriptors and a terminal that select() can wait on",
        (
            "test_a_wrong_answer_fails_the_run_and_the_exit_code_says_so",
            "test_console_refuses_invalid_or_oversized_input_and_its_tail",
            "test_directory_swap_cannot_redirect_either_transcript",
            "test_kakao_records_phone_observations_and_separate_confirmations",
            "test_partial_confirmation_times_out_and_late_input_cannot_confirm",
            "test_replaced_transcript_is_refused_and_rollback_preserves_the_replacement",
            "test_the_transcript_and_status_are_written_with_tokens_masked",
            "test_transcript_rejects_a_symlink_in_the_output_directory",
            "test_transcripts_never_overwrite_an_existing_name_or_leave_a_partial_pair",
        ),
        "darwin",
    ),
    "test_model_gate_app_server.py": (
        "the shared app-server is a systemd user unit",
        (
            "test_a_start_names_a_realtime_port_that_is_not_a_port",
            "test_shared_realtime_takes_the_agents_switch_and_the_primary_users_port",
        ),
        "darwin",
    ),
    "test_node_prepare.py": (
        "node prepare sets up a Linux node (accounts, apt, systemd)",
        (
            "test_a_failed_command_skips_the_rest_of_its_step_but_not_the_next_step",
            "test_a_step_still_missing_afterwards_fails_and_is_named",
        ),
        "darwin",
    ),
    "test_remote_overlay_live.py": (
        "the overlay fixture runs on a local Docker daemon",
        (
            "test_overlay_cleanup_handles_container_collision_and_owned_partial_start",
            "test_overlay_cleanup_preserves_preexisting_resources_on_image_or_network_failure",
        ),
        "darwin",
    ),
    "test_remote_public_web_name.py": (
        "a public page is served only by a node that runs Linux or macOS",
        (
            "test_a_name_can_be_released_with_the_switch_off",
            "test_with_the_switch_on_the_binary_gets_the_level_and_the_words",
            "test_the_binarys_exit_code_is_the_commands",
        ),
        "darwin",
    ),
    "test_agent_runs_automation.py": (
        "the queue counts the runs of a primary, which runs Linux or macOS (/proc or ps)",
        ("test_automations_over_the_cap_wait_in_order_and_start_when_one_ends",),
        "darwin",
    ),
    "test_remote_public_web_enable.py": (
        "a public page is served only by a node that runs Linux or macOS",
        (
            "test_a_domain_of_your_own_stays_your_own",
            "test_a_mac_opens_the_page_with_agents_and_says_what_sleep_does",
            "test_a_tunnel_or_web_server_that_does_not_start_closes_the_page",
            "test_an_interrupted_enable_closes_the_page",
            "test_any_failure_closes_the_page_again",
            "test_enable_keeps_a_certificate_that_is_not_due",
            "test_enable_of_a_page_that_is_on_closes_it_first",
            "test_enable_opens_the_route_first_and_then_gets_the_certificate",
            "test_the_page_stays_off_without_the_typed_phrase",
        ),
        "darwin",
    ),
    "test_remote_revoke_wire.py": (
        "the relay fixture runs on a local Docker daemon",
        (
            "test_revoke_overlay_teardown_removes_only_recorded_resources",
            "test_throwaway_remote_docker_guard_allows_only_scoped_fixture_commands",
        ),
        "darwin",
    ),
    "test_admin_backups.py": (
        "node backups run through the Linux root helper",
        (
            "test_member_job_marks_unknown_on_disconnect_and_recovers",
            "test_member_job_rejects_mismatched_start_and_status_records",
            "test_runner_executes_paired_member_destinations_and_fleet_backups_over_signed_hop",
            "test_runner_refuses_unknown_and_inactive_accounts_and_allows_accounts_off_owner",
        ),
    ),
    "test_admin_exec.py": (
        "the job runs the Linux root helper",
        ("test_a44_host_setup_runs_only_verified_helper_verbs",),
    ),
    "test_admin_root.py": (
        "the root helper needs GNU flock/sha256sum and /proc",
        (
            "test_a_bad_ticket_is_refused_and_the_verb_does_not_run",
            "test_a_code_minted_by_the_emergency_page_backend_matches_the_real_helper_once",
            "test_a_job_id_works_once_and_the_used_file_is_root_s_and_pruned",
            "test_a_marker_line_of_another_live_job_stays_when_this_one_ends",
            "test_a_stale_marker_of_a_dead_process_is_ignored",
            "test_an_emergency_count_that_cannot_be_written_refuses_even_the_right_code",
            "test_an_expired_or_missing_emergency_code_is_no_match",
            "test_bridge_unit_installs_a_binary_the_signed_sums_list",
            "test_bridge_unit_refuses_a_binary_the_pinned_release_key_does_not_vouch_for",
            "test_bridge_unit_remove_disables_only_the_named_instance_and_names_are_checked",
            "test_desktop_profile_takes_no_path_and_loads_only_its_own_text",
            "test_emergency_check_needs_no_ticket_and_uses_the_code_up",
            "test_five_wrong_emergency_codes_delete_the_file_even_for_the_right_one_after",
            "test_mdns_service_writes_only_the_pinned_text_then_removes_it",
            "test_overlay_client_refuses_a_ca_other_than_the_one_the_ticket_names",
            "test_overlay_client_refuses_something_that_is_not_one_certificate",
            "test_package_installs_only_a_package_on_the_pinned_list",
            "test_parallel_wrong_emergency_codes_still_stop_at_five",
            "test_power_counts_an_unreadable_user_manager_as_a_running_job",
            "test_power_is_not_refused_by_its_own_job_unit_or_an_empty_answer",
            "test_power_is_not_refused_by_the_tickets_own_job_or_an_empty_marker",
            "test_power_is_refused_while_a_job_runs_unless_the_ticket_names_force",
            "test_power_passes_with_no_marker_and_refuses_a_marker_that_is_a_link",
            "test_power_refuses_while_a_user_side_admin_job_unit_runs_unless_forced",
            "test_power_refuses_while_the_marker_names_another_job_unless_forced",
            "test_power_runs_the_fixed_command_for_each_of_its_two_actions",
            "test_primary_key_set_replaces_the_pin_and_the_old_key_stops_working",
            "test_the_marker_is_removed_when_the_verb_fails_or_the_ticket_is_refused_late",
            "test_the_marker_is_written_by_the_helper_before_the_verb_and_removed_on_success",
        ),
    ),
    "test_amd_linux_ci.py": (
        "the workflow step uses GNU sed escapes (Linux runner)",
        ("test_wrong_ids_fail_non_zero_and_the_reference_passes",),
    ),
    "test_amd_linux_release_check.py": (
        "the half of the AMD Linux release check that runs on the box needs flock and GNU stat",
        (
            "test_a_box_that_cannot_be_looked_at_is_refused",
            "test_a_box_that_holds_anything_of_a_node_is_refused_before_the_first_change",
            "test_a_broken_install_server_start_or_model_list_fails_the_check",
            "test_a_ctest_run_of_fewer_than_25_tests_fails_though_ctest_exits_zero",
            "test_a_failed_clean_up_is_a_failed_check_that_keeps_what_recovery_needs",
            "test_a_port_spelled_unlike_the_products_is_refused_before_the_first_change",
            "test_a_resident_server_on_another_port_is_refused_too",
            "test_ctest_failure_fails",
            "test_default_image_is_the_registry_pinned_digest",
            "test_host_device_gid_is_passed_once_to_docker",
            "test_local_image_requires_no_pull_and_must_exist",
            "test_missing_gpu_device_fails_the_quick_check",
            "test_no_install_smoke_requested_fails_unless_explicitly_skipped",
            "test_passes_and_prints_one_line",
            "test_server_stop_runs_only_after_this_smoke_started_one",
            "test_the_installer_is_told_to_leave_the_host_and_port_8000_alone",
            "test_the_smoke_removes_all_it_created_and_can_run_again",
            "test_what_comes_up_during_the_install_is_refused_and_kept",
            "test_wrong_id_fails_non_zero",
        ),
    ),
    "test_auth_e2e_script.py": (
        "the script uses GNU date and bash 4, and runs on Linux CI",
        (
            "test_a_broken_owner_step_fails_e11",
            "test_a_client_without_the_app_or_a_display_blocks_the_run",
            "test_a_green_fake_run_writes_masked_evidence_and_removes_the_user",
            "test_a_hung_node_command_fails_its_step_at_the_step_timeout",
            "test_a_real_run_with_an_unreachable_node_is_blocked",
            "test_a_red_fake_run_still_removes_the_test_user",
            "test_a_set_up_e11_pipes_the_pairing_to_the_bot_and_a_person_file_does_not_count",
            "test_a_stale_driven_pass_does_not_carry_over",
            "test_e0d_reads_the_password_without_a_tty",
            "test_e13_revokes_a_fresh_key_on_the_primary_and_checks_the_secondary",
            "test_e14_needs_the_refusal_count_to_rise_on_both_nodes",
            "test_e7_with_a_client_drives_the_packaged_app_and_stages_the_user_there",
            "test_login_status_runs_over_plain_ssh_and_the_sign_in_steps_get_a_pty",
            "test_the_release_version_defaults_to_the_primarys",
            "test_without_the_owner_step_e11_is_not_run_and_the_gate_stays_green",
        ),
    ),
    "test_cli_night_handlers.py": (
        "Night Shift runs on Linux boxes (automations are Linux-only)",
        (
            "test_every_add_reports_a_refused_task",
            "test_every_add_uses_the_first_cadence_flag_that_is_set",
            "test_every_add_without_a_cadence_flag_is_daily",
            "test_every_drop_exit_code",
            "test_every_list_prints_one_json_line_per_template",
        ),
    ),
    "test_admin_start_failure.py": (
        "the test runs a server job, which macOS refuses by design (admin/runner.py)",
        (
            "test_a_lost_record_write_leaves_no_context_above_the_plan",
            "test_the_context_and_the_failure_share_one_write",
            "test_the_job_record_keeps_the_context_the_engine_was_given",
            "test_the_job_record_keeps_the_engines_own_smaller_plan",
        ),
    ),
    "test_desktop.py": (
        "the sandbox profile is AppArmor (Linux only)",
        ("test_the_script_changes_nothing_when_nothing_is_needed",),
    ),
    "test_desktop_qa_release_tag.py": (
        "the QA script needs xvfb-run and GNU tools (Linux runner)",
        (
            "test_exec_leg_preserves_error_line_when_other_nodes_follow",
            "test_exec_leg_retries_transient_mdns_browse_miss_then_passes",
        ),
    ),
    "test_egress_audit_forge_and_host.py": (
        "the host probe needs systemctl",
        ("test_the_audit_asks_the_configured_model_server_when_none_is_given",),
    ),
    "test_night_local_arm.py": (
        "the night script uses GNU date -I s",
        ("test_an_arms_engine_flags_and_environment_reach_its_container_and_nothing_else",),
    ),
    "test_night_shift.py": (
        "Night Shift runs on Linux boxes (systemd, /proc)",
        (
            "test_a_busy_app_server_holds_the_run_back_and_a_stale_marker_is_pruned",
            "test_a_ragon_replaced_by_a_rebuild_still_counts",
            "test_a_ragon_web_that_is_not_the_installed_ragon_keeps_its_marker",
            "test_enable_writes_absolute_paths_and_the_window",
            "test_the_desktop_apps_bundled_ragon_is_recognised_as_an_app_server",
            "test_disable_says_so_and_keeps_the_timer_when_systemctl_cannot_stop_it",
        ),
    ),
    "test_night_shift_host.py": (
        "Night Shift host probes read /proc",
        (
            "test_a_held_build_lock_is_heavy_work_and_a_free_one_is_not",
            "test_active_index_and_upstream_test_units_are_heavy_work",
            "test_heavy_work_is_still_reported_when_systemctl_cannot_be_run",
        ),
    ),
    "test_night_shift_migrate.py": (
        "Night Shift runs on Linux boxes (systemd, /proc/locks)",
        (
            "test_alternate_store_cannot_cut_over_the_users_legacy_timer",
            "test_cutover_and_undo_hold_the_runner_and_user_unit_locks",
            "test_failed_unit_restore_and_unsettled_commands_preserve_recovery_journal",
            "test_failed_update_cutover_retries_with_original_enablement",
            "test_linux_enable_cuts_over_legacy_timer_when_scheduler_is_ready",
            "test_migrate_preserves_queue_bytes_records_last_queued_is_idempotent_and_undoes_losslessly",
            "test_owner_enable_or_disable_voids_stale_cutover_journal",
            "test_refused_retry_keeps_legacy_schedule_and_reports_no_registration",
            "test_update_migration_cuts_over_once_and_preserves_a_later_undo",
            "test_update_migration_retries_after_failure_or_deferral",
            "test_update_preserves_pre_guard_undo",
            "test_update_preserves_window_and_undo_from_an_unstamped_migration",
            "test_update_query_error_leaves_legacy_units_untouched",
        ),
        "darwin",
    ),
    "test_night_shift_timer.py": (
        "Night Shift runs on Linux boxes (systemd timer)",
        (
            "test_enable_without_lingering_warns_that_the_timer_needs_a_login",
            "test_status_shows_the_next_run_a_run_in_progress_and_each_repositorys_queue",
            "test_status_without_a_timer_says_how_to_enable_it_and_that_the_queue_is_empty",
        ),
    ),
    "test_node_branches.py": (
        "the askpass peer check uses SO_PEERCRED (Linux only)",
        (
            "test_askpass_gives_another_user_nothing_and_keeps_answering",
            "test_askpass_peer_check_wants_this_uid_and_fails_closed",
        ),
    ),
    "test_node_serve_admin.py": (
        "node serve admin acts need Linux (macOS refuses them by design)",
        (
            "test_a_cancelled_job_holds_the_node_until_its_unit_stopped",
            "test_a_failed_or_interrupted_job_lets_the_node_go",
            "test_a_forced_reboot_or_shutdown_passes_a_member_job",
            "test_a_held_member_still_reads_energy_and_labs_and_refuses_their_changes",
            "test_a_job_folder_half_pruned_never_holds_the_node",
            "test_a_job_folder_without_a_readable_record_holds_the_node_while_its_unit_may_run",
            "test_a_job_whose_unit_failed_at_start_lets_the_node_go_at_once",
            "test_a_member_job_holds_the_node_until_it_ends",
            "test_a_member_start_without_a_receipt_store_starts_nothing",
            "test_a_node_step_of_the_primary_is_not_held_back",
            "test_a_queued_job_whose_unit_is_not_up_yet_holds_the_node_for_its_grace",
            "test_a_retried_member_start_answers_the_first_job_and_starts_one_unit",
            "test_a_unit_that_cannot_be_read_keeps_the_node_held",
            "test_an_unreadable_job_store_refuses_every_change",
            "test_job_start_binds_non_empty_admin_and_holds_change_lock_until_terminal",
            "test_member_inline_action_reusing_job_request_key_runs_nothing",
            "test_signed_linux_inline_action_locks_in_real_child",
            "test_signed_member_protected_job_refuses_cancellation",
            "test_t9_production_signs_for_a_member_enrolled_over_node_authorize",
            "test_the_hold_survives_a_restart_of_the_primary_and_a_lost_connection",
        ),
    ),
    "test_package_version.py": (
        "the workflow stamp step uses GNU sed -i (Linux runner)",
        ("test_the_stamped_wheel_reads_back_as_the_release",),
    ),
    "test_release_signing_workflow.py": (
        "the workflow step uses bash 4 (mapfile) on a Linux runner",
        (
            "test_a_missing_secret_stops_the_release_before_anything_is_signed",
            "test_a_secret_that_is_not_a_release_key_stops_the_release",
            "test_a_transition_the_trusted_key_did_not_sign_stops_the_release",
            "test_after_a_rotation_the_new_key_signs_and_the_transition_ships",
            "test_the_step_signs_every_file_and_attests_them_with_the_signature",
        ),
    ),
    "test_server_start_refusals.py": (
        "os.posix_fadvise exists on Linux only",
        ("test_the_eviction_counts_the_models_files_and_skips_its_directories",),
    ),
    "test_support_bundle.py": (
        "the support bundle runs the Linux root helper",
        (
            "test_t37_fail_closed_on_wrong_node_unowned_job_and_redaction_failure",
            "test_t37_planted_secrets_absent_and_bundle_offered_as_download_only",
        ),
    ),
    "test_swe_bench_coverage_scratch.py": (
        "reads /proc/self/fd",
        ("test_a_listing_that_fails_midway_returns_what_it_has_and_closes_the_directory",),
    ),
    "test_swe_bench_night_script.py": (
        "the night script is a Linux box script (GNU date/df/sed, bash 4)",
        (
            "test_a_lease_no_restore_ends_lets_the_gpu_lock_go_by_itself",
            "test_a_local_arms_night_unit_gets_an_hour_to_stop_and_others_the_default",
            "test_a_patch_that_is_not_mounted_stops_the_sglang_arm_before_any_probe",
            "test_a_phase_merge_not_in_force_stops_the_sglang_arm",
            "test_a_pinned_series_builds_from_its_own_chains_unit",
            "test_a_pinned_series_builds_ragon_once_records_it_and_never_rebuilds",
            "test_an_unpinned_ref_neither_builds_nor_records",
            "test_max_parallel_reaches_the_nights_config_and_not_the_smoke",
            "test_restore_keep_stops_the_arms_and_keeps_the_gpu_lock_for_the_night",
            "test_restore_keep_with_no_lease_is_a_plain_restore",
            "test_runtime_patches_need_a_serve_py_that_mounts_them",
            "test_start_needs_disk_for_one_chunk_of_the_largest_repository",
            "test_start_passes_the_shard_to_the_unit_but_never_to_a_smoke",
            "test_start_refuses_a_turn_end_night_where_only_one_arm_pins_the_key",
            "test_start_refuses_when_an_arm_fails_its_smoke_and_touches_nothing_else",
            "test_start_smokes_every_arm_with_its_own_options_before_the_unit",
            "test_start_stops_at_the_first_arm_that_fails_its_smoke",
            "test_the_engine_ab_serves_each_arm_on_the_remote_machine_and_restores_production",
            "test_the_image_cache_reaches_the_nights_and_the_smokes_settings",
            "test_the_next_night_adopts_the_lease_so_the_gpu_lock_is_never_let_go",
            "test_the_night_folder_reaches_the_helper_and_the_unit",
            "test_the_night_holds_the_engines_gpu_lock_from_its_first_serve_until_production_is_back",
            "test_the_sglang_arm_mounts_the_runtime_patch_and_proves_the_phase_merge_before_it_is_ready",
            "test_without_runtime_patches_the_sglang_arm_starts_as_before",
        ),
    ),
    "test_typing.py": (
        "mypy on darwin flags os.posix_fadvise (Linux-only attribute) in a ratchet locked on Linux",
        ("test_no_mypy_error_count_rises_above_the_baseline",),
    ),
    "test_vllm_server_probes.py": (
        "os.posix_fadvise exists on Linux only",
        (
            "test_eviction_counts_only_the_files_the_kernel_took_the_advice_for",
            "test_eviction_skips_a_file_it_cannot_open_and_the_rest_still_count",
        ),
    ),
    "test_ask_evals.py": (
        "the night script swe_bench_ab.sh is a Linux box script (bash 4)",
        ("test_a_switched_on_slot_runs_before_the_arms_and_holds_the_gate",),
    ),
    "test_fleet_hub_fetch.py": (
        "the donor's key commands run GNU sed -i on a Linux node",
        (
            "test_the_lan_copy_key_only_reads_the_folder_and_only_from_the_lan",
            "test_the_lan_copy_leaves_the_donors_own_key_when_its_file_has_no_final_newline",
        ),
        "darwin",
    ),
    "test_accounts_thread_move.py": (
        "the open-database check scans /proc/*/fd (accounts_thread_move.py _refuse_open)",
        ("test_dry_run_changes_nothing_and_an_open_database_refuses_the_move",),
        "darwin",
    ),
    "test_node_pairing.py": (
        "the paired model-probe trust is Linux-only (node_model_probe.py PairedModelTrust.current)",
        (
            "test_existing_paired_info_binds_the_gate_leaf_and_refuses_unattested_replies",
            "test_model_probe_carries_validated_enrolled_port_across_topologies",
        ),
    ),
    "test_model_gate_tls.py": (
        "the paired model-probe trust is Linux-only (node_model_probe.py PairedModelTrust.current)",
        ("test_enrolled_non_default_gate_resolves_and_authenticates_each_topology",),
    ),
    "test_swe_bench_chooser_v2.py": (
        "the test runs the container's script on the host, which needs GNU `timeout` (absent on macOS)",
        (
            "test_the_four_stages_in_containers_scored_beside_v1_and_resumed",
            "test_the_fake_model_needs_no_server",
        ),
    ),
    "test_codex_branded_builder.py": (
        "build_docs_index builds only on Linux (codex_branded_builder.py)",
        ("test_ragon_docs_builds_from_its_own_crate_installs_its_runtime_and_is_linked",),
    ),
    "test_weekly_prerelease.py": (
        "the release script uses bash 4 (mapfile), which a Linux runner has",
        (
            "test_a_full_release_still_needs_every_windows_asset",
            "test_a_linux_and_mac_pre_release_is_signed_without_any_windows_file",
            "test_a_pre_release_without_a_linux_or_mac_asset_is_stopped",
            "test_a_release_with_windows_keeps_and_signs_its_powershell_scripts",
            "test_a_weekly_release_without_a_desktop_deb_is_stopped",
            "test_any_other_windows_file_stops_the_pre_release_before_it_is_published",
        ),
    ),
    "test_remote_access.py": (
        "these run `openssl` itself; on Windows they have not been tried",
        (
            "test_a_certificate_for_the_overlay_name_is_kept_until_it_is_due",
            "test_a_handshake_tells_the_node_from_a_stranger_and_from_nothing",
            "test_the_ca_is_name_constrained_and_signs_only_what_it_may",
            "test_the_cas_folders_are_private_and_names_compare_as_dns_names_do",
            "test_with_the_public_certificate_443_must_serve_exactly_the_installed_leaf",
        ),
        "darwin",
    ),
    "test_remote_certificate_inventory.py": (
        "these run `openssl` itself; on Windows they have not been tried",
        (
            "test_box_only_setup_does_not_report_old_control_plane_files",
            "test_inventory_checks_model_and_overlay_certificates_without_reading_keys",
            "test_inventory_reports_expiry_of_scoped_private_leaf",
            "test_overlay_anchor_excluded_subtree_takes_precedence_over_permitted_scope",
            "test_overlay_anchor_requires_critical_dns_scope",
        ),
        "darwin",
    ),
}


def pytest_collection_modifyitems(config, items):
    """Skips the Linux-only tests (LINUX_ONLY_TESTS) when the suite runs on another platform.

    An entry may name further platforms after its tests; there they run.
    """
    _skip_windows_posix_tests(items)
    if sys.platform == "linux":
        return
    for item in items:
        entry = LINUX_ONLY_TESTS.get(item.path.name)
        if entry and item.originalname in entry[1] and sys.platform not in entry[2:]:
            item.add_marker(pytest.mark.skip(reason=f"Linux only: {entry[0]}"))


# --- Windows (rel11-d-windows-tests): what a native Windows node cannot do in a test ---
# Windows is "not linux", so everything in LINUX_ONLY_TESTS is skipped there too. On top of it:
# (1) no import error is ever turned into a skip: modules and tests import fcntl/pwd lazily or
#     guarded, so a collection error on Windows is a real one;
# (2) a test function whose own source calls a POSIX-only API is skipped with the group's reason.
# A test that fails on Windows for any other reason is NOT listed: it stays red and goes on the
# box list (scratch/reports/rel11-win3-proofs.md). RAGON_TEST_SIMULATE_WINDOWS=1 applies (2) on
# Linux with those modules blocked (and applies the source-group skips), which is how the collection
# fix was proved without a box.
_POSIX_ONLY_MODULES = ("fcntl", "pwd", "grp", "termios", "resource", "pty", "tty", "syslog")


class _WindowsSimulationImports(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path=None, target=None) -> None:
        if fullname in _POSIX_ONLY_MODULES:
            raise ModuleNotFoundError(f"No module named {fullname!r}", name=fullname)


def _block_posix_imports(config: pytest.Config) -> None:
    patch = pytest.MonkeyPatch()
    config.add_cleanup(patch.undo)
    # Pytest and its plugins may already have loaded some of these modules.
    for name in _POSIX_ONLY_MODULES:
        patch.delitem(sys.modules, name, raising=False)
    patch.setattr(sys, "meta_path", [_WindowsSimulationImports(), *sys.meta_path])


_WINDOWS_ONLY_TEST_GROUPS = (
    (
        "user and group ids (os.getuid/chown/pwd/grp) do not exist on Windows",
        re.compile(r"os\.(getuid|geteuid|getgid|getegid|setuid|chown|lchown)\b|\bpwd\.|\bgrp\."),
    ),
    (
        "process groups, fork, fifos, ptys (os.fork/killpg/setsid/mkfifo/pty/fcntl) do not exist on Windows",
        re.compile(
            r"os\.(fork|killpg|setsid|getpgid|getpgrp|setpgid|mkfifo|openpty|forkpty)\b"
            r"|\bpty\.|\btermios\b|\bresource\.|\bfcntl\."
        ),
    ),
    (
        "directory file descriptors (os.O_DIRECTORY) do not exist on Windows",
        re.compile(r"os\.O_DIRECTORY\b"),
    ),
    (
        "POSIX signals (SIGKILL/SIGHUP/SIGUSR1/SIGALRM...) do not exist on Windows",
        re.compile(
            r"signal\.(SIGKILL|SIGHUP|SIGUSR1|SIGUSR2|SIGALRM|SIGSTOP|SIGCONT|SIGPIPE|SIGQUIT|alarm|setitimer)\b"
        ),
    ),
)


def _windows_like() -> bool:
    return sys.platform == "win32" or os.environ.get("RAGON_TEST_SIMULATE_WINDOWS") == "1"


def _skip_windows_posix_tests(items):
    """Skips the tests whose own source calls a POSIX-only API (Windows only)."""
    import inspect

    if not _windows_like():
        return
    for item in items:
        func = getattr(item, "function", None)
        if func is None:
            continue
        try:
            source = inspect.getsource(func)
        except (OSError, TypeError):
            continue
        for reason, pattern in _WINDOWS_ONLY_TEST_GROUPS:
            if pattern.search(source):
                item.add_marker(pytest.mark.skip(reason=f"Windows: {reason}"))
                break


_DOCKER_STUB_MODULES = {
    "test_vllm_server",
    "test_ragon_serve_engine",
    "test_launch_recipes",
    "test_adapter_serving",
    "test_amd_platform",
    "test_sglang_phase_merge",
    "test_model_gate",
}


@functools.cache
def _linux_host_has_docker() -> bool:
    """Bug #2390: a build host without Docker failed 46 launch-command tests that never talk to a daemon."""
    return VLLMServerManager().is_docker_available()


@pytest.fixture(autouse=True)
def _docker_stand_in_where_docker_is_absent(request, monkeypatch):
    """Builds Docker launch commands on a host that is not Linux (a Mac has no docker).

    The tests assert the command a node would run, never that a daemon answers. Linux hosts keep
    the real check where docker answers (it is itself under test), and a stand-in where it does
    not; a test that wants "no docker" sets its own answer.
    """
    if request.module.__name__.split(".")[-1] not in _DOCKER_STUB_MODULES:
        return
    if sys.platform != "linux" or not _linux_host_has_docker():
        monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)


REAL_HTTP_SERVER_BIND = http.server.HTTPServer.server_bind


@pytest.fixture
def stock_http_server_bind(monkeypatch):
    """Use the standard-library bind for tests of product DNS behavior."""
    monkeypatch.setattr(http.server.HTTPServer, "server_bind", REAL_HTTP_SERVER_BIND)


def _bind_without_reverse_lookup(self):
    """`HTTPServer.server_bind` without `socket.getfqdn`, which takes 35 s on a Mac for 127.0.0.1."""
    socketserver.TCPServer.server_bind(self)
    self.server_name, self.server_port = self.server_address[:2]


def _names_under(path: str) -> list[str]:
    """Names directly under a folder, empty when it cannot be listed."""
    try:
        return [entry.name for entry in os.scandir(path)]
    except OSError:
        return []


def _profile_listing() -> set[str]:
    """Entries two levels under the real profile (Windows), the places a test would create state."""
    found: set[str] = set()
    for top in _names_under(os.fspath(REAL_HOME)):
        found.add(top)
        found.update(f"{top}/{sub}" for sub in _names_under(os.fspath(Path(REAL_HOME) / top)))
    return found


_PROFILE_AT_START: set[str] | None = None
# A hosted Windows runner gains these (AppData's Roaming\Mozilla and Local\Mozilla, seen through
# their old names) once per machine, also during files that open no browser. Every test already has
# a temporary profile (`_isolate_home`); the program that makes them is not known, so no setting of
# the run's own can point it elsewhere. Only these two exact folders pass.
_MADE_BY_THE_MACHINE = {"Application Data/Mozilla", "Local Settings/Mozilla"}


def pytest_sessionstart(session):
    """Windows: remember the real profile's entries so the end of the run can compare."""
    global _PROFILE_AT_START
    if sys.platform == "win32" and not hasattr(session.config, "workerinput"):
        _PROFILE_AT_START = _profile_listing()


def pytest_sessionfinish(session, exitstatus):
    """Windows: fail the run if a test created anything in the real profile."""
    if _PROFILE_AT_START is None or hasattr(session.config, "workerinput"):
        return
    gained = sorted(_profile_listing() - _PROFILE_AT_START - _MADE_BY_THE_MACHINE)
    if gained:
        sys.stderr.write(f"\nthe run created entries in the real profile: {gained[:40]}\n")
        session.exitstatus = pytest.ExitCode.TESTS_FAILED


# What a Windows program cannot start without: a test's short `env` for a child leaves them out.
_PYTHON3_FOLDER = ""  # Windows: the folder of the run's own `python3`
# Windows: programs that Linux and macOS have by these names (the Store's `python3` is a stub).
_WINDOWS_PROGRAMS: dict[str, str] = {"python3": sys.executable}
_WINDOWS_CHILD_NEEDS = ("SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATHEXT", "TEMP", "TMP")


def _windows_child_env(env: Mapping[str, str]) -> dict[str, str]:
    """A child's `env` as a test means it: its HOME is the profile, and Windows' own names are there."""
    made = {str(name): value for name, value in env.items()}
    given = {name.upper() for name in made}
    made.update(
        (name, os.environ[name])
        for name in _WINDOWS_CHILD_NEEDS
        if name not in given and name in os.environ
    )
    if "PATH" in made:
        # `a:C:\\b` and `a:/usr/bin` are lists joined for POSIX; `C:/b` is one folder.
        folders = re.sub(r"(?<=[^;:]{2}):(?=[A-Za-z]:[\\/]|/)", os.pathsep, made["PATH"])
        if _PYTHON3_FOLDER and _PYTHON3_FOLDER not in folders.split(os.pathsep):
            folders += os.pathsep + _PYTHON3_FOLDER
        made["PATH"] = folders
    own_home = made.get("HOME") not in (None, "", os.environ.get("HOME"))
    if own_home and made.get("USERPROFILE") in (None, os.environ.get("USERPROFILE")):
        made["USERPROFILE"] = made["HOME"]
    return made


def _called_by_product() -> bool:
    """Whether the nearest caller among the repository's files is the product's own code.

    The standard library's frames are passed over: `subprocess.run` reaches `Popen` from there.
    """
    here = Path(__file__)
    frame = sys._getframe(1)
    while frame is not None:
        path = Path(frame.f_code.co_filename)
        if path != here and path.is_relative_to(here.parents[1]):
            return path.is_relative_to(here.parents[1] / "dreamference")
        frame = frame.f_back
    return False


def _windows_call(program: str, args: tuple, kwargs: dict) -> tuple[tuple, dict]:
    """Give Windows test subprocesses the program paths and environment they need."""
    if sys.platform != "win32":
        return args, kwargs
    if kwargs.get("env") is not None:
        kwargs = {**kwargs, "env": _windows_child_env(kwargs["env"])}
    if program == "bash" and _called_by_product():
        # Let product callers see the same bare command lookup as outside pytest.
        return args, kwargs
    argv = args[0] if args else kwargs.get("args")
    if program in _WINDOWS_PROGRAMS and isinstance(argv, (list, tuple)):
        argv = [_WINDOWS_PROGRAMS[program], *argv[1:]]
        args, kwargs = ((argv, *args[1:]), kwargs) if args else (args, {**kwargs, "args": argv})
    return args, kwargs


def _bash_and_python3_on_path() -> None:
    """Windows: the `bash` and `openssl` of Git, and a `python3` for scripts, for the whole run.

    Git for Windows puts neither its bash nor a python3 on PATH, so a test of a shell script or of
    a workflow's step failed before the script began. The `python3` ends its lines as on Linux.
    """
    global _PYTHON3_FOLDER
    git = shutil.which("git")
    for root in Path(git).resolve().parents if git else ():
        if (root / "bin" / "bash.exe").is_file():
            os.environ["PATH"] = f"{root / 'bin'}{os.pathsep}{os.environ['PATH']}"
            _WINDOWS_PROGRAMS["/bin/sh"] = str(root / "bin" / "sh.exe")
            _WINDOWS_PROGRAMS["/bin/bash"] = str(root / "bin" / "bash.exe")
            # A bare `bash` reaches System32's WSL stub first, which starts no script (#3713, #3752).
            _WINDOWS_PROGRAMS["bash"] = str(root / "bin" / "bash.exe")
            break
    folder = _PYTHON3_FOLDER = tempfile.mkdtemp(prefix="ragon-python3-")
    openssl = root / "usr" / "bin" / "openssl.exe" if git else None
    if shutil.which("openssl") is None and openssl and openssl.is_file():
        # Git's own, by a stand-in: beside it lies a strace that is not Linux's.
        write_python_standin(
            Path(folder),
            "openssl",
            "import subprocess, sys\n"
            f"sys.exit(subprocess.run([{str(openssl)!r}, *sys.argv[1:]]).returncode)",
        )
    atexit.register(shutil.rmtree, folder, ignore_errors=True)
    interpreter = Path(sys.executable).as_posix()
    Path(folder, "python3").write_text(
        f'#!/bin/bash\nset -o pipefail\n"{interpreter}" "$@" | tr -d "\\r"\n', newline="\n"
    )
    os.environ["PATH"] = f"{folder}{os.pathsep}{os.environ['PATH']}"


@pytest.fixture
def real_bash() -> str:
    """A bash that runs scripts: the PATH's on Linux and macOS, Git's on Windows, else a skip.

    System32's `bash.exe` is the WSL launcher stub, never a shell, so it does not count.
    """
    found = _WINDOWS_PROGRAMS.get("bash") if sys.platform == "win32" else shutil.which("bash")
    if not found:
        pytest.skip("needs a real bash (Git for Windows' bash.exe; System32's is the WSL stub)")
    return found


def _localhost_is_ipv4_first() -> None:
    """Windows: `localhost` tries 127.0.0.1 first, as on Linux and macOS.

    It names ::1 first there, and Windows takes two seconds to refuse a connection nobody listens
    for: a test with a few requests to its own server ran into its time limit.
    """
    original = socket.getaddrinfo

    @functools.wraps(original)
    def getaddrinfo(host, *args, **kwargs):
        found = original(host, *args, **kwargs)
        if host in ("localhost", b"localhost"):
            found.sort(key=lambda address: address[0] != socket.AF_INET)
        return found

    socket.getaddrinfo = getaddrinfo


# The parts of the product that make a symbolic link on Linux and macOS only; tests drive them on
# Windows too, with the bundle or the units of another system.
LINKS_ONLY_ELSEWHERE = {
    "clean_browser_installer.py",  # the Linux and the Mac browser; Windows' runs in place
    "codex_branded_builder.py",  # the commands in ~/.local/bin; Windows has its folder on PATH
    "run_phone_qa.py",  # systemd's timer
    "report.py",  # the live messenger suite, a systemd timer too
    "release_asset_plan.py",  # the release job's Ubuntu check step links the checkout as `source`
}


def _a_test_links_where_its_account_may() -> None:
    """Windows: a test that makes a symbolic link is skipped for an account without that right.

    So is one that drives a part of `LINKS_ONLY_ELSEWHERE`. Any other link the product makes there
    still fails with WinError 1314.
    """
    original = os.symlink

    @functools.wraps(original)
    def symlink(source, link, *args, **kwargs):
        try:
            return original(source, link, *args, **kwargs)
        except OSError as error:
            caller = sys._getframe(1)
            while re.search(r"pathlib|tarfile", caller.f_code.co_filename) and caller.f_back:
                caller = caller.f_back
            maker = Path(caller.f_code.co_filename)
            allowed = maker.parent == Path(__file__).parent or maker.name in LINKS_ONLY_ELSEWHERE
            if getattr(error, "winerror", None) == 1314 and allowed:
                pytest.skip("this Windows account may not make symbolic links")
            raise

    os.symlink = symlink


def _home_is_the_profile() -> None:
    """Windows: a test that sets HOME sets USERPROFILE, where Windows looks for the home folder."""
    original = pytest.MonkeyPatch.setenv

    @functools.wraps(original)
    def setenv(self, name, value, prepend=None):
        original(self, name, value, prepend)
        if name == "HOME":
            original(self, "USERPROFILE", value)

    pytest.MonkeyPatch.setenv = setenv


def pytest_configure(config):
    """macOS: a short temp folder for a Unix socket, and no reverse lookup when a test server binds.

    The per-user temp folder of a Mac is ~100 characters, which with a test's folder passes the 104
    bytes of a Unix socket's path; a loopback bind that asks DNS for its own name stalls for 35 s.
    On Linux, block POSIX-only imports when the Windows simulation is enabled.
    """
    if sys.platform == "linux" and _windows_like():
        _block_posix_imports(config)
    if sys.platform == "win32":
        _home_is_the_profile()
        _a_test_links_where_its_account_may()
        _localhost_is_ipv4_first()
        _bash_and_python3_on_path()
    if sys.platform != "darwin":
        return
    http.server.HTTPServer.server_bind = _bind_without_reverse_lookup
    if config.option.basetemp or hasattr(config, "workerinput"):
        return
    base = Path("/tmp") / f"pt-{os.getpid()}"
    config.option.basetemp = base
    config.add_cleanup(lambda: shutil.rmtree(base, ignore_errors=True))


class FakeDocker:
    """The little of docker the Ask conformance rig asks: images, inspect, run, rm."""

    def __init__(self, images=("busybox",)):
        self.images, self.up, self.calls = list(images), False, []
        self.stopped = self.mine = False
        self.data = ""  # what is mounted as the container's data folder
        self.can_pull = True

    def __call__(self, *argv):
        import subprocess

        self.calls.append(argv)
        out, code = "", 0
        if argv[0] == "images":
            out = "\n".join(self.images)
        elif argv[0] == "inspect":
            if not (self.up or self.stopped):
                code = 1
            elif "Labels" in (asked := argv[argv.index("-f") + 1]):
                out = "1" if self.mine else ""
            else:
                from dreamference.forge.forge_container import DATA_MOUNT_FORMAT

                out = asked.replace("{{.Id}}", "f" * 64)
                out = out.replace("{{.State.Running}}", "true" if self.up else "false")
                out = out.replace(DATA_MOUNT_FORMAT, self.data)
        elif argv[0] == "pull":
            code = 0 if self.can_pull else 1
            if self.can_pull:
                self.images.append(argv[1])
        elif argv[0] == "run":
            self.up = self.mine = True
            mounts = [value for flag, value in itertools.pairwise(argv) if flag == "-v"]
            self.data = next((m.rpartition(":")[0] for m in mounts if m.endswith("/gitea")), "")
        elif argv[0] == "rm":
            self.up = self.stopped = False
        return subprocess.CompletedProcess(argv, code, out, "")


@pytest.fixture(autouse=True)
def ask_docker(request, monkeypatch):
    """The Ask conformance tests stage a running forge through a docker that is not real."""
    if not request.module.__name__.startswith("test_ask_conformance"):
        return None
    import ask_conformance_stage_a as stage_a

    fake = FakeDocker()
    monkeypatch.setattr(stage_a, "_docker", fake)
    return fake


@pytest.fixture
def followed_junction(tmp_path_factory) -> None:
    """Skips where Windows refuses to follow a junction this account made (Redirection Trust)."""
    if sys.platform != "win32":
        return
    from dreamference import link_or_copy

    folder = tmp_path_factory.mktemp("junction-probe")
    target, link = folder / "target", folder / "link"
    target.mkdir()
    link_or_copy._junction(target, link)
    try:
        next(link.iterdir(), None)  # open() would lose the Windows error number
    except OSError as error:
        if getattr(error, "winerror", None) != 448:
            raise
        pytest.skip("this session does not follow a junction its account made (WinError 448)")


@pytest.fixture
def no_symlinks(monkeypatch) -> None:
    """A Windows account without the privilege to create symbolic links (WinError 1314)."""

    def refused(source, link, *_args, **_kwargs):
        error = OSError(22, "A required privilege is not held by the client", str(source))
        error.winerror = 1314
        raise error

    monkeypatch.setattr(os, "symlink", refused)
