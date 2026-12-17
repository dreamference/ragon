"""Which Admin actions this node can run, and why not when it cannot (the availability inventory).

The official Admin REST API (specs/DREAMFERENCE_RAGON_ADMIN_REST_API.md) lets a client discover
what the selected node actually implements instead of inferring it from a screenshot or the
catalogue. This module answers that from the same checks the runner applies before it runs an
action (`AdminRunner._blocked` and the web runtime's root gate), comparing the installed CLI,
the release catalogue and the shipped page models.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final

from dreamference.admin import catalogue
from dreamference.admin.runner import (
    AIRGAP_OFF,
    AUDIT_EGRESS,
    AUDIT_SURFACE_FIELD,
    CERT_RENEW,
    CERT_REVOKE,
    NO_ROOT,
    PLANNED,
    READ_RISK,
    SECRET_OUTPUT,
    AdminRunner,
)

# The state codes, stable for API clients (the reasons are English text and may change).
READY: Final[str] = "ready"
STATE_PLANNED: Final[str] = "planned"
LIFECYCLE: Final[str] = "lifecycle"
NO_SOURCE: Final[str] = "no_source"
PLATFORM: Final[str] = "platform"
STATE_SECRET_OUTPUT: Final[str] = "secret_output"
AIRGAPPED: Final[str] = "airgapped"
NOT_WIRED: Final[str] = "not_wired"
TICKET: Final[str] = "ticket"
MANUAL: Final[str] = "manual"
NO_RUNNER: Final[str] = "no_runner"
STATES: Final[tuple[str, ...]] = (
    READY,
    STATE_PLANNED,
    LIFECYCLE,
    NO_SOURCE,
    PLATFORM,
    STATE_SECRET_OUTPUT,
    AIRGAPPED,
    NOT_WIRED,
    TICKET,
    MANUAL,
    NO_RUNNER,
)

ROOT_MANUAL: Final[str] = "manual"
DANGER_RISK: Final[str] = "danger"
SCOPE_READ: Final[str] = "read"
SCOPE_OPERATE: Final[str] = "operate"
SCOPE_ADMIN: Final[str] = "admin"

# Root actions the web runtime still hands to the runner (runtime.rs `allows_runtime_root`); every
# other root action is the root-ticket dispatcher's (ticket) or a human's (manual).
RUNTIME_ROOT_ACTIONS: Final[frozenset[str]] = frozenset(
    {"host.setup", "host.root-helper.install", "host.root-helper.remove", "update.full"}
)
PURE_INSTRUCTION_ACTIONS: Final[frozenset[str]] = frozenset(
    {
        "host.root-helper.install",
        "host.root-helper.remove",
        "host.root-helper.status",
        "update.full",
    }
)
# Read-labelled catalogue entries that enqueue work, mutate state, or fan out when invoked.
NON_WARM_READ_ACTIONS: Final[frozenset[str]] = frozenset(
    {"diag.bundle", "audit.egress", "node.fetch", "fleet.run", "main-model.inspect"}
)
# Accounts live on the primary only (mod.rs `is_accounts_action`).
PRIMARY_ONLY_PREFIXES: Final[tuple[str, ...]] = ("node.user.", "node.group.")
# Platforms where the installed `ragon-admin` Admin runner executes locally.
SUPPORTED_RUNNER_PLATFORMS: Final[frozenset[str]] = frozenset({"linux", "darwin", "win32"})
# Catalogue actions referenced by shipped Admin UI page models (desktop/ui/src/admin).
PAGE_ACTIONS: Final[frozenset[str]] = frozenset(
    {
        "admin.key.list",
        "admin.key.revoke",
        "airgap.set",
        "airgap.status",
        "alerts.list",
        "audit.egress",
        "audit.export",
        "audit.search",
        "backup.destination",
        "backup.destinations",
        "backup.now",
        "backup.restore",
        "backup.set",
        "backup.status",
        "cert.list",
        "cert.renew",
        "cert.revoke",
        "chat.group.allow",
        "chat.group.disallow",
        "chat.group.list",
        "chat.group.member-add",
        "chat.group.member-list",
        "chat.group.member-remove",
        "code.setup",
        "codex.build",
        "codex.start",
        "codex.stop",
        "codex.test",
        "dashboard.summary",
        "desktop.build",
        "desktop.install",
        "desktop.status",
        "diag.bundle",
        "docs.setup",
        "energy.show",
        "fleet.run",
        "fleet.tag.remove",
        "fleet.tag.set",
        "forge.backup",
        "forge.move",
        "forge.off",
        "forge.on",
        "forge.password",
        "forge.promote",
        "forge.restore",
        "forge.status",
        "forge.storage",
        "google.start",
        "google.status",
        "google.stop",
        "host.check",
        "host.root-helper.install",
        "host.root-helper.remove",
        "host.root-helper.status",
        "host.setup",
        "images.start",
        "images.status",
        "images.stop",
        "labs.list",
        "labs.set",
        "logs",
        "metrics.history",
        "node.drain",
        "node.group.list",
        "node.group.remove",
        "node.group.set",
        "node.list",
        "node.primary",
        "node.reboot",
        "node.shutdown",
        "node.undrain",
        "node.user.channels",
        "node.user.demote",
        "node.user.invite",
        "node.user.invite-revoke",
        "node.user.invites",
        "node.user.limits",
        "node.user.list",
        "node.user.promote",
        "node.user.purge",
        "node.user.remove",
        "node.user.reset",
        "node.user.restore",
        "node.user.stop",
        "node.user.usage",
        "placement.set",
        "placement.show",
        "quiet-hours.set",
        "searxng.start",
        "searxng.status",
        "server.logs",
        "server.start",
        "server.stop",
        "services.restart",
        "status",
        "storage.clean",
        "storage.usage",
        "swe-bench.build-images",
        "swe-bench.clean",
        "swe-bench.eval",
        "swe-bench.merge",
        "swe-bench.pin-images",
        "swe-bench.report",
        "swe-bench.run",
        "swe-bench.setup",
        "swe-bench.shard",
        "swe-bench.smoke",
        "swe-bench.status",
        "update.run",
        "voice.start",
        "voice.status",
        "voice.stop",
    }
)
NEXT_ACTIONS: Final[dict[str, str]] = {
    AIRGAPPED: "airgap.set",
    TICKET: "host.root-helper.status",
}
TEXT: Final[dict[str, str]] = {
    "ticket": "This action needs the root helper and runs through a root ticket.",
    "manual": "This action is a command a person runs as root on the node.",
    "no_runner": "This node's platform has no Admin runner yet.",
}


class AdminAvailability:
    """The availability inventory of the catalogue's actions for one node or assumed environment."""

    @dataclass(frozen=True)
    class NodeFacts:
        """Environment facts determining action availability on one node."""

        platform: str
        has_source: bool
        airgapped: bool
        runner: bool = True

    @classmethod
    def min_scope(cls, entry: Mapping[str, Any]) -> str | None:
        """The minimum Admin API key scope required for an entry, or None when `noKey` applies.

        Args:
            entry: Catalogue descriptor for one action.

        Returns:
            `"read"`, `"operate"`, `"admin"`, or None when keys are disallowed.
        """
        if entry.get("noKey"):
            return None
        risk = str(entry["risk"])
        if risk == DANGER_RISK:
            return SCOPE_ADMIN
        if risk == READ_RISK and not entry.get("long") and not entry.get("inherit"):
            return SCOPE_READ
        return SCOPE_OPERATE

    @classmethod
    def is_warm_read(
        cls,
        action: str,
        inputs: Mapping[str, Any] | None = None,
        section: Mapping[str, Any] | None = None,
    ) -> bool:
        """Whether an action is a bounded side-effect-free read eligible for the warm worker.

        Args:
            action: Catalogue action ID.
            inputs: Optional validated inputs for resolving `when`/`inherit` rules.
            section: Optional loaded catalogue dictionary.

        Returns:
            True only when the resolved operation cannot mutate state or enqueue a job.
        """
        loaded = section or catalogue.load_catalogue()
        actions = loaded["actions"]
        if action not in actions or action in NON_WARM_READ_ACTIONS:
            return False
        entry = actions[action]
        if entry.get("inherit") is not None:
            return False
        resolved = (
            catalogue.effective(action, inputs, loaded)
            if inputs is not None
            else {
                "risk": entry["risk"],
                "long": bool(entry.get("long")),
                "cuts": bool(entry.get("cuts")),
                "root": entry["root"],
            }
        )
        root_ok = resolved["root"] == NO_ROOT or action in PURE_INSTRUCTION_ACTIONS
        return (
            resolved["risk"] == READ_RISK
            and not resolved["long"]
            and not resolved["cuts"]
            and root_ok
        )

    @classmethod
    def cli_missing_inputs(cls, action: str, entry: Mapping[str, Any]) -> list[str]:
        """Inputs declared in the catalogue that the installed CLI parser cannot place."""
        chain = AdminRunner._route(action)
        if chain is None:
            return list(entry["inputs"])
        leaf = chain[-1][0]
        return [
            field
            for field in entry["inputs"]
            if not (action == AUDIT_EGRESS and field == AUDIT_SURFACE_FIELD)
            and AdminRunner._option(leaf, AdminRunner._dest(action, field)) is None
        ]

    @classmethod
    def row(cls, action: str, facts: NodeFacts) -> dict[str, Any]:
        """The availability row of one catalogue action.

        Args:
            action: A catalogue action's name.
            facts: The node's platform, install mode, air-gap state and runner presence.

        Returns:
            Inventory dictionary with state, reason, CLI/handler/page coverage and scope metadata.
        """
        section = catalogue.load_catalogue()
        entry = section["actions"][action]
        has_handler = AdminRunner.handler(action) is not None
        chain_present = AdminRunner._route(action) is not None
        missing_inputs = cls.cli_missing_inputs(action, entry) if chain_present else []
        state, reason = cls._state(action, entry, facts, has_handler=has_handler)
        row: dict[str, Any] = {
            "state": state,
            "risk": entry["risk"],
            "long": bool(entry.get("long")),
            "root": entry["root"],
            "network": bool(entry.get("network")),
            "primaryOnly": action.startswith(PRIMARY_ONLY_PREFIXES),
            "noKey": bool(entry.get("noKey")),
            "minScope": cls.min_scope(entry),
            "warmRead": cls.is_warm_read(action, None, section),
            "cli": chain_present,
            "cliMissingInputs": missing_inputs,
            "handler": has_handler,
            "pageModel": action in PAGE_ACTIONS,
        }
        if reason is not None:
            row["reason"] = reason
        next_action = NEXT_ACTIONS.get(state)
        if next_action is not None:
            row["nextAction"] = next_action
        return row

    @classmethod
    def _state(
        cls,
        action: str,
        entry: Mapping[str, Any],
        facts: NodeFacts,
        *,
        has_handler: bool,
    ) -> tuple[str, str | None]:
        """The state code and reason, in the order the runtime and the runner check them."""
        if not facts.runner:
            return NO_RUNNER, TEXT["no_runner"]
        if entry["root"] != NO_ROOT and action not in RUNTIME_ROOT_ACTIONS:
            kind = MANUAL if entry["root"] == ROOT_MANUAL else TICKET
            return kind, TEXT[kind]
        from dreamference.node.node_serve import NodeServe

        platform_reply = NodeServe.admin_platform_answer(
            action,
            job=bool(entry.get("long") or entry.get("cuts")),
            platform=facts.platform,
        )
        platform_reason = (
            str(platform_reply["reason"])
            if platform_reply is not None
            and isinstance(platform_reply.get("reason"), str)
            and platform_reply["reason"]
            else cls._reason("platform", entry, facts.platform)
        )
        checks: tuple[tuple[bool, str, str], ...] = (
            (PLANNED in entry, STATE_PLANNED, cls._reason("planned", entry, facts.platform)),
            (
                action in (CERT_RENEW, CERT_REVOKE),
                LIFECYCLE,
                cls._reason("cert_lifecycle_unavailable", entry, facts.platform),
            ),
            (
                AdminRunner.is_developer_action(action) and not facts.has_source,
                NO_SOURCE,
                cls._reason("no_source", entry, facts.platform),
            ),
            (platform_reply is not None, PLATFORM, platform_reason),
            (
                action in SECRET_OUTPUT and not has_handler,
                STATE_SECRET_OUTPUT,
                cls._reason("secret_output", entry, facts.platform),
            ),
            (
                facts.airgapped and bool(entry.get("network")),
                AIRGAPPED,
                cls._reason("airgapped", entry, facts.platform),
            ),
            (
                not has_handler and not AdminRunner.wired(action),
                NOT_WIRED,
                cls._reason("not_wired", entry, facts.platform),
            ),
        )
        for hit, state, reason_text in checks:
            if hit:
                return state, reason_text
        return READY, None

    @staticmethod
    def _reason(key: str, entry: Mapping[str, Any], platform: str) -> str:
        """The runner's own English sentence for a state."""
        from dreamference.admin.runner import PLATFORM_NAMES

        values = {
            "spec": str(entry.get(PLANNED, "")),
            "platform": PLATFORM_NAMES.get(platform, platform),
        }
        return AdminRunner._text(key, **values)

    @classmethod
    def inventory(cls, facts: NodeFacts) -> dict[str, Any]:
        """The rows of every catalogue action for one assumed node, with the counts per state.

        Args:
            facts: The node's platform, install mode, air-gap state and runner presence.

        Returns:
            `{"platform", "hasSource", "airgapped", "actions": {name: row}, "counts": {state: n}}`.
        """
        names = sorted(catalogue.load_catalogue()["actions"])
        actions = {name: cls.row(name, facts) for name in names}
        counts = Counter(row["state"] for row in actions.values())
        return {
            "platform": facts.platform,
            "hasSource": facts.has_source,
            "airgapped": facts.airgapped,
            "actions": actions,
            "counts": {state: counts[state] for state in STATES if counts[state]},
        }

    @classmethod
    def here(cls) -> dict[str, Any]:
        """This node's own inventory: its platform, its install mode and its air gap now.

        Returns:
            The `inventory` of this node; a node this code runs on has the runner.
        """
        return cls.inventory(
            NodeFacts(
                platform=AdminRunner.platform_name(),
                has_source=AdminRunner.source_capabilities()["hasSource"],
                airgapped=AdminRunner.airgap_level() != AIRGAP_OFF,
            )
        )

    @classmethod
    def to_capabilities(
        cls,
        inv: Mapping[str, Any],
        *,
        limits: Mapping[str, int | None] | None = None,
    ) -> dict[str, Any]:
        """Projects an inventory dictionary into the OpenAPI `Capabilities` resource shape.

        Args:
            inv: Output of `inventory()` or `here()`.
            limits: Optional `{"sessions", "tokensPerDay"}` effective limits.

        Returns:
            `{"items": [Scope, ...], "nextPageToken": None, "limits": {"sessions", "tokensPerDay"}}`.
        """
        items: list[dict[str, Any]] = []
        for action_id, row in sorted(inv["actions"].items()):
            available = row["state"] == READY
            items.append(
                {
                    "id": action_id,
                    "risk": row["risk"],
                    "available": available,
                    "reason": None if available else row.get("reason"),
                    "reasonCode": None if available else row["state"],
                    "nextAction": row.get("nextAction"),
                    "minScope": row.get("minScope"),
                }
            )
        resolved_limits = {
            "sessions": limits.get("sessions") if limits is not None else None,
            "tokensPerDay": limits.get("tokensPerDay") if limits is not None else None,
        }
        return {
            "items": items,
            "nextPageToken": None,
            "limits": resolved_limits,
        }

    @classmethod
    def has_python_runner(cls, platform: str) -> bool:
        """Whether a shipped node of this platform runs the installed `ragon-admin` runner."""
        return platform in SUPPORTED_RUNNER_PLATFORMS


NodeFacts = AdminAvailability.NodeFacts
