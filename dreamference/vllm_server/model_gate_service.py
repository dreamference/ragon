"""The model gate: the one door in front of the model server (specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18).

This file is executed *inside* the gate's container, not on the host: `ModelGate` bind-mounts a
copy of it into the model server's own image (which carries a Python) and runs it there, as
`DiffusionServerManager` does with its service. It is imported on the host too (by the tests and
by `ModelGate` for the state it reports), so it uses the standard library only.

The engine listens on loopback at an internal port; this proxy owns the public port, on every
interface, as the engine did. Every request passes through (answers streamed, never buffered)
unless a SWE-bench run holds the gate: then a request that is not the run's is answered
503 in the API's own error shape, naming the run and its ETA, and never reaches the engine.

A `/v1/responses` body is read whole and passes `model_gate_guard.py`, which turns what `ragon`'s loop
guard asks in the body's `client_metadata` (a length cap, a sampling arm) into the request's own
fields where the body sets none; a body that asks for nothing goes on byte for byte.

A generation request that names its job (`X-Ragon-Job`, which coord's `ragon` calls send) gets
one `usage` line in the gate's log when its connection ends: the job, the path and the token counts
the engine's answer carried (its `usage` object, read as the answer streams by, never held back),
so the work a job did on the node can be counted. An untagged request logs nothing new.

A request is the run's when it comes from the run's internal Docker network: its containers reach
the model at that network's gateway, so their source address is in the network's subnet, which
the run writes into its record. No other client can send from there without the Docker socket.

The state is two files the host writes and this process only reads, on every request:
`run.json` (the run's record, refreshed by a heartbeat) and `pause.json` (`ragon-admin night
pause`). A missing, unreadable or stale run record means the gate is open, so a run that dies
without cleaning up cannot keep the model closed: a heartbeat older than `STALE_S` is ignored.

The gate is also the front door for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md
§6): a WebSocket upgrade on `/` is a Codex `--remote` attach. It is refused 403 with an `Origin`
header and 401 without a valid bearer, as Codex's own listener does, then carried to the node's
shared app-server on its Unix socket: the upgrade is handed on and the bytes copied both ways
unchanged, so every frame (text, binary, ping, pong, close and its code) reaches the other side as
it was sent. `/readyz` and `/healthz` answer as Codex's listener does: 200 with an empty body.
"""

import argparse
import asyncio
import contextlib
import contextvars
import functools
import hashlib
import importlib
import ipaddress
import json
import os
import re
import signal
import ssl
import sys
import time
import urllib.parse
import uuid
from collections.abc import Awaitable, Callable, Coroutine
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

# The adapter rules, copied beside this file into the gate's container (`ModelGate.start`), where
# the package is not installed and the interpreter may run isolated (`-I`), so the copy is found by
# this file's own folder.
try:
    gate_adapters = importlib.import_module("dreamference.vllm_server.model_gate_adapters")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_adapters = importlib.import_module("model_gate_adapters")
GateAdapters = gate_adapters.ModelGateAdapters
try:
    gate_metrics = importlib.import_module("dreamference.vllm_server.model_gate_metrics")
except ImportError:
    gate_metrics = importlib.import_module("model_gate_metrics")
# The loop guard's rules (what `ragon` asks in a request's client_metadata), copied the same way.
try:
    gate_guard = importlib.import_module("dreamference.vllm_server.model_gate_guard")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_guard = importlib.import_module("model_gate_guard")
GateGuard = gate_guard.ModelGateGuard
# The node's certificate and the port that serves TLS beside plain HTTP, copied the same way.
try:
    gate_tls = importlib.import_module("dreamference.vllm_server.model_gate_tls")
    gate_listener = importlib.import_module("dreamference.vllm_server.model_gate_listener")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_tls = importlib.import_module("model_gate_tls")
    gate_listener = importlib.import_module("model_gate_listener")
GateTls = gate_tls.ModelGateTls
GateListener = gate_listener.ModelGateListener
# The host timer and the Docker gate see the same Linux boot ID. The receipt
# lives in the gate's read-only state mount, beside the staged certificate.
BOOT_ID_PATH: Final = Path("/proc/sys/kernel/random/boot_id")
CERTIFICATE_BOOT_FILE: Final = "certificates-boot"
CERTIFICATE_CHECK_WAIT_S: Final = 30.0
VALID_CERTIFICATE_CHECK_WAIT_S: Final = 5.0
CERTIFICATE_CHECK_POLL_S: Final = 0.25
CERTIFICATE_EXPIRED: Final = "The staged node HTTPS certificate has expired."


# The primary's door in front of the gate, and the port on this machine only, copied the same way.
try:
    gate_door = importlib.import_module("dreamference.vllm_server.model_gate_door")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_door = importlib.import_module("model_gate_door")
GateDoor = gate_door.ModelGateDoor
port_claim = gate_door.port_claim
# The credential check (§10 of the auth spec), copied the same way.
try:
    gate_auth = importlib.import_module("dreamference.vllm_server.model_gate_auth")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_auth = importlib.import_module("model_gate_auth")
GateAuth = gate_auth.ModelGateAuth
# What the gate answers for an upstream Codex: model list, limit headers, /backend-api stubs, CORS.
try:
    gate_compat = importlib.import_module("dreamference.vllm_server.model_gate_compat")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_compat = importlib.import_module("model_gate_compat")
GateCompat = gate_compat.ModelGateCompat
# Placement and secondaries for remote sessions (§7.2), copied the same way.
try:
    gate_placement = importlib.import_module("dreamference.vllm_server.model_gate_placement")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_placement = importlib.import_module("model_gate_placement")
GatePlacement = gate_placement.GatePlacement
# The managed settings of an account's remote sessions, copied the same way.
try:
    gate_managed = importlib.import_module("dreamference.vllm_server.model_gate_managed")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_managed = importlib.import_module("model_gate_managed")
ManagedConfig = gate_managed.ManagedConfig
# Which account began each turn of the shared app-server, copied the same way.
try:
    gate_turns = importlib.import_module("dreamference.vllm_server.model_gate_turns")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_turns = importlib.import_module("model_gate_turns")
# Remote control through the primary (§7.4, S23): relayed hosts, controllers and watchers.
try:
    gate_control = importlib.import_module("dreamference.vllm_server.model_gate_control")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_control = importlib.import_module("model_gate_control")
# Exec-server rendezvous has its own registry and uses the pinned Noise wire.
try:
    gate_exec_registry = importlib.import_module(
        "dreamference.vllm_server.model_gate_exec_registry"
    )
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_exec_registry = importlib.import_module("model_gate_exec_registry")
# Cloud tasks as node jobs (§7.5): the store and the node-to-node routes, copied the same way.
try:
    gate_cloud = importlib.import_module("dreamference.vllm_server.model_gate_cloud")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    gate_cloud = importlib.import_module("model_gate_cloud")
GateCloud = gate_cloud.CloudTasks
if TYPE_CHECKING:  # the names annotations use; the module itself is imported above
    from dreamference.vllm_server.model_gate_door import Handler
    from dreamference.vllm_server.model_gate_placement import Config, Decision, Target
    from dreamference.vllm_server.model_gate_relay import RelayAccount

# Answered by the gate itself, never forwarded: what the gate is doing, as JSON.
PROBE_PATH: Final[str] = "/ragon-gate"
METRICS_PATH: Final[str] = "/metrics"
MAX_COURIERS: Final[int] = 64  # router deliveries of input whose client has gone, at once

# Methods, framings and status values the code compares against.
METHOD_GET: Final[str] = "GET"
METHOD_HEAD: Final[str] = "HEAD"
METHOD_OPTIONS: Final[str] = "OPTIONS"
RESPONSES_PATH: Final[str] = "/v1/responses"
# What the OpenAI adapter made of the request this connection carries (one task a connection).
OPENAI_PLAN: Final[contextvars.ContextVar[Any]] = contextvars.ContextVar(
    "openai_plan", default=None
)
# The reference of the API key a connection's request came with, for its usage (CL-47).
CALLER_KEY: Final[contextvars.ContextVar[str | None]] = contextvars.ContextVar(
    "caller_key", default=None
)
# What reads the usage of that key or of the request's account from the answer of a generation
# request (`ModelGateKeyMeter`).
KEY_METER: Final[contextvars.ContextVar[Any]] = contextvars.ContextVar("key_meter", default=None)
# The account a connection's request came from, for its count of tokens (`end_tap`).
CALLER_SUBJECT: Final[contextvars.ContextVar[str | None]] = contextvars.ContextVar(
    "caller_subject", default=None
)
CLAUDE_PATHS: Final[tuple[str, ...]] = ("/v1/messages", "/v1/models")
CLAUDE_HEADER: Final[bytes] = b"anthropic-version"
# The routes that this node's own services answer while the same switch is on
# (`model_gate_api_services.SERVICES`).
API_SERVICE_PATHS: Final[tuple[str, ...]] = (
    "/v1/embeddings",
    "/v1/audio/transcriptions",
    "/v1/audio/speech",
)
STATE_CLOSED: Final[str] = "closed"
KEY_PAUSED_UNTIL: Final[str] = "paused_until"
FRAMING_CHUNKED: Final[str] = "chunked"
FRAMING_LENGTH: Final[str] = "length"
CHUNKED_TOKEN: Final[bytes] = b"chunked"
EXPECT_CONTINUE: Final[bytes] = b"100-continue"
NO_USER: Final[str] = "-"
CRLF: Final[bytes] = b"\r\n"
# The absolute form of a target: a scheme and a host without user data, then the path or the query.
ABSOLUTE_FORM: Final[re.Pattern[str]] = re.compile(r"https?://[^/?#\\@]+(?=[/?]|$)", re.IGNORECASE)
TARGET_CHARACTERS: Final[re.Pattern[str]] = re.compile(r"[\x21\x22\x24-\x7e\x80-\xff]+")
# A `%` that starts no escape, and the escapes of the characters that never need one (RFC 3986).
BROKEN_ESCAPE: Final[re.Pattern[str]] = re.compile(r"%(?![0-9A-Fa-f]{2})")
NEEDLESS_ESCAPE: Final[re.Pattern[str]] = re.compile(
    r"%(?:2[DdEe]|3[0-9]|4[1-9A-Fa-f]|5[0-9AaFf]|6[1-9A-Fa-f]|7[0-9AaEe])"
)
# The engine routes that print its launch settings, the engine key among them.
ENGINE_SETTINGS_PATHS: Final[tuple[str, ...]] = ("/server_info", "/get_server_info")
SECONDS_PER_MINUTE: Final[int] = 60
SHORT_ETA_MAX_HOURS: Final[int] = 3
SHORT_ETA_MIN_MINUTES: Final[int] = 5
REQUEST_LINE_PARTS: Final[int] = 3
HTTP_CONTINUE: Final[int] = 100
HTTP_SWITCHING_PROTOCOLS: Final[int] = 101
HTTP_OK_FLOOR: Final[int] = 200
HTTP_REDIRECT_FLOOR: Final[int] = 300
USAGE_CARRY: Final[str] = "carry"
HTTP_BAD_REQUEST: Final[int] = 400
# How often the gate takes the results of the cloud tasks this machine ran.
CLOUD_REPORTS_EVERY_S: Final[float] = 5.0
# The longest a node's or a client's cloud body may take to arrive.
CLOUD_READ_TIMEOUT_S: Final[float] = 60.0
# The longest a refused node call is drained, so that the caller can still read the refusal.
NODE_DRAIN_S: Final[float] = 2.0
# Node reports (16 MB each) held in memory at once; a node sends a refused one again later.
CLOUD_REPORT_SLOTS: Final[int] = 2
REFUSED_DRAIN_IDLE_S: Final[float] = 0.25
REFUSED_BODY_DRAIN_BYTES: Final[int] = 32 * 1024
HTTP_NOT_FOUND: Final[int] = 404
IDS_TTL_S: Final[float] = 5.0
# The least time from one question for a missing name to the next: wrong names ask no more often.
ASK_AGAIN_S: Final[float] = 1.0

# The primary's accounts service (`dreamference/accounts/accounts_service.py`, port `ACCOUNTS_PORT`)
# answers the sign-in routes; the gate forwards them there, whatever its state, so a run holding the
# gate never blocks a sign-in or a logout (specs/DREAMFERENCE_AUTH.md §5.1). A literal: this file
# runs in the gate's container, without the package.
ACCOUNTS_UPSTREAM: Final[tuple[str, int]] = ("127.0.0.1", 18100)
ACCOUNT_PATHS: Final[tuple[str, ...]] = (
    "/oauth/token",
    "/oauth/browser/session",
    "/oauth/revoke",
    "/oauth/userinfo",
    "/.well-known/jwks.json",
    "/.well-known/openid-configuration",
    "/ragon/v1/setup",
    "/ragon/v1/feedback",
    "/ragon/v1/update-policy",
)
# Company sign-in from the desktop app and `ragon login --device-auth` (AUTH §5.5): Codex's device
# client asks for a code, polls for its approval and names the page to open. These three requests
# and no other method or path below them, and on a primary's gate only.
ACCOUNT_DEVICE_ROUTES: Final[tuple[tuple[str, str], ...]] = (
    ("POST", "/api/accounts/deviceauth/usercode"),
    ("POST", "/api/accounts/deviceauth/token"),
    ("GET", "/codex/device"),
)
# Added for a loopback peer only, any copy a client sends dropped: the accounts service makes the
# node's first account only for a caller on the node itself (specs/DREAMFERENCE_AUTH.md §8.6).
NODES_PATH: Final[str] = "/ragon/v1/nodes"
LOCAL_HEADER: Final[bytes] = b"x-ragon-local"
# The browser's address, which `ragon web` adds when it passes an account request on from the node:
# such a request is on the node only when that browser is (ragon-rs/web/src/account.rs).
RELAY_HEADER: Final[bytes] = b"x-ragon-peer"
# Set by the gate for a caller off this node (it drops any copy a client sends).
SOURCE_HEADER: Final[bytes] = b"x-ragon-source"
UNKNOWN_SOURCE: Final[str] = "unknown"
# The accounts service (http.server) breaks header lines at a bare CR or LF too.
HEAD_LINE_BREAK: Final[re.Pattern[bytes]] = re.compile(rb"\r\n|\r|\n")
# A header line: a token, a colon at once, a value. No fold, no junk.
HEADER_LINE: Final[re.Pattern[bytes]] = re.compile(rb"[!#$%&'*+.^_`|~0-9A-Za-z-]+:")
ACCOUNT_PREFIXES: Final[tuple[str, ...]] = (
    "/ragon/v1/users",
    "/ragon/v1/bindings",
    "/ragon/v1/nodes",
    "/ragon/v1/usage",
    "/ragon/v1/plugins.git",
    "/backend-api/ps/plugins",
    "/backend-api/plugins/featured",
)

RUN_FILE: Final[str] = "run.json"
PAUSE_FILE: Final[str] = "pause.json"

# A run's record counts only while its heartbeat is this recent (the run refreshes it every 15 s).
STALE_S: Final[float] = 180.0

# Read-only probes pass even while the gate is closed: the launcher reads /v1/models before its
# first turn, and the run's own admission, Night Shift and `ragon-code` read /metrics. None of them
# runs the model. `/health_generate` does, and is not here.
READ_ONLY_PATHS: Final[tuple[str, ...]] = (
    "/health",
    "/v1/models",
    METRICS_PATH,
    "/get_model_info",
    "/get_server_info",
    "/server_info",
    "/model_info",
    "/version",
    "/ping",
    PROBE_PATH,
)
# Every engine route outside `/v1/` that the public port passes on. The others run the model past
# the gate's checks (`/generate`) or act on the engine for everybody (`/flush_cache`): a caller on
# this machine who needs one asks the engine's own port.
ENGINE_ROUTES: Final[tuple[str, ...]] = (*READ_ONLY_PATHS, "/tokenize")
# The closed list of what goes on to the engine under `/v1/` (USAGE_LIMITS UL-38): the paths that
# make the model work, each behind the sign-in check and the meter, and the ones without a charge.
# A model's own entry is below `/v1/models/`. Any other path is refused.
METERED_PATHS: Final[tuple[str, ...]] = gate_adapters.GENERATION_PATHS
ENGINE_PATHS: Final[tuple[str, ...]] = (
    *METERED_PATHS,
    "/v1/embeddings",
    gate_adapters.MODELS_PATH,
)

HEAD_LIMIT: Final[int] = 1 << 20
BUFFER: Final[int] = 1 << 16
UPSTREAM_CONNECT_TIMEOUT_S: Final[float] = 10.0
# A refused request's body is read before the answer, so closing never resets the connection
# under the client (which would lose the 503 and its message); bounded in size and time.
DRAIN_LIMIT: Final[int] = 64 << 20
DRAIN_TIMEOUT_S: Final[float] = 30.0

REFUSAL_CODE: Final[str] = "benchmark_running"
# Codex retries a 5xx about 30 times and honours Retry-After with no upper bound: 0 makes those
# retries immediate, so the message reaches the user in a moment instead of after ~25 s of
# backoff. Never a real delay: an hour here would hang a turn for a day.
RETRY_AFTER: Final[str] = "0"

NODE_ID_HEADER: Final[str] = "X-Ragon-Node-Id"
DROPPED_HEADERS: Final[tuple[bytes, ...]] = (
    b"connection",
    b"keep-alive",
    b"proxy-connection",
    NODE_ID_HEADER.lower().encode("ascii"),
    gate_turns.CREDENTIAL_KEY,
)
# The prefix-cache scope the launcher asserts; the gate re-derives it from the caller (§10).
SHARE_SCOPE_HEADER: Final[str] = "X-Ragon-Share-Scope"
SCOPE_LEN: Final[int] = 32
# Replaced when the gate sends a body of its own, or the engine's key.
CONTENT_LENGTH_HEADER: Final[bytes] = b"content-length"
FRAMING_HEADERS: Final[tuple[bytes, ...]] = (CONTENT_LENGTH_HEADER, b"transfer-encoding")
AUTHORIZATION: Final[bytes] = b"authorization"
# A generation request's body is read whole only while adapters are served; bounded.
BODY_LIMIT: Final[int] = 64 << 20
READ_METHODS: Final[tuple[str, ...]] = ("GET", "HEAD")
POST: Final[str] = "POST"
FORBIDDEN: Final[int] = 403
BAD_REQUEST: Final[int] = 400
MISDIRECTED: Final[int] = 421
TOO_LARGE: Final[int] = 413
BAD_GATEWAY: Final[int] = 502
# The job a generation request names (`X-Ragon-Job`) and the answer's `usage` object, logged once
# per tagged request. A tag outside the allowed characters is ignored, so the log line stays one line.
JOB_HEADER: Final[bytes] = b"x-ragon-job"
# Set by `ModelGate.telemetry_mounts` while `[features] telemetry` is on: the telemetry writer's directory.
TELEMETRY_DIR_ENV: Final[str] = "RAGON_TELEMETRY_DIR"
JOB_TAG_MAX: Final[int] = 120
JOB_TAG_CHARS: Final[str] = "._:-/@+"
USAGE_KEY: Final[bytes] = b'"usage":'
# A usage object longer than this is not one: the scan gives up on it rather than buffer an answer.
USAGE_LIMIT: Final[int] = 1 << 12
# A chunk-size line of a chunked answer, which may fall inside the object between two reads.
CHUNK_LINE: Final[re.Pattern[bytes]] = re.compile(rb"\r\n[0-9a-fA-F]+(?:;[^\r\n]*)?\r\n")
OPEN_BRACE: Final[int] = ord("{")
CLOSE_BRACE: Final[int] = ord("}")

# Answered by the gate itself, open to anyone, even while a run holds the gate: who this node is
# and the CA its certificate is signed by (specs/DREAMFERENCE_AUTH.md §5.1, §6).
INFO_PATH: Final[str] = "/ragon/v1/info"
# The files that make this machine a paired node (`cluster_tls.py`, `NodePrimaryOnly`).
CLUSTER_FILES: Final[tuple[str, ...]] = ("node.pem", "trust.pem")
# The SHA-256 of the authority a node answers for, beside its CA: in a cluster the two differ.
AUTHORITY_HEADER: Final[str] = "X-Ragon-Authority"
PEM_START: Final[bytes] = b"-----BEGIN CERTIFICATE-----"
PEM_END: Final[bytes] = b"-----END CERTIFICATE-----"
# There from the moment a pairing closed this node until it leaves its cluster (`NodePrimaryOnly`).
PAIRED_FILE: Final[str] = "paired"
PRIMARY_ONLY_CODE: Final[str] = "primary_only"
PRIMARY_ONLY: Final[str] = (
    "This machine is a node of a Ragon cluster and serves only its primary, {primary}. "
    "Use {primary} instead: update Ragon on this computer, or set its address to that of {primary}."
)
VERSION_PATH: Final[str] = "/ragon/v1/version"
CA_PATH: Final[str] = "/ragon/v1/ca.pem"
# The install script a managed Codex daemon's updater fetches and pipes to `/bin/sh -s` (patch
# 0045 points it here instead of the vendor's): it runs `ragon update`, nothing else (spec Q3, A9).
INSTALL_PATH: Final[str] = "/ragon/v1/install.sh"
DESKTOP_PATH: Final[str] = "/ragon/v1/desktop/"
DESKTOP_ASSET: Final[re.Pattern[str]] = re.compile(
    r"SHA256SUMS(?:\.sig)?|Ragon-[0-9][A-Za-z0-9._-]*-(?:arm64|x64)(?:-preview)?\.dmg"
    r"|Ragon-Setup-[0-9][A-Za-z0-9._-]*-(?:arm64|x64)\.exe"
)
INSTALL_SCRIPT: Final[bytes] = (
    b"#!/bin/sh\n"
    b"# Ragon: the daemon's updater runs this; it updates through `ragon update`, nothing else.\n"
    b"set -eu\n"
    b'ragon_bin="$(command -v ragon 2>/dev/null || true)"\n'
    b'[ -n "$ragon_bin" ] || ragon_bin="$HOME/.local/bin/ragon"\n'
    b'exec "$ragon_bin" update\n'
)
SCRIPT_TYPE: Final[str] = "text/x-shellscript; charset=utf-8"
# The same for a Windows daemon, behind `[features] remote_sessions`. The updater looks for the two
# CODEX_ names before it runs a script, and the launcher it runs is never the daemon's own copy.
POWERSHELL_INSTALL_PATH: Final[str] = "/ragon/v1/install.ps1"
POWERSHELL_INSTALL_SCRIPT: Final[bytes] = (
    b"$ErrorActionPreference = 'Stop'\r\n"
    b"if ($env:CODEX_INSTALL_IF_LATEST -ne '1') { throw 'Expected a latest-channel update' }\r\n"
    b"$ragon = Get-Command ragon -CommandType Application -ErrorAction Stop | Select-Object -First 1\r\n"
    b"if ($env:CODEX_INSTALL_DAEMON_ONLY -eq '1') {\r\n"
    b"    $packages = [IO.Path]::GetFullPath((Join-Path $env:CODEX_HOME 'packages')) + '\\'\r\n"
    b"    if ($ragon.Source.StartsWith($packages, [StringComparison]::OrdinalIgnoreCase)) {\r\n"
    b"        throw 'Expected the installed Ragon launcher outside the daemon package'\r\n"
    b"    }\r\n"
    b"}\r\n"
    b"& $ragon.Source update\r\n"
    b"exit $LASTEXITCODE\r\n"
)
POWERSHELL_SCRIPT_TYPE: Final[str] = "text/plain; charset=utf-8"
# Codex's cloud environment lookups (`wham/environments`, `.../by-repo/...`): no task service
# here, so they get the same 404 shape as `wham/tasks` (spec A8; the store is §7.5).
CLOUD_ENV_TAIL: Final[str] = "wham/environments"
# The node's identity, written by `ModelGate.start` beside the gate's state.
NODE_FILE: Final[str] = "node.json"
PEM_TYPE: Final[str] = "application/x-pem-file"
NOT_FOUND: Final[int] = 404
# While the gate serves TLS, plain HTTP is served only to requests without credentials (0.9.8
# clients); one with a credential, or to the sign-in and node routes, is refused (§6).
API_KEY: Final[bytes] = b"api-key"
HTTPS_ONLY_PREFIXES: Final[tuple[str, ...]] = ("/oauth", "/ragon/v1")
HTTPS_REQUIRED: Final[str] = "Use https://"
HTTPS_REQUIRED_CODE: Final[str] = "https_required"
# Days of plain-HTTP counts kept for the probe.
PLAIN_DAYS_KEPT: Final[int] = 7
# The remote-session front door (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §6, A1, A2). Codex's
# listener answers its two health paths with 200 and no body, GET and HEAD only.
SESSION_PATH: Final[str] = "/"
# In `NODE_FILE` on a node that is not paired: the text that says how to pair it.
UNPAIRED: Final[str] = "unpaired"
UNPAIRED_CODE: Final[str] = "node_not_paired"
HEALTH_PATHS: Final[tuple[str, ...]] = ("/readyz", "/healthz")
HEALTH_METHODS: Final[str] = "GET,HEAD"
UPGRADE: Final[bytes] = b"upgrade"
ORIGIN: Final[bytes] = b"origin"
WEBSOCKET_TOKEN: Final[bytes] = b"websocket"
# The handshake headers handed on to the app-server; the bearer and everything else stay here.
EXTENSIONS_HEADER: Final[bytes] = b"sec-websocket-extensions"
HANDSHAKE_HEADERS: Final[tuple[bytes, ...]] = (
    b"sec-websocket-key",
    b"sec-websocket-version",
    b"sec-websocket-protocol",
    EXTENSIONS_HEADER,
)
# The shared app-server's socket: named by the gate's start, else Ragon's convention
# (`ragon-rs/web/src/app_server.rs`, `default_socket`): `$XDG_RUNTIME_DIR/ragon/app-server.sock`.
APP_SERVER_SOCKET_ENV: Final[str] = "RAGON_APP_SERVER_SOCKET"
RUNTIME_DIR_ENV: Final[str] = "XDG_RUNTIME_DIR"
APP_SERVER_SOCKET_PARTS: Final[tuple[str, str]] = ("ragon", "app-server.sock")
UNAUTHORIZED: Final[int] = 401
METHOD_NOT_ALLOWED: Final[int] = 405


class ModelGateService:
    """The proxy and the rules it applies; the rules are classmethods the host shares."""

    def __init__(
        self,
        listen: tuple[str, int],
        upstream: tuple[str, int],
        state_dir: str,
        accounts: tuple[str, int] = ACCOUNTS_UPSTREAM,
        tls_dir: str | None = None,
        app_server_socket: str | None = None,
    ) -> None:
        """Set up the gate service.

        Args:
            listen: Address and port to serve on (the model server's public port).
            upstream: The engine's loopback address and internal port.
            state_dir: The directory holding `run.json` and `pause.json`.
            accounts: The accounts service's loopback address and port.
            tls_dir: A directory holding `server.pem`, `server.key` and `ca.pem`; with them the
                port serves HTTPS beside plain HTTP, without them plain HTTP only.
            app_server_socket: The shared app-server's Unix socket a session attach is carried
                to; by default `default_app_server_socket()`.
        """
        self.listen = listen
        # Whether the port also follows Docker's gateways, `listen` being loopback
        # (`model_gate_door.py`); set before `start`.
        self.local_only = False
        self.door: asyncio.AbstractServer | None = None
        self.following: asyncio.Task[None] | None = None
        self.app_server_socket = app_server_socket or self.default_app_server_socket()
        self.upstream = upstream
        self.accounts = accounts
        self.state_dir = state_dir
        self.server: asyncio.AbstractServer | None = None
        self.report: Any = None  # the port the primary asks (`--link`)
        self.cluster_dir: Path | None = None  # this node's cluster certificate (`--cluster-tls`)
        self.nodes: Any = None  # the way to the cluster's nodes (`model_gate_nodes.py`)
        self.adapters = GateAdapters(state_dir, upstream)
        self.init_benchmark_status()
        self.tls_dir = tls_dir
        self.tls_context: ssl.SSLContext | None = None
        self.ca_pem: bytes | None = None
        self._load_tls()
        # Plain-HTTP requests served while TLS is on, per UTC day, and who sent them today.
        self.plain_counts: dict[str, int] = {}
        self.plain_peers: set[str] = set()
        self.auth = GateAuth(state_dir, accounts)
        self.turns = gate_turns.ModelGateTurns(state_dir)
        # A node admits sessions unless a benchmark run holds its gate closed (a paused run lets
        # users in) or its engine lists no model (down or still loading); maintenance is the
        # placement's own check.
        self.placement = GatePlacement(
            state_dir,
            admitting=lambda: self.state(state_dir)["state"] != STATE_CLOSED,
            model_up=self.model_is_served,
        )
        self.control = gate_control.ModelGateControl(
            accounts, self.auth.fetch, self.respond, self.log
        )
        self.exec_registry = gate_exec_registry.ExecRegistry(self.control)
        self.pause_registry: Any = None  # the router's paused nodes (S25), loaded with the router
        self.couriers: dict[tuple[str, str], asyncio.Task] = {}
        self.cloud = GateCloud(state_dir)
        self.cloud.note_restart()
        self.cloud_jobs: set[asyncio.Future[Any]] = set()
        self.cloud_reports_reading = 0
        self.telemetry = self.load_telemetry()
        self.claude: Any = None  # the Claude routes, loaded on their first request
        self.api_services: Any = None  # the services' routes, loaded so too
        self.stopping: asyncio.Future[None] | None = None  # the last write of those counts
        self.key_usage: Any = None  # what each API key used, loaded with the first count
        self.account_usage: Any = None  # the tokens of accounts' requests no node answered
        self.usage_rows: Any = None  # what each request used, for the limits (`charge`)
        self.lengths: Any = None  # how long each session's history is (`session_lengths`)
        self.usage_fault = ""  # the last fault in the counting, said once
        self.ids: list[str] = []
        self.listed: Any = None  # the model list the ids came from
        self.ids_at = 0.0
        # What the last question for a missing name found, and when that question was asked.
        self.afresh: tuple[float, list[str] | None] = (0.0, None)
        self.afresh_next = 0.0  # not before this may the next one be asked
        self.afresh_lock = asyncio.Lock()

    def load_telemetry(self) -> tuple[Any, Any] | None:
        """The tracing module and the gate's producer, loaded only while telemetry is on.

        `ModelGate.telemetry_mounts` names the writer's directory in the environment then.
        """
        directory = os.environ.get(TELEMETRY_DIR_ENV)
        if not directory:
            return None
        try:
            try:
                module = importlib.import_module("dreamference.vllm_server.model_gate_trace")
            except ImportError:
                module = importlib.import_module("model_gate_trace")
            return module.ModelGateTrace, module.ModelGateTrace.load(directory)
        except (ImportError, RuntimeError) as error:
            self.log(f"telemetry did not start: {type(error).__name__}")
            return None

    # -- the rules -----------------------------------------------------------------------------

    @classmethod
    def read_json(cls, path: str | Path) -> dict[str, Any] | None:
        """Read a JSON file.

        Args:
            path: A JSON file.

        Returns:
            Optional[Dict[str, Any]]: Its object, or None if it is missing or not an object.
        """
        try:
            with Path(path).open("r", encoding="utf-8") as handle:
                record = json.load(handle)
        except (OSError, ValueError, RecursionError):
            return None
        return record if isinstance(record, dict) else None

    @classmethod
    def describe_eta(cls, seconds: object) -> str | None:
        """Describe a time left as text.

        Args:
            seconds: Seconds left, or None when not known yet.

        Returns:
            Optional[str]: `about 9 h left`, `about 1 h 25 min left`, `about 40 min left`.
        """
        if not isinstance(seconds, (int, float)) or seconds < 0:
            return None
        minutes = max(1, round(seconds / 60))
        if minutes < SECONDS_PER_MINUTE:
            return f"about {minutes} min left"
        hours, rest = divmod(minutes, SECONDS_PER_MINUTE)
        if hours < SHORT_ETA_MAX_HOURS and rest >= SHORT_ETA_MIN_MINUTES:
            return f"about {hours} h {rest} min left"
        return f"about {round(minutes / SECONDS_PER_MINUTE)} h left"

    @classmethod
    def message(cls, run: dict[str, Any]) -> str:
        """The refusal's text.

        Args:
            run: The run's record.

        Returns:
            str: e.g. "The model is running a benchmark (run-a, 37/100 done, about 9 h left).
            Try later or run `ragon-admin night pause`."
        """
        parts = [str(run.get("label") or f"SWE-bench run {run.get('run', '?')}")]
        if run.get("benchmark_form"):
            parts.append(str(run["benchmark_form"]))
        total, done = run.get("total"), run.get("done")
        if isinstance(total, int) and total > 0 and isinstance(done, int):
            parts.append(f"{done}/{total} done")
        eta = cls.describe_eta(run.get("eta_s"))
        if eta:
            parts.append(eta)
        return (
            f"The model is running a benchmark ({', '.join(parts)}). "
            "Try later or run `ragon-admin night pause`."
        )

    @classmethod
    def state(cls, state_dir: str, now: float | None = None) -> dict[str, Any]:
        """What the gate does right now, from its two files.

        Args:
            state_dir: The directory holding `run.json` and `pause.json`.
            now: The time; defaults to the clock.

        Returns:
            Dict[str, Any]: `state` (`open`, `closed` or `paused`), and with a live run its
            `run`, `id`, `label`, `done`, `total`, `eta_s`, `networks` and refusal `message`;
            `paused_until` while a pause is in force; `stale` when a run's record was ignored.
        """
        now = time.time() if now is None else now
        # `loop_guard`: this gate applies `ragon`'s length cap and sampling arm (model_gate_guard.py);
        # a SWE-bench arm that needs them refuses a gate without it.
        result: dict[str, Any] = {
            "gate": "ragon",
            "state": "open",
            "loop_guard": gate_guard.VERSION,
        }
        pause = cls.read_json(Path(state_dir) / PAUSE_FILE) or {}
        until = pause.get("until")
        if isinstance(until, (int, float)) and until > now:
            result["paused_until"] = until
        run = cls.read_json(Path(state_dir) / RUN_FILE)
        if run is None:
            return result
        heartbeat = run.get("heartbeat")
        networks = run.get("networks")
        if (
            not isinstance(heartbeat, (int, float))
            or now - heartbeat > STALE_S
            or not isinstance(networks, list)
            or not networks
        ):
            result["stale"] = run.get("run")
            return result
        result.update(
            {
                key: run.get(key)
                for key in ("run", "id", "label", "done", "total", "eta_s", "started")
            }
        )
        result["networks"] = [str(network) for network in networks]
        result["message"] = cls.message(run)
        result["state"] = "paused" if KEY_PAUSED_UNTIL in result else STATE_CLOSED
        return result

    @classmethod
    def from_networks(cls, peer: str, networks: list[str]) -> bool:
        """Whether a peer address belongs to one of the networks.

        Args:
            peer: The client's address.
            networks: The run's subnets.

        Returns:
            bool: Whether the address is in one of them.
        """
        try:
            address = ipaddress.ip_address(peer.split("%", 1)[0])
        except ValueError:
            return False
        mapped = getattr(address, "ipv4_mapped", None)
        address = mapped or address
        for network in networks:
            try:
                if address in ipaddress.ip_network(network, strict=False):
                    return True
            except ValueError:
                continue
        return False

    @classmethod
    def allows(cls, state: dict[str, Any], peer: str, method: str, path: str) -> bool:
        """Whether a request passes.

        Args:
            state: `state()`'s answer.
            peer: The client's address.
            method: The request's method.
            path: Its path, without the query.

        Returns:
            bool: True unless a run holds the gate and the request is neither the run's nor a
            read-only probe.
        """
        if state.get("state") != STATE_CLOSED:
            return True
        if method in (METHOD_GET, METHOD_HEAD) and (
            path in READ_ONLY_PATHS or path.startswith("/v1/models/")
        ):
            return True
        return cls.from_networks(peer, state.get("networks") or [])

    @classmethod
    def refusal(cls, state: dict[str, Any]) -> dict[str, Any]:
        """The body of the answer that refuses a request.

        Args:
            state: `state()`'s answer while closed.

        Returns:
            Dict[str, Any]: The body, in the API's own error shape.
        """
        return {
            "error": {
                "message": state.get("message") or cls.message({}),
                "type": "service_unavailable",
                "code": REFUSAL_CODE,
                "param": None,
            }
        }

    # -- HTTP ----------------------------------------------------------------------------------

    @classmethod
    def origin_form(cls, target: str) -> str | None:
        """The one form of a request target that is judged, and the one that is forwarded.

        The absolute form loses its scheme and host, an escaped letter, digit or one of `-._~`
        is written plainly, and a path below `/v1/` loses one slash at its end; every other escape
        and the query stay as sent.

        Args:
            target: The target of the request line.

        Returns:
            Optional[str]: The target, beginning with `/`; None if two parsers could read it
            differently (a fragment, user data, another scheme, a broken escape).
        """
        absolute = ABSOLUTE_FORM.match(target)
        if absolute is not None:
            target = target[absolute.end() :]
            target = target if target.startswith("/") else "/" + target
        path, mark, query = target.partition("?")
        if (
            not path.startswith("/")
            or TARGET_CHARACTERS.fullmatch(target) is None
            or BROKEN_ESCAPE.search(path) is not None
        ):
            return None
        plain = NEEDLESS_ESCAPE.sub(lambda escape: chr(int(escape[0][1:], 16)), path)
        if plain.startswith("/v1/") and plain.endswith("/") and len(plain) > len("/v1/"):
            plain = plain[:-1]  # an engine reads both as one route, so the gate does
        return plain + mark + query

    @classmethod
    def judged_head(cls, head: bytes) -> bytes:
        """A head `parse_head` accepted, with the target it judged: what may be forwarded."""
        method, target, rest = head.split(b" ", 2)
        judged = cls.origin_form(target.decode("latin-1"))
        return head if judged is None else b" ".join((method, judged.encode("latin-1"), rest))

    @staticmethod
    def ambiguous(path: str) -> bool:
        """Whether an engine that decodes or folds a path could read another route than the gate.

        A model's name below `/v1/models/` may hold an encoded slash or percent sign; a `.` or
        `..` segment has no place in any path.
        """
        plain = path
        while (decoded := urllib.parse.unquote(plain)) != plain:
            plain = decoded
        segments = plain.replace("\\", "/").split("/")
        if not {".", ".."}.isdisjoint(segments):
            return True
        if path.startswith("/v1/models/"):
            return False
        return (
            "" in segments[1:-1]
            or len(segments) != len(path.split("/"))
            or gate_auth.ENCODED_PERCENT in path
        )

    @classmethod
    def parse_head(cls, head: bytes) -> tuple[str, str, list[tuple[bytes, bytes]]] | None:
        """Parse a request's line and headers.

        Args:
            head: The request line and headers, ending with an empty line.

        Returns:
            Optional[tuple]: `(method, path, headers)`, the path of `origin_form` without its
            query; None if the head is not an HTTP/1.x request with one readable target.
        """
        lines = head.split(b"\r\n")
        parts = lines[0].split(b" ")
        if len(parts) != REQUEST_LINE_PARTS or not parts[2].startswith(b"HTTP/1."):
            return None
        method = parts[0].decode("latin-1")
        target = parts[1].decode("latin-1")
        judged = cls.origin_form(target)
        if judged is None:
            return None
        path = judged.split("?", 1)[0]
        headers = []
        # A bare LF or CR (or NUL) inside a line would be read as a line end by a lenient
        # parser downstream (httparse in the app-server): refuse the request as malformed.
        if any(byte in line for line in lines for byte in (b"\n", b"\r", b"\0")):
            return None
        for line in lines[1:]:
            if not line:
                continue
            name, separator, value = line.partition(b":")
            if not separator:
                return None
            headers.append((name.strip().lower(), value.strip()))
        return method, path, headers

    @classmethod
    def scope_head(cls, head: bytes, subject: str | None) -> bytes:
        """Binds the forwarded `X-Ragon-Share-Scope` to the authenticated caller.

        The client's value (which only separates one caller's repositories) is hashed together
        with the caller's identity, so two callers never share a scope whatever they send, and a
        header a caller forges cannot name another caller's scope. A request with no credential
        keeps the client's header as it came. Neither the identity nor the client's value is logged.

        Args:
            head: The request line and headers, ending with an empty line.
            subject: The immutable userinfo subject, or None without a validated credential.

        Returns:
            bytes: The head with one scope header derived from the caller, or `head` unchanged.
        """
        if subject is None:
            return head
        name = SHARE_SCOPE_HEADER.lower().encode("ascii")
        lines = head.split(b"\r\n")
        client = b""
        kept = [lines[0]]
        for line in lines[1:]:
            if line.partition(b":")[0].strip().lower() == name:
                client = client or line.partition(b":")[2].strip()
            elif line:
                kept.append(line)
        # Separate new subjects from name-based entries still cached on upgrade.
        material = b"\0".join([b"ragon-gate-sub-scope", subject.encode("utf-8"), client])
        scope = hashlib.sha256(material).hexdigest()[:SCOPE_LEN]
        kept.append(f"{SHARE_SCOPE_HEADER}: {scope}".encode("ascii"))
        return b"\r\n".join([*kept, b"", b""])

    @classmethod
    def rewrite_head(cls, head: bytes, key: str | None = None, length: int | None = None) -> bytes:
        """One request per connection.

        The hop-by-hop connection headers go and `Connection: close` takes their place, so the
        engine closes after its answer and a client never sends a second request down a connection
        that was let through for the first.

        Args:
            head: The request line and headers, ending with an empty line.
            key: The engine's API key, which then replaces whatever `Authorization` came.
            length: The length of a body the gate sends in place of the client's.

        Returns:
            bytes: The head to send to the engine.
        """
        dropped = (
            DROPPED_HEADERS
            + (FRAMING_HEADERS if length is not None else ())
            + ((AUTHORIZATION,) if key else ())
        )
        lines = head.split(b"\r\n")
        kept = [lines[0]] + [
            line
            for line in lines[1:]
            if line and line.partition(b":")[0].strip().lower() not in dropped
        ]
        if length is not None:
            kept.append(f"Content-Length: {length}".encode("latin-1"))
        if key:
            kept.append(f"Authorization: Bearer {key}".encode("latin-1"))
        return b"\r\n".join([*kept, b"Connection: close", b"", b""])

    @classmethod
    def framing(cls, headers: list[tuple[bytes, bytes]]) -> tuple[str, int]:
        """How a request's body is delimited.

        Args:
            headers: The request's headers.

        Returns:
            Tuple[str, int]: `("chunked", 0)`, `("length", n)` or `("none", 0)`.
        """
        values = dict(headers)
        if CHUNKED_TOKEN in values.get(b"transfer-encoding", b"").lower():
            return FRAMING_CHUNKED, 0
        try:
            length = int(values.get(b"content-length", b"0") or 0)
        except ValueError:
            length = 0
        return (FRAMING_LENGTH, length) if length > 0 else ("none", 0)

    @classmethod
    async def copy_trailers(
        cls, reader: asyncio.StreamReader, send: Callable[[bytes], Awaitable[None]]
    ) -> None:
        """Moves a chunked body's trailers, up to and including the empty line."""
        while True:
            trailer = await reader.readuntil(CRLF)
            await send(trailer)
            if trailer == CRLF:
                return

    @classmethod
    async def copy_body(
        cls,
        reader: asyncio.StreamReader,
        framing: tuple[str, int],
        sink: asyncio.StreamWriter | None,
        limit: int | None = None,
        meter: Any = None,  # noqa: ANN401 - a `ModelGateKeyMeter`
    ) -> None:
        """Moves one request body from the client to the engine (or nowhere, to discard it).

        Args:
            reader: The client.
            framing: `framing()`'s answer.
            sink: The engine, or None to discard.
            limit: Stop after this many bytes (only when discarding).
            meter: Counts what goes on unread, for an estimate.
        """
        kind, remaining = framing
        moved = 0

        async def send(data: bytes) -> None:
            nonlocal moved
            moved += len(data)
            if meter is not None:
                meter.sent(data)
            if sink is not None:
                sink.write(data)
                await sink.drain()

        if kind == FRAMING_LENGTH:
            while remaining > 0 and (limit is None or moved < limit):
                data = await reader.read(min(BUFFER, remaining))
                if not data:
                    return
                remaining -= len(data)
                await send(data)
        elif kind == FRAMING_CHUNKED:
            while limit is None or moved < limit:
                line = await reader.readuntil(b"\r\n")
                await send(line)
                size = int(line.split(b";", 1)[0].strip() or b"0", 16)
                if size == 0:
                    await cls.copy_trailers(reader, send)
                    return
                await send(await reader.readexactly(size + 2))

    @classmethod
    async def respond(
        cls,
        writer: asyncio.StreamWriter,
        status: int,
        reason: str,
        body: dict[str, Any],
        extra: list[tuple[str, str]] | None = None,
        head_only: bool = False,
    ) -> None:
        """Writes a JSON answer that closes the connection.

        Args:
            writer: The client.
            status: The status code.
            reason: Its reason phrase.
            body: The JSON body.
            extra: More headers.
            head_only: For a HEAD request.
        """
        await cls.respond_raw(
            writer,
            (status, reason, "application/json"),
            json.dumps(body).encode("utf-8"),
            extra,
            head_only,
        )

    @classmethod
    async def respond_raw(
        cls,
        writer: asyncio.StreamWriter,
        status: tuple[int, str, str],
        data: bytes,
        extra: list[tuple[str, str]] | None = None,
        head_only: bool = False,
    ) -> None:
        """Writes an answer of any type that closes the connection.

        Args:
            writer: The client.
            status: The status code, its reason phrase and the content type.
            data: The body.
            extra: More headers.
            head_only: For a HEAD request.
        """
        code, reason, content_type = status
        lines = [
            f"HTTP/1.1 {code} {reason}",
            f"Content-Type: {content_type}",
            f"Content-Length: {len(data)}",
            "Connection: close",
        ]
        lines += [f"{name}: {value}" for name, value in (extra or [])]
        writer.write(
            ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + (b"" if head_only else data)
        )
        await writer.drain()

    @classmethod
    async def pipe(
        cls,
        source: asyncio.StreamReader,
        sink: asyncio.StreamWriter,
        replacement: tuple[bytes, bytes] | None = None,
        tap: dict[str, Any] | None = None,
    ) -> None:
        """Copies bytes as they arrive until the source ends, replacing one id with another of its length.

        Each piece is fed to the usage tap as it goes to the client (`observe`).
        """
        carry = b""
        while True:
            read = data = await source.read(BUFFER)
            if replacement is not None:
                data, carry = (
                    GateAdapters.replace_stream(data, carry, *replacement) if data else (carry, b"")
                )
            if not data:
                if not read:
                    return
                continue  # The whole read may be the start of the id: held back, not the end.
            sink.write(data)
            cls.observe(tap, data)
            await cls.drained(sink, tap)

    @classmethod
    async def drained(cls, sink: asyncio.StreamWriter, tap: dict[str, Any] | None) -> None:
        """Wait for delivery and settle a fully framed answer without waiting for socket close."""
        try:
            await sink.drain()
        except OSError:
            if tap is not None:
                tap["left"] = True  # not the engine: its answer is charged up to here
            raise
        if (
            tap is not None
            and (framing := tap.get("benchmark_framing")) is not None
            and framing.complete
            and (finish := tap.pop("benchmark_finish", None)) is not None
        ):
            finish(cls.successful_status(tap["status"]))

    @classmethod
    def unframed(cls, head: bytes) -> Any:  # noqa: ANN401 - a `ModelGateUnframed`
        """What reads the plain body of the answer with this head; None when it cannot be read."""
        headers = [(name, line.partition(b":")[2].strip()) for name, line in cls.head_headers(head)]
        try:
            return cls.load_key_usage("model_gate_unframed").ModelGateUnframed(headers)
        except Exception:  # noqa: BLE001 - no fault in the counting may stop an answer
            return None

    @classmethod
    def observe(cls, tap: dict[str, Any] | None, data: bytes) -> None:
        """Has a tap read a piece of an answer as it goes over the wire.

        The meter reads the body without its framing, unless the answer already came through it.
        """
        if tap is None:
            return
        if (framing := tap.get("benchmark_framing")) is not None:
            try:
                framing.feed(data)
            except ValueError:
                tap["benchmark_framing"] = None
        if tap.get("meter") is None:
            if USAGE_CARRY in tap:
                cls.feed_usage(tap, data)
        elif (body := tap.get("wire")) is not None:
            try:
                data = body.feed(data)
            except ValueError:  # no size of a chunk: the client's reader ends there too
                tap["wire"] = None
                return
            tap["meter"].feed(data)

    @classmethod
    async def pipe_response(
        cls,
        source: asyncio.StreamReader,
        sink: asyncio.StreamWriter,
        replacement: tuple[bytes, bytes] | None = None,
        tap: dict[str, Any] | None = None,
        extra: list[tuple[str, str]] | None = None,
        note: Callable[[int], None] | None = None,
    ) -> None:
        """Copies the engine's answer.

        Its head with `Connection: close` (so the client never pools a connection the gate let
        through, whatever the engine says), then the body as it arrives. Interim `1xx` heads (`100
        Continue`) pass as they are.
        """
        while True:
            head = await source.readuntil(b"\r\n\r\n")
            parts = head.split(b"\r\n", 1)[0].split(b" ", 2)
            code = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 0
            if HTTP_CONTINUE <= code < HTTP_OK_FLOOR and code != HTTP_SWITCHING_PROTOCOLS:
                sink.write(head)
                await sink.drain()
                continue
            if note is not None:
                note(code)
            if tap is not None:
                tap["status"] = code
                if tap.get("benchmark_finish") is not None:
                    tap["benchmark_framing"] = cls.unframed(head)
                if tap.get("along"):
                    tap["wire"] = cls.unframed(head)
            sink.write(GateCompat.head_with(cls.rewrite_head(head), extra or []))
            await cls.drained(sink, tap)
            break
        await cls.pipe(source, sink, replacement, tap)

    @classmethod
    def usage_tap(
        cls, method: str, path: str, headers: list[tuple[bytes, bytes]]
    ) -> dict[str, Any] | None:
        """A usage tap for a generation request that names its job (`X-Ragon-Job`), else None.

        Args:
            method: The request's method.
            path: Its path.
            headers: Its headers, names lowercased (`parse_head`).

        Returns:
            The tap (`feed_usage` fills it, `usage_line` reports it), or None.
        """
        if method != POST or path not in gate_adapters.GENERATION_PATHS:
            return None
        tag = dict(headers).get(JOB_HEADER, b"").decode("ascii", "replace").strip()
        if (
            not tag
            or len(tag) > JOB_TAG_MAX
            or not all(c.isalnum() or c in JOB_TAG_CHARS for c in tag)
        ):
            return None
        return {"job": tag, "path": path, "carry": b"", "usage": None}

    @classmethod
    def feed_usage(cls, tap: dict[str, Any], data: bytes) -> None:
        """Scans one piece of an answer for its `usage` object; the last complete one wins.

        A key or object cut by the end of the piece is carried to the next, at most `USAGE_LIMIT`
        bytes. Nothing here raises on what the engine sends.

        Args:
            tap: `usage_tap()`'s answer, updated in place.
            data: The piece, as written to the client.
        """
        buffer = tap["carry"] + data
        tap["carry"] = buffer[-(len(USAGE_KEY) - 1) :]
        start = buffer.find(USAGE_KEY)
        while start >= 0:
            found = cls.usage_object(buffer[start + len(USAGE_KEY) :])
            if found is None:
                tap["carry"] = buffer[start:]
                return
            if found:
                tap["usage"] = found
            start = buffer.find(USAGE_KEY, start + len(USAGE_KEY))

    @classmethod
    def usage_object(cls, rest: bytes) -> dict[str, Any] | None:
        """The object that follows a `"usage":` key.

        Args:
            rest: The answer from just after the key.

        Returns:
            The object; an empty dict when the value is not one (`null`, too long, unparsable);
            None when it runs past `rest`, to be read again with the next piece.
        """
        window = rest[:USAGE_LIMIT]
        body = CHUNK_LINE.sub(b"", window).lstrip()
        if not body.startswith(b"{"):
            return None if not body and len(window) < USAGE_LIMIT else {}
        depth = 0
        for end, byte in enumerate(body):
            depth += (byte == OPEN_BRACE) - (byte == CLOSE_BRACE)
            if depth == 0:
                try:
                    found = json.loads(body[: end + 1])
                except ValueError:
                    return {}
                return found if isinstance(found, dict) else {}
        return None if len(window) < USAGE_LIMIT else {}

    @classmethod
    def usage_line(cls, tap: dict[str, Any]) -> str:
        """The log line for a tagged request: `usage` and one JSON object.

        `generated` is the answer's output tokens (`output_tokens`, or `completion_tokens` on the
        chat paths), `prompt` its input tokens, `cached` the cached part of those; each is null when
        the answer carried none (the client left before the end, or the engine sent no usage).

        Args:
            tap: `usage_tap()`'s answer after the answer was copied.

        Returns:
            str: The line, without the gate's stamp.
        """
        usage = tap["usage"] or {}
        details = usage.get("input_tokens_details") or usage.get("prompt_tokens_details")
        cached = details.get("cached_tokens") if isinstance(details, dict) else None
        counts = {
            "generated": usage.get("output_tokens", usage.get("completion_tokens")),
            "prompt": usage.get("input_tokens", usage.get("prompt_tokens")),
            "cached": cached,
        }
        record = {"job": tap["job"], "path": tap["path"]}
        if tap.get("user"):
            record["user"] = tap["user"]
        record.update({key: value if type(value) is int else None for key, value in counts.items()})
        return "usage " + json.dumps(record, separators=(",", ":"))

    @classmethod
    async def watch_client(cls, reader: asyncio.StreamReader) -> None:
        """Returns when the client goes away after its request.

        Anything it sends meanwhile (a pipelined second request) is never forwarded.
        """
        while await reader.read(BUFFER):
            pass

    async def respond_bad_request(self, writer: asyncio.StreamWriter) -> None:
        """Answers a head that is not HTTP/1.x."""
        await self.respond(
            writer,
            400,
            "Bad Request",
            {
                "error": {
                    "message": "Not an HTTP/1.x request.",
                    "type": "invalid_request_error",
                    "code": None,
                    "param": None,
                }
            },
        )

    async def respond_bad_gateway(self, writer: asyncio.StreamWriter, method: str) -> None:
        """Answers a request the engine could not be reached for."""
        await self.respond(
            writer,
            502,
            "Bad Gateway",
            {
                "error": {
                    "message": "The model server is not answering behind its gate; it may still be loading.",
                    "type": "service_unavailable",
                    "code": "engine_unavailable",
                    "param": None,
                }
            },
            head_only=method == METHOD_HEAD,
        )

    async def refuse(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        state: dict[str, Any],
        framing: tuple[str, int],
        expects_continue: bool,
        request: tuple[str, str, str],
    ) -> None:
        """Refuses a request while a run holds the gate (503, the body drained first)."""
        method, path, peer_address = request
        self.log(f"refused {method} {path} from {peer_address} ({state.get('run')})")
        await self.drain(reader, framing, expects_continue)
        await self.respond(
            writer,
            503,
            "Service Unavailable",
            self.refusal(state),
            [("Retry-After", RETRY_AFTER), ("X-Ragon-Gate", "closed")],
            head_only=method == METHOD_HEAD,
        )

    @classmethod
    async def drain(
        cls, reader: asyncio.StreamReader, framing: tuple[str, int], expects_continue: bool
    ) -> None:
        """Reads a refused request's body, bounded, so the answer is not lost to a reset."""
        if expects_continue:
            return
        with contextlib.suppress(
            TimeoutError,
            asyncio.IncompleteReadError,
            asyncio.LimitOverrunError,
            ValueError,
            ConnectionError,
        ):
            await asyncio.wait_for(
                cls.copy_body(reader, framing, None, DRAIN_LIMIT), DRAIN_TIMEOUT_S
            )

    def primary_only(self, node: dict[str, Any]) -> bool:
        """Whether this node accepts only its primary: `NodePrimaryOnly.on`, read here again.

        Args:
            node: The node's own record, `node.json`; empty when it is missing or damaged. A
                machine that has a pairing's certificate is closed then: nothing says it left.
        """
        folder = self.cluster_dir
        if folder is None:
            return False
        kept = (folder / PAIRED_FILE).is_file()
        if not node:
            return kept or (folder / CLUSTER_FILES[0]).is_file()
        return (node.get("secondary") is True or isinstance(node.get("only_primary"), str)) and (
            kept or all((folder / name).is_file() for name in CLUSTER_FILES)
        )

    @classmethod
    def from_container(cls, peer: str) -> bool:
        """Whether a caller is in one of the networks Docker has on this machine."""
        try:
            networks = list(GateDoor.docker_gateways().values())
        except (ImportError, OSError, AttributeError):  # Windows
            return False
        return cls.from_networks(peer, networks)

    async def refuse_other_machine(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        caller: tuple[str, bytes],
    ) -> bool:
        """Refuses other machines on a paired node (FRONTDOOR R36, R59); True when it did.

        The primary does not come here: it has the link port (`model_gate_report.py`). Who the node
        is stays readable, because a client finds the primary with it.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            caller: The client's address and the raw head.
        """
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        if not self.primary_only(node):
            return False
        method, path, headers = request
        peer, head = caller
        route = path.split("?", 1)[0]
        if route == INFO_PATH and method in (METHOD_GET, METHOD_HEAD):
            return False
        here = self.on_this_machine(writer, peer) or self.from_container(peer)
        if here and self.relayed_local(head):
            return False
        self.log(f"refused {method} {route} from {peer}: only the primary is served")
        primary = node.get("follows_name") or node.get("follows") or "the primary"
        # Answered first: a client may send no body before it hears from the gate.
        await self.respond(
            writer,
            FORBIDDEN,
            "Forbidden",
            {
                "type": "error",  # with it the Claude clients show the message too
                "error": {
                    "message": PRIMARY_ONLY.format(primary=primary),
                    "type": "permission_error",
                    "code": PRIMARY_ONLY_CODE,
                    "param": None,
                },
            },
            head_only=method == METHOD_HEAD,
        )
        waits = EXPECT_CONTINUE in dict(headers).get(b"expect", b"").lower()
        await self.drain(reader, self.framing(headers), waits)
        return True

    @classmethod
    def is_loopback(cls, peer: str) -> bool:
        """True for a loopback peer, IPv4, IPv6 or IPv4-mapped."""
        try:
            address = ipaddress.ip_address(peer.split("%", 1)[0])
        except ValueError:
            return False
        mapped = getattr(address, "ipv4_mapped", None)
        return bool(address.is_loopback or (mapped is not None and mapped.is_loopback))

    @classmethod
    def needs_https(cls, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """True for a request plain HTTP may not carry: a credential, or a sign-in or node route."""
        route = path.split("?", 1)[0]
        if any(route == prefix or route.startswith(prefix + "/") for prefix in HTTPS_ONLY_PREFIXES):
            return True
        return any(name in (AUTHORIZATION, API_KEY) for name, _ in headers)

    def count_plain(self, peer: str) -> None:
        """Counts a plain-HTTP request served while TLS is on (an older client), per UTC day."""
        day = time.strftime("%Y-%m-%d", time.gmtime())
        if day not in self.plain_counts:
            self.plain_peers.clear()
            for old in sorted(self.plain_counts)[
                : max(0, len(self.plain_counts) - PLAIN_DAYS_KEPT + 1)
            ]:
                del self.plain_counts[old]
        self.plain_counts[day] = self.plain_counts.get(day, 0) + 1
        if peer not in self.plain_peers:
            self.plain_peers.add(peer)
            self.log(f"plain HTTP from {peer} (an older client; counted for {day})")

    async def check_plain(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        peer_address: str,
    ) -> bool:
        """Applies the plain-HTTP rule while TLS is on; True when the request was refused.

        Loopback is exempt: the owner's rule keeps plain HTTP there even after 1.0.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            peer_address: The client's address.

        Returns:
            bool: True when the request was answered `403` here.
        """
        if self.tls_context is None or writer.get_extra_info("ssl_object") is not None:
            return False
        own = self.is_api_service(request) or self.is_claude(request)
        if own or self.is_loopback(peer_address):
            return False  # These routes apply the rule themselves, in the API's shape.
        method, path, headers = request
        if not self.needs_https(path, headers) and not self.is_device_route(method, path):
            self.count_plain(peer_address)
            return False
        route = path.split("?", 1)[0]
        self.log(f"refused plain {method} {route} from {peer_address}")
        # A cloud node call may announce 16 MB: it is answered first, and its body never waited for.
        cloud_call = route in (gate_cloud.REPORT_PATH, gate_cloud.JOB_PATH)
        if not cloud_call:
            await self.drain(
                reader,
                self.framing(headers),
                EXPECT_CONTINUE in dict(headers).get(b"expect", b"").lower(),
            )
        await self.respond(
            writer,
            FORBIDDEN,
            "Forbidden",
            {
                "error": {
                    "message": HTTPS_REQUIRED,
                    "type": "invalid_request_error",
                    "code": HTTPS_REQUIRED_CODE,
                    "param": None,
                }
            },
            head_only=method == METHOD_HEAD,
        )
        if cloud_call:
            await self.discard_refused_call(reader)
        return True

    async def refuse_unpaired(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        peer_address: str,
    ) -> bool:
        """Refuses every request on a node that is not paired, but those that ask what it is.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            peer_address: The client's address.

        Returns:
            bool: True when the request was answered `403` here.
        """
        message = (self.read_json(Path(self.state_dir) / NODE_FILE) or {}).get(UNPAIRED)
        method, path, headers = request
        route = path.split("?", 1)[0]
        if not message or (
            method in READ_METHODS and route in (PROBE_PATH, INFO_PATH, CA_PATH, *HEALTH_PATHS)
        ):
            return False
        self.log(f"refused {method} {route} from {peer_address} (not paired)")
        expects_continue = EXPECT_CONTINUE in dict(headers).get(b"expect", b"").lower()
        await self.drain(reader, self.framing(headers), expects_continue)
        await self.respond(
            writer,
            FORBIDDEN,
            "Forbidden",
            {
                "error": {
                    "message": message,
                    "type": "invalid_request_error",
                    "code": UNPAIRED_CODE,
                    "param": None,
                }
            },
            head_only=method == METHOD_HEAD,
        )
        return True

    def node_info(
        self, door_ca: str | None = None, *, here: Callable[[], bool] | None = None
    ) -> dict[str, Any]:
        """`/ragon/v1/info`: the node's id and name, its primary, and its CA's fingerprint.

        Args:
            door_ca: The fingerprint of the cluster's authority, for a client at the door: the
                certificate it sees there is that one's, not this node's own CA's.
            here: Tells whether a program of this machine asks (`None`: it does). Asked only on a
                machine that `node add` paired, which has no role: its own programs stay there,
                and only other machines go to its primary. No other answer depends on the caller.
        """
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        info: dict[str, Any] = {
            key: node.get(key)
            for key in ("node_id", "name", "primary_id", "primary_name", "issuer", "cluster")
        }
        # A node of a cluster names its primary: a client that reaches it by an address turns there.
        follows = node.get("follows")
        if not follows and node.get("only_primary") and self.primary_only(node):
            follows = None if here is None or here() else node["only_primary"]
        if follows:
            info["follows"] = follows
        # The launcher asks for a sign-in only when this is true; the node opts in with
        # `[accounts] enabled` (off in 0.9.8, on by default from 0.9.9).
        info["accounts"] = node.get("accounts") is True
        info["tls"] = self.tls_context is not None
        info["ca_fingerprint_sha256"] = (
            GateTls.fingerprint(self.ca_pem) if self.ca_pem is not None else None
        )
        if door_ca is not None:
            info["tls"] = True
            info["ca_fingerprint_sha256"] = door_ca
        # Then a client's sessions ask it here (`ModelGateNodes.answer_advisor`).
        if self.nodes is not None and self.nodes.advisors():
            info["advisor"] = True
        return info

    def desktop_asset(self, name: str) -> Path | None:
        """Names a public installer asset staged by the primary's release operator."""
        directory = os.environ.get("RAGON_DESKTOP_DISTRIBUTION")
        if not directory or not DESKTOP_ASSET.fullmatch(name):
            return None
        config = self.placement.config()
        if self.placement.unusable or (
            config is not None and config.role != gate_placement.PRIMARY
        ):
            return None
        asset = Path(directory) / name
        return asset if asset.is_file() and not asset.is_symlink() else None

    async def answer_desktop_asset(
        self, writer: asyncio.StreamWriter, name: str, *, head_only: bool
    ) -> None:
        """Streams a staged asset without loading the complete installer into memory."""
        path = self.desktop_asset(name)
        try:
            source = path.open("rb") if path else None
        except OSError:
            source = None
        if source is None:
            await self.respond_empty(writer, (NOT_FOUND, "Not Found"))
            return
        with source:
            size = os.fstat(source.fileno()).st_size
            writer.write(
                (
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n"
                    f"Content-Length: {size}\r\nConnection: close\r\n\r\n"
                ).encode("ascii")
            )
            if not head_only:
                while chunk := await asyncio.to_thread(source.read, 64 * 1024):
                    writer.write(chunk)
                    await writer.drain()
            await writer.drain()

    async def answer_node_route(self, writer: asyncio.StreamWriter, method: str, path: str) -> bool:
        """Answers node identity, version and installer requests.

        True when the path was one of them.
        """
        route = path.split("?", 1)[0]
        if method not in (METHOD_GET, METHOD_HEAD):
            return False
        head_only = method == METHOD_HEAD
        if route.startswith(DESKTOP_PATH):
            await self.answer_desktop_asset(
                writer, route.removeprefix(DESKTOP_PATH), head_only=head_only
            )
            return True
        installers = {
            INSTALL_PATH: (SCRIPT_TYPE, INSTALL_SCRIPT),
            POWERSHELL_INSTALL_PATH: (POWERSHELL_SCRIPT_TYPE, POWERSHELL_INSTALL_SCRIPT),
        }
        if route not in (INFO_PATH, VERSION_PATH, CA_PATH, *installers):
            return False
        if route in installers:
            config = self.placement.config()
            if (
                self.placement.unusable
                or (route == POWERSHELL_INSTALL_PATH and not self.remote_sessions_on())
                or (config is not None and not await self.updates_enabled(config))
            ):
                await self.respond_empty(writer, (FORBIDDEN, "Forbidden"), [])
                return True
            content_type, script = installers[route]
            await self.respond_raw(writer, (200, "OK", content_type), script, head_only=head_only)
        elif route == INFO_PATH:
            door_ca = writer.get_extra_info(gate_door.DOOR_FINGERPRINT)
            peer = str((writer.get_extra_info("peername") or ("",))[0])
            info = self.node_info(
                door_ca,
                here=lambda: self.on_this_machine(writer, peer) or self.from_container(peer),
            )
            await self.respond(writer, 200, "OK", info, head_only=head_only)
        elif route == VERSION_PATH:
            node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
            await self.respond(
                writer, 200, "OK", {"version": node.get("version")}, head_only=head_only
            )
        elif self.ca_pem is None:
            await self.respond(
                writer,
                NOT_FOUND,
                "Not Found",
                {"error": {"message": "This node serves no TLS.", "code": "no_tls"}},
                head_only=head_only,
            )
        else:
            authority = self.named_authority(self.ca_pem)
            await self.respond_raw(
                writer,
                (200, "OK", PEM_TYPE),
                self.ca_pem,
                # What a person who confirms this node for the first time compares.
                extra=[(AUTHORITY_HEADER, authority)] if authority else None,
                head_only=head_only,
            )
        return True

    def named_authority(self, machine: bytes) -> str | None:
        """The SHA-256 of the authority this node answers for, as lower-case hex.

        Args:
            machine: The machine's own CA, which counts where the node is in no cluster.

        Returns:
            str | None: The cluster's authority where there is one. None when that one cannot be
                read: the machine's is never named in its place.
        """
        pem = machine
        try:
            if self.cluster_dir is not None:
                with contextlib.suppress(FileNotFoundError):
                    pem = (self.cluster_dir / CLUSTER_FILES[1]).read_bytes()
            first = pem[pem.index(PEM_START) : pem.index(PEM_END) + len(PEM_END)]
            return GateTls.fingerprint(first).replace(":", "").lower()
        except (OSError, ValueError):
            return None

    async def updates_enabled(self, config: "Config") -> bool:
        """Checks the primary's daemon update switch, failing closed when accounts is down."""
        if config.role != gate_placement.PRIMARY:
            return False
        try:
            status, body = await self.auth.fetch("/ragon/v1/update-policy")
        except (OSError, ValueError):
            return False
        return status == HTTP_OK_FLOOR and isinstance(body, dict) and body.get("enabled") is True

    async def answer_here(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, dict[str, Any], bytes],
    ) -> bool:
        """Answers what the gate answers itself, before any credential or engine step.

        That is the plain-HTTP refusal, the probe, the node routes, Codex's health paths, and a
        session attach (carried to the app-server).

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            context: The client's address, the gate's state and the raw head.

        Returns:
            bool: True when the request was answered here.
        """
        method, path, _ = request
        peer_address, state, head = context
        if self.exec_registry.matches(path):
            await self.answer_exec_registry(reader, writer, request, (peer_address, head))
            return True
        if await self.check_plain(reader, writer, request, peer_address):
            return True
        if path == PROBE_PATH and method in (METHOD_GET, METHOD_HEAD):
            await self.respond(
                writer, 200, "OK", self.probe_answer(state), head_only=method == METHOD_HEAD
            )
            return True
        if (
            await self.answer_node_route(writer, method, path)
            or await self.answer_choice_route(reader, writer, request)
            or await self.answer_placement_route(reader, writer, request, peer_address)
            or await self.answer_relay_account(reader, writer, request, peer_address)
            or await self.control.answer(reader, writer, request)
            or await self.answer_cloud_route(reader, writer, request, peer_address)
            or (
                self.nodes is not None
                and (
                    await self.nodes.answer_queue(writer, request, (peer_address, head))
                    or await self.nodes.answer_advisor(
                        reader, writer, request, (peer_address, head)
                    )
                )
            )
        ):
            return True
        return await self.answer_front_door(reader, writer, request, (peer_address, head))

    async def begin_trace(
        self, writer: asyncio.StreamWriter, request: tuple[str, str, list[tuple[bytes, bytes]]]
    ) -> Any:  # noqa: ANN401 - a ModelGateTrace, whose module is loaded only while telemetry is on
        """The spans of a generation request, or None: another path, or telemetry is off."""
        method, path, headers = request
        if not self.telemetry or method != POST or path not in gate_adapters.GENERATION_PATHS:
            return None
        return await self.telemetry[0].begin(self.telemetry[1], writer, headers)

    @classmethod
    def note(cls, trace: Any, step: str, *args: object) -> Any:  # noqa: ANN401 - see begin_trace
        """Tell the request's trace of a step (`ModelGateTrace.<step>`); nothing without a trace."""
        return getattr(trace, step)(*args) if trace else None

    async def client_side(
        self,
        reader: asyncio.StreamReader,
        framing: tuple[str, int],
        engine: asyncio.StreamWriter | None,
    ) -> None:
        """Copies the body to the engine, unless None because it has it; ends when the client leaves."""
        if engine is not None:
            await self.copy_body(reader, framing, engine, meter=KEY_METER.get())
        await self.watch_client(reader)

    async def open_engine(
        self, seat: contextlib.ExitStack, method: str, path: str
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter] | None:
        """A connection to the engine, or None when it takes none in time.

        Args:
            seat: Gets the request's seat, which the cluster's door counts until it is closed.
            method: The request's method.
            path: Its path.
        """
        if self.nodes is not None:
            seat.enter_context(self.nodes.seat(method, path))
        try:
            return await asyncio.wait_for(
                asyncio.open_connection(*self.upstream), UPSTREAM_CONNECT_TIMEOUT_S
            )
        except (TimeoutError, OSError):
            return None

    def init_benchmark_status(self) -> None:
        """Initialize this service generation and the node's idle clock."""
        self.benchmark_generation = uuid.uuid4().hex
        self.benchmark_totals = dict.fromkeys(gate_metrics.REQUEST_TOTALS, 0)
        self.benchmark_active = 0
        self.benchmark_quiet_at: float | None = None
        self.benchmark_engine_sample: tuple[str | None, tuple[int | None, ...]] | None = None

    @staticmethod
    def successful_status(status: int) -> bool:
        """Whether the service sent an HTTP success."""
        return HTTP_OK_FLOOR <= status < HTTP_REDIRECT_FLOOR

    def benchmark_start(self) -> None:
        """Record admission and keep the idle gauge at zero until completion."""
        self.benchmark_active += 1
        self.benchmark_totals["requests_started_total"] += 1

    def benchmark_finish(self, succeeded: bool) -> None:
        """Record exactly one terminal outcome and the last time the engine had work."""
        outcome = "requests_succeeded_total" if succeeded else "requests_failed_total"
        self.benchmark_totals[outcome] += 1
        self.benchmark_active -= 1
        self.benchmark_quiet_at = time.monotonic()

    @classmethod
    def benchmark_succeeded(cls, task: asyncio.Task[None], tap: dict[str, Any]) -> bool:
        """Whether the response copy completed with a successful HTTP status."""
        framing = tap.get("benchmark_framing")
        if not cls.successful_status(tap.get("status", 0)) or framing is None:
            return False
        return (
            task.done() and not task.cancelled() and task.exception() is None and not framing.short
        )

    async def benchmark_response(
        self, writer: asyncio.StreamWriter, request: tuple[str, str, list[tuple[bytes, bytes]]]
    ) -> bool:
        """Serve the counter route only for an unforwarded loopback socket."""
        method, target, headers = request
        if not self.is_benchmark_route(target):
            return False
        peer = writer.get_extra_info("peername")
        own = writer.get_extra_info("sockname")
        forwarded = any(
            name in (b"forwarded", b"x-real-ip", RELAY_HEADER, ORIGIN)
            or name.startswith(b"x-forwarded-")
            for name, _ in headers
        )
        if not (
            peer
            and own
            and self.is_loopback(str(peer[0]))
            and self.is_loopback(str(own[0]))
            and not forwarded
        ):
            await self.respond_empty(writer, (FORBIDDEN, "Forbidden"))
        elif method not in READ_METHODS:
            await self.respond_empty(writer, (METHOD_NOT_ALLOWED, "Method Not Allowed"))
        else:
            await self.respond(
                writer,
                HTTP_OK_FLOOR,
                "OK",
                {"process_generation": self.benchmark_generation, **self.benchmark_totals},
                [("Cache-Control", "no-store")],
                head_only=method == METHOD_HEAD,
            )
        return True

    async def benchmark_node_status(self) -> dict[str, int | None]:
        """Read only the four status fields from this node and its loopback engine."""
        body = b""
        if self.is_loopback(self.upstream[0]):
            status, read = await self.adapters.engine_call(
                METHOD_GET,
                METRICS_PATH,
                None,
                limit=gate_metrics.SNAPSHOT_LIMIT,
                timeout=gate_metrics.STATUS_TIMEOUT,
            )
            if status == HTTP_OK_FLOOR:
                body = read
        metrics = gate_metrics.ModelGateMetrics(body)
        gauges = metrics.gauges()
        tokens = tuple(
            metrics.total(f"{family}:{kind}_tokens_total")
            for family in gate_metrics.GAUGES
            for kind in ("prompt", "generation")
        )
        sample = metrics.generation(), tokens
        now = time.monotonic()
        if sample != self.benchmark_engine_sample:
            self.benchmark_quiet_at = None
            self.benchmark_engine_sample = sample
        running, queued = gauges["running_requests"], gauges["queued_requests"]
        idle = None
        if self.benchmark_active or running or queued:
            self.benchmark_quiet_at = now
            idle = 0
        elif running == queued == 0:
            if self.benchmark_quiet_at is None:
                self.benchmark_quiet_at = now
            idle = int(now - self.benchmark_quiet_at)
        else:
            self.benchmark_quiet_at = None
        return {**gauges, "idle_seconds": idle}

    @staticmethod
    def is_benchmark_route(target: str) -> bool:
        """Whether this request names the local benchmark counters."""
        return target.partition("?")[0].rstrip("/") == gate_metrics.COUNTERS_PATH

    def start_direct_benchmark(self, method: str, path: str) -> bool:
        """Count a generation request admitted to the local engine."""
        counted = method == POST and path in METERED_PATHS
        if counted:
            self.benchmark_start()
        return counted

    def finish_direct_benchmark(
        self, counted: bool, tasks: list[asyncio.Task[None]], tap: dict[str, Any] | None
    ) -> None:
        """Close the accounting for an admitted generation request, even on cancellation."""
        if counted and (tap is None or tap.get("benchmark_finish") is not None):
            self.benchmark_finish(bool(tasks and tap and self.benchmark_succeeded(tasks[1], tap)))

    def direct_answer_tap(
        self, request: tuple[str, str, list[tuple[bytes, bytes]]], user: str, counted: bool
    ) -> dict[str, Any] | None:
        """Track HTTP completion, and record usage for the callers that have a usage tap."""
        tap = self.answer_tap(*request)
        if tap is not None and user not in ("", NO_USER):
            tap["user"] = user
        if counted:
            tap = {} if tap is None else tap
            tap["benchmark_finish"] = self.benchmark_finish
        return tap

    async def handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Serves one connection: one request, decided, then refused or streamed through."""
        upstream_writer: asyncio.StreamWriter | None = None
        tasks: list[asyncio.Task[None]] = []
        tap: dict[str, Any] | None = None
        trace: Any = None  # the request's spans, while telemetry is on
        seat = contextlib.ExitStack()  # of a request that goes past the cluster's door
        counted = False
        try:
            peer = writer.get_extra_info("peername")
            peer_address = str(peer[0]) if peer else ""
            head = await reader.readuntil(b"\r\n\r\n")
            request = self.parse_head(head)
            if request is None:
                await self.respond_bad_request(writer)
                return
            method, path, headers = request
            head = self.judged_head(head)
            state = self.state(self.state_dir)
            context = (peer_address, state, head)
            if (
                await self.benchmark_response(writer, request)
                or await self.refuse_unpaired(reader, writer, request, peer_address)
                or await self.refuse_other_machine(reader, writer, request, (peer_address, head))
                or await self.answer_here(reader, writer, request, context)
                or await self.answer_claude(reader, writer, request, context)
            ):
                return
            framing = self.framing(headers)
            trace = await self.begin_trace(writer, request)
            admitted = await self.admit(
                reader, writer, (method, path, peer_address, head, headers), (state, framing)
            )
            engine_head = await self.head_for_engine(
                reader, writer, request, (peer_address, admitted), trace
            )
            if admitted is None or engine_head is None:
                return
            user, _, forward = admitted
            counted = self.start_direct_benchmark(method, path)
            opened = await self.open_engine(seat, method, path)
            if opened is None:
                self.note(trace, "unreachable")
                await self.respond_bad_gateway(writer, method)
                return
            upstream_reader, upstream_writer = opened
            upstream_writer.write(engine_head + (forward[1] or b""))
            await upstream_writer.drain()
            tap = self.direct_answer_tap(request, user, counted)
            tasks = [
                asyncio.ensure_future(
                    self.client_side(
                        reader, framing, upstream_writer if forward[1] is None else None
                    )
                ),
                asyncio.ensure_future(
                    self.pipe_response(
                        self.openai_reader(upstream_reader),
                        writer,
                        forward[2],
                        tap,
                        self.answer_headers(method, path, headers),
                        trace.answered if trace else None,
                    )
                ),
            ]
            # The answer is over when the engine closes (it was asked to) or the client leaves,
            # which also tells the engine to stop generating.
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            self.note(trace, "copied", tasks[1])
        except (
            ConnectionError,
            asyncio.IncompleteReadError,
            asyncio.LimitOverrunError,
            ValueError,
            OSError,
        ):
            pass
        finally:
            left = bool(tasks) and not tasks[1].done()
            self.finish_direct_benchmark(counted, tasks, tap)
            await self.close_connection(tasks, (upstream_writer, writer))
            seat.close()
            await self.finish_direct_answer(tap, left=left or bool(tap and tap.get("left")))
            self.note(trace, "finish")

    async def finish_direct_answer(self, tap: dict[str, Any] | None, *, left: bool) -> None:
        """Count a direct answer once both connections are closed, and see the rows to the disk."""
        if tap is not None and USAGE_CARRY in tap:
            self.end_tap(tap, left=left)
        if self.usage_rows is not None:
            await self.usage_rows.flush()

    async def head_for_engine(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        caller: tuple[str, Any],
        trace: Any,  # noqa: ANN401 - see begin_trace
    ) -> bytes | None:
        """The head the own engine gets, or None when the client has its answer already.

        That is after a refusal, and after an answer of the cluster's nodes. `caller` is as for
        `answered_by_node`, with None for `admit`'s answer after a refusal.
        """
        if caller[1] is None:
            self.note(trace, "refused")
            return None
        head = caller[1][2][0]
        engine_head = self.note(trace, "forwarding", head) or head
        answered = await self.answered_by_node(reader, writer, request, caller)
        if answered is None:
            if await self.refuse_held(reader, writer, request, caller):
                self.note(trace, "refused")
                return None
            return engine_head
        self.note(trace, "by_node", answered.outcome, answered.status)
        return None

    async def answered_by_node(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, tuple[str, str | None, tuple[bytes, bytes | None, Any]]],
    ) -> Any:  # noqa: ANN401 - a ForwardResult, whose module is loaded only when there are nodes
        """Lets the cluster's nodes answer a request; None without nodes, and nothing was done.

        None too for old-style `functions`: only the way without nodes translates the answer back.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            context: The client's address and `admit`'s answer.
        """
        plan = OPENAI_PLAN.get()
        if self.nodes is None or (plan is not None and plan.functions):
            return None
        peer_address, (user, subject, forward) = context
        if self.is_of_run(peer_address):
            return None
        caller = (user, subject, peer_address)
        return await self.nodes.answer(reader, writer, request, caller, forward)

    def is_of_run(self, peer: str) -> bool:
        """Whether a request is a benchmark run's own, paused or not: it measures this engine."""
        return self.from_networks(peer, self.state(self.state_dir).get("networks") or [])

    def maintenance_here(self, state: dict[str, Any], peer: str, method: str) -> "Decision | None":
        """The refusal of what only the own engine of a primary under maintenance could answer.

        None without nodes, as maintenance then stops no model request, and for a run's own.
        """
        if method != POST or self.nodes is None or not self.nodes.has_nodes():
            return None
        if self.from_networks(peer, state.get("networks") or []):
            return None
        return self.placement.check_maintenance()

    async def refuse_held(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, tuple[str, str | None, tuple[bytes, bytes | None, Any]]],
    ) -> bool:
        """Refuses what only the own engine could answer while it is held; True when it did.

        During a run `divert` let the request in because the cluster has nodes. Maintenance holds
        the engine of a primary with nodes too; without nodes it stops no model request. The
        arguments are those of `answered_by_node`.
        """
        if self.nodes is None:
            return False
        method, path, headers = request
        peer_address, (_, _, forward) = context
        state = self.state(self.state_dir)
        framing = self.framing(headers) if forward[1] is None else ("none", 0)  # the body was read
        waits = EXPECT_CONTINUE in dict(headers).get(b"expect", b"").lower()
        if self.allows(state, peer_address, method, path):
            maintenance = self.maintenance_here(state, peer_address, method)
            if maintenance is None:
                return False
            self.log(f"refused {method} {path} from {peer_address} (maintenance)")
            await self.drain(reader, framing, waits)
            await self.respond_placement_refusal(writer, maintenance)
            return True
        await self.refuse(reader, writer, state, framing, waits, (method, path, peer_address))
        return True

    # -- the remote-session front door (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §6) -------

    @classmethod
    def default_app_server_socket(cls) -> str | None:
        """The shared app-server's socket: `RAGON_APP_SERVER_SOCKET`, else Ragon's convention.

        Returns:
            str | None: The socket's path, or None when neither variable is set.
        """
        named = os.environ.get(APP_SERVER_SOCKET_ENV, "")
        if named:
            return named
        runtime = os.environ.get(RUNTIME_DIR_ENV, "")
        if not runtime:
            return None
        return str(Path(runtime).joinpath(*APP_SERVER_SOCKET_PARTS))

    @classmethod
    def is_session_upgrade(cls, method: str, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """True for a WebSocket upgrade on `/`: a Codex `--remote` attach."""
        if method != METHOD_GET or path != SESSION_PATH:
            return False
        tokens = dict(headers).get(UPGRADE, b"").lower().split(b",")
        return any(token.strip() == WEBSOCKET_TOKEN for token in tokens)

    @classmethod
    async def respond_empty(
        cls,
        writer: asyncio.StreamWriter,
        status: tuple[int, str],
        extra: list[tuple[str, str]] | None = None,
    ) -> None:
        """Writes an answer with no body and no content type, as Codex's listener answers."""
        lines = [f"HTTP/1.1 {status[0]} {status[1]}", "Content-Length: 0", "Connection: close"]
        lines += [f"{name}: {value}" for name, value in (extra or [])]
        writer.write(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1"))
        await writer.drain()

    def relay_placement_enabled(self, config: "Config | None") -> bool:
        """Whether the primary may use the paired-host controller.

        Without placement data only a node that names itself as its own primary counts: a missing
        or malformed record, and a node with no primary yet, prove nothing.
        """
        if not self.remote_sessions_on():
            return False
        if config is not None:
            return config.role == gate_placement.PRIMARY
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        node_id = node.get("node_id")
        own_primary = isinstance(node_id, str) and node_id and node_id == node.get("primary_id")
        return bool(own_primary) and not node.get("secondary") and not self.placement.unusable

    async def answer_relay_account(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        peer_address: str,
    ) -> bool:
        """Dispatches the controller account routes before model proxying."""
        if request[1].split("?", 1)[0] not in gate_control.ACCOUNT_ROUTES:
            return False
        if not await self.precheck_session(writer, request[2], peer_address):
            return True
        return await self.control.answer_account(
            reader, writer, request, self.relay_placement_enabled(self.placement.config())
        )

    async def answer_front_door(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, bytes],
    ) -> bool:
        """Answers Codex's health paths and carries a session attach; True when it did.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            context: The client's address and the raw head.

        Returns:
            bool: True when the request was answered (or carried) here.
        """
        method, path, headers = request
        if path in HEALTH_PATHS:
            if ORIGIN in dict(headers):
                await self.respond_empty(writer, (FORBIDDEN, "Forbidden"))
            elif method not in READ_METHODS:
                await self.respond_empty(
                    writer, (METHOD_NOT_ALLOWED, "Method Not Allowed"), [("Allow", HEALTH_METHODS)]
                )
            else:
                await self.respond_empty(writer, (200, "OK"))
            return True
        if not self.is_session_upgrade(method, path, headers):
            return False
        await self.answer_session(reader, writer, headers, context)
        return True

    async def answer_session(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple[str, bytes],
    ) -> None:
        """Admits, places and carries one session attach (or refuses it)."""
        config = self.placement.config()
        if config is None and self.placement.unusable:
            self.log("session refused (placement.json is not usable)")
            await self.respond_placement_refusal(
                writer,
                gate_placement.Decision(
                    gate_placement.REFUSE,
                    status=503,
                    message="Placement is not set up.",
                    code="no_placement",
                ),
            )
            return
        if gate_placement.TICKET_HEADER in dict(headers):
            await self.attach_ticketed(reader, writer, headers, (config, context[0]))
            return
        admitted = await self.admit_session(writer, headers, context)
        if admitted is None:
            return
        user, managed, subject = admitted
        account = gate_control.RelayAccount(subject, user) if subject else None
        if await self.attach_controller(reader, writer, headers, (config, context[0], account)):
            return
        decision = await self.decide_placement(config, user, headers, subject)
        if decision.kind == gate_placement.REFUSE:
            self.log(f"session refused (placement {decision.code}) user={user}")
            await self.respond_placement_refusal(writer, decision)
            return
        if decision.reason:
            self.log(f"session placed user={user} node={decision.node} reason={decision.reason}")
        if config is not None and config.router:
            await self.carry_routed(
                reader, writer, headers, (user, context[0], subject), (config, decision, managed)
            )
            return
        await self.carry_session(
            reader,
            writer,
            headers,
            (user, context[0], subject),
            (decision.target, decision.ticket),
            (config, decision.receipt, managed, decision.held_only),
        )

    async def answer_claude(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, dict[str, Any], bytes],
    ) -> bool:
        """Answers a Claude client while `[features] claude_api` is on (RAGON_CLAUDE_API §2).

        The switch is read, and the adapter loaded, only for a path such a client uses or with the
        version header it sends; with the switch off every request goes on as before.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            context: The client's address, the gate's state and the raw head.

        Returns:
            bool: True when the request was answered here.
        """
        if self.is_api_service(request):
            await self.api_services.answer(reader, writer, request, context)
            return True
        if not self.is_claude(request):
            return False
        await self.claude.answer(reader, writer, request, context)
        return True

    def claude_api(self) -> bool:
        """Whether `[features] claude_api` is on, read anew each time."""
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        return node.get("claude_api") is True

    def is_claude(self, request: tuple[str, str, list[tuple[bytes, bytes]]]) -> bool:
        """Whether a request (method, path, headers) is one for the Claude routes, now loaded."""
        method, path, headers = request
        known = path.startswith(CLAUDE_PATHS) or any(name == CLAUDE_HEADER for name, _ in headers)
        if not known or method == METHOD_OPTIONS or not self.claude_api():
            return False
        return bool(self.claude_route().applies(method, path, headers))

    def claude_route(self) -> Any:  # noqa: ANN401 - a `ModelGateClaudeRoute`, loaded when it is used
        """The Claude routes, now loaded."""
        if self.claude is None:
            self.claude = self.load_claude().ModelGateClaudeRoute(self)
        return self.claude

    def thinking_keys(self) -> Any:  # noqa: ANN401 - as `claude_route`
        """The keys of the thinking blocks, None while `[features] claude_api` is off."""
        return self.claude_route().keys if self.claude_api() else None

    def is_api_service(self, request: tuple[str, str, list[tuple[bytes, bytes]]]) -> bool:
        """Whether a request is for one of this node's own services, whose routes are now loaded."""
        method, path, _ = request
        if path not in API_SERVICE_PATHS or method == METHOD_OPTIONS or not self.claude_api():
            return False
        if self.api_services is None:
            module = self.load_key_usage("model_gate_api_services")
            self.api_services = module.ModelGateApiServices(self, self.claude_route())
        return True

    @classmethod
    def caller_key(cls) -> str | None:
        """The reference of the API key this request came with; None without one."""
        return CALLER_KEY.get()

    def keeps_rows(self) -> bool:
        """Whether the node's record says that this gate is the primary, which counts for all."""
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        node_id = node.get("node_id")
        return (
            isinstance(node_id, str)
            and bool(node_id)
            and node_id == node.get("primary_id")
            and node.get("secondary") is False
        )

    def answer_tap(
        self,
        method: str,
        path: str,
        headers: list[tuple[bytes, bytes]],
        body: bytes | None = None,
    ) -> dict[str, Any] | None:
        """What reads the usage of an answer: for a request with a job, a key or an account.

        Args:
            method: The request's method.
            path: Its path.
            headers: Its headers, names lowercased.
            body: The engine's request, when it is not the one `adapter_request` read.

        Returns:
            dict | None: The tap for `feed_usage` and `end_tap`; None when nothing is counted.
        """
        tap = self.usage_tap(method, path, headers)
        if method != POST:
            return tap
        counted = self.account_tap()
        meter = None
        if path in METERED_PATHS:
            meter = KEY_METER.get() if body is None else self.key_meter(path, body)
        if meter is not None:
            counted |= {"meter": meter, "headers": headers}
            if body is None and not self.rewrites(meter):
                counted["along"] = True
        if path in METERED_PATHS and self.counts_key():
            counted |= {"key": CALLER_KEY.get(), "requests": 1}
        return {"carry": b"", "usage": None, **(tap or {}), **counted} if counted else tap

    @classmethod
    def account_tap(cls) -> dict[str, Any]:
        """What a tap has so that `end_tap` counts the request for its account; empty without one."""
        account = CALLER_SUBJECT.get()
        return {} if account is None else {"account": account}

    def counts_key(self) -> bool:
        """Whether this request is counted for an API key."""
        return CALLER_KEY.get() is not None and self.claude_api()

    def counts_caller(self) -> bool:
        """Whether this request is counted for an account or an API key."""
        return CALLER_SUBJECT.get() is not None or self.counts_key()

    def key_meter(self, path: str, body: bytes | None) -> Any:  # noqa: ANN401 - as `load_key_usage`
        """The `ModelGateKeyMeter` of a request; None when nothing is counted.

        Args:
            path: The engine's route.
            body: The request; None for one that goes on unread.
        """
        counted = self.counts_caller()
        if not counted and not self.keeps_rows():
            return None
        # Without an account a stream stays as its client asked for it: nobody pays for it.
        try:
            meters = self.load_key_usage("model_gate_key_meter")
            return meters.ModelGateKeyMeter(path, body, asks=counted)
        except Exception as error:  # noqa: BLE001 - no fault in the counting may stop a request
            self.say_fault(f"{type(error).__name__}: {error}")
            return None

    def end_tap(self, tap: dict[str, Any] | None, *, left: bool = False) -> None:
        """Logs a tagged request's usage and counts what it used, once it is over.

        A fault in here is said once and stops nothing: the client has its answer.

        Args:
            tap: `answer_tap()`'s answer after the engine's was copied.
            left: Whether the client left before the end of it.
        """
        if tap is None:
            return
        try:
            self.count_answer(tap, left=left)
        except Exception as error:  # noqa: BLE001 - no fault in the counting may stop a request
            self.say_fault(f"{type(error).__name__}: {error}")

    def say_fault(self, fault: str) -> None:
        """Logs a fault in the counting, each one once."""
        if fault != self.usage_fault:
            self.usage_fault = fault
            self.log(f"a request was not counted: {fault}")

    def count_answer(self, tap: dict[str, Any], *, left: bool) -> None:
        """Counts an answer for its key, its account and the limits; the parts of `end_tap`."""
        meter = tap.get("meter")
        if meter is not None:
            if not left and (body := tap.get("wire")) is not None and body.short:
                meter.cut()
            meter.close()
            tap["usage"] = meter.usage
            if meter.fault:
                self.say_fault(meter.fault)
        if tap.get("job"):
            self.log_usage(tap)
        used = tap["usage"]
        if meter is not None:
            # The FrontDoor knows how its own ended, and asked the meter for its line.
            used = (
                tap.get("used") if tap.get("routed") else meter.used(tap.get("status"), left=left)
            )
        if tap.get("account") and used is not None and not tap.get("routed"):
            self.count_for_account(tap["account"], used)
        if tap.get("key"):
            if self.key_usage is None:
                counts = self.load_key_usage().ModelGateKeyUsage
                self.key_usage = counts(self.state_dir, self.log)
                self.write_when_stopped()
            self.key_usage.add(tap["key"], used, tap["requests"])
        if meter is not None and used is not None and self.keeps_rows():
            self.charge(tap, used)

    def charge(self, tap: dict[str, Any], used: dict[str, Any]) -> None:
        """Writes the row of one request, or keeps it for a request of several answers.

        Args:
            tap: The answer's tap.
            used: What it used: the report or an estimate.
        """
        meter, account = tap["meter"], tap.get("account")
        least, over, node = 0, None, tap.get("node") or self.own_id()
        # The FrontDoor's sessions have its name for the user, which a request without an account has too.
        who = tap.get("who") or account
        session, parent = (None, None) if who is None else self.session_of(tap, who)
        if session is not None:
            lengths = self.session_lengths()
            estimated = used is not meter.usage
            least = lengths.cached(who, session, parent, node, estimated=estimated)
        counts = meter.charge(used, least)
        if session is not None and meter.ended:  # else its node has only a part of it
            over = (who, session, counts[0] + counts[1], node)
        if tap.get("answers") is not None:
            tap["answers"].append((counts, over))
        else:
            self.write_charge(account, [(counts, over)])

    def write_charge(self, account: str | None, answers: list[Any]) -> None:
        """Writes one row for all the engine's answers to one request.

        Args:
            account: The account's subject; None without a credential.
            answers: The counts of each, and what its session's length is after it.
        """
        if not answers:
            return
        if self.usage_rows is None:
            rows = self.load_key_usage("model_gate_raw_usage").ModelGateRawUsage
            self.usage_rows = rows(self.state_dir, self.log)
            self.write_when_stopped()
        new, cached, output, estimated = zip(*(counts for counts, _ in answers), strict=True)
        self.usage_rows.add(account, (sum(new), sum(cached), sum(output), any(estimated)))
        over = answers[-1][1]
        if over is not None:
            self.session_lengths().completed(*over)

    def end_answers(self, account: str | None, answers: list[Any]) -> None:
        """Counts a request of several answers once it is over; a fault in here stops nothing."""
        try:
            self.write_charge(account, answers)
        except Exception as error:  # noqa: BLE001 - as in `end_tap`
            self.say_fault(f"{type(error).__name__}: {error}")

    def own_id(self) -> str:
        """This machine's node id, by which the FrontDoor knows its own engine too."""
        return str((self.read_json(Path(self.state_dir) / NODE_FILE) or {}).get("node_id"))

    def session_of(self, tap: dict[str, Any], who: str) -> tuple[str | None, str | None]:
        """The session of a request and the one it was forked from, by the FrontDoor's names."""
        keys = self.front_door_part("session_key")
        headers = {
            name.decode("latin-1"): value.decode("latin-1") for name, value in tap["headers"]
        }
        named = (headers, tap["meter"].names, who)
        return keys.named_session_key(*named), keys.parent_session_key(*named)

    def session_lengths(self) -> Any:  # noqa: ANN401 - a `SessionLengths`, loaded with the first
        """How long each session's history is; the FrontDoor forgets in it what a node dropped."""
        if self.lengths is None:
            self.lengths = self.front_door_part("session_lengths").SessionLengths()
        return self.lengths

    def front_door_part(self, name: str) -> Any:  # noqa: ANN401 - a module, loaded on first use
        """A module of the FrontDoor that needs no node."""
        nodes = self.load_key_usage("model_gate_nodes").ModelGateNodes
        return nodes.imported(f"dreamference.node.group_endpoint.{name}")

    def count_for_account(self, account: str, usage: dict[str, Any]) -> None:
        """Writes an account's tokens where Admin's usage adds them up.

        Only for requests the FrontDoor did not place: it writes a line for each of its own.

        Args:
            account: The account's subject.
            usage: The answer's report, or the estimate of one that ended before it.
        """
        if self.account_usage is None:
            logs = self.front_door_part("routing_log")
            self.account_usage = logs.RoutingLog(Path(self.state_dir), name=logs.DIRECT_NAME)
        self.account_usage.count(account, usage)

    def write_when_stopped(self) -> None:
        """Has the counts written at `docker stop`, whose signal does to the gate what it did."""
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            return  # a tap ended after the loop stopped: no signal is left to wait for

        async def write() -> None:
            if self.key_usage is not None:
                await self.key_usage.close()
            if self.usage_rows is not None:
                await self.usage_rows.close()
            loop.remove_signal_handler(signal.SIGTERM)
            os.kill(os.getpid(), signal.SIGTERM)

        def start() -> None:
            self.stopping = asyncio.ensure_future(write())

        # Only the main thread's loop can have a handler, and the gate's is that one.
        with contextlib.suppress(NotImplementedError, RuntimeError, ValueError):
            loop.add_signal_handler(signal.SIGTERM, start)

    @classmethod
    def load_key_usage(cls, name: str = "model_gate_key_usage") -> Any:  # noqa: ANN401 - the module, loaded only while the switch is on
        """The usage counts' module, imported on first use so a gate without it still starts."""
        try:
            return importlib.import_module(f"dreamference.vllm_server.{name}")
        except ImportError:
            return importlib.import_module(name)

    @classmethod
    def load_claude(cls) -> Any:  # noqa: ANN401 - the module, loaded only while the switch is on
        """The Claude routes' module, imported on first use so a gate without it still starts."""
        try:
            return importlib.import_module("dreamference.vllm_server.model_gate_claude_route")
        except ImportError:
            return importlib.import_module("model_gate_claude_route")

    def openai(self) -> Any:  # noqa: ANN401 - the module, loaded only while the switch is on
        """The OpenAI routes' adapter while `[features] openai_api_gaps` is on; else None."""
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        if node.get("openai_api_gaps") is not True:
            return None
        try:
            return importlib.import_module("dreamference.vllm_server.model_gate_openai")
        except ImportError:
            return importlib.import_module("model_gate_openai")

    async def openai_body(self, path: str, body: bytes) -> bytes:
        """Leaves out or maps what the node lacks of an OpenAI request, and keeps the notes.

        Args:
            path: The request's path.
            body: Its body.

        Returns:
            bytes: The body to go on with; the same one while the switch is off.
        """
        module = self.openai()
        if module is None:
            return body
        await self.served_ids()  # so that the list is known
        plan = module.ModelGateOpenai.plan(path, body, self.listed)
        if plan is None:
            return body
        OPENAI_PLAN.set(plan)
        return json.dumps(plan.record).encode("utf-8")

    def rewrites(self, meter: Any) -> bool:  # noqa: ANN401 - a `ModelGateKeyMeter`
        """Whether a stream goes to its client through its meter, which ends it in its own way."""
        return bool(meter.stream and (meter.hides or self.counts_key()))

    def openai_reader(self, source: asyncio.StreamReader) -> Any:  # noqa: ANN401 - a reader's two calls
        """The engine's answer; through the adapter for a client that sent `functions`.

        A stream that is counted for a key is read along on its way, and so is an account's where
        the gate asked for the usage. Another of an account passes as it is: `pipe` reads it along.
        """
        plan, meter = OPENAI_PLAN.get(), KEY_METER.get()
        functions = plan is not None and plan.functions
        metered = meter is not None and self.rewrites(meter)
        if not functions and not metered:
            return source
        pieces = functools.partial(self.load_claude().ModelGateClaudeRoute(self).pieces, tap=None)
        answer: Any = source
        if metered:
            reads = self.load_key_usage("model_gate_metered_answer")
            answer = reads.ModelGateMeteredAnswer(answer, pieces, meter)
        return self.openai().OpenaiFunctionAnswer(answer, pieces) if functions else answer

    async def attach_controller(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple["Config | None", str, "RelayAccount | None"],
    ) -> bool:
        """Drives a paired host, or uses the owner's drive, admin watch and device policy."""
        config, peer_address, admitted = context
        named = (gate_control.WATCH_HEADER, gate_control.PAIRED_CLIENT_HEADER)
        chosen = any(self.control.header(headers, name) is not None for name in named)
        if chosen or not self.relay_placement_enabled(config):
            return await self.control.attach(
                reader,
                writer,
                headers,
                (self.auth.client_kind(headers), peer_address),
                admitted=admitted,
            )
        maintenance = self.placement.check_maintenance()
        if maintenance is not None:
            await self.respond_placement_refusal(writer, maintenance)
            return True
        account = await self.control.pairing_account(headers, admitted)
        target = self.control.paired_target(account.sub) if account is not None else None
        if account is None or target is None:
            return False
        host, client_id = target
        await self.control.drive(reader, writer, (headers, host, account), client_id=client_id)
        return True

    @classmethod
    def load_router(cls) -> Any:  # noqa: ANN401 - the module, loaded only for a primary that asks for the router
        """The router module (§7.3), imported on first use so a gate without it still starts."""
        try:
            return importlib.import_module("dreamference.vllm_server.model_gate_router")
        except ImportError:
            return importlib.import_module("model_gate_router")

    async def carry_routed(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        who: tuple[str, str, str | None],
        placed: tuple["Config", "Decision", dict[str, Any]],
    ) -> None:
        """Serves an admitted attach through the router (§7.3).

        The primary keeps the client's WebSocket and opens one upstream per node, each under a
        fresh ticket. Every step that can fail answers before the 101 (a bad handshake 400, the
        home node not answering 502), so a client never sees a connection that opens and closes
        with no reason.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            headers: The client's upgrade headers.
            who: The user's name, the client's address and the account's subject.
            placed: The primary's config, the decision (the home node is where it placed it) and the
                account's managed settings.
        """
        user, peer_address, subject = who
        config, decision, managed = placed
        try:
            module = self.load_router()
        except ImportError:
            self.log(f"session refused (router module missing) user={user}")
            await self.respond_session_unavailable(writer)
            return
        accepted = module.Handshake.answer(headers)
        if accepted is None:
            body = {"message": "Not a WebSocket upgrade.", "type": "invalid_request_error"}
            await self.respond(
                writer,
                400,
                "Bad Request",
                {"error": {**body, "code": "bad_upgrade", "param": None}},
            )
            return
        home = decision.target.node_id if decision.target is not None else config.node_id
        first = {home: decision.ticket} if decision.target is not None else {}
        targets = {peer_id: peer.target for peer_id, peer in config.peers.items()}
        # Only the nodes the per-node rules let this account use (the home node passed them when
        # it was placed): a thread, a list or a dial never reaches a node reserved for another.
        allowed = frozenset(
            node
            for node in (config.node_id, *config.peers)
            if node == home
            or self.placement.node_allows_user(
                config, node, user, self.placement.groups_of(subject)
            )
        )
        tickets = self.routed_tickets(config, user, (first, allowed))
        dialer = module.Dialer(
            config.node_id,
            self.app_server_socket,
            targets,
            tickets,
            self.hearing(user, subject),
        )
        try:
            spare = [await dialer.open(home)]
        except ConnectionError:
            self.log(f"session for user={user} from {peer_address}: home node not answering")
            await self.respond_session_unavailable(writer)
            return

        async def opener(node_id: str) -> Any:  # noqa: ANN401
            return spare.pop() if node_id == home and spare else await dialer.open(node_id)

        if self.pause_registry is None:
            self.pause_registry = module.PauseRegistry(self.state_dir)
        if self.pause_registry.problem:
            self.log(f"router: {self.pause_registry.problem}")
        settings = module.Settings(
            home=home,
            nodes=allowed,
            opener=opener,
            registry=self.pause_registry,
            account=user,
            managed=functools.partial(ManagedConfig.add, settings=managed) if managed else None,
            # Agent work stays on the primary (FrontDoor R48), also while it restarts.
            place=module.always(home),
            search=True,  # a thread the connection has not listed is looked for on its nodes
        )
        client = module.WsLink(reader, writer, server_side=True)
        counted = False
        # The user authenticated just now: input their gone connections left can go out.
        self.start_couriers(module, config, (user, subject), dialer.heard)
        try:
            writer.write(accepted)
            await writer.drain()
            self.placement.remember_last(user, home)
            self.log(f"session attached (router) user={user} from {peer_address}")
            self.count_session(decision.target, 1)
            counted = True
            router = module.Router(client, settings)
            await router.run()
            self.log(f"session closed user={user} from {peer_address}")
            if router.left_input:
                self.start_couriers(module, config, (user, subject), dialer.heard)
        finally:
            if counted:
                self.count_session(decision.target, -1)
            for left in spare:
                await left.close()
            await client.close()

    def hearing(self, user: str, subject: str | None) -> Callable[[Any, Any], tuple[Any, Any]]:
        """What reads an account's attach to the own app-server along, for the turns it begins."""
        if not subject:
            return lambda reader, writer: (reader, writer)
        return functools.partial(self.turns.heard, account=(user, subject))

    def start_couriers(
        self,
        module: Any,  # noqa: ANN401
        config: "Config",
        account: tuple[str, str | None],
        heard: Callable[[Any, Any], tuple[Any, Any]],
    ) -> None:
        """Delivers, per gone connection and node, the input a user left for a paused node.

        Only for a user who authenticated in this process (an attach starts it), on that user's
        own tickets; input left before a gate restart waits for its user's next attach. `account` is
        the user's name and ID.
        """
        user, subject = account
        allowed = frozenset(
            node
            for node in (config.node_id, *config.peers)
            if self.placement.node_allows_user(
                config, node, user, self.placement.groups_of(subject)
            )
        )
        for pair in self.pause_registry.orphans(user):
            conn, node_id = pair
            if pair in self.couriers or len(self.couriers) >= MAX_COURIERS:
                continue
            if node_id not in allowed:  # the rules no longer let this account use the node
                continue
            dialer = module.Dialer(
                config.node_id,
                self.app_server_socket,
                {peer_id: peer.target for peer_id, peer in config.peers.items()},
                self.routed_tickets(config, user, ({}, allowed)),
                heard,
            )
            settings = module.Settings(
                home=node_id,
                nodes=allowed,
                opener=dialer.open,
                registry=self.pause_registry,
                account=user,
            )
            task = asyncio.ensure_future(
                module.Router(module.NullLink(), settings).carry_left(conn, node_id)
            )
            self.couriers[pair] = task
            task.add_done_callback(lambda _done, key=pair: self.couriers.pop(key, None))
            self.log(f"router: delivering input left for {node_id} by user={user}")

    def routed_tickets(
        self, config: "Config", user: str, given: tuple[dict[str, str | None], frozenset[str]]
    ) -> Callable[[str], str | None]:
        """The ticket source of one routed connection.

        The placement's own ticket serves the first dial of the home node; every other dial gets a
        fresh one (a ticket works once), and only for a node the account may use.

        Args:
            config: The primary's config.
            user: The account.
            given: The placement's first ticket by node, and the nodes this account may use.
        """
        first, allowed = given

        def ticket_for(node_id: str) -> str | None:
            if node_id not in allowed:
                return None
            if first.get(node_id):
                return first.pop(node_id)
            minted = self.placement.forward_ticket(config, node_id, user)
            return minted[1] if minted is not None else None

        return ticket_for

    async def decide_placement(
        self,
        config: "Config | None",
        user: str,
        headers: list[tuple[bytes, bytes]],
        subject: str | None = None,
    ) -> "Decision":
        """Where an admitted attach goes: to the primary, here or forwarded (FrontDoor R48).

        Without `placement.json` it is always here. A secondary asks the primary with the user's
        own bearer. When the primary cannot be reached at all it serves the sessions it holds, and
        starts no new one (`held_only`).
        """
        maint = self.placement.check_maintenance()
        if maint is not None:
            return maint
        local = gate_placement.Decision(gate_placement.LOCAL)
        if config is None:
            return local
        if config.role == gate_placement.PRIMARY:
            return self.placement.place(config, user, None, subject)
        bearer = self.auth.credential(headers)
        if bearer is None:
            return gate_placement.Decision(
                gate_placement.REFUSE, status=UNAUTHORIZED, message="Sign in.", code="no_bearer"
            )
        decided = await self.placement.ask_primary(config, bearer, {})
        if decided is None:
            self.log(f"placement: primary unreachable, user={user} gets the sessions held here")
            primary = config.primary.node_id if config.primary else "unknown"
            reason = gate_placement.PRIMARY_AWAY.format(primary=primary)
            return gate_placement.Decision(gate_placement.LOCAL, held_only=reason)
        return decided

    async def attach_ticketed(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple["Config | None", str],
    ) -> None:
        """An attach another node handed on: valid ticket or refusal, never the bearer.

        A secondary serves it here. The primary serves it here or, for a ticket that names another
        node, hands it on once more with a ticket of its own. Origin and TLS are checked as for any
        attach; the ticket is never logged.
        """
        config, peer_address = context
        if not await self.precheck_session(writer, headers, peer_address):
            return
        values = dict(headers)
        found = self.placement.verify_ticket(
            config, values[gate_placement.TICKET_HEADER].decode("latin-1")
        )
        if found is None:
            self.log(f"session refused (ticket) from {peer_address}")
            await self.respond(
                writer,
                UNAUTHORIZED,
                "Unauthorized",
                gate_auth.INVALID_BODY,
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return
        user, handed = found
        route: tuple[Target | None, str | None] = (None, None)
        if handed is not None and handed.startswith(gate_placement.RELAY_TARGET):
            await self.attach_relay_ticket(reader, writer, headers, (config, user, handed))
            return
        if handed is not None:
            route = self.placement.forward_ticket(config, handed, user) or (None, None)
            if route[0] is None:
                await self.respond_placement_refusal(
                    writer,
                    gate_placement.Decision(
                        gate_placement.REFUSE,
                        status=BAD_GATEWAY,
                        message="Unknown node.",
                        code="no_node",
                    ),
                )
                return
        await self.carry_session(
            reader, writer, headers, (user, peer_address, None), route, (config, None, {}, "")
        )

    async def attach_relay_ticket(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple["Config | None", str, str],
    ) -> None:
        """Redeems a primary-issued relay ticket while its host is still paired and linked."""
        config, owner, handed = context
        target = (
            self.control.paired_target(owner, handed.removeprefix(gate_placement.RELAY_TARGET))
            if config is not None
            and self.relay_placement_enabled(config)
            and self.placement.check_maintenance() is None
            else None
        )
        if target is None:
            await self.control.answer_json(writer, 503, {"detail": "This host is not available"})
            return
        host, client_id = target
        account = gate_control.RelayAccount(owner, host.owner_name)
        await self.control.drive(reader, writer, (headers, host, account), client_id=client_id)

    async def respond_placement_refusal(
        self, writer: asyncio.StreamWriter, decision: "Decision"
    ) -> None:
        """Answers what placement or maintenance refused."""
        reasons = {401: "Unauthorized", 502: "Bad Gateway", 503: "Service Unavailable"}
        await self.respond(
            writer,
            decision.status,
            reasons.get(decision.status, "Bad Gateway"),
            {
                "error": {
                    "message": decision.message,
                    "type": "service_unavailable",
                    "code": decision.code,
                    "param": None,
                }
            },
        )

    async def read_node_body(
        self, reader: asyncio.StreamReader, headers: list[tuple[bytes, bytes]]
    ) -> bytes | None:
        """The body of a node call (Content-Length only, at most `BODY_LIMIT`); None when bad."""
        length = dict(headers).get(b"content-length", b"0")
        try:
            size = int(length)
        except ValueError:
            return None
        if not 0 <= size <= gate_placement.BODY_LIMIT or gate_placement.CHUNKED_HEADER in dict(
            headers
        ):
            return None
        try:
            return await asyncio.wait_for(reader.readexactly(size), UPSTREAM_CONNECT_TIMEOUT_S)
        except (TimeoutError, asyncio.IncompleteReadError, ConnectionError):
            return None

    async def answer_placement_route(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        peer_address: str,
    ) -> bool:
        """`POST /ragon/v1/sessions/place` (the primary) and `GET /ragon/v1/sessions/status`.

        Node calls only: TLS is required, the caller's signature must hold, and the place call
        also needs the user's own bearer, which the primary checks itself. Never reached for
        another path; a node without `placement.json` answers 404.
        """
        method, path, headers = request
        route = path.split("?", 1)[0]
        if route not in (gate_placement.PLACE_PATH, gate_placement.STATUS_PATH):
            return False
        config = self.placement.config()
        wanted = METHOD_GET if route == gate_placement.STATUS_PATH else "POST"
        if config is None or (
            route == gate_placement.PLACE_PATH and config.role != gate_placement.PRIMARY
        ):
            await self.respond(
                writer,
                NOT_FOUND,
                "Not Found",
                {"error": {"message": "Not found.", "code": "not_found"}},
            )
            return True
        if method != wanted:
            await self.respond_empty(
                writer, (METHOD_NOT_ALLOWED, "Method Not Allowed"), [("Allow", wanted)]
            )
            return True
        body = await self.read_node_body(reader, headers)
        values = dict(headers)
        caller = (
            self.placement.verify_call(config, (method, route, body), values)
            if body is not None and writer.get_extra_info("ssl_object") is not None
            else None
        )
        if body is None or caller is None:
            self.log(f"node call refused from {peer_address}")
            await self.respond(
                writer,
                UNAUTHORIZED,
                "Unauthorized",
                gate_auth.INVALID_BODY,
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return True
        if route == gate_placement.STATUS_PATH:
            await self.respond(writer, 200, "OK", await self.placement.status_now(config))
            return True
        await self.answer_place(writer, config, (headers, body), caller)
        return True

    async def answer_choice_route(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
    ) -> bool:
        """`GET` and `POST /ragon/v1/sessions/placement`: where the account's sessions run.

        `GET` says that the next session runs on the primary, with the primary's load.
        `POST {"node": "<id>"}` is what a client of 0.9.11 or older sends to choose a node: any
        but the primary is refused, with the reason. The account comes from its own bearer; only
        the primary answers, a secondary names it.

        Returns:
            bool: True when the request was for this route (and answered).
        """
        method, path, headers = request
        if path.split("?", 1)[0] != gate_placement.CHOICE_PATH:
            return False
        config = self.placement.config()
        refused = self.choice_route_refusal(config, method)
        if refused is not None:
            status, reason, document, extra = refused
            await self.respond(writer, status, reason, document, extra)
            return True
        account = await self.account_of(writer, headers)
        if account is None or config is None:
            return True
        if method == METHOD_GET:
            view = await self.placement.view_document(config, *account)
            await self.respond(writer, 200, "OK", view)
            return True
        body = await self.read_node_body(reader, headers)
        sent: Any
        try:
            sent = json.loads(body or b"") if body is not None else None
        except (ValueError, RecursionError):
            sent = None
        if not isinstance(sent, dict) or gate_placement.CHOICE_KEY not in sent:
            message = {"message": "Send a JSON object with a node.", "code": "bad_request"}
            await self.respond(writer, BAD_REQUEST, "Bad Request", {"error": message})
            return True
        status, answer = self.placement.answer_choice(config, sent[gate_placement.CHOICE_KEY])
        accepted = status == gate_placement.HTTP_OK
        if not accepted:
            self.log(f"session on a node refused user={account[0]}")
        await self.respond(writer, status, "OK" if accepted else "Conflict", answer)
        return True

    def choice_route_refusal(
        self, config: "Config | None", method: str
    ) -> tuple[int, str, dict[str, Any], list[tuple[str, str]]] | None:
        """The choice route's answer before any credential: no placement, not the primary, method."""
        if config is None and self.placement.unusable:
            # Such a gate refuses every session: it is not a single box, which answers 404.
            error = {"message": "The placement file cannot be used.", "code": "no_node"}
            return gate_placement.HTTP_UNAVAILABLE, "Service Unavailable", {"error": error}, []
        if config is None:
            error = {"message": "Not found.", "code": "not_found"}
            return NOT_FOUND, "Not Found", {"error": error}, []
        if config.role != gate_placement.PRIMARY:
            primary = config.primary.node_id if config.primary else None
            elsewhere: dict[str, Any] = {
                "message": "Ask the primary.",
                "code": "not_primary",
                "primary": primary,
            }
            return MISDIRECTED, "Misdirected Request", {"error": elsewhere}, []
        if method not in (METHOD_GET, "POST"):
            error = {"message": "Use GET or POST.", "code": "method_not_allowed"}
            return (
                METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                {"error": error},
                [("Allow", "GET, POST")],
            )
        return None

    async def account_of(
        self, writer: asyncio.StreamWriter, headers: list[tuple[bytes, bytes]]
    ) -> tuple[str, str | None] | None:
        """The name and ID of a request's account; None after answering 401 here."""
        bearer = self.auth.credential(headers)
        outcome = (
            self.auth.refusal(UNAUTHORIZED, gate_auth.SIGN_IN_BODY)
            if bearer is None
            else await self.placed_credential(bearer, headers)
        )
        if outcome["verdict"] != gate_auth.SERVE:
            await self.respond(
                writer,
                int(outcome["status"]),
                "Unauthorized",
                outcome["body"],
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return None
        return str(outcome["user"]), outcome.get("sub")

    async def answer_place(
        self,
        writer: asyncio.StreamWriter,
        config: "Config",
        call: tuple[list[tuple[bytes, bytes]], bytes],
        caller: str,
    ) -> None:
        """The primary's answer to a secondary's place call: a node and a ticket, or a refusal."""
        headers, body = call
        bearer = self.auth.credential(headers)
        outcome = (
            self.auth.refusal(UNAUTHORIZED, gate_auth.SIGN_IN_BODY)
            if bearer is None
            else await self.placed_credential(bearer, headers)
        )
        if outcome["verdict"] != gate_auth.SERVE:
            await self.respond(writer, int(outcome["status"]), "Unauthorized", outcome["body"])
            return
        user = str(outcome["user"])
        try:
            document = json.loads(body or b"{}")
        except (ValueError, RecursionError):
            document = None
        hint = document.get("hint") if isinstance(document, dict) else None
        account = document.get("account") if isinstance(document, dict) else None
        if (
            not isinstance(document, dict)
            or not isinstance(hint or {}, dict)
            or account not in (None, user)
        ):
            await self.respond(
                writer,
                FORBIDDEN,
                "Forbidden",
                {"error": {"message": "Bad place request.", "code": "bad_request"}},
            )
            return
        if gate_placement.ATTACHED in document:
            # The receipt of a session that ran on the asking node: none is given any more.
            await self.respond(writer, FORBIDDEN, "Forbidden", {})
            return
        subject = outcome.get("sub")
        admitted = gate_control.RelayAccount(subject, user) if subject else None
        decision = await self.place_relays(config, headers, caller, admitted)
        if decision is None:
            decision = self.placement.place(config, user, caller, subject)
        if decision.kind == gate_placement.REFUSE:
            await self.respond_placement_refusal(writer, decision)
            return
        # `placed` and `reason` say where the session runs and why (S22); `node` stays the node
        # the asker dials, as before.
        self.log(
            f"session placed user={user} node={decision.node} reason={decision.reason} via={caller}"
        )
        why = {"placed": decision.node, "reason": decision.reason}
        await self.respond(
            writer, 200, "OK", {"node": config.node_id, "ticket": decision.ticket, **why}
        )

    async def place_relays(
        self,
        config: "Config",
        headers: list[tuple[bytes, bytes]],
        caller: str,
        admitted: "RelayAccount | None",
    ) -> "Decision | None":
        """Places the caller's account on its paired host when the primary can offer one."""
        if (
            not self.relay_placement_enabled(config)
            or self.placement.check_maintenance() is not None
        ):
            return None
        account = await self.control.pairing_account(headers, admitted)
        if account is None:
            return None
        target = self.control.paired_target(account.sub)
        if target is None:
            return None
        return self.placement.relay_ticket(config, caller, account.sub, target[0].server_id)

    async def precheck_session(
        self, writer: asyncio.StreamWriter, headers: list[tuple[bytes, bytes]], peer_address: str
    ) -> bool:
        """The checks every attach gets first: no `Origin` (403), and TLS across machines (403)."""
        if ORIGIN in dict(headers):
            self.log(f"session refused (Origin header) from {peer_address}")
            await self.respond_empty(writer, (FORBIDDEN, "Forbidden"))
            return False
        if writer.get_extra_info("ssl_object") is None and not self.is_loopback(peer_address):
            self.log(f"session refused (plain connection) from {peer_address}")
            await self.respond(
                writer,
                FORBIDDEN,
                "Forbidden",
                {
                    "error": {
                        "message": HTTPS_REQUIRED.replace("https", "wss"),
                        "type": "invalid_request_error",
                        "code": HTTPS_REQUIRED_CODE,
                        "param": None,
                    }
                },
            )
            return False
        return True

    async def placed_credential(
        self, bearer: str, headers: list[tuple[bytes, bytes]]
    ) -> dict[str, Any]:
        """The credential check for placement: a group reservation also needs the caller's group."""
        config = self.placement.config()
        rules = config.rules.values() if config is not None else ()
        if not any(rule.get("reservedGroup") for rule in rules):
            return await self.auth.check_credential(bearer, headers)
        outcome = await self.auth.check_credential(bearer, headers, placement_group=True)
        if outcome["verdict"] == gate_auth.SERVE:
            self.placement.note_group(outcome.get("sub"), outcome.get("placement_group"))
        return outcome

    async def admit_session(
        self,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple[str, bytes],
    ) -> tuple[str, dict[str, Any], str | None] | None:
        """Applies Codex's upgrade checks and the gate's bearer check; None when refused here.

        An `Origin` header is 403 (Codex's listener refuses browsers). Across machines only TLS
        (named difference D1): a plain connection from another machine is 403. A missing, invalid
        or unverifiable bearer is 401 with the gate's own bodies, whether or not the node enforces
        credentials on its model routes: Codex refuses an upgrade without one.

        Returns:
            tuple | None: The user's name, the account's managed settings, which count for this
                connection (a change or the switch applies from the next one), and the account's
                id; None when the request was answered here.
        """
        peer_address, head = context
        if not await self.precheck_session(writer, headers, peer_address):
            return None
        bearer = self.auth.credential(headers)
        if self.auth.url_has_credential(head):
            outcome = self.auth.refusal(UNAUTHORIZED, gate_auth.INVALID_BODY)
        elif bearer is None:
            outcome = self.auth.refusal(UNAUTHORIZED, gate_auth.SIGN_IN_BODY)
        else:
            outcome = await self.placed_credential(bearer, headers)
        if outcome["verdict"] != gate_auth.SERVE:
            kind = self.auth.client_kind(headers)
            self.log(f"session refused (credential) kind={kind} from {peer_address}")
            await self.respond(
                writer,
                int(outcome["status"]),
                "Unauthorized",
                outcome["body"],
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return None
        user = str(outcome["user"])
        try:
            managed = self.managed_settings(outcome.get("sub"))
        except (OSError, ValueError):
            self.log(f"session refused (managed configuration) user={user}")
            await self.respond_managed_unreadable(writer, [])
            return None
        return user, managed, outcome.get("sub")

    def managed_settings(self, account: str | None) -> dict[str, Any]:
        """What the operator set for an account's sessions, with `[features] remote_sessions` on."""
        if not self.remote_sessions_on():
            return {}
        text = ManagedConfig.contents(self.state_dir, account)
        return ManagedConfig.table(text) if text is not None else {}

    def upgrade_request(
        self,
        headers: list[tuple[bytes, bytes]],
        remote: tuple["Target | None", str | None] = (None, None),
    ) -> bytes:
        """The upgrade handed on: path `/` and the handshake headers only.

        For another node (`remote`: its target and a ticket) the host is its certificate's name
        and the ticket goes in `Ragon-Node-Ticket`; the user's bearer is never handed on.
        """
        values = dict(headers)
        target, ticket = remote
        lines = [
            b"GET / HTTP/1.1",
            b"Host: " + (target.server_name.encode("latin-1") if target else b"localhost"),
            b"Upgrade: websocket",
            b"Connection: Upgrade",
        ]
        lines += [name + b": " + values[name] for name in HANDSHAKE_HEADERS if name in values]
        if target is not None and ticket:
            lines.append(gate_placement.TICKET_HEADER + b": " + ticket.encode("latin-1"))
        return CRLF.join(lines) + CRLF + CRLF

    async def carry_session(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        who: tuple[str, str, str | None],
        route: tuple["Target | None", str | None] = (None, None),
        placement: tuple["Config | None", str | None, dict[str, Any], str] = (None, None, {}, ""),
    ) -> None:
        """Carries an admitted attach to the app-server's socket (or another node) and copies bytes.

        The app-server's answer to the upgrade goes back as it came (a refusal included). After
        a 101 the bytes are copied unchanged in both directions, with backpressure and nothing
        held back, until either side closes; then the other side is closed too.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            headers: The client's upgrade headers.
            who: The user's name, the client's address and the account's subject (None for a ticket,
                which names no subject).
            route: The other node and its ticket when the attach is forwarded; else both None.
            placement: Configuration and primary receipt for recording a successful attach, the
                account's managed settings, and why this client may start no session here
                (`Decision.held_only`). With any settings, the client's messages are read, and the ones
                that load a thread get them; the answers are copied as ever.
        """
        user, peer_address, subject = who
        config, receipt, managed, held_only = placement
        if managed or held_only:  # its messages are read here, so they come without a compression
            headers = [pair for pair in headers if pair[0] != EXTENSIONS_HEADER]
        opened = await self.open_session(headers, route)
        if opened is None:
            self.log(f"session for user={user} from {peer_address}: app-server not answering")
            await self.respond_session_unavailable(writer)
            return
        upstream_reader, upstream_writer, answer = opened
        tasks: list[asyncio.Task] = []
        counted = False
        try:
            writer.write(answer)
            await writer.drain()
            if answer.split(b" ", 2)[1:2] != [str(HTTP_SWITCHING_PROTOCOLS).encode()]:
                return
            if config is not None and config.role == gate_placement.PRIMARY:
                self.placement.remember_last(user, route[0].node_id if route[0] else config.node_id)
            elif config is not None and config.primary is not None and receipt:
                with contextlib.suppress(OSError, ValueError):
                    await self.placement.call(
                        config.primary,
                        "POST",
                        gate_placement.PLACE_PATH,
                        json.dumps({gate_placement.ATTACHED: receipt}).encode(),
                        (config.key, config.node_id),
                        self.auth.credential(headers),
                    )
            self.log(f"session attached user={user} from {peer_address}")
            # A compressed answer, which Codex's app-server never gives, could not be read.
            if route[0] is None and EXTENSIONS_HEADER not in dict(self.head_headers(answer)):
                heard = self.hearing(user, subject)
                opened = (*heard(upstream_reader, upstream_writer), answer)
                upstream_reader, upstream_writer, _ = opened
            if held_only:
                tasks = self.pipe_held((reader, writer), opened[:2], managed, held_only)
            else:
                tasks = [
                    asyncio.ensure_future(self.pipe_client(reader, upstream_writer, managed)),
                    asyncio.ensure_future(self.pipe(upstream_reader, writer)),
                ]
            self.count_session(route[0], 1)
            counted = True
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            self.log(f"session closed user={user} from {peer_address}")
        finally:
            if counted:
                self.count_session(route[0], -1)
            await self.close_connection(tasks, (upstream_writer,))

    async def pipe_client(
        self,
        reader: asyncio.StreamReader,
        upstream: asyncio.StreamWriter,
        managed: dict[str, Any],
    ) -> None:
        """Copies a session client's bytes to the app-server, adding its managed settings if any."""
        if not managed:
            await self.pipe(reader, upstream)
            return
        module = self.load_router()
        client = module.WsLink(reader, upstream, server_side=True)
        server = module.WsLink(reader, upstream, server_side=False)
        # A client that breaks the rules or goes away ends the session, as with the plain copy.
        with contextlib.suppress(ValueError, asyncio.IncompleteReadError, ConnectionError):
            await ManagedConfig.carry(client, server, managed, module.MAX_MESSAGE)

    def pipe_held(
        self,
        client: tuple[asyncio.StreamReader, asyncio.StreamWriter],
        upstream: tuple[asyncio.StreamReader, asyncio.StreamWriter],
        managed: dict[str, Any],
        reason: str,
    ) -> list[asyncio.Task]:
        """The two copies of an attach that may start no session (`HeldSessions`)."""
        module = self.load_router()
        near = module.WsLink(*client, server_side=True)
        far = module.WsLink(*upstream, server_side=False)
        held = module.HeldSessions(near, reason)

        async def quietly(copy: Coroutine[Any, Any, None]) -> None:
            # A side that breaks the rules or goes away ends the session, as with the plain copy.
            with contextlib.suppress(ValueError, asyncio.IncompleteReadError, ConnectionError):
                await copy

        carry = ManagedConfig.carry(near, far, managed, module.MAX_MESSAGE, held.refused)
        return [
            asyncio.ensure_future(quietly(carry)),
            asyncio.ensure_future(quietly(held.relay(far))),
        ]

    def count_session(self, target: "Target | None", step: int) -> None:
        """Counts a carried session: on this node's app-server, or forwarded to another node."""
        if target is None:
            self.placement.sessions += step
        else:
            held = self.placement.forwarded.get(target.node_id, 0) + step
            self.placement.forwarded[target.node_id] = max(held, 0)

    async def _connect_local_app_server(
        self,
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """Connects to the node's local app-server over its Unix socket or Windows endpoint port."""
        assert self.app_server_socket is not None
        open_unix = getattr(asyncio, "open_unix_connection", None)
        if open_unix is not None:
            return await open_unix(self.app_server_socket, limit=HEAD_LIMIT)
        try:
            port = int(Path(self.app_server_socket).read_text(encoding="utf-8").strip())
        except ValueError as error:
            raise OSError("invalid app-server endpoint port") from error
        return await asyncio.open_connection("127.0.0.1", port, limit=HEAD_LIMIT)

    async def open_session(
        self,
        headers: list[tuple[bytes, bytes]],
        route: tuple["Target | None", str | None] = (None, None),
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter, bytes] | None:
        """Hands the upgrade on to the app-server's socket, or to another node, and reads the head.

        Another node is dialled at a local address only, over TLS under its pinned CA, its
        certificate and name verified, with every wait bounded.

        Returns:
            tuple | None: The app-server's stream, its writer and its answer's head; None when
            the socket is missing or does not answer in time.
        """
        target = route[0]
        if target is None and not self.app_server_socket:
            return None
        held: list[asyncio.StreamWriter] = []
        try:
            connect = target.open(HEAD_LIMIT) if target else self._connect_local_app_server()
            upstream_reader, upstream_writer = await asyncio.wait_for(
                connect, UPSTREAM_CONNECT_TIMEOUT_S
            )
            held.append(upstream_writer)
            upstream_writer.write(self.upgrade_request(headers, route))
            await upstream_writer.drain()
            answer = await asyncio.wait_for(
                upstream_reader.readuntil(CRLF + CRLF), UPSTREAM_CONNECT_TIMEOUT_S
            )
        except (TimeoutError, OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
            await self.close_connection([], tuple(held))
            return None
        return upstream_reader, upstream_writer, answer

    async def respond_session_unavailable(self, writer: asyncio.StreamWriter) -> None:
        """Answers an attach the app-server could not be reached for (502)."""
        await self.respond(
            writer,
            BAD_GATEWAY,
            "Bad Gateway",
            {
                "error": {
                    "message": "The node's app-server is not answering.",
                    "type": "service_unavailable",
                    "code": "app_server_unavailable",
                    "param": None,
                }
            },
        )

    async def admit(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, str, bytes, list[tuple[bytes, bytes]]],
        context: tuple[dict[str, Any], tuple[str, int]],
    ) -> tuple[str, str | None, tuple[bytes, bytes | None, Any]] | None:
        """Runs the diversion, the credential check and the adapter step; None when answered.

        Args:
            reader: The client's reader.
            writer: The client's writer.
            request: The method, path, peer address, raw head and parsed headers.
            context: The gate state and the body framing.

        Returns:
            tuple | None: The user (`-` for none, empty when not gated), the account's subject
            (None without a credential) and the forward request.
        """
        method, path, peer_address, head, headers = request
        state, framing = context
        expects_continue = EXPECT_CONTINUE in dict(headers).get(b"expect", b"").lower()
        if await self.divert(
            reader,
            writer,
            (state, framing, expects_continue),
            (method, path, peer_address, head),
        ):
            return None
        answer = await self.authenticate(
            reader, writer, (method, path, peer_address, head, headers), framing, expects_continue
        )
        if answer is None:
            return None
        user, subject = answer
        head = self.scope_head(head, subject)
        forward = await self.adapter_request(reader, writer, (method, path, head), framing)
        if forward is None:
            return None
        return user, subject, forward

    async def authenticate(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, str, bytes, list[tuple[bytes, bytes]]],
        framing: tuple[str, int],
        expects_continue: bool,
    ) -> tuple[str, str | None] | None:
        """Runs the credential check (§10); a refusal is answered here (401, body drained first).

        The check happens once, before the request goes on: a response already streaming is never
        cut when its credential is revoked later.

        Returns:
            tuple | None: The display name and authenticated account subject. The subject is
            None for open routes and requests without credentials. A refusal returns None.
        """
        method, path, peer_address, head, headers = request
        outcome = self.cloud_task_caller(writer, request)
        if outcome is None:
            outcome = await self.auth.check(head, method, path, headers)
        if outcome["verdict"] != gate_auth.SERVE:
            kind = self.auth.client_kind(headers)
            self.log(f"auth refused {method} {path} kind={kind} from {peer_address}")
            if not expects_continue:
                with contextlib.suppress(
                    TimeoutError,
                    asyncio.IncompleteReadError,
                    asyncio.LimitOverrunError,
                    ValueError,
                    ConnectionError,
                ):
                    await asyncio.wait_for(
                        self.copy_body(reader, framing, None, DRAIN_LIMIT), DRAIN_TIMEOUT_S
                    )
            await self.respond(
                writer,
                int(outcome["status"]),
                "Unauthorized",
                outcome["body"],
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
                head_only=method == METHOD_HEAD,
            )
            return None
        return self.note_caller(outcome, (method, path, peer_address, headers))

    def cloud_task_caller(
        self,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, str, bytes, list[tuple[bytes, bytes]]],
    ) -> dict[str, Any] | None:
        """Who a running cloud task's token speaks for; None sends the request to the usual check.

        Good for a model call by exact path, from this machine (the task's worker relays it), while
        the task runs here. Anything else falls through to `auth.check`, which refuses the token.
        """
        method, path, peer_address, head, headers = request
        bearer = self.auth.credential(headers)
        if (
            bearer is None
            or not bearer.startswith(gate_auth.TASK_TOKEN_PREFIX)
            or (method, path.split("?", 1)[0]) not in gate_cloud.MODEL_CALLS
            or self.auth.url_has_credential(head)
            or not self.on_this_machine(writer, peer_address)
            or self.relayed_names(head)
        ):
            return None
        home = self.cloud_home()
        caller = home and self.cloud.model_caller(bearer, {home, gate_cloud.LOCAL_NODE})
        if not caller:
            return None
        return {
            "verdict": gate_auth.SERVE,
            "user": caller["user"],
            "sub": caller["account"],
            "credentialed": True,
            "account_id": None,
        }

    def note_caller(
        self, outcome: dict[str, Any], request: tuple[str, str, str, list[tuple[bytes, bytes]]]
    ) -> tuple[str, str | None]:
        """Logs who a request is from, once let through, and counts one without a credential.

        Args:
            outcome: The credential check's answer.
            request: Method, path, peer address and headers.

        Returns:
            tuple: What `authenticate` answers: the display name and the account subject.
        """
        method, path, peer_address, headers = request
        user = outcome["user"]
        if user is None:
            return "", None
        credentialed = bool(outcome.get("credentialed"))
        kind = self.auth.client_kind(headers)
        if not credentialed:
            count = self.auth.count_unauthenticated(kind, peer_address)
            self.log(
                f"request user=- kind={kind} {method} {path} "
                f"(no credential, {count} today from {peer_address})"
            )
        else:
            self.log(f"request user={user} kind={kind} {method} {path}")
            key = outcome.get("key")
            CALLER_KEY.set(key if isinstance(key, str) else None)
            CALLER_SUBJECT.set(outcome["sub"])
        return str(user), outcome["sub"] if credentialed else None

    async def divert(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        decision: tuple[dict[str, Any], tuple[str, int], bool],
        request: tuple[str, str, str, bytes],
    ) -> bool:
        """Answers a request that does not go to the engine: an auth route, or one refused.

        An auth route goes to the accounts service even while a run holds the gate, so a
        client can sign in or refresh during a run (specs/DREAMFERENCE_AUTH.md §9).

        Args:
            reader: The client's stream.
            writer: The client's writer.
            decision: The gate's state, the request's framing and whether it expects 100.
            request: Method, path, peer address and the raw head.

        Returns:
            bool: True when the request was answered here.
        """
        state, framing, expects_continue = decision
        method, path, peer_address, head = request
        if self.is_account_route(path) or self.is_device_route(method, path):
            on_machine = self.on_this_machine(writer, peer_address)
            socket_address = writer.get_extra_info("sockname")
            interface = str(socket_address[0]) if socket_address else UNKNOWN_SOURCE
            await self.forward_account(
                reader,
                writer,
                (
                    method,
                    self.mark_local(
                        head,
                        on_machine and self.relayed_local(head),
                        peer_address if path.split("?", 1)[0] == NODES_PATH else None,
                        self.source_of(head, on_machine, peer_address),
                        interface=interface,
                    ),
                ),
                framing,
            )
            return True
        if method == METHOD_OPTIONS:
            await self.respond_preflight(writer, head)
            return True
        if not self.allows(state, peer_address, method, path) and not (
            self.nodes is not None and self.nodes.open_while_held(method, path, framing)
        ):
            await self.refuse(
                reader, writer, state, framing, expects_continue, (method, path, peer_address)
            )
            return True
        if GateCompat.is_backend(path):
            await self.respond_backend(reader, writer, (method, path, head))
            return True
        return False

    def origin_headers(self, headers: list[tuple[bytes, bytes]]) -> list[tuple[str, str]]:
        """The CORS headers for a request's `Origin` (none unless it is an allowed one)."""
        origin = dict(headers).get(b"origin", b"").decode("latin-1").strip()
        return GateCompat.cors_headers(origin, GateCompat.origins(self.state_dir))

    def answer_headers(
        self, method: str, path: str, headers: list[tuple[bytes, bytes]]
    ) -> list[tuple[str, str]]:
        """Add CORS, response limits, and this gate's identity on model probes."""
        extra = self.origin_headers(headers)
        route = path.split("?", 1)[0]
        if method == POST and route == RESPONSES_PATH:
            extra += GateCompat.limit_headers()
        if method in READ_METHODS and route == METRICS_PATH:
            extra += self.model_identity_header()
        plan = OPENAI_PLAN.get()
        if plan is not None:
            extra += plan.notes.header()
            if route != RESPONSES_PATH:  # the Responses headers above have one
                extra.append(("x-request-id", str(uuid.uuid4())))
        return extra

    def model_identity_header(self) -> list[tuple[str, str]]:
        """The responding gate's stable node ID, from the gate's own state."""
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        node_id = node.get("node_id")
        if isinstance(node_id, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}", node_id):
            return [(NODE_ID_HEADER, node_id)]
        return []

    async def respond_preflight(self, writer: asyncio.StreamWriter, head: bytes) -> None:
        """Answers an `OPTIONS` request: 204, with CORS headers only for an allowed origin."""
        parsed = self.parse_head(head)
        origin = dict(parsed[2]).get(b"origin", b"").decode("latin-1").strip() if parsed else ""
        extra = GateCompat.cors_headers(origin, GateCompat.origins(self.state_dir), preflight=True)
        lines = ["HTTP/1.1 204 No Content", "Content-Length: 0", "Connection: close"]
        lines += [f"{name}: {value}" for name, value in extra]
        writer.write(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1"))
        await writer.drain()

    async def respond_backend(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, bytes],
    ) -> None:
        """Answers a `/backend-api/` request itself: the stubs, the cloud tasks, the 404 (AUTH §5.9)."""
        method, path, head = request
        parsed = self.parse_head(head)
        headers = parsed[2] if parsed else []
        route = path.split("?", 1)[0].rstrip("/")
        if route == gate_managed.BUNDLE_PATH and method == METHOD_GET and self.remote_sessions_on():
            await self.respond_managed_bundle(writer, head, headers)
            return
        bearer = dict(headers).get(AUTHORIZATION, b"").decode("latin-1")
        status, body = GateCompat.backend(path, bearer)
        tail = route[len(gate_compat.BACKEND_PREFIX) :].strip("/")
        if self.cloud.handles(tail):
            await self.respond_cloud(reader, writer, (method, path, tail, headers))
            return
        if tail == CLOUD_ENV_TAIL or tail.startswith(CLOUD_ENV_TAIL + "/"):
            status, body = HTTP_NOT_FOUND, GateCompat.error(f"Not found: {route}", "not_found")
        self.log(f"stub {method} {path} -> {status}")
        await self.respond(
            writer,
            status,
            "OK" if status == HTTP_OK_FLOOR else "Not Found",
            body,
            self.origin_headers(headers),
            head_only=method == METHOD_HEAD,
        )

    def remote_sessions_on(self) -> bool:
        """The primary's `[features] remote_sessions`, as `ModelGate` staged it for the gate."""
        features = self.read_json(Path(self.state_dir) / gate_exec_registry.FEATURE_FILE) or {}
        return features.get("remote_sessions") is True

    async def respond_managed_bundle(
        self, writer: asyncio.StreamWriter, head: bytes, headers: list[tuple[bytes, bytes]]
    ) -> None:
        """Serves the operator's TOML fragment for the authenticated account."""
        extra = [*self.origin_headers(headers), ("Cache-Control", "private, no-store")]
        bearer = self.auth.credential(headers)
        if self.auth.url_has_credential(head) or bearer is None:
            outcome = self.auth.refusal(UNAUTHORIZED, gate_auth.INVALID_BODY)
        else:
            outcome = await self.auth.check_credential(bearer, headers)
        account = outcome.get("account_id")
        if not isinstance(account, str) or not gate_managed.ACCOUNT_ID.fullmatch(account):
            await self.respond(
                writer,
                UNAUTHORIZED,
                "Unauthorized",
                outcome.get("body", gate_auth.INVALID_BODY),
                [*extra, ("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return
        try:
            text = ManagedConfig.contents(self.state_dir, account)
        except (OSError, ValueError):
            await self.respond_managed_unreadable(writer, extra)
            return
        await self.respond(writer, HTTP_OK_FLOOR, "OK", ManagedConfig.bundle(account, text), extra)

    async def respond_managed_unreadable(
        self, writer: asyncio.StreamWriter, extra: list[tuple[str, str]]
    ) -> None:
        """Answers for an account whose managed settings are there and cannot be used (500)."""
        body = GateCompat.error(
            "Managed configuration could not be read.", "managed_config_unavailable"
        )
        await self.respond(writer, 500, "Internal Server Error", body, extra)

    async def respond_cloud(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, str, list[tuple[bytes, bytes]]],
    ) -> None:
        """A cloud task or environment route, for the user the gate's own credential check names.

        Only reached with `cloud.json` on. No bearer, an unverifiable one, or a request with no
        user is refused (401, or the store's 404 for a user of `-`); a body is read by its
        Content-Length only and capped, so a chunked or oversize create is a 400, never read.
        """
        method, path, tail, headers = request
        bearer = self.auth.credential(headers)
        outcome = (
            self.auth.refusal(UNAUTHORIZED, gate_auth.SIGN_IN_BODY)
            if bearer is None
            else await self.placed_credential(bearer, headers)
        )
        if outcome["verdict"] != gate_auth.SERVE:
            await self.respond(
                writer,
                int(outcome["status"]),
                "Unauthorized",
                outcome["body"],
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            return
        user = str(outcome["user"])
        data = b""
        if method == POST:
            taken = await self.read_capped_body(reader, headers, gate_cloud.CREATE_BODY_LIMIT)
            if taken is None:
                status, document = GateCloud.bad("The body is missing, chunked or too large.")
                await self.respond(writer, status, "Bad Request", document)
                await self.drain_refused_body(reader, gate_cloud.CREATE_BODY_LIMIT)
                return
            data = taken
            refused = self.cloud_refusal()
            if refused is not None:
                self.log(f"cloud task refused user={user}: {refused['error']['code']}")
                await self.respond(writer, gate_placement.HTTP_CONFLICT, "Conflict", refused)
                return
        await self.sync_cloud_away()
        query = dict(urllib.parse.parse_qsl(path.partition("?")[2]))
        status, document = self.cloud.answer(user, method, tail, query, data)
        self.log(f"cloud {method} /backend-api/{tail} user={user} -> {status}")
        identifier = document.get("id") if isinstance(document, dict) else None
        if method == POST and status == HTTP_OK_FLOOR and isinstance(identifier, str):
            with contextlib.suppress(OSError, ValueError):  # without it only the count is lost
                self.cloud.bind_account(user, identifier, outcome.get("sub"))
            self.start_cloud_job(user, identifier, outcome.get("sub"))
        await self.respond(
            writer,
            status,
            "OK" if status == HTTP_OK_FLOOR else "Error",
            document,  # type: ignore[arg-type]
            self.origin_headers(headers),
            head_only=method == METHOD_HEAD,
        )

    def cloud_refusal(self) -> dict[str, Any] | None:
        """Why this machine takes no cloud task at all: it is a node, or not Linux. None: it does."""
        config = self.placement.config()
        if config is not None and config.primary is not None:
            return gate_cloud.node_refused(config.primary.node_id)
        return None if self.cloud.can_run() else gate_cloud.LINUX_ONLY_BODY

    def start_cloud_job(self, user: str, identifier: str, subject: str | None) -> None:
        """Start the new task on this machine, off the request (the answer does not wait)."""

        async def launch(node: str, job: dict[str, Any]) -> bool:
            return await self.cloud_launch(node, job, user, subject)

        async def place(owner: str) -> str | None:
            return await self.cloud_place(owner, subject)

        async def run() -> None:
            try:
                await self.cloud.dispatch(user, identifier, place, launch)
            except (OSError, ValueError) as error:
                self.log(f"cloud dispatch of {identifier} failed: {type(error).__name__}")

        future = asyncio.ensure_future(run())
        self.cloud_jobs.add(future)
        future.add_done_callback(self.cloud_jobs.discard)

    def cloud_home(self) -> str | None:
        """The id cloud tasks run under on this gate; None on a node and with an unusable file.

        A gate with no placement file is a primary with no nodes.
        """
        config = self.placement.config()
        if config is None:
            return None if self.placement.unusable else gate_cloud.LOCAL_NODE
        return config.node_id if config.role == gate_placement.PRIMARY else None

    async def sync_cloud_away(self) -> None:
        """Take this machine's finished results, then pause or resume the running tasks' clocks.

        Only a task placed on a node before agent work moved to the primary can be away.
        """
        home = self.cloud_home()
        if home is None or not self.cloud.enabled():
            return
        own = {home, gate_cloud.LOCAL_NODE}
        self.cloud.take_local_reports(own)
        config = self.placement.config()
        running = self.cloud.running_nodes()
        away: set[str] = set()
        for node_id in running - own:
            peer = config.peers.get(node_id) if config is not None else None
            if peer is None or await self.placement.report(config, peer) is None:
                away.add(node_id)
        if running:
            self.cloud.sync_away(away)

    async def follow_cloud_reports(self) -> None:
        """Takes the results of this machine's cloud tasks while no client asks for them."""
        while True:
            try:
                await self.sync_cloud_away()
            except (OSError, ValueError) as error:
                self.log(f"cloud reports: {type(error).__name__}")
            await asyncio.sleep(CLOUD_REPORTS_EVERY_S)

    async def cloud_place(self, user: str, subject: str | None = None) -> str | None:
        """The primary itself: nodes only compute the model.

        None on a node, in maintenance and for a user the node rules keep from every node.
        """
        if not self.cloud.enabled() or self.placement.check_maintenance() is not None:
            return None
        config = self.placement.config()
        if config is not None and self.placement.barred(config, user, subject) is not None:
            return None
        return self.cloud_home()

    async def cloud_launch(
        self, node: str, job: dict[str, Any], user: str, subject: str | None = None
    ) -> bool:
        """Hand a job to this machine's own runner; True only when it was kept."""
        # Asked again at the start: the role, the rules or the maintenance state may have changed.
        return node == await self.cloud_place(user, subject) and self.cloud.spool(job)

    @staticmethod
    async def drain_refused_body(reader: asyncio.StreamReader, limit: int) -> None:
        """Reads and drops the request bytes already on their way, a bounded amount.

        A socket closed with unread bytes resets the connection on some systems (macOS), which
        can discard the refusal the client has not yet read. Draining a bounded amount first lets
        the client see its 400; a client that keeps sending is cut off at the bound.
        """
        remaining = 2 * limit
        try:
            while remaining > 0:
                piece = await asyncio.wait_for(
                    reader.read(min(BUFFER, remaining)), REFUSED_DRAIN_IDLE_S
                )
                if not piece:
                    return
                remaining -= len(piece)
        except (TimeoutError, ConnectionError):
            return

    @classmethod
    async def discard_refused_call(cls, reader: asyncio.StreamReader) -> None:
        """After a cloud node call was refused: drops at most 512 KB of it, for at most 2 s."""
        with contextlib.suppress(TimeoutError):
            await asyncio.wait_for(
                cls.drain_refused_body(reader, gate_cloud.JOB_BODY_LIMIT), NODE_DRAIN_S
            )

    async def read_capped_body(
        self, reader: asyncio.StreamReader, headers: list[tuple[bytes, bytes]], limit: int
    ) -> bytes | None:
        """A body by Content-Length alone, at most `limit`; None for chunked, bad, or too large."""
        size = self.capped_length(headers, limit)
        if size is None:
            return None
        try:
            return await asyncio.wait_for(reader.readexactly(size), CLOUD_READ_TIMEOUT_S)
        except (TimeoutError, asyncio.IncompleteReadError, ConnectionError):
            return None

    @classmethod
    def capped_length(cls, headers: list[tuple[bytes, bytes]], limit: int) -> int | None:
        """The one plain Content-Length, at most `limit`; None for chunked, bad, or too large."""
        lengths = [value for key, value in headers if key == CONTENT_LENGTH_HEADER]
        if len(lengths) != 1 or any(key == gate_placement.CHUNKED_HEADER for key, _ in headers):
            return None
        raw = lengths[0]
        digits = raw.lstrip(b"0") or b"0"
        if not raw.isdigit() or len(digits) > len(str(limit)):
            return None
        size = int(digits)
        return size if size <= limit else None

    async def read_signed_body(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        config: "Config",
    ) -> tuple[str, bytes | None] | None:
        """The calling node and its body; None refuses the call.

        TLS, the length and the caller's signature are checked on the head, so nothing of the
        body is read for a caller that is not one of this node's own. A node whose report finds
        every slot taken gets no body: it is answered to try again later.
        """
        method, route, headers = request
        reporting = route == gate_cloud.REPORT_PATH
        limit = gate_cloud.REPORT_BODY_LIMIT if reporting else gate_cloud.JOB_BODY_LIMIT
        if (
            writer.get_extra_info("ssl_object") is None
            or self.capped_length(headers, limit) is None
        ):
            return None
        signed = self.placement.verify_head(config, (method, route), dict(headers))
        if signed is None:
            return None
        caller, digest = signed
        if reporting and self.cloud_reports_reading >= CLOUD_REPORT_SLOTS:
            return caller, None
        self.cloud_reports_reading += reporting
        try:
            body = await self.read_capped_body(reader, headers, limit)
        finally:
            self.cloud_reports_reading -= reporting
        if body is None or hashlib.sha256(body).hexdigest() != digest:
            return None
        return caller, body

    async def answer_exec_registry(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, bytes],
    ) -> None:
        """Serve the registry only on an opted-in primary, using the session transport checks."""
        peer_address, head = context
        config = self.placement.config()
        if config is None or config.role != gate_placement.PRIMARY or not self.remote_sessions_on():
            await self.respond(writer, NOT_FOUND, "Not Found", gate_exec_registry.NOT_FOUND)
            return
        method, path, headers = request
        if not await self.precheck_session(writer, headers, peer_address):
            return
        if path == gate_exec_registry.RELAY_PATH:
            # parse_head strips queries from dispatch paths. Only this route needs the ticket.
            ticket = head.split(b" ", 2)[1].partition(b"?")[2].decode("latin-1")
            await self.exec_registry.upgrade(reader, writer, request, ticket)
            return
        body = (
            await self.read_capped_body(reader, headers, gate_exec_registry.BODY_LIMIT)
            if method == POST
            else None
        )
        await self.exec_registry.dispatch(writer, request, body)

    async def answer_cloud_route(  # noqa: PLR0911
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        peer_address: str,
    ) -> bool:
        """`POST /ragon/v1/cloud/report` (the primary) and `POST /ragon/v1/cloud/job` (a secondary).

        A node takes no new job: a primary that still asks is told why (409). The primary takes the
        reports of the tasks nodes held before.

        Node calls only: cloud on, the right role, TLS, and the caller's signature must hold (a
        secondary accepts only its primary, the primary only its registered secondaries). The
        signature is checked before the body is read. Any other state answers 404 as if the route
        did not exist.
        """
        method, path, headers = request
        route = path.split("?", 1)[0]
        if route not in (gate_cloud.REPORT_PATH, gate_cloud.JOB_PATH):
            return False
        reporting = route == gate_cloud.REPORT_PATH
        config = self.placement.config()
        role = gate_placement.PRIMARY if reporting else gate_placement.SECONDARY
        if config is None or config.role != role or not self.cloud.enabled():
            await self.respond(
                writer,
                NOT_FOUND,
                "Not Found",
                {"error": {"message": "Not found.", "code": "not_found"}},
            )
            return True
        if method != POST:
            await self.respond_empty(
                writer, (METHOD_NOT_ALLOWED, "Method Not Allowed"), [("Allow", POST)]
            )
            return True
        call = await self.read_signed_body(reader, writer, (method, route, headers), config)
        if call is None:
            self.log(f"cloud node call refused from {peer_address}")
            await self.respond(
                writer,
                UNAUTHORIZED,
                "Unauthorized",
                gate_auth.INVALID_BODY,
                [("WWW-Authenticate", gate_auth.BEARER_REALM)],
            )
            await self.discard_refused_call(reader)
            return True
        caller, body = call
        if body is None:
            await self.respond(
                writer,
                gate_placement.HTTP_UNAVAILABLE,
                "Service Unavailable",
                {"error": {"message": "Try again later.", "code": "unavailable"}},
            )
            await self.drain_refused_body(reader, gate_cloud.REPORT_BODY_LIMIT)
            return True
        if reporting:
            status, document = self.cloud.report_call(caller, body)
            await self.respond(
                writer, status, "OK" if status == HTTP_OK_FLOOR else "Error", document
            )
            return True
        self.log(f"cloud job from {caller} refused: agent work runs on the primary")
        await self.respond(
            writer, gate_placement.HTTP_CONFLICT, "Conflict", gate_cloud.node_refused(caller)
        )
        return True

    @classmethod
    def is_account_route(cls, path: str) -> bool:
        """True for a path the accounts service answers (`ACCOUNT_PATHS`, `ACCOUNT_PREFIXES`)."""
        route = path.split("?", 1)[0].rstrip("/") or "/"
        return route in ACCOUNT_PATHS or any(
            route == prefix or route.startswith(prefix + "/") for prefix in ACCOUNT_PREFIXES
        )

    def is_device_route(self, method: str, path: str) -> bool:
        """True for one of the device sign-in's own requests (`ACCOUNT_DEVICE_ROUTES`).

        Never on a secondary: the code's exchange is bound to the primary's own issuer, so a
        sign-in started there could not finish.
        """
        if (method, path.split("?", 1)[0]) not in ACCOUNT_DEVICE_ROUTES:
            return False
        node = self.read_json(Path(self.state_dir) / NODE_FILE) or {}
        return node.get("secondary") is not True

    @classmethod
    def on_this_machine(cls, writer: asyncio.StreamWriter, peer: str) -> bool:
        """True for a caller on the node: a loopback peer, or one from the address it reached.

        A launcher on the node may reach the gate by the node's own LAN address; TCP lets no other
        machine send from that address.
        """
        own = writer.get_extra_info("sockname")
        own_address = str(own[0]) if own else ""
        return cls.is_loopback(peer) or (bool(peer) and peer == own_address)

    @classmethod
    def head_headers(cls, head: bytes) -> list[tuple[bytes, bytes]]:
        """The head's header lines as the accounts service reads them: (lower-case name, line).

        The service breaks lines at a bare CR or LF too and stops at a line that is no header,
        so every reader and writer of the gate's marks splits the same way.
        """
        lines = HEAD_LINE_BREAK.split(head)[1:]
        return [
            (line.partition(b":")[0].lower(), line) for line in lines if HEADER_LINE.match(line)
        ]

    @classmethod
    def relayed_names(cls, head: bytes) -> list[str]:
        """The browsers a relay on the node names (`X-Ragon-Peer`)."""
        lines = (line.partition(b":") for line in HEAD_LINE_BREAK.split(head)[1:])
        return [
            value.strip().decode("latin-1")
            for name, _, value in lines
            if name.strip().lower() == RELAY_HEADER
        ]

    @classmethod
    def relayed_local(cls, head: bytes) -> bool:
        """False when a relay on the node names a browser that is not on it (`X-Ragon-Peer`).

        `ragon web` passes a phone's account requests on from loopback; without this the phone would
        count as a caller on the node. A request with no such header is a direct caller.
        """
        return all(cls.is_loopback(address) for address in cls.relayed_names(head))

    @classmethod
    def source_of(cls, head: bytes, on_machine: bool, peer: str) -> str:
        """The address to count a request against: a relay on the node names its browser.

        No address, or text that cannot go in a header, is `unknown`.
        """
        if on_machine:
            peer = (cls.relayed_names(head) or [peer])[-1]
        return peer if peer and peer.isascii() else UNKNOWN_SOURCE

    @classmethod
    def mark_local(
        cls,
        head: bytes,
        local: bool,
        site_peer: str | None = None,
        source: str | None = None,
        *,
        interface: str | None = None,
    ) -> bytes:
        """Replaces the gate's own headers: any copy the client sent goes.

        `X-Ragon-Local` for a loopback peer, else always `X-Ragon-Source`. The relay's header
        goes too: the gate has read it. The gate's marks come first, and only header lines are
        kept: a client can neither smuggle a mark nor hide the gate's.
        """
        dropped = (
            LOCAL_HEADER,
            SOURCE_HEADER,
            RELAY_HEADER,
            b"x-ragon-site-peer",
            b"x-ragon-interface",
        )
        kept = [line for name, line in cls.head_headers(head) if name not in dropped]
        stamps = []
        if interface is not None:
            stamps.append(b"X-Ragon-Interface: " + interface.encode("ascii", "replace"))
        if site_peer:
            stamps.append(b"X-Ragon-Site-Peer: " + site_peer.encode("ascii"))
        if local:
            stamps.append(b"X-Ragon-Local: 1")
        else:
            named = (source or UNKNOWN_SOURCE).encode("ascii", "replace")
            stamps.append(b"X-Ragon-Source: " + named)
        request_line = HEAD_LINE_BREAK.split(head)[0]
        return b"\r\n".join([request_line, *stamps, *kept, b"", b""])

    async def forward_account(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, bytes],
        framing: tuple[str, int],
    ) -> None:
        """Streams one request to the accounts service and its answer back.

        No engine key, no adapter rule and no usage tap: the request and its credentials go to the
        accounts service as the client sent them, one request per connection.

        Args:
            reader: The client.
            writer: The client.
            request: Its method and head.
            framing: `framing()`'s answer.
        """
        method, head = request
        try:
            accounts_reader, accounts_writer = await asyncio.wait_for(
                asyncio.open_connection(*self.accounts), UPSTREAM_CONNECT_TIMEOUT_S
            )
        except (TimeoutError, OSError):
            await self.respond_accounts_unreachable(writer, method)
            return
        tasks: list[asyncio.Task] = []
        try:
            accounts_writer.write(self.rewrite_head(head))
            await accounts_writer.drain()

            async def client_side() -> None:
                await self.copy_body(reader, framing, accounts_writer)
                await self.watch_client(reader)

            tasks = [
                asyncio.ensure_future(client_side()),
                asyncio.ensure_future(self.pipe_response(accounts_reader, writer)),
            ]
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        finally:
            await self.close_connection(tasks, (accounts_writer,))

    async def respond_accounts_unreachable(self, writer: asyncio.StreamWriter, method: str) -> None:
        """Answers an auth route when the accounts service cannot be reached (503)."""
        await self.respond(
            writer,
            503,
            "Service Unavailable",
            {
                "error": {
                    "message": "authentication server unreachable",
                    "type": "service_unavailable",
                    "code": "accounts_unavailable",
                    "param": None,
                }
            },
            [("Retry-After", "5")],
            head_only=method == METHOD_HEAD,
        )

    @classmethod
    def log_usage(cls, tap: dict[str, Any] | None) -> None:
        """Logs a tagged request's `usage_line`, once its connection is closed; nothing without a tap."""
        if tap is not None:
            cls.log(cls.usage_line(tap))

    @staticmethod
    async def close_connection(
        tasks: list[asyncio.Task], ends: tuple[asyncio.StreamWriter | None, ...]
    ) -> None:
        """Cancels the copy tasks and closes both ends of a connection."""
        for task in tasks:
            task.cancel()
        for task in tasks:
            with contextlib.suppress(BaseException):
                await task
        for end in ends:
            if end is None:
                continue
            with contextlib.suppress(OSError, RuntimeError):
                end.close()

    async def adapter_request(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, bytes],
        framing: tuple[str, int],
    ) -> tuple[bytes, bytes | None, tuple[bytes, bytes] | None] | None:
        """Applies the adapter rules (`model_gate_adapters.py`) to a request the gate lets through.

        Args:
            reader: The client.
            writer: The client, for an answer the gate gives itself.
            request: Its method, path and head.
            framing: `framing()`'s answer.

        Returns:
            The head to send, the body to send in place of the client's (None to stream the
            client's), and the (engine id, client id) to swap back in the answer; None when the
            gate answered the request itself.
        """
        method, path, head = request
        if await self.refuse_route(reader, writer, (method, path), framing):
            return None
        listing = self.adapters.listing()
        # `/v1/responses` bodies are read for the loop guard (`model_gate_guard.py`) even without
        # adapters; every other request without adapters streams through as before.
        guarded = GateGuard.applies(method, path)
        compat = method == POST and path.split("?", 1)[0] in gate_compat.SANITIZED_PATHS
        route = path.split("?", 1)[0]
        if method in READ_METHODS and (
            route == gate_adapters.MODELS_PATH or route.startswith(gate_adapters.MODELS_PATH + "/")
        ):
            target = head.split(b" ", 2)[1].decode("latin-1")
            if await self.respond_models(writer, (method, target), listing):
                return None
        if method == POST and path in METERED_PATHS:
            KEY_METER.set(self.key_meter(path, None))  # until its body is read, if it is
        for_node = self.nodes is not None and self.nodes.takes(method, path, framing)
        if listing is None and not guarded and not compat:
            return self.rewrite_head(head), None, None
        key = self.adapters.key() if listing is not None else None
        if (
            method != POST
            or path not in gate_adapters.GENERATION_PATHS
            or not (for_node or self.body_is_read(listing, framing) or self.counts_chunked(framing))
        ):
            return self.rewrite_head(head, key), None, None
        refusal, sent, replacement = await self.read_and_rewrite(
            reader, framing, listing, guarded=guarded, path=path
        )
        if refusal is not None:
            await self.respond(writer, refusal[0], "Refused", refusal[1])
            return None
        meter = self.key_meter(path, sent)
        KEY_METER.set(meter)
        sent = sent if meter is None else meter.body
        return self.rewrite_head(head, key, len(sent)), sent, replacement

    async def refuse_route(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str],
        framing: tuple[str, int],
    ) -> bool:
        """Refuses a path that is the gate's own to call, or that the public port does not serve.

        So is one that can be read as two routes and, where the gate adds the engine's key, a
        route that prints it.

        Args:
            reader: The client.
            writer: The client, for the answer.
            request: Its method and path.
            framing: `framing()`'s answer.

        Returns:
            bool: True when the request was answered here.
        """
        method, path = request
        if self.ambiguous(path):
            status, reason = HTTP_BAD_REQUEST, "Bad Request"
            body = GateAdapters.refusal(
                HTTP_BAD_REQUEST, "ambiguous_path", "This path can be read as more than one route."
            )[1]
        elif path.rstrip("/") in ENGINE_SETTINGS_PATHS and self.adapters.listing() is not None:
            status, reason = FORBIDDEN, "Forbidden"
            body = GateAdapters.refusal(
                FORBIDDEN, "engine_settings_refused", "The engine's settings hold its key."
            )[1]
        elif path in gate_adapters.REFUSED_PATHS:
            self.log(f"refused {method} {path}: only the gate loads adapters")
            status, reason = FORBIDDEN, "Forbidden"
            body = GateAdapters.refusal(
                FORBIDDEN,
                "adapter_loading_refused",
                "Adapters are loaded by the node's model gate only.",
            )[1]
        else:
            if path.startswith("/v1/"):
                known = path in ENGINE_PATHS or path.startswith(gate_adapters.MODELS_PATH + "/")
            else:
                known = (path.rstrip("/") or path) in ENGINE_ROUTES
            if known:
                return False
            status, reason, body = HTTP_NOT_FOUND, "Not Found", GateCompat.unknown_url(path)
        if framing[0] in (FRAMING_LENGTH, FRAMING_CHUNKED):
            # Unread request bytes make Windows reset the socket and drop the 403 (WinError 10053).
            await self.drain_refused_body(reader, REFUSED_BODY_DRAIN_BYTES)
        await self.respond(writer, status, reason, body)
        return True

    async def respond_models(
        self,
        writer: asyncio.StreamWriter,
        request: tuple[str, str],
        listing: dict[str, object] | None,
    ) -> bool:
        """Answer from the gate's model catalog, or leave unlisted detail paths to the engine."""
        method, target = request
        route = target.partition("?")[0]
        detail = route != gate_adapters.MODELS_PATH
        model = urllib.parse.unquote(route.removeprefix(gate_adapters.MODELS_PATH + "/"))
        if (
            detail
            and model not in gate_compat.ALIASES
            and (
                listing is None
                or not isinstance(self.adapters.check({"model": model}, listing), str)
            )
        ):
            return False
        status, body = await self.adapters.engine_call("GET", gate_adapters.MODELS_PATH, None)
        if status != HTTP_OK_FLOOR:
            if detail:
                return False
            await self.respond_bad_gateway(writer, method)
            return True
        record = GateAdapters.read_model_record(body)
        has_model_list = isinstance(record.get("data"), list)
        if listing is not None:
            record = (
                GateAdapters.list_adapters(record, listing)
                if has_model_list
                else {"object": "list", "data": []}
            )
        catalog = GateCompat.models(record, route if detail else target)
        if detail:
            entry = next(
                (
                    row
                    for row in catalog.get("data") or []
                    if isinstance(row, dict) and row.get("id") == model
                ),
                None,
            )
            if entry is None:
                return False
            catalog = entry
        elif has_model_list:
            catalog["ragon_node_status"] = await self.benchmark_node_status()
        await self.respond(
            writer,
            HTTP_OK_FLOOR,
            "OK",
            catalog,
            self.model_identity_header(),
            head_only=method == METHOD_HEAD,
        )
        return True

    async def model_is_served(self) -> bool:
        """Whether the engine lists at least one model now (the placement's model check)."""
        return bool(await self.served_ids())

    async def served_ids(self) -> list[str]:
        """The ids the engine serves, kept for a few seconds; empty when it does not answer."""
        if self.ids_at and time.monotonic() - self.ids_at < IDS_TTL_S:
            return self.ids
        return await self.ask_ids() or []

    async def ask_ids(self) -> list[str] | None:
        """Asks the engine for its ids and keeps them; None when it gives no list of models."""
        now = time.monotonic()
        status, body = await self.adapters.engine_call("GET", gate_adapters.MODELS_PATH, None)
        if status != HTTP_OK_FLOOR:
            return None
        try:
            self.listed = json.loads(body)
            self.ids = GateCompat.served_ids(self.listed)
        except ValueError:
            return None
        self.ids_at = now
        return self.ids or None

    async def ids_afresh(self) -> list[str] | None:
        """The engine's ids for a name the kept ones lack; None when it did not answer (#4932).

        The kept list may be older than the name, and an engine that does not answer proves
        nothing: a 404 needs this list. It is always the answer to a question asked after the
        request came in, since the engine may have loaded the name just before that. Requests that
        wait together share one question, and two questions are `ASK_AGAIN_S` apart, so wrong names
        cannot flood the engine.
        """
        came = time.monotonic()
        async with self.afresh_lock:
            asked, ids = self.afresh
            if asked > came:
                return ids
            # Those who come during this wait share the question that follows it.
            await asyncio.sleep(max(0.0, self.afresh_next - time.monotonic()))
            asked = time.monotonic()
            self.afresh_next = asked + ASK_AGAIN_S  # Also when the caller goes away meanwhile.
            ids = await self.ask_ids()
            self.afresh = (asked, ids)
            return ids

    async def unserved(self, model: str) -> tuple[int, dict[str, Any]] | None:
        """The refusal of an adapter's name while no adapters are served (#1706), or None."""
        if GateAdapters.unserved(model, await self.served_ids()) is None:
            return None
        return GateAdapters.unserved(model, await self.ids_afresh())

    async def resolve_model(
        self, body: bytes, listing: dict[str, object] | None
    ) -> tuple[tuple[int, dict[str, Any]] | None, bytes]:
        """Maps an alias to the served id, and refuses an unknown model (404 `model_not_found`).

        With no adapters served (`listing` None) an adapter's name is refused too (#1706).
        """
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return None, body
        model = record.get("model") if isinstance(record, dict) else None
        adapter = isinstance(model, str) and any(sep in model for sep in ("+", ":"))
        if not isinstance(model, str) or (adapter and listing is not None):
            return None, body  # An adapter: the adapter rules decide.
        if adapter:
            return await self.unserved(model), body
        ids = await self.served_ids()
        target = GateCompat.alias_target(model, ids)
        if target is not None:
            record["model"] = target
            return None, json.dumps(record).encode("utf-8")
        # A failed question refuses nothing: the engine decides, as while no list is known.
        if GateCompat.unknown(model, ids) and GateCompat.unknown(
            model, await self.ids_afresh() or []
        ):
            return (HTTP_NOT_FOUND, GateCompat.unknown_model(model)), body
        return None, body

    def counts_chunked(self, framing: tuple[str, int]) -> bool:
        """Whether a chunked body is read all the same, to count what its caller uses."""
        return framing[0] == gate_adapters.FRAMING_CHUNKED and self.counts_caller()

    @classmethod
    def body_is_read(cls, listing: dict[str, object] | None, framing: tuple[str, int]) -> bool:
        """Whether the gate reads a generation request's body whole before sending it on.

        With adapters, always (`model_gate_adapters.py`). Without, only for the loop guard and only
        a body that is whole and within the limit: a chunked or larger one streams through as before.

        Args:
            listing: The adapters served, or None.
            framing: `framing()`'s answer.

        Returns:
            bool: True to read it.
        """
        return listing is not None or (
            framing[0] == gate_adapters.FRAMING_LENGTH and framing[1] <= BODY_LIMIT
        )

    async def read_and_rewrite(
        self,
        reader: asyncio.StreamReader,
        framing: tuple[str, int],
        listing: dict[str, object] | None,
        *,
        guarded: bool,
        path: str = "",
    ) -> tuple[tuple[int, dict[str, Any]] | None, bytes, tuple[bytes, bytes] | None]:
        """Reads a generation request's body and applies the loop guard's and the adapters' rules.

        Args:
            reader: The client.
            framing: `framing()`'s answer.
            listing: The adapters served, or None.
            path: The request's path.
            guarded: Whether the loop guard's rules apply (`ModelGateGuard.applies`).

        Returns:
            tuple: A refusal (status and body) or None; the body to send; the (engine id, client id)
            to swap back in the answer, or None.
        """
        request_body = await GateAdapters.read_body(reader, framing, BODY_LIMIT)
        if request_body is None:
            return (
                GateAdapters.refusal(
                    TOO_LARGE, "request_too_large", "The request is larger than the gate reads."
                ),
                b"",
                None,
            )
        if guarded:
            request_body, note = GateGuard.rewrite(request_body)
            if note:
                self.log(note)
        request_body = await self.openai_body(path, request_body)
        request_body, note = GateCompat.sanitize(path, request_body)
        if note:
            self.log(note)
        refusal, request_body = await self.resolve_model(request_body, listing)
        if refusal is not None:
            return refusal, b"", None
        if listing is None:
            return None, request_body, None
        return await self.adapters.rewrite(request_body, listing)

    @classmethod
    def log(cls, line: str) -> None:
        """One line to the container's log."""
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        print(  # noqa: T201 - the container's log on stderr
            f"{stamp} model gate: {line}", file=sys.stderr, flush=True
        )

    def probe_answer(self, state: dict[str, Any]) -> dict[str, Any]:
        """The probe's answer: the state, and while TLS is on the plain-HTTP counts per day."""
        if self.tls_context is None:
            return state
        answer = {**state, "tls": True, "plain_http": dict(self.plain_counts)}
        if self.tls_dir and GateTls.staged_validity(self.tls_dir) == gate_tls.TLS_EXPIRED:
            answer["certificate_expired"] = True
        return answer

    def _load_tls(self) -> None:
        if not self.tls_dir:
            return
        context = GateTls.server_context(self.tls_dir)
        if context is not None:
            self.tls_context = context
            with contextlib.suppress(OSError):
                self.ca_pem = (Path(self.tls_dir) / gate_tls.CA_CERT).read_bytes()

    @staticmethod
    def _boot_receipt_matches(marker: Path, boot_id: bytes | None) -> bool:
        with contextlib.suppress(OSError):
            return bool(boot_id) and marker.read_bytes() == boot_id
        return False

    async def _wait_for_certificate_check(self) -> bool:
        marker = Path(self.state_dir) / CERTIFICATE_BOOT_FILE
        if not marker.is_file():
            return False
        clock = asyncio.get_running_loop().time
        valid = (
            self.tls_context is not None
            and GateTls.staged_validity(self.tls_dir) == gate_tls.TLS_VALID
        )
        deadline = clock() + (VALID_CERTIFICATE_CHECK_WAIT_S if valid else CERTIFICATE_CHECK_WAIT_S)
        boot_id = None
        with contextlib.suppress(OSError):
            boot_id = BOOT_ID_PATH.read_bytes()
        while not self._boot_receipt_matches(marker, boot_id):
            remaining = deadline - clock()
            if remaining <= 0:
                return True
            await asyncio.sleep(min(CERTIFICATE_CHECK_POLL_S, remaining))
        return False

    def _warn_about_staged_certificate(self, missed: bool) -> None:
        expired = (
            self.tls_context is not None
            and GateTls.staged_validity(self.tls_dir) == gate_tls.TLS_EXPIRED
        )
        if missed or expired:
            details = ["Warning."]
            if missed:
                details.append("The daily certificate check did not finish before the gate opened.")
            if expired:
                details.append(CERTIFICATE_EXPIRED)
            details.append("Run ragon-admin certificates renew as the node user.")
            self.log(" ".join(details))

    async def start(self) -> int:
        """Starts serving: HTTPS beside plain HTTP with a TLS context, plain HTTP without one.

        Every port is taken before anything else starts: this one, Docker's gateways and the report's.

        Returns:
            int: The port served on (useful when `listen` asked for port 0).

        Raises:
            PortTakenError: Another program holds one of them; none is kept.
        """
        missed = await self._wait_for_certificate_check()
        if (Path(self.state_dir) / CERTIFICATE_BOOT_FILE).is_file():
            self._load_tls()
        self._warn_about_staged_certificate(missed)
        with port_claim.PortClaim.named(self.listen[1]):
            if self.tls_context is not None:
                listener = await GateListener.open(
                    self.listen, self.handle, self.tls_context, HEAD_LIMIT
                )
                self.server = listener
                port = int(listener.sockets[0].getsockname()[1])
            else:
                server = await asyncio.start_server(
                    self.handle,
                    self.listen[0],
                    self.listen[1],
                    limit=HEAD_LIMIT,
                    reuse_address=True,
                )
                self.server = server
                port = int(server.sockets[0].getsockname()[1])
        bridges: dict[str, asyncio.AbstractServer] = {}
        try:
            if self.local_only:
                await GateDoor.follow(bridges, port, self.handle, self.open_bridge, self.log)
            if self.report is not None:
                await self.report.follow()
        except port_claim.PortTakenError:
            for held in (*bridges.values(), self.server):
                held.close()
            raise
        await self.start_door(port)
        if self.local_only:
            self.following = asyncio.create_task(
                GateDoor.follow_docker(bridges, port, self.handle, self.open_bridge, self.log)
            )
        return port

    async def open_bridge(
        self, address: tuple[str, int], network: str, handler: "Handler"
    ) -> asyncio.AbstractServer:
        """Serves the closed port at one of Docker's gateways; HTTPS there is the forge's alone.

        Which gateway is the forge's is read at each handshake: the forge names it when it starts.

        Args:
            address: The gateway and the port.
            network: The gateway's network; other callers are closed.
            handler: Gets the connections.

        Raises:
            OSError: While the address is not there.
        """
        if self.tls_context is None:
            return await asyncio.start_server(handler, *address, limit=HEAD_LIMIT)
        record = Path(self.state_dir) / gate_door.FORGE_FILE

        def admits(peer: str, tls: bool) -> bool:
            if not GateDoor.inside(network, peer):
                return False
            named = (self.read_json(record) or {}) if tls else {}
            return not tls or named.get(gate_door.FORGE_GATEWAY) == address[0]

        return await GateListener.open(address, handler, self.tls_context, HEAD_LIMIT, admits)

    async def start_door(self, port: int) -> None:
        """Listens for the primary's door; a gate that cannot still serves its own port."""
        path = GateDoor.socket_path(self.state_dir, port)
        if not hasattr(asyncio, "start_unix_server") or not path.parent.is_dir():
            return
        try:
            self.door = await GateDoor.serve(path, self.handle, HEAD_LIMIT)
        except OSError as error:
            self.log(f"the door cannot reach this gate: {error}")

    async def serve(self) -> None:
        """Serves until cancelled."""
        port = await self.start()
        # Not "ready" or "listening on": the model loading monitor reads those words as the engine's.
        self.log(
            f"on {self.listen[0]}:{port} in front of {self.upstream[0]}:{self.upstream[1]}, "
            f"state in {self.state_dir}, "
            + ("HTTPS and plain HTTP" if self.tls_context is not None else "plain HTTP only")
        )
        server = self.server
        assert server is not None
        reporting = asyncio.create_task(self.report.run()) if self.report is not None else None
        watching = asyncio.create_task(self.nodes.watch()) if self.nodes is not None else None
        cloud_reports = asyncio.create_task(self.follow_cloud_reports())
        try:
            async with server:
                await server.serve_forever()
        finally:
            cloud_reports.cancel()
            if reporting is not None:
                reporting.cancel()
            if watching is not None:
                watching.cancel()
                self.nodes.close()
            if self.key_usage is not None:
                await self.key_usage.close()
            if self.usage_rows is not None:
                await self.usage_rows.close()


def _address(text: str) -> tuple[str, int]:
    host, _, port = text.rpartition(":")
    return host.strip("[]") or "0.0.0.0", int(port)


def main(argv: list[str] | None = None) -> int:
    """Runs the gate: `--listen 0.0.0.0:8000 --upstream 127.0.0.1:18000 --state /ragon-gate`."""
    parser = argparse.ArgumentParser(description="Ragon's model gate")
    parser.add_argument("--listen", required=True, help="The address to listen on")
    parser.add_argument("--upstream", required=True, help="The upstream model server address")
    parser.add_argument("--state", required=True, help="The directory that holds the gate state")
    # The node's certificate; `<state>/tls`, staged there by `ModelGate.start`, unless named.
    parser.add_argument(
        "--tls", help="The directory with server.pem, server.key and ca.pem (default: <state>/tls)"
    )
    parser.add_argument(
        "--local-only",
        action="store_true",
        help="Also listen on Docker's gateways; --listen is then loopback",
    )
    parser.add_argument(
        "--base-only",
        action="store_true",
        help="The engine has no adapters; an adapter list in --state is not read",
    )
    parser.add_argument(
        "--adapter-list",
        help="This gate's adapter list in --state (default: the one all gates shared before)",
    )
    parser.add_argument("--link", help="The address of the port that only the primary may ask")
    parser.add_argument("--cluster-tls", help="The directory of this node's cluster certificate")
    args = parser.parse_args(argv)
    service = ModelGateService(
        _address(args.listen),
        _address(args.upstream),
        args.state,
        tls_dir=args.tls or str(Path(args.state) / gate_tls.STAGED_DIR),
    )
    service.local_only = args.local_only
    if args.adapter_list:
        service.adapters.list_file = args.adapter_list
    if args.base_only:
        service.adapters.base_only = True
    service.cluster_dir = Path(args.cluster_tls) if args.cluster_tls else None
    if args.link and args.cluster_tls:
        # The node's report to its primary (FRONTDOOR R35, R66), copied beside this file too. It is
        # loaded here because it needs `dreamference.node`, which imports this module's package.
        try:
            gate_report = importlib.import_module("dreamference.vllm_server.model_gate_report")
            gate_nodes = importlib.import_module("dreamference.vllm_server.model_gate_nodes")
        except ImportError:
            gate_report = importlib.import_module("model_gate_report")
            gate_nodes = importlib.import_module("model_gate_nodes")
        service.report = gate_report.ModelGateReport(
            service, _address(args.link), Path(args.cluster_tls)
        )
        service.nodes = gate_nodes.ModelGateNodes(service, service.report, Path(args.cluster_tls))
    try:
        with contextlib.suppress(KeyboardInterrupt):
            asyncio.run(service.serve())
    except port_claim.PortTakenError as error:
        service.log(f"not started: {error}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
