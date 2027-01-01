"""The Admin mode runner: `ragon-admin admin-exec`, one catalogue action in, one result out.

It reads one request as JSON on standard input, checks it against the wheel's own copy of the
catalogue, builds the parser's own Namespace for the action (never an argument string, never a
shell), runs the matching `ragon-admin` function with its printed lines captured, and writes one
result envelope as JSON (specs/DREAMFERENCE_RAGON_ADMIN_UI.md section 4).

The wire shape, kept in one place so the page's translation table can take it over in one step:
`{"action": str, "inputs": {...}}` in; `{"ok", "summary", "fields", "log", "once"}` out, with
`"refused"` (the catalogue or the air-gap rule said no) or `"greyed"` (this platform or build
cannot do it yet, with `"reason"`) added when it did not run.
"""

from __future__ import annotations

import argparse
import contextlib
import contextvars
import http.client
import io
import json
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, ClassVar, Final, TextIO, TypeGuard

from dreamference.admin import catalogue
from dreamference.admin.accounts import ACT_DEMOTE, AdminAccounts
from dreamference.admin.backups import AdminBackups
from dreamference.admin.catalogue import AdminRefusalError
from dreamference.admin.enterprise import AdminEnterprise
from dreamference.admin.jobs import (
    FINAL_STATES,
    JOB_ID,
    NODE_ID,
    OPEN_STATES,
    ROLLBACK,
    STATE_CANCELLED,
    STATE_RUNNING,
    AdminJobs,
)
from dreamference.admin.local_reads import (
    AUDIT_SEARCH,
    PLACEMENT_SET,
    STORAGE_CLEAN,
    STORAGE_USAGE,
    AdminLocalReads,
)
from dreamference.admin.unread_list_error import UnreadListError
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import SWITCHES, LabsRegistry
from dreamference.config.removed_runners import REMOVED_RUNNERS, RemovedRunners

# English source of every sentence the page shows; the keys are what A3's table will take over.
TEXT: Final[dict[str, str]] = {
    "bad_request": "The request is not one JSON object with an action.",
    "intent_changed": "This request id was already used for different inputs.",
    "outcome_unknown": (
        "This request was already sent and has no answer yet. Retry with the same request id; if "
        "it keeps saying this, check the current state before sending it under a new one."
    ),
    "too_large": "The request is too large.",
    "airgapped": "This node is air-gapped.",
    "planned": "Comes with the {spec} work; not in this build yet.",
    "not_wired": "This node's runner does not carry this action yet.",
    "platform": "This node runs {platform}; this action needs Linux for now.",
    "failed": "The action failed.",
    "exited": "The action ended with exit code {code}.",
    "done": "Done.",
    "secret_output": "This action prints a secret; it comes with the one-time result work.",
    "argv_secret": "`{field}` would reach the engine's argument list; it comes with a safer hand-over.",
    "no_folder": "The folder picked for `{field}` is no longer on this node.",
    "no_list": "`{field}` has no list this node can check it against yet.",
    "unread_list": "This node could not read its list `{field}`.",
    "not_choice": "`{field}` is not one of the choices.",
    "unplaceable": "`{field}` cannot be placed on this command.",
    "unknown_action": "This node does not know that action. Update it to use this page.",
    "not_long": "This action does not run as a job.",
    "root_unavailable": "This action needs the root helper ticket path.",
    "wrong_node": "This node is not the requested target.",
    "busy_now": "Another changing action is starting on this node right now. Try again in a moment.",
    "busy": "{admin} is running {action} on this node since {since}.",
    "busy_unreadable": "Could not read the running job store on this node.",
    "no_job": "No such job on this node.",
    "no_source": "This node was installed without the source tree.",
    "unowned_job": "Only the admin who requested this job may download its bundle.",
    "no_bundle": "This job has no downloadable support bundle.",
    "bundle_not_ready": "The support bundle job has not finished yet.",
    "bundle_failed": "Support bundle collection or redaction failed.",
    "airgap_env_override": "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.",
    "airgap_repo_override": "Air-gap stays on: a stricter configuration file holds this node air-gapped.",
    "airgap_sealed_override": "Air-gap stays on: an active session seal holds this node air-gapped.",
    "airgap_resolver_unavailable": "Air-gap stays on: the canonical ragon air-gap reader could not confirm the change.",
    "airgap_unwritable": "Could not update the node air-gap configuration file.",
    "airgap_mismatch": "Air-gap change could not be verified on this node.",
    "cert_lifecycle_unavailable": (
        "Certificate renewal and revocation are unavailable pending authoritative provider"
        " enforcement."
    ),
    "read_only_worker": "The warm read-only worker refuses state-changing or job operations.",
}

READ_WORKER_GREETING: Final[str] = '{"ready":true,"mode":"read-only"}\n'
READ_WORKER_RID_KEY: Final[str] = "_rid"
_NEWLINE: Final[str] = "\n"
NON_WARM_READ_ACTIONS: Final[frozenset[str]] = frozenset(
    {"diag.bundle", "audit.egress", "node.fetch", "fleet.run", "main-model.inspect"}
)
PURE_INSTRUCTION_READS: Final[frozenset[str]] = frozenset(
    {"host.root-helper.status", "host.root-helper.install", "host.root-helper.remove"}
)

SECRET_PLACEHOLDER: Final[str] = "<secret>"
ADMIN_FIELD: Final[str] = "admin"
SERVER_START_ACTION: Final[str] = "server.start"
MAX_TCP_PORT: Final[int] = 65535
DASHBOARD: Final[str] = "dashboard.summary"
METRICS_HISTORY: Final[str] = "metrics.history"
FLEET_TAG_SET: Final[str] = "fleet.tag.set"
FLEET_TAG_REMOVE: Final[str] = "fleet.tag.remove"
BACKUP_PREFIX: Final[str] = "backup."
BACKUP_NOW: Final[str] = "backup.now"
ENERGY: Final[str] = "energy.show"
QUIET_HOURS: Final[str] = "quiet-hours.set"
HOST_CHECK: Final[str] = "host.check"
PEER_INFO: Final[str] = "peer.info"
PEER_NIGHT_STATUS: Final[str] = "peer.night-status"
PEER_JOB_LIST: Final[str] = "peer.job-list"
HOST_SETUP: Final[str] = "host.setup"
HOST_HELPER_STATUS: Final[str] = "host.root-helper.status"
HOST_HELPER_INSTALL: Final[str] = "host.root-helper.install"
HOST_HELPER_REMOVE: Final[str] = "host.root-helper.remove"
DIAG_BUNDLE: Final[str] = "diag.bundle"
OUTCOME_DONE: Final[str] = "done"
REFUSED_NO_JOB: Final[str] = "no_job"
_ENERGY_DAYS: Final[dict[str, str]] = {"24h": "1", "7d": "7", "30d": "30"}
LINUX: Final[str] = "linux"
# Refusals given before an action starts: its request key stays free for the retry.
BEFORE_THE_ACTION: Final = ("busy", "busy_now", "busy_unreadable")
WINDOWS: Final[str] = "win32"
NO_ROOT: Final[str] = "none"
READ_RISK: Final[str] = "read"
DANGER_RISK: Final[str] = "danger"
OP_SHOW: Final[str] = "show"
OP_AVAILABILITY: Final[str] = "availability"
OP_CHOICES: Final[str] = "choices"
OP_JOB_START: Final[str] = "job.start"
OP_JOB_RECEIPT: Final[str] = "job.receipt"
OP_JOB_RESERVE: Final[str] = "job.reserve"
OP_JOB_LIST: Final[str] = "job.list"
OP_JOB_STATUS: Final[str] = "job.status"
OP_JOB_CANCEL: Final[str] = "job.cancel"
OP_JOB_LOG: Final[str] = "job.log"
OP_JOB_BUNDLE: Final[str] = "job.bundle"
OP_JOB_INDEX: Final[str] = "job.index"
OP_JOB_CLAIMED: Final[str] = "job.claimed"
OP_JOB_REPAIR: Final[str] = "job.repair"
OP_JOB_UNKNOWN: Final[str] = "job.unknown"
JOB_OPS: Final[frozenset[str]] = frozenset(
    {
        OP_JOB_START,
        OP_JOB_RECEIPT,
        OP_JOB_RESERVE,
        OP_JOB_LIST,
        OP_JOB_STATUS,
        OP_JOB_CANCEL,
        OP_JOB_LOG,
        OP_JOB_BUNDLE,
        OP_JOB_INDEX,
        OP_JOB_REPAIR,
        OP_JOB_CLAIMED,
        OP_JOB_UNKNOWN,
    }
)
STATE_UNKNOWN: Final[str] = "unknown"
NO_SUCH_JOB_TEXT: Final[str] = "no such job"
PLANNED: Final[str] = "planned"
AIRGAP_OFF: Final[str] = "off"
ON: Final[str] = "on"
OFF: Final[str] = "off"
LOW_DISK_SHARE: Final[float] = 0.1
LOW_MEMORY_SHARE: Final[float] = 0.08
KEEP_HISTORY_SECONDS: Final[int] = 30 * 86400
MINUTE_SECONDS: Final[int] = 60
ENGINE_COUNTERS_MAX_AGE: Final[int] = 30  # Two 15-second node-monitor probe intervals.
CHART_BUCKETS: Final[int] = 24
HISTORY_BUCKETS: Final[int] = 120
MONITOR_DB_REL: Final[str] = ".local/share/dreamference/monitor/node/monitor.sqlite"
THERMAL_ZONE_PATH: Final[str] = "/sys/class/thermal/thermal_zone0/temp"
ADMIN_STATE_REL: Final[str] = ".local/share/dreamference/admin"
UPDATE_STATUS_FILE: Final[str] = "update-status.json"
TAGS_STATE_FILE: Final[str] = "admin-fleet-tags.json"
# Where `Fleet.tags_path()` keeps it (AdminJobs.state_dir()); a test pins the two together.
FLEET_TAGS_REL: Final[str] = ".local/state/dreamference"
TABLE_SAMPLES: Final[str] = "samples"
TABLE_METRICS: Final[str] = "metrics"
STATE_OK: Final[str] = "ok"
STATE_DOWN: Final[str] = "down"
# The update jobs whose failed answer still says whether a node was changed (`fields.changed`).
UPDATE_JOB_ACTIONS: Final[frozenset[str]] = frozenset(
    {"update.run", "update.roll", "update.rollback"}
)
STATE_FAILED: Final[str] = "failed"
BAD_PROBE_STATES: Final[frozenset[str]] = frozenset({"degraded", "down"})
DAY_SECONDS: Final[int] = 86400
RAW_SAMPLE_SECONDS: Final[int] = 2 * DAY_SECONDS  # node-monitor retains 48 hours of raw samples.
METRIC_COLUMNS: Final[dict[str, tuple[str, ...]]] = {
    "sessions": ("sessions",),
    "speed": ("tokens_per_sec",),
    "memory": ("mem_used_bytes", "mem_total_bytes"),
    "temperature": ("temp_c",),
    "disk": ("disk_used_bytes", "disk_total_bytes"),
    "watts": ("watts",),
}
MAX_REQUEST_BYTES: Final[int] = 1_048_576
MAX_LOG_LINES: Final[int] = 2000
MAX_LOG_LINE: Final[int] = 2000
_ANSI: Final[re.Pattern[str]] = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
_CAMEL: Final[re.Pattern[str]] = re.compile(r"(?<!^)([A-Z])")

# Catalogue field -> the parser attribute, where it is not the field's snake case.
DEST_OVERRIDES: Final[dict[tuple[str, str], str]] = {
    ("node.provision", "nodes"): "hosts",
    ("node.primary", "self"): "primary_self",
    ("node.migrate", "secondary"): "secondaries",
    ("matrix.add-user", "user"): "name",
    ("matrix.push", "on"): "state",
    ("night.pause", "for"): "duration",
    ("gmail.search", "n"): "max_results",
    ("gmail.read", "id"): "message_id",
}

# What a Windows or Mac node cannot do yet: whatever needs the root helper, and these areas.
LINUX_ONLY_PREFIXES: Final[tuple[str, ...]] = (
    "server.",
    "host.",
    "swe-bench.",
    "adapter.",
    "codex.",
    "forge.",
    "signal.",
    "diffusion-model.",
)
LINUX_ONLY_ACTIONS: Final[frozenset[str]] = frozenset({"backup.set", "audit.egress"})
AUDIT_EGRESS: Final[str] = "audit.egress"
# Switches an action always sets: a readable report, and no second question after the password.
ALWAYS_ON: Final[dict[str, tuple[str, ...]]] = {
    AUDIT_EGRESS: ("json",),
    "node.remove": ("yes",),
    "matrix.remove": ("yes",),
    "forge.promote": ("yes",),
}
AUDIT_SURFACE_FIELD: Final[str] = "surface"
COMPAT_FIELD: Final[str] = "compat"
CLAUDE_MODE: Final[str] = "claude"
AUDIT_SURFACES: Final[tuple[str, ...]] = ("tui", "app", "web", COMPAT_FIELD, "docs", "sync")
CODEX_BUILD: Final[str] = "codex.build"
CODEX_TEST: Final[str] = "codex.test"
DESKTOP_BUILD: Final[str] = "desktop.build"
SWE_BENCH_PREFIX: Final[str] = "swe-bench."
SWE_BENCH_STATUS: Final[str] = "swe-bench.status"
_PICKER_ONLY_INPUT: Final[str] = "_picker"
SWE_BENCH_PIN_IMAGES: Final[str] = "swe-bench.pin-images"
SWE_BENCH_RUN: Final[str] = "swe-bench.run"
DEVELOPER_CODEX_ACTIONS: Final[frozenset[str]] = frozenset({AUDIT_EGRESS, CODEX_BUILD, CODEX_TEST})
MAX_PICK_TOKEN_LEN: Final[int] = 256
MIN_PRINTABLE_ASCII: Final[int] = 32
ASCII_DEL: Final[int] = 127
_PICK_FORBIDDEN_CHARS: Final[tuple[str, str]] = ("/", "\\")
_IMAGE_REF_SEPARATORS: Final[tuple[str, str]] = (":", "/")
# The marker of an input chosen from a list: `pick:<list>` or `list:pick:<list>`.
PICK: Final[str] = "pick:"
# Their lists show an ID or a name; the command takes the folder and the host behind it.
INDEX_ACTION: Final[str] = "index"
TRAIN_ACTION: Final[str] = "adapter.train"
# Handlers that print no secret: their jobs keep a log, scrubbed as every other one is. The output of
# any other handler is thrown away, except a backup's.
KEPT_OUTPUT: Final[frozenset[str]] = frozenset({HOST_SETUP})
# Actions whose output is a secret shown once: greyed until a result function of their own hands
# the secret over through `emit_once` (a printed line would reach `log` and `summary`).
SECRET_OUTPUT: Final[frozenset[str]] = frozenset(
    {
        "node.user.invite",
        "node.user.key",
        "node.user.reset",
        "node.service-key.rotate",
        "remote.code",
        "chat.telegram.pair",
        "signal.pair-code",
        "second-step.enrol",
        "second-step.confirm",
        "chat.pair-code",
        "forge.password",
        "admin.key.mint",
        "matrix.add-user",
    }
)
# `noKey` actions whose output holds no secret.
AIRGAP_STATUS: Final[str] = "airgap.status"
AIRGAP_SET: Final[str] = "airgap.set"
SEARXNG_STATUS: Final[str] = "searxng.status"
GOOGLE_STATUS: Final[str] = "google.status"
IMAGES_STATUS: Final[str] = "images.status"
VOICE_STATUS: Final[str] = "voice.status"
DESKTOP_STATUS: Final[str] = "desktop.status"
CERT_LIST: Final[str] = "cert.list"
CERT_RENEW: Final[str] = "cert.renew"
CERT_REVOKE: Final[str] = "cert.revoke"
_CERT_STATE_AVAILABLE: Final[str] = "available"
GROUP_OUTPUT_LIMIT: Final[int] = 16 * 1024
GROUP_COMMANDS: Final[dict[str, tuple[str, ...]]] = {
    "chat.group.allow": ("allow",),
    "chat.group.disallow": ("disallow",),
    "chat.group.list": ("list",),
    "chat.group.member-add": ("members", "add"),
    "chat.group.member-remove": ("members", "remove"),
    "chat.group.member-list": ("members", "list"),
}
_OWNER_ACTOR_ID: Final[str] = "owner"
_CERT_SERVICES: Final[tuple[str, ...]] = (
    "model_gate_ca",
    "model_gate",
    "overlay_ca",
    "remote_control_plane",
    "remote_relay",
)
_CERT_STATES: Final[frozenset[str]] = frozenset({"available", "not_configured", "unavailable"})
_CERT_EVIDENCE: Final[frozenset[str]] = frozenset(
    {"local_trust_anchor", "configured_listener_file", "locally_issued", "last_verified_push"}
)
_CERT_REASONS: Final[frozenset[str]] = frozenset(
    {
        "node_identity_unavailable",
        "remote_access_not_configured",
        "remote_settings_unavailable",
        "remote_node_binding_unverified",
        "control_plane_not_configured",
        "certificate_unverified",
        "certificate_name_unverified",
        "public_certificate_binding_unverified",
    }
)
_HEX_64_RE: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{64}$")
_UTC_ISO_RE: Final[re.Pattern[str]] = re.compile(
    r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?(?:Z|\+00:00)$"
)
_AIRGAP_TIERS: Final[frozenset[str]] = frozenset(
    {"default", "config", "environment", "session", "sealed", "unavailable"}
)
_AUDIT_FILE_RE: Final[re.Pattern[str]] = re.compile(r"^(\d{8}-\d{6})-([a-z]+)\.json$")
_AUDIT_AT_RE: Final[re.Pattern[str]] = re.compile(
    r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:Z|[+-]\d{2}:\d{2})$"
)
_AUDIT_SESSIONS: Final[frozenset[str]] = frozenset(
    {"exec", "tui", "web", "app", "compat", "ide", "docs", "sync"}
)
_AUDIT_VERDICTS: Final[frozenset[str]] = frozenset({"pass", "fail", "unproven"})
_AUDIT_SCAN_LIMIT: Final[int] = 32
_AUDIT_MAX_BYTES: Final[int] = 262_144
_IMAGE_FILE_RE: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{16}\.jpg$")
_IMAGE_COUNT_CAP: Final[int] = 10_000
_SAFE_VERSION_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._+-]{1,64}$")
_MIN_PROC_FIELDS: Final[int] = 2
_LOOPBACK_IPV4: Final[str] = "127.0.0.1"
_SEARX_SUSPENDED: Final[str] = "suspended"
_OVERRIDE_ENV: Final[str] = "environment"
_OVERRIDE_REPO: Final[str] = "repository_config"
_OVERRIDE_SEALED: Final[str] = "sealed"
_OVERRIDE_RESOLVER: Final[str] = "resolver_unavailable"
_OVERRIDE_MESSAGES: Final[dict[str, tuple[str, str]]] = {
    _OVERRIDE_ENV: ("airgap_env_override", "stricter_tier"),
    _OVERRIDE_REPO: ("airgap_repo_override", "stricter_tier"),
    _OVERRIDE_SEALED: ("airgap_sealed_override", "stricter_tier"),
    _OVERRIDE_RESOLVER: ("airgap_resolver_unavailable", _OVERRIDE_RESOLVER),
}
_SIDECAR_SECRET_PREFIXES: Final[tuple[str, ...]] = (
    "searxng.",
    "google.",
    "images.",
    "voice.",
    "airgap.",
    "desktop.",
    "codex.",
    "code.",
    "docs.",
)
NO_SECRET_OUTPUT: Final[frozenset[str]] = frozenset(
    {
        *GROUP_COMMANDS,
        "host.root-helper.install",
        "host.root-helper.remove",
        "admin.key.list",
        "admin.key.revoke",
        "backup.destination",
        "second-step.remove",
        "node.user.second-step.reset",
        AIRGAP_SET,
        "telemetry.export.set",
        "telemetry.export.off",
        CERT_LIST,
        CERT_RENEW,
        CERT_REVOKE,
    }
)
# Secret inputs the command would put into an argument list that is recorded (docker, ps).
ARGV_SECRETS: Final[frozenset[tuple[str, str]]] = frozenset({("server.start", "apiKey")})
SERVER_STATUS: Final[str] = "status"
SERVER_LOGS: Final[str] = "server.logs"
SERVER_EXIT: Final[str] = "die"
SUCCESS_EXIT: Final[str] = "0"
PAGE_GAUGES: Final[re.Pattern[bytes]] = re.compile(
    rb"ragon:(kv_pages_total|kv_pages_free)(?:\{[^}]*\})?\s+([0-9]{1,12})(?:\.0+)?"
)
LABS_LIST: Final[str] = "labs.list"
LABS_SET: Final[str] = "labs.set"
FORGE_STATUS: Final[str] = "forge.status"
FORGE_STORAGE: Final[str] = "forge.storage"
FORGE_ON: Final[str] = "forge.on"
FORGE_OFF: Final[str] = "forge.off"
_FORGE_HOST_LABEL: Final[re.Pattern[str]] = re.compile(
    r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$"
)
_FORGE_REPO_NAME: Final[re.Pattern[str]] = re.compile(
    r"^[A-Za-z0-9._-]{1,64}/[A-Za-z0-9._-]{1,100}$"
)
_FORGE_SAFE_NAME: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._-]{1,128}$")
_FORGE_DUMP_FAILED: Final[str] = "the dump failed"
_FORGE_INCOMPLETE_COPIES: Final[re.Pattern[str]] = re.compile(r"^reached \d+ of \d+ nodes$")
_FORGE_REPO_LIMIT: Final[int] = 200
_FORGE_SENT_LIMIT: Final[int] = 16
_FORGE_SECRET_FILES: Final[tuple[str, ...]] = (
    "owner-password",
    "admin-password",
    "admin-token",
    "mirror-token",
    "record-mirror-token",
    "oauth-client-secret",
)
PLATFORM_NAMES: Final[dict[str, str]] = {"linux": "Linux", "darwin": "macOS", "win32": "Windows"}

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]


class AdminRunner:
    """Checks and runs one Admin mode action on this node."""

    # The once-only values by the name the page shows, and every scalar ever registered: a name
    # used twice shows its last value, yet both stay registered, so neither reaches a log, a
    # summary or a typed result field.
    _once: ClassVar[contextvars.ContextVar[tuple[dict[str, Any], list[object]] | None]] = (
        contextvars.ContextVar("admin_runner_once", default=None)
    )
    _admin: ClassVar[contextvars.ContextVar[dict[str, str] | None]] = contextvars.ContextVar(
        "admin_runner_admin", default=None
    )
    _step_up: ClassVar[contextvars.ContextVar[bool]] = contextvars.ContextVar(
        "admin_runner_step_up", default=False
    )
    _platform: ClassVar[contextvars.ContextVar[str | None]] = contextvars.ContextVar(
        "admin_runner_platform", default=None
    )
    _job_id: ClassVar[contextvars.ContextVar[str | None]] = contextvars.ContextVar(
        "admin_runner_job_id", default=None
    )
    # Set while this context holds the change lock, and around fleet.run's step on its own node.
    _holds_node: ClassVar[contextvars.ContextVar[bool]] = contextvars.ContextVar(
        "admin_runner_holds_node", default=False
    )
    _fleet_step: ClassVar[contextvars.ContextVar[bool]] = contextvars.ContextVar(
        "admin_runner_fleet_step", default=False
    )
    _picker_only: ClassVar[contextvars.ContextVar[bool]] = contextvars.ContextVar(
        "admin_runner_picker_only", default=False
    )

    # Actions with their own result function, added to the built-in ones; the rest go through
    # the parser's Namespace.
    HANDLERS: ClassVar[dict[str, Handler]] = {}
    _cached_parser: ClassVar[tuple[object, argparse.ArgumentParser] | None] = None

    @classmethod
    def handler(cls, action: str) -> Handler | None:
        """The result function of an action that has one of its own."""
        if action in GROUP_COMMANDS:
            return lambda inputs: cls.group_command(action, inputs)
        if action == DASHBOARD:
            return cls.dashboard_summary
        node_report = {
            "endpoints": cls.endpoints_report,
            "node.status": cls.node_status_report,
            "node.id": cls.node_id_report,
            "node.jobs": cls.node_jobs_report,
            "node.logs": cls.node_logs_report,
            "node.power-config.show": cls.node_power_config_show,
            "node.provision": cls.node_provision_report,
            "node.prepare": cls.node_prepare_report,
        }.get(action)
        if node_report is not None:
            return node_report
        return (
            cls.HANDLERS.get(action)
            or {
                SERVER_STATUS: cls.server_status,
                SERVER_LOGS: cls.server_logs,
                **cls._signal_server_handlers(),
                "night.status": cls.night_status,
                "settings.set": cls.settings_write,
                LABS_LIST: cls.labs_list,
                LABS_SET: cls.labs_set,
                FORGE_STATUS: cls.forge_status,
                FORGE_STORAGE: cls.forge_storage,
                FORGE_ON: cls.forge_on,
                FORGE_OFF: cls.forge_off,
                METRICS_HISTORY: cls.metrics_history,
                FLEET_TAG_SET: cls.fleet_tag_set,
                FLEET_TAG_REMOVE: cls.fleet_tag_remove,
                SWE_BENCH_STATUS: cls.swe_bench_status,
                HOST_CHECK: cls.host_check,
                PEER_INFO: cls.peer_info,
                PEER_NIGHT_STATUS: cls.peer_night_status,
                PEER_JOB_LIST: cls.peer_job_list,
                HOST_SETUP: cls.host_setup,
                HOST_HELPER_STATUS: cls.host_root_helper_status,
                HOST_HELPER_INSTALL: cls.host_root_helper_install,
                HOST_HELPER_REMOVE: cls.host_root_helper_remove,
                **cls._update_power_handlers(),
                DIAG_BUNDLE: cls.diag_bundle,
                "node.user.log": cls.node_user_log_report,
                "remote.status": cls.remote_status_report,
                "remote.peers": cls.remote_peers_report,
                "matrix.status": cls.matrix_status_report,
                "night.every.list": cls.night_every_list_report,
                "monitor.status": cls.monitor_status_report,
                "monitor.history": cls.monitor_history_report,
                ENERGY: cls.energy_show,
                QUIET_HOURS: cls.quiet_hours_set,
                AIRGAP_STATUS: cls.airgap_status,
                AIRGAP_SET: cls.airgap_set,
                SEARXNG_STATUS: cls.searxng_status,
                GOOGLE_STATUS: cls.google_status,
                IMAGES_STATUS: cls.images_status,
                VOICE_STATUS: cls.voice_status,
                "swe-bench.report": cls.swe_bench_report,
                "adapter.list": cls.adapter_list_report,
                "gmail.status": cls.gmail_status_report,
                "gmail.search": cls.gmail_search_report,
                "gmail.read": cls.gmail_read_report,
                DESKTOP_STATUS: cls.desktop_status,
                CERT_LIST: cls.cert_list,
            }.get(action)
            or AdminBackups.runner_handlers().get(action)
            or AdminAccounts.runner_handlers().get(action)
            or AdminEnterprise.runner_handlers().get(action)
            or AdminLocalReads.runner_handlers().get(action)
            or cls._cluster_index_handlers().get(action)
            or cls._telemetry_export_handlers().get(action)
            or cls._chat_handlers().get(action)
        )

    @staticmethod
    def audit_rows(inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Read the period on the primary and expose only the six public audit columns."""
        from dreamference.audit.admin_audit import VIA_KEY, AdminAudit

        rows = AdminAudit().search(
            start=inputs["from"],
            end=inputs["to"],
            who=inputs.get("who"),
            action=inputs.get("action"),
            node=inputs.get("node"),
            result=inputs.get("result", "any"),
        )
        return {
            "fields": {
                "rows": [
                    {
                        "when": row["time"],
                        "what": row["action"],
                        "node": row["node"],
                        "who": row.get("key") or row["user"],
                        "result": row["result"].partition(":")[0],
                        "via": "key" if row["via"] == VIA_KEY else row["via"],
                    }
                    for row in rows
                ]
            }
        }

    @classmethod
    def group_command(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs the primary owner's vetted request through the audited chat CLI."""
        import subprocess
        import tempfile

        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        if not cls.current_admin() or not AdminAccounts().owns_primary():
            return cls._refused("Group controls require the primary owner.", refused="ownership")
        args = [CodexBrandedBuilder.executable_path(), "chat", inputs["messenger"], "group"]
        args.extend(GROUP_COMMANDS[action])
        args.extend(inputs[field] for field in ("group", "user") if field in inputs)
        with tempfile.TemporaryFile() as output:
            completed = subprocess.run(
                args,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.DEVNULL,
                timeout=15,
                check=False,
            )
            output.seek(0)
            data = output.read(GROUP_OUTPUT_LIMIT + 1)
        if len(data) > GROUP_OUTPUT_LIMIT:
            return cls._refused("Group list exceeds the display limit.", refused="size")
        text = data.decode("utf-8").strip()
        ok = completed.returncode == 0
        return {
            "ok": ok,
            "summary": text,
            "fields": cls._group_report_fields(action, inputs, text) if ok else {},
        }

    @classmethod
    def night_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Project the node's schedule, waiting tasks, results and available report names."""
        return cls.night_status_report(inputs)

    @staticmethod
    def settings_write(inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Apply validated settings only to this node's user configuration."""
        from dreamference.config.admin_settings import AdminSettings
        from dreamference.config.config_path_resolver import ConfigPathResolver

        result = AdminSettings.set(
            inputs["section"], inputs["values"], ConfigPathResolver.user_path()
        )
        if error := result.get("error"):
            return {"ok": False, "summary": error}
        return result

    @classmethod
    def labs_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`labs.list`: each experimental switch, its state, what it does and how to go back."""
        return {"fields": LabsRegistry.list_switches(ConfigPathResolver.user_path())}

    @classmethod
    def labs_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`labs.set`: persists one switch under `[labs]`; a refused value writes nothing and fails."""
        summary = LabsRegistry.set_switch(
            str(inputs.get("switch", "")), inputs.get("on"), ConfigPathResolver.user_path()
        )
        return {"fields": {}, "summary": summary}

    @staticmethod
    def _signal_server_handlers() -> dict[str, Handler]:
        from dreamference.admin.signal_server_actions import AdminSignalServerActions

        return AdminSignalServerActions.runner_handlers()

    @staticmethod
    def _apply_signal_server_lists(
        action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        from dreamference.admin.signal_server_actions import AdminSignalServerActions

        AdminSignalServerActions.apply_picker_lists(action, lists, resolved)

    @classmethod
    def node_step(cls, action: str) -> Handler | None:
        """The function of a node step the primary carries here through the hop, or None.

        Node steps (`move-primary.*`, row A30) are no catalogue actions: the page cannot ask for
        one, only an envelope signed by this node's primary reaches them (`NodeAdminHop`), and
        each checks its own inputs. Their answers can hold the accounts database, so they run
        with no captured log, no record and no audit line.

        Args:
            action: The requested action's name.

        Returns:
            Handler | None: `function(inputs)`, None for any other action.
        """
        from dreamference.node.move_primary import NODE_STEPS, MovePrimary

        if action not in NODE_STEPS:
            return None
        # This process answers the step, so it registers the bridges and the relay it can run.
        MovePrimary.wire_here()
        return lambda inputs: MovePrimary.node_step(action, inputs)

    @classmethod
    def _unlisted(cls, action: str, inputs: Mapping[str, Any], op: object) -> dict[str, Any]:
        """The answer for an action the catalogue does not list: a node step runs, the rest is refused."""
        step = cls.node_step(action)
        if step is None:
            return cls._refused(cls._text("unknown_action"), refused="unknown_action")
        if op == OP_SHOW:
            return cls._refused(cls._text("bad_request"), refused="request")
        return cls._step(step, inputs)

    @classmethod
    def _step(cls, step: Handler, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs a node step; an exception (a full disk, a permission) is an answer with `ok` false."""
        try:
            answer = step(inputs)
        except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
            return {"ok": False, "summary": cls._text("failed")}
        if not isinstance(answer, dict) or not isinstance(answer.get("ok"), bool):
            return {"ok": False, "summary": cls._text("failed")}
        return answer

    # ---- the result side -------------------------------------------------------------------

    @classmethod
    def emit_once(cls, key: str, value: object) -> None:
        """Hands a secret shown once (a reset password, a new key) to the result's `once`.

        Args:
            key: The name the page shows it under.
            value: The secret; it never reaches the log, a record or the audit.
        """
        state = cls._once.get()
        if state is not None:
            bag, registered = state
            bag[key] = value
            # The scalars are copied now, so a later change to a registered collection drops none.
            registered.extend(AdminJobs.secret_values(value))

    @classmethod
    def current_admin(cls) -> dict[str, str] | None:
        """The initiating admin (`id`, `username`) bound to the active runner request, if any."""
        current = cls._admin.get()
        return dict(current) if current is not None else None

    @classmethod
    def current_job(cls) -> str | None:
        """The id of the Admin job that runs in this process, if any."""
        return cls._job_id.get()

    @classmethod
    def current_step_up(cls) -> bool:
        """Whether the active runner request proved the admin's password via step-up."""
        return cls._step_up.get()

    @classmethod
    def current_platform(cls) -> str | None:
        """The platform override bound to the active runner request, if any."""
        return cls._platform.get()

    @classmethod
    def _refused(cls, why: str, **extra: object) -> dict[str, Any]:
        return {"ok": False, "summary": why, "fields": {}, "log": [], "once": {}, **extra}

    @classmethod
    def _text(cls, key: str, **values: str) -> str:
        return TEXT[key].format(**values)

    # ---- routing: action -> the parser's own subcommand -----------------------------------

    @classmethod
    def _root_parser(cls) -> argparse.ArgumentParser:
        """The CLI parser, cached across lookups unless `build_parser` was replaced."""
        from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

        builder = getattr(
            DreamferenceCLIController.build_parser,
            "__func__",
            DreamferenceCLIController.build_parser,
        )
        cached = cls._cached_parser
        if cached is not None and cached[0] is builder:
            return cached[1]
        parser = DreamferenceCLIController.build_parser()
        cls._cached_parser = (builder, parser)
        return parser

    @classmethod
    def _route(cls, action: str) -> list[tuple[argparse.ArgumentParser, str | None]] | None:
        """The parser chain for an action named like its command path, or None.

        Returns:
            `[(parser, name of the subcommand taken from it)]`, the last entry's name None.
        """
        current = cls._root_parser()
        chain: list[tuple[argparse.ArgumentParser, str | None]] = []
        for name in action.split("."):
            holder = next(
                (
                    item
                    for item in current._actions
                    if isinstance(item, argparse._SubParsersAction) and name in item.choices
                ),
                None,
            )
            if holder is None:
                return None
            chain.append((current, name))
            current = holder.choices[name]
        chain.append((current, None))
        return chain

    @classmethod
    def _dest(cls, action: str, field: str) -> str:
        return DEST_OVERRIDES.get((action, field), _CAMEL.sub(r"_\1", field).lower())

    @classmethod
    def _option(cls, parser: argparse.ArgumentParser, dest: str) -> argparse.Action | None:
        return next((item for item in parser._actions if item.dest == dest), None)

    @classmethod
    def wired(cls, action: str, inputs: Mapping[str, Any] | None = None) -> bool:
        """Whether the parser has a command for the action and an attribute for each given input.

        Args:
            action: The action's name.
            inputs: The inputs to place; the catalogue's own fields when absent.

        Returns:
            True when `build_namespace` can place every input.
        """
        chain = cls._route(action)
        if chain is None:
            return False
        fields = (
            inputs
            if inputs is not None
            else catalogue.load_catalogue()["actions"][action]["inputs"]
        )
        return all(
            (action == AUDIT_EGRESS and field == AUDIT_SURFACE_FIELD)
            or cls._option(chain[-1][0], cls._dest(action, field)) is not None
            for field in fields
        )

    @classmethod
    def build_namespace(cls, action: str, inputs: Mapping[str, Any]) -> argparse.Namespace:
        """The Namespace the parser would have built for this command and these inputs.

        Defaults come from the parsers themselves, the inputs are laid over them, and no argument
        string is built or parsed.

        Args:
            action: The action's name; its parts are the command path.
            inputs: The checked inputs.

        Returns:
            The Namespace to hand to the command's function.

        Raises:
            AdminRefusalError: The action has no command here or an input has no attribute.
        """
        chain = cls._route(action)
        if chain is None:
            raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')}")
        namespace = argparse.Namespace()
        for parser, taken in chain:
            cls._defaults(namespace, parser, taken)
        last = chain[-1][0]
        cls._place(namespace, last, action, inputs)
        cls._fill_lists(namespace, chain)
        return namespace

    @classmethod
    def _place(
        cls,
        namespace: argparse.Namespace,
        parser: argparse.ArgumentParser,
        action: str,
        inputs: Mapping[str, Any],
    ) -> None:
        """Lays the inputs over the defaults and refuses a command's missing required argument."""
        given = set()
        if action == AUDIT_EGRESS:
            surface = inputs.get(AUDIT_SURFACE_FIELD)
            if not isinstance(surface, str) or surface not in AUDIT_SURFACES:
                raise AdminRefusalError(
                    f"`{action}`: {cls._text('not_choice', field=AUDIT_SURFACE_FIELD)}"
                )
            if surface == COMPAT_FIELD:
                namespace.compat = CLAUDE_MODE
            else:
                setattr(namespace, surface, True)
        vars(namespace).update(dict.fromkeys(ALWAYS_ON.get(action, ()), True))
        for field, value in cls._named(action, inputs).items():
            if action == AUDIT_EGRESS and field == AUDIT_SURFACE_FIELD:
                continue
            option = cls._option(parser, cls._dest(action, field))
            if option is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{field}`)")
            if value is False and option.nargs != 0 and OFF not in (option.choices or ()):
                continue  # an unset switch on an option that takes a value keeps its default
            setattr(namespace, option.dest, cls._coerce(option, value, action, field))
            given.add(option.dest)
        for item in parser._actions:
            needed = item.required if item.option_strings else item.nargs in (None, "+")
            if needed and item.dest not in given and not isinstance(item, argparse._HelpAction):
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{item.dest}`)")

    @classmethod
    def _resolved(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """The inputs as the command takes them, where a list shows a name for the value itself.

        Raises:
            AdminRefusalError: The picked folder is not there any more.
        """
        given = dict(inputs)
        if action == INDEX_ACTION and given.get("dir"):
            from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

            folder = AdminClusterIndexActions.index_folder(given["dir"])
            if folder is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('no_folder', field='dir')}")
            given["dir"] = str(folder)
        return given

    @staticmethod
    def _named(action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """The inputs with a picked Forge repository named as the training command takes it."""
        from dreamference.forge.forge_repositories import CHECKOUT_PREFIX

        given = dict(inputs)
        if action == TRAIN_ACTION and given.get("repo"):
            given["repo"] = f"{CHECKOUT_PREFIX}{given['repo']}"
        return given

    @classmethod
    def _fill_lists(
        cls,
        namespace: argparse.Namespace,
        chain: list[tuple[argparse.ArgumentParser, str | None]],
    ) -> None:
        """Positional `*` and `+` arguments that were not given read `[]`, as the parser has it."""
        for item in (item for parser, _taken in chain for item in parser._actions):
            if item.option_strings or item.nargs not in ("*", "+") or item.default is not None:
                continue
            if getattr(namespace, item.dest, None) is None:
                setattr(namespace, item.dest, [])

    @classmethod
    def _defaults(
        cls, namespace: argparse.Namespace, parser: argparse.ArgumentParser, taken: str | None
    ) -> None:
        """Sets a parser's defaults and the name of the subcommand taken, as parse_args would."""
        for item in parser._actions:
            if isinstance(item, argparse._SubParsersAction):
                if taken in item.choices and item.dest not in (argparse.SUPPRESS, None):
                    setattr(namespace, item.dest, taken)
            elif item.dest != argparse.SUPPRESS and item.default is not argparse.SUPPRESS:
                setattr(namespace, item.dest, item.default)
        for key, value in parser._defaults.items():
            setattr(namespace, key, value)

    @classmethod
    def _coerce(
        cls, option: argparse.Action, value: object, action: str = "", field: str = ""
    ) -> object:
        """Places a value the way argparse would have parsed its text.

        Applies `type`, wraps a scalar for `nargs` of `+`, `*` or a count, maps a bool onto an
        on/off choice, and enforces `choices`.

        Raises:
            AdminRefusalError: The value is outside the choices or cannot sit on this option.
        """
        takes_value = option.nargs != 0 and not isinstance(
            option, (argparse._StoreTrueAction, argparse._StoreFalseAction)
        )
        many = takes_value and (option.nargs in ("+", "*") or isinstance(option.nargs, int))
        if isinstance(value, bool) and takes_value:
            choices = option.choices or ()
            on_choice = (
                ON
                if ON in choices
                else (CLAUDE_MODE if (action, field) == (SWE_BENCH_RUN, COMPAT_FIELD) else ON)
            )
            on_off = on_choice if value else OFF
            if on_off not in choices:
                raise AdminRefusalError(f"`{action}`: {cls._text('unplaceable', field=field)}")
            value = on_off
        text_option = takes_value and not many and not isinstance(option, argparse._AppendAction)
        if isinstance(value, list) and text_option:
            value = ",".join(str(item) for item in value)  # a comma-separated text option
        if many and not isinstance(value, list):
            value = [value]
        value = cls._typed(option, value)
        for item in value if isinstance(value, list) else [value]:
            if option.choices is not None and item not in option.choices:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_choice', field=field)}")
        return value

    @classmethod
    def _typed(cls, option: argparse.Action, value: object) -> object:
        convert = option.type
        if not callable(convert):
            return value
        if isinstance(value, list):
            return [convert(item) if isinstance(item, str) else item for item in value]
        return convert(value) if isinstance(value, str) else value

    # ---- show command ----------------------------------------------------------------------

    @classmethod
    def show_command(cls, action: str, inputs: Mapping[str, Any]) -> str:
        """The equal `ragon-admin` text for an action, secrets as placeholders.

        The page still runs the typed action, never this text.

        Args:
            action: The action's name.
            inputs: The inputs.

        Returns:
            The command line, which parses to the same Namespace as the typed action except that
            each secret reads `<secret>`.

        Raises:
            AdminRefusalError: The action has no command here.
        """
        if action == AIRGAP_STATUS:
            return "ragon airgapped"
        if action == AIRGAP_SET:
            level = inputs.get("level")
            if level not in (OFF, ON):
                raise AdminRefusalError(f"`{action}`: {cls._text('not_choice', field='level')}")
            return f"ragon airgapped default {level}"
        chain = cls._route(action)
        if chain is None:
            raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')}")
        last = chain[-1][0]
        spec = catalogue.load_catalogue()["actions"][action]["inputs"]
        words = ["ragon-admin", *action.split(".")]
        positional: list[str] = []
        for field, value in cls._named(action, inputs).items():
            if action == AUDIT_EGRESS and field == AUDIT_SURFACE_FIELD:
                if not isinstance(value, str) or value not in AUDIT_SURFACES:
                    raise AdminRefusalError(
                        f"`{action}`: {cls._text('not_choice', field=AUDIT_SURFACE_FIELD)}"
                    )
                words.extend(["--compat", CLAUDE_MODE] if value == COMPAT_FIELD else [f"--{value}"])
                continue
            option = cls._option(last, cls._dest(action, field))
            if option is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{field}`)")
            kind = spec.get(field)
            shown = SECRET_PLACEHOLDER if kind in ("secret", "secret?") else value
            tokens = cls._tokens(option, shown)
            (words if option.option_strings else positional).extend(tokens)
        words.extend(f"--{switch}" for switch in ALWAYS_ON.get(action, ()))
        return shlex.join([*words, *positional])

    @classmethod
    def _tokens(cls, option: argparse.Action, value: object) -> list[str]:
        if option.nargs == 0:
            return [option.option_strings[0]] if value else []
        if isinstance(value, bool) and option.choices:
            if ON in option.choices:
                value = ON if value else OFF
            elif OFF in option.choices and CLAUDE_MODE in option.choices:
                value = CLAUDE_MODE if value else OFF
        if (
            isinstance(value, list)
            and option.nargs is None
            and not isinstance(option, argparse._AppendAction)
        ):
            value = ",".join(str(item) for item in value)
        values = [str(item) for item in value] if isinstance(value, list) else [str(value)]
        if not option.option_strings:
            return values
        if option.nargs in ("+", "*") or isinstance(option.nargs, int):
            return [option.option_strings[0], *values]
        return [token for item in values for token in (option.option_strings[0], item)]

    # ---- the checks around a run -----------------------------------------------------------

    @classmethod
    def platform_name(cls) -> str:
        """This node's platform as `linux`, `darwin` or `win32`."""
        return sys.platform if sys.platform in PLATFORM_NAMES else "linux"

    @classmethod
    def platform_answer(cls, action: str, platform: str | None = None) -> dict[str, Any] | None:
        """The greyed answer for an action this platform cannot do yet, never a missing one.

        Args:
            action: The action's name.
            platform: `linux`, `darwin` or `win32`; this node's when absent.

        Returns:
            None when the platform can do it, else the answer with its reason.
        """
        platform = platform or cls.platform_name()
        if platform == LINUX:
            return None
        entry = catalogue.load_catalogue()["actions"][action]
        if (
            entry["root"] == NO_ROOT
            and action not in LINUX_ONLY_ACTIONS
            and not action.startswith(LINUX_ONLY_PREFIXES)
        ):
            return None
        reason = cls._text("platform", platform=PLATFORM_NAMES.get(platform, platform))
        return cls._refused(reason, greyed=True, reason=reason)

    @classmethod
    def airgap_level(cls) -> str:
        """This node's `/airgapped` level; the stricter of its files, `on` when unreadable."""
        from dreamference.node.node_job import NodeJob

        return NodeJob.node_airgap_level()

    # ---- running -------------------------------------------------------------------------------

    @classmethod
    def run(
        cls,
        request: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
        lists: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Checks and runs one request, and returns the result envelope.

        Args:
            request: `{"action", "inputs"}`, or `{"op": "show", ...}` for the show command only.
            platform: Override of this node's platform (tests, the member hop).
            airgapped: Override of the node's air-gap state.
            lists: The picker lists to check `pick:` values against.

        Returns:
            `{"ok", "summary", "fields", "log", "once"}`, plus `refused` or `greyed` when it did
            not run. Nothing in it ever holds a secret input.
        """
        op = request.get("op")
        if isinstance(op, str) and (op in JOB_OPS or op in (OP_AVAILABILITY, OP_CHOICES)):
            return cls._meta_or_job_op(
                op, request, platform=platform, airgapped=airgapped, lists=lists
            )
        action, inputs = request.get("action"), request.get("inputs", {})
        raw_admin = request.get("admin")
        raw_step = request.get("stepUp")
        if (
            not isinstance(action, str)
            or not isinstance(inputs, dict)
            or (raw_step is not None and not isinstance(raw_step, bool))
            or (raw_admin is not None and not isinstance(raw_admin, Mapping))
            or (
                isinstance(raw_admin, Mapping)
                and any(not isinstance(raw_admin.get(key, ""), str) for key in ("id", "username"))
            )
        ):
            return cls._refused(cls._text("bad_request"), refused="request")
        admin_ctx = (
            {
                "id": str(raw_admin.get("id") or ""),
                "username": str(raw_admin.get("username") or ""),
            }
            if isinstance(raw_admin, Mapping)
            else cls._admin.get()
        )
        effective_platform = platform if platform is not None else cls._platform.get()
        step_up_flag = raw_step is True if raw_step is not None else cls._step_up.get()
        picker_only = action == SWE_BENCH_STATUS and inputs.get(_PICKER_ONLY_INPUT) is True
        if picker_only:
            inputs = {key: val for key, val in inputs.items() if key != _PICKER_ONLY_INPUT}
        admin_token = cls._admin.set(admin_ctx)
        step_token = cls._step_up.set(step_up_flag)
        platform_token = cls._platform.set(effective_platform)
        picker_token = cls._picker_only.set(picker_only)
        try:
            section = catalogue.load_catalogue()
            if action not in section["actions"]:
                return cls._unlisted(action, inputs, op)
            closed = cls._closed_here(action, section, effective_platform)
            picker_lists = cls._picker_lists(action, lists, None if closed else inputs)
            try:
                catalogue.vet_action_inputs(action, inputs, picker_lists, section)
            except AdminRefusalError as error:
                return cls._refused_inputs(action, effective_platform, closed, error)
            if op == OP_SHOW:
                return cls._show(action, inputs)
            blocked = (
                cls._accounts_gate(action)
                or cls._blocked(action, inputs, section, effective_platform, airgapped)
                or cls._unsafe_inputs(action, inputs, picker_lists, section)
                or cls._inline_request_checked(request.get("requestKey"))
            )
            key = request.get("requestKey")
            return blocked or cls._execute_once(action, inputs, section, effective_platform, key)
        finally:
            cls._picker_only.reset(picker_token)
            cls._platform.reset(platform_token)
            cls._step_up.reset(step_token)
            cls._admin.reset(admin_token)

    @classmethod
    def _meta_or_job_op(
        cls,
        op: str,
        request: Mapping[str, Any],
        *,
        platform: str | None,
        airgapped: bool | None,
        lists: Mapping[str, Any] | None,
    ) -> dict[str, Any]:
        """Dispatches metadata (`availability`, `choices`) and job control operations."""
        if op == OP_AVAILABILITY:
            return cls._availability_op(request, platform=platform, airgapped=airgapped)
        if op == OP_CHOICES:
            list_name = request.get("list")
            if not isinstance(list_name, str) or not list_name:
                return cls._refused(cls._text("bad_request"), refused="request")
            try:
                with contextlib.redirect_stdout(sys.stderr):
                    values = AdminLocalReads.choices(list_name)
            except UnreadListError as error:
                return cls._refused(str(error), refused="unreadable")
            except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
                return cls._refused(cls._text("unread_list", field=list_name), refused="unreadable")
            items = [{"id": val, "label": val} for val in values]
            return {
                "ok": True,
                "summary": f"{len(items)} choice(s)",
                "fields": {"list": list_name, "items": items},
                "log": [],
                "once": {},
            }
        return cls._job_op(op, request, platform=platform, airgapped=airgapped, lists=lists)

    @classmethod
    def _availability_op(
        cls,
        request: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
    ) -> dict[str, Any]:
        """Answers `{"op": "availability"}` with this node's live capability inventory."""
        from dreamference.admin.availability import AdminAvailability, NodeFacts

        raw_source = request.get("hasSource")
        if raw_source is not None and not isinstance(raw_source, bool):
            return cls._refused(cls._text("bad_request"), refused="request")
        resolved_platform = platform or cls._platform.get() or cls.platform_name()
        has_source = (
            raw_source if isinstance(raw_source, bool) else cls.source_capabilities()["hasSource"]
        )
        is_airgapped = airgapped if airgapped is not None else cls.airgap_level() != AIRGAP_OFF
        inv = AdminAvailability.inventory(
            NodeFacts(
                platform=resolved_platform,
                has_source=has_source,
                airgapped=is_airgapped,
                runner=True,
            )
        )
        return {
            "ok": True,
            "summary": f"{inv['counts'].get('ready', 0)} ready action(s)",
            "fields": inv,
            "log": [],
            "once": {},
        }

    @classmethod
    def _accounts_gate(cls, action: str) -> dict[str, Any] | None:
        if (
            action not in cls.HANDLERS
            and AdminAccounts.handles(action)
            and AdminAccounts()._verified_actor() is None
        ):
            return cls._refused("The primary accounts store is unavailable.", refused="ownership")
        return None

    @classmethod
    def _inline_request_checked(cls, request_key: object) -> dict[str, Any] | None:
        """Refuses an inline request whose key is reserved for or bound to a queued job start."""
        if request_key is None:
            return None
        answer = cls._job_claimed(request_key)
        if not answer["ok"]:
            return answer
        if answer["claimed"]:
            return cls._refused(cls._text("intent_changed"), refused="intent_changed")
        return None

    @classmethod
    def _job_claimed(cls, request_key: object, *, inline: bool = False) -> dict[str, Any]:
        """Checks both durable start tables for a caller's key before another action runs.

        With `inline` (a cancel asking), an ID an inline change used counts too.
        """
        if not cls._valid_request_key(request_key):
            return cls._refused(cls._text("bad_request"), refused="request")
        try:
            with AdminJobs.request_receipts() as db:
                claimed = AdminJobs.has_job_claim(db, request_key)
                if inline:
                    claimed = claimed or AdminJobs.has_inline_claim(db, request_key)
                return {"ok": True, "claimed": claimed}
        except (OSError, ValueError, sqlite3.Error):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")

    @classmethod
    def _execute_once(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        section: Mapping[str, Any],
        platform: str | None,
        request_key: object,
    ) -> dict[str, Any]:
        """Runs a changing inline action once per request key, for as long as receipts last.

        A retry gets the first answer without its once-only values, also after a restart. A
        retry of a request whose answer was never kept is not run again: what it did is unknown.
        """
        changing = catalogue.effective(action, inputs, section)["risk"] != READ_RISK
        if request_key is None or not changing:
            return cls._execute_checked(action, inputs, section, platform)
        key = str(request_key)
        try:
            intent = AdminJobs.intent(action, inputs)
            with AdminJobs.request_receipts() as db:
                if not AdminJobs.same_intent(db, key, intent):
                    return cls._refused(cls._text("intent_changed"), refused="intent_changed")
                first, kept = AdminJobs.claim_inline(db, key, intent)
        except (OSError, ValueError, sqlite3.Error):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")
        if not first:
            return kept or cls._refused(cls._text("outcome_unknown"), refused="conflict")
        # An action that raises leaves the claim without an answer: it may have changed something.
        answer = cls._execute_checked(action, inputs, section, platform)
        nothing_ran = answer.get("refused") in BEFORE_THE_ACTION
        # The receipt is a promise about a retry, not a condition of this answer.
        with (
            contextlib.suppress(OSError, ValueError, sqlite3.Error),
            AdminJobs.request_receipts() as db,
        ):
            AdminJobs.settle_inline(db, key, None if nothing_ran else answer)
        return answer

    @classmethod
    def _execute_checked(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        section: Mapping[str, Any],
        platform: str | None,
    ) -> dict[str, Any]:
        """Runs a checked inline action, taking the node's change lock when changing on Linux."""
        spec = section["actions"][action]["inputs"]
        changing = (platform or cls.platform_name()) == LINUX and (
            catalogue.effective(action, inputs, section)["risk"] != READ_RISK
        )
        if not changing:
            return cls._execute(action, inputs, spec)
        if catalogue.forced_power(action, inputs):
            return cls._execute(action, inputs, spec)
        with cls._node_exclusive() as busy:
            return busy or cls._execute(action, inputs, spec)

    @classmethod
    def _picker_lists(
        cls,
        action: str,
        lists: Mapping[str, Any] | None,
        inputs: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Builds the picker lists for an action, adding local defaults when absent.

        A request brings no lists, so each picked field in `inputs` is checked against the list
        that this node offers for it now. A list that cannot be read stays absent, and the pick is
        refused. An action that is closed here anyway passes no inputs: its answer is the reason.
        """
        resolved = (
            {**AdminBackups().lists(), **dict(lists or {})}
            if action.startswith(BACKUP_PREFIX)
            else {**AdminAccounts().lists(), **dict(lists or {})}
            if AdminAccounts.handles(action) or AdminEnterprise.handles(action)
            else dict(lists or {})
        )
        cls._apply_signal_server_lists(action, lists, resolved)
        if lists is None and action in (
            ENERGY,
            QUIET_HOURS,
            DIAG_BUNDLE,
            STORAGE_USAGE,
            STORAGE_CLEAN,
        ):
            from dreamference.node.node_identity import NodeIdentity

            node_id = NodeIdentity.read()
            resolved["node.list"] = [node_id] if node_id else []
        cls._apply_update_power_lists(action, lists, resolved)
        if lists is None and action in (
            AUDIT_SEARCH,
            PLACEMENT_SET,
            METRICS_HISTORY,
            FLEET_TAG_SET,
            FLEET_TAG_REMOVE,
        ):
            resolved["node.list"] = AdminLocalReads.known_node_ids()
            if action == PLACEMENT_SET:
                resolved.setdefault(
                    "node.group.list",
                    AdminAccounts().lists().get("node.group.list", []),
                )
        if action == LABS_SET:
            resolved.setdefault(LABS_LIST, [switch.name for switch in SWITCHES])
        from dreamference.admin.chat_actions import AdminChatActions

        AdminChatActions.apply_picker_lists(action, lists, resolved)
        if action in (CERT_RENEW, CERT_REVOKE):
            resolved.setdefault(CERT_LIST, list(_CERT_SERVICES))
        if action.startswith(SWE_BENCH_PREFIX):
            for key, items in cls._swe_bench_lists().items():
                resolved.setdefault(key, items)
        cls._apply_cluster_index_lists(action, lists, resolved)
        if lists is None and inputs:
            cls._offer_lists(action, inputs, resolved)
        return resolved

    @staticmethod
    def _offer_lists(action: str, inputs: Mapping[str, Any], resolved: dict[str, Any]) -> None:
        """Adds this node's own list for each picked field that has none yet."""
        spec = catalogue.load_catalogue()["actions"][action]["inputs"]
        kinds = (str(spec.get(field, "")) for field in inputs)
        names = {kind.split(PICK, 1)[1].rstrip("?") for kind in kinds if PICK in kind}
        for name in sorted(names - resolved.keys()):
            offered = None
            with contextlib.suppress(Exception), contextlib.redirect_stdout(sys.stderr):
                offered = AdminLocalReads.offered(name)
            if offered is not None:
                resolved[name] = offered

    @staticmethod
    def _record_changing(record: Mapping[str, Any]) -> bool:
        """Whether a stored job record holds the node's change lock; unknown actions fail closed."""
        action, inputs = record.get("action"), record.get("inputs")
        try:
            return (
                catalogue.effective(str(action), inputs if isinstance(inputs, dict) else {})["risk"]
                != READ_RISK
            )
        except (KeyError, TypeError, ValueError):
            return True

    @classmethod
    @contextlib.contextmanager
    def fleet_own_step(cls) -> Iterator[None]:
        """Marks `fleet.run`'s step on its own node: it runs under the hold the run already has."""
        token = cls._fleet_step.set(True)
        try:
            yield
        finally:
            cls._fleet_step.reset(token)

    @classmethod
    def _under_fleet_hold(cls) -> bool:
        """Whether this is that step and the run holds the node: its lock here, or its own job."""
        if not cls._fleet_step.get():
            return False
        if cls._holds_node.get():
            return True
        job_id = cls._job_id.get()
        record = AdminJobs.read(job_id) if job_id else None
        return record is not None and cls._record_changing(record) and AdminJobs.holds_node(record)

    @classmethod
    @contextlib.contextmanager
    def _node_exclusive(cls) -> Iterator[dict[str, Any] | None]:
        """Holds the node's change lock and yields a refusal if an open changing job holds it."""
        if cls._under_fleet_hold():
            yield None
            return
        with AdminJobs.change_lock() as held:
            if not held:
                yield cls._refused(cls._text("busy_now"), refused="busy_now")
                return
            try:
                holder = AdminJobs.change_holder(cls._record_changing)
            except OSError:
                yield cls._refused(cls._text("busy_unreadable"), refused="busy_unreadable")
                return
            if holder is not None:
                admin = holder.get("admin")
                who = admin.get("username") if isinstance(admin, dict) else None
                yield cls._refused(
                    cls._text(
                        "busy",
                        admin=str(who or "An admin"),
                        action=str(holder.get("action", "")),
                        since=str(holder.get("started", "")),
                    ),
                    refused="busy",
                )
                return
            token = cls._holds_node.set(True)
            try:
                yield None
            finally:
                cls._holds_node.reset(token)

    @classmethod
    def _job_op(
        cls,
        op: str,
        request: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
        lists: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Dispatches one local job store or primary index operation."""
        if op == OP_JOB_START:
            return cls._job_start(request, platform=platform, airgapped=airgapped, lists=lists)
        if op == OP_JOB_RECEIPT:
            return cls._local_receipt(request)
        if op == OP_JOB_RESERVE:
            return cls._local_receipt(request, reserve=True)
        if op in (OP_JOB_STATUS, OP_JOB_LOG, OP_JOB_CANCEL):
            routed = cls._route_job_op(op, request)
            if routed is not None:
                return routed
        if op in (OP_JOB_INDEX, OP_JOB_REPAIR):
            return cls._job_index(
                request.get("record"),
                refresh=request.get("refresh") is True,
                request_key=request.get("requestKey"),
                repair=op == OP_JOB_REPAIR,
            )
        handlers: dict[str, Callable[[], dict[str, Any]]] = {
            OP_JOB_CLAIMED: lambda: cls._job_claimed(request.get("requestKey"), inline=True),
            OP_JOB_LIST: lambda: cls._job_list(request.get("node")),
            OP_JOB_STATUS: lambda: cls._job_status(request.get("job")),
            OP_JOB_CANCEL: lambda: cls._job_cancel(request.get("job"), request.get("admin")),
            OP_JOB_LOG: lambda: cls._job_log(request.get("job"), request.get("from", 0)),
            OP_JOB_BUNDLE: lambda: cls._job_bundle(request),
            OP_JOB_UNKNOWN: lambda: cls._job_unknown(request.get("node"), request.get("job")),
        }
        return handlers.get(op, handlers[OP_JOB_UNKNOWN])()

    @classmethod
    def _route_job_op(cls, op: str, request: Mapping[str, Any]) -> dict[str, Any] | None:
        """Routes a status, log or cancel request, reconciling authenticated backup status reads."""
        route = cls._job_route(request.get("job"), request.get("owner"))
        if op != OP_JOB_STATUS or ADMIN_FIELD not in request:
            return route
        if route is not None and not route.get("ok"):
            return route
        admin = request.get(ADMIN_FIELD)
        if (
            not isinstance(admin, dict)
            or not all(isinstance(v, str) for v in admin.values())
            or not admin.get("id")
        ):
            return cls._refused(cls._text("bad_request"), refused="request")
        if route is None:
            return cls._refused(cls._text("no_job"), refused="no_job")
        return AdminBackups(admin=admin).read_member_job(request.get("job"))

    @classmethod
    def _job_route(cls, job: object, expected: object) -> dict[str, Any] | None:
        """Resolves ownership before a status read, log read or cancel can change state."""
        from dreamference.node.node_identity import NodeIdentity

        if not isinstance(job, str):
            return cls._refused(cls._text("no_job"), refused="no_job", local=False)
        try:
            entries = AdminJobs.index_entries(strict=True)
            owner = AdminJobs.job_owner(job, entries)
            if owner is None:
                return cls._refused(cls._text("no_job"), refused="no_job", local=False)
            if expected is not None and owner != expected:
                raise ValueError("job owner changed")
            if owner == NodeIdentity.read():
                return None
            if AdminJobs.read(job) is not None:
                raise ValueError("local record has another owner")
            matched = next((item for item in entries if item.get("id") == job), {})
            route: dict[str, Any] = {"ok": True, "local": False, "memberNode": owner}
            if (
                matched.get("action") == BACKUP_NOW
                and matched.get("unknown") is True
                and matched.get("state") in OPEN_STATES
            ):
                route["entry"] = dict(matched)
            return route
        except (OSError, ValueError):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")

    @classmethod
    def _job_vet(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        section: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
        lists: Mapping[str, Any] | None = None,
    ) -> dict[str, Any] | None:
        """Validates a primary-local job action before creating a record or starting a unit."""
        from dreamference.node.node_serve import NodeServe

        effective = catalogue.effective(action, inputs, section)
        self_demote = action == ACT_DEMOTE and (cls.current_admin() or {}).get(
            "username"
        ) == inputs.get("name")
        if not (effective["long"] or effective["cuts"] or self_demote):
            return cls._refused(cls._text("not_long"), refused="not_long")
        if effective["root"] != NO_ROOT and action != HOST_SETUP:
            return cls._refused(cls._text("root_unavailable"), refused="root_unavailable")
        closed = cls._closed_here(action, section, platform)
        picker_lists = cls._picker_lists(action, lists, None if closed else inputs)
        try:
            catalogue.vet_action_inputs(action, inputs, picker_lists, section)
        except AdminRefusalError as error:
            return cls._refused_inputs(action, platform, closed, error)
        blocked = (
            cls._diag_bundle_node_gate(action, inputs)
            or NodeServe.admin_platform_answer(action, job=True, platform=platform)
            or cls._blocked(action, inputs, section, platform, airgapped)
            or cls._unsafe_inputs(action, inputs, picker_lists, section)
        )
        if blocked is not None or cls.handler(action) is not None:
            return blocked
        try:
            cls.build_namespace(action, cls._resolved(action, inputs))
        except AdminRefusalError as error:
            return cls._refused(str(error), refused="inputs")
        return None

    @classmethod
    def _job_start(
        cls,
        request: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
        lists: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Validates and starts a primary-local job in its user unit and records it in the index."""
        from dreamference.node.node_identity import NodeIdentity

        own_node = NodeIdentity.read()
        node = request.get("node")
        if not isinstance(node, str) or not own_node or node != own_node:
            return cls._refused(cls._text("wrong_node"), refused="wrong_node")
        action, inputs, admin = (
            request.get("action"),
            request.get("inputs", {}),
            request.get("admin"),
        )
        if (
            not isinstance(action, str)
            or not isinstance(inputs, dict)
            or not AdminJobs.valid_admin(admin)
        ):
            return cls._refused(cls._text("bad_request"), refused="request")
        section = catalogue.load_catalogue()
        entry = section["actions"].get(action)
        if entry is None:
            return cls._refused(cls._text("unknown_action"), refused="unknown_action")
        admin_ctx = {"id": str(admin["id"]), "username": str(admin["username"])}
        admin_token = cls._admin.set(admin_ctx)
        try:
            refusal = cls._accounts_job_gate(action, inputs, request.get("stepUp")) or cls._job_vet(
                action, inputs, section, platform=platform, airgapped=airgapped, lists=lists
            )
        finally:
            cls._admin.reset(admin_token)
        # Asked here too, so that the request itself is refused and no job starts.
        refusal = refusal or cls._rollback_refusal(action, inputs, request.get("stepUp"))
        if refusal is not None:
            return refusal
        changing = catalogue.effective(action, inputs, section)["risk"] != READ_RISK
        job_request = {
            "node": own_node,
            "action": action,
            "inputs": inputs,
            "admin": {"id": str(admin["id"]), "username": str(admin["username"])},
            "secret_fields": [
                name for name, kind in entry["inputs"].items() if str(kind).startswith("secret")
            ],
            "cancellable": AdminJobs.may_cancel(action, inputs),
        }
        try:
            return cls._start_bound(job_request, request.get("requestKey"), changing)
        except (OSError, ValueError, sqlite3.Error):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")

    @classmethod
    def _rollback_refusal(
        cls, action: str, inputs: Mapping[str, Any], raw_step: object
    ) -> dict[str, Any] | None:
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions

        if action != ROLLBACK:
            return None
        # A named version is changed as root: only after an administrator confirmed it with the password.
        if catalogue.effective(action, inputs)["risk"] == DANGER_RISK and raw_step is not True:
            return cls._refused(
                "This action needs the admin's password (step-up).", refused="step_up"
            )
        return AdminUpdatePowerActions.rollback_refusal(inputs)

    @classmethod
    def _accounts_job_gate(
        cls, action: str, inputs: Mapping[str, Any], raw_step: object
    ) -> dict[str, Any] | None:
        gate = cls._accounts_gate(action)
        if gate is not None:
            return gate
        if (
            action not in cls.HANDLERS
            and AdminAccounts.handles(action)
            and AdminAccounts._needs_step_up(action, inputs)
            and raw_step is not True
        ):
            return cls._refused(
                "This action needs the admin's password (step-up).", refused="step_up"
            )
        return None

    @classmethod
    def _start_bound(
        cls, job_request: Mapping[str, Any], request_key: object, changing: bool
    ) -> dict[str, Any]:
        from dreamference.node.node_serve import NodeServe

        node = job_request["node"]
        if not cls._valid_request_key(request_key):
            return cls._refused(cls._text("bad_request"), refused="request")
        with AdminJobs.request_receipts() as db:
            # A request reserved for (or bound to) a member, or to another action, starts nothing.
            intent = AdminJobs.intent(job_request["action"], job_request["inputs"])
            # Before the destination is compared: the same ID for something else is a conflict.
            if not AdminJobs.same_intent(db, request_key, intent):
                why = cls._text("intent_changed")
                return cls._refused(why, refused="intent_changed")
            previous = cls._read_receipt(db, request_key, node, job_request["action"])
            if previous is not None:
                return previous

            guard = cls._node_exclusive() if changing else contextlib.nullcontext(None)
            with guard as busy:
                if busy is not None:
                    return busy
                record = AdminJobs.start(
                    job_request,
                    NodeServe.admin_executable(),
                    before_unit=lambda record: cls._bind_start(db, request_key, record, intent),
                )
        # A new start carries its record; a receipt hit (above) carries only the node and the id.
        return {"ok": True, "job": record["id"], "node": node, "record": AdminJobs.present(record)}

    @staticmethod
    def _bind_start(
        db: sqlite3.Connection, key: str, record: Mapping[str, Any], intent: str
    ) -> None:
        AdminJobs.index_record(record)
        AdminJobs.bind_receipt(db, key, record, intent)

    @staticmethod
    def _valid_request_key(key: object) -> TypeGuard[str]:
        return isinstance(key, str) and re.fullmatch(r"[a-f0-9]{64}", key) is not None

    @classmethod
    def _read_receipt(
        cls,
        db: sqlite3.Connection,
        key: str,
        node: str,
        action: str,
        *,
        reserve: bool = False,
        intent: str | None = None,
    ) -> dict[str, Any] | None:
        """The receipt hit for `node` and `action`: `ok`, `job`, `node` and `action`, never a record.

        Args:
            db: The open receipt store.
            key: The request key.
            node: The node the request goes to.
            action: The action it runs.
            reserve: Commit the request's destination when it has none (before a member hop).
            intent: The digest of the inputs, kept with a new reservation.

        Raises:
            ValueError: When the request is bound or reserved to another node or action, or the
                index names another owner for the job.
        """
        found = (
            AdminJobs.reserve(db, key, node, action, intent)
            if reserve
            else AdminJobs.check_request(db, key, node, action)
        )
        if found is None:
            return None
        owner = AdminJobs.job_owner(found["job"], AdminJobs.index_entries(strict=True))
        if owner is not None and owner != node:
            raise ValueError("ambiguous job receipt")
        return {"ok": True, "job": found["job"], "node": node, "action": found["action"]}

    @classmethod
    def _local_receipt(cls, request: Mapping[str, Any], *, reserve: bool = False) -> dict[str, Any]:
        """`job.receipt` and `job.reserve`: the job a request started here or bound to a member.

        A request with no job yet answers `{"ok": true, "node": <node>, "job": null}`. With
        `reserve` (`job.reserve`, before a member hop) the request's node and action are
        committed first, so a retry of it can never go anywhere else.
        """
        key, node, action = request.get("requestKey"), request.get("node"), request.get("action")
        inline, inputs = request.get("inline"), request.get("inputs")
        claim = request.get("claim") is True and inline is True
        if (
            not cls._valid_request_key(key)
            or not isinstance(node, str)
            or not NODE_ID.fullmatch(node)
            or not isinstance(action, str)
            or not action
            or (inline is not None and not isinstance(inline, bool))
            or (reserve and inline is True)
            or (inputs is not None and not isinstance(inputs, dict))
        ):
            return cls._refused(cls._text("bad_request"), refused="request")
        try:
            with AdminJobs.request_receipts() as db:
                if inline is True and AdminJobs.has_job_claim(db, key):
                    return cls._refused(cls._text("intent_changed"), refused="intent_changed")
                intent = None if inputs is None else AdminJobs.intent(action, inputs)
                if intent is not None and not AdminJobs.same_intent(db, key, intent):
                    why = cls._text("intent_changed")
                    return cls._refused(why, refused="intent_changed")
                if claim and intent is not None:
                    AdminJobs.claim_inline(db, key, intent)
                found = (
                    None
                    if inline is True
                    else cls._read_receipt(db, key, node, action, reserve=reserve, intent=intent)
                )
        except (OSError, ValueError, sqlite3.Error):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")
        return found or {"ok": True, "node": node, "job": None}

    @classmethod
    def _job_list(cls, node: object) -> dict[str, Any]:
        """Settles local jobs into the primary's index and returns the filtered index entries."""
        from dreamference.node.node_identity import NodeIdentity

        if node is not None and not isinstance(node, str):
            return cls._refused(cls._text("bad_request"), refused="request")
        own_node = NodeIdentity.read()
        try:
            # Every returned row, primary-local or member, completed or open, is checked, and
            # the local settling is staged and replaced in one step under the index guard.
            index = AdminJobs.board_order(AdminJobs.index_reconcile(AdminJobs.status))
        except (KeyError, TypeError, ValueError, OSError):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership")
        entries: list[dict[str, Any]] = []
        for item in index:
            if node is not None and item["node"] != node:
                continue
            projected = dict(item)
            if projected.get("unknown") is True and projected.get("state") in OPEN_STATES:
                projected["state"] = STATE_UNKNOWN
            elif projected.get("node") == own_node and projected.get("state") == STATE_CANCELLED:
                raw = AdminJobs.read(str(projected.get("id", "")))
                if raw is not None and AdminJobs.holds_node(raw):
                    projected["state"] = STATE_RUNNING
            entries.append(projected)
        return {"ok": True, "jobs": entries}

    @classmethod
    def _job_status(cls, job_id: object) -> dict[str, Any]:
        """Reads a local job record (settling stale units) or locates a member job in the index."""
        if not isinstance(job_id, str):
            return cls._refused(cls._text("no_job"), refused="no_job", local=False)
        record = AdminJobs.status(job_id)
        if record is not None:
            with contextlib.suppress(ValueError, OSError):
                AdminJobs.index_record(record)
            return {"ok": True, "local": True, "record": AdminJobs.present(record)}
        return {"ok": False, "local": False, "refused": "no_job", "summary": cls._text("no_job")}

    @classmethod
    def _job_cancel(cls, job_id: object, admin: object) -> dict[str, Any]:
        """Cancels a local job or locates its member node in the index."""
        if not isinstance(job_id, str) or not AdminJobs.valid_admin(admin):
            return cls._refused(cls._text("bad_request"), refused="request", local=False)
        if AdminJobs.read(job_id) is not None:
            try:
                record = AdminJobs.cancel(
                    job_id, {"id": str(admin["id"]), "username": str(admin["username"])}
                )
            except ValueError as error:
                message = str(error)
                kind = "no_job" if NO_SUCH_JOB_TEXT in message else "cancel"
                return {"ok": False, "local": True, "refused": kind, "summary": message}
            with contextlib.suppress(ValueError, OSError):
                AdminJobs.index_record(record)
            return {"local": True, **AdminJobs.cancel_answer(record)}
        return {"ok": False, "local": False, "refused": "no_job", "summary": cls._text("no_job")}

    @classmethod
    def _job_log(cls, job_id: object, from_line: object) -> dict[str, Any]:
        """Reads a local job's scrubbed log lines from `from_line`, settling status first."""
        if (
            not isinstance(job_id, str)
            or isinstance(from_line, bool)
            or not isinstance(from_line, int)
        ):
            return cls._refused(cls._text("bad_request"), refused="request", local=False)
        record = AdminJobs.status(job_id)
        if record is not None:
            with contextlib.suppress(ValueError, OSError):
                AdminJobs.index_record(record)
            shown = AdminJobs.present(record)
            ended = shown.get("state") in FINAL_STATES
            text, _ = AdminJobs.read_log(job_id, 0)
            all_lines = text.splitlines()
            start = from_line if 0 <= from_line <= len(all_lines) else 0
            return {
                "ok": True,
                "local": True,
                "node": shown["node"],
                "job": job_id,
                "lines": all_lines[start:],
                "ended": ended,
            }
        return {"ok": False, "local": False, "refused": "no_job", "summary": cls._text("no_job")}

    @classmethod
    def _job_index(
        cls,
        record: object,
        *,
        refresh: bool = False,
        request_key: object = None,
        repair: bool = False,
    ) -> dict[str, Any]:
        """Records or updates one job entry in the primary's index.

        With a request key (a member start), the entry and the request's receipt are bound in
        one claim: an existing entry is kept as it is, and a request already bound to another
        job is refused, so a retried start recovers the same binding and never a second one.
        """
        if not isinstance(record, Mapping):
            return cls._refused(cls._text("bad_request"), refused="request")
        try:
            if request_key is None and not repair:
                entry = AdminJobs.index_record(record, refresh=refresh)
            elif refresh or not cls._valid_request_key(request_key):
                return cls._refused(cls._text("bad_request"), refused="request")
            else:
                entry = cls._bind_member_start(record, request_key, repair=repair)
        except (ValueError, KeyError, OSError, sqlite3.Error):
            return cls._refused(cls._text("bad_request"), refused="request")
        return {"ok": True, "entry": entry}

    @staticmethod
    def _bind_member_start(
        record: Mapping[str, Any], request_key: str, *, repair: bool
    ) -> dict[str, Any]:
        """Binds a member start's index entry and its request's receipt in one claim.

        Raises:
            ValueError: When the request is bound to another node, job or action, or reserved
                for another node or action: checked whole before the index changes, so nothing
                changes then.
        """
        node, job, action = record.get("node"), record.get("id"), record.get("action")
        if not (isinstance(node, str) and isinstance(job, str) and isinstance(action, str)):
            raise ValueError("incomplete job binding")
        with AdminJobs.request_receipts() as db:
            receipt = AdminJobs.check_request(db, request_key, node, action, job)
            if repair and receipt is None:
                raise ValueError("no settled receipt for repair")
            entry = AdminJobs.index_record(record, keep=True)
            AdminJobs.bind_receipt(db, request_key, entry)
        return entry

    @classmethod
    def _job_unknown(cls, node: object, job: object) -> dict[str, Any]:
        """Marks one open member job unknown in the primary's index and answers its locked row.

        Answers `{"ok": true, "node", "job", "entry"}` with the entry as it stands under the
        index lock (open and marked, or settled since and left as it is), or `no_job` when the
        index no longer holds the job.
        """
        from dreamference.node.node_identity import NodeIdentity

        if (
            not isinstance(node, str)
            or not NODE_ID.fullmatch(node)
            or not isinstance(job, str)
            or not JOB_ID.fullmatch(job)
            or node == NodeIdentity.read()
        ):
            return cls._refused(cls._text("bad_request"), refused="request")
        try:
            entry = AdminJobs.index_unknown(node, job)
        except (OSError, ValueError):
            return cls._refused(cls._text("bad_request"), refused="request")
        if entry is None:
            return cls._refused(cls._text("no_job"), refused="no_job")
        return {"ok": True, "node": node, "job": job, "entry": entry}

    @classmethod
    def execute_job(cls, job_id: str) -> int:
        """Executes a queued job record inside its unit (`ragon-admin admin-exec --job <id>`).

        Args:
            job_id: The queued job's 16-hex identifier.

        Returns:
            0 when the job completed with `done`, 1 otherwise.
        """
        queued = AdminJobs.read(job_id) or {}
        action = queued.get("action")
        internal = AdminJobs.internal_handler(action)
        if internal is not None:
            return cls._finish_executed_job(
                job_id, cls.run_job(job_id, internal, private_output=True)
            )
        raw_admin = queued.get("admin")
        admin_ctx = (
            {
                "id": str(raw_admin.get("id") or ""),
                "username": str(raw_admin.get("username") or ""),
            }
            if isinstance(raw_admin, Mapping)
            else None
        )

        facts: dict[str, Any] = {}

        def work(
            inputs: Mapping[str, Any],
            *,
            progress: Callable[[int | None, str], None],
            log: Callable[[str], None],
        ) -> Mapping[str, Any]:
            del progress, log
            if not isinstance(action, str):
                return {"ok": False, "summary": cls._text("bad_request")}
            section = catalogue.load_catalogue()
            if action not in section["actions"]:
                return {"ok": False, "summary": cls._text("unknown_action")}
            refusal = cls._job_vet(action, inputs, section)
            if refusal is not None:
                return {"ok": False, "summary": str(refusal.get("summary", cls._text("failed")))}
            admin_token = cls._admin.set(admin_ctx)
            step_token = cls._step_up.set(
                AdminAccounts.handles(action) and AdminAccounts._needs_step_up(action, inputs)
            )
            job_token = cls._job_id.set(job_id)
            try:
                with cls._context_told(action, facts):
                    return cls._run_queued_action(action, inputs)
            finally:
                cls._job_id.reset(job_token)
                cls._step_up.reset(step_token)
                cls._admin.reset(admin_token)

        private_output = (
            isinstance(action, str)
            and action not in KEPT_OUTPUT
            and (
                action in SECRET_OUTPUT
                or action in cls.HANDLERS
                or (cls.handler(action) is not None and not action.startswith(BACKUP_PREFIX))
            )
        )
        status = cls.run_job(
            job_id,
            work,
            private_output=private_output,
            facts=facts,
        )
        return cls._finish_executed_job(job_id, status)

    @staticmethod
    @contextlib.contextmanager
    def _context_told(action: str, facts: dict[str, Any]) -> Iterator[None]:
        """While a `server.start` runs, keeps the context it was last told in `facts`, or none.

        The record gets it in the one write that ends the job. Written while the start ran, a later
        write that failed left the recipe's 196,608 in place of the 65,536 the engine had planned.
        """
        if action != SERVER_START_ACTION:
            yield
            return
        from dreamference.admin.jobs import CONTEXT_FIELD
        from dreamference.vllm_server.vllm_server_manager import CONTEXT_SINK

        def keep(tokens: int | None) -> None:
            if tokens is None:
                facts.pop(CONTEXT_FIELD, None)
            else:
                facts[CONTEXT_FIELD] = tokens

        token = CONTEXT_SINK.set(keep)
        try:
            yield
        finally:
            CONTEXT_SINK.reset(token)

    @classmethod
    def _finish_executed_job(cls, job_id: str, status: int) -> int:
        """Reconciles the local job record into the primary's index when present."""
        if AdminJobs.index_path().exists():
            settled = AdminJobs.read(job_id)
            if settled is not None:
                with contextlib.suppress(ValueError, OSError):
                    AdminJobs.index_record(settled)
        return status

    @classmethod
    def _failed_queued_answer(
        cls, action: str, raw: Mapping[str, Any], registered: Sequence[object]
    ) -> dict[str, Any]:
        """The answer of a queued handler that said `ok: false`, without the handler's fields.

        An update job that stopped half way still says whether it changed a node: a boolean
        `changed` stays. Every other field can carry a member's error text, a path or a host
        name, which `scrub` does not know, so none of them reaches the record.
        """
        summary = (
            str(raw.get("summary", ""))
            if action not in cls.HANDLERS and action.startswith(BACKUP_PREFIX)
            else ""
        ) or cls._text("failed")
        hidden = {str(number): value for number, value in enumerate(registered)}
        failed: dict[str, Any] = {"ok": False, "summary": str(AdminJobs.scrub(summary, hidden))}
        fields = raw.get("fields")
        changed = fields.get("changed") if isinstance(fields, Mapping) else None
        if action in UPDATE_JOB_ACTIONS and isinstance(changed, bool):
            failed["fields"] = {"changed": changed}
        return failed

    @classmethod
    def _with_removed_runner(cls, call: Callable[[], dict[str, Any]]) -> dict[str, Any]:
        """Adds to the answer that the configuration `call` read names a removed runner.

        The answer's summary is what every result view shows; stdout belongs to the answer.
        """
        with RemovedRunners.collecting() as names:
            answer = call()
        if answer.get("ok") is True:
            said = map(RemovedRunners.saved_message, names)
            answer["summary"] = " ".join([str(answer["summary"]), *said])
        return answer

    @classmethod
    def _run_queued_action(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs a vetted queued action inside `AdminJobs.unit_output` without temporary files."""
        return cls._with_removed_runner(lambda: cls._queued_answer(action, inputs))

    @classmethod
    def _queued_answer(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        bag: dict[str, Any] = {}
        registered: list[object] = []
        token = cls._once.set((bag, registered))
        try:
            cls._register_sidecar_secrets(action)
            handler = cls.handler(action)
            if handler is not None:
                raw = handler(inputs)
                cls._register_sidecar_secrets(action)
                ok = bool(raw.get("ok", True))
                if not ok:
                    return cls._failed_queued_answer(action, raw, registered)
                summary = str(raw.get("summary", "")) or cls._text("done")
                fields = raw.get("fields", {})
            else:
                namespace = cls.build_namespace(action, cls._resolved(action, inputs))
                cls._call_command(namespace)
                cls._register_sidecar_secrets(action)
                ok, summary, fields = True, cls._text("done"), {}
        finally:
            cls._once.reset(token)
        # Every value registered during the whole call, in every JSON type the fields may hold.
        hidden = {str(number): value for number, value in enumerate(registered)}
        return {
            "ok": ok,
            "summary": str(AdminJobs.scrub(summary, hidden)),
            "fields": AdminJobs.scrub(fields, hidden),
        }

    @classmethod
    def run_job(
        cls,
        job_id: str,
        function: Callable[..., Mapping[str, Any]],
        *,
        private_output: bool = False,
        facts: Mapping[str, Any] | None = None,
    ) -> int:
        """Runs a queued action inside the job store's streaming stdout and stderr capture.

        Args:
            job_id: The queued job's id.
            private_output: Keep raw output and exception details out of the job history.
            function: The selected action, called with restored inputs and the progress and log hooks.
            facts: Record fields the action fills in, written together with the job's end.

        Returns:
            The job's exit status.
        """

        def invoke(
            inputs: Mapping[str, Any],
            *,
            progress: Callable[[int | None, str], None],
            log: Callable[[str], None],
        ) -> Mapping[str, Any]:
            try:
                return dict(function(inputs, progress=progress, log=log))
            except SystemExit as stop:
                if stop.code in (0, None):
                    return {"ok": True}
                if isinstance(stop.code, int):
                    return {"ok": False, "summary": cls._text("exited", code=str(stop.code))}
                raise RuntimeError(str(stop.code)) from None

        return AdminJobs.execute(job_id, invoke, private_output=private_output, facts=facts)

    @classmethod
    def _unsafe_inputs(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        lists: Mapping[str, Any],
        section: Mapping[str, Any],
    ) -> dict[str, Any] | None:
        """Refuses what the runner cannot run safely: argv secrets and unchecked picks."""
        for field, value in inputs.items():
            if (action, field) in ARGV_SECRETS and value:
                return cls._refused(cls._text("argv_secret", field=field), refused="inputs")
        spec = section["actions"][action]["inputs"]
        for field, value in inputs.items():
            kind = str(spec.get(field, ""))
            # `pick:<list>` and `list:pick:<list>` alike: a pick is refused without its list.
            if PICK not in kind or value in (None, "", []):
                continue
            if kind.split(PICK, 1)[1].rstrip("?") in lists:
                continue
            chain = cls._route(action)
            option = cls._option(chain[-1][0], cls._dest(action, field)) if chain else None
            if option is None or option.choices is None:
                return cls._refused(cls._text("no_list", field=field), refused="inputs")
        return None

    @classmethod
    def _refused_inputs(
        cls, action: str, platform: str | None, closed: bool, error: AdminRefusalError
    ) -> dict[str, Any]:
        """The refusal of an action's inputs, or why the action is closed here altogether.

        No list is read for a closed action, so a picked value there cannot be told from a wrong
        one: the answer is what closes it.
        """
        grey = cls._accounts_gate(action) or cls.platform_answer(action, platform)
        return grey if closed and grey else cls._refused(str(error), refused="inputs")

    @classmethod
    def _closed_here(cls, action: str, section: Mapping[str, Any], platform: str | None) -> bool:
        """Whether this node greys the action out, whatever its inputs are."""
        by_command = cls.handler(action) is None
        return (
            PLANNED in section["actions"][action]
            or cls._accounts_gate(action) is not None
            or cls.platform_answer(action, platform) is not None
            or cls.source_answer(action) is not None
            or (by_command and (action in SECRET_OUTPUT or not cls.wired(action, {})))
        )

    @classmethod
    def _blocked(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        section: Mapping[str, Any],
        platform: str | None,
        airgapped: bool | None,
    ) -> dict[str, Any] | None:
        """The answer for an action that must not run here (planned, platform, air gap, not wired)."""
        entry = section["actions"][action]
        reason = None
        if PLANNED in entry:
            reason = cls._text("planned", spec=str(entry[PLANNED]))
        if reason is None:
            early = cls._cert_mutation_answer(action) or cls.source_answer(action)
            if early is not None:
                return early
        grey = cls.platform_answer(action, platform)
        if reason is None and grey is not None:
            return grey
        if reason is None and action in SECRET_OUTPUT and cls.handler(action) is None:
            reason = cls._text("secret_output")
        if reason is None:
            down = cls.airgap_level() != AIRGAP_OFF if airgapped is None else airgapped
            if catalogue.effective(action, inputs, section)["network"] and down:
                return cls._refused(cls._text("airgapped"), refused="airgapped")
            if cls.handler(action) is None and not cls.wired(action, inputs):
                reason = cls._text("not_wired")
        if reason is None:
            return None
        return cls._refused(reason, greyed=True, reason=reason)

    @classmethod
    def _show(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        no_source = cls.source_answer(action)
        if no_source is not None:
            return no_source
        try:
            command = cls.show_command(action, inputs)
        except AdminRefusalError as error:
            reason = str(error)
            return cls._refused(reason, greyed=True, reason=reason)
        return {
            "ok": True,
            "summary": command,
            "fields": {"command": command},
            "log": [],
            "once": {},
        }

    @classmethod
    def _execute(
        cls, action: str, inputs: Mapping[str, Any], spec: Mapping[str, Any]
    ) -> dict[str, Any]:
        return cls._with_removed_runner(lambda: cls._execute_captured(action, inputs, spec))

    @classmethod
    def _execute_captured(
        cls, action: str, inputs: Mapping[str, Any], spec: Mapping[str, Any]
    ) -> dict[str, Any]:
        secrets = [
            str(value)
            for field, value in inputs.items()
            if spec.get(field) in ("secret", "secret?") and value
        ]
        namespace: argparse.Namespace | None = None
        if cls.handler(action) is None:
            try:
                namespace = cls.build_namespace(action, cls._resolved(action, inputs))
            except AdminRefusalError as error:
                return cls._refused(str(error), refused="inputs")
        bag: dict[str, Any] = {}
        registered: list[object] = []
        token = cls._once.set((bag, registered))
        result: dict[str, Any] = {"fields": {}}
        ok, summary = True, ""
        with tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace") as sink:
            try:
                cls._register_sidecar_secrets(action)
                with cls._captured(sink):
                    result, ok, summary = cls._invoke(action, inputs, namespace)
                cls._register_sidecar_secrets(action)
            except SystemExit as stop:
                if stop.code not in (0, None):
                    ok, summary = False, cls._text("exited", code=str(stop.code))
            except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
                ok, summary = False, cls._text("failed")
            finally:
                cls._once.reset(token)
            sink.flush()
            sink.seek(0)
            text = sink.read()
        if result.get("ok") is False:
            ok = False
        hidden = [*secrets, *[t for v in registered for t in AdminJobs.secret_texts(v)]]
        log = cls._clean(text, hidden)
        if ok:  # `_with_removed_runner` says it in the summary; a command said it here too.
            notices = {RemovedRunners.saved_message(name) for name in REMOVED_RUNNERS}
            log = [line for line in log if line not in notices]
        summary = summary or (
            log[-1][:200] if log and ok else cls._text("done") if ok else cls._text("failed")
        )
        # Fields are cached with the answer once `once` is gone, so every value registered
        # during the call is hidden in them too, by type, as a queued job's result is.
        typed = {str(number): value for number, value in enumerate(registered)}
        envelope: dict[str, Any] = {
            "ok": ok,
            "summary": cls._scrub(summary, hidden),
            "fields": AdminJobs.scrub(result.get("fields", {}), typed) if ok else {},
            "log": log,
            "once": dict(bag) if ok else {},
        }
        if not ok and isinstance(result.get("refused"), str):
            envelope["refused"] = str(result["refused"])
        if not ok and result.get("greyed") is True and isinstance(result.get("reason"), str):
            envelope["greyed"] = True
            envelope["reason"] = cls._scrub(str(result["reason"]), hidden)
        return envelope

    @classmethod
    def _invoke(
        cls, action: str, inputs: Mapping[str, Any], namespace: argparse.Namespace | None
    ) -> tuple[dict[str, Any], bool, str]:
        handler = cls.handler(action)
        if handler is not None:
            result = handler(inputs)
            return result, result.get("ok", True) is True, str(result.get("summary", ""))
        assert namespace is not None
        if action == SWE_BENCH_PIN_IMAGES and getattr(namespace, "accept", None):
            from dreamference.swe_bench import swe_bench_settings

            namespace.accept = [
                item
                if any(sep in str(item) for sep in _IMAGE_REF_SEPARATORS)
                else f"{swe_bench_settings.COMMUNITY_IMAGE_REPO}:{item}"
                for item in namespace.accept
            ]
        cls._call_command(namespace)
        return {"fields": {}}, True, ""

    @classmethod
    @contextlib.contextmanager
    def _captured(cls, sink: TextIO) -> Iterator[None]:
        """Sends Python's stdout and stderr and file descriptors 1 and 2 (children) into `sink`."""
        for stream in (sys.stdout, sys.stderr):
            with contextlib.suppress(Exception):
                stream.flush()
        saved = [os.dup(1), os.dup(2)]
        try:
            os.dup2(sink.fileno(), 1)
            os.dup2(sink.fileno(), 2)
            with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
                yield
        finally:
            with contextlib.suppress(Exception):
                sink.flush()
            os.dup2(saved[0], 1)
            os.dup2(saved[1], 2)
            for fd in saved:
                os.close(fd)

    @classmethod
    def _call_command(cls, namespace: argparse.Namespace) -> None:
        from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

        DreamferenceCLIController.run_cli(args=namespace)

    @classmethod
    def _scrub(cls, text: str, secrets: list[str]) -> str:
        for secret in sorted({s for s in secrets if s}, key=len, reverse=True):
            text = text.replace(secret, SECRET_PLACEHOLDER)
        return text

    @classmethod
    def _clean(cls, text: str, secrets: list[str]) -> list[str]:
        text = cls._scrub(_ANSI.sub("", text), secrets)
        lines = [line.rstrip()[:MAX_LOG_LINE] for line in text.splitlines() if line.strip()]
        return lines[-MAX_LOG_LINES:]

    # ---- results that read this node ------------------------------------------------------

    @staticmethod
    def _duration_seconds(period: str) -> int:
        """Converts a validated catalogue duration (`30m`, `24h`, `7d`) into seconds."""
        text = period.strip()
        units = {"s": 1, "m": 60, "h": 3600, "d": 86400}
        factor = units.get(text[-1:], 1)
        digits = text[:-1] if text[-1:] in units else text
        try:
            seconds = int(digits) * factor
        except ValueError:
            return 86400
        return max(MINUTE_SECONDS, min(seconds, KEEP_HISTORY_SECONDS))

    @classmethod
    def _monitor_db_path(cls) -> Path:
        return Path.home() / MONITOR_DB_REL

    @classmethod
    def _query_series(
        cls,
        conn: sqlite3.Connection,
        period_secs: int,
        buckets: int,
        kinds: set[str] | None = None,
    ) -> list[dict[str, Any]]:
        now = int(time.time())
        start = now - period_secs
        span = max(MINUTE_SECONDS, period_secs // max(1, buckets))
        rows = conn.execute(
            "SELECT (ts / ?) * ? AS bucket, AVG(sessions), AVG(tokens_per_sec), "
            "AVG(mem_used_bytes), MAX(mem_total_bytes), AVG(temp_c), "
            "AVG(disk_used_bytes), MAX(disk_total_bytes), AVG(watts) "
            "FROM metrics WHERE ts >= ? AND ts <= ? GROUP BY ts / ? ORDER BY bucket",
            (span, span, start, now + 1, span),
        ).fetchall()
        keep: set[str] | None = None
        if kinds:
            keep = {col for kind in kinds for col in METRIC_COLUMNS.get(kind, ())}
        series: list[dict[str, Any]] = []
        names = (
            "sessions",
            "tokens_per_sec",
            "mem_used_bytes",
            "mem_total_bytes",
            "temp_c",
            "disk_used_bytes",
            "disk_total_bytes",
            "watts",
        )
        int_cols = {"mem_used_bytes", "mem_total_bytes", "disk_used_bytes", "disk_total_bytes"}
        for row in rows:
            point: dict[str, Any] = {"ts": int(row[0])}
            for idx, col in enumerate(names, start=1):
                if keep is not None and col not in keep:
                    continue
                val = row[idx]
                point[col] = (
                    None
                    if val is None
                    else (round(float(val)) if col in int_cols else round(float(val), 2))
                )
            series.append(point)
        return series

    @staticmethod
    def _parse_json_dict(raw: object) -> dict[str, Any]:
        if not isinstance(raw, str):
            return {}
        try:
            parsed = json.loads(raw)
        except ValueError:
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @classmethod
    def _read_samples_table(cls, conn: sqlite3.Connection) -> dict[str, Any]:
        rows = conn.execute(
            "SELECT item, state, detail, vals, ts FROM ("
            "SELECT item, state, detail, vals, ts, "
            "ROW_NUMBER() OVER (PARTITION BY item ORDER BY ts DESC, rowid DESC) AS position "
            "FROM samples WHERE ts >= ?) WHERE position = 1",
            (int(time.time()) - RAW_SAMPLE_SECONDS,),
        ).fetchall()
        return {
            str(item): {
                "state": str(state),
                "detail": str(detail),
                "vals": cls._parse_json_dict(raw_vals),
                "ts": int(ts),
            }
            for item, state, detail, raw_vals, ts in rows
        }

    @staticmethod
    def _read_latest_metrics(conn: sqlite3.Connection) -> dict[str, Any] | None:
        row = conn.execute(
            "SELECT ts, sessions, tokens_per_sec, mem_used_bytes, mem_total_bytes, "
            "temp_c, disk_used_bytes, disk_total_bytes, watts "
            "FROM metrics ORDER BY ts DESC LIMIT 1"
        ).fetchone()
        if row is None:
            return None
        cols = (
            "ts",
            "sessions",
            "tokens_per_sec",
            "mem_used_bytes",
            "mem_total_bytes",
            "temp_c",
            "disk_used_bytes",
            "disk_total_bytes",
            "watts",
        )
        out = dict(zip(cols, row, strict=True))
        out["ts"] = int(row[0])
        return out

    @classmethod
    def _monitor_snapshot(cls) -> dict[str, Any]:
        """Reads the latest local node-monitor state and 24h chart points when present."""
        out: dict[str, Any] = {"items": {}, "latest": None, "history": []}
        db_path = cls._monitor_db_path()
        if not db_path.is_file():
            return out
        try:
            conn = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True, timeout=1.0)
        except sqlite3.Error:
            return out
        with contextlib.closing(conn), contextlib.suppress(sqlite3.Error, OSError):
            tables = {
                str(r[0])
                for r in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type='table'"
                ).fetchall()
            }
            if TABLE_SAMPLES in tables:
                out["items"] = cls._read_samples_table(conn)
            if TABLE_METRICS in tables:
                out["latest"] = cls._read_latest_metrics(conn)
                out["history"] = cls._query_series(conn, DAY_SECONDS, CHART_BUCKETS)
        return out

    @staticmethod
    def _read_state_json(filename: str) -> dict[str, Any]:
        path = Path.home() / ADMIN_STATE_REL / filename
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return data if isinstance(data, dict) else {}

    @classmethod
    def _read_fleet_tags(cls) -> dict[str, list[str]]:
        """Reads the fleet's tags from the file `Fleet` writes.

        It never imports `Fleet`: that module is the SSH side, which the Windows and macOS runner
        must not need to answer the dashboard.
        """
        try:
            raw = json.loads(
                (Path.home() / FLEET_TAGS_REL / TAGS_STATE_FILE).read_text(encoding="utf-8")
            )
        except (OSError, ValueError):
            return {}
        if not isinstance(raw, dict):
            return {}
        return {
            str(node): sorted({tag for tag in tags if isinstance(tag, str)})
            for node, tags in raw.items()
            if isinstance(tags, list)
        }

    @staticmethod
    def _read_temperature_fallback() -> float | None:
        path = Path(THERMAL_ZONE_PATH)
        if not path.is_file():
            return None
        with contextlib.suppress(OSError, ValueError):
            return round(float(path.read_text(encoding="utf-8").strip()) / 1000.0, 1)
        return None

    @classmethod
    def _read_backup_summary(cls) -> dict[str, Any]:
        """The outcome of this node's last backup; without one, the newest archive it keeps."""
        last = AdminBackups().last_run()
        if last is not None:
            when = last.get("at")
            return {
                "state": STATE_OK if last.get("ok") is True else STATE_FAILED,
                "when": when if isinstance(when, str) else None,
                "detail": str(last.get("message", "")),
            }
        backups_dir = Path.home() / ".local/share/dreamference/backups"
        files: list[Path] = []
        with contextlib.suppress(OSError):
            if backups_dir.is_dir():
                files = [entry for entry in backups_dir.iterdir() if entry.is_file()]
        if files:
            with contextlib.suppress(OSError):
                newest = max(files, key=lambda entry: entry.stat().st_mtime)
                stamp = time.strftime("%Y-%m-%d", time.gmtime(newest.stat().st_mtime))
                return {"state": STATE_OK, "when": stamp, "detail": ""}
        return {"state": "none", "when": None, "detail": ""}

    @staticmethod
    def _supervised_telegram() -> bool:
        try:
            from dreamference.audit.egress_audit import EgressAudit

            return EgressAudit.supervised_telegram_running()
        except (ImportError, OSError):
            return False

    @staticmethod
    def _read_bridges() -> dict[str, bool]:
        bridges = dict.fromkeys(("signal", "telegram", "discord", "matrix"), False)
        if sys.platform == WINDOWS:
            # No systemd: the supervisor's sidecar state says whether Telegram runs.
            bridges["telegram"] = AdminRunner._supervised_telegram()
            return bridges
        try:
            from dreamference.audit.egress_audit import (
                CHAT_UNIT,
                MATRIX_PROXY_UNIT,
                SIGNAL_INSTANCE_PREFIX,
                SIGNAL_INSTANCE_SUFFIX,
                SIGNAL_UNIT,
                EgressAudit,
            )
        except ImportError:  # the audit package could not load; no unit to read either
            return bridges
        if shutil.which("systemctl") is None:  # no systemd (macOS): no unit to read
            bridges["telegram"] = AdminRunner._supervised_telegram()
            return bridges
        from dreamference.node.node_settings import NodeSettings

        # A pinned primary identifies a secondary on this topic branch.
        if NodeSettings.pinned_primary():
            return bridges
        bridges["telegram"] = AdminRunner._supervised_telegram()

        with contextlib.suppress(OSError):
            bridges["signal"] = EgressAudit._unit_enabled(SIGNAL_UNIT, user=False) or any(
                EgressAudit._unit_enabled(
                    f"{SIGNAL_INSTANCE_PREFIX}{name}{SIGNAL_INSTANCE_SUFFIX}", user=False
                )
                for name in EgressAudit._signal_instances()
            )
            if EgressAudit._unit_enabled(CHAT_UNIT, user=True):
                bridges["telegram"] = bridges["telegram"] or EgressAudit.telegram_configured(
                    include_node=False
                )
                bridges["discord"] = bool(EgressAudit._chat_file("discord.json").get("token"))
            if EgressAudit._unit_enabled(MATRIX_PROXY_UNIT, user=True):
                matrix = EgressAudit._chat_file("matrix.json")
                bridges["matrix"] = all(
                    matrix.get(key) for key in ("homeserver", "user_id", "access_token")
                )
        return bridges

    @classmethod
    def _dashboard_memory(cls, latest: dict[str, Any] | None) -> dict[str, float]:
        from dreamference.hardware.hardware_manager import HardwareManager

        mem = HardwareManager.get_system_memory()
        if mem.total_gb <= 0 and latest is not None and latest.get("mem_total_bytes"):
            total_gb = round(float(latest["mem_total_bytes"]) / 1e9, 2)
            used_gb = round(float(latest.get("mem_used_bytes") or 0) / 1e9, 2)
            return {
                "usedGb": used_gb,
                "totalGb": total_gb,
                "availableGb": round(max(0.0, total_gb - used_gb), 2),
            }
        return {"usedGb": mem.used_gb, "totalGb": mem.total_gb, "availableGb": mem.available_gb}

    @classmethod
    def _dashboard_gpu(cls, in_use: bool | None) -> dict[str, Any]:
        from dreamference.hardware.hardware_manager import HardwareManager

        gpu_name = "NVIDIA GB10" if HardwareManager.gb10_on_pci() else None
        return {"name": gpu_name, "inUse": in_use}

    @classmethod
    def _dashboard_problems(
        cls,
        *,
        up: bool,
        items: dict[str, Any],
        disk: tuple[bool, int],
        memory: dict[str, float],
        last_backup: dict[str, Any],
        last_update: dict[str, Any],
    ) -> list[dict[str, Any]]:
        from dreamference.hardware.metal_recipes import MetalRecipes

        problems: list[dict[str, Any]] = []
        disk_low, free_gb = disk
        if not up:
            detail = str(items.get("liveness", {}).get("detail", ""))
            problems.append({"kind": "node-down", "detail": detail})
        disk_bad = next(
            (
                entry
                for name, entry in items.items()
                if name.startswith("disk:") and entry.get("state") in BAD_PROBE_STATES
            ),
            None,
        )
        if disk_low or disk_bad is not None:
            problem: dict[str, Any] = {"kind": "disk-full"}
            if disk_low:
                problem["freeGb"] = free_gb
                problem["volume"] = "/"  # what was measured; home may be on another one
            if disk_bad is not None:
                problem["detail"] = str(disk_bad.get("detail", ""))
            problems.append(problem)
        psi_bad = next(
            (
                items[name]
                for name in ("psi", "mem_available")
                if items.get(name, {}).get("state") in BAD_PROBE_STATES
            ),
            None,
        )
        if psi_bad is not None:
            problems.append({"kind": "memory-pressure", "detail": str(psi_bad.get("detail", ""))})
        elif memory["totalGb"] > 0 and memory["availableGb"] / memory["totalGb"] < LOW_MEMORY_SHARE:
            problems.append({"kind": "memory-pressure", "availableGb": memory["availableGb"]})
        warning = MetalRecipes.warning_for(memory["totalGb"])
        if warning is not None:
            problems.append({"kind": "small-memory", "detail": warning})
        if last_backup["state"] == STATE_FAILED:
            problems.append({"kind": "backup-failed", "detail": last_backup["detail"]})
        if last_update.get("state") == STATE_FAILED or last_update.get("ok") is False:
            problems.append({"kind": "update-failed", "detail": str(last_update.get("detail", ""))})
        return problems

    @classmethod
    def dashboard_summary(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`dashboard.summary`: the node's own card, tags, sparkline and problems (section 2.2).

        Args:
            inputs: None are taken.

        Returns:
            `{"summary", "fields"}` with RQ-11.1 node card fields, tags, 24h chart points and
            active problems.
        """
        del inputs
        from dreamference.accounts.primary_writer import PrimaryWriter
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read()
        usage = shutil.disk_usage("/")
        free_gb = round(usage.free / 1e9)
        level = cls.airgap_level()
        snap = cls._monitor_snapshot()
        items: dict[str, Any] = snap["items"]
        latest: dict[str, Any] | None = snap["latest"]
        now = int(time.time())
        if latest is not None and not 0 <= now - latest["ts"] <= MINUTE_SECONDS:
            latest = None

        up = items.get("liveness", {}).get("state") != STATE_DOWN
        health = items.get("engine_health", {}).get("state")
        models = items.get("models", {})
        model_ids = models.get("vals", {}).get("ids")
        model = (
            model_ids[0]
            if isinstance(model_ids, list) and model_ids and isinstance(model_ids[0], str)
            else None
        )
        server_up = health in (STATE_OK, "degraded") or (
            health is None and models.get("state") == STATE_OK
        )
        probe = items.get("engine_counters", {})
        fresh = 0 <= now - probe.get("ts", 0) <= ENGINE_COUNTERS_MAX_AGE
        counters = probe.get("vals", {}) if fresh else {}
        running = counters.get("num_running_reqs")
        capacity = counters.get("sessions")
        sessions = max(0, round(running)) if isinstance(running, int | float) else None
        session_capacity = max(0, round(capacity)) if isinstance(capacity, int | float) else None
        gpu_in_use = sessions > 0 if sessions is not None else None
        memory = cls._dashboard_memory(latest)
        raw_temp = latest.get("temp_c") if latest is not None else None
        temperature_c = (
            round(float(raw_temp), 1)
            if isinstance(raw_temp, int | float)
            else cls._read_temperature_fallback()
        )
        raw_watts = latest.get("watts") if latest is not None else None
        watts = round(float(raw_watts), 1) if isinstance(raw_watts, int | float) else None
        last_backup = cls._read_backup_summary()
        fleet_tags = cls._read_fleet_tags()
        disk_low = usage.total > 0 and usage.free / usage.total < LOW_DISK_SHARE
        problems = cls._dashboard_problems(
            up=up,
            items=items,
            disk=(disk_low, free_gb),
            memory=memory,
            last_backup=last_backup,
            last_update=cls._read_state_json(UPDATE_STATUS_FILE),
        )
        sources = cls.source_capabilities()
        fields = {
            "nodeId": node_id,
            "up": up,
            "version": AdminUpdatePowerActions._installed_version(),
            "platform": cls.platform_name(),
            "hasSource": sources["hasSource"],
            "sources": {"codex": sources["codex"], "desktop": sources["desktop"]},
            "airgapped": level != AIRGAP_OFF,
            "airgapLevel": level,
            "model": model,
            "serverUp": server_up,
            "sessions": sessions,
            "sessionCapacity": session_capacity,
            "memory": memory,
            "gpu": cls._dashboard_gpu(gpu_in_use),
            "temperatureC": temperature_c,
            "watts": watts,
            "disk": {"freeGb": free_gb, "totalGb": round(usage.total / 1e9)},
            "accountWriterNotice": PrimaryWriter.notice(),
            "lastBackup": last_backup,
            "bridges": cls._read_bridges(),
            "tags": fleet_tags.get(node_id, []) if node_id else [],
            "fleetTags": fleet_tags,
            "history": snap["history"],
            "problems": problems,
        }
        return {"summary": f"{len(problems)} problem(s)", "fields": fields}

    @classmethod
    def metrics_history(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`metrics.history`: bucketed samples for a node and period (RQ-39.1, RQ-39.2).

        Args:
            inputs: Validated `node`, `period` and optional `kinds`.

        Returns:
            `{"summary", "fields"}` carrying `node`, `period` and `series`.
        """
        node = str(inputs.get("node", ""))
        period = str(inputs.get("period", "24h"))
        raw_kinds = inputs.get("kinds")
        kinds = (
            {str(item) for item in raw_kinds if isinstance(item, str)}
            if isinstance(raw_kinds, list)
            else None
        )
        period_secs = cls._duration_seconds(period)
        series: list[dict[str, Any]] = []
        db_path = cls._monitor_db_path()
        if db_path.is_file():
            with contextlib.suppress(sqlite3.Error, OSError):
                uri = f"file:{db_path.as_posix()}?mode=ro"
                with sqlite3.connect(uri, uri=True, timeout=1.0) as conn:
                    series = cls._query_series(conn, period_secs, HISTORY_BUCKETS, kinds)
        return {
            "summary": f"{len(series)} sample(s)",
            "fields": {"node": node, "period": period, "series": series},
        }

    @classmethod
    def fleet_tag_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.tag.set`: attaches a tag to a node on the primary (RQ-38.2)."""
        node = str(inputs["node"])
        tag = str(inputs["tag"])
        try:
            from dreamference.admin.fleet import Fleet

            # The tag file's lock needs `fcntl`, imported where it is taken: where it is missing
            # (Windows) the ImportError comes from the call, not from the module import.
            answer = Fleet.tag_set(node, tag)
        except ImportError:
            reason = cls._text("platform", platform=PLATFORM_NAMES["win32"])
            return {"ok": False, "greyed": True, "reason": reason, "summary": reason}
        return {
            "ok": bool(answer["ok"]),
            "summary": str(answer["summary"]),
            "fields": {"node": node, "tags": list(answer["tags"])},
        }

    @classmethod
    def fleet_tag_remove(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.tag.remove`: removes a tag from a node on the primary (RQ-38.2)."""
        node = str(inputs["node"])
        tag = str(inputs["tag"])
        try:
            from dreamference.admin.fleet import Fleet

            # The tag file's lock needs `fcntl`, imported where it is taken: where it is missing
            # (Windows) the ImportError comes from the call, not from the module import.
            answer = Fleet.tag_remove(node, tag)
        except ImportError:
            reason = cls._text("platform", platform=PLATFORM_NAMES["win32"])
            return {"ok": False, "greyed": True, "reason": reason, "summary": reason}
        return {
            "ok": bool(answer["ok"]),
            "summary": str(answer["summary"]),
            "fields": {"node": node, "tags": list(answer["tags"])},
        }

    @classmethod
    def server_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Projects model host telemetry for the authorized Admin status action."""
        from dreamference.cli.monitor_command import MonitorCommand
        from dreamference.node.node_advertiser import NodeAdvertiser

        binary = MonitorCommand.executable()
        summary = "Model server readings unavailable"
        port = NodeAdvertiser.model_port()
        fields: dict[str, Any] = {"port": port}
        if binary is None:
            return {"summary": summary, "fields": fields}
        try:
            status = subprocess.run(
                [binary, "status", "--json", "--server", "--port", str(port)],
                capture_output=True,
                text=True,
                check=True,
                timeout=15,
            )
            items = {item["name"]: item for item in json.loads(status.stdout)["items"]}
            health = items.get("engine_health", {}).get("state")
            engine = items.get("engine_counters", {}).get("values", {})
            fields.update(
                sessions=engine.get("sessions_resident"),
                running=engine.get("num_running_reqs"),
                queue=engine.get("num_queue_reqs"),
                mem_available_bytes=items.get("mem_available", {}).get("values", {}).get("bytes"),
            )
            summary = "Model server readings"
        except (
            OSError,
            subprocess.SubprocessError,
            ValueError,
            KeyError,
            TypeError,
            AttributeError,
        ):
            return {"summary": summary, "fields": {"port": port}}
        try:
            metrics = subprocess.run(
                [binary, "metrics", "--days", "1"],
                capture_output=True,
                text=True,
                check=True,
                timeout=5,
            )
            current = json.loads(metrics.stdout).get("current") or {}
            fields["tokens_per_sec"] = current.get("tokens_per_sec")
        except (OSError, subprocess.SubprocessError, ValueError, AttributeError):
            pass
        # The monitor is aggregate-only. Return only these numeric fields and the health enum.
        fields = {
            key: value
            for key, value in fields.items()
            if type(value) in (int, float) and 0 <= value < float("inf")
        }
        if health in ("ok", "degraded", "down"):
            fields["health"] = health
        fields.update(cls._page_pool(port))
        return {"summary": summary, "fields": fields}

    @classmethod
    def _page_pool(cls, port: int) -> dict[str, int]:
        """Reads only the page gauges, from the engine behind the selected node's local gate."""
        from dreamference.vllm_server.model_gate import ModelGate

        connection = http.client.HTTPConnection("127.0.0.1", ModelGate.engine_port(port), timeout=2)
        try:
            connection.request("GET", "/metrics", headers={"Connection": "close"})
            with connection.getresponse() as response:
                if response.status != http.client.OK:
                    return {}
                body = response.read(MAX_REQUEST_BYTES + 1)
        except (OSError, http.client.HTTPException):
            return {}
        finally:
            connection.close()
        if len(body) > MAX_REQUEST_BYTES:
            return {}
        gauges = {
            match[1].decode("ascii"): int(match[2])
            for line in body.splitlines()
            if (match := PAGE_GAUGES.fullmatch(line))
        }
        total, free = gauges.get("kv_pages_total"), gauges.get("kv_pages_free")
        return gauges if total is not None and free is not None and 0 <= free <= total else {}

    @classmethod
    def server_logs(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Tails bounded Docker lifecycle events, with no request logs or container attributes."""
        from dreamference.admin import start_failure
        from dreamference.node.node_advertiser import NodeAdvertiser

        events = ("start", "stop", "restart", "oom", SERVER_EXIT)
        now = int(time.time())
        container = ""
        try:
            # Inside: a configured port nobody can read costs the events, never the known failure.
            port = inputs.get("port") or NodeAdvertiser.model_port()
            container = f"dreamference-vllm-{port}"
            output = start_failure.docker_events(
                [
                    "docker",
                    "events",
                    "--since",
                    str(now - 900),
                    "--until",
                    str(now),
                    "--filter",
                    "type=container",
                    "--filter",
                    f"container={container}",
                    *[argument for event in events for argument in ("--filter", f"event={event}")],
                    "--format",
                    '{{index .Actor.Attributes "name"}} {{.Action}} {{index .Actor.Attributes "exitCode"}}',
                ],
                timeout=5,
            )
        except (OSError, ValueError, subprocess.SubprocessError):
            output = None
        tail = []
        for line in (output or "").splitlines():
            name, _, entry = line.partition(" ")
            event, _, exit_code = entry.partition(" ")
            if (
                name == container
                and event in events
                and (event != SERVER_EXIT or exit_code.strip() != SUCCESS_EXIT)
            ):
                tail.append(event)
        fields = cls._last_start_failure() if start_failure.recovery_enabled() else {}
        if output is not None:
            fields["events"] = tail[-min(inputs["lines"], 100) :]
        return {
            "summary": "Server events" if output is not None else "Server events unavailable",
            "fields": fields,
        }

    @classmethod
    def _last_start_failure(cls) -> dict[str, Any]:
        """Classify the latest failed start from its own bounded log and recorded inputs.

        A container event cannot be tied to one start attempt, so only the attempt's own log names
        a cause. A recorded port that is no port gives no failure; an omitted one is the CLI's
        default. Only the cause, the port, the context, the platform's smallest context and the
        settings a retry repeats leave here; an attempt those cannot describe gets no settings, and
        a platform that cannot be read gives no smallest context.
        """
        from dreamference.admin import start_failure
        from dreamference.admin.jobs import CONTEXT_FIELD, STATE_FAILED, AdminJobs
        from dreamference.config.ports import DEFAULT_MODEL_PORT
        from dreamference.hardware import gpu_platform

        starts = [
            record for record in AdminJobs.records() if record.get("action") == SERVER_START_ACTION
        ]
        # Two starts nothing puts in order (records from before `created_ns`) have no newest one.
        tied = len({AdminJobs.creation_order(start) for start in starts[:2]}) < len(starts[:2])
        if not starts or tied or starts[0].get("state") != STATE_FAILED:
            return {}
        record = starts[0]
        try:
            text = AdminJobs.read_log_tail(record["id"], start_failure.TAIL_BYTES)
        except (OSError, KeyError, ValueError):
            text = ""
        inputs = record.get("inputs", {})
        if not isinstance(inputs, Mapping):
            return {}
        attempted = inputs.get("port", DEFAULT_MODEL_PORT)
        cause = start_failure.classify(text)
        if not cause or type(attempted) is not int or not 1 <= attempted <= MAX_TCP_PORT:
            return {}
        context = start_failure.attempted_context(record.get(CONTEXT_FIELD))
        settings = start_failure.retry_settings(inputs)
        smallest = None
        with contextlib.suppress(OSError, ValueError):
            smallest = gpu_platform.smallest_context()
        return {
            "failure": cause,
            "failed_port": attempted,
            **({"failed_context": context} if context is not None else {}),
            **({"min_context": smallest} if smallest is not None else {}),
            **({"failed_settings": settings} if settings is not None else {}),
        }

    @classmethod
    def energy_show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Returns the node monitor's energy data and the current background quiet hours."""
        from dreamference.cli.monitor_command import MonitorCommand
        from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours

        span = BackgroundQuietHours.read()
        quiet_hours = {"from": f"{span[0]:%H:%M}", "to": f"{span[1]:%H:%M}"} if span else None
        days = _ENERGY_DAYS.get(inputs["period"])
        if days is None:
            raise ValueError("The requested energy period is unavailable")
        binary = MonitorCommand.executable()
        if binary is not None:
            try:
                result = subprocess.run(
                    [binary, "metrics", "--days", days],
                    capture_output=True,
                    text=True,
                    check=True,
                    timeout=10,
                )
                report = json.loads(result.stdout)
                if isinstance(report["series"], list) and isinstance(
                    report["energy_per_day"], list
                ):
                    return {
                        "summary": "Energy readings",
                        "fields": {
                            "series": report["series"],
                            "energy_per_day": report["energy_per_day"],
                            "current": report.get("current"),
                            "quiet_hours": quiet_hours,
                        },
                    }
            except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
                pass
        return {
            "summary": "Energy readings unavailable",
            "fields": {
                "quiet_hours": quiet_hours,
                "telemetry_unavailable": True,
                "telemetry_reason_code": "no_telemetry",
            },
        }

    @classmethod
    def quiet_hours_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Changes the node's background quiet hours and explains how to undo it."""
        from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours

        start, end = inputs["from"], inputs["to"]
        previous = BackgroundQuietHours.set(start, end)
        summary = (
            "Background quiet hours are off."
            if start == end
            else f"Background quiet hours set to {start}-{end} UTC."
        )
        if previous is not None:
            summary += f" To undo, set {previous[0]:%H:%M}-{previous[1]:%H:%M} UTC."
        elif start != end:
            summary += " To undo, use Clear quiet hours."
        return {"summary": summary}

    @classmethod
    def _read_forge_secrets(cls) -> list[str]:
        """Reads stored Forge secret literals on this node for scrubbing without emitting `once`."""
        from dreamference.forge.forge_phone import ForgePhone
        from dreamference.forge.forge_settings import ForgeSettings

        found: list[str] = []
        for name in _FORGE_SECRET_FILES:
            secret = ForgeSettings.read_secret(name)
            if secret:
                found.append(secret)
        try:
            phone_secret = ForgePhone.token_path().read_text().strip()
        except OSError:
            phone_secret = ""
        if phone_secret:
            found.append(phone_secret)
        return found

    @classmethod
    def _register_forge_secrets(cls) -> None:
        """Registers stored Forge secrets for log/field scrubbing without emitting `once`."""
        state = cls._once.get()
        if state is None:
            return
        _bag, registered = state
        for secret in cls._read_forge_secrets():
            registered.extend(AdminJobs.secret_values(secret))

    @classmethod
    def _forge_backup_fields(cls, role: str | None) -> dict[str, Any]:
        """Projects sanitized Forge backup status without arbitrary on-disk error strings."""
        from dreamference.forge.forge_backup import NOT_CONFIRMED, SET_NAME, ForgeBackup
        from dreamference.forge.forge_settings import ROLE_RECORD

        latest = ForgeBackup.latest() if role != ROLE_RECORD else None
        latest_held = (
            latest.name if latest is not None and SET_NAME.fullmatch(latest.name) else None
        )
        warning = ForgeBackup.destination_warning()[0] if role == ROLE_RECORD else None
        raw = ForgeBackup.status()
        if not isinstance(raw, Mapping):
            return {
                "recorded": False,
                "ok": None,
                "at": None,
                "set": None,
                "sentTo": [],
                "errorCode": None,
                "latestHeld": latest_held,
                "destinationWarning": warning,
                "savedToFolder": False,
            }
        ok = raw.get("ok") if isinstance(raw.get("ok"), bool) else None
        raw_at = raw.get("at")
        at = (
            int(raw_at)
            if isinstance(raw_at, (int, float))
            and not isinstance(raw_at, bool)
            and 0 <= raw_at < float("inf")
            else None
        )
        raw_set = raw.get("set")
        set_name = raw_set if isinstance(raw_set, str) and SET_NAME.fullmatch(raw_set) else None
        raw_sent = raw.get("sent_to")
        sent_to = (
            [
                item
                for item in raw_sent[:_FORGE_SENT_LIMIT]
                if isinstance(item, str) and _FORGE_SAFE_NAME.fullmatch(item)
            ]
            if isinstance(raw_sent, list)
            else []
        )
        raw_error = str(raw.get("error") or "")
        error_code: str | None = None
        if ok is not True and raw_error:
            if raw_error == _FORGE_DUMP_FAILED:
                error_code = "dump_failed"
            elif raw_error == NOT_CONFIRMED or _FORGE_INCOMPLETE_COPIES.fullmatch(raw_error):
                error_code = "incomplete_copies"
            else:
                error_code = "failed"
        elif ok is False:
            error_code = "failed"
        return {
            "recorded": True,
            "ok": ok,
            "at": at,
            "set": set_name,
            "sentTo": sent_to,
            "errorCode": error_code,
            "latestHeld": latest_held,
            "destinationWarning": warning,
            "savedToFolder": raw.get("saved_to_folder") is True,
        }

    @classmethod
    def _forge_mirror_fields(cls) -> dict[str, Any]:
        """Projects GitHub mirror aggregate counts without account names or raw hook text."""
        from dreamference.forge.forge_github_mirror import ForgeGithubMirror

        enabled = bool(ForgeGithubMirror.settings().get("enabled"))
        last = ForgeGithubMirror.status()
        if not isinstance(last, Mapping):
            return {
                "enabled": enabled,
                "at": None,
                "ok": None,
                "stopped": False,
                "failedCount": 0,
                "heldCount": 0,
            }
        raw_at = last.get("at")
        at = (
            int(raw_at)
            if isinstance(raw_at, (int, float))
            and not isinstance(raw_at, bool)
            and 0 <= raw_at < float("inf")
            else None
        )
        stopped = bool(last.get("stopped"))
        repos = last.get("repositories")
        entries = (
            [entry for entry in repos.values() if isinstance(entry, Mapping)]
            if isinstance(repos, Mapping)
            else []
        )
        failed_count = sum(1 for entry in entries if not entry.get("ok"))
        held_count = sum(
            len(entry.get("held") or {})
            for entry in entries
            if isinstance(entry.get("held"), Mapping)
        )
        return {
            "enabled": enabled,
            "at": at,
            "ok": not stopped and failed_count == 0,
            "stopped": stopped,
            "failedCount": failed_count,
            "heldCount": held_count,
        }

    @classmethod
    def _forge_lifecycle_fields(cls) -> dict[str, Any]:
        """Projects the node's current Forge lifecycle state."""
        from dreamference.forge.forge_container import ForgeContainer
        from dreamference.forge.forge_settings import ROLES, ForgeSettings

        enabled = ForgeSettings.enabled()
        raw_role = ForgeSettings.role()
        role = raw_role if raw_role in ROLES else None
        running = False
        if role is not None:
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                running = bool(ForgeContainer.running())
        return {
            "state": "on" if enabled and running else "off",
            "enabled": enabled,
            "running": running,
            "role": role,
        }

    @classmethod
    def _forge_repositories(cls, running: bool) -> tuple[list[dict[str, Any]], bool]:
        """Reads non-secret repository descriptors when the Forge container runs."""
        from dreamference.forge.forge_mirrors import ForgeMirrors
        from dreamference.forge.forge_repositories import ForgeRepositories

        if not running:
            return [], False
        try:
            raw_repos = ForgeRepositories.all()
        except (
            OSError,
            subprocess.SubprocessError,
            RuntimeError,
            ValueError,
            TypeError,
            KeyError,
        ):
            return [], False
        entries = sorted(
            (item for item in raw_repos if isinstance(item, Mapping)),
            key=lambda item: str(item.get("full_name", "")),
        )[:_FORGE_REPO_LIMIT]
        repositories = [
            {
                "name": full_name,
                "private": ForgeRepositories.never_mirrored(dict(repo)),
                "archived": bool(repo.get("archived")),
                "mirror": ForgeMirrors.working(dict(repo)),
            }
            for repo in entries
            if _FORGE_REPO_NAME.fullmatch(full_name := str(repo.get("full_name") or ""))
        ]
        return repositories, True

    @classmethod
    def forge_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`forge.status`: structured per-node Forge state without credentials."""
        del inputs
        from dreamference.config.ports import WEB_PORT
        from dreamference.forge.forge_container import ForgeContainer
        from dreamference.forge.forge_move import ForgeMove
        from dreamference.forge.forge_service import ForgeService
        from dreamference.forge.forge_settings import ROLE_MIRROR, ROLE_RECORD, ROLES, ForgeSettings
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_settings import NodeSettings

        cls._register_forge_secrets()
        enabled = ForgeSettings.enabled()
        raw_state = ForgeSettings.state()
        raw_role = raw_state.get("role")
        role = str(raw_role) if raw_role in ROLES else None
        running = False
        if role is not None:
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                running = bool(ForgeContainer.running())
        frozen = ForgeMove.frozen_flag().exists()
        raw_node_id = NodeIdentity.read()
        node_id = (
            raw_node_id
            if isinstance(raw_node_id, str) and _FORGE_SAFE_NAME.fullmatch(raw_node_id)
            else None
        )
        raw_host = ForgeService.host_name().strip()
        host = raw_host.lower() if _FORGE_HOST_LABEL.fullmatch(raw_host) else None
        web_shared = bool(NodeSettings.load().get("web"))
        owner_ready = bool(ForgeSettings.read_secret("owner-password"))
        record_name: str | None = None
        if role == ROLE_MIRROR:
            candidate = str(
                raw_state.get("record_name") or raw_state.get("record_node") or ""
            ).strip()
            record_name = candidate if _FORGE_SAFE_NAME.fullmatch(candidate) else None
        repositories, repositories_readable = cls._forge_repositories(running)
        fields: dict[str, Any] = {
            "nodeId": node_id,
            "host": host,
            "webPort": WEB_PORT,
            "webShared": web_shared,
            "enabled": enabled,
            "role": role,
            "running": running,
            "frozen": frozen,
            "ownerReady": owner_ready,
            "recordName": record_name,
            "repositories": repositories,
            "repositoryCount": len(repositories) if repositories_readable else None,
            "repositoriesReadable": repositories_readable,
            "backup": cls._forge_backup_fields(role),
            "githubMirror": cls._forge_mirror_fields() if role == ROLE_RECORD else None,
        }
        summary = f"Forge {'on' if enabled else 'off'} ({role or 'not set up'})"
        return {"summary": summary, "fields": fields}

    @classmethod
    def forge_storage(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`forge.storage`: disk use by kind, budget warnings, and sanitized backup state."""
        del inputs
        from dreamference.forge.forge_settings import BUDGET_GB, ROLES, ForgeSettings
        from dreamference.forge.forge_storage import ForgeStorage

        cls._register_forge_secrets()
        raw_role = ForgeSettings.role()
        role = raw_role if raw_role in ROLES else None
        usage = ForgeStorage.usage()
        clean_usage = {
            key: max(0, int(usage.get(key, 0)))
            for key in ("repositories", "logs_artefacts", "dumps", "other", "total")
        }
        free_gb = round(max(0.0, ForgeStorage.free_gb()), 2)
        return {
            "summary": "Forge storage and backup state",
            "fields": {
                "usage": clean_usage,
                "freeGb": free_gb,
                "budgetGb": BUDGET_GB,
                "warnings": list(ForgeStorage.warnings(clean_usage)),
                "backup": cls._forge_backup_fields(role),
            },
        }

    @classmethod
    def forge_on(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`forge.on`: starts Forge without emitting or printing credentials."""
        del inputs
        from dreamference.forge.forge_service import ForgeService

        cls._register_forge_secrets()
        ok = ForgeService.on(show_password=False) == 0
        cls._register_forge_secrets()
        if not ok:
            why = ForgeService.last_failure.removesuffix(".")
            summary = f"Could not start Forge: {why}." if why else "Could not start Forge."
            return {"ok": False, "summary": summary, "fields": {}}
        return {
            "ok": True,
            "summary": "Forge is on.",
            "fields": cls._forge_lifecycle_fields(),
        }

    @classmethod
    def forge_off(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`forge.off`: stops Forge units and advertisement while keeping repository data."""
        del inputs
        from dreamference.forge.forge_service import ForgeService

        cls._register_forge_secrets()
        ok = ForgeService.off() == 0
        if not ok:
            return {"ok": False, "summary": "Could not stop Forge.", "fields": {}}
        return {
            "ok": True,
            "summary": "Forge is off.",
            "fields": cls._forge_lifecycle_fields(),
        }

    # ---- Endpoints and node Report reads (row X15, part 1) ---------------------------------

    @classmethod
    def _endpoint_host(cls) -> str:
        import socket

        with contextlib.suppress(OSError):
            resolved = socket.gethostbyname(socket.gethostname())
            if resolved:
                return resolved
        return "localhost"

    @classmethod
    def endpoints_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`endpoints`: structured `/v1` API endpoints and base URLs without table stdout."""
        del inputs
        from dreamference.config.ports import DEFAULT_MODEL_PORT
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.vllm_server import DEFAULT_DIFFUSION_PORT

        local_ip = cls._endpoint_host()

        items: list[dict[str, Any]] = [
            {
                "id": "/v1/models",
                "endpoint": "/v1/models",
                "method": "GET",
                "description": "List available models",
            },
            {
                "id": "/v1/chat/completions",
                "endpoint": "/v1/chat/completions",
                "method": "POST",
                "description": "Chat completions",
            },
            {
                "id": "/v1/completions",
                "endpoint": "/v1/completions",
                "method": "POST",
                "description": "Legacy text completions",
            },
            {
                "id": "/v1/embeddings",
                "endpoint": "/v1/embeddings",
                "method": "POST",
                "description": "Text embeddings (if supported)",
            },
            {
                "id": "/health",
                "endpoint": "/health",
                "method": "GET",
                "description": "vLLM server health (if enabled)",
            },
        ]
        diffusion = bool(ModelMatrixRegistry.diffusion_enabled())
        base_local = f"http://localhost:{DEFAULT_MODEL_PORT}/v1"
        base_lan = f"http://{local_ip}:{DEFAULT_MODEL_PORT}/v1"
        diffusion_url = f"http://localhost:{DEFAULT_DIFFUSION_PORT}/v1" if diffusion else None
        return {
            "summary": f"Model API endpoints at {base_lan}.",
            "fields": {
                "baseUrlLocal": base_local,
                "baseUrlLan": base_lan,
                "diffusionEnabled": diffusion,
                "diffusionUrl": diffusion_url,
                "items": items,
            },
        }

    @classmethod
    def _local_node_status_report(cls) -> dict[str, Any]:
        from dreamference.node.node_advertiser import NodeAdvertiser
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_service_file import NodeServiceFile
        from dreamference.node.node_settings import NodeSettings

        settings = NodeSettings.load()
        node_id = NodeIdentity.read()
        records = NodeServiceFile.read()
        web_available = bool(NodeAdvertiser.ragon_web_available())
        try:
            searxng = NodeAdvertiser.searxng_published_address()
        except FileNotFoundError:
            searxng = "unknown (no Docker client)"
        found = list(NodeBrowser.browse())
        advertised = bool(settings["advertise"])
        web_enabled = bool(settings["web"])
        items: list[dict[str, Any]] = [
            {
                "id": node_id or "self",
                "kind": "self",
                "nodeId": node_id,
                "advertised": advertised,
                "webEnabled": web_enabled,
                "webAvailable": web_available,
                "servicePublished": records is not None,
                "searxngAddress": searxng,
            }
        ]
        for idx, peer in enumerate(found):
            items.append(
                {
                    "id": str(peer.get("node") or peer.get("name") or f"seen-{idx}"),
                    "kind": "seen",
                    "name": str(peer.get("name") or ""),
                    "address": str(peer.get("address") or ""),
                    "port": peer.get("port"),
                    "state": str(peer.get("state") or "unknown"),
                    "version": str(peer.get("version") or ""),
                    "platform": str(peer.get("platform") or ""),
                    "isSelf": bool(node_id and peer.get("node") == node_id),
                }
            )
        summary = (
            "This node is advertised on the local network."
            if advertised
            else "This node is not advertised on the local network."
        )
        return {
            "summary": summary,
            "fields": {
                "nodeId": node_id,
                "advertised": advertised,
                "webEnabled": web_enabled,
                "webAvailable": web_available,
                "serviceRecords": dict(records) if isinstance(records, Mapping) else None,
                "searxngAddress": searxng,
                "seen": found,
                "items": items,
            },
        }

    @classmethod
    def _paired_node_api_status(cls, name: str, target_id: str, target_name: str) -> dict[str, Any]:
        from urllib.parse import quote

        from dreamference.node.node_api_command import NodeApiCommand
        from dreamference.node.node_api_route import NodeApiRoute

        held = NodeApiRoute.credential(target_id)
        if held is None:
            return {"ok": False, "summary": f"{name}: node key is unavailable.", "fields": {}}
        path = f"/api/admin/v1/nodes/{quote(target_id, safe='')}/server"
        try:
            code, raw = NodeApiRoute.send(
                held, "GET", path, None, {}, timeout=NodeApiCommand.COMMAND_TIMEOUT_S
            )
        except OSError:
            return {"ok": False, "summary": f"{name}: node API unreachable.", "fields": {}}
        if code != http.client.OK:
            return {"ok": False, "summary": f"{name}: HTTP {code}.", "fields": {}}
        try:
            body = json.loads(raw)
        except (ValueError, RecursionError):
            body = None
        if not isinstance(body, Mapping):
            return {"ok": False, "summary": f"{name}: unreadable node API reply.", "fields": {}}
        row = {
            "id": target_id,
            "name": target_name,
            "transport": "api",
            "online": body.get("online"),
            "health": body.get("health"),
            "port": body.get("port"),
            "sessions": body.get("sessions"),
        }
        return {
            "summary": f"{target_name}: {body.get('health') or 'ok'}.",
            "fields": {"node": target_id, "name": target_name, "transport": "api", "items": [row]},
        }

    @classmethod
    def node_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.status`: structured advertisement status locally, or paired-node status by name."""
        raw_name = inputs.get("name")
        if not raw_name:
            return cls._local_node_status_report()
        from dreamference.node.node_api_route import NodeApiRoute
        from dreamference.node.node_pairing import NodePairing

        name = str(raw_name)
        record = NodePairing.find(name)
        if record is None:
            return {"ok": False, "summary": f"{name} is not a paired node.", "fields": {}}
        target_id = str(record["node"])
        target_name = str(record.get("name") or name)
        verdict, reason = NodeApiRoute.settle(target_id, "status")
        if verdict == NodeApiRoute.STOP:
            return {"ok": False, "summary": f"{name}: {reason}.", "fields": {}}
        if verdict == NodeApiRoute.API:
            return cls._paired_node_api_status(name, target_id, target_name)
        reply = NodePairing.run(record, "status", capture=True)
        if reply.returncode != 0:
            return {"ok": False, "summary": f"{name}: status check failed.", "fields": {}}
        lines = [ln.strip() for ln in (reply.stdout or "").splitlines() if ln.strip()]
        items = (
            [{"id": f"line-{idx}", "node": target_name, "text": ln} for idx, ln in enumerate(lines)]
            if lines
            else [{"id": target_id, "node": target_name, "status": "ok"}]
        )
        return {
            "summary": lines[-1][:200] if lines else f"{target_name}: ok.",
            "fields": {"node": target_id, "name": target_name, "transport": "ssh", "items": items},
        }

    @classmethod
    def node_id_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.id`: reads the stable node UUID without mutating disk when absent."""
        del inputs
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read()
        present = node_id is not None
        return {
            "summary": node_id if node_id else "This machine has no node id yet.",
            "fields": {
                "nodeId": node_id,
                "present": present,
                "items": [{"id": node_id or "self", "nodeId": node_id, "present": present}],
            },
        }

    @staticmethod
    def _parse_node_job_line(
        line: str, node_name: str, fallback_index: int
    ) -> dict[str, Any] | None:
        if not line.startswith("{"):
            return None
        try:
            job = json.loads(line)
        except ValueError:
            return None
        if not isinstance(job, Mapping):
            return None
        cmd = job.get("command")
        cmd_str = " ".join(str(part) for part in cmd) if isinstance(cmd, list) else str(cmd or "")
        return {
            "id": str(job.get("id") or f"job-{fallback_index}"),
            "node": node_name,
            "status": str(job.get("status") or ""),
            "command": cmd_str,
            "branch": job.get("branch"),
            "outFiles": job.get("out_files", 0),
            "pruneAfter": job.get("prune_after"),
        }

    @classmethod
    def node_jobs_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.jobs`: structured job rows across one or all paired nodes."""
        from dreamference.node.node_pairing import NodePairing

        raw_name = inputs.get("name")
        if raw_name:
            name = str(raw_name)
            found = NodePairing.find(name)
            if found is None:
                return {"ok": False, "summary": f"{name} is not a paired node.", "fields": {}}
            records = [found]
        else:
            records = list(NodePairing.paired())
        if not records:
            return {
                "summary": "No node is paired.",
                "fields": {"items": [], "unreachable": []},
            }
        items: list[dict[str, Any]] = []
        unreachable: list[dict[str, Any]] = []
        for record in records:
            node_name = str(record.get("name") or record.get("node") or "")
            answer = NodePairing.run(record, "job-list")
            if answer.returncode != 0:
                unreachable.append(
                    {"node": node_name, "error": (answer.stderr or "").strip()[-100:]}
                )
                continue
            for line in (answer.stdout or "").splitlines():
                parsed = cls._parse_node_job_line(line, node_name, len(items))
                if parsed is not None:
                    items.append(parsed)
        return {
            "summary": f"{len(items)} job(s) across {len(records)} paired node(s).",
            "fields": {"items": items, "unreachable": unreachable},
        }

    @classmethod
    def node_logs_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.logs`: structured log lines captured for a sent remote node job."""
        from dreamference.node.node_job_sender import NodeJobSender
        from dreamference.node.node_pairing import NodePairing

        job_id = str(inputs["job"])
        sent = NodeJobSender._sent(job_id)
        record = NodePairing.find(sent["node"]) if sent else None
        if sent is None or record is None:
            return {
                "ok": False,
                "summary": f"No job {job_id} was sent from this machine to a paired node.",
                "fields": {},
            }
        answer = NodePairing.run(record, f"job-logs {job_id}", capture=True)
        if answer.returncode != 0:
            return {
                "ok": False,
                "summary": f"Could not read logs for job {job_id}.",
                "fields": {},
            }
        raw_lines = (answer.stdout or "").splitlines()[-MAX_LOG_LINES:]
        node_name = str(record.get("name") or sent["node"])
        items = [
            {"id": f"line-{idx}", "line": idx + 1, "text": line[:MAX_LOG_LINE]}
            for idx, line in enumerate(raw_lines)
        ]
        return {
            "summary": f"{len(items)} log line(s) for job {job_id}.",
            "fields": {"job": job_id, "node": node_name, "items": items},
        }

    @classmethod
    def node_power_config_show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.power-config.show`: structured plug definitions and paired-node power mappings."""
        del inputs
        from dreamference.node.node_power_settings import NodePowerSettings

        config = NodePowerSettings.load()
        plugs = config["plugs"]
        nodes = config["nodes"]
        items: list[dict[str, Any]] = [
            {
                "id": f"plug:{name}",
                "kind": "plug",
                "name": name,
                "brand": plug.get("kind"),
                "host": plug.get("host"),
                "channel": plug.get("channel"),
                "generation": plug.get("generation"),
            }
            for name, plug in sorted(plugs.items())
        ]
        items.extend(
            {
                "id": f"node:{name}",
                "kind": "node",
                "name": name,
                "plug": mapping.get("plug"),
                "via": mapping.get("via"),
            }
            for name, mapping in sorted(nodes.items())
        )
        return {
            "summary": f"{len(plugs)} plug(s), {len(nodes)} node assignment(s).",
            "fields": {"plugs": plugs, "nodes": nodes, "items": items},
        }

    @classmethod
    def node_provision_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.provision`: manual-root provisioning plan and CLI command without SSH prompts."""
        from dreamference.node.node_pairing import NodePairing
        from dreamference.node.node_provisioner import NodeProvisioner

        try:
            command = cls.show_command("node.provision", inputs)
        except AdminRefusalError as error:
            return cls._refused(str(error), refused="inputs")
        all_nodes = bool(inputs.get("all"))
        raw_nodes = inputs.get("nodes")
        hosts = (
            [str(r.get("name") or r.get("node") or "") for r in NodePairing.paired()]
            if all_nodes
            else [str(item) for item in raw_nodes]
            if isinstance(raw_nodes, list)
            else []
        )
        model = str(inputs.get("model") or NodeProvisioner.configured_model() or "")
        model_source = str(inputs.get("modelSource") or "copy")
        role = inputs.get("role")
        dry_run = bool(inputs.get("dryRun"))
        targets = hosts or (["all"] if all_nodes else [])
        items = [
            {
                "id": host,
                "host": host,
                "model": model,
                "modelSource": model_source,
                "role": role,
                "dryRun": dry_run,
                "command": command,
            }
            for host in targets
        ]
        return {
            "summary": command,
            "fields": {
                "command": command,
                "manual": command,
                "all": all_nodes,
                "hosts": hosts,
                "model": model,
                "modelSource": model_source,
                "role": role,
                "dryRun": dry_run,
                "items": items,
            },
        }

    @classmethod
    def node_prepare_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.prepare`: read-only inspection of missing root preparation steps on this node."""
        del inputs
        import getpass

        from dreamference.node import node_prepare
        from dreamference.node.node_prepare import NodePrepare

        command = "sudo ragon-admin node prepare"
        user = NodePrepare.user() or getpass.getuser()
        raw_steps = (
            NodePrepare.steps(user)
            if getattr(node_prepare, "grp", None) is not None
            and getattr(node_prepare, "pwd", None) is not None
            else []
        )
        items: list[dict[str, Any]] = []
        for idx, step in enumerate(raw_steps):
            cmds = [
                shlex.join(str(part) for part in argv)
                for argv in (step.get("commands") or [])
                if isinstance(argv, list)
            ]
            items.append(
                {
                    "id": str(step.get("name") or f"step-{idx}"),
                    "name": str(step.get("name") or ""),
                    "why": str(step.get("why") or ""),
                    "command": "; ".join(cmds) if cmds else None,
                    "manual": step.get("manual"),
                }
            )
        ready = len(items) == 0
        summary = (
            f"Node is ready for {user}."
            if ready
            else f"{len(items)} preparation step(s) needed; run `{command}`."
        )
        return {
            "summary": summary,
            "fields": {
                "user": user,
                "ready": ready,
                "command": command,
                "manual": command,
                "steps": raw_steps,
                "items": items,
            },
        }

    # ---- Developer source capability and SWE-bench status (row A55) ------------------------

    @staticmethod
    def is_developer_action(action: str) -> bool:
        """Whether `action` belongs to the Developer area gated on source presence (RQ-26.1-2)."""
        return (
            action == DESKTOP_BUILD
            or action in DEVELOPER_CODEX_ACTIONS
            or action.startswith(SWE_BENCH_PREFIX)
        )

    @classmethod
    def source_capabilities(cls) -> dict[str, bool]:
        """Source checkouts present beside this node's Python package (RQ-26.1)."""
        from dreamference.chat.desktop_runner import DesktopRunner
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        try:
            codex = bool(CodexBrandedBuilder.has_source())
            desktop = bool(DesktopRunner.has_source())
        except OSError:
            codex = False
            desktop = False
        return {
            "hasSource": codex or desktop,
            "codex": codex,
            "desktop": desktop,
        }

    @classmethod
    def source_answer(cls, action: str) -> dict[str, Any] | None:
        """Fail-closed refusal when a Developer action targets an install lacking its source."""
        if not cls.is_developer_action(action):
            return None
        caps = cls.source_capabilities()
        present = caps["desktop"] if action == DESKTOP_BUILD else caps["codex"]
        if present:
            return None
        return cls._refused(cls._text("no_source"), refused="no_source")

    @staticmethod
    def _valid_pick_token(item: str) -> bool:
        """Matches `policy.json` picker item constraints: 1..256 chars, single safe segment."""
        return (
            1 <= len(item) <= MAX_PICK_TOKEN_LEN
            and not any(sep in item for sep in _PICK_FORBIDDEN_CHARS)
            and item not in (".", "..")
            and not any(ord(ch) < MIN_PRINTABLE_ASCII or ord(ch) == ASCII_DEL for ch in item)
        )

    @classmethod
    def _safe_folder_files(cls, folder: Path, *, suffix: str = "") -> set[str]:
        """Safe single-segment filenames (or stems when `suffix` is set) inside `folder`."""
        found: set[str] = set()
        with contextlib.suppress(OSError):
            if not folder.is_dir():
                return found
            entries = folder.glob(f"*{suffix}") if suffix else folder.iterdir()
            for entry in entries:
                token = entry.stem if suffix else entry.name
                if (
                    entry.is_file()
                    and not entry.name.startswith(".")
                    and cls._valid_pick_token(token)
                ):
                    found.add(token)
        return found

    @classmethod
    def _safe_swe_image_tags(cls) -> list[str]:
        """Safe benchmark image tags known locally from validated instances and pin digests."""
        from dreamference.swe_bench.swe_bench_image_pins import SweBenchImagePins
        from dreamference.swe_bench.swe_bench_images import SweBenchImages

        tags: set[str] = set()
        with contextlib.suppress(OSError, ValueError):
            tags.update(
                tag
                for instance_id in SweBenchImages.validated()
                for tag in (instance_id.replace("__", "-"),)
                if cls._valid_pick_token(tag)
            )
            tags.update(
                tag
                for ref in SweBenchImagePins.load()
                for tag in (ref.rpartition(":")[2],)
                if cls._valid_pick_token(tag)
            )
        return sorted(tags)

    @classmethod
    def _swe_bench_lists(cls) -> dict[str, list[str]]:
        """Local SWE-bench picker lists without invoking Docker or external commands."""
        from dreamference.swe_bench import swe_bench_settings
        from dreamference.swe_bench.swe_bench_hooks import HOOK_SETS
        from dreamference.swe_bench.swe_bench_instance_run import TASK_RULES
        from dreamference.swe_bench.swe_bench_run_store import SweBenchRunStore
        from dreamference.swe_bench.swe_bench_runner import BUILT_IN_PROMPTS, PROMPT_DIR

        runs = [run for run in SweBenchRunStore.runs() if cls._valid_pick_token(run)]
        list_names: set[str] = set()
        for folder in (
            swe_bench_settings.RESULTS_DIR,
            swe_bench_settings.RESULTS_DIR / "lists",
            swe_bench_settings.CACHE_DIR / "lists",
        ):
            list_names.update(cls._safe_folder_files(folder))
        codex_home = Path(os.environ.get("CODEX_HOME") or (Path.home() / ".ragon"))
        file_names: set[str] = {
            str(item)
            for item in (*BUILT_IN_PROMPTS, *TASK_RULES, *HOOK_SETS, *list_names)
            if cls._valid_pick_token(str(item))
        }
        file_names.update(cls._safe_folder_files(codex_home / PROMPT_DIR, suffix=".md"))
        return {
            "swe-bench.runs": runs,
            "swe-bench.lists": sorted(list_names),
            "swe-bench.files": sorted(file_names),
            "swe-bench.images": cls._safe_swe_image_tags(),
        }

    @classmethod
    def swe_bench_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`swe-bench.status`: benchmark readiness, runs, and safe picker lists (RQ-26.2)."""
        del inputs
        from dreamference.swe_bench.swe_bench_harness import SweBenchHarness
        from dreamference.swe_bench.swe_bench_images import SweBenchImages
        from dreamference.swe_bench.swe_bench_runner import SweBenchRunner

        report_printed = False
        if not cls._picker_only.get():
            with contextlib.suppress(
                OSError,
                subprocess.SubprocessError,
                SystemExit,
                RuntimeError,
                ValueError,
            ):
                cls._call_command(cls.build_namespace(SWE_BENCH_STATUS, {}))
                report_printed = True
        lists = cls._swe_bench_lists()
        validated = len(SweBenchImages.validated())
        rejected = len(SweBenchImages.rejected())
        fields = {
            "runs": lists["swe-bench.runs"],
            "lists": lists["swe-bench.lists"],
            "files": lists["swe-bench.files"],
            "images": lists["swe-bench.images"],
            "validatedCount": validated,
            "rejectedCount": rejected,
            "smokePassed": SweBenchRunner.smoke_passed(),
            "harnessVersion": SweBenchHarness.installed_version(),
        }
        if report_printed:
            return {"fields": fields}
        return {
            "summary": f"{len(lists['swe-bench.runs'])} SWE-bench run(s), {validated} validated instance(s).",
            "fields": fields,
        }

    # ---- Host checks, root-helper metadata, and support bundle (row A44) -------------------

    @classmethod
    def host_check(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`host.check`: structured ok/warn/fail checks, plain explanations, and fixes (RQ-22.1)."""
        del inputs
        from dreamference.admin.update_generations import UpdateGenerations
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        report = HostSafetySetup.checks()
        helper = report.get("rootHelper")
        rollback = UpdateGenerations.for_page(helper if isinstance(helper, Mapping) else {})
        raw_checks = report.get("checks")
        checks = raw_checks if isinstance(raw_checks, list) else []
        attention = sum(
            1
            for item in checks
            if isinstance(item, Mapping) and item.get("state") in ("fail", "warn")
        )
        summary = (
            "All host checks passed."
            if attention == 0
            else f"{attention} host check(s) need attention."
        )
        return {
            "summary": summary,
            "fields": {
                "node": NodeIdentity.read(),
                "ok": bool(report.get("ok")),
                "checks": checks,
                "rootHelper": report.get("rootHelper", {}),
                **({"rollback": rollback} if rollback is not None else {}),
            },
        }

    @classmethod
    def peer_info(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`peer.info`: what a paired node is told by the `info` verb, from the same function."""
        del inputs
        from dreamference.node.node_serve import NodeServe

        return {"summary": "This node's description.", "fields": NodeServe.info()}

    @classmethod
    def peer_night_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`peer.night-status`: the `night-status` verb's answer, from the same function."""
        from dreamference.night_shift.night_shift_remote import NO_SUCH_TASK, NightShiftRemote

        status = NightShiftRemote.status(str(inputs["id"]))
        if status is None:
            return cls._refused(NO_SUCH_TASK, refused=REFUSED_NO_JOB)
        return {"summary": "A task from another node.", "fields": status}

    COMMAND_SHOWN = 60

    @classmethod
    def peer_job_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`peer.job-list`: the `job-list` verb's rows, read without pruning or writing."""
        del inputs
        from dreamference.node.node_serve import NodeServe

        rows = NodeServe.job_rows()
        for row in rows:
            # A command line may hold a secret typed by its sender, and a read key sees this answer:
            # it gets what `node jobs` prints, not the whole line.
            row["command"] = [" ".join(row["command"] or [])[: cls.COMMAND_SHOWN]]
        return {"summary": "Jobs sent to this node.", "fields": {"items": rows}}

    @classmethod
    def host_setup(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`host.setup`: applies automated fixes strictly through the node's root helper (§7.8)."""
        del inputs
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        outcome = HostSafetySetup.setup_admin()
        raw_steps = outcome.get("steps")
        steps = raw_steps if isinstance(raw_steps, list) else []
        done_count = sum(
            1 for item in steps if isinstance(item, Mapping) and item.get("outcome") == OUTCOME_DONE
        )
        remaining = len(steps) - done_count
        if not steps:
            summary = "All host checks already pass."
        elif remaining == 0:
            summary = f"Applied {done_count} host fix(es)."
        else:
            summary = f"Applied {done_count} fix(es); {remaining} step(s) need manual action."
            # On an air-gapped node: which package to bring, and how.
            for item in steps:
                manual = str(item.get("manual") or "") if isinstance(item, Mapping) else ""
                if manual.startswith("This node is air-gapped"):
                    summary += f" {manual}"
        return {
            "ok": True,
            "summary": summary,
            "fields": {
                "node": NodeIdentity.read(),
                "allPassed": bool(outcome.get("ok")),
                "steps": steps,
                "checks": outcome.get("checks", []),
                "rootHelper": outcome.get("rootHelper", {}),
            },
        }

    @classmethod
    def host_root_helper_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`host.root-helper.status`: structured root-helper status and verbs without root."""
        del inputs
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        info = HostSafetySetup.root_helper_summary()
        ready = info.get("installed") is True and info.get("works") is True
        summary = (
            "Root helper is installed and ready."
            if ready
            else "Root helper is not active on this node."
        )
        return {
            "summary": summary,
            "fields": {"node": NodeIdentity.read(), **info},
        }

    @classmethod
    def host_root_helper_install(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`host.root-helper.install`: displays the manual root step without running sudo (§7.8)."""
        del inputs
        from dreamference.vllm_server.host_safety_setup import MANUAL_HELPER_INSTALL

        return {
            "summary": MANUAL_HELPER_INSTALL,
            "fields": {"manual": MANUAL_HELPER_INSTALL, "command": MANUAL_HELPER_INSTALL},
        }

    @classmethod
    def host_root_helper_remove(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`host.root-helper.remove`: displays the manual remove step without running sudo (§7.8)."""
        del inputs
        from dreamference.vllm_server.host_safety_setup import MANUAL_HELPER_REMOVE

        return {
            "summary": MANUAL_HELPER_REMOVE,
            "fields": {"manual": MANUAL_HELPER_REMOVE, "command": MANUAL_HELPER_REMOVE},
        }

    @staticmethod
    def _update_power_handlers() -> dict[str, Handler]:
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions

        return AdminUpdatePowerActions.runner_handlers()

    @staticmethod
    def _apply_update_power_lists(
        action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        from dreamference.admin.update_power_actions import AdminUpdatePowerActions

        AdminUpdatePowerActions.apply_picker_lists(action, lists, resolved)

    @classmethod
    def diag_bundle(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`diag.bundle`: builds a scrubbed support bundle inside a queued job for download only."""
        from dreamference.hardware.support_bundle import SupportBundle
        from dreamference.hardware.support_bundle_error import SupportBundleError
        from dreamference.node.node_identity import NodeIdentity

        cls._register_forge_secrets()
        own_node = NodeIdentity.read()
        target = inputs.get("node")
        if not own_node or not isinstance(target, str) or target != own_node:
            return cls._refused(cls._text("wrong_node"), refused="wrong_node")
        job_id = cls._job_id.get()
        if job_id is None:
            return cls._refused(cls._text("not_long"), refused="not_long")
        bundle_path = AdminJobs.bundle_path(job_id)
        try:
            meta = SupportBundle.build_for_job(
                bundle_path,
                expected_node=own_node,
                extra_secrets=cls._read_forge_secrets(),
                exclude_dir=bundle_path.parent,
            )
        except (SupportBundleError, OSError, ValueError):
            bundle_path.unlink(missing_ok=True)
            return {"ok": False, "summary": cls._text("bundle_failed")}
        return {
            "ok": True,
            "summary": "Support bundle ready for download.",
            "fields": {
                "node": own_node,
                "fileName": meta["fileName"],
                "byteSize": meta["byteSize"],
                "sha256": meta["sha256"],
                "entryCount": meta["entryCount"],
                "redactedCount": meta["redactedCount"],
                "downloadOnly": True,
            },
        }

    @classmethod
    def _job_bundle(cls, request: Mapping[str, Any]) -> dict[str, Any]:
        """Verifies caller ownership, node, and clean archive metadata for a bundle download."""
        from dreamference.hardware.support_bundle import SupportBundle
        from dreamference.hardware.support_bundle_error import SupportBundleError
        from dreamference.node.node_identity import NodeIdentity

        job_id = request.get("job")
        requested_node = request.get("node")
        admin = request.get("admin")
        if (
            not isinstance(job_id, str)
            or not JOB_ID.fullmatch(job_id)
            or (requested_node is not None and not isinstance(requested_node, str))
            or not AdminJobs.valid_admin(admin)
        ):
            return cls._refused(cls._text("bad_request"), refused="request", local=False)
        own_node = NodeIdentity.read() or ""
        index_refusal = cls._check_bundle_index(
            job_id,
            own_node=own_node,
            requested_node=requested_node,
            admin_id=str(admin["id"]),
        )
        if index_refusal is not None:
            return index_refusal
        if not own_node or (requested_node is not None and requested_node != own_node):
            return cls._refused(cls._text("wrong_node"), refused="wrong_node", local=False)
        verified = AdminJobs.verify_bundle_download(
            job_id,
            expected_node=own_node,
            admin_id=str(admin["id"]),
        )
        if not verified.get("ok"):
            return cls._bundle_refusal_answer(str(verified.get("refused") or "failed"))
        try:
            SupportBundle.verify_archive(
                AdminJobs.bundle_path(job_id),
                extra_secrets=cls._read_forge_secrets(),
            )
        except (SupportBundleError, OSError, ValueError):
            return cls._bundle_refusal_answer("failed")
        return dict(verified)

    @classmethod
    def _diag_bundle_node_gate(
        cls, action: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any] | None:
        if action != DIAG_BUNDLE:
            return None
        from dreamference.node.node_identity import NodeIdentity

        own_node = NodeIdentity.read()
        if not own_node or inputs.get("node") != own_node:
            return cls._refused(cls._text("wrong_node"), refused="wrong_node")
        return None

    @classmethod
    def _check_bundle_index(
        cls,
        job_id: str,
        *,
        own_node: str,
        requested_node: str | None,
        admin_id: str,
    ) -> dict[str, Any] | None:
        if not AdminJobs.index_path().exists():
            return None
        try:
            entries = AdminJobs.index_entries(strict=True)
        except (OSError, ValueError):
            return cls._refused(cls._text("busy_unreadable"), refused="ownership", local=False)
        matched = next((entry for entry in entries if entry.get("id") == job_id), None)
        if matched is None:
            return cls._refused(cls._text("no_job"), refused=REFUSED_NO_JOB, local=False)
        return cls._vet_bundle_index_entry(
            matched,
            own_node=own_node,
            requested_node=requested_node,
            admin_id=admin_id,
        )

    @classmethod
    def _vet_bundle_index_entry(
        cls,
        matched: Mapping[str, Any],
        *,
        own_node: str,
        requested_node: str | None,
        admin_id: str,
    ) -> dict[str, Any] | None:
        entry_node = str(matched.get("node") or "")
        if requested_node is not None and entry_node != requested_node:
            return cls._refused(cls._text("wrong_node"), refused="wrong_node", local=False)
        if matched.get("action") != DIAG_BUNDLE:
            return cls._refused(cls._text("no_bundle"), refused="no_bundle", local=False)
        starter = matched.get("admin")
        starter_id = starter.get("id") if isinstance(starter, Mapping) else None
        if not isinstance(starter_id, str) or starter_id != admin_id:
            return cls._refused(cls._text("unowned_job"), refused="unowned_job", local=False)
        if entry_node != own_node:
            return {
                "ok": False,
                "local": False,
                "memberNode": entry_node,
                "refused": "unavailable",
                "summary": cls._text("failed"),
            }
        return None

    @classmethod
    def _bundle_refusal_answer(cls, reason: str) -> dict[str, Any]:
        messages = {
            REFUSED_NO_JOB: cls._text("no_job"),
            "wrong_node": cls._text("wrong_node"),
            "unowned_job": cls._text("unowned_job"),
            "no_bundle": cls._text("no_bundle"),
            "not_ready": cls._text("bundle_not_ready"),
        }
        summary = messages.get(reason, cls._text("bundle_failed"))
        return cls._refused(summary, refused=reason, local=reason != REFUSED_NO_JOB)

    # ---- Accounts log, Remote, Matrix, Night Shift and Monitor Report reads (row X15, part 2) -

    @staticmethod
    def _parse_account_audit_line(line: str, idx: int) -> dict[str, Any]:
        time_part, _, rest = line.partition(" ")
        _, sep, body = rest.partition(": ")
        payload = body if sep else rest
        parsed: dict[str, str] = {}
        for token in payload.split():
            key, eq, val = token.partition("=")
            if eq and key in ("user", "event", "client", "result"):
                parsed[key] = val
        return {
            "id": f"audit-{idx}",
            "time": time_part,
            "user": parsed.get("user", ""),
            "event": parsed.get("event", ""),
            "client": parsed.get("client", ""),
            "result": parsed.get("result", ""),
            "text": line[:MAX_LOG_LINE],
        }

    @classmethod
    def node_user_log_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`node.user.log`: structured account audit journal entries over `days`."""
        from dreamference.accounts.accounts_store import AUDIT_TAG

        days = int(inputs.get("days", 90))
        try:
            result = subprocess.run(
                [
                    "journalctl",
                    "--no-pager",
                    "-t",
                    AUDIT_TAG,
                    "-o",
                    "short-iso",
                    "--since",
                    f"-{days}d",
                ],
                capture_output=True,
                text=True,
                check=False,
                timeout=30,
            )
        except (OSError, subprocess.SubprocessError):
            return {"ok": False, "summary": "Account audit journal unavailable.", "fields": {}}
        if result.returncode != 0:
            return {"ok": False, "summary": "Account audit journal unavailable.", "fields": {}}
        raw_lines = [
            ln.strip()
            for ln in (result.stdout or "").splitlines()
            if ln.strip() and not ln.startswith("-- ")
        ][-MAX_LOG_LINES:]
        items = [cls._parse_account_audit_line(ln, idx) for idx, ln in enumerate(raw_lines)]
        return {
            "summary": f"{len(items)} account audit line(s) over {days} day(s).",
            "fields": {"days": days, "items": items},
        }

    @classmethod
    def _remote_status_configured(cls, record: dict[str, Any]) -> dict[str, Any]:
        from dreamference.remote.remote_access import ACTIVE, RENEW_DAYS, RemoteAccess
        from dreamference.remote.remote_box import RemoteBox
        from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
        from dreamference.remote.remote_control_plane import RemoteControlPlane
        from dreamference.remote.remote_former_relay import RemoteFormerRelay
        from dreamference.remote.remote_settings import RemoteSettings
        from dreamference.remote.remote_tunnel import RemoteTunnel

        dns_name = str(record["dns_name"])
        ssh_to = record.get("ssh")
        units = RemoteBox.unit_states(dns_name, ssh_to=ssh_to)
        units_ok = RemoteFormerRelay.units_ok(units)
        port = RemoteBox.check_public_port(dns_name, RemoteCertificateAuthority.ca_certificate())
        port_ok = port == {"own": "verified", "other": "closed"}
        expiry = RemoteCertificateAuthority.expiry(
            RemoteSettings.path("certs", "control-plane.crt")
        )
        cert_days = int((expiry.timestamp() - time.time()) // DAY_SECONDS) if expiry else None
        box_only = bool(record.get("box_only"))
        tunnel_state = "box_only" if box_only else str(RemoteTunnel.state())
        control_running = False if box_only else bool(RemoteControlPlane.running())
        token = None if box_only else RemoteSettings.read_private("admin-token")
        peers = RemoteControlPlane.peers(dns_name, token) if token else None
        squatters = RemoteAccess.squatter_lines(peers, record) if peers is not None else []
        connected = sum(1 for p in (peers or []) if p.get("connected"))
        healthy = (
            not box_only
            and units_ok
            and port_ok
            and (cert_days is None or cert_days >= RENEW_DAYS)
            and tunnel_state == ACTIVE
            and control_running
            and peers is not None
            and not squatters
        )
        items: list[dict[str, Any]] = [
            {"id": "box", "dnsName": dns_name, "ssh": ssh_to, "unitsOk": units_ok},
            {
                "id": "public-port",
                "ok": port_ok,
                "own": port.get("own") if isinstance(port, Mapping) else None,
                "other": port.get("other") if isinstance(port, Mapping) else None,
            },
            {"id": "certificates", "daysRemaining": cert_days},
            {
                "id": "overlay",
                "boxOnly": box_only,
                "overlayName": record.get("overlay_name"),
                "overlayDomain": record.get("overlay_domain"),
                "tunnel": tunnel_state,
                "controlRunning": control_running,
            },
            {
                "id": "peers",
                "reachable": peers is not None,
                "enrolled": len(peers) if peers is not None else None,
                "connected": connected if peers is not None else None,
                "warnings": len(squatters),
            },
        ]
        summary = (
            f"Remote access healthy via {dns_name}."
            if healthy
            else f"Remote access needs attention on {dns_name}."
        )
        return {
            "summary": summary,
            "fields": {
                "configured": True,
                "healthy": healthy,
                "dnsName": dns_name,
                "boxOnly": box_only,
                "overlayName": record.get("overlay_name"),
                "overlayDomain": record.get("overlay_domain"),
                "tunnel": tunnel_state,
                "controlRunning": control_running,
                "certificateDays": cert_days,
                "enrolledPeers": len(peers) if peers is not None else None,
                "connectedPeers": connected if peers is not None else None,
                "items": items,
            },
        }

    @classmethod
    def remote_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`remote.status`: structured remote box, overlay, certificate, and peer health."""
        del inputs
        from dreamference.remote.remote_record_error import RemoteRecordError
        from dreamference.remote.remote_settings import RemoteSettings

        try:
            record = RemoteSettings.read()
            if record is not None:
                return cls._remote_status_configured(record)
        except RemoteRecordError as error:
            return cls._remote_unusable(error)
        return {
            "summary": "Remote access is not set up.",
            "fields": {
                "configured": False,
                "healthy": False,
                "items": [{"id": "remote", "configured": False, "healthy": False}],
            },
        }

    @staticmethod
    def _remote_unusable(error: Exception) -> dict[str, Any]:
        """A report over a record of remote access that is there and cannot be used."""
        return {"ok": False, "summary": f"Remote access: {error}.", "fields": {}}

    @classmethod
    def remote_peers_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`remote.peers`: structured enrolled overlay peers and squatter warnings."""
        del inputs
        from dreamference.remote.remote_access import RemoteAccess
        from dreamference.remote.remote_control_plane import RemoteControlPlane
        from dreamference.remote.remote_record_error import RemoteRecordError
        from dreamference.remote.remote_settings import RemoteSettings

        try:
            record = RemoteSettings.read()
            token = RemoteSettings.read_private("admin-token")
        except RemoteRecordError as error:
            return cls._remote_unusable(error)
        if record is None or not token:
            return {
                "summary": "Remote access is not set up.",
                "fields": {"configured": False, "items": [], "warnings": []},
            }
        peers = RemoteControlPlane.peers(record["dns_name"], token)
        if peers is None:
            return {
                "ok": False,
                "summary": "Remote management control plane did not answer.",
                "fields": {},
            }
        ordered = sorted(peers, key=lambda entry: str(entry.get("name", "")))
        items = [
            {
                "id": str(peer.get("id") or peer.get("dns_label") or peer.get("name") or f"p-{i}"),
                "name": str(peer.get("name") or ""),
                "dnsLabel": str(peer.get("dns_label") or ""),
                "connected": bool(peer.get("connected")),
                "lastSeen": peer.get("last_seen"),
                "os": str(peer.get("os") or ""),
            }
            for i, peer in enumerate(ordered)
        ]
        warnings = RemoteAccess.squatter_lines(peers, record)
        connected = sum(1 for item in items if item["connected"])
        return {
            "summary": f"{len(items)} peer(s) enrolled, {connected} connected.",
            "fields": {"configured": True, "warnings": warnings, "items": items},
        }

    @classmethod
    def matrix_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`matrix.status`: structured Matrix homeserver state, front, bot, and allowed users."""
        del inputs
        from dreamference.chat.matrix_homeserver import (
            MATRIX_CONTAINER,
            TLS_PORT,
            TLS_SERVICE_UNIT,
            UNIT_ACTIVE,
            MatrixHomeserver,
        )

        admin = MatrixHomeserver._load("matrix-admin.json")
        config = MatrixHomeserver._load("matrix.json")
        if not admin:
            return {
                "summary": "Matrix homeserver is not set up.",
                "fields": {
                    "configured": False,
                    "running": False,
                    "items": [{"id": "matrix", "configured": False, "running": False}],
                },
            }
        server_name = str(admin.get("server_name") or "")
        running = bool(MatrixHomeserver.container_running())
        push = bool(admin.get("push"))
        is_overlay = server_name == MatrixHomeserver.overlay_name()
        if is_overlay:
            probe = MatrixHomeserver._run(
                ["systemctl", "--user", "is-active", TLS_SERVICE_UNIT], timeout=30
            )
            serving = probe.stdout.strip() == UNIT_ACTIVE
            front_kind = "overlay"
            front_target = f"https://{server_name}:{TLS_PORT}"
        else:
            tailscale = MatrixHomeserver.tailscale_name()
            serving = bool(tailscale)
            front_kind = "tailscale"
            front_target = str(tailscale or "")
        bot_user = config.get("user_id")
        allowed = [str(u) for u in (config.get("allowed") or [])]
        items: list[dict[str, Any]] = [
            {
                "id": "homeserver",
                "serverName": server_name,
                "container": MATRIX_CONTAINER,
                "running": running,
                "push": push,
                "frontKind": front_kind,
                "frontTarget": front_target,
                "serving": serving,
                "botUser": bot_user,
                "allowedCount": len(allowed),
            },
            *[{"id": f"allowed:{user}", "kind": "allowed", "user": user} for user in allowed],
        ]
        summary = f"Matrix homeserver {server_name} is {'running' if running else 'stopped'}."
        return {
            "summary": summary,
            "fields": {
                "configured": True,
                "serverName": server_name,
                "container": MATRIX_CONTAINER,
                "running": running,
                "push": push,
                "frontKind": front_kind,
                "frontTarget": front_target,
                "serving": serving,
                "botUser": bot_user,
                "allowed": allowed,
                "items": items,
            },
        }

    @classmethod
    def night_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`night.status`: structured Night Shift schedule, queued/finished tasks, and reports."""
        del inputs
        from datetime import UTC, datetime

        from dreamference.night_shift.night_shift_admin import NightShiftAdmin
        from dreamference.night_shift.night_shift_queue import FINAL_STATUSES, NightShiftQueue
        from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
        from dreamference.vllm_server.model_gate import ModelGate

        directory = NightShiftQueue.night_dir()
        tasks = NightShiftQueue.tasks(directory)
        until = ModelGate.paused_until()
        enabled = bool(NightShiftScheduler.is_enabled())
        window = NightShiftScheduler.configured_window()

        def describe(task: Mapping[str, Any]) -> dict[str, Any]:
            row: dict[str, Any] = {
                "id": str(task["id"]),
                "status": str(task["status"]),
                "text": str(task.get("task", "")),
            }
            if task.get("decision") in ("taken", "dropped"):
                row["decision"] = task["decision"]
            return row

        queue = [describe(task) for task in NightShiftAdmin.ordered(tasks)]
        finished = [describe(task) for task in tasks if task.get("status") in FINAL_STATUSES]
        reports = NightShiftAdmin.reports(directory)
        paused_iso = datetime.fromtimestamp(until, UTC).isoformat() if until else None
        items: list[dict[str, Any]] = [
            {
                "id": "schedule",
                "kind": "schedule",
                "enabled": enabled,
                "window": window,
                "pausedUntil": paused_iso,
                "queuedCount": len(queue),
                "finishedCount": len(finished),
                "reportCount": len(reports),
            },
            *[{**row, "kind": "task"} for row in queue],
        ]
        fields: dict[str, Any] = {
            "enabled": enabled,
            "window": window,
            "queue": queue,
            "finished": finished,
            "reports": reports,
            "items": items,
        }
        if paused_iso is not None:
            fields["pausedUntil"] = paused_iso
        state_word = "enabled" if enabled else "disabled"
        return {
            "summary": f"Night Shift {state_word} ({window}); {len(queue)} queued.",
            "fields": fields,
        }

    @classmethod
    def night_every_list_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`night.every.list`: structured recurring Night Shift task templates."""
        del inputs
        from dreamference.night_shift import (
            NightShiftAutomations,
            NightShiftQueue,
            NightShiftRecurring,
            NightShiftScheduler,
        )

        night_dir = NightShiftQueue.night_dir()
        codex_home = NightShiftAutomations.codex_home(night_dir)
        templates = (
            NightShiftAutomations.list_templates(codex_home)
            if NightShiftScheduler._uses_automations()
            else NightShiftRecurring.templates(night_dir)
        )
        items: list[dict[str, Any]] = []
        for idx, template in enumerate(templates):
            if not isinstance(template, Mapping):
                continue
            schedule = ""
            with contextlib.suppress(KeyError, TypeError, ValueError):
                schedule = NightShiftRecurring.describe(dict(template))
            items.append(
                {
                    **template,
                    "id": str(template.get("id") or f"schedule-{idx}"),
                    "schedule": schedule,
                }
            )
        return {
            "summary": f"{len(items)} repeating Night Shift task(s).",
            "fields": {"items": items},
        }

    @classmethod
    def monitor_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`monitor.status`: structured health checks from `ragon-node-monitor status --json`."""
        del inputs
        from dreamference.cli.monitor_command import RUN_TIMEOUT_SECONDS, MonitorCommand
        from dreamference.node.node_advertiser import NodeAdvertiser

        binary = MonitorCommand.executable()
        if binary is None:
            return {"ok": False, "summary": "ragon-node-monitor is not built.", "fields": {}}
        port = NodeAdvertiser.model_port()
        try:
            done = subprocess.run(
                [binary, "status", "--json", "--port", str(port)],
                capture_output=True,
                text=True,
                timeout=RUN_TIMEOUT_SECONDS,
                check=False,
            )
            payload = json.loads(done.stdout) if done.stdout.strip() else {}
        except (OSError, subprocess.SubprocessError, ValueError):
            return {"ok": False, "summary": "ragon-node-monitor status failed.", "fields": {}}
        if not isinstance(payload, Mapping) or not isinstance(payload.get("items"), list):
            return {"ok": False, "summary": "ragon-node-monitor status unavailable.", "fields": {}}
        items: list[dict[str, Any]] = []
        for idx, entry in enumerate(payload["items"]):
            if isinstance(entry, Mapping):
                name = str(entry.get("name") or f"item-{idx}")
                items.append(
                    {
                        "id": name,
                        "name": name,
                        "state": str(entry.get("state") or "unknown"),
                        "summary": entry.get("summary") or entry.get("detail"),
                    }
                )
        node = payload.get("node")
        native_state = node.get("state") if isinstance(node, Mapping) else None
        node_state = str(native_state or payload.get("state") or "unknown")
        return {
            "summary": f"Node monitor state: {node_state} ({len(items)} check(s)).",
            "fields": {"state": node_state, "port": port, "items": items},
        }

    @classmethod
    def monitor_history_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`monitor.history`: structured state samples from `ragon-node-monitor history`."""
        from dreamference.cli.monitor_command import RUN_TIMEOUT_SECONDS, MonitorCommand

        binary = MonitorCommand.executable()
        if binary is None:
            return {"ok": False, "summary": "ragon-node-monitor is not built.", "fields": {}}
        window = str(inputs["window"])
        raw_item = inputs.get("item")
        argv = [binary, "history", "--window", window]
        if raw_item:
            argv.extend(["--item", str(raw_item)])
        try:
            done = subprocess.run(
                argv, capture_output=True, text=True, timeout=RUN_TIMEOUT_SECONDS, check=False
            )
        except (OSError, subprocess.SubprocessError):
            return {"ok": False, "summary": "ragon-node-monitor history failed.", "fields": {}}
        if done.returncode != 0:
            err = (done.stderr or "").strip()[:200] or "Monitor history unavailable."
            return {"ok": False, "summary": err, "fields": {}}
        items: list[dict[str, Any]] = []
        sample_parts = 3
        for idx, line in enumerate((done.stdout or "").splitlines()):
            parts = line.split()
            if len(parts) < sample_parts:
                continue
            try:
                ts = int(parts[0])
            except ValueError:
                continue
            items.append(
                {
                    "id": f"{parts[1]}-{ts}-{idx}",
                    "timestamp": ts,
                    "item": parts[1],
                    "state": parts[2],
                }
            )
        return {
            "summary": f"{len(items)} monitor history sample(s) in window {window}.",
            "fields": {"window": window, "item": raw_item, "items": items},
        }

    # ---- Sidecars, web tools and node air-gap switch (rows A1-F3-airgap, A51) --------------

    @staticmethod
    def _is_secret_json_key(key: str) -> bool:
        lowered = key.lower()
        return any(m in lowered for m in ("secret", "token", "password", "key", "email"))

    @classmethod
    def _collect_json_secrets(cls, value: object, found: list[str]) -> None:
        if isinstance(value, list):
            for item in value[:64]:
                cls._collect_json_secrets(item, found)
            return
        if not isinstance(value, Mapping):
            return
        for key, item in value.items():
            if isinstance(item, str) and item.strip() and cls._is_secret_json_key(str(key)):
                found.append(item.strip())
            elif not isinstance(item, str):
                cls._collect_json_secrets(item, found)

    @staticmethod
    def _read_regular_text(path: Path, cap: int) -> str:
        with contextlib.suppress(OSError, ValueError):
            if path.is_file() and not path.is_symlink():
                return path.read_text(encoding="utf-8")[:cap]
        return ""

    @classmethod
    def _read_sidecar_secrets(cls) -> list[str]:
        """Reads stored sidecar secrets and OAuth tokens for fail-closed scrubbing."""
        from dreamference.chat.gmail_credentials import CREDENTIALS_DIR, CREDENTIALS_FILE
        from dreamference.chat.google_service import SECRET_FILE_NAME
        from dreamference.chat.image_search_sidecar import IMAGE_SEARCH_SECRET_FILE
        from dreamference.chat.searxng_settings import SearxngSettings
        from dreamference.chat.searxng_sidecar import SearxngSidecar

        found: list[str] = []
        searx_raw = cls._read_regular_text(
            Path(SearxngSidecar.config_dir()) / "settings.yml", 65536
        )
        if searx_raw and (key := SearxngSettings.secret_key_of(searx_raw)):
            found.append(key)
        for secret_file in (
            Path(CREDENTIALS_DIR) / SECRET_FILE_NAME,
            Path(IMAGE_SEARCH_SECRET_FILE),
        ):
            secret = cls._read_regular_text(secret_file, 4096).strip()
            if secret:
                found.append(secret)
        creds_raw = cls._read_regular_text(Path(CREDENTIALS_FILE), 262_144)
        if creds_raw:
            with contextlib.suppress(ValueError, TypeError):
                cls._collect_json_secrets(json.loads(creds_raw), found)
        return found

    @classmethod
    def _register_sidecar_secrets(cls, action: str) -> None:
        """Registers stored sidecar secrets before and after sidecar actions."""
        if not action.startswith(_SIDECAR_SECRET_PREFIXES):
            return
        state = cls._once.get()
        if state is None:
            return
        _bag, registered = state
        for secret in cls._read_sidecar_secrets():
            registered.extend(AdminJobs.secret_values(secret))

    @staticmethod
    def _parse_vmrss_line(line: str) -> int | None:
        if not line.startswith("VmRSS:"):
            return None
        parts = line.split()
        if len(parts) < _MIN_PROC_FIELDS:
            return None
        kib = int(parts[1])
        return kib * 1024 if kib >= 0 else None

    @classmethod
    def _proc_rss_bytes(cls, pid: int) -> int | None:
        """Reads resident memory in bytes from `/proc/<pid>/status` when available."""
        if pid <= 0:
            return None
        with contextlib.suppress(OSError, ValueError):
            text = Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
            for line in text.splitlines():
                rss = cls._parse_vmrss_line(line)
                if rss is not None:
                    return rss
        return None

    @classmethod
    def _sidecar_container_info(cls, container: str) -> tuple[str, int | None]:
        """Returns `(docker_state, rss_bytes)` for a local sidecar container."""
        try:
            inspected = subprocess.run(
                ["docker", "inspect", container, "--format", "{{.State.Status}} {{.State.Pid}}"],
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return "", None
        if inspected.returncode != 0:
            return "", None
        parts = inspected.stdout.strip().split()
        if not parts:
            return "", None
        state = parts[0]
        if state != STATE_RUNNING or len(parts) < _MIN_PROC_FIELDS:
            return state, None
        try:
            pid = int(parts[1])
        except ValueError:
            return state, None
        return state, cls._proc_rss_bytes(pid)

    @classmethod
    def _searxng_engine_counts(cls, running: bool) -> dict[str, int | None]:
        """Returns aggregate general search engine counts without URLs or raw log lines."""
        empty: dict[str, int | None] = {
            "healthyEngines": None,
            "suspendedEngines": None,
            "failingEngines": None,
        }
        if not running:
            return empty
        from datetime import UTC, datetime

        from dreamference.chat.searxng_settings import GENERAL_ENGINES
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME, SEARXNG_HOST_PORT
        from dreamference.chat.searxng_status import NOT_WEB_SEARCH, OK, SearxngStatus

        url = f"http://{_LOOPBACK_IPV4}:{SEARXNG_HOST_PORT}"
        try:
            lines = SearxngStatus.container_log(SEARXNG_CONTAINER_NAME)
            enabled = SearxngStatus.enabled_engines(url)
            if lines is None or enabled is None:
                return empty
            events = SearxngStatus.parse_log(lines)
            now = datetime.now(UTC)
            names = [name for name in GENERAL_ENGINES if name in enabled]
            names += sorted(name for name in enabled if name not in names)
            healthy = suspended = failing = 0
            for name in names:
                if not enabled.get(name) or name in NOT_WEB_SEARCH:
                    continue
                state, _detail = SearxngStatus.state(events.get(name), now)
                if state == OK:
                    healthy += 1
                elif state == _SEARX_SUSPENDED:
                    suspended += 1
                else:
                    failing += 1
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            return empty
        return {
            "healthyEngines": healthy,
            "suspendedEngines": suspended,
            "failingEngines": failing,
        }

    @classmethod
    def _codex_daemon_info(cls) -> tuple[bool, bool, int | None]:
        """Returns `(binary_built, daemon_running, rss_bytes)` for `ragon app-server` daemon."""
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
        from dreamference.runner.codex_installer import CodexInstaller

        built = Path(CodexBrandedBuilder.executable_path()).is_file()
        daemon_dir = Path(CodexInstaller.home_dir()) / "app-server-daemon"
        for pid_name in ("daemon.pid", "app-server.pid"):
            raw = cls._read_regular_text(daemon_dir / pid_name, 64).strip()
            if not raw:
                continue
            try:
                pid = int(raw)
                if pid > 0:
                    os.kill(pid, 0)
                    return built, True, cls._proc_rss_bytes(pid)
            except (OSError, ValueError, SystemError):
                continue
        return built, False, None

    @classmethod
    def _parse_desktop_meta(cls, meta_path: Path) -> tuple[bool, str | None]:
        installed = False
        version: str | None = None
        for line in cls._read_regular_text(meta_path, 4096).splitlines():
            if line.startswith("path="):
                target = Path(line.removeprefix("path=").strip())
                installed = installed or (target / "Ragon").is_file() or target.is_file()
            elif line.startswith("version="):
                cand = line.removeprefix("version=").strip()
                if _SAFE_VERSION_RE.fullmatch(cand):
                    version = cand
        return installed, version

    @classmethod
    def _source_desktop_version(cls) -> str | None:
        pkg_json = Path(__file__).resolve().parents[2] / "desktop" / "electron" / "package.json"
        raw = cls._read_regular_text(pkg_json, 65536)
        if not raw:
            return None
        with contextlib.suppress(ValueError, TypeError):
            ver = json.loads(raw).get("version")
            if isinstance(ver, str) and _SAFE_VERSION_RE.fullmatch(ver.strip()):
                return ver.strip()
        return None

    @classmethod
    def _desktop_installed_info(cls) -> dict[str, Any]:
        """Returns non-secret desktop app installation metadata without running foreign PATH binaries."""
        from dreamference.chat.desktop_installer import DesktopInstaller
        from dreamference.chat.desktop_runner import DesktopRunner
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        built = Path(CodexBrandedBuilder.executable_path()).is_file()
        has_source = DesktopRunner.has_source()
        install_root = Path(
            os.environ.get("RAGON_INSTALL_DIR")
            or (Path.home() / ".local" / "share" / "dreamference" / "ragon")
        )
        installed, version = cls._parse_desktop_meta(install_root / "desktop-app")
        home_bin = Path.home() / ".local" / "bin" / "ragon-app"
        installed = installed or home_bin.is_file() or Path("/usr/bin/ragon-app").is_file()
        if version is None and has_source:
            version = cls._source_desktop_version()
        effective_platform = cls.current_platform() or cls.platform_name()
        sandbox_covered = True
        if effective_platform == LINUX:
            with contextlib.suppress(OSError, subprocess.SubprocessError, ValueError):
                uncovered = (
                    DesktopInstaller.uncovered(DesktopRunner.dev_binaries()) if has_source else []
                )
                sandbox_covered = DesktopInstaller.userns_allowed() or not uncovered
        return {
            "installed": installed,
            "version": version,
            "bundledRagon": built,
            "hasSource": has_source,
            "sandboxCovered": sandbox_covered,
        }

    @staticmethod
    def _audit_candidate_entry(entry: Path) -> tuple[str, Path] | None:
        match = _AUDIT_FILE_RE.fullmatch(entry.name)
        if match is None:
            return None
        with contextlib.suppress(OSError):
            stat = entry.lstat()
            if not entry.is_symlink() and 0 < stat.st_size <= _AUDIT_MAX_BYTES and entry.is_file():
                return (match.group(1), entry)
        return None

    @staticmethod
    def _parse_audit_verdict_file(path: Path) -> dict[str, Any] | None:
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError, RecursionError):
            return None
        if not isinstance(raw, Mapping):
            return None
        at, session, verdict = raw.get("at"), raw.get("session"), raw.get("verdict")
        if (
            not isinstance(at, str)
            or not _AUDIT_AT_RE.fullmatch(at)
            or not isinstance(session, str)
            or session not in _AUDIT_SESSIONS
            or not isinstance(verdict, str)
            or verdict not in _AUDIT_VERDICTS
        ):
            return None
        problems = raw.get("problems")
        count = len(problems) if isinstance(problems, list) else 0
        return {
            "at": at,
            "session": session,
            "verdict": verdict,
            "problemCount": max(0, min(count, 1000)),
        }

    @classmethod
    def _read_last_egress_audit(cls) -> dict[str, Any] | None:
        """Reads the most recent recorded egress audit verdict under `$CODEX_HOME/audit/`."""
        from dreamference.runner.codex_installer import CodexInstaller

        audit_dir = Path(CodexInstaller.home_dir()) / "audit"
        try:
            if not audit_dir.is_dir() or audit_dir.is_symlink():
                return None
            candidates = [
                found
                for entry in audit_dir.iterdir()
                if (found := cls._audit_candidate_entry(entry)) is not None
            ]
        except OSError:
            return None
        candidates.sort(key=lambda item: (item[0], item[1].name), reverse=True)
        for _stamp, path in candidates[:_AUDIT_SCAN_LIMIT]:
            parsed = cls._parse_audit_verdict_file(path)
            if parsed is not None:
                return parsed
        return None

    @staticmethod
    def _normalize_airgap_value(raw: object) -> str | None:
        if raw is None:
            return None
        if isinstance(raw, bool):
            return ON if raw else OFF
        if isinstance(raw, str):
            lowered = raw.strip().lower()
            if lowered in (OFF, ON):
                return lowered
        return ON

    @classmethod
    def _read_configured_airgap(cls) -> tuple[str, bool]:
        from dreamference.config.config_file_storage_manager import (
            TOML_SUFFIX,
            ConfigFileStorageManager,
        )

        has_home = bool(
            (os.environ.get("HOME") or "").strip() or (os.environ.get("USERPROFILE") or "").strip()
        )
        if not has_home:
            return ON, False
        user_path = ConfigPathResolver.user_path()
        try:
            if ConfigPathResolver.is_missing(user_path):
                return OFF, True
            if not user_path.is_file():
                return ON, False
        except OSError:
            return ON, False
        try:
            if user_path.suffix == TOML_SUFFIX:
                from dreamference import toml_reader

                toml_reader.loads(user_path.read_text(encoding="utf-8-sig"))
            parsed = ConfigFileStorageManager.parse_config_file(user_path)
            stored = cls._normalize_airgap_value(parsed.get("ragon_airgapped"))
            return (stored if stored is not None else OFF), True
        except (OSError, ValueError):
            return ON, False

    @classmethod
    def _probe_airgap_resolver_tier(cls) -> tuple[str, bool]:
        from dreamference.config.airgapped_resolver import (
            RESOLVE_TIMEOUT_SECONDS,
            AirgappedResolver,
        )

        command = AirgappedResolver.command(AirgappedResolver.binary())
        try:
            proc = subprocess.run(
                command,
                capture_output=True,
                text=True,
                timeout=RESOLVE_TIMEOUT_SECONDS,
                env=dict(os.environ),
                stdin=subprocess.DEVNULL,
                check=False,
            )
            if proc.returncode != 0 or not proc.stdout:
                return "unavailable", False
            payload = json.loads(proc.stdout)
        except (OSError, ValueError, subprocess.SubprocessError):
            return "unavailable", False
        if (
            isinstance(payload, Mapping)
            and payload.get("level") in (OFF, ON)
            and isinstance(payload.get("tier"), str)
            and payload["tier"] in _AIRGAP_TIERS
        ):
            return str(payload["tier"]), True
        return "unavailable", False

    @classmethod
    def _airgap_resolver_snapshot(cls) -> dict[str, Any]:
        """Resolves effective and user-configured air-gap state fail-closed without host paths."""
        configured, config_writable = cls._read_configured_airgap()
        resolver_tier, resolver_ok = cls._probe_airgap_resolver_tier()
        effective = cls.airgap_level()
        if effective not in (OFF, ON):
            effective = ON

        override_tier: str | None = None
        if effective == ON and configured == OFF:
            env_override = (os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED") or "").strip()
            if not resolver_ok:
                override_tier = _OVERRIDE_RESOLVER
            elif env_override or resolver_tier == _OVERRIDE_ENV:
                override_tier = _OVERRIDE_ENV
            elif resolver_tier == _OVERRIDE_SEALED:
                override_tier = _OVERRIDE_SEALED
            else:
                override_tier = _OVERRIDE_REPO

        return {
            "level": effective,
            "configured": configured,
            "tier": resolver_tier if resolver_tier in _AIRGAP_TIERS else "unavailable",
            "overrideTier": override_tier,
            "configWritable": config_writable,
        }

    @classmethod
    def _splice_top_level_airgap(cls, existing: str, level: str) -> str:
        """Updates or inserts top-level `ragon_airgapped` before the first TOML table header."""
        from dreamference import toml_reader

        stripped = existing.lstrip("\ufeff")
        lines = stripped.splitlines(keepends=True)
        table_idx = next(
            (idx for idx, line in enumerate(lines) if line.lstrip().startswith("[")),
            len(lines),
        )
        head = lines[:table_idx]
        tail = lines[table_idx:]
        key_re = re.compile(r"^[ \t]*ragon_airgapped[ \t]*=")
        replaced = False
        new_head: list[str] = []
        for line in head:
            if key_re.match(line):
                if not replaced:
                    new_head.append(f'ragon_airgapped = "{level}"\n')
                    replaced = True
            else:
                new_head.append(line)
        if not replaced:
            if new_head and not new_head[-1].endswith("\n"):
                new_head[-1] += "\n"
            new_head.insert(0, f'ragon_airgapped = "{level}"\n')
        rendered = "".join([*new_head, *tail])
        loaded = toml_reader.loads(rendered)
        if loaded.get("ragon_airgapped") != level:
            raise ValueError("top-level ragon_airgapped verification failed")
        return rendered

    @staticmethod
    def _atomic_write_text(path: Path, rendered: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        target = path.resolve()
        staging = target.with_name(f".{target.name}.{os.getpid()}.tmp")
        mode = target.stat().st_mode & 0o7777 if target.is_file() else None
        try:
            with open(  # noqa: PTH123
                os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666),
                "w",
                encoding="utf-8",
            ) as handle:
                if mode is not None and hasattr(os, "fchmod"):
                    os.fchmod(handle.fileno(), mode)
                handle.write(rendered)
            staging.replace(target)
        except Exception:
            staging.unlink(missing_ok=True)
            raise

    @classmethod
    def _write_user_airgap_toml(cls, user_path: Path, level: str) -> None:
        """Atomically writes `ragon_airgapped` into `~/.config/dreamference/config.toml`."""
        from dreamference.config.config_file_storage_manager import (
            TOML_SUFFIX,
            ConfigFileStorageManager,
            optional_module,
        )

        if level not in (OFF, ON):
            raise ValueError("invalid airgap level")
        has_home = bool(
            (os.environ.get("HOME") or "").strip() or (os.environ.get("USERPROFILE") or "").strip()
        )
        if not has_home or user_path.is_dir():
            raise OSError("missing writable user config path")
        if user_path.exists():
            if user_path.suffix == TOML_SUFFIX:
                from dreamference import toml_reader

                toml_reader.loads(user_path.read_text(encoding="utf-8-sig"))
            ConfigFileStorageManager.parse_config_file(user_path)
        if user_path.suffix == TOML_SUFFIX and optional_module("toml") is not None:
            ConfigFileStorageManager.save_config_dict(
                user_path, {"ragon_airgapped": level}, owned={"ragon_airgapped"}
            )
        else:
            existing = user_path.read_text(encoding="utf-8-sig") if user_path.is_file() else ""
            cls._atomic_write_text(user_path, cls._splice_top_level_airgap(existing, level))
        verified = ConfigFileStorageManager.parse_config_file(user_path)
        if verified.get("ragon_airgapped") != level:
            raise ValueError("written airgap value did not round-trip")

    @staticmethod
    def _restore_file_bytes(path: Path, previous: bytes | None, mode: int | None = None) -> None:
        import stat

        if previous is None:
            with contextlib.suppress(OSError):
                path.unlink(missing_ok=True)
            return
        try:
            target = path.resolve()
            staging = target.with_name(f".{target.name}.{os.getpid()}.rollback.tmp")
            staging.unlink(missing_ok=True)
        except OSError:
            return
        try:
            flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_BINARY", 0)
            with open(os.open(staging, flags, 0o600), "wb") as handle:  # noqa: PTH123
                handle.write(previous)
                handle.flush()
                if mode is not None and hasattr(os, "fchmod"):
                    os.fchmod(handle.fileno(), stat.S_IMODE(mode))
                os.fsync(handle.fileno())
            staging.replace(target)
        except OSError:
            with contextlib.suppress(OSError):
                staging.unlink(missing_ok=True)

    @classmethod
    def _searxng_card(cls, *, include_engines: bool = False) -> dict[str, Any]:
        from dreamference.chat.searxng_settings import SearxngSettings
        from dreamference.chat.searxng_sidecar import (
            SEARXNG_CONTAINER_NAME,
            SEARXNG_HOST_PORT,
            SearxngSidecar,
        )
        from dreamference.node.node_settings import NodeSettings

        state, mem_bytes = cls._sidecar_container_info(SEARXNG_CONTAINER_NAME)
        running = state == STATE_RUNNING
        enabled = bool(state)
        bind_mode = "loopback" if NodeSettings.search_bind_address() == _LOOPBACK_IPV4 else "lan"
        cfg_raw = cls._read_regular_text(Path(SearxngSidecar.config_dir()) / "settings.yml", 65536)
        config_mode = (
            "absent"
            if not cfg_raw
            else ("managed" if SearxngSettings.version_of(cfg_raw) is not None else "custom")
        )
        engines = (
            cls._searxng_engine_counts(running)
            if include_engines
            else {"healthyEngines": None, "suspendedEngines": None, "failingEngines": None}
        )
        return {
            "id": "searxng",
            "running": running,
            "enabled": enabled,
            "state": STATE_RUNNING if running else ("stopped" if enabled else "absent"),
            "memoryBytes": mem_bytes,
            "settings": {
                "port": SEARXNG_HOST_PORT,
                "bind": bind_mode,
                "configMode": config_mode,
                **engines,
            },
        }

    @classmethod
    def _google_card(cls) -> dict[str, Any]:
        from dreamference.chat.gmail_credentials import GmailCredentials
        from dreamference.chat.google_service import GOOGLE_CONTAINER_NAME, GOOGLE_HOST_PORT

        state, mem_bytes = cls._sidecar_container_info(GOOGLE_CONTAINER_NAME)
        running = state == STATE_RUNNING
        enabled = bool(state)
        account_count = 0
        with contextlib.suppress(OSError, ValueError, TypeError):
            account_count = len(GmailCredentials.load())
        return {
            "id": "google",
            "running": running,
            "enabled": enabled,
            "state": STATE_RUNNING if running else ("stopped" if enabled else "absent"),
            "memoryBytes": mem_bytes,
            "settings": {
                "port": GOOGLE_HOST_PORT,
                "bind": "loopback",
                "connectedAccounts": max(0, min(account_count, 64)),
                "nodeBrowserSignIn": True,
            },
        }

    @staticmethod
    def _count_stored_images(store_path: Path) -> int:
        try:
            if not store_path.is_dir() or store_path.is_symlink():
                return 0
            entries = list(store_path.iterdir())
        except OSError:
            return 0
        count = 0
        for entry in entries:
            if not _IMAGE_FILE_RE.fullmatch(entry.name):
                continue
            with contextlib.suppress(OSError):
                if not entry.is_symlink():
                    count += 1
            if count >= _IMAGE_COUNT_CAP:
                return count
        return count

    @classmethod
    def _images_card(cls) -> dict[str, Any]:
        from dreamference.chat.image_search_sidecar import (
            IMAGE_SEARCH_CONTAINER_NAME,
            IMAGE_SEARCH_HOST_PORT,
            IMAGE_STORE_DIR,
            SESSION_ADMIN_LINK,
            SIGLIP_CONTAINER_NAME,
        )

        state, main_mem = cls._sidecar_container_info(IMAGE_SEARCH_CONTAINER_NAME)
        siglip_state, siglip_mem = cls._sidecar_container_info(SIGLIP_CONTAINER_NAME)
        running = state == STATE_RUNNING
        siglip_running = siglip_state == STATE_RUNNING
        enabled = bool(state)
        total_mem: int | None = None
        if main_mem is not None or siglip_mem is not None:
            total_mem = (main_mem or 0) + (siglip_mem or 0)
        stored_count = cls._count_stored_images(Path(IMAGE_STORE_DIR))
        mcp_ready = False
        with contextlib.suppress(OSError):
            mcp_ready = Path(SESSION_ADMIN_LINK).is_file()
        return {
            "id": "images",
            "running": running,
            "enabled": enabled,
            "state": STATE_RUNNING if running else ("stopped" if enabled else "absent"),
            "memoryBytes": total_mem if running else None,
            "settings": {
                "port": IMAGE_SEARCH_HOST_PORT,
                "bind": "loopback",
                "siglipRunning": siglip_running,
                "storedImages": stored_count,
                "mcpReady": mcp_ready,
            },
        }

    @classmethod
    def _voice_card(cls) -> dict[str, Any]:
        from dreamference.chat.speech_sidecar import STT_CONTAINER_NAME, STT_HOST_PORT, STT_MODEL

        state, mem_bytes = cls._sidecar_container_info(STT_CONTAINER_NAME)
        running = state == STATE_RUNNING
        enabled = bool(state)
        return {
            "id": "voice",
            "running": running,
            "enabled": enabled,
            "state": STATE_RUNNING if running else ("stopped" if enabled else "absent"),
            "memoryBytes": mem_bytes,
            "settings": {
                "port": STT_HOST_PORT,
                "bind": "loopback",
                "model": STT_MODEL,
                "device": "cpu",
            },
        }

    @classmethod
    def _codex_card(cls) -> dict[str, Any]:
        built, running, mem_bytes = cls._codex_daemon_info()
        return {
            "id": "codex",
            "running": running,
            "enabled": running,
            "state": STATE_RUNNING if running else ("stopped" if built else "missing"),
            "memoryBytes": mem_bytes if running else None,
            "settings": {
                "binaryReady": built,
                "mode": "daemon",
            },
        }

    @classmethod
    def _code_card(cls) -> dict[str, Any]:
        from dreamference.cli.code_index_setup import CodeIndexSetup
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        ragon_code = Path(CodexBrandedBuilder.executable_path()).with_name("ragon-code")
        binary_ready = ragon_code.is_file()
        pins = CodeIndexSetup.pins()
        installed_pins = sum(1 for pin in pins if CodeIndexSetup.is_installed(pin))
        ready = binary_ready and (not pins or installed_pins == len(pins))
        return {
            "id": "code",
            "running": None,
            "enabled": ready,
            "state": "ready" if ready else "missing",
            "memoryBytes": None,
            "settings": {
                "binaryReady": binary_ready,
                "installedIndexers": installed_pins,
                "totalIndexers": len(pins),
                "execution": "on_demand",
            },
        }

    @classmethod
    def _docs_card(cls) -> dict[str, Any]:
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
        from dreamference.runner.docs_index_setup import DocsIndexSetup

        ragon_docs = Path(CodexBrandedBuilder.executable_path()).with_name("ragon-docs")
        binary_ready = ragon_docs.is_file()
        missing_libs = 0
        missing_ocr = 0
        with contextlib.suppress(OSError, ValueError):
            missing_libs = len(DocsIndexSetup.missing(include_ocr=False))
            missing_ocr = len(DocsIndexSetup.missing_ocr())
        ready = binary_ready and missing_libs == 0
        return {
            "id": "docs",
            "running": None,
            "enabled": ready,
            "state": "ready" if ready else "missing",
            "memoryBytes": None,
            "settings": {
                "binaryReady": binary_ready,
                "runtimeReady": missing_libs == 0,
                "ocrReady": missing_ocr == 0,
                "execution": "sandboxed_on_demand",
            },
        }

    @classmethod
    def _desktop_card(cls) -> dict[str, Any]:
        info = cls._desktop_installed_info()
        ready = bool(info["installed"] and info["bundledRagon"])
        return {
            "id": "desktop",
            "running": None,
            "enabled": bool(info["installed"]),
            "state": "ready" if ready else ("stopped" if info["installed"] else "missing"),
            "memoryBytes": None,
            "settings": info,
        }

    @classmethod
    def _sidecar_items(cls) -> list[dict[str, Any]]:
        return [
            cls._searxng_card(include_engines=False),
            cls._google_card(),
            cls._images_card(),
            cls._voice_card(),
            cls._codex_card(),
            cls._code_card(),
            cls._docs_card(),
            cls._desktop_card(),
        ]

    @classmethod
    def _airgap_status_fields(cls) -> dict[str, Any]:
        from dreamference.node.node_identity import NodeIdentity

        snap = cls._airgap_resolver_snapshot()
        return {
            "node": NodeIdentity.read(),
            **snap,
            "lastAudit": cls._read_last_egress_audit(),
            "items": cls._sidecar_items(),
        }

    @classmethod
    def airgap_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`airgap.status`: effective air-gap state, last egress audit, and sidecar cards."""
        del inputs
        cls._register_sidecar_secrets(AIRGAP_STATUS)
        fields = cls._airgap_status_fields()
        summary = (
            "Air-gap is on for this node."
            if fields["level"] == ON
            else "Air-gap is off for this node."
        )
        return {"summary": summary, "fields": fields}

    @classmethod
    def _airgap_mismatch_refusal(cls, wanted: str, override: object) -> dict[str, Any]:
        if override == _OVERRIDE_RESOLVER:
            text_key, code = _OVERRIDE_MESSAGES[_OVERRIDE_RESOLVER]
            return cls._refused(cls._text(text_key), refused=code)
        if wanted == OFF and isinstance(override, str) and override in _OVERRIDE_MESSAGES:
            text_key, code = _OVERRIDE_MESSAGES[override]
            return cls._refused(cls._text(text_key), refused=code)
        return cls._refused(cls._text("airgap_mismatch"), refused="readback_mismatch")

    @classmethod
    def airgap_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`airgap.set`: writes node-wide `ragon_airgapped` and verifies effective read-back."""
        import stat

        cls._register_sidecar_secrets(AIRGAP_SET)
        wanted = inputs.get("level")
        if wanted not in (OFF, ON):
            return cls._refused(cls._text("not_choice", field="level"), refused="inputs")
        user_path = ConfigPathResolver.user_path()
        previous: bytes | None = None
        previous_mode: int | None = None
        if user_path.exists():
            try:
                st = user_path.stat()
                if stat.S_ISDIR(st.st_mode):
                    raise IsADirectoryError
                previous_mode = stat.S_IMODE(st.st_mode)
                previous = user_path.read_bytes()
            except OSError:
                return cls._refused(cls._text("airgap_unwritable"), refused="config_unwritable")
        try:
            cls._write_user_airgap_toml(user_path, str(wanted))
        except (OSError, ValueError):
            cls._restore_file_bytes(user_path, previous, previous_mode)
            return cls._refused(cls._text("airgap_unwritable"), refused="config_unwritable")

        snap = cls._airgap_resolver_snapshot()
        if snap["level"] != wanted:
            cls._restore_file_bytes(user_path, previous, previous_mode)
            return cls._airgap_mismatch_refusal(str(wanted), snap.get("overrideTier"))

        fields = cls._airgap_status_fields()
        summary = (
            "Air-gap switched on for this node. Switch it off here to restore network actions."
            if wanted == ON
            else "Air-gap switched off for this node. Switch it on here to cut network actions."
        )
        return {"ok": True, "summary": summary, "fields": fields}

    @classmethod
    def searxng_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`searxng.status`: structured SearXNG container, memory, settings and engine counts."""
        del inputs
        cls._register_sidecar_secrets(SEARXNG_STATUS)
        card = cls._searxng_card(include_engines=True)
        summary = "SearXNG is running." if card["running"] else "SearXNG is not running."
        return {"summary": summary, "fields": card}

    @classmethod
    def google_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`google.status`: structured Google service state without emails or OAuth tokens."""
        del inputs
        cls._register_sidecar_secrets(GOOGLE_STATUS)
        card = cls._google_card()
        summary = (
            "Google service is running." if card["running"] else "Google service is not running."
        )
        return {"summary": summary, "fields": card}

    @classmethod
    def images_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`images.status`: structured image search and SigLIP sidecar state without secrets."""
        del inputs
        cls._register_sidecar_secrets(IMAGES_STATUS)
        card = cls._images_card()
        summary = "Image search is running." if card["running"] else "Image search is not running."
        return {"summary": summary, "fields": card}

    @classmethod
    def voice_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`voice.status`: structured speech-to-text sidecar state and memory."""
        del inputs
        cls._register_sidecar_secrets(VOICE_STATUS)
        card = cls._voice_card()
        summary = (
            "Speech-to-text is running." if card["running"] else "Speech-to-text is not running."
        )
        return {"summary": summary, "fields": card}

    @classmethod
    def desktop_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`desktop.status`: structured desktop app installation and sandbox status."""
        del inputs
        cls._register_sidecar_secrets(DESKTOP_STATUS)
        card = cls._desktop_card()
        summary = (
            "Desktop app is installed."
            if card["enabled"]
            else "Desktop app is not installed on this node."
        )
        return {"summary": summary, "fields": card}

    @classmethod
    def _cert_mutation_answer(cls, action: str) -> dict[str, Any] | None:
        if action not in (CERT_RENEW, CERT_REVOKE):
            return None
        lifecycle_reason = cls._text("cert_lifecycle_unavailable")
        return cls._refused(
            lifecycle_reason,
            refused="cert_lifecycle_unavailable",
            greyed=True,
            reason=lifecycle_reason,
        )

    @classmethod
    def _project_certificate_row(
        cls, row: Mapping[str, Any], expected_node_id: str
    ) -> dict[str, Any] | None:
        """Projects one verified certificate inventory row onto a closed metadata allowlist."""
        if row.get("node_id") != expected_node_id:
            return None
        service = row.get("service")
        state = row.get("state")
        if (
            not isinstance(service, str)
            or service not in _CERT_SERVICES
            or not isinstance(state, str)
            or state not in _CERT_STATES
        ):
            return None
        projected: dict[str, Any] = {
            "nodeId": expected_node_id,
            "service": service,
            "state": state,
            "renewal": "unavailable",
            "revocation": "unavailable",
            "renewable": False,
            "revocable": False,
        }
        if state == _CERT_STATE_AVAILABLE:
            evidence = row.get("evidence")
            expires_at = row.get("expires_at")
            fingerprint = row.get("fingerprint")
            issuer_fp = row.get("issuer_fingerprint")
            if (
                not isinstance(evidence, str)
                or evidence not in _CERT_EVIDENCE
                or not isinstance(expires_at, str)
                or not _UTC_ISO_RE.fullmatch(expires_at)
                or not isinstance(fingerprint, str)
                or not _HEX_64_RE.fullmatch(fingerprint)
                or not isinstance(issuer_fp, str)
                or not _HEX_64_RE.fullmatch(issuer_fp)
            ):
                projected["state"] = "unavailable"
                projected["reason"] = "certificate_unverified"
                return projected
            projected["evidence"] = evidence
            projected["expiresAt"] = expires_at
            projected["fingerprint"] = fingerprint
            projected["issuerFingerprint"] = issuer_fp
            return projected

        raw_reason = row.get("reason")
        projected["reason"] = (
            raw_reason
            if isinstance(raw_reason, str) and raw_reason in _CERT_REASONS
            else "certificate_unverified"
        )
        return projected

    @classmethod
    def _read_projected_certificates(
        cls,
    ) -> tuple[str | None, bool, str | None, list[dict[str, Any]]]:
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.remote.remote_certificate_inventory import RemoteCertificateInventory

        try:
            node_id = NodeIdentity.read()
            raw_rows = RemoteCertificateInventory.read()
        except Exception:  # noqa: BLE001 - fail closed without leaking exception strings or paths
            return None, True, "node_identity_unavailable", []

        if not isinstance(node_id, str) or not node_id or len(raw_rows) != len(_CERT_SERVICES):
            return None, True, "node_identity_unavailable", []

        projected_certs: list[dict[str, Any]] = []
        seen_services: list[str] = []
        for item in raw_rows:
            if not isinstance(item, Mapping):
                return None, True, "node_identity_unavailable", []
            projected = cls._project_certificate_row(item, node_id)
            if projected is None or projected["service"] in seen_services:
                return None, True, "node_identity_unavailable", []
            seen_services.append(str(projected["service"]))
            projected_certs.append(projected)
        if tuple(seen_services) != _CERT_SERVICES:
            return None, True, "node_identity_unavailable", []
        return node_id, False, None, projected_certs

    @classmethod
    def cert_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`cert.list`: read-only node TLS certificates and primary all-users API key metadata."""
        del inputs
        verified_node_id, certs_unavailable, certs_reason, projected_certs = (
            cls._read_projected_certificates()
        )
        accounts = AdminAccounts()
        actor = cls.current_admin()
        regular_keys: list[dict[str, Any]] | None
        regular_keys_unavailable: bool
        if not accounts.owns_primary():
            regular_keys = None
            regular_keys_unavailable = True
        elif not accounts.store_path.exists() and (
            actor is None or actor.get("id") == _OWNER_ACTOR_ID
        ):
            regular_keys = []
            regular_keys_unavailable = False
        else:
            regular_keys, regular_keys_unavailable = accounts.regular_keys_for_admin()

        summary = (
            "Certificate inventory is unavailable for this node."
            if certs_unavailable
            else "Certificate and API key inventory ready."
        )
        return {
            "ok": True,
            "summary": summary,
            "fields": {
                "nodeId": verified_node_id,
                "certificatesUnavailable": certs_unavailable,
                "certificatesReason": certs_reason,
                "certificates": projected_certs,
                "regularKeys": regular_keys,
                "regularKeysUnavailable": regular_keys_unavailable,
            },
        }

    # ---- SWE-bench, Adapter, Gmail, and Chat group Report reads (row X15, part 3) ----------

    @staticmethod
    def _group_report_fields(action: str, inputs: Mapping[str, Any], text: str) -> dict[str, Any]:
        messenger = str(inputs.get("messenger") or "")
        lines = [ln.strip() for ln in text.splitlines() if ln.strip()]

        def group_list() -> dict[str, Any]:
            items = []
            for line in lines:
                group_id, _, display_name = line.partition(" ")
                items.append(
                    {
                        "id": group_id,
                        "group": group_id,
                        "messenger": messenger,
                        "name": display_name.strip(),
                    }
                )
            return {"messenger": messenger, "items": items}

        def member_list() -> dict[str, Any]:
            group_id = str(inputs.get("group") or "")
            items = [
                {
                    "id": member,
                    "user": member,
                    "group": group_id,
                    "messenger": messenger,
                }
                for member in lines
            ]
            return {"messenger": messenger, "group": group_id, "items": items}

        builder = {
            "chat.group.list": group_list,
            "chat.group.member-list": member_list,
        }.get(action)
        return builder() if builder is not None else {}

    @classmethod
    def chat_group_list_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.group.list`: structured allowed groups for a messenger bridge."""
        return cls.group_command("chat.group.list", inputs)

    @classmethod
    def chat_group_member_list_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`chat.group.member-list`: structured members of an allowed messenger group."""
        return cls.group_command("chat.group.member-list", inputs)

    @classmethod
    def swe_bench_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`swe-bench.report`: structured resolved counts, optional comparison, and instance rows."""
        from dreamference.swe_bench.swe_bench_evaluator import DROP_TEST_HUNKS
        from dreamference.swe_bench.swe_bench_report import SweBenchReport
        from dreamference.swe_bench.swe_bench_run_store import SweBenchRunStore

        run_name = str(inputs["run"])
        variant = DROP_TEST_HUNKS if inputs.get("dropTestHunks") else None
        data = SweBenchReport.summary(SweBenchRunStore(run_name), variant, details=False)
        if data is None:
            return {"ok": False, "summary": f"SWE-bench run {run_name} not found.", "fields": {}}
        against_name = inputs.get("against")
        against_data: dict[str, Any] | None = None
        if against_name:
            against_data = SweBenchReport.summary(
                SweBenchRunStore(str(against_name)), variant, details=False
            )
            if against_data is None:
                return {
                    "ok": False,
                    "summary": f"Comparison run {against_name} not found.",
                    "fields": {},
                }
        raw_manifest = data.get("manifest")
        instances = raw_manifest.get("instances") if isinstance(raw_manifest, Mapping) else []
        raw_states = data.get("states")
        states: Mapping[str, Any] = raw_states if isinstance(raw_states, Mapping) else {}
        raw_results = data.get("results")
        results: Mapping[str, Any] = raw_results if isinstance(raw_results, Mapping) else {}
        raw_against_results = against_data.get("results") if against_data is not None else None
        against_results: Mapping[str, Any] = (
            raw_against_results if isinstance(raw_against_results, Mapping) else {}
        )
        items: list[dict[str, Any]] = []
        for inst in instances if isinstance(instances, list) else []:
            inst_id = str(inst)
            state_obj = states.get(inst_id)
            status = (
                str(state_obj.get("status") or "pending")
                if isinstance(state_obj, Mapping)
                else "pending"
            )
            verdict = results.get(inst_id)
            row: dict[str, Any] = {
                "id": inst_id,
                "instance": inst_id,
                "status": status,
                "graded": inst_id in results,
                "resolved": bool(verdict.get("resolved")) if isinstance(verdict, Mapping) else None,
            }
            if against_data is not None:
                other = against_results.get(inst_id)
                row["againstResolved"] = (
                    bool(other.get("resolved")) if isinstance(other, Mapping) else None
                )
            items.append(row)
        fields: dict[str, Any] = {
            "run": run_name,
            "variant": variant,
            "validated": data.get("validated", 0),
            "finished": data.get("finished", 0),
            "graded": data.get("graded", 0),
            "ungraded": data.get("ungraded", 0),
            "resolved": data.get("resolved", 0),
            "items": items,
        }
        if against_data is not None:
            fields["against"] = {
                "run": str(against_name),
                "validated": against_data.get("validated", 0),
                "finished": against_data.get("finished", 0),
                "graded": against_data.get("graded", 0),
                "resolved": against_data.get("resolved", 0),
            }
        summary = (
            f"{run_name}: {fields['resolved']}/{fields['graded']} resolved "
            f"({fields['finished']}/{fields['validated']} finished)."
        )
        return {"summary": summary, "fields": fields}

    @classmethod
    def adapter_list_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`adapter.list`: structured installed LoRA adapters and optional release catalogue."""
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware.adapter_catalog import AdapterCatalog
        from dreamference.hardware.adapter_store import AdapterStore
        from dreamference.hardware.adapter_verifier import AdapterVerifier

        config = DreamferenceConfig()
        base = AdapterVerifier.served_base(config.vllm_host, config.model)
        installed_map = AdapterStore.entries()
        installed_rows: list[dict[str, Any]] = []
        items: list[dict[str, Any]] = []
        copied_keys = ("name", "version", "display_name", "repo", "commit", "rank", "trust")
        for _, entry in sorted(installed_map.items()):
            base_matches = base is not None and (
                entry.get("base_repo"),
                entry.get("base_revision"),
            ) == (base["repo"], base["revision"])
            row = {
                **{key: entry.get(key) for key in copied_keys},
                "base": entry.get("base_repo"),
                "base_matches": base_matches,
            }
            installed_rows.append(row)
            items.append(
                {
                    "id": str(row.get("name") or f"installed-{len(items)}"),
                    "kind": "installed",
                    **row,
                }
            )
        include_available = bool(inputs.get("available"))
        available_rows = list(AdapterCatalog.available()) if include_available else []
        for idx, entry in enumerate(available_rows):
            name = str(entry.get("name") or f"catalog-{idx}")
            items.append(
                {
                    "id": f"available:{name}",
                    "kind": "available",
                    "name": name,
                    "version": entry.get("version"),
                    "display_name": entry.get("display_name"),
                    "base_alias": entry.get("base_alias"),
                    "installed": name in installed_map,
                }
            )
        return {
            "summary": f"{len(installed_rows)} installed adapter(s).",
            "fields": {
                "installed": installed_rows,
                "available": available_rows,
                "base": base,
                "items": items,
            },
        }

    @classmethod
    def gmail_status_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`gmail.status`: structured connected Gmail mailbox accounts."""
        del inputs
        from dreamference.chat.gmail_client import GmailClient

        payload = GmailClient.status()
        if payload.get("error"):
            return {"ok": False, "summary": str(payload["error"]), "fields": {}}
        connected = bool(payload.get("connected"))
        raw_email = str(payload.get("email") or "").strip()
        accounts = (
            [addr.strip() for addr in raw_email.split(",") if addr.strip()] if connected else []
        )
        items = (
            [{"id": addr, "account": addr, "connected": True} for addr in accounts]
            if accounts
            else [{"id": "gmail", "account": None, "connected": connected}]
        )
        summary = f"Connected: {raw_email}" if connected else "No Gmail account is connected."
        return {
            "summary": summary,
            "fields": {
                "connected": connected,
                "email": raw_email or None,
                "accounts": accounts,
                "items": items,
            },
        }

    @classmethod
    def gmail_search_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`gmail.search`: structured matching messages across connected Gmail mailboxes."""
        from dreamference.chat.gmail_client import GmailClient

        query = str(inputs["query"])
        limit = int(inputs.get("n") or 10)
        payload = GmailClient.search(query, limit=limit)
        if payload.get("error"):
            return {"ok": False, "summary": str(payload["error"]), "fields": {}}
        raw_messages = payload.get("messages")
        messages = raw_messages if isinstance(raw_messages, list) else []
        items = [
            {
                "id": str(msg.get("id") or f"msg-{idx}"),
                "subject": str(msg.get("subject") or ""),
                "from": str(msg.get("from") or ""),
                "date": str(msg.get("date") or ""),
                "snippet": str(msg.get("snippet") or ""),
                "account": msg.get("account"),
            }
            for idx, msg in enumerate(messages)
            if isinstance(msg, Mapping)
        ]
        raw_errors = payload.get("errors")
        errors = raw_errors if isinstance(raw_errors, list) else []
        return {
            "summary": f"{len(items)} message(s) matched.",
            "fields": {"query": query, "limit": limit, "errors": errors, "items": items},
        }

    @classmethod
    def gmail_read_report(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`gmail.read`: structured message headers and bounded untrusted body."""
        from dreamference.chat.gmail_client import GmailClient

        message_id = str(inputs["id"])
        default_max_chars = 8000
        max_chars = int(inputs.get("maxChars") or default_max_chars)
        payload = GmailClient.read(message_id)
        if payload.get("error"):
            return {"ok": False, "summary": str(payload["error"]), "fields": {}}
        raw_body = str(payload.get("body") or "")
        truncated = len(raw_body) > max_chars
        row: dict[str, Any] = {
            "id": message_id,
            "from": payload.get("from"),
            "to": payload.get("to"),
            "date": payload.get("date"),
            "subject": payload.get("subject"),
            "body": raw_body[:max_chars],
            "truncated": truncated,
            "maxChars": max_chars,
            "untrusted": True,
        }
        summary = str(payload.get("subject") or message_id)[:200]
        return {"summary": summary, "fields": {**row, "items": [row]}}

    # ---- the command ---------------------------------------------------------------------------

    @classmethod
    def _is_read_worker_request(cls, request: Mapping[str, Any]) -> bool:
        """Whether `request` is permitted on the persistent read-only worker."""
        op = request.get("op")
        if op == OP_JOB_RECEIPT:
            return request.get("inline") is True and request.get("claim") is not True
        if op is not None and op != OP_SHOW:
            return op in (OP_AVAILABILITY, OP_CHOICES)
        action = request.get("action")
        inputs = request.get("inputs", {})
        if (
            not isinstance(action, str)
            or not isinstance(inputs, Mapping)
            or action in NON_WARM_READ_ACTIONS
            or request.get("stepUp") is True
        ):
            return False
        section = catalogue.load_catalogue()
        if action not in section["actions"]:
            return False
        entry = section["actions"][action]
        if entry.get("inherit") is not None:
            return False
        eff = catalogue.effective(action, inputs, section)
        root_ok = eff["root"] == NO_ROOT or action in PURE_INSTRUCTION_READS
        return eff["risk"] == READ_RISK and not eff["long"] and not eff["cuts"] and root_ok

    @staticmethod
    def _read_worker_line(source: TextIO, cap: int) -> tuple[str | None, bool]:
        """Reads one newline-terminated request up to `cap` UTF-8 bytes; `(None, False)` on EOF."""
        chunks: list[str] = []
        used = 0
        overflow = False
        while True:
            ch = source.read(1)
            if ch == "":
                return (None, False) if used == 0 and not overflow else ("", True)
            if ch == _NEWLINE:
                return ("" if overflow else "".join(chunks), overflow)
            if not overflow:
                used += len(ch.encode("utf-8"))
                if used > cap:
                    overflow = True
                else:
                    chunks.append(ch)

    @classmethod
    def _eval_read_worker_line(cls, raw: str, overflow: bool) -> dict[str, Any]:
        """Validates and executes one read-worker line with isolated output and reset state."""
        if overflow:
            return cls._refused(cls._text("too_large"), refused="request")
        try:
            parsed = json.loads(raw.lstrip("\ufeff"))
        except (ValueError, RecursionError):
            return cls._refused(cls._text("bad_request"), refused="request")
        if not isinstance(parsed, dict):
            return cls._refused(cls._text("bad_request"), refused="request")
        req_id = parsed.pop(READ_WORKER_RID_KEY, None)
        if not cls._is_read_worker_request(parsed):
            refused_ans = dict(
                cls._refused(cls._text("read_only_worker"), refused="read_only_worker")
            )
            if isinstance(req_id, int | str) and not isinstance(req_id, bool):
                refused_ans[READ_WORKER_RID_KEY] = req_id
            return refused_ans
        cls._once.set(None)
        cls._admin.set(None)
        cls._step_up.set(False)
        cls._platform.set(None)
        cls._job_id.set(None)
        try:
            with (
                contextlib.redirect_stdout(io.StringIO()),
                contextlib.redirect_stderr(io.StringIO()),
            ):
                result = dict(cls.run(parsed))
                if isinstance(req_id, int | str) and not isinstance(req_id, bool):
                    result[READ_WORKER_RID_KEY] = req_id
                return result
        finally:
            cls._once.set(None)
            cls._admin.set(None)
            cls._step_up.set(False)
            cls._platform.set(None)
            cls._job_id.set(None)

    @staticmethod
    def _configure_utf8_stdio(stdin: TextIO | None, stdout: TextIO | None) -> None:
        """Reconfigures default standard streams to UTF-8 on Windows console codepages."""
        for explicit, default_stream in ((stdin, sys.stdin), (stdout, sys.stdout)):
            reconfigure = getattr(default_stream, "reconfigure", None) if explicit is None else None
            if callable(reconfigure):
                with contextlib.suppress(AttributeError, OSError, ValueError):
                    reconfigure(encoding="utf-8", errors="replace")

    @classmethod
    def run_read_worker(
        cls,
        stdin: TextIO | None = None,
        stdout: TextIO | None = None,
    ) -> int:
        """Runs the persistent read-only NDJSON worker loop (`ragon-admin admin-exec --read-worker`).

        Args:
            stdin: Request stream; `sys.stdin` when absent.
            stdout: Response stream; `sys.stdout` when absent.

        Returns:
            0 when standard input closes cleanly.
        """
        cls._configure_utf8_stdio(stdin, stdout)
        source, sink = stdin or sys.stdin, stdout or sys.stdout
        sink.write(READ_WORKER_GREETING)
        sink.flush()
        while True:
            raw, overflow = cls._read_worker_line(source, MAX_REQUEST_BYTES)
            if raw is None:
                return 0
            answer = cls._eval_read_worker_line(raw, overflow)
            sink.write(json.dumps(answer, ensure_ascii=False, separators=(",", ":")) + "\n")
            sink.flush()

    @classmethod
    def main(
        cls,
        stdin: TextIO | None = None,
        stdout: TextIO | None = None,
        *,
        job_id: str | None = None,
        read_worker: bool = False,
    ) -> int:
        """`ragon-admin admin-exec`: one request, `--read-worker`, or `--job <id>` in a unit.

        Args:
            stdin: The input stream; `sys.stdin` when absent.
            stdout: The output stream; `sys.stdout` when absent.
            job_id: The queued job's id when launched by `ragon-admin-job@<id>.service`.
            read_worker: Run as the persistent read-only NDJSON worker.

        Returns:
            0 whenever an answer was written (or `--job` ended `done`), 1 otherwise.
        """
        if read_worker and job_id is not None:
            return 1
        if read_worker:
            return cls.run_read_worker(stdin, stdout)
        if job_id is not None:
            return cls.execute_job(job_id)
        from dreamference.node.move_primary import MAX_STEP_BYTES, MovePrimary

        cls._configure_utf8_stdio(stdin, stdout)
        source, sink = stdin or sys.stdin, stdout or sys.stdout
        # Only a node step may pass the usual cap (the accounts database of a move-primary); the
        # cap counts bytes, and a request past 1 MiB must show a node step's shape before it is
        # parsed (the hop's own gate, `MovePrimary.large_request_ok`).
        raw, size = MovePrimary.read_request(source, MAX_STEP_BYTES)
        large = size > MAX_REQUEST_BYTES
        request: object = None
        if raw is not None and (not large or MovePrimary.large_request_ok(raw, size)):
            try:
                request = json.loads(raw.lstrip("\ufeff"))
            except (ValueError, RecursionError):
                request = None
        step = isinstance(request, dict) and cls.node_step(str(request.get("action"))) is not None
        if size > MAX_STEP_BYTES or (large and not step):
            answer = cls._refused(cls._text("too_large"), refused="request")
        elif isinstance(request, dict):
            answer = cls.run(request)
        else:
            answer = cls._refused(cls._text("bad_request"), refused="request")
        sink.write(json.dumps(answer, ensure_ascii=False) + "\n")
        sink.flush()
        return 0

    @staticmethod
    def _telemetry_export_handlers() -> dict[str, Handler]:
        from dreamference.admin.telemetry_export_actions import TelemetryExportActions

        return TelemetryExportActions.runner_handlers()

    @staticmethod
    def _cluster_index_handlers() -> dict[str, Handler]:
        from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

        return AdminClusterIndexActions.runner_handlers()

    @staticmethod
    def _apply_cluster_index_lists(
        action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

        AdminClusterIndexActions.apply_picker_lists(action, lists, resolved)

    @staticmethod
    def _chat_handlers() -> dict[str, Handler]:
        from dreamference.admin.chat_actions import AdminChatActions

        return AdminChatActions.runner_handlers()
