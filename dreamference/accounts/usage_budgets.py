"""The primary's version two usage policy, stored in the gate's read-only mount."""

from collections.abc import Mapping
from pathlib import Path
from typing import Any

from tzlocal import get_localzone_name

from dreamference.accounts.accounts_remote_io import exclusive, write_json
from dreamference.accounts.groups import AccountsGroups
from dreamference.vllm_server.model_gate_usage_policy import (
    BUDGET_FILE,
    DEFAULT_SCOPE,
    GROUP_SCOPE,
    VERSION,
    default_settings,
    empty_periods,
    read_policy,
    validate,
)


class BudgetFile:
    """Owns the single atomic snapshot of both budgets and settings."""

    def __init__(self, gate_dir: Path) -> None:
        """Bind the host editor to the same snapshot the gate can read."""
        self.path = gate_dir / BUDGET_FILE

    def read(self) -> dict:
        """Read a complete policy; report damaged or missing state to the caller."""
        return read_policy(self.path.parent)

    def prepare(self, legacy: Path, people: Mapping[str, str] | None = None) -> dict:
        """Stage a first snapshot, keeping unconfirmed raw counts apart from active budgets.

        Args:
            legacy: The groups file, which names people by account ID.
            people: The live accounts, ID to username: a budget names a person by username. Whoever
                is not in it has no part in the snapshot.
        """
        people = people or {}
        with exclusive(self.path):
            try:
                return self.read()
            except FileNotFoundError:
                pass
            old = AccountsGroups(legacy).read()
            named = {
                "groups": old["groups"],
                "users": {
                    people[user_id]: row
                    for user_id, row in old["users"].items()
                    if user_id in people
                },
            }
            suggestions: dict[str, Any] = {"default": old["fleet"]["tokensPerDay"]}
            for scope, entries in named.items():
                suggestions[scope] = {
                    name: row["tokensPerDay"]
                    for name, row in entries.items()
                    if row["tokensPerDay"] is not None
                }
            doc = {
                "version": VERSION,
                "settings": default_settings(get_localzone_name()),
                "users": {},
                "groups": [
                    {
                        "name": name,
                        "members": sorted(people[m] for m in group["members"] if m in people),
                        "shared": empty_periods(),
                        "eachMember": empty_periods(),
                        "action": "slow",
                    }
                    for name, group in old["groups"].items()
                ],
                "suggestions": suggestions,
            }
            validate(doc)
            write_json(self.path, doc)
            return doc

    def save(self, doc: dict, *, expected: dict | None = None) -> None:
        """Replace a complete snapshot; editors may require the snapshot they started with."""
        validate(doc)
        with exclusive(self.path):
            current = self.read()
            if expected is not None and expected != current:
                raise ValueError("Usage budgets changed during this edit.")
            write_json(self.path, doc)

    def confirm(self, scope: str, name: str | None = None) -> None:
        """Activate one suggested daily number; a former group limit applies to each member."""
        with exclusive(self.path):
            doc = self.read()
            suggestions = doc["suggestions"]
            if scope == DEFAULT_SCOPE and name is None and suggestions["default"] is not None:
                doc["settings"]["default"]["day"] = suggestions["default"]
                suggestions["default"] = None
            elif scope in ("groups", "users") and name in suggestions[scope]:
                if scope == GROUP_SCOPE:
                    group = next(g for g in doc["groups"] if g["name"] == name)
                    budget = group["eachMember"]
                else:
                    budget = doc["users"].setdefault(name, empty_periods())
                budget["day"] = suggestions[scope].pop(name)
            else:
                raise ValueError("No matching budget suggestion.")
            write_json(self.path, doc)
